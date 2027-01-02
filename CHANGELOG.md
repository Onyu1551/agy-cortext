# Changelog

All notable changes to `agy-cortext` are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.3.1] - 2027-01-02

### Added
- **Reproducible Milestone 1 benchmarks, isolated multi-model live E2E & SVG charts** (`crates/memory-bench/`, `benchmarks/live-e2e/`, `scripts/render_bench_charts.py`, `assets/benchmarks/*.svg`, `docs/BENCHMARKS.md`, `docs/BENCHMARKS.zh-CN.md`):
  - Upgraded `memory-bench` to a 1,000-record multi-project timeline corpus with 4-way comparison (`no-memory`, `codex-v2`, `agy-memory-v0.2`, `agy-cortext` plus `engram-trigram-raw` ablation), Layer 6 in-process hot-path benchmarks (`PostToolUse`, rollout head-scan, short-CJK UI search), dual-line main-chat vs all-in token ledger, and automatic inline SQLite FTS5 schema bootstrap for `--skip-mcp` and unit tests.
  - Added an isolated zero-plugin multi-model live E2E harness (`benchmarks/live-e2e/run_e2e_bench.py`) with recorded bilingual results on `Gemini Neon (High)` and `Claude Opus 5.5 (High)`, pluggable HTTP model templates, and a pure-stdlib SVG chart renderer (`scripts/render_bench_charts.py`).
- Added cross-platform Python unit test suites (`benchmarks/live-e2e/test_e2e_bench.py`, `scripts/test_render_bench_charts.py`), SVG chart consistency verification (`git diff --exit-code assets/benchmarks/`), Windows installer helper assertions, and `memory-bench` release build gates to `.github/workflows/ci.yml`.

### Changed
- Overhauled `README.md` and `README.zh-CN.md` with reproducible benchmark summaries, embedded SVG charts, `agy-dart` / `agy-memory` compatibility FAQ, and multi-milestone roadmap.

### Fixed
- **Windows installer hardening** (`scripts/install.ps1`): fixed single-entry User `PATH` corruption via `Merge-PathEntries`, enforced strict `-Repo`/`-Version` path-traversal rejection and HTTPS-only downloads, and added PowerShell helper assertions in CI.
- **Core Engram, handbook, importer & UI reliability**:
  - Fixed FTS5 `global` scope filtering and empty `updated_at` ranking parity (`crates/agy-cortext-cli/src/engram.rs`), and clamped oversized `offset` values in overview queries (`ui_backend/overview.rs`).
  - Hardened handbook management (`ui_backend/handbooks.rs`) with isolated `git` environment variables, Windows `CREATE_NO_WINDOW`, command timeouts, and Engram-first deletion ordering; prevented non-shell external tool outputs from overwriting `git_branch`.
  - Fixed Settings periodic-sync hidden-field save deadlock and added clipboard copy fallback in `ui/src/tabs/config.ts` (25 Vitest UI tests, 0 npm vulnerabilities).
  - Fixed `.github/workflows/release.yml` step ordering and sanitized local paths in `docs/USER_GUIDE.md` and `docs/superpowers/`.
- **Benchmark, live-E2E & chart renderer hardening**:
  - `crates/memory-bench`: fixed multi-project `scope -> engram_project` mapping, empty `topic_key` preservation, same-day upsert last-write-wins, LIKE fallback parity (`topic_key`/`type` & case handling), Windows `CREATE_NO_WINDOW`, `WarmEngramMcp` JSON-RPC `id`/`error`/`isError` validation, decoupled `--skip-hot-path`/`--skip-eviction`, and `session_start_iters > 0` validation.
  - `benchmarks/live-e2e/run_e2e_bench.py`: enforced `"enabled": false`, SQLite `<3.45` compatibility, clause-scoped negation and numeric boundary checks, `_parse_json_after_preamble` hardening, truncated-stdout temp-session cleanup, non-blocking cleanup lock, safe atomic cache keys (`prompt_sha256` + `--no-cache`), and HTTP SSRF/redirect/retry/`content: null`/secret-redaction/per-model fault tolerance.
  - `scripts/render_bench_charts.py`: stripped XML 1.0 illegal control characters in `esc()`, handled `null`/`NaN`/`Inf` safely without fabricating `100%`, aligned `_detect_cache_anomaly` to the `2.5×` threshold, added dynamic bar widths and capsule y-clamping, and supported missing/partial benchmark sections gracefully.

