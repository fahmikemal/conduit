//! Messages to a person (`notify:`): a backend that fails its health checks or recovers, a
//! failed reload, a failed certificate order, a certificate close to expiry. Events are queued
//! from wherever they happen, gathered for a moment so that a burst (every backend of a host
//! going down at once) is one message, and POSTed to each target in its format: JSON, ntfy or
//! Slack-style. Delivery is tried three times; a target that stays down costs a warning in the
//! journal, never a request.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use bytes::Bytes;
use http::{HeaderName, HeaderValue, Method, Uri, header};
use log::{debug, warn};
use pingora::server::ShutdownWatch;
use pingora::services::background::BackgroundService;
use serde_json::json;
use tokio::sync::mpsc;

use crate::config::{NotifyEvent, NotifyFormat, NotifySection};
use crate::httpc;
use crate::metrics;
use crate::proxy::Shared;
use crate::timefmt;

/// Events waiting for the service; more than this and new ones are dropped (and counted).
const QUEUE: usize = 256;
/// After the first event, wait this long for others to send them together.
const GATHER: Duration = Duration::from_secs(2);
/// At most this many events in one message.
const MAX_BATCH: usize = 50;
/// Pauses before the second and third try.
const RETRY: [Duration; 2] = [Duration::from_secs(5), Duration::from_secs(30)];
const TIMEOUT: Duration = Duration::from_secs(10);
/// The first look at certificate expiry after start, then every hour.
const EXPIRY_FIRST: Duration = Duration::from_secs(10);
const EXPIRY_EVERY: Duration = Duration::from_secs(3600);
/// A certificate close to expiry is reported again after a day.
const EXPIRY_REPEAT: u64 = 86_400 - 600;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    BackendDown {
        pool: String,
        backend: String,
    },
    BackendUp {
        pool: String,
        backend: String,
    },
    ReloadFailed {
        error: String,
    },
    CertificateOrderFailed {
        site: String,
        hosts: String,
        error: String,
        failures: u32,
        retry_in: Duration,
    },
    CertificateExpiring {
        name: String,
        names: Vec<String>,
        not_after: i64,
        now: i64,
    },
}

impl Event {
    pub fn kind(&self) -> NotifyEvent {
        match self {
            Event::BackendDown { .. } => NotifyEvent::BackendDown,
            Event::BackendUp { .. } => NotifyEvent::BackendUp,
            Event::ReloadFailed { .. } => NotifyEvent::ReloadFailed,
            Event::CertificateOrderFailed { .. } => NotifyEvent::CertificateOrderFailed,
            Event::CertificateExpiring { .. } => NotifyEvent::CertificateExpiring,
        }
    }

