# conduit console: design lock

Status: mockup, 11 November 2026. This folder is the design the console frontend is rebuilt
from (see the [web console plan](../web-console.md)). Open `overview.html` in a browser; the
sidebar links every screen. All data in the screens is sample data.

## Files

| File | What it is |
|---|---|
| `console.css` | The whole design system: tokens, shell, components, responsive rules. No inline style is needed for components. |
| `overview.html` … `account.html`, `sign-in.html` | Twelve static screens, one per destination plus sign-in and the configuration editor |
| `mockup.js` | Mockup behaviour only: theme switch (follows the system until changed) and the phone menu. Not for the shipped console. |
| `design.md` | This document |

The screens load Geist from Google Fonts so they open anywhere. The shipped console must
bundle Geist and Geist Mono as subset woff2 (its CSP allows no other host).

## Tokens

Every colour comes from a custom property on `.cd`; `.cd.dark` redefines them. Nothing in
the markup names a colour.

| Token | Light | Dark (Graphite) | Use |
|---|---|---|---|
| `--bg` | `#F7F3EF` Paper | `#161615` | Page ground, sidebar |
| `--surface` | `#FFFCF9` | `#201F1E` | Boxes, inputs |
| `--sunk` | `#F0EAE4` | `#2B2A28` | Hover, meter track, quiet tags |
| `--ink` | `#1C1410` Ink | `#F8F5F0` | Text |
| `--muted` | `#6B5F57` Stone | `#C2BBB2` | Secondary text, labels |
| `--line`, `--line-2` | `#E4DAD1`, `#CFC2B6` | `#363431`, `#4A4743` | Hairlines, lanes |
| `--edge` | `#8C7F76` | `#8F887F` | Control borders (3:1 on surface) |
| `--ph` | `#9A8E85` | `#8A847C` | Placeholder text: dimmer than `--muted`, so an example never reads as a value |
| `--mark` | `#1C1410` Ink | `#FFF6EE` Cream | Outer lanes of the mark |
| `--ember` | `#F25C1F` Ember | `#FF7A3D` Ember Bright | Primary action fill, inner lane |
| `--ember-text` | `#C2410C` Ember Deep | `#FF8B55` | Links, selected icon, focus ring |
| `--ember-soft` | `#FBE6D9` | `#38200F` | Selected row, current nav item |
| `--on-ember` | `#1C1410` | `#1C1410` | Text on an Ember fill |
| `--ok`, `--ok-soft` | `#1D6A44`, `#E3F1E8` | `#5BD197`, `#13281E` | Healthy, valid, done |
| `--warn`, `--warn-soft` | `#855800`, `#F8ECCB` | `#F0C04F`, `#2D2510` | Pending, ejected, expiring |
| `--bad`, `--bad-soft` | `#B4231C`, `#FBE3E0` | `#FF7A6B`, `#361815` | Down, failed, denied |
| `--bad-fill`, `--on-bad` | `#B4231C`, `#FFFFFF` | `#C4352B`, `#FFFFFF` | Filled count badge |

The dark ground is Graphite, chosen over the brand's Ink ground for the console; lifted on
24 November 2026 so boxes stand off the ground and lines and quiet text read at a glance. Text pairs
were picked for at least 4.5:1 and checked by calculation for the main pairs; run axe-core on
every screen and state before treating that as verified.

Geometry: `--r` 12px (boxes), 8px (controls), `--pad` 16px, `--row` 48px. The `compact`
class on `.cd` sets `--row` 40px and `--pad` 12px.

## Type

- Geist 400 and 600, Geist Mono 400. Tabular numerals everywhere.
- Page title: 28px (24px on a phone), 600, tracking −0.05em, lowercase, as the wordmark.
- Box title 17px 600. Body 16px. Secondary 14px. Labels, table heads and meta 13px.
- Mono 14px for anything the operator types or reads back: host names, addresses, site and
  pool ids, config keys, revisions, tokens.
- Labels and table heads in sentence case, never tracked capitals.
- Wordmark lockup: font size 0.92 × the mark's height, gap 0.36 × the mark's height, centred
  on the mark (26px mark with 24px text in the shell, 40px with 36px on sign-in).

## Layout

Layout responds to the width a region actually has, through container queries, not to the
viewport. `.cd` is the page container; every `.box` is its own container.

| Page width | Shell |
|---|---|
| under 720px | App bar with the mark and a menu button; the navigation opens below it |
| 720px to 1099px | Icon rail, 68px, labels as tooltips |
| 1100px and up | Sidebar, 216px, with group labels |

