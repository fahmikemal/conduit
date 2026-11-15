# Block page: what a refused client sees

Built on 14 November 2026 after a look at a production deployment (four sites behind
conduit): scanners probing `/.env` and `/.git` got the upstream's 404, and every refusal
conduit made itself was a bare `403 Forbidden` page signed `conduit`, with the request id
only in a header. A visitor wrongly refused had nothing to quote, and an API client got
HTML.

## Before

```
HTTP/1.1 403 Forbidden
x-request-id: 931d338e0000000000000001

<html><head><title>403 Forbidden</title></head><body>
<center><h1>403 Forbidden</h1></center><hr><center>conduit</center></body></html>
```

The same for `block_exploits`, `ip_filter`, `deny` rules, AppSec, and 429 from limits;
CrowdSec added one sentence ("Requests from your address are blocked.").

## Now

`defaults.block_page` and a site's `block_page` (`src/blockpage.rs`; reference in
[configuration.md](../configuration.md#block-page)):

- 403 from `block_exploits`, AppSec or a `deny: 403` rule: "Request blocked"; 403 from
  `crowdsec` or `ip_filter`: "Access blocked"; 429 or 503 from `rate_limit` or `concurrency`:
  "Too many requests", wait and retry. In Indonesian or English from `Accept-Language`, or
  fixed with `language`.
- URL (no query, at most 300 characters), UTC time as the logs write it, the request id
  (selectable in one click), an optional `contact` (email, URL or text), and one line showing
  where the request stopped: visitor, "Blocked here" or "Paused here", site not contacted.
- A limit's page has a "Try again" button (a link to the same URL, no script) and, when the
  limit sent `Retry-After`, the wait in seconds, or in whole minutes from two minutes up.
- JSON (`status`, `error`, `message`, `request_id`, `time`, `contact`, and `retry_after` for a
  limit that sent one) when `Accept` names a JSON type and not HTML.
- No product name, no rule or category on the page; everything from the request
  HTML-escaped; built-in page sent with `Content-Security-Policy: default-src 'none'; ...`,
  `Cache-Control: no-store`, `X-Content-Type-Options: nosniff`, `Content-Language`,
  `Vary: Accept, Accept-Language`. Light and dark, phone and desktop.
- `template`: an operator's HTML with ten placeholders, each escaped; an unknown placeholder
  fails the load; read once per build and watched.
- Left alone: other statuses (`deny: 404` keeps looking like a missing page, 444 still closes),
  answers with their own body (`respond`, `basic_auth`, `forward_auth`, `mtls`,
  `crowdsec.ban_page`), `block_page: off`.
- `ip_filter` and `deny` refusals now carry `blocked_by` (`ip_filter`, `rules`) in the access
  log, as the other plugins already did.

| Desktop, light | Phone, dark |
|---|---|
| ![Security refusal, Indonesian](block-page/security-id-desktop-light.png) | ![Security refusal on a phone, dark](block-page/security-id-phone-dark.png) |
| ![Rate limit, Indonesian](block-page/rate-id-desktop-light.png) | ![Address refused on a phone](block-page/address-id-phone-light.png) |

## Redesign (14–15 November 2026)

The first page carried a three-node diagram (visitor, "Security gateway" with a green check,
site) on a card under the details. The built-in page now follows the minimal design in
[`docs/design/block-page/`](../design/block-page/) (HTML mock-ups, light and dark, desktop and phone, both
languages), and keeps the facts and the safety rules:

- No card and no icon: the status number large and thin in the status colour (red for a
  refusal, amber for a limit), the title, one sentence, then the details on the page itself.
- A limit offers "Try again" (a link to the same URL, no script) and the wait from
  `Retry-After`; refusals offer no action.
- One line shows where the request stopped: a filled dot for the visitor, the stop marker
  with "Blocked here" or "Paused here", a dashed line to a hollow dot, "Website · not
  contacted" ("not contacted" hidden on a phone). The green check on the gateway is gone; it
  read as "this passed".
- URL, time and request id below a hairline; the request id still selects in one click. On a
  phone the labels go above the values and the button takes the full width.
- System fonts only (the CSP loads nothing), 44px button, visible focus, a hover fade only
  without reduced motion.

The six mock-up files were compared with what conduit sends for the same cases (URL, time,
request id and the wait normalized): all six have the same markup and CSS. The status number
is drawn at weight 200; where the system font has no thin weight (this Linux host), it shows
at the nearest weight.

## Tests

- Unit (`blockpage`): `reasons` (15 plugin/status pairs, including the ones left alone),
  `languages` (11 `Accept-Language` values: q-values, `in`, `*`, q=0, malformed),
  `json_is_for_clients_that_ask`, `the_page_shows_the_request_and_escapes_it` (a path with
  `<script>`, quotes and `&`; no `conduit` on the page; headers; no retry on a refusal, a
  retry without a wait when the limit gave none), `a_limit_says_when_to_try_again` (0, 1, 60,
  119, 120, 121 and 3600 seconds in both languages; none on a refusal; `retry_after` in JSON
  for a limit only), `long_urls_are_cut`
  (multibyte), `json_answer`, `contacts` (email, `mailto:`, link, text, `javascript:` stays
  text, attribute escaping), `templates`, `template_files_are_read_once_and_watched` (size
  limit, unknown placeholder, missing file), `configuration` (`off`, `false`, `true`, unknown
  keys, merge over defaults).
- e2e `block_page_tells_the_client_why`: exploit page in English with escaping, request id
  matching `X-Request-Id`, defaults' contact; Indonesian by header; JSON; `deny: 403` page vs
  `deny: 404` plain; 429 with `Retry-After: 60`, its "Try again" button and "You can try
  again in 60 seconds."; `ip_filter` on a site fixed to Indonesian
  keeping the defaults' contact; `block_page: off`; an operator template; HEAD (length, no
  body); `blocked_by` for `ip_filter`, `rules` and `block_exploits:dotfiles` in the access log.

