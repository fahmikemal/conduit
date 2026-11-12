# Krynox soak revalidation — 11 November 2026

The previous 24-hour run completed. Its binary predates the current HTTP/2-upstream
release, so it is evidence for the older HTTP/1-upstream implementation. The following
24-hour run used the latest validated release binary and the expanded native harness
described in
[`scripts/soak/README.md`](../../scripts/soak/README.md).

## Completed older run

- Start/end: 10 November 00:47:50 → 11 November 00:48:09 WIB; 86,419 seconds.
- Binary SHA-256: `a0009745671b39d671a6e20d66f82bb6da18ede83eacf5921113b0c5057f8fbd`.
- 56,153,878 requests, excluding 2,476 separate oha window-deadline cancellations.
  There were 68 failures: 34 POST 502s in backend-reset windows and 34 transport errors
  in upgrade windows. No failure window lacked a scheduled disruption. Event-window
  correlation supports attribution but does not prove every transport error's cause.
- 3,449,000 long-lived WebSocket echoes; 80 reconnects during two upgrades and zero
  outside those windows. 172,449 short WebSocket sessions had zero failures.
- 288 reloads, 24 certificate rotations, 143 backend-down/up cycles, 48 log rotations
  and two successful upgrades. No panic, dead-process sample, log-drop counter or
  upstream-reuse-loss counter was observed.
- Peak proxy RSS 49.58 MiB; median FD 167 and threads 12; final drained FD 53. The last
  process ran nearly 18 hours with bounded resources under this workload. This does
  not establish a universal absence of leaks or an availability SLA.
- Independent recomputation matches request/resource/failure results. The final stderr
  snapshot contains 23 additional INFO shutdown lines written after the server report.

The complete server output, runtime files and original inputs are preserved in
`~/soak/archive/run-20261110T180805Z/`. The local raw snapshot is in
`local/krynox-check-20261111/final/`; the committed [analysis JSON](soak-previous-analysis.json)
and [server report](soak-previous-report.log) retain metrics and evidence hashes.

## Latest release and harness checks

Latest release SHA-256:
`474e0cbf143e0abbda86f1ff6ae42c9a2bfc13ed309f515d86dae381a7a41429`.
The binary and application/build source hashes match
[the release provenance](http2-validation.json). Application sources are unchanged from
the validated HTTP/2 implementation; later revisions changed documentation and test tools.

- Five HTTP/2 release E2E cases passed again; the separate two-minute H2 load case was
  not selected in this rerun. The full application suite was not rerun during this
  harness-only change; its earlier results remain in [the H2 report](HTTP2_UPSTREAM_VALIDATION.md).
- Runtime audit closure checks passed again against this release.
- Local gRPC preflight through the release verified 388 messages, including 194 messages
  of 2 MiB, 97 completed bidirectional RPCs, 97 responses before request EOF and 13
  status-7 trailers, with zero client errors.
- Two focused fixture regressions passed: coalesced GOAWAY/PING preserves the GOAWAY
  event; corrupted echo payloads still raise a validation failure.
- Strict-report negative checks reject protocol errors and payload corruption even inside
  upgrade windows, and reject an HTTP/1 protocol-probe result. Typed shutdown errors in
  upgrade windows remain separately counted. An active-run deployment attempt was rejected.

The first seven-minute smoke exposed a fixture-client parsing issue: hyper-h2 parsed a
shutdown PING after GOAWAY closed its state machine, masking the GOAWAY event with a
`ProtocolError`. The client now passes one complete HTTP/2 frame at a time to hyper-h2,
handles GOAWAY immediately and reconnects. The strict classifier was not relaxed to
accept protocol/payload errors. Interrupted RPCs remain counted as errors; this fixture
does not claim uninterrupted gRPC stream draining across an upgrade.

## Expanded smoke outcome

The final smoke result and evidence hashes are recorded in
[soak-validation.json](soak-validation.json), with the raw summary in
[soak-smoke-report.log](soak-smoke-report.log). It uses the same release, pinned fixture
dependencies and eight load streams as the 24-hour release run below. Event intervals are scaled
by 40, the traffic duration is 420 seconds, and two graceful upgrades are exercised.

## Completed release run (11–12 November)

The 24-hour run of the latest release completed and passed every strict check
([checks](soak-release-checks.json), [server report](soak-release-report.log),
[independent analysis](soak-release-analysis.json)). The report was recomputed locally from
a copy of the output with `report.py --strict` (identical) and with the independent analysis
script used for the previous run; the committed checks and report match the server's copies
by SHA-256.

- Start/end: 11 November 01:30:22 → 12 November 01:30:51 WIB; release SHA-256
  `474e0cbf143e0abb…` as above.
- 288 reloads, 286 backend flaps, 24 certificate rotations, 48 log rotations and two
  upgrades (old process gone after 15.1 s each). 2,852 samples, none of a dead process; no
  panic, dropped access-log line or lost upstream reuse.
- 82,069,404 requests over eight oha streams, excluding 2,533 window-deadline cancellations.
  73 failures, all inside a disruption window: 37 POST 502s and 2 others in backend-flap
  windows, 34 `operation was canceled` in upgrade windows; none in a window without a
  disruption.
- gRPC: 3,818 RPCs, 343,660 verified messages (2,862 of 2 MiB, 6.35 GB), 3,818 responses
  before request EOF, 546 status-7 trailers; 4 errors, all at upgrade shutdown; zero origin
  protocol errors. 2,852 HTTP/2 protocol probes without an unexpected failure; 25 certificate
  fingerprints.
- WebSocket: 3,448,720 echoes on 40 long-lived connections with 80 reconnects, all during the
  two upgrades; 172,436 short-lived sessions without a failure.
- Peak proxy RSS 57.5 MiB (higher than the previous run's 49.6 MiB, with HTTP/2, h2c and
  gRPC load added); median FDs 207, threads 12. The last process ran 17.9 hours with an RSS
  trend of −0.76 MiB/h (51.7 MiB in its first warm hour, 41.0 MiB in its last) and FDs
  197–214. As before, this is workload-specific evidence, not proof of the absence of leaks.

Two log entries outside the failure counts were traced:

- One access-log line `ws 101 ReadError` with no disruption. All 40 long-lived WebSockets
  closed together at the end of the load (18:30:21 UTC, each 17.88 h old); 39 closed cleanly
  and one plain-HTTP connection logged a client-side read error (conduit logs no error line
  for client-side errors, and none was logged). The test client closed its socket without
  reading the close answer; when that answer arrived inside asyncio's close gap the client's
  kernel sent a reset instead of FIN. A local reproduction gave the same signature (100 of
  100 plain-HTTP closes) and none after the fix: `ws.py` now completes the close handshake,
  counts an unanswered close as an error, and exits promptly at the end of a run.
- One `WARN … Upstream H2Error … connection error received: not a result of an error,
  tries: 1, retry: true` for the HTTP/2-over-TLS origin, 10 s after a reload. That is a
  GOAWAY with NO_ERROR from nginx, which pingora retries on another connection and logs at
  WARN only when it retries (a final failure is logged at ERROR; there was none). The oha
  window containing it has 45,001 responses, all 200, and no h2tls request appears among the
  access-log errors. nginx runs with its default `keepalive_requests 1000`, which sends such
  GOAWAYs routinely; its exact trigger was not logged.

The output stays on Krynox in `~/soak/out/` until the next deployment archives it; a local
copy is in `local/krynox-check-20261112/final/`.
