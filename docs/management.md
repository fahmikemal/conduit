# Management guide

Status: implemented (milestone 4 of the [roadmap](roadmap.md)); design in
[management-foundation.md](design/management-foundation.md). This guide covers turning
management on, accounts and tokens, configuration changes, recovery and the HTTP API. The
Web UI and OIDC login are later milestones and build on this API.

Management is off unless `admin.management` is configured. A headless conduit creates no
database and behaves exactly as without this feature.

## Turning it on

```yaml
admin:
  listen: "127.0.0.1:9180"
  management:
    database: /var/lib/conduit/management.db
```

1. Create the directory, owned by the service user: `install -d -o conduit -m 0700 /var/lib/conduit`.
2. Create the first administrator **before** logging in. There is no default account and no
   setup page:

   ```sh
   sudo -u conduit conduit manage -c /etc/conduit/conduit.yaml user add alice --role admin
   ```

   The password is read twice from the terminal without echo, or from the first line of
   standard input with `--password-stdin`. Passwords are 12 to 256 bytes.
3. Start or graceful-upgrade conduit (`admin` settings apply at start).

Run `conduit manage` as the user conduit runs as: the database, its `-wal`/`-shm` files and
the `.lock` file are owner-only (`0600`), and SQLite files created by another user would not
be writable by the service.

### Remote access

On an address other than loopback, management requires TLS on the admin listener:

```yaml
admin:
  listen: "10.0.0.5:9180"
  tls: { cert: /etc/conduit/admin.crt, key: /etc/conduit/admin.key }
  management:
    database: /var/lib/conduit/management.db
    allowed_hosts: [conduit-admin.example.com]
```

`conduit check` and `conduit run` refuse management on a non-loopback address without
`admin.tls` unless `allow_insecure_http: true` is set. `allowed_hosts` lists the names the
API answers for besides IP addresses and `localhost`; other `Host` headers get `421`
(DNS-rebinding protection). With TLS the session cookie is `__Host-conduit_session` with
`Secure`; on plain loopback HTTP it is `conduit_session`.

## Accounts, roles and tokens

| Role | Can |
|---|---|
| `viewer` | `/status`, read the configuration (redacted), revisions and operations, validate candidates, monitoring endpoints when they need authentication |
| `admin` | everything a viewer can, plus apply, rollback, cache purge, users, tokens and the audit log |

```sh
conduit manage -c CONFIG user list
conduit manage -c CONFIG user add bob --role viewer
conduit manage -c CONFIG user set-role bob admin       # ends bob's sessions
conduit manage -c CONFIG user disable bob              # ends bob's sessions
conduit manage -c CONFIG user passwd bob               # ends bob's sessions
conduit manage -c CONFIG user revoke-sessions bob
conduit manage -c CONFIG token create --name prometheus --role viewer --expires 90d
conduit manage -c CONFIG token list
conduit manage -c CONFIG token revoke 3
```

The last enabled administrator cannot be demoted or disabled. A token is printed once; only
its SHA-256 is stored. Send it as `Authorization: Bearer cdt_…`.

Login failures are throttled per username (after 5) and per client address (after 20) with
an exponentially growing lock of up to 15 minutes; at most two password hashes (Argon2id,
19 MiB, 2 passes) run at once. Unknown usernames take the same time as wrong passwords.
Every login, logout, password change, account, token, configuration and purge action is in
the audit log.

### Prometheus with `monitoring: authenticated`

```yaml
scrape_configs:
  - job_name: conduit
    authorization: { type: Bearer, credentials_file: /etc/prometheus/conduit.token }
    static_configs: [{ targets: ["127.0.0.1:9180"] }]
```

With the default `monitoring: open`, scrapers need no change.

## Configuration changes

Every change through the API or `conduit manage config` is a **revision**: a monotonic
number, the SHA-256 of the YAML, the source (`startup`, `api`, `cli`, `external`,
`rollback`) and the actor. A change names the revision it was edited from; if another change
landed in between, it is refused with `409 conflict` and a diff against the latest revision.
Nothing is merged or overwritten silently.

```sh
conduit manage -c CONFIG config status               # latest revision, file fingerprint
conduit manage -c CONFIG config history
conduit manage -c CONFIG config apply new.yaml --base-revision 12
conduit manage -c CONFIG config rollback 9 --base-revision 13
```

A change is validated and compiled exactly like a reload before anything is written. It is
then written durably (temporary file in the same directory, original mode and owner, fsync,
rename, directory fsync) and published. The CLI signals the running process (`SIGHUP` to the
pid in `server.pid_file`) and waits up to 15 s for it to report the change active.

Operation states: `prepared → persisted → active`, or `failed`. A retry with the same
`Idempotency-Key` (API) or `--idempotency-key` (CLI) returns the recorded operation instead of
applying the change twice; reusing a key for a different request is refused.

### Secrets

Read APIs, diffs and audit records never contain secret values: `crowdsec.api_key`,
`basic_auth.users` hashes, and values of keys such as `authorization`, `cookie`,
`x-api-key`, `password`, `secret`, `token` or ending in `-token` / `-secret` / `_api_key`.
Each appears as `"<redacted:N>"`; the rest of the document keeps its comments and layout.
Send a placeholder back unchanged to keep the stored value, or write the new value in its
place. A placeholder is only accepted where a secret belongs.

