#!/usr/bin/env bash
# Builds the web console into console/dist (embedded by `cargo build --features console`).
# Needs Bun or Node (npm) at build time only. Fails when the size budget is exceeded:
# primary JS + CSS at most 200 KiB gzip, fonts at most 120 KiB.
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
for f in dist/assets/*.js dist/assets/*.css; do
  [ -e "$f" ] && primary=$((primary + $(gz_size "$f")))
done
fonts=0
for f in dist/assets/*.woff2; do
  [ -e "$f" ] && fonts=$((fonts + $(wc -c < "$f")))
done
printf 'console budget: JS+CSS %d KiB gzip (max 200), fonts %d KiB (max 120)\n' \
  $((primary / 1024)) $((fonts / 1024))
[ "$primary" -le $((200 * 1024)) ] || { echo "JS+CSS over budget" >&2; exit 1; }
[ "$fonts" -le $((120 * 1024)) ] || { echo "fonts over budget" >&2; exit 1; }
