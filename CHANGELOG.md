# Changelog

All notable changes to this project are documented in this file.

The format is based on Keep a Changelog and this project follows Semantic Versioning.

## [Unreleased]

### Added

- `.github/workflows/release.yml`: pushing an annotated `v<version>` tag
  that matches `Cargo.toml` publishes the crate to crates.io through
  Trusted Publishing (OIDC), so no long-lived registry token is stored
  or used. A version already on crates.io is skipped.
- TLS termination (`http_handle::tls`, feature `tls`, also enabled by
  `enterprise`). `Server::start_tls` serves HTTPS through a
  `TlsAcceptor` loaded from PEM files. TLS 1.3 is the floor unless
  `TlsConfig::with_min_version(TlsVersion::Tls12)` lowers it;
  plaintext and older clients fail the handshake and get no HTTP
  response. `TlsConfig::with_client_ca` turns on mutual TLS: a client
  without a certificate, or with one that does not chain to the CA
  bundle, is refused. `TlsAcceptor::reload` swaps certificates for new
  connections without closing open ones and keeps the current ones if
  the new files do not load; `spawn_reloader` checks the files on an
  interval and reloads when their contents change. Each load and check
  logs a `warn` line inside the expiry window (30 days by default) and
  an `error` line once the certificate has expired;
  `certificate_status()` returns the same data. `tls::stats()` counts
  handshakes, refusals, reloads and failed reloads.
  `TlsConfig::from_policy` builds a configuration from
  `enterprise::TlsPolicy`.
- `Request::from_reader` parses a request from any `BufRead`, with the
  same limits as `Request::from_stream`.
- New optional dependency `rustls` (feature `tls`) with the `ring`
  provider. Its `subtle` dependency is BSD-3-Clause, allowed for that
  crate alone in `deny.toml`. New dev-dependency `rcgen` generates
  test certificates. Both dependencies and the licence exception were
  approved by the maintainer on 2026-12-06.

### Dependencies