## [0.3.0] - 2027-01-02

### Added
- **In-process periodic sync with optional local time window** (`crates/agy-cortext-cli/src/periodic.rs`, `config.rs`, `state_db.rs`, `mcp_ui.rs`):
  - Added 4 backwards-compatible `auto_consolidate` settings (`periodic_interval_minutes` default `0` / `1–10080`, `periodic_window_enabled`, `periodic_window_start`, `periodic_window_end` supporting both same-day and overnight cross-midnight windows like `22:00`–`06:00`) plus corresponding `AGY_CORTEXT_PERIODIC_*` environment overrides tracked by `doctor` and `status`.
  - Runs as a lightweight zero-daemon `Condvar` background thread inside `agy-cortext mcp-ui` (wakes immediately on `ui_save_config`, shuts down cleanly on exit or exec restart), short-circuits strictly read-only when disabled, outside the time window, in native mode, in-flight, or when no pending work exists, and deduplicates across multiple Antigravity windows via atomic SQLite `BEGIN IMMEDIATE` `StateDb::try_claim_periodic_trigger`.
  - Exposes live read-only `periodic_sync` status in `ui_get_config` / `ui_save_config` and renders a dynamic one-click copyable Antigravity `/automation` scheduling prompt for Native mode users.
- Added Rust unit tests for HH:MM time-window parsing/wrap-around, config validation/env overrides, `try_claim_periodic_trigger` serialization/reset cleanup, `periodic` scheduler outcomes & lifecycle, and `status` reporting, plus 2 new Vitest UI suites (24 UI tests total).

### Changed
- **Human-friendly Settings UI overhaul** (`ui/src/tabs/config.ts`, `ui/src/styles.css`): added a 30-second plain-language two-step workflow guide card ("粗提炼 Phase 1" vs "精汇总 Phase 2"), rewrote section titles, field labels, and helper hints across all 5 Settings sections to be clear and jargon-free, and added preset chips and 24-hour time pickers for periodic sync intervals and allowed time windows.
- Updated bilingual user guides (`docs/USER_GUIDE.md`, `docs/USER_GUIDE.zh-CN.md`) with Periodic Sync / Time Window instructions and optional offline OS task examples for Gateway mode.

## [0.2.1] - 2027-01-02

### Security
- Hardened `agy-cortext doctor` environment diagnostics (`crates/agy-cortext-cli/src/doctor.rs`): unconditionally masks `env_overrides` and `invalid_env_overrides` values to `[REDACTED]` whenever the variable name contains `KEY`, `TOKEN`, `SECRET`, `PASSWORD`, `PASSWD`, `AUTH`, or `CREDENTIAL`, or matches configured `gateway_api_key_env`, while explicitly exempting the meta-setting `AGY_CORTEXT_PHASE1_GATEWAY_API_KEY_ENV` (which holds a variable name, still falling back to `redact_text` if a raw secret is accidentally entered).
- Aligned `gateway/ssrf.rs` with `http_client.rs` always-blocked and loopback rules: `is_blocked_metadata_or_link_local` now reuses `http_client` to block Alibaba Cloud metadata (`100.100.100.200`), full `0.0.0.0/8`, NAT64 / IPv4-compatible / IPv4-mapped blocked IPv6 literals, and reserved/multicast ranges while preserving explicit user-configured loopback and RFC1918/ULA LAN gateways; `is_loopback_url` reuses `http_client::is_loopback_url_host` (covering `localhost.` and `127.0.0.0/8` while excluding NAT64-wrapped loopback from local loopback trust).

### Fixed
- Fixed Windows case-insensitive environment variable detection in `doctor.rs`: `env_map` keys and lookups are normalized case-insensitively on Windows (`cfg!(windows)`), preventing lowercase or mixed-case `$env:agy_cortext_*` / gateway key env vars from being missed while keeping POSIX case-sensitivity on Unix.
- Fixed `http_client::resolve_redirect_target` misclassifying relative redirects whose query string, path, or fragment contains `://` (e.g. `Location: /auth?next=https://example.com`) as absolute URLs by verifying no `/`, `?`, or `#` precedes `://`, and added RFC 3986 `#fragment` relative resolution.
- Fixed `hooks::evaluate_auto_consolidate_for_repo` treating `auto_consolidate.max_hours = 0` as an immediately elapsed `0h` deadline instead of disabling time-based triggers as documented in the Settings UI.

