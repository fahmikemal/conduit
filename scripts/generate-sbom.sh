#!/usr/bin/env bash
# Generates CycloneDX 1.5 JSON SBOMs for Rust (Cargo.lock) and the web console (console/bun.lock).
# Usage: scripts/generate-sbom.sh [--rust-only|--console-only] [OUT_DIR]
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

mode=all
out=""
for arg in "$@"; do
  case "$arg" in
    --rust-only) mode=rust ;;
    --console-only) mode=console ;;
    -h|--help)
      echo "usage: $0 [--rust-only|--console-only] [OUT_DIR]"
      exit 0
      ;;
    *) out=$arg ;;
  esac
done
out=${out:-$root/dist/sbom}
mkdir -p "$out"

ts_epoch=$(git -C "$root" log -1 --format=%ct 2>/dev/null || date +%s)
ts_iso=$(python3 -c 'import datetime,sys; print(datetime.datetime.fromtimestamp(int(sys.argv[1]), datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"))' "$ts_epoch")

if [ "$mode" = all ] || [ "$mode" = rust ]; then
  command -v cargo-cyclonedx >/dev/null 2>&1 || { echo "error: cargo-cyclonedx is required" >&2; exit 1; }
  bash scripts/prepare-vendor.sh >/dev/null
  tmp_name="sbom-tmp-$$"
  trap 'rm -f "$root/${tmp_name}"*.json' EXIT
  SOURCE_DATE_EPOCH="$ts_epoch" cargo cyclonedx \
    --manifest-path "$root/Cargo.toml" \
    --format json \
    --spec-version 1.5 \
    --all-features \
    --override-filename "$tmp_name" \
    -q
  mv "$root/${tmp_name}.json" "$out/conduit-rust.cdx.json"
  echo "wrote $out/conduit-rust.cdx.json"
fi

if [ "$mode" = all ] || [ "$mode" = console ]; then
  if [ ! -d "$root/console/node_modules" ]; then
    (cd "$root/console" && bun install --frozen-lockfile)
  fi
  prod_list=$(cd "$root/console" && bun pm ls --prod --all)
  python3 - "$root" "$out/conduit-console.cdx.json" "$ts_iso" "$prod_list" <<'PY'
import datetime, hashlib, json, pathlib, re, sys, urllib.parse, uuid

root = pathlib.Path(sys.argv[1])
dest = pathlib.Path(sys.argv[2])
timestamp = sys.argv[3]
prod_tree = sys.argv[4]

console_dir = root / "console"
pkg_json = json.loads((console_dir / "package.json").read_text())

prod_pkgs = set()
for line in prod_tree.splitlines():
    m = re.search(r"(@[^@\s/]+/[^@\s]+|[^@\s│├└─/]+)@(\d[^\s]*)", line)
    if m:
        prod_pkgs.add((m.group(1), m.group(2)))

def iter_pkg_jsons(nm_dir):
    for p in sorted(nm_dir.iterdir()):
        if p.name.startswith(".") or not p.is_dir():
            continue
        if p.name.startswith("@"):
            for sub in sorted(p.iterdir()):
                if sub.is_dir():
                    pj = sub / "package.json"
                    if pj.is_file():
                        yield sub, pj
                    nested = sub / "node_modules"
                    if nested.is_dir():
                        yield from iter_pkg_jsons(nested)
        else:
            pj = p / "package.json"
            if pj.is_file():
                yield p, pj
            nested = p / "node_modules"
            if nested.is_dir():
                yield from iter_pkg_jsons(nested)

seen = {}
for pkg_dir, pj in iter_pkg_jsons(console_dir / "node_modules"):
    d = json.loads(pj.read_text())
    name = d.get("name")
    ver = d.get("version")
    if not name or not ver:
        continue
    key = (name, ver)
    if key in seen:
        continue
    lic = d.get("license")
    lic_list = []
    if isinstance(lic, str) and lic:
        lic_list.append({"expression": lic} if any(op in lic for op in (" OR ", " AND ", " WITH ")) else {"license": {"id": lic}})
    elif isinstance(lic, dict) and lic.get("type"):
        lic_list.append({"license": {"id": lic["type"]}})

    purl = f"pkg:npm/{urllib.parse.quote(name, safe='@')}@{urllib.parse.quote(ver)}"
    # Svelte compiles runtime helpers directly into console/dist even though listed in devDependencies.
    is_runtime = (key in prod_pkgs) or (name == "svelte")
    seen[key] = {
        "type": "library",
        "bom-ref": purl,
        "name": name,
        "version": ver,
        "scope": "required" if is_runtime else "optional",
        "purl": purl,
        **({"licenses": lic_list} if lic_list else {}),
        "properties": [
            {"name": "conduit:dependency-role", "value": "runtime" if is_runtime else "dev"}
        ],
    }

components = sorted(seen.values(), key=lambda c: (0 if c["scope"] == "required" else 1, c["name"], c["version"]))

font_license = (console_dir / "src/fonts/OFL-Geist.txt")
if font_license.is_file():
    components.append({
        "type": "data",
        "bom-ref": "conduit:geist-font",
        "name": "Geist",
        "version": "1.x",
        "scope": "required",
        "licenses": [{"license": {"id": "OFL-1.1"}}],
        "properties": [
            {"name": "conduit:dependency-role", "value": "runtime"},
            {"name": "conduit:license-file", "value": "console/src/fonts/OFL-Geist.txt"},
        ],
    })

serial_seed = hashlib.sha256((json.dumps(components, sort_keys=True)).encode()).hexdigest()
bom = {
    "bomFormat": "CycloneDX",
    "specVersion": "1.5",
    "serialNumber": f"urn:uuid:{uuid.UUID(serial_seed[:32])}",
    "version": 1,
    "metadata": {
        "timestamp": timestamp,
        "component": {
            "type": "application",
            "bom-ref": f"pkg:generic/conduit-console@{pkg_json['version']}",
            "name": pkg_json["name"],
            "version": pkg_json["version"],
            "licenses": [{"license": {"id": pkg_json.get("license", "Apache-2.0")}}],
        },
    },
    "components": components,
}
dest.write_text(json.dumps(bom, indent=2) + "\n")
print(f"wrote {dest} ({len(components)} components, {sum(1 for c in components if c['scope']=='required')} runtime)")
PY
fi

sha256sum "$out"/*.cdx.json
