//! OpenTelemetry traces (`opentelemetry:`): a SERVER span for every sampled request and a
//! CLIENT span for its upstream request, sent in batches to a collector over OTLP/HTTP with
//! the JSON encoding. W3C Trace Context: a `traceparent` from the client makes the request
//! part of the client's trace (and its sampling decision is followed), and the upstream gets
//! a `traceparent` naming conduit's CLIENT span, so the application's own spans hang under
//! it. No OpenTelemetry SDK: the exporter is a few hundred lines over conduit's own HTTP
//! client, and requests that are not sampled cost one random number.

use std::cell::Cell;
use std::net::IpAddr;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use bytes::Bytes;
use http::{HeaderName, HeaderValue, Method, Uri, header};
use log::{debug, warn};
use pingora::http::RequestHeader;
use pingora::server::ShutdownWatch;
use pingora::services::background::BackgroundService;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::config::OpenTelemetrySection;
use crate::httpc;
use crate::metrics;
use crate::proxy::Shared;

/// Spans waiting to be sent; past this, new ones are dropped (and counted).
const QUEUE: usize = 8192;
/// Spans in one request to the collector.
const BATCH: usize = 512;
/// The longest a span waits for others before its batch goes.
const FLUSH: Duration = Duration::from_secs(2);
const TIMEOUT: Duration = Duration::from_secs(10);

/// The `opentelemetry:` section, checked and ready; rebuilt with every reload.
pub struct Plan {
    endpoint: Uri,
    /// Scheme and host, for logs.
    label: String,
    headers: Vec<(HeaderName, HeaderValue)>,
    /// Sample this share of the requests that come without a sampling decision.
    ratio: f64,
    pub propagate: bool,
    /// `resource` of every batch: service name and version, host, and the configured extras.
    resource: Value,
    client: httpc::Client,
}

fn host_name() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "conduit".into())
}

fn attr(key: &str, value: Value) -> Value {
    let v = match value {
        Value::String(s) => json!({ "stringValue": s }),
        Value::Bool(b) => json!({ "boolValue": b }),
        // OTLP JSON writes 64-bit integers as strings.
        Value::Number(n) if n.is_u64() || n.is_i64() => json!({ "intValue": n.to_string() }),
        Value::Number(n) => json!({ "doubleValue": n }),
        other => json!({ "stringValue": other.to_string() }),
    };
    json!({ "key": key, "value": v })
}

impl Plan {
    pub fn build(c: &OpenTelemetrySection) -> Result<Plan, String> {
        let mut url = c.endpoint.trim().to_string();
        let uri: Uri = url
            .parse()
            .map_err(|e| format!("opentelemetry.endpoint: {e}"))?;
        let label = match (uri.scheme_str(), uri.authority()) {
            (Some(s @ ("http" | "https")), Some(a)) => format!("{s}://{a}"),
            _ => return Err("opentelemetry.endpoint must be http:// or https://".into()),
        };
        // As OTEL_EXPORTER_OTLP_ENDPOINT: a bare collector address gets the traces path.
        if matches!(uri.path(), "" | "/") {
            url = format!("{}/v1/traces", url.trim_end_matches('/'));
        }
        let endpoint: Uri = url
            .parse()
            .map_err(|e| format!("opentelemetry.endpoint: {e}"))?;
        if !(0.0..=1.0).contains(&c.sample) {
            return Err("opentelemetry.sample is a share between 0 and 1".into());
        }
        let mut headers = Vec::new();
        for (k, v) in &c.headers {
            let name = HeaderName::try_from(k.as_str())
                .map_err(|_| format!("opentelemetry.headers: name {k:?}"))?;
            let value = HeaderValue::try_from(v.as_str())
                .map_err(|_| format!("opentelemetry.headers: {k}: value not allowed"))?;
            headers.push((name, value));
        }
        let mut attrs = vec![
            attr("service.name", c.service_name.clone().into()),
            attr("service.version", env!("CARGO_PKG_VERSION").into()),
            attr("host.name", host_name().into()),
        ];
        for (k, v) in &c.resource {
            attrs.push(attr(k, v.clone().into()));
        }
        Ok(Plan {
            endpoint,
            label,
            headers,
            ratio: c.sample,
            propagate: c.propagate,
            resource: json!({ "attributes": attrs }),
            client: httpc::Client::new(c.ca_file.as_deref(), TIMEOUT, 64 << 10, 2),
        })
    }

