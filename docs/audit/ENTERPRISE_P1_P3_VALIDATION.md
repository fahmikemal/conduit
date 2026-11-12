# Enterprise P1–P3 validation: proxy, admin mTLS and HSTS, audit export

Date: 12–13 November 2026. Scope: three additions to management and the admin listener,
described in the [management guide](../management.md) and the
[configuration reference](../configuration.md):

- **P1, behind a reverse proxy:** `admin.management.public_url` and
  `admin.management.real_ip`, and repeated `X-Forwarded-For` lines read as one list (this
  last change also applies to the proxy's own `real_ip`).
- **P2, admin listener:** mutual TLS (`admin.tls.client_ca`, `admin.tls.client_names`) and
  HSTS (`admin.hsts`).
- **P3, audit export:** `admin.management.audit_export` to JSON Lines files and syslog
  (RFC 5424 over TLS, TCP or UDP), with database schema 3.

Machine: the development laptop (12 threads, Fedora 45, SELinux enforcing), shared with other
workloads; Rust 1.99.1; the Pingora fork at `5c765c6` with the local H2 pool backport applied
by `scripts/prepare-vendor.sh`. Tree: `10f482a` plus the uncommitted changes under review.

## Result

P1–P3 are implemented, their tests pass in all three feature builds, and P3 was checked
against independent syslog implementations. The security review of the changes is recorded
[below](#security-review). The long soak, benchmarks and ignored suites were not run for
these changes and are listed under [Not run](#not-run); no production-readiness claim rests
on this document alone.

## Tests

| Suite | Result |
|---|---|
| Unit tests, `--features console` | 188 passed, 2 ignored |
| Unit tests, `--no-default-features` | 115 passed, 2 ignored |
| Application E2E (`tests/e2e.rs`), both builds | 32 passed, 4 ignored (see [below](#intermittent-application-e2e-failure)) |
| Management E2E (`tests/management.rs`) | 33 passed |
| `cargo clippy --all-targets -D warnings` (console, default, no features) | clean |
| `cargo fmt --check` | clean |

New tests for these changes:

| Area | Tests |
|---|---|
| P1 | `public_url_is_an_origin_at_a_host_root`, `public_url_matches_origin_and_host_headers`, `management_behind_a_proxy_is_checked`, `single_sign_on_callback_follows_the_public_url`, `repeated_lines_read_as_one_list`, `bytes_the_client_wrote_do_not_hide_the_proxys_entry` (unit); `management_works_behind_a_tls_terminating_proxy`, `password_login_loopback_holds_behind_a_proxy`, `password_login_loopback_is_not_spoofed_through_a_proxy`, `real_ip_is_only_read_from_trusted_proxies`, `single_sign_on_through_the_public_url` (management E2E) |
| P2 | `admin_hsts_values` (unit); `admin_listener_mutual_tls`, `admin_client_ca_is_checked` (application E2E), HSTS assertions in `management_works_behind_a_tls_terminating_proxy` |
| P3 | `audit_export_is_checked`, `audit_ids_keep_rising_after_retention_empties_the_table`, `export_cursor_never_moves_back`, `records_are_versioned_json`, `syslog_messages_follow_rfc_5424`, `metrics_name_each_destination`, `file_follows_rotation_and_heals_a_torn_line`, `delivery_moves_the_mark_only_after_sending`, `a_full_batch_asks_for_the_next_at_once`, `a_tls_session_the_collector_ended_is_not_reused` (unit); `audit_export_to_a_file_and_syslog_loses_nothing` (management E2E) |

What the E2E tests establish, with the real binary:

- **P1.** Requests as a TLS-terminating proxy sends them (from a trusted loopback peer, with
  the public `Host`, the public `Origin` and `X-Forwarded-For`): sign-in, a `Secure`
  `__Host-` cookie and HSTS although the hop to conduit is plain HTTP, CSRF and Origin checks
  against the public origin; an `http://` Origin on the public host refused (`cross_origin`);
  a proxy that rewrites `Host` refused with `proxy_host_rewritten`; `password_login: loopback`
  refused for requests addressed to a non-loopback public URL, including a client that claims
  `127.0.0.1` in the header; the client address taken from `X-Forwarded-For` only when the
  peer is trusted, as recorded in the audit log, with repeated header lines read as one list;
  single sign-on with the callback derived from the public URL and `__Secure-`/`__Host-`
  cookies. With the proxy on this host passing on the client's `Host` (`127.0.0.1`,
  `localhost`, the public name on another port, the public name) and `X-Forwarded-For`
  starting with bytes that are not text, claiming loopback, or naming only trusted addresses,
  password sign-in under `loopback` is refused every time and the audit log names the address
  the proxy appended; the SSH-tunnel way in (no header, loopback `Host`) still works.
  Separately, a real browser signed in through conduit configured as an HTTPS proxy in front
  of its own admin listener.
- **P2.** With a test PKI made at run time: certificates naming `proxy.internal` (SAN DNS) and
  a SPIFFE ID (SAN URI) get the API over TLS 1.2 and 1.3, and a resumed TLS 1.2 session keeps
  working; no certificate, a name not in `client_names`, a server-auth-only certificate, an
  expired one and one from another CA are each refused during the handshake, and the refusal
  is logged. `conduit check` refuses a missing or empty `client_ca`, `client_names` without
  `client_ca`, and wildcard names. HSTS is sent only when the browser is on HTTPS.
- **P3.** One process exporting at once to a file, a TCP collector and a TLS collector, plus a
  TLS destination whose `server_name` does not match the collector's certificate. Records
  arrive with ids complete and in order; the file is `0600`; the failed sign-in record has no
  password; severities and facility are right; the mismatched destination sends nothing and
  counts errors and pending records; records made while conduit is stopped (by the CLI) and
  while the TCP collector is down arrive once both are back.

### Mutation checks

Each check broke one rule in the code and confirmed that a test failed, then restored it:

| Change | Failing test |
|---|---|
| `client_names` pinning disabled | `admin_listener_mutual_tls` |
| Audit table without `AUTOINCREMENT` (ids restart after retention empties it) | `audit_ids_keep_rising_after_retention_empties_the_table` |
| Export mark moved before the batch is sent | `delivery_moves_the_mark_only_after_sending` |
| Collector certificate not verified | `audit_export_to_a_file_and_syslog_loses_nothing` |
| TLS liveness by a TCP peek instead of reading through TLS | `a_tls_session_the_collector_ended_is_not_reused` |
| `password_login: loopback` decided from the resolved address alone (the code before the security fix) | `password_login_loopback_is_not_spoofed_through_a_proxy` (sign-in succeeded) |
| Header lines that are not text make the resolver fall back to the proxy's address (the code before the security fix) | `password_login_loopback_is_not_spoofed_through_a_proxy` (sign-in succeeded) |

The new tests passed three times in a row (management E2E) and five times (export unit
tests) with no failure.

### Intermittent application E2E failure

`h2_upstream::upstream_http2_stream_limit_and_reload` failed twice, in both builds, in the
full run right after the three clippy builds: its client's `connect` to the proxy was refused
(`tests/e2e.rs:194`). It passed alone and in the next three full runs. The test covers the
HTTP/2 upstream pool and a SIGHUP reload, which these changes do not touch (it configures no
`real_ip`); it is recorded as intermittent under load, like the failures noted in the
[milestone 4 validation](MANAGEMENT_M4_VALIDATION.md#intermittent-application-e2e-failures),
not investigated further here.

## Interoperability (P3)

The debug build of this tree exported to four destinations at once:

| Destination | Receiver | Result |
|---|---|---|
| syslog `tcp`, loopback | rsyslogd 8.2604.0 (Fedora package), `imtcp` | Octet-counted frames parsed; PRI 85/84 read as `authpriv.notice` / `authpriv.warning`, MSGID = action, structured data `-`, JSON intact |
| syslog `udp` to `localhost` | rsyslogd `imudp` on 127.0.0.1 only | `localhost` resolved to `::1` first and was refused; the next address was tried after one error and the backlog (ids 1–7) arrived; `local7` = PRI 189, `app_name` set |
| syslog `tls` with a client certificate | `openssl s_server -Verify 1 -verify_return_error` (OpenSSL 4.0.3, the system build) | Handshake with the client chain verified; RFC 5425 frame `306 <85>1 …` |
| `file` | — | Same records, `0600` |

The TLS collector was killed while idle and a new one started: the next batch went to the
new session without an error (before the fix found here, the first batch after such a restart
failed once and was retried). Across a conduit restart, ids continued without a gap or a
repeat at every destination. `conduit check` refused a `client_key` that does not match
`client_cert`.

Log rotation: `deploy/conduit.logrotate`'s `audit.jsonl` block, run with `logrotate -f` twice
while conduit exported records, kept the new file at `0600`; conduit followed each new file;
ids 1–7 were complete and in order across `audit.jsonl.2.gz`, `audit.jsonl.1` and
`audit.jsonl`.

The commented examples added to `conduit.example.yaml` (`admin.tls.client_ca`,
`client_names`, `hsts`, `public_url`, `real_ip`, `audit_export`) were uncommented into a copy
with real certificate files and passed `conduit check`.

### Defects found and fixed during validation

1. The file destination opened its file write-only, so the check for a line left unfinished
   by a failed write could not read the last byte (found by
   `file_follows_rotation_and_heals_a_torn_line`).
2. A TLS session the collector had closed was reused: a TCP peek saw the close_notify bytes as
   data (found in the interop run; fixed by reading through TLS without blocking, which also
   consumes TLS 1.3 session tickets).
3. UDP to a host name with several addresses kept using the first one (found in the interop
   run; now rotates after an error).
4. The guide claimed `copytruncate` rotation was safe; it loses records written between the
   copy and the truncation. The guide and `deploy/conduit.logrotate` now say not to use it.
5. In P1, the first E2E run showed an `http://` Origin accepted on the public host; the
   same-origin check now accepts only the exact public origin there.
6. The `password_login: loopback` bypass found by the [security review](#security-review).

## Security review

A review of the changes (P1–P3 code only; console, tests and documentation excluded)
traced client-controlled input (peer address, `Host`, `Origin`, `X-Forwarded-For`, client
certificates, sign-in bodies, audit fields, collector responses) to the decisions it
reaches. One finding met the bar and is fixed; the rest was examined and found sound.

### Fixed: `password_login: loopback` bypass through a proxy on the same host (medium)

Before the fix, two weaknesses combined:

1. `RealIp::resolve` fell back to the connecting peer when any header line was not text
   (`HeaderValue::to_str` fails on bytes 0x80–0xFF). nginx's `$proxy_add_x_forwarded_for`
   passes such bytes on and appends the client address after them, so the proxy's own
   address (`127.0.0.1` for a proxy on this host) became the client's.
2. The other guard, "a request addressed to the public URL never counts as loopback", read
   `Host`, which nginx forwards as the client sent it (`proxy_set_header Host $host` with
   conduit as the default server) and which `host_allowed` accepts as any IP literal,
   `localhost` or the public name on another port.

An internet client with a valid local password could therefore sign in where the operator
allowed it only from loopback, and the audit log and sign-in throttling saw `127.0.0.1`.
Checked with nginx 1.28.3: a request with `Host: 127.0.0.1` and
`X-Forwarded-For: \x80\xff` reached the upstream as `Host: 127.0.0.1` and
`X-Forwarded-For: \x80\xff, <client>`. With the code before the fix restored, the new E2E
test signed in.

The fix:

- the resolver reads entries as bytes, as nginx does, so bytes that are not text only stop
  the walk where they are and never hide the entries appended to their right; when the last
  entry is not an address the result says the client is unknown (`src/realip.rs`,
  `resolve_detail`);
- under `loopback`, a connection from a trusted proxy counts only when the header names a
  client that is not itself trusted at a loopback address, or when there is no header and
  `Host` names a loopback address (the SSH tunnel); an unreadable header never counts
  (`src/management/api.rs`, `password_allowed`);
- `conduit check` refuses `loopback` with a non-loopback `public_url` and no
  `real_ip.trusted`.

The proxy path's own `real_ip` (rate limits, CrowdSec, access log) had the same fall-back
before these changes and gets the same byte parsing.

Residual: a proxy that forwards neither its own address in the header nor the browser's
`Host`, but a client-chosen loopback `Host`, would still look like a tunnel. The guide asks
proxies to append the address to every request, as the listed proxies do.

### Examined and found sound

- **Client address.** An untrusted peer's header is never read; repeated lines are joined
  with the proxy's last; `0.0.0.0/0` and `::/0` are refused.
- **public_url and Origin.** `is_origin` compares scheme, host and port exactly (`http://`
  on an `https://` URL, another port, suffix tricks, `null` and empty are refused); a public
  Origin with another `Host` is refused; `host_allowed` adds only the configured public host,
  which a hostile page cannot rebind to its own origin.
- **Cookies.** The `__Host-`/`Secure` choice follows the scheme the browser uses; a request to
  the public host only reads the `__Host-` name; sessions stay `HttpOnly; SameSite=Strict`.
- **Single sign-on.** `redirect_url` is the configured one or the public URL's callback, on
  the same origin, with a fixed path; nothing in the request chooses it.
- **Admin mutual TLS.** `PEER | FAIL_IF_NO_PEER_CERT`, a verify callback that refuses on any
  error, OpenSSL's `sslclient` purpose, an empty CA file refused, exact case-insensitive name
  pinning with wildcards refused and CN only without SANs, a session id context from the CA
  file's hash so sessions resume only on this context.
- **HSTS.** Sent only to a browser on HTTPS.
- **Audit export.** No way to forge records at the collector: TCP and TLS frames are
  octet-counted with the exact length, UDP is one datagram per record, file lines are
  `serde_json` output (control characters escaped), and the header fields taken from records
  (MSGID from the action, the host name) are reduced to printable ASCII without spaces and
  cut to length; user-supplied values only appear inside the JSON. The collector's
  certificate and name are verified (`SslConnector`, TLS 1.2 or newer, SNI and host name
  check). Plain TCP or UDP off loopback needs `allow_insecure`. New queries bind their
  parameters. Exported records are what `GET /api/v1/audit` already shows administrators and
  carry no secrets.
- **`/metrics`.** Adds destination names (from the configuration, `[a-z0-9_-]`), kinds and
  counters only.

## Not run

Deferred at the user's request or not yet possible, for these changes:

- the 24-hour Krynox soak: the run of 12–13 November uses build `978c117` (without P1–P3);
- benchmarks, the ignored E2E suites (ACME/Pebble, CrowdSec, slowloris, H2 soak) and mixed
  proxy and management load;
- the CI workflow (`.github/workflows/console.yml`) has never run;
- a collector with RFC 5425 in rsyslog itself (`gtls`/`ossl` drivers are not installed here),
  syslog-ng, Fluent Bit, Vector or a commercial SIEM;
- a release (PGO, podman) build of this tree.

## Known limits

- Syslog over TCP and TLS has no acknowledgement: a collector that crashes after its kernel
  accepted a batch loses it. Use the `file` destination with a shipper that keeps its position
  where every record must be stored.
- UDP drops records silently; it is refused off loopback without `allow_insecure`.
- Delivery is at least once; receivers deduplicate on `host` + `id`.
- No CRL or OCSP for the admin listener's client certificates; use short-lived certificates.
- Schema 3 rebuilds the audit table: a binary older than this change refuses the database.
- `host` in exported records is the operating system's host name; it is not configurable.
- Single node, as for the rest of management.
