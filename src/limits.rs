//! `rate_limit` and `concurrency`: per-client limits on top of pingora-limits' count-min
//! sketches, so memory stays fixed (64 KiB and 32 KiB per plugin) however many clients come.
//! A sketch can only overestimate: an unlucky client may be counted with another one, never
//! less than it sent.
//!
//! Counts outlive reloads: a plugin whose site, position and settings are unchanged takes over
//! its predecessor's state, so a reload neither hands out a fresh allowance nor forgets the
//! requests still in flight.
//!
//! `mode: log` lets requests over a limit through and only counts them, to try a limit out.
//! `block_for` (rate_limit) refuses a key for that long once it went over, like a mitigation
//! timeout. The clients that went over most recently are kept (at most 1024, the oldest
//! dropped first) for the console; a key read from a header is shown as a fingerprint, never
//! as its value.

use std::collections::HashMap;
use std::hash::BuildHasher;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::{Duration, Instant};

use http::{HeaderName, HeaderValue, header};
use pingora_limits::estimator::Estimator;
use pingora_limits::rate::Rate;
use prometheus::IntCounter;

use crate::config::{ConcurrencyConfig, ExploitMode, RateLimitConfig};
use crate::metrics;
use crate::plugin::{Local, Plugin};
use crate::rules::{Matcher, RequestView};
use serde_json::{Value, json};

type Hasher = foldhash::fast::RandomState;

/// What requests are counted by.
#[derive(Debug)]
enum Key {
    ClientIp,
    Host,
    Header(HeaderName),
}

impl Key {
    fn parse(s: &str) -> Result<Key, String> {
        match s.trim() {
            "client_ip" => Ok(Key::ClientIp),
            "host" => Ok(Key::Host),
            other => match other.strip_prefix("header:") {
                Some(name) => HeaderName::try_from(name.trim())
                    .map(Key::Header)
                    .map_err(|_| format!("invalid header name in key {s:?}")),
                None => Err(format!(
                    "key {s:?}: expected client_ip, host or header:<name>"
                )),
            },
        }
    }

    fn of(&self, req: &RequestView<'_>, h: &Hasher) -> u64 {
        match self {
            Key::ClientIp => h.hash_one(client(req.client)),
            Key::Host => h.hash_one(("host", req.host)),
            Key::Header(name) => match req.headers.get(name) {
                Some(v) => h.hash_one(("header", v.as_bytes())),
                None => h.hash_one(client(req.client)),
            },
        }
    }
}

impl Key {
    /// Who a key stands for, for the console: the address (IPv6 as its /64), the host, or a
    /// header's name with a fingerprint of its value (an API key is never shown).
    fn display(&self, req: &RequestView<'_>, key: u64) -> String {
        match self {
            Key::Host => format!("host {}", req.host),
            Key::Header(name) if req.headers.contains_key(name) => {
                format!("{name} #{:08x}", (key >> 32) as u32)
            }
            Key::ClientIp | Key::Header(_) => match client(req.client) {
                Some(IpAddr::V6(v6)) => format!("{v6}/64"),
                Some(v4) => v4.to_string(),
                None => "unknown client".into(),
            },
        }
    }
}

/// A client address as counted: IPv4-mapped IPv6 as IPv4, IPv6 by its /64, which one
/// subscriber usually holds whole.
fn client(ip: Option<IpAddr>) -> Option<IpAddr> {
    match ip?.to_canonical() {
        IpAddr::V6(v6) => Some(IpAddr::V6((u128::from(v6) & (u128::MAX << 64)).into())),
        v4 => Some(v4),
    }
}

fn check_status(status: u16) -> Result<(), String> {
    if (400..=599).contains(&status) {
        Ok(())
    } else {
        Err(format!("status {status} must be 4xx or 5xx"))
    }
}

/// State kept across reloads, by site, position in the chain and settings.
static CARRIED: LazyLock<Mutex<HashMap<String, Weak<dyn std::any::Any + Send + Sync>>>> =
    LazyLock::new(Default::default);

fn carried<T: Send + Sync + 'static>(id: String, new: impl FnOnce() -> T) -> Arc<T> {
    let mut map = CARRIED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    map.retain(|_, w| w.strong_count() > 0);
    if let Some(old) = map.get(&id).and_then(Weak::upgrade)
        && let Ok(old) = old.downcast::<T>()
    {
        return old;
    }
    let state = Arc::new(new());
    let any: Arc<dyn std::any::Any + Send + Sync> = state.clone();
    map.insert(id, Arc::downgrade(&any));
    state
}

