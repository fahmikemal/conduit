//! Audit export (`admin.management.audit_export`): copies of the audit log for a SIEM or a
//! log pipeline, as JSON Lines in a file or as syslog (RFC 5424) over TLS, TCP or UDP.
//!
//! The database stays the record of truth and doubles as the outbox. Each destination keeps
//! the id of the last record it delivered in the database (`audit_export`), reads the next
//! records in id order and moves that mark only once they are written (and, for a file,
//! synced). Nothing is lost while a collector is down or conduit restarts; a record may be
//! sent twice (a crash between sending and recording the mark, two processes overlapping in
//! a graceful upgrade), so receivers deduplicate on `host` + `id`. Records only go missing
//! when `audit_retention` removes them before a destination that has been failing for that
//! long catches up; that is logged and counted.
//!
//! Each destination runs on a thread of its own, with its own database connection: a slow
//! or unreachable collector never holds up management or the proxy.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::net::{TcpStream, ToSocketAddrs, UdpSocket};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use log::{info, warn};
use openssl::ssl::{ErrorCode, SslConnector, SslFiletype, SslMethod, SslStream, SslVersion};
use serde_json::{Value, json};

use super::store::{AuditRecord, Store};
use crate::config::{AuditExport, AuditSyslog, SyslogTransport};

/// Records read and sent at a time.
const BATCH: i64 = 500;
/// How often an idle destination looks for new records.
const POLL: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// Network connect, read and write timeout.
const IO_TIMEOUT: Duration = Duration::from_secs(10);
/// A failure that keeps happening is logged again after this long.
const RELOG: Duration = Duration::from_secs(300);

/// What `/metrics` shows of one destination.
pub struct SinkStatus {
    pub name: String,
    pub kind: &'static str,
    pub delivered: AtomicU64,
    pub errors: AtomicU64,
    /// Removed by `audit_retention` before they were delivered.
    pub skipped: AtomicU64,
    pub pending: AtomicU64,
    /// Unix seconds of the last delivery (0: none since start).
    pub last_success: AtomicU64,
}

impl SinkStatus {
    pub fn new(x: &AuditExport) -> SinkStatus {
        SinkStatus {
            name: x.name.clone(),
            kind: if x.file.is_some() { "file" } else { "syslog" },
            delivered: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            skipped: AtomicU64::new(0),
            pending: AtomicU64::new(0),
            last_success: AtomicU64::new(0),
        }
    }
}

/// Prometheus text for the destinations.
pub fn metrics(sinks: &[Arc<SinkStatus>]) -> String {
    if sinks.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    let mut family = |name: &str, kind: &str, help: &str, value: &dyn Fn(&SinkStatus) -> u64| {
        out += &format!("# HELP {name} {help}\n# TYPE {name} {kind}\n");
        for s in sinks {
            out += &format!(
                "{name}{{sink=\"{}\",kind=\"{}\"}} {}\n",
                s.name,
                s.kind,
                value(s)
            );
        }
    };
    family(
        "conduit_audit_export_records_total",
        "counter",
        "Audit records delivered to an export destination.",
        &|s| s.delivered.load(Ordering::Relaxed),
    );
    family(
        "conduit_audit_export_errors_total",
        "counter",
        "Failed attempts to deliver audit records (each is retried).",
        &|s| s.errors.load(Ordering::Relaxed),
    );
    family(
        "conduit_audit_export_skipped_records_total",
        "counter",
        "Audit records removed by audit_retention before they could be delivered.",
        &|s| s.skipped.load(Ordering::Relaxed),
    );
    family(
        "conduit_audit_export_pending_records",
        "gauge",
        "Audit records not yet delivered.",
        &|s| s.pending.load(Ordering::Relaxed),
    );
    family(
        "conduit_audit_export_last_success_timestamp_seconds",
        "gauge",
        "When records were last delivered (0: not since start).",
        &|s| s.last_success.load(Ordering::Relaxed),
    );
    out
}

