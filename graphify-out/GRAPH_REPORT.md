# Graph Report - conduit  (2026-11-11)

## Corpus Check
- 97 files · ~180,352 words
- Verdict: corpus is large enough that graph structure adds value.
- Unclassified: 14 file(s) not represented in the graph (top: (none) 9, .ico 1, .logrotate 1)

## Summary
- 3258 nodes · 7766 edges · 195 communities (142 shown, 53 thin omitted)
- Extraction: 96% EXTRACTED · 4% INFERRED · 0% AMBIGUOUS · INFERRED: 272 edges (avg confidence: 0.81)
- Token cost: 0 input · 0 output

## Graph Freshness
- Built from commit: `54010bdc`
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
- MatchConfig
- HTTP2 Streaming and Tests
- Site
- Upstream Passive Ejection
- Value Formats Docs
- Proxy Comparison Script
- Access Log File IO
- CertStore
- Prometheus Metrics Registry
- read_all
- .inspect
- Proxy Comparison Script
- Main Entry and Listeners
- UpstreamRef
- Decision
- Block Exploits Detector
- grpc.py
- files.rs
- health_check
- Example Global Configuration
- CrowdSec Client
- Shared
- Configuration Reference and nginx Mapping
- Local
- Example Plugin Settings
- Configuration Reference and nginx Mapping
- grpc.py
- Net
- Exploit Rule Categories
- Proxy Features and Architecture
- Historical Runtime Recheck
- Cache Store and Purge
- Access Log Writer Shards
- Exploit Scan Engine
- Brand Assets
- WebSocket Soak Client
- Cacheability and Variants
- Parity Script
- Configuration Reference and nginx Mapping
- store.rs
- HTTP2 Pool Protocol Selection
- Proxy Features and Architecture
- Static File Lookup and Listings
- CrowdSec Stream Deserializer
- Stability Tests and Soak Evidence
- Trusted Client IP Resolution
- Example Site Settings
- json
- Admin API
- Proxy Features and Architecture
- storage_round_trip
- Example Files and Basic Auth
- configuration.md
- Historical Static Audit
- Proxy Response Status and Headers
- Conduit management and Web UI roadmap
- Cache Hit Body Handling
- Access Log Entry Encoding
- Encoding
- HTTP2 Pool Protocol Selection
- Configuration Reference and nginx Mapping
- Static Files and Response Compression
- RFC 3339 Time Formatting
- mTLS E2E Tests
- Mixed Traffic Soak Harness
- ACME Key and CSR
- test_grpc.py
- Block Exploits Plugin
- management.rs
- .due
- Parity Script
- api.rs
- management/auth.rs
- ACME Key and CSR
- Example TLS and ACME
- Example CrowdSec and AppSec
- Parity Stub Backend
- Throughput Benchmark Harness
- Static File Configuration Tests
- Cache Storage Round Trip
- README.md
- Plan
- Block Exploits Plugin
- Proxy Features and Architecture
- Example Defaults
- coordinator.rs
- Documentation and Roadmap Links
- cli.rs
- CrowdSec IP Bit Masks
- Dur
- CrowdSec
- redact.rs
- Alternating Binary Comparison Harness
- crypto.rs
- Access Log Fuzz RNG
- Static File Lookup and Listings
- CrowdSec AppSec Acquisition
- httpc.rs
- Exploit Scan Engine
- RequestView
- fuzzing.rs
- Validated audit findings closed
- Net
- Cacheability and Variants
- Post-fix Validation Memory
- Regression Test Helpers
- Regression Test Helpers
- PGO Training Script
- Milestone 4: management foundation (design)
- pathnorm.rs
- logger.rs
- CrowdSec Log Acquisition
- HTTP/2 implementation and validation results
- Web console (milestones 5 and 6): plan
- plan
- Balance
- PGO Build Script
- rotation_and_reload_under_load
- Fuzz Runner Script
- Cargo Crates
- Release Build Script
- deploy.sh script
- duration
- Management guide
- mod.rs
- Milestone 4 validation: management foundation
- ActionConfig
- server
- OpState
- .build
- health_check
- report.py
- audit/README.md
- Protocol upgrade modes (upgrade: websocket | any | off)
- 3. Global sections
- Change coordinator
- StrMatch
- UpgradeMode

## God Nodes (most connected - your core abstractions)
1. `Result` - 53 edges
2. `Pingora fork (vendor/pingora, branch conduit)` - 48 edges
3. `RequestView` - 40 edges
4. `Coordinator` - 39 edges
5. `Local` - 39 edges
6. `Shared` - 37 edges
7. `Pool` - 37 edges
8. `http()` - 35 edges
9. `Ctx` - 34 edges
10. `Dur` - 34 edges

## Surprising Connections (you probably didn't know these)
- `Planned management authentication and roles` --conceptually_related_to--> `Admin`  [INFERRED]
  docs/roadmap.md → src/admin.rs
- `One backend configuration contract` --conceptually_related_to--> `Runtime`  [INFERRED]
  docs/roadmap.md → src/runtime.rs
- `F07: bukan asumsi tentang internal sketch` --references--> `request()`  [INFERRED]
  graphify-out/memory/query_20261110_083252_422cf94f_cek_lagi___apakah_temuan_itu_bener_bener_bug_atau.md → docs/audit/recheck_runtime.py
- `Matriks keputusan akhir` --references--> `request()`  [INFERRED]
  graphify-out/memory/query_20261110_083252_422cf94f_cek_lagi___apakah_temuan_itu_bener_bener_bug_atau.md → docs/audit/recheck_runtime.py
- `c4cce19: task_pipe HTTP/1 task channel` --semantically_similar_to--> `JSON access log (per-worker buffers)`  [INFERRED] [semantically similar]
  vendor/README.md → docs/technical.md

