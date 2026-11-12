# Graph Report - conduit  (2026-11-13)

## Corpus Check
- 171 files · ~269,858 words
- Verdict: corpus is large enough that graph structure adds value.
- Unclassified: 22 file(s) not represented in the graph (top: (none) 10, .woff2 3, .css 3)

## Summary
- 4473 nodes · 10529 edges · 236 communities (177 shown, 59 thin omitted)
- Extraction: 97% EXTRACTED · 3% INFERRED · 0% AMBIGUOUS · INFERRED: 339 edges (avg confidence: 0.82)
- Token cost: 0 input · 0 output

## Graph Freshness
- Built from commit: `10f482ab`
- Run `git rev-parse HEAD` and compare to check if the graph is stale.
- Run `graphify update .` after code changes (no API cost).

## Community Hubs (Navigation)
- replace.rs
- Forward and Basic Auth
- src/config.rs
- upstream.rs
- End-to-End Tests
- Proxy Response Status and Headers
- Proxy Features and Architecture
- FIX_VALIDATION.md
- ACME Key and CSR
- Per-site Plugin Chain
- Pingora Fork and Stability Patches
- HTTP2 Streaming and Tests
- limits.rs
- Runtime Site Compilation
- Proxy Session Hooks
- Body Replace Plugin
- TLS OpenSSL Bindings
- Rule Actions and Header Templates
- Cache Storage Globals
- format.ts
- http
- decide
- Upstream Passive Ejection
- Value Formats Docs
- Proxy Comparison Script
- Access Log File IO
- CertStore
- metrics.rs
- metrics.rs
- patch.rs
- Proxy Comparison Script
- Main Entry and Listeners
- Deserialize
- Decision
- Block Exploits Detector
- files.rs
- health_check
- Example Global Configuration
- CrowdSec Client
- Shared
- Configuration Reference and nginx Mapping
- session.svelte.ts
- Example Plugin Settings
- Configuration Reference and nginx Mapping
- grpc.py
- Net
- Exploit Rule Categories
- conduit reverse proxy
- Historical Runtime Recheck
- Cache Store and Purge
- Access Log Writer Shards
- Exploit Scan Engine
- Brand Assets
- WebSocket Soak Client
- SiteCache
- build_inventory.py
- configuration.md
- Result
- HTTP2 Pool Protocol Selection
- Benchmark
- Overview.svelte
- CrowdSec Stream Deserializer
- Soak test (scripts/soak, conduit-soak unit)
- Trusted Client IP Resolution
- Example Site Settings
- json
- timefmt.rs
- Overview.svelte
- storage_round_trip
- Example Files and Basic Auth
- store.rs
- Historical Static Audit
- Form.svelte
- Conduit management and Web UI roadmap
- storage_round_trip
- Editor.svelte
- Audit.svelte
- HTTP2 Pool Protocol Selection
- Configuration Reference and nginx Mapping
- Access.svelte
- super
- mTLS E2E Tests
- Mixed Traffic Soak Harness
- ACME Key and CSR
- test_grpc.py
- Block Exploits Plugin
- management.rs
- export.rs
- App.svelte
- api.rs
- management/auth.rs
- oidc.rs
- Example TLS and ACME
- Example CrowdSec and AppSec
- Parity Stub Backend
- Throughput Benchmark Harness
- package.json
- yaml-editor.ts
- HTTP2_UPSTREAM_VALIDATION.md
- Plan
- Block Exploits Plugin
- Configuration.svelte
- Example Defaults
- coordinator.rs
- Documentation and Roadmap Links
- cli.rs
- CrowdSec IP Bit Masks
- Dur
- Pebble
- .find
- Alternating Binary Comparison Harness
- crypto.rs
- Access Log Fuzz RNG
- with
- CrowdSec AppSec Acquisition
- httpc.rs
- .inspect_with
- RequestView
- PublicUrl
- run
- fsutil.rs
- sso.mjs
- Post-fix Validation Memory
- Regression Test Helpers
- Regression Test Helpers
- PGO Training Script
- Milestone 4: management foundation (design)
- fuzzing.rs
- logger.rs
- CrowdSec Log Acquisition
- Oidc
- Web console (milestones 5 and 6): plan
- SyslogFacility
- .build
- PGO Build Script
- flows.mjs
- Fuzz Runner Script
- Cargo Crates
- Release Build Script
- deploy.sh script
- time
- every_accepted_algorithm_verifies_and_rejects_tampering
- visual.mjs
- dependencies
- sync
- json
- compilerOptions
- every_accepted_algorithm_verifies_and_rejects_tampering
- Origin
- conduit console: design lock
- Built-in CrowdSec L7 bouncer
- README.md
- block_exploits plugin
- Confirm.svelte
- audit/README.md
- scripts
- Conn
- MessageDigest
- Select
- ACME
- Perbaikan dan validasi penutupan temuan
- build-console.sh
- console-check.sh
- Management guide
- Milestone 4 validation: management foundation
- .compile
- server
- Miss
- console-demo.sh
- Encoding
- console-sso-check.sh
- AuditRecord
- Response compression (gzip, br, zstd, level 1)
- ClientStatus
- mod.rs
- statics
- .request
- runtime
- PoolConfig
- step
- OpState
- health_check
- .file
- Part
- Current local validation
- AuditExport
- 10. Response cache
- UpstreamHttpVersion
- Candidate
- pathbuf
- Remedy
- .peer
- AcmeService
- main.ts

## God Nodes (most connected - your core abstractions)
1. `Result` - 66 edges
2. `Pingora fork (vendor/pingora, branch conduit)` - 48 edges
3. `Management` - 43 edges
4. `Store` - 42 edges
5. `Coordinator` - 40 edges
6. `RequestView` - 40 edges
7. `Local` - 39 edges
8. `Shared` - 38 edges
9. `Dur` - 37 edges
10. `route()` - 36 edges

## Surprising Connections (you probably didn't know these)
- `F07: bukan asumsi tentang internal sketch` --references--> `request()`  [INFERRED]
  graphify-out/memory/query_20261110_083252_422cf94f_cek_lagi___apakah_temuan_itu_bener_bener_bug_atau.md → docs/audit/recheck_runtime.py
- `Matriks keputusan akhir` --references--> `request()`  [INFERRED]
  graphify-out/memory/query_20261110_083252_422cf94f_cek_lagi___apakah_temuan_itu_bener_bener_bug_atau.md → docs/audit/recheck_runtime.py
- `One backend configuration contract` --conceptually_related_to--> `Runtime`  [INFERRED]
  docs/roadmap.md → src/runtime.rs
- `Apply` --references--> `parse()`  [INFERRED]
  docs/design/management-foundation.md → console/src/lib/diff.ts
- `Planned management authentication and roles` --conceptually_related_to--> `Admin`  [INFERRED]
  docs/roadmap.md → src/admin.rs