    fn name(&self) -> &'static str {
        match self.kind() {
            NotifyEvent::BackendDown => "backend_down",
            NotifyEvent::BackendUp => "backend_up",
            NotifyEvent::ReloadFailed => "reload_failed",
            NotifyEvent::CertificateOrderFailed => "certificate_order_failed",
            NotifyEvent::CertificateExpiring => "certificate_expiring",
        }
    }

    /// Good news (a backend back) rather than something to look at.
    fn resolved(&self) -> bool {
        matches!(self, Event::BackendUp { .. })
    }

    fn title(&self) -> &'static str {
        match self {
            Event::BackendDown { .. } => "Backend down",
            Event::BackendUp { .. } => "Backend up",
            Event::ReloadFailed { .. } => "Reload failed",
            Event::CertificateOrderFailed { .. } => "Certificate order failed",
            Event::CertificateExpiring { not_after, now, .. } if not_after <= now => {
                "Certificate expired"
            }
            Event::CertificateExpiring { .. } => "Certificate expiring",
        }
    }

    fn message(&self) -> String {
        match self {
            Event::BackendDown { pool, backend } => {
                format!("pool {pool}: backend {backend} failed its health checks")
            }
            Event::BackendUp { pool, backend } => {
                format!("pool {pool}: backend {backend} is healthy again")
            }
            Event::ReloadFailed { error } => {
                format!("{error}; the running configuration is kept")
            }
            Event::CertificateOrderFailed {
                site,
                hosts,
                error,
                failures,
                retry_in,
            } => {
                let times = if *failures > 1 {
                    format!(" ({failures} times in a row)")
                } else {
                    String::new()
                };
                format!(
                    "site {site} ({hosts}){times}: {error}; next try in {}",
                    humanize(*retry_in)
                )
            }
            Event::CertificateExpiring {
                name,
                names,
                not_after,
                now,
            } => {
                let when = timefmt::rfc3339(*not_after.max(&0) as u64);
                let hosts = if names.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", names.join(", "))
                };
                if not_after <= now {
                    format!("certificate {name}{hosts} expired on {when}")
                } else {
                    let days = (not_after - now) / 86_400;
                    format!("certificate {name}{hosts} expires on {when}, in {days} days")
                }
            }
        }
    }

    fn fields(&self) -> serde_json::Value {
        match self {
            Event::BackendDown { pool, backend } | Event::BackendUp { pool, backend } => {
                json!({ "pool": pool, "backend": backend })
            }
            Event::ReloadFailed { error } => json!({ "error": error }),
            Event::CertificateOrderFailed {
                site,
                hosts,
                error,
                failures,
                retry_in,
            } => json!({
                "site": site,
                "hosts": hosts,
                "error": error,
                "failures": failures,
                "retry_in_seconds": retry_in.as_secs(),
            }),
            Event::CertificateExpiring {
                name,
                names,
                not_after,
                ..
            } => json!({
                "certificate": name,
                "names": names,
                "not_after": timefmt::rfc3339(*not_after.max(&0) as u64),
            }),
        }
    }
}

fn humanize(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..120 => format!("{s} seconds"),
        120..7200 => format!("{} minutes", s / 60),
        _ => format!("{} hours", s / 3600),
    }
}

#[derive(Clone, Debug)]
struct Note {
    event: Event,
    time: u64,
}

type Queue = (mpsc::Sender<Note>, Mutex<Option<mpsc::Receiver<Note>>>);

static QUEUE_: LazyLock<Queue> = LazyLock::new(|| {
    let (tx, rx) = mpsc::channel(QUEUE);
    (tx, Mutex::new(Some(rx)))
});

/// Queue an event for the targets in `notify:`. Never waits; with nobody configured the
/// service drops it.
pub fn emit(event: Event) {
    let note = Note { event, time: now() };
    if QUEUE_.0.try_send(note).is_err() {
        metrics::NOTIFY_MESSAGES
            .with_label_values(&["dropped"])
            .inc();
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The `notify:` section, checked and ready; rebuilt with every reload.
pub struct Plan {
    pub name: String,
    pub certificate_expiry: Duration,
    targets: Vec<Target>,
    client: httpc::Client,
}

struct Target {
    uri: Uri,
    /// Scheme and host only: the full URL may be the secret (a Slack webhook).
    label: String,
    format: NotifyFormat,
    events: Vec<NotifyEvent>,
    headers: Vec<(HeaderName, HeaderValue)>,
}

fn read_secret(path: &str, what: &str, watched: &mut Vec<PathBuf>) -> Result<String, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{what} {path}: {e}"))?;
    watched.push(PathBuf::from(path));
    let text = text.trim();
    if text.is_empty() {
        return Err(format!("{what} {path} is empty"));
    }
    Ok(text.to_string())
}

fn host_name() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "conduit".into())
}

