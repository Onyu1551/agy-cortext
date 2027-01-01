# `agy-cortext` v0.1.0 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use `superpowers:subagent-driven-development` or `superpowers:executing-plans` to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build and publish `Onyu1551/agy-cortext` (`v0.1.0`) — an independently branded, Apache-2.0 compliant, security-hardened, first-class Windows/macOS/Linux dual-layer persistent memory plugin for Antigravity derived from `sunstrikes/agy-memory@5e9dc64` and `openai/codex@f8cc658d`.

**Architecture:** Clean standalone Git repository at `f:\work\agy-cortext` preserving `crates/codex-memory-core` for upstream Codex tracking while renaming the CLI crate/binary to `crates/agy-cortext-cli` (`agy-cortext`), isolating plugin/MCP/hook/skill/env/data namespaces (`~/.agy-cortext/`, `AGY_CORTEXT_*`, `<agy-cortext-context>`, `agy-cortext-ui`, `agy-cortext-engram`, `/cortext-consolidate`), sharing `~/.engram/engram.db`, and fixing all P0 + P1 audit findings across Rust core, CLI runtime, embedded Vite UI, and 3-OS GitHub Actions CI/Release.

**Tech Stack:** Rust stable (Edition 2024, `rusqlite` bundled, `regex`, `zstd`, `flate2`, `tar`, `zip`, `tempfile`, `clap`, `serde`), TypeScript + Vite single-file UI (Node 22/24), PowerShell 5.1/7 (`scripts/install.ps1`), GitHub Actions (`ubuntu-22.04`, `macos-26`, `windows-latest`), `agy` CLI (`1.5.31`).