## Import Cycles
- 2-file cycle: `src/limits.rs -> src/plugin.rs -> src/limits.rs`
- 2-file cycle: `src/proxy.rs -> src/tls.rs -> src/proxy.rs`
- 2-file cycle: `src/proxy.rs -> src/upstream.rs -> src/proxy.rs`
- 2-file cycle: `src/plugin.rs -> src/replace.rs -> src/plugin.rs`
- 2-file cycle: `src/crowdsec.rs -> src/plugin.rs -> src/crowdsec.rs`
- 2-file cycle: `src/metrics.rs -> src/runtime.rs -> src/metrics.rs`
- 3-file cycle: `src/limits.rs -> src/plugin.rs -> src/replace.rs -> src/limits.rs`
- 3-file cycle: `src/proxy.rs -> src/runtime.rs -> src/tls.rs -> src/proxy.rs`
- 3-file cycle: `src/metrics.rs -> src/tls.rs -> src/proxy.rs -> src/metrics.rs`
- 3-file cycle: `src/crowdsec.rs -> src/proxy.rs -> src/plugin.rs -> src/crowdsec.rs`
- 3-file cycle: `src/crowdsec.rs -> src/metrics.rs -> src/runtime.rs -> src/crowdsec.rs`
- 3-file cycle: `src/crowdsec.rs -> src/proxy.rs -> src/runtime.rs -> src/crowdsec.rs`
- 4-file cycle: `src/limits.rs -> src/metrics.rs -> src/runtime.rs -> src/plugin.rs -> src/limits.rs`
- 4-file cycle: `src/metrics.rs -> src/tls.rs -> src/proxy.rs -> src/runtime.rs -> src/metrics.rs`
- 4-file cycle: `src/metrics.rs -> src/tls.rs -> src/proxy.rs -> src/upstream.rs -> src/metrics.rs`
- 4-file cycle: `src/metrics.rs -> src/runtime.rs -> src/tls.rs -> src/proxy.rs -> src/metrics.rs`
- 4-file cycle: `src/crowdsec.rs -> src/proxy.rs -> src/runtime.rs -> src/plugin.rs -> src/crowdsec.rs`
- 4-file cycle: `src/crowdsec.rs -> src/proxy.rs -> src/files.rs -> src/plugin.rs -> src/crowdsec.rs`
- 4-file cycle: `src/crowdsec.rs -> src/metrics.rs -> src/runtime.rs -> src/plugin.rs -> src/crowdsec.rs`
- 4-file cycle: `src/crowdsec.rs -> src/proxy.rs -> src/metrics.rs -> src/runtime.rs -> src/crowdsec.rs`

## Hyperedges (group relationships)
- **Planned consistent management changes** — docs_roadmap_shared_configuration_contract, docs_roadmap_revision_conflict_control, docs_roadmap_yaml_write_ownership, docs_roadmap_durable_configuration_apply [EXTRACTED 1.00]
- **Verified fixes and preserved documented behavior** — docs_audit_fix_validation, docs_audit_fix_validation_f01, docs_audit_fix_validation_f02, docs_audit_fix_validation_f03, docs_audit_fix_validation_f04, docs_audit_fix_validation_f05, docs_audit_fix_validation_f06, docs_audit_fix_validation_f07, docs_audit_fix_validation_f08, docs_audit_fix_validation_f09, docs_audit_fix_validation_f10 [EXTRACTED 1.00]
- **Inputs to the cache key that prevent cache poisoning** — docs_configuration_cache_key, docs_configuration_forward_auth, docs_configuration_mtls, docs_configuration_trusted_proxy_headers, docs_configuration_proxy_action, docs_technical_body_replace [EXTRACTED 1.00]
- **Plugins that can answer (end) the request** — docs_configuration_rules_plugin, docs_technical_ip_filter, docs_configuration_crowdsec_plugin, docs_configuration_rate_limit, docs_configuration_concurrency, docs_technical_basic_auth, docs_configuration_forward_auth, docs_technical_block_exploits [EXTRACTED 1.00]
- **Phase three core stability validation** — docs_technical_upstream_flapping_test, docs_technical_soak_24h_results, docs_technical_fuzzing, docs_technical_panic_audit, docs_technical_open_websockets_upgrade_test, docs_technical_parity_test [EXTRACTED 1.00]
- **Soak harness evidence and failure attribution** — docs_technical_soak_events, docs_technical_soak_samples, docs_technical_soak_report, docs_technical_soak_archives, docs_technical_soak_upgrade_failure_guard [EXTRACTED 1.00]
- **Pingora ten performance patches** — vendor_readme_patch_79bf391, vendor_readme_patch_32d98ca, vendor_readme_patch_ecef83b, vendor_readme_patch_9586c10, vendor_readme_patch_c448eff, vendor_readme_patch_9c64421, vendor_readme_patch_3357c9e, vendor_readme_patch_bb3859d, vendor_readme_patch_c4cce19, vendor_readme_patch_0a6aee4 [EXTRACTED 1.00]
- **Backend failure handling (selection, retries, ejection, health checks)** — docs_configuration_backend_selection, docs_configuration_retries, docs_configuration_passive_ejection, docs_configuration_active_health_checks, docs_configuration_upstream_pools [INFERRED 0.85]

## Communities (236 total, 59 thin omitted)

### Community 0 - "replace.rs"
Cohesion: 0.16
Nodes (14): BodyReplaceConfig, ReplacePair, bad_configs(), BodyReplace, BodyReplacePlugin, chunk_boundaries_do_not_matter(), holds_back_no_more_than_needed(), replacer() (+6 more)

### Community 1 - "Forward and Basic Auth"
Cohesion: 0.07
Nodes (34): basic(), basic_auth_flow(), basic_auth_settings(), BasicAuth, cache_key(), CACHE_KEY, check(), config() (+26 more)

### Community 2 - "src/config.rs"
Cohesion: 0.06
Nodes (32): acme_section(), ActionConfig, Deny, File, Proxy, Redirect, Respond, ActionRaw (+24 more)

### Community 3 - "upstream.rs"
Cohesion: 0.12
Nodes (5): EPOCH, HealthService, MAX_ITERATIONS, PROBE_HTTP, PROBE_TCP

### Community 4 - "End-to-End Tests"
Cohesion: 0.06
Nodes (47): Answer, auth_service(), body_exchange(), body_upstream(), BOUNCER_KEY, cache_upstream(), Counts, cpu_time() (+39 more)

### Community 5 - "Proxy Response Status and Headers"
Cohesion: 0.06
Nodes (25): ACME_PREFIX, acme_response(), BASE, CACHE_STATUS, check_client_cert(), compressible_types(), each_worker_thread_has_its_own_pool_group(), ip_text() (+17 more)

### Community 6 - "Proxy Features and Architecture"
Cohesion: 0.06
Nodes (41): scripts/ab.sh A/B harness, Authentication tests, Stale cache revalidation and stale-if-error, Response-cache tests, clippy -D warnings, Commands, conduit: technical documentation, Deferred features (session tickets, OCSP, admin API, OpenTelemetry, captcha, DNS-01) (+33 more)