// ---- the clients that went over a limit, for the console ----

struct Hit {
    who: String,
    client: Option<IpAddr>,
    refused: u64,
    logged: u64,
    first: u64,
    last: u64,
    /// Unix seconds a `block_for` penalty ends.
    blocked_until: Option<u64>,
}

type HitKey = (Arc<str>, usize, &'static str, u64);

const HITS_MAX: usize = 1024;

static HITS: LazyLock<Mutex<HashMap<HitKey, Hit>>> = LazyLock::new(Default::default);

/// Note a request over a limit: refused, or only logged.
#[allow(clippy::too_many_arguments)]
fn note(
    site: &Arc<str>,
    index: usize,
    kind: &'static str,
    key: u64,
    req: &RequestView<'_>,
    who: impl FnOnce() -> String,
    logged: bool,
    blocked_until: Option<u64>,
) {
    let now = crate::timefmt::now_secs();
    let mut hits = HITS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let id = (site.clone(), index, kind, key);
    if !hits.contains_key(&id) && hits.len() >= HITS_MAX {
        // Make room in one go: the eighth seen least recently goes, so a flood of new
        // clients does not scan the whole list on every refusal.
        let mut by_last: Vec<(u64, HitKey)> =
            hits.iter().map(|(k, h)| (h.last, k.clone())).collect();
        by_last.sort_unstable_by_key(|(last, _)| *last);
        for (_, k) in by_last.into_iter().take(HITS_MAX / 8) {
            hits.remove(&k);
        }
    }
    let h = hits.entry(id).or_insert_with(|| Hit {
        who: who(),
        client: req.client,
        refused: 0,
        logged: 0,
        first: now,
        last: now,
        blocked_until: None,
    });
    h.last = now;
    h.client = req.client.or(h.client);
    if logged {
        h.logged += 1;
    } else {
        h.refused += 1;
    }
    if blocked_until.is_some() {
        h.blocked_until = blocked_until;
    }
}

/// The log line of a request over a limit in log mode (throttled like block_exploits').
fn log_over(site: &str, index: usize, kind: &str, who: &str, req: &RequestView<'_>) {
    if crate::exploits::may_log() {
        let uri = &req.uri[..req.uri.len().min(300)];
        log::warn!(
            "{kind}: over the limit (log mode, let through): site {site}, rule #{}, {who}, {} {}{}",
            index + 1,
            req.method,
            req.host,
            String::from_utf8_lossy(uri).escape_debug(),
        );
    }
}

/// The clients that went over a limit, the most recent first.
pub fn recent(limit: usize) -> Vec<Value> {
    let now = crate::timefmt::now_secs();
    let hits = HITS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut list: Vec<(&HitKey, &Hit)> = hits.iter().collect();
    list.sort_by_key(|a| std::cmp::Reverse(a.1.last));
    list.into_iter()
        .take(limit)
        .map(|((site, index, kind, _), h)| {
            json!({
                "site": &**site,
                "rule": index + 1,
                "kind": kind,
                "who": h.who,
                "client": h.client.map(|c| c.to_string()),
                "refused": h.refused,
                "logged": h.logged,
                "first_seen": h.first,
                "last_seen": h.last,
                "blocked_until": h.blocked_until.filter(|u| *u > now),
            })
        })
        .collect()
}

/// How many keys a `block_for` penalty refuses right now.
pub fn blocked_now() -> usize {
    let now = crate::timefmt::now_secs();
    HITS.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .values()
        .filter(|h| h.blocked_until.is_some_and(|u| u > now))
        .count()
}

/// Per rule, since its settings last changed (kept across reloads like the counts).
#[derive(Default)]
struct Tally {
    refused: AtomicU64,
    logged: AtomicU64,
}

const PENALTIES_MAX: usize = 65_536;

struct Window {
    rate: Rate,
    hasher: Hasher,
    /// The same key always holds the same lock across the read-and-observe decision.
    /// Independent keys can proceed on other shards; the fixed-size sketch stays bounded.
    admission: [Mutex<()>; 64],
    /// `block_for`: keys refused until then (at most `PENALTIES_MAX`; when full of live
    /// penalties a new one is not added, and the limit itself still applies).
    penalties: Mutex<HashMap<u64, Instant>>,
    tally: Tally,
}

/// `rate_limit`: at most `requests` per `per`, over a sliding window (the previous window's
/// count, weighted by how much of it still overlaps, plus the current one's).
pub struct RateLimit {
    window: Arc<Window>,
    limit: f64,
    key: Key,
    matcher: Option<Matcher>,
    status: u16,
    retry_after: HeaderValue,
    refused: IntCounter,
    logged: IntCounter,
    log_only: bool,
    block_for: Option<Duration>,
    site: Arc<str>,
    index: usize,
    describe: Value,
}

impl RateLimit {
    pub fn new(c: &RateLimitConfig, site: &str, index: usize) -> Result<RateLimit, String> {
        if c.requests == 0 {
            return Err("requests must be at least 1".into());
        }
        let per = c.per.0;
        if per < Duration::from_millis(100) {
            return Err("per must be at least 100ms".into());
        }
        check_status(c.status)?;
        let log_only = c.mode == ExploitMode::Log;
        let block_for = c.block_for.map(|d| d.0);
        if let Some(d) = block_for {
            if log_only {
                return Err("block_for has no effect with mode: log; remove one".into());
            }
            if d < Duration::from_secs(1) || d > Duration::from_secs(86_400) {
                return Err("block_for must be between 1s and 24h".into());
            }
        }
        let window = carried(format!("rate\n{site}\n{index}\n{c:?}"), || Window {
            rate: Rate::new(per),
            hasher: Hasher::default(),
            admission: std::array::from_fn(|_| Mutex::new(())),
            penalties: Mutex::new(HashMap::new()),
            tally: Tally::default(),
        });
        Ok(RateLimit {
            window,
            limit: f64::from(c.requests),
            key: Key::parse(&c.key)?,
            matcher: c.matcher.as_ref().map(Matcher::compile).transpose()?,
            status: c.status,
            retry_after: HeaderValue::from(per.as_secs_f64().ceil().max(1.0) as u64),
            refused: metrics::LIMIT_REFUSED.with_label_values(&[site, "rate_limit"]),
            logged: metrics::LIMIT_LOGGED.with_label_values(&[site, "rate_limit"]),
            log_only,
            block_for,
            site: Arc::from(site),
            index,
            describe: json!({
                "kind": "rate_limit",
                "index": index,
                "requests": c.requests,
                "per_seconds": per.as_secs_f64(),
                "key": c.key,
                "match": c.matcher.as_ref().map(|m| m.summary()),
                "status": c.status,
                "mode": if log_only { "log" } else { "block" },
                "block_for_seconds": block_for.map(|d| d.as_secs()),
            }),
        })
    }
}

impl RateLimit {
    /// The end of the key's `block_for` penalty, while it lasts.
    fn penalty(&self, key: u64) -> Option<Instant> {
        self.block_for?;
        let now = Instant::now();
        let mut p = self
            .window
            .penalties
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match p.get(&key) {
            Some(until) if *until > now => Some(*until),
            Some(_) => {
                p.remove(&key);
                None
            }
            None => None,
        }
    }

    fn start_penalty(&self, key: u64, d: Duration) -> Instant {
        let now = Instant::now();
        let until = now + d;
        let mut p = self
            .window
            .penalties
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if p.len() >= PENALTIES_MAX {
            p.retain(|_, u| *u > now);
        }
        if p.len() < PENALTIES_MAX {
            p.insert(key, until);
        }
        until
    }

    fn refuse(&self, req: &RequestView<'_>, key: u64, until: Option<Instant>) -> Local {
        self.refused.inc();
        self.window.tally.refused.fetch_add(1, Relaxed);
        let left = until.map(|u| {
            u.saturating_duration_since(Instant::now())
                .as_secs_f64()
                .ceil()
                .max(1.0) as u64
        });
        note(
            &self.site,
            self.index,
            "rate_limit",
            key,
            req,
            || self.key.display(req, key),
            false,
            left.map(|s| crate::timefmt::now_secs() + s),
        );
        let mut l = Local::status(self.status);
        let retry = left.map_or_else(|| self.retry_after.clone(), HeaderValue::from);
        l.headers.push((header::RETRY_AFTER, retry));
        l.blocked_by = Some("rate_limit");
        l
    }
}

impl Plugin for RateLimit {
    fn name(&self) -> &'static str {
        "rate_limit"
    }

    fn needs_path(&self) -> bool {
        self.matcher.is_some()
    }

    fn describe(&self) -> Option<Value> {
        let mut d = self.describe.clone();
        d["refused"] = json!(self.window.tally.refused.load(Relaxed));
        d["logged"] = json!(self.window.tally.logged.load(Relaxed));
        Some(d)
    }

    fn request(&self, req: &RequestView<'_>) -> Option<Local> {
        if self.matcher.as_ref().is_some_and(|m| !m.is_match(req)) {
            return None;
        }
        let w = &self.window;
        let key = self.key.of(req, &w.hasher);
        if let Some(until) = self.penalty(key) {
            return Some(self.refuse(req, key, Some(until)));
        }
        let admitted = {
            let _guard = w.admission[key as usize % w.admission.len()]
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let used = w.rate.rate_with(&key, |c| {
                c.prev_samples as f64 * (1.0 - c.current_interval_fraction) + c.curr_samples as f64
            });
            if used + 1.0 <= self.limit {
                w.rate.observe(&key, 1);
                true
            } else {
                false
            }
        };
        if admitted {
            return None;
        }
        if self.log_only {
            self.logged.inc();
            w.tally.logged.fetch_add(1, Relaxed);
            let who = self.key.display(req, key);
            log_over(&self.site, self.index, "rate_limit", &who, req);
            note(
                &self.site,
                self.index,
                "rate_limit",
                key,
                req,
                || who,
                true,
                None,
            );
            return None;
        }
        let until = self.block_for.map(|d| self.start_penalty(key, d));
        Some(self.refuse(req, key, until))
    }
}

