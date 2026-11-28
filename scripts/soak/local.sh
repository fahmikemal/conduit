#!/usr/bin/env bash
# The soak on this machine, in a container, instead of on a disposable host: the files
# deploy.sh stages (release binary, oha, the harness, pinned Python packages) copied into a
# new run directory, then soak.sh run there inside the image built from ./Containerfile, with
# its own network namespace so the fixture ports and the nftables table stay private.
#
#   scripts/soak/local.sh RUNDIR
#
# RUNDIR must not exist and must be absolute (podman reads a relative one as a volume name).
# Environment: SOAK_BIN (default dist/conduit), OHA_BIN and SOAK_PYTHON_LIB (required),
# SOAK_IMAGE (default localhost/conduit-soak-host:trixie), and soak.sh's own SOAK_HOURS,
# SOAK_SCALE, SOAK_SECONDS and SOAK_UPGRADE_AT. Results: RUNDIR/out/report.txt, checks.json.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
run=${1:?usage: local.sh RUNDIR}
image=${SOAK_IMAGE:-localhost/conduit-soak-host:trixie}

case $run in /*) ;; *) echo "RUNDIR must be an absolute path" >&2; exit 2 ;; esac
[ -e "$run" ] && { echo "refusing: $run exists" >&2; exit 1; }
: "${OHA_BIN:?set OHA_BIN to the oha binary}"
: "${SOAK_PYTHON_LIB:?set SOAK_PYTHON_LIB (uv pip install --target DIR -r scripts/soak/requirements.txt)}"
bin=${SOAK_BIN:-$repo/dist/conduit}
for f in "$bin" "$OHA_BIN"; do [ -x "$f" ] || { echo "not an executable: $f" >&2; exit 1; }; done
[ -d "$SOAK_PYTHON_LIB/h2" ] || { echo "no h2 package in $SOAK_PYTHON_LIB" >&2; exit 1; }
podman image exists "$image" || {
    echo "no image $image: podman build -t ${image#localhost/} -f $here/Containerfile $here" >&2
    exit 1
}

mkdir -p "$run"
install -m 0755 "$bin" "$run/conduit"
install -m 0755 "$OHA_BIN" "$run/oha"
for f in soak.sh ws.py report.py grpc.py probe.py manage.py plugins.py requirements.txt; do
    install -m 0644 "$here/$f" "$run/$f"
done
cp -r "$SOAK_PYTHON_LIB" "$run/python"
find "$run/python" -name __pycache__ -prune -exec rm -rf {} +
(cd "$run" && sha256sum conduit oha soak.sh ws.py report.py grpc.py probe.py manage.py plugins.py >inputs.sha256)
git -C "$repo" rev-parse HEAD >"$run/git_head"

exec podman run --rm --name conduit-soak-local --cap-add NET_ADMIN \
    --userns=keep-id --user "$(id -u):$(id -g)" --ulimit nofile=65536:65536 \
    -e SOAK_HOURS="${SOAK_HOURS:-24}" -e SOAK_SCALE="${SOAK_SCALE:-1}" \
    -e SOAK_UPGRADE_AT="${SOAK_UPGRADE_AT:-2 6}" ${SOAK_SECONDS:+-e SOAK_SECONDS="$SOAK_SECONDS"} \
    -v "$run:/soak:Z" -w /soak "$image" /bin/bash /soak/soak.sh