/// One audit record as exported: the same object in a file line and a syslog message.
pub fn record_json(r: &AuditRecord, host: &str) -> Value {
    json!({
        "schema": "conduit.audit.v1",
        "id": r.id,
        "time": crate::timefmt::rfc3339(r.at.max(0) as u64),
        "host": host,
        "service": "conduit",
        "action": r.action,
        "outcome": r.outcome,
        "actor": { "kind": r.actor_kind, "id": r.actor_id, "name": r.actor_name },
        "target": r.target,
        "client_ip": r.client_ip,
        "detail": r.detail,
    })
}

/// Stops the destinations' threads.
pub struct Exporter {
    stop: Arc<Stop>,
    threads: Vec<JoinHandle<()>>,
}

#[derive(Default)]
struct Stop {
    stopped: Mutex<bool>,
    wake: Condvar,
}

impl Stop {
    /// Wait `d`; true when asked to stop meanwhile.
    fn wait(&self, d: Duration) -> bool {
        let g = self.stopped.lock().unwrap_or_else(|e| e.into_inner());
        let (g, _) = self
            .wake
            .wait_timeout_while(g, d, |stopped| !*stopped)
            .unwrap_or_else(|e| e.into_inner());
        *g
    }

    fn is_set(&self) -> bool {
        *self.stopped.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Exporter {
    /// Start one thread per destination. Called once the database is open, after Pingora
    /// has forked.
    pub fn start(database: &Path, list: &[AuditExport], status: &[Arc<SinkStatus>]) -> Exporter {
        let stop = Arc::new(Stop::default());
        let host = crate::admin::hostname();
        let threads = list
            .iter()
            .zip(status)
            .filter_map(|(x, s)| {
                let (db, x, s, stop, host) = (
                    database.to_path_buf(),
                    x.clone(),
                    s.clone(),
                    stop.clone(),
                    host.clone(),
                );
                std::thread::Builder::new()
                    .name(format!("audit-export-{}", x.name))
                    .spawn(move || run(db, x, s, stop, host))
                    .map_err(|e| warn!("audit export: cannot start a thread: {e}"))
                    .ok()
            })
            .collect();
        Exporter { stop, threads }
    }

    /// Finish the batch in flight, then end the threads.
    pub fn stop(self) {
        *self.stop.stopped.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.stop.wake.notify_all();
        for t in self.threads {
            let _ = t.join();
        }
    }
}

fn run(database: PathBuf, x: AuditExport, status: Arc<SinkStatus>, stop: Arc<Stop>, host: String) {
    let name = x.name.clone();
    // Built (and rebuilt after a failure to build) in the loop: a TLS file that cannot be
    // read now may be fixed without a restart.
    let mut sink: Option<Box<dyn Sink>> = None;
    let mut store: Option<Store> = None;
    let mut backoff = POLL;
    let mut failing: Option<(String, Instant)> = None;
    while !stop.is_set() {
        let result = (|| {
            let st = match &mut store {
                Some(s) => s,
                None => store.insert(Store::open(&database)?),
            };
            let sk = match &mut sink {
                Some(s) => s,
                None => sink.insert(match (&x.file, &x.syslog) {
                    (Some(f), _) => Box::new(FileSink::new(PathBuf::from(&f.path))),
                    (_, Some(s)) => Box::new(SyslogSink::new(s, host.clone())?),
                    _ => return Err("no destination".to_string()),
                }),
            };
            step(st, sk.as_mut(), &status, &host)
        })();
        match result {
            Ok(more) => {
                if failing.take().is_some() {
                    info!("audit export {name}: delivering again");
                }
                backoff = POLL;
                if !more && stop.wait(POLL) {
                    break;
                }
            }
            Err(e) => {
                status.errors.fetch_add(1, Ordering::Relaxed);
                let relog = match &failing {
                    Some((last, at)) => *last != e || at.elapsed() >= RELOG,
                    None => true,
                };
                if relog {
                    warn!(
                        "audit export {name}: {e}; retrying (pending records are kept and \
                         sent in order)"
                    );
                    failing = Some((e, Instant::now()));
                }
                // A database error may have left the connection unusable.
                store = None;
                if stop.wait(backoff) {
                    break;
                }
                backoff = (backoff * 2).min(MAX_BACKOFF);
            }
        }
    }
}

/// Deliver the next batch. True when more records are waiting.
fn step(
    store: &mut Store,
    sink: &mut dyn Sink,
    status: &SinkStatus,
    host: &str,
) -> Result<bool, String> {
    let name = status.name.as_str();
    let cursor = store.export_cursor(name)?;
    let pending = store.audit_count_after(cursor)?;
    status.pending.store(pending as u64, Ordering::Relaxed);
    let rows = store.audit_after(cursor, BATCH)?;
    let Some(last) = rows.last() else {
        return Ok(false);
    };
    // Ids never come back (schema 3) and SQLite has one writer at a time, so ids are
    // committed without holes; only retention deletes records. A hole up to this batch's
    // last record is what retention removed before it could be sent. (A new destination,
    // mark 0, starts from the oldest record left.)
    let holes = last.id - cursor - rows.len() as i64;
    if cursor > 0 && holes > 0 {
        status.skipped.fetch_add(holes as u64, Ordering::Relaxed);
        warn!(
            "audit export {name}: {holes} records were removed by audit_retention before \
             they could be delivered"
        );
    }
    sink.send(&rows, host)?;
    store.set_export_cursor(name, last.id)?;
    status
        .delivered
        .fetch_add(rows.len() as u64, Ordering::Relaxed);
    status.pending.store(
        (pending - rows.len() as i64).max(0) as u64,
        Ordering::Relaxed,
    );
    status
        .last_success
        .store(crate::timefmt::now_secs(), Ordering::Relaxed);
    Ok(rows.len() as i64 == BATCH)
}

trait Sink: Send {
    /// Deliver `records`, all or nothing as far as the caller can tell: on an error the
    /// batch is sent again.
    fn send(&mut self, records: &[AuditRecord], host: &str) -> Result<(), String>;
}

// ---- file ------------------------------------------------------------------------------

struct FileSink {
    path: PathBuf,
    open: Option<(File, u64, u64)>,
    /// The last write failed: the file may end in a partial line.
    torn: bool,
}

impl FileSink {
    fn new(path: PathBuf) -> FileSink {
        FileSink {
            path,
            open: None,
            torn: false,
        }
    }

    /// The file at `path` now: reopened when it was renamed or removed (log rotation).
    fn file(&mut self) -> Result<&mut File, String> {
        let current = std::fs::metadata(&self.path)
            .ok()
            .map(|m| (m.dev(), m.ino()));
        let stale = match (&self.open, current) {
            (Some((_, dev, ino)), Some(now)) => (*dev, *ino) != now,
            (Some(_), None) | (None, _) => true,
        };
        if stale {
            // Read as well: a torn last line is looked for before appending.
            let f = OpenOptions::new()
                .read(true)
                .append(true)
                .create(true)
                .mode(0o600)
                .open(&self.path)
                .map_err(|e| format!("{}: {e}", self.path.display()))?;
            let m = f
                .metadata()
                .map_err(|e| format!("{}: {e}", self.path.display()))?;
            self.open = Some((f, m.dev(), m.ino()));
        }
        Ok(&mut self.open.as_mut().expect("opened above").0)
    }
}

impl Sink for FileSink {
    fn send(&mut self, records: &[AuditRecord], host: &str) -> Result<(), String> {
        let mut buf = Vec::with_capacity(records.len() * 320);
        for r in records {
            serde_json::to_writer(&mut buf, &record_json(r, host)).map_err(|e| e.to_string())?;
            buf.push(b'\n');
        }
        let path = self.path.display().to_string();
        let torn = self.torn;
        let f = self.file()?;
        let result = (|| {
            if torn {
                // End a line a failed write left unfinished, so readers never see it run
                // into the next record.
                let len = f.metadata()?.len();
                let mut last = [0u8; 1];
                if len > 0 {
                    f.read_exact_at(&mut last, len - 1)?;
                    if last[0] != b'\n' {
                        f.write_all(b"\n")?;
                    }
                }
            }
            f.write_all(&buf)?;
            f.sync_data()
        })();
        self.torn = result.is_err();
        result.map_err(|e| format!("{path}: {e}"))
    }
}

// ---- syslog ----------------------------------------------------------------------------

enum Conn {
    Udp(UdpSocket),
    Tcp(TcpStream),
    Tls(Box<SslStream<TcpStream>>),
}

impl Conn {
    /// Whether a stream connection is still open. A collector that closed an idle
    /// connection would otherwise take the next batch into a socket nobody reads.
    fn alive(&mut self) -> bool {
        let tcp = match self {
            Conn::Udp(_) => return true,
            Conn::Tcp(s) => s.try_clone(),
            Conn::Tls(s) => s.get_ref().try_clone(),
        };
        let Ok(tcp) = tcp else { return false };
        if tcp.set_nonblocking(true).is_err() {
            return false;
        }
        let alive = match self {
            Conn::Udp(_) => true,
            Conn::Tcp(s) => {
                let mut b = [0u8; 1];
                match s.peek(&mut b) {
                    Ok(0) => false,
                    Ok(_) => true,
                    Err(e) => e.kind() == std::io::ErrorKind::WouldBlock,
                }
            }
            // Read through TLS: a close_notify or an alert ends the session, while session
            // tickets (TLS 1.3 sends them after the handshake) are taken in passing.
            Conn::Tls(s) => {
                let mut b = [0u8; 256];
                loop {
                    match s.ssl_read(&mut b) {
                        Ok(0) => break false,
                        Ok(_) => continue,
                        Err(e) => break e.code() == ErrorCode::WANT_READ,
                    }
                }
            }
        };
        tcp.set_nonblocking(false).is_ok() && alive
    }
}

struct SyslogSink {
    address: String,
    host: String,
    port: u16,
    transport: SyslogTransport,
    server_name: String,
    tls: Option<SslConnector>,
    facility: u8,
    app_name: String,
    hostname: String,
    procid: String,
    /// Which of the address's IPs UDP uses: the next one after a failure.
    udp_pick: usize,
    conn: Option<Conn>,
}

impl SyslogSink {
    fn new(s: &AuditSyslog, hostname: String) -> Result<SyslogSink, String> {
        let (host, port) = crate::config::syslog_host_port(&s.address)?;
        let tls = match s.transport {
            SyslogTransport::Tls => Some(tls_connector(s)?),
            _ => None,
        };
        Ok(SyslogSink {
            address: s.address.clone(),
            server_name: s.server_name.clone().unwrap_or_else(|| host.clone()),
            host,
            port,
            transport: s.transport,
            tls,
            facility: s.facility.code(),
            app_name: s.app_name.clone(),
            hostname: header_field(&hostname, 255),
            procid: std::process::id().to_string(),
            udp_pick: 0,
            conn: None,
        })
    }

    fn connect(&self) -> Result<Conn, String> {
        let e = |why: &dyn std::fmt::Display| format!("syslog {}: {why}", self.address);
        let addrs: Vec<_> = (self.host.as_str(), self.port)
            .to_socket_addrs()
            .map_err(|x| e(&x))?
            .collect();
        if self.transport == SyslogTransport::Udp {
            if addrs.is_empty() {
                return Err(e(&"no address"));
            }
            // No handshake tells which address works: after a failure (an ICMP refusal
            // reported on a connected socket), the next one is tried.
            let target = addrs[self.udp_pick % addrs.len()];
            let local = if target.is_ipv4() {
                "0.0.0.0:0"
            } else {
                "[::]:0"
            };
            let sock = UdpSocket::bind(local).map_err(|x| e(&x))?;
            sock.connect(target).map_err(|x| e(&x))?;
            return Ok(Conn::Udp(sock));
        }
        let mut last = None;
        let tcp = addrs
            .iter()
            .find_map(|a| {
                TcpStream::connect_timeout(a, IO_TIMEOUT)
                    .inspect_err(|x| last = Some(x.to_string()))
                    .ok()
            })
            .ok_or_else(|| e(&last.unwrap_or_else(|| "no address".into())))?;
        tcp.set_read_timeout(Some(IO_TIMEOUT)).map_err(|x| e(&x))?;
        tcp.set_write_timeout(Some(IO_TIMEOUT)).map_err(|x| e(&x))?;
        let _ = tcp.set_nodelay(true);
        match &self.tls {
            None => Ok(Conn::Tcp(tcp)),
            Some(c) => c
                .connect(&self.server_name, tcp)
                .map(|s| Conn::Tls(Box::new(s)))
                .map_err(|x| e(&format!("TLS: {x}"))),
        }
    }

    /// One RFC 5424 message: `<PRI>1 TIMESTAMP HOSTNAME APP-NAME PROCID MSGID - MSG`, the
    /// record as JSON in MSG. Success is `notice`, a refusal or failure `warning`.
    fn message(&self, r: &AuditRecord, host: &str) -> String {
        let severity = if r.outcome == "ok" { 5 } else { 4 };
        format!(
            "<{}>1 {} {} {} {} {} - {}",
            u16::from(self.facility) * 8 + severity,
            crate::timefmt::rfc3339(r.at.max(0) as u64),
            self.hostname,
            self.app_name,
            self.procid,
            header_field(&r.action, 32),
            record_json(r, host),
        )
    }
}

/// A syslog header field: printable ASCII without spaces, cut to `max`, `-` when empty.
fn header_field(s: &str, max: usize) -> String {
    let v: String = s
        .chars()
        .filter(|c| c.is_ascii_graphic())
        .take(max)
        .collect();
    if v.is_empty() { "-".into() } else { v }
}

fn tls_connector(s: &AuditSyslog) -> Result<SslConnector, String> {
    let e = |why: &dyn std::fmt::Display| format!("syslog TLS: {why}");
    let mut b = SslConnector::builder(SslMethod::tls_client()).map_err(|x| e(&x))?;
    b.set_min_proto_version(Some(SslVersion::TLS1_2))
        .map_err(|x| e(&x))?;
    match &s.ca {
        Some(ca) => b.set_ca_file(ca).map_err(|x| e(&format!("ca {ca}: {x}")))?,
        None => {
            // The bundled OpenSSL does not know where this system keeps its CAs.
            let p = openssl_probe::probe();
            if p.cert_file.is_some() || p.cert_dir.is_some() {
                b.load_verify_locations(p.cert_file.as_deref(), p.cert_dir.as_deref())
                    .map_err(|x| e(&format!("system CA store: {x}")))?;
            } else {
                b.set_default_verify_paths().map_err(|x| e(&x))?;
            }
        }
    }
    if let (Some(cert), Some(key)) = (&s.client_cert, &s.client_key) {
        b.set_certificate_chain_file(cert)
            .map_err(|x| e(&format!("client_cert {cert}: {x}")))?;
        b.set_private_key_file(key, SslFiletype::PEM)
            .map_err(|x| e(&format!("client_key {key}: {x}")))?;
        b.check_private_key()
            .map_err(|x| e(&format!("client_key does not match client_cert: {x}")))?;
    }
    Ok(b.build())
}

impl Sink for SyslogSink {
    fn send(&mut self, records: &[AuditRecord], host: &str) -> Result<(), String> {
        if self.conn.as_mut().is_some_and(|c| !c.alive()) {
            self.conn = None;
        }
        if self.conn.is_none() {
            self.conn = Some(self.connect()?);
        }
        let messages: Vec<String> = records.iter().map(|r| self.message(r, host)).collect();
        let address = self.address.clone();
        let conn = self.conn.as_mut().expect("connected above");
        let result = (|| -> std::io::Result<()> {
            match conn {
                Conn::Udp(sock) => {
                    for m in &messages {
                        sock.send(m.as_bytes())?;
                    }
                    Ok(())
                }
                Conn::Tcp(_) | Conn::Tls(_) => {
                    // RFC 6587 / 5425 octet counting: `LEN SP MSG`.
                    let mut buf = Vec::new();
                    for m in &messages {
                        buf.extend_from_slice(format!("{} ", m.len()).as_bytes());
                        buf.extend_from_slice(m.as_bytes());
                    }
                    let w: &mut dyn Write = match conn {
                        Conn::Tcp(s) => s,
                        Conn::Tls(s) => s.as_mut(),
                        Conn::Udp(_) => unreachable!(),
                    };
                    w.write_all(&buf)?;
                    w.flush()
                }
            }
        })();
        if let Err(err) = result {
            if matches!(self.conn, Some(Conn::Udp(_))) {
                self.udp_pick = self.udp_pick.wrapping_add(1);
            }
            self.conn = None;
            return Err(format!("syslog {address}: {err}"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::management::store::{Actor, Audit};
    use std::os::unix::fs::PermissionsExt;

    fn record(id: i64, action: &str, outcome: &str) -> AuditRecord {
        AuditRecord {
            id,
            at: 1_762_948_800,
            actor_kind: "user".into(),
            actor_id: Some(7),
            actor_name: "alice".into(),
            action: action.into(),
            target: "rev 14".into(),
            outcome: outcome.into(),
            client_ip: "10.0.0.5".into(),
            detail: json!({"lines": 3}),
        }
    }

    fn syslog() -> SyslogSink {
        let s: AuditSyslog =
            serde_saphyr::from_str("address: 127.0.0.1:6514\ntransport: tcp\nfacility: local4\n")
                .unwrap();
        SyslogSink::new(&s, "edge 1.example".into()).unwrap()
    }

    #[test]
    fn records_are_versioned_json() {
        let v = record_json(&record(42, "config.apply", "ok"), "edge-1");
        assert_eq!(v["schema"], "conduit.audit.v1");
        assert_eq!(v["id"], 42);
        assert_eq!(v["time"], "2025-11-12T12:00:00Z");
        assert_eq!(v["host"], "edge-1");
        assert_eq!(
            v["actor"],
            json!({"kind": "user", "id": 7, "name": "alice"})
        );
        assert_eq!(v["outcome"], "ok");
        assert_eq!(v["detail"]["lines"], 3);
    }

    #[test]
    fn syslog_messages_follow_rfc_5424() {
        let s = syslog();
        let pid = std::process::id();
        // local4 (20) * 8 + notice (5); the space in the host name cannot appear in a header.
        let m = s.message(&record(42, "config.apply", "ok"), "edge-1");
        let head =
            format!("<165>1 2025-11-12T12:00:00Z edge1.example conduit {pid} config.apply - {{");
        assert!(m.starts_with(&head), "{m}");
        let json: Value = serde_json::from_str(&m[head.len() - 1..]).unwrap();
        assert_eq!(json["id"], 42);
        // A refusal or a failure is a warning (4).
        assert!(
            s.message(&record(1, "auth.login", "failed"), "h")
                .starts_with("<164>1 ")
        );
        assert!(
            s.message(&record(1, "auth.login", "denied"), "h")
                .starts_with("<164>1 ")
        );
        assert_eq!(header_field("", 32), "-");
        assert_eq!(header_field("a b\u{e9}c", 32), "abc");
        assert_eq!(header_field(&"x".repeat(40), 32).len(), 32);
    }

    #[test]
    fn metrics_name_each_destination() {
        let x: AuditExport =
            serde_saphyr::from_str("name: siem\nsyslog:\n  address: 127.0.0.1:6514\n").unwrap();
        let s = Arc::new(SinkStatus::new(&x));
        s.delivered.store(12, Ordering::Relaxed);
        let text = metrics(&[s]);
        assert!(text.contains(
            "# TYPE conduit_audit_export_records_total counter\n\
             conduit_audit_export_records_total{sink=\"siem\",kind=\"syslog\"} 12\n"
        ));
        assert!(
            text.contains("conduit_audit_export_pending_records{sink=\"siem\",kind=\"syslog\"} 0")
        );
        assert_eq!(metrics(&[]), "");
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("conduit-export-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn lines(path: &Path) -> Vec<Value> {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn file_follows_rotation_and_heals_a_torn_line() {
        let dir = scratch("file");
        let path = dir.join("audit.jsonl");
        let mut f = FileSink::new(path.clone());
        f.send(&[record(1, "a", "ok"), record(2, "b", "ok")], "h")
            .unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        // logrotate renames the file; the next batch starts a new one at the path.
        std::fs::rename(&path, dir.join("audit.jsonl.1")).unwrap();
        f.send(&[record(3, "c", "ok")], "h").unwrap();
        assert_eq!(lines(&dir.join("audit.jsonl.1")).len(), 2);
        assert_eq!(lines(&path)[0]["id"], 3);
        // A write that failed halfway left a partial line: the next one starts on a new line.
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"{\"id\":4,\"tr")
            .unwrap();
        f.torn = true;
        f.send(&[record(4, "d", "ok")], "h").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.ends_with("\n"));
        assert_eq!(text.lines().count(), 3);
        assert_eq!(
            text.lines().last().map(|l| l.contains("\"id\":4,\"time\"")),
            Some(true)
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    struct Collect(Vec<i64>, bool);

    impl Sink for Collect {
        fn send(&mut self, records: &[AuditRecord], _: &str) -> Result<(), String> {
            if self.1 {
                return Err("collector down".into());
            }
            self.0.extend(records.iter().map(|r| r.id));
            Ok(())
        }
    }

    fn note(s: &mut Store, at_offset: i64) {
        s.audit(&Audit {
            actor: &Actor {
                kind: "system",
                id: None,
                name: "conduit".into(),
            },
            action: "test.note",
            target: "",
            outcome: "ok",
            client_ip: "",
            detail: json!({ "offset": at_offset }),
        })
        .unwrap();
    }

    #[test]
    fn delivery_moves_the_mark_only_after_sending() {
        let mut store = Store::memory();
        let x: AuditExport = serde_saphyr::from_str("name: siem\nfile:\n  path: /x\n").unwrap();
        let status = SinkStatus::new(&x);
        for i in 0..3 {
            note(&mut store, i);
        }
        let mut down = Collect(vec![], true);
        assert!(step(&mut store, &mut down, &status, "h").is_err());
        assert_eq!(store.export_cursor("siem").unwrap(), 0);
        assert_eq!(status.pending.load(Ordering::Relaxed), 3);
        let mut up = Collect(vec![], false);
        assert!(!step(&mut store, &mut up, &status, "h").unwrap());
        assert_eq!(up.0, [1, 2, 3]);
        assert_eq!(store.export_cursor("siem").unwrap(), 3);
        assert_eq!(status.delivered.load(Ordering::Relaxed), 3);
        assert_eq!(status.pending.load(Ordering::Relaxed), 0);
        assert!(status.last_success.load(Ordering::Relaxed) > 0);
        // Nothing new: nothing sent.
        assert!(!step(&mut store, &mut up, &status, "h").unwrap());
        assert_eq!(up.0.len(), 3);
        // Records 4..6 arrive and retention removes 4 and 5 before they are sent.
        for i in 3..6 {
            note(&mut store, i);
        }
        store
            .write(|tx| {
                tx.execute("DELETE FROM audit WHERE id IN (4, 5)", [])
                    .map_err(|e| e.to_string())
            })
            .unwrap();
        assert!(!step(&mut store, &mut up, &status, "h").unwrap());
        assert_eq!(up.0, [1, 2, 3, 6]);
        assert_eq!(status.skipped.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn a_full_batch_asks_for_the_next_at_once() {
        let mut store = Store::memory();
        let x: AuditExport = serde_saphyr::from_str("name: siem\nfile:\n  path: /x\n").unwrap();
        let status = SinkStatus::new(&x);
        for i in 0..BATCH + 1 {
            note(&mut store, i);
        }
        let mut up = Collect(vec![], false);
        assert!(step(&mut store, &mut up, &status, "h").unwrap());
        assert!(!step(&mut store, &mut up, &status, "h").unwrap());
        assert_eq!(up.0.len() as i64, BATCH + 1);
        assert!(up.0.windows(2).all(|w| w[0] + 1 == w[1]));
        assert_eq!(status.skipped.load(Ordering::Relaxed), 0);
    }

    /// A TLS collector on loopback that reads one batch and ends the session when told to.
    #[allow(clippy::type_complexity)]
    fn closing_collector(
        dir: &Path,
    ) -> (
        u16,
        PathBuf,
        std::sync::mpsc::Sender<()>,
        std::thread::JoinHandle<Vec<u8>>,
    ) {
        use openssl::asn1::Asn1Time;
        use openssl::ec::{EcGroup, EcKey};
        use openssl::hash::MessageDigest;
        use openssl::nid::Nid;
        use openssl::pkey::PKey;
        use openssl::ssl::SslAcceptor;
        use openssl::x509::extension::SubjectAlternativeName;
        use openssl::x509::{X509Builder, X509NameBuilder};
        use std::io::Read;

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
        x.set_not_after(&Asn1Time::days_from_now(1).unwrap())
            .unwrap();
        let san = SubjectAlternativeName::new()
            .dns("syslog.test")
            .build(&x.x509v3_context(None, None))
            .unwrap();
        x.append_extension(san).unwrap();
        x.sign(&key, MessageDigest::sha256()).unwrap();
        let cert = x.build();
        let ca = dir.join("ca.pem");
        std::fs::write(&ca, cert.to_pem().unwrap()).unwrap();
        let mut a = SslAcceptor::mozilla_intermediate_v5(SslMethod::tls_server()).unwrap();
        a.set_private_key(&key).unwrap();
        a.set_certificate(&cert).unwrap();
        let a = a.build();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (end, ended) = std::sync::mpsc::channel();
        let t = std::thread::spawn(move || {
            let (conn, _) = listener.accept().unwrap();
            let mut s = a.accept(conn).unwrap();
            let mut got = vec![0u8; 4096];
            let n = s.read(&mut got).unwrap();
            got.truncate(n);
            ended.recv().unwrap();
            // close_notify, and the socket stays open: only TLS says the session ended.
            s.shutdown().unwrap();
            std::thread::sleep(Duration::from_millis(500));
            got
        });
        (port, ca, end, t)
    }

    #[test]
    fn a_tls_session_the_collector_ended_is_not_reused() {
        let dir = scratch("tls");
        let (port, ca, end, collector) = closing_collector(&dir);
        let s: AuditSyslog = serde_saphyr::from_str(&format!(
            "address: \"127.0.0.1:{port}\"\nca: {}\nserver_name: syslog.test\n",
            ca.display()
        ))
        .unwrap();
        let mut sink = SyslogSink::new(&s, "edge-1".into()).unwrap();
        sink.send(&[record(1, "a", "ok")], "edge-1").unwrap();
        let conn = sink.conn.as_mut().unwrap();
        // TLS 1.3 session tickets arrive after the handshake; they are not an end.
        assert!(conn.alive());
        end.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !sink.conn.as_mut().unwrap().alive(),
            "close_notify ends the session"
        );
        let got = collector.join().unwrap();
        assert!(
            String::from_utf8_lossy(&got).contains(" a - {"),
            "framed message"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
