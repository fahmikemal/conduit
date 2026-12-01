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

### Behind a reverse proxy

The usual production layout puts the admin listener on loopback or a private address and
lets the organisation's reverse proxy, load balancer or tunnel (nginx, HAProxy, Traefik,
Caddy, Cloudflare Tunnel) serve it to browsers over HTTPS. Two settings tell conduit about
it:

```yaml
admin:
  listen: "127.0.0.1:9180"
  tls: { cert: /etc/conduit/admin.crt, key: /etc/conduit/admin.key }   # recommended
  management:
    database: /var/lib/conduit/management.db
    console: true
    public_url: https://conduit-admin.example.com
    real_ip: { trusted: [127.0.0.1/32] }      # the proxy's address(es)
    password_login: loopback                   # with oidc: a break-glass way in only
```

`public_url` is the origin people open (a port only when it is not the scheme's default),
published at the root of the host: the console lives at `/console/` and the API at `/api/`.
For requests addressed to it (their `Host` names it):

- **Origin.** A state-changing request must come from a page on exactly that origin. A page
  on the same name over plain HTTP, on another port or anywhere else gets `403 cross_origin`.
  Without `public_url`, the browser's `https://` origin never matches a listener the proxy
  reaches over plain HTTP, so every sign-in is refused.
- **Host.** Its host is accepted besides IP addresses, `localhost` and `allowed_hosts`.
- **Cookies.** On an `https://` URL the session cookie is `__Host-conduit_session` with
  `Secure` (and the sign-in binding `__Secure-conduit_oidc`), as with TLS on the listener,
  even when the hop from the proxy is plain HTTP.
- **Single sign-on.** `oidc.redirect_url` defaults to `<public_url>/api/v1/auth/oidc/callback`;
  one given explicitly must be on the same origin, because the sign-in's binding cookie only
  goes back to the origin that set it.
- **Password sign-in.** With `password_login: loopback`, a request addressed to a public URL
  that is not this machine never counts as loopback, whatever address it seems to come
  from. Password sign-in stays possible only straight on the listener, through an SSH tunnel
  (`ssh -L 9180:127.0.0.1:9180 HOST`, then `http://127.0.0.1:9180/console/`); a session made
  there does not work through the proxy. The proxy may pass on any `Host` a client sends, so
  that is not the only check: a connection from a trusted proxy counts as loopback only when
  its header names a client (not a proxy) at a loopback address, or when it sends no header
  and `Host` names a loopback address, as the tunnel does. A header that cannot be read, or
  names only trusted addresses, never counts. `conduit check` refuses `loopback` with a
  public URL that is not loopback and no `real_ip.trusted`: a proxy on this host would make
  every browser behind it look local.

`real_ip` gives management the browser's address instead of the proxy's: the audit log
records it, sign-in throttling counts failures per browser rather than locking everyone
behind the proxy out together, and `password_login: loopback` checks it. It reads like the
proxy's own [`real_ip`](configuration.md#real_ip): the header (default `X-Forwarded-For`) is
believed only when the connection comes from a `trusted` address; walking from the right,
the first address that is not trusted is the client; repeated header lines are read as one
list, so a line the client sent itself in front of the proxy's is not believed. Entries are
read as bytes, as nginx does: bytes a client wrote that are not text do not hide the entries
the proxies appended after them. When the last entry is not an address, the client's address
is unknown and the proxy's is recorded. Trusting `0.0.0.0/0` or `::/0` is refused: any client
could then name its own address.

Direct access keeps working next to the proxy: on the listener's own address the Origin
must be the listener itself and the cookie follows the listener's scheme, as before.

The proxy must pass the `Host` the browser sent and add the client address to every request
it forwards (append to the header, as in the table below, rather than pass the client's on
unchanged); requests from a page on the public URL that arrive with another `Host` are refused
with `403 proxy_host_rewritten`, naming the fix. The hop to conduit should be encrypted too: give
the admin listener `tls` (a private CA or self-signed certificate is enough) and let the
proxy verify it.

| Proxy | Host | Client address |
|---|---|---|
| nginx | `proxy_set_header Host $host;` (nginx sends the upstream's name otherwise) | `proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;` |
| HAProxy | kept | `option forwardfor` |
| Traefik, Caddy | kept | `X-Forwarded-For` by default |
| Cloudflare Tunnel (`cloudflared` on the same host) | kept | `X-Forwarded-For` by default; trust `127.0.0.1/32` |

Management served through Cloudflare's proxy without a tunnel is reachable from Cloudflare's
addresses by every Cloudflare account, which can name any client address in the header. There,
set `admin.tls.client_ca` to the CA of your own Authenticated Origin Pulls certificate, so only
your zone's requests complete the handshake; `password_login: loopback` cannot be combined
with `trusted: [cloudflare]` ([behind Cloudflare](configuration.md#behind-cloudflare)).

nginx, for example:

```nginx
location / {
    proxy_pass https://127.0.0.1:9180;
    proxy_ssl_verify on;
    proxy_ssl_trusted_certificate /etc/nginx/conduit-admin-ca.pem;
    proxy_ssl_name conduit-admin.internal;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
}
```

Keep the admin listener off the internet itself: on loopback, or on a private address that
only the proxy can reach.

#### Only the proxy may connect (mutual TLS)

On a private address other machines can reach, let the listener accept no connection but the
proxy's: give it the CA that signs the proxy's client certificate, and the proxy's name.

```yaml
admin:
  listen: "10.0.0.5:9180"
  tls:
    cert: /etc/conduit/admin.crt
    key: /etc/conduit/admin.key
    client_ca: /etc/conduit/proxy-ca.pem
    client_names: [edge-proxy.internal]   # or a SPIFFE ID: spiffe://example.org/ns/edge/sa/proxy
```

A connection without a certificate from those CAs, valid, for client authentication and
naming one of `client_names`, fails in the TLS handshake: nothing it sends is read. Refusals
are logged (`admin: client certificate refused …`, `… none of admin.tls.client_names`).
Sessions resume only under the same CA file, so a new file means a full handshake. Prefer
short-lived proxy certificates (cert-manager, a SPIFFE issuer): there is no revocation list,
and a certificate stays usable until it expires or the CA file changes (restart or graceful
upgrade, like every `admin.tls` setting).

The proxy presents its certificate; nginx:

```nginx
proxy_ssl_certificate     /etc/nginx/edge-proxy.crt;
proxy_ssl_certificate_key /etc/nginx/edge-proxy.key;
```

Everything else that talks to the listener needs a certificate as well: Prometheus
(`tls_config: { cert_file, key_file }`) and an administrator's tunnel. `conduit manage` on
the host never goes through the listener and stays the way in when nothing else works.

#### HSTS

Responses a browser receives over HTTPS (TLS on the listener, or a `public_url` on
`https://`) carry `Strict-Transport-Security: max-age=31536000`, so the browser never tries
the console over plain HTTP again. `admin.hsts` sets another value
(`"max-age=63072000; includeSubDomains"`) or turns it off (`false`). Plain HTTP responses
never carry it.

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

#### Password sign-in

Once everyone signs in through the provider, password sign-in can be limited or turned off:

```yaml
admin:
  management:
    password_login: loopback   # true (default), loopback or false
```

- `loopback`: the password form works only from a loopback address. Everyone else sees just
  "Sign in with …"; an administrator who needs a way in while the provider is down opens a
  tunnel (`ssh -L 9180:127.0.0.1:9180 HOST`) and signs in at `http://127.0.0.1:9180/console/`.
  A reverse proxy on the same host would make every request come from loopback: set
  [`public_url` and `real_ip`](#behind-a-reverse-proxy) (`conduit check` requires
  `real_ip.trusted` then), and requests through it never count as loopback.
- `false`: single sign-on only; `conduit check` refuses it without `oidc`.
- The rule covers sessions too: turning it off ends the use of password sessions made before,
  and a session made through a tunnel does not work from elsewhere. Refused attempts are in
  the audit log (`auth.login`, `denied`).
- API tokens, single sign-on and `conduit manage` on the host keep working in every mode, and
  local accounts are kept for when it is turned on again. Like every `admin` setting it
  applies at start or graceful upgrade.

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
  restore a backup taken with the older one. The audit export's schema (3) rebuilds the
  audit table on first start, so take a backup before upgrading if you may need to go back.
- **Graceful upgrade.** Old and new process share the database; sessions, tokens, revisions
  and idempotency keys carry over. Writers are serialized by an `flock` on `<database>.lock`.

### Backups

```sh
conduit manage -c CONFIG backup /var/backups/conduit-management-$(date +%F).db
```

The copy is consistent while conduit runs (SQLite `VACUUM INTO`) and created `0600`. It holds
configuration snapshots with their secrets: store it like the configuration file. To restore,
stop conduit, replace the database file (and remove its `-wal`/`-shm` files), and start.

## Audit export

The audit log lives in the database and `audit_retention` deletes it in the end. To keep it
in a SIEM or a log pipeline as well, list destinations under `audit_export`; each gets every
record, in order:

```yaml
admin:
  management:
    database: /var/lib/conduit/management.db
    audit_export:
      - name: siem                       # 1-64 of a-z 0-9 - _; the delivery mark is kept under it
        syslog:
          address: siem.example.com:6514
          transport: tls                 # tls (default), tcp or udp
          ca: /etc/conduit/siem-ca.pem   # default: the system's CA certificates
          server_name: siem.example.com  # default: the address's host
          client_cert: /etc/conduit/siem-client.pem   # when the collector wants mutual TLS
          client_key: /etc/conduit/siem-client.key
          facility: authpriv             # default; or auth, daemon, user, local0-local7
          app_name: conduit              # default
      - name: archive
        file:
          path: /var/log/conduit/audit.jsonl
```

**Delivery.** The database is also the outbox. Each destination keeps the id of the last
record it delivered (in the database, so it survives restarts and upgrades), reads the next
records in id order, at most 500 at a time, and moves its mark only once they are written:
for a file, after `fsync`. A destination that is down or refuses the connection keeps its
records and is retried with backoff (1 s up to 60 s) on a thread of its own, so a slow or
unreachable collector never holds up management or the proxy. The guarantee is
*at least once*: a record can arrive twice (a crash between sending and recording the mark,
old and new process overlapping in a graceful upgrade), so receivers deduplicate on
`host` + `id`. Records are lost only when a destination stays down longer than
`audit_retention`: the ones retention deleted first are counted in
`conduit_audit_export_skipped_records_total` and logged.

Syslog over TCP and TLS has no acknowledgement (RFC 5425 and 6587 define none): a batch the
collector's kernel accepted is delivered as far as conduit can tell, and a collector that
crashes before it stores it loses it. Conduit checks that the connection is still open before
each batch, so a collector that restarted between batches costs nothing. Where every record
must be stored, use the `file` destination with a shipper that keeps its own position (Fluent
Bit `tail` with `db`, Vector `file`, Filebeat, the Splunk universal forwarder). UDP drops
records without notice whenever the network or the collector does; only use it on loopback.

**The record** is the same JSON object in a file line and a syslog message:

```json
{"schema":"conduit.audit.v1","id":42,"time":"2026-11-12T16:51:35Z","host":"edge-1",
 "service":"conduit","action":"auth.login","outcome":"failed",
 "actor":{"kind":"anonymous","id":null,"name":"alice"},"target":"user:alice",
 "client_ip":"203.0.113.9","detail":{"reason":"bad credentials"}}
```

`schema` changes only when a field changes meaning or goes away; new fields may be added. As
in the API, records never contain secrets.

**Syslog** messages follow RFC 5424: `<PRI>1 TIMESTAMP HOSTNAME APP-NAME PROCID MSGID - MSG`,
with the action as MSGID (`auth.login`, `config.apply`, …), no structured data and the JSON
record as MSG. Severity is `notice` for `ok` and `warning` for `denied` and `failed`. Over
TCP and TLS, messages are octet-counted (`LEN SP MSG`, RFC 6587 / RFC 5425), which rsyslog
(`imtcp`), syslog-ng (`syslog()` source), Fluent Bit and Vector (`syslog` sources) read
directly. TLS is 1.2 or newer and verifies the collector's certificate against `server_name`.
`tcp` and `udp` to an address that is not loopback are refused unless the destination sets
`allow_insecure: true`; the records then cross the network in clear text.

**Files** are JSON Lines, created `0600` and appended to. Rotation needs no signal: when
the path names a different file than the one open (logrotate's default `create` mode), the
next batch opens it; `deploy/conduit.logrotate` has a block for `audit.jsonl`. Do not use
`copytruncate`: records written between the copy and the truncation are lost. A line a
failed write left unfinished is closed before the next record, so readers never see two
records on one line.

**Monitoring.** `/metrics` has, per destination (`sink`, `kind` labels):
`conduit_audit_export_records_total`, `conduit_audit_export_errors_total`,
`conduit_audit_export_skipped_records_total`, `conduit_audit_export_pending_records` and
`conduit_audit_export_last_success_timestamp_seconds`. Alert on pending records that keep
growing, or a last success that is too old. Failures are logged once, again after five
minutes while they last (and when the error changes), and recovery once.

**Changes.** A new destination starts with the oldest record kept. Renaming one starts it
over (the mark is kept under the name). `audit_export` is in the `admin` section, so changes
apply after a restart or graceful upgrade.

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
restarts, CrowdSec failures) and traffic per site (requests, 5xx, p99 and backend health, busiest first);
sites, upstreams, certificates and ACME, security (CrowdSec, AppSec, refusals per plugin) and
the cache with purge; the configuration state and every revision with its redacted diff and a
version-checked rollback; forms for sites, upstream pools and certificate files, and a YAML
editor for the whole document (highlighting, changed lines marked, Ctrl+F to find and
replace, Ctrl+Enter to validate, Escape to leave it), both of which validate, show the exact
lines that change and apply. A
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

- **p99 latency** leaves out long-lived responses (WebSocket and other upgrades, Server-Sent
  Events): their duration is how long a client kept them open. When the 99th percentile is
  above the histogram's last bound (60 s) the console shows "> 60 s", not a measured value.
- **In flight** counts requests being handled; open WebSockets and event streams are shown
  apart ("plus 3 open streams").
- **Backends** of a pool without `health_check` show "Not checked" in grey: nothing looks at
  them, so they are not counted as healthy ("2 / 2 healthy · 53 not checked").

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
| `GET /auth/session` | — | `{authenticated, role, name, csrf_token, sso, …}` or `{authenticated: false, setup_required, sso: {label}?, password_login, version}` (`password_login`: whether this client may use the password form) (the version shows on the sign-in screen; `/metrics` states it too); the CSRF token is derived from the session, so a reloaded page gets it back |
| `GET /auth/oidc/start?return=` | — | redirect to the provider; `return` is a `/console/` path to come back to |
| `GET /auth/oidc/callback` | — | the provider's answer: session cookie and a redirect, or `/console/?sso_error=` (`expired`, `denied`, `no_role`, `assurance`, `provider`, `invalid`, `disabled`, `unavailable`) |
| `POST /auth/login` | — | `{username, password}` → session cookie, `{csrf_token, role, expires_at}`; `401`, `429` with `Retry-After`, `409 setup_required`, `403 password_login_disabled` where `password_login` does not allow this client, `403 cross_origin` from a page elsewhere, `403 proxy_host_rewritten` from a page on `public_url` that reached conduit with another `Host` |
| `POST /auth/logout` | session | ends the session; `{logout_url}` when the provider's session should end too |
| `POST /auth/password` | session | `{current_password, new_password}`; other sessions end; `409 sso_account` for SSO accounts |
| `GET /auth/sessions` | session | your live sessions: address, browser, start, expiry, `current` |
| `DELETE /auth/sessions/{id}` | session | end one of your other sessions (`409` for the one in use: log out) |
| `GET /status` | viewer | `/status` as JSON with host names, certificate and settings per site, pool and backend detail; `ETag`, `304` on `If-None-Match` |
| `GET /metrics/summary` | viewer | last hour per minute: requests, 5xx, p99 (`p99_over: true` when above the last bound), in flight, open streams (`streams_open`), refusals; refusals per plugin (empty unless `console: true`); `sites`: per site (`-` for no site matched), busiest first, the window's `requests`, `errors_5xx` and `p99_ms`, `per_min` (newest minute) and `trend` (per minute) |
| `GET /config` | viewer | latest/active revision, file fingerprint, `in_sync`, `drift`, `pending_restart`, redacted `document` |
| `POST /config/validate` | viewer | `{base_revision, document}` → diff, `secrets_changed`, warnings, `pending_restart` |
| `GET /config/schema` | viewer | the fields the forms edit: sections `site`, `upstream`, `certificate` with key, type, default, choices, help |
| `GET /config/value?path=` | viewer | the redacted value at a path of the latest revision |
| `GET /config/upstream?name=` | viewer | configuration target (`kind`, exact `path`, raw `value`, `site_id`, `removable`) and revision for a runtime pool name; resolves named, inline site, URL, and proxy-rule pools; YAML aliases require the document editor |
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
| `GET /security/decisions?ip=&origins=&limit=` | viewer | active CrowdSec decisions (banned IPs/ranges) from LAPI |
| `GET /security/threats` | viewer | `block_exploits` detections: counts by category and the most recent events |
| `GET /security/limits` | viewer | every `rate_limit` and `concurrency` with its settings and what it refused or logged; `recent`: the keys that went over one lately (header keys as a fingerprint); `blocked_now`: keys under a `block_for` penalty |
| `GET /security/bots` | viewer | each site's `bots` policy; `agents`: the known bots seen since start with requests, refused, logged and fake; `catalogue`: the bots of each kind |
| `POST /security/unban` | admin | `{ip}` → `{ok, deleted}`: unban an IP by removing its decisions |
| `POST /security/ban` | admin | `{value, duration?, reason?}` → `{ok}`: manual ban alert to CrowdSec |
| `GET /security/whitelist` | viewer | CrowdSec allowlist file path, writable status, and whitelisted IPs and CIDRs |
| `POST /security/whitelist` | admin | `{action: add|remove, kind: ip|cidr, value}` → updated whitelist status |
| `GET /audit?before=&limit=` | admin | newest first; filters `actor`, `action` (or its family: `config`), `outcome` (`ok`, `denied`, `failed`, `not_ok`), `since` (unix seconds), `q` (substring) |
| `GET /audit/actors` | admin | the actor names in the log |

Upstream forms resolve runtime names back to their owning configuration: named pools
live under `upstreams`, inline pools under their site, and rule pools under that
site's proxy rule. Literal dotted pool keys use JSON-quoted paths such as
`upstreams["api.v1"].retries`. URL shorthand is shown as one backend and stays a
scalar until edited. Inline pools are removed through their owning site or rule,
not through the standalone pool form. If the revision changes while editing a rule
pool or converting URL shorthand, reload the upstream before entering the changes
again; these edits are not automatically rebased onto another target.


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
- The forms cover sites (with their plugins, rules, file serving, mTLS, cache and client
  address; a new site forwards to backends of its own, given as scheme, host and port, with
  their balancing, health check, retries and TLS check in the same form), upstream pools (backends as rows, health check on or off) and certificate files;
  the global sections (server, listeners, defaults, crowdsec, cache size) are edited in the
  document editor or with `config edit`. A value the forms write replaces a block map or
  list in block style, and a long new value gets lines of its own, so a file written by hand
  keeps its shape.
- One OIDC provider per instance. Roles are read at sign-in; a role removed at the provider
  lasts until the session ends (`oidc.session_lifetime`), or ends at once when the account is
  disabled here. Back-channel logout is not supported.
- `/status` exposes the configuration path and site layout to viewers; restrict roles
  accordingly.