## Import Cycles
- 2-file cycle: `src/limits.rs -> src/plugin.rs -> src/limits.rs`
- 2-file cycle: `src/proxy.rs -> src/tls.rs -> src/proxy.rs`
- 2-file cycle: `src/proxy.rs -> src/upstream.rs -> src/proxy.rs`
- 2-file cycle: `src/plugin.rs -> src/replace.rs -> src/plugin.rs`
- 2-file cycle: `src/crowdsec.rs -> src/plugin.rs -> src/crowdsec.rs`
- 2-file cycle: `src/metrics.rs -> src/runtime.rs -> src/metrics.rs`
- 3-file cycle: `src/limits.rs -> src/plugin.rs -> src/replace.rs -> src/limits.rs`
- 3-file cycle: `src/metrics.rs -> src/tls.rs -> src/proxy.rs -> src/metrics.rs`
- 3-file cycle: `src/proxy.rs -> src/runtime.rs -> src/tls.rs -> src/proxy.rs`
- 3-file cycle: `src/plugin.rs -> src/upstream.rs -> src/proxy.rs -> src/plugin.rs`
- 3-file cycle: `src/proxy.rs -> src/rules.rs -> src/upstream.rs -> src/proxy.rs`
- 3-file cycle: `src/proxy.rs -> src/runtime.rs -> src/upstream.rs -> src/proxy.rs`
- 3-file cycle: `src/metrics.rs -> src/runtime.rs -> src/upstream.rs -> src/metrics.rs`
- 3-file cycle: `src/crowdsec.rs -> src/proxy.rs -> src/plugin.rs -> src/crowdsec.rs`
- 3-file cycle: `src/crowdsec.rs -> src/metrics.rs -> src/runtime.rs -> src/crowdsec.rs`
- 3-file cycle: `src/crowdsec.rs -> src/proxy.rs -> src/runtime.rs -> src/crowdsec.rs`
- 4-file cycle: `src/plugin.rs -> src/route.rs -> src/upstream.rs -> src/proxy.rs -> src/plugin.rs`
- 4-file cycle: `src/proxy.rs -> src/rules.rs -> src/route.rs -> src/upstream.rs -> src/proxy.rs`
- 4-file cycle: `src/cache.rs -> src/rules.rs -> src/upstream.rs -> src/proxy.rs -> src/cache.rs`
- 4-file cycle: `src/limits.rs -> src/metrics.rs -> src/runtime.rs -> src/plugin.rs -> src/limits.rs`

## Hyperedges (group relationships)
- **Planned consistent management changes** — docs_roadmap_shared_configuration_contract, docs_roadmap_revision_conflict_control, docs_roadmap_yaml_write_ownership, docs_roadmap_durable_configuration_apply [EXTRACTED 1.00]
- **Verified fixes and preserved documented behavior** — docs_audit_fix_validation, docs_audit_fix_validation_f01, docs_audit_fix_validation_f02, docs_audit_fix_validation_f03, docs_audit_fix_validation_f04, docs_audit_fix_validation_f05, docs_audit_fix_validation_f06, docs_audit_fix_validation_f07, docs_audit_fix_validation_f08, docs_audit_fix_validation_f09, docs_audit_fix_validation_f10 [EXTRACTED 1.00]
- **Inputs to the cache key that prevent cache poisoning** — docs_configuration_cache_key, docs_configuration_forward_auth, docs_configuration_mtls, docs_configuration_trusted_proxy_headers, docs_configuration_proxy_action, docs_technical_body_replace [EXTRACTED 1.00]
- **Plugins that can answer (end) the request** — docs_configuration_rules_plugin, docs_technical_ip_filter, docs_configuration_crowdsec_plugin, docs_configuration_rate_limit, docs_configuration_concurrency, docs_technical_basic_auth, docs_configuration_forward_auth, docs_technical_block_exploits [EXTRACTED 1.00]
- **Phase three core stability validation** — docs_technical_upstream_flapping_test, docs_technical_soak_24h_results, docs_technical_fuzzing, docs_technical_panic_audit, docs_technical_open_websockets_upgrade_test, docs_technical_parity_test [EXTRACTED 1.00]
- **Soak harness evidence and failure attribution** — docs_technical_soak_events, docs_technical_soak_samples, docs_technical_soak_report, docs_technical_soak_archives, docs_technical_soak_upgrade_failure_guard [EXTRACTED 1.00]
- **Pingora ten performance patches** — vendor_readme_patch_79bf391, vendor_readme_patch_32d98ca, vendor_readme_patch_ecef83b, vendor_readme_patch_9586c10, vendor_readme_patch_c448eff, vendor_readme_patch_9c64421, vendor_readme_patch_3357c9e, vendor_readme_patch_bb3859d, vendor_readme_patch_c4cce19, vendor_readme_patch_0a6aee4 [EXTRACTED 1.00]
- **Backend failure handling (selection, retries, ejection, health checks)** — docs_configuration_backend_selection, docs_configuration_retries, docs_configuration_passive_ejection, docs_configuration_active_health_checks, docs_configuration_upstream_pools [INFERRED 0.85]

## Communities (195 total, 53 thin omitted)

### Community 0 - "replace.rs"
Cohesion: 0.12
Nodes (20): BodyReplaceConfig, ReplacePair, Gate, Answer, Check, Pass, Replace, Route (+12 more)

### Community 1 - "Forward and Basic Auth"
Cohesion: 0.07
Nodes (34): basic(), basic_auth_flow(), basic_auth_settings(), BasicAuth, cache_key(), CACHE_KEY, check(), config() (+26 more)

