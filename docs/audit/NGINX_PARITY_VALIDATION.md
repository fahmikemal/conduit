# nginx parity: streams under compression, X-Forwarded-For, header timeout, 444

Four claims from a review of conduit against nginx, checked on 14 November 2026 against the
code, against nginx (Nginx Proxy Manager 2.14.0 on the Indoteksaft gateway, where conduit runs
next to it in fase 1 of the migration) and over the wire. All four describe gaps a public
reverse proxy has to close, whatever one deployment's nginx happened to use; each is now a
feature with its own tests.

| Claim | On the gateway's nginx | In conduit before | Now |
|---|---|---|---|
| SSE is compressed and held | gzip only `text/html` (no `gzip_types`) | `text/event-stream` compressed; gzip/zstd emitted nothing until their buffer filled | never compressed; every body piece flushed through the compressor |
| X-Forwarded-For cannot be overwritten | 46 of 52 hosts append; 5 custom-location hosts overwrite with `$remote_addr` | always appended | `forwarded_for: append \| replace` (defaults and per site) |
| No configurable header timeout (slowloris) | `client_header_timeout` unset: 60 s | 60 s, fixed | `server.client_header_timeout` |
| No 444 | only behind `ssl_reject_handshake` (never reached) | `deny: 444` sent status 444 | 444 closes without an answer; `default_site.close` |

## Measurements before the change

On the gateway, the same requests to nginx (443) and conduit (18443):

- PocketBase realtime (`text/event-stream`) with `Accept-Encoding: gzip, deflate, br`: nginx
  delivered the first event (123 bytes) at once; conduit sent `Content-Encoding: gzip` and 10
  bytes, the gzip header, in 6 seconds. zlib at level 1 without a flush reproduces exactly
  those 10 bytes for a small event; with a sync flush, 43.
- A connection that sends nothing, and a header sent one byte every 4 seconds: both closed
  after 60 s by nginx and by conduit, unanswered.
- HTTPS with an SNI no certificate covers: both refuse the handshake (nginx
  `unrecognized_name`, conduit `handshake_failure`).
- `X-Forwarded-For`: nginx's `proxy.conf` sets `$proxy_add_x_forwarded_for` for every host;
  `real_ip_header X-Real-IP`, which Cloudflare does not send, so for the 39 proxied hosts nginx
  passes Cloudflare's edge address as `X-Real-IP` (conduit passes the client, from
  `CF-Connecting-IP`). A request straight to the origin with `X-Forwarded-For: 1.2.3.4` is
  passed as `1.2.3.4, <client>` by both, which an upstream counting two proxies from the right
  reads as `1.2.3.4`.

## Changes

- `vendor/pingora-compression-flush.patch`: Pingora's gzip, brotli, zstd and dictionary zstd
  compressors flush after every body chunk that is not the last. Cost at level 1 on 600 KB of
  text: +0.1% (64 KiB chunks), +0.4% (16 KiB), +2.4% (4 KiB); conduit's file server sends 128
  KiB chunks. `compressible()` refuses `text/event-stream`: a long-lived stream would hold a
  compressor's state (about 256 KiB for gzip) for the connection's life.
- `forwarded_for` (`defaults.forwarded_for`, a site's `forwarded_for`): `append` (default,
  `$proxy_add_x_forwarded_for`) or `replace` (the address `real_ip` resolved, `$remote_addr`).
- `vendor/pingora-h1-header-timeout.patch`: `HttpServerOptions::h1_header_timeout` sets the
  wait for a new HTTP/1 connection's first request (Pingora had a fixed 60 s) and the header
  deadline (the session read timeout before), leaving body reads alone.
  `server.client_header_timeout` (default 60 s, 1 s to 1 h) feeds it.
- Status 444 anywhere conduit answers (`deny`, `respond`, `ip_filter`, `crowdsec`,
  `rate_limit`, `concurrency`): HTTP/1 closes the connection without a byte, HTTP/2 resets the
  stream (the connection's other streams go on); the access log records 444.
  `default_site.close` does the same for unknown hosts (ACME challenges still answered;
  excludes `page`).

## Tests

- `pingora-core`: `gzip_flushes_every_chunk_that_is_not_the_last`, `brotli_…`, `zstd_…`;
  Pingora's `compress_zstd_data`, which asserted the buffering, now asserts the flush and a
  complete round trip; `header_timeout_bounds_the_header_and_leaves_the_body_alone`. All 637
  library tests pass.
- conduit e2e: `compression_does_not_hold_a_stream` (gzip, br and zstd: the first part of a
  chunked page decodes while the upstream holds the rest; SSE arrives uncompressed, event by
  event), `forwarded_for_append_or_replace` (direct and through a trusted proxy),
  `client_header_timeout_closes_slow_headers` (no request, an unfinished header, a header
  trickling in under the timeout per piece but over it in all: closed after about 1 s; a slow
  body after a quick header: 200), `status_444_closes_without_an_answer` (HTTP/1 refused path
  and unknown host, with a pipelined second request: no byte; HTTP/2: stream reset, next
  stream 200; access log 444).
- Unit: `compressible_types` covers `text/event-stream` in any case and with parameters.

### Mutation checks

| Mutation | Caught by |
|---|---|
| compression patch reversed | `compression_does_not_hold_a_stream` |
| `text/event-stream` compressible again | `compression_does_not_hold_a_stream` |
| `replace` keeps the client's entries | `forwarded_for_append_or_replace` |
| `h1_header_timeout` not passed | `client_header_timeout_closes_slow_headers` |
| header deadline ignores the header timeout | the `pingora-core` test and the e2e |
| first wait fixed at 60 s | `client_header_timeout_closes_slow_headers` |
| 444 answered as a status | `status_444_closes_without_an_answer` |
| `default_site.close` ignored | `status_444_closes_without_an_answer` |
| a closed request logged as 499 | `status_444_closes_without_an_answer` |

A first run of the header-deadline mutation replaced only the first of its two uses (the
pipelined-prefix path, which this test does not take) and passed; with both replaced the
e2e fails, and the `pingora-core` test fails either way.

## Not covered

- HTTP/2 has no header timeout of its own (the h2 server bounds a stream's headers by its
  frame handling, not by time); `client_header_timeout` is HTTP/1.x only.
- The soak of release `f68da75b` (these changes) was stopped after 35 minutes, without a
  verdict, when release `69c7514e` (`10ba7be`, which contains them) replaced it; that release
  passed smoke 18 of 18 and is in its 24-hour soak. The harness does not exercise these four
  features.
- The 24-hour soak of release `201c84a8` (`a0e31c4`, which contains this change) passed 18
  of 18 checks on 15–16 November: [SOAK_RELEASE_20261115.md](SOAK_RELEASE_20261115.md).
