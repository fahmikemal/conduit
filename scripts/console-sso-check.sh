#!/usr/bin/env bash
# Single sign-on against real providers: for each of ZITADEL and Authentik, start it in
# podman (scripts/oidc-providers.py), start a demo conduit using it, and run
# console/e2e/sso.mjs in Chrome and (when installed) Firefox. Everything is removed after.
#
#   CHROME_PATH=/path/to/chrome scripts/console-sso-check.sh [zitadel] [authentik]
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
: "${CHROME_PATH:?set CHROME_PATH to a Chromium or Chrome binary}"
node=${NODE:-node}
providers=("$@")
[ ${#providers[@]} -gt 0 ] || providers=(zitadel authentik)
firefox=${FIREFOX_PATH:-$(command -v firefox || true)}
out=${CONSOLE_SHOTS:-$root/console/e2e/shots}/sso
failed=()
for p in "${providers[@]}"; do
  d=$(mktemp -d -t "conduit-sso-$p.XXXXXX")
  cleanup() { "$root"/scripts/console-demo.sh stop "$d" >/dev/null 2>&1 || true; python3 "$root"/scripts/oidc-providers.py down "$p" || true; }
  trap cleanup EXIT
  echo "== $p"
  python3 "$root"/scripts/oidc-providers.py up "$p" "$d"
  "$root"/scripts/console-demo.sh "$d" >/dev/null
  (cd "$root"/console && "$node" e2e/sso.mjs http://127.0.0.1:18490 "$d" "$out") || failed+=("$p (chrome)")
  if [ -n "$firefox" ]; then
    (cd "$root"/console && FIREFOX_PATH=$firefox CONSOLE_BROWSER=firefox "$node" e2e/sso.mjs http://127.0.0.1:18490 "$d" "$out") || failed+=("$p (firefox)")
  fi
  cleanup
  trap - EXIT
done
if [ ${#failed[@]} -gt 0 ]; then
  printf 'FAILED: %s\n' "${failed[@]}" >&2
  exit 1
fi
echo "single sign-on passed: ${providers[*]}"
