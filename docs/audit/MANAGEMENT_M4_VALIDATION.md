# Milestone 4 validation: management foundation

Date: 11 November 2026. Scope: the management foundation described in the
[design](../design/management-foundation.md) and the [management guide](../management.md).
Machine: the development laptop (12 threads, Fedora, SELinux enforcing), shared with other
workloads during the runs; Rust 1.99.1; the Pingora fork at `5c765c6` with the local H2 pool
backport applied by `scripts/prepare-vendor.sh`.

## Result

The management foundation is implemented and its functional tests pass. Performance with
management off and on (idle) showed no regression measurable above the noise of this machine.
The stability, ignored-suite and long-soak runs were deferred at the user's request and are
listed under [Not run](#not-run).

## Tests

| Suite | Result |
|---|---|
| Unit tests (`src/lib.rs`) | 142 passed, 2 ignored (109 before milestone 4; 33 new for crypto, storage, redaction, auth, file replacement) |
| Application E2E (`tests/e2e.rs`) | 30 passed, 4 ignored (unchanged test file) |
| Management E2E (`tests/management.rs`) | 18 passed, all new |
| `cargo fmt --check`, `cargo clippy --all-targets -D warnings` | clean |
| Headless build (`--no-default-features --features mimalloc`) | builds; no SQLite linked |

Management E2E run the real binary and the `manage` CLI:

- headless parity (no database created, `/api` absent, `/status` open);
- refusal of unencrypted remote management, and the explicit opt-out;
- first-admin provisioning, password policy, database mode `0600` (and `-wal`, `-shm`, `.lock`);
- login, identical answers for wrong and unknown users, sessions, CSRF, cross-origin and
  foreign-`Host` refusal (DNS rebinding), logout, hardening headers;
- throttling with `Retry-After` (the right password waits out the lock);
- roles on every endpoint, tokens from CLI and API, expiry, revocation, role change and
  disable ending sessions at once, last-admin protection, own password change;
- apply: redaction keeping comments and layout, validate without writing, idempotent replay,
  key reuse refused, stale-revision conflict with diff, invalid candidates leaving file and
  runtime untouched, placeholders refused outside secret fields, secret-change notice,
  missing keys, oversized bodies, redacted history and audit;
- pending restart and version-checked rollback;
- direct edits under `shared` (recorded as revisions, conflicts for older drafts, invalid edit
  reported as drift and `file_changed` refusals) and `exclusive` (not applied, CLI import,
  SIGHUP to the running process);
- crash recovery: the process aborted at `before_write`, `after_write` and `after_persist`
  (debug-build failpoints), restarted, and a retry with the same idempotency key returned the
  true outcome (`failed` with the old configuration, or `active` with the revision recorded);
- reconciliation of journal rows written directly into the database;
- monitoring with authentication, audited purge, backup (`0600`, consistent, refuses to
  overwrite), CLI listings;
- storage outage: proxy serves, management `503`, protected endpoints fail closed, recovery
  without restart once the directory exists;
- admin TLS: `__Host-` cookie with `Secure`, plain HTTP gets no API answer;
- four concurrent writers on one base revision: exactly one applied, three conflicts;
- graceful upgrade: sessions, revisions and idempotency keys carry over, nothing recorded twice.

Argon2id is OpenSSL 3.6's KDF, checked against the RFC 9106 §5.3 test vector.

### Intermittent application E2E failures

Under the machine's background load (a `next-server` process near 50% CPU, load average up
to 10), full `tests/e2e.rs` runs failed intermittently, each time in a different, non-management
test (`block_exploits`, `upstream_http2_cleartext_reload_and_multiplexing`,
`upstream_http2_tls_negotiation_strict_and_upgrade` with `graceful_upgrade`,
`idle_and_malformed_clients`); every one passed when rerun alone. The same
`upstream_http2_tls_negotiation_strict_and_upgrade` failure (`UnexpectedEof` at
`tests/support/h2_upstream.rs:366`) occurred in 3 of 6 runs of the **pre-milestone-4 build**
(`54010bd`) under the same load, and in 0 of 6 runs of the new build in the same
alternating series. These are timing-sensitive tests that predate this milestone; they should
be made robust separately and rerun on a quiet machine.

## Performance

`scripts/ab.sh` (now with a `management=on` variant), alternating order per round, nginx
upstream in rootless podman pinned with `taskset`, oha 1.16.0. Binaries:

| Variant | Binary | SHA-256 | Size |
|---|---|---|---|
| base | `54010bd` release | `4c4b28ff0142b004bb6d5452ace957f27d6c4379cbfe0ebc3d7b25f3cc218178` | 17.9 MiB |
| new | this milestone, release | `26b60351f0f7a3a91edbb3d8e78bc7b5bebe75d8a9a90b2512e41785c444eace` | 21.2 MiB |
| mgmt | the same new binary with `admin.management` (idle) | as new | |

Nine rounds, HTTP and HTTPS keep-alive, N=40000, C=64, 2 KiB body; median of per-round
ratios against base in the same round:

| Scenario | new req/s | new CPU/request | mgmt req/s | mgmt CPU/request |
|---|---|---|---|---|
| HTTP | 1.003× (0.94–1.03) | 1.000× | 1.023× (0.93–1.06) | 0.990× |
| HTTPS | 0.970× (0.83–1.02) | 1.024× | 0.990× (0.89–1.05) | 1.008× |

`new` and `mgmt` are the same binary, so their 2–3% difference is this machine's noise. An
earlier five-round run with HTTP/2 and new-handshake scenarios was dominated by background
load (one baseline round at 27k req/s, the next at 84k) and is not used as evidence. Raw
output: `local/ab-m4-r9.txt` and `local/ab-m4.txt` (not committed).

The proxy request path is unchanged by this milestone apart from one field in `Runtime`;
management work runs on the admin service and blocking threads. Binary size grows by
3.3 MiB (bundled SQLite, the diff and YAML event crates).

## Not run

Deferred at the user's request (to be run before a release):

- the ignored application tests: ACME with Pebble, CrowdSec/AppSec, slowloris deadline,
  the H2 load-stability soak;
- a stability run with mixed proxy and management load, and the 24-hour soak on Krynox with
  this build (the soak running there uses release `474e0cb`, without management);
- benchmarks on a quiet machine, including HTTP/2 and handshake scenarios and active
  management load.

## Known limits

- Single node; whole-document changes (field-level editing is milestone 6).
- `shared` ownership is best effort against editors that ignore the lock (documented).
- The admin TLS certificate is read at start.
