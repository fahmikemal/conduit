# Network features validation: PROXY protocol, upstream mutual TLS, h2c, TCP keepalive, CrowdSec connection drops

Date: 13 November 2026. Scope: five additions, in this order, described in the
[configuration reference](../configuration.md):

1. **PROXY protocol** v1 and v2 on chosen listeners (`listen.proxy_protocol`), from trusted
   senders only.
2. **Mutual TLS and private CAs to upstreams** (`ca`, `client_cert`, `client_key` per pool),
   renewed without a restart.
3. **Cleartext HTTP/2 to clients** (`listen.h2c`), next to HTTP/1.1.
4. **TCP keepalive** on accepted connections (`listen.tcp_keepalive`).
5. **CrowdSec connection drops** before TLS or HTTP (`crowdsec.drop_connections`).

Machine: the development laptop (12 threads, Fedora 45, SELinux enforcing), shared with other
workloads; Rust 1.99.1; the Pingora fork at `5c765c6` with `pingora-h2-reuse.patch` and the new
`pingora-pre-handshake-plaintext.patch` applied by `scripts/prepare-vendor.sh`. Tree: `6a9e067`
plus the uncommitted changes under review.

## Result

The five features are implemented, their tests pass in all three feature builds, and each was
checked against independent implementations (nginx 1.28.3, Caddy 2.11.9, curl 8.21.0). One gap
in Pingora (the CA is not part of the upstream connection reuse key) was found by the new tests
and is handled in conduit. The [security review](#security-review) led to three fixes and one
hardening. HTTP/1.1 pipelining, first seen as a gap, is Pingora's deliberate default and is now
an opt-in (`listen.http1_pipelining`). The long soak and benchmarks were not run for these changes; see
[Not run](#not-run).

## Design

- **One step before TLS or HTTP.** Pingora's `PreTlsProcess` callback ran only on TLS
  endpoints; the fork patch makes it run on plaintext endpoints too, where load balancers send
  the PROXY header as well. conduit's callback (`src/proxyproto.rs`, `Arrival`) reads the
  header on the listeners that expect it and then applies CrowdSec drops. The ready-made
  `ConnectionFilter` was not used: it runs at accept time with the balancer's address, before
  any header, so it could neither judge the client behind PROXY protocol nor tell listeners
  apart.
- **PROXY protocol is strict.** On a listener that expects it: a sender outside `trusted` is
  closed before anything is read; every connection must start with a valid v1 or v2 header
  within `timeout`; bytes after the header are put back for TLS or HTTP. The client address
  replaces the peer address in the socket digest, so `real_ip`, plugins, CrowdSec, upstream
  `X-Forwarded-For`, the access log and management all see the client. `LOCAL`, `UNKNOWN`,
  UDP, UNIX and UNSPEC keep the balancer's address. A connection closed before any byte (a
  TCP health check) is neither logged as an error nor counted.
- **Upstream TLS identity is swappable.** The CA list and client certificate sit in an
  `ArcSwap` shared by a pool's targets. File names are part of the pool's definition,
  contents are not, so a renewed certificate is swapped in on the reload its file change
  triggers, and the pool keeps its health and ejection state. Pingora's reuse key includes the
  client certificate by serial, so new connections use the new certificate.
- **h2c** uses Pingora's `HttpServerOptions::h2c`: the preface is peeked per connection, so
  HTTP/1.1 keeps working on the same listener.
- **Keepalive** uses Pingora's `TcpSocketOptions::tcp_keepalive` on every listener.
- **Drops** apply only to the client's own address (the PROXY header's, or a direct peer), never
  to a `real_ip` trusted proxy, whose clients the plugin judges per request.

## Tests