| Rule | Width |
|---|---|
| Rail and sidebar | One screen tall and kept in view while the page scrolls, Account at the bottom edge; they scroll on their own only on a very short window (changed 12 November 2026: they grew with the page, so Account ended up below long pages) |
| Phone menu | Opens as one screen over the page: the app bar's row, the destinations (scrolling on a very short screen), Account at the bottom edge (changed 12 November 2026) |
| Screen height | `100dvh` where a full screen is meant (sign-in, shell), so a phone's browser bars never make a one-screen page scroll |
| Page content | Fills the window at every width, no maximum (changed 12 November 2026: the mockup's 1320px cap left the right side of wide screens empty) |
| Two-column pages (`.cols`) | Page 1000px and up; one column below. The side column grows with wide pages: 24% of the page (28% for `.wide`, 22% for `.rev`), never under its mockup width |
| List pages (Sites, Upstreams, Certificates) | One full-width table with a search box in the head (its text in `?q=`); a row opens its details in a sheet from the right edge, 520px wide, the whole screen on a phone, over a dimmed page; Escape, the close button or a click outside closes it and focus returns to the row (changed 23 November 2026: the side column took a third of the screen even with nothing picked, and 49 upstream boxes made one long scroll) |
| Forms (`configuration/form`) | One column: the fields in groups (a heading that folds; a hairline between groups, groups with nothing set folded), then the review once there is one, brought into view; paths take the whole row; the primary action at the start of the row, Remove at its end (changed 23 November 2026) |
| Settings (`configuration`) | Every section of the file that exists once (cache, defaults, listeners, TLS and ACME, client address, CrowdSec, unknown hosts, access log, resolver, server, console and sessions) is a row of the Settings box that opens its form; a section with nothing set is written when a field is set and removed when all are cleared; secrets show as "Set, hidden" and an empty input keeps them (changed 24 November 2026) |
| Cache page | Settings (the shared cache's form), "Cache a site" (a site without cache, opened at its Cache group with cache on), Edit and Purge per cached site (changed 24 November 2026) |
| Form controls | On/off and up to three choices are segments (radio buttons underneath), more choices a select; lists, backends, headers and users are rows with a remove button and "Add"; a match condition is a list of conditions added from a menu; plugins are cards folded to a one-line summary, moved up or down, opened to edit; a site's upstream is Pool, Backends here, or None. Nothing in a site or a pool needs the document editor (changed 23 November 2026) |
| Confirmations | Purge, revoke and roll back confirm in place (the button arms, names its object, then runs); signing out asks in a small centred modal (native dialog: opens on its confirm button, Escape or a click outside cancels, focus returns to the button) (added 25 November 2026) |
| Form fields (`.fields`) | Two columns in a box 760px and up; lists keep the whole row |

The sign-in card's chip shows the running version (`v 0.2.0`, say) instead of the host name, and
the favicon is the Conduit mark without a tile, in the brand's light colours (Ink, Ember) or
dark ones (Cream, Ember Bright) as the browser's colour scheme says (both changed 12 November 2026).
| Tables become stacked rows | Box 640px and under |
| Figure strip: four across | Box 700px and up; two by two below |
| Traffic per site: a table, busiest first | Stacked rows at 640px and under, without the trend |

Focus (changed 12 November 2026): a focused field shows one stronger border in `--ember-text`
(the border plus a 1px ring of the same colour, no gap), not a second outline around it; the
document editor shows focus as its gutter edge turning `--ember-text`; the page title, which
takes focus on navigation for screen readers, shows none. Buttons and links keep the 2px
`:focus-visible` ring, which appears only for keyboard use.

Editor (changed 12 November 2026): the document is edited in CodeMirror 6 instead of a plain
text area, drawn from the mockup's code lines: line numbers and the mark column (40px,
18px), a changed line tinted `--ember-soft` with `~` across the gutter and the text, a
conflict-marker line `--warn-soft` with the warning shape, the line validation failed on
`--bad-soft` with the failed shape. YAML is highlighted with three tokens beside the ones
above, keys `--syn-key` (`#2B5B84`, dark `#8DB9E2`), quoted strings `--syn-str` (`#6A3FA0`,
`#C7AAF2`), anchors and tags `--syn-tag` (`#8A3566`, `#E89AC4`), all at least 5.8:1 on the
surface and every tint; values stay `--ink`, comments and punctuation `--muted`, and a
`<redacted:N>` placeholder sits on `--sunk`. Search and go-to-line open as a panel on
`--sunk` above the text with the console's controls.

Nothing scrolls sideways except code and diffs.

## Components

- **Box**: the one container. Surface fill, hairline border, 12px radius, no shadow. Never a
  box inside a box.
- **Table**: columns when wide; column names are bold (600) in the text colour, and so are the labels of stacked rows (changed 27 November 2026). A row that opens or selects something (sites, certificates, cache) takes a click anywhere on it, not only on its name; its name stays the control for the keyboard (changed 12 November 2026). When stacked, the first cell is the row's identity, `.st` is
  its state at the top right, `.c1` and `.c2` share the second line, `.hide-s` drops out, and
  a cell with `data-l` shows that label before its value.
- **Pager** (`Pager.svelte`): the foot of every long table: "1–25 of 54 sites", rows per page
  (10, 25, 50, 100; one choice for every table, remembered in this browser) and numbered pages
  with gaps. Hidden while a list fits in 10 rows; a new search starts on the first page. The
  audit log, read from the server a page at a time, has Newer and Older instead of numbers
  (added 27 November 2026).
- **State**: always a shape and a word, colour third. Circle is fine, square is failed,
  triangle is a warning, ring is off or unknown (`.g-ok`, `.g-bad`, `.g-warn`, `.g-off`
  inside `.hl`).
- **Tag** for a short state on a tinted ground; **chip** for a neutral fact or count next to
  a title.
- **Segment bar** (`.segbar`): one segment per backend, for a pool's health at a glance.
- **Meter** (`.meter`): a share of something (in flight, cache used, certificate lifetime).
- **Figures** (`.figs`): a label, one number, and at most one trend. On Overview (`.kpi`)
  each tile also has one line of context from the same window (average and peak, or the
  error count behind the rate). The trend (`Trend.svelte`) is a zero-based area with the
  latest minute marked, a start time and "now" under it, and a crosshair that reads any
  minute on hover or with the arrow keys; error and blocked trends turn the failed colour
  (changed 26 November 2026).
- **Traffic per site** (replaced the route map, 30 November 2026): one row per site, busiest
  first over the summary's window: requests with a per-minute trend, the newest minute, 5xx
  (red from 1 %), p99, and each backend's health as its shape, explained once by a legend in
  the box header. Requests no site matched are not a site: one line under the table says how many. The ten busiest show, the
  rest behind "Show all"; a click anywhere on a row opens the site. The route map drew one
  row per backend and repeated a site for every backend of its pool, and where requests go
  is on the Sites page already.
- **Attention row** (`.arow`): shape, object, one-line reason, time, chevron. The whole row
  is the link.
- **Code and diff** (`.code`, `.ln`): line number, a `+`, `−` or `~` marker, then the text;
  added and removed lines are also tinted.
- **Stepper**: Edit, Validate, Review, Apply; on a phone only the current step keeps its word.
- **Buttons**: one primary (Ember fill) per view; destructive actions are outlined in the
  failed colour; 40px high, 34px inside table rows. Navigation items and icon buttons are
  44px.

## Rules

1. Ember marks the primary action, the current selection and nothing else. Links inside the
   traffic-per-site table are ink-coloured.
2. A screen says things once, in a word or a number. No explanatory paragraphs; the page
   title carries counts as chips.
3. A destructive action is confirmed in place with the object's name on the button
   ("Roll back to 12", "Purge portal"), never "Are you sure?".
4. Success appears only after the backend reports the resulting state, with the operation
   and the revision.
5. Secrets are never shown: `<redacted:N>` in documents and diffs, a new token exactly once.
6. Motion is a 120ms background fade on hover, off under `prefers-reduced-motion`.
7. Production markup uses no inline style (CSP). The mockup still has a few: meter widths
   and one-off spacing. Meters need width classes or `<meter>`/`<progress>` when built.

## Screens

| File | Destination | Role | API today | Still needs |
|---|---|---|---|---|
| `sign-in.html` | Sign in | none | `POST /auth/login`, `GET /auth/session` | Single sign-on (5c) |
| `overview.html` | Overview | viewer | `GET /status`, `GET /config` | Traffic figures and trends: metrics summary (5b) |
| `sites.html` | Sites | viewer | `GET /status` | |
| `upstreams.html` | Upstreams | viewer | `GET /status` | Last check result and recent errors per backend |
| `certificates.html` | Certificates | viewer | `GET /status` (certificates, ACME) | |
| `security.html` | Security | viewer, ban and whitelist: admin | `GET /status` (CrowdSec), `/security/decisions`, `/security/threats`, `/security/limits`, `/security/bots` | Tabs: Access control, Threat monitor, Rate limiting (each `rate_limit`/`concurrency` with what it refused, then the clients over a limit with a penalty countdown), Bots (each site's policy as refused and logged kinds, the bots seen, and what each kind covers). "Add a … to" opens the site's form with the plugin added and open (`?open=Plugins&add=`) |
| `cache.html` | Cache | viewer, purge: admin | `GET /status` (cache), cache purge by site and prefix | Per-site TTL in the status |
| `configuration.html` | Configuration | viewer, rollback: admin | `GET /config`, `/revisions`, `/revisions/{id}`, `POST …/rollback` | |
| `editor.html` | Configuration editor (6a) | admin | `POST /config/validate`, `/config/apply` | |
| `access.html` | Access | admin | `/users`, `/tokens` | |
| `audit.html` | Audit | admin | `GET /audit` | Filters by actor, action, outcome, time (5b) |
| `account.html` | Account | any | `POST /auth/password`, `/auth/logout` | Own session list and revoke (5b) |

States drawn in the canvas source but not in these static files: sign-in (session expired,
throttled, setup required), editor (editing, conflict, applied), security (CrowdSec failing),
rollback and purge confirmation and result. Loading, empty and error states of each data
region are not drawn yet.

## From mockup to `console/`

- Take `console.css` as the starting stylesheet; split it per component if the build wants.
- Each static screen is the full-data state of one route. Keep the class names so visual
  regression can compare against these files.
- Replace `mockup.js` with the real theme and menu logic; keep "follow the system until the
  operator chooses".
- Strings stay in one file, English first.