### Community 7 - "FIX_VALIDATION.md"
Cohesion: 0.08
Nodes (25): F03: Cache authority includes the original port, F04: Documented fresh cache retention preserved, F06: Zero or unrepresentable watcher interval rejected, F07: Serialized admission for the same limiter key, F09: Explicit Vary preserves unknown content codings, Graph provenance and runtime-proof boundary, Local 600-second stability target, Audit closure before the H2 feature (+17 more)

### Community 8 - "ACME Key and CSR"
Cohesion: 0.06
Nodes (31): acme_err(), Ari, at(), backoff(), backoff_grows_and_caps(), cert_id(), challenge_answer(), challenge_tokens_are_withdrawn() (+23 more)

### Community 9 - "Per-site Plugin Chain"
Cohesion: 0.07
Nodes (16): HeaderOps, HeadersConfig, IpFilterConfig, Chain, chain(), HeadersPlugin, ip_filter(), IpFilter (+8 more)

### Community 10 - "Pingora Fork and Stability Patches"
Cohesion: 0.06
Nodes (31): Real-binary end-to-end tests, Static file-server tests, HTTP/1.1 and HTTPS throughput analysis, Stage A small optimizations, CasedHeaderName, daemon_wait_for_ready, Docker release build includes vendored Pingora, FlushTrackingMock (+23 more)

### Community 11 - "HTTP2 Streaming and Tests"
Cohesion: 0.10
Nodes (24): Native H2 pool race regression, Source and binary validation provenance, Default HTTP/1 compatibility benchmark, HTTP/2 implementation and validation results, Final HTTP/2 release soak, 111 unit and 34 e2e passed, Historical upstream HTTP/1 answer, HTTP/2 feature completion evidence (+16 more)

### Community 12 - "limits.rs"
Cohesion: 0.06
Nodes (32): ConcurrencyConfig, CrowdSecPluginConfig, PluginConfig, BasicAuth, BlockExploits, BodyReplace, Concurrency, CrowdSec (+24 more)

### Community 13 - "Runtime Site Compilation"
Cohesion: 0.11
Nodes (26): MtlsConfig, SiteConfig, UpgradeMode, Off, Websocket, acme_dir(), acme_plan(), acme_site() (+18 more)

### Community 14 - "Proxy Session Hooks"
Cohesion: 0.15
Nodes (13): send(), appsec(), compressible(), Conduit, Ctx, decorate(), enable_compression(), final_status() (+5 more)

### Community 15 - "Body Replace Plugin"
Cohesion: 0.10
Nodes (26): ProxyConfig, RewriteConfig, c(), CERT, d(), every_field_is_read_by_the_configuration(), f(), Field (+18 more)

### Community 16 - "TLS OpenSSL Bindings"
Cohesion: 0.08
Nodes (14): ask_client_certs(), ask_for_certificate(), cert_names(), client_hello_sni(), ClientTrust, name_matches(), read_ca_file(), read_cas() (+6 more)

### Community 17 - "Rule Actions and Header Templates"
Cohesion: 0.07
Nodes (34): HeaderMatch, MatchConfig, RuleConfig, StrMatch, Exact, Prefix, Regex, StrMatchRaw (+26 more)

### Community 18 - "Cache Storage Globals"
Cohesion: 0.08
Nodes (16): ENTRY_OVERHEAD, EVICTION, heuristic(), LOCK_AGE, LOCK, lock(), no_default_ttl(), outcome() (+8 more)

### Community 19 - "format.ts"
Cohesion: 0.05
Nodes (43): {
    data,
    error,
    loading,
    empty = false,
    emptyText = "Nothing here yet",
    retry,
    children,
    rows = 3,
  }, bytes(), bytesParts(), clock(), date(), dayMonth, decimal(), full (+35 more)

### Community 20 - "http"
Cohesion: 0.19
Nodes (38): acme_with_pebble(), auth_plugins(), backend_state(), block_exploits(), config(), CrowdSec, crowdsec_bouncer_and_appsec(), docker() (+30 more)

### Community 21 - "decide"
Cohesion: 0.16
Nodes (25): request(), Effects, Step, Pass, answer(), client_cert(), client_cert_headers(), client_certificates() (+17 more)

### Community 22 - "Upstream Passive Ejection"
Cohesion: 0.13
Nodes (7): CheckInfo, Lease, least_conn_prefers_idle_backends(), MemberStatus, now_ms(), Pool, Target

### Community 23 - "Value Formats Docs"
Cohesion: 0.09
Nodes (23): 12. Headers conduit adds and passes, 13. Protocol upgrades (WebSocket and others), 14. Compression, 15. Responses conduit generates, 16. Access log, 17. Admin endpoints and metrics, 18. Coming from nginx, 1. The configuration file (+15 more)

### Community 24 - "Proxy Comparison Script"
Cohesion: 0.14
Nodes (18): configs(), hcm(), listener(), Container, container_name(), docker_rm(), main(), med() (+10 more)

### Community 25 - "Access Log File IO"
Cohesion: 0.08
Nodes (22): Entry, entry(), ESCAPE, FLUSH_EVERY, full_shard_drops_and_counts(), HEX, HIGHS, hostile_values_stay_one_line() (+14 more)

### Community 26 - "CertStore"
Cohesion: 0.12
Nodes (10): F08: Wildcard certificate override and coverage corrected, CertConfig, CertKey, CertResolver, CertStore, client_trust_from_file(), mismatched_key_rejected(), selection_order() (+2 more)

### Community 27 - "metrics.rs"
Cohesion: 0.11
Nodes (24): init(), an_hour_of_samples_gives_sixty_minute_points(), blocker(), BLOCKERS, BOUNDS_MS, build(), CAPACITY, counter_reset_counts_as_zero_and_no_requests_has_no_p99() (+16 more)

### Community 28 - "metrics.rs"
Cohesion: 0.10
Nodes (7): CLASSES, forget_site(), LATENCY_BUCKETS, lazy!, PROCESS, SiteMetrics, status_classes()

### Community 29 - "patch.rs"
Cohesion: 0.06
Nodes (79): after_colon(), append_item(), appends(), apply(), block_item(), block_values_become_flow_on_the_key_line(), column(), DOC (+71 more)

### Community 30 - "Proxy Comparison Script"
Cohesion: 0.14
Nodes (13): main(), launch(), cert(), fingerprint(), main(), reloaded(), origin(), port() (+5 more)

### Community 31 - "Main Entry and Listeners"
Cohesion: 0.08
Nodes (13): check(), Cli, Cmd, Check, Manage, Run, DEFAULT_CONFIG, GLOBAL (+5 more)

### Community 32 - "Deserialize"
Cohesion: 0.11
Nodes (12): AdminHsts, BackendConfig, or_default(), PasswordLogin, Loopback, Off, On, SiteCacheConfig (+4 more)