| Suite | Result |
|---|---|
| Unit tests, `--features console` | 192 passed, 2 ignored |
| Unit tests, `--no-default-features` | 119 passed, 2 ignored |
| Application E2E (`tests/e2e.rs`), both builds | 36 passed, 4 ignored (see [below](#intermittent-failures)) |
| Management E2E (`tests/management.rs`) | 33 passed |
| `pingora-core` listener tests (`--features openssl`) | 13 passed |
| `cargo clippy --all-targets -D warnings` (console, default, no features) | clean |
| `cargo fmt --check` | clean |

New tests:

| Area | Tests |
|---|---|
| PROXY protocol | `version_1`, `version_2`, `listeners_match_wildcards_and_families` (unit); `proxy_protocol_and_crowdsec_connection_drops`, `proxy_protocol_settings_are_checked` (E2E); `test_pre_tls_callback_runs_on_plaintext_endpoints` (`pingora-core`) |
| Upstream mutual TLS | `upstream_tls_identity_is_checked_and_swapped_on_renewal` (unit); `upstream_mutual_tls_with_a_private_ca_and_renewal` (E2E) |
| h2c, keepalive | `h2c_and_tcp_keepalive` (E2E) |
| HTTP/1.1 pipelining | `http1_pipelining_is_opt_in` (E2E) |
| CrowdSec drops | in `proxy_protocol_and_crowdsec_connection_drops`, with a mock local API |

What the E2E tests establish, with the real binary:

- **PROXY protocol.** v1 and v2 headers name the client for the upstream (`X-Forwarded-For`),
  `ip_filter` (a header naming a denied address gets 403) and the access log; `LOCAL` keeps the
  balancer's address; a keep-alive connection keeps the header's address for its next
  request; on a TLS listener the header precedes the handshake. No header, a malformed one, one
  that does not finish within the 500 ms timeout (closed in under 3 s), and a sender outside
  `trusted` (a client bound to 127.0.0.3) are closed without an answer and counted
  (`proxy_protocol_invalid` 3, `proxy_protocol_untrusted` 1); a bare TCP probe is not counted.
  A listener without PROXY protocol answers a header with 400. `conduit check` refuses
  listeners not listed under `http`/`https`, an empty listener or trusted list, a `/0`
  trusted entry, a zero timeout, and bad keepalive values (a listener that is not `ip:port`
  is refused too; unit test).
- **CrowdSec drops.** With decisions from a mock local API, a banned client named by a PROXY
  header and a banned direct client (127.0.0.2) are closed before HTTP, for a site without the
  `crowdsec` plugin; an unbanned direct client (127.0.0.4) is served; `crowdsec` is counted 2.
- **Upstream mutual TLS.** An HTTPS backend that requires a client certificate from its own CA
  and answers with the certificate's common name: the pool with `ca` and a client certificate
  gets 200 `cn=edge-1`; one without a certificate gets 502 (the backend refuses); one with
  another CA gets 502 (conduit refuses the backend). Health probes pass through mutual TLS. A
  renewed certificate written in place is used within the watch interval (`cn=edge-2`) and
  logged; a key that does not match is refused as an invalid reload while `edge-2` keeps
  serving.
- **h2c and keepalive.** An `h2` client with prior knowledge gets HTTP/2 200 on the `http`
  listener while HTTP/1.1 requests on it keep working; the accepted socket shows
  `timer:(keepalive,…)` in `ss`.

### Mutation checks

Each check broke one rule, confirmed that a test failed, and restored the code:

| Change | Failing test |
|---|---|
| Pre-TLS callback only on TLS endpoints (the fork without the patch) | `test_pre_tls_callback_runs_on_plaintext_endpoints` |
| Untrusted PROXY senders accepted | `proxy_protocol_and_crowdsec_connection_drops` |
| The header's address not put in the socket digest | `proxy_protocol_and_crowdsec_connection_drops` |
| CrowdSec drops disabled | `proxy_protocol_and_crowdsec_connection_drops` |
| `h2c` not set on the proxy service | `h2c_and_tcp_keepalive` |
| Keepalive not set on listeners | `h2c_and_tcp_keepalive` |
| Client certificate not given to upstream peers | `upstream_mutual_tls_with_a_private_ca_and_renewal` |
| A renewed identity swapped in while building (not on publish) | `upstream_mutual_tls_with_a_private_ca_and_renewal` |
| `listen.http1_pipelining` ignored | `http1_pipelining_is_opt_in` |
| Forwarding headers believed on `mtls` connections without a verified certificate | `mutual_tls` |
| Cloudflare's shared origin-pull certificate not recognised | `trusting_cloudflare_is_reported` |
| A site's own `real_ip` ignored (the top-level one used) | `real_ip_per_site_and_conditional_headers` |
| `real_ip: false` keeping the top-level trusted list | `real_ip_per_site`, `real_ip_per_site_and_conditional_headers` |
| Connection-level trust (CrowdSec drops) without the sites' lists | `real_ip_per_site`, `proxy_protocol_and_crowdsec_connection_drops` |
| Cloudflare warnings judged on the top-level list, not each site's | `cloudflare_trust_is_judged_per_site` |
| `headers` with `match` applied to every request | `headers_with_match_apply_only_to_matching_requests`, `real_ip_per_site_and_conditional_headers` |
| `match` judged after `force_https` and the other early answers | `real_ip_per_site_and_conditional_headers` |
| No warning for a trusted list of `0.0.0.0/0` or `::/0` | `trusting_every_address_is_reported` |
| CA fingerprint left out of `group_key` | `upstream_mutual_tls_with_a_private_ca_and_renewal` (the defect below), `upstream_tls_identity_is_checked_and_swapped_on_renewal` |

### Intermittent failures

One full run of the application E2E suite without features, right after the three clippy
builds, failed `block_exploits` (one request did not get its 200) and `upstream_flapping`
(an unexplained failure during the flap). Both passed alone, and the next four full runs (two
per build) passed. Neither test uses the new settings; they are recorded as intermittent under
load, like those in the [milestone 4](MANAGEMENT_M4_VALIDATION.md) and
[P1–P3](ENTERPRISE_P1_P3_VALIDATION.md) validations.

## Interoperability

conduit (debug build of this tree) with PROXY protocol on one plaintext and one TLS listener,
`h2c` on a third, keepalive on all, and a pool with a private CA and client certificate:

| Peer | What | Result |
|---|---|---|
| nginx 1.28.3 `stream`, `proxy_protocol on` (v1), plaintext | curl from 127.0.0.5 through nginx | upstream saw `X-Forwarded-For: 127.0.0.5` |
| nginx 1.28.3 `stream`, v1, TLS passed through | curl from 127.0.0.6, HTTPS through nginx | `127.0.0.6`, HTTP/2 over TLS after the header |
| Caddy 2.11.9 `reverse_proxy` with `proxy_protocol v2` | curl from 127.0.0.7 | `127.0.0.7` (Caddy's own `X-Forwarded-For` entry, then the header's) |
| curl 8.21.0 directly to the PROXY listener | no header | closed without an answer, counted |
| curl `--http2-prior-knowledge` | h2c listener | HTTP/2 200; `--http1.1` on the same listener HTTP/1.1 200 |
| nginx 1.28.3 HTTPS backend, `ssl_verify_client on` | pool with `ca`, `client_cert`, `client_key` | 200, `cn=CN=conduit-edge-1` |
| `ss -tno` | accepted connection | `timer:(keepalive,29sec,0)` with `idle: 30s` |

The commented examples added to `conduit.example.yaml` (listen options, pool TLS keys,
`drop_connections`) were uncommented into a copy with real certificate files and passed
`conduit check`.

### Defects found and fixed during validation

1. **The CA was not part of the upstream connection reuse key.** Pingora's `HttpPeer` hash
   leaves out `PeerOptions::ca`, so a pool trusting another CA reused a connection that a pool
   with the right CA had opened, and got 200 instead of a refused handshake. The CA file's
   fingerprint now goes into `group_key` bits 16-61, which the key includes; per-worker pool
   groups and the protocol bits keep their places. Recorded in
   [vendor/README.md](../../vendor/README.md) as a gap worth reporting upstream.
2. A balancer's TCP health check (connect, close) would have been logged as an invalid PROXY
   header and counted every few seconds; a connection closed before any byte is now a quiet
   close.

### HTTP/1.1 pipelining

The validation first saw two HTTP/1.1 requests sent in one segment get one response, then the
connection close. That is Pingora 0.9's deliberate default (`set_pipelining_enabled`, upstream
`4a9a34c`): with pipelining off, overread bytes make the session non-reusable, response N is
delivered and request N+1 is dropped for the client to resend on a new connection, as RFC 9112
§9.3.2 allows. Pingora's opt-in serves pipelined requests in order. conduit now exposes it as
`listen.http1_pipelining` (default off), set in `early_request_filter`. E2E
`http1_pipelining_is_opt_in` sends a GET, a POST with a length, a chunked POST and a GET in one
write: on, four answers in order with both bodies; off, one answer and a close. A mutation that
ignores the setting fails it.

A response conduit sends before reading a request body to its end (a local `respond` to a
POST) also ends the connection (`Connection: close`), pipelining or not: Pingora does not reuse
a connection whose request body it has not read, so the body can never be taken for the next
request.

## Security review

A review of the five features traced client-controlled input (bytes before TLS or HTTP, the
peer address, backends' TLS answers, decision data) to the decisions it reaches. One design
finding and one hardening point were fixed; the non-transactional renewal it noted turned out
to matter more than noted and was fixed too, and the open item it left on
`real_ip.trusted: [cloudflare]` was examined afterwards and fixed.

### Fixed: `cloudflare` as a trusted PROXY protocol sender (medium)

`proxy_protocol.trusted` accepted the `cloudflare` keyword. Cloudflare's published ranges carry
every Cloudflare customer's traffic: another customer's Spectrum application with PROXY protocol
off passes the bytes its client chooses, so a forged header from a Cloudflare address would
have been believed, and the named address would have counted for `ip_filter`, rate limits,
CrowdSec, the access log and, when inside `real_ip.trusted`, for believing the client's own
`X-Forwarded-*` headers. `conduit check` now refuses `cloudflare` there and the reference says
to list only addresses the operator's own account uses (BYOIP or dedicated egress).

### Fixed: `real_ip.trusted: [cloudflare]` believed headers any Cloudflare account sets (medium)

`real_ip.trusted: [cloudflare]` predates the network features; the review above left it as an
open item, examined here against Cloudflare's own documentation (through Context7,
`/cloudflare/cloudflare-docs`):

- [HTTP headers](https://developers.cloudflare.com/fundamentals/reference/http-headers/),
  "CF-Connecting-IP in Worker subrequests": for subrequests to an origin outside Cloudflare,
  "the Worker script controls the client IP headers: both `CF-Connecting-IP` and `x-real-ip`
  can be altered"; in same-zone subrequests `CF-Connecting-IP` reflects an `x-real-ip` the
  script may set. The page's answer is "zone-level or per-hostname Authenticated Origin Pulls
  with your own certificate, or Cloudflare Tunnel".
- [Authenticated Origin Pulls](https://developers.cloudflare.com/ssl/origin-configuration/authenticated-origin-pull/):
  the global certificate "is shared across all Cloudflare accounts" and "only proves a
  request came from the Cloudflare network".
- [Origin rules](https://developers.cloudflare.com/rules/origin-rules/): Enterprise zones can
  override `Host` and SNI toward any origin.

So any Cloudflare account reaches a conduit origin from Cloudflare's addresses with a client
address of its choosing in every header conduit can read. conduit routes by `Host`, which a
Worker's fetch takes from its own hostname; an account whose zone sends the victim's `Host`
(Enterprise origin rules, with a same-zone Worker setting `x-real-ip`) gets a request onto the
victim's site with a forged `CF-Connecting-IP`, counted for `ip_filter` allow lists, limits,
CrowdSec decisions and the access log. Not reproduced against Cloudflare (no account was used);
the finding rests on the documented behaviour above.

Changes:

- `conduit check` and every reload warn when `real_ip.trusted` names `cloudflare`, listing the
  sites without a required `mtls` of the operator's own CA; when a site's `mtls.ca` holds
  Cloudflare's shared origin-pull certificate (recognised by its subject
  `CN=origin-pull.cloudflare.net`; checked against the PEM Cloudflare publishes, valid until
  2029); and when a site reads the default `X-Real-IP`, which Cloudflare removes, so its
  clients would all show as Cloudflare's addresses.
- On a site that requires a client certificate, forwarding headers now count only on
  connections whose certificate verified. A refused request used to be logged, and counted in
  metrics, with the address it named; it now carries the address that connected.
- Management: `password_login: loopback` with `admin.management.real_ip.trusted` naming
  `cloudflare` is refused (through Cloudflare only a forged header names a loopback client),
  and a warning names the audit log and sign-in throttling when `admin.tls.client_ca` does not
  hold an origin-pull CA of the operator's own.
- The reference has a "Behind Cloudflare" section with both safe setups, and the example
  configuration now trusts `cloudflared` on loopback instead of `cloudflare`.

`trusted: [cloudflare]` stays accepted: with Authenticated Origin Pulls of one's own CA, or
for an operator who accepts the risk, it is the right list of addresses.

Tests: `trusting_cloudflare_is_reported` and `management_trusting_cloudflare_is_reported`
(unit), `management_behind_a_proxy_is_checked` (the refusal), and `mutual_tls` (e2e: a forged
`X-Real-IP` from a trusted peer without a certificate, or with one from another CA, gets 403
and is logged as `127.0.0.1`; with a verified certificate, and on an `optional` site, the
header counts).

### Follow-up: `real_ip` per site, and `headers` with `match`

Preparing the replacement of Nginx Proxy Manager on a gateway that serves both
Cloudflare-proxied and DNS-only hosts showed two gaps in conduit (not in Pingora, which has
no notion of a client address behind a proxy, nor of plugins):

- `real_ip.trusted` applied to every site, so trusting `cloudflare` for the proxied hosts
  also made the hosts that clients reach directly believe headers from Cloudflare's
  addresses, and the warning above listed them. A site now takes `real_ip: false` (believe
  no proxy) or a mapping that replaces the top-level `header`, `trusted` or `recursive`.
  Every site holds its effective `RealIp` (shared with the top level when it has none);
  the mTLS rule above uses the site's. CrowdSec connection drops, which run before the site
  is known, skip any peer that the top level or some site trusts. The Cloudflare warnings
  are judged per site, and suggest `real_ip: false` for hosts Cloudflare does not proxy.
- `headers` had no `match`, so NPM's per-location header changes (a `Cache-Control:
  no-store` on one logout endpoint) had no translation. With `match`, conditional plugins
  are judged once per request, on the request as received with its path normalized, before
  conduit or any plugin answers: a `force_https` redirect, an earlier `rules` refusal, a 413
  or an mTLS refusal of a matching request carry the changes. A request whose path cannot
  be normalized gets 400 with only the unconditional changes. The judgement lives in the
  request's `Effects`, so the hooks that run later (the upstream request, every response)
  apply exactly the plugins that matched.

Tests: `real_ip_per_site` (resolution per site, inheritance, sharing, errors for
`real_ip: true`, unknown keys, conflicting header settings), `cloudflare_trust_is_judged_per_site`,
`headers_with_match_apply_only_to_matching_requests` (unit);
`real_ip_per_site_and_conditional_headers` (e2e: forged `X-Real-IP` and `X-Forwarded-Proto`
believed only where the site trusts the sender, the access log agreeing; conditional headers
on the upstream request and response, on an earlier rule's 403, on `force_https`'s 301, and
not on a 400 for an unreadable path); `proxy_protocol_and_crowdsec_connection_drops` gained
a banned address that only a site's `real_ip` trusts, let through and judged per request.
Hardening found on the way: a trusted `0.0.0.0/0` or `::/0` (top level, or a site's own)
was accepted without a word; it lets any client name its address and, through the
connection-level union, turns `drop_connections` off for every site. `conduit check` now
warns (not refuses: a listener only a balancer can reach may mean it). Seven mutations
(table above) were each caught.

### Fixed: TLS identity renewal was not transactional

A renewed certificate for a carried-over pool was swapped into the live pool while the new
runtime was still being built. A reload that then failed, and management's validation of a
candidate (which compiles against the running runtime without publishing), changed the
certificate in use. Renewals now travel in `Built::tls_swaps` and are applied on publish. E2E:
a valid `edge-3` pair written while the file has an error elsewhere keeps `edge-2` until the
file is fixed; with the old behaviour restored, the test sees `edge-3` early and fails.

### Hardened: PROXY listeners fail closed without addresses

When a connection's addresses cannot be read (not seen on TCP sockets), the pre-handshake step
now refuses it if PROXY protocol is configured, instead of letting it skip the header.

### Examined and found sound

- **Trust and matching.** The trust check precedes any read; IPv4-mapped peers and local
  addresses are canonicalized on both sides; `[::]` listeners are IPv6-only; a wildcard entry
  only makes more connections require a header; listeners not listed never parse one.
- **The swapped peer address.** TLS streams and HTTP/1, HTTP/2 and h2c sessions read the L4
  digest after the callback; every conduit consumer uses `session.client_addr()`; the
  callback is installed only on the proxy service, so management's address logic is
  unaffected.
- **Parser.** No panics or out-of-bounds slices (prefix guards, the 107-byte cap, v2 lengths
  bounded by u16 and checked per family); v2 TLVs, including the SSL TLV, cannot mark a
  connection as HTTPS; bytes after the header keep their order ahead of the TLS ClientHello
  or the h2c preface.
- **Drops.** Only the client's own address is judged; a `real_ip` trusted peer is deferred to
  the per-request check, which a client cannot place itself in.
- **Upstream mutual TLS.** The certificate and CA reach `https://` targets only; the request
  path and health probes both build peers through `Target::peer()`; `httpc` (ACME, CrowdSec,
  forward auth, OIDC) uses its own connector and never pool identities; the `group_key` bit
  layout keeps the CA bits in the upgrade and per-worker cases; the `unsafe` EKU check fails
  closed on malformed certificates; key contents are never logged.
- **h2c.** Off on TLS streams; peeked after the PROXY header; plaintext HTTP/2 is HTTP for
  `force_https`, HSTS and site mTLS, exactly like plaintext HTTP/1.
- **Keepalive.** Socket options only.

## Not run

- the 24-hour soak and benchmarks with these features (PROXY parsing cost per connection,
  h2c under load);
- a real AWS NLB, HAProxy, Traefik or Cloudflare Spectrum (PROXY v2 came from Caddy);
- requests through Cloudflare itself (Workers, Authenticated Origin Pulls, Tunnel): the
  `real_ip` finding rests on Cloudflare's documentation;
- a real CrowdSec local API with `drop_connections` (the ignored `crowdsec_bouncer_and_appsec`
  suite needs docker images not present here);
- the CI workflow, and a release (PGO, podman) build of this tree.

## Known limits

- Every connection on a PROXY listener must carry a header; there is no mixed mode for direct
  clients on the same address.
- `h2c` covers prior knowledge only (no `Upgrade: h2c`), on every `http` address.
- `drop_connections` closes connections without an answer; clients see a reset or close, not
  the ban page. It applies to every site on the listeners.
- An upstream client certificate's revocation is the backend's business; conduit does not
  check its own certificate's status.
- A renewed certificate whose key is written after it is refused until the key arrives (the
  running one stays); write the key first or both atomically.