## [0.2.0] - 2027-01-01

### Added
- Strictly read-only self-diagnosis CLI subcommand `agy-cortext doctor [--cwd <path>] [--json] [--probe-gateway]` verifying `engram` binary & `engram.db`, `git` & `~/.agy-cortext/.git` integrity (`is_own_valid_git_repo`) + read-only dirty state, `state.db` `PRAGMA quick_check` / `user_version` / stuck-or-expired consolidation leases, `config.json` validation & redacted `AGY_CORTEXT_*` env overrides, dual-layer `memory_summary.md` v1 structure & `< 10,000 B` / token / char budgets, and optional `--probe-gateway` reusing `probe_gateway_authorized` SSRF/save-before-probe guards; documented in `docs/USER_GUIDE.md`, `docs/USER_GUIDE.zh-CN.md`, and `docs/AI_GUIDE.md`.
- Frontend Vitest unit test suite under `ui/src/__tests__/` (`vitest` + `happy-dom`, 22 tests across 5 suites) covering `MemoryApiBridge` `postMessage` source check, `trustedHostOrigin` pinning, RPC timeout/error propagation, `--*` host CSS variable sanitization, `ConfigTabView` Save-Before-Probe & URL/env-var validation, `HandbooksTabView` 10 KB/budget badges & empty/loading/error guards, `ImportTabView` lock/status/native/active-lease guards, and `escapeHtml` / `renderMarkdown` DOM-verified XSS protection; wired into `.github/workflows/ci.yml` and `.github/workflows/release.yml` with zero test-dependency bloat in `ui/dist/index.html` and `npm audit` at 0 vulnerabilities.
- Expanded prebuilt release matrix, self-updater (`updater.rs`), installers (`scripts/install.sh`, `scripts/install.ps1`), CI installer checks, and bilingual docs from 3 to 6 architectures: `linux-x86_64`, `linux-arm64` (`ubuntu-24.04-arm`), `darwin-arm64` (`macos-26`), `darwin-x86_64` (cross-compiled `x86_64-apple-darwin` on `macos-26` with Mach-O arch verification), `windows-x86_64` (`windows-latest`), and `windows-arm64` (`windows-11-arm`).

### Changed
- Replaced external `curl` subprocess calls in `gateway/` and `updater.rs` (plus test shutdown helpers) with a unified pure-Rust HTTP client module (`http_client.rs`) powered by `ureq 3` (`rustls` + `ring` + OS `platform-verifier` + `gzip`, TLS 1.2+), eliminating runtime `curl` dependencies and temporary header/body files while enabling persistent HTTP/1.1 connection pooling across multi-turn Phase 2 calls.
- Modularized monolithic core CLI source files into focused submodule directories with strictly behavior-preserving refactoring:
  - `gateway/` (`mod.rs`, `ssrf.rs`, `transport.rs`, `openai_responses.rs`, `anthropic.rs`, `openai_chat.rs`, `tests.rs`)
  - `ui_backend/` (`mod.rs`, `overview.rs`, `handbooks.rs`, `imports.rs`, `settings.rs`, `tests.rs`)
  - `consolidate/` (`mod.rs`, `prepare.rs`, `phase1.rs`, `phase2.rs`, `finalize.rs`, `engram_sync.rs`, `tests.rs`)

### Security
- Added post-DNS IP pinning (`ValidatingResolver`) and manual 301/302/303/307/308 redirect inspection in `http_client.rs`: blocks cloud metadata, link-local, loopback, RFC1918/ULA/CGNAT private IPs (including IPv4-mapped/NAT64 IPv6 and `inet_aton` octal/hex/shorthand literals) and mixed-record DNS rebinding before TCP connect, blocks HTTPS-to-HTTP downgrade and non-http(s) redirect schemes, and strips `Authorization` / `x-api-key` / `Cookie` headers across origins while explicitly allowing user-configured loopback and LAN gateways on the initial hop.