struct InFlight {
    counts: Estimator,
    hasher: Hasher,
    tally: Tally,
}

/// A request counted by `concurrency`; it stops counting when dropped with the request.
pub struct Held {
    state: Arc<InFlight>,
    key: u64,
}

impl Drop for Held {
    fn drop(&mut self) {
        self.state.counts.decr(self.key, 1);
    }
}

/// `concurrency`: at most `max` requests of one client being processed at once, from the
/// request header until the response is sent.
pub struct Concurrency {
    state: Arc<InFlight>,
    max: isize,
    key: Key,
    matcher: Option<Matcher>,
    status: u16,
    refused: IntCounter,
    logged: IntCounter,
    log_only: bool,
    site: Arc<str>,
    index: usize,
    describe: Value,
}

impl Concurrency {
    pub fn new(c: &ConcurrencyConfig, site: &str, index: usize) -> Result<Concurrency, String> {
        if c.max == 0 {
            return Err("max must be at least 1".into());
        }
        check_status(c.status)?;
        let state = carried(format!("concurrency\n{site}\n{index}\n{c:?}"), || {
            InFlight {
                counts: Estimator::new(4, 1024),
                hasher: Hasher::default(),
                tally: Tally::default(),
            }
        });
        let log_only = c.mode == ExploitMode::Log;
        Ok(Concurrency {
            state,
            max: c.max as isize,
            key: Key::parse(&c.key)?,
            matcher: c.matcher.as_ref().map(Matcher::compile).transpose()?,
            status: c.status,
            refused: metrics::LIMIT_REFUSED.with_label_values(&[site, "concurrency"]),
            logged: metrics::LIMIT_LOGGED.with_label_values(&[site, "concurrency"]),
            log_only,
            site: Arc::from(site),
            index,
            describe: json!({
                "kind": "concurrency",
                "index": index,
                "max": c.max,
                "key": c.key,
                "match": c.matcher.as_ref().map(|m| m.summary()),
                "status": c.status,
                "mode": if log_only { "log" } else { "block" },
            }),
        })
    }
}

