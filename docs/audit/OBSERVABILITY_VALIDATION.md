# Observability fixes: streams out of p99, "> 60 s", no-transform, "Not checked"

Five claims from using the console in production (the Indoteksaft gateway and a project
behind conduit), checked on 16 November 2026 against the code and, for the CDN, Cloudflare's
documentation (through Context7). All five held.

| # | Claim | Where | Verdict |
|---|---|---|---|
| 1 | WebSocket connections are timed as requests, so p99 sits at 60,000 ms whenever someone has Headlamp or the console open | `SiteMetrics::response` observed every response, including 101 and `text/event-stream`, with `ctx.start.elapsed()` at the end of the connection | true; SSE the same |
| 2 | "60,000 ms" looks measured when p99 is past the last bucket | `summary::p99` returned the last bound | true |
| 3 | The block page's contact shows as "[email protected]" behind Cloudflare | Email Address Obfuscation rewrites `mailto:` and adds a decoder script; the page's CSP (`default-src 'none'`) does not run it; Cloudflare skips responses with `Cache-Control: no-transform` | true |
| 4 | Backends without a health check show "Healthy" | Pingora's `ready()` is true when nothing checks; the console painted it green | true |
| 5 | "In flight" counts open WebSockets | the gauge rose when a request's context was made and fell when it was dropped | true |

## Changes

1. **Long-lived responses** are recognized when the upstream's response header arrives: 101
   (`websocket` when the request asked for it, `upgrade` for another protocol) or
   `text/event-stream` (not to HEAD). From then on the request leaves
   `conduit_requests_in_flight` for `conduit_streams_open{kind}`; when it ends it is counted in
   `conduit_requests_total` with its status and in `conduit_streams_total{site, kind}`, and
   timed in `conduit_stream_duration_seconds{site, kind}` (1 s to 1 day), not in
   `conduit_request_duration_seconds`. Stream series per site are made only when a stream
   ends, so sites without streams add nothing to `/metrics`. gRPC streams are left as
   requests: a bidirectional stream cannot be told from a unary call by its headers.
2. **p99 above 60 s**: the summary sends `p99_over: true` with the bound; the console shows
   "> 60 s".
3. **`no-transform`**: the block page and `crowdsec.ban_page` send
   `Cache-Control: no-store, no-transform`; conduit's own status pages (local answers and
   proxy errors) send `Cache-Control: no-transform` unless the answer set one, so a CDN may
   still cache a 404 as the status allows but cannot rewrite it.
4. **`checked`**: `/status` gives each backend `checked` (whether its pool has
   `health_check`). The console shows a pool without one as "Not checked", a grey ring per
   the design's state rule (ring is off or unknown), leaves it out of "healthy" ("2 / 2
   healthy · 53 not checked", or "53 not checked"), outlines its segment in the segment bar,
   and says "no health check" next to the pool. "Down" and "Ejected" still show: passive
   ejection works without a health check.
5. **In flight** no longer includes streams; the console adds "plus N open streams
   (WebSocket, SSE)" under the figure when there are any. Addresses of unchecked backends
   are not set in bold, which the Upstreams table keeps for Down and Ejected.

![Overview: p99 above the last bound and open streams apart from in flight (summary data substituted in the browser)](observability/overview-p99-streams.png)

![Upstreams: a pool without health_check, "Not checked" and left out of healthy](observability/upstreams-not-checked.png)

The first picture was taken with the summary answer replaced in the browser (p99 past the
last bound for the last four minutes, three open streams), since neither happens in the
local demo on demand; the second is the demo as it runs. The console's capture script
(axe WCAG 2.2 AA, overflow, CSP, console errors) passes on both screens, light and dark,
1440 and 375 px wide.

## Tests

- Unit: `metrics::streams_are_counted_but_not_timed_as_requests`,
  `summary::p99_above_the_last_bound_says_so` (two of 100 above: `Above`; one: within), the
  block page's `Cache-Control`; console `health > backend states` (Not checked, and Ejected
  still wins), `pool summary leaves unchecked backends out of healthy`.
- e2e `long_lived_responses_stay_out_of_latency`: a WebSocket, a Tailscale-style upgrade and an
  event stream open at once: `conduit_streams_open` 1 per kind and `conduit_requests_in_flight`
  0; held 1.5 s and closed: `conduit_streams_total` 1 per kind, 1xx/2xx counted, stream
  duration ≥ 1.4 s, request latency count 0 for the stream sites and 1 for the plain request;
  `/status` `checked` true and false. `end_to_end` (502) and `block_page_tells_the_client_why`
  (404 and the block page) check the new `Cache-Control`.

### Mutation checks

| # | Mutation | Caught by |
|---|---|---|
| O1 | streams timed as requests again | the streams e2e |
| O2 | SSE not recognized | the streams e2e |
| O3 | a stream's end also lowers the in-flight gauge | the streams e2e |
| O4 | a stream stays in flight | the streams e2e |
| O5 | p99 above the bound reported as within | `p99_above_the_last_bound_says_so` |
| O6 | `p99_over` always false | `p99_above_the_last_bound_says_so` |
| O7 | block page without `no-transform` | block page unit and e2e |
| O8 | status page without `Cache-Control` | `block_page_tells_the_client_why` |
| O9 | proxy error page without `Cache-Control` | `end_to_end` |
| O10 | `checked` always true | the streams e2e |
| O11 | console ignores `checked` | `backend states`, `pool summary …` |
| O12 | unchecked backends counted as healthy | `pool summary …` |
| O13 | every upgrade counted as a WebSocket | the streams e2e |

All thirteen fail the named tests; the code was restored after each.

## Final runs

| Build | Unit | e2e | management | console |
|---|---|---|---|---|
| `--features console` | 219 | 45 (4 ignored) | 33 | 37 (`bun test`), `svelte-check` 0 |
| `--no-default-features` | 143 | 45 (4 ignored) | – | – |

Clippy `-D warnings`: 0 in the console, default and no-default builds; `cargo fmt` clean.

## Release

Release `8d3444b8` (PGO, default and console, built from `3614292` with a clean tree) passed
the seven-minute Krynox smoke, 18 of 18 checks, and its 24-hour soak started on 16 November
04:23 WIB. Krynox was retired before that run was read back, so it has no result; later
releases carry these changes and passed the local runs in
[SOAK_LOCAL_20261127.md](SOAK_LOCAL_20261127.md). The harness's WebSocket and gRPC clients now land in the stream metrics; its
checks do not read them.

## Not covered

- The console summary keeps one hour in memory; a p99 past 60 s for reasons other than
  streams (a slow upload, a long report) is still a request and still shows "> 60 s".
- `conduit_backend_up` stays 1 for unchecked backends (its meaning in Prometheus does not
  change); dashboards that read it should also read `checked` from `/status`.
