# Native release soak on a disposable host

The expanded harness covers HTTP/1, HTTPS and frontend HTTP/2, native upstream h2c and
TLS HTTP/2, WebSocket, bidirectional gRPC over both H2 transports, and the security/traffic
plugins (`bots`, `rate_limit`, `block_exploits`, `crowdsec` LAPI + AppSec). Eight oha streams
supply about 950 requests/s, plus WebSocket, verified gRPC messages, and continuous plugin
allow/log/block probes against local fixtures. Origins and clients
listen/connect only on loopback. The host needs nginx with the `http2` directive (1.25.1+),
Python 3.12+, OpenSSL, nftables, systemd and passwordless sudo for the named test unit/table.

Management runs as an operator would use it: the SQLite store, the web console and an admin
account and token, all in the run directory. Every configuration change goes through it and
a console tab polls the API for the whole run, so the binary must include the console
(`scripts/build-release.sh` does).

## Prepare the artifacts

Build the release with `scripts/build-release.sh` (docker buildx or podman), which writes
`dist/conduit` and `dist/conduit.provenance.json`, or select a previously validated release
whose source hashes match the checkout. Supply its provenance where available:

```sh
scripts/build-release.sh
uv pip install --target local/soak-python -r scripts/soak/requirements.txt
SOAK_BIN=/absolute/path/to/release/conduit \
OHA_BIN=/absolute/path/to/oha \
SOAK_PYTHON_LIB="$PWD/local/soak-python" \
SOAK_RELEASE_PROVENANCE=/absolute/path/to/release-provenance.json \
scripts/soak/deploy.sh HOST 24
```

`SOAK_RELEASE_PROVENANCE` is optional for general use; when supplied it must contain
`release_binary_sha256` and `source_sha256` and they are checked before staging. The test
uses self-signed, disposable fixture certificates; verification is disabled only for those
loopback fixture connections. Do not reuse those TLS settings as production configuration.

## Run it on this machine

`scripts/soak/local.sh` runs the same harness here, in a podman container built from
[`Containerfile`](Containerfile) (Debian trixie: nginx 1.26, Python 3.13, nftables, sudo for
`nft` only). The container has its own network namespace, so the fixture ports and the
`inet soak` table never touch the machine's. It needs rootless podman and `NET_ADMIN` in the
container, nothing else. The run directory must be new and an absolute path:

```sh
podman build -t conduit-soak-host:trixie -f scripts/soak/Containerfile scripts/soak
SOAK_SCALE=40 SOAK_SECONDS=420 SOAK_UPGRADE_AT='1 3' \
OHA_BIN=/absolute/path/to/oha SOAK_PYTHON_LIB="$PWD/local/soak-python" \
scripts/soak/local.sh "$PWD/local/soak-$(date +%Y%m%d-%H%M)"
```

`SOAK_BIN` defaults to `dist/conduit`. The results are in `RUNDIR/out` (`report.txt`,
`checks.json`), as on a host. Since the 24-hour host (Krynox) was retired on 23 November
2026, a release passes this seven-minute run before it goes to production; there is no
24-hour run any more. Records: [`docs/audit/SOAK_LOCAL_20261127.md`](../../docs/audit/SOAK_LOCAL_20261127.md).

## Smoke before the full run

Use the same binaries/dependencies with the following settings for a seven-minute smoke:

```sh
SOAK_SCALE=40 SOAK_SECONDS=420 SOAK_UPGRADE_AT='1 3' \
SOAK_BIN=/absolute/path/to/release/conduit OHA_BIN=/absolute/path/to/oha \
SOAK_PYTHON_LIB="$PWD/local/soak-python" scripts/soak/deploy.sh HOST 24
```

Run the focused client regressions before deploying:

```sh
SOAK_PYTHON_LIB="$PWD/local/soak-python" python3 scripts/soak/test_grpc.py -v
```

Wait for completion, inspect `~/soak/out/report.txt` and require `checks.json` to pass.
Then invoke the full command without the smoke overrides. Default upgrades occur around
hours 2 and 6, leaving the final process running about 18 hours to reveal resource growth.
The `hours=24` field in the smoke start event is overridden by `target_seconds=420`.

Deployment refuses to replace an active run, rejects incomplete output, checks fixture ports,
and stages/verifies a hashed bundle before starting. Completed `out/`, `run/` and previous
input binaries/scripts are preserved under a unique `~/soak/archive/run-*` directory. Only
the disposable fixture processes and dedicated `inet soak` nftables table are cleaned up.
The deployer does not stop an unrelated nginx system service or replace global Python packages.

