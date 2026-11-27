# Upstream DNS re-resolution: `resolve_interval` and `resolver`

Checked on 14 November 2026. A pool's backends written as names were resolved once, at load
and at every reload. A backend that changes address without a reload (a podman or Docker
container recreated on a user network, a Kubernetes headless service, a cloud load balancer
behind a CNAME) was then unreachable until the next reload. nginx covers this with
`resolver ... valid=5s;` and `server app:8080 resolve;`.

## What Pingora offers

Pingora 0.9.1 (the vendored fork) has `ServiceDiscovery::discover()`, `LoadBalancer::update()`
and `update_frequency`, but only a static discovery: `pingora-load-balancing/src/discovery.rs`
still says `// TODO: add DNS base discovery`. Context7 (`/cloudflare/pingora/0.9.0`) documents
health checks and the static set only. `LoadBalancer::update()` keeps the health of backends
that stay (`Backends::do_update`) and rebuilds the selector; conduit uses that instead of its
own selector rebuild.

## Design

- `upstreams.<pool>.resolve_interval` (1 s to 24 h): the pool's names are looked up again on
  that interval by the health service (250 ms tick), the lookup on a blocking thread so the
  runtime never waits on DNS. Refused when every backend is an IP address.
- A pool with `resolve_interval` starts even when a name does not resolve yet (a warning,
  `conduit check` prints "no address yet"; requests get 502 until it does). A pool without it
  keeps the strict behaviour: a name that does not resolve fails the load.
- A failed lookup keeps the previous addresses of that name; the failure is logged once per
  distinct message and shown in `/status` (`resolve.error`, `last_success_seconds_ago`).
- Addresses that stay keep their target: connection pool, health, passive-failure state,
  least-connections counters. New addresses start healthy; removed ones drop their
  `conduit_backend_*` series. A change logs `upstream <pool>: backends now X (were Y)`.
- Weights, hashing (`ip_hash`, `uri_hash`, `header`) and health checks apply to the current
  set; a reload only rebuilds the pool when its specification changed, not when the addresses
  did.
- Top-level `resolver: { addresses, timeout, ipv6 }` sends A/AAAA queries straight to the given
  servers (`src/dns.rs`: UDP with id, question and type checks, TCP when truncated, CNAME
  chains up to 8, NXDOMAIN final, SERVFAIL/REFUSED/timeout try the next server). Without it,
  the system resolver (`getaddrinfo`, so `/etc/hosts` and search domains apply). TTLs are
  ignored: the interval decides.
- Metric `conduit_upstream_resolutions_total{pool,outcome}`: refreshes that changed the
  backends (`changed`) or met a name that did not resolve (`failed`).

## Tests

- `dns`: `configuration`, `answers_errors_and_the_next_server`,
  `parsing_follows_cnames_and_rejects_strangers` (wrong id, other names, pointer loops),
  `a_truncated_answer_is_asked_again_over_tcp`, against an in-process test server.
- `upstream`: `resolve_interval_follows_the_name_and_keeps_state` (a backend that stays keeps
  its target and failure counters, a new one is added, a failed lookup keeps the set),
  `resolve_interval_with_hashing_and_checks`, `resolve_interval_needs_a_name_and_a_sane_interval`.
- e2e `resolve_interval_follows_a_moving_backend`: a DNS server in the test answers nothing,
  then 127.0.0.2, then 127.0.0.3, then stays silent. Without the interval `conduit check`
  fails; with it the pool starts with no address (502), follows the backend as it appears and
  moves, keeps 127.0.0.3 while the server is silent (`/status` says so), counts at least two
  changes, drops the old backend's series and logs the change.

### Mutation checks

| # | Mutation | Caught by |
|---|---|---|
| R1 | a staying address gets a new target | `resolve_interval_follows_the_name_and_keeps_state` |
| R2 | selector not refreshed after a change | the same and the e2e |
| R3 | re-resolution never scheduled | the e2e |
| R4 | a failed name drops its addresses | `resolve_interval_follows_the_name_and_keeps_state`, the e2e |
| R5 | removed backend's metric series kept | the e2e |
| R6 | strict path lenient (no interval, name fails) | `resolve_interval_needs_a_name_and_a_sane_interval`, the e2e |
| R7 | reply id not checked | `parsing_follows_cnames_and_rejects_strangers` |
| R8 | records for other names accepted | `parsing_follows_cnames_and_rejects_strangers` |
| R9 | no TCP fallback on truncation | `a_truncated_answer_is_asked_again_over_tcp` |
| R10 | a failing server does not pass to the next | `answers_errors_and_the_next_server` |

All ten fail the named tests; the code was restored after each.

## Real podman aardvark-dns

Inside the rootless network namespace (`podman unshare --rootless-netns`), a podman network
with a container `cdt-app` (10.89.2.2), conduit with `resolver: { addresses: [10.89.2.1] }`
and `resolve_interval: 2s`, and a request every 260 ms. The container was removed and created
again under the same name; aardvark gave it 10.89.2.4. Of 143 requests, one failed (in the gap
with no container); conduit logged `backends now 10.89.2.4:8080 (were 10.89.2.2:8080)` and
served the new container 1.7 s after it started. Network and containers were removed
afterwards. Evidence kept locally in `local/aardvark-20261114/` (not committed).

## Final runs

| Build | Unit | e2e | management |
|---|---|---|---|
| `--features console` | 206 | 43 (4 ignored) | 33 |
| `--no-default-features` | 131 | 43 (4 ignored) | – |

Clippy `-D warnings`: 0 in the console, default and no-default builds; `cargo fmt` clean.

## Not covered

- Release `69c7514e` (PGO, default and console, built from `10ba7be` with a clean tree) passed
  the seven-minute Krynox smoke, 18 of 18 checks, and its 24-hour soak started on 14 November
  18:19 WIB. It replaced the soak of `f68da75b`, stopped after 35 minutes without a verdict,
  and was itself replaced after 4 h 31 min (past its first upgrade, no verdict) by release
  `535c0b51` (`62d9de1`, which contains this change), smoke 18 of 18, soak from 23:01 WIB.
  The harness does not exercise `resolve_interval`; the soak shows the release holds up under
  the usual load, the tests and the aardvark run above cover the feature. That soak was in
  turn replaced by release `201c84a8` (`a0e31c4`), whose 24-hour soak passed 18 of 18 checks
  ([SOAK_RELEASE_20261115.md](SOAK_RELEASE_20261115.md)).
- The 24-hour soak of release `201c84a8` (`a0e31c4`, which contains this change) passed 18
  of 18 checks on 15–16 November: [SOAK_RELEASE_20261115.md](SOAK_RELEASE_20261115.md).
- The stub resolver has no search domains, no `/etc/hosts` and no DNSSEC; names must be fully
  qualified for the servers given (aardvark and Docker's embedded DNS answer bare container
  names). SRV records are not used.
- A lookup in progress is not cancelled on reload; a slow one at most delays that pool's next
  change by its timeout per server.
