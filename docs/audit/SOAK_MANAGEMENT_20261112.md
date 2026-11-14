# Krynox management soak: 12–13 November 2026

The first 24-hour run with management on: SQLite store, web console, an admin account and
token, and every configuration change made through management (harness `10f482a`, described
in [`scripts/soak/README.md`](../../scripts/soak/README.md)). **17 of 18 strict checks
passed. "management storage bounded" failed**, and that failure was a real defect in revision
retention, fixed afterwards (below). Everything else matched or beat the previous runs.

## Run

- 12 November 12:23:43 → 13 November 12:24:08 WIB (24.0 h), on Krynox.
- Binary SHA-256 `2a76cb8a2511c90a38f81cfdfbf0c6f4ba8a3da90e4237a2a9eef556cbf7c51e`: PGO
  release with the console, built by `scripts/build-release.sh` (commit `dff5ea1`). It
  predates the enterprise P1–P3 changes (`31d113d`), the console changes (`6a9e067`) and the
  network features (`712e40a`); this run is evidence for that build only.
- Disruptions: 288 configuration changes (72 each of file edit + SIGHUP, API patch + apply,
  CLI `config edit`, API rollback), 143 backend down/up cycles, 24 certificate rotations,
  48 log rotations, two graceful upgrades (both: old process gone, exit after 15.0–15.1 s).

## Results

| | 10–11 Nov | 11–12 Nov (HTTP/2) | **12–13 Nov (management)** |
|---|---|---|---|
| Requests (oha) | 56,153,878 | 82,069,404 | **82,070,124** |
| Failed requests | 68 | 73 | **71** |
| Failures outside a disruption | 0 | 0 | **0** |
| WebSocket errors outside upgrades | 0 | 0 | **0** |
| gRPC errors outside upgrade shutdown | – | 0 | **0** (4 at upgrades) |
| Peak RSS | 49.6 MiB | 57.5 MiB | **67.2 MiB** |
| Last process | – | 17.9 h, −0.76 MiB/h | **17.9 h, +0.04 MiB/h** |
| FDs | median 167 | 197–214 | **202–226** |
| Panics, dead-process samples, dropped log lines, lost reuse | 0 | 0 | **0** |

- The 71 failures: 1 (h1) and 32 (h2) "operation was canceled" in the two upgrade windows,
  38 POST 502 in backend-flap windows. 2,752 oha window-deadline cancellations are counted
  apart, as before.
- The higher RSS (about +10 MiB over the HTTP/2 run) comes with management, the console and
  its one-hour summary ring; it is flat within each process (+0.28, +0.06 and +0.04 MiB/h).
- Management: all 288 changes applied, 216 operations active and none left unfinished; median
  0.04 s (worst 0.27 s) from the change until it ran. The console poller got 39,709 answers
  without a failure, signing in again once when its session ended. Audit: 293 records.
  Database after the run 680 KiB, WAL 4,031 KiB, `integrity_check` ok.
- conduit log: 996 INFO, 1,243 WARN, 40 ERROR (38 upstream write errors in flap windows, two
  `transfer_fd` waits at the upgrades, as in the previous run); no panic.

## Defect: revision retention kept every copy of the running text

The check allows the newest `revision_retention` (200) revisions to keep their YAML, plus
those made since the last hourly pass. From hour 17 the count of kept revisions rose past it,
to 250 at the end (671 samples over the bound).

Cause: `Store::prune` also kept every older revision whose SHA-256 equalled the newest's, "the
running configuration". The soak's changes alternate between two texts (an edit, then its
rollback), and the hourly pass ran when the same one was newest, so half of all revisions
were exempt. The server log shows it: each pass removed 6 contents of the 12 revisions made
in the hour. The copied database confirms it: 2 distinct texts in 289 revisions, and 50
revisions older than the newest 200 still holding their YAML, all with the text the newest
had at the last pass. Growth was without bound in any configuration that comes back to an
earlier text (a maintenance switch, edit and rollback).

The exemption protected nothing: a revision is recorded once its file is written (and at
startup when the file changed), so the running configuration is always the newest revision,
which retention keeps anyway. The clause is removed; retention now keeps exactly the newest
`revision_retention` texts. The new unit test
`retention_is_bounded_when_a_configuration_comes_back` alternates two texts over 100
revisions with a pass every seven and expects exactly `min(n, 10)` kept; with the old clause
restored it fails. An existing database is trimmed on its next pass.

## Evidence

- Server output is preserved on Krynox under `~/soak/out/` and `~/soak/run/`. Local copy:
  `local/krynox-check-20261113/` (gitignored), including a read-only copy of the database.
- `python3 -I scripts/soak/report.py local/krynox-check-20261113/out --strict` gives the same
  report (only the time zone of the first line differs) and fails on the same check.
- Committed: the [server report](soak-management-report.log) and
  [checks](soak-management-checks.json), byte for byte.
- SHA-256 of the local copies: `report.txt` `7bb8c291…0a4f`, `checks.json`
  `3c1abd08…0192`, `samples.csv` `99ad7b1f…f6db`, `ops.csv` `9b8a79f7…a108`,
  `management.json` `56e764dc…5a2b`, `events.log` `5bdee423…ebc4`, `management.db`
  `1376ae7d…be1f`.

## Next

A release of the current tree (this fix, P1–P3, the console changes and the network
features), SHA-256 `02e7e13178bec668a0457c545efd27da2c18daea88f465ad050927b1d1219842`, PGO,
default + console, its provenance matching all 66 source files, passed the seven-minute smoke
with 18 of 18 checks and started its 24-hour run on Krynox on 13 November 2026 at 14:03 WIB.
"management storage bounded" has to pass there; this harness does not exercise P1–P3 or the
network features.

That run was stopped after 1 h 47 min in favour of the release of `6aa3fc8` (which adds
per-site `real_ip` and `headers` with `match`); its 24-hour run passed all 18 checks:
[SOAK_RELEASE_20261113.md](SOAK_RELEASE_20261113.md).