## [0.1.1] - 2027-01-01

### Added
- Cross-platform Linux (`x86_64`) & macOS (`arm64`) one-line installer
  `scripts/install.sh` (TLS 1.2+, optional `GITHUB_TOKEN`, SHA-256 verification,
  safe `tar.gz` extraction rejecting path traversal, absolute paths, symlinks,
  and hardlinks, atomic install into `~/.local/bin`, persistent plugin bundle
  fallback when `agy` CLI is absent, and `--from-source` / `--skip-engram` /
  `--version` / `--repo` / `--bin-dir` flags), packaged in Unix release
  `.tar.gz` archives and validated in CI alongside `scripts/install.ps1` AST +
  `Expand-ZipSafe` Zip Slip checks.
- Branded 128×128 vector plugin logo (`assets/logo.svg`), declared via
  `plugin.json` (`"logo": "assets/logo.svg"`), packaged in both Unix and Windows
  release archives, and synced automatically during self-updates
  (`PLUGIN_SYNC_FILES`).

### Changed
- Enabled workspace `[profile.release]` binary slimming (`lto = "thin"`,
  `strip = "symbols"`, `codegen-units = 1`, keeping default `panic = "unwind"`
  for `catch_unwind` and RAII rollback guards), cutting Windows release binary
  size by ~42.5% (`16,052,525 B` -> `9,227,264 B`).
- Upgraded GitHub Actions in `.github/workflows/ci.yml` and
  `.github/workflows/release.yml` to Node 24-native major versions
  (`actions/checkout@v7`, `actions/setup-node@v7`, `actions/upload-artifact@v7`,
  `actions/download-artifact@v8`, `softprops/action-gh-release@v3`, with
  `Swatinem/rust-cache@v2`), eliminating all Node.js 20 deprecation warnings.
- Updated `README.md` and `README.zh-CN.md` Linux/macOS quick-install sections
  to lead with the `scripts/install.sh` one-liner.

### Performance & Maintenance
- Eliminated `config.json` disk I/O on the `PostToolUse` hook hot path via
  env-only `Ctx::from_env_without_config()` (also removing a redundant double
  read of `config.json` in `Ctx::from_env()`) and early short-circuiting of
  subagents, failed calls, and non-tracked tools before constructing `Ctx`.
