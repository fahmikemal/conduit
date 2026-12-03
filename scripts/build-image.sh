#!/usr/bin/env bash
# A container image of a release binary (scripts/build-release.sh):
#   scripts/build-image.sh                     # dist/conduit → conduit:<version>, conduit:latest
#   scripts/build-image.sh path/to/conduit
#   IMAGE=registry.example/conduit scripts/build-image.sh
# Run it:
#   docker run -d --name conduit -p 80:80 -p 443:443 \
#     -v /etc/conduit:/etc/conduit:ro -v conduit-state:/var/lib/conduit conduit:latest
set -euo pipefail
cd "$(dirname "$0")/.."
bin=${1:-dist/conduit}
[ -x "$bin" ] || { echo "no executable $bin (scripts/build-release.sh builds it)" >&2; exit 1; }
image=${IMAGE:-conduit}
version=$("$bin" --version | awk '{print $2}')
engine=$(command -v docker || command -v podman) || { echo "need docker or podman" >&2; exit 1; }
ctx=$(mktemp -d)
trap 'rm -rf "$ctx"' EXIT
cp "$bin" "$ctx/conduit"
cp packaging/container/Containerfile conduit.example.yaml LICENSE NOTICE "$ctx/"
sha=$(sha256sum "$bin" | cut -c1-8)
"$engine" build -q -f "$ctx/Containerfile" \
  --label org.opencontainers.image.version="$version" \
  --label org.opencontainers.image.revision="$sha" \
  --label org.opencontainers.image.source=https://github.com/fahmikemal/conduit \
  -t "$image:$version" -t "$image:latest" "$ctx" >/dev/null
echo "$image:$version ($image:latest), binary $sha"