### Community 2 - "src/config.rs"
Cohesion: 0.08
Nodes (21): AccessLogSection, acme_section(), AdminSection, AdminTls, check_admin(), Config, DefaultSite, example_config_builds() (+13 more)

### Community 3 - "upstream.rs"
Cohesion: 0.09
Nodes (9): EPOCH, HealthService, load_balancer(), MAX_ITERATIONS, PROBE_HTTP, PROBE_TCP, resolve(), Resolved (+1 more)

### Community 4 - "End-to-End Tests"
Cohesion: 0.06
Nodes (41): Answer, auth_service(), backend_state(), body_exchange(), body_upstream(), BOUNCER_KEY, cache_upstream(), Counts (+33 more)

### Community 5 - "Proxy Response Status and Headers"
Cohesion: 0.07
Nodes (20): ACME_PREFIX, BASE, CACHE_STATUS, each_worker_thread_has_its_own_pool_group(), header_str(), new_request_id(), request_ids(), split_target() (+12 more)

### Community 6 - "Proxy Features and Architecture"
Cohesion: 0.07
Nodes (35): block_exploits categories and rule ids, scripts/ab.sh A/B harness, Authentication tests, block_exploits plugin, block_exploits attack and ordinary-request tests, Stale cache revalidation and stale-if-error, Response-cache tests, clippy -D warnings (+27 more)

### Community 7 - "FIX_VALIDATION.md"
Cohesion: 0.10
Nodes (20): F02: Descriptor fallback and pinned directory listing, F03: Cache authority includes the original port, F04: Documented fresh cache retention preserved, F09: Explicit Vary preserves unknown content codings, F10: README Server header contract aligned, Graph provenance and runtime-proof boundary, Hasil suite dan pemeriksaan, Integritas dan batas kesimpulan (+12 more)

### Community 8 - "ACME Key and CSR"
Cohesion: 0.07
Nodes (16): AcmeService, Ari, backoff(), backoff_grows_and_caps(), cert_id(), challenge_answer(), challenge_tokens_are_withdrawn(), CHALLENGES (+8 more)

### Community 9 - "Per-site Plugin Chain"
Cohesion: 0.07
Nodes (25): CrowdSecPluginConfig, HeaderOps, HeadersConfig, IpFilterConfig, PluginConfig, BasicAuth, BlockExploits, BodyReplace (+17 more)

### Community 10 - "Pingora Fork and Stability Patches"
Cohesion: 0.07
Nodes (29): Real-binary end-to-end tests, prepare-vendor.sh script, CasedHeaderName, daemon_wait_for_ready, Docker release build includes vendored Pingora, FlushTrackingMock, H2 backport preparation and native validation, TransportConnector idle connection pool (+21 more)

### Community 11 - "HTTP2 Streaming and Tests"
Cohesion: 0.11
Nodes (12): open_upgrade(), Active, Io, Origin, origin(), proxy_config(), serve_h1(), serve_h2() (+4 more)

### Community 12 - "limits.rs"
Cohesion: 0.08
Nodes (20): ConcurrencyConfig, RateLimitConfig, carried(), CARRIED, chain(), check_status(), client(), Concurrency (+12 more)

### Community 13 - "Runtime Site Compilation"
Cohesion: 0.11
Nodes (20): F06: Zero or unrepresentable watcher interval rejected, AcmeSection, yaml(), acme_dir(), acme_plan(), acme_site(), acme_sites(), acme_storage_per_directory() (+12 more)

### Community 14 - "Proxy Session Hooks"
Cohesion: 0.14
Nodes (13): send(), compressible(), compressible_types(), Conduit, Ctx, decorate(), enable_compression(), final_status() (+5 more)

### Community 15 - "Body Replace Plugin"
Cohesion: 0.16
Nodes (14): ProxyConfig, RewriteConfig, bad_configs(), decoded_bytes_are_encoded_again(), encode_path(), path_prefix(), regex_rewrite(), Rewrite (+6 more)

### Community 16 - "TLS OpenSSL Bindings"
Cohesion: 0.06
Nodes (15): ask_client_certs(), ask_for_certificate(), client_hello_sni(), client_trust_from_file(), ClientStatus, Invalid, Missing, Valid (+7 more)

### Community 17 - "Rule Actions and Header Templates"
Cohesion: 0.08
Nodes (34): HeaderMatch, RuleConfig, Action, Deny, Proxy, Redirect, Respond, bad_rules_are_rejected() (+26 more)

### Community 18 - "Cache Storage Globals"
Cohesion: 0.07
Nodes (16): ENTRY_OVERHEAD, EVICTION, heuristic(), LOCK_AGE, LOCK, lock(), no_default_ttl(), outcome() (+8 more)

### Community 19 - "MatchConfig"
Cohesion: 0.20
Nodes (10): BlockExploitsConfig, ExploitException, ExploitMode, Block, Log, FilesConfig, MatchConfig, MtlsConfig (+2 more)

### Community 20 - "HTTP2 Streaming and Tests"
Cohesion: 0.26
Nodes (34): acme_with_pebble(), auth_plugins(), block_exploits(), crowdsec_bouncer_and_appsec(), docker(), echo_upstream(), end_to_end(), file_server() (+26 more)

### Community 21 - "Site"
Cohesion: 0.19
Nodes (22): request(), Effects, appsec(), client_cert(), client_cert_headers(), client_scheme(), Conn, decide() (+14 more)

### Community 22 - "Upstream Passive Ejection"
Cohesion: 0.13
Nodes (8): Chain, Lease, MemberStatus, now_ms(), passive_ejection_and_panic_mode(), pick(), Pool, Target

