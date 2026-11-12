#!/usr/bin/env bash
# Every console check against a real conduit (a demo in a temporary directory), in a browser:
# the end-to-end flows, the sweep of every screen (errors, CSP, overflow, axe-core) and the
# visual comparison; the flows and the sweep in Firefox too when it is installed. (Unit tests
# and the type check run with `bun test` and `bun run check` in console/.)
# Exits non-zero when anything fails.
#
#   CHROME_PATH=/path/to/chrome scripts/console-check.sh
#   FIREFOX_PATH=…                 Firefox to use (default: firefox on PATH, skipped if none)
#   CONSOLE_VISUAL=update          write the visual baselines instead of comparing
#   CONSOLE_VISUAL_PLATFORM=name   the baseline set (default: local)
#   CONSOLE_SHOTS=dir              screenshots and differences (default: console/e2e/shots)
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
: "${CHROME_PATH:?set CHROME_PATH to a Chromium or Chrome binary}"
node=${NODE:-node}
d=$(mktemp -d -t conduit-console-check.XXXXXX)
trap '"$root"/scripts/console-demo.sh stop "$d" >/dev/null 2>&1 || true' EXIT
"$root"/scripts/console-demo.sh "$d"
base=http://127.0.0.1:18490
out=${CONSOLE_SHOTS:-$root/console/e2e/shots}
export CONSOLE_STATE=$d
cd "$root"/console
failed=()
run() { # name command...
  echo "== $1"
  if ! "${@:2}"; then failed+=("$1"); fi
}
run "flows (chrome)" "$node" e2e/flows.mjs "$base" "$out/flows"
run "screens (chrome)" "$node" e2e/capture.mjs "$base" "$out/screens"
run "visual (chrome)" "$node" e2e/visual.mjs "${CONSOLE_VISUAL:-compare}" "$base" "$out/visual"
firefox=${FIREFOX_PATH:-$(command -v firefox || true)}
if [ -n "$firefox" ]; then
  export FIREFOX_PATH=$firefox
  run "flows (firefox)" env CONSOLE_BROWSER=firefox "$node" e2e/flows.mjs "$base" "$out/flows-firefox"
  run "screens (firefox)" env CONSOLE_BROWSER=firefox "$node" e2e/capture.mjs "$base" "$out/screens"
else
  echo "== firefox not found: skipped"
fi
if [ ${#failed[@]} -gt 0 ]; then
  printf 'FAILED: %s\n' "${failed[@]}" >&2
  exit 1
fi
echo "all console checks passed"
