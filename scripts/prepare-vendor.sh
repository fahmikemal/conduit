#!/usr/bin/env bash
# Idempotently apply conduit's checked-in patches over the pinned Pingora submodule:
# - pingora-h2-reuse.patch: the HTTP/2 pool fix;
# - pingora-pre-handshake-plaintext.patch: the pre-TLS callback (PROXY protocol) also runs on
#   plaintext endpoints.
set -euo pipefail
cd "$(dirname "$0")/.."

tree=vendor/pingora
if [ ! -f "$tree/pingora-core/src/connectors/http/v2.rs" ]; then
  echo 'Pingora source missing; run git submodule update --init --recursive.' >&2
  exit 1
fi
for p in vendor/pingora-h2-reuse.patch vendor/pingora-pre-handshake-plaintext.patch; do
  if patch --batch --forward --dry-run -p1 -d "$tree" < "$p" >/dev/null 2>&1; then
    patch --batch --forward -p1 -d "$tree" < "$p"
  elif patch --batch --reverse --dry-run -p1 -d "$tree" < "$p" >/dev/null 2>&1; then
    : # Already applied.
  else
    echo "Pingora patch $p does not match this source; inspect it." >&2
    exit 1
  fi
done
