//! Management end to end: the real binary, its admin listener and the `manage` CLI.
#![cfg(feature = "management")]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU16, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use conduit::management::store::{self, Actor, NewOperation, OpState, OpUpdate, Store};

const ADMIN_PW: &str = "admin password 1";
const VIEWER_PW: &str = "viewer password 1";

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

fn free_port() -> u16 {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    // Away from tests/e2e.rs's range (10000 + pid%20*1000, 1000 wide).
    let base = 31_000 + (std::process::id() % 16) as u16 * 100;
    loop {
        let port = base + NEXT.fetch_add(1, Ordering::Relaxed) % 100;
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

struct Env {
    dir: PathBuf,
    cfg: PathBuf,
    db: PathBuf,
    http: u16,
    admin: u16,
    child: Option<Child>,
}

impl Drop for Env {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        if !thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

/// A bcrypt hash for the basic_auth user (a secret the API must never show).
fn ops_hash() -> &'static str {
    static H: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    H.get_or_init(|| bcrypt::hash("ops password", 4).unwrap())
}

fn site(id: &str, body: &str) -> String {
    format!(
        "  - id: {id}\n    hosts: [{id}.test]\n    upstream: http://127.0.0.1:1\n    plugins:\n      - rules:\n          - action: {{ respond: {{ status: 200, body: {body} }} }}\n"
    )
}

impl Env {
    fn new(name: &str, management_extra: &str) -> Env {
        let dir = std::env::temp_dir().join(format!("conduit-mgmt-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (http, admin) = (free_port(), free_port());
        let db = dir.join("management.db");
        let env = Env {
            cfg: dir.join("conduit.yaml"),
            dir,
            db,
            http,
            admin,
            child: None,
        };
        std::fs::write(
            &env.cfg,
            env.config(management_extra, &site("alpha", "alpha")),
        )
        .unwrap();
        env
    }

    fn config(&self, management_extra: &str, sites: &str) -> String {
        format!(
            r#"# managed by the e2e test
server:
  threads: 1
  shutdown_grace: 1s
  pid_file: {dir}/conduit.pid
  upgrade_sock: {dir}/upgrade.sock
listen:
  http: ["127.0.0.1:{http}"]
admin:
  listen: "127.0.0.1:{admin}"
  management:
    database: {db}
{management_extra}
tls:
  watch_interval: 300ms
sites:
{sites}  - id: guarded
    hosts: [guarded.test]
    upstream: http://127.0.0.1:1
    plugins:
      - basic_auth:
          users:
            ops: "{hash}"
      - headers:
          request:
            set:
              X-Upstream-Token: "upstream-secret-value"
"#,
            dir = self.dir.display(),
            http = self.http,
            admin = self.admin,
            db = self.db.display(),
            hash = ops_hash(),
        )
    }

    fn start(&mut self) {
        let stderr = std::fs::File::create(self.dir.join("stderr.log")).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_conduit"))
            .die_with_tests()
            .args(["run", "-c"])
            .arg(&self.cfg)
            .stdout(Stdio::null())
            .stderr(stderr)
            .spawn()
            .unwrap();
        self.child = Some(child);
        wait_until("admin listener", Duration::from_secs(15), || {
            TcpStream::connect(("127.0.0.1", self.admin)).is_ok()
        });
        let admin = self.admin;
        wait_until("management ready", Duration::from_secs(15), || {
            request(admin, "GET", "/api/v1/auth/session", &[], None).status == 200
        });
    }

    fn stop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    fn manage(&self, args: &[&str], stdin: Option<&str>) -> (bool, String, String) {
        let mut child = Command::new(env!("CARGO_BIN_EXE_conduit"))
            .die_with_tests()
            .args(["manage", "-c"])
            .arg(&self.cfg)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(s) = stdin {
            child.stdin.take().unwrap().write_all(s.as_bytes()).unwrap();
        }
        drop(child.stdin.take());
        let out = child.wait_with_output().unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    fn add_user(&self, name: &str, role: &str, pw: &str) {
        let (ok, out, err) = self.manage(
            &["user", "add", name, "--role", role, "--password-stdin"],
            Some(&format!("{pw}\n")),
        );
        assert!(ok, "user add: {out}{err}");
    }

    fn site_body(&self, host: &str) -> (u16, String) {
        let r = raw(
            self.http,
            &format!("GET / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"),
        );
        (r.status, String::from_utf8_lossy(&r.body).into_owned())
    }

    fn file(&self) -> String {
        std::fs::read_to_string(&self.cfg).unwrap()
    }
}

fn wait_until(what: &str, timeout: Duration, mut ok: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !ok() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(50));
    }
}

#[derive(Debug)]
struct Resp {
    status: u16,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl Resp {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| {
            panic!(
                "status {} body not JSON ({e}): {}",
                self.status,
                String::from_utf8_lossy(&self.body)
            )
        })
    }
}

fn raw(port: u16, req: &str) -> Resp {
    raw_bytes(port, req.as_bytes())
}

fn raw_bytes(port: u16, req: &[u8]) -> Resp {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let _ = s.write_all(req);
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf);
    parse(&buf)
}

fn parse(buf: &[u8]) -> Resp {
    let end = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or_else(|| panic!("no response head: {:?}", String::from_utf8_lossy(buf)));
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let mut headers = HashMap::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            let k = k.trim().to_ascii_lowercase();
            let v = v.trim().to_string();
            headers
                .entry(k)
                .and_modify(|old: &mut String| {
                    old.push_str(", ");
                    old.push_str(&v)
                })
                .or_insert(v);
        }
    }
    let mut body = buf[end + 4..].to_vec();
    if headers
        .get("transfer-encoding")
        .is_some_and(|t| t.contains("chunked"))
    {
        body = dechunk(&body);
    }
    Resp {
        status,
        headers,
        body,
    }
}

fn dechunk(mut b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let Some(nl) = b.windows(2).position(|w| w == b"\r\n") else {
            return out;
        };
        let n = usize::from_str_radix(String::from_utf8_lossy(&b[..nl]).trim(), 16).unwrap_or(0);
        if n == 0 {
            return out;
        }
        out.extend_from_slice(&b[nl + 2..nl + 2 + n]);
        b = &b[nl + 2 + n + 2..];
    }
}

fn request(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&Value>,
) -> Resp {
    via(
        port,
        &format!("127.0.0.1:{port}"),
        method,
        path,
        headers,
        body,
    )
}

