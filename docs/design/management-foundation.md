# Milestone 4: management foundation (design)

Status: implemented on 11 November 2026 (see the [management guide](../management.md) and
the [validation record](../audit/MANAGEMENT_M4_VALIDATION.md)); not yet released. This document
turns the [roadmap](../roadmap.md) requirements for milestone 4 into concrete storage,
API, coordination and test decisions. The Web UI, OIDC and field-level configuration editing
are later milestones; this milestone builds the backend they rely on.

## Scope

In scope:

- A `management` section under `admin` that turns management on. Without it Conduit stays
  headless and behaves exactly as today: no database, no new endpoints, no authentication.
- SQLite storage with versioned migrations for users, API tokens, sessions, revisions,
  operations and audit records.
- Local accounts (Argon2id), browser sessions with CSRF protection, API tokens for machines,
  and `admin` / `viewer` roles enforced on every management operation.
- A change coordinator: revisions, file fingerprints, conflict rejection, idempotent apply,
  journalled operation states, durable file replacement, rollback and startup reconciliation.
- A management CLI (`conduit manage …`) for first-admin provisioning, accounts, tokens,
  backups and configuration operations through the same coordinator.
- Optional TLS on the admin listener, required when management listens beyond loopback.

Out of scope here: the Web UI (milestone 5/6), OIDC (milestone 5), structured field-level
edits with comment preservation (milestone 6), HA/multi-node management.

## Build and enablement

- Cargo feature `management` (on by default) brings in `rusqlite` with the bundled SQLite.
  `cargo build --no-default-features --features mimalloc` produces a headless-only binary
  that rejects a `management` section with a clear error.
- Runtime enablement is explicit: `admin.management` must be present. A headless process
  never creates or opens the database.
- Proxy request handling never touches SQLite, the management locks or the identity store.
  All management work runs on the admin service runtime and in blocking worker threads.

## Configuration

```yaml
admin:
  listen: 127.0.0.1:9180
  tls:                          # optional; required for management on a non-loopback address
    cert: /etc/conduit/admin.crt
    key: /etc/conduit/admin.key
  management:
    database: /var/lib/conduit/management.db
    monitoring: open            # open | authenticated — applies to /metrics and /healthz
    config_ownership: shared    # shared | exclusive — see "External edits"
    session_lifetime: 12h       # absolute session lifetime
    session_idle_timeout: 30m   # sliding idle timeout
    audit_retention: 365d
    revision_retention: 200     # revisions whose YAML snapshot is kept
    allow_insecure_http: false  # permit plain HTTP on a non-loopback address
```

All `admin` settings, including `management`, apply at start or graceful upgrade; a reload
that changes them reports them as pending restart.

Startup refuses management when the admin listener is not loopback and has no TLS, unless
`allow_insecure_http: true` is set. Loopback includes `127.0.0.0/8`, `[::1]` and `localhost`.
`allowed_hosts` (default empty) lists names besides IP literals and `localhost` that
management answers for; any other `Host` gets `421`, which defeats DNS rebinding.

## Storage

One SQLite file, created with mode `0600` in an existing directory. Connection settings:
WAL journal, `synchronous=FULL`, `foreign_keys=ON`, `busy_timeout=5000`. The file is as
sensitive as the YAML configuration because revision snapshots contain the same secrets;
backups must be protected the same way.

Migrations are numbered SQL scripts applied in one transaction each and tracked through
`PRAGMA user_version`. A database newer than the binary is refused (no silent downgrade).

| Table | Purpose |
|---|---|
| `users` | id, username (unique, case-folded), role, password hash (PHC string), disabled, created/updated, password changed at |
| `api_tokens` | id, name, role, SHA-256 of token, created by, created at, expires at, last used, revoked at |
| `sessions` | id, user, SHA-256 of session token, SHA-256 of CSRF token, created, last seen, expires, revoked, client IP, user agent |
| `revisions` | id (monotonic), SHA-256 of YAML, source (`startup`, `api`, `cli`, `external`, `rollback`), actor, created, operation, YAML snapshot (nullable after retention) |
| `operations` | id, idempotency key + actor (unique), kind, actor, base revision, candidate hash, state, result revision, error, created/updated |
| `audit` | id, time, actor kind/id/name, action, target, outcome, client IP, request ID, JSON detail without secrets |

Retention: audit rows older than `audit_retention` are pruned in bounded batches; YAML
snapshots beyond `revision_retention` are cleared while their metadata stays. Every limit is
enforced on write so management activity cannot grow storage without bound.

## Authentication and authorization

### Passwords

- Argon2id from the bundled OpenSSL 3.6 (`openssl::kdf::argon2id`), no new crypto crate.
  Parameters: 19 MiB memory, 2 iterations, 1 lane (OWASP minimum), 16-byte random salt,
  32-byte output, stored as a PHC string so parameters can be raised later; a successful
  login rehashes outdated parameters.
