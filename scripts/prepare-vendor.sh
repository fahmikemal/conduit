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
set -euo pipefail
cd "$(dirname "$0")/.."

tree=vendor/pingora
if [ ! -f "$tree/pingora-core/src/connectors/http/v2.rs" ]; then
  echo 'Pingora source missing; run git submodule update --init --recursive.' >&2
  exit 1
fi
for p in vendor/pingora-h2-reuse.patch vendor/pingora-pre-handshake-plaintext.patch \
  vendor/pingora-compression-flush.patch vendor/pingora-h1-header-timeout.patch \
  vendor/pingora-h1-upgrade-body-race.patch vendor/pingora-idle-reuse-kernel-check.patch \
  vendor/pingora-h1-empty-body-end.patch; do
  if patch --batch --forward --dry-run -p1 -d "$tree" < "$p" >/dev/null 2>&1; then
    patch --batch --forward -p1 -d "$tree" < "$p"
  elif patch --batch --reverse --dry-run -p1 -d "$tree" < "$p" >/dev/null 2>&1; then
    : # Already applied.
  else
    echo "Pingora patch $p does not match this source; inspect it." >&2
    exit 1
  fi
done