### Community 23 - "Value Formats Docs"
Cohesion: 0.07
Nodes (30): 10. Response cache, 12. Headers conduit adds and passes, 13. Protocol upgrades (WebSocket and others), 14. Compression, 15. Responses conduit generates, 16. Access log, 17. Admin endpoints and metrics, 18. Coming from nginx (+22 more)

### Community 24 - "Proxy Comparison Script"
Cohesion: 0.13
Nodes (18): configs(), hcm(), listener(), Container, container_name(), docker_rm(), main(), med() (+10 more)

### Community 25 - "Access Log File IO"
Cohesion: 0.09
Nodes (13): ESCAPE, FLUSH_EVERY, HEX, HIGHS, int(), needs_escape(), ONES, OpenFile (+5 more)

### Community 26 - "CertStore"
Cohesion: 0.13
Nodes (9): F08: Wildcard certificate override and coverage corrected, CertConfig, CertKey, CertResolver, CertStore, mismatched_key_rejected(), selection_order(), subject_as_rfc4514() (+1 more)

### Community 27 - "Prometheus Metrics Registry"
Cohesion: 0.09
Nodes (8): result_index(), CLASSES, forget_site(), LATENCY_BUCKETS, lazy!, PROCESS, SiteMetrics, status_classes()

### Community 28 - "read_all"
Cohesion: 0.28
Nodes (12): cpu_time(), dechunk(), exchange(), file_descriptors_run_out(), https(), parse(), raw_http(), raw_request() (+4 more)

### Community 29 - ".inspect"
Cohesion: 0.19
Nodes (8): appsec_request_shape(), forwarded(), http_version(), Verdict, Allow, Block, verdict_status(), X_API_KEY

### Community 30 - "Proxy Comparison Script"
Cohesion: 0.20
Nodes (12): main(), launch(), cert(), fingerprint(), main(), reloaded(), origin(), port() (+4 more)

### Community 31 - "Main Entry and Listeners"
Cohesion: 0.08
Nodes (13): check(), Cli, Cmd, Check, Manage, Run, DEFAULT_CONFIG, GLOBAL (+5 more)

### Community 32 - "UpstreamRef"
Cohesion: 0.11
Nodes (14): Upstream HTTP version policy, Upstream protocol behavior, BackendConfig, or_default(), PoolConfig, UpstreamHttpVersion, Auto, Http1 (+6 more)

### Community 33 - "Decision"
Cohesion: 0.18
Nodes (8): Decision, Family, Family<K>, Map, Slot, Many, One, Table

### Community 34 - "Block Exploits Detector"
Cohesion: 0.09
Nodes (20): AGENT, Attack, ATTACKS, attacks_are_caught_by_their_rule(), detect(), ENGINE, every_rule_has_an_attack(), H (+12 more)

### Community 36 - "files.rs"
Cohesion: 0.09
Nodes (24): CHUNK, conditionals_and_ranges(), content_type(), content_types(), etag_listed(), FileReply, http_date(), LIST_LIMIT (+16 more)

### Community 37 - "health_check"
Cohesion: 0.12
Nodes (16): url, weight, eject, failures, backends, backends, balance, hash_key (+8 more)

### Community 38 - "Example Global Configuration"
Cohesion: 0.11
Nodes (17): access_log, path, queue_capacity, admin, listen, cache, lock_timeout, max_object_size (+9 more)

### Community 39 - "CrowdSec Client"
Cohesion: 0.09
Nodes (17): APPSEC_WARNED, BAN_PAGE, base_url(), EPOCH, LAPI_DEADLINE, LAPI_MAX_RESPONSE, LAPI_TIMEOUT, MAX_BODY (+9 more)

### Community 40 - "Shared"
Cohesion: 0.11
Nodes (15): ReloadStatus, Shared, Applied, ConfigObserver, Gate, pending_restart(), record(), ReloadCore (+7 more)

### Community 41 - "Configuration Reference and nginx Mapping"
Cohesion: 0.26
Nodes (13): Cache purge endpoint, Freshness, revalidation, stale serving and cache lock, Cache storage rules (RFC 9111, stricter), `concurrency`, Fixed-size counting sketch, Match conditions (match: block), Coming from nginx: directive equivalents, Plugin chain and suggested order (+5 more)

### Community 42 - "Local"
Cohesion: 0.23
Nodes (8): Local, Step, Answer, Check, Pass, acme_response(), check_client_cert(), refused()

### Community 43 - "Example Plugin Settings"
Cohesion: 0.09
Nodes (22): except, skip_params, replace, types, max, copy_headers, url, response (+14 more)

### Community 44 - "Configuration Reference and nginx Mapping"
Cohesion: 0.14
Nodes (14): description, filter, name, onsuccess, 8. The other plugins, `basic_auth`, `block_exploits`, `body_replace` (+6 more)

### Community 45 - "grpc.py"
Cohesion: 0.21
Nodes (7): atomic_json(), client(), main(), publish(), serve(), connection(), unpack_frames()

### Community 46 - "Net"
Cohesion: 0.15
Nodes (12): renewal_from_lifetime(), d(), ip(), lookup_cost(), V4, Remedy, Ban, Captcha (+4 more)

### Community 47 - "Exploit Rule Categories"
Cohesion: 0.11
Nodes (16): Category, .ALL, Dotfiles, Php, Rce, Scanners, Spam, Sqli (+8 more)

### Community 49 - "Proxy Features and Architecture"
Cohesion: 0.10
Nodes (16): Built-in ACME client (HTTP-01, ARI), conduit check (config validation), Active HTTP/TCP health checks, Hot reload without dropped connections, Load-balancing algorithms (round_robin, random, least_conn, Ketama hash), Pebble ACME test CA, ACME end-to-end test with Pebble, Production rollout began in November 2026 (+8 more)

