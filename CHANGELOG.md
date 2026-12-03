# Changelog

conduit follows [Semantic Versioning](https://semver.org/); before 1.0 a minor version may
change the configuration. Details of each change are in the
[configuration reference](docs/configuration.md), the [management guide](docs/management.md)
and the validation records in [docs/audit/](docs/audit/README.md).

## Unreleased

### Added
- ACME DNS-01 (`tls.acme.dns`): wildcard certificates, and certificates for hosts the CA
  cannot reach over HTTP (`acme_challenge: dns`), with no `listen.http` needed. Providers:
  `cloudflare` (API token from a file), `rfc2136` (DNS UPDATE to the zone's primary, signed
  with TSIG; tested against BIND) and `exec` (a command of yours, for any other provider).
  The TXT records are checked on every server of the zone before the CA looks, and removed
  when the order ends. Tested end to end against Pebble for all three.
- `default_site.hosts`: the default page (or 404) only for these host names (`*.example.com`
  for subdomains); every other host no site serves gets no answer (444). A page made for
  your own names is then not shown under a domain someone else points at your address, nor
  for the bare address. Also in the console's Unknown hosts settings.
- `request_buffering: <size>` (per site, or in `defaults`; off by default): the request body
  is read before the upstream is connected, so a slow upload no longer holds an upstream
  connection and the application worker behind it (nginx's `proxy_request_buffering`,
  which NPM has on). Up to the size; a larger body streams from where the reading
  stopped. `Expect: 100-continue` is answered by conduit, a 60-second pause in the body is
  408, a body over `max_body_size` is refused before the upstream hears of it, and a dead
  backend's successor gets the same body. gRPC and upgrades are never buffered. Through a
  small Pingora patch, since upstream's `early_body_buffer` is not released.
- `request_body_memory` (default `1m`) and `request_body_temp_dir`: a buffered body larger
  than the memory size goes to a file without a name (`O_TMPFILE`) and is sent from the page
  cache, as nginx's `client_body_buffer_size` and `client_body_temp_path`, so large uploads
  can be buffered too. `conduit_request_bodies_buffered_total{where}`.
- Packages: `scripts/build-deb.sh` builds a `.deb` (systemd unit, logrotate, CrowdSec files;
  installing it on a running host reloads gracefully, a failed reload leaves the old process
  serving) and `scripts/build-image.sh` a container image (`debian:trixie-slim`, unprivileged,
  ports 80/443). `scripts/deb-check.sh` tests the package under systemd on Ubuntu 22.04.
- OCSP stapling (`tls.ocsp_stapling`, on by default) for certificates that name an OCSP
  responder: the answer is checked against the issuer, refreshed halfway through its
  validity, and kept on a failed refresh until it expires. `conduit_tls_ocsp_*` metrics.
- TLS session tickets survive graceful upgrades and restarts: the ticket keys are shared by
  every conduit process through `tls.session_tickets.dir` (default
  `$STATE_DIRECTORY/tls-tickets`, so `/var/lib/conduit/tls-tickets` under the shipped systemd
  unit), rotated every 12 hours with the previous key still accepted. Before, every upgrade
  cost every returning client a full handshake. `conduit_tls_ticket_*` metrics.
- `streams:` TCP and UDP ports forwarded to a backend, as Nginx Proxy Manager's streams:
  upstream lists with failover, `allow`, idle timeouts, PROXY protocol v1 to the backend,
  per-client UDP sessions. TCP listeners are handed over on graceful upgrades; upstreams and
  the rest follow reloads. `conduit_l4_*` metrics.
- `opentelemetry:` traces over OTLP/HTTP (JSON): a SERVER span per request and a CLIENT span
  for its upstream request, with OpenTelemetry's HTTP attributes; W3C `traceparent` followed
  from clients and sent upstream; ratio sampling for the rest. No SDK in the binary; tested
  against the OpenTelemetry Collector. `conduit_otel_spans_total{result}`.
- `listen.h2_websocket` (off by default): WebSocket over HTTP/2 (RFC 8441). Browsers open
  WebSockets as streams of their HTTP/2 connection instead of new HTTP/1.1 connections;
  conduit passes each to the upstream as an ordinary HTTP/1.1 upgrade. Tested with Chromium.
  Through a Pingora patch (`pingora-h2-websocket.patch`).
- `notify:` messages to a person, POSTed as JSON, to an ntfy topic or to a Slack-style chat
  (Slack, Mattermost, Rocket.Chat, Discord): a backend that fails its health checks or
  recovers, a reload that fails, an ACME order that fails (1st, 2nd, 4th... time in a row), a
  certificate with less than `certificate_expiry` left (once a day). Events within two
  seconds go as one message; three tries each; per-target event filter; `url_file` and
  `token_file` keep secrets out of the configuration. `conduit notify-test` sends a test
  message; `conduit_notify_messages_total{result}` counts them.
- CrowdSec scenarios in `deploy/crowdsec/` that ban scanners from conduit's access log:
  `conduit/block-exploits` (five requests refused by `block_exploits` within a few minutes)
  and `conduit/unknown-host` (five requests for host names no site serves, with
  `default_site.hosts`). The parser now also reads `blocked_by`. Tested against a real
  CrowdSec.

### Fixed
- An HTTP/2 request body that ends with an empty frame (browsers send one after a `fetch`
  body) no longer logs `WARN Upstream body is already finished` (about 560 lines an hour in
  production, one per such POST), and on a chunked upstream body no longer writes the last
  chunk twice, which cost the upstream connection its reuse. A client that fails the HTTP/2
  handshake (closes before its preface) is logged at debug, not as an ERROR.
- A client that hangs up while conduit writes a local answer (a block page, a redirect, a
  file) is logged as its own doing: 499, or the status already sent, instead of a 500 and
  an ERROR line in the journal. Seen in production with banned scanners that reset the
  connection; they inflated the 5xx count.

### Changed
- A failed client TLS handshake is no longer an ERROR line in the journal (thousands an
  hour from scanners on a public address); it is counted in
  `conduit_tls_handshake_failures_total{reason}` (`closed`, `incompatible`, `not_tls`,
  `timeout`, `other`) and logged at debug.

### Web console
- Adding a site asks what Nginx Proxy Manager asks: host names, then the backend's scheme,
  host and port (a pasted URL or `host:port` is taken apart). The id follows the first host
  name until edited. A new site forwards to backends of its own by default; their balancing,
  health check, retries, protocol and certificate check are set in the same form, and a
  shared pool is still one choice away. Block exploits is a switch beside the plugin list;
  upstream host, upgrades and X-Forwarded-For moved to a folded "Headers and upgrades" group.
- Overview: traffic per site replaces the route map: every site's last hour, busiest first
  (requests with a trend, the newest minute, 5xx, p99, the health of its backends), and the
  requests no site matched as one line under the table. `GET /api/v1/metrics/summary` has `sites` for it, sampled once a
  minute from the per-site counters the proxy already keeps.
- Every form's group headings show they open: the whole row lights up under the pointer, a
  round chevron sits on the right, and a folded group says how many of its fields are set.
- Security: the Access Management search bar sits on the left, the count or filter on the
  right; Attack Categories are ordered by hits.

## 0.2.0 (27 November 2026)

### Management and web console
- Optional management (`admin.management`): SQLite storage, local accounts (Argon2id),
  sessions with CSRF protection, API tokens, admin and viewer roles, revisioned configuration
  changes with conflict rejection, idempotent retries, crash recovery and rollback, secret
  redaction, audit log, online backups and `conduit manage`.
- Management behind a reverse proxy (`public_url`, trusted proxies), mutual TLS and HSTS on the
  admin listener, audit export to syslog or a JSON Lines file.
- Web console (cargo feature `console`, built into the release binary): overview with trends,
  sites, upstreams, certificates, cache purge, revisions with diff and rollback, a CodeMirror
  YAML editor, forms for sites (plugins, rules, files, mTLS, cache, client address), upstream
  pools and certificates, audit, access and account. Long lists page and search.
- Single sign-on with any OIDC provider (tested with Authentik and ZITADEL).
- Security page: CrowdSec decisions with ban, unban and the allowlist; `block_exploits`
  detections; rate limits and the clients over them; bots seen per kind.

### Proxy
- `bots` plugin: allow, log or refuse known bots by kind (AI training crawlers refused by
  default); clients claiming to be a search engine are checked by reverse and forward DNS.
- `rate_limit` and `concurrency` take `mode: log`; `rate_limit` takes `block_for`, a penalty
  once a client goes over.
- Block page for refused clients: the reason, URL, time and request ID; JSON for API clients;
  Indonesian or English; a template of your own.
- PROXY protocol v1/v2 from trusted senders, cleartext HTTP/2 to clients (`listen.h2c`), TCP
  keepalive, mutual TLS and private CAs to upstreams, CrowdSec `drop_connections`.
- `real_ip` per site; `headers` with `match`; `forwarded_for: append | replace`;
  `server.client_header_timeout`; `default_site.close` (nginx's 444).
- `resolve_interval` re-resolves backend host names; an optional stub `resolver`.
- Server-Sent Events are no longer held back by compression; `text/event-stream` is never
  compressed. Block and status pages send `no-transform`.
- Metrics: `conduit_streams_*` for WebSocket and SSE (kept out of latency and in flight),
  `conduit_limit_logged_total`, `conduit_bots_requests_total`. `/status` reports backends
  without a health check as not checked and each site's share of the cache.

### Operations
- `scripts/soak/local.sh` runs the soak harness on the build machine in a container.

## 0.1.0

The first version: routing by host name, TLS with ACME, HTTP/2, WebSocket and upgrades, upstream
pools with health checks (HTTP/1.1 and HTTP/2), the plugin chain (rules, `block_exploits`,
`rate_limit`, `concurrency`, `basic_auth`, `forward_auth`, `ip_filter`, `headers`,
`body_replace`, `crowdsec`), a static file server, a response cache, hot reload and graceful
upgrades, Prometheus metrics and a JSON access log.
