# Web console (milestones 5 and 6): plan

Status: 5a, 5b, 5c, 6a and 6b implemented on 12 November 2026, built from the user's mockup
in [console-mockup](console-mockup/) (see [Implementation status](#implementation-status) for
the evidence and what is still open). It refines the
[roadmap](../roadmap.md) for the Web UI console on top of the implemented
[management foundation](management-foundation.md) (milestone 4) and its
[HTTP API](../management.md#http-api). Product decisions already agreed in the roadmap
(headless default, Hallmark, SQLite, OIDC with Authentik and ZITADEL, no silent overwrites,
enterprise release gates) are not repeated; this document makes them concrete.

## What the console is

An operator console served by conduit's admin listener: see what the proxy is doing, find
what is wrong, and change configuration safely. It is a working tool, not a marketing page.

- **Optional and off by default.** Enabled explicitly; a binary built without the console
  feature carries no assets.
- **Bundled.** Compiled browser assets inside the binary; no Node.js at runtime, no CDN, no
  separate deployment, no external requests from the browser.
- **Backend-owned.** Every value and default comes from the API; the console stores no
  configuration of its own and every permission is enforced by the backend.
- **Off the data path.** It runs on the admin listener and management threads only. Proxy
  workers never wait for it.

## Starting point: what milestone 4 already provides

| Need | Available now |
|---|---|
| Login, logout, sessions, CSRF, roles | `/api/v1/auth/*`, admin/viewer roles |
| Process, sites, pools, backends, certificates, ACME, CrowdSec, cache | `GET /status` (viewer) |
| Configuration state, drift, pending restart, redacted document | `GET /api/v1/config` |
| Validate, apply, rollback with conflict rejection and idempotency | `/api/v1/config/*`, `/api/v1/revisions/*` |
| Revision history and diffs, operations | `/api/v1/revisions`, `/api/v1/operations/{id}` |
| Users, tokens, audit log | `/api/v1/users`, `/api/v1/tokens`, `/api/v1/audit` |

### Backend work the console still needs

| Item | Milestone | Why |
|---|---|---|
| Asset embedding and serving (`admin.management.console`) with strict CSP and immutable caching | 5a | Ship the UI inside the binary |
| `GET /api/v1/status`: `/status` as a versioned API with ETag | 5a | One API surface for the console; cheap polling |
| Bounded metrics summary (ring buffer, e.g. 1-minute points for 60 minutes: requests, errors, p50/p99, per site and pool) | 5b | Charts without Prometheus; bounded memory |
| Audit and revision filters (actor, action, outcome, time range) | 5b | Investigations without paging through everything |
| Session list and revoke for one's own sessions | 5b | Account screen |
| OIDC relying party (discovery, PKCE, state, nonce, JWKS rotation, claim-to-role mapping, issuer+subject binding) | 5c | SSO with Authentik, ZITADEL and other compliant providers |
| Configuration schema and capability endpoint (types, defaults, enums, restart-only, secret, editable) | 6b | Forms derived from the backend contract |
| Field-level patch that preserves comments and layout (YAML CST edits) with unknown-field preservation | 6b | Structured editing without losing operator formatting |
| Bounded, authorized log tail (access and error log) | later | Roadmap: a log path is not a log API |

## Information architecture

Ten destinations, so the shell is a sidebar (Hallmark app rule: earned above about seven),
collapsing to an icon rail below 1100px and to an app bar with a menu below 720px. A top bar carries the instance name, the configuration
state (in sync, drift, pending restart) and the account menu. Destinations a role cannot use
are hidden **and** refused by the backend.

| Destination | Role | Content |
|---|---|---|
| Overview | viewer | Traffic per site (below), configuration state, alerts that need action (unhealthy backends, certificates under 14 days, failed reload, drift) |
| Sites | viewer | Table: id, hosts, target (upstream or files), plugins, cache, mTLS; detail panel per site |
| Upstreams | viewer | Pools and backends: health, ejection, in flight, configured HTTP policy next to the protocol actually negotiated |
| Certificates | viewer | Name, hosts, expiry, ACME state, renew time, last error |
| Security | viewer | CrowdSec decisions and pull state, AppSec, block counters (only when configured) |
| Cache | viewer, purge: admin | Size, objects, evictions, per-site purge with confirmation |
| Configuration | viewer, change: admin | State, revisions with diffs, rollback; the editor (milestone 6) |
| Audit | admin | Filterable activity log |
| Access | admin | Users and API tokens |
| Account | any | Password, own sessions, sign out |

**Signature** (Hallmark: the one object the tool is known by): **traffic per site**, a live
table of every site's last hour (requests with a trend, the newest minute, 5xx, p99) and the
health of its backends, busiest first, on the Overview. It is the routing the operator configured, drawn from `/status`; nothing on it is
decorative.

## Core workflows

Each is an end-to-end test against the real binary before its milestone completes.

1. **Sign in, work, sign out.** Local login (and OIDC from 5c); setup-required state shows
   the CLI command for the first administrator; throttling shows the wait time; an expired
   session asks to sign in again and keeps non-secret drafts.
2. **Find a failing backend.** Overview alert → pool → backend health, ejection and recent
   errors.
3. **Act on an expiring certificate.** Overview alert → certificate → ACME state and error.
4. **Purge a site's cache.** Admin only, with confirmation; result and audit entry shown.
5. **Review and roll back.** Revision list → diff → rollback, version-checked; a conflict
   shows the newer revision and its diff and never applies blindly.
6. **Change configuration (6a).** Edit the redacted document → validate → diff (including
   secret-changed and restart-only notices) → apply with an idempotency key → the actual
   resulting state. Network loss mid-apply retries with the same key and shows the outcome.
7. **Structured change (6b).** Edit a site, upstream or plugin in a form generated from the
   schema; secrets are write-only fields; unknown fields and comments survive.
8. **Manage access.** Create a user or token (token shown once, copy, never again), change
   roles, disable, revoke.

## Design (Hallmark)

The console is a Hallmark **app screen**: the marketing rules (hero, fold, sections, word
budget, photographs) do not apply; the Floor and the app rules do.

- **Lock the system first.** Before the first screen, write `design.md` at the repository
  root from the [brand reference](../../assets/brand/README.md) (Hallmark pre-flight signal 1,
  "lock the system"): Ember palette, Lanes mark, Geist for interface, Geist Mono for config,
  CLI and logs. Every later screen inherits it; no theme is re-dealt per screen. The current
  lock is [console-mockup/design.md](console-mockup/design.md), written with the mockup;
  move or copy it to the repository root when the frontend is rebuilt.
- **Tokens only.** Every colour and font through `:root` tokens; light (Paper ground, Ink
  text) and dark (Graphite ground `#111110`, near-white text) themes, following the system
  preference with a manual switch.
- **Restrained colour.** Ember marks the primary action, the current selection and state, and
  nothing else; Ember Deep for accent text on light grounds. Health and severity colours are
  tokens that meet contrast, and every state is also written in words (no colour-only or
  decorative status dots).
- **Type.** Geist 400/600 and Geist Mono 400, bundled (subset woff2), fixed scale at a ratio
  of 1.125 to 1.2, body at least 16px, tabular numerals for figures; labels and table heads in
  sentence case, never tracked capitals.
- **Density.** Controls 32 to 40px with 44px hit targets, tables before cards, one container
  recipe, no card inside a card.
- **Four states per data region:** loading (skeleton shaped like the content), empty (what
  belongs here and the one action that fills it), error (what broke, what to do) and full.
  Stale data is labelled with its age when polling fails.
- **State in the URL:** filters, tabs, selection and pagination are linkable.
- **Destructive actions** (purge, rollback, revoke, disable) are confirmed with the object's
  name, or undone; never a bare "Are you sure?".
- **Motion is state:** micro and short durations, `transform` and `opacity` only, a
  `prefers-reduced-motion` fallback, nothing orchestrated.
- **Figures are the product's own:** no invented numbers, trends or sample data in the
  shipped console.
- **Hallmark process per screen:** the Picks block names the screen and its states;
  `sloplint --scope app --render` must report 0 FAIL with every Reflex fixed or waived on the
  record; a Hallmark finish review in fresh context before the screen ships; the stamp in the
  stylesheet.

## Stack and build

| Part | Choice | Notes |
|---|---|---|
| UI | Svelte 5 + TypeScript, Vite | Compiles to small static assets |
| Components | Built in the project, from `design.md` tokens | No UI kit: budget and consistency |
| Routing | Small history router with URL state | No framework router dependency |
| Charts | Hand-written SVG (trend lines, bars) | Through the dataviz rules; no chart library in the primary bundle |
| YAML editor (6a) | CodeMirror 6, lazy-loaded on the editor route only | Outside the primary budget, with its own |
| Diff view | Rendered from the API's unified diff | No diff library in the browser |
| Tests | Vitest (units), Playwright (E2E, visual, axe-core) | Against the real binary |

Build integration (decision 2 below): `console/` holds the frontend; `scripts/build-console.sh`
produces hashed, precompressed (gzip and brotli) assets; a cargo feature `console` (requires
`management`) embeds them. Without the feature, or with the console disabled, the admin
listener serves no assets.

Serving: `index.html` with `Cache-Control: no-store`, hashed assets `immutable`; CSP
`default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; font-src
'self'; connect-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'`
(no inline script or style); `Host` and `Origin` rules of the management API apply. The
configuration editor (CodeMirror 6, its own chunk, loaded by the editor route only) styles
itself through style-mod, which would write a `<style>` element the CSP refuses; the build
(`console/vite.config.ts`) makes it use a constructed style sheet instead, which CSP does not
govern (Chrome 73, Firefox 101, Safari 16.4 and later), and stops if style-mod changes.

## Quality gates

These refine the roadmap's [release gates](../roadmap.md#ui-product-quality-release-gates);
each is checked in CI or recorded as evidence before a milestone completes.

| Area | Gate |
|---|---|
| Size | Primary JS + CSS at most 200 KiB gzip (build fails above); fonts at most 120 KiB; each lazy screen at most 150 KiB gzip; binary growth recorded |
| Speed | Console ready under 1 s on loopback on the reference laptop; interactions under 100 ms; no layout shift on data refresh |
| Polling | Overview at 5 s, other screens 15 s or on demand; paused when the tab is hidden; backoff on errors; ETag/304 when unchanged; management CPU and proxy throughput measured with the console idle and polling (the deferred benchmark) |
| Accessibility | WCAG 2.2 AA: axe-core with zero violations on every screen and state; manual keyboard and screen-reader pass (Orca, NVDA, VoiceOver) on the core workflows; 200% zoom and 320px reflow |
| Browsers | Latest two Chrome and Edge, Firefox latest and ESR, Safari latest two |
| Workflows | The eight core workflows as Playwright E2E against the real binary, including slow and lost network, timeouts, out-of-order responses, expired sessions and draft preservation |
| Visual | Visual regression of every screen in light and dark, each data state |
| Design | Hallmark: `sloplint --scope app --render` 0 FAIL, Reflex waivers recorded, finish review per screen |
| Security | OWASP ASVS 5.0 mapping (session, access control, web frontend, configuration) with results; CSP without `unsafe-inline`; no secret, token or password in the bundle, `localStorage` or URLs; `npm audit` and `cargo deny` clean or dispositioned; SBOM for the frontend |
| Integrity | No screen shows success before the backend acknowledges the actual state; no draft or change lost; no silent overwrite (existing E2E plus UI ones) |

## Delivery

| Phase | Scope | Exit |
|---|---|---|
| **5a. Foundations** | `design.md` locked; asset pipeline, embedding and serving; shell; sign-in, setup-required, expiry; Overview with the route map; budgets and sloplint in CI | Workflow 1 E2E; size, CSP and accessibility gates on these screens |
| **5b. Monitoring** | Sites, Upstreams, Certificates, Security, Cache, Audit, Access, Account; metrics summary and filters in the backend | Workflows 2–4 and 8; all screens in four states, both themes |
| **5c. OIDC** | Generic OIDC relying party, Authentik and ZITADEL integration tests, role mapping, logout and revocation timing | Provider tests with real containers; failure cases (state, nonce, issuer, audience, signature, key rotation, outage) |
| **6a. Revisions and raw editing** | Configuration screen: state, history, diff, rollback; YAML editor with validate → diff → apply and conflict resolution | Workflows 5–6 with conflict, retry and failure E2E |
| **6b. Structured editing** | Schema endpoint, comment-preserving patches, forms for sites, upstreams, TLS and plugins, write-only secrets | Workflow 7; UI/API/CLI parity; unknown-field and secret preservation |

Each phase ends with the full application suite, the console E2E, the gates above, the
deferred stability and performance runs, and a closure review, as milestone 4 did.

## Implementation status

Decisions taken: English strings; built assets not committed (cargo feature `console`, off by
default); local accounts first, OIDC in 5c; `admin.management.console: true`.

The console is built from the design in [console-mockup/](console-mockup/design.md)
(2026-11-11). `console/src/styles/console.css` is the mockup's stylesheet with its class names
kept, so the shipped screens can be compared with the mockup files; meters are SVG instead of
inline widths (the CSP allows no inline style).

### Frontend (`console/`)

- Svelte 5 + TypeScript + Vite, no UI kit, no runtime dependency besides Svelte. Geist and
  Geist Mono bundled as Latin-subset woff2. Primary JS + CSS 54 KiB gzip, fonts 48 KiB.
- Every screen of the mockup: sign in (wrong password, throttled with countdown, setup
  required, storage unavailable, session ended), Overview (traffic figures with hourly
  sparklines, needs-attention list, route map), Sites, Upstreams, Certificates (files and
  ACME, renewal failures), Security (CrowdSec, AppSec, refusals per plugin), Cache (purge),
  Configuration (state, revisions, diff labelled by YAML key path, full document, rollback),
  Editor (edit → validate → review → apply, change marks, conflict with "base on N", invalid
  configuration with "go to line"), Audit (server-side filters in the URL), Access (users,
  tokens shown once), Account (password, own sessions).
- Loading, empty, error and stale states for every data region; destructive actions confirmed
  in place with the object's name; results shown only after the backend confirms them, with
  the revision and operation; one idempotency key per apply or rollback attempt, reused on a
  retry after a lost answer.
- Live data polls every 5 s (status, with ETag) or 10 s (configuration, summary) and stops
  while the tab is hidden; a 401 at any time returns to sign-in with "Session ended".
- Theme follows the system until the operator chooses; applied before first paint by an
  external script.

### Backend added for the console

- `GET /api/v1/status`: hostname; per site the certificate, HTTPS/HSTS, body limit, timeouts
  and cache settings; per pool the hash key, health check and passive ejection; per backend
  the time until an ejected backend returns, TLS, requests and failures; certificate issuer
  and notBefore; cache lock timeout; CrowdSec pull interval and AppSec settings.
- `GET /api/v1/metrics/summary`: the last hour per minute (requests, 5xx, p99, in flight,
  refusals) and refusals per plugin, sampled every 10 s from the existing Prometheus counters
  into a fixed ring of about 70 KiB (`src/summary.rs`). Nothing changes on the request path.
- `GET /api/v1/auth/sessions` and `DELETE /api/v1/auth/sessions/{id}`: the caller's own live
  sessions (address, browser, start, expiry) and ending one of the others.
- `GET /api/v1/users` adds live session counts and the last sign-in.
- `GET /api/v1/audit` filters: `actor`, `action` (an action or its family), `outcome`
  (`ok`, `denied`, `failed`, `not_ok`), `since`, `q` (substring, `%` and `_` literal);
  `GET /api/v1/audit/actors` for the filter's choices.

### Verification

- `bun test` (console logic: diff parsing and YAML key paths, change marks, formatting,
  attention list), `svelte-check --fail-on-warnings`, the size budget: all in
  `scripts/build-console.sh`.
- `console/e2e/flows.mjs` against `scripts/console-demo.sh`: wrong password, sign in, edit →
  validate → apply, invalid configuration and go to line, rollback with confirmation, cache
  purge, add user, create and revoke a token, end another session, session ended elsewhere
  while the console is open, viewer without admin screens, sign out. All pass.
- `console/e2e/capture.mjs`: every screen at 1440, 1024 and 375 px in light and dark (72
  views): no console error, no CSP violation, no horizontal overflow, axe-core WCAG 2.2 A/AA
  with no violation.
- Rust: unit tests for the summary, audit filters and session queries; integration tests for
  every new endpoint (`tests/management.rs`); clippy clean with and without the features.

### 6a completed, 5c and 6b (2026-11-12)

- **Editor (6a).** "Base on N" fetches the newest revision and merges it into the draft
  (three-way, by line); lines both sides changed get git-style conflict markers, a "go to
  line" action, and validation is refused while a marker remains. An apply or rollback whose
  answer is lost keeps its idempotency key and base, so "Apply again" returns the recorded
  operation instead of applying twice. A draft survives an expired session for the same
  account only and is cleared on sign-out. The editor stays a text area with change marks,
  not CodeMirror.
- **OIDC (5c).** `src/management/oidc.rs`, a relying party on OpenSSL and conduit's own HTTP
  client rather than the `openidconnect` crate (which would bring the `rsa` crate, with its open
  timing advisory, and a second crypto stack): discovery, PKCE S256, state, nonce and a
  browser-binding cookie, JWKS cache with re-fetch on an unknown key, RS/PS/ES/EdDSA, claim
  checks with 60 s skew, `at_hash`, role mapping from a claim, issuer+subject binding (schema
  migration 2), `require_acr`/`require_amr`, a shorter SSO session, RP-initiated logout. The
  console adds "Sign in with …", the reasons a sign-in was refused, SSO tags in Access and no
  password form for SSO accounts.
- **Structured editing (6b).** `src/management/patch.rs` edits the YAML text by path
  (`sites[id=app].hsts`) from the parser's spans, so comments, layout, unknown keys and
  redaction placeholders stay; `src/management/schema.rs` describes the editable fields and a
  test reads every one through the configuration parser. API: `GET /config/schema`,
  `GET /config/value`, `POST /config/patch`; CLI: `conduit manage config edit`. Forms for sites,
  upstream pools and certificate files list what they do not cover and link to the document
  editor; after a conflict they re-apply their fields to the newest revision. Plugin forms and
  write-only secret fields are not built: plugins and secrets stay in the document editor,
  where placeholders already protect secrets.

### Verification (2026-11-12)

- Rust: 170 unit, 30 end-to-end and 26 management integration tests pass (the SSO tests use a
  mock provider for tampered tokens, key rotation, outage and assurance); clippy clean with
  the `console` feature, the defaults and no features; rustfmt clean.
- Console: `bun test` 32 tests (merge, forms), `svelte-check` with no warnings.
- `scripts/console-check.sh` on a fresh demo: the 20 browser flows in Chrome and Firefox
  (merge, conflict markers, lost apply and lost rollback, draft across expiry and accounts,
  external file edit, three form flows, and the earlier ones); every screen at three widths in
  light and dark (78 views) in both browsers with no console error, CSP violation, overflow or
  axe-core WCAG 2.2 A/AA violation; 88 visual baselines (every screen in both themes and two
  widths, plus loading, empty and error) compared pixel by pixel on a frozen clock.
- `scripts/console-sso-check.sh`: ZITADEL v4.20.2 and Authentik 2026.8.5 in podman, from
  scratch, in Chrome and Firefox: sign-in offered, an administrator at the provider signs in
  as admin, no password form for the account, the audit record with issuer and subject,
  sign-out ending the provider's session, a person without a role refused (viewer mapping is
  covered by the integration tests).

Still open: Safari/WebKit (Playwright's WebKit does not run on this Fedora host and WebKitGTK
needs its sandbox turned off, which was not done); a manual screen-reader pass;
`.github/workflows/console.yml` has not yet run in CI; visual baselines are per platform and
kept out of the repository; benchmarks and the 24-hour soak with management on are deferred.

### Since 12 November

What changed after the record above (the console is the `console/` tree; each item has its
tests in `console/tests/` and its steps in `console/e2e/`):

- **Editor.** CodeMirror 6 with YAML highlighting replaced the text area; change marks,
  merge and conflict markers stay as described.
- **Forms.** Plugin forms (`console/src/components/fields/PluginsEditor.svelte`) for every
  plugin, presets for common rate limits, match conditions, `real_ip`, mTLS, files and
  backends; an upstream is edited where its configuration lives (a named pool or a site's
  inline one). Adding a site asks what Nginx Proxy Manager asks (host names, then the
  backend's scheme, host and port, `console/src/components/fields/ForwardRows.svelte`), with
  balancing, health check, retries and protocol folded in the same field; group headings are
  whole clickable rows with a count of the fields set; the HTTPS group has the ACME
  validation choice (`acme_challenge`).
- **Overview.** Traffic tiles with a trend line per figure; health of many backends as one
  proportional bar; traffic per site (`SiteTraffic.svelte`, replacing the route map): each
  site's last hour, busiest first, and the requests no site matched as one line under it.
- **Security** is four tabs. *Access*: active CrowdSec decisions, ban and unban (sent to the
  Local API as an alert), the allowlist file. *Threats*: `block_exploits` detections by
  category and the latest events, as a table or as cards. *Rate limiting*: every
  `rate_limit` and `concurrency` with its mode and refusals, the clients over a limit lately
  and those serving a `block_for` penalty, ban from there. *Bots*: each site's `bots` policy,
  the known bots seen with requests, refused, logged and fake search engines, and what each
  kind covers. Endpoints: `GET /security/decisions`, `/threats`, `/limits`, `/bots`,
  `/whitelist`; `POST /security/ban`, `/unban`, `/whitelist` ([management.md](../management.md)).
- **Long lists** page (25 rows by default, the choice remembered in the browser) and search
  through the URL, so a filtered view can be linked.
- A tab reads its data once when shown and then on a timer only while the page is visible;
  an e2e step counts the requests to catch a read loop.

Verification on 27 November: `bun test` 69, `svelte-check` with no warnings, the browser
flows of `console/e2e/flows.mjs` and the screen captures (axe-core, CSP, overflow) pass;
Rust 231 unit, 45 end-to-end and 32 management tests. Visual baselines were not refreshed
for the new screens. `.github/workflows/console.yml` ran in CI for the first time and passed
(flows and screens in Chrome and Firefox, the visual set written as the CI baselines), once its
audit fixture was keyed by the page size the screen now asks for.

Verification on 1 December: `bun test` 75, `svelte-check` with no warnings, and
`scripts/console-check.sh` passes in full (flows and screens in Chromium and Firefox, the 88
visual baselines refreshed after the Overview, form and Security changes and compared);
Rust 247 unit, 47 end-to-end and 32 management tests.

## Decisions to make before 5a

1. **Console language:** English only, or English and Indonesian from the start (strings
   externalized either way).
2. **Assets in the repository:** build them in CI and the release script only (Node needed to
   build a console-enabled binary), or commit the built `dist/` so `cargo build` works without
   Node.
3. **Order in milestone 5:** the plan above builds the console on local accounts first (5a–5b)
   and adds OIDC in 5c; the roadmap listed OIDC first. Swapping is possible without design
   changes.
4. **Enable switch:** `admin.management.console: true` (proposed) or a separate
   `admin.console` section.