- Split synthetic Google API key test fixtures in
  `crates/agy-cortext-cli/tests/cli_e2e.rs`,
  `crates/codex-memory-core/src/redact.rs`, and
  `crates/codex-memory-core/src/phase1_output.rs` with
  `concat!("AIza", "Sy...")` to prevent GitHub Secret Scanning false-positive
  alerts (alerts #1 and #2 resolved as `used_in_tests`).

## [0.1.0] - 2027-01-01

### Provenance
- Bootstrapped as a standalone derivative repository (`Onyu1551/agy-cortext`)
  from [`sunstrikes/agy-memory`](https://github.com/sunstrikes/agy-memory)
  `v0.2.0` (`5e9dc64`, Apache-2.0) and
  [`openai/codex`](https://github.com/openai/codex) `codex-rs/memories/` +
  `codex-rs/ext/memories/` (`f8cc658d`, Apache-2.0).
- Preserved root `LICENSE` (Apache-2.0) and `crates/codex-memory-core` +
  `upstream/codex-sync.json`; added top-level `NOTICE` attributing both upstream
  projects.

### Added
- Native **Windows `x86_64`** support across CLI, updater, hooks, external
  importers, and CI/Release packaging, plus `scripts/install.ps1` (supports
  GitHub Release SHA-256 verification, `-FromSource`, `-SkipEngram`, and
  idempotent `%LOCALAPPDATA%\agy-cortext\bin` User `PATH` setup).
- Windows move-aside binary replacement (`.old.<pid>`) with startup cleanup
  (`sweep_stale_old_binaries`) and `CREATE_NO_WINDOW` / detached subprocess
  spawning across all child processes.
- Gateway SSRF & environment-variable exfiltration guard
  (`probe_gateway_authorized` blocking metadata/link-local IPs, embedded
  userinfo credentials, and unsaved remote env-var probes) paired with
  Save-Before-Probe UX in the Settings tab.
- Pure-Rust safe archive extractor (`flate2`, `tar`, `zip`) replacing shell
  `tar` / `powershell` extraction with Zip Slip, symlink/hardlink, Windows
  reserved name, NTFS ADS, and `128 MiB` decompressed-size caps.
- Scope-confined Phase 2 local memory backend
  (`LocalMemoriesBackend::with_allowed_prefixes`), per-turn tool-call cap
  (`<= 8`), cumulative token budget cap, opaque per-run lease tokens, and
  `--purge-tombstones` opt-in flag on `reset`.
- 3-OS GitHub Actions CI matrix (`ubuntu-22.04`, `macos-26`, `windows-latest`)
  enforcing UI dist freshness, `cargo clippy --workspace --all-targets -- -D warnings`,
  full test suite, and release builds.

### Changed (Namespace & Manifest Isolation)
- Rebranded CLI crate and binary to `agy-cortext-cli` / `agy-cortext`,
  workspace data root to `~/.agy-cortext/` (lock `~/.agy-cortext.lock`),
  environment variables to `AGY_CORTEXT_*`, startup XML tag to
  `<agy-cortext-context>`, MCP servers to `agy-cortext-ui` and `cortext-engram`
  (staying within Antigravity's strict MCP prefix limit), sidebar entrypoint to
  `open_cortext_dashboard` (`"Cortext 记忆"`), skill to `cortext-consolidate`
  (`/cortext-consolidate`), and stripped subagents to
  `agy-cortext-phase1-extractor` and `agy-cortext-phase2-consolidator`.
- Restricted `plugin.json` to officially supported Antigravity fields and made
  `hooks.json` / `mcp_config.json` platform-agnostic via bare `PATH` binaries
  (removing hardcoded `/usr/local/bin/` paths and third-party `mcp_agy-fast_*`
  matchers).
- Pruned 4 unused npm runtime dependencies from `ui/package.json` (16 audited
  dev packages total, 0 vulnerabilities).

### Security & Bug Fixes
- **Core (`codex-memory-core`)**: `SNAKE_CASE` & JSON-escaped secret redaction,
  universal URI basic-auth & `Authorization: Basic` redaction, linear
  depth-counting `<private>` / context tag scanner, CJK-calibrated token
  estimation, symlink/junction/trailing-space-dot/Windows-reserved-name/NTFS-ADS
  guards, `MemoryScope`-keyed strict validation (fixing `projects/global`
  citation precedence), atomic `reset_git_repository`, and O(N) `< 10,000` B
  summary truncation.
- **Data Integrity (D1/D2/D3)**:
  - D1: Short-circuit `SessionStart` on `in_flight || in_cooldown` and use
    read-only git status checks so `phase2_workspace_diff.md` is never deleted
    mid-consolidation.
  - D2: Preserve `forgotten` session tombstones across `reset` by default;
    execute Engram deletes before mutating local metadata in `forget`.
  - D3: Reject wildcard `reset_scope("all")` via MCP UI and default
    `keep_extensions = true`.
- **Pipeline, Importers & Hooks**: Release `MemoryWorkspaceLock` during long
  LLM HTTP calls (maintaining opaque DB lease + heartbeats), RAII summary
  rollback guard with poisoned-mutex recovery, Anthropic `thinking` 400 fallback
  + SSE streaming > 8192 tokens, OpenAI Chat `max_completion_tokens` 400
  fallback + content parts, OpenAI Responses `reasoning` replay + typeless SSE
  error handling, Zstd `window_log_max(23)` + accurate truncation flags +
  cross-frame split-line assembly, Windows DSH lock detection, per-directory
  transcript fail-closed scoping, lean `PostToolUse` stdin parsing, and
  `memory_read` heat deduplication.
- **MCP UI & Frontend**: `16 MiB` bounded MCP framing with arbitrary header
  order, panic-safe off-thread workers (`InFlightGuard` + `catch_unwind`),
  honest Windows `ui_restart_server` (`ok: false`), SQLite parameterized `LIKE`
  for short CJK queries, FTS5 `sort_by` sorting, restrictive CSP + `</script`
  escaping + `postMessage` origin pinning + `--*` CSS variable sanitization,
  fixed Import table CSS classes, and drawer/handbook request sequence guards.