    async fn send(&self, spans: Vec<Value>) -> Result<(), String> {
        let body = json!({
            "resourceSpans": [{
                "resource": self.resource,
                "scopeSpans": [{
                    "scope": { "name": "conduit", "version": env!("CARGO_PKG_VERSION") },
                    "spans": spans,
                }],
            }],
        });
        let mut headers = vec![
            (
                header::USER_AGENT,
                HeaderValue::from_static(concat!("conduit/", env!("CARGO_PKG_VERSION"))),
            ),
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            ),
        ];
        headers.extend(self.headers.iter().cloned());
        let reply = self
            .client
            .send(
                Method::POST,
                &self.endpoint,
                &headers,
                Bytes::from(body.to_string()),
                true,
            )
            .await
            .map_err(|e| e.to_string())?;
        if reply.status.is_success() {
            Ok(())
        } else {
            let text = String::from_utf8_lossy(&reply.body[..reply.body.len().min(200)]);
            Err(format!("HTTP {} {}", reply.status.as_u16(), text.trim()))
        }
    }
}

// ---------------------------------------------------------------------------------------
// Identifiers

thread_local! {
    /// xorshift128+ per thread, seeded from OpenSSL: trace and span IDs need to be unique,
    /// not secret, and this keeps a random number per request off the system's generator.
    static RNG: Cell<(u64, u64)> = Cell::new({
        let mut seed = [0u8; 16];
        let _ = openssl::rand::rand_bytes(&mut seed);
        let a = u64::from_le_bytes(seed[..8].try_into().unwrap()) | 1;
        let b = u64::from_le_bytes(seed[8..].try_into().unwrap()) | 2;
        (a, b)
    });
}

fn next_u64() -> u64 {
    RNG.with(|r| {
        let (mut s1, s0) = r.get();
        let result = s0.wrapping_add(s1);
        s1 ^= s1 << 23;
        s1 = s1 ^ s0 ^ (s1 >> 17) ^ (s0 >> 26);
        r.set((s0, s1));
        result
    })
}

fn span_id() -> [u8; 8] {
    loop {
        let id = next_u64().to_le_bytes();
        if id != [0; 8] {
            return id;
        }
    }
}

fn trace_id() -> [u8; 16] {
    let mut id = [0u8; 16];
    id[..8].copy_from_slice(&span_id());
    id[8..].copy_from_slice(&next_u64().to_le_bytes());
    id
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex<const N: usize>(s: &str) -> Option<[u8; N]> {
    if s.len() != N * 2
        || !s
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    let mut out = [0u8; N];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    (out != [0; N]).then_some(out)
}

/// A W3C `traceparent` (version 00 and the forms later versions keep compatible): trace ID,
/// parent span ID and flags. `None` for anything malformed, which starts a new trace.
pub fn parse_traceparent(v: &str) -> Option<([u8; 16], [u8; 8], u8)> {
    let mut parts = v.trim().split('-');
    let version = parts.next()?;
    let trace = unhex::<16>(parts.next()?)?;
    let parent = unhex::<8>(parts.next()?)?;
    let flags = parts.next()?;
    if version.len() != 2 || version == "ff" || flags.len() != 2 {
        return None;
    }
    if version == "00" && parts.next().is_some() {
        return None;
    }
    let flags = u8::from_str_radix(flags, 16).ok()?;
    Some((trace, parent, flags))
}

// ---------------------------------------------------------------------------------------
// One request

static TRACEPARENT: HeaderName = HeaderName::from_static("traceparent");

/// The trace context of one sampled request.
#[derive(Debug, Clone)]
pub struct Trace {
    pub trace_id: [u8; 16],
    parent: Option<[u8; 8]>,
    server: [u8; 8],
    client: [u8; 8],
    /// When the request began, in wall-clock time, and as an instant to measure from.
    start: SystemTime,
    started: Instant,
}

impl Trace {
    /// The trace of a request, if it is to be recorded: a client's sampled `traceparent`
    /// joins its trace, an unsampled one is followed (nothing recorded), and without one
    /// `sample` decides. `since` is how long ago the request began.
    pub fn start(plan: &Plan, req: &RequestHeader, since: Duration) -> Option<Trace> {
        let incoming = req
            .headers
            .get(&TRACEPARENT)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_traceparent);
        let (trace_id, parent) = match incoming {
            Some((_, _, flags)) if flags & 1 == 0 => return None,
            Some((t, p, _)) => (t, Some(p)),
            None => {
                let sampled = plan.ratio >= 1.0
                    || (plan.ratio > 0.0
                        && ((next_u64() >> 11) as f64 / (1u64 << 53) as f64) < plan.ratio);
                if !sampled {
                    return None;
                }
                (trace_id(), None)
            }
        };
        let now = Instant::now();
        Some(Trace {
            trace_id,
            parent,
            server: span_id(),
            client: span_id(),
            start: SystemTime::now() - since,
            started: now - since,
        })
    }

    /// The `traceparent` for the upstream: this trace, conduit's CLIENT span, sampled.
    pub fn traceparent(&self) -> HeaderValue {
        HeaderValue::try_from(format!(
            "00-{}-{}-01",
            hex(&self.trace_id),
            hex(&self.client)
        ))
        .expect("hex is a valid header value")
    }

    fn at(&self, t: Instant) -> u64 {
        let wall = self.start + t.saturating_duration_since(self.started);
        wall.duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64)
    }
}

