<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/conduit-logo-horizontal-reverse.svg">
    <img alt="conduit" src="assets/brand/conduit-logo-horizontal-ember.svg" width="300">
  </picture>
</h1>

A reverse proxy built on [Pingora](https://github.com/cloudflare/pingora) for running many sites
behind one address: routing by host name, TLS with automatic certificates, WebSocket, and access
rules, from one YAML file and one static binary, with hot reload and zero-downtime upgrades.

The design follows Pingora's own model (`ProxyHttp` hooks, load balancer, background services)
rather than imitating nginx.

> **Status:** pre-1.0, used in production since November 2026.
> The current source passes 263 unit, 54 end-to-end and 32 management integration tests
> (plus the ignored ACME runs against Pebble, for HTTP-01 and DNS-01 through Cloudflare,
> RFC 2136 to BIND and a command, and the CrowdSec, slowloris and H2 soak runs). The
> 27 November release passed the seven-minute soak, 18 of 18 checks
> ([record](docs/audit/SOAK_LOCAL_20261127.md)). The last
> 24-hour soak is for the 15 November release; fuzzing and parity results apply to their
> documented builds. Expect configuration changes before 1.0.

## Features

**Routing and TLS**
- Routing by host name (exact and `*.domain`), many hosts per site.
- TLS with certificate selection per SNI, HTTP/2 to clients, certificates reloaded when the files
  change.
- Built-in ACME (HTTP-01, or DNS-01 for wildcards and internal hosts through Cloudflare, RFC 2136
  or a command of yours; ARI renewal windows); no certbot.
- Mutual TLS per site, with the client certificate passed to the upstream.
- PROXY protocol v1 and v2 from layer-4 load balancers (AWS NLB, HAProxy, nginx `stream`,
  Caddy, Cloudflare Spectrum), only from trusted senders.
- Cleartext HTTP/2 to clients (`listen.h2c`) next to HTTP/1.1, and TCP keepalive on client
  connections.
- Force HTTPS, HSTS, body size limits and timeouts per site; optional request buffering, so a
  slow upload holds no upstream connection (`request_buffering`).
- WebSocket and other protocol upgrades (`upgrade: websocket | any | off`). `any` covers
  non-WebSocket upgrades such as headscale/Tailscale.
- Compression of text responses the upstream left uncompressed.
- A `Server: conduit` header without a version, on by default. With `server_header: off`,
  conduit and Pingora add none; an upstream's own `Server` header passes through. Use the
  `headers` plugin to remove it too.

**Upstreams**
- Named pools with weighted backends; DNS names resolve to several backends.
- `round_robin`, `random`, `least_conn`, and consistent `hash` (client IP, URI, path, header,
  cookie).
- Active HTTP/TCP health checks and passive ejection. Retries go to other backends.
- Pools and their health state survive reloads.
- HTTP/1.1 upstreams by default; optional HTTP/2 over TLS or cleartext (`h2c://`),
  TLS negotiation with HTTP/1.1 fallback, and concurrent HTTP/2 streams for gRPC.
- Mutual TLS to backends (a client certificate per pool) and private CAs, renewed without a
  restart.

**Per-site plugins**, run in order
- `rules`: match method, path, query, header or scheme. Actions: deny, redirect, respond, serve
  a file, or `proxy` to another upstream with `strip_prefix`, `add_prefix` or a regex
  `rewrite`. Paths are normalized first, so encodings cannot slip past a rule.
- `block_exploits`: blocks common attack payloads (traversal, secret files, SQLi, XSS, PHP,
  Log4Shell, OGNL, SSRF to cloud metadata, scanners) and is tuned to let ordinary traffic
  through. Replayed against 1.1 million requests from a production access log, it blocks no
  legitimate request (one false positive found that way was fixed). One
  Aho-Corasick pass plus linear-time regexes, ~0.2–0.7 µs per request.
- `rate_limit` and `concurrency`, keyed by the real client IP, host or header, with a log-only
  mode to try a limit first and an optional penalty (`block_for`) once a client goes over.
- `bots`: allow, log or refuse known bots by kind (AI training crawlers, AI assistants, search
  engines, SEO tools, HTTP libraries); clients that claim to be Googlebot, Bingbot and others
  are checked by reverse and forward DNS.
- `basic_auth` (bcrypt, htpasswd files) and `forward_auth` (Authelia, Authentik,
  oauth2-proxy).
- `ip_filter`, `headers`, `body_replace` (streaming `sub_filter`).
- `crowdsec`: a CrowdSec bouncer (Local API stream) and optional AppSec checks, built in;
  optionally banned clients' connections are closed before TLS (`drop_connections`).
- A refused client gets a block page that says why, with the URL, time and request ID (JSON
  for API clients, Indonesian or English, or your own template).

**Serving and caching**
- Static file server with ranges, conditional requests, precompressed files, SPA fallback, and
  `openat2(RESOLVE_BENEATH)` so nothing outside the root can be served.
- HTTP response cache (RFC 9111) on `pingora-cache`, with cache locking, stale-while-revalidate,
  stale-if-error and purge over the admin API.

**Operations**
- Reload on SIGHUP or file change without dropping connections. Graceful binary upgrades hand
  the listening sockets over (`systemctl reload`).
- Prometheus `/metrics`, a JSON `/status`, and `/healthz` on a separate admin listener.
- Optional management (`admin.management`): local accounts (Argon2id), browser sessions with
  CSRF protection, API tokens, admin/viewer roles, revisioned configuration changes with
  conflict rejection, idempotent retries, crash recovery and rollback, secret redaction, an
  audit log and online backups in a bundled SQLite. Headless by default; see the
  [management guide](docs/management.md).
- An optional web console (cargo feature `console`, built into the release binary): traffic,
  sites, upstreams, certificates, cache purge, the Security page (CrowdSec decisions, ban and
  unban, allowlist, exploit detections, rate limits, bots), revisions with diff and rollback,
  a YAML editor and forms, audit and access. Single sign-on with any OIDC provider (tested
  with Authentik and ZITADEL), next to local accounts.
- A JSON access log, one line per request, with upstream timings and request IDs, plus a
  CrowdSec parser for it and scenarios that ban scanners (repeated exploit attempts,
  host names no site serves).
- TCP and UDP streams (`streams:`), as Nginx Proxy Manager's.
- OpenTelemetry traces over OTLP/HTTP, with W3C trace context in and out (`opentelemetry:`).
- WebSocket over HTTP/2 (RFC 8441, `listen.h2_websocket`), passed to upstreams as HTTP/1.1
  upgrades.
- `conduit check` validates a config. Unknown keys are errors.
- Notifications (`notify:`) to a webhook, ntfy or a Slack-style chat: a backend down or back,
  a failed reload, a failed ACME order, a certificate close to expiry.

## Performance

Historical measurement, 8 November 2026: 2 CPUs against nginx with a tuned config (PGO
release build, idle machine). HTTP/2 here describes the client connection; upstreams were
HTTP/1.1. The final HTTP/2-upstream change has its own [A/B and soak results](docs/audit/HTTP2_UPSTREAM_VALIDATION.md#performa).

| Scenario | Requests/s vs nginx | CPU per request vs nginx |
|---|---:|---:|
| HTTP/2 | 1.29–1.32× | 0.80–0.82× |
| New TLS handshake per request | 1.10× | 0.86–0.89× |
| HTTPS keep-alive (HTTP/1.1) | 0.77–0.78× | 1.34–1.37× |
| HTTP/1.1 keep-alive | 0.76–0.81× | 1.31–1.38× |

Idle memory is about 26 MB with 100 sites. At half of peak load, p99 latency rises by about
0.5 ms. Methods, more numbers, and a comparison with HAProxy, Envoy, Caddy, Traefik and Apache
are in the [technical documentation](docs/technical.md#benchmark).

## Getting started

Requirements: Linux, Rust 1.89 or newer as declared by the manifest, a C toolchain, `cmake`,
`perl`, `patch` and `make`. The final validation used Rust 1.99.1; MSRV was not revalidated.
OpenSSL and zlib-ng are built from source and linked statically.

```sh
git clone --recurse-submodules https://github.com/fahmikemal/conduit.git
cd conduit
bash scripts/prepare-vendor.sh
cargo build --release
./target/release/conduit --help
```

A small configuration:

```yaml
listen:
  http: ["0.0.0.0:80"]
  https: ["0.0.0.0:443"]

admin:
  listen: "127.0.0.1:9180"

tls:
  acme:
    email: admin@example.com

sites:
  - id: app
    hosts: [app.example.com, www.example.com]
    upstream: http://127.0.0.1:3000
    acme: true
    force_https: true
    plugins:
      - block_exploits: {}
      - rate_limit: { requests: 20, per: 1m, match: { path: { prefix: /login } } }

  - id: api
    hosts: [api.example.com]
    upstream:
      backends: ["http://10.0.0.11:8080", "http://10.0.0.12:8080"]
      balance: least_conn
      health_check: { type: http, path: /healthz }
    acme: true
```

```sh
conduit check -c conduit.yaml        # validate
conduit notify-test -c conduit.yaml  # a test message to every notify target
conduit run -c conduit.yaml          # foreground; -d daemonizes, -u takes over from a running process
```

Every option is described in [`conduit.example.yaml`](conduit.example.yaml), and in depth, with
examples, in the [configuration reference](docs/configuration.md). A systemd unit and
a logrotate file are in [`deploy/`](deploy/), and the CrowdSec parser and scenarios are in
[`deploy/crowdsec/`](deploy/crowdsec/).

### Packages

`scripts/build-release.sh` builds the release binary (Ubuntu 22.04 base, glibc 2.34 or newer,
OpenSSL static) into `dist/conduit`; two scripts package it:

```sh
scripts/build-deb.sh      # dist/conduit_<version>_amd64.deb: /usr/bin/conduit, the systemd unit,
                          # logrotate, CrowdSec files in /usr/share/conduit/crowdsec
scripts/build-image.sh    # container image conduit:<version> on debian:trixie-slim
```

The `.deb` creates the `conduit` user and `/etc/conduit`, enables the unit and starts it once
`/etc/conduit/conduit.yaml` exists. Installing a newer package on a running host is a graceful
upgrade (`systemctl reload`): the new process checks the config and takes the listeners over
without dropping a connection, and TLS sessions resume across it. If the new process cannot
start, the package is still installed, a warning says so and the old process keeps serving.
Removing the package stops conduit; `/etc/conduit`, `/var/lib/conduit` (certificates, keys,
management database) and `/var/log/conduit` are kept, purge included.
`scripts/deb-check.sh` runs all of that under systemd in an Ubuntu 22.04 container.

A host installed by hand from `deploy/` (binary in `/usr/local/bin`, unit in
`/etc/systemd/system`) moves to the package with one graceful handover and no downtime:

```sh
cp /etc/systemd/system/conduit.service /root/conduit.service.pre-deb
rm /etc/systemd/system/conduit.service      # it would override the packaged unit
dpkg -i conduit_<version>_amd64.deb         # reloads: /usr/bin/conduit takes the listeners over
ln -sf /usr/bin/conduit /usr/local/bin/conduit   # /usr/local/bin comes first in PATH
```

The existing user, `/etc/conduit` (permissions included) and state are used as they are. Put
local changes to the old unit in a drop-in (`systemctl edit conduit`). To go back, restore the
old unit and binary and run `systemctl daemon-reload && systemctl reload conduit`; never
`dpkg -r` on a live host, which stops the service. `scripts/deb-check.sh` also checks this move
(`MIGRATE_FROM=path/to/old/conduit` for the binary running before).

The image runs as the unprivileged user `conduit`, binds 80 and 443 through a file capability,
and keeps its state on a volume:

```sh
docker run -d --name conduit -p 80:80 -p 443:443 \
  -v /etc/conduit:/etc/conduit:ro -v conduit-state:/var/lib/conduit conduit:latest
```

A container is replaced rather than upgraded in place; `docker stop` waits
`server.shutdown_grace` (60 s by default) for requests in flight, so give it `-t 70`. The TLS
ticket keys live on the volume, so clients still resume their sessions with the new container.

### HTTP/2 upstream

HTTP/1.1 remains the upstream default. To connect to a cleartext HTTP/2 service:

```yaml
listen:
  http: ["127.0.0.1:8080"]
sites:
  - id: internal
    hosts: [internal.example.test]
    upstream: h2c://127.0.0.1:50051
```

For TLS backends, set `http_version: "2"` on the named or inline pool to require HTTP/2,
or `http_version: auto` to allow TLS ALPN to choose HTTP/2 or HTTP/1.1. Each H2 connection
allows up to `http2_max_streams: 128`, bounded further by the backend's SETTINGS.
Native gRPC clients also need HTTP/2 over TLS to conduit; the client listener does not offer
h2c. See [upstream pools](docs/configuration.md#4-upstream-pools) for the protocol matrix,
health checks, reloads and WebSocket behavior.

## Development

```sh
mise run test           # unit and end-to-end tests
mise run lint           # rustfmt and clippy -D warnings
mise run test-acme      # ACME against Pebble (Docker)
mise run test-crowdsec  # against a real CrowdSec (Docker)
mise run bench          # conduit vs nginx, with a regression gate (Docker)
mise run release        # profile-guided release build for glibc 2.35 (Docker)
fuzz/run.sh [SECONDS]   # all cargo-fuzz targets (nightly)
```

The end-to-end tests run the real binary. They cover reloads under load, certificate rotation,
graceful upgrades with open WebSockets, upstream flapping, slow and malformed clients, file
containment, cache variants, concurrent admission, HTTP/2 multiplexing and gRPC streams.

GitHub Actions runs `rustfmt`, clippy (with and without the default features) and the default
suite on every push to `main` and on pull requests (`.github/workflows/rust.yml`), and the
console's build, browser flows and visual comparison (`.github/workflows/console.yml`).

`mise run test` runs the default suite. ACME, CrowdSec, slowloris and the 120-second H2 soak
are ignored by default and must be selected explicitly; `mise run test-acme` runs the ACME
ones (they need Docker, and one at a time: they share Pebble's ports). Every conduit a test
starts dies with the test process, so an interrupted run leaves none behind on its ports. For a native Cargo checkout, prepare
the vendor patch first, including after resetting the submodule:

```sh
bash scripts/prepare-vendor.sh
cargo test --locked --all-targets
cargo test --locked --lib -- --ignored --nocapture
cargo test --locked --test e2e upstream_http2_ -- --nocapture
cargo test --locked --test e2e slow_request_head_is_cut_off -- --ignored --nocapture
OHA_BIN=/path/to/oha cargo test --locked --test e2e upstream_http2_load_stability -- --ignored --nocapture
```

The two explicit unit measurements are included in the 111 total; ACME, CrowdSec,
slowloris and H2 soak bring the 30 default E2E passes to 34. Full commands and logs are in
[the HTTP/2 validation report](docs/audit/HTTP2_UPSTREAM_VALIDATION.md).

## Pingora fork

conduit builds against Pingora 0.9.1 with a small set of patches. The fork is a git submodule
in [`vendor/pingora`](vendor/README.md) (branch `conduit`, one commit per patch) and is wired in
through `[patch.crates-io]`. Together with conduit-side work, the patches cut CPU per HTTP/1.1
request by about a quarter. One bounds the time for a whole request header (slowloris), one
makes the `Server` header of Pingora's own error responses configurable, and one backports an
unreleased upstream fix that ends brotli streams properly. Seven more are checked-in patch files
that `scripts/prepare-vendor.sh` applies over the pinned submodule: the HTTP/2 pool fix
([`pingora-h2-reuse.patch`](vendor/pingora-h2-reuse.patch), no duplicate pool entries holding
idle sockets), the PROXY protocol callback on plaintext listeners, a flush after every
compressed chunk (so Server-Sent Events are not held back), a separate HTTP/1 header timeout
(`server.client_header_timeout`), an HTTP/1 upgrade body-end race fix, a kernel socket
check when reusing pooled idle connections across workers, and an HTTP/2 client's empty end
of a request body that only ends the upstream body. A modified submodule after
preparation is expected. Each patch, its measured effect, and how each one stands against
upstream are listed in [`vendor/README.md`](vendor/README.md).

## Documentation

- [Configuration reference](docs/configuration.md): every option with its default, how a
  request is handled step by step, match conditions, the rules engine and every plugin in
  depth, files, cache, TLS, headers, the access log, metrics, and a guide for nginx users.
- [Technical documentation](docs/technical.md): every feature in detail, test
  results, benchmarks and their method, profiling notes, and the roadmap.
- [Management guide](docs/management.md): turning management on, the first administrator,
  roles, API tokens, revisioned configuration changes, recovery, backups and the HTTP API.
- [Management and Web UI roadmap](docs/roadmap.md): the agreed requirements for management,
  the web console and OIDC (milestones 4–6, implemented 11–12 November) and their release
  criteria; the console's own record is in [web-console.md](docs/design/web-console.md).
- [`conduit.example.yaml`](conduit.example.yaml): every configuration option.
- [`vendor/README.md`](vendor/README.md): the pinned Pingora fork, required local H2 pool
  backport, build preparation and historical upstream survey.
- [Changelog](CHANGELOG.md): what each version adds.
- [Audit index](docs/audit/README.md): validation records per feature and release, soaks,
  and the historical investigation.
- [Soak harness](scripts/soak/README.md): the mixed-load stability run, on a host or locally
  in a container.
- [HTTP/2 validation](docs/audit/HTTP2_UPSTREAM_VALIDATION.md): the 10 November round
  (111 unit / 34 E2E), release benchmark, local H2 soak and source/binary hashes.
- [Graphify report](graphify-out/GRAPH_REPORT.md): the shared code/documentation map;
  [interactive graph](graphify-out/graph.html).

## License

Licensed under the [Apache License, Version 2.0](LICENSE). See [NOTICE](NOTICE) for
attribution, including Pingora (Copyright Cloudflare, Inc., Apache-2.0).
