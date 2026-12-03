#!/usr/bin/env bash
# A Debian/Ubuntu package of a release binary (scripts/build-release.sh) with the systemd unit,
# the logrotate file and the CrowdSec files:
#   scripts/build-deb.sh                 # dist/conduit → dist/conduit_<version>_amd64.deb
#   scripts/build-deb.sh path/to/conduit
# The version is the binary's (`conduit --version`) plus, when its provenance file names the
# commit, +git<commits>.<hash> so that later builds sort later. DEB_VERSION overrides it.
# DEB_OUT sets the output directory (default dist). Needs dpkg-deb, or docker/podman to run it
# in debian:trixie. scripts/deb-check.sh tests the package under systemd.
# Installing it on a host already running conduit hands over gracefully (systemctl reload).
set -euo pipefail
cd "$(dirname "$0")/.."

bin=${1:-dist/conduit}
[ -x "$bin" ] || { echo "no executable $bin (scripts/build-release.sh builds it)" >&2; exit 1; }
prov="${bin}.provenance.json"
sha=$(sha256sum "$bin" | cut -d' ' -f1)
upstream=$("$bin" --version | awk '{print $2}')
if [ -z "${DEB_VERSION:-}" ]; then
  suffix=""
  if [ -f "$prov" ]; then
    read -r psha head dirty < <(python3 -c '
import json, sys
p = json.load(open(sys.argv[1]))
print(p["release_binary_sha256"], p.get("git_head", ""), str(p.get("git_dirty", False)).lower())
' "$prov")
    [ "$psha" = "$sha" ] || { echo "$prov describes another binary" >&2; exit 1; }
    if [ -n "$head" ] && git cat-file -e "$head^{commit}" 2>/dev/null; then
      suffix="+git$(git rev-list --count "$head").${head:0:7}"
      [ "$dirty" = true ] && suffix="$suffix.dirty"
    fi
  fi
  DEB_VERSION="${upstream}${suffix}-1"
fi

root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
pkg="$root/conduit"
install -D -m 0755 "$bin" "$pkg/usr/bin/conduit"
# The unit as shipped in deploy/, with the packaged binary's path.
install -d "$pkg/usr/lib/systemd/system"
sed 's#/usr/local/bin/conduit#/usr/bin/conduit#g; s#^Documentation=.*#Documentation=file:///usr/share/doc/conduit/configuration.md#' \
  deploy/conduit.service > "$pkg/usr/lib/systemd/system/conduit.service"
install -D -m 0644 deploy/conduit.logrotate "$pkg/etc/logrotate.d/conduit"
install -d "$pkg/usr/share/conduit/crowdsec"
install -m 0644 deploy/crowdsec/*.yaml "$pkg/usr/share/conduit/crowdsec/"
doc="$pkg/usr/share/doc/conduit"
install -d "$doc"
install -m 0644 README.md CHANGELOG.md conduit.example.yaml docs/configuration.md "$doc/"
cat LICENSE NOTICE > "$doc/copyright"
gzip -9n -c CHANGELOG.md > "$doc/changelog.gz" && rm "$doc/CHANGELOG.md"

install -d "$pkg/DEBIAN"
install -m 0755 packaging/deb/postinst packaging/deb/prerm packaging/deb/postrm "$pkg/DEBIAN/"
echo /etc/logrotate.d/conduit > "$pkg/DEBIAN/conffiles"
size=$(du -sk --exclude=DEBIAN "$pkg" | cut -f1)
cat > "$pkg/DEBIAN/control" <<CONTROL
Package: conduit
Version: $DEB_VERSION
Architecture: amd64
Maintainer: conduit maintainers <noreply@conduit.invalid>
Installed-Size: $size
Depends: libc6 (>= 2.34), libgcc-s1, passwd
Recommends: logrotate
Section: httpd
Priority: optional
Homepage: https://github.com/fahmikemal/conduit
Description: reverse proxy on Pingora with automatic TLS and a web console
 conduit routes HTTP/1.1, HTTP/2, WebSocket and gRPC by host name to upstream pools, with
 ACME certificates, mTLS, caching, a file server, CrowdSec and an optional web console.
 The systemd unit reloads without dropping connections; installing a newer package on a
 running host does exactly that.
CONTROL
(cd "$pkg" && find . -type f ! -path './DEBIAN/*' -printf '%P\0' | sort -z | xargs -0 md5sum) \
  > "$pkg/DEBIAN/md5sums"

outdir=${DEB_OUT:-dist}
mkdir -p "$outdir"
outdir=$(cd "$outdir" && pwd)
out="$outdir/conduit_${DEB_VERSION}_amd64.deb"
if command -v dpkg-deb >/dev/null 2>&1; then
  dpkg-deb --root-owner-group -Zxz --build "$pkg" "$out" >/dev/null
else
  engine=$(command -v docker || command -v podman) || { echo "need dpkg-deb, docker or podman" >&2; exit 1; }
  "$engine" run --rm --security-opt label=disable -v "$root:/pkg" -v "$outdir:/out" \
    docker.io/library/debian:trixie \
    dpkg-deb --root-owner-group -Zxz --build /pkg/conduit "/out/$(basename "$out")" >/dev/null
fi
echo "$out ($(du -h "$out" | cut -f1), conduit $upstream, binary ${sha:0:8})"