### Community 50 - "Historical Runtime Recheck"
Cohesion: 0.10
Nodes (20): Answer, Artefak reproduksi, Bukti per temuan, F01: ada kontrol yang membedakan bug dari konfigurasi terbuka, F02: fallback rentan race, tetapi symlink biasa bukan bypass, F03: miss pertama, hit salah authority, dan control baru, F04: perilaku nyata, tetapi klasifikasi bug ditarik, F05: overflow diuji dengan Rust, termasuk mode teroptimisasi (+12 more)

### Community 51 - "Cache Store and Purge"
Cohesion: 0.30
Nodes (4): lock_shard(), Object, Shard, Store

### Community 52 - "Access Log Writer Shards"
Cohesion: 0.17
Nodes (5): AccessLog, lock(), Shard, Shards, Writer

### Community 53 - "Exploit Scan Engine"
Cohesion: 0.18
Nodes (14): after(), contains(), decode_query(), decoding(), Engine, fuzz_check(), has_escape(), header_suspect() (+6 more)

### Community 54 - "Brand Assets"
Cohesion: 0.15
Nodes (15): conduit-app-icon.svg, Conduit brand assets, Ember palette, favicon.svg / favicon.ico, Geist typeface (SemiBold 600, Regular 400, Mono 400), Lanes mark, conduit-logo-*-ember.svg / conduit-mark-ember.svg, conduit-logo-horizontal.svg (+7 more)

### Community 55 - "WebSocket Soak Client"
Cohesion: 0.20
Nodes (11): client(), shorts(), connect(), echo(), frame(), long_lived(), read_frame(), serve() (+3 more)

### Community 56 - "Cacheability and Variants"
Cohesion: 0.16
Nodes (12): meta, eligibility(), keys_and_variants(), req(), resp(), site(), SiteCache, stored() (+4 more)

### Community 57 - "Parity Script"
Cohesion: 0.25
Nodes (5): fetch(), hosts_from(), main(), run(), read_cases()

### Community 58 - "Configuration Reference and nginx Mapping"
Cohesion: 0.14
Nodes (27): 5. Sites, Authelia / Authentik / oauth2-proxy, Headers conduit adds to client responses, Cloudflare, Response compression (gzip, br, zstd, level 1), `default_site`, defaults section (timeouts, max_body_size, compression), File responses (ETag, conditionals, ranges, MIME) (+19 more)

### Community 59 - "store.rs"
Cohesion: 0.06
Nodes (52): LoginOk, tokens(), admin(), ApiToken, audit_round_trip_and_prune(), AuditRecord, create_private(), db() (+44 more)

### Community 60 - "HTTP2 Pool Protocol Selection"
Cohesion: 0.11
Nodes (11): Protocol isolation and HTTP/2 health checks, HTTP/2 connection stream limit, Cleartext HTTP/2 prior knowledge, HealthCheckConfig, ProbeType, Http, Tcp, LoadBalancer<S> (+3 more)

### Community 61 - "Proxy Features and Architecture"
Cohesion: 0.09
Nodes (23): write(), Apache httpd, scripts/bench.sh benchmark and regression gate, Benchmark, Cross-proxy cgroup CPU and anonymous-memory comparison, Benchmark gate with baseline-fixed rates and p99 tolerances, Caddy, Comparison with other reverse proxies (+15 more)

### Community 62 - "Static File Lookup and Listings"
Cohesion: 0.16
Nodes (14): Accepted, Files, Found, File, Listing, Missing, Redirect, Status (+6 more)

### Community 63 - "CrowdSec Stream Deserializer"
Cohesion: 0.13
Nodes (4): Apply, List, List<'_, '_, S>, &mut Apply<'_, S>

### Community 64 - "Stability Tests and Soak Evidence"
Cohesion: 0.11
Nodes (18): Cache purge endpoint (POST /cache/purge), Daemon readiness smoke (2026-11-10: 255,136 requests, 2 upgrades), Graceful binary upgrade (socket handover), Graceful upgrade test, upgrade_with_open_websockets test, Panic and misbehaving-client audit, Prometheus metrics, 24-hour soak (2026-11-08/09: 56.2 million requests) (+10 more)

### Community 65 - "Trusted Client IP Resolution"
Cohesion: 0.26
Nodes (9): canonical(), Cidr, cidr_contains(), CLOUDFLARE, ip(), RealIp, recursive_skips_trusted_hops(), trusted_peer_header_used() (+1 more)

### Community 66 - "Example Site Settings"
Cohesion: 0.09
Nodes (22): default_ttl, stale_if_error, ca, sites, acme, cache, compression, force_https (+14 more)

### Community 67 - "json"
Cohesion: 0.17
Nodes (5): accepted_bits(), main(), normalize(), get(), main()

### Community 68 - "Admin API"
Cohesion: 0.28
Nodes (6): Admin, bad(), reply(), service(), unescape(), unix()

### Community 69 - "Proxy Features and Architecture"
Cohesion: 0.11
Nodes (14): Commands, conduit: technical documentation, Deferred features (session tickets, OCSP, admin API, OpenTelemetry, captcha, DNS-01), Features, HTTP/1.1 and HTTPS throughput analysis, HTTP/1.1 and HTTPS throughput, Phase 2 (ACME, CrowdSec, limits, mTLS, auth), Phase 1 targets (+6 more)

### Community 70 - "storage_round_trip"
Cohesion: 0.19
Nodes (5): key(), purge(), push_framed(), storage_round_trip(), tracked()

### Community 71 - "Example Files and Basic Auth"
Cohesion: 0.13
Nodes (15): htpasswd, match, match, root, strip_prefix, try_files, method, path (+7 more)