/// What a finished request tells its spans.
pub struct Done<'a> {
    pub method: &'a str,
    pub scheme: &'static str,
    pub host: &'a str,
    pub uri: &'a str,
    pub proto: &'static str,
    pub status: u16,
    pub client: Option<IpAddr>,
    pub user_agent: &'a str,
    pub site: Option<&'a str>,
    pub request_id: &'a str,
    pub bytes_sent: usize,
    pub bytes_received: u64,
    pub error: Option<&'a str>,
    pub blocked_by: Option<&'a str>,
    pub cache: Option<&'a str>,
    /// The upstream request: its backend, when it began, its status, and the retries.
    pub upstream: Option<&'a str>,
    pub upstream_start: Option<Instant>,
    pub upstream_status: Option<u16>,
    pub retries: u32,
}

const KIND_SERVER: u8 = 2;
const KIND_CLIENT: u8 = 3;
const STATUS_ERROR: u8 = 2;

/// Queue the spans of a finished request for the exporter.
pub fn finish(t: Trace, d: &Done<'_>) {
    let end = t.at(Instant::now());
    let (path, query) = d.uri.split_once('?').unwrap_or((d.uri, ""));
    let mut attrs = vec![
        attr("http.request.method", d.method.into()),
        attr("url.scheme", d.scheme.into()),
        attr("url.path", path.into()),
        attr("server.address", d.host.into()),
        attr(
            "network.protocol.version",
            d.proto.trim_start_matches("HTTP/").into(),
        ),
        attr("http.response.status_code", d.status.into()),
        attr("http.response.body.size", (d.bytes_sent as u64).into()),
        attr("conduit.request_id", d.request_id.into()),
    ];
    if !query.is_empty() {
        attrs.push(attr("url.query", query.into()));
    }
    if d.bytes_received > 0 {
        attrs.push(attr("http.request.body.size", d.bytes_received.into()));
    }
    if let Some(ip) = d.client {
        attrs.push(attr("client.address", ip.to_string().into()));
    }
    if !d.user_agent.is_empty() {
        attrs.push(attr("user_agent.original", d.user_agent.into()));
    }
    for (k, v) in [
        ("conduit.site", d.site),
        ("conduit.blocked_by", d.blocked_by),
        ("conduit.cache", d.cache),
    ] {
        if let Some(v) = v {
            attrs.push(attr(k, v.into()));
        }
    }
    // A server span is an error for 5xx only: 4xx are the client's.
    let server_error = d.status >= 500;
    if let Some(e) = d.error {
        attrs.push(attr("error.type", e.into()));
    } else if server_error {
        attrs.push(attr("error.type", d.status.to_string().into()));
    }
    let name = match d.site {
        Some(site) => format!("{} {site}", d.method),
        None => d.method.to_string(),
    };
    let mut server = json!({
        "traceId": hex(&t.trace_id),
        "spanId": hex(&t.server),
        "name": name,
        "kind": KIND_SERVER,
        "startTimeUnixNano": t.at(t.started).to_string(),
        "endTimeUnixNano": end.to_string(),
        "attributes": attrs,
    });
    if let Some(p) = t.parent {
        server["parentSpanId"] = hex(&p).into();
    }
    if server_error {
        server["status"] = json!({ "code": STATUS_ERROR });
    }
    let mut spans = vec![server];
    if let (Some(backend), Some(began)) = (d.upstream, d.upstream_start) {
        let (address, port) = match backend.rsplit_once(':') {
            Some((a, p)) if p.parse::<u16>().is_ok() => {
                (a.trim_matches(['[', ']']), p.parse::<u16>().ok())
            }
            _ => (backend, None),
        };
        let mut attrs = vec![
            attr("http.request.method", d.method.into()),
            attr("server.address", address.into()),
        ];
        if let Some(port) = port {
            attrs.push(attr("server.port", port.into()));
        }
        if let Some(s) = d.upstream_status {
            attrs.push(attr("http.response.status_code", s.into()));
        }
        if d.retries > 0 {
            attrs.push(attr("http.request.resend_count", d.retries.into()));
        }
        // A client span is an error when no answer came, or a 4xx or 5xx did.
        let client_error = d.upstream_status.is_none_or(|s| s >= 400);
        if client_error {
            let what = d
                .upstream_status
                .map(|s| s.to_string())
                .or_else(|| d.error.map(str::to_string))
                .unwrap_or_else(|| "_OTHER".into());
            attrs.push(attr("error.type", what.into()));
        }
        let mut client = json!({
            "traceId": hex(&t.trace_id),
            "spanId": hex(&t.client),
            "parentSpanId": hex(&t.server),
            "name": d.method,
            "kind": KIND_CLIENT,
            "startTimeUnixNano": t.at(began).to_string(),
            "endTimeUnixNano": end.to_string(),
            "attributes": attrs,
        });
        if client_error {
            client["status"] = json!({ "code": STATUS_ERROR });
        }
        spans.push(client);
    }
    for span in spans {
        if QUEUE_.0.try_send(span).is_err() {
            metrics::OTEL_SPANS.with_label_values(&["dropped"]).inc();
        }
    }
}

