# Milestone 1: Public Reproducible Benchmarks, Live Multi-Model E2E & README Redesign Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Deliver a fully reproducible 4-way deterministic 1,000-record benchmark (`crates/memory-bench`), an isolated zero-pollution live multi-model E2E suite (running `Gemini Neon (High)` and `Claude Opus 5.5 (High)` with pluggable HTTP templates for `GPT-6.3`/`Astra`), auto-generated SVG charts + video data pack, and a human-first "好看、好用、面向多 Agent 用户" bilingual README + `docs/BENCHMARKS*.md`.

**Architecture:** Extend `crates/memory-bench` to benchmark `no-memory`, `codex-v2`, `agy-memory-v0.2`, `engram-trigram-raw`, and `agy-cortext` on a single deterministic 1,000-record multi-project timeline plus an in-process Layer 6 hot-path benchmark; pair it with a pure-stdlib Python live-E2E harness using Antigravity's stripped `bench-clean` agent (`excludeDefaultComponents: true`, `inheritCustomizations: false`, `inheritMcp: false`, `tools: []`) with per-question conversation cleanup; finally render all charts and bilingual docs strictly from the generated JSON artifacts.

**Tech Stack:** Rust (`crates/memory-bench`, `crates/agy-cortext-cli` visibility exports, `rusqlite`, `tempfile`, `serde_json`), Python 3 standard library (`urllib.request`, `subprocess`, `sqlite3`, `unittest`, SVG XML generation), `engram` CLI (`3.10.0+`), `agy` CLI (`agy -p`, `agy conversations clean --yes`).

**Spec:** [`docs/superpowers/specs/2027-01-02-milestone1-benchmark-and-readme-design.md`](../specs/2027-01-02-milestone1-benchmark-and-readme-design.md)

## Global Constraints

