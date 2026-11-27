# Krynox release soak: 15–16 November 2026

The 24-hour run of the release built from `a0e31c4`: on top of the `3f487e4` release
([SOAK_RELEASE_20261113.md](SOAK_RELEASE_20261113.md)) it carries the nginx parity changes
([NGINX_PARITY_VALIDATION.md](NGINX_PARITY_VALIDATION.md)), `resolve_interval` and the stub
resolver ([RESOLVE_INTERVAL_VALIDATION.md](RESOLVE_INTERVAL_VALIDATION.md)) and the block
page in its minimal design ([BLOCK_PAGE_VALIDATION.md](BLOCK_PAGE_VALIDATION.md)). Same
harness (`5ed39bf`, described in [`scripts/soak/README.md`](../../scripts/soak/README.md)).
**All 18 strict checks passed.**

## Run

- 15 November 01:10:51 → 16 November 01:11:16 WIB (24.0 h), on Krynox.
- Binary SHA-256 `201c84a8e03729401834a381ff3cad1c52942a61b43e966ed16f425e32273fc7`: PGO
  release, default + console features, built by `scripts/build-release.sh` from `a0e31c4`
  with a clean tree (`git_dirty: false`); the deployer checked its provenance before staging.
- A seven-minute smoke of the same binary passed 18 of 18 checks first (372,848 requests,
  60 management changes, two upgrades).
- Disruptions: 288 configuration changes (72 each of file edit + SIGHUP, API patch + apply,
  CLI `config edit`, API rollback), 143 backend down/up cycles, 24 certificate rotations,
  48 log rotations, two graceful upgrades (both: old process gone, exit after 15.1 s).
- Three earlier runs were stopped, each when a newer release was ready, and are not results:
  `f68da75b` (`b35e64a`) after 35 minutes, `69c7514e` (`10ba7be`) after 4 h 31 min, past its
  first upgrade, and `535c0b51` (`62d9de1`) after about 2 h. Their partial output is archived
  on Krynox under `~/soak/archive/run-*-stopped`.

## Results

| | 12–13 Nov (management) | 13–14 Nov (`3f487e4`) | **15–16 Nov (this release)** |
|---|---|---|---|
| Requests (oha) | 82,070,124 | 82,070,084 | **82,069,304** |
| Failed requests | 71 | 79 | **70** |
| Failures outside a disruption | 0 | 0 | **0** |
| WebSocket errors outside upgrades | 0 | 0 | **0** |
| gRPC errors outside upgrade shutdown | 0 | 0 | **0** (4 at upgrades) |
| Peak RSS | 67.2 MiB | 68.4 MiB | **65.9 MiB** |
| Last process | 17.9 h, +0.04 MiB/h | 17.9 h, +0.09 MiB/h | **17.9 h, +0.07 MiB/h** |
| FDs | 202–226 | 206–224 | **195–225** |
| Panics, dead-process samples, dropped log lines, lost reuse | 0 | 0 | **0** |
| Strict checks | 17/18 | 18/18 | **18/18** |

- The 70 failures: 32 (h2) "operation was canceled" in the upgrade windows; 1 (h1), 36 (POST)
  and 1 (tls) 502 in backend-flap windows. 2,852 oha window-deadline cancellations are counted
  apart, as before.
- RSS per process: −1.01, +0.33 and +0.07 MiB/h over 2.1, 4.0 and 17.9 h; the last process
  went from 61.2 MiB at 15 minutes to 57.2 MiB at the end (peak 65.9). The hourly medians go
  from 56,552 KiB in hour 1 to 60,712 KiB in hour 23; hour 1 belongs to the first process and
  hour 23 to the third, which started 6 h in.
- Management: all 288 changes applied, 216 operations active and none left unfinished; median
  0.04 s (worst 0.25 s) from the change until it ran. The console poller got 39,708 answers
  without a failure, signing in again once when its session ended. Audit: 293 records.
  Database after the run 780 KiB, WAL 4,039 KiB, `integrity_check` ok.
- Retention (200): revisions keeping their YAML reached 211 at hour 17 and stayed there; no
  sample over the bound.
- gRPC: 343,690 messages, 6.35 GB, 3,820 RPCs; 4 errors, all at upgrade shutdown. WebSocket:
  3,448,819 echoes on long-lived connections, 80 reconnects, all at upgrades; 172,441
  short-lived sessions without a failure. 2,847 HTTP/2 protocol probes, none failed
  unexpectedly.
- conduit log: 996 INFO, 1,267 WARN, 40 ERROR (38 upstream write errors in flap windows, two
  `transfer_fd` waits at the upgrades); no panic, and no HTTP/2 GOAWAY retry this time.

## What this run does not cover

The harness drives the proxy, upgrades and management with the same configuration as before.
It does not refuse requests, so the block page is not shown; it compresses no event stream,
sets no `forwarded_for`, `client_header_timeout`, 444, `resolve_interval` or `resolver`. Those
are covered by their unit and E2E tests and mutation checks in the reports linked above. This
run shows that the release carrying them is stable under the existing load and change
rotation.

## Evidence

- Server output is preserved on Krynox under `~/soak/out/` and `~/soak/run/`. Local copy:
  `local/krynox-check-20261116/` (gitignored).
- `python3 -I scripts/soak/report.py local/krynox-check-20261116/out --strict` exits 0 and
  gives the same report.
- Committed: the [server report](soak-release-20261115-report.log) and
  [checks](soak-release-20261115-checks.json), byte for byte.
- SHA-256 of the local copies: `report.txt` `0ed133cc…436b`, `checks.json`
  `3d022df2…7999`, `samples.csv` `8858bce7…93d3`, `ops.csv` `7f0e4843…a4d4`,
  `management.json` `b49e43e8…64fa`, `events.log` `1d8a3a84…4cec`.
