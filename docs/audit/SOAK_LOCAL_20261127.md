# Local release soaks: 23 and 27 November 2026

Krynox, the disposable host the 24-hour soaks ran on, was retired on 23 November 2026. The
24-hour run of release `8d3444b8` (`3614292`), started on 16 November, was never read back
and is **not a result**. Since then a release passes the seven-minute run of the same harness
on the build machine, in a container ([`scripts/soak/local.sh`](../../scripts/soak/local.sh),
described in [`scripts/soak/README.md`](../../scripts/soak/README.md#run-it-on-this-machine)),
before it is installed on the production gateway with a graceful upgrade. Both releases below
passed **all 18 strict checks**.

These are seven-minute runs. They exercise reloads, management changes, backend failures,
certificate and log rotation and two graceful upgrades under load, but they are too short to
show slow growth. The last 24-hour result is still the one for `df9ed56`
([SOAK_RELEASE_20261115.md](SOAK_RELEASE_20261115.md)). The harness configures no plugins,
so it does not exercise the features these releases add (Security page, `rate_limit`
`mode`/`block_for`, `bots`); their own tests do.

## Releases

| | `0d69c60e` | `c692f473` |
|---|---|---|
| Source | `5da4b90`, clean tree | `5da4b90` plus the Security page work below, uncommitted |
| Binary SHA-256 | `0d69c60e1b5156aa72ce2f84f6c9a7b8ba0b6d6a8f1399902facfe903ad4e215` | `c692f47330e5ee0659a433e747b7f76623ffb4c50e0e415c10eb2469334da60d` |
| Features | default + console | default + console |
| Run | 23 Nov 06:21:38 → 06:29:03 UTC | 26 Nov 18:15:56 → 18:23:21 UTC |
| Production gateway | 23 Nov 13:31 WIB, graceful upgrade | 27 Nov 01:24 WIB, graceful upgrade |

`c692f473` adds, on top of `5da4b90`: the console's Security › Rate limiting and Bots tabs;
`mode: log` and `block_for` on `rate_limit`, `mode: log` on `concurrency`; the `bots` plugin
with reverse-DNS checks of search engines (PTR lookups in `dns.rs`); the management endpoints
`GET /security/limits` and `GET /security/bots`; the `conduit_limit_logged_total` and
`conduit_bots_requests_total` metrics. Built by `scripts/build-release.sh` (PGO); the
provenance records every source file's hash, and they still match the tree this record was
written from.

## Results

| | `0d69c60e` | `c692f473` |
|---|---|---|
| Requests (oha, 8 streams) | 372,848 | 372,848 |
| Failed requests | 30 | 44 |
| Failures outside a disruption | **0** | **0** |
| WebSocket echoes (long-lived) | 16,720, 80 reconnects at upgrades | 16,720, 80 reconnects at upgrades |
| WebSocket errors outside upgrades | 0 | 0 |
| gRPC errors outside upgrade shutdown | 0 | 0 |
| Management changes / operations not active | 60 / 0 | 60 / 0 |
| Console polling, failed | 0 of 195 | 0 of 195 |
| Peak RSS | 57.2 MB | 61.2 MB |
| FDs | up to 224 | up to 224 |
| Panics, dead-process samples, dropped log lines, lost reuse | 0 | 0 |
| Strict checks | **18/18** | **18/18** |

Every failure was in a window with a backend flap or an upgrade. For `c692f473`: 32 HTTP/2,
1 h2c and 1 HTTP/1 requests that oha had not sent when the old process sent GOAWAY
("operation was canceled"), and 10 POSTs answered 502 when their backend was reset mid-body
(a POST whose body was sent is not retried). Both upgrades were served by the new process
and the old process exited 15.0 s after SIGQUIT. Disruptions in each run: 60 reloads
(15 each of file edit + SIGHUP, API patch + apply, CLI `config edit`, API rollback),
54 backend flaps, 5 certificate rotations, 9 log rotations, 2 upgrades.

The production upgrade to `c692f473` was watched by a probe across the handover: 1,866
requests, none failed; the old process exited 66 s after the reload.

The runner itself was checked once more after it moved into the repository
(`scripts/soak/local.sh`, 27 November 13:51 UTC, the same `c692f473` binary): 372,848
requests, 28 failures all in flap or upgrade windows, peak RSS 60.7 MB, 18 of 18 checks.

## Evidence

- `c692f473`: [checks](soak-local-20261127-checks.json), [report](soak-local-20261127-report.log).
- `c692f473` with `scripts/soak/local.sh`: [checks](soak-local-20261127-runner-checks.json).
- `0d69c60e`: [checks](soak-local-20261123-checks.json), [report](soak-local-20261123-report.log).
- Full run directories (samples, oha JSON, logs, management database) stay on the build
  machine under `local/soak-local-*`, which is not in Git.