- Password length 12–256 bytes. Unknown users still pay one dummy hash so timing does not
  reveal account existence.
- At most two password hashes run concurrently; further logins wait in a bounded queue and
  fail fast with `503` when it is full.
- Failed logins are throttled per username and per client IP with exponential delay
  (in memory, bounded table). Every attempt is audited.

### First administrator

There is no default account and no setup page. `conduit manage user add <name> --role admin`
provisions the first administrator, reading the password from the terminal without echo or
from stdin (`--password-stdin`). Until a user exists, the session endpoint reports
`setup_required` and login is refused.

### Browser sessions

- Login always creates a new session (no fixation). The 256-bit token is sent as an
  `HttpOnly; SameSite=Strict; Path=/` cookie, named `__Host-conduit_session` with `Secure`
  on TLS and `conduit_session` on plain loopback HTTP. Only its SHA-256 is stored.
- Absolute lifetime and sliding idle timeout from configuration. Logout, password change,
  role change, disabling the user and `user revoke-sessions` revoke sessions immediately;
  every request re-reads the session and user state, so revocation needs no delay.
- State-changing requests made with a session cookie must carry `X-CSRF-Token` matching the
  session's CSRF token, and an `Origin` header, when present, must match the admin listener.

### API tokens

- `Authorization: Bearer cdt_…` tokens for automation, each with a role, optional expiry
  and audited creation/revocation. The token is shown once; only its SHA-256 is stored.
- Bearer requests are not subject to CSRF checks because browsers do not attach them.

### Roles

| Operation | viewer | admin |
|---|:-:|:-:|
| `/status`, read configuration (redacted), revisions, operations | ✓ | ✓ |
| `/metrics`, `/healthz` with `monitoring: authenticated` | ✓ | ✓ |
| Validate a candidate | ✓ | ✓ |
| Apply, rollback, cache purge | | ✓ |
| Users, tokens, audit log | | ✓ |

`/metrics` and `/healthz` stay unauthenticated with `monitoring: open` (the default) so
existing scrapers and health checks keep working. `/status` and `POST /cache/purge` require
authentication once management is on.

## Change coordinator

### Revisions and fingerprints

The fingerprint is the SHA-256 of the YAML bytes. The runtime records the fingerprint of the
text it actually compiled, so "active" is always what the running process uses, not what a
write intended. On startup the loaded file becomes a revision (or matches an existing one).

### Apply

1. Client submits the full candidate YAML, `base_revision` and an `Idempotency-Key` header.
   Milestone 4 accepts whole documents; field-level edits arrive with milestone 6.
2. A repeated key from the same actor returns the stored operation instead of applying again.
   Reusing a key with a different candidate is rejected.
3. The coordinator takes its write lock: an exclusive `flock` on `<database>.lock`, which also
   serializes the CLI and a process taking over during a graceful upgrade.
4. Under the lock it checks that `base_revision` is the latest revision and that the file on
   disk still has that revision's fingerprint. Otherwise: `409 Conflict` with the latest
   revision and a diff. Nothing is merged or overwritten.
5. Secret placeholders in the candidate are restored from the base revision (see below).
6. The candidate is parsed and compiled with the same `config::parse` and `runtime::build`
   used by reloads. Failures return `422` with the validation errors; nothing is written.
7. Durable replacement: temporary file in the same directory with the original mode and
   owner, `fsync`, `rename`, `fsync` of the directory.
8. The compiled runtime is published through the shared reload path, which also refreshes the
   watcher's stamps so the write is not reloaded twice.
9. The operation reports the actual state: `active`, or `failed` with the error.

Operation states: `prepared → persisted → applying → active`, or `failed` / `rolled_back`.
Each transition is written before the next step starts.

### Rollback

A rollback is a new apply whose candidate is the snapshot of an older revision. It is
authorized, version-checked (`base_revision`) and idempotent like any apply, and produces a
new revision. It never writes an old file over a newer revision.

### Startup reconciliation

Compared with the configuration the starting process actually loaded:

| Journal state at start | Loaded configuration | Resolution |
|---|---|---|
| any unfinished | equals candidate | `active`; the revision is recorded if the crash came before it |
| `persisted` / `applying` | differs, but the file now holds the candidate | left for the watcher, which loads it next |
| any other | differs | `failed`: the change is not running |

Tested by killing the process at `before_write`, `after_write` and `after_persist`
(debug-build failpoints) and retrying with the same idempotency key.

Afterwards the loaded file is matched to a revision or recorded as an `external` one.

### External edits