impl Plugin for Concurrency {
    fn name(&self) -> &'static str {
        "concurrency"
    }

    fn needs_path(&self) -> bool {
        self.matcher.is_some()
    }

    fn describe(&self) -> Option<Value> {
        let mut d = self.describe.clone();
        d["refused"] = json!(self.state.tally.refused.load(Relaxed));
        d["logged"] = json!(self.state.tally.logged.load(Relaxed));
        Some(d)
    }

    fn admit(&self, req: &RequestView<'_>, held: &mut Vec<Held>) -> Option<Local> {
        if self.matcher.as_ref().is_some_and(|m| !m.is_match(req)) {
            return None;
        }
        let key = self.key.of(req, &self.state.hasher);
        if self.state.counts.incr(key, 1) > self.max {
            let display = || self.key.display(req, key);
            if self.log_only {
                // Let through and held like any other: it is in flight.
                self.logged.inc();
                self.state.tally.logged.fetch_add(1, Relaxed);
                let who = display();
                log_over(&self.site, self.index, "concurrency", &who, req);
                note(
                    &self.site,
                    self.index,
                    "concurrency",
                    key,
                    req,
                    || who,
                    true,
                    None,
                );
            } else {
                self.state.counts.decr(key, 1);
                self.refused.inc();
                self.state.tally.refused.fetch_add(1, Relaxed);
                note(
                    &self.site,
                    self.index,
                    "concurrency",
                    key,
                    req,
                    display,
                    false,
                    None,
                );
                let mut l = Local::status(self.status);
                l.blocked_by = Some("concurrency");
                return Some(l);
            }
        }
        held.push(Held {
            state: self.state.clone(),
            key,
        });
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parse;
    use crate::plugin::Chain;
    use http::Method;

    fn chain(site: &str, yaml: &str) -> Chain {
        let cfg = parse(&format!(
            "sites:\n  - id: {site}\n    hosts: [t]\n    upstream: http://127.0.0.1:1\n    plugins:\n{yaml}"
        ))
        .unwrap();
        Chain::build(
            &cfg.sites[0].plugins,
            site,
            None,
            &std::sync::Arc::new(crate::dns::Resolver::System),
            &mut Vec::new(),
            &mut crate::plugin::no_upstreams,
        )
        .unwrap()
    }

    fn view<'a>(
        client: &str,
        method: &'a Method,
        path: &'a [u8],
        headers: &'a http::HeaderMap,
    ) -> RequestView<'a> {
        RequestView {
            method,
            https: true,
            host: "t",
            client: client.parse().ok(),
            path,
            uri: path,
            query: b"",
            headers,
        }
    }

    #[test]
    fn rate_limit_per_client_and_match() {
        let c = chain(
            "rl",
            "      - rate_limit: { requests: 3, per: 1m, match: { method: [POST] } }\n",
        );
        let h = http::HeaderMap::new();
        let mut held = Vec::new();
        let (post, get) = (Method::POST, Method::GET);
        for _ in 0..3 {
            assert!(
                c.request(&view("192.0.2.1", &post, b"/login", &h), &mut held)
                    .is_none()
            );
        }
        let refused = c
            .request(&view("192.0.2.1", &post, b"/login", &h), &mut held)
            .unwrap();
        assert_eq!(refused.status, 429);
        assert_eq!(refused.blocked_by, Some("rate_limit"));
        assert_eq!(
            refused.headers[0],
            (header::RETRY_AFTER, HeaderValue::from(60u64))
        );
        // Refused requests do not use up the allowance; others and unmatched requests pass.
        assert!(
            c.request(&view("192.0.2.1", &post, b"/login", &h), &mut held)
                .is_some()
        );
        assert!(
            c.request(&view("192.0.2.1", &get, b"/login", &h), &mut held)
                .is_none()
        );
        assert!(
            c.request(&view("192.0.2.2", &post, b"/login", &h), &mut held)
                .is_none()
        );
        // One IPv6 /64 is one client.
        for _ in 0..3 {
            assert!(
                c.request(&view("2001:db8:1:2::1", &post, b"/", &h), &mut held)
                    .is_none()
            );
        }
        assert!(
            c.request(&view("2001:db8:1:2::ffff", &post, b"/", &h), &mut held)
                .is_some()
        );
        assert!(
            c.request(&view("2001:db8:1:3::1", &post, b"/", &h), &mut held)
                .is_none()
        );
        assert!(held.is_empty());

        // A reload with the same settings keeps the counts; other settings start over.
        let again = chain(
            "rl",
            "      - rate_limit: { requests: 3, per: 1m, match: { method: [POST] } }\n",
        );
        assert!(
            again
                .request(&view("192.0.2.1", &post, b"/", &h), &mut held)
                .is_some()
        );
        let changed = chain(
            "rl",
            "      - rate_limit: { requests: 4, per: 1m, match: { method: [POST] } }\n",
        );
        assert!(
            changed
                .request(&view("192.0.2.1", &post, b"/", &h), &mut held)
                .is_none()
        );
        drop(c);
    }

    #[test]
    fn rate_limit_by_header() {
        let c = chain(
            "rlh",
            "      - rate_limit: { requests: 1, per: 10s, key: \"header:X-Api-Key\" }\n",
        );
        let get = Method::GET;
        let mut a = http::HeaderMap::new();
        a.insert("x-api-key", HeaderValue::from_static("a"));
        let mut b = http::HeaderMap::new();
        b.insert("x-api-key", HeaderValue::from_static("b"));
        let mut held = Vec::new();
        assert!(
            c.request(&view("192.0.2.1", &get, b"/", &a), &mut held)
                .is_none()
        );
        // Same key from elsewhere: refused. Another key from the same address: allowed.
        assert!(
            c.request(&view("192.0.2.9", &get, b"/", &a), &mut held)
                .is_some()
        );
        assert!(
            c.request(&view("192.0.2.1", &get, b"/", &b), &mut held)
                .is_none()
        );
    }

    #[test]
    fn concurrency_holds_until_dropped() {
        let c = chain("cc", "      - concurrency: { max: 2, status: 503 }\n");
        let h = http::HeaderMap::new();
        let get = Method::GET;
        let mut first = Vec::new();
        let mut second = Vec::new();
        assert!(
            c.request(&view("192.0.2.1", &get, b"/", &h), &mut first)
                .is_none()
        );
        assert!(
            c.request(&view("192.0.2.1", &get, b"/", &h), &mut second)
                .is_none()
        );
        let mut third = Vec::new();
        let refused = c
            .request(&view("192.0.2.1", &get, b"/", &h), &mut third)
            .unwrap();
        assert_eq!(
            (refused.status, refused.blocked_by),
            (503, Some("concurrency"))
        );
        assert!(third.is_empty());
        assert!(
            c.request(&view("192.0.2.2", &get, b"/", &h), &mut third)
                .is_none()
        );
        // A reload keeps counting the requests in flight.
        let again = chain("cc", "      - concurrency: { max: 2, status: 503 }\n");
        let mut fourth = Vec::new();
        assert!(
            again
                .request(&view("192.0.2.1", &get, b"/", &h), &mut fourth)
                .is_some()
        );
        drop(first);
        assert!(
            again
                .request(&view("192.0.2.1", &get, b"/", &h), &mut fourth)
                .is_none()
        );
    }

    #[test]
    fn log_mode_counts_but_lets_through() {
        let c = chain(
            "rl-log",
            "      - rate_limit: { requests: 1, per: 1m, mode: log }\n",
        );
        let h = http::HeaderMap::new();
        let get = Method::GET;
        let mut held = Vec::new();
        for _ in 0..5 {
            assert!(
                c.request(&view("192.0.2.40", &get, b"/", &h), &mut held)
                    .is_none()
            );
        }
        let d = &c.describe()[0];
        assert_eq!(
            (
                d["mode"].as_str(),
                d["logged"].as_u64(),
                d["refused"].as_u64()
            ),
            (Some("log"), Some(4), Some(0))
        );
        let hit = recent(HITS_MAX)
            .into_iter()
            .find(|h| h["site"] == "rl-log")
            .unwrap();
        assert_eq!(
            (
                hit["who"].as_str(),
                hit["logged"].as_u64(),
                hit["refused"].as_u64()
            ),
            (Some("192.0.2.40"), Some(4), Some(0))
        );

        let cc = chain("cc-log", "      - concurrency: { max: 1, mode: log }\n");
        let (mut a, mut b) = (Vec::new(), Vec::new());
        assert!(
            cc.request(&view("192.0.2.41", &get, b"/", &h), &mut a)
                .is_none()
        );
        assert!(
            cc.request(&view("192.0.2.41", &get, b"/", &h), &mut b)
                .is_none()
        );
        // Let through and held: both release their count.
        assert_eq!((a.len(), b.len()), (1, 1));
        assert_eq!(cc.describe()[0]["logged"].as_u64(), Some(1));
        drop((a, b));
        let mut again = Vec::new();
        assert!(
            cc.request(&view("192.0.2.41", &get, b"/", &h), &mut again)
                .is_none()
        );
        assert_eq!(cc.describe()[0]["logged"].as_u64(), Some(1));
    }

    #[test]
    fn block_for_refuses_until_the_penalty_ends() {
        let c = chain(
            "rl-pen",
            "      - rate_limit: { requests: 2, per: 1s, block_for: 2s }\n",
        );
        let h = http::HeaderMap::new();
        let get = Method::GET;
        let mut held = Vec::new();
        let ip = "192.0.2.50";
        assert!(c.request(&view(ip, &get, b"/", &h), &mut held).is_none());
        assert!(c.request(&view(ip, &get, b"/", &h), &mut held).is_none());
        let r = c.request(&view(ip, &get, b"/", &h), &mut held).unwrap();
        assert_eq!(r.headers[0], (header::RETRY_AFTER, HeaderValue::from(2u64)));
        // The window has room again after a second, but the penalty still holds.
        std::thread::sleep(Duration::from_millis(1100));
        let r = c.request(&view(ip, &get, b"/", &h), &mut held).unwrap();
        assert_eq!(r.blocked_by, Some("rate_limit"));
        assert!(blocked_now() >= 1);
        assert!(
            c.request(&view("192.0.2.51", &get, b"/", &h), &mut held)
                .is_none()
        );
        std::thread::sleep(Duration::from_millis(1000));
        assert!(c.request(&view(ip, &get, b"/", &h), &mut held).is_none());
        assert_eq!(c.describe()[0]["block_for_seconds"].as_u64(), Some(2));
    }

    #[test]
    fn header_keys_are_shown_as_a_fingerprint() {
        let c = chain(
            "rl-fp",
            "      - rate_limit: { requests: 1, per: 1m, key: \"header:X-Api-Key\" }\n",
        );
        let get = Method::GET;
        let mut a = http::HeaderMap::new();
        a.insert("x-api-key", HeaderValue::from_static("s3cr3t-token-value"));
        let mut held = Vec::new();
        assert!(
            c.request(&view("192.0.2.60", &get, b"/", &a), &mut held)
                .is_none()
        );
        assert!(
            c.request(&view("192.0.2.60", &get, b"/", &a), &mut held)
                .is_some()
        );
        let hit = recent(HITS_MAX)
            .into_iter()
            .find(|h| h["site"] == "rl-fp")
            .unwrap();
        let who = hit["who"].as_str().unwrap();
        assert!(who.starts_with("x-api-key #"), "{who}");
        assert!(!hit.to_string().contains("s3cr3t"));
        // Without the header the client is counted by address, and shown so.
        let none = http::HeaderMap::new();
        let c6 = chain("rl-v6", "      - rate_limit: { requests: 1, per: 1m }\n");
        assert!(
            c6.request(&view("2001:db8:7:8::1", &get, b"/", &none), &mut held)
                .is_none()
        );
        assert!(
            c6.request(&view("2001:db8:7:8::2", &get, b"/", &none), &mut held)
                .is_some()
        );
        let hit = recent(HITS_MAX)
            .into_iter()
            .find(|h| h["site"] == "rl-v6")
            .unwrap();
        assert_eq!(hit["who"].as_str(), Some("2001:db8:7:8::/64"));
    }

    #[test]
    fn bad_settings() {
        let err = |yaml: &str| {
            let cfg = parse(&format!(
                "sites:\n  - id: x\n    hosts: [t]\n    upstream: http://127.0.0.1:1\n    plugins:\n{yaml}"
            ))
            .unwrap();
            match Chain::build(
                &cfg.sites[0].plugins,
                "x",
                None,
                &std::sync::Arc::new(crate::dns::Resolver::System),
                &mut Vec::new(),
                &mut crate::plugin::no_upstreams,
            ) {
                Ok(_) => panic!("built"),
                Err(e) => e,
            }
        };
        assert!(err("      - rate_limit: { requests: 0 }\n").contains("at least 1"));
        assert!(err("      - rate_limit: { requests: 1, per: 10ms }\n").contains("100ms"));
        assert!(
            err("      - rate_limit: { requests: 1, key: cookie }\n")
                .contains("expected client_ip")
        );
        assert!(err("      - concurrency: { max: 1, status: 200 }\n").contains("4xx or 5xx"));
        assert!(
            err("      - rate_limit: { requests: 1, block_for: 0s }\n")
                .contains("between 1s and 24h")
        );
        assert!(
            err("      - rate_limit: { requests: 1, block_for: 2d }\n")
                .contains("between 1s and 24h")
        );
        assert!(
            err("      - rate_limit: { requests: 1, mode: log, block_for: 1m }\n")
                .contains("no effect with mode: log")
        );
    }
}