### Community 72 - "configuration.md"
Cohesion: 0.16
Nodes (18): 11. TLS, ACME and client certificates, `access_log`, ACME, Admin endpoints (/metrics, /healthz, /status, /cache/purge), Cache-Status header (RFC 9211), certbot, Certificate selection, conduit check command (+10 more)

### Community 73 - "Historical Static Audit"
Cohesion: 0.13
Nodes (14): Answer, Arsitektur yang terbentuk, Audit mendalam Conduit, Cakupan dan batas kejujuran, Cara membaca paket audit, Invarian yang benar-benar penting, Outcome, Pemeriksaan dokumentasi terkini (+6 more)

### Community 74 - "Proxy Response Status and Headers"
Cohesion: 0.30
Nodes (14): acme_challenge(), acme_challenge_from_memory(), answer(), body_limit_and_default_site(), client_certificates(), host_parsing(), https_redirect_runs_before_plugins(), plugins_see_normalized_path_and_client() (+6 more)

### Community 75 - "Conduit management and Web UI roadmap"
Cohesion: 0.14
Nodes (14): Authentication and authorization, Conduit management and Web UI roadmap, Current foundation and missing work, Durable apply, rollback and recovery, Enterprise scope, External YAML edits, Generic OIDC, Authentik and ZITADEL, Lightweight UI and observability (+6 more)

### Community 77 - "Access Log Entry Encoding"
Cohesion: 0.23
Nodes (9): Entry, entry(), full_shard_drops_and_counts(), hostile_values_stay_one_line(), ip(), json_line(), line(), millis() (+1 more)

### Community 78 - "Encoding"
Cohesion: 0.29
Nodes (4): Encoding, Br, Gzip, Zstd

### Community 79 - "HTTP2 Pool Protocol Selection"
Cohesion: 0.20
Nodes (13): 4. Upstream pools, Active health checks, Backend DNS resolution at load time, Backend selection with fallback, Backends and DNS, Balancing, Choosing a backend, Passive ejection (+5 more)

### Community 80 - "Configuration Reference and nginx Mapping"
Cohesion: 0.20
Nodes (15): 6. Match conditions, deny action, file action (in-memory file response), Responses conduit generates (status table, HTML status page), Header conditions, Path normalization, proxy action (routing and path rewrite), redirect action and placeholders (+7 more)

### Community 81 - "Static Files and Response Compression"
Cohesion: 0.22
Nodes (5): Static-file conditional requests and single byte ranges, Static file server (files:), Static file-server tests, RFC 9110 (HTTP semantics), Upstream Brotli finalization (b5dea5a, PR 1021, issue 1013)

### Community 82 - "RFC 3339 Time Formatting"
Cohesion: 0.23
Nodes (7): ser_ts(), civil_from_days(), known_instants(), rfc3339(), rfc3339_millis(), seconds_part(), write_rfc3339_millis()

### Community 83 - "mTLS E2E Tests"
Cohesion: 0.31
Nodes (5): Ca, cert_builder(), ec_key(), mtls_get(), MtlsReply

### Community 84 - "Mixed Traffic Soak Harness"
Cohesion: 0.36
Nodes (12): cert(), cleanup(), event(), every(), flap(), keep_log(), probe_protocol(), rotate_log() (+4 more)

### Community 85 - "ACME Key and CSR"
Cohesion: 0.29
Nodes (8): asn1_unix(), bundle(), csr(), csr_names_every_host(), inspect(), issued(), new_key(), stored_bundle_loads_and_identifies()

### Community 87 - "Block Exploits Plugin"
Cohesion: 0.27
Nodes (7): block_and_log_modes(), BlockExploits, detect_with(), Hit, may_log(), plugin(), settings()

### Community 88 - "management.rs"
Cohesion: 0.08
Nodes (41): lock_is_exclusive(), lock_path(), replace_file(), replaces_and_keeps_mode(), WriteLock, writes_through_symlinks(), ADMIN_PW, admin_tls_uses_secure_host_cookie() (+33 more)

### Community 89 - ".due"
Cohesion: 0.14
Nodes (17): acme_err(), at(), Connected, Due, At, Now, failure_detail(), lifetime_renewal() (+9 more)

### Community 90 - "Parity Script"
Cohesion: 0.18
Nodes (5): category(), main(), make_browser(), run(), main()

### Community 91 - "api.rs"
Cohesion: 0.12
Nodes (51): audit_purge(), auth_session(), authorize(), base(), BaseBody, blocking(), change_password(), client_ip() (+43 more)

### Community 92 - "management/auth.rs"
Cohesion: 0.06
Nodes (44): ManagementSection, MonitoringAccess, Authenticated, Open, attempt(), Auth, cookies(), Credential (+36 more)

### Community 94 - "Example TLS and ACME"
Cohesion: 0.20
Nodes (10): directory, email, storage, cert, key, name, tls, acme (+2 more)

### Community 95 - "Example CrowdSec and AppSec"
Cohesion: 0.20
Nodes (10): body_limit, failure_action, timeout, url, crowdsec, api_key_file, appsec, lapi_url (+2 more)

### Community 97 - "Throughput Benchmark Harness"
Cohesion: 0.36
Nodes (8): baseline_rate(), cpu_ticks(), load(), peak_rss_kb(), pids_of(), run(), bench.sh script, wait_port()

### Community 98 - "Static File Configuration Tests"
Cohesion: 0.22
Nodes (8): body(), Dir, files(), lookup(), precompressed_try_files_browse_prefix(), serving_and_confinement(), settings_are_checked(), tree()

### Community 100 - "README.md"
Cohesion: 0.07
Nodes (25): HTTP/2 upstream: implementasi dan validasi, Integritas dan pemetaan, Pemakaian, Perbaikan dependency yang diperlukan, Performa, Perubahan implementasi, Stabilitas H2 upstream, Uji fungsional dan regresi (+17 more)

