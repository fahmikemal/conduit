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
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let mut req =
        format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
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