type Queue = (mpsc::Sender<Value>, Mutex<Option<mpsc::Receiver<Value>>>);

static QUEUE_: LazyLock<Queue> = LazyLock::new(|| {
    let (tx, rx) = mpsc::channel(QUEUE);
    (tx, Mutex::new(Some(rx)))
});

/// Sends queued spans to the collector in batches.
pub struct Service {
    shared: Arc<Shared>,
}

impl Service {
    pub fn new(shared: Arc<Shared>) -> Service {
        Service { shared }
    }

    async fn flush(&self, batch: Vec<Value>, last_warning: &mut Option<Instant>) {
        let Some(plan) = self.shared.runtime.load().otel.clone() else {
            return;
        };
        let n = batch.len() as u64;
        match plan.send(batch).await {
            Ok(()) => {
                metrics::OTEL_SPANS.with_label_values(&["sent"]).inc_by(n);
                debug!("opentelemetry: {n} spans sent to {}", plan.label);
            }
            Err(e) => {
                metrics::OTEL_SPANS.with_label_values(&["failed"]).inc_by(n);
                // Once a minute at most: a collector that is down for a while should not
                // fill the journal.
                if last_warning.is_none_or(|t| t.elapsed() >= Duration::from_secs(60)) {
                    warn!("opentelemetry {}: {n} spans not sent: {e}", plan.label);
                    *last_warning = Some(Instant::now());
                }
            }
        }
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
        let mut last_warning = None;
        loop {
            let first = tokio::select! {
                _ = shutdown.changed() => None,
                span = rx.recv() => span,
            };
            let Some(first) = first else {
                // Stopping: what is already queued still goes.
                let mut rest = Vec::new();
                while let Ok(s) = rx.try_recv() {
                    rest.push(s);
                }
                for chunk in rest.chunks(BATCH) {
                    self.flush(chunk.to_vec(), &mut last_warning).await;
                }
                return;
            };
            let mut batch = vec![first];
            let until = tokio::time::Instant::now() + FLUSH;
            while batch.len() < BATCH {
                match tokio::time::timeout_at(until, rx.recv()).await {
                    Ok(Some(s)) => batch.push(s),
                    _ => break,
                }
            }
            self.flush(batch, &mut last_warning).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(sample: f64) -> Plan {
        let c: OpenTelemetrySection = crate::config::yaml(&format!(
            "endpoint: http://collector:4318\nsample: {sample}\nresource: {{ deployment.environment: test }}"
        ))
        .unwrap();
        Plan::build(&c).unwrap()
    }

    fn req(traceparent: Option<&str>) -> RequestHeader {
        let mut r = RequestHeader::build("GET", b"/x?y=1", None).unwrap();
        if let Some(t) = traceparent {
            r.insert_header("traceparent", t).unwrap();
        }
        r
    }

    #[test]
    fn traceparent_parsing() {
        let (t, p, f) =
            parse_traceparent("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01").unwrap();
        assert_eq!(hex(&t), "4bf92f3577b34da6a3ce929d0e0e4736");
        assert_eq!(hex(&p), "00f067aa0ba902b7");
        assert_eq!(f, 1);
        // A later version may add fields; version 00 may not.
        assert!(
            parse_traceparent("01-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01-x")
                .is_some()
        );
        for bad in [
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01-x",
            "ff-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
            "00-00000000000000000000000000000000-00f067aa0ba902b7-01",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-0000000000000000-01",
            "00-4BF92F3577B34DA6A3CE929D0E0E4736-00f067aa0ba902b7-01",
            "00-4bf92f3577b34da6a3ce929d0e0e473-00f067aa0ba902b7-01",
            "garbage",
        ] {
            assert!(parse_traceparent(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn sampling_follows_the_parent_then_the_ratio() {
        let all = plan(1.0);
        let none = plan(0.0);
        let parent = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
        let t = Trace::start(&none, &req(Some(parent)), Duration::ZERO).unwrap();
        assert_eq!(hex(&t.trace_id), "4bf92f3577b34da6a3ce929d0e0e4736");
        assert_eq!(
            t.parent.map(|p| hex(&p)).as_deref(),
            Some("00f067aa0ba902b7")
        );
        let up = t.traceparent();
        let (tt, pp, ff) = parse_traceparent(up.to_str().unwrap()).unwrap();
        assert_eq!((tt, pp, ff), (t.trace_id, t.client, 1));
        let unsampled = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-00";
        assert!(Trace::start(&all, &req(Some(unsampled)), Duration::ZERO).is_none());
        assert!(Trace::start(&none, &req(None), Duration::ZERO).is_none());
        let t = Trace::start(&all, &req(None), Duration::ZERO).unwrap();
        assert!(t.parent.is_none() && t.server != t.client);
        let half = plan(0.5);
        let n = (0..4000)
            .filter(|_| Trace::start(&half, &req(None), Duration::ZERO).is_some())
            .count();
        assert!((1700..2300).contains(&n), "{n}");
    }

    #[test]
    fn endpoint_and_resource() {
        let p = plan(1.0);
        assert_eq!(p.endpoint.to_string(), "http://collector:4318/v1/traces");
        let c: OpenTelemetrySection =
            crate::config::yaml("endpoint: https://otlp.example.com/otlp/v1/traces").unwrap();
        let q = Plan::build(&c).unwrap();
        assert_eq!(q.endpoint.path(), "/otlp/v1/traces");
        assert_eq!(q.label, "https://otlp.example.com");
        let attrs = p.resource["attributes"].to_string();
        assert!(attrs.contains(r#""key":"service.name","value":{"stringValue":"conduit"}"#));
        assert!(attrs.contains(r#""key":"deployment.environment","value":{"stringValue":"test"}"#));
        for bad in ["endpoint: ftp://x", "endpoint: http://x\nsample: 1.5"] {
            let c: OpenTelemetrySection = crate::config::yaml(bad).unwrap();
            assert!(Plan::build(&c).is_err(), "{bad}");
        }
    }
}
