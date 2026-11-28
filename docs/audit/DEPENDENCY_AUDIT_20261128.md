# Dependency security, licensing and SBOM audit: 28 November 2026

Audit and remediation pass covering Rust (`Cargo.lock`), the embedded web console
(`console/bun.lock`, `console/src/fonts`), third-party attribution ([`NOTICE`](../../NOTICE)),
CI enforcement ([`rust.yml`](../../.github/workflows/rust.yml),
[`console.yml`](../../.github/workflows/console.yml)), and CycloneDX SBOM generation
([`scripts/generate-sbom.sh`](../../scripts/generate-sbom.sh)).

## Policy and tooling

- [`deny.toml`](../../deny.toml): enforces `[advisories]` (with `unmaintained = "all"`),
  SPDX `[licenses]` allowlist (`Apache-2.0`, `Apache-2.0 WITH LLVM-exception`, `MIT`,
  `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Unlicense`, `Zlib`, `BSL-1.0`, `CC0-1.0`,
  `Unicode-3.0`), `[bans]` (`wildcards = "deny"`, `multiple-versions = "warn"`), and
  `[sources]` (crates.io index only, `unknown-git = "deny"`).
- CI enforces `cargo deny check`, `cargo audit`, `cargo-cyclonedx` (`rust.yml`), and
  `bun audit`, `bun audit --production`, `bun pm licenses --prod`, plus CycloneDX console SBOM
  generation (`console.yml`), downloading pinned release binaries verified by SHA-256.

## Findings and remediations

### Rust (`Cargo.lock`, scanned with `cargo-audit 0.23.0` / RustSec 1,571 advisories)

| Crate | Before | Finding | Resolution |
|---|---|---|---|
| `libsqlite3-sys` (`rusqlite`) | `0.38.2` (`rusqlite 0.40.2`) | `RUSTSEC-2026-0459` / `CVE-2026-119375` (SQLite WAL uninitialized memory disclosure, severity 6.8) | Upgraded `rusqlite` to `0.43.0` (`libsqlite3-sys 0.40.0`); bumped `rust-version` in `Cargo.toml` and `README.md` from `1.88` to `1.89` (Docker release builds already use `1.99.1`). |
| `time` | `0.3.45` | `RUSTSEC-2026-0009` / `CVE-2026-25727` (RFC 2822 stack exhaustion DoS, severity 6.8) | Updated to `0.3.55`. |
| `chrono` | `0.4.45` | `RUSTSEC-2026-0543` (`unmaintained`) | Explicitly ignored in `deny.toml` / CI: pulled solely by vendored `pingora-core 0.9.1` (`conduit` uses `std` in `src/timefmt.rs`); revisit on Pingora 0.10 rebase. |
| `derivative` | `2.2.0` | `RUSTSEC-2024-0388` (`unmaintained`) | Explicitly ignored in `deny.toml` / CI: pulled solely by vendored `pingora-core` / `pingora-load-balancing 0.9.1`; revisit on Pingora 0.10 rebase. |
| `unsafe-libyaml` | `0.2.11` | `RUSTSEC-2024-0449` (`unmaintained`) | Explicitly ignored in `deny.toml` / CI: pulled via `serde_yaml` inside vendored `pingora-core 0.9.1` (`conduit` parses YAML with pure-Rust `serde-saphyr`). |

### Web console (`console/bun.lock`, checked with `bun 1.4.4`)

- Runtime / bundled production dependencies (`bun audit --production`, 16 packages): **0 vulnerabilities**.
- Dev/E2E dependencies initially reported 6 transitive advisories under `puppeteer-core 24.43.1` (`basic-ftp <= 6.2.3`, `extract-zip <= 2.0.1`, `zod < 4.6.6`). Upgrading `puppeteer-core` to `^25.19.0` eliminated all dev/E2E advisories (`bun audit`: **0 vulnerabilities across 120 packages**).

## Licenses and `NOTICE`

- All 298 crates in the updated `Cargo.lock` resolve cleanly under the [`deny.toml`](../../deny.toml) SPDX allowlist (`licenses ok`). No third-party `NOTICE` files exist in the resolved Rust crates beyond `conduit`'s own `NOTICE`.
- All 16 runtime frontend npm dependencies (`@codemirror/*`, `@lezer/*`, `crelt`, `style-mod`, `w3c-keyname`, `@marijn/find-cluster-break`) plus the AOT-compiled `svelte` runtime helpers are MIT-licensed; the bundled Geist font family is licensed under SIL OFL 1.1 (`console/src/fonts/OFL-Geist.txt`).
- Updated [`NOTICE`](../../NOTICE) to attribute Svelte, CodeMirror/Lezer, and the Geist font family alongside Cloudflare Pingora.

## SBOM generation

[`scripts/generate-sbom.sh`](../../scripts/generate-sbom.sh) writes CycloneDX 1.5 JSON BOMs into `dist/sbom/` (or a custom directory):

- `conduit-rust.cdx.json` via `cargo-cyclonedx 0.5.10` (`253` components, `all-features`).
- `conduit-console.cdx.json` from `console/bun.lock` and `console/node_modules/*/package.json` (`92` components total; `18` marked `scope: "required"` for runtime-bundled JS libraries, `svelte`, and `Geist` `OFL-1.1`).

## Verification after final dependency and policy edits

- `cargo fmt --all --check`: passed.
- `cargo clippy --locked --all-targets -- -D warnings` and `--no-default-features -- -D warnings`: passed.
- `cargo deny check`: `advisories ok, bans ok, licenses ok, sources ok`.
- `cargo audit --ignore RUSTSEC-2026-0543 --ignore RUSTSEC-2024-0388 --ignore RUSTSEC-2024-0449`: 0 unignored vulnerabilities (`298` crate dependencies scanned).
- `cargo test --locked --all-targets`: `234` unit (`2` ignored), `45` e2e (`4` ignored), `32` management tests passed.
- `console`: `bun audit` (`120` packages, `0` vulnerabilities), `bun audit --production` (`16` packages, `0` vulnerabilities), `svelte-check` (`0` errors, `0` warnings), `bun test` (`69` passed, `193` assertions), Chrome (`22` E2E flows, `160` screen captures: 0 errors/CSP/overflow/axe-core violations), Firefox (`22` E2E flows, `160` screen captures: 0 errors/CSP/overflow/axe-core violations).
- `bash scripts/generate-sbom.sh dist/sbom`: wrote valid CycloneDX 1.5 JSON BOMs (`conduit-rust.cdx.json`, `conduit-console.cdx.json`).