### Mutation checks

| # | Mutation | Caught by |
|---|---|---|
| B1 | `<` not escaped | `the_page_shows_the_request_and_escapes_it`, `templates` |
| B2 | any status of a security plugin gets the page | `reasons`, the e2e |
| B3 | `block_page: off` ignored | the e2e |
| B4 | JSON never chosen | `json_is_for_clients_that_ask`, `json_answer`, the e2e |
| B5 | `Accept-Language` q-values ignored | `languages` |
| B6 | a site's `block_page` not merged over the defaults | the e2e |
| B7 | `ip_filter` without `blocked_by` | the e2e |
| B8 | CSP header missing | `the_page_shows_the_request_and_escapes_it`, the e2e |
| B9 | query shown in the URL | the e2e |
| B10 | template `{{url}}` not escaped | `templates` |
| B11 | long URLs not cut | `long_urls_are_cut` |
| B12 | `deny` rule without `blocked_by` | the e2e |
| B13 | the limit's `Retry-After` not passed to the page | the e2e |

All thirteen fail the named tests with the minimal design (B1 to B12 also failed them with
the first page); the code was restored after each.

## Final runs

| Build | Unit | e2e | management |
|---|---|---|---|
| `--features console` | 217 | 44 (4 ignored) | 33 |
| `--no-default-features` | 142 | 44 (4 ignored) | – |

Clippy `-D warnings`: 0 in the console, default and no-default builds; `cargo fmt` clean.

The e2e suite has intermittent failures under full parallel runs that predate this change:
20 runs of the no-default build at `d8ed1da` (before the block page) failed once
(`upstream_flapping`); 20 runs with the block page failed twice (`file_descriptors_run_out`),
and two earlier runs failed in `block_exploits` (an ordinary request) and
`compression_does_not_hold_a_stream` (connection refused). Each test passes alone (25 of 25
for `block_exploits`), none of them refuses a request, and `block_page_tells_the_client_why`
never failed. The cause (port or descriptor contention between parallel tests) is not
established here.

## Not covered

- The page's text exists in English and Indonesian only; other languages get English.
- Time is UTC, to match the logs; the page has no script to show the visitor's local time.
- The console's Security screen still counts only the plugins it counted before; `ip_filter`
  and `deny` refusals are in the access log, not in its "Blocked by" list.
- Release `535c0b51` (PGO, default and console, built from `fdc4b78` with a clean tree) passed
  the seven-minute Krynox smoke, 18 of 18 checks, and its 24-hour soak started on 14 November
  23:01 WIB. It was replaced after 2 h by release `201c84a8` (`df9ed56`, the minimal design):
  smoke 18 of 18, 24-hour soak from 15 November 01:10 WIB. The harness does not refuse
  requests, so it shows the release holds up under load, not the page itself.
- The 24-hour soak of release `201c84a8` (`df9ed56`, which contains this change) passed 18
  of 18 checks on 15–16 November: [SOAK_RELEASE_20261115.md](SOAK_RELEASE_20261115.md).