### Community 33 - "Decision"
Cohesion: 0.15
Nodes (12): d(), Decision, Family, Family<K>, ip(), Map, Slot, Many (+4 more)

### Community 34 - "Block Exploits Detector"
Cohesion: 0.09
Nodes (19): after(), AGENT, Attack, ATTACKS, ENGINE, every_rule_has_an_attack(), H, HANDLERS (+11 more)

### Community 36 - "files.rs"
Cohesion: 0.10
Nodes (20): CHUNK, conditionals_and_ranges(), content_type(), content_types(), etag_listed(), FileReply, http_date(), LIST_LIMIT (+12 more)

### Community 37 - "health_check"
Cohesion: 0.12
Nodes (16): url, weight, eject, failures, backends, backends, balance, hash_key (+8 more)

### Community 38 - "Example Global Configuration"
Cohesion: 0.11
Nodes (17): access_log, path, queue_capacity, admin, listen, cache, lock_timeout, max_object_size (+9 more)

### Community 39 - "CrowdSec Client"
Cohesion: 0.09
Nodes (20): appsec_request_shape(), APPSEC_WARNED, BAN_PAGE, base_url(), EPOCH, forwarded(), LAPI_DEADLINE, LAPI_MAX_RESPONSE (+12 more)

### Community 40 - "Shared"
Cohesion: 0.08
Nodes (22): retain_sites(), AccessLogSection, Config, DefaultSite, ListenSection, load(), load_text(), RealIpSection (+14 more)

### Community 41 - "Configuration Reference and nginx Mapping"
Cohesion: 0.18
Nodes (19): Authelia / Authentik / oauth2-proxy, Freshness, revalidation, stale serving and cache lock, Cache storage rules (RFC 9111, stricter), Cloudflare, `concurrency`, Fixed-size counting sketch, `forward_auth`, Load balancing (round_robin, random, least_conn, ketama hash) (+11 more)

### Community 42 - "session.svelte.ts"
Cohesion: 0.09
Nodes (29): ApiError, onSessionLost(), Options, request(), Result, setCsrf(), clearDraft(), Poll (+21 more)

### Community 43 - "Example Plugin Settings"
Cohesion: 0.09
Nodes (22): except, skip_params, replace, types, max, copy_headers, url, response (+14 more)

### Community 44 - "Configuration Reference and nginx Mapping"
Cohesion: 0.11
Nodes (18): description, filter, name, onsuccess, 3. Global sections, 8. The other plugins, `admin`, `basic_auth` (+10 more)

### Community 45 - "grpc.py"
Cohesion: 0.17
Nodes (9): atomic_json(), Client, client(), worker(), main(), publish(), serve(), connection() (+1 more)

### Community 46 - "Net"
Cohesion: 0.17
Nodes (12): Apply<'_, S>, Delta, go_duration_ms(), go_durations(), lookup_cost(), Net, V4, V6 (+4 more)

### Community 47 - "Exploit Rule Categories"
Cohesion: 0.11
Nodes (16): Category, .ALL, Dotfiles, Php, Rce, Scanners, Spam, Sqli (+8 more)

### Community 49 - "conduit reverse proxy"
Cohesion: 0.13
Nodes (11): Built-in ACME client (HTTP-01, ARI), Cache purge endpoint (POST /cache/purge), conduit check (config validation), Hot reload without dropped connections, Production rollout began in November 2026, Prometheus metrics, RFC 9773 (ACME renewal information), Certificate rotation and reload under load test (+3 more)

### Community 50 - "Historical Runtime Recheck"
Cohesion: 0.10
Nodes (20): Answer, Artefak reproduksi, Bukti per temuan, F01: ada kontrol yang membedakan bug dari konfigurasi terbuka, F02: fallback rentan race, tetapi symlink biasa bukan bypass, F03: miss pertama, hit salah authority, dan control baru, F04: perilaku nyata, tetapi klasifikasi bug ditarik, F05: overflow diuji dengan Rust, termasuk mode teroptimisasi (+12 more)

### Community 51 - "Cache Store and Purge"
Cohesion: 0.18
Nodes (6): lock_shard(), Object, purge(), Shard, Store, variance()

### Community 52 - "Access Log Writer Shards"
Cohesion: 0.18
Nodes (5): AccessLog, lock(), Shard, Shards, Writer

### Community 53 - "Exploit Scan Engine"
Cohesion: 0.21
Nodes (10): contains(), decode_query(), decoding(), Engine, fuzz_check(), has_escape(), needles_never_hide_a_match(), percent_decode() (+2 more)

### Community 54 - "Brand Assets"
Cohesion: 0.15
Nodes (15): conduit-app-icon.svg, Conduit brand assets, Ember palette, favicon.svg / favicon.ico, Geist typeface (SemiBold 600, Regular 400, Mono 400), Lanes mark, conduit-logo-*-ember.svg / conduit-mark-ember.svg, conduit-logo-horizontal.svg (+7 more)

### Community 55 - "WebSocket Soak Client"
Cohesion: 0.20
Nodes (13): client(), report(), row(), shorts(), connect(), echo(), frame(), long_lived() (+5 more)

### Community 56 - "SiteCache"
Cohesion: 0.14
Nodes (10): eligibility(), keys_and_variants(), req(), resp(), site(), SiteCache, stored(), vary_names() (+2 more)

### Community 57 - "build_inventory.py"
Cohesion: 0.15
Nodes (9): category(), main(), make_browser(), run(), fetch(), hosts_from(), main(), run() (+1 more)

### Community 58 - "configuration.md"
Cohesion: 0.11
Nodes (31): F10: README Server header contract aligned, `access_log`, Admin endpoints (/metrics, /healthz, /status, /cache/purge), Cache purge endpoint, Cache-Status header (RFC 9211), Headers conduit adds to client responses, Response compression (gzip, br, zstd, level 1), conduit check command (+23 more)

### Community 59 - "Result"
Cohesion: 0.08
Nodes (21): ApiToken, audit_ids_keep_rising_after_retention_empties_the_table(), audit_row(), AuditFilter, AuditRecord, create_private(), export_cursor_never_moves_back(), latest_revision_tx() (+13 more)

### Community 60 - "HTTP2 Pool Protocol Selection"
Cohesion: 0.19
Nodes (6): HealthCheckConfig, ProbeType, Http, Tcp, Member, Probe

### Community 61 - "Benchmark"
Cohesion: 0.09
Nodes (23): write(), Apache httpd, scripts/bench.sh benchmark and regression gate, Benchmark, Cross-proxy cgroup CPU and anonymous-memory comparison, Benchmark gate with baseline-fixed rates and p99 tolerances, Caddy, Comparison with other reverse proxies (+15 more)

### Community 62 - "Overview.svelte"
Cohesion: 0.07
Nodes (45): pct, { value, max = 1, tone = "", label }, Group, groups, { status }, { backends, label }, { tone, word, color = false }, span() (+37 more)

