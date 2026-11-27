# History rewrite of 27 November 2026

The 45 commits from 11 to 27 November 2026 were rewritten to drop a `Co-Authored-By` trailer
from their messages. Their content (every tree) is unchanged, but each one has a new hash.
The commits before them, from `6fe1812` to `54010bd`, are unchanged.

The Markdown records in this repository now use the new hashes. Raw evidence (JSON and logs
under `docs/audit/`, release provenance files, run manifests) and records kept outside the
repository still name the old ones; this table maps them. A release's provenance stays valid,
since the source tree of the old and the new commit is the same.

| Old | New | Date | Commit |
|---|---|---|---|
| `74568de` | `9c39d9e` | 2026-11-11 | Add the management foundation (milestone 4) |
| `62736ec` | `4ec4f07` | 2026-11-12 | Add the web console, OIDC sign-in and structured editing (milestones 5 and 6) |
| `7b7f082` | `685d872` | 2026-11-12 | soak: complete the WebSocket close handshake and exit at the end of a run |
| `978c117` | `ed05258` | 2026-11-12 | audit: record the 24-hour soak of the HTTP/2 release (11-12 November) |
| `dff5ea1` | `02ebbb9` | 2026-11-12 | release: build the web console into the release binary |
| `10f482a` | `5ed39bf` | 2026-11-12 | soak: run with management on and check it |
| `31d113d` | `ee73e66` | 2026-11-13 | Management behind a reverse proxy, admin mutual TLS and HSTS, audit export |
| `6a9e067` | `b99eb69` | 2026-11-13 | console: CodeMirror editor, phone layout, whole-row picks and sign-in choices |
| `712e40a` | `39d64c3` | 2026-11-13 | Network features: PROXY protocol, upstream mutual TLS, h2c, TCP keepalive, CrowdSec drops |
| `859678c` | `31f2810` | 2026-11-13 | management: keep exactly the newest revision_retention texts; record the management soak |
| `6aa3fc8` | `3f487e4` | 2026-11-13 | real_ip per site, headers with match; warn on trusting every address |
| `9f78090` | `7d80c76` | 2026-11-14 | audit: record the 24-hour soak of the 3f487e4 release (13-14 November) |
| `90d2c9b` | `b35e64a` | 2026-11-14 | nginx parity: streams under compression, forwarded_for, header timeout, 444 |
| `d8ed1da` | `10ba7be` | 2026-11-14 | upstream: resolve_interval re-resolves backend names; optional stub resolver |
| `097d0b9` | `86f7808` | 2026-11-14 | audit: release 69c7514e passed smoke and replaced the f68da75b soak |
| `fdc4b78` | `62d9de1` | 2026-11-14 | Block page: tell a refused client why, with the URL, time and request id |
| `7971b42` | `f7de94b` | 2026-11-14 | audit: release 535c0b51 passed smoke and replaced the 69c7514e soak |
| `df9ed56` | `a0e31c4` | 2026-11-15 | Block page: minimal design, Try again and the wait for a limit |
| `3c18546` | `67bd28c` | 2026-11-15 | audit: release 201c84a8 passed smoke and replaced the 535c0b51 soak |
| `b989817` | `5984700` | 2026-11-16 | audit: record the 24-hour soak of the a0e31c4 release (15-16 November) |
| `3614292` | `d3b8f68` | 2026-11-16 | Observability: streams out of p99 and in flight, "> 60 s", no-transform, "Not checked" |
| `2805f0f` | `8907730` | 2026-11-16 | audit: release 8d3444b8 passed smoke; its 24-hour soak started |
| `e0811f5` | `8fb968a` | 2026-11-16 | console: after the session ends, ask again how to sign in |
| `7649b71` | `53f9335` | 2026-11-18 | security: add active decisions list, unban, manual ban, and whitelist management |
| `5616fd7` | `33c3e9c` | 2026-11-18 | security: focus active decisions on local detections and redesign whitelist table |
| `ad540f2` | `975dec9` | 2026-11-18 | console: make top bar sticky and style segmented filter control |
| `905ff06` | `fa1cfea` | 2026-11-18 | security: implement sub-tabs navigation and unified access management card switcher |
| `6e8d532` | `ce690cd` | 2026-11-18 | security: use native conduit svg icons in sub-tabs and style icon alignment |
| `79a0106` | `842d9db` | 2026-11-18 | security: relocate access management to main column and telemetry to sidebar stack |
| `70b8973` | `e6ebf6c` | 2026-11-19 | security: implement Threat Monitor telemetry, event ring buffer, and web console UI |
| `60b516b` | `090608a` | 2026-11-19 | console: replace native category select with custom dropdown and polish threat table spacing |
| `ff26303` | `3b276a4` | 2026-11-19 | console: optimize threat feed table column widths, shift IP left, and prevent truncation |
| `c5a70ea` | `9f2aac2` | 2026-11-19 | console: compact attacker IP & action columns, widen sidebar to 390px, and fix attack categories meter overlap |
| `93b6a14` | `336c8d3` | 2026-11-19 | console: add responsive data-l attributes and stacked table layout for threat feed |
| `f816773` | `06af9d2` | 2026-11-23 | console: threat feed that does not overlap, as a table or as cards |
| `ec2e8e7` | `e09491b` | 2026-11-23 | console: edit an upstream where its configuration lives |
| `f62df1b` | `9eb6faf` | 2026-11-23 | security: cargo fmt and a clippy fix for the CrowdSec management code |
| `5da4b90` | `f3b9af9` | 2026-11-23 | console: health as a proportional bar when there are many backends |
| `9116080` | `88296b7` | 2026-11-27 | management: forms for plugins, files and once-only sections; per-site cache use |
| `81a1f71` | `dd7ff0f` | 2026-11-27 | security: rate limits in log mode and with block_for, and a bots plugin |
| `6173182` | `4ff0994` | 2026-11-27 | console: Security rate limiting and bots tabs, plugin forms, paged lists |
| `1f636ba` | `c8e7890` | 2026-11-27 | docs: bring the README, technical guide and roadmap up to date |
| `8ff1965` | `c0d688c` | 2026-11-27 | soak: run the harness locally in a container; record the production releases |
| `59fdfc8` | `afc035c` | 2026-11-27 | graphify: resync the graph with the current tree |
| `08f7def` | `15f61e7` | 2026-11-27 | release: version 0.2.0 and a changelog |