impl Plan {
    pub fn build(c: &NotifySection, watched: &mut Vec<PathBuf>) -> Result<Plan, String> {
        if c.targets.is_empty() {
            return Err("notify: targets is empty".into());
        }
        let mut targets = Vec::new();
        for (i, t) in c.targets.iter().enumerate() {
            let at = format!("notify.targets[{i}]");
            let url = match (&t.url, &t.url_file) {
                (Some(u), None) => u.trim().to_string(),
                (None, Some(f)) => read_secret(f, &format!("{at}: url_file"), watched)?,
                _ => return Err(format!("{at}: give url or url_file (one of them)")),
            };
            let uri: Uri = url
                .parse()
                .map_err(|e| format!("{at}: url is not a URL: {e}"))?;
            let label = match (uri.scheme_str(), uri.authority()) {
                (Some(s @ ("http" | "https")), Some(a)) => format!("{s}://{}", a.host()),
                _ => return Err(format!("{at}: url must be http:// or https://")),
            };
            let mut headers = Vec::new();
            if let Some(f) = &t.token_file {
                let token = read_secret(f, &format!("{at}: token_file"), watched)?;
                let v = HeaderValue::try_from(format!("Bearer {token}"))
                    .map_err(|_| format!("{at}: token_file holds characters a header cannot"))?;
                headers.push((header::AUTHORIZATION, v));
            }
            for (k, v) in &t.headers {
                let name = HeaderName::try_from(k.as_str())
                    .map_err(|_| format!("{at}: header name {k:?}"))?;
                let value = HeaderValue::try_from(v.as_str())
                    .map_err(|_| format!("{at}: header {k}: value not allowed"))?;
                headers.push((name, value));
            }
            targets.push(Target {
                uri,
                label,
                format: t.format,
                events: t.events.clone(),
                headers,
            });
        }
        Ok(Plan {
            name: c.name.clone().unwrap_or_else(host_name),
            certificate_expiry: c.certificate_expiry.0,
            targets,
            client: httpc::Client::new(c.ca_file.as_deref(), TIMEOUT, 64 << 10, 0),
        })
    }

    /// Send `events` to every target that wants any of them, each in its own task. Returns
    /// the tasks so a caller (a test, `conduit notify-test`) can wait for them.
    fn dispatch(self: &Arc<Self>, events: &[Note]) -> Vec<tokio::task::JoinHandle<bool>> {
        let mut tasks = Vec::new();
        for i in 0..self.targets.len() {
            let t = &self.targets[i];
            let wanted: Vec<&Note> = events
                .iter()
                .filter(|n| t.events.is_empty() || t.events.contains(&n.event.kind()))
                .collect();
            if wanted.is_empty() {
                continue;
            }
            let (headers, body) = render(t.format, &self.name, &wanted);
            let plan = self.clone();
            tasks.push(tokio::spawn(
                async move { plan.deliver(i, headers, body).await },
            ));
        }
        tasks
    }

    /// One POST: the status, or why there is none.
    async fn post(
        &self,
        i: usize,
        extra: &[(HeaderName, HeaderValue)],
        body: &Bytes,
    ) -> Result<u16, String> {
        let t = &self.targets[i];
        let mut headers = vec![(
            header::USER_AGENT,
            HeaderValue::from_static(concat!("conduit/", env!("CARGO_PKG_VERSION"))),
        )];
        headers.extend(extra.iter().cloned());
        headers.extend(t.headers.iter().cloned());
        match self
            .client
            .send(Method::POST, &t.uri, &headers, body.clone(), false)
            .await
        {
            Ok(r) if r.status.is_success() => Ok(r.status.as_u16()),
            Ok(r) => {
                let text = String::from_utf8_lossy(&r.body[..r.body.len().min(200)]);
                Err(format!("HTTP {} {}", r.status.as_u16(), text.trim()))
            }
            Err(e) => Err(e.to_string()),
        }
    }

    async fn deliver(&self, i: usize, extra: Vec<(HeaderName, HeaderValue)>, body: Bytes) -> bool {
        let label = &self.targets[i].label;
        let mut last = String::new();
        for attempt in 0..=RETRY.len() {
            if attempt > 0 {
                tokio::time::sleep(RETRY[attempt - 1]).await;
            }
            match self.post(i, &extra, &body).await {
                Ok(_) => {
                    metrics::NOTIFY_MESSAGES.with_label_values(&["sent"]).inc();
                    debug!("notify {label}: sent");
                    return true;
                }
                Err(e) => last = e,
            }
        }
        metrics::NOTIFY_MESSAGES
            .with_label_values(&["failed"])
            .inc();
        warn!(
            "notify {label}: not delivered after {} tries: {last}",
            RETRY.len() + 1
        );
        false
    }