### Community 63 - "CrowdSec Stream Deserializer"
Cohesion: 0.13
Nodes (4): Apply, List, List<'_, '_, S>, &mut Apply<'_, S>

### Community 64 - "Soak test (scripts/soak, conduit-soak unit)"
Cohesion: 0.12
Nodes (18): Daemon readiness smoke (2026-11-10: 255,136 requests, 2 upgrades), Graceful binary upgrade (socket handover), Graceful upgrade test, Nginx Proxy Manager, upgrade_with_open_websockets test, Panic and misbehaving-client audit, Parity test against nginx (Nginx Proxy Manager), 24-hour soak (2026-11-08/09: 56.2 million requests) (+10 more)

### Community 65 - "Trusted Client IP Resolution"
Cohesion: 0.17
Nodes (16): bytes_the_client_wrote_do_not_hide_the_proxys_entry(), canonical(), Cidr, cidr_contains(), CLOUDFLARE, HeaderUse, Absent, Unusable (+8 more)

### Community 66 - "Example Site Settings"
Cohesion: 0.09
Nodes (22): default_ttl, stale_if_error, ca, sites, acme, cache, compression, force_https (+14 more)

### Community 67 - "json"
Cohesion: 0.21
Nodes (15): call(), change(), current_streams(), db_sample(), final(), latest(), poll(), console_page() (+7 more)

### Community 68 - "timefmt.rs"
Cohesion: 0.23
Nodes (7): ser_ts(), civil_from_days(), known_instants(), rfc3339(), rfc3339_millis(), seconds_part(), write_rfc3339_millis()

### Community 69 - "Overview.svelte"
Cohesion: 0.12
Nodes (19): seenSince(), config(), status(), summary(), poll(), refresh(), schedule(), allBackends (+11 more)

### Community 70 - "storage_round_trip"
Cohesion: 0.23
Nodes (4): key(), push_framed(), storage_round_trip(), tracked()

### Community 71 - "Example Files and Basic Auth"
Cohesion: 0.13
Nodes (15): htpasswd, match, match, root, strip_prefix, try_files, method, path (+7 more)

### Community 72 - "store.rs"
Cohesion: 0.09
Nodes (37): admin(), audit_filters_combine_and_escape(), audit_round_trip_and_prune(), db(), duplicate_user_and_last_admin(), idempotency_keys_are_per_actor(), insert_operation(), insert_session() (+29 more)

### Community 73 - "Historical Static Audit"
Cohesion: 0.13
Nodes (14): Answer, Arsitektur yang terbentuk, Audit mendalam Conduit, Cakupan dan batas kejujuran, Cara membaca paket audit, Invarian yang benar-benar penting, Outcome, Pemeriksaan dokumentasi terkini (+6 more)

### Community 74 - "Form.svelte"
Cohesion: 0.06
Nodes (46): { lines, label, framed = false }, segments, { values, hot = false, label }, Kind, Line, parse(), Parsed, yamlPath() (+38 more)

### Community 75 - "Conduit management and Web UI roadmap"
Cohesion: 0.14
Nodes (14): Authentication and authorization, Conduit management and Web UI roadmap, Current foundation and missing work, Durable apply, rollback and recovery, Enterprise scope, External YAML edits, Generic OIDC, Authentik and ZITADEL, Lightweight UI and observability (+6 more)

### Community 77 - "Editor.svelte"
Cohesion: 0.06
Nodes (45): dirty(), draft, startDraft(), plural(), backtrack(), changedLines(), Hunk, hunks() (+37 more)

### Community 78 - "Audit.svelte"
Cohesion: 0.08
Nodes (24): setQuery(), action, actor, actors, error, failedCount, failedOnly, families (+16 more)

### Community 79 - "HTTP2 Pool Protocol Selection"
Cohesion: 0.22
Nodes (13): 4. Upstream pools, Active health checks, Backend DNS resolution at load time, Backend selection with fallback, Backends and DNS, Balancing, Choosing a backend, Passive ejection (+5 more)

### Community 80 - "Configuration Reference and nginx Mapping"
Cohesion: 0.29
Nodes (10): 6. Match conditions, Header conditions, Path normalization, proxy action (routing and path rewrite), redirect action and placeholders, RFC 3986 URI syntax, Rust regex crate syntax (linear time), Static files (files: section) (+2 more)

### Community 81 - "Access.svelte"
Cohesion: 0.06
Nodes (50): failure(), purge(), get(), newKey(), send(), count(), When, navigate() (+42 more)

### Community 82 - "super"
Cohesion: 0.29
Nodes (6): Asset, CSP, find(), index_for_routes_and_hashed_assets_cached(), PREFIX, serve()

### Community 83 - "mTLS E2E Tests"
Cohesion: 0.19
Nodes (17): admin_client_ca_is_checked(), admin_listener_mutual_tls(), Ca, cert_builder(), ec_key(), exchange(), https(), mtls_get() (+9 more)

### Community 84 - "Mixed Traffic Soak Harness"
Cohesion: 0.31
Nodes (14): busy(), cert(), change(), cleanup(), event(), every(), flap(), keep_log() (+6 more)

### Community 85 - "ACME Key and CSR"
Cohesion: 0.29
Nodes (8): asn1_unix(), bundle(), csr(), csr_names_every_host(), inspect(), issued(), new_key(), stored_bundle_loads_and_identifies()

### Community 87 - "Block Exploits Plugin"
Cohesion: 0.22
Nodes (5): block_and_log_modes(), BlockExploits, may_log(), plugin(), settings()

### Community 88 - "management.rs"
Cohesion: 0.07
Nodes (80): ADMIN_PW, admin_tls_uses_secure_host_cookie(), apply_is_redacted_versioned_idempotent_and_checked(), assert_complete(), audit_export_to_a_file_and_syslog_loses_nothing(), audit_ips(), b64(), bearer() (+72 more)

### Community 89 - "export.rs"
Cohesion: 0.15
Nodes (8): a_tls_session_the_collector_ended_is_not_reused(), BATCH, closing_collector(), IO_TIMEOUT, MAX_BACKOFF, POLL, RELOG, scratch()

### Community 90 - "App.svelte"
Cohesion: 0.06
Nodes (39): authed, Key, screens, view, IconName, { name, cls = "ico" }, PATHS, age (+31 more)

### Community 91 - "api.rs"
Cohesion: 0.06
Nodes (80): Admin, bad(), console(), host_matches(), reply(), service(), status_json(), unescape() (+72 more)

### Community 92 - "management/auth.rs"
Cohesion: 0.06
Nodes (46): attempt(), Auth, cookies(), Credential, Bearer, Invalid, None, Session (+38 more)

### Community 93 - "oidc.rs"
Cohesion: 0.08
Nodes (22): ALGORITHMS, claim_values(), decode(), DISCOVERY_STALE, DISCOVERY_TTL, enc(), form(), HTTP_TIMEOUT (+14 more)

