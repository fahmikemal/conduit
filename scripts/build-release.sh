#!/usr/bin/env bash
# Builds dist/conduit for Ubuntu 22.04 (glibc 2.35) in a container and checks its dependencies.
# The web console is included: it is built first (scripts/build-console.sh, needs Bun or Node)
# and embedded. CONSOLE=0 builds without it. Uses docker buildx, or podman when docker is
# missing; PGO=0 skips the profile-guided build.
#
# Writes dist/conduit.sha256 and dist/conduit.provenance.json: the binary's SHA-256, the
# features, the git revision and the SHA-256 of every source file that went into it, so a
# deployment (scripts/soak/deploy.py with SOAK_RELEASE_PROVENANCE) can check both.
set -euo pipefail
cd "$(dirname "$0")/.."

features=console
if [ "${CONSOLE:-1}" = 0 ]; then
  features=
else
  scripts/build-console.sh
fi
args=(--build-arg "FEATURES=$features" --build-arg "PGO=${PGO:-1}" --output type=local,dest=dist .)
if command -v docker >/dev/null 2>&1; then
  docker buildx build "${args[@]}"
else
  podman build "${args[@]}"
fi
bin=dist/conduit
version=$("$bin" --version)

# Highest glibc symbol version the binary needs; the production host has 2.35.
need=$(objdump -T "$bin" | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -1)
libs=$(objdump -p "$bin" | awk '/NEEDED/ {print $2}' | paste -sd, -)

echo "$version"
echo "features: default${features:+,$features}"
echo "size:     $(du -h "$bin" | cut -f1)"
echo "glibc:    needs $need"
echo "libs:     $libs"
case "$libs" in
  *ssl*|*crypto*|*libz*) echo "error: expected OpenSSL and zlib to be linked statically" >&2; exit 1 ;;
esac
[ "$(printf '%s\n' "$need" GLIBC_2.35 | sort -V | tail -1)" = GLIBC_2.35 ] ||
  { echo "error: needs $need, newer than the production host's 2.35" >&2; exit 1; }

# A binary without the feature refuses `console: true`; this one must accept it.
if [ -n "$features" ]; then
  check=$(mktemp -d)
  trap 'rm -rf "$check"' EXIT
  printf 'listen: { http: ["127.0.0.1:1"] }\nadmin:\n  listen: "127.0.0.1:2"\n  management: { database: %s/m.db, console: true }\n' \
    "$check" >"$check/c.yaml"
  "$bin" check -c "$check/c.yaml" >/dev/null || { echo "error: the console is not embedded" >&2; exit 1; }
  echo "console:  embedded"
fi
sha256sum "$bin" | tee "$bin.sha256"

python3 -I - "$bin" "$features" <<'PY' >"$bin.provenance.json"
import hashlib, json, pathlib, subprocess, sys
binary, features = sys.argv[1], sys.argv[2]
files = ["Cargo.toml", "Cargo.lock", "build.rs", "Dockerfile", "scripts/pgo.sh", "scripts/pgo-train.sh"]
files += sorted(str(p) for p in pathlib.Path("src").rglob("*") if p.is_file())
if features:
    files += sorted(str(p) for p in pathlib.Path("console/dist").rglob("*") if p.is_file())
sha = lambda p: hashlib.sha256(pathlib.Path(p).read_bytes()).hexdigest()
git = lambda *a: subprocess.run(["git", *a], capture_output=True, text=True).stdout.strip()
print(json.dumps({
    "release_binary_sha256": sha(binary),
    "version": subprocess.run([binary, "--version"], capture_output=True, text=True).stdout.strip(),
    "features": ["default"] + ([features] if features else []),
    "git_head": git("rev-parse", "HEAD"),
    "git_dirty": bool(git("status", "--porcelain", "--", *files[:6], "src")),
    "source_sha256": {f: sha(f) for f in files},
}, indent=2))
PY
echo "provenance: $bin.provenance.json"