- `log` 0.4.34 -> 0.4.35, `notify` 8.2.1 -> 8.2.2, `arc-swap` 1.9.3 ->
  1.9.5 and `toml` 1.1.8 -> 1.2.0 in the minor-and-patch group
  (Dependabot #133).
- `ctrlc` 3.5.2 -> 3.5.3, `regex` 1.13.1 -> 1.13.2, `bytes` 1.12.1 ->
  1.12.2 and `toml` 1.2.0 -> 1.2.1 in the minor-and-patch group
  (Dependabot #135).
- The shared `sebastienrousseau/pipelines` reusable workflows move to
  `3f9978a` in the GitHub Actions group (Dependabot #132).

### Changed

- **The API docs move to docs.http-handle.com**, on Cloudflare Workers
  instead of GitHub Pages, through the shared `docs.yml` with `host:
  cloudflare`. `/` and `/http_handle` answer with a 301 to
  `/http_handle/index.html`, every page gets security headers, a missing
  page gets a 404 status, and doc.http-handle.com answers with a 301 to
  the same path on docs.http-handle.com.

## [0.0.12] - 2026-11-07

### Added

- Layer-7 routing (`http_handle::routing`). A `Router` of `Route`s,
  set with `ServerBuilder::router`, picks a document root by host,
  path prefix, method and exact header values, and serves the request
  from it with the prefix removed. Routes are tried by priority, then
  specificity (host, longer prefix, more headers, a method set). A
  request that matches no route gets a plain 404, never the default
  root. `Router::new` rejects empty or duplicate names, prefixes
  without a leading `/`, invalid methods, empty hosts, missing
  document roots and ambiguous routes (same priority and
  constraints); a deserialised router is validated the same way. The
  `high-perf` fast path steps aside when a router is configured.
- Conditional requests. File responses carry `Last-Modified`;
  `If-Modified-Since` returns `304 Not Modified` when the file is not
  newer. `If-None-Match` now accepts a list of tags, `*`, and the weak
  comparison (`W/"x"` matches `"x"`), and takes precedence over
  `If-Modified-Since`. A 304 keeps `ETag`, `Last-Modified`, `Vary`
  and `Cache-Control`, and is answered before the file body is read.
  The `high-perf` fast path hands conditional requests to the full
  pipeline.
- Compression policy (`http_handle::compression`), set with
  `ServerBuilder::compression_policy`. It can switch compression off,
  skip files below `min_size_bytes` (default 1024) or outside
  `compressible_types`, and, with the new `compression` feature,
  gzip eligible files on the fly when no precompressed sibling exists
  (never for `Range` requests). `Route::compression(false)` turns it
  off for one route. Every decision is counted: `compression::stats()`
  returns the counters and `/metrics` prints
  `http_handle_compression_total{outcome="..."}`. Without a policy the
  server behaves as before.
- Baseline web application firewall (`http_handle::waf`), set with
  `ServerBuilder::waf`. A `WafPolicy` holds rules, each a
  case-insensitive regex over the request target (raw and
  percent-decoded), the method, one header or every header. The first
  match either blocks the request with 403 (`WafMode::Block`) or lets
  it through (`WafMode::ReportOnly`); both log a `warn` line naming
  the rule, target and action, and are counted in `waf::stats()` and
  `/metrics` (`http_handle_waf_total{action="..."}`).
  `WafPolicy::baseline` covers path traversal, null bytes, VCS and
  `.env` files, script, SQL and shell injection, and `${jndi:` in
  headers. Rules with an empty or duplicate id, a nameless header
  target or an invalid pattern are rejected, including when
  deserialised. The WAF runs before routing, on every frontend.
- Abuse protection (`http_handle::abuse`), set with
  `ServerBuilder::abuse_policy`, which validates the policy. An
  `AbusePolicy` sets a per-client burst limit, per-client quotas for
  named routes, and a global limit that sheds untrusted clients with
  503 while clients in `trusted` (addresses or CIDR blocks) are still
  served. Bursts and quotas answer 429. Routes in `exempt_routes`
  skip every check. Each refusal carries `Retry-After`, logs a `warn`
  line with the reason, scope and client, and is counted in
  `abuse::stats()` and `/metrics` (`http_handle_abuse_total`). The
  HTTP/1, HTTP/2 and `high-perf` frontends all pass the client
  address, so the policy applies to each; the existing per-minute
  rate limit is unchanged. The counter table is capped: past 65,536
  live windows it drops expired ones, and resets (with a `warn` line)
  if a flood of distinct clients keeps it full.
- New optional dependency `flate2` (feature `compression`), the
  pure-Rust backend, for on-the-fly gzip.

### Changed

- `Accept-Encoding` is parsed with quality values: `gzip;q=0` no
  longer selects a `.gz` sibling, and `*` is honoured. It was a
  substring match before.
- HEAD responses are built through the same path as GET, so they
  carry the same headers under routing and the compression policy.

## [0.0.11] - 2026-11-07

### Security

- Static-file serving now checks every file it reads against the
  document root after resolving symlinks. Before, only the requested
  path was checked, so a directory's `index.html`, a precompressed
  `.br`/`.zst`/`.gz` sibling, or the custom `404/index.html` that was a
  symlink to a file outside the root was served. Escaping index files
  now return 403, escaping precompressed variants are skipped in favour
  of the plain file, and an escaping 404 page falls back to the built-in
  one. The `high-perf` fast path applies the same checks.
- A `Server` rebuilt through serde or `Default` has no cached canonical
  root; the containment check treated that empty root as containing
  every path. The root is now canonicalised on demand in that case.
- `batch::process_batch` refuses absolute paths, `..` above the root,
  and symlinks that leave the root, returning `ServerError::Forbidden`
  for that entry. It previously joined and read any path it was given.
- Symlinks whose target stays inside the root are still served.

### Changed

- Request paths are joined to the root with `euxis-commons` 0.0.9's
  `path::safe_join`, replacing the hand-written `..` handling. A `..`
  that climbs above the root is refused even if a later component
  returns to it. Request paths are still not percent-decoded, so
  `%2e%2e` is an ordinary file name.
- `euxis-commons` moves from 0.0.6 (features `error` and `time`, which
  no code used) to 0.0.9 with only the `path` feature, which the
  containment checks above use. It has no transitive dependencies.

## [0.0.10] - 2026-11-01

### Changed

- Trimmed `euxis-commons` features to `["error", "time"]` (dropping the unused `"logging"` feature that pulled in `config`, `yaml-rust2`, `ron`, `json5`, `rust-ini`, and `toml` `0.8` transitives).

## [0.0.9] - 2026-11-01

### Changed

- **The MSRV is now Rust 1.89.0** (was 1.88.0), the floor shared by the
  maintainer's Rust crates. `rust-version`, the `build.rs` check (which
  still said 1.87), the README, the migration guide, and the Rust images
  in the Dockerfiles and benchmark docs move together.

## [0.0.8] - 2026-10-11

### Changed

- Upgraded euxis-commons from 0.0.2 to 0.0.5.
- Updated dependencies: thiserror (2.0.21), log (0.4.34), crossbeam-channel (0.5.17), h2 (0.4.19), toml (1.1.6).

## [0.0.7] — 2026-08-21

### Changed

- **Relicensed to `Apache-2.0 OR MIT`.** This crate was `AGPL-3.0-only`
  while its README promised Apache-2.0 or MIT — a contradiction since the
  AGPL policy commit, and the manifest is what tooling reads.

  Strong copyleft was reaching consumers who had been told otherwise.
  `staticdatagen` is published as Apache-2.0 OR MIT and depended on this
  crate through a default feature, so a plain `cargo add staticdatagen`
  handed downstream users AGPL obligations — including the network-use
  clause — from a dependency they never chose and mostly never called.

  Relicensing is possible because the copyright is held solely by the
  project owner; the only other contributor in the history is Dependabot,
  which produces no copyrightable work.

  **Versions 0.0.6 and earlier remain AGPL-3.0-only on crates.io.**
  Relicensing is not retroactive: consumers must move to 0.0.7 or later to
  take the permissive terms.

  `LICENSE` (an AGPL pointer) is replaced by the full `LICENSE-APACHE` and
  `LICENSE-MIT` texts, 98 SPDX headers are rewritten, `deny.toml` no longer
  allows `AGPL-3.0-only` from any source, and
  `scripts/enforce_agpl_headers.sh` becomes
  `scripts/enforce_license_headers.sh`.

## [0.0.5] - 2026-04-26

### ⚠️ Breaking

- **`Request::headers` is now `Vec<(String, String)>` (was `HashMap<String, String>`).** Linear scan beats hashing at typical header counts (≤32) and removes the per-request hashmap allocation. Callers that built requests by hand should migrate from `HashMap::new()` + `.insert(name, value)` to `vec![(name, value)]` or `Vec::with_capacity(N)` + `.push((name, value))`. The `Request::header(name)` accessor is unchanged.
- **`Request::headers()` now returns `&[(String, String)]` (was `&HashMap<String, String>`).** Iteration via `.iter()` continues to work; calls to map-specific methods (`get`, `contains_key`) need to switch to a linear-scan equivalent or use `Request::header`.
- **`#![forbid(unsafe_code)]` at crate root replaced with `#![deny(unsafe_code)]` plus targeted `#[allow(unsafe_code)]` on three authorized sites** (`libc::sendfile` in `perf_server::try_sendfile_unix`, env-var mutations in `tenant_isolation` and `runtime_autotune` test modules). The crate-wide guarantee is preserved; downstream code that imported the lint level via reflection won't see a difference.
- **`Server` gained a `canonical_document_root: PathBuf` field** (cached at build time so the request hot path stops issuing two `fs::canonicalize` syscalls per request). The field is `#[serde(skip)]` so the wire shape of `Server` serde output is unchanged, but anyone that constructed `Server` via struct-literal syntax outside the `ServerBuilder` will need `Default::default()` on the new field.

### Added

- **HTTP/1.1 keep-alive** (RFC 7230 §6.3) on the synchronous server path. Up to 100 requests per connection, 5 s idle timeout between requests. HTTP/1.0 defaults to close; explicit `Connection: keep-alive` / `Connection: close` overrides the version default.
- **Multi-thread async runtime** — new `high-perf-multi-thread` feature flag and `perf_server::start_high_perf_multi_thread(server, limits, worker_threads)` entry point. Builds a Tokio multi-thread runtime internally so callers don't need to add `rt-multi-thread` to their tokio features. `worker_threads = None` defaults to logical CPU count; `Some(n)` pins worker count for reproducible benchmarking or container CPU caps. `bench` example (`examples/bench.rs`) exposes the new mode as `HTTP_HANDLE_MODE=high-perf-mt` with optional `HTTP_HANDLE_WORKERS=N`. Honest comparison numbers and tradeoff guidance in `docs/PERFORMANCE.md`: with the v0.0.5 response cache + coalesced write, `high-perf-mt` overtakes sync on Apple Silicon and pulls ahead by 1.6× on Linux/arm64 (180 k req/s).
- **Sharded rate limiter** — `[Mutex<HashMap<IpAddr, Vec<Instant>>>; 16]` keyed by `DefaultHasher` of the client IP. Cuts effective contention 16× compared to the previous global mutex when distinct clients hit the limiter concurrently.
- **ETag LRU cache** — `OnceLock<RwLock<HashMap<(u64, u64), Arc<str>>>>` keyed by `(file_len, mtime_secs)` with 256-entry cap. Cache hits return `Arc::clone` (refcount bump) instead of a fresh `format!` allocation.
- **HTTP/3 design proposal** — `docs/HTTP3_DESIGN.md` captures the QUIC dependency choice (quinn + h3 + h3-quinn over s2n-quic), module layout, threading model, and milestone breakdown for the v0.2 spike.
- **`dhat` example** (`examples/dhat.rs`) — `cargo run --release --example dhat --features high-perf` (or `./scripts/example.sh dhat --release`) writes `dhat-heap.json` for offline allocation analysis.
- **30 one-word examples** mirroring `noyalib/examples`: `hello`, `builder`, `request`, `response`, `errors`, `policies`, `pool`, `shutdown`, `keepalive`, `language`, plus one per Cargo feature (`async`, `batch`, `streaming`, `optimized`, `observability`, `http2`, `http3`, `perf`, `multi`, `autotune`, `ratelimit`, `tenant`, `tls`, `auth`, `config`, `enterprise`), and tooling (`full`, `all`, `bench`, `dhat`). All share `examples/support.rs` for animated spinner output. `scripts/example.sh <name>` auto-resolves the required Cargo features so users don't need to remember the `--features` flag per demo. Capability → example matrix in `docs/EXAMPLES.md`.
- **Bench targets** — 9 new criterion benches across sync / perf_server / h2 / concurrent (8/32/64 fan-outs) plus rate-limit-on, shutdown-aware, h2 single-stream, and `Response::send` micro.
- **`memchr` direct dependency** for SIMD `:` separator search in header-line parsing (NEON on Apple Silicon, AVX2 on x86_64). Already transitively present, no new compile cost.
- **`crossbeam-channel` direct dependency** for the lock-free `ThreadPool` worker queue.

### Performance

- Sync server hot path **621 µs → 438 µs p50** on small-body roundtrip (1.42×). Driven by buffered `BufWriter` response writes (6+ syscalls → 1), cached canonical document root (saves `fs::canonicalize` per request), and `TCP_NODELAY` on every accept site.
- Shutdown-aware path **~103 ms → 895 µs p50** on single-client roundtrip. The 100 ms `WouldBlock` sleep-poll between non-blocking accept calls replaced with an adaptive 100 µs–5 ms backoff that resets on accept.
- Async `perf_server` static-file fast path now uses `std::fs::canonicalize` / `metadata` / `read` inside the async handler instead of `tokio::fs::*`, eliminating 5 `spawn_blocking` round-trips per request on the small-file (sub-`sendfile_threshold_bytes`) hot path. For local-disk files those syscalls return in microseconds, so the blocking-pool hop cost more than the work. Bombardier (256-conn keep-alive, 30 s, Apple Silicon): `start_high_perf` **9,583 → 14,481 req/s (+51%)**, p99 51 ms → 20 ms; `start_high_perf_multi_thread` **8,914 → 22,510 req/s (+153%)**, p99 77 ms → 23 ms. Above-threshold path unchanged (still uses `tokio::fs::File::open` + `tokio::io::copy` or `sendfile`).
- **Response cache on the high-perf static-file fast path.** Pre-serialised `(head_prefix, body)` keyed by `(canonical_path, mtime_secs, file_len)` with `RESPONSE_CACHE_MAX = 256` entries and cap-based eviction that mirrors the existing ETag LRU. Body-size-gated by `sendfile_threshold_bytes` so worst-case memory is 16 MiB (256 × 64 KiB). Hit path: one `format!` for the per-request `Connection` header, one `extend_from_slice` of cached prefix + cached body into a single buffer, one `write_all` syscall. Bombardier on macOS: `start_high_perf` **14,481 → 27,971 req/s (+93%)**, `start_high_perf_multi_thread` **22,510 → 32,181 req/s (+43%, now beats sync at 29,815)**. Linux/arm64 in container hits **180,765 req/s** on `high-perf-mt`. New `scripts/linux_bench.sh` reproduces the Linux numbers in a podman/Docker container. Above-threshold path skips the cache entirely so the OOM guard remains intact.
- Async `perf_server` path no longer issues blocking syscalls inside async fn bodies for the *above-threshold* file copy path — `tokio::fs::*` and `spawn_blocking` retained for files past `sendfile_threshold_bytes`. Earlier per-request latency under 8-way concurrency: **456 µs/req** (vs 579 µs single-client; per-request *drops* under load, confirming the reactor no longer stalls).
- `ThreadPool` worker queue swapped from `Arc<Mutex<Receiver>>` to `crossbeam-channel` MPMC. Removes the single-mutex serialisation point that capped scaling at 3–4 cores under sustained load.
- Header lookup (`Request::header`) now linear-scans a `Vec<(String, String)>` instead of hashing into a `HashMap<String, String>`. Wins on parse and lookup at typical header counts.

### Security

- **64 MiB cap on buffered response bodies** in `serve_file_response`. A pre-flight `fs::metadata` check rejects oversize files with `ServerError::Custom` mapped to 503 — closes the OOM vector where a 1 GB file load would drive RSS to N × file_size on N concurrent requests. True streaming (write-as-read into the wire) is parked for v0.1 pending the `ResponseBody` enum API redesign.
- `cargo deny` policy expanded to four-category coverage (advisories, bans, licenses, sources) with explicit allow-list including the project's `AGPL-3.0-only` self-license.
- `Cargo.lock` committed for reproducible CI and `cargo audit` enforcement.

### Changed

- Test coverage **95.82% → 99.10%** crate-wide. Lib test count **150 → 212**. Every targeted module now ≥ 98% line coverage.
- 30+ bespoke GitHub Actions workflows retired in favor of three reusable-workflow calls into `sebastienrousseau/pipelines` (rust-ci, security, docs). Dependabot moved to weekly Monday 09:00 UTC schedule with grouped minor/patch updates.
- `release.opt-level` switched from `"s"` (size) to `3` (speed) — server is latency / throughput-sensitive; binary size is not the constraint for a library consumed as a dependency.
- SPDX copyright header updated to `Copyright (c) 2023 - 2026 HTTP Handle` across 82 files.
- Rustdoc lints tightened: `rustdoc::broken_intra_doc_links`, `rustdoc::bare_urls`, `rustdoc::invalid_html_tags` all denied.

### Fixed

- Linux + `high-perf` builds previously failed under `forbid(unsafe_code)` because `libc::sendfile` requires an `unsafe` block; the `deny + allow` switch unblocks 11 previously-uncompilable tests in `tenant_isolation` and `runtime_autotune` (test count jumped 190 → 201 once those re-entered the build).
- Bench harness no longer uses hard-coded port 8082 (collision under concurrent runs) or leaks server threads. Probe-based port discovery + full-body reads on the client side eliminate the `Connection reset by peer` stderr noise.

## [0.0.4] - 2026-03-09

### Changed
- Release commit aligned to current `main` after PR #81 merge.
- Crate publication flow finalized through tag-driven `publish-crates` workflow.

## [0.0.3] - 2026-02-22

### Added
- Async-first high-performance serving path foundations with adaptive backpressure controls.
- Precompressed static asset negotiation for `.br`, `.zst`, and `.gz` variants.
- Enterprise-oriented policy foundations: profiles, auth primitives, audit events, and hot-reload hooks.
- Portability conformance tests and cross-platform CI/release matrix expansion.
- HTTP/3 profile hardening with fallback policy and protocol conformance coverage.
- Expanded examples and module-level test coverage across new functionality.

### Changed
- CI/security workflows hardened with pinned actions, strict policy gates, and improved supply-chain controls.
- Documentation structure and API narrative expanded for production-readiness and discoverability.
- Coverage enforcement moved to strict `>=95%` line threshold gates.

### Fixed
- Multiple CI reproducibility and workflow consistency issues across feature and release pipelines.
- Dependabot-driven workflow drift resolved directly on `feat/v0.0.3`.

## [0.0.2] - 2026-02-04

### Added
- Initial baseline features and project scaffolding for static HTTP serving and core request/response handling.
