//! A bounded, in-memory traffic summary for the web console: the last hour of request
//! rate, 5xx rate, p99 latency, requests in flight and refusals per plugin, one point per
//! minute.
//!
//! A sampler reads the process's own Prometheus counters every [STEP] and keeps the last
//! hour of samples (about 70 KiB). Nothing on the request path changes; the summary is
//! derived from counters the proxy already keeps. It is an at-a-glance view, not a metrics
//! store: it starts empty with the process and Prometheus remains the source for history.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use prometheus::core::Collector;
use serde_json::{Value, json};

use crate::metrics;

/// Sampling period.
pub const STEP: Duration = Duration::from_secs(10);
/// Samples per point (one minute).
const PER_POINT: usize = 6;
/// Points kept (one hour).
const POINTS: usize = 60;
const CAPACITY: usize = POINTS * PER_POINT + 1;

/// Where refusals come from, in display order.
pub const BLOCKERS: [&str; 7] = [
    "block_exploits",
    "crowdsec",
    "appsec",
    "rate_limit",
    "concurrency",
    "basic_auth",
    "forward_auth",
];

/// Totals since start (counters) and the in-flight gauge at one instant.
#[derive(Clone, Debug, Default, PartialEq)]
struct Sample {
    at: u64,
    requests: u64,
    errors: u64,
    /// Cumulative request-duration bucket counts across sites, one per upper bound.
    latency: Vec<u64>,
    in_flight: i64,
    /// Long-lived responses open (WebSocket, SSE), apart from `in_flight`.
    streams: i64,
    blocked: [u64; BLOCKERS.len()],
}

static RING: Mutex<VecDeque<Sample>> = Mutex::new(VecDeque::new());

fn label<'a>(m: &'a prometheus::proto::Metric, name: &str) -> &'a str {
    m.get_label()
        .iter()
        .find(|l| l.name() == name)
        .map_or("", |l| l.value())
}

fn counters(c: &impl Collector, mut f: impl FnMut(&prometheus::proto::Metric, u64)) {
    for mf in c.collect() {
        for m in mf.get_metric() {
            f(m, m.get_counter().get_value() as u64);
        }
    }
}

fn blocker(name: &str) -> Option<usize> {
    BLOCKERS.iter().position(|b| *b == name)
}

fn take() -> Sample {
    let mut s = Sample {
        at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
        in_flight: metrics::IN_FLIGHT.get(),
        streams: metrics::streams_open(),
        ..Sample::default()
    };
    counters(&*metrics::REQUESTS, |m, v| {
        s.requests += v;
        if label(m, "code") == "5xx" {
            s.errors += v;
        }
    });
    for mf in metrics::DURATION.collect() {
        for m in mf.get_metric() {
            let h = m.get_histogram();
            let buckets = h.get_bucket();
            if s.latency.len() < buckets.len() + 1 {
                s.latency.resize(buckets.len() + 1, 0);
            }
            for (i, b) in buckets.iter().enumerate() {
                s.latency[i] += b.cumulative_count();
            }
            // The implicit +Inf bucket.
            s.latency[buckets.len()] += h.get_sample_count();
        }
    }
    counters(&*metrics::EXPLOITS, |m, v| {
        if label(m, "action") == "block" {
            s.blocked[0] += v;
        }
    });
    counters(&*metrics::CROWDSEC_BLOCKED, |m, v| {
        if let Some(i) = blocker(label(m, "by")) {
            s.blocked[i] += v;
        }
    });
    counters(&*metrics::LIMIT_REFUSED, |m, v| {
        if let Some(i) = blocker(label(m, "limit")) {
            s.blocked[i] += v;
        }
    });
    counters(&*metrics::AUTH, |m, v| {
        if label(m, "result") == "deny"
            && let Some(i) = blocker(label(m, "plugin"))
        {
            s.blocked[i] += v;
        }
    });
    s
}

fn record(s: Sample) {
    let mut ring = RING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if ring.len() == CAPACITY {
        ring.pop_front();
    }
    ring.push_back(s);
}

/// Sample now and then every [STEP] until shutdown.
pub async fn run(mut shutdown: pingora::server::ShutdownWatch) {
    let mut tick = tokio::time::interval(STEP);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = shutdown.changed() => return,
            _ = tick.tick() => record(take()),
        }
    }
}