    /// `conduit notify-test`: one test message to every target, tried once; a line per
    /// target, and an error naming those that did not take it.
    pub async fn send_test(&self) -> Result<(), String> {
        let note = Note {
            event: Event::ReloadFailed {
                error: "a test message from conduit notify-test; nothing failed".into(),
            },
            time: now(),
        };
        let mut failed = Vec::new();
        for (i, t) in self.targets.iter().enumerate() {
            let (headers, body) = render(t.format, &self.name, &[&note]);
            match self.post(i, &headers, &body).await {
                Ok(status) => println!("{}: sent (HTTP {status})", t.label),
                Err(e) => {
                    println!("{}: {e}", t.label);
                    failed.push(t.label.clone());
                }
            }
        }
        if failed.is_empty() {
            Ok(())
        } else {
            Err(format!("not delivered to {}", failed.join(", ")))
        }
    }
}

/// A header value from text a person reads: what a header cannot carry becomes `?`.
fn header_text(s: &str) -> HeaderValue {
    let clean: String = s
        .chars()
        .map(|c| if (' '..='~').contains(&c) { c } else { '?' })
        .collect();
    HeaderValue::try_from(clean).unwrap_or_else(|_| HeaderValue::from_static("conduit"))
}

/// The request headers and body of one message carrying `notes`.
fn render(
    format: NotifyFormat,
    name: &str,
    notes: &[&Note],
) -> (Vec<(HeaderName, HeaderValue)>, Bytes) {
    let one = notes.len() == 1;
    let title = if one {
        format!("{name}: {}", notes[0].event.title())
    } else {
        format!("{name}: {} events", notes.len())
    };
    let text = if one {
        notes[0].event.message()
    } else {
        notes
            .iter()
            .map(|n| format!("{}: {}", n.event.title(), n.event.message()))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let all_resolved = notes.iter().all(|n| n.event.resolved());
    let json_type = (
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    match format {
        NotifyFormat::Json => {
            let events: Vec<_> = notes
                .iter()
                .map(|n| {
                    let mut v = n.event.fields();
                    let o = v.as_object_mut().expect("fields are an object");
                    o.insert("event".into(), n.event.name().into());
                    o.insert("time".into(), timefmt::rfc3339(n.time).into());
                    o.insert(
                        "severity".into(),
                        if n.event.resolved() {
                            "info"
                        } else {
                            "warning"
                        }
                        .into(),
                    );
                    o.insert("title".into(), n.event.title().into());
                    o.insert("message".into(), n.event.message().into());
                    v
                })
                .collect();
            let body = json!({ "name": name, "title": title, "events": events });
            (vec![json_type], Bytes::from(body.to_string()))
        }
        NotifyFormat::Ntfy => (
            vec![
                (
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/plain; charset=utf-8"),
                ),
                (HeaderName::from_static("title"), header_text(&title)),
                (
                    HeaderName::from_static("priority"),
                    HeaderValue::from_static(if all_resolved { "default" } else { "high" }),
                ),
                (
                    HeaderName::from_static("tags"),
                    HeaderValue::from_static(if all_resolved {
                        "white_check_mark"
                    } else {
                        "warning"
                    }),
                ),
            ],
            Bytes::from(text),
        ),
        NotifyFormat::Slack => {
            let body = json!({ "text": format!("*{title}*\n{text}") });
            (vec![json_type], Bytes::from(body.to_string()))
        }
    }
}

/// Which certificates were reported close to expiry, and when, so each is reported once a
/// day until it is replaced (a new notAfter is a new certificate).
#[derive(Default)]
struct ExpiryWatch {
    reported: HashMap<(String, i64), u64>,
}

impl ExpiryWatch {
    fn check(&mut self, shared: &Shared, within: Duration, now: u64) -> Vec<Event> {
        let certs = shared.certs.load();
        let mut events = Vec::new();
        let mut seen = Vec::new();
        for c in certs.all() {
            let key = (c.name.clone(), c.not_after_unix);
            seen.push(key.clone());
            if c.not_after_unix - now as i64 > within.as_secs() as i64 {
                continue;
            }
            let last = self.reported.get(&key).copied();
            if last.is_some_and(|t| now.saturating_sub(t) < EXPIRY_REPEAT) {
                continue;
            }
            self.reported.insert(key, now);
            events.push(Event::CertificateExpiring {
                name: c.name.clone(),
                names: c.dns_names.clone(),
                not_after: c.not_after_unix,
                now: now as i64,
            });
        }
        self.reported.retain(|k, _| seen.contains(k));
        events
    }
}

/// Takes events off the queue, gathers bursts, sends them; looks at certificate expiry.
pub struct Service {
    shared: Arc<Shared>,
}

impl Service {
    pub fn new(shared: Arc<Shared>) -> Service {
        Service { shared }
    }

    fn send(&self, notes: &[Note]) {
        let Some(plan) = self.shared.runtime.load().notify.clone() else {
            return;
        };
        drop(plan.dispatch(notes));
    }
}

#[async_trait]
impl BackgroundService for Service {
    async fn start(&self, mut shutdown: ShutdownWatch) {
        let Some(mut rx) = QUEUE_
            .1
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        else {
            return;
        };
        let mut expiry = ExpiryWatch::default();
        let mut tick =
            tokio::time::interval_at(tokio::time::Instant::now() + EXPIRY_FIRST, EXPIRY_EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = shutdown.changed() => return,
                first = rx.recv() => {
                    let Some(first) = first else { return };
                    let mut batch = vec![first];
                    let until = tokio::time::Instant::now() + GATHER;
                    while batch.len() < MAX_BATCH {
                        match tokio::time::timeout_at(until, rx.recv()).await {
                            Ok(Some(n)) => batch.push(n),
                            _ => break,
                        }
                    }
                    self.send(&batch);
                }
                _ = tick.tick() => {
                    let rt = self.shared.runtime.load();
                    let Some(plan) = &rt.notify else { continue };
                    let now = now();
                    let notes: Vec<Note> = expiry
                        .check(&self.shared, plan.certificate_expiry, now)
                        .into_iter()
                        .map(|event| Note { event, time: now })
                        .collect();
                    if !notes.is_empty() {
                        self.send(&notes);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(event: Event) -> Note {
        Note {
            event,
            time: 1_764_720_000,
        }
    }

    fn down() -> Note {
        note(Event::BackendDown {
            pool: "app".into(),
            backend: "10.0.0.2:8080".into(),
        })
    }

    fn header<'a>(h: &'a [(HeaderName, HeaderValue)], name: &str) -> Option<&'a str> {
        h.iter()
            .find(|(k, _)| k == name)
            .and_then(|(_, v)| v.to_str().ok())
    }

    #[test]
    fn json_carries_every_event_with_its_fields() {
        let up = note(Event::BackendUp {
            pool: "app".into(),
            backend: "10.0.0.2:8080".into(),
        });
        let (h, body) = render(NotifyFormat::Json, "gw", &[&down(), &up]);
        assert_eq!(header(&h, "content-type"), Some("application/json"));
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["name"], "gw");
        assert_eq!(v["title"], "gw: 2 events");
        let e = &v["events"][0];
        assert_eq!(e["event"], "backend_down");
        assert_eq!(e["severity"], "warning");
        assert_eq!(e["pool"], "app");
        assert_eq!(e["backend"], "10.0.0.2:8080");
        assert_eq!(e["time"], "2025-12-03T00:00:00Z");
        assert_eq!(
            e["message"],
            "pool app: backend 10.0.0.2:8080 failed its health checks"
        );
        assert_eq!(v["events"][1]["severity"], "info");
    }

    #[test]
    fn ntfy_puts_the_title_in_a_header_and_rates_the_priority() {
        let (h, body) = render(NotifyFormat::Ntfy, "gw", &[&down()]);
        assert_eq!(header(&h, "title"), Some("gw: Backend down"));
        assert_eq!(header(&h, "priority"), Some("high"));
        assert_eq!(header(&h, "tags"), Some("warning"));
        assert_eq!(
            &body[..],
            b"pool app: backend 10.0.0.2:8080 failed its health checks"
        );
        let up = note(Event::BackendUp {
            pool: "app".into(),
            backend: "b".into(),
        });
        let (h, _) = render(NotifyFormat::Ntfy, "gw\u{e9}", &[&up]);
        assert_eq!(header(&h, "priority"), Some("default"));
        assert_eq!(header(&h, "title"), Some("gw?: Backend up"));
    }

    #[test]
    fn slack_text_lists_a_burst_one_line_each() {
        let reload = note(Event::ReloadFailed {
            error: "site \"a\": bad".into(),
        });
        let (_, body) = render(NotifyFormat::Slack, "gw", &[&down(), &reload]);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            v["text"],
            "*gw: 2 events*\nBackend down: pool app: backend 10.0.0.2:8080 failed its health checks\n\
             Reload failed: site \"a\": bad; the running configuration is kept"
        );
    }

    #[test]
    fn messages() {
        let order = Event::CertificateOrderFailed {
            site: "app".into(),
            hosts: "a.example.com".into(),
            error: "CA refused".into(),
            failures: 4,
            retry_in: Duration::from_secs(2400),
        };
        assert_eq!(
            order.message(),
            "site app (a.example.com) (4 times in a row): CA refused; next try in 40 minutes"
        );
        let soon = Event::CertificateExpiring {
            name: "wild".into(),
            names: vec!["*.example.com".into()],
            not_after: 1_000_000 + 5 * 86_400 + 100,
            now: 1_000_000,
        };
        assert_eq!(soon.title(), "Certificate expiring");
        assert!(
            soon.message().ends_with(", in 5 days"),
            "{}",
            soon.message()
        );
        let gone = Event::CertificateExpiring {
            name: "old".into(),
            names: vec![],
            not_after: 1_000_000,
            now: 1_000_001,
        };
        assert_eq!(gone.title(), "Certificate expired");
        assert_eq!(
            gone.message(),
            "certificate old expired on 1970-01-12T13:46:40Z"
        );
    }

    #[test]
    fn plan_checks_targets() {
        let dir = std::env::temp_dir().join(format!("conduit-notify-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let token = dir.join("token");
        std::fs::write(&token, "tk_secret\n").unwrap();
        let hook = dir.join("hook");
        std::fs::write(&hook, "https://hooks.example.com/services/T0/B0/XYZ\n").unwrap();
        let cfg = |yaml: &str| -> Result<Plan, String> {
            let c: NotifySection = crate::config::yaml(yaml).map_err(|e| e.to_string())?;
            Plan::build(&c, &mut Vec::new())
        };
        let p = cfg(&format!(
            "name: gw\ntargets:\n  - {{ url: https://ntfy.example.com/ops, format: ntfy, token_file: {} }}\n  \
             - {{ url_file: {}, format: slack, events: [backend_down] }}\n",
            token.display(),
            hook.display()
        ))
        .unwrap();
        assert_eq!(p.name, "gw");
        assert_eq!(p.certificate_expiry, Duration::from_secs(14 * 86_400));
        assert_eq!(p.targets[0].label, "https://ntfy.example.com");
        assert_eq!(
            header(&p.targets[0].headers, "authorization"),
            Some("Bearer tk_secret")
        );
        // The label never carries the secret part of a webhook URL.
        assert_eq!(p.targets[1].label, "https://hooks.example.com");
        assert_eq!(p.targets[1].events, vec![NotifyEvent::BackendDown]);
        for bad in [
            "targets: []",
            "targets: [{ format: ntfy }]",
            "targets: [{ url: ftp://x/y }]",
            "targets: [{ url: /relative }]",
            "targets: [{ url: http://x, url_file: /nonexistent }]",
            "targets: [{ url_file: /nonexistent/conduit-hook }]",
            "targets: [{ url: http://x, events: [backend_sideways] }]",
            "targets: [{ url: http://x, headers: { \"bad name\": v } }]",
        ] {
            assert!(cfg(bad).is_err(), "{bad}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