### Community 101 - "Plan"
Cohesion: 0.14
Nodes (9): Applied, AppSec, CrowdSecPlugin, now(), parse_into(), Plan, pull(), site_plugin_refuses_held_decisions() (+1 more)

### Community 102 - "Block Exploits Plugin"
Cohesion: 0.28
Nodes (5): all_rules(), categories_mask(), cost(), tautologies(), tautology()

### Community 103 - "Proxy Features and Architecture"
Cohesion: 0.25
Nodes (7): Brand assets in project documentation, Current local validation, server_header end-to-end test, Local test results, 111 application unit tests passed, Final validation and documentation navigation, Project README overview

### Community 104 - "Example Defaults"
Cohesion: 0.25
Nodes (8): defaults, compression, connect_timeout, keepalive_timeout, max_body_size, read_timeout, upstream_idle_timeout, write_timeout

### Community 105 - "coordinator.rs"
Cohesion: 0.10
Nodes (23): ConfigOwnership, Exclusive, Shared, Value, ChangeRequest, ChangeResult, Coordinator, Drift (+15 more)

### Community 106 - "Documentation and Roadmap Links"
Cohesion: 0.25
Nodes (8): 7. The `rules` plugin, Actions, `deny`, Examples, `file`, `proxy`, `redirect`, `respond`

### Community 107 - "cli.rs"
Cohesion: 0.07
Nodes (40): audit_ok(), AuditCmd, List, ConfigCmd, Apply, History, Rollback, Status (+32 more)

### Community 108 - "CrowdSec IP Bit Masks"
Cohesion: 0.33
Nodes (4): Bits, .WIDTH, u32, .WIDTH

### Community 109 - "Dur"
Cohesion: 0.10
Nodes (18): apply(), AppSecSection, CacheSection, CrowdSecSection, default_h2_streams(), Defaults, FailureAction, Allow (+10 more)

### Community 111 - "redact.rs"
Cohesion: 0.14
Nodes (26): diff(), aliases(), block_secrets_come_back_quoted(), DOC, find_secrets(), finds_every_secret_and_nothing_else(), Frame, Map (+18 more)

### Community 112 - "Alternating Binary Comparison Harness"
Cohesion: 0.48
Nodes (5): config(), cpu_ticks(), load(), ab.sh script, wait_port()

### Community 113 - "crypto.rs"
Cohesion: 0.12
Nodes (22): argon2(), check_password_policy(), dummy_verify(), HASH_LEN, hash_password(), hashes_are_salted(), ITERATIONS, LANES (+14 more)

### Community 115 - "Static File Lookup and Listings"
Cohesion: 0.33
Nodes (4): Candidate, Part, Lit, Path

### Community 116 - "CrowdSec AppSec Acquisition"
Cohesion: 0.33
Nodes (5): appsec_config, labels, type, listen_addr, source

### Community 117 - "httpc.rs"
Cohesion: 0.18
Nodes (3): Client, IDLE, Reply

### Community 118 - "Exploit Scan Engine"
Cohesion: 0.33
Nodes (3): Place, Path, Query

### Community 119 - "RequestView"
Cohesion: 0.15
Nodes (5): F07: Serialized admission for the same limiter key, Held, IpFilter, Plugin, RequestView

### Community 120 - "fuzzing.rs"
Cohesion: 0.14
Nodes (7): config(), ip_backends_only(), ROUTER, ROUTES, ip_text(), ip_text_matches_display(), UpgradeLog

### Community 121 - "Validated audit findings closed"
Cohesion: 0.20
Nodes (8): Validated audit findings closed, Proxy, security_cache_authority(), security_cache_unknown_encoding(), security_cached_proxy(), security_duration_overflow_rejected(), security_zero_watch_interval_rejected(), wait_exit()

### Community 122 - "Net"
Cohesion: 0.19
Nodes (10): Apply<'_, S>, Delta, go_duration_ms(), go_durations(), Net, V6, nets(), parse_net() (+2 more)

### Community 123 - "Cacheability and Variants"
Cohesion: 0.40
Nodes (5): statics, expression, parsed, target, value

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
Cohesion: 0.13
Nodes (15): API tokens, Authentication and authorization, Browser sessions, Build and enablement, CLI, Configuration, Failure behavior, First administrator (+7 more)

### Community 129 - "pathnorm.rs"
Cohesion: 0.23
Nodes (12): F01: Single percent decoding policy and file lookup, access_log(), path(), route(), n(), normalize(), normalize_decoded(), PathError (+4 more)

### Community 130 - "logger.rs"
Cohesion: 0.26
Nodes (4): benign(), chatty(), Logger, only_the_pool_race_is_benign()

### Community 131 - "CrowdSec Log Acquisition"
Cohesion: 0.50
Nodes (3): filenames, labels, type

### Community 132 - "HTTP/2 implementation and validation results"
Cohesion: 0.17
Nodes (12): Native H2 pool race regression, Source and binary validation provenance, Default HTTP/1 compatibility benchmark, HTTP/2 implementation and validation results, Final HTTP/2 release soak, 111 unit and 34 e2e passed, Current audit and validation index, Validation workload and deployment limits (+4 more)

### Community 133 - "Web console (milestones 5 and 6): plan"
Cohesion: 0.13
Nodes (12): Origin, Backend work the console still needs, Core workflows, Decisions to make before 5a, Delivery, Design (Hallmark), Information architecture, Quality gates (+4 more)

### Community 134 - "plan"
Cohesion: 0.83
Nodes (3): Hide, Name, Suffix