/// The request-duration histogram's bucket bounds, in milliseconds.
const BOUNDS_MS: [f64; metrics::LATENCY_BUCKETS.len()] = {
    let mut ms = [0.0; metrics::LATENCY_BUCKETS.len()];
    let mut i = 0;
    while i < ms.len() {
        ms[i] = metrics::LATENCY_BUCKETS[i] * 1000.0;
        i += 1;
    }
    ms
};

/// The 99th percentile from bucket-count deltas, interpolated within its bucket; `None`
/// without requests.
#[derive(Debug, Clone, Copy, PartialEq)]
enum P99 {
    Within(f64),
    /// Above the last bucket bound: only "more than" it is known.
    Above(f64),
}

fn p99(new: &[u64], old: &[u64]) -> Option<P99> {
    let delta = |i: usize| {
        new.get(i)
            .copied()
            .unwrap_or(0)
            .saturating_sub(old.get(i).copied().unwrap_or(0))
    };
    let total = delta(new.len().checked_sub(1)?);
    if total == 0 {
        return None;
    }
    let rank = (total as f64 * 0.99).ceil() as u64;
    let mut below = 0u64;
    for (i, &upper) in BOUNDS_MS.iter().enumerate() {
        let at = delta(i);
        if at >= rank {
            let lower = if i == 0 { 0.0 } else { BOUNDS_MS[i - 1] };
            let inside = at - below;
            let frac = if inside == 0 {
                1.0
            } else {
                (rank - below) as f64 / inside as f64
            };
            return Some(P99::Within(
                ((lower + (upper - lower) * frac) * 10.0).round() / 10.0,
            ));
        }
        below = at;
    }
    Some(P99::Above(BOUNDS_MS[BOUNDS_MS.len() - 1]))
}

fn point(new: &Sample, old: &Sample) -> Value {
    let secs = new.at.saturating_sub(old.at).max(1) as f64;
    let per_min = |n: u64, o: u64| (n.saturating_sub(o) as f64 * 60.0 / secs).round() as u64;
    // Above the histogram's last bound the value is that bound and `p99_over` says the
    // real one is higher.
    let p99 = p99(&new.latency, &old.latency);
    json!({
        "at": new.at,
        "requests": per_min(new.requests, old.requests),
        "errors_5xx": per_min(new.errors, old.errors),
        "p99_ms": p99.map(|p| match p {
            P99::Within(ms) | P99::Above(ms) => ms,
        }),
        "p99_over": matches!(p99, Some(P99::Above(_))),
        "in_flight": new.in_flight,
        "streams_open": new.streams,
        "blocked": (0..BLOCKERS.len())
            .map(|i| new.blocked[i].saturating_sub(old.blocked[i]))
            .sum::<u64>(),
    })
}

/// The summary as JSON: `points` oldest first (per-minute rates over a sliding minute
/// ending at each point), `current` (the newest point), and refusals per plugin over the
/// covered window. Counters that go down (a reload removed a site's series) count as zero.
pub fn json() -> Value {
    let ring = RING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    build(ring.iter().collect())
}

fn build(ring: Vec<&Sample>) -> Value {
    let n = ring.len();
    let mut points = Vec::new();
    // Newest first, stepping back a minute at a time, then reversed.
    let mut end = n;
    while end >= 2 && points.len() < POINTS {
        let new = ring[end - 1];
        let start = end.saturating_sub(PER_POINT + 1);
        let old = ring[start];
        points.push(point(new, old));
        if start == 0 {
            break;
        }
        end = start + 1;
    }
    points.reverse();
    let (first, last) = (ring.first(), ring.last());
    let blocked: Vec<Value> = match (first, last) {
        (Some(f), Some(l)) => BLOCKERS
            .iter()
            .enumerate()
            .map(|(i, by)| json!({ "by": by, "count": l.blocked[i].saturating_sub(f.blocked[i]) }))
            .collect(),
        _ => Vec::new(),
    };
    let covered = match (first, last) {
        (Some(f), Some(l)) => l.at.saturating_sub(f.at),
        _ => 0,
    };
    json!({
        "step_seconds": STEP.as_secs(),
        "point_seconds": STEP.as_secs() * PER_POINT as u64,
        "covered_seconds": covered,
        "points": points,
        "current": points.last().cloned().unwrap_or(Value::Null),
        "blocked": blocked,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(at: u64, requests: u64, errors: u64, fast: u64, slow: u64) -> Sample {
        // `fast` requests within 5 ms, `slow` within 250 ms.
        let mut latency = vec![0u64; BOUNDS_MS.len() + 1];
        for (i, b) in BOUNDS_MS.iter().enumerate() {
            latency[i] = if *b >= 250.0 {
                fast + slow
            } else if *b >= 5.0 {
                fast
            } else {
                0
            };
        }
        latency[BOUNDS_MS.len()] = fast + slow;
        Sample {
            at,
            requests,
            errors,
            latency,
            in_flight: 3,
            streams: 2,
            blocked: [1, 0, 0, 0, 0, 0, 0],
        }
    }

    #[test]
    fn empty_and_single_sample_have_no_points() {
        assert_eq!(build(vec![])["points"], json!([]));
        let s = sample(0, 0, 0, 0, 0);
        assert_eq!(build(vec![&s])["points"], json!([]));
        assert_eq!(build(vec![&s])["current"], Value::Null);
    }

    #[test]
    fn per_minute_rates_and_p99() {
        let a = sample(1000, 100, 0, 100, 0);
        let b = sample(1060, 1300, 12, 1188, 12);
        let v = build(vec![&a, &b]);
        let p = &v["current"];
        assert_eq!(p["requests"], 1200);
        assert_eq!(p["errors_5xx"], 12);
        assert_eq!(p["in_flight"], 3);
        assert_eq!(p["streams_open"], 2);
        // 1100 new requests: 1088 fast, 12 slow; rank 1089 falls in the 100–250 ms bucket.
        let ms = p["p99_ms"].as_f64().unwrap();
        assert!((100.0..=250.0).contains(&ms), "{ms}");
        assert_eq!(p["p99_over"], false);
    }

    #[test]
    fn p99_above_the_last_bound_says_so() {
        // 100 requests, 2 of them longer than the last bound (only in the +Inf bucket).
        let last = BOUNDS_MS.len();
        let old = vec![0u64; last + 1];
        let mut new = vec![98u64; last + 1];
        new[last] = 100;
        assert_eq!(p99(&new, &old), Some(P99::Above(60_000.0)));
        // 1 of 100 above: the 99th is still within the buckets.
        new[..last].fill(99);
        assert!(matches!(p99(&new, &old), Some(P99::Within(ms)) if ms <= 60_000.0));
        let mut a = sample(0, 0, 0, 0, 0);
        let mut b = sample(60, 100, 0, 0, 0);
        a.latency = old;
        b.latency = vec![98; last + 1];
        b.latency[last] = 100;
        let p = &build(vec![&a, &b])["current"];
        assert_eq!(
            (p["p99_ms"].as_f64(), &p["p99_over"]),
            (Some(60_000.0), &json!(true))
        );
    }

    #[test]
    fn counter_reset_counts_as_zero_and_no_requests_has_no_p99() {
        let a = sample(0, 500, 5, 500, 0);
        let b = sample(60, 10, 0, 10, 0);
        let p = &build(vec![&a, &b])["current"];
        assert_eq!(p["requests"], 0);
        assert_eq!(p["p99_ms"], Value::Null);
        assert_eq!(p["p99_over"], false);
    }

    #[test]
    fn an_hour_of_samples_gives_sixty_minute_points() {
        let samples: Vec<Sample> = (0..CAPACITY as u64)
            .map(|i| sample(i * 10, i * 60, 0, i * 60, 0))
            .collect();
        let v = build(samples.iter().collect());
        let points = v["points"].as_array().unwrap();
        assert_eq!(points.len(), POINTS);
        assert!(points.iter().all(|p| p["requests"] == 360));
        assert_eq!(v["covered_seconds"], 3600);
        assert_eq!(
            v["blocked"][0],
            json!({ "by": "block_exploits", "count": 0 })
        );
    }

    #[test]
    fn take_reads_live_counters() {
        crate::metrics::init();
        let s = take();
        assert!(s.at > 0);
        assert!(s.latency.is_empty() || s.latency.len() == BOUNDS_MS.len() + 1);
    }
}