- `shared` (default): direct YAML edits keep working. The watcher reloads them as today and
  the coordinator records an `external` revision, or a failed external candidate when the
  edit does not load. A UI/API draft based on an older revision then gets a conflict.
  This is best effort: an editor that writes while a coordinated apply holds the lock is
  detected by the fingerprint check but cannot be prevented.
- `exclusive`: the coordinator owns the live file. A direct edit is not applied; it is
  recorded as a rejected external candidate and `/api/v1/config` reports drift until an
  operator imports it with `conduit manage config apply` or restores the file.

### Secret handling

Known secret fields are redacted in every read API, diff and audit record:
`crowdsec.api_key`, values of `basic_auth.users`, and header values whose names are
`authorization`, `proxy-authorization`, `cookie`, `x-api-key` or end in `-token` / `-secret`.
Redaction replaces the scalar in place (located through the YAML parser's spans), so the rest
of the document keeps its formatting. Placeholders have the form `<redacted:N>`; submitting a
placeholder unchanged keeps the stored value, submitting a new value replaces it, and a
placeholder that does not exist in the base revision is rejected.

## HTTP API

JSON over the admin listener, version prefix `/api/v1`. Request bodies are bounded (8 KiB for
auth, 1 MiB for configuration documents). Errors use `{"error": {"code", "message"}}`.

| Method and path | Role | Purpose |
|---|---|---|
| `POST /api/v1/auth/login` | — | Username/password login, returns user, role, CSRF token, expiry |
| `POST /api/v1/auth/logout` | session | Revoke the current session |
| `POST /api/v1/auth/password` | session | Change one's own password; other sessions end |
| `GET /api/v1/auth/session` | — | Current identity, or `setup_required` / anonymous |
| `GET /api/v1/config` | viewer | Active, persisted and latest revision, fingerprint, pending-restart fields, drift, redacted document |
| `POST /api/v1/config/validate` | viewer | Validate a candidate against a base revision; returns diff, warnings, pending-restart fields |
| `POST /api/v1/config/apply` | admin | Apply a candidate (needs `Idempotency-Key`) |
| `GET /api/v1/revisions[?before=&limit=]` | viewer | Revision history |
| `GET /api/v1/revisions/{id}` | viewer | One revision, redacted |
| `POST /api/v1/revisions/{id}/rollback` | admin | Roll back to a revision (needs `Idempotency-Key`) |
| `GET /api/v1/operations/{id}` | viewer | Operation state and result |
| `GET/POST /api/v1/users`, `PATCH /api/v1/users/{id}` | admin | List, create, change role, disable, reset password, revoke sessions |
| `GET/POST /api/v1/tokens`, `DELETE /api/v1/tokens/{id}` | admin | API tokens |
| `GET /api/v1/audit[?before=&limit=]` | admin | Audit records, newest first |

## CLI

```text
conduit manage -c <config> user add <name> --role admin|viewer [--password-stdin]
conduit manage -c <config> user list | set-role | disable | enable | passwd | revoke-sessions
conduit manage -c <config> token create --name <n> --role <r> [--expires 90d] | list | revoke <id>
conduit manage -c <config> config status | history | apply <file> --base-revision <n> | rollback <id> --base-revision <n>
conduit manage -c <config> audit list [--limit n]
conduit manage -c <config> backup <destination>        # consistent online copy (VACUUM INTO)
```

CLI configuration operations take the same lock, write the file the same way and then signal
the running process (`SIGHUP` to the pid in `server.pid_file`); the process matches the loaded
fingerprint to the CLI's revision and marks the operation active.

## Failure behavior

- Database unavailable or busy beyond the timeout: management requests fail with `503`;
  login and authorization never fall back to "allow". The proxy keeps serving.
- Audit write failure fails the management operation it belongs to (except a read).
- Disk full during apply: the temporary file is removed, the live file is untouched and the
  operation is `failed`.
- Management panics are contained in the admin service; the proxy services are separate.

## Tests

Each item lands with E2E tests against the real binary:

- Headless parity: without `management` every existing endpoint behaves as before.
- Migrations: fresh database, upgrade from each previous version, refusal of a newer one.
- Auth: login/logout, wrong password, unknown user timing class, throttling, setup-required,
  expiry, idle timeout, revocation on role change/disable/password change, CSRF and Origin
  rejection, bearer tokens, expired/revoked tokens, viewer denied on admin operations.
- Coordinator: two writers on one base revision (one wins, one gets `409`), external edit
  versus API apply, idempotent retry after a lost response, key reuse with another body,
  invalid candidate leaves file and runtime unchanged, rollback versus newer apply,
  pending-restart reporting, secret placeholder round trip, exclusive ownership drift.
- Crash recovery: process killed after each journal transition, restart reconciles.
- Resource bounds: audit/revision retention, body limits, login queue limits.
- Compatibility: the full existing suite, explicit ignored cases, and a before/after
  benchmark of the proxy path with management off and on.
