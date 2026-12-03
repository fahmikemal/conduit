#!/usr/bin/env bash
# Idempotently apply conduit's checked-in patches over the pinned Pingora submodule:
# - pingora-h2-reuse.patch: the HTTP/2 pool fix;
# - pingora-pre-handshake-plaintext.patch: the pre-TLS callback (PROXY protocol) also runs on
#   plaintext endpoints;
# - pingora-compression-flush.patch: compressed responses are flushed after every body chunk,
#   so streams (Server-Sent Events, chunked HTML, long polling) are not held in the encoder;
# - pingora-h1-header-timeout.patch: HttpServerOptions::h1_header_timeout, the HTTP/1 header
#   timeout (nginx's client_header_timeout) apart from the body's read timeout;
# - pingora-h1-upgrade-body-race.patch: keeps upgraded HTTP/1.1 tunnels open when a pre-upgrade
#   body-end task reaches send_body_to1 after upstream 101 Switching Protocols;
# - pingora-idle-reuse-kernel-check.patch: peeks idle Unix sockets directly so peer close or
#   unexpected data is detected even before the owning worker runtime polls its epoll reactor;
# - pingora-h1-empty-body-end.patch: an HTTP/2 client's empty end of a request body only ends
#   the HTTP/1 upstream body (no WARN, no second last chunk); a failed client H2 handshake is
#   logged at debug.
# - pingora-request-body-buffer.patch: Session::set_buffered_request_body, a request body the
#   application read before choosing the upstream, sent first on every attempt (conduit's
#   request_buffering).
# - pingora-h2-websocket.patch: WebSocket over HTTP/2 (RFC 8441) to HTTP/1.1 upstreams: an
#   extended CONNECT is an upgrade, its upstream 101 goes out as 200 (listen.h2_websocket).
set -euo pipefail
cd "$(dirname "$0")/.."

tree=vendor/pingora
if [ ! -f "$tree/pingora-core/src/connectors/http/v2.rs" ]; then
  echo 'Pingora source missing; run git submodule update --init --recursive.' >&2
  exit 1
fi
patches=(
  vendor/pingora-h2-reuse.patch vendor/pingora-pre-handshake-plaintext.patch
  vendor/pingora-compression-flush.patch vendor/pingora-h1-header-timeout.patch
  vendor/pingora-h1-upgrade-body-race.patch vendor/pingora-idle-reuse-kernel-check.patch
  vendor/pingora-h1-empty-body-end.patch vendor/pingora-request-body-buffer.patch
  vendor/pingora-h2-websocket.patch
)

# Whether the whole series is already applied: undone last patch first, on a copy of the
# files it touches, it gives back the submodule's own files exactly. Applied patches cannot
# be checked one at a time: once a later patch changes lines an earlier one uses as context
# (pingora-h1-empty-body-end over pingora-h1-upgrade-body-race), the earlier one no longer
# reverses on its own.
series_applied() (
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  files=$(sed -n 's|^+++ b/||p' "${patches[@]}" | sort -u)
  for f in $files; do
    [ -f "$tree/$f" ] || exit 1
    mkdir -p "$tmp/$(dirname "$f")"
    cp "$tree/$f" "$tmp/$f"
  done
  for ((i = ${#patches[@]} - 1; i >= 0; i--)); do
    patch --batch --reverse --silent --no-backup-if-mismatch -p1 -d "$tmp" \
      < "${patches[$i]}" >/dev/null 2>&1 || exit 1
  done
  # Without git metadata (the release build's container copy drops vendor/**/.git), the whole
  # series reversing cleanly, last patch first, is the evidence.
  git -C "$tree" rev-parse --git-dir >/dev/null 2>&1 || exit 0
  for f in $files; do
    if git -C "$tree" cat-file -e "HEAD:$f" 2>/dev/null; then
      git -C "$tree" show "HEAD:$f" | cmp -s - "$tmp/$f" || exit 1
    elif [ -s "$tmp/$f" ]; then
      exit 1
    fi
  done
)

if series_applied; then
  exit 0 # Already prepared.
fi
for p in "${patches[@]}"; do
  if patch --batch --forward --dry-run -p1 -d "$tree" < "$p" >/dev/null 2>&1; then
    patch --batch --forward -p1 -d "$tree" < "$p"
  # --force, not --batch: --batch takes a patch that looks reversed as reversed and would call
  # a patch applied to only some of its files "already applied".
  elif patch --force --reverse --dry-run -p1 -d "$tree" < "$p" >/dev/null 2>&1; then
    : # Already applied.
  else
    echo "Pingora patch $p does not match this source; inspect it." >&2
    exit 1
  fi
done