### Community 94 - "Example TLS and ACME"
Cohesion: 0.20
Nodes (10): directory, email, storage, cert, key, name, tls, acme (+2 more)

### Community 95 - "Example CrowdSec and AppSec"
Cohesion: 0.20
Nodes (10): body_limit, failure_action, timeout, url, crowdsec, api_key_file, appsec, lapi_url (+2 more)

### Community 97 - "Throughput Benchmark Harness"
Cohesion: 0.36
Nodes (8): baseline_rate(), cpu_ticks(), load(), peak_rss_kb(), pids_of(), run(), bench.sh script, wait_port()

### Community 98 - "package.json"
Cohesion: 0.09
Nodes (27): description, devDependencies, axe-core@^4.14.0, pixelmatch@7, pngjs@7, puppeteer-core@^24.43.1, svelte@^5.57.3, svelte-check@^4.7.8 (+19 more)

### Community 99 - "yaml-editor.ts"
Cohesion: 0.08
Nodes (20): createEditor(), Glyph, glyphs, gutterDeco, GutterTint, gutterTint, inOrder(), lineDeco (+12 more)

### Community 100 - "HTTP2_UPSTREAM_VALIDATION.md"
Cohesion: 0.09
Nodes (20): HTTP/2 upstream: implementasi dan validasi, Integritas dan pemetaan, Pemakaian, Perbaikan dependency yang diperlukan, Performa, Perubahan implementasi, Stabilitas H2 upstream, Uji fungsional dan regresi (+12 more)

### Community 101 - "Plan"
Cohesion: 0.14
Nodes (8): AppSec, CrowdSecPlugin, http_version(), Plan, pull(), Verdict, Allow, Block

### Community 102 - "Block Exploits Plugin"
Cohesion: 0.28
Nodes (5): all_rules(), categories_mask(), cost(), tautologies(), tautology()

### Community 103 - "Configuration.svelte"
Cohesion: 0.12
Nodes (19): actorName(), revisionHow(), revisionWho(), Revision, c, detail, detailError, detailLoading (+11 more)

### Community 104 - "Example Defaults"
Cohesion: 0.25
Nodes (8): defaults, compression, connect_timeout, keepalive_timeout, max_body_size, read_timeout, upstream_idle_timeout, write_timeout

### Community 105 - "coordinator.rs"
Cohesion: 0.10
Nodes (24): Value, ChangeRequest, ChangeResult, Coordinator, diff(), Drift, failpoint(), file_text() (+16 more)

### Community 106 - "Documentation and Roadmap Links"
Cohesion: 0.25
Nodes (8): 7. The `rules` plugin, Actions, `deny`, Examples, `file`, `proxy`, `redirect`, `respond`

### Community 107 - "cli.rs"
Cohesion: 0.08
Nodes (39): audit_ok(), AuditCmd, List, ConfigCmd, Apply, Edit, History, Rollback (+31 more)

### Community 108 - "CrowdSec IP Bit Masks"
Cohesion: 0.20
Nodes (6): Bits, .WIDTH, u128, .WIDTH, u32, .WIDTH

### Community 109 - "Dur"
Cohesion: 0.07
Nodes (26): F05: Duration multiplication overflow rejected, apply(), AcmeSection, AppSecSection, CacheSection, CrowdSecSection, Defaults, FailureAction (+18 more)

### Community 111 - ".find"
Cohesion: 0.17
Nodes (14): Files, Found, File, Listing, Missing, Redirect, Status, html_escape() (+6 more)

### Community 112 - "Alternating Binary Comparison Harness"
Cohesion: 0.48
Nodes (5): config(), cpu_ticks(), load(), ab.sh script, wait_port()

### Community 113 - "crypto.rs"
Cohesion: 0.11
Nodes (24): argon2(), check_password_policy(), dummy_verify(), HASH_LEN, hash_password(), hashes_are_salted(), hex(), ITERATIONS (+16 more)

### Community 115 - "with"
Cohesion: 0.07
Nodes (29): env, runs-on, steps, timeout-minutes, CONSOLE_SHOTS, CONSOLE_VISUAL_PLATFORM, jobs, console (+21 more)

### Community 116 - "CrowdSec AppSec Acquisition"
Cohesion: 0.33
Nodes (5): appsec_config, labels, type, listen_addr, source

### Community 117 - "httpc.rs"
Cohesion: 0.21
Nodes (3): Client, IDLE, Reply

### Community 118 - ".inspect_with"
Cohesion: 0.17
Nodes (10): attacks_are_caught_by_their_rule(), detect(), detect_with(), Hit, ordinary_requests_pass(), Place, Header, Path (+2 more)

### Community 119 - "RequestView"
Cohesion: 0.13
Nodes (11): Held, Gate, Answer, Check, Pass, Replace, Route, Local (+3 more)

### Community 120 - "PublicUrl"
Cohesion: 0.07
Nodes (28): AdminSection, AdminTls, check_admin(), check_admin_client_auth(), check_audit_export(), check_audit_syslog(), check_management_real_ip(), check_oidc() (+20 more)

### Community 121 - "run"
Cohesion: 0.23
Nodes (5): hostname(), Exporter, run(), SinkStatus, Stop

### Community 122 - "fsutil.rs"
Cohesion: 0.16
Nodes (4): lock_is_exclusive(), replace_file(), replaces_and_keeps_mode(), writes_through_symlinks()

### Community 123 - "sso.mjs"
Cohesion: 0.11
Nodes (15): engine, launch(), useTheme(), axeSrc, [base, out, only, widthsArg, themesArg], paths, report, screens (+7 more)

### Community 124 - "Post-fix Validation Memory"
Cohesion: 0.40
Nodes (4): Answer, Outcome, Q: ok languns perbaiki semua temuan ya,, dan setiap temuan fix languns di uji e2e ya,, dan kalo udah semua uji e2e semunaya dan uji stabilitas dan performasnya dan uji sekali algi apakah sduah tertutup, Source Nodes

### Community 125 - "Regression Test Helpers"
Cohesion: 0.40
Nodes (4): Answer, Outcome, Q: ini conduit dukunga ke upstream ini hanay di http/1 ya? http/2 belum?, Source Nodes

### Community 126 - "Regression Test Helpers"
Cohesion: 0.40
Nodes (4): Answer, Outcome, Q: loh kerjakan bro,, karena ada tool internal butuh http/2 upstream,, semua fitur di pingora kalo bisa ngapain gk di kerjakan di conduit bro, Source Nodes

### Community 127 - "PGO Training Script"
Cohesion: 0.60
Nodes (3): fetch(), pgo-train.sh script, urls()

### Community 128 - "Milestone 4: management foundation (design)"
Cohesion: 0.10
Nodes (21): API tokens, Authentication and authorization, Browser sessions, Build and enablement, Change coordinator, CLI, Configuration, External edits (+13 more)