### Community 135 - "Balance"
Cohesion: 0.16
Nodes (12): Balance, Hash, LeastConn, Random, RoundRobin, HashKey, ClientIp, Cookie (+4 more)

### Community 137 - "rotation_and_reload_under_load"
Cohesion: 0.20
Nodes (11): config(), graceful_upgrade(), panic_text(), Ports, presented(), rotation_and_reload_under_load(), security_tls_wildcard_override_and_coverage(), self_signed() (+3 more)

### Community 156 - "duration"
Cohesion: 0.21
Nodes (8): F05: Duration multiplication overflow rejected, durations(), parse_duration(), parse_size(), Raw, Num, Str, sizes()

### Community 174 - "Management guide"
Cohesion: 0.15
Nodes (13): Accounts, roles and tokens, Backups, Configuration changes, Direct edits of the file, HTTP API, Limits and scope, Management guide, Pending restart (+5 more)

### Community 176 - "Milestone 4 validation: management foundation"
Cohesion: 0.22
Nodes (7): Intermittent application E2E failures, Known limits, Milestone 4 validation: management foundation, Not run, Performance, Result, Tests

### Community 177 - "ActionConfig"
Cohesion: 0.31
Nodes (10): ActionConfig, Deny, File, Proxy, Redirect, Respond, ActionRaw, FileConfig (+2 more)

### Community 178 - "server"
Cohesion: 0.20
Nodes (10): server, pid_file, shutdown_grace, shutdown_timeout, threads, transparent_huge_pages, upgrade_sock, upstream_keepalive_pool_size (+2 more)

### Community 179 - "OpState"
Cohesion: 0.20
Nodes (8): OpState, Active, Applying, Failed, Persisted, Prepared, RolledBack, OpUpdate

### Community 180 - ".build"
Cohesion: 0.27
Nodes (5): hashing_is_sticky(), least_conn_prefers_idle_backends(), pool_cfg(), round_robin_spreads_and_skips_excluded(), unchanged_pool_is_reused()

### Community 181 - "health_check"
Cohesion: 0.25
Nodes (9): expect, fall, interval, path, rise, timeout, type, health_check (+1 more)

### Community 183 - "audit/README.md"
Cohesion: 0.25
Nodes (7): Audit dan validasi Conduit, Batas hasil, Cara membaca laporan, Graphify, Context7 dan provenance, Matriks penutupan, Reproduksi pada checkout baru, Status saat ini

### Community 184 - "Protocol upgrade modes (upgrade: websocket | any | off)"
Cohesion: 0.25
Nodes (5): headscale / Tailscale control protocol, Idle, slow, and malformed client tests, RFC 8441 (HTTP/2 WebSocket), Protocol upgrade modes (upgrade: websocket | any | off), WebSocket and protocol-upgrade tests

### Community 185 - "3. Global sections"
Cohesion: 0.29
Nodes (7): 3. Global sections, `admin`, `cache`, `defaults`, `listen`, `server`, `tls`

### Community 186 - "Change coordinator"
Cohesion: 0.29
Nodes (7): Apply, Change coordinator, External edits, Revisions and fingerprints, Rollback, Secret handling, Startup reconciliation

### Community 187 - "StrMatch"
Cohesion: 0.60
Nodes (5): StrMatch, Exact, Prefix, Regex, StrMatchRaw

### Community 188 - "UpgradeMode"
Cohesion: 0.67
Nodes (3): UpgradeMode, Off, Websocket

## Knowledge Gaps
- **178 isolated node(s):** `conduit`, `Open`, `Authenticated`, `Shared`, `Exclusive` (+173 more)
  These have ≤1 connection - possible missing edges or undocumented components. (Counts symbols only; 921 node(s) total have ≤1 connection when file, concept and rationale nodes are included.)
- **53 thin communities (<3 nodes) omitted from report** — run `graphify query` to explore isolated nodes.

## Work-memory lessons

**Preferred sources** — corroborated by past sessions; start here.
- `cache.rs` (2× useful, score=1.997637697)
- `files.rs` (2× useful, score=1.997637697)
- `proxy.rs` (2× useful, score=1.997637697) _(code changed — re-verify)_

## Suggested Questions
_Questions this graph is uniquely positioned to answer:_

- **Why does `sites` connect `Example Site Settings` to `Example Plugin Settings`, `Example Global Configuration`, `Example Files and Basic Auth`?**
  _High betweenness centrality (0.042) - this node is a cross-community bridge._
- **What connects `conduit`, `Open`, `Authenticated` to the rest of the system?**
  _178 weakly-connected nodes found - possible documentation gaps or missing edges._
- **Should `replace.rs` be split into smaller, more focused modules?**
  _Cohesion score 0.11742424242424243 - nodes in this community are weakly interconnected._
- **Why does `conduit configuration reference` connect `Value Formats Docs` to `configuration.md`, `Documentation and Roadmap Links`, `Configuration Reference and nginx Mapping`, `HTTP2 Pool Protocol Selection`, `Configuration Reference and nginx Mapping`, `3. Global sections`, `Configuration Reference and nginx Mapping`?**
  _High betweenness centrality (0.028) - this node is a cross-community bridge._
- **Should `Forward and Basic Auth` be split into smaller, more focused modules?**
  _Cohesion score 0.06821787414066631 - nodes in this community are weakly interconnected._
- **Why does `plugins` connect `Example Plugin Settings` to `Example Site Settings`, `Example CrowdSec and AppSec`, `Example Files and Basic Auth`?**
  _High betweenness centrality (0.027) - this node is a cross-community bridge._
- **Should `src/config.rs` be split into smaller, more focused modules?**
  _Cohesion score 0.08258258258258258 - nodes in this community are weakly interconnected._