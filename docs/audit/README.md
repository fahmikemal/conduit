# Audit dan validasi Conduit

Diperbarui 27 November 2026 (release `c692f473`); bagian "Status saat ini" di bawah tetap
mencatat putaran audit 10 November untuk commit `03cae2b`.
[README proyek](../../README.md), [referensi konfigurasi](../configuration.md) dan
[dokumentasi teknis](../technical.md) menjelaskan penggunaan saat ini.

## Status saat ini

Perbaikan F01/F02/F03/F05/F06/F07/F09, warning dan override wildcard F08, serta dokumentasi
F10 sudah diterapkan dan diuji ulang. F04 tetap ditarik sebagai bug: fresh cache bertahan
sesuai kontrak TTL/purge. HTTP/2 upstream juga sudah tersedia, dengan HTTP/1.1 tetap default.

| Hasil final | Bukti |
|---|---|
| 111 unit aplikasi lulus: 109 default + 2 pengukuran eksplisit | [Suite](http2-full-tests.log), [unit ignored](http2-ignored-unit.log) |
| 34 E2E lulus: 30 default + ACME, CrowdSec, slowloris, soak H2 | [Laporan final](HTTP2_UPSTREAM_VALIDATION.md#uji-fungsional-dan-regresi) |
| Lima E2E H2 diulang pada binary release final; satu regresi native pool Pingora lulus | [Release E2E](http2-final-release-e2e.log), [native](http2-pool-race.log) |
| Clippy `-D warnings` dan rustfmt lulus | [Clippy](http2-clippy.log), [fmt](http2-fmt.log) |
| PoC audit diulang pada release final, seluruh assertion closure/kontrol lulus | [Hasil closure final](http2-final-closure-results.json) |
| Benchmark jalur default: 6.000.000 request terukur, nol error | [Metode dan batas](HTTP2_UPSTREAM_VALIDATION.md#performa), [30 sampel](http2-default-performance-raw.jsonl) |
| Soak H2 lokal: 120 detik, 179.999 request sukses, 23 reload, FD 40 → 39 | [Hasil release](http2-release-stability-results.json) |

Hash binary release final: `474e0cbf143e0abbda86f1ff6ae42c9a2bfc13ed309f515d86dae381a7a41429`.
[http2-validation.json](http2-validation.json) mengikat hasil dengan source, manifest dan patch
Pingora yang diuji. Putaran pembaruan Markdown tidak mengubah implementasi aplikasi.

## Cara membaca laporan

| Dokumen | Cakupan |
|---|---|
| [DEPENDENCY_AUDIT_20261128.md](DEPENDENCY_AUDIT_20261128.md) | Audit keamanan dependency (`cargo-deny`, `cargo-audit`, `bun audit`), kebijakan [`deny.toml`](../../deny.toml), upgrade `rusqlite 0.43.0` (`CVE-2026-119375`), `time 0.3.55` (`CVE-2026-25727`), dan `puppeteer-core 25.19.0`, atribusi frontend di [`NOTICE`](../../NOTICE), integrasi CI + SBOM CycloneDX 1.5 ([`generate-sbom.sh`](../../scripts/generate-sbom.sh)). |
| [PRODUCTION_OBSERVATION_20261127.md](PRODUCTION_OBSERVATION_20261127.md) | Observasi gateway produksi 22–27 November dari sampel monitoring per menit, access log dan journal (hanya agregat, tanpa nama site/host/klien): satu proses `0d69c60e` 83,8 jam, 937.433 request, RSS datar 105–122 MiB sesudah hari pertama; `c692f473` 21 jam, 218.304 request, 8 graceful upgrade tanpa request gagal, 2 respons 5xx. Menemukan klien yang memutus koneksi saat halaman blokir ditulis tercatat 500 (sudah diperbaiki) dan handshake TLS gagal yang dicatat sebagai ERROR (kini metric `conduit_tls_handshake_failures_total`, log debug). |
| [HISTORY_REWRITE_20261127.md](HISTORY_REWRITE_20261127.md) | Hash lama → baru untuk 45 commit 11–27 November yang ditulis ulang (isi tidak berubah); log dan JSON mentah masih memakai hash lama. |
| [SOAK_LOCAL_20261127.md](SOAK_LOCAL_20261127.md) | Krynox sudah tidak ada sejak 23 November; soak 24 jam `8d3444b8` tidak pernah dibaca hasilnya dan **bukan hasil**. Kini release lulus soak tujuh menit dengan harness yang sama di mesin build, dalam container ([`scripts/soak/local.sh`](../../scripts/soak/local.sh)), sebelum naik ke gateway produksi. `0d69c60e` (`f3b9af9`) dan `c692f473` (halaman Security: rate limit `mode`/`block_for`, plugin `bots`) masing-masing 372.848 request, 0 kegagalan di luar gangguan, 18 dari 18 check lulus. Harness tidak menguji plugin. |
| [OBSERVABILITY_VALIDATION.md](OBSERVABILITY_VALIDATION.md) | Lima temuan dari pemakaian console di produksi, semuanya benar dan diperbaiki: WebSocket/SSE keluar dari histogram latency (metrik `conduit_streams_*` sendiri) dan dari in flight, p99 di atas 60 s tampil "> 60 s", `no-transform` di halaman blokir dan halaman status (Email Obfuscation Cloudflare), backend tanpa health check tampil "Not checked" (`checked` di `/status`). Test unit/e2e/console, 13 mutation check. Release `8d3444b8` lulus smoke 18/18; soak 24 jam-nya dimulai 16 November 04:23 WIB tetapi hasilnya tidak pernah terbaca (Krynox mati), jadi bukan hasil. |
| [SOAK_RELEASE_20261115.md](SOAK_RELEASE_20261115.md) | Soak 24 jam Krynox dari release `a0e31c4` (`201c84a8`: nginx parity, `resolve_interval`, halaman blokir desain minimal): 82.069.304 request, 70 kegagalan semuanya di jendela gangguan (0 di luar), peak RSS 65,9 MiB, proses terakhir +0,07 MiB/jam, 18 dari 18 check lulus. Harness tidak menguji fitur-fitur baru itu sendiri. |
| [BLOCK_PAGE_VALIDATION.md](BLOCK_PAGE_VALIDATION.md) | Halaman blokir untuk klien yang ditolak (403 plugin keamanan, 429/503 limit): alasan, URL, waktu, request ID, kontak, Indonesia/Inggris, JSON untuk API, template sendiri; tanpa nama produk/aturan, semua di-escape, CSP tanpa script. Test unit/e2e, 12 mutation check, screenshot terang/gelap dan desktop/HP. Desain minimal (`docs/design/block-page/`). Release `201c84a8` lulus smoke 18/18; soak 24 jam lulus 18/18 ([SOAK_RELEASE_20261115.md](SOAK_RELEASE_20261115.md)). |
| [RESOLVE_INTERVAL_VALIDATION.md](RESOLVE_INTERVAL_VALIDATION.md) | Resolusi ulang DNS backend per pool (`resolve_interval`) dan `resolver` stub opsional: Pingora belum punya DNS discovery, desain, test unit/e2e, 10 mutation check, uji nyata podman aardvark-dns (container dibuat ulang dengan IP baru, 1 request gagal di jeda, IP baru dilayani 1,7 detik sesudah start). Release `69c7514e` lulus smoke 18/18; soak-nya diganti release `535c0b51` (memuat perubahan ini), smoke 18/18, soak sejak 14 November 23:01 WIB. |
| [NGINX_PARITY_VALIDATION.md](NGINX_PARITY_VALIDATION.md) | Empat celah terhadap nginx yang dibuktikan di gateway: SSE tertahan oleh kompresi (kini flush per chunk dan SSE tidak dikompresi), `forwarded_for: replace`, `server.client_header_timeout`, dan 444 yang menutup koneksi. Dua patch Pingora baru, test dan mutation check. Soak `f68da75b` dihentikan tanpa hasil dan digantikan release `69c7514e` yang memuat perubahan ini. |
| [SOAK_RELEASE_20261113.md](SOAK_RELEASE_20261113.md) | Soak 24 jam Krynox dari release `3f487e4` (`8ce9361f`: P1–P3, fitur jaringan, perbaikan retensi, `real_ip` per site, `headers` dengan `match`): 82.070.084 request, 0 kegagalan di luar gangguan terjadwal, 18 dari 18 check lulus. Harness tidak menguji fitur-fitur baru itu sendiri. |
| [SOAK_MANAGEMENT_20261112.md](SOAK_MANAGEMENT_20261112.md) | Soak 24 jam Krynox dengan management (build `02ebbb9`): 82.070.124 request, 0 kegagalan di luar gangguan terjadwal, 17 dari 18 check lulus. Check "management storage bounded" gagal karena bug retensi revisi; bug itu sudah diperbaiki sesudahnya. |
| [ENTERPRISE_NETWORK_VALIDATION.md](ENTERPRISE_NETWORK_VALIDATION.md) | PROXY protocol, mTLS ke upstream dengan CA privat, h2c, TCP keepalive dan drop koneksi CrowdSec: test, mutation check, interop nginx/Caddy/curl, satu celah Pingora (CA tidak masuk reuse key) yang ditangani. Soak dan benchmark belum. |
| [ENTERPRISE_P1_P3_VALIDATION.md](ENTERPRISE_P1_P3_VALIDATION.md) | Management di belakang reverse proxy, mTLS dan HSTS listener admin, ekspor audit ke SIEM: test, mutation check, interop rsyslog/OpenSSL/nginx, security review dan satu temuan yang sudah diperbaiki. Soak dan benchmark belum. |
| [MANAGEMENT_M4_VALIDATION.md](MANAGEMENT_M4_VALIDATION.md) | Fondasi management (milestone 4): test, performa idle, batas. |
| [HTTP2_UPSTREAM_VALIDATION.md](HTTP2_UPSTREAM_VALIDATION.md) | Hasil final sesudah fitur H2, pemakaian, backport, seluruh suite, benchmark dan soak H2. |
| [FIX_VALIDATION.md](FIX_VALIDATION.md) | Bukti penutupan temuan pada putaran sebelum H2: 111 unit, 28 E2E, benchmark dan soak campuran 600 detik. Hasilnya dilanjutkan oleh laporan H2. |
| [FINDINGS.md](FINDINGS.md) | Kondisi sebelum patch, prasyarat, akar masalah dan rancangan regresi. Status sekarang dicantumkan di awal. |
| [RECHECK.md](RECHECK.md) | Keputusan bug versus false positive pada binary sebelum patch; bukan daftar bug terbuka saat ini. |
| [WALKTHROUGH.md](WALKTHROUGH.md) | Ringkasan perubahan terkini diikuti bedah modul historis dengan nomor baris snapshot. |
| [INVENTORY.md](INVENTORY.md), [inventory.json](inventory.json) | Inventaris baseline `a6b2bb9`; angka/hash baseline dipertahankan dan penambahan penting dicatat terpisah. |
| [SOURCE.html](SOURCE.html) | Penjelajah source baseline bernomor baris; gunakan source checkout untuk implementasi sesudah perbaikan. |
| [recheck_runtime.py](recheck_runtime.py) | Harness HTTP/TLS yang dapat dijalankan pada binary target dengan `--expect-fixed`. |
| [reproduce.py](reproduce.py), [reproduction-results.json](reproduction-results.json) | Model demonstrasi awal; tidak setara dengan bukti eksekusi binary. |
| [Graphify report](../../graphify-out/GRAPH_REPORT.md), [graph interaktif](../../graphify-out/graph.html) | Pemetaan kode dan dokumentasi yang diperbarui sesudah perubahan. |

## Matriks penutupan

| ID | Status sekarang | Pengujian regresi |
|---|---|---|
| F01 | Decoding path satu kali diterapkan | `security_file_path_decoded_once` |
| F02 | Fallback berbasis descriptor dan listing terikat descriptor diterapkan | `security_file_fallback_containment` |
| F03 | Authority termasuk port masuk cache key | `security_cache_authority` |
| F04 | Ditarik sebagai bug; retensi fresh cache dipertahankan | Kontrol reload A → B dan purge pada harness closure |
| F05 | Overflow perkalian durasi ditolak | `security_duration_overflow_rejected` |
| F06 | Watch interval nol/tidak representable ditolak | `security_zero_watch_interval_rejected` |
| F07 | Admission untuk key yang sama diserialisasi | `security_rate_limit_concurrent_admission` |
| F08 | Override wildcard dipertegas dan coverage warning dibetulkan | `security_tls_wildcard_override_and_coverage` |
| F09 | Vary eksplisit mempertahankan coding/header field asli | `security_cache_unknown_encoding` |
| F10 | README selaras dengan pass-through Server origin | Existing E2E `server_header` |

Delapan tes `security_` ada di [tests/e2e.rs](../../tests/e2e.rs). Lima tes fungsional H2 dan
soak ada di [tests/support/h2_upstream.rs](../../tests/support/h2_upstream.rs). Regresi native
pool ikut disimpan dalam [patch Pingora](../../vendor/pingora-h2-reuse.patch).

## Reproduksi pada checkout baru

```sh
git submodule update --init --recursive
bash scripts/prepare-vendor.sh
cargo test --locked --all-targets
cargo test --locked --lib -- --ignored --nocapture
cargo test --locked --test e2e security_ -- --nocapture
cargo test --locked --test e2e upstream_http2_ -- --nocapture
cargo test --locked --test e2e acme_with_pebble -- --ignored --nocapture
cargo test --locked --test e2e crowdsec_bouncer_and_appsec -- --ignored --nocapture
cargo test --locked --test e2e slow_request_head_is_cut_off -- --ignored --nocapture
OHA_BIN=/path/to/oha cargo test --locked --test e2e upstream_http2_load_stability -- --ignored --nocapture
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --all --check
```

ACME/CrowdSec memerlukan Docker atau wrapper Podman yang sesuai; slowloris sekitar satu
menit dan soak H2 sekitar dua menit. Empat E2E itu ignored secara default. Dua unit ignored
adalah pengukuran, bukan benchmark release. Keterangan kompatibilitas patch dan native test
berada di [vendor/README.md](../../vendor/README.md#tests).

## Graphify, Context7 dan provenance

Graphify memetakan hubungan, bukan membuktikan ketiadaan bug. AST aplikasi, dokumentasi aktif,
dan pemetaan tes diperbarui; source vendored Pingora dikecualikan oleh `.graphifyignore` dan
perubahannya didokumentasikan serta di-hash terpisah. Snapshot historis dan log mentah juga
dikecualikan agar status lama tidak menjadi fakta kode saat ini.

Context7 dipakai untuk kontrak library; dokumen Pingora branch main bukan jaminan perilaku
fork 0.9.1. Source fork terkunci dan hasil wire test menjadi rujukan perilaku aktual.
[Sinkronisasi H2](http2-graphify-resync.json) menyimpan snapshot graph sebelum pembaruan
Markdown; [documentation-sync.json](documentation-sync.json) mencatat cakupan, pemeriksaan
contoh/link, hash dokumen dan sinkronisasi graph pada putaran dokumentasi ini.

## Batas hasil

- Soak 24 jam Krynox yang disebut operator adalah run terpisah. Pengujian lokal ini tidak
  mengubah atau memverifikasi run tersebut, dan tidak mendeploy commit ke Krynox.
- Soak historis 8–9 November memakai build yang lebih lama. Soak final H2 berlangsung 120
  detik; RSS yang terukur tetap terbatas selama workload itu, bukan bukti bebas leak selamanya.
- Benchmark final membandingkan sebelum/sesudah fitur pada upstream HTTP/1.1, bukan peak H2
  versus H1. Host dipakai bersama dan affinity upstream rootless tidak ter-enforce.
- Putaran ini tidak mengulang full vendor suite, fuzz campaign, MSRV, replay log produksi,
  atau audit advisory dependency terkini. Angka line coverage tidak dihitung.
- Observasi lanjutan dalam laporan historis tetap merupakan pertanyaan desain/tes, bukan
  seluruhnya bug terkonfirmasi atau klaim sudah selesai.