/// A request with the `Host` a browser used: through a reverse proxy, the public name.
fn via(
    port: u16,
    host: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&Value>,
) -> Resp {
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if !body.is_empty() || method == "POST" || method == "PATCH" {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    req.push_str("\r\n");
    req.push_str(&body);
    raw(port, &req)
}

/// A logged-in browser: session cookie plus CSRF token.
#[derive(Clone)]
struct Browser {
    port: u16,
    cookie: String,
    csrf: String,
}

impl Browser {
    fn login(port: u16, user: &str, pw: &str) -> Browser {
        let r = request(
            port,
            "POST",
            "/api/v1/auth/login",
            &[],
            Some(&json!({"username": user, "password": pw})),
        );
        assert_eq!(
            r.status,
            200,
            "login {user}: {}",
            String::from_utf8_lossy(&r.body)
        );
        let set = r.headers.get("set-cookie").expect("session cookie").clone();
        assert!(
            set.contains("HttpOnly") && set.contains("SameSite=Strict"),
            "{set}"
        );
        let cookie = set.split(';').next().unwrap().to_string();
        Browser {
            port,
            cookie,
            csrf: r.json()["csrf_token"].as_str().unwrap().to_string(),
        }
    }

    fn get(&self, path: &str) -> Resp {
        request(self.port, "GET", path, &[("Cookie", &self.cookie)], None)
    }

    fn send(&self, method: &str, path: &str, body: &Value, extra: &[(&str, &str)]) -> Resp {
        let mut h = vec![
            ("Cookie", self.cookie.as_str()),
            ("X-CSRF-Token", self.csrf.as_str()),
        ];
        h.extend_from_slice(extra);
        request(self.port, method, path, &h, Some(body))
    }

    fn apply(&self, base: i64, doc: &str, key: &str) -> Resp {
        self.send(
            "POST",
            "/api/v1/config/apply",
            &json!({"base_revision": base, "document": doc}),
            &[("Idempotency-Key", key)],
        )
    }
}

fn bearer(
    port: u16,
    method: &str,
    path: &str,
    token: &str,
    body: Option<&Value>,
    extra: &[(&str, &str)],
) -> Resp {
    let auth = format!("Bearer {token}");
    let mut h = vec![("Authorization", auth.as_str())];
    h.extend_from_slice(extra);
    request(port, method, path, &h, body)
}

fn started(name: &str, extra: &str) -> (Env, Browser) {
    let mut env = Env::new(name, extra);
    env.add_user("root", "admin", ADMIN_PW);
    env.start();
    let b = Browser::login(env.admin, "root", ADMIN_PW);
    (env, b)
}

#[test]
fn headless_conduit_is_unchanged() {
    let env = Env::new("headless", "");
    let text = env.file().replace(
        &format!("  management:\n    database: {}\n", env.db.display()),
        "",
    );
    std::fs::write(&env.cfg, text).unwrap();
    let mut env = env;
    let child = Command::new(env!("CARGO_BIN_EXE_conduit"))
        .die_with_tests()
        .args(["run", "-c"])
        .arg(&env.cfg)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    env.child = Some(child);
    let admin = env.admin;
    wait_until("admin", Duration::from_secs(15), || {
        TcpStream::connect(("127.0.0.1", admin)).is_ok()
    });
    assert_eq!(request(admin, "GET", "/status", &[], None).status, 200);
    assert_eq!(
        request(admin, "GET", "/api/v1/auth/session", &[], None).status,
        404
    );
    assert!(
        !env.db.exists(),
        "a headless conduit must not create the database"
    );
}

#[test]
fn check_refuses_unencrypted_remote_management() {
    let env = Env::new("tlscheck", "");
    let open = env.file().replace(
        &format!("127.0.0.1:{}\"", env.admin),
        &format!("0.0.0.0:{}\"", env.admin),
    );
    std::fs::write(&env.cfg, &open).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_conduit"))
        .die_with_tests()
        .args(["check", "-c"])
        .arg(&env.cfg)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("needs admin.tls"));
    let allowed = open.replace(
        &format!("    database: {}\n", env.db.display()),
        &format!(
            "    database: {}\n    allow_insecure_http: true\n",
            env.db.display()
        ),
    );
    std::fs::write(&env.cfg, allowed).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_conduit"))
        .die_with_tests()
        .args(["check", "-c"])
        .arg(&env.cfg)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn first_admin_login_session_and_logout() {
    let mut env = Env::new("login", "");
    env.start();
    let a = env.admin;
    let s = request(a, "GET", "/api/v1/auth/session", &[], None).json();
    assert_eq!(s["setup_required"], true);
    // The sign-in screen shows the running version.
    assert_eq!(s["version"], env!("CARGO_PKG_VERSION"));
    let r = request(
        a,
        "POST",
        "/api/v1/auth/login",
        &[],
        Some(&json!({"username": "root", "password": ADMIN_PW})),
    );
    assert_eq!(r.status, 409, "login before any account exists");
    // The first account must be an admin, and weak passwords are refused.
    let (ok, _, err) = env.manage(
        &["user", "add", "v", "--role", "viewer", "--password-stdin"],
        Some("long enough password\n"),
    );
    assert!(
        !ok && err.contains("first account must be an admin"),
        "{err}"
    );
    let (ok, _, err) = env.manage(
        &["user", "add", "root", "--role", "admin", "--password-stdin"],
        Some("short\n"),
    );
    assert!(!ok && err.contains("at least 12"), "{err}");
    env.add_user("root", "admin", ADMIN_PW);
    assert!(
        std::fs::metadata(&env.db).unwrap().permissions().mode() & 0o077 == 0,
        "database must be private"
    );

    let r = request(
        a,
        "POST",
        "/api/v1/auth/login",
        &[],
        Some(&json!({"username": "root", "password": "wrong password"})),
    );
    assert_eq!(r.status, 401);
    let unknown = request(
        a,
        "POST",
        "/api/v1/auth/login",
        &[],
        Some(&json!({"username": "nobody", "password": "wrong password"})),
    );
    assert_eq!(unknown.status, 401);
    assert_eq!(
        r.json()["error"]["message"],
        unknown.json()["error"]["message"]
    );

    let b = Browser::login(a, "ROOT", ADMIN_PW);
    assert!(b.cookie.starts_with("conduit_session=cds_"));
    let me = b.get("/api/v1/auth/session").json();
    assert_eq!(
        (
            me["authenticated"].clone(),
            me["role"].clone(),
            me["name"].clone()
        ),
        (json!(true), json!("admin"), json!("root"))
    );

    // Older endpoints: /status needs a login, /metrics and /healthz stay open by default.
    assert_eq!(request(a, "GET", "/status", &[], None).status, 401);
    assert_eq!(b.get("/status").status, 200);
    assert_eq!(request(a, "GET", "/metrics", &[], None).status, 200);
    assert_eq!(request(a, "GET", "/healthz", &[], None).status, 200);
    let purge = request(a, "POST", "/cache/purge?site=alpha", &[], None);
    assert_eq!(purge.status, 401);

    // CSRF: a state-changing request with the cookie alone is refused.
    let r = request(
        a,
        "POST",
        "/api/v1/auth/logout",
        &[("Cookie", &b.cookie)],
        Some(&json!({})),
    );
    assert_eq!(r.status, 403);
    assert_eq!(r.json()["error"]["code"], "csrf");
    let r = b.send(
        "POST",
        "/api/v1/auth/logout",
        &json!({}),
        &[("Origin", "https://evil.example")],
    );
    assert_eq!(r.status, 403);
    assert_eq!(r.json()["error"]["code"], "cross_origin");
    let r = b.send("POST", "/api/v1/auth/logout", &json!({}), &[]);
    assert_eq!(r.status, 200);
    assert!(r.headers["set-cookie"].contains("Max-Age=0"));
    assert_eq!(b.get("/status").status, 401, "a logged-out session is dead");

    // Responses carry the hardening headers.
    let h = request(a, "GET", "/api/v1/auth/session", &[], None).headers;
    assert_eq!(h["cache-control"], "no-store");
    assert_eq!(h["x-content-type-options"], "nosniff");
    assert!(h["content-security-policy"].contains("default-src 'none'"));
}

#[test]
fn failed_logins_are_throttled() {
    let (env, _) = started("throttle", "");
    let a = env.admin;
    let mut last = 0;
    for _ in 0..6 {
        last = request(
            a,
            "POST",
            "/api/v1/auth/login",
            &[],
            Some(&json!({"username": "root", "password": "not the password"})),
        )
        .status;
    }
    assert_eq!(last, 429);
    let r = request(
        a,
        "POST",
        "/api/v1/auth/login",
        &[],
        Some(&json!({"username": "root", "password": ADMIN_PW})),
    );
    assert_eq!(r.status, 429, "even the right password waits out the lock");
    assert!(r.headers.contains_key("retry-after"));
}

#[test]
fn roles_tokens_and_user_lifecycle() {
    let (env, admin) = started("roles", "");
    let a = env.admin;
    let r = admin.send(
        "POST",
        "/api/v1/users",
        &json!({"username": "vera", "role": "viewer", "password": VIEWER_PW}),
        &[],
    );
    assert_eq!(r.status, 201, "{}", String::from_utf8_lossy(&r.body));
    let vera_id = r.json()["id"].as_i64().unwrap();
    assert!(r.json().get("password_hash").is_none());
    let viewer = Browser::login(a, "vera", VIEWER_PW);
    assert_eq!(viewer.get("/api/v1/config").status, 200);
    assert_eq!(viewer.get("/status").status, 200);
    assert_eq!(viewer.get("/api/v1/users").status, 403);
    assert_eq!(viewer.get("/api/v1/audit").status, 403);
    let cfg = viewer.get("/api/v1/config").json();
    let r = viewer.apply(
        cfg["revision"].as_i64().unwrap(),
        cfg["document"].as_str().unwrap(),
        "v1",
    );
    assert_eq!(r.status, 403);
    assert_eq!(
        viewer
            .send("POST", "/cache/purge?site=alpha", &json!({}), &[])
            .status,
        403
    );

    // Tokens from the CLI: shown once, role enforced, revocation immediate.
    let (ok, token, err) = env.manage(
        &["token", "create", "--name", "ci", "--role", "viewer"],
        None,
    );
    assert!(ok, "{err}");
    let token = token.trim().to_string();
    assert!(token.starts_with("cdt_"));
    assert_eq!(bearer(a, "GET", "/status", &token, None, &[]).status, 200);
    assert_eq!(
        bearer(a, "GET", "/api/v1/users", &token, None, &[]).status,
        403
    );
    assert_eq!(
        bearer(a, "GET", "/status", "cdt_forged", None, &[]).status,
        401
    );
    assert_eq!(bearer(a, "GET", "/status", "", None, &[]).status, 401);
    let tokens = admin.get("/api/v1/tokens").json();
    let tid = tokens["tokens"][0]["id"].as_i64().unwrap();
    assert!(
        !tokens.to_string().contains(&token[4..]),
        "token secret must not be listed"
    );
    assert_eq!(
        admin
            .send("DELETE", &format!("/api/v1/tokens/{tid}"), &json!({}), &[])
            .status,
        200
    );
    assert_eq!(bearer(a, "GET", "/status", &token, None, &[]).status, 401);

    // API tokens from the API, with expiry.
    let r = admin.send(
        "POST",
        "/api/v1/tokens",
        &json!({"name": "deploy", "role": "admin", "expires_in": "1d"}),
        &[],
    );
    assert_eq!(r.status, 201);
    let deploy = r.json()["token"].as_str().unwrap().to_string();
    assert_eq!(
        bearer(a, "GET", "/api/v1/users", &deploy, None, &[]).status,
        200
    );

    // A role change or disabling ends the user's sessions at once.
    let r = admin.send(
        "PATCH",
        &format!("/api/v1/users/{vera_id}"),
        &json!({"role": "admin"}),
        &[],
    );
    assert_eq!(r.status, 200);
    assert_eq!(viewer.get("/status").status, 401);
    let vera = Browser::login(a, "vera", VIEWER_PW);
    assert_eq!(vera.get("/api/v1/users").status, 200);
    let r = admin.send(
        "PATCH",
        &format!("/api/v1/users/{vera_id}"),
        &json!({"disabled": true}),
        &[],
    );
    assert_eq!(r.status, 200);
    assert_eq!(vera.get("/status").status, 401);
    let r = request(
        a,
        "POST",
        "/api/v1/auth/login",
        &[],
        Some(&json!({"username": "vera", "password": VIEWER_PW})),
    );
    assert_eq!(r.status, 401);

    // The last enabled admin cannot be demoted or disabled.
    let users = admin.get("/api/v1/users").json();
    let root_id = users["users"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["username"] == "root")
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    let r = admin.send(
        "PATCH",
        &format!("/api/v1/users/{root_id}"),
        &json!({"disabled": true}),
        &[],
    );
    assert_eq!(r.status, 409);

    // Changing one's own password keeps this session and ends the others.
    let other = Browser::login(a, "root", ADMIN_PW);
    let r = admin.send(
        "POST",
        "/api/v1/auth/password",
        &json!({"current_password": ADMIN_PW, "new_password": "brand new password"}),
        &[],
    );
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(admin.get("/status").status, 200);
    assert_eq!(other.get("/status").status, 401);
    let r = admin.send(
        "POST",
        "/api/v1/auth/password",
        &json!({"current_password": "wrong", "new_password": "another new password"}),
        &[],
    );
    assert_eq!(r.status, 403);
}

fn config_state(b: &Browser) -> (i64, String) {
    let c = b.get("/api/v1/config").json();
    (
        c["revision"].as_i64().unwrap(),
        c["document"].as_str().unwrap().to_string(),
    )
}

#[test]
fn apply_is_redacted_versioned_idempotent_and_checked() {
    let (env, b) = started("apply", "");
    let (rev, doc) = config_state(&b);
    // Secrets never leave the backend; the layout and comments do.
    assert!(
        !doc.contains("upstream-secret-value") && !doc.contains(&ops_hash()[7..]),
        "{doc}"
    );
    assert!(doc.contains("<redacted:1>") && doc.contains("<redacted:2>"));
    assert!(doc.starts_with("# managed by the e2e test"));
    let state = b.get("/api/v1/config").json();
    assert_eq!(state["in_sync"], true);
    assert_eq!(state["active"]["revision"], rev);

    // Validate shows a diff and does not write.
    let edited = doc.replace("sites:\n", &format!("sites:\n{}", site("beta", "beta")));
    let before = env.file();
    let v = b.send(
        "POST",
        "/api/v1/config/validate",
        &json!({"base_revision": rev, "document": edited}),
        &[],
    );
    assert_eq!(v.status, 200, "{}", String::from_utf8_lossy(&v.body));
    let v = v.json();
    assert_eq!(v["changed"], true);
    assert!(v["diff"].as_str().unwrap().contains("+  - id: beta"));
    assert_eq!(v["secrets_changed"], false);
    assert_eq!(env.file(), before);

    // Apply: active at once, secrets kept, served by the proxy.
    let r = b.apply(rev, &edited, "change-1");
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let op = r.json()["operation"].clone();
    assert_eq!(op["state"], "active");
    let new_rev = op["result_revision"].as_i64().unwrap();
    assert!(new_rev > rev);
    assert_eq!(env.site_body("beta.test"), (200, "beta".into()));
    let file = env.file();
    assert!(file.contains("upstream-secret-value") && file.contains(ops_hash()));
    assert!(file.starts_with("# managed by the e2e test"));

    // Retrying the same request returns the same operation, without a second change.
    let again = b.apply(rev, &edited, "change-1");
    assert_eq!(again.status, 200);
    assert_eq!(again.json()["replayed"], true);
    assert_eq!(again.json()["operation"]["id"], op["id"]);
    assert_eq!(config_state(&b).0, new_rev);
    // The same key with another request is refused.
    let reuse = b.apply(
        rev,
        &edited.replace("body: beta", "body: gamma"),
        "change-1",
    );
    assert_eq!(reuse.status, 422);
    assert_eq!(reuse.json()["error"]["code"], "idempotency_key_reused");

    // An editor still on the old revision gets a conflict with a diff, not an overwrite.
    let stale = b.apply(rev, &doc.replace("body: alpha", "body: stale"), "change-2");
    assert_eq!(stale.status, 409);
    let e = stale.json();
    assert_eq!(e["error"]["code"], "conflict");
    assert_eq!(e["error"]["detail"]["latest_revision"], new_rev);
    assert!(
        e["error"]["detail"]["diff_from_latest"]
            .as_str()
            .unwrap()
            .contains("beta")
    );
    assert_eq!(env.site_body("alpha.test").1, "alpha");

    // Invalid candidates change nothing.
    let (rev2, doc2) = config_state(&b);
    let before = env.file();
    for (bad, key) in [
        (doc2.replace("sites:", "sites: [oops"), "bad-yaml"),
        (doc2.replace("watch_interval: 300ms", "watch_interval: 300ms\n  bogus_key: 1"), "bad-key"),
        (doc2.replace("upstream: http://127.0.0.1:1\n    plugins:\n      - rules:\n          - action: { respond: { status: 200, body: alpha } }", "upstream: nope"), "bad-upstream"),
    ] {
        let r = b.apply(rev2, &bad, key);
        assert_eq!(r.status, 422, "{key}: {}", String::from_utf8_lossy(&r.body));
    }
    assert_eq!(env.file(), before);
    assert_eq!(config_state(&b).0, rev2);

    // A placeholder cannot be moved into a field that reads show.
    let leak = doc2.replace("body: alpha", "body: \"<redacted:2>\"");
    let r = b.apply(rev2, &leak, "leak");
    assert_eq!(r.status, 422);
    assert_eq!(r.json()["error"]["code"], "invalid_placeholder");

    // Replacing a secret is an explicit edit and shows up as a secret change.
    let rotated = doc2.replace("\"<redacted:2>\"", "\"rotated-secret\"");
    let v = b
        .send(
            "POST",
            "/api/v1/config/validate",
            &json!({"base_revision": rev2, "document": rotated}),
            &[],
        )
        .json();
    assert_eq!(v["secrets_changed"], true);
    assert!(!v["diff"].as_str().unwrap().contains("rotated-secret"));

    // Missing or malformed idempotency keys, wrong media type, oversized bodies.
    let r = b.send(
        "POST",
        "/api/v1/config/apply",
        &json!({"base_revision": rev2, "document": doc2}),
        &[],
    );
    assert_eq!(r.status, 400);
    let big = "#".repeat(2 << 20);
    let r = b.apply(rev2, &big, "big");
    assert_eq!(r.status, 413);

    // History and revisions are redacted too.
    let hist = b.get("/api/v1/revisions").json();
    assert!(hist["revisions"].as_array().unwrap().len() >= 2);
    let one = b.get(&format!("/api/v1/revisions/{new_rev}")).json();
    assert!(!one.to_string().contains("upstream-secret-value"));
    assert!(one["diff_from_previous"].as_str().unwrap().contains("beta"));

    // Audit: logins and changes recorded, secrets never.
    let audit = b.get("/api/v1/audit?limit=100").json();
    let text = audit.to_string();
    assert!(text.contains("auth.login") && text.contains("config.apply"));
    assert!(!text.contains("upstream-secret-value") && !text.contains(ADMIN_PW));
}

#[test]
fn pending_restart_and_rollback() {
    let (env, b) = started("rollback", "");
    let (rev1, doc1) = config_state(&b);
    let doc = doc1
        .replace("threads: 1", "threads: 2")
        .replace("sites:\n", &format!("sites:\n{}", site("beta", "beta")));
    let r = b.apply(rev1, &doc, "k1").json();
    assert_eq!(r["operation"]["state"], "active");
    assert_eq!(r["operation"]["pending_restart"], json!(["server"]));
    let rev2 = r["operation"]["result_revision"].as_i64().unwrap();
    assert_eq!(
        b.get("/api/v1/config").json()["pending_restart"],
        json!(["server"])
    );
    assert_eq!(env.site_body("beta.test").0, 200);

    // Rollback is version-checked like any change.
    let stale = b.send(
        "POST",
        &format!("/api/v1/revisions/{rev1}/rollback"),
        &json!({"base_revision": rev1}),
        &[("Idempotency-Key", "rb")],
    );
    assert_eq!(stale.status, 409);
    let r = b.send(
        "POST",
        &format!("/api/v1/revisions/{rev1}/rollback"),
        &json!({"base_revision": rev2}),
        &[("Idempotency-Key", "rb2")],
    );
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let op = r.json()["operation"].clone();
    assert_eq!(op["kind"], "rollback");
    assert_eq!(op["state"], "active");
    let rev3 = op["result_revision"].as_i64().unwrap();
    assert!(rev3 > rev2, "rollback makes a new revision");
    assert_ne!(env.site_body("beta.test").1, "beta");
    assert!(!env.file().contains("id: beta"));
    let revs = b.get("/api/v1/revisions").json();
    assert_eq!(revs["revisions"][0]["source"], "rollback");
}

#[test]
fn direct_edits_shared_ownership() {
    let (env, b) = started("shared", "");
    let (rev, _) = config_state(&b);
    // An operator edits the file by hand: the watcher loads it, a revision records it.
    std::fs::write(
        &env.cfg,
        env.config(
            "",
            &format!("{}{}", site("alpha", "alpha"), site("hand", "hand")),
        ),
    )
    .unwrap();
    wait_until("direct edit loaded", Duration::from_secs(10), || {
        env.site_body("hand.test").1 == "hand"
    });
    wait_until("external revision", Duration::from_secs(5), || {
        config_state(&b).0 > rev
    });
    let revs = b.get("/api/v1/revisions").json();
    assert_eq!(revs["revisions"][0]["source"], "external");
    // A UI draft based on the old revision must not overwrite the hand edit.
    let doc = config_state(&b).1;
    let r = b.apply(rev, &doc, "draft");
    assert_eq!(r.status, 409);
    // An invalid hand edit is reported and changes nothing.
    std::fs::write(&env.cfg, "sites: [broken").unwrap();
    wait_until("drift reported", Duration::from_secs(10), || {
        !b.get("/api/v1/config").json()["drift"].is_null()
    });
    assert_eq!(env.site_body("hand.test").1, "hand");
    let c = b.get("/api/v1/config").json();
    assert_eq!(c["file"]["matches_active"], false);
    assert_eq!(c["in_sync"], false);
    // And a change through management is refused while the file differs.
    let (latest, doc) = config_state(&b);
    let r = b.apply(latest, &doc, "while-broken");
    assert_eq!(r.status, 409);
    assert_eq!(r.json()["error"]["code"], "file_changed");
}

#[test]
fn direct_edits_exclusive_ownership_and_cli_import() {
    let (env, b) = started("exclusive", "    config_ownership: exclusive");
    let (rev, _) = config_state(&b);
    let hand = env.config(
        "    config_ownership: exclusive",
        &format!("{}{}", site("alpha", "alpha"), site("hand", "hand")),
    );
    std::fs::write(&env.cfg, &hand).unwrap();
    wait_until("drift reported", Duration::from_secs(10), || {
        !b.get("/api/v1/config").json()["drift"].is_null()
    });
    thread::sleep(Duration::from_millis(800));
    assert_ne!(
        env.site_body("hand.test").1,
        "hand",
        "exclusive ownership keeps direct edits out"
    );
    assert_eq!(config_state(&b).0, rev);

    // The operator imports it through the CLI, which signals the running process.
    let import = env.dir.join("import.yaml");
    std::fs::write(&import, &hand).unwrap();
    // The file on disk differs from the latest revision: put the managed one back first.
    std::fs::write(
        &env.cfg,
        env.config("    config_ownership: exclusive", &site("alpha", "alpha")),
    )
    .unwrap();
    let (ok, out, err) = env.manage(
        &[
            "config",
            "apply",
            import.to_str().unwrap(),
            "--base-revision",
            &rev.to_string(),
        ],
        None,
    );
    assert!(ok, "{out}{err}");
    assert!(out.contains("active"), "{out}");
    wait_until("imported config served", Duration::from_secs(10), || {
        env.site_body("hand.test").1 == "hand"
    });
    let revs = b.get("/api/v1/revisions").json();
    assert_eq!(revs["revisions"][0]["source"], "cli");
    let (ok, out, _) = env.manage(&["config", "status"], None);
    assert!(ok && !out.contains("differs"), "{out}");
}

#[test]
fn restart_reconciles_interrupted_operations() {
    let mut env = Env::new("reconcile", "");
    env.add_user("root", "admin", ADMIN_PW);
    env.start();
    env.stop();
    // Simulate two crashes: one after the file was written but before the revision was
    // recorded, one after an operation was persisted for a file that is no longer there.
    let written = env.config(
        "",
        &format!("{}{}", site("alpha", "alpha"), site("crash", "crash")),
    );
    std::fs::write(&env.cfg, &written).unwrap();
    let sha = conduit::management::crypto::sha256_hex(written.as_bytes());
    {
        let mut db = Store::open(&env.db).unwrap();
        let actor = Actor {
            kind: "user",
            id: Some(1),
            name: "root".into(),
        };
        let base = db.latest_revision().unwrap().unwrap().id;
        db.write(|tx| {
            store::insert_operation(
                tx,
                &NewOperation {
                    actor: &actor,
                    idempotency_key: "crash-1",
                    request_sha256: "r1",
                    kind: "apply",
                    base_revision: base,
                    candidate_sha256: &sha,
                },
            )?;
            let id = store::insert_operation(
                tx,
                &NewOperation {
                    actor: &actor,
                    idempotency_key: "crash-2",
                    request_sha256: "r2",
                    kind: "apply",
                    base_revision: base,
                    candidate_sha256: "deadbeef",
                },
            )?;
            store::update_operation(
                tx,
                id,
                &OpUpdate {
                    state: OpState::Persisted,
                    result_revision: None,
                    error: None,
                    warnings: &[],
                    pending_restart: &[],
                },
            )
        })
        .unwrap();
    }
    env.start();
    assert_eq!(env.site_body("crash.test").1, "crash");
    let b = Browser::login(env.admin, "root", ADMIN_PW);
    let db = Store::open(&env.db).unwrap();
    let ops: Vec<_> = (1..=10).filter_map(|i| db.operation(i).unwrap()).collect();
    let one = ops.iter().find(|o| o.candidate_sha256 == sha).unwrap();
    assert_eq!(one.state, OpState::Active);
    let rev = one.result_revision.expect("revision recorded on reconcile");
    let two = ops
        .iter()
        .find(|o| o.candidate_sha256 == "deadbeef")
        .unwrap();
    assert_eq!(two.state, OpState::Failed);
    let c = b.get("/api/v1/config").json();
    assert_eq!(c["revision"], rev);
    assert_eq!(c["in_sync"], true);
}

#[test]
fn monitoring_authenticated_backup_and_cli_listing() {
    let (env, b) = started("monitoring", "    monitoring: authenticated");
    let a = env.admin;
    assert_eq!(request(a, "GET", "/metrics", &[], None).status, 401);
    assert_eq!(b.get("/metrics").status, 200);
    let (ok, token, _) = env.manage(
        &[
            "token",
            "create",
            "--name",
            "prom",
            "--role",
            "viewer",
            "--expires",
            "30d",
        ],
        None,
    );
    assert!(ok);
    assert_eq!(
        bearer(a, "GET", "/metrics", token.trim(), None, &[]).status,
        200
    );
    let (ok, list, _) = env.manage(&["token", "list"], None);
    assert!(
        ok && list.contains("prom") && list.contains("expires"),
        "{list}"
    );
    let (ok, users, _) = env.manage(&["user", "list"], None);
    assert!(
        ok && users.contains("root") && users.contains("sessions:1"),
        "{users}"
    );
    // An authorized purge is audited.
    let r = b.send("POST", "/cache/purge?site=alpha", &json!({}), &[]);
    assert_eq!(
        r.status, 404,
        "alpha has no cache; the request was still authorized"
    );
    let audit = b.get("/api/v1/audit").json().to_string();
    assert!(audit.contains("cache.purge"));

    let backup = env.dir.join("backup.db");
    let (ok, out, err) = env.manage(&["backup", backup.to_str().unwrap()], None);
    assert!(ok, "{out}{err}");
    assert_eq!(
        std::fs::metadata(&backup).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let copy = Store::open(&backup).unwrap();
    assert!(copy.user_by_name("root").unwrap().is_some());
    let (ok, _, err) = env.manage(&["backup", backup.to_str().unwrap()], None);
    assert!(!ok && err.contains("already exists"));
    let (ok, out, _) = env.manage(&["audit", "list", "--limit", "5"], None);
    assert!(ok && out.contains("backup"), "{out}");
}

#[test]
fn storage_outage_keeps_the_proxy_serving() {
    let mut env = Env::new("outage", "");
    let missing = env.dir.join("no-such-dir").join("m.db");
    let text = env.file().replace(
        &env.db.display().to_string(),
        &missing.display().to_string(),
    );
    std::fs::write(&env.cfg, text).unwrap();
    let stderr = std::fs::File::create(env.dir.join("stderr.log")).unwrap();
    env.child = Some(
        Command::new(env!("CARGO_BIN_EXE_conduit"))
            .die_with_tests()
            .args(["run", "-c"])
            .arg(&env.cfg)
            .stdout(Stdio::null())
            .stderr(stderr)
            .spawn()
            .unwrap(),
    );
    let (admin, http) = (env.admin, env.http);
    wait_until("listeners", Duration::from_secs(15), || {
        TcpStream::connect(("127.0.0.1", admin)).is_ok()
            && TcpStream::connect(("127.0.0.1", http)).is_ok()
    });
    assert_eq!(env.site_body("alpha.test"), (200, "alpha".into()));
    let r = request(admin, "GET", "/api/v1/auth/session", &[], None);
    assert_eq!(r.status, 503);
    assert!(
        r.json()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("does not exist")
    );
    // Protected endpoints fail closed.
    assert_eq!(request(admin, "GET", "/status", &[], None).status, 503);
    // Once the directory exists, management recovers without a restart.
    std::fs::create_dir_all(missing.parent().unwrap()).unwrap();
    wait_until("management recovers", Duration::from_secs(10), || {
        request(admin, "GET", "/api/v1/auth/session", &[], None).status == 200
    });
}

#[test]
fn admin_tls_uses_secure_host_cookie() {
    use openssl::asn1::Asn1Time;
    use openssl::ec::{EcGroup, EcKey};
    use openssl::hash::MessageDigest;
    use openssl::nid::Nid;
    use openssl::pkey::PKey;
    use openssl::ssl::{SslConnector, SslMethod, SslVerifyMode};
    use openssl::x509::{X509Builder, X509NameBuilder};

    let mut env = Env::new("admintls", "");
    let key = PKey::from_ec_key(
        EcKey::generate(&EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap()).unwrap(),
    )
    .unwrap();
    let mut name = X509NameBuilder::new().unwrap();
    name.append_entry_by_nid(Nid::COMMONNAME, "admin.test")
        .unwrap();
    let name = name.build();
    let mut x = X509Builder::new().unwrap();
    x.set_version(2).unwrap();
    x.set_subject_name(&name).unwrap();
    x.set_issuer_name(&name).unwrap();
    x.set_pubkey(&key).unwrap();
    x.set_not_before(&Asn1Time::days_from_now(0).unwrap())
        .unwrap();
    x.set_not_after(&Asn1Time::days_from_now(2).unwrap())
        .unwrap();
    x.sign(&key, MessageDigest::sha256()).unwrap();
    let (cert, keyp) = (env.dir.join("admin.crt"), env.dir.join("admin.key"));
    std::fs::write(&cert, x.build().to_pem().unwrap()).unwrap();
    std::fs::write(&keyp, key.private_key_to_pem_pkcs8().unwrap()).unwrap();
    let text = env.file().replace(
        &format!("  listen: \"127.0.0.1:{}\"\n", env.admin),
        &format!(
            "  listen: \"127.0.0.1:{}\"\n  tls: {{ cert: {}, key: {} }}\n",
            env.admin,
            cert.display(),
            keyp.display()
        ),
    );
    std::fs::write(&env.cfg, text).unwrap();
    env.add_user("root", "admin", ADMIN_PW);
    let stderr = std::fs::File::create(env.dir.join("stderr.log")).unwrap();
    env.child = Some(
        Command::new(env!("CARGO_BIN_EXE_conduit"))
            .die_with_tests()
            .args(["run", "-c"])
            .arg(&env.cfg)
            .stdout(Stdio::null())
            .stderr(stderr)
            .spawn()
            .unwrap(),
    );
    let admin = env.admin;
    wait_until("admin tls", Duration::from_secs(15), || {
        TcpStream::connect(("127.0.0.1", admin)).is_ok()
    });
    let mut c = SslConnector::builder(SslMethod::tls()).unwrap();
    c.set_verify(SslVerifyMode::NONE);
    let c = c.build();
    let body = json!({"username": "root", "password": ADMIN_PW}).to_string();
    let req = format!(
        "POST /api/v1/auth/login HTTP/1.1\r\nHost: 127.0.0.1:{admin}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let resp = (0..100)
        .find_map(|_| {
            let tcp = TcpStream::connect(("127.0.0.1", admin)).ok()?;
            let mut s = c.connect("admin.test", tcp).ok()?;
            s.write_all(req.as_bytes()).ok()?;
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            let r = parse(&buf);
            if r.status == 503 {
                thread::sleep(Duration::from_millis(100));
                return None;
            }
            Some(r)
        })
        .expect("TLS login");
    assert_eq!(resp.status, 200, "{}", String::from_utf8_lossy(&resp.body));
    let cookie = &resp.headers["set-cookie"];
    assert!(
        cookie.starts_with("__Host-conduit_session=cds_") && cookie.contains("; Secure"),
        "{cookie}"
    );
    // Plain HTTP to the TLS listener does not get an API answer.
    let mut plain = TcpStream::connect(("127.0.0.1", admin)).unwrap();
    plain
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let _ = plain.write_all(b"GET /api/v1/auth/session HTTP/1.1\r\nHost: x\r\n\r\n");
    let mut buf = [0u8; 64];
    let n = plain.read(&mut buf).unwrap_or(0);
    assert!(!String::from_utf8_lossy(&buf[..n]).contains("authenticated"));
}

#[test]
fn concurrent_writers_one_wins() {
    let (_env, b) = started("concurrent", "");
    let (rev, doc) = config_state(&b);
    let handles: Vec<_> = (0..4)
        .map(|i| {
            let b = b.clone();
            let doc = doc.replace(
                "sites:\n",
                &format!("sites:\n{}", site(&format!("w{i}"), &format!("w{i}"))),
            );
            thread::spawn(move || b.apply(rev, &doc, &format!("writer-{i}")).status)
        })
        .collect();
    let statuses: Vec<u16> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(
        statuses.iter().filter(|&&s| s == 200).count(),
        1,
        "{statuses:?}"
    );
    assert!(
        statuses.iter().all(|&s| s == 200 || s == 409),
        "{statuses:?}"
    );
    assert_eq!(config_state(&b).0, rev + 1);
}

#[test]
fn foreign_host_headers_are_refused() {
    let (env, b) = started("hosts", "    allowed_hosts: [admin.corp.test]");
    let a = env.admin;
    // DNS rebinding: a hostile name pointed at this address.
    let r = raw(
        a,
        "GET /api/v1/auth/session HTTP/1.1\r\nHost: evil.test:80\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(r.status, 421);
    let r = raw(
        a,
        &format!(
            "GET /status HTTP/1.1\r\nHost: evil.test\r\nCookie: {}\r\nConnection: close\r\n\r\n",
            b.cookie
        ),
    );
    assert_eq!(r.status, 421, "a valid cookie does not help a foreign Host");
    let ok = raw(
        a,
        "GET /api/v1/auth/session HTTP/1.1\r\nHost: ADMIN.corp.test:9180\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(ok.status, 200);
    let v6 = raw(
        a,
        "GET /api/v1/auth/session HTTP/1.1\r\nHost: [::1]:9180\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(v6.status, 200);
    // Open monitoring keeps answering scrapers whatever name they use.
    let m = raw(
        a,
        "GET /metrics HTTP/1.1\r\nHost: prometheus-target.internal\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(m.status, 200);
}

#[test]
fn database_side_files_stay_private() {
    let (env, b) = started("private", "");
    let (rev, doc) = config_state(&b);
    assert_eq!(
        b.apply(rev, &doc.replace("body: alpha", "body: alpha2"), "w")
            .status,
        200
    );
    for suffix in ["", "-wal", "-shm", ".lock"] {
        let mut p = env.db.clone().into_os_string();
        p.push(suffix);
        if let Ok(m) = std::fs::metadata(&p) {
            assert_eq!(
                m.permissions().mode() & 0o077,
                0,
                "{p:?} readable by others"
            );
        }
    }
}

/// A graceful upgrade with management on: the new process shares the database, sessions
/// and revisions carry over, and nothing is recorded twice.
#[test]
fn graceful_upgrade_keeps_sessions_and_revisions() {
    let (mut env, b) = started("upgrade", "");
    let (rev, doc) = config_state(&b);
    assert_eq!(
        b.apply(
            rev,
            &doc.replace("body: alpha", "body: before-upgrade"),
            "pre"
        )
        .status,
        200
    );
    let count = |b: &Browser| {
        b.get("/api/v1/revisions").json()["revisions"]
            .as_array()
            .unwrap()
            .len()
    };
    let before = count(&b);

    let mut old = env.child.take().unwrap();
    let stderr = std::fs::File::create(env.dir.join("new.log")).unwrap();
    let new = Command::new(env!("CARGO_BIN_EXE_conduit"))
        .die_with_tests()
        .args(["run", "--upgrade", "-c"])
        .arg(&env.cfg)
        .stdout(Stdio::null())
        .stderr(stderr)
        .spawn()
        .unwrap();
    let sock = env.dir.join("upgrade.sock");
    wait_until("upgrade socket", Duration::from_secs(5), || sock.exists());
    assert!(
        Command::new("kill")
            .args(["-QUIT", &old.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    while old.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "old process did not exit");
        thread::sleep(Duration::from_millis(50));
    }
    env.child = Some(new);
    let pid = env.child.as_ref().unwrap().id();
    wait_until("new process serves admin", Duration::from_secs(10), || {
        let r = b.get("/status");
        r.status == 200 && r.json()["pid"] == pid
    });
    // The session from before the upgrade still works, and the startup recorded nothing new.
    assert_eq!(count(&b), before);
    let (rev, doc) = config_state(&b);
    let r = b.apply(
        rev,
        &doc.replace("body: before-upgrade", "body: after-upgrade"),
        "post",
    );
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(env.site_body("alpha.test").1, "after-upgrade");
    // The pre-upgrade key is still known to the new process (reused for another request).
    let r = b.apply(rev - 1, "ignored", "pre");
    assert_eq!(r.status, 422);
    assert_eq!(r.json()["error"]["code"], "idempotency_key_reused");
    assert_eq!(count(&b), before + 1);
}

/// Kill the process at each journal transition of an apply, restart, and check that the
/// operation's final state matches what is actually running.
#[test]
fn crash_at_each_transition_recovers() {
    for (point, applied) in [
        ("before_write", false),
        ("after_write", true),
        ("after_persist", true),
    ] {
        let mut env = Env::new(&format!("crash-{point}"), "");
        env.add_user("root", "admin", ADMIN_PW);
        let stderr = std::fs::File::create(env.dir.join("stderr.log")).unwrap();
        env.child = Some(
            Command::new(env!("CARGO_BIN_EXE_conduit"))
                .die_with_tests()
                .args(["run", "-c"])
                .arg(&env.cfg)
                .env("CONDUIT_FAILPOINT", point)
                .stdout(Stdio::null())
                .stderr(stderr)
                .spawn()
                .unwrap(),
        );
        let admin = env.admin;
        wait_until("management", Duration::from_secs(15), || {
            TcpStream::connect(("127.0.0.1", admin)).is_ok()
                && request(admin, "GET", "/api/v1/auth/session", &[], None).status == 200
        });
        let b = Browser::login(admin, "root", ADMIN_PW);
        let (rev, doc) = config_state(&b);
        let candidate = doc.replace("body: alpha", "body: crashed");
        // The process dies mid-request: no complete answer arrives.
        let mut s = TcpStream::connect(("127.0.0.1", admin)).unwrap();
        let body = json!({"base_revision": rev, "document": candidate}).to_string();
        let _ = write!(
            s,
            "POST /api/v1/config/apply HTTP/1.1\r\nHost: 127.0.0.1:{admin}\r\nCookie: {}\r\nX-CSRF-Token: {}\r\nIdempotency-Key: crash\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            b.cookie,
            b.csrf,
            body.len()
        );
        let mut out = Vec::new();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let _ = s.read_to_end(&mut out);
        let status = env.child.as_mut().unwrap().wait().unwrap();
        assert!(
            !status.success(),
            "{point}: the failpoint must kill the process"
        );
        env.child = None;

        env.start();
        let b = Browser::login(admin, "root", ADMIN_PW);
        // The client retries with the same key and learns the outcome instead of re-applying.
        let retry = b.apply(rev, &candidate, "crash");
        let op = retry.json()["operation"].clone();
        assert_eq!(retry.json()["replayed"], true, "{point}: {op}");
        let served = env.site_body("alpha.test").1;
        if applied {
            assert_eq!(op["state"], "active", "{point}");
            assert_eq!(served, "crashed", "{point}");
            let c = b.get("/api/v1/config").json();
            assert_eq!(c["revision"], op["result_revision"], "{point}");
            assert_eq!(c["in_sync"], true, "{point}");
        } else {
            assert_eq!(op["state"], "failed", "{point}");
            assert_eq!(served, "alpha", "{point}");
            assert_eq!(config_state(&b).0, rev, "{point}");
        }
        let audit = b.get("/api/v1/audit").json().to_string();
        assert!(audit.contains("config.reconcile"), "{point}");
    }
}

#[test]
fn status_api_with_etag_and_derived_csrf() {
    let (env, b) = started("statusapi", "");
    let a = env.admin;
    assert_eq!(request(a, "GET", "/api/v1/status", &[], None).status, 401);
    let r = b.get("/api/v1/status");
    assert_eq!(r.status, 200);
    let s = r.json();
    let alpha = s["sites"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == "alpha")
        .unwrap();
    assert_eq!(alpha["hosts"], json!(["alpha.test"]));
    let etag = r.headers["etag"].clone();
    let again = request(
        a,
        "GET",
        "/api/v1/status",
        &[("Cookie", &b.cookie), ("If-None-Match", &etag)],
        None,
    );
    assert_eq!(again.status, 304);
    assert!(again.body.is_empty());
    // The CSRF token is derived from the session: a reloaded console gets it back.
    let me = b.get("/api/v1/auth/session").json();
    assert_eq!(me["csrf_token"], b.csrf.as_str());
    let other = Browser::login(a, "root", ADMIN_PW);
    assert_ne!(other.csrf, b.csrf, "each session has its own token");
    let r = request(
        a,
        "POST",
        "/api/v1/auth/logout",
        &[("Cookie", &b.cookie), ("X-CSRF-Token", &other.csrf)],
        Some(&json!({})),
    );
    assert_eq!(r.status, 403, "another session's token is refused");
}

#[cfg(feature = "console")]
#[test]
fn console_is_served_with_a_strict_policy() {
    let mut env = Env::new("console", "    console: true");
    env.add_user("root", "admin", ADMIN_PW);
    env.start();
    let a = env.admin;
    let r = raw(
        a,
        &format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{a}\r\nConnection: close\r\n\r\n"),
    );
    assert_eq!(r.status, 302);
    assert_eq!(r.headers["location"], "/console/");
    let r = request(a, "GET", "/console/", &[], None);
    assert_eq!(r.status, 200);
    let html = String::from_utf8_lossy(&r.body).into_owned();
    assert!(
        html.contains("<div id=\"app\">") && !html.contains("<script>"),
        "no inline script"
    );
    let csp = &r.headers["content-security-policy"];
    for d in [
        "default-src 'none'",
        "script-src 'self'",
        "frame-ancestors 'none'",
        "connect-src 'self'",
    ] {
        assert!(csp.contains(d), "{csp}");
    }
    assert!(!csp.contains("unsafe"), "{csp}");
    assert_eq!(r.headers["cache-control"], "no-store");
    // Client-side routes load the app; unknown files are 404.
    assert_eq!(
        request(a, "GET", "/console/upstreams?pool=web", &[], None).status,
        200
    );
    assert_eq!(
        request(a, "GET", "/console/missing.js", &[], None).status,
        404
    );
    // Hashed assets: immutable, gzip when accepted.
    let js = html
        .split("src=\"")
        .filter_map(|s| s.split('"').next())
        .find(|s| s.ends_with(".js") && s.contains("/assets/"))
        .expect("module script");
    let r = request(a, "GET", js, &[("Accept-Encoding", "gzip")], None);
    assert_eq!(r.status, 200);
    assert!(r.headers["cache-control"].contains("immutable"));
    assert_eq!(r.headers["content-encoding"], "gzip");
    assert!(r.headers["content-type"].starts_with("text/javascript"));
    assert_eq!(
        request(a, "GET", &format!("{js}.map"), &[], None).status,
        404
    );
    // The same Host rule as the API.
    let r = raw(
        a,
        "GET /console/ HTTP/1.1\r\nHost: rebinding.example\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(r.status, 421);
    assert_eq!(
        request(a, "POST", "/console/", &[], Some(&json!({}))).status,
        405
    );
    // Legacy endpoints are unaffected.
    assert_eq!(request(a, "GET", "/healthz", &[], None).status, 200);
}

#[cfg(feature = "console")]
#[test]
fn console_off_serves_nothing() {
    let (env, _) = started("consoleoff", "");
    let a = env.admin;
    assert_eq!(request(a, "GET", "/console/", &[], None).status, 404);
    let r = raw(
        a,
        &format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{a}\r\nConnection: close\r\n\r\n"),
    );
    assert_eq!(r.status, 404);
}

#[test]
fn own_sessions_users_activity_and_audit_filters() {
    let (env, b) = started("consoleapi", "");
    let a = env.admin;
    let other = Browser::login(a, "root", ADMIN_PW);
    // Wrong password: an audit record with outcome `failed`.
    let r = request(
        a,
        "POST",
        "/api/v1/auth/login",
        &[],
        Some(&json!({"username": "root", "password": "wrong password!"})),
    );
    assert_eq!(r.status, 401);

    let list = b.get("/api/v1/auth/sessions").json();
    let sessions = list["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2);
    let current: Vec<_> = sessions.iter().filter(|s| s["current"] == true).collect();
    assert_eq!(current.len(), 1, "exactly one is this request's session");
    let mine = current[0]["id"].as_i64().unwrap();
    let theirs = sessions.iter().find(|s| s["current"] == false).unwrap()["id"]
        .as_i64()
        .unwrap();
    assert!(sessions[0].get("client_ip").is_some() && sessions[0].get("user_agent").is_some());

    // The session in use is ended by signing out, not from the list.
    let r = b.send(
        "DELETE",
        &format!("/api/v1/auth/sessions/{mine}"),
        &json!({}),
        &[],
    );
    assert_eq!(r.status, 409);
    // Without the CSRF token, nothing happens.
    let r = request(
        a,
        "DELETE",
        &format!("/api/v1/auth/sessions/{theirs}"),
        &[("Cookie", &b.cookie)],
        None,
    );
    assert_eq!(r.status, 403);
    let r = b.send(
        "DELETE",
        &format!("/api/v1/auth/sessions/{theirs}"),
        &json!({}),
        &[],
    );
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(
        other.get("/api/v1/status").status,
        401,
        "the other session ended"
    );
    let r = b.send(
        "DELETE",
        &format!("/api/v1/auth/sessions/{theirs}"),
        &json!({}),
        &[],
    );
    assert_eq!(r.status, 404, "already ended");
    assert_eq!(
        b.get("/api/v1/auth/sessions").json()["sessions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Tokens have no sessions.
    let t = b
        .send(
            "POST",
            "/api/v1/tokens",
            &json!({"name": "ci", "role": "viewer"}),
            &[],
        )
        .json()["token"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        bearer(a, "GET", "/api/v1/auth/sessions", &t, None, &[]).status,
        400
    );

    let users = b.get("/api/v1/users").json();
    let root = &users["users"][0];
    assert_eq!(root["sessions"], 1);
    assert!(root["last_sign_in"].as_i64().unwrap() > 0);

    // Audit filters, decoded from the query string.
    let failed = b.get("/api/v1/audit?outcome=not_ok").json();
    let failed = failed["audit"].as_array().unwrap();
    assert!(!failed.is_empty() && failed.iter().all(|r| r["outcome"] != "ok"));
    let family = b.get("/api/v1/audit?action=auth&actor=root").json();
    assert!(family["audit"].as_array().unwrap().iter().all(|r| {
        r["action"].as_str().unwrap().starts_with("auth.") && r["actor_name"] == "root"
    }));
    let text = b.get("/api/v1/audit?q=session_revoke").json();
    assert_eq!(text["audit"].as_array().unwrap().len(), 1);
    let none = b.get("/api/v1/audit?q=no%20such%25thing").json();
    assert!(none["audit"].as_array().unwrap().is_empty());
    let future = b.get("/api/v1/audit?since=99999999999").json();
    assert!(future["audit"].as_array().unwrap().is_empty());
    assert_eq!(b.get("/api/v1/audit?outcome=maybe").status, 400);
    assert_eq!(b.get("/api/v1/audit?since=yesterday").status, 400);
    let actors = b.get("/api/v1/audit/actors").json();
    assert!(
        actors["actors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x == "root")
    );
    // Viewers cannot read the audit log or its actors.
    assert_eq!(
        bearer(a, "GET", "/api/v1/audit/actors", &t, None, &[]).status,
        403
    );
}

#[test]
fn status_details_and_traffic_summary() {
    let (env, b) = started("summary", "");
    let s = b.get("/api/v1/status").json();
    assert!(s["hostname"].is_string());
    let site = &s["sites"][0];
    for key in [
        "force_https",
        "hsts",
        "max_body",
        "read_timeout_seconds",
        "certificate",
        "cache_settings",
    ] {
        assert!(site.get(key).is_some(), "site lacks {key}: {site}");
    }
    let pool = &s["upstreams"][0];
    for key in ["hash_key", "health_check", "passive"] {
        assert!(pool.get(key).is_some(), "pool lacks {key}: {pool}");
    }
    let backend = &pool["backends"][0];
    for key in ["ejected_ms", "tls", "requests", "failures"] {
        assert!(backend.get(key).is_some(), "backend lacks {key}: {backend}");
    }
    assert!(s["cache"]["lock_timeout_seconds"].is_number());
    // The summary exists without the console too (empty: nothing samples it).
    let m = b.get("/api/v1/metrics/summary");
    assert_eq!(m.status, 200);
    let m = m.json();
    assert_eq!(m["point_seconds"], 60);
    assert!(m["points"].is_array() && m["blocked"].is_array());
    assert_eq!(
        request(env.admin, "GET", "/api/v1/metrics/summary", &[], None).status,
        401
    );
}

// ---------------------------------------------------------------------------------------
// Single sign-on: a provider in the test process (discovery, JWKS, token endpoint that
// checks client authentication and PKCE), and conduit as the relying party.

mod idp {
    use super::*;
    use base64::Engine;
    use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
    use openssl::hash::MessageDigest;
    use openssl::pkey::{PKey, Private};
    use openssl::rsa::Rsa;
    use openssl::sign::Signer;
    use std::sync::{Arc, Mutex};

    pub const CLIENT: &str = "conduit";
    pub const SECRET: &str = "s3cret value";

    /// What the next token gets wrong.
    #[derive(Default, Clone)]
    pub struct Tamper {
        pub issuer: Option<String>,
        pub aud: Option<Value>,
        pub nonce: Option<String>,
        pub exp_in: Option<i64>,
        pub alg_none: bool,
        pub bad_signature: bool,
        pub unpublished_key: bool,
    }

    pub struct Grant {
        nonce: String,
        challenge: String,
        redirect_uri: String,
        claims: Value,
    }

    pub struct State {
        /// Published keys; `signing` names the one that signs.
        pub keys: Vec<(String, PKey<Private>)>,
        pub signing: String,
        pub grants: HashMap<String, Grant>,
        pub tamper: Tamper,
        pub up: bool,
        pub jwks_fetches: usize,
        pub token_requests: usize,
    }

    pub struct Idp {
        pub port: u16,
        pub state: Arc<Mutex<State>>,
    }

    pub fn b64(b: &[u8]) -> String {
        URL_SAFE_NO_PAD.encode(b)
    }

    pub fn rsa_key() -> PKey<Private> {
        PKey::from_rsa(Rsa::generate(2048).unwrap()).unwrap()
    }

    fn form_decode(s: &str) -> String {
        let b = s.as_bytes();
        let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
        let mut out = Vec::new();
        let mut i = 0;
        while i < b.len() {
            match (
                b[i],
                b.get(i + 1).and_then(|&c| hex(c)),
                b.get(i + 2).and_then(|&c| hex(c)),
            ) {
                (b'%', Some(h), Some(l)) => {
                    out.push(h << 4 | l);
                    i += 3;
                }
                (b'+', _, _) => {
                    out.push(b' ');
                    i += 1;
                }
                (c, _, _) => {
                    out.push(c);
                    i += 1;
                }
            }
        }
        String::from_utf8(out).unwrap()
    }

    pub fn params(query: &str) -> HashMap<String, String> {
        query
            .split('&')
            .filter_map(|kv| kv.split_once('='))
            .map(|(k, v)| (form_decode(k), form_decode(v)))
            .collect()
    }

    impl Idp {
        pub fn start() -> Idp {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let state = Arc::new(Mutex::new(State {
                keys: vec![("k1".into(), rsa_key())],
                signing: "k1".into(),
                grants: HashMap::new(),
                tamper: Tamper::default(),
                up: true,
                jwks_fetches: 0,
                token_requests: 0,
            }));
            let st = state.clone();
            thread::spawn(move || {
                for conn in listener.incoming() {
                    let Ok(mut c) = conn else { continue };
                    let _ = c.set_read_timeout(Some(Duration::from_secs(5)));
                    let st = st.clone();
                    thread::spawn(move || serve(&mut c, port, &st));
                }
            });
            Idp { port, state }
        }

        pub fn issuer(&self) -> String {
            format!("http://127.0.0.1:{}", self.port)
        }

        /// The provider's authorization endpoint after the person signed in: a code for these
        /// claims, checked like a provider would check the request.
        pub fn authorize(&self, location: &str, claims: Value) -> (String, String) {
            let (endpoint, query) = location.split_once('?').expect("query");
            assert_eq!(endpoint, format!("{}/authorize", self.issuer()));
            let p = params(query);
            assert_eq!(p["response_type"], "code");
            assert_eq!(p["client_id"], CLIENT);
            assert_eq!(p["code_challenge_method"], "S256");
            assert!(
                p["scope"].split(' ').any(|s| s == "openid"),
                "{}",
                p["scope"]
            );
            for k in ["state", "nonce", "code_challenge", "redirect_uri"] {
                assert!(p.get(k).is_some_and(|v| !v.is_empty()), "no {k}");
            }
            let mut r = [0u8; 12];
            openssl::rand::rand_bytes(&mut r).unwrap();
            let code = format!("code-{}", b64(&r));
            self.state.lock().unwrap().grants.insert(
                code.clone(),
                Grant {
                    nonce: p["nonce"].clone(),
                    challenge: p["code_challenge"].clone(),
                    redirect_uri: p["redirect_uri"].clone(),
                    claims,
                },
            );
            (code, p["state"].clone())
        }
    }

    fn reply(c: &mut TcpStream, status: u16, body: &Value) {
        let b = body.to_string();
        let _ = write!(
            c,
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
            b.len()
        );
    }

    fn serve(c: &mut TcpStream, port: u16, st: &Arc<Mutex<State>>) {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let head_end = loop {
            match c.read(&mut tmp) {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
            }
            if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break p;
            }
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
        let len: usize = head
            .lines()
            .find_map(|l| {
                l.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .map(|v| v.trim().parse().unwrap_or(0))
            })
            .unwrap_or(0);
        while buf.len() < head_end + 4 + len {
            match c.read(&mut tmp) {
                Ok(0) | Err(_) => break,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
            }
        }
        let body = String::from_utf8_lossy(&buf[head_end + 4..]).to_string();
        if !st.lock().unwrap().up {
            return; // An outage: the connection closes without an answer.
        }
        let line = head.lines().next().unwrap_or_default().to_string();
        let path = line.split(' ').nth(1).unwrap_or("/").to_string();
        let issuer = format!("http://127.0.0.1:{port}");
        match path.split('?').next().unwrap() {
            "/.well-known/openid-configuration" => reply(
                c,
                200,
                &json!({
                    "issuer": issuer,
                    "authorization_endpoint": format!("{issuer}/authorize"),
                    "token_endpoint": format!("{issuer}/token"),
                    "jwks_uri": format!("{issuer}/jwks"),
                    "userinfo_endpoint": format!("{issuer}/userinfo"),
                    "end_session_endpoint": format!("{issuer}/logout"),
                    "code_challenge_methods_supported": ["S256"],
                    "id_token_signing_alg_values_supported": ["RS256"],
                }),
            ),
            "/jwks" => {
                let mut s = st.lock().unwrap();
                s.jwks_fetches += 1;
                let keys: Vec<Value> = s
                    .keys
                    .iter()
                    .map(|(kid, k)| {
                        let r = k.rsa().unwrap();
                        json!({ "kty": "RSA", "use": "sig", "alg": "RS256", "kid": kid,
                                "n": b64(&r.n().to_vec()), "e": b64(&r.e().to_vec()) })
                    })
                    .collect();
                reply(c, 200, &json!({ "keys": keys }));
            }
            "/token" => {
                let auth = head
                    .lines()
                    .find_map(|l| {
                        l.strip_prefix("Authorization: Basic ")
                            .or_else(|| l.strip_prefix("authorization: Basic "))
                    })
                    .map(|v| String::from_utf8(STANDARD.decode(v.trim()).unwrap()).unwrap());
                let ok_client =
                    auth.as_deref()
                        .and_then(|a| a.split_once(':'))
                        .is_some_and(|(id, secret)| {
                            form_decode(id) == CLIENT && form_decode(secret) == SECRET
                        });
                if !ok_client {
                    return reply(c, 401, &json!({ "error": "invalid_client" }));
                }
                let p = params(&body);
                let mut s = st.lock().unwrap();
                s.token_requests += 1;
                let Some(g) = p.get("code").and_then(|code| s.grants.remove(code)) else {
                    return reply(
                        c,
                        400,
                        &json!({ "error": "invalid_grant", "error_description": "unknown or used code" }),
                    );
                };
                let pkce = b64(&openssl::sha::sha256(
                    p.get("code_verifier").map_or("", String::as_str).as_bytes(),
                ));
                if p.get("grant_type").map(String::as_str) != Some("authorization_code")
                    || p.get("redirect_uri") != Some(&g.redirect_uri)
                    || pkce != g.challenge
                {
                    return reply(
                        c,
                        400,
                        &json!({ "error": "invalid_grant", "error_description": "redirect_uri or PKCE mismatch" }),
                    );
                }
                let t = s.tamper.clone();
                let now = super::store::now();
                let mut claims = json!({
                    "iss": t.issuer.clone().unwrap_or(issuer.clone()),
                    "aud": t.aud.clone().unwrap_or(json!(CLIENT)),
                    "nonce": t.nonce.clone().unwrap_or(g.nonce.clone()),
                    "iat": now,
                    "exp": now + t.exp_in.unwrap_or(300),
                });
                for (k, v) in g.claims.as_object().unwrap() {
                    claims[k] = v.clone();
                }
                let access = "access-token-1";
                // at_hash for RS256: left half of SHA-256.
                claims["at_hash"] = json!(b64(&openssl::sha::sha256(access.as_bytes())[..16]));
                let (kid, key) = if t.unpublished_key {
                    ("k-unpublished".to_string(), rsa_key())
                } else {
                    let k = s.keys.iter().find(|(k, _)| *k == s.signing).unwrap();
                    (k.0.clone(), k.1.clone())
                };
                let alg = if t.alg_none { "none" } else { "RS256" };
                let input = format!(
                    "{}.{}",
                    b64(json!({ "alg": alg, "kid": kid, "typ": "JWT" })
                        .to_string()
                        .as_bytes()),
                    b64(claims.to_string().as_bytes())
                );
                let mut sig = if t.alg_none {
                    Vec::new()
                } else {
                    let mut signer = Signer::new(MessageDigest::sha256(), &key).unwrap();
                    signer.update(input.as_bytes()).unwrap();
                    signer.sign_to_vec().unwrap()
                };
                if t.bad_signature {
                    sig[10] ^= 0xff;
                }
                s.tamper = Tamper::default();
                drop(s);
                reply(
                    c,
                    200,
                    &json!({ "access_token": access, "token_type": "Bearer", "expires_in": 300,
                             "id_token": format!("{input}.{}", b64(&sig)) }),
                );
            }
            _ => reply(c, 404, &json!({ "error": "not_found" })),
        }
    }
}

/// The OIDC part of a management section.
fn oidc_extra(idp: &idp::Idp, admin: u16, more: &str) -> String {
    format!(
        "    oidc:\n      issuer: \"{}\"\n      client_id: {}\n      client_secret: \"{}\"\n      redirect_url: \"http://127.0.0.1:{admin}/api/v1/auth/oidc/callback\"\n      roles: {{ claim: groups, admin: [conduit-admins], viewer: [conduit-viewers] }}\n      label: Example IdP\n{more}",
        idp.issuer(),
        idp::CLIENT,
        idp::SECRET
    )
}

fn sso_env(name: &str, idp: &idp::Idp, more: &str) -> Env {
    let mut env = Env::new(name, "");
    let extra = oidc_extra(idp, env.admin, more);
    std::fs::write(&env.cfg, env.config(&extra, &site("alpha", "alpha"))).unwrap();
    env.add_user("root", "admin", ADMIN_PW);
    env.start();
    env
}

fn cookie_value(set_cookie: &str, name: &str) -> Option<String> {
    set_cookie
        .split(", ")
        .find_map(|c| c.strip_prefix(&format!("{name}=")))
        .map(|v| v.split(';').next().unwrap().to_string())
}

/// One sign-in through the provider for `claims`; the callback's answer and the binding.
fn sso(admin: u16, idp: &idp::Idp, claims: Value) -> (Resp, String, String) {
    let start = request(
        admin,
        "GET",
        "/api/v1/auth/oidc/start?return=/console/sites",
        &[],
        None,
    );
    assert_eq!(
        start.status,
        302,
        "{}",
        String::from_utf8_lossy(&start.body)
    );
    let location = start.headers["location"].clone();
    let set = start.headers.get("set-cookie").cloned().unwrap_or_default();
    assert!(
        set.contains("HttpOnly") && set.contains("SameSite=Lax"),
        "{set}"
    );
    let binding = cookie_value(&set, "conduit_oidc").expect("binding cookie");
    let (code, state) = idp.authorize(&location, claims);
    let path = format!("/api/v1/auth/oidc/callback?code={code}&state={state}");
    let cb = request(
        admin,
        "GET",
        &path,
        &[("Cookie", &format!("conduit_oidc={binding}"))],
        None,
    );
    (cb, path, binding)
}

fn sso_session(cb: &Resp) -> String {
    assert_eq!(cb.status, 302);
    assert_eq!(cb.headers["location"], "/console/sites", "{:?}", cb.headers);
    let set = &cb.headers["set-cookie"];
    assert!(set.contains("SameSite=Strict"), "{set}");
    assert!(set.contains("conduit_oidc=;"), "binding cleared: {set}");
    format!(
        "conduit_session={}",
        cookie_value(set, "conduit_session").expect("session")
    )
}

fn sso_error(cb: &Resp) -> String {
    assert_eq!(cb.status, 302, "{}", String::from_utf8_lossy(&cb.body));
    let loc = &cb.headers["location"];
    assert!(
        !cb.headers
            .get("set-cookie")
            .is_some_and(|s| s.contains("conduit_session=cds_"))
    );
    loc.strip_prefix("/console/?sso_error=")
        .unwrap_or_else(|| panic!("{loc}"))
        .to_string()
}

fn who(admin: u16, cookie: &str) -> Value {
    request(
        admin,
        "GET",
        "/api/v1/auth/session",
        &[("Cookie", cookie)],
        None,
    )
    .json()
}

#[test]
fn password_sign_in_can_be_turned_off_or_limited_to_loopback() {
    let idp = idp::Idp::start();
    // Password sign-in on: a password session and an API token exist.
    let mut env = Env::new("pwlogin", "");
    let admin = env.admin;
    let oidc = oidc_extra(&idp, admin, "");
    std::fs::write(&env.cfg, env.config(&oidc, &site("alpha", "alpha"))).unwrap();
    env.add_user("root", "admin", ADMIN_PW);
    env.start();
    let before = Browser::login(admin, "root", ADMIN_PW);
    assert_eq!(before.get("/api/v1/status").status, 200);
    let (ok, token, err) = env.manage(
        &["token", "create", "--name", "ci", "--role", "viewer"],
        None,
    );
    assert!(ok, "{err}");
    let token = token.trim().to_string();

    // Single sign-on only.
    env.stop();
    let off = format!("    password_login: false\n{oidc}");
    std::fs::write(&env.cfg, env.config(&off, &site("alpha", "alpha"))).unwrap();
    env.start();
    let anon = request(admin, "GET", "/api/v1/auth/session", &[], None).json();
    assert_eq!(
        (
            anon["authenticated"].as_bool(),
            anon["password_login"].as_bool()
        ),
        (Some(false), Some(false))
    );
    let r = request(
        admin,
        "POST",
        "/api/v1/auth/login",
        &[],
        Some(&json!({"username": "root", "password": ADMIN_PW})),
    );
    assert_eq!(r.status, 403);
    assert_eq!(r.json()["error"]["code"], "password_login_disabled");
    // A password session from before counts no more, here or on /status.
    assert_eq!(before.get("/api/v1/status").status, 401);
    assert_eq!(before.get("/status").status, 401);
    assert_eq!(
        before.get("/api/v1/auth/session").json()["authenticated"],
        false
    );
    // Tokens and single sign-on are not affected.
    assert_eq!(
        bearer(admin, "GET", "/api/v1/status", &token, None, &[]).status,
        200
    );
    let alice =
        json!({ "sub": "u-alice", "preferred_username": "alice", "groups": ["conduit-admins"] });
    let (cb, _, _) = sso(admin, &idp, alice);
    let cookie = sso_session(&cb);
    assert_eq!(who(admin, &cookie)["role"], "admin");
    // The refused attempt is in the audit log.
    let audit = request(
        admin,
        "GET",
        "/api/v1/audit?action=auth.login&outcome=denied",
        &[("Cookie", &cookie)],
        None,
    )
    .json();
    assert!(
        audit["audit"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["detail"]["reason"]
                .as_str()
                .is_some_and(|r| r.contains("password sign-in"))),
        "{audit}"
    );
    env.stop();

    // Turning it off without a provider, or a value conduit does not know, is refused.
    let check = |text: String| {
        std::fs::write(&env.cfg, text).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_conduit"))
            .die_with_tests()
            .args(["check", "-c"])
            .arg(&env.cfg)
            .output()
            .unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stderr).to_string(),
        )
    };
    let (ok, err) = check(env.config("    password_login: false\n", &site("alpha", "alpha")));
    assert!(
        !ok && err.contains("password_login: false needs oidc"),
        "{err}"
    );
    let (ok, err) = check(env.config("    password_login: sometimes\n", &site("alpha", "alpha")));
    assert!(!ok && err.contains("true, false or loopback"), "{err}");

    // Loopback only: this test's client is on loopback, so the form works (and is offered).
    std::fs::write(
        &env.cfg,
        env.config("    password_login: loopback\n", &site("alpha", "alpha")),
    )
    .unwrap();
    env.start();
    let anon = request(admin, "GET", "/api/v1/auth/session", &[], None).json();
    assert_eq!(anon["password_login"], true);
    let b = Browser::login(admin, "root", ADMIN_PW);
    assert_eq!(b.get("/api/v1/status").status, 200);
}

#[test]
fn single_sign_on_roles_bindings_and_refusals() {
    let idp = idp::Idp::start();
    let env = sso_env("sso", &idp, "      provider_logout: true\n");
    let admin = env.admin;
    let anon = request(admin, "GET", "/api/v1/auth/session", &[], None).json();
    assert_eq!(anon["sso"]["label"], "Example IdP");

    // An administrator by group.
    let alice = json!({ "sub": "u-alice", "preferred_username": "alice", "groups": ["staff", "conduit-admins"] });
    let (cb, replay, binding) = sso(admin, &idp, alice.clone());
    let cookie = sso_session(&cb);
    let me = who(admin, &cookie);
    assert_eq!(
        (
            me["name"].as_str(),
            me["role"].as_str(),
            me["sso"].as_bool()
        ),
        (Some("alice"), Some("admin"), Some(true))
    );

    // The same callback again: the sign-in is used up.
    let again = request(
        admin,
        "GET",
        &replay,
        &[("Cookie", &format!("conduit_oidc={binding}"))],
        None,
    );
    assert_eq!(sso_error(&again), "expired");

    // Another browser presenting someone's callback URL (no binding cookie).
    let start = request(admin, "GET", "/api/v1/auth/oidc/start", &[], None);
    let (code, state) = idp.authorize(&start.headers["location"], alice.clone());
    let stolen = request(
        admin,
        "GET",
        &format!("/api/v1/auth/oidc/callback?code={code}&state={state}"),
        &[("Cookie", "conduit_oidc=someone-else")],
        None,
    );
    assert_eq!(sso_error(&stolen), "expired");

    // The role follows the provider's groups at every sign-in; the account stays the same.
    let (cb, _, _) = sso(
        admin,
        &idp,
        json!({ "sub": "u-alice", "preferred_username": "alice", "groups": ["conduit-viewers"] }),
    );
    let viewer_cookie = sso_session(&cb);
    assert_eq!(who(admin, &viewer_cookie)["role"], "viewer");
    // …and the earlier session reads the new role too.
    assert_eq!(who(admin, &cookie)["role"], "viewer");

    // A name already taken by a local account never takes it over.
    env.add_user("bob", "viewer", VIEWER_PW);
    let (cb, _, _) = sso(
        admin,
        &idp,
        json!({ "sub": "u-bob", "preferred_username": "bob", "groups": ["conduit-viewers"] }),
    );
    let bob2 = sso_session(&cb);
    assert_eq!(who(admin, &bob2)["name"], "bob-2");
    Browser::login(admin, "bob", VIEWER_PW);
    // A provider account has no password here.
    let r = request(
        admin,
        "POST",
        "/api/v1/auth/login",
        &[],
        Some(&json!({"username": "bob-2", "password": "anything at all"})),
    );
    assert_eq!(r.status, 401);

    // No matching group: refused, and the account's open sessions end.
    let (cb, _, _) = sso(
        admin,
        &idp,
        json!({ "sub": "u-alice", "preferred_username": "alice", "groups": ["guests"] }),
    );
    assert_eq!(sso_error(&cb), "no_role");
    assert_eq!(who(admin, &viewer_cookie)["authenticated"], false);

    // Tokens that must not pass.
    let cases: Vec<(&str, idp::Tamper)> = vec![
        (
            "issuer",
            idp::Tamper {
                issuer: Some("http://evil.test".into()),
                ..Default::default()
            },
        ),
        (
            "audience",
            idp::Tamper {
                aud: Some(json!("someone-else")),
                ..Default::default()
            },
        ),
        (
            "authorized party",
            idp::Tamper {
                aud: Some(json!(["conduit", "other"])),
                ..Default::default()
            },
        ),
        (
            "nonce",
            idp::Tamper {
                nonce: Some("replayed".into()),
                ..Default::default()
            },
        ),
        (
            "expired",
            idp::Tamper {
                exp_in: Some(-600),
                ..Default::default()
            },
        ),
        (
            "not accepted",
            idp::Tamper {
                alg_none: true,
                ..Default::default()
            },
        ),
        (
            "signature",
            idp::Tamper {
                bad_signature: true,
                ..Default::default()
            },
        ),
        (
            "key",
            idp::Tamper {
                unpublished_key: true,
                ..Default::default()
            },
        ),
    ];
    let root = Browser::login(admin, "root", ADMIN_PW);
    for (why, tamper) in cases {
        idp.state.lock().unwrap().tamper = tamper;
        let (cb, _, _) = sso(admin, &idp, alice.clone());
        assert_eq!(sso_error(&cb), "invalid", "{why}");
        let audit = root
            .get("/api/v1/audit?action=auth.login&outcome=failed&limit=1")
            .json();
        let reason = audit["audit"][0]["detail"]["reason"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        assert!(reason.contains(why), "{why}: {reason}");
    }

    // The provider refusing (the person cancelled).
    let start = request(admin, "GET", "/api/v1/auth/oidc/start", &[], None);
    let binding = cookie_value(&start.headers["set-cookie"], "conduit_oidc").unwrap();
    let state = idp::params(start.headers["location"].split_once('?').unwrap().1)["state"].clone();
    let denied = request(
        admin,
        "GET",
        &format!("/api/v1/auth/oidc/callback?error=access_denied&state={state}"),
        &[("Cookie", &format!("conduit_oidc={binding}"))],
        None,
    );
    assert_eq!(sso_error(&denied), "denied");

    // Role and password of a provider account are the provider's; disabling works here.
    let (cb, _, _) = sso(admin, &idp, alice.clone());
    let alice_cookie = sso_session(&cb);
    let users = root.get("/api/v1/users").json();
    let alice_id = users["users"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["username"] == "alice")
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    assert_eq!(
        users["users"]
            .as_array()
            .unwrap()
            .iter()
            .find(|u| u["username"] == "alice")
            .unwrap()["kind"],
        "oidc"
    );
    let r = root.send(
        "PATCH",
        &format!("/api/v1/users/{alice_id}"),
        &json!({"role": "viewer"}),
        &[],
    );
    assert_eq!(
        (r.status, r.json()["error"]["code"].as_str()),
        (409, Some("sso_account"))
    );
    let csrf = who(admin, &alice_cookie)["csrf_token"]
        .as_str()
        .unwrap()
        .to_string();
    let r = request(
        admin,
        "POST",
        "/api/v1/auth/password",
        &[("Cookie", &alice_cookie), ("X-CSRF-Token", &csrf)],
        Some(&json!({"current_password": "x", "new_password": "a new long password"})),
    );
    assert_eq!(r.status, 409);
    // Signing out names the provider's end-session endpoint.
    let r = request(
        admin,
        "POST",
        "/api/v1/auth/logout",
        &[("Cookie", &alice_cookie), ("X-CSRF-Token", &csrf)],
        Some(&json!({})),
    );
    let url = r.json()["logout_url"].as_str().unwrap().to_string();
    assert!(
        url.starts_with(&format!(
            "{}/logout?client_id=conduit&id_token_hint=ey",
            idp.issuer()
        )),
        "{url}"
    );
    assert!(
        url.ends_with(&format!(
            "&post_logout_redirect_uri=http%3A%2F%2F127.0.0.1%3A{admin}%2Fconsole%2F"
        )),
        "{url}"
    );
    let r = root.send(
        "PATCH",
        &format!("/api/v1/users/{alice_id}"),
        &json!({"disabled": true}),
        &[],
    );
    assert_eq!(r.status, 200);
    let (cb, _, _) = sso(admin, &idp, alice.clone());
    assert_eq!(sso_error(&cb), "disabled");

    // Every outcome is in the audit log, bound to issuer and subject.
    let ok = root
        .get("/api/v1/audit?action=auth.login&outcome=ok")
        .json();
    assert!(
        ok["audit"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["target"] == format!("oidc:{}#u-alice", idp.issuer())
                && a["detail"]["method"] == "oidc")
    );
    let denied = root
        .get("/api/v1/audit?action=auth.login&outcome=denied")
        .json();
    let reasons: Vec<String> = denied["audit"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|a| a["detail"]["reason"].as_str().map(str::to_string))
        .collect();
    assert!(
        reasons.iter().any(|r| r.contains("no role"))
            && reasons.iter().any(|r| r.contains("disabled")),
        "{reasons:?}"
    );
}

#[test]
fn single_sign_on_outage_assurance_and_key_rotation() {
    let idp = idp::Idp::start();
    idp.state.lock().unwrap().up = false;
    let env = sso_env("sso-keys", &idp, "      require_amr: [mfa, hwk]\n");
    let admin = env.admin;
    // The provider is down: SSO says so, local accounts keep working.
    let r = request(admin, "GET", "/api/v1/auth/oidc/start", &[], None);
    assert_eq!(r.status, 302);
    assert_eq!(r.headers["location"], "/console/?sso_error=provider");
    Browser::login(admin, "root", ADMIN_PW);
    idp.state.lock().unwrap().up = true;

    // Multi-factor required: a password-only sign-in is refused, one with mfa passes.
    let carol = |amr: Value| json!({ "sub": "u-carol", "preferred_username": "carol", "groups": ["conduit-admins"], "amr": amr });
    let (cb, _, _) = sso(admin, &idp, carol(json!(["pwd"])));
    assert_eq!(sso_error(&cb), "assurance");
    let (cb, _, _) = sso(admin, &idp, carol(json!(["pwd", "mfa"])));
    sso_session(&cb);
    let fetched = idp.state.lock().unwrap().jwks_fetches;
    assert_eq!(fetched, 1);

    // The provider rotates its key: a token signed by a key the cache lacks makes conduit
    // fetch the keys again (not more often than every 30 s).
    {
        let mut s = idp.state.lock().unwrap();
        s.keys = vec![("k2".into(), idp::rsa_key())];
        s.signing = "k2".into();
    }
    let (cb, _, _) = sso(admin, &idp, carol(json!(["mfa"])));
    assert_eq!(sso_error(&cb), "invalid", "within 30 s of the last fetch");
    thread::sleep(Duration::from_secs(31));
    let (cb, _, _) = sso(admin, &idp, carol(json!(["mfa"])));
    sso_session(&cb);
    assert_eq!(idp.state.lock().unwrap().jwks_fetches, 2);
}

// ---------------------------------------------------------------------------------------
// Structured edits: the forms' schema, field values, patches through the API and the CLI.

#[test]
fn structured_upstream_targets_patch_the_owning_configuration() {
    let mut env = Env::new("upstream-target", "");
    let sites = r#"  - id: app.test
    hosts: [app.test]
    upstream:
      backends: [http://127.0.0.1:1]
      health_check: { type: tcp, interval: 20s }
    plugins:
      - headers: { response: { set: { X-Test: kept } } }
      - rules:
          - match: { path: { prefix: /api } }
            action:
              proxy:
                upstream: http://127.0.0.1:2
  - id: url
    hosts: [url.test]
    upstream: http://127.0.0.1:3
  - id: named
    hosts: [named.test]
    upstream: api.v1
"#;
    let document = format!(
        "{}upstreams:\n  api.v1: {{ backends: [http://127.0.0.1:4] }}\n",
        env.config("", sites)
    );
    std::fs::write(&env.cfg, &document).unwrap();
    env.add_user("root", "admin", ADMIN_PW);
    env.add_user("bob", "viewer", VIEWER_PW);
    env.start();
    let b = Browser::login(env.admin, "root", ADMIN_PW);
    let viewer = Browser::login(env.admin, "bob", VIEWER_PW);
    assert_eq!(
        request(
            env.admin,
            "GET",
            "/api/v1/config/upstream?name=api.v1",
            &[],
            None
        )
        .status,
        401
    );
    assert_eq!(b.get("/api/v1/config/upstream").status, 400);
    assert_eq!(
        b.get("/api/v1/config/upstream?name=site%3Anamed").status,
        404
    );
    assert_eq!(
        b.get("/api/v1/config/upstream?name=site%3Aapp.test%3Arule0.1")
            .status,
        404
    );
    for (name, kind, expected, value) in [
        (
            "api.v1",
            "named",
            r#"upstreams["api.v1"]"#,
            json!({"backends": ["http://127.0.0.1:14"]}),
        ),
        (
            "site%3Aapp.test",
            "site",
            "sites[id=app.test].upstream",
            json!({"backends": ["http://127.0.0.1:11"]}),
        ),
        (
            "site%3Aapp.test%3Arule2.1",
            "rule",
            "sites[id=app.test].plugins[1].rules[0].action.proxy.upstream",
            json!({"backends": ["http://127.0.0.1:12"]}),
        ),
        (
            "site%3Aurl",
            "site",
            "sites[id=url].upstream",
            json!({"backends": ["http://127.0.0.1:13"]}),
        ),
    ] {
        let response = viewer.get(&format!("/api/v1/config/upstream?name={name}"));
        assert_eq!(response.status, 200, "{:?}", response);
        let target = response.json();
        let rev = target["revision"].as_i64().unwrap();
        assert_eq!(target["target"]["kind"], kind);
        assert_eq!(target["target"]["path"], expected);
        assert_eq!(target["target"]["removable"], kind == "named");
        // Object pools receive field edits; URL shorthand is replaced as a complete pool.
        let op = if target["target"]["value"].is_object() {
            json!({"op": "set", "path": format!("{expected}.backends"), "value": value["backends"]})
        } else {
            json!({"op": "set", "path": expected, "value": value})
        };
        let preview = viewer.send(
            "POST",
            "/api/v1/config/patch",
            &json!({"base_revision": rev, "ops": [op]}),
            &[],
        );
        assert_eq!(preview.status, 200, "{:?}", preview);
        let result = b.apply(
            rev,
            preview.json()["document"].as_str().unwrap(),
            &format!("target-{kind}-{name}"),
        );
        assert_eq!(result.status, 200, "{:?}", result);
        assert_eq!(result.json()["operation"]["state"], "active");
        let file = env.file();
        assert!(file.contains("health_check: { type: tcp, interval: 20s }"));
        assert!(file.contains("X-Test: kept"));
        assert!(file.contains(ops_hash()) && file.contains("upstream-secret-value"));
        let stale = viewer.send(
            "POST",
            "/api/v1/config/patch",
            &json!({"base_revision": rev, "ops": [op]}),
            &[],
        );
        assert_eq!(stale.status, 409);
        assert_eq!(env.file(), file);
    }
}

#[test]
fn structured_edits_keep_comments_unknown_keys_and_secrets() {
    let (env, b) = started("patch", "");
    env.add_user("bob", "viewer", VIEWER_PW);
    let viewer = Browser::login(env.admin, "bob", VIEWER_PW);
    let schema = viewer.get("/api/v1/config/schema").json();
    let ids: Vec<&str> = schema["sections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["site", "upstream", "certificate"]);
    assert!(
        schema["sections"][0]["fields"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["key"] == "hsts")
    );

    let v = viewer
        .get("/api/v1/config/value?path=sites%5Bid%3Dalpha%5D.hosts")
        .json();
    assert_eq!(v["value"], json!(["alpha.test"]));
    let base = v["revision"].as_i64().unwrap();
    // The secret reads as its placeholder, never its value.
    let secret = b
        .get(
            "/api/v1/config/value?path=sites%5Bid%3Dguarded%5D.plugins%5B0%5D.basic_auth.users.ops",
        )
        .json();
    assert!(
        secret["value"].as_str().unwrap().starts_with("<redacted:"),
        "{secret}"
    );

    let ops = json!([
        { "op": "set", "path": "sites[id=alpha].hsts", "value": "max-age=63072000" },
        { "op": "set", "path": "sites[id=guarded].max_body_size", "value": "1m" },
        { "op": "append", "path": "sites", "value": { "id": "beta", "hosts": ["beta.test", "*.beta.test"], "upstream": "http://127.0.0.1:1" } },
    ]);
    // A viewer may preview an edit…
    let r = viewer.send(
        "POST",
        "/api/v1/config/patch",
        &json!({ "base_revision": base, "ops": ops }),
        &[],
    );
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let p = r.json();
    let doc = p["document"].as_str().unwrap().to_string();
    assert!(doc.starts_with("# managed by the e2e test\n"), "{doc}");
    assert!(
        doc.contains("<redacted:")
            && !doc.contains(ops_hash())
            && !doc.contains("upstream-secret-value")
    );
    assert_eq!(p["validation"]["changed"], true);
    let diff = p["validation"]["diff"].as_str().unwrap();
    assert!(
        diff.contains("+    hsts: max-age=63072000") && diff.contains("+  - id: beta"),
        "{diff}"
    );
    // …but not apply it.
    assert_eq!(viewer.apply(base, &doc, "k-viewer").status, 403);

    // An administrator applies the previewed document like any other.
    let r = b.apply(base, &doc, "k-patch");
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(r.json()["operation"]["state"], "active");
    let file = env.file();
    assert!(file.starts_with("# managed by the e2e test\n"));
    assert!(
        file.contains(ops_hash()) && file.contains("upstream-secret-value"),
        "secrets kept"
    );
    assert!(
        file.contains("    hsts: max-age=63072000\n")
            && file.contains("  - id: beta\n    hosts: [beta.test, \"*.beta.test\"]\n"),
        "{file}"
    );
    wait_until("beta serves", Duration::from_secs(10), || {
        env.site_body("beta.test").0 == 502
    });

    // Stale base, unknown item, bad path.
    let stale = b.send(
        "POST",
        "/api/v1/config/patch",
        &json!({ "base_revision": base, "ops": ops }),
        &[],
    );
    assert_eq!(
        (stale.status, stale.json()["error"]["code"].as_str()),
        (409, Some("conflict"))
    );
    let latest = b.get("/api/v1/config").json()["revision"].as_i64().unwrap();
    for (op, why) in [
        (
            json!({ "op": "set", "path": "sites[id=nope].hsts", "value": "x" }),
            "no item has id nope",
        ),
        (
            json!({ "op": "set", "path": "sites[", "value": "x" }),
            "bad path",
        ),
    ] {
        let r = b.send(
            "POST",
            "/api/v1/config/patch",
            &json!({ "base_revision": latest, "ops": [op] }),
            &[],
        );
        assert_eq!(r.status, 422);
        assert!(r.json()["error"]["message"].as_str().unwrap().contains(why));
    }
    // A value the configuration refuses is caught by validation, before anything applies.
    let r = b.send("POST", "/api/v1/config/patch", &json!({ "base_revision": latest, "ops": [{ "op": "set", "path": "sites[id=alpha].max_body_size", "value": "lots" }] }), &[]);
    assert_eq!(
        (r.status, r.json()["error"]["code"].as_str()),
        (422, Some("invalid_configuration"))
    );

    // The CLI edits with the same engine: a dry run changes nothing, then it applies.
    let before = env.file();
    let (ok, out, err) = env.manage(
        &[
            "config",
            "edit",
            "--set",
            "sites[id=alpha].hsts=max-age=1",
            "--remove",
            "sites[id=guarded].max_body_size",
            "--dry-run",
        ],
        None,
    );
    assert!(ok, "{err}");
    assert!(
        out.contains("-    hsts: max-age=63072000")
            && out.contains("+    hsts: max-age=1")
            && out.contains("dry run"),
        "{out}"
    );
    assert_eq!(env.file(), before);
    let (ok, out, err) = env.manage(
        &[
            "config",
            "edit",
            "--set",
            "sites[id=alpha].hsts=max-age=1",
            "--set",
            "upstreams.extra={\"backends\":[\"http://127.0.0.1:1\"],\"retries\":2}",
        ],
        None,
    );
    assert!(ok, "{out}{err}");
    let file = env.file();
    assert!(file.contains("    hsts: max-age=1\n"), "{file}");
    // A section that did not exist is added at the end of the document.
    assert!(
        file.contains("\nupstreams: { extra: { backends: [http://127.0.0.1:1], retries: 2 } }\n"),
        "{file}"
    );
    assert!(file.starts_with("# managed by the e2e test\n") && file.contains(ops_hash()));
    let audit = b.get("/api/v1/audit?action=config.apply&outcome=ok").json();
    assert!(audit["audit"].as_array().unwrap().len() >= 2);
}

// ---------------------------------------------------------------------------------------
// Behind a reverse proxy that speaks HTTPS to browsers (nginx, Traefik, Cloudflare Tunnel…)

const PUBLIC_HOST: &str = "conduit-admin.example.com";
const PUBLIC_ORIGIN: &str = "https://conduit-admin.example.com";

/// What the proxy in front adds: the browser's address. The test client connects from
/// 127.0.0.1, which plays the proxy.
fn behind_proxy(name: &str, more: &str) -> Env {
    let mut env = Env::new(
        name,
        &format!(
            "    public_url: {PUBLIC_ORIGIN}\n    real_ip: {{ trusted: [127.0.0.1/32] }}\n{more}"
        ),
    );
    env.add_user("root", "admin", ADMIN_PW);
    env.start();
    env
}

fn audit_ips(port: u16, host: &str, cookie: &str, query: &str) -> Vec<String> {
    let r = via(
        port,
        host,
        "GET",
        &format!("/api/v1/audit?{query}"),
        &[("Cookie", cookie)],
        None,
    );
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    r.json()["audit"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["client_ip"].as_str().unwrap_or_default().to_string())
        .collect()
}

#[test]
fn management_works_behind_a_tls_terminating_proxy() {
    let console = if cfg!(feature = "console") {
        "    console: true\n"
    } else {
        ""
    };
    let env = behind_proxy("proxy", console);
    let a = env.admin;
    let login = json!({"username": "root", "password": ADMIN_PW});
    let from = |ip: &'static str| [("Origin", PUBLIC_ORIGIN), ("X-Forwarded-For", ip)];

    // Signing in on the public URL: the browser speaks HTTPS to the proxy, so the session
    // cookie is Secure and host-bound even though the hop to conduit is plain HTTP.
    let r = via(
        a,
        PUBLIC_HOST,
        "POST",
        "/api/v1/auth/login",
        &from("203.0.113.7"),
        Some(&login),
    );
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let set = r.headers["set-cookie"].clone();
    assert!(
        set.starts_with("__Host-conduit_session=")
            && set.contains("; Secure")
            && set.contains("Path=/")
            && !set.contains("Domain"),
        "{set}"
    );
    let cookie = set.split(';').next().unwrap().to_string();
    let csrf = r.json()["csrf_token"].as_str().unwrap().to_string();
    // The browser is on HTTPS there: it is told to stay on it. Not on plain HTTP directly.
    assert_eq!(
        r.headers
            .get("strict-transport-security")
            .map(String::as_str),
        Some("max-age=31536000")
    );
    let plain_http = request(a, "GET", "/api/v1/auth/session", &[], None);
    assert!(!plain_http.headers.contains_key("strict-transport-security"));
    let session = via(
        a,
        PUBLIC_HOST,
        "GET",
        "/api/v1/auth/session",
        &[("Cookie", &cookie)],
        None,
    );
    assert_eq!(session.json()["authenticated"], true);
    // The cookie is only read under the name the browser can hold on that origin.
    let plain = cookie.replacen("__Host-conduit_session", "conduit_session", 1);
    let wrong = via(
        a,
        PUBLIC_HOST,
        "GET",
        "/api/v1/auth/session",
        &[("Cookie", &plain)],
        None,
    );
    assert_eq!(wrong.json()["authenticated"], false);

    // A page anywhere else is refused, whatever it claims to be.
    for bad in [
        "https://evil.example.com",
        "http://conduit-admin.example.com",
        "https://conduit-admin.example.com:8443",
        "https://conduit-admin.example.com.evil.example",
        "null",
    ] {
        let r = via(
            a,
            PUBLIC_HOST,
            "POST",
            "/api/v1/auth/logout",
            &[
                ("Cookie", &cookie),
                ("X-CSRF-Token", &csrf),
                ("Origin", bad),
            ],
            Some(&json!({})),
        );
        assert_eq!(
            (r.status, r.json()["error"]["code"].as_str()),
            (403, Some("cross_origin")),
            "{bad}"
        );
    }
    // A proxy that rewrites Host is named as the problem, with the fix.
    let r = via(
        a,
        &format!("127.0.0.1:{a}"),
        "POST",
        "/api/v1/auth/login",
        &[("Origin", PUBLIC_ORIGIN)],
        Some(&login),
    );
    assert_eq!(r.status, 403);
    assert_eq!(r.json()["error"]["code"], "proxy_host_rewritten");
    assert!(
        r.json()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("proxy_set_header Host $host")
    );
    // Other names are still refused before anything else (DNS rebinding).
    assert_eq!(
        via(
            a,
            "evil.example.com",
            "GET",
            "/api/v1/auth/session",
            &[],
            None
        )
        .status,
        421
    );
    #[cfg(feature = "console")]
    assert_eq!(
        via(a, PUBLIC_HOST, "GET", "/console/", &[], None).status,
        200
    );

    // Failures count against the browser's address, not the proxy's, so one client
    // guessing passwords is held back alone.
    let wrong_pw = |user: &str| json!({"username": user, "password": "not the password"});
    let mut held = false;
    for i in 0..40 {
        let user = format!("nobody{i}");
        let r = via(
            a,
            PUBLIC_HOST,
            "POST",
            "/api/v1/auth/login",
            &from("198.51.100.4"),
            Some(&wrong_pw(&user)),
        );
        if r.status == 429 {
            held = true;
            break;
        }
        assert_eq!(r.status, 401);
    }
    assert!(held, "repeated failures from one address are throttled");
    let other = via(
        a,
        PUBLIC_HOST,
        "POST",
        "/api/v1/auth/login",
        &from("198.51.100.5"),
        Some(&wrong_pw("somebody")),
    );
    assert_eq!(other.status, 401, "another client is not held back");
    // A line the client sent itself, in front of the proxy's, is not believed.
    let r = via(
        a,
        PUBLIC_HOST,
        "POST",
        "/api/v1/auth/login",
        &[
            ("Origin", PUBLIC_ORIGIN),
            ("X-Forwarded-For", "127.0.0.1"),
            ("X-Forwarded-For", "192.0.2.44"),
        ],
        Some(&wrong_pw("spoofer")),
    );
    assert_eq!(r.status, 401);

    // Directly on the listener (an SSH tunnel to it) everything works as before.
    let direct = Browser::login(a, "root", ADMIN_PW);
    assert!(
        direct.cookie.starts_with("conduit_session="),
        "{}",
        direct.cookie
    );
    let ok = request(
        a,
        "POST",
        "/api/v1/auth/logout",
        &[
            ("Cookie", &direct.cookie),
            ("X-CSRF-Token", &direct.csrf),
            ("Origin", &format!("http://127.0.0.1:{a}")),
        ],
        Some(&json!({})),
    );
    assert_eq!(ok.status, 200);

    // The audit log names each browser, never the proxy.
    let ips = audit_ips(a, PUBLIC_HOST, &cookie, "action=auth.login&limit=200");
    for ip in [
        "203.0.113.7",
        "198.51.100.4",
        "198.51.100.5",
        "192.0.2.44",
        "127.0.0.1",
    ] {
        assert!(ips.iter().any(|x| x == ip), "{ip} in {ips:?}");
    }

    // Signing out on the public URL clears the cookie it set.
    let out = via(
        a,
        PUBLIC_HOST,
        "POST",
        "/api/v1/auth/logout",
        &[
            ("Cookie", &cookie),
            ("X-CSRF-Token", &csrf),
            ("Origin", PUBLIC_ORIGIN),
        ],
        Some(&json!({})),
    );
    assert_eq!(out.status, 200);
    let cleared = &out.headers["set-cookie"];
    assert!(
        cleared.starts_with("__Host-conduit_session=;")
            && cleared.contains("Max-Age=0")
            && cleared.contains("Secure"),
        "{cleared}"
    );
}

#[test]
fn password_login_loopback_holds_behind_a_proxy() {
    let env = behind_proxy("proxyloop", "    password_login: loopback\n");
    let a = env.admin;
    let login = json!({"username": "root", "password": ADMIN_PW});
    // From the internet, through the proxy: refused, and the form is not offered.
    let r = via(
        a,
        PUBLIC_HOST,
        "POST",
        "/api/v1/auth/login",
        &[
            ("Origin", PUBLIC_ORIGIN),
            ("X-Forwarded-For", "203.0.113.7"),
        ],
        Some(&login),
    );
    assert_eq!(r.json()["error"]["code"], "password_login_disabled");
    let anon = via(
        a,
        PUBLIC_HOST,
        "GET",
        "/api/v1/auth/session",
        &[("X-Forwarded-For", "203.0.113.7")],
        None,
    );
    assert_eq!(anon.json()["password_login"], false);
    // A proxy that reports no address (or a client claiming loopback) gains nothing: a
    // request addressed to the public URL is never this machine's.
    for xff in [None, Some("127.0.0.1")] {
        let mut h = vec![("Origin", PUBLIC_ORIGIN)];
        if let Some(x) = xff {
            h.push(("X-Forwarded-For", x));
        }
        let r = via(
            a,
            PUBLIC_HOST,
            "POST",
            "/api/v1/auth/login",
            &h,
            Some(&login),
        );
        assert_eq!(
            r.json()["error"]["code"],
            "password_login_disabled",
            "{xff:?}"
        );
    }
    // The way in when the provider is down: an SSH tunnel straight to the listener.
    let b = Browser::login(a, "root", ADMIN_PW);
    assert_eq!(b.get("/api/v1/status").status, 200);
    // That session is no good from the public side, even under the cookie name used there.
    let value = b.cookie.strip_prefix("conduit_session=").unwrap();
    let r = via(
        a,
        PUBLIC_HOST,
        "GET",
        "/api/v1/status",
        &[("Cookie", &format!("__Host-conduit_session={value}"))],
        None,
    );
    assert_eq!(r.status, 401);
    assert!(
        r.json()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("password_login"),
        "{}",
        String::from_utf8_lossy(&r.body)
    );
}

/// A sign-in request with `X-Forwarded-For` lines given as raw bytes (a proxy such as nginx
/// passes on bytes a client wrote that are not text).
fn login_raw(port: u16, host: &str, xff: &[&[u8]], password: &str) -> Resp {
    let body = json!({"username": "root", "password": password}).to_string();
    let mut req = format!(
        "POST /api/v1/auth/login HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n",
        body.len()
    )
    .into_bytes();
    for line in xff {
        req.extend_from_slice(b"X-Forwarded-For: ");
        req.extend_from_slice(line);
        req.extend_from_slice(b"\r\n");
    }
    req.extend_from_slice(b"\r\n");
    req.extend_from_slice(body.as_bytes());
    raw_bytes(port, &req)
}

#[test]
fn password_login_loopback_is_not_spoofed_through_a_proxy() {
    // The proxy is on this host (127.0.0.1, trusted) and passes on the client's Host, as
    // nginx does when conduit is its default server: an internet client chooses Host and the
    // start of X-Forwarded-For, and the proxy appends the address it saw.
    let env = behind_proxy("proxyspoof", "    password_login: loopback\n");
    let a = env.admin;
    let refused = |r: &Resp, what: &str| {
        assert_eq!(
            r.json()["error"]["code"],
            "password_login_disabled",
            "{what}: {} {}",
            r.status,
            String::from_utf8_lossy(&r.body)
        );
    };
    let local = format!("127.0.0.1:{a}");
    let other_port = format!("{PUBLIC_HOST}:444");
    for host in [
        local.as_str(),
        "localhost",
        other_port.as_str(),
        PUBLIC_HOST,
    ] {
        // Bytes that are not text before the proxy's entry do not hide it.
        refused(
            &login_raw(a, host, &[b"\x80\xff, 203.0.113.7"], ADMIN_PW),
            &format!("{host}: obs-text then the proxy's entry"),
        );
        refused(
            &login_raw(a, host, &[b"\x80", b"203.0.113.7"], ADMIN_PW),
            &format!("{host}: an unreadable line of its own"),
        );
        refused(
            &login_raw(a, host, &[b"127.0.0.1, 203.0.113.7"], ADMIN_PW),
            &format!("{host}: a client claiming loopback"),
        );
        // A header with nothing usable at its end: the client's address is unknown.
        refused(
            &login_raw(a, host, &[b"\x80"], ADMIN_PW),
            &format!("{host}: unreadable only"),
        );
        // A proxy that passes the client's header on unchanged names only "proxies".
        refused(
            &login_raw(a, host, &[b"127.0.0.1"], ADMIN_PW),
            &format!("{host}: a trusted address only"),
        );
    }
    // Without a header, Host must name this machine too: the public name on another port
    // (accepted as a Host) is not a tunnel.
    refused(
        &login_raw(a, &other_port, &[], ADMIN_PW),
        "public host, port 444",
    );
    // The tunnel still works: no header, Host on loopback.
    let b = Browser::login(a, "root", ADMIN_PW);
    // And the audit log names the client the proxy saw, not the proxy.
    let r = login_raw(a, PUBLIC_HOST, &[b"\x80, 203.0.113.9"], "not the password");
    assert_eq!(r.json()["error"]["code"], "password_login_disabled");
    let ips = audit_ips(a, &local, &b.cookie, "action=auth.login");
    assert!(ips.iter().any(|x| x == "203.0.113.9"), "{ips:?}");
    assert!(ips.iter().any(|x| x == "203.0.113.7"), "{ips:?}");
}

#[test]
fn real_ip_is_only_read_from_trusted_proxies() {
    // The proxy is elsewhere: this client (127.0.0.1) is not it, so its header is ignored.
    let mut env = Env::new("proxyuntrusted", "    real_ip: { trusted: [10.0.0.0/8] }\n");
    env.add_user("root", "admin", ADMIN_PW);
    env.start();
    let a = env.admin;
    let r = request(
        a,
        "POST",
        "/api/v1/auth/login",
        &[("X-Forwarded-For", "203.0.113.99")],
        Some(&json!({"username": "root", "password": "not the password"})),
    );
    assert_eq!(r.status, 401);
    let b = Browser::login(a, "root", ADMIN_PW);
    let ips = audit_ips(a, &format!("127.0.0.1:{a}"), &b.cookie, "action=auth.login");
    assert!(!ips.iter().any(|x| x == "203.0.113.99"), "{ips:?}");
    assert!(ips.iter().all(|x| x == "127.0.0.1"), "{ips:?}");
}

#[test]
fn single_sign_on_through_the_public_url() {
    let idp = idp::Idp::start();
    let mut env = Env::new("proxysso", "");
    // No redirect_url: the callback on the public URL is used.
    let extra = format!(
        "    public_url: {PUBLIC_ORIGIN}\n    real_ip: {{ trusted: [127.0.0.1/32] }}\n    oidc:\n      issuer: \"{}\"\n      client_id: {}\n      client_secret: \"{}\"\n      roles: {{ claim: groups, admin: [conduit-admins] }}\n",
        idp.issuer(),
        idp::CLIENT,
        idp::SECRET
    );
    std::fs::write(&env.cfg, env.config(&extra, &site("alpha", "alpha"))).unwrap();
    env.start();
    let a = env.admin;
    let start = via(
        a,
        PUBLIC_HOST,
        "GET",
        "/api/v1/auth/oidc/start?return=/console/",
        &[],
        None,
    );
    assert_eq!(
        start.status,
        302,
        "{}",
        String::from_utf8_lossy(&start.body)
    );
    let location = start.headers["location"].clone();
    assert!(
        location.contains("redirect_uri=https%3A%2F%2Fconduit-admin.example.com%2Fapi%2Fv1%2Fauth%2Foidc%2Fcallback"),
        "{location}"
    );
    let set = start.headers["set-cookie"].clone();
    assert!(set.contains("; Secure"), "{set}");
    let binding = cookie_value(&set, "__Secure-conduit_oidc").expect("binding cookie");
    let claims =
        json!({ "sub": "u-alice", "preferred_username": "alice", "groups": ["conduit-admins"] });
    let (code, state) = idp.authorize(&location, claims);
    let cb = via(
        a,
        PUBLIC_HOST,
        "GET",
        &format!("/api/v1/auth/oidc/callback?code={code}&state={state}"),
        &[
            ("Cookie", &format!("__Secure-conduit_oidc={binding}")),
            ("X-Forwarded-For", "203.0.113.8"),
        ],
        None,
    );
    assert_eq!(cb.status, 302, "{}", String::from_utf8_lossy(&cb.body));
    assert_eq!(cb.headers["location"], "/console/");
    let set = &cb.headers["set-cookie"];
    let session = cookie_value(set, "__Host-conduit_session").expect("session cookie");
    assert!(set.contains("Secure"), "{set}");
    let me = via(
        a,
        PUBLIC_HOST,
        "GET",
        "/api/v1/auth/session",
        &[("Cookie", &format!("__Host-conduit_session={session}"))],
        None,
    )
    .json();
    assert_eq!(
        (me["name"].as_str(), me["role"].as_str()),
        (Some("alice"), Some("admin"))
    );
    let ips = audit_ips(
        a,
        PUBLIC_HOST,
        &format!("__Host-conduit_session={session}"),
        "action=auth.login",
    );
    assert!(ips.iter().any(|x| x == "203.0.113.8"), "{ips:?}");
}

/// A syslog collector on loopback: octet-counted messages (RFC 6587 / 5425) over TCP, or
/// over TLS with `tls`; every message it reads, in order.
struct Collector {
    got: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl Collector {
    fn start(port: u16, tls: Option<openssl::ssl::SslAcceptor>) -> Collector {
        let got = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
        let tls = tls.map(std::sync::Arc::new);
        let g = got.clone();
        thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                let (g, tls) = (g.clone(), tls.clone());
                thread::spawn(move || {
                    let stream: Box<dyn Read> = match tls {
                        Some(a) => match a.accept(conn) {
                            Ok(s) => Box::new(s),
                            Err(_) => return,
                        },
                        None => Box::new(conn),
                    };
                    let mut r = std::io::BufReader::new(stream);
                    loop {
                        let mut len = Vec::new();
                        let mut b = [0u8; 1];
                        loop {
                            if r.read_exact(&mut b).is_err() {
                                return;
                            }
                            if b[0] == b' ' {
                                break;
                            }
                            len.push(b[0]);
                        }
                        let n: usize = String::from_utf8(len).unwrap().parse().unwrap();
                        let mut msg = vec![0u8; n];
                        if r.read_exact(&mut msg).is_err() {
                            return;
                        }
                        g.lock().unwrap().push(String::from_utf8(msg).unwrap());
                    }
                });
            }
        });
        Collector { got }
    }

    fn messages(&self) -> Vec<String> {
        self.got.lock().unwrap().clone()
    }
}

/// The JSON record in a syslog message, after the RFC 5424 header and the `-` for no
/// structured data.
fn syslog_record(m: &str) -> Value {
    let at = m.find(" - {").expect("structured data then a JSON record");
    serde_json::from_str(&m[at + 3..]).unwrap()
}

fn ids(records: &[Value]) -> Vec<i64> {
    records.iter().map(|r| r["id"].as_i64().unwrap()).collect()
}

/// Ids from 1 up with none missing and in order; a repeat (at-least-once) is allowed.
fn assert_complete(what: &str, ids: &[i64]) {
    let mut last = 0;
    for &id in ids {
        assert!(
            id == last || id == last + 1,
            "{what}: {id} after {last} in {ids:?}"
        );
        last = id;
    }
}

fn metric(b: &Browser, line: &str) -> Option<f64> {
    let text = String::from_utf8(b.get("/metrics").body).unwrap();
    text.lines()
        .find_map(|l| l.strip_prefix(line)?.trim().parse().ok())
}

#[test]
fn audit_export_to_a_file_and_syslog_loses_nothing() {
    use openssl::asn1::Asn1Time;
    use openssl::ec::{EcGroup, EcKey};
    use openssl::hash::MessageDigest;
    use openssl::nid::Nid;
    use openssl::pkey::PKey;
    use openssl::ssl::{SslAcceptor, SslMethod};
    use openssl::x509::extension::SubjectAlternativeName;
    use openssl::x509::{X509Builder, X509NameBuilder};

    // The collector's certificate, which is its own CA.
    let key = PKey::from_ec_key(
        EcKey::generate(&EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap()).unwrap(),
    )
    .unwrap();
    let mut name = X509NameBuilder::new().unwrap();
    name.append_entry_by_nid(Nid::COMMONNAME, "syslog.test")
        .unwrap();
    let name = name.build();
    let mut x = X509Builder::new().unwrap();
    x.set_version(2).unwrap();
    x.set_subject_name(&name).unwrap();
    x.set_issuer_name(&name).unwrap();
    x.set_pubkey(&key).unwrap();
    x.set_not_before(&Asn1Time::days_from_now(0).unwrap())
        .unwrap();
    x.set_not_after(&Asn1Time::days_from_now(2).unwrap())
        .unwrap();
    let san = SubjectAlternativeName::new()
        .dns("syslog.test")
        .build(&x.x509v3_context(None, None))
        .unwrap();
    x.append_extension(san).unwrap();
    x.sign(&key, MessageDigest::sha256()).unwrap();
    let cert = x.build();
    let mut acceptor = SslAcceptor::mozilla_intermediate_v5(SslMethod::tls_server()).unwrap();
    acceptor.set_private_key(&key).unwrap();
    acceptor.set_certificate(&cert).unwrap();
    let acceptor = acceptor.build();

    let (tcp_port, tls_port) = (free_port(), free_port());
    let mut env = Env::new("auditexport", "");
    let ca = env.dir.join("syslog-ca.pem");
    std::fs::write(&ca, cert.to_pem().unwrap()).unwrap();
    let file = env.dir.join("audit.jsonl");
    let extra = format!(
        "    monitoring: authenticated\n\
         \x20   audit_export:\n\
         \x20     - name: archive\n\
         \x20       file: {{ path: {file} }}\n\
         \x20     - name: relay\n\
         \x20       syslog: {{ address: \"127.0.0.1:{tcp_port}\", transport: tcp }}\n\
         \x20     - name: siem\n\
         \x20       syslog:\n\
         \x20         address: \"127.0.0.1:{tls_port}\"\n\
         \x20         ca: {ca}\n\
         \x20         server_name: syslog.test\n\
         \x20         facility: local4\n\
         \x20     - name: impostor\n\
         \x20       syslog:\n\
         \x20         address: \"127.0.0.1:{tls_port}\"\n\
         \x20         ca: {ca}\n\
         \x20         server_name: other.test\n",
        file = file.display(),
        ca = ca.display(),
    );
    let text = env.file().replace(
        &format!("    database: {}\n", env.db.display()),
        &format!("    database: {}\n{extra}", env.db.display()),
    );
    std::fs::write(&env.cfg, text).unwrap();
    env.add_user("alice", "admin", ADMIN_PW);
    // The TLS collector is up; the TCP one is down at first.
    let tls = Collector::start(tls_port, Some(acceptor));
    env.start();
    let wrong = request(
        env.admin,
        "POST",
        "/api/v1/auth/login",
        &[],
        Some(&json!({"username": "alice", "password": "not it"})),
    );
    assert_eq!(wrong.status, 401);
    let b = Browser::login(env.admin, "alice", ADMIN_PW);

    let file_records = || -> Vec<Value> {
        std::fs::read_to_string(&file)
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    };
    wait_until(
        "the file and the TLS collector",
        Duration::from_secs(10),
        || file_records().len() >= 3 && tls.messages().len() >= 3,
    );
    let records = file_records();
    assert_complete("file", &ids(&records));
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let failed = records
        .iter()
        .find(|r| r["action"] == "auth.login" && r["outcome"] == "failed")
        .expect("the failed sign-in");
    assert_eq!(failed["schema"], "conduit.audit.v1");
    assert_eq!(failed["service"], "conduit");
    assert_eq!(failed["client_ip"], "127.0.0.1");
    assert!(failed["time"].as_str().unwrap().ends_with('Z'));
    assert!(
        !failed.to_string().contains("not it"),
        "no password in the record"
    );

    let messages = tls.messages();
    let over_tls: Vec<Value> = messages.iter().map(|m| syslog_record(m)).collect();
    assert_complete("tls", &ids(&over_tls));
    // local4: 20 * 8, + 4 (warning) for the failure and + 5 (notice) for a success.
    let m = messages
        .iter()
        .find(|m| m.contains(" auth.login - ") && m.contains("\"outcome\":\"failed\""))
        .unwrap();
    assert!(m.starts_with("<164>1 "), "{m}");
    let ok = messages
        .iter()
        .find(|m| m.contains(" auth.login - ") && m.contains("\"outcome\":\"ok\""))
        .unwrap();
    assert!(ok.starts_with("<165>1 "), "{ok}");
    assert!(ok.contains(" conduit "), "APP-NAME: {ok}");

    // The collector named in server_name is not the one that answers: nothing is sent, and
    // the records wait.
    let pending_impostor =
        "conduit_audit_export_pending_records{sink=\"impostor\",kind=\"syslog\"}";
    wait_until("the impostor's errors", Duration::from_secs(10), || {
        metric(
            &b,
            "conduit_audit_export_errors_total{sink=\"impostor\",kind=\"syslog\"}",
        )
        .is_some_and(|n| n >= 1.0)
            && metric(&b, pending_impostor).is_some_and(|n| n >= 3.0)
    });
    assert_eq!(
        metric(
            &b,
            "conduit_audit_export_records_total{sink=\"impostor\",kind=\"syslog\"}"
        ),
        Some(0.0)
    );
    let log = std::fs::read_to_string(env.dir.join("stderr.log")).unwrap();
    assert!(
        log.contains("audit export impostor:") && log.contains("TLS"),
        "{log}"
    );

    // Records made while conduit is down (here by the CLI) and while the TCP collector is
    // down arrive once both are back, in order.
    env.stop();
    env.add_user("bob", "viewer", VIEWER_PW);
    let before = file_records().len();
    env.start();
    let b = Browser::login(env.admin, "alice", ADMIN_PW);
    wait_until("the file catches up", Duration::from_secs(10), || {
        file_records().len() >= before + 2
    });
    assert!(
        metric(
            &b,
            "conduit_audit_export_pending_records{sink=\"relay\",kind=\"syslog\"}"
        )
        .is_some_and(|n| n >= 1.0)
    );
    let tcp = Collector::start(tcp_port, None);
    let all = file_records();
    wait_until(
        "the TCP collector catches up",
        Duration::from_secs(90),
        || tcp.messages().len() >= all.len(),
    );
    let over_tcp: Vec<Value> = tcp.messages().iter().map(|m| syslog_record(m)).collect();
    assert_complete("tcp", &ids(&over_tcp));
    assert_complete("file", &ids(&file_records()));
    let actions: Vec<&str> = all.iter().map(|r| r["action"].as_str().unwrap()).collect();
    assert!(actions.contains(&"user.create"), "{actions:?}");
    // AUTHPRIV (10) is the default facility.
    assert!(tcp.messages()[0].starts_with("<8"), "{}", tcp.messages()[0]);
    wait_until(
        "the TLS collector catches up",
        Duration::from_secs(10),
        || tls.messages().len() >= all.len(),
    );
    assert_complete(
        "tls",
        &ids(&tls
            .messages()
            .iter()
            .map(|m| syslog_record(m))
            .collect::<Vec<_>>()),
    );
    assert!(
        metric(
            &b,
            "conduit_audit_export_last_success_timestamp_seconds{sink=\"relay\",kind=\"syslog\"}"
        )
        .is_some_and(|t| t > 1.7e9)
    );
}