### Community 129 - "fuzzing.rs"
Cohesion: 0.10
Nodes (18): F01: Single percent decoding policy and file lookup, access_log(), config(), ip_backends_only(), path(), route(), ROUTER, ROUTES (+10 more)

### Community 130 - "logger.rs"
Cohesion: 0.24
Nodes (4): benign(), chatty(), Logger, only_the_pool_race_is_benign()

### Community 131 - "CrowdSec Log Acquisition"
Cohesion: 0.50
Nodes (3): filenames, labels, type

### Community 132 - "Oidc"
Cohesion: 0.15
Nodes (13): clip(), Failure, Assurance, Denied, Expired, Invalid, NoRole, Provider (+5 more)

### Community 133 - "Web console (milestones 5 and 6): plan"
Cohesion: 0.12
Nodes (16): 6a completed, 5c and 6b (2026-11-12), Backend added for the console, Backend work the console still needs, Core workflows, Decisions to make before 5a, Delivery, Design (Hallmark), Frontend (`console/`) (+8 more)

### Community 134 - "SyslogFacility"
Cohesion: 0.14
Nodes (13): SyslogFacility, Auth, Authpriv, Daemon, Local0, Local1, Local2, Local3 (+5 more)

### Community 135 - ".build"
Cohesion: 0.12
Nodes (16): hashing_is_sticky(), HashKey, ClientIp, Cookie, Header, None, Path, Uri (+8 more)

### Community 137 - "flows.mjs"
Cohesion: 0.11
Nodes (6): [base, out], docText(), editDraft(), errors, results, withView()

### Community 149 - "time"
Cohesion: 0.46
Nodes (9): api(), authentik(), down(), main(), run(), wait(), wait_db(), write() (+1 more)

### Community 150 - "every_accepted_algorithm_verifies_and_rejects_tampering"
Cohesion: 0.19
Nodes (16): b64(), check_claims(), claims(), claims_are_checked(), every_accepted_algorithm_verifies_and_rejects_tampering(), Expect, expect(), jwk() (+8 more)

### Community 151 - "visual.mjs"
Cohesion: 0.20
Nodes (13): baselineDir, cases(), compare(), emptied(), fixturesFile, here, keyOf(), [mode, base, out = "e2e/shots/visual"] (+5 more)

### Community 153 - "dependencies"
Cohesion: 0.13
Nodes (15): dependencies, @codemirror/commands@^6.11.1, @codemirror/lang-yaml@^6.1.3, @codemirror/language@^6.13.1, @codemirror/search@^6.7.2, @codemirror/state@^6.7.6, @codemirror/view@^6.43.15, @lezer/highlight@^1.2.5 (+7 more)

### Community 155 - "sync"
Cohesion: 0.19
Nodes (6): Applied, now(), parse_into(), Service, site_plugin_refuses_held_decisions(), sync()

### Community 156 - "json"
Cohesion: 0.16
Nodes (4): get(), main(), causes(), slope()

### Community 157 - "compilerOptions"
Cohesion: 0.14
Nodes (13): compilerOptions, isolatedModules, module, moduleResolution, noUncheckedIndexedAccess, skipLibCheck, strict, target (+5 more)

### Community 158 - "every_accepted_algorithm_verifies_and_rejects_tampering"
Cohesion: 0.24
Nodes (8): Key, KeyKind, Ed25519, P256, P384, P521, Rsa, verify_signature()

### Community 159 - "Origin"
Cohesion: 0.12
Nodes (14): Defects found and fixed during validation, Enterprise P1–P3 validation: proxy, admin mTLS and HSTS, audit export, Examined and found sound, Fixed: `password_login: loopback` bypass through a proxy on the same host (medium), Intermittent application E2E failure, Interoperability (P3), Known limits, Mutation checks (+6 more)

### Community 160 - "conduit console: design lock"
Cohesion: 0.20
Nodes (9): Components, conduit console: design lock, Files, From mockup to `console/`, Layout, Rules, Screens, Tokens (+1 more)

### Community 161 - "Built-in CrowdSec L7 bouncer"
Cohesion: 0.18
Nodes (8): Cloudflare (CDN in front of the origin), CrowdSec AppSec (WAF) checks, Built-in CrowdSec L7 bouncer, CrowdSec parser for conduits access log (deploy/crowdsec), CrowdSec full-loop tests, Pebble ACME test CA, ACME end-to-end test with Pebble, rate_limit plugin

### Community 162 - "README.md"
Cohesion: 0.22
Nodes (8): Development, Documentation, Features, Getting started, HTTP/2 upstream, License, Performance, Pingora fork

### Community 163 - "block_exploits plugin"
Cohesion: 0.15
Nodes (10): block_exploits categories and rule ids, block_exploits plugin, block_exploits attack and ordinary-request tests, Exploit categories (traversal, dotfiles, sqli, xss, php, rce, ssrf, scanners, spam), Active HTTP/TCP health checks, Load-balancing algorithms (round_robin, random, least_conn, Ketama hash), Exploit replay on 1,139,833 production requests, Upstream timeout 504 versus other failures 502 (+2 more)

### Community 164 - "Confirm.svelte"
Cohesion: 0.32
Nodes (7): armed, btn, busy, disarm(), key(), {
    label,
    confirm,
    run,
    sm = false,
    disabled = false,
  }, press()

### Community 165 - "audit/README.md"
Cohesion: 0.14
Nodes (10): Audit dan validasi Conduit, Batas hasil, Cara membaca laporan, Graphify, Context7 dan provenance, Matriks penutupan, Reproduksi pada checkout baru, Status saat ini, accepted_bits() (+2 more)

### Community 166 - "scripts"
Cohesion: 0.29
Nodes (7): scripts, build, capture, check, dev, e2e, test

### Community 167 - "Conn"
Cohesion: 0.20
Nodes (9): Conn, Tcp, Tls, Udp, header_field(), syslog(), syslog_messages_follow_rfc_5424(), SyslogSink (+1 more)

### Community 168 - "MessageDigest"
Cohesion: 0.40
Nodes (4): ct_eq(), at_hash(), at_hash_ok(), digest()

### Community 169 - "Select"
Cohesion: 0.22
Nodes (3): load_balancer(), LoadBalancer<S>, Select

### Community 170 - "ACME"
Cohesion: 0.24
Nodes (12): 11. TLS, ACME and client certificates, ACME, certbot, Certificate selection, file action (in-memory file response), Watched files (mtime, inode, size, follows symlinks), Let's Encrypt, listen section (http/https addresses) (+4 more)

### Community 171 - "Perbaikan dan validasi penutupan temuan"
Cohesion: 0.33
Nodes (6): Hasil suite dan pemeriksaan, Integritas dan batas kesimpulan, Matriks penutupan, Perbaikan dan validasi penutupan temuan, Performa release sebelum/sesudah, Stabilitas berkelanjutan

### Community 172 - "build-console.sh"
Cohesion: 0.83
Nodes (3): gz_size(), run(), build-console.sh script

