# Production observation: 22–27 November 2026

Since the 24-hour soak host was retired (see [SOAK_LOCAL_20261127.md](SOAK_LOCAL_20261127.md)),
the longest-running evidence is production itself: one gateway (2 vCPU, 2 GiB, shared with
other services) where conduit replaced nginx on 22 November and serves real traffic for a few
dozen sites. This record is what that gateway shows for the releases it ran, with nothing that
names the operator, its sites, hosts or clients: only aggregates.

It is observation, not a controlled test. The traffic, the configuration and the operators'
reloads are whatever they were; nobody injected failures. It complements the soak harness
(which injects them, but for minutes) with days of an ordinary workload.

## Sources

- **The monitoring system's one-minute samples of conduit's own `/metrics`**: resident memory,
  open descriptors, CPU seconds, requests and 5xx by class, requests in flight, backends down,
  and whether conduit answered at all. Kept 31 days; read from 22 November 00:00 UTC.
- **The JSON access log** of the gateway, aggregated on the gateway (counts and percentiles
  only; nothing per client or per site leaves it).
- **conduit's journal**: process starts, graceful upgrades, warnings and errors.

## Processes

Every configuration reload on this gateway is a graceful binary upgrade (`systemctl reload`),
so a new process starts each time an operator applies a change. Processes that ran under an
hour are left out of the table.

| Started (UTC) | Release | Hours | RSS at 15 min | RSS at end | Peak | RSS slope after 15 min | FDs | CPU | Requests | 5xx |
|---|---|---:|---:|---:|---:|---:|---|---:|---:|---:|
| 22 Nov 11:04 | `f7fedd74` | 4.0 | 54.5 MiB | 88.6 | 125.5 | +15.1 MiB/h | 80–647 | 0.4 % | 24,843 | 39 |
| 22 Nov 15:11 | `f7fedd74` | 15.3 | 58.7 | 102.6 | 103.5 | +2.6 MiB/h | 101–423 | 0.6 % | 120,360 | 36 |
| 23 Nov 06:31 | `0d69c60e` | **83.8** | 64.6 | 110.7 | 152.5 | **+0.35 MiB/h** | 75–598 | 0.7 % | **937,433** | 107 |
| 26 Nov 18:24 | `c692f473` | 8.9 | 64.7 | 90.3 | 114.2 | +4.5 MiB/h | 91–564 | 0.7 % | 119,082 | 1 |
| 27 Nov 03:49 | `c692f473` | 5.9 | 55.9 | 76.5 | 82.0 | +2.7 MiB/h | 93–326 | 0.5 % | 51,380 | 1 |
| 27 Nov 09:42 | `c692f473` | 5.8 | 89.2 | 96.3 | 109.1 | +1.7 MiB/h | 142–394 | 0.4 % | 40,191 | 0 |

CPU is the process's share of one core over its life. The slope of a short process is mostly
its first day's growth (the response cache filling, allocator arenas reaching their working
size), which is why the long process is the one that says something about leaks.

### The longest process: 83.8 hours

Release `0d69c60e` ran from 23 November 06:31 to 26 November 18:24 UTC as one process, with
no restart, while serving 937,433 requests. Its resident memory in six-hour windows:

| Hours | Min | Median | Max (MiB) |
|---|---:|---:|---:|
| 0–6 | 41.6 | 87.4 | 110.5 |
| 6–12 | 83.2 | 89.6 | 111.3 |
| 12–18 | 91.2 | 94.1 | 114.9 |
| 18–24 | 93.2 | 107.7 | 122.7 |
| 24–30 | 107.2 | 110.7 | 118.5 |
| 30–36 | 105.1 | 108.4 | 116.2 |
| 36–42 | 102.1 | 105.4 | 128.3 |
| 42–48 | 107.9 | 111.7 | 117.5 |
| 48–54 | 105.5 | 110.2 | 137.4 |
| 54–60 | 104.5 | 109.0 | 114.3 |
| 60–66 | 107.6 | 110.6 | 121.2 |
| 66–72 | 115.3 | 117.8 | 152.5 |
| 72–78 | 117.5 | 121.5 | 125.8 |
| 78–84 | 109.4 | 112.5 | 121.1 |

After the first day the median stays between 105 and 122 MiB for 60 hours and ends where it
was at hour 24; the peaks come back down. Descriptors stayed within 75–598 (they follow open
client connections). This is the most direct evidence so far that a conduit process does not
grow without bound under a real workload. Production runs at 100–120 MiB where the soak
harness peaks near 60 MiB because of the larger configuration and the response cache.

## The current release: `c692f473`

From its installation (26 November 18:24 UTC) to 27 November 15:28 UTC, about 21 hours:

- **218,304 requests**: 87.9 % 2xx, 1.3 % 3xx, 10.8 % 4xx (mostly 401 from applications and
  refusals by CrowdSec and `block_exploits`), **2 answered with 5xx**. HTTP/2 54 %, HTTP/1.1
  46 %.
- Request duration, client to last byte, including the upstream: p50 2.4 ms, p95 75.5 ms,
  p99 202.8 ms; the upstreams' own header time is p50 2.5 ms and p99 193.6 ms, so conduit's
  share is small.
- **Eight graceful upgrades** by operators applying configuration changes (seven within 26
  minutes). 2,773 requests fell within 90 seconds of one; none of them failed. The only
  errors in those windows are 18 WebSockets the old process closed when it exited (`Cancelled`,
  as designed) and one HTTP/2 stream a client reset.
- conduit answered the monitoring system at every one-minute sample since 22 November (0 of
  8,129 samples down). Backends were reported down in 330 of those minutes; those are the
  applications behind it, not conduit.
- No panics. Errors in the access log are clients going away: HTTP/2 streams the client reset
  (205, most after the response had started), WebSockets closed at upgrades (18), writes to a client that had left
  (10).

### What it showed

1. **A client that hangs up on a refusal was logged as a server error.** In the 3.5 days of
   `0d69c60e`, 55 of the 107 5xx were 500s with no upstream involved: clients banned by
   CrowdSec or refused by `block_exploits` that reset the connection while the block page was
   written. Each also wrote an ERROR line to the journal. Fixed: such a write failure is the
   client's (499, or the status already sent) and is not logged as an error; reproduced
   before and after with 200 reset connections (200 ERROR lines, then none). The other 5xx of
   that period were answered by the upstreams themselves (503, 500, 502, 501).
2. **Failed TLS handshakes are logged at ERROR.** About 8,700 in 21 hours, from scanners and
   clients with no matching certificate, in bursts (over 4,000 in one hour). They are not
   faults of conduit, but at that level they hide real errors in the journal. Changed: they
   are counted in `conduit_tls_handshake_failures_total{reason}` (closed, incompatible,
   not_tls, timeout, other) and logged at debug; checked against a local TLS listener with
   plain HTTP, an RSA-only client against an ECDSA certificate and handshakes cut short
   (3, 2 and 4 counted, no ERROR line). Of the 8,836 on the gateway, 46 % were clients
   closing mid-handshake, 45 % had no signature algorithm, cipher or version in common, 8 %
   were not TLS.

## Limits

- One gateway, one workload, no injected failures. Upstream resets, certificate rotation and
  forced upgrades under load are covered by the soak harness and the end-to-end tests, not
  here.
- The monitoring system's history starts on 22 November, so it covers the releases since
  conduit went into production, not earlier builds.
- Resident memory includes the response cache, whose size is bounded by configuration;
  a growing cache and a leak look the same until the cache is full.