**Spec:** [agy-cortext-design.md](file:///C:/Users/Administrator/.gemini/antigravity/brain/cb0b58cc-f032-4cf9-ac82-d772ef9a9156/agy-cortext-design.md) (copied to `docs/superpowers/specs/2027-01-01-agy-cortext-design.md` in Task 1).

## Global Constraints

- **Exact brand & identifiers:** Repo `Onyu1551/agy-cortext` (Public), version `0.1.0`, plugin/binary `agy-cortext`, data root `~/.agy-cortext/` (lock `~/.agy-cortext.lock`), env prefix `AGY_CORTEXT_*`, XML context tag `<agy-cortext-context>`, MCP servers `agy-cortext-ui` & `agy-cortext-engram`, agents `agy-cortext-phase1-extractor` & `agy-cortext-phase2-consolidator`, skill `cortext-consolidate` (`/cortext-consolidate`), sidebar tool `open_cortext_dashboard` / title `"Cortext 记忆"`, shared Engram DB `~/.engram/engram.db`.
- **Apache-2.0 provenance:** Retain `LICENSE` (Apache-2.0 + `openai/codex` notice), add `NOTICE` crediting `sunstrikes/agy-memory` (`v0.2.0` / `5e9dc64`) and `openai/codex` (`f8cc658d`), document changes in `CHANGELOG.md` and bilingual READMEs.
- **No hardcoded `/usr/local/bin/`:** Root & release `hooks.json` and `mcp_config.json` invoke bare `agy-cortext` and `engram` resolved from `PATH`.
- **Antigravity manifest compliance:** `plugin.json` contains only officially supported fields (`name`, `displayName`, `version`, `description`, `author`, `homepage`, `repository`, `suggestedPrompts`); no `$schema`, `license`, or `keywords`.
- **Scope boundary (`v0.1.0`):** Fix all P0 + P1 issues; defer monolith submodule splitting, pure-Rust `ureq` replacement of `curl`, and `memory-bench` methodology overhaul to `v0.2.0`.
- **Release gate:** `npm --prefix ui ci && npm --prefix ui run build`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `agy plugin validate --strict f:\work\agy-cortext`, and 3-OS GitHub Actions CI must all pass before tagging `v0.1.0`.

## Review Focus

1. **Windows non-ASCII user profile & drive-letter paths** (`C:\Users\测试\...`, `file:///c:/Work/Repo`, `\\?\C:\Work`): Home resolution, `AGY_CORTEXT_BRAIN_DIRS` splitting, `repo_id` hashing, `PostToolUse` prefix matching, and `curl` config/body handling must work without falling back to `/root` or mangling paths. *(Pinned in Tasks 3, 5, 6)*
2. **Read-only hook/UI calls during active Phase 2 consolidation**: `SessionStart`, `status`, and `ui_get_handbooks` must never delete `phase2_workspace_diff.md` and must not silently return zeroed snapshots on `SQLITE_BUSY`. *(Pinned in Tasks 2, 5, 7)*
3. **Hostile or truncated untrusted inputs**: `SNAKE_CASE` env secrets (`DB_PASSWORD=`, `AWS_SECRET_ACCESS_KEY=`), nested/unclosed `<private>`, Zstd single-frame >64 KB truncation & oversized window headers, Zip Slip (`../evil`) and symlink archive entries must be safely neutralized. *(Pinned in Tasks 2, 4, 6)*
4. **Reserved or wildcard scope names**: Projects literally named `"all"`, `"global"`, `".dotfiles"`, or Windows device names (`CON`, `NUL`) must never trigger full-wipe, cross-scope validation collision, hidden-dir bypass, or device hang. *(Pinned in Tasks 2, 3, 7)*
5. **Short 1–2 char CJK UI searches & FTS5 sorting**: Searching `"记忆"` or `"配置"` must use SQL `LIKE ... LIMIT/OFFSET` (never loading all full observation bodies into RAM), and FTS5 matches must honor `sort_by`. *(Pinned in Task 7)*

---

### Task 1: Repository Bootstrap, Rebranding, Apache-2.0 Compliance & Plugin Manifest

**Files:**
- Create: `f:\work\agy-cortext\` (bootstrapped from scratch copy of `sunstrikes/agy-memory@5e9dc64`), `NOTICE`, `CHANGELOG.md`, `docs/superpowers/specs/2027-01-01-agy-cortext-design.md`, `docs/superpowers/plans/2027-01-01-agy-cortext-v0.1.0.md`
- Rename: `crates/agy-memory-cli/` -> `crates/agy-cortext-cli/`, `agents/agy-memory-phase1-extractor.md` -> `agents/agy-cortext-phase1-extractor.md`, `agents/agy-memory-phase2-consolidator.md` -> `agents/agy-cortext-phase2-consolidator.md`, `skills/consolidate-memory/` -> `skills/cortext-consolidate/`
- Modify: `Cargo.toml`, `crates/agy-cortext-cli/Cargo.toml`, `crates/memory-bench/Cargo.toml`, `crates/memory-bench/src/*.rs`, `plugin.json`, `hooks.json`, `mcp_config.json`, `rules/AGENTS.md`, `crates/codex-memory-core/src/{redact.rs,workspace_lock.rs,prompts.rs}`, `crates/agy-cortext-cli/src/*.rs`, `crates/agy-cortext-cli/tests/cli_e2e.rs`

**Interfaces:**
- Produces: Clean compiling workspace `agy-cortext` (`v0.1.0`), crate `agy_cortext_cli`, binary `agy-cortext`, env prefix `AGY_CORTEXT_*`, default data dir `~/.agy-cortext/`, XML tag `<agy-cortext-context>`, MCP servers `agy-cortext-ui` / `agy-cortext-engram`, sidebar tool `open_cortext_dashboard`.

- [ ] **Step 1: Bootstrap git repo and copy upstream snapshot + spec/plan docs**
  Copy all non-`.git` files from `C:\Users\Administrator\.gemini\antigravity\brain\cb0b58cc-f032-4cf9-ac82-d772ef9a9156\scratch\agy-memory` into `f:\work\agy-cortext`, run `git init -b main` with `core.autocrlf=false`, and copy the approved design doc and this plan to `docs/superpowers/specs/2027-01-01-agy-cortext-design.md` and `docs/superpowers/plans/2027-01-01-agy-cortext-v0.1.0.md`.
- [ ] **Step 2: Add Apache-2.0 `NOTICE` and initial `CHANGELOG.md`**
  Write `NOTICE` attributing `sunstrikes/agy-memory` (`v0.2.0` @ `5e9dc64`, Apache-2.0) and `openai/codex` (`f8cc658d`, Apache-2.0). Keep `LICENSE` intact.
- [ ] **Step 3: Rename crates, plugin files, agents, skill, and namespace constants**
  - Update `Cargo.toml` (`version = "0.1.0"`, member `crates/agy-cortext-cli`, dep `agy-cortext-cli`), `crates/agy-cortext-cli/Cargo.toml` (`name = "agy-cortext-cli"`, `[[bin]] name = "agy-cortext"`), and `crates/memory-bench/` (`agy_cortext_cli`, resolve `engram` via `ENGRAM_BIN` / `PATH`).
  - Update `plugin.json` (only official Antigravity fields: `name`, `displayName`, `version: "0.1.0"`, `description`, `author: "Onyu1551"`, `homepage`, `repository: "https://github.com/Onyu1551/agy-cortext"`, `suggestedPrompts`), `hooks.json` (key `"agy-cortext"`, bare `"agy-cortext hook ..."`, no `mcp_agy-fast_*`), `mcp_config.json` (`"agy-cortext-engram"` -> `"engram"`, `"agy-cortext-ui"` -> `"agy-cortext"`).
  - Rename agent files, skill folder, `rules/AGENTS.md` (include explicit note not to run upstream `agy-memory` concurrently on shared `~/.engram`), and Rust constants (`AGY_CORTEXT_*`, `.agy-cortext`, `agy-cortext.lock`, `<agy-cortext-context>`, `Onyu1551/agy-cortext`, `open_cortext_dashboard`, `"Cortext 记忆"`).
- [ ] **Step 4: Verify baseline compile, tests, and strict plugin validation**
  Run:
  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --workspace
  agy plugin validate --strict f:\work\agy-cortext
  ```
  Expected: All existing workspace tests PASS and `agy plugin validate --strict` succeeds.
- [ ] **Step 5: Commit baseline rebrand**
  `git add -A && git commit -m "chore: bootstrap agy-cortext v0.1.0 from agy-memory@5e9dc64 with Apache-2.0 NOTICE"`

---

### Task 2: `codex-memory-core` Security & Correctness Hardening

**Files:**
- Modify: `crates/codex-memory-core/src/redact.rs`, `extensions.rs`, `local_backend.rs`, `workspace.rs`, `workspace_lock.rs`, `storage.rs`, `selection.rs`, `phase1_output.rs`, `patch.rs`, `prompts.rs`, `lib.rs`
- Test: Inline `#[cfg(test)]` modules in each modified file under `crates/codex-memory-core/src/`

**Interfaces:**
- Produces:
  - `redact::redact_text(&str) -> String` (strips `<agy-cortext-context>` & `<agy-memory-context>`, nested/unclosed `<private>`, `SNAKE_CASE` env/JSON secrets, universal URI basic auth, `Authorization: Basic`, truncated/PGP PEMs)
  - `redact::estimate_tokens(&str) -> usize` (calibrated CJK/emoji estimation)
  - `local_backend::LocalMemoriesBackend::with_allowed_prefixes(root: PathBuf, allowed_prefixes: Vec<String>, read_only_files: Vec<String>) -> Self` (confines Phase 2 reads/searches and blocks runtime files + Windows reserved names + `:`)
  - `workspace::has_actionable_git_status_readonly(root: &Path) -> Result<Vec<(String, String)>, CoreError>` (pure read-only `git status --porcelain=v1 -z -uall --no-renames`; NEVER deletes `phase2_workspace_diff.md`)
  - `workspace::MemoryScope` used as key in `validate_consolidation_workspace_strict`
  - `phase1_output::phase1_output_schema() -> Value` (`required` includes `"global_raw_memory"`)

- [ ] **Step 1: Write failing unit tests covering S2, S3, Git, Budgets, Citations, and Schemas**
  Add failing tests in `codex-memory-core`:
  - `redact.rs`: `redacts_snake_case_env_and_aws_secret`, `redacts_nested_and_unclosed_private_and_legacy_context`, `redacts_escaped_json_quotes_and_db_uris_and_basic_auth`, `estimate_tokens_cjk_not_underestimated`.
  - `extensions.rs` & `local_backend.rs`: `remove_ad_hoc_note_rejects_symlinked_parent_dir`, `local_backend_blocks_runtime_files_and_windows_reserved_names_and_ads`, `local_backend_scoped_allowlist_blocks_other_projects`, `truncate_prefix_to_max_tokens_preserves_ascii_after_emoji`.
  - `workspace.rs` & `workspace_lock.rs`: `is_own_valid_git_repo_rejects_symlink_and_gitdir_file`, `validate_strict_rejects_traversal_and_distinguishes_projects_global`, `reset_git_repository_sets_autocrlf_false_and_preserves_on_error`, `has_actionable_git_status_readonly_preserves_workspace_diff`, `lock_path_normalizes_dot_and_parent`.
  - `storage.rs` & `selection.rs`: `truncate_memory_summary_enforces_max_bytes_limit`, `cited_thread_ids_no_prefix_collision`, `citation_parser_catches_bold_local_missing_and_windows_slash`, `effective_activity_uses_max_of_last_usage_and_generated_at`, `sanitize_repo_segment_strips_dots_and_blocks_reserved`.
  - `phase1_output.rs`, `patch.rs`, `prompts.rs`: `phase1_schema_requires_all_properties`, `lenient_parse_skips_invalid_outer_braces_and_bad_fence`, `render_placeholders_single_pass_no_double_interpolation`.
- [ ] **Step 2: Run tests to verify they fail**
  Run: `cargo test -p codex-memory-core`
  Expected: Newly added tests FAIL.
- [ ] **Step 3: Implement all `codex-memory-core` fixes**
  - `redact.rs`: fix `CREDENTIAL_ASSIGN_RE` for prefixed `SNAKE_CASE` & escaped quotes; implement `strip_balanced_tag` / `redact_private_blocks` linear depth-counting scanner (handling nesting, unclosed `<private>` -> EOF, idempotency, both `<agy-cortext-context>` and `<agy-memory-context>`); broaden `URL_BASIC_AUTH_RE` to `[a-z][a-z0-9+.-]*://`, add `Authorization: Basic`, PGP/truncated PEMs, tightened `is_safe_placeholder_value` & `is_member_access_identifier`; calibrate `estimate_tokens` (`bmp_non_ascii * 5 / 4` or `1` + `supp * 2`, ceiling).
  - `extensions.rs` & `local_backend.rs`: add `strip_trailing_separators(root)` before all `symlink_metadata(root)`; walk all parent components in `remove_ad_hoc_note`; reject top-level runtime files (`config.json`, `config.json.tmp`, `state.db*`, `update-state.json`, `phase2_workspace_diff.md`, `*.lock`), `:`, and Windows reserved basenames (`CON`/`PRN`/`AUX`/`NUL`/`COM1-9`/`LPT1-9`) in `LocalMemoriesBackend` & `extensions.rs`; add `with_allowed_prefixes`; forbid leading `.` in note filenames; replace `if let Some(ch)` with `while let Some(ch)` in `truncate_prefix_to_max_tokens`.
  - `workspace.rs` & `workspace_lock.rs`: introduce single `git_cmd(root)` stripping `GIT_DIR`/`GIT_WORK_TREE`/`GIT_INDEX_FILE`/`GIT_OBJECT_DIRECTORY`/`GIT_ALTERNATE_OBJECT_DIRECTORIES`/`GIT_COMMON_DIR`/`GIT_CONFIG_PARAMETERS` and adding `-c core.autocrlf=false -c core.quotepath=false -c commit.gpgsign=false -c core.longpaths=true -c core.symlinks=false -c core.fsmonitor=false`; verify real non-symlink `.git` dir in `is_own_valid_git_repo` & `remove_memory_symlinks`; atomic backup-and-swap in `reset_git_repository`; add `has_actionable_git_status_readonly(root)` using `-z`; add `remove_symlink_entry` with `#[cfg(windows)] is_symlink_dir()`; key `validate_consolidation_workspace_strict` by `MemoryScope` and validate `repo_id`/`extra_scopes`; dynamic fence length in `render_workspace_diff_file`; normalize `workspace_lock` path, use `checked_add`, reject symlinked `.lock`, open once and retry `try_lock`.
  - `storage.rs` & `selection.rs`: symlink guards in `sync_rollout_summaries`/`ensure_scope_layout`/`ensure_default_gitignore`; O(N) `truncate_memory_summary` enforcing `< CODEX_V2_SUMMARY_MAX_BYTES`; lowercase base36 (5 chars) `SHORT_HASH_ALPHABET`; strip leading/trailing `.` & reject reserved names in `sanitize_repo_segment`; fix `CITED_ROLLOUT_RE` (`rollout_summaries[/\\]([A-Za-z0-9._-]+\.md)`) and path-char backward scan for explicit scope; exact `thread_id=` regex in `cited_thread_ids_from_summary`; `last_usage.max(generated_at)` and `cited.max(max_unused_days)`.
  - `phase1_output.rs`, `patch.rs`, `prompts.rs`: add `"global_raw_memory"` to `required` in `phase1_output_schema()`; fix fence continuation, prose fallback, and `idx += 1` on invalid candidate in both parsers; require `memory_summary` string in `patch.rs` when `!no_changes`; rewrite `render_placeholders` as single-pass scanner; dynamic fence in `format_extensions_prompt_block`.
- [ ] **Step 4: Run `codex-memory-core` tests & clippy**
  Run: `cargo test -p codex-memory-core && cargo clippy -p codex-memory-core --all-targets -- -D warnings`
  Expected: 100% PASS, 0 warnings.
- [ ] **Step 5: Commit Task 2**
  `git add crates/codex-memory-core && git commit -m "fix(core): harden redaction, symlink/git safety, budgets, citations, and schemas"`

---

### Task 3: Windows Paths, `config.rs`, `repo_id.rs`, `state_db.rs`, `engram.rs` & `control.rs`

**Files:**
- Modify: `crates/agy-cortext-cli/src/{config.rs,repo_id.rs,state_db.rs,engram.rs,control.rs,main.rs}`

**Interfaces:**
- Produces:
  - `config::resolve_home_dir() -> PathBuf` (`HOME` -> `USERPROFILE` -> `HOMEDRIVE+HOMEPATH`)
  - `config::validate_config_data` allowing empty `gateway_model` at save time (rejecting embedded `user:pass@` in `gateway_url`)
  - `config::Ctx::engram_bin(&self)` Windows lookup (`ENGRAM_BIN` -> `PATH` -> `%LOCALAPPDATA%\agy-cortext\bin\engram.exe` -> `%USERPROFILE%\.local\bin\engram.exe`)
  - `state_db::StateDb::reset_sessions_for_scope_with_opts(&self, scope: &str, purge_tombstones: bool) -> Result<usize>`
  - `state_db::EXTERNAL_CACHE_PARSER_VERSION: i64`
  - `engram::engram_save` with Windows 24 KiB content cap, timeout, and `CREATE_NO_WINDOW`
  - `control::execute_forget` deleting Engram before local metadata and returning error/non-ok on Engram failure

- [ ] **Step 1: Write failing unit tests for Windows paths, D2 tombstones, migration fast-path, `repo_id`, `engram`, and `forget` ordering**
  Add failing tests in `config.rs`, `repo_id.rs`, `state_db.rs`, `engram.rs`, `control.rs`:
  - `config.rs`: `resolves_windows_userprofile_and_split_paths_and_tilde_backslash`, `allows_saving_gateway_url_without_model_and_rejects_url_userinfo`, `rejects_invalid_update_repo_env`.
  - `repo_id.rs`: `normalizes_windows_local_remote_and_strips_verbatim_prefix`, `preserves_numeric_github_org_in_scp_remote`, `parses_case_insensitive_remote_and_strips_inline_comment`.
  - `state_db.rs`: `open_skips_migrations_when_user_version_current`, `reset_sessions_for_scope_preserves_forgotten_tombstones_by_default`, `upsert_session_never_overwrites_forgotten`, `fail_run_does_not_overwrite_finished_run`.
  - `engram.rs`: `expires_at_rfc3339_same_day_expired_is_filtered`, `find_ids_by_exact_topic_returns_empty_on_blank_non_global_projects`.
  - `control.rs`: `forget_reports_error_and_preserves_metadata_when_engram_delete_fails`.
- [ ] **Step 2: Run targeted tests to verify they fail**
  Run: `cargo test -p agy-cortext-cli --lib`
  Expected: Newly added tests FAIL.
- [ ] **Step 3: Implement fixes across `config.rs`, `repo_id.rs`, `state_db.rs`, `engram.rs`, `control.rs`, `main.rs`**
  - `config.rs`: `resolve_home_dir()`, `std::env::split_paths` for `AGY_CORTEXT_BRAIN_DIRS`, `~\` in `expand_tilde`, validate `ENV_UPDATE_REPO` (`^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$`), reject `@` userinfo in `gateway_url`, allow empty `gateway_model` in `validate_config_data` (model required when running gateway consolidation), unique PID/nanos temp file + `0o600` on Unix in `save_config_data`, Windows `engram.exe` search order.
  - `repo_id.rs`: detect `[a-z]:[/\\]` local remotes before SCP parsing; strip `\\?\` & normalize Windows drive letter/case in `canonical_or_lexical`; remove numeric first-segment port-stripping in SCP parser; case-insensitive `[remote` + inline comment strip.
  - `state_db.rs`: check `PRAGMA user_version >= SCHEMA_VERSION` at top of `migrate()` (returning `Ok(())` immediately on current DB); batch `table_columns` once per table during actual migration; add `parser_version` column to `external_session_cache`; add `AND COALESCE(status, '') != 'forgotten'` to `reset_sessions_for_scope` (unless `purge_tombstones == true`) and protect `forgotten` in `upsert_session`/`set_session_status`; wrap multi-statement mutations in `IMMEDIATE` transactions; add `AND COALESCE(status, '') != 'finished'` to `fail_run`; add PID/nanos to corrupt DB backup filenames.
  - `engram.rs`: set `#[cfg(windows)] MAX_CONTENT_BYTES = 24 * 1024`; run `engram_save` through shared timeout-bounded runner with `CREATE_NO_WINDOW`; normalize `expires_at` (`replace(substr(expires_at, 1, 19), 'T', ' ')`); return `Ok(Vec::new())` when non-global `projects` resolves empty.
  - `control.rs` & `main.rs`: execute `engram_delete` BEFORE deleting `stage1`/rollout metadata in `execute_forget` (and return `ok: false` / error when `engram_errors` non-empty); atomic temp+rename for `memory_summary.md`; add optional `--purge-tombstones` CLI flag to `reset` (default `false`).
- [ ] **Step 4: Run tests & clippy**
  Run: `cargo test -p agy-cortext-cli --lib && cargo clippy -p agy-cortext-cli --lib -- -D warnings`
  Expected: PASS.
- [ ] **Step 5: Commit Task 3**
  `git add crates/agy-cortext-cli && git commit -m "fix(cli): Windows paths, state_db fast-path & tombstones, repo_id, engram, and forget atomicity"`

---

### Task 4: Pure-Rust Safe Archive Updater, TLS Hardening & Windows Move-Aside Self-Update

**Files:**
- Modify: `Cargo.toml`, `crates/agy-cortext-cli/Cargo.toml`, `crates/agy-cortext-cli/src/{updater.rs,main.rs}`

**Interfaces:**
- Produces:
  - `updater::extract_archive(archive: &Path, dest: &Path) -> Result<()>` (pure Rust `flate2`+`tar` / `zip`, rejects `..`, absolute/drive paths, symlinks/hardlinks/special files, caps total extracted bytes)
  - `updater::sweep_stale_old_binaries()` (called at startup on Windows to remove `*.old.<pid>` remnants)
  - Windows move-aside binary replacement inside `copy_file_atomic_exec`

- [ ] **Step 1: Add `flate2`, `tar`, `zip`, and runtime `tempfile` dependencies**
  Add `flate2 = "1"`, `tar = "0.4"`, `zip = { version = "2", default-features = false, features = ["deflate"] }` to workspace `Cargo.toml` and `crates/agy-cortext-cli/Cargo.toml`, and move `tempfile` from `[dev-dependencies]` to `[dependencies]` in `crates/agy-cortext-cli/Cargo.toml`.
- [ ] **Step 2: Write failing unit tests for Zip Slip, symlink archives, backup-failure safety, HTTPS enforcement, and Windows ZIP / move-aside update**
  Add failing tests in `updater.rs`:
  - `extract_archive_rejects_zip_slip_and_tar_traversal_and_symlinks`
  - `extract_archive_extracts_valid_zip_without_powershell`
  - `copy_file_atomic_exec_replaces_existing_file_and_sweeps_old`
  - `verify_observed_tag_pins_checksums_sha256_even_without_commitish`
  - `curl_args_enforce_https_and_double_dash`
- [ ] **Step 3: Run updater tests to verify they fail**
  Run: `cargo test -p agy-cortext-cli --lib updater`
  Expected: Newly added tests FAIL.
- [ ] **Step 4: Implement pure-Rust archive extraction, TLS/stream hardening, rollback safety, and Windows move-aside replacement in `updater.rs` + startup sweep in `main.rs`**
  - Implement safe `extract_zip_safe` (`zip::ZipArchive`) and `extract_tar_gz_safe` (`flate2::read::GzDecoder` + `tar::Archive`), checking every entry via `enclosed_name()` / component inspection, rejecting symlinks/hardlinks/devices and capping extracted size at `128 MiB`; verify `!symlink_metadata().is_symlink()` in `find_extracted_file`.
  - Add `--proto =https --proto-redir =https --tlsv1.2 --` (allowing `http` only under `#[cfg(test)]`), stream `curl` stdout capped at `max_body_bytes + 1` (killing child if exceeded), never combine `-L` with custom `Authorization`, set `CREATE_NO_WINDOW` on `curl` and `gh`.
  - Replace `ScratchDir` with `tempfile::Builder::new().prefix(...).tempdir()` (`0700`); propagate backup `fs::copy` errors via `?` instead of `.ok()`; store/verify `checksums_sha256` in `verify_observed_tag`; use unique temp file in `save_update_state`.
  - On `#[cfg(windows)]`, implement move-aside replacement in `copy_file_atomic_exec` (`dst` -> `dst.old.<pid>`, `rename(tmp, dst)`, best-effort delete old or leave for `sweep_stale_old_binaries()` called early in `main.rs`); use platform-aware default `engram` target path (`%LOCALAPPDATA%\agy-cortext\bin\engram.exe`) and Windows-friendly hints.
- [ ] **Step 5: Run updater tests & clippy**
  Run: `cargo test -p agy-cortext-cli --lib updater && cargo clippy -p agy-cortext-cli --lib -- -D warnings`
  Expected: PASS.
- [ ] **Step 6: Commit Task 4**
  `git add Cargo.toml Cargo.lock crates/agy-cortext-cli && git commit -m "fix(updater): pure-Rust safe archive extraction, HTTPS enforcement, and Windows move-aside updates"`

---

### Task 5: Hooks Latency, D1 Diff-Deletion Fix & Detached Subprocess Spawning

**Files:**
- Modify: `crates/agy-cortext-cli/src/{hooks.rs,status.rs}`

**Interfaces:**
- Produces:
  - `hooks::spawn_detached(cmd: &mut std::process::Command)` (sets `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP` on Windows, `process_group(0)` on Unix)
  - `hooks::evaluate_auto_consolidate_for_repo` (short-circuits on `in_flight || in_cooldown`, uses `has_actionable_git_status_readonly`)

- [ ] **Step 1: Write failing tests for D1, `memory_read` dedup, lean stdin parsing, and Windows path/PowerShell heat tracking**
  Add failing tests in `hooks.rs`:
  - `evaluate_auto_consolidate_preserves_phase2_workspace_diff_when_in_flight_and_idle`
  - `post_tool_use_does_not_double_count_mcp_memory_read`
  - `post_tool_use_tracks_windows_file_uri_case_insensitive_and_powershell_get_content`
  - `pre_tool_use_only_auto_approves_owned_mcp_prefixes`
- [ ] **Step 2: Run hook tests to verify they fail**
  Run: `cargo test -p agy-cortext-cli --lib hooks`
  Expected: Newly added tests FAIL.
- [ ] **Step 3: Implement hook, detached-spawn, and `status.rs` fixes**
  - Add `pub(crate) fn apply_detached_spawn_flags(cmd: &mut Command)` and `pub(crate) fn apply_no_window_flag(cmd: &mut Command)` (`#[cfg(windows)] use std::os::windows::process::CommandExt; const CREATE_NO_WINDOW: u32 = 0x0800_0000; const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;` and `#[cfg(unix)] cmd.process_group(0)`).
  - Fix D1 in `hooks.rs`: move `if !cfg.enabled || in_flight || in_cooldown` short-circuit BEFORE `check_workspace_dirty_or_orphan`; replace `compute_workspace_diff(root)` inside `check_workspace_dirty_or_orphan` with `has_actionable_git_status_readonly(root)`.
  - In `run_hook_stdio`: skip `Ctx::from_env()` on `PreToolUse`; deserialize `PostToolUse` stdin with a lean struct (`HookToolEvent` extracting only `toolCall`, `cwd`, `workspacePaths`, `conversationId`, `error` — skipping arbitrary huge `toolResponse` fields without allocating DOM).
  - Remove `memory_read` heat recording from `post_tool_use` (leaving `mcp_ui.rs` as single source of truth); pass `HOOK_DB_TIMEOUT_MS` to `EngramReader::open_with_timeout`; add `#[cfg(test)]` guard to `spawn_background_update`; restrict `PreToolUse` auto-approve matching to `agy-cortext-engram` / `agy-cortext-ui` / exact `engram` server prefixes; redirect background auto-consolidate stderr to `~/.agy-cortext/auto-consolidate.log` (truncated when > 256 KiB).
  - Fix Windows `resolve_path_with_cwd` (reuse fixed `uri_to_path`), ASCII case-insensitive `strip_prefix` on Windows, backslash-safe `tokenize_shell_segment` + PowerShell read commands (`get-content`, `gc`, `type`, `select-string`, `sls`).
  - Add timeouts & `apply_no_window_flag` in `status.rs`.
- [ ] **Step 4: Run tests & clippy**
  Run: `cargo test -p agy-cortext-cli --lib hooks status && cargo clippy -p agy-cortext-cli --lib -- -D warnings`
  Expected: PASS.
- [ ] **Step 5: Commit Task 5**
  `git add crates/agy-cortext-cli/src/hooks.rs crates/agy-cortext-cli/src/status.rs && git commit -m "fix(hooks): preserve phase2 diff, cut PostToolUse overhead, fix Windows tracking and detached spawn"`

---

### Task 6: Gateway Security & Protocols, Consolidation Locking & External Session Importers

**Files:**
- Modify: `crates/agy-cortext-cli/src/{gateway.rs,consolidate.rs,transcript.rs,sessions.rs}`, `crates/agy-cortext-cli/src/external_sessions/{mod.rs,claude_code.rs,codex.rs,dsh.rs,zstd_util.rs}`

**Interfaces:**
- Produces:
  - `gateway::probe_gateway_authorized(endpoint: &str, api_key_env: Option<&str>, saved_endpoint: Option<&str>, saved_key_env: Option<&str>) -> GatewayProbeResult`
  - `gateway::is_blocked_metadata_or_link_local(url: &str) -> bool`
  - `consolidate::run_headless_consolidation` using random `owner_token` DB lease across LLM calls instead of holding `MemoryWorkspaceLock` for minutes

- [ ] **Step 1: Write failing tests for S1 SSRF/env-exfil, gateway protocols, Zstd truncation/window cap, DSH Windows lock, Windows external paths, and Phase 2 scope confinement**
  Add failing tests:
  - `gateway.rs`: `probe_gateway_authorized_blocks_unsaved_remote_env_exfil_and_metadata_ip`, `probe_gateway_authorized_allows_saved_lan_gateway_with_saved_env`, `openai_chat_falls_back_to_max_completion_tokens_and_parses_content_parts`, `anthropic_falls_back_on_thinking_400`, `openai_responses_replays_reasoning_items_and_extracts_typeless_sse_error`.
  - `zstd_util.rs`: `read_head_text_marks_whole_false_when_single_frame_exceeds_decoded_cap`, `zstd_decoders_enforce_window_log_max`.
  - `dsh.rs` & `claude_code.rs` & `external_sessions/mod.rs` & `transcript.rs`: `claude_unmunges_windows_drive_project_dir`, `resolve_external_repo_checks_ignored_dir_before_git_root`, `transcript_uri_to_path_preserves_windows_drive_root_and_unc`, `transcript_fail_closed_is_scoped_per_app_data_dir`.
  - `consolidate.rs`: `phase2_tools_cannot_read_config_or_other_project_scope`, `clip_utf8_bytes_never_exceeds_max_bytes`, `run_phase2_recovers_poisoned_mutex_and_rolls_back`.
- [ ] **Step 2: Run targeted tests to verify they fail**
  Run: `cargo test -p agy-cortext-cli --lib gateway zstd_util dsh claude_code external_sessions transcript consolidate`
  Expected: Newly added tests FAIL.
- [ ] **Step 3: Implement Gateway, Consolidation, Transcript & External Session fixes**
  - `gateway.rs`:
    - Implement `probe_gateway_authorized` + `is_blocked_metadata_or_link_local` (rejects `169.254.0.0/16`, `fe80::/10`, `metadata.google.internal`, and `user:pass@`; allows env-var auth only on loopback OR when `(normalized_endpoint, api_key_env)` matches persisted config and passes `is_valid_env_var_name`).
    - Pass `--proto =http,https --proto-redir =http,https -g --`, stream stdout capped at `16 MiB`, apply `apply_no_window_flag`, redact secrets of any length, add jitter in `compute_retry_delay`, bound `MODEL_CATALOG_CACHE` to 32 entries, place curl temp files under private `0700` dir with startup stale cleanup (and on Windows pass `-K -` / short-path fallback to handle non-ASCII user profiles).
    - Protocol compatibility: Anthropic `thinking` 400 compat fallback + cap non-streaming `max_tokens` (or stream SSE when > 8192) + include `cache_creation_input_tokens`; OpenAI Chat `max_completion_tokens` 400 fallback + content-part array extraction; OpenAI Responses replay `reasoning` items from `raw_output_items` + parse typeless `{"error":...}` SSE frames.
  - `consolidate.rs`:
    - Enforce non-empty `gateway_model` when entering gateway Phase 1/2 execution.
    - Construct Phase 2 `LocalMemoriesBackend::with_allowed_prefixes` confined to target scope + `extensions/` (+ read-only `global/memory_summary.md`); cap tool calls per turn (`<= 8`) and cumulative tokens per scope; filter `superseded_topics` to keys present in current run's Engram batch; atomic temp+rename write for `memory_summary.md`; fix `clip_utf8_bytes` to subtract `SUFFIX.len()`.
    - Generate random opaque `owner_token` per run (e.g. SHA-256 of `run_id` + PID + nanos); in `run_headless_consolidation`, release `MemoryWorkspaceLock` during LLM network calls (keeping DB lease + heartbeat active, reacquiring OS lock only around short prepare/apply/finalize disk/git/DB sections); replace `.expect("... poisoned")` in `run_phase2` with `unwrap_or_else(|e| e.into_inner())` + RAII rollback guard; guard `apply_phase1` against re-running on already-applied runs and log rollback errors.
  - `zstd_util.rs`, `dsh.rs`, `claude_code.rs`, `external_sessions/mod.rs`, `transcript.rs`, `sessions.rs`:
    - Return `(String, truncated: bool)` from `decode_single_frame_bounded` and set `all_frames_consumed = false` whenever `truncated`; set `window_log_max(23)` on every `zstd::Decoder`; preserve incomplete lines across frames in `read_bounded_zstd_frames_fallback`.
    - In `dsh.rs::is_session_lock_held`, treat Windows OS errors 32 (`ERROR_SHARING_VIOLATION`) and 33 (`ERROR_LOCK_VIOLATION`) on `open()` as `true` (locked).
    - Fix Windows `C--` dir unmunging in `claude_code.rs`, Windows drive-letter `collect_path_hints*` & `parent().is_none()` root checks & `uri_to_path` drive root/UNC handling, `is_non_project_dir` BEFORE `find_git_root` in `resolve_external_repo`, per-dir `index.is_dir_failed(&file.app_data_dir)` in `transcript.rs`, and `parser_version` matching in `sessions.rs::cache_matches`.
- [ ] **Step 4: Run tests & clippy**
  Run: `cargo test -p agy-cortext-cli --lib && cargo clippy -p agy-cortext-cli --lib -- -D warnings`
  Expected: PASS.
- [ ] **Step 5: Commit Task 6**
  `git add crates/agy-cortext-cli/src && git commit -m "fix(pipeline): harden gateway S1/protocols, scope Phase 2, fix locks, Zstd, and Windows importers"`

---

### Task 7: MCP UI Server & UI Backend Hardening (`mcp_ui.rs`, `ui_backend.rs`)

**Files:**
- Modify: `crates/agy-cortext-cli/src/{mcp_ui.rs,ui_backend.rs}`

**Interfaces:**
- Produces:
  - `mcp_ui` with `MAX_FRAME_BYTES = 16 MiB`, multi-header parser, RAII `InFlightGuard` + `catch_unwind`, off-thread heavy UI tools, honest Windows `ui_restart_server` (`ok: false`) & mtime/size staleness check
  - `ui_backend::mutate_handbook("reset_scope")` rejecting `"all"`, defaulting `keep_extensions = true`, returning `ok: engram_errors == 0`
  - `ui_backend::list_memories` using SQL `LIKE ... LIMIT/OFFSET` for 1–2 char queries and honoring `sort_by` on FTS5 queries

- [ ] **Step 1: Write failing tests for MCP framing/panic-safety/Windows restart, D3 `"all"` rejection, short CJK SQL fallback, FTS5 `sort_by`, and `state.db` lock propagation**
  Add failing tests in `mcp_ui.rs` and `ui_backend.rs`:
  - `mcp_ui.rs`: `read_next_frame_rejects_oversized_content_length_and_handles_content_type_first`, `worker_panic_releases_in_flight_guard_without_deadlock`, `ui_restart_server_reports_unsupported_on_non_unix`.
  - `ui_backend.rs`: `reset_scope_rejects_all_wildcard_and_defaults_keep_extensions_true`, `list_memories_short_cjk_query_uses_sql_like_and_respects_sort_by`, `list_memories_fts_respects_sort_by_usage_and_created`, `fetch_gateway_models_uses_authorized_probe`.
- [ ] **Step 2: Run tests to verify they fail**
  Run: `cargo test -p agy-cortext-cli --lib mcp_ui ui_backend`
  Expected: Newly added tests FAIL.
- [ ] **Step 3: Implement `mcp_ui.rs` & `ui_backend.rs` fixes**
  - `mcp_ui.rs`: enforce `MAX_FRAME_BYTES = 16 * 1024 * 1024` on `Content-Length` & header lines; parse arbitrary header order before blank line; wrap worker execution in RAII `InFlightGuard` + `std::panic::catch_unwind` returning JSON-RPC `-32603` on panic; expand off-thread tool predicate to include `ui_apply_update`, `ui_scan_external_sessions`, `ui_get_handbooks`, and `ui_mutate_memory`; on `#[cfg(not(unix))]`, return `{ "ok": false, "restarting": false, "message": "Windows 不支持原地 exec 热重启，请在 Antigravity 中重新连接 MCP 服务" }` and detect binary staleness via `(metadata.len(), metadata.modified())`.
  - `ui_backend.rs`:
    - D3: reject `scope.eq_ignore_ascii_case("all")` in `mutate_handbook("reset_scope")`, default `keep_extensions = true`, set `ok: engram_errors == 0`.
    - Replace `load_all_observations` fallback for 1–2 char queries with parameterized SQLite `WHERE (title LIKE ? OR content LIKE ? OR topic_key LIKE ?) ... ORDER BY ... LIMIT ? OFFSET ?`; apply `params.sort_by` (`usage`/`created`/`updated`/`relevance`) on FTS5 results; read only first `1024` bytes per rollout file in `get_handbooks`; increase `UI_DB_BUSY_TIMEOUT_MS` to `2000` and surface lock errors instead of returning zeroed `StateSnapshot::default()`; guard `mutate_memory` with `MemoryWorkspaceLock` + `ensure_no_active_workspace_lease` and replace `ctx.now` with `ctx.current_time()`; pass `--cwd=<val>` (rejecting leading `-`) and `apply_detached_spawn_flags` in `trigger_consolidate_with_cwd` & `trigger_external_import`; route `fetch_gateway_models` through `gateway::probe_gateway_authorized` using persisted config URL/key env.
- [ ] **Step 4: Run tests & clippy**
  Run: `cargo test -p agy-cortext-cli --lib mcp_ui ui_backend && cargo clippy -p agy-cortext-cli --lib -- -D warnings`
  Expected: PASS.
- [ ] **Step 5: Commit Task 7**
  `git add crates/agy-cortext-cli/src/mcp_ui.rs crates/agy-cortext-cli/src/ui_backend.rs && git commit -m "fix(mcp-ui): harden framing/workers, block reset_scope all, fix short CJK search and sort_by"`

---

### Task 8: Frontend UI Fixes, Security, Styles & Build Cleanliness (`ui/**`)

**Files:**
- Modify: `ui/package.json`, `ui/package-lock.json`, `ui/vite.config.ts`, `ui/index.html`, `ui/src/api.ts`, `ui/src/styles.css`, `ui/src/main.ts`, `ui/src/tabs/{import.ts,overview.ts,config.ts,handbooks.ts}`, `ui/dist/index.html`

**Interfaces:**
- Consumes: `open_cortext_dashboard`, `ui_restart_server` `ok: false` response on Windows, Save-Before-Probe `ui_fetch_gateway_models` semantics from Task 7.
- Produces: Cleanly built, CSP-hardened `ui/dist/index.html` embedded into `agy-cortext`.

- [ ] **Step 1: Remove 4 unused npm dependencies and harden `vite.config.ts` & `ui/index.html`**
  Remove `@modelcontextprotocol/client`, `@modelcontextprotocol/core`, `@modelcontextprotocol/ext-apps`, and `zod` from `ui/package.json`, regenerate `ui/package-lock.json`; in `ui/vite.config.ts`, escape `</script` inside inline JS and remove unsafe global JS chunk indentation-stripping regex; add a restrictive `<meta http-equiv="Content-Security-Policy">` in `ui/index.html`.
- [ ] **Step 2: Harden `ui/src/api.ts` (`event.origin` pinning & `--*` CSS variable guard)**
  Pin `trustedHostOrigin` on first valid `ui/initialize` response when `event.origin` is non-empty and `!== 'null'`; reject messages from mismatched origins thereafter; pass `trustedHostOrigin ?? '*'` as `postMessage` `targetOrigin`; in `applyHostStyleVariables`, require `key.startsWith('--')` and reject values matching `/url\(|expression\(|;/i`; guard `theme === 'light' || theme === 'dark'`.
- [ ] **Step 3: Fix `ui/src/tabs/import.ts` table CSS classes & add missing rules in `ui/src/styles.css`**
  Replace `.table-wrap` -> `.table-scroll`, `.ledger-table` -> `.data-table`, `.ledger-row` -> `.clickable-row`, `.is-selected` -> `.selected-row`, `.col-title` -> `.cell-title-wrap`, `.row-sub` -> `.cell-sub`, `.col-time` -> `.cell-time` in `ui/src/tabs/import.ts`, and add `.row-title-btn` and `.empty-desc` styles in `ui/src/styles.css`.
- [ ] **Step 4: Fix state races, memoization, rebranding & Save-Before-Probe UX in `ui/src/{main.ts,tabs/overview.ts,tabs/config.ts,tabs/handbooks.ts}`**
  - Add request sequence guards to `loadHandbooks`, `openMemoryDrawer`, `openRolloutDrawer`, and `openExternalSessionDrawer`.
  - Clear `selectedIds` when changing `project`, `mem_type`, `query`, or page; include summary tokens/health and top-recalled pins/counts in `overview.ts` `lastCorpusKey`; add capped exponential backoff (max 5 consecutive errors) to `loadOps` polling.
  - Block `"all"` in `confirmClearProjectMemory` and clarify modal text (`consolidated/<scope>/*` only); handle `ui_restart_server` `ok: false` gracefully with an info toast on Windows; clear `gatewayProbe` on `gateway_url` input and auto-save endpoint connection fields (or prompt save) before fetching remote models in `config.ts`.
  - Rebrand visible strings (`Cortext 记忆`, `agy-cortext`, `AGY_CORTEXT_*`) and use cross-platform path hints.
- [ ] **Step 5: Build UI & verify zero TypeScript errors and clean Rust embed**
  Run:
  ```powershell
  npm --prefix f:\work\agy-cortext\ui install --package-lock-only
  npm --prefix f:\work\agy-cortext\ui ci
  npm --prefix f:\work\agy-cortext\ui run build
  cargo test -p agy-cortext-cli --lib mcp_ui
  ```
  Expected: 0 TS errors, clean `ui/dist/index.html`, `mcp_ui` tests PASS.
- [ ] **Step 6: Commit Task 8**
  `git add ui && git commit -m "fix(ui): fix import table CSS, harden postMessage/CSS/CSP, fix races, and prune unused deps"`

---

### Task 9: Windows Installer, Bilingual Docs, 3-OS CI/Release, E2E Suite & GitHub `v0.1.0` Publish

**Files:**
- Create: `scripts/install.ps1`
- Modify: `.github/workflows/ci.yml`, `.github/workflows/release.yml`, `README.md`, `README.zh-CN.md`, `CHANGELOG.md`, `crates/agy-cortext-cli/tests/cli_e2e.rs`

**Interfaces:**
- Consumes: Complete `agy-cortext` workspace & embedded UI from Tasks 1–8.
- Produces: Verified 3-OS CI & `v0.1.0` GitHub Release at `https://github.com/Onyu1551/agy-cortext`.

- [ ] **Step 1: Add `scripts/install.ps1` (Release + `-FromSource` + `-SkipEngram`)**
  Implement PowerShell installer supporting default GitHub Release download + SHA-256 verification (`SHA256SUMS.txt` / `checksums.txt`) for both `Onyu1551/agy-cortext` and `Gentleman-Programming/engram` into `%LOCALAPPDATA%\agy-cortext\bin`, idempotent User `PATH` registration, `agy plugin validate --strict`, and `agy plugin install`, plus `-FromSource` (install local `target\release\agy-cortext.exe` + repo plugin dir) and `-SkipEngram`.
- [ ] **Step 2: Update `.github/workflows/ci.yml` and `.github/workflows/release.yml`**
  - `ci.yml`: matrix `[ubuntu-22.04, macos-26, windows-latest]`, build UI, verify `git diff --exit-code ui/dist/index.html`, run `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, and `cargo build --release -p agy-cortext-cli`.
  - `release.yml`: update binary/archive names to `agy-cortext-{linux-x86_64.tar.gz,darwin-arm64.tar.gz,windows-x86_64.zip}`, include `NOTICE`, `CHANGELOG.md`, `scripts/install.ps1` (in Windows ZIP), `skills/cortext-consolidate/SKILL.md`, `agents/agy-cortext-*.md`.
- [ ] **Step 3: Update `README.md`, `README.zh-CN.md`, and `CHANGELOG.md`**
  Document Windows (`scripts/install.ps1` + PowerShell quick install), macOS, and Linux installation, `agy-cortext` commands & `AGY_CORTEXT_*` env vars, shared `~/.engram` compatibility notice, Apache-2.0 provenance (`sunstrikes/agy-memory` & `openai/codex`), and `v0.1.0` security/cross-platform/performance improvements.
- [ ] **Step 4: Update & expand `crates/agy-cortext-cli/tests/cli_e2e.rs`**
  Add end-to-end tests pinning Review Focus items (Windows paths, S1 SSRF/env-exfil block, S2 `SNAKE_CASE` redaction, D1 `phase2_workspace_diff.md` preservation, D2 `forgotten` tombstone survival across `reset`, D3 `reset_scope("all")` rejection).
- [ ] **Step 5: Run full local verification gate on Windows**
  Run:
  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  npm --prefix f:\work\agy-cortext\ui run build
  cargo clippy --workspace --all-targets -- -D warnings
  cargo test --workspace
  cargo build --release -p agy-cortext-cli
  agy plugin validate --strict f:\work\agy-cortext
  ```
  Expected: All 5 commands exit 0 with 0 warnings and 100% tests passing.
- [ ] **Step 6: Commit, create Public GitHub repo `Onyu1551/agy-cortext`, push `main`, verify 3-OS CI, and release `v0.1.0`**
  - Commit final changes on `main`.
  - Create Public repo via `gh repo create Onyu1551/agy-cortext --public --description "Security-hardened, cross-platform dual-layer persistent memory plugin for Antigravity (derived from agy-memory & openai/codex)"` and push `main`.
  - Wait for GitHub Actions CI run across `ubuntu-22.04`, `macos-26`, and `windows-latest` to pass 100% (fixing any Linux/macOS-specific failure before tagging).
  - Tag `v0.1.0` and push tag; verify Release workflow publishes `agy-cortext-linux-x86_64.tar.gz`, `agy-cortext-darwin-arm64.tar.gz`, `agy-cortext-windows-x86_64.zip`, and `SHA256SUMS.txt`.