### Community 173 - "console-check.sh"
Cohesion: 0.67
Nodes (3): CONSOLE_STATE, run(), console-check.sh script

### Community 174 - "Management guide"
Cohesion: 0.10
Nodes (21): Accounts, roles and tokens, Audit export, Backups, Behind a reverse proxy, Configuration changes, Direct edits of the file, Field-level edits, HSTS (+13 more)

### Community 176 - "Milestone 4 validation: management foundation"
Cohesion: 0.29
Nodes (7): Intermittent application E2E failures, Known limits, Milestone 4 validation: management foundation, Not run, Performance, Result, Tests

### Community 177 - ".compile"
Cohesion: 0.21
Nodes (11): FilesConfig, body(), Dir, files(), Hide, Name, Suffix, precompressed_try_files_browse_prefix() (+3 more)

### Community 178 - "server"
Cohesion: 0.20
Nodes (10): server, pid_file, shutdown_grace, shutdown_timeout, threads, transparent_huge_pages, upgrade_sock, upstream_keepalive_pool_size (+2 more)

### Community 181 - "Encoding"
Cohesion: 0.18
Nodes (5): Accepted, Encoding, Br, Gzip, Zstd

### Community 184 - "AuditRecord"
Cohesion: 0.24
Nodes (6): file_follows_rotation_and_heals_a_torn_line(), FileSink, lines(), record(), record_json(), records_are_versioned_json()

### Community 185 - "Response compression (gzip, br, zstd, level 1)"
Cohesion: 0.40
Nodes (6): 5. Sites, CrowdSec AppSec (WAF) inspection, CrowdSec bouncer section (stream-mode decisions), crowdsec plugin, Host names and routing, Timeouts in one place

### Community 186 - "ClientStatus"
Cohesion: 0.17
Nodes (6): ClientStatus, Invalid, Missing, Valid, distinguished_name(), subject_as_rfc4514()

### Community 188 - "statics"
Cohesion: 0.25
Nodes (8): statics, expression, meta, parsed, target, value, metrics(), metrics_name_each_destination()

### Community 190 - "runtime"
Cohesion: 0.32
Nodes (11): acme_challenge(), acme_challenge_from_memory(), body_limit_and_default_site(), host_parsing(), https_redirect_runs_before_plugins(), plugins_see_normalized_path_and_client(), req(), routed_requests_skip_files_and_change_target() (+3 more)

### Community 199 - "PoolConfig"
Cohesion: 0.22
Nodes (8): Balance, Hash, LeastConn, Random, RoundRobin, default_h2_streams(), PassiveConfig, PoolConfig

### Community 200 - "step"
Cohesion: 0.33
Nodes (6): a_full_batch_asks_for_the_next_at_once(), Collect, delivery_moves_the_mark_only_after_sending(), note(), Sink, step()

### Community 201 - "OpState"
Cohesion: 0.20
Nodes (8): OpState, Active, Applying, Failed, Persisted, Prepared, RolledBack, OpUpdate

### Community 217 - "health_check"
Cohesion: 0.25
Nodes (9): expect, fall, interval, path, rise, timeout, type, health_check (+1 more)

### Community 218 - ".file"
Cohesion: 0.31
Nodes (5): F02: Descriptor fallback and pinned directory listing, open_beneath(), read_exact_at(), reply(), show()

### Community 219 - "Part"
Cohesion: 0.25
Nodes (7): Part, Host, Lit, Path, RequestUri, Scheme, Template

### Community 220 - "Current local validation"
Cohesion: 0.25
Nodes (7): Brand assets in project documentation, Current local validation, server_header end-to-end test, Local test results, 111 application unit tests passed, Final validation and documentation navigation, Project README overview

### Community 221 - "AuditExport"
Cohesion: 0.25
Nodes (7): AuditExport, AuditFile, AuditSyslog, SyslogTransport, Tcp, Tls, Udp

### Community 222 - "10. Response cache"
Cohesion: 0.29
Nodes (7): 10. Response cache, `Cache-Status` and the log, Freshness, revalidation and failures, Keys and variants, Purging, What is stored, What may be served from the cache

### Community 223 - "UpstreamHttpVersion"
Cohesion: 0.33
Nodes (6): Upstream HTTP version policy, Upstream protocol behavior, UpstreamHttpVersion, Auto, Http1, Http2

### Community 224 - "Candidate"
Cohesion: 0.33
Nodes (4): Candidate, Part, Lit, Path

### Community 225 - "pathbuf"
Cohesion: 0.47
Nodes (3): content_type(), main(), walk()

### Community 226 - "Remedy"
Cohesion: 0.47
Nodes (3): Remedy, Ban, Captcha

### Community 227 - ".peer"
Cohesion: 0.40
Nodes (3): Protocol isolation and HTTP/2 health checks, HTTP/2 connection stream limit, Cleartext HTTP/2 prior knowledge

## Knowledge Gaps
- **219 isolated node(s):** `Open`, `Authenticated`, `Shared`, `Exclusive`, `Tls` (+214 more)
  These have ≤1 connection - possible missing edges or undocumented components. (Counts symbols only; 1391 node(s) total have ≤1 connection when file, concept and rationale nodes are included.)
- **59 thin communities (<3 nodes) omitted from report** — run `graphify query` to explore isolated nodes.

## Work-memory lessons

**Preferred sources** — corroborated by past sessions; start here.
- `cache.rs` (2× useful, score=1.997637697) _(code changed — re-verify)_
- `files.rs` (2× useful, score=1.997637697)
- `proxy.rs` (2× useful, score=1.997637697) _(code changed — re-verify)_

## Suggested Questions
_Questions this graph is uniquely positioned to answer:_

- **Why does `Milestone 4: management foundation (design)` connect `Milestone 4: management foundation (design)` to `Planned Management and UI`?**
  _High betweenness centrality (0.243) - this node is a cross-community bridge._
- **Are the 7 inferred relationships involving `Management` (e.g. with `Admin` and `console()`) actually correct?**
  _`Management` has 7 INFERRED edges - model-reasoned connections that need verification._
- **What connects `Open`, `Authenticated`, `Shared` to the rest of the system?**
  _219 weakly-connected nodes found - possible documentation gaps or missing edges._
- **Should `Forward and Basic Auth` be split into smaller, more focused modules?**
  _Cohesion score 0.06949152542372881 - nodes in this community are weakly interconnected._
- **Why does `Change coordinator` connect `Milestone 4: management foundation (design)` to `Form.svelte`?**
  _High betweenness centrality (0.233) - this node is a cross-community bridge._
- **Should `src/config.rs` be split into smaller, more focused modules?**
  _Cohesion score 0.062040816326530614 - nodes in this community are weakly interconnected._
- **Why does `Apply` connect `Form.svelte` to `Milestone 4: management foundation (design)`?**
  _High betweenness centrality (0.232) - this node is a cross-community bridge._