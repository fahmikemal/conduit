#!/usr/bin/env bash
# Builds the web console into console/dist (embedded by `cargo build --features console`).
# Needs Bun or Node (npm) at build time only. Fails when the size budget is exceeded: the
# JS + CSS every page loads (what index.html names) at most 200 KiB gzip, each chunk loaded
# later (the configuration editor) at most 150 KiB gzip, fonts at most 120 KiB.
set -euo pipefail
cd "$(dirname "$0")/../console"

if command -v bun >/dev/null 2>&1; then
  bun install --frozen-lockfile
  run() { bunx "$@"; }
else
  npm ci
  run() { npx --no-install "$@"; }
fi

run svelte-check --tsconfig ./tsconfig.json --fail-on-warnings
if command -v bun >/dev/null 2>&1; then bun test tests/; fi
rm -rf dist
run vite build

# Precompressed copies for clients that accept gzip; build.rs embeds both.
find dist -type f \( -name '*.js' -o -name '*.css' -o -name '*.html' -o -name '*.svg' \) \
  -exec gzip -9 -k -n {} \;

gz_size() { gzip -9 -n -c "$1" | wc -c; }
primary=0
lazy=0
lazy_max=0
for f in dist/assets/*.js dist/assets/*.css; do
  [ -e "$f" ] || continue
  n=$(gz_size "$f")
  if grep -q "assets/$(basename "$f")" dist/index.html; then
    primary=$((primary + n))
  else
    lazy=$((lazy + n))
    [ "$n" -le "$lazy_max" ] || lazy_max=$n
  fi
done
fonts=0
for f in dist/assets/*.woff2; do
  [ -e "$f" ] && fonts=$((fonts + $(wc -c < "$f")))
done
printf 'console budget: first load %d KiB gzip (max 200), later chunks %d KiB, largest %d KiB (max 150), fonts %d KiB (max 120)\n' \
  $((primary / 1024)) $((lazy / 1024)) $((lazy_max / 1024)) $((fonts / 1024))
[ "$primary" -le $((200 * 1024)) ] || { echo "first-load JS+CSS over budget" >&2; exit 1; }
[ "$lazy_max" -le $((150 * 1024)) ] || { echo "a later chunk is over budget" >&2; exit 1; }
[ "$fonts" -le $((120 * 1024)) ] || { echo "fonts over budget" >&2; exit 1; }