- **Windows 11 + PowerShell 5.1 toolchain contract:** Prepend `$env:USERPROFILE\.cargo\bin` and WinLibs MinGW64 `mingw64\bin` to `PATH` before any `cargo` command; never use `&&` or `||` in PowerShell 5.1 (use `;` and check `$LASTEXITCODE`); use `npm.cmd` locally and full `gh.cmd` path if needed; never combine `git` and `gh.cmd` in one command.
- **Zero runtime behavior change in `agy-cortext-cli`:** Only minimal visibility widening (`pub(crate)` / `pub(super)` → `pub`) is allowed for Layer 6 in-process benchmarking; `ui/src/` and `ui/dist/index.html` remain untouched with `npm audit` at 0 vulnerabilities.
- **Zero external Python dependencies:** Both `benchmarks/live-e2e/run_e2e_bench.py` and `scripts/render_bench_charts.py` must use Python 3 standard library only.
- **Strict isolation & zero data pollution:** Every benchmark must run in isolated `TempDir` (`Ctx::for_home`, `AGY_CORTEXT_HOME`, `ENGRAM_DATA_DIR`, `AGY_CORTEXT_AUTO_CONSOLIDATE=0`, `AGY_CORTEXT_AUTO_UPDATE=0`) and never read/write `~/.agy-cortext/` or `~/.engram/engram.db`; every `agy_cli` probe/eval conversation must be deleted via `agy conversations clean --yes <id>`.
- **Zero fabrication & zero secret leaks:** Never attribute `0%` CJK recall to `agy-memory-v0.2` (model its true `load_all_observations` full-table RAM scan vs `agy-cortext`'s SQLite `LIKE`, and keep `engram-trigram-raw` as a separate ablation row); never plot skipped/unrun models; store only env-var names in config files and never commit raw keys, `.cache/`, or `models.local.json`.
- **Mandatory Rust & plugin verification gates:** `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `cargo build --release -p agy-cortext-cli`, and `npm.cmd --prefix ui test` / `audit` must all pass.

## Review Focus

1. **Bidirectional `query_engram_project` routing (`dataset.rs`):** Current `query_engram_project` maps every non-`global` query to `default_project` (`feed-model`), which would silently break symmetric `cross_project_isolation` queries targeting `edge-infer`; must explicitly resolve `BENCH_REPO_B -> BENCH_ENGRAM_PROJECT_B` (pinned by test in Task 2).
2. **1,000-record timeline pool balance & `< 10,000` B summary budget (`dataset.rs`, `session_start.rs`):** Adding ~880 background records over 1–365 days must not crowd out pinned/cited golden records in `agy-cortext`'s 64-slot pool or breach `< 10,000` UTF-8 bytes in `memory_summary.md` (pinned by tests in Task 2 & Task 3).
3. **`agy -p` cleanup on partial/failed invocations (`run_e2e_bench.py`):** If an `agy -p` call times out, emits non-JSON preamble, or fails mid-run after returning a `conversation_id`, cleanup via `agy conversations clean --yes <id>` must still run in a `finally` block without crashing the batch (pinned by test in Task 4).
4. **Windows UTF-8 subprocess handling & `engram.exe` path discovery (`run_e2e_bench.py`):** Chinese prompts/queries on Windows default codepage (GBK/CP936) can corrupt JSON or fail to locate `%LOCALAPPDATA%\agy-cortext\bin\engram.exe` unless UTF-8 encoding and Windows binary fallback paths are enforced (pinned by test in Task 4).
5. **SVG XML escaping & skipped-model exclusion (`render_bench_charts.py`):** Labels containing `&`, `<`, `>` or runs where some/all models are `skipped` must never produce malformed XML or fabricated `0%` bars (pinned by test in Task 5).

---

## File Structure

- **Modify `crates/agy-cortext-cli/src/hooks.rs`**: Widen `is_post_tool_use_candidate` and `run_post_tool_use_with_ctx` from `pub(crate)` to `pub`.
- **Modify `crates/agy-cortext-cli/src/ui_backend/mod.rs`**: Widen `read_file_head_utf8` from `pub(super)` to `pub`.
- **Create `crates/memory-bench/src/hook_hotpath.rs`**: Layer 6 in-process microbenchmarks (`PostToolUse` lean/zero-config vs full DOM + `config.json` read; 1 KiB rollout head read vs full file read; 1–2 char CJK UI search SQLite parameterized `LIKE` vs `agy-memory-v0.2` full-table RAM scan at 1k/10k rows).
- **Modify `crates/memory-bench/src/dataset.rs`**: Deterministic 1,000-record bilingual multi-project timeline (1–365 days), 46-query suite splitting `cross_project_isolation` (8 symmetric A↔B), `short_cjk` (6), and `negative_abstention` (4), plus accurate `query_engram_project`.
- **Modify `crates/memory-bench/src/metrics.rs`**: Add `cross_project_leakage`, `short_cjk_hit_at_5`, `cold_archived_hit_at_5`, `HotPathRow`, `MultiSessionTokens`, and `v3` `BenchmarkReport` fields.
- **Modify `crates/memory-bench/src/engram_harness.rs`**: Add `search_trigram_raw` (pure FTS5 trigram without `<3`-char `LIKE` fallback) and `search_ui_full_table_scan` (`agy-memory-v0.2` `load_all_observations` equivalent).
- **Modify `crates/memory-bench/src/eviction.rs`**: Add `no-memory` and `agy-memory-v0.2` eviction baseline entries alongside `codex-v2` and `agy-cortext`.
- **Modify `crates/memory-bench/src/recall.rs`**: Run `no-memory`, `codex-v2`, `engram-trigram-raw`, `agy-memory-v0.2`, and `agy-cortext` symmetrically on the 1,000-record corpus plus 10,000-row scaling.
- **Modify `crates/memory-bench/src/token_ledger.rs`**: Add `no_memory_reread_tokens` parameter (default `4500`) and compute dual-line (`main_chat_tokens` + `all_in_tokens` with `min_sessions = 5` consolidation) 1/10/30/100-session cumulative totals and break-even sessions.
- **Modify `crates/memory-bench/src/report.rs` & `crates/memory-bench/src/main.rs`**: Wire Layer 6 and `--no-memory-reread-tokens`, render top "30-Second Plain-Language Summary Table" and Layer 6 table in Markdown + JSON/JSONL.
- **Create `benchmarks/live-e2e/corpus.json`**, **`benchmarks/live-e2e/questions.json`**, **`benchmarks/live-e2e/models.example.json`**: Public bilingual dual-project (`cloud-orders` / `edge-vision`) corpus, 24 graded questions with symmetric `query_keywords` + `scope`, and model config templates (`gemini-4-neon-high`, `claude-opus-5-5-high`, `gpt-6.3`, `astra`).
- **Create `benchmarks/live-e2e/run_e2e_bench.py`** & **`benchmarks/live-e2e/test_e2e_bench.py`**: Isolated multi-model runner (`agy_cli` with `bench-clean` + auto-cleanup, `openai_compat`, `anthropic`), deterministic grader, `--dry-run`, `.cache/` resume, `video-data.json` bundler, and `unittest` suite.
- **Create `scripts/render_bench_charts.py`** & **`scripts/test_render_bench_charts.py`**: Pure-stdlib SVG chart generator producing `assets/benchmarks/{token-savings,recall-and-isolation,multi-model-e2e}.svg` directly from verified JSON reports.
- **Create `docs/BENCHMARKS.md`** & **`docs/BENCHMARKS.zh-CN.md`**: Complete bilingual benchmark report, methodology, assumptions, and 1-command reproduction guide.
- **Modify `README.md`**, **`README.zh-CN.md`**, & **`.gitignore`**: "好看、好用、面向多 Agent 用户"首屏重构、4 大问题实测表 + 3 张 SVG 图表、生态兼容 FAQ（含 `agy-dart` 零冲突说明）、4 里程碑路线图、折叠历史技术变更；忽略 `.cache/` 与 `models.local.json`.
- **Generated verified artifacts (committed):** `benchmarks/results/builtin.json`, `benchmarks/results/live-e2e-report.json`, `benchmarks/results/live-e2e-summary.md`, `benchmarks/results/video-data.json`, `assets/benchmarks/*.svg`.

---

### Task 1: Visibility Exports & Layer 6 Hot-Path Microbenchmarks (`hook_hotpath.rs`)

**Files:**
- Modify: `crates/agy-cortext-cli/src/hooks.rs`
- Modify: `crates/agy-cortext-cli/src/ui_backend/mod.rs`
- Modify: `crates/memory-bench/src/metrics.rs`
- Create: `crates/memory-bench/src/hook_hotpath.rs`
- Modify: `crates/memory-bench/src/main.rs` (declare `mod hook_hotpath;` only in this task)

**Interfaces:**
- Consumes: `agy_cortext_cli::hooks::{is_post_tool_use_candidate, run_post_tool_use_with_ctx}`, `agy_cortext_cli::ui_backend::read_file_head_utf8`, `crates/memory-bench/src/engram_harness::IsolatedEngramDb`, `crates/memory-bench/src/metrics::LatencySummary`.
- Produces:
  - `pub struct HotPathRow { pub benchmark: String, pub variant: String, pub detail: String, pub rows_scanned: usize, pub latency: LatencySummary, pub speedup_vs_baseline: Option<f64> }` in `crates/memory-bench/src/metrics.rs`
  - `pub fn run_hook_hotpath_suite(engram_bin: &Path, scales: &[usize], warmup: usize, iters: usize) -> Result<Vec<HotPathRow>>` in `crates/memory-bench/src/hook_hotpath.rs`

- [ ] **Step 1: Widen visibility (zero behavior change) in `agy-cortext-cli`**

In `crates/agy-cortext-cli/src/hooks.rs`:
- Change `pub(crate) fn is_post_tool_use_candidate(input: &Value) -> bool` → `pub fn is_post_tool_use_candidate(input: &Value) -> bool`
- Change `pub(crate) fn run_post_tool_use_with_ctx<F>(raw: &str, make_ctx: F) -> String` → `pub fn run_post_tool_use_with_ctx<F>(raw: &str, make_ctx: F) -> String`

In `crates/agy-cortext-cli/src/ui_backend/mod.rs`:
- Change `pub(super) fn read_file_head_utf8(path: &Path, max_bytes: usize) -> String` → `pub fn read_file_head_utf8(path: &Path, max_bytes: usize) -> String`

- [ ] **Step 2: Add `HotPathRow` to `crates/memory-bench/src/metrics.rs` and write failing unit tests in `crates/memory-bench/src/hook_hotpath.rs`**

Add `HotPathRow` (deriving `Debug, Clone, Default, Serialize, Deserialize`) and `#[serde(default)] pub hot_path: Vec<HotPathRow>` to `BenchmarkReport` in `crates/memory-bench/src/metrics.rs`.

Create `crates/memory-bench/src/hook_hotpath.rs` with stub `run_hook_hotpath_suite` (`unimplemented!()`) and unit tests:
```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::engram_harness::resolve_engram_bin;

    #[test]
    fn post_tool_use_hotpath_skips_config_io_and_beats_full_dom_baseline() {
        let rows = bench_post_tool_use_hotpath(2, 10).unwrap();
        let v02 = rows.iter().find(|r| r.variant == "agy-memory-v0.2").unwrap();
        let cur = rows.iter().find(|r| r.variant == "agy-cortext").unwrap();
        assert!(v02.latency.p50_ms > 0.0);
        assert!(cur.latency.p50_ms > 0.0);
        assert!(cur.speedup_vs_baseline.unwrap() > 1.0);
    }

    #[test]
    fn rollout_head_scan_reads_fewer_bytes_than_full_read() {
        let rows = bench_rollout_head_scan(2, 8).unwrap();
        let cur = rows.iter().find(|r| r.variant == "agy-cortext").unwrap();
        assert_eq!(rows.len(), 2);
        assert!(cur.speedup_vs_baseline.is_some());
    }

    #[test]
    fn short_cjk_ui_search_compares_full_table_ram_scan_vs_sqlite_like() {
        let bin = resolve_engram_bin();
        let rows = bench_short_cjk_ui_search(&bin, &[200], 1, 5).unwrap();
        let v02 = rows.iter().find(|r| r.variant == "agy-memory-v0.2").unwrap();
        let cur = rows.iter().find(|r| r.variant == "agy-cortext").unwrap();
        assert!(v02.rows_scanned >= 200);
        assert!(cur.rows_scanned <= 25);
    }
}
```

- [ ] **Step 3: Run tests to verify they fail**

Run (with Rust + MinGW `PATH` prepended):
`cargo test -p memory-bench hook_hotpath`
Expected: FAIL (`not yet implemented`).

- [ ] **Step 4: Implement `crates/memory-bench/src/hook_hotpath.rs`**

Implement three focused helpers called by `run_hook_hotpath_suite`:
1. `bench_post_tool_use_hotpath(warmup, iters)`: Constructs a realistic non-tracked `PostToolUse` JSON payload (`toolCall.name = "write_to_file"` with a 256 KiB `toolResponse` string) and a temp `config.json`.
   - `agy-memory-v0.2`: Full `serde_json::from_str::<Value>` + reading/parsing `config.json` from disk (`Ctx::for_home` + `fs::read_to_string(config_path)` + `serde_json::from_str::<Value>`).
   - `agy-cortext`: Real `agy_cortext_cli::hooks::run_post_tool_use_with_ctx(&payload, || panic!("must not construct Ctx"))` (asserting return `"{}"`).
2. `bench_rollout_head_scan(warmup, iters)`: Writes 64 realistic ~6 KiB rollout Markdown files in a `TempDir`.
   - `agy-memory-v0.2`: `fs::read_to_string` across all 64 files.
   - `agy-cortext`: Real `agy_cortext_cli::ui_backend::read_file_head_utf8(&p, 1024)` across all 64 files.
3. `bench_short_cjk_ui_search(engram_bin, scales, warmup, iters)`: For each scale (e.g. `1000`, `10000`), seeds an isolated `IsolatedEngramDb` containing bilingual records including `"幽灵"`, `"重试"`, `"脱敏"`, `"租约"`.
   - `agy-memory-v0.2`: Faithfully replicates `sunstrikes/agy-memory@5e9dc64` `load_all_observations` (SQL `SELECT id, title, content, ... FROM observations WHERE deleted_at IS NULL` loading every row into `Vec`, then filtering `.to_lowercase().contains(q)` in Rust; records `rows_scanned = total_rows`).
   - `agy-cortext`: Parameterized SQLite `LIKE ... ESCAPE '\' ... LIMIT 25 OFFSET 0` (matching production `ui_backend/overview.rs` short-CJK path; records `rows_scanned = returned_rows`).
Compute `speedup_vs_baseline = Some(v02.latency.p50_ms / cur.latency.p50_ms.max(1e-6))` on each `agy-cortext` row.

- [ ] **Step 5: Run tests and clippy to verify Task 1 passes**

Run:
`cargo test -p memory-bench hook_hotpath; if ($LASTEXITCODE -ne 0) { throw "test failed" }`
`cargo clippy --workspace --all-targets -- -D warnings; if ($LASTEXITCODE -ne 0) { throw "clippy failed" }`
Expected: PASS (0 warnings, all 3 new tests + existing suite green).

- [ ] **Step 6: Commit Task 1**

```powershell
git add crates/agy-cortext-cli/src/hooks.rs crates/agy-cortext-cli/src/ui_backend/mod.rs crates/memory-bench/src/metrics.rs crates/memory-bench/src/hook_hotpath.rs crates/memory-bench/src/main.rs
git commit -m "feat(bench): add Layer 6 hot-path benchmarks for PostToolUse, head-scan, and short-CJK UI search"
```

---

### Task 2: True 1,000-Record Multi-Project Timeline, Symmetric Isolation & Short-CJK Queries (`dataset.rs`, `metrics.rs`)

**Files:**
- Modify: `crates/memory-bench/src/dataset.rs`
- Modify: `crates/memory-bench/src/metrics.rs`
- Modify: `crates/memory-bench/src/main.rs` (update `default_dataset_is_consistent...` assertion to 1,000 records / 46 queries)

**Interfaces:**
- Produces:
  - `build_default_dataset() -> BenchDataset` yielding **exactly 1,000** deterministic `BenchRecord` items (age 1–365d) and **46** `BenchQuery` items across 8 categories (`global_pref`, `decision`, `updated_conflict`, `implicit_invalidation`, `cold_archived`, `short_cjk`, `cross_project_isolation`, `negative_abstention`).
  - `pub fn query_engram_project<'a>(q: &BenchQuery, default_project: &'a str) -> &'a str` accurately resolving `GLOBAL_SCOPE -> "global"`, `BENCH_REPO_B -> BENCH_ENGRAM_PROJECT_B`, and `BENCH_REPO_A -> default_project`.
  - Extended `RecallMetrics` with `pub cross_project_leakage: Option<f64>`, `pub short_cjk_hit_at_5: Option<f64>`, `pub cold_archived_hit_at_5: Option<f64>` computed inside `aggregate_recall`.

- [ ] **Step 1: Write failing unit tests in `crates/memory-bench/src/dataset.rs` & `metrics.rs`**

Add tests pinning Review Focus #1 (bidirectional project routing) and Review Focus #2 (1,000-record count + golden survival + 46 queries):
```rust
#[test]
fn default_dataset_has_1000_records_46_queries_and_bidirectional_isolation() {
    let ds = build_default_dataset();
    assert_eq!(ds.records.len(), 1000);
    assert_eq!(ds.queries.len(), 46);
    let iso: Vec<&BenchQuery> = ds.queries.iter().filter(|q| q.category == "cross_project_isolation").collect();
    assert_eq!(iso.len(), 8);
    assert!(iso.iter().any(|q| q.target_repo == BENCH_REPO_A));
    assert!(iso.iter().any(|q| q.target_repo == BENCH_REPO_B));
    assert_eq!(ds.queries.iter().filter(|q| q.category == "short_cjk").count(), 6);
    assert_eq!(ds.queries.iter().filter(|q| q.category == "negative_abstention").count(), 4);
    for q in &iso {
        let proj = query_engram_project(q, BENCH_ENGRAM_PROJECT_A);
        if q.target_repo == BENCH_REPO_B {
            assert_eq!(proj, BENCH_ENGRAM_PROJECT_B);
        } else {
            assert_eq!(proj, BENCH_ENGRAM_PROJECT_A);
        }
    }
}
```
Add test in `metrics.rs`:
```rust
#[test]
fn aggregate_recall_computes_cross_project_leakage_short_cjk_and_cold_metrics() {
    let evals = vec![
        QueryEval { category: "cross_project_isolation".into(), language: "en".into(), is_negative: true, returned_any: true, ..Default::default() },
        QueryEval { category: "cross_project_isolation".into(), language: "zh".into(), is_negative: true, returned_any: false, ..Default::default() },
        QueryEval { category: "short_cjk".into(), language: "zh".into(), rank: Some(1), returned_any: true, ..Default::default() },
        QueryEval { category: "cold_archived".into(), language: "en".into(), rank: Some(2), returned_any: true, ..Default::default() },
    ];
    let m = aggregate_recall("v", "b", 1000, &evals);
    assert!((m.cross_project_leakage.unwrap() - 0.5).abs() < 1e-9);
    assert!((m.short_cjk_hit_at_5.unwrap() - 1.0).abs() < 1e-9);
    assert!((m.cold_archived_hit_at_5.unwrap() - 1.0).abs() < 1e-9);
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p memory-bench`
Expected: FAIL (compile error on missing `RecallMetrics` fields and assertion failures on record/query counts).

- [ ] **Step 3: Implement 1,000-record timeline, 46 queries, bidirectional `query_engram_project`, and extended `RecallMetrics`**

1. In `crates/memory-bench/src/dataset.rs`:
   - Fix `query_engram_project(q, default_project)` to return `GLOBAL_SCOPE` for `GLOBAL_SCOPE`, `BENCH_ENGRAM_PROJECT_B` for `BENCH_REPO_B`, and `default_project` otherwise.
   - Add 2 Chinese Repo B durable decisions (e.g., `"边缘量化校准文件"`, `"端侧流控阈值"`) and 1 Chinese Repo A durable decision mentioning `"租约"` so `short_cjk` and bilingual `cross_project_isolation` have crisp, unambiguous ground truth.
   - Deterministically fill remaining records up to **exactly `1,000` records** using realistic multi-project background sessions spanning `age_days = 1..=365` across `feed-model` (~40%), `edge-infer` (~30%), `other-service` (~15%), and `docs-site` (~15%), with `usage_count = 0..=1`, `pinned = false`, `cited_in_handbook = false`, `needed_in_future = false`, `tag = "timeline_noise"` so golden `needed_in_future` records stay clearly distinguished and `agy-cortext`'s 64-slot project pool retains all pinned/cited/recent decisions while `codex-v2`'s flat 64-slot pool realistically overflows across 1,000 multi-project sessions.
   - Split queries into exactly **46**:
     - `global_pref` (4), `decision` (6), `updated_conflict` (6), `implicit_invalidation` (6), `cold_archived` (6), `short_cjk` (6: `"幽灵"`, `"重试"`, `"脱敏"`, `"租约"`, `"简体"`, `"窗口"` — every token 2 chars!), `cross_project_isolation` (8: 4 on `BENCH_REPO_A` querying `edge-infer`-only terms EN+ZH; 4 on `BENCH_REPO_B` querying `feed-model`-only terms EN+ZH; all `is_negative = true`), `negative_abstention` (4: out-of-corpus concepts).
2. In `crates/memory-bench/src/metrics.rs`:
   - Add `cross_project_leakage`, `short_cjk_hit_at_5`, `cold_archived_hit_at_5` (`Option<f64>`) to `RecallMetrics`, derived from `by_category` (`cross_project_leakage = 1.0 - abstention_acc` of `cross_project_isolation`).
3. Update `crates/memory-bench/src/main.rs` test `default_dataset_is_consistent_and_implicit_invalidation_uses_distinct_topics` to assert `ds.records.len() == 1000` and `ds.queries.len() == 46`.

- [ ] **Step 4: Run tests to verify Task 2 passes (including SessionStart `< 10,000` B budget check)**

Run: `cargo test -p memory-bench`
Expected: PASS (all unit tests pass; confirm `session_start_loads_both_global_and_project_summaries_and_unwraps_inject_steps` passes cleanly on the 1,000-record dataset).

- [ ] **Step 5: Commit Task 2**

```powershell
git add crates/memory-bench/src/dataset.rs crates/memory-bench/src/metrics.rs crates/memory-bench/src/main.rs
git commit -m "feat(bench): upgrade default corpus to 1,000-record multi-project timeline with isolation and short-CJK queries"
```

---

### Task 3: 4-Way Recall/Isolation, Dual-Line Multi-Session Token Ledger, Report & Real `builtin.json` Run

**Files:**
- Modify: `crates/memory-bench/src/engram_harness.rs`
- Modify: `crates/memory-bench/src/eviction.rs`
- Modify: `crates/memory-bench/src/recall.rs`
- Modify: `crates/memory-bench/src/token_ledger.rs`
- Modify: `crates/memory-bench/src/report.rs`
- Modify: `crates/memory-bench/src/main.rs`
- Create (generated): `benchmarks/results/builtin.json`

**Interfaces:**
- Consumes: Task 1 `run_hook_hotpath_suite`, Task 2 1,000-record `BenchDataset` & extended `RecallMetrics`.
- Produces:
  - `IsolatedEngramDb::search_trigram_raw(&self, query: &str, engram_project: &str, limit: usize) -> Result<SearchOutcome>` (pure FTS5 trigram without `<3`-char `LIKE` fallback)
  - `IsolatedEngramDb::search_ui_full_table_scan(&self, query: &str, engram_project: &str, limit: usize) -> Result<SearchOutcome>` (`agy-memory-v0.2` full-table RAM scan)
  - `MultiSessionRow { pub sessions: usize, pub no_memory_tokens: usize, pub codex_v2_main_tokens: usize, pub codex_v2_all_in_tokens: usize, pub cortext_main_tokens: usize, pub cortext_gateway_all_in_tokens: usize, pub cortext_native_all_in_tokens: usize }` in `metrics.rs`
  - CLI flag `--no-memory-reread-tokens <usize>` (default `4500`) in `main.rs`
  - Verified output file `benchmarks/results/builtin.json` (`benchmark_version: "v3"`)

- [ ] **Step 1: Write failing unit tests for multi-session token ledger, `no-memory` baseline, and `search_trigram_raw` ablation**

Add tests in `crates/memory-bench/src/token_ledger.rs` (testing `1/10/30/100` cumulative rows, verifying `cortext_main_tokens < no_memory_tokens`, and verifying `all_in_tokens` includes `floor(N / 5)` consolidation batches) and in `crates/memory-bench/src/report.rs` (testing that `render_markdown` outputs `"## 0. 30-Second Plain-Language Summary"`, `"Cross-Project Leakage"`, `"Short CJK"`, and `"## 6. Hot-Path Latency"`).

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p memory-bench`
Expected: FAIL (missing `MultiSessionRow`, `search_trigram_raw`, and summary sections).

- [ ] **Step 3: Implement 4-way baselines, dual-line token ledger, and plain-language summary report**

1. `engram_harness.rs`:
   - Add `search_trigram_raw`: runs `self.reader.search_fts_with_options(...)` and returns empty `ids` when `None` (exposing raw trigram `<3`-char CJK miss honestly).
   - Add `search_ui_full_table_scan`: loads all non-deleted observations in Rust and filters by `engram_project` + case-insensitive substring tokens (matching `agy-memory@5e9dc64` `load_all_observations`).
2. `eviction.rs`:
   - Prepend an explicit `no-memory` `EvictionMetrics` row (0 selected, `0.0%` hot/total recall, `0.0%` stale contamination) so eviction table covers all 4 baselines honestly.
3. `recall.rs`:
   - Prepend `no-memory` row (0 hits on positive queries, `100%` abstention / `0%` leakage on negative/isolation queries).
   - Keep `codex-v2` (`hot-markdown-scan` over surviving 30d/64 flat records — naturally exposes cross-project leakage & cold-memory loss on the 1,000-record timeline!).
   - Add `engram-trigram-raw` ablation row (`search_trigram_raw`).
   - Add `agy-memory-v0.2` row (`search_ui_full_table_scan`, showing tied recall with higher latency vs `agy-cortext`).
   - Keep `agy-cortext` (`engram-fts5-direct`, `engram-mcp-warm`, `engram-cli-cold`).
4. `token_ledger.rs` & `metrics.rs`:
   - Add `pub multi_session_ledger: Vec<MultiSessionRow>` and `pub no_memory_reread_tokens: usize` to `BenchmarkReport`.
   - Compute cumulative tokens for `N in [1, 10, 30, 100]` with explicit `consolidation_cycles = N / 5` (every `min_sessions = 5` sessions) and `1` on-demand recall query (`recall_reply_tokens_p50`) per session, plus `break_even_sessions_vs_no_memory` for both `agy-cortext-gateway-patch` and `agy-cortext` (Native).
5. `main.rs` & `report.rs`:
   - Add `--no-memory-reread-tokens` (default `4500`) CLI flag, run `hook_hotpath::run_hook_hotpath_suite(&engram_bin, &scales, 3, 25)` when `!args.skip_eviction`, bump `benchmark_version` to `"v3"`, and render Section 0 ("30-Second Plain-Language Summary" directly answering GPT's 4 questions) + Section 5b (Multi-Session Cumulative Ledger) + Section 6 (Hot-Path Latency).

- [ ] **Step 4: Run unit tests, clippy, release build, and execute real isolated `memory-bench` to produce `benchmarks/results/builtin.json`**

Run:
```powershell
$env:PATH = "$env:USERPROFILE\.cargo\bin;C:\Users\Administrator\AppData\Local\Microsoft\WinGet\Packages\BrechtSanders.WinLibs.POSIX.MSVCRT_Microsoft.Winget.Source_8wekyb3d8bbwe\mingw64\bin;$env:PATH"
cargo clippy --workspace --all-targets -- -D warnings; if ($LASTEXITCODE -ne 0) { throw "clippy failed" }
cargo test --workspace; if ($LASTEXITCODE -ne 0) { throw "test failed" }
cargo build --release -p memory-bench; if ($LASTEXITCODE -ne 0) { throw "build failed" }
.\target\release\memory-bench.exe --dataset-name builtin --scales 1000,10000 --queries-per-scale 120 --include-engram-cli --out-json benchmarks\results\builtin.json
if ($LASTEXITCODE -ne 0) { throw "memory-bench failed" }
```
Expected: PASS; verify `benchmarks/results/builtin.json` exists, shows `cross_project_leakage == 0.0` for `agy-cortext`, non-zero leakage for `codex-v2`, `100%` short-CJK recall for `agy-cortext` vs `<100%` for `engram-trigram-raw`, and real speedups in `hot_path`.

- [ ] **Step 5: Commit Task 3**

```powershell
git add crates/memory-bench/ benchmarks/results/builtin.json
git commit -m "feat(bench): add 4-way 1000-record recall, cross-project leakage, dual-line token ledger, and builtin v3 results"
```

---

### Task 4: Isolated Multi-Model Live E2E Benchmark Suite (`benchmarks/live-e2e/`) & Real Runs (`Gemini Neon (High)` + `Claude Opus 5.5 (High)`)

**Files:**
- Create: `benchmarks/live-e2e/corpus.json`
- Create: `benchmarks/live-e2e/questions.json`
- Create: `benchmarks/live-e2e/models.example.json`
- Create: `benchmarks/live-e2e/run_e2e_bench.py`
- Create: `benchmarks/live-e2e/test_e2e_bench.py`
- Modify: `.gitignore` (add `benchmarks/live-e2e/.cache/` and `benchmarks/live-e2e/models.local.json`)
- Create (generated): `benchmarks/results/live-e2e-report.json`, `benchmarks/results/live-e2e-summary.md`, `benchmarks/results/video-data.json`

**Interfaces:**
- Consumes: `benchmarks/results/builtin.json` (for merging into `video-data.json`), `engram` binary, `agy` binary.
- Produces:
  - `benchmarks/live-e2e/run_e2e_bench.py` CLI supporting `--models`, `--config`, `--dry-run`, `--include-manual-rebrief`, `--builtin-json`, `--out-dir`, `--cache-dir`.
  - `benchmarks/results/live-e2e-report.json` schema containing `models[]` with `id`, `display_name`, `channel`, `status` (`"completed" | "skipped"`), `harness_base_tokens`, `conditions.{no_memory, codex_v2, agy_cortext}` (`accuracy`, `stale_trap_rate`, `cross_project_leakage`, `avg_raw_input_tokens`, `avg_delta_context_tokens`, `avg_output_tokens`, `avg_latency_ms`, `by_category`, `samples[]`) plus `manual_rebrief_reference_tokens`.
  - `benchmarks/results/video-data.json` merging Part 1 (`builtin.json`) + Part 2 (`live-e2e-report.json`) + 4 curated side-by-side Q&A highlights.

- [ ] **Step 1: Author public `corpus.json`, `questions.json` (24 bilingual questions), and `models.example.json`**

1. `corpus.json`: 120 realistic structured records across `global` (10), `cloud-orders` (Project A, ~75 including decisions, 4 explicit v1→v2→v3 chains, 4 implicit invalidation pairs with distinct `topic_key`s, 6 >30d cold bugfixes, Chinese short-keyword items, noise), and `edge-vision` (Project B, ~35 including 4 distinct EN/ZH decisions for isolation testing) + deterministic template parameters to expand to 1,000 rows in the temp Engram DB.
2. `questions.json`: 24 bilingual questions (6 categories × 4: `global_pref`, `decision`, `updated_conflict`, `implicit_invalidation`, `cold_archived`, `cross_project_isolation`), each with `id`, `category`, `language`, `target_repo`, `query_keywords`, `query_scope`, `question`, `must_contain_any`, `must_not_contain`, `isolation_refusal_markers`, `expected_summary`.
3. `models.example.json`: Declarative configs for `gemini-4-neon-high` (`agy_cli`), `claude-opus-5-5-high` (`agy_cli`), `gpt-6.3` (`openai_compat`, `api_key_env: "OPENAI_API_KEY"`, `enabled_by_default: false`), and `astra` (`openai_compat`, `api_key_env: "ASTRA_API_KEY"`, `enabled_by_default: false`).

- [ ] **Step 2: Write failing unit tests in `benchmarks/live-e2e/test_e2e_bench.py`**

Cover Review Focus #3 (`agy` cleanup in `finally` on error/timeout/preamble stdout) and Review Focus #4 (Windows UTF-8 & `engram.exe` path discovery), plus grader accuracy/stale-trap/leakage logic, symmetric retrieval parity, and secret redaction:
- `test_questions_schema_has_24_balanced_questions`
- `test_grade_response_detects_correct_stale_trap_and_cross_project_leakage`
- `test_agy_cli_cleans_up_conversation_even_when_response_errors_or_has_preamble`
- `test_resolve_engram_bin_checks_windows_localappdata_fallback`
- `test_symmetric_context_builder_enforces_codex_30d_64_cap_and_cortext_scope_isolation`
- `test_secret_redaction_strips_bearer_and_api_keys_before_saving_reports`

- [ ] **Step 3: Run Python unit tests to verify they fail**

Run: `python -m unittest benchmarks\live-e2e\test_e2e_bench.py -v`
Expected: FAIL (`ModuleNotFoundError: No module named 'run_e2e_bench'`).

- [ ] **Step 4: Implement `benchmarks/live-e2e/run_e2e_bench.py` and update `.gitignore`**

Key implementation details:
- Build isolated `TempDir` containing:
  - `.agents/agents/bench-clean.md` (`mainAgent: true`, `subagent: false`, `excludeDefaultComponents: true`, `inheritCustomizations: false`, `inheritMcp: false`, `tools: []`)
  - Isolated `engram` DB seeded via `engram save` bootstrap + SQLite bulk insert of all 1,000 rows (`upsert_by_topic = True` for `agy-cortext`), queried via real SQLite FTS5 trigram + `<3`-char `LIKE` fallback with strict project/global filtering.
  - Symmetric Top-3 retrieval for `codex-v2` (lexical scan strictly over its surviving 30d/64 flat records using the exact same `query_keywords`).
  - Dual-layer `global` + `cloud-orders` / `edge-vision` `memory_summary.md` capped under 1,000 / 1,500 tokens & `< 10,000` bytes.
- `agy_cli` runner: forces `AGY_CORTEXT_HOME=<tmp>`, `ENGRAM_DATA_DIR=<tmp>`, `AGY_CORTEXT_AUTO_CONSOLIDATE=0`, `AGY_CORTEXT_AUTO_UPDATE=0`, `PYTHONUTF8=1`, parses JSON even if preamble text precedes `{...}`, extracts `conversation_id`, and ALWAYS executes `agy conversations clean --yes <conversation_id>` in `finally`.
- Runs a 1-word calibration prompt (`Reply OK`) per model to record `harness_base_tokens` and computes `delta_context_tokens = max(0, raw_input_tokens - harness_base_tokens)`.
- `openai_compat` and `anthropic` HTTP runners via `urllib.request`, reading ONLY env-var names (`os.environ.get(api_key_env)`), marking missing-key models as `status: "skipped"` with zero fabricated metrics.
- Caches per-`(model, condition, question_id)` outcomes under `benchmarks/live-e2e/.cache/` (gitignored) so interruptions resume cleanly.
- Outputs `live-e2e-report.json`, `live-e2e-summary.md`, and `video-data.json` (merging `builtin.json` + `live-e2e-report.json` + 4 curated before/after Q&A comparisons).

- [ ] **Step 5: Verify unit tests and `--dry-run` pass**

Run:
```powershell
python -m unittest benchmarks\live-e2e\test_e2e_bench.py -v; if ($LASTEXITCODE -ne 0) { throw "py unit tests failed" }
python benchmarks\live-e2e\run_e2e_bench.py --dry-run --models gemini-4-neon-high,claude-opus-5-5-high; if ($LASTEXITCODE -ne 0) { throw "dry-run failed" }
```
Expected: PASS (all 6 unit tests pass; `--dry-run` verifies all 24 questions × 3 conditions construct clean isolated prompts with non-empty Engram hits on positive queries and 0 cross-project hits on isolation queries).

- [ ] **Step 6: Run real live E2E benchmark for `Gemini Neon (High)` and `Claude Opus 5.5 (High)`**

Run:
```powershell
python benchmarks\live-e2e\run_e2e_bench.py --models gemini-4-neon-high,claude-opus-5-5-high --builtin-json benchmarks\results\builtin.json --out-dir benchmarks\results
if ($LASTEXITCODE -ne 0) { throw "live e2e bench failed" }
```
Expected: Both `gemini-4-neon-high` and `claude-opus-5-5-high` finish with `status: "completed"` (72 calls each), zero leftover temp conversations in `agy conversations list`, and verified `live-e2e-report.json`, `live-e2e-summary.md`, and `video-data.json`.

- [ ] **Step 7: Commit Task 4**

```powershell
git add .gitignore benchmarks/live-e2e/corpus.json benchmarks/live-e2e/questions.json benchmarks/live-e2e/models.example.json benchmarks/live-e2e/run_e2e_bench.py benchmarks/live-e2e/test_e2e_bench.py benchmarks/results/live-e2e-report.json benchmarks/results/live-e2e-summary.md benchmarks/results/video-data.json
git commit -m "feat(bench): add isolated multi-model live E2E suite and run Gemini Neon (High) & Opus 5.5 (High)"
```

---

### Task 5: Automated SVG Benchmark Chart Generator (`scripts/render_bench_charts.py`)

**Files:**
- Create: `scripts/render_bench_charts.py`
- Create: `scripts/test_render_bench_charts.py`
- Create (generated): `assets/benchmarks/token-savings.svg`, `assets/benchmarks/recall-and-isolation.svg`, `assets/benchmarks/multi-model-e2e.svg`

**Interfaces:**
- Consumes: `benchmarks/results/builtin.json`, `benchmarks/results/live-e2e-report.json`.
- Produces:
  - `render_all_charts(builtin_path: Path, live_path: Path, out_dir: Path) -> list[Path]` writing valid XML UTF-8 SVGs styled with modern dark-slate cards (`#0f172a` canvas, crisp `#e2e8f0` typography, vibrant semantic accents — high contrast on both GitHub Light and Dark themes).

- [ ] **Step 1: Write failing unit tests in `scripts/test_render_bench_charts.py`**

Pin Review Focus #5 (XML escaping + skipped-model exclusion + exact JSON number binding):
- `test_renders_three_valid_xml_svgs_bound_to_json_numbers`
- `test_excludes_skipped_models_from_multi_model_chart`
- `test_escapes_xml_special_chars_and_handles_cjk_labels`

- [ ] **Step 2: Run tests to verify they fail**

Run: `python -m unittest scripts\test_render_bench_charts.py -v`
Expected: FAIL (`ModuleNotFoundError`).

- [ ] **Step 3: Implement `scripts/render_bench_charts.py` and generate real SVGs**

Implement clean pure-stdlib SVG builders using `xml.sax.saxutils.escape` for every text node:
1. `token-savings.svg`: Grouped bar / line comparison for 1 / 10 / 30 / 100 sessions (`No Memory (manual reread)` vs `Codex v2` vs `agy-cortext (Main Chat)` vs `agy-cortext (All-in w/ Gateway Sync)`), calling out % saved & break-even sessions.
2. `recall-and-isolation.svg`: 4 KPI comparison bars on the 1,000-record timeline (`Overall Hit@5`, `Cold >30d Hit@5`, `Short CJK Hit@5`, `Cross-Project Leakage — lower is better, 0.0%`) plus compact bottom stat pills for `PostToolUse` & 10k short-CJK UI speedup vs `agy-memory v0.2.0`.
3. `multi-model-e2e.svg`: Renders ONLY `status == "completed"` models (`Gemini Neon (High)` & `Claude Opus 5.5 (High)`), showing per-model grouped bars for `No Memory` vs `Codex v2` vs `agy-cortext` on First-Turn Accuracy, Stale-Trap / Leakage Rate, and Delta Context Tokens (with the Manual Re-Brief Reference line clearly labeled).

Run:
```powershell
python -m unittest scripts\test_render_bench_charts.py -v; if ($LASTEXITCODE -ne 0) { throw "chart tests failed" }
python scripts\render_bench_charts.py --builtin benchmarks\results\builtin.json --live benchmarks\results\live-e2e-report.json --out-dir assets\benchmarks
if ($LASTEXITCODE -ne 0) { throw "chart render failed" }
```
Expected: PASS; all 3 SVGs created and parse cleanly via `xml.etree.ElementTree.parse`.

- [ ] **Step 4: Commit Task 5**

```powershell
git add scripts/render_bench_charts.py scripts/test_render_bench_charts.py assets/benchmarks/
git commit -m "feat(bench): add pure-stdlib SVG chart renderer and generate benchmark visuals"
```

---

### Task 6: Bilingual `docs/BENCHMARKS*.md`, "好看又好用 + 多 Agent" README Overhaul & Full Verification

**Files:**
- Create: `docs/BENCHMARKS.md`
- Create: `docs/BENCHMARKS.zh-CN.md`
- Modify: `README.md`
- Modify: `README.zh-CN.md`

**Interfaces:**
- Consumes: Real verified numbers from `benchmarks/results/builtin.json`, `benchmarks/results/live-e2e-report.json`, and `assets/benchmarks/*.svg`.
- Produces: Complete public benchmark documentation and redesigned bilingual READMEs with zero broken links and zero unverified claims.

- [ ] **Step 1: Write `docs/BENCHMARKS.md` and `docs/BENCHMARKS.zh-CN.md`**

Include:
1. Executive summary directly answering GPT's 4 questions with exact numbers from `builtin.json` & `live-e2e-report.json`.
2. Transparent environment & methodology section: OS, CPU, Rust/Engram versions, exact 4-way baseline definitions (explicitly separating `codex-v2` vs `sunstrikes/agy-memory v0.2.0` vs `engram-trigram-raw`), `--no-memory-reread-tokens=4500` assumption disclosure, dual-line token accounting (`main-chat` vs `all-in`), symmetric Part 2 retrieval, and `bench-clean` isolation method.
3. Full tables (Eviction, 1,000-record Recall & Cross-Project Leakage, 1k/10k Scaling, Layer 6 Hot-Path Speedup, Multi-Session Token Ledger, Live E2E Multi-Model Matrix).
4. Copy-paste 1-command reproduction instructions for Part 1 (30s, $0), Part 2 (`Gemini Neon (High)` / `Claude Opus 5.5 (High)` or plugging in `GPT-6.3`/`Astra` via `models.local.json`), and SVG regeneration.

- [ ] **Step 2: Overhaul `README.md` and `README.zh-CN.md`**

Structure both files cleanly with identical information hierarchy:
1. Centered Logo + title + plain-language north-star tagline (**「好看、好用、面向多 Agent 用户的本地持久化记忆层」** / **"A clean, effortless, local-first persistent memory layer built for multi-agent developers"**) + language/guide links.
2. **Above-the-fold Benchmark Proof ("Why install it? Real numbers, 30-second reproducible")**:
   - Crisp 4-row table answering Token Savings, 1,000-Conversation Recall, Cross-Project Isolation (0% leakage), and Speed/Accuracy vs Originals.
   - Embedded 3 SVGs (`assets/benchmarks/token-savings.svg`, `recall-and-isolation.svg`, `multi-model-e2e.svg`) + 1-line reproducible command linking to `docs/BENCHMARKS*.md`.
3. **Quick Start**: AI hands-free prompt + Windows / Linux / macOS one-liners (unchanged install commands).
4. **Core Capabilities & Compatibility FAQ**: Compact feature table + explicit FAQ block answering **"Does `agy-cortext` conflict with `agy-dart`?"** (No — zero conflict, complementary, native `fast_*` heat support; only avoid running alongside upstream `agy-memory`).
5. **Roadmap ("好看 × 好用 × 多 Agent")**: Milestone 1 (Done) → Milestone 2 (Conflict Detection & Review UI) → Milestone 3 (Obsidian-Style Interactive Graph & Vault Export) → Milestone 4 (Multi-Client Bidirectional Sync).
6. **Release History (`<details>` collapsible)** for `v0.3.0`–`v0.1.0` + link to `CHANGELOG.md`, followed by Common Commands & Apache-2.0 Credits.

- [ ] **Step 3: Run full `agy-cortext-dev` pre-commit verification suite + link/secret sanity checks**

Run:
```powershell
$ErrorActionPreference = 'Stop'
Set-Location f:\work\agy-cortext
$env:PATH = "$env:USERPROFILE\.cargo\bin;C:\Users\Administrator\AppData\Local\Microsoft\WinGet\Packages\BrechtSanders.WinLibs.POSIX.MSVCRT_Microsoft.Winget.Source_8wekyb3d8bbwe\mingw64\bin;$env:PATH"

npm.cmd --prefix ui ci; if ($LASTEXITCODE -ne 0) { throw "npm ci failed" }
npm.cmd --prefix ui test; if ($LASTEXITCODE -ne 0) { throw "npm test failed" }
npm.cmd --prefix ui audit; if ($LASTEXITCODE -ne 0) { throw "npm audit failed" }
git diff --exit-code ui/dist/index.html; if ($LASTEXITCODE -ne 0) { throw "ui/dist drift" }

$t = $null; $e = $null
[System.Management.Automation.Language.Parser]::ParseFile((Resolve-Path 'scripts\install.ps1').Path, [ref]$t, [ref]$e) | Out-Null
if ($e.Count -gt 0) { throw "install.ps1 AST error" }

cargo clippy --workspace --all-targets -- -D warnings; if ($LASTEXITCODE -ne 0) { throw "clippy failed" }
cargo test --workspace; if ($LASTEXITCODE -ne 0) { throw "cargo test failed" }
cargo build --release -p agy-cortext-cli; if ($LASTEXITCODE -ne 0) { throw "release build failed" }
.\target\release\agy-cortext.exe --version; if ($LASTEXITCODE -ne 0) { throw "version failed" }
.\target\release\agy-cortext.exe doctor --cwd f:\work\agy-cortext

python -m unittest benchmarks\live-e2e\test_e2e_bench.py scripts\test_render_bench_charts.py -v
if ($LASTEXITCODE -ne 0) { throw "python tests failed" }
git status --short
```
Expected: ALL gates pass with 0 warnings, 0 npm vulnerabilities, 0 untracked `.cache/` or secret files, and every relative link in `README*.md` and `docs/BENCHMARKS*.md` resolves to an existing file.

- [ ] **Step 4: Commit Task 6**

```powershell
git add docs/BENCHMARKS.md docs/BENCHMARKS.zh-CN.md README.md README.zh-CN.md
git commit -m "docs: publish reproducible benchmarks and overhaul bilingual READMEs"
```