### Direct edits of the file

- `config_ownership: shared` (default): editing the file still works. The watcher loads it
  and records an `external` revision. An invalid edit is reported as `drift` and the running
  configuration stays. A change based on an older revision then gets a conflict.
- `config_ownership: exclusive`: a direct edit is not applied. It is reported as drift, the
  running configuration stays (certificate rotation keeps working), and management changes are
  refused with `file_changed` until the file is restored or imported with
  `conduit manage config apply`.

`shared` is best effort: an editor writing while a managed change holds the lock is detected
by the fingerprint check but cannot be prevented. Use `exclusive` when every change must go
through management.

### Pending restart

Changes to `server`, `listen`, `admin`, `access_log` and `cache.lock_timeout` are saved but
apply only after a restart or graceful upgrade. The operation and `GET /api/v1/config` list
them in `pending_restart`.

## Recovery

- **Crash during a change.** At start, conduit finishes what a crash interrupted: an
  operation whose candidate is the configuration it loaded becomes `active` (and gets its
  revision if the crash came before it was recorded); one that never reached the file becomes
  `failed`. Clients retrying with the same idempotency key learn the outcome.
- **Database unavailable** (missing directory, permissions, disk). The proxy keeps serving;
  management answers `503` and protected endpoints fail closed. Conduit retries opening the
  database with backoff, so fixing the cause needs no restart.
- **Database newer than the binary.** Refused (no silent downgrade); run the newer binary or
  restore a backup taken with the older one.
- **Graceful upgrade.** Old and new process share the database; sessions, tokens, revisions
  and idempotency keys carry over. Writers are serialized by an `flock` on `<database>.lock`.

### Backups

```sh
conduit manage -c CONFIG backup /var/backups/conduit-management-$(date +%F).db
```

The copy is consistent while conduit runs (SQLite `VACUUM INTO`) and created `0600`. It holds
configuration snapshots with their secrets: store it like the configuration file. To restore,
stop conduit, replace the database file (and remove its `-wal`/`-shm` files), and start.

## HTTP API

JSON over the admin listener under `/api/v1`. Errors are
`{"error": {"code", "message", "detail"?}}`. Browser sessions must send `X-CSRF-Token`
(returned at login) on every `POST`/`PATCH`/`DELETE`, and a present `Origin` must be the admin
listener. Request bodies are JSON (`Content-Type: application/json`), at most 16 KiB, or
1.5 MiB for configuration documents (the document itself at most 1 MiB).

| Method and path | Role | Body / notes |
|---|---|---|
| `GET /auth/session` | — | `{authenticated, role, name, …}` or `{authenticated: false, setup_required}` |
| `POST /auth/login` | — | `{username, password}` → session cookie, `{csrf_token, role, expires_at}`; `401`, `429` with `Retry-After`, `409 setup_required` |
| `POST /auth/logout` | session | ends the session |
| `POST /auth/password` | session | `{current_password, new_password}`; other sessions end |
| `GET /config` | viewer | latest/active revision, file fingerprint, `in_sync`, `drift`, `pending_restart`, redacted `document` |
| `POST /config/validate` | viewer | `{base_revision, document}` → diff, `secrets_changed`, warnings, `pending_restart` |
| `POST /config/apply` | admin | `{base_revision, document}` + `Idempotency-Key` → `{operation, replayed}` |
| `GET /revisions?before=&limit=` | viewer | newest first, at most 500 |
| `GET /revisions/{id}` | viewer | redacted document and diff from the previous revision |
| `POST /revisions/{id}/rollback` | admin | `{base_revision}` + `Idempotency-Key` |
| `GET /operations/{id}` | viewer | state, result revision, error, warnings, `pending_restart` |
| `GET /users`, `POST /users` | admin | `{username, role, password}` |
| `PATCH /users/{id}` | admin | any of `{role, disabled, password, revoke_sessions}` |
| `GET /tokens`, `POST /tokens` | admin | `{name, role, expires_in?}` → token shown once |
| `DELETE /tokens/{id}` | admin | revoke |
| `GET /audit?before=&limit=` | admin | newest first |

Status codes: `400` malformed, `401` no or bad credentials, `403` role, CSRF or origin, `404`,
`409` conflict / file changed / last admin / busy, `410` revision content expired, `413` too
large, `415` not JSON, `421` host not allowed, `422` invalid configuration or placeholder or
reused key, `429` throttled, `503` storage unavailable or too many logins.

Example with a token:

```sh
T=$(cat /etc/conduit/deploy.token)
curl -s -H "Authorization: Bearer $T" http://127.0.0.1:9180/api/v1/config | jq .revision
curl -s -H "Authorization: Bearer $T" -H 'Content-Type: application/json' \
     -H "Idempotency-Key: deploy-$(date +%s)" \
     --data "$(jq -n --rawfile d new.yaml '{base_revision: 12, document: $d}')" \
     http://127.0.0.1:9180/api/v1/config/apply
```

## Limits and scope

- Single node. Sharing or copying the SQLite file between hosts is not high availability.
- Whole-document changes; field-level editing that preserves comments arrives with the
  configuration UI (milestone 6).
- OIDC (Authentik, ZITADEL) and the Web UI are milestone 5.
- `/status` exposes the configuration path and site layout to viewers; restrict roles
  accordingly.
