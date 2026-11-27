# Krynox release soak: 13–14 November 2026

The 24-hour run of the release built from `3f487e4`: the enterprise P1–P3 changes, the
console changes, the network features, the revision retention fix, per-site `real_ip` and
`headers` with `match`. Same harness as the management soak (`5ed39bf`, described in
[`scripts/soak/README.md`](../../scripts/soak/README.md)). **All 18 strict checks passed**,
including "management storage bounded", which failed in the previous run because of the
retention defect described in [SOAK_MANAGEMENT_20261112.md](SOAK_MANAGEMENT_20261112.md).

## Run

- 13 November 15:58:20 → 14 November 15:58:46 WIB (24.0 h), on Krynox.
- Binary SHA-256 `8ce9361f3d7942bd5d12c11d66a6155291437251b24bf9f24740101356ebba53`: PGO
  release, default + console features, built by `scripts/build-release.sh` from `3f487e4`
  with a clean tree (`git_dirty: false`); its provenance matches all 66 source files of that
  commit, and the deployer checked it before staging.
- A seven-minute smoke of the same binary passed 18 of 18 checks first (372,848 requests,
  60 management changes, two upgrades).
- Disruptions: 288 configuration changes (72 each of file edit + SIGHUP, API patch + apply,
  CLI `config edit`, API rollback), 143 backend down/up cycles, 24 certificate rotations,
  48 log rotations, two graceful upgrades (both: old process gone, exit after 15.1 s).
- The run of the previous release `02e7e131` (started 13 November 14:03 WIB) was stopped on
  request after 1 h 47 min, before its first upgrade, to test this release instead. Its
  partial output is archived on Krynox (`~/soak/archive/run-20261113T085009Z-stopped`); it is
  not a result.

## Results

| | 11–12 Nov (HTTP/2) | 12–13 Nov (management) | **13–14 Nov (this release)** |
|---|---|---|---|
| Requests (oha) | 82,069,404 | 82,070,124 | **82,070,084** |
| Failed requests | 73 | 71 | **79** |
| Failures outside a disruption | 0 | 0 | **0** |
| WebSocket errors outside upgrades | 0 | 0 | **0** |
| gRPC errors outside upgrade shutdown | 0 | 0 | **0** (4 at upgrades) |
| Peak RSS | 57.5 MiB | 67.2 MiB | **68.4 MiB** |
| Last process | 17.9 h, −0.76 MiB/h | 17.9 h, +0.04 MiB/h | **17.9 h, +0.09 MiB/h** |
| FDs | 197–214 | 202–226 | **206–224** |
| Panics, dead-process samples, dropped log lines, lost reuse | 0 | 0 | **0** |
| Strict checks | 13/13 | 17/18 | **18/18** |

- The 79 failures: 1 (h1), 32 (h2) and 2 (tls) "operation was canceled" in the two upgrade
  windows; 2 (h1) and 42 (POST) 502 in backend-flap windows. 2,437 oha window-deadline
  cancellations are counted apart, as before.
- RSS is flat within each process (+0.61, +0.31 and +0.09 MiB/h over 2.1, 4.0 and 17.9 h);
  the hourly medians go from 62,112 KiB in hour 1 to 62,596 KiB in hour 23.
- Management: all 288 changes applied, 216 operations active and none left unfinished; median
  0.04 s (worst 0.25 s) from the change until it ran. The console poller got 39,709 answers
  without a failure, signing in again once when its session ended. Audit: 293 records.
  Database after the run 780 KiB, WAL 4,039 KiB, `integrity_check` ok.
- Retention (200): revisions keeping their YAML grew to 211 at hour 17 and stayed there to the
  end, the newest 200 plus those made since the last hourly pass; no sample over the bound
  (the previous run reached 250, with 671 samples over it).
- gRPC: 343,698 messages, 6.35 GB, 3,820 RPCs; 4 errors, all at upgrade shutdown. WebSocket:
  3,448,840 echoes on long-lived connections, 80 reconnects, all at upgrades; 172,442
  short-lived sessions without a failure. 2,847 HTTP/2 protocol probes, none failed unexpectedly.
- conduit log: 996 INFO, 1,274 WARN, 46 ERROR (44 upstream write errors in flap windows, two
  `transfer_fd` waits at the upgrades, as in the previous runs); no panic. One `WARN … Upstream
  H2Error … not a result of an error, … retry: true` at 13:04:45 UTC (hour 4.1, outside any
  upgrade) is the HTTP/2 origin's GOAWAY with NO_ERROR, retried by pingora on another
  connection, the same entry traced in [SOAK_REVALIDATION_20261111.md](SOAK_REVALIDATION_20261111.md);
  no client request failed with it.

## What this run does not cover

The harness drives the proxy, upgrades and management. It does not configure the enterprise
P1–P3 keys, the network features (PROXY protocol, upstream mutual TLS, `listen.h2c`, TCP
keepalive, CrowdSec connection drops), per-site `real_ip` or `headers` with `match`; those are
covered by the unit and E2E tests in [ENTERPRISE_P1_P3_VALIDATION.md](ENTERPRISE_P1_P3_VALIDATION.md)
and [ENTERPRISE_NETWORK_VALIDATION.md](ENTERPRISE_NETWORK_VALIDATION.md). This run shows that
the release carrying them is stable under the existing load and change rotation.

## Evidence

- Server output is preserved on Krynox under `~/soak/out/` and `~/soak/run/`. Local copy:
  `local/krynox-check-20261114/` (gitignored).
- `python3 -I scripts/soak/report.py local/krynox-check-20261114/out --strict` exits 0 and
  gives the same report (only the time zone of the first line differs).
- Committed: the [server report](soak-release-20261113-report.log) and
  [checks](soak-release-20261113-checks.json), byte for byte.
- SHA-256 of the local copies: `report.txt` `c8ff90f8…c871`, `checks.json`
  `e66e6fa8…0450`, `samples.csv` `fc2dd4fe…37ec`, `ops.csv` `6acebe4f…68e3`,
  `management.json` `b49e43e8…64fa`, `events.log` `5dbce766…84a5`.
