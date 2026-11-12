# Management guide

Status: implemented (milestones 4 to 6 of the [roadmap](roadmap.md)); design in
[management-foundation.md](design/management-foundation.md) and
[web-console.md](design/web-console.md). This guide covers turning management on, accounts
and tokens, single sign-on, configuration changes, recovery, the web console and the HTTP
API.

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

### Single sign-on (OIDC)

Accounts can also come from an OpenID Connect provider (Authentik, ZITADEL, Keycloak, Entra
ID or any other compliant one). The console then offers "Sign in with …" next to the password
form; local accounts keep working, so keep one administrator as a way in when the provider is
down.

```yaml
admin:
  management:
    database: /var/lib/conduit/management.db
    console: true
    oidc:
      issuer: https://auth.example.com/application/o/conduit/
      client_id: conduit
      client_secret: "…"
      redirect_url: https://conduit-admin.example.com/api/v1/auth/oidc/callback
      roles:
        claim: groups
        admin: [conduit-admins]
        viewer: [conduit-viewers]
      label: Authentik
      provider_logout: true
```

Register `redirect_url` exactly at the provider (a confidential web application, authorization
code flow). The keys are in the [configuration reference](configuration.md#admin).

- **Roles come from a claim on every sign-in.** `roles.claim` names it (a dotted path reaches
  into nested claims, e.g. `realm_access.roles`); strings, lists and objects (their keys) are
  understood. Admin wins when both lists match; no match refuses the sign-in and ends the
  account's sessions. For Authentik use `groups`; for ZITADEL
  `urn:zitadel:iam:org:project:roles` with "assert roles on authentication" on the project.
  Set `userinfo: true` when the provider puts the claim only in the userinfo answer.
- **Accounts are bound to issuer and subject**, not to a name: a person renamed at the provider
  keeps their account, and a local account with the same name is never taken over (the SSO
  account gets `name-2`). SSO accounts have no password; their role and password cannot be
  changed in conduit, only disabled, which refuses the next sign-in.
- **What is checked:** authorization code with PKCE (S256), `state` and `nonce`, a browser
  binding cookie, the ID token's signature against the provider's keys (RS, PS, ES and EdDSA;
  keys are re-read when an unknown key id appears, at most every 30 s), `iss`, `aud`, `azp`,
  `exp`, `iat`, `nbf` with 60 s of clock skew, and `at_hash`. `require_acr` and `require_amr`
  demand a level of assurance (for example `amr: [mfa]`) instead of trusting every login.
- **Sessions** from the provider last `oidc.session_lifetime` (default 8h): the longest a role
  removed at the provider keeps working here. With `provider_logout: true`, signing out also
  ends the provider's session.
- **Provider outage:** discovery is cached for an hour and a stale copy is used for up to a
  day; while the provider cannot be reached the sign-in page says so and password sign-in
  still works. Refused sign-ins are in the audit log (`auth.login`, with the reason); the
  browser only sees a short message.

`scripts/oidc-providers.py up zitadel|authentik DIR` starts a real provider in podman with
two people and the matching `oidc.yaml`; `scripts/console-sso-check.sh` runs the browser test
against both.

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

### Field-level edits

Single settings can change without sending the whole document; everything else in the file,
comments and unknown keys included, stays exactly as written:

```sh
conduit manage -c CONFIG config edit --set 'sites[id=app].hsts=max-age=63072000' \
                                     --remove 'upstreams.web.sni' --dry-run
conduit manage -c CONFIG config edit --append 'sites[id=app].hosts=www.example.com'
conduit manage -c CONFIG config edit --set 'upstreams.api={"backends":["http://10.0.0.7:3000"]}'
```

A path is keys separated by dots, with a list item chosen by a field (`sites[id=app]`,
`tls.certs[name=wild]`) or by position (`hosts[0]`). Values are JSON when they parse as JSON
(`2`, `true`, `["a","b"]`) and text otherwise; a new value is written in YAML flow style on
the line of its key. The edit names the revision it is based on (`--base-revision`, the
latest when omitted); a field edit can simply be repeated on a newer revision, which is what
the console's forms do after a conflict. The result goes through the same validation, review
and apply as any change.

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

## Web console

A browser console on the same listener, built into the binary (no CDN, no separate service):

```yaml
admin:
  management:
    database: /var/lib/conduit/management.db
    console: true
```

Open `http://127.0.0.1:9180/` (it redirects to `/console/`) and sign in with a management
account. The console shows traffic for the last hour, what needs attention (down or ejected
backends, expiring certificates and failing renewals, failed reloads, drift, pending
restarts, CrowdSec failures) and the route map (host names → sites → upstreams → backends);
sites, upstreams, certificates and ACME, security (CrowdSec, AppSec, refusals per plugin) and
the cache with purge; the configuration state and every revision with its redacted diff and a
version-checked rollback; forms for sites, upstream pools and certificate files, and an editor
for the whole document, both of which validate, show the exact lines that change and apply. A
draft in the editor survives an expired session (for the same account only); when another
change lands first, the editor merges it into the draft and marks lines both changed as a
conflict instead of applying either silently; an apply whose answer was lost is retried with
the same key and never happens twice. For
admins the audit log, accounts and API tokens; and your own password and sessions. Live data
refreshes every 5 to 10 seconds while the tab is visible. Light and dark follow the system
until you choose with the theme button.

The traffic figures come from a summary conduit keeps in memory while the console is on: the
process's own counters sampled every 10 seconds, one hour, about 70 KiB. It starts empty with
the process; Prometheus remains the place for history.

Every console response carries a strict Content-Security-Policy (`default-src 'none'`, only its
own scripts, styles and fonts, `connect-src 'self'`, no inline code), `frame-ancestors 'none'`
and the management API's `Host` rule. Hashed assets are cached as immutable and served gzipped.

Building a console-enabled binary needs Bun or Node at build time only:

```sh
scripts/build-console.sh                  # console/dist: type check, tests, size budget
cargo build --release --features console
```

To try it locally with realistic state (sites, a down backend, an expiring certificate,
traffic): `scripts/console-demo.sh`, which prints the address and two accounts. The browser
tests run against that demo: `cd console && CHROME_PATH=/path/to/chrome bun run e2e`;
`scripts/console-check.sh` runs every browser check (flows, every screen with axe-core, the
visual comparison, and Firefox when installed) against a fresh demo.

The release script (`scripts/build-release.sh`) does not include the console yet. A binary
without the feature rejects `console: true`.

## HTTP API

JSON over the admin listener under `/api/v1`. Errors are
`{"error": {"code", "message", "detail"?}}`. Browser sessions must send `X-CSRF-Token`
(returned at login) on every `POST`/`PATCH`/`DELETE`, and a present `Origin` must be the admin
listener. Request bodies are JSON (`Content-Type: application/json`), at most 16 KiB, or
1.5 MiB for configuration documents (the document itself at most 1 MiB).

| Method and path | Role | Body / notes |
|---|---|---|
| `GET /auth/session` | — | `{authenticated, role, name, csrf_token, sso, …}` or `{authenticated: false, setup_required, sso: {label}?}`; the CSRF token is derived from the session, so a reloaded page gets it back |
| `GET /auth/oidc/start?return=` | — | redirect to the provider; `return` is a `/console/` path to come back to |
| `GET /auth/oidc/callback` | — | the provider's answer: session cookie and a redirect, or `/console/?sso_error=` (`expired`, `denied`, `no_role`, `assurance`, `provider`, `invalid`, `disabled`, `unavailable`) |
| `POST /auth/login` | — | `{username, password}` → session cookie, `{csrf_token, role, expires_at}`; `401`, `429` with `Retry-After`, `409 setup_required` |
| `POST /auth/logout` | session | ends the session; `{logout_url}` when the provider's session should end too |
| `POST /auth/password` | session | `{current_password, new_password}`; other sessions end; `409 sso_account` for SSO accounts |
| `GET /auth/sessions` | session | your live sessions: address, browser, start, expiry, `current` |
| `DELETE /auth/sessions/{id}` | session | end one of your other sessions (`409` for the one in use: log out) |
| `GET /status` | viewer | `/status` as JSON with host names, certificate and settings per site, pool and backend detail; `ETag`, `304` on `If-None-Match` |
| `GET /metrics/summary` | viewer | last hour per minute: requests, 5xx, p99, in flight, refusals; refusals per plugin (empty unless `console: true`) |
| `GET /config` | viewer | latest/active revision, file fingerprint, `in_sync`, `drift`, `pending_restart`, redacted `document` |
| `POST /config/validate` | viewer | `{base_revision, document}` → diff, `secrets_changed`, warnings, `pending_restart` |
| `GET /config/schema` | viewer | the fields the forms edit: sections `site`, `upstream`, `certificate` with key, type, default, choices, help |
| `GET /config/value?path=` | viewer | the redacted value at a path of the latest revision |
| `POST /config/patch` | viewer | `{base_revision, ops: [{op: set\|remove\|append, path, value?}]}` → `{base_revision, document, validation}`: the edited document, validated, to review and apply; `422 bad_edit` when a path or value does not fit the document |
| `POST /config/apply` | admin | `{base_revision, document}` + `Idempotency-Key` → `{operation, replayed}` |
| `GET /revisions?before=&limit=` | viewer | newest first, at most 500 |
| `GET /revisions/{id}` | viewer | redacted document and diff from the previous revision |
| `POST /revisions/{id}/rollback` | admin | `{base_revision}` + `Idempotency-Key` |
| `GET /operations/{id}` | viewer | state, result revision, error, warnings, `pending_restart` |
| `GET /users`, `POST /users` | admin | `{username, role, password}` |
| `PATCH /users/{id}` | admin | any of `{role, disabled, password, revoke_sessions}`; role or password of an SSO account: `409` |
| `GET /tokens`, `POST /tokens` | admin | `{name, role, expires_in?}` → token shown once |
| `DELETE /tokens/{id}` | admin | revoke |
| `GET /audit?before=&limit=` | admin | newest first; filters `actor`, `action` (or its family: `config`), `outcome` (`ok`, `denied`, `failed`, `not_ok`), `since` (unix seconds), `q` (substring) |
| `GET /audit/actors` | admin | the actor names in the log |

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
- The forms cover sites, upstream pools and certificate files; plugins, file serving, mTLS
  and the global sections are edited in the document editor or with `config edit`.
- One OIDC provider per instance. Roles are read at sign-in; a role removed at the provider
  lasts until the session ends (`oidc.session_lifetime`), or ends at once when the account is
  disabled here. Back-channel logout is not supported.
- `/status` exposes the configuration path and site layout to viewers; restrict roles
  accordingly.