## What is checked

- HTTP/2 origins return their observed `$server_protocol`; probes require `HTTP/2.0`.
- gRPC clients use TLS HTTP/2 to conduit and validate payload hashes/order, 2 MiB framed
  messages, responses before request EOF, and grpc-status 0/7 trailers. Both cleartext and
  TLS upstream paths are used. The fixture uses the pinned pure-Python hyper-h2 stack.
  The client reconnects on GOAWAY, including when a shutdown PING shares the TCP read;
  these interrupted RPCs count as errors and are accepted only in upgrade windows.
- Long-lived WebSockets end with a completed close handshake: the client reads the close
  answer before closing its socket, so the end of a run leaves no client reset in conduit's
  access log (until 12 November 2026 one could appear as a `ReadError` on a plain-HTTP
  connection), and an unanswered close counts as an error.
- Configuration changes alternate upstream stream limits 32/64 while existing streams remain
  active. Every five minutes one goes through management, in turn: the file edited in place
  plus SIGHUP (recorded as an `external` revision), API patch + apply with the token, CLI
  `conduit manage config edit`, and API rollback to the previous revision. Each waits until
  conduit runs it; `ops.csv` records the operation, its state and the seconds it took.
- A console tab (`manage.py poll`) signs in with a password and polls `/status` with ETag,
  the traffic summary, the configuration, revisions, audit and the session, the security
  endpoints (`/security/{decisions,threats,limits,bots,whitelist}`), and loads the
  console page and its assets; an ended session signs in again.
- Plugin checks (`plugins.py server` + `plugins.py client`) run a local mock CrowdSec LAPI
  and AppSec WAF alongside continuous HTTP/HTTPS probes covering `bots` (allow, log, block,
  missing UA, fake search-engine PTR rejection), `rate_limit` (enforce with `Retry-After` and
  `block_for` expiry recovery, plus `mode: log`), `block_exploits` (traversal, SQLi, XSS,
  RCE, dotfiles enforce, benign false-positive guard, and `mode: log`), and `crowdsec`
  (static IP + CIDR captcha decisions, dynamic ban/unban delta sync via `/security/{ban,unban}`,
  whitelist updates, and AppSec GET/POST allow/block). The baseline `web` site also runs with
  `crowdsec`, `bots`, `block_exploits`, and `rate_limit` (`mode: log`) enabled under oha load.
- Every 30 s the samples also record the management database: file and WAL size, revisions
  and how many keep their YAML, audit records, sessions and operations not active. After the
  run, `management.json` holds the closed database's operations by state, revisions by source,
  audit by action and an integrity check.
- Backend resets, reloads, certificate/log rotation and graceful upgrades run periodically.
- CSV records process RSS/FD/threads, protocol probes and certificate fingerprints.
- The report separates oha window-deadline cancellations from request failures and correlates
  observed failures with injected disruptions. This correlation is not universal causal proof.
- `report.py OUT_DIR --strict` produces `checks.json` and fails on missing streams/results,
  panic/dead samples, log-drop/reuse-loss counters, unexpected gRPC/probe/plugin failures,
  missing certificate-rotation evidence, or any unexercised/misbehaving plugin (`bots`,
  `rate_limit`, `block_exploits`, `crowdsec` LAPI + AppSec). Payload/format mismatches are not
  accepted as upgrade errors.
  For management it also fails when a change did not reach its running state, an operation in
  the database is not `active`, a file edit was not recorded as a revision, a console request
  failed outside an upgrade window, more revisions keep their YAML than the retention allows
  (the newest `revision_retention`, plus those made since the hourly pass), the database or
  its WAL exceeded 16 MiB, or the integrity check is not `ok`. The smoke uses a retention of
  10 so that it runs; the full run uses the default 200.

The proxy data path is unchanged by these test tools. A completed run is workload-specific
stability evidence, not proof of no leaks or an availability SLA. Inspect raw results and the
per-process trend; aggregate medians across restarts can hide growth within one process.

## Read results

```sh
ssh HOST systemctl status conduit-soak
ssh HOST cat soak/out/report.txt
ssh HOST cat soak/out/checks.json
python3 -I scripts/soak/report.py /path/to/copied/out --strict
```

The server unit is transient and may disappear after successful completion; the end marker,
final report/checks and systemd journal together establish the outcome. `run-manifest.json`
records artifact/dependency hashes, source revision, release provenance and environment.
