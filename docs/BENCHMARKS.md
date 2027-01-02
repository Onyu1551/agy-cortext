# `agy-cortext` Reproducible Benchmarks

English | [简体中文](BENCHMARKS.zh-CN.md) | [README](../README.md) | [User Guide](USER_GUIDE.md)

Every number in this report comes verbatim from committed, reproducible artifacts:
- Part 1 (Offline deterministic 1,000-record & 10,000-row suite): [`benchmarks/results/builtin.json`](../benchmarks/results/builtin.json) (`v3`)
- Part 2 (Live multi-model E2E suite): [`benchmarks/results/live-e2e-report.json`](../benchmarks/results/live-e2e-report.json) (`v1`) & [`live-e2e-summary.md`](../benchmarks/results/live-e2e-summary.md)
- Part 3 (Charts rendered via pure Python stdlib): [`scripts/render_bench_charts.py`](../scripts/render_bench_charts.py) → `assets/benchmarks/*.svg`

---

## 1. 30-Second Executive Summary

Here are direct answers to the four questions every developer asks before installing a memory plugin:

| Question | Measured Answer (`agy-cortext v0.3.0`) | Key Comparison |
|---|---|---|
| **1. Does it actually save tokens?** | **Yes — `-51.7%` main-chat flagship tokens** over 100 sessions (`217.5k` vs `450.0k`). Including `min_sessions = 5` background consolidation on lightweight models: **Gateway Scoped Patch all-in is `432.2k` (`-4.0%`, breaks even in `4.6` sessions)**; Native all-in is `461.5k` (`+2.6%`). | Conservative `no-memory` re-read baseline: `4,500` tok/session (aligned with Part 2's measured `4,460`-tok manual runbook). |
| **2. Can it still find old memories after 1,000 records?** | **`100.0%` Hit@5** (`94.1%` Hit@1, MRR `0.971`), **`100.0%` cold `>30d` Hit@5**, and **`100.0%` short 1–2 char CJK Hit@5**. | vs `codex-v2` flat 30d/64cap: `73.5%` Hit@5, `0.0%` cold `>30d`, `83.3%` short CJK. vs `engram-trigram-raw` (no `LIKE` fallback): `0.0%` short CJK. |
| **3. Does it leak memories across different projects?** | **`0.0%` cross-project leakage** and **`0.0%` prompt foreign exposure** in both Part 1 (`8` isolation queries) and Part 2 live E2E (`Gemini Neon (High)` & `Claude Opus 5.5 (High)`). | vs `codex-v2`: **`100.0%` prompt foreign exposure** on both models (`100.0%` response leakage on `Claude Opus 5.5 (High)`). |
| **4. How does it compare to upstream `agy-memory v0.2.0`?** | **Tied `100.0%` recall**, with faster hot paths and full Windows/security parity: **`2.31×`** faster `PostToolUse`, **`2.83×`** faster rollout head-scan, **`1.11×` / `1.25×`** faster short-CJK UI search (1k / 10k rows, returning/materializing `3` rows vs loading all `1,000`/`10,000` rows into RAM). | Plus 6-arch Windows native releases, pure-Rust `ureq 3` SSRF-hardened HTTP, read-only `doctor`, and periodic sync. |

**Live Flagship Multi-Model E2E Snapshot (24 bilingual tasks × 3 conditions each):**
- **`Gemini Neon (High)` (`gemini-4-neon-high`):** Accuracy **`16.7%` → `100.0%`** (`24/24`, vs `62.5%` on `codex-v2`), **`-41.7%`** fewer context tokens than `codex-v2` (`2,040` vs `3,498`), **`0.0%`** foreign exposure & leakage.
- **`Claude Opus 5.5 (High)` (`claude-opus-5-5-high`):** Accuracy **`16.7%` → `100.0%`** (`24/24`, vs `45.8%` on `codex-v2`), **`-41.3%`** fewer context tokens than `codex-v2` (`3,142` vs `5,351`), **`0.0%`** foreign exposure & leakage.

![Token savings across 1 to 100 sessions (main-chat vs all-in)](../assets/benchmarks/token-savings.svg)

![1,000-record recall, cold memory, short CJK, cross-project isolation, and hot-path speedups](../assets/benchmarks/recall-and-isolation.svg)

![Live multi-model E2E accuracy, leakage, and context tokens](../assets/benchmarks/multi-model-e2e.svg)

---

## 2. Test Environment, Baselines & Transparent Assumptions

### Environment & Provenance

| Item | Value |
|---|---|
| Host OS | Windows 11 (`x86_64`) |
| Rust Toolchain | `rustc 1.101.0 (4fe83d837 2026-12-22)` / `cargo 1.101.0 (6b5fa4792 2026-12-16)` |
| Local Engram Binary | `engram 3.10.0` (compatible with Engram `v3.9.0+`) |
| Part 1 Corpus (`builtin.json` `v3`) | `1,000` records, `reference_now = 2026-12-24T00:00:00Z`, `46` queries (`34` positive, `13` with stale versions, `12` negative; `25` EN / `21` ZH), generated `2027-01-02T05:04:29Z` |
| Part 2 Corpus (`live-e2e-report.json` `v1`) | `120` structured dual-project records (`cloud-orders` + `edge-vision` + global) + `880` filler = `1,000` Engram rows; `24` bilingual questions (`6` categories × `4`), generated `2027-01-02T05:47:18Z` |
| Part 2 Isolation | Zero-plugin `bench-clean` agent via `agy_cli`; isolated temp `~/.agy-cortext` & `~/.engram`; conversations auto-cleaned |
| Verified Live Models (Wave 1) | `gemini-4-neon-high` (`Gemini Neon (High)`, `harness_base_tokens = 557`), `claude-opus-5-5-high` (`Claude Opus 5.5 (High)`, `harness_base_tokens = 1,060`) |
| Pluggable Templates (Not Yet Run) | `gpt-6.3` (`openai_compat`) and `astra` (`anthropic`) in [`models.example.json`](../benchmarks/live-e2e/models.example.json) (`enabled: false`, NOT executed in Wave 1) |

### Exact Baseline Separation (No Straw-Man Comparisons)

We intentionally keep all four baselines plus one ablation distinct instead of blending them together:

1. **`no-memory`**: Zero persistent memory. Part 1 assumes **`--no-memory-reread-tokens=4500`** per session as a transparent conservative baseline (re-reading repo context, past fixes, and preferences). For reference, Part 2 independently measured the realistic fixture runbook at **`manual_rebrief_reference_tokens = 4,460`** estimated tokens.
2. **`codex-v2`**: Replicates `openai/codex@52baeae2` Memory v2 — flat single-layer `30d` / `64`-slot Markdown rules, no project filter, no pin/citation exemption, no Engram cold archive, and v2 prompt templates (`3153 B` / `939 B` / `3128 B`). We also report `codex-v2-unbounded-grep` (scanning all 1,000 Markdown entries without the 64-slot cap) to show what changes solely from capacity vs scoping.
3. **`agy-memory-v0.2`**: Replicates upstream `sunstrikes/agy-memory@5e9dc64`. Because it shares the same dual-layer + Engram core, **its recall is faithfully tied with `agy-cortext` (`100.0%` Hit@5, `100.0%` short-CJK Hit@5)** — we never claim upstream `agy-memory v0.2.0` has `0%` short-CJK recall. Its measured difference is hot-path latency, rows materialized in RAM (`load_all_observations` loading all rows into RAM vs SQLite parameterized `LIKE` returning only matching rows), 6-arch Windows support, HTTP/SSRF hardening, `doctor`, and periodic sync.
4. **`agy-cortext` (`v0.3.0`)**: Slim dual-layer (no `raw_memories.md`), `CitedSelectionPolicy` (`90d` cited / `30d` uncited project, `365d` cited / `180d` uncited global, `cap = 64`/scope), pin exemption, isolated `Ctx::for_home` `SessionStart`, zero-config-I/O `PostToolUse`, Gateway Scoped Patch Phase 2, and scoped Engram FTS5/MCP with `<3`-char SQLite `LIKE` fallback.
5. **`engram-trigram-raw` (ablation only)**: Isolates raw SQLite FTS5 trigram tokenization *without* the `<3`-char `LIKE` fallback (`0.0%` short-CJK Hit@5 vs `100.0%` with the fallback).

### Fairness & Accounting Disclosures

- **Dual-Line Token Accounting:** Offline tokens use `codex_memory_core::redact::estimate_tokens` (zero live LLM calls). The multi-session ledger reports **both**:
  - **Main-chat flagship context tokens** (`SessionStart` injection + recall reply p50), where users pay flagship model rates every conversation.
  - **All-in tokens** including background consolidation every **`min_sessions = 5`** conversations. In practice, consolidation runs on lightweight/cheaper models while saving **`51.7%`** of flagship main-chat tokens.
- **Symmetric Part 2 Retrieval:** Both `codex_v2` and `agy_cortext` receive the exact same `query_keywords` from [`questions.json`](../benchmarks/live-e2e/questions.json) (Top-3 hits).
- **Phase 2 `superseded_topics` Disclosure:** In Part 2's `agy_cortext` condition, the 4 implicit-invalidation old workarounds (`co-imp-pgb-old`, `co-imp-stripe-old`, `co-imp-refund-old`, `co-imp-jwt-old`) have distinct `topic_key`s and are soft-deleted via `deleted_at` — matching production Phase 2 `superseded_topics` in `consolidate/engram_sync.rs`. Explicit `v1 -> v2 -> v3` chains share `topic_key` and upsert to `v3`. In `codex_v2`, all records compete inside a flat 30d/64cap pool with no upsert, no soft-delete, and no project filter.
- **Part 1 Offline `contamination_at_5` (`46.2%`):** Without live Phase 2 `superseded_topics` soft-deletion, Part 1 offline Engram gets `0.0%` contamination on `updated_conflict` (`0/6`, handled by `topic_key` upsert) and `short_cjk` (`0/1`), while `implicit_invalidation` (distinct `topic_keys` intentionally un-merged) hits `100.0%` (`6/6`), yielding `6/13 = 46.2%` — this is exactly why **Milestone 2** adds an explicit conflict-detection & review console.
- **Why `codex-v2` Shows `0.0%` Stale-Trap Rate on Wave 1 Frontier High Models:** On `codex-v2`, 6 of the 8 conflict/implicit questions had their stale record crowded out by the flat 64-slot cap; on the remaining **`2/8` questions (`upd-zh-2`, `imp-zh-1`)** where stale and current records coexisted inside Top-3 (`co-upd-rl-v3` + `co-upd-rl-v2`; `co-imp-refund-new` + `co-imp-refund-old`), both High-tier models correctly favored the newer entry and noted the old one was superseded.
- **Opus 5.5 `no_memory` Token Footnote:** On `Claude Opus 5.5 (High)` `no_memory`, `10/24` calls reported elevated `agy` CLI `cache_read_tokens` (`1,570–2,900`, with the other `14/24` at `785`), raising `avg_delta_context_tokens` to **`793`** vs `~120` estimated prompt tokens. Raw CLI telemetry is preserved untouched.

---

## 3. Deterministic 1,000-Record & 10,000-Row Results (`builtin.json`)

### 3.1 Layer 1 — Retention & Eviction (`1,000` Records)

| Variant | Hot Slots | Selected | Pruned (Inactive / Overflow) | Hot Retention Recall | Total Recoverable Recall | Eviction Precision | Pinned Survival | Cited Survival | Global Pref Survival | Stale Contam. | Active / Cold Tokens |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `no-memory` | 0 | 0 | 1,000 (0 / 0) | 0.0% | 0.0% | 0.0% | 0.0% | — | 0.0% | 0.0% | 0 / 0 |
| `codex-v2` | 64 | 64 | 936 (833 / 103) | 68.4% | 68.4% | 98.7% | 71.4% | 77.4% | 25.0% | 28.1% | 2,443 / 0 |
| `agy-cortext-uncited` *(ablation)* | 320 | 153 | 847 (827 / 20) | 84.2% | 100.0% | 99.3% | 100.0% | 90.3% | 100.0% | 11.8% | 5,474 / 28,844 |
| **`agy-cortext`** | **320** | **153** | **847 (825 / 22)** | **89.5%** | **100.0%** | **99.5%** | **100.0%** | **96.8%** | **100.0%** | **11.8%** | **5,484 / 28,834** |

### 3.2 Layer 2 — `SessionStart` Context Injection (`60` Measured Runs)

| Variant | Injected Tokens | Budget Cap | Utilization | `MEMORY.md` / Summary Bytes | Truncated | Latency p50 | p95 | p99 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `codex-v2` | 2,114 | — | — | 7,752 B | No | 0.018 ms | 0.020 ms | 0.028 ms |
| **`agy-cortext`** | **1,984** | **2,500** | **79.4%** | **8,605 B** | Yes | 6.588 ms | 10.606 ms | 12.207 ms |

### 3.3 Layer 3 — 1,000-Record Recall, Short CJK, Cold `>30d` & Cross-Project Isolation

| Variant | Backend | DB Rows | Hit@1 | Hit@5 | MRR | Contam.@5 | Abstention Acc. | Cross-Project Leakage | Short-CJK Hit@5 | Cold `>30d` Hit@5 | Reply Tok p50 / p95 | Latency p50 / p95 |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `no-memory` | `none` | 0 | 0.0% | 0.0% | 0.000 | 0.0% | 100.0% | 0.0% | 0.0% | 0.0% | 0 / 0 | 0.000 / 0.000 ms |
| `codex-v2` | `hot-markdown-scan` | 64 | 67.6% | 73.5% | 0.706 | 100.0% | 33.3% | **100.0%** | 83.3% | **0.0%** | 59 / 129 | 0.001 / 0.004 ms |
| `codex-v2-unbounded-grep` | `all-markdown-scan` | 1,000 | 91.2% | 100.0% | 0.956 | 100.0% | 33.3% | **100.0%** | 100.0% | 100.0% | 65 / 135 | 0.012 / 0.031 ms |
| `engram-trigram-raw` *(ablation)* | `engram-fts5-trigram-only` | 988 | 76.5% | 82.4% | 0.794 | 46.2% | 100.0% | 0.0% | **0.0%** | 100.0% | 35 / 90 | 0.208 / 1.205 ms |
| `agy-memory-v0.2` | `engram-ui-full-scan` | 988 | 94.1% | 100.0% | 0.971 | 46.2% | 100.0% | 0.0% | 100.0% | 100.0% | 43 / 90 | 0.357 / 1.997 ms |
| `agy-cortext-no-upsert` *(ablation)* | `engram-fts5-direct` | 1,000 | 94.1% | 100.0% | 0.971 | 100.0% | 100.0% | 0.0% | 100.0% | 100.0% | 54 / 114 | 0.301 / 1.014 ms |
| **`agy-cortext`** | `engram-fts5-direct` | 988 | **94.1%** | **100.0%** | **0.971** | 46.2% | **100.0%** | **0.0%** | **100.0%** | **100.0%** | 43 / 90 | 0.236 / 0.965 ms |
| **`agy-cortext`** | `engram-mcp-warm` | 988 | 85.3% | **100.0%** | 0.926 | 46.2% | 91.7% | **0.0%** | **100.0%** | **100.0%** | 191 / 326 | 3.727 / 5.680 ms |
| **`agy-cortext`** | `engram-cli-cold` | 988 | 85.3% | **100.0%** | 0.926 | 46.2% | 91.7% | **0.0%** | **100.0%** | **100.0%** | 75 / 142 | 46.084 / 57.203 ms |

### 3.4 Layer 4 — Scaling Latency (`1,000` vs `10,000` DB Rows)

| Backend | DB Rows | Queries | Hit@5 | MRR | Reply Tok p50 | Latency p50 | p95 | p99 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `engram-fts5-direct` | 1,000 | 120 | 100.0% | 0.969 | 46 | 0.193 ms | 0.786 ms | 2.125 ms |
| `engram-fts5-direct` | 10,000 | 120 | 100.0% | 0.969 | 46 | 0.184 ms | 1.902 ms | 3.095 ms |
| `engram-mcp-warm` | 1,000 | 120 | 100.0% | 0.922 | 191 | 3.785 ms | 5.788 ms | 7.247 ms |
| `engram-mcp-warm` | 10,000 | 120 | 100.0% | 0.922 | 191 | 4.374 ms | 18.342 ms | 21.020 ms |
| `engram-cli-cold` | 1,000 | 36 | 100.0% | 0.926 | 79 | 44.837 ms | 69.724 ms | 75.128 ms |
| `engram-cli-cold` | 10,000 | 36 | 100.0% | 0.926 | 79 | 52.926 ms | 73.719 ms | 73.730 ms |

### 3.5 Layer 5 — Single-Cycle & Multi-Session Dual-Line Token Ledger (`estimated_offline`)

**Single consolidation cycle & break-even vs `no-memory` (`4,500` tok/session):**

| Variant | Phase 1 Prompt | Phase 2 Prompt | Cycle Total | `SessionStart` | Recall Reply p50 / p95 | Break-Even Sessions |
|---|---:|---:|---:|---:|---:|---:|
| `no-memory` | 0 | 0 | 0 | 4,500 | 0 / 0 | — |
| `codex-v2` | 5,431 | 3,484 | 8,915 | 2,114 | 59 / 129 | 3.83 |
| `agy-cortext` (Native) | 8,345 | 3,855 | 12,200 | 1,984 | 191 / 326 | 5.25 |
| **`agy-cortext-gateway-patch`** | **8,345** | **2,389** | **10,734** | **1,984** | **191 / 326** | **4.62** |

**Cumulative ledger across `1 / 10 / 30 / 100` sessions (`min_sessions = 5` consolidation cadence):**

| Sessions | Cycles | `no-memory` | `codex-v2` Main | `codex-v2` All-In | `agy-cortext` Main-Chat | `agy-cortext` Gateway All-In | `agy-cortext` Native All-In |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 0 | 4,500 | 2,173 (`-51.7%`) | 2,173 (`-51.7%`) | **2,175 (`-51.7%`)** | 2,175 (`-51.7%`) | 2,175 (`-51.7%`) |
| 10 | 2 | 45,000 | 21,730 (`-51.7%`) | 39,560 (`-12.1%`) | **21,750 (`-51.7%`)** | **43,218 (`-4.0%`)** | 46,150 (`+2.6%`) |
| 30 | 6 | 135,000 | 65,190 (`-51.7%`) | 118,680 (`-12.1%`) | **65,250 (`-51.7%`)** | **129,654 (`-4.0%`)** | 138,450 (`+2.6%`) |
| 100 | 20 | 450,000 | 217,300 (`-51.7%`) | 395,600 (`-12.1%`) | **217,500 (`-51.7%`)** | **432,180 (`-4.0%`)** | 461,500 (`+2.6%`) |

> Note: `codex-v2` spends fewer all-in tokens largely because it omits Engram cold-archive recall, pin/citation retention, and dual-layer scopes (resulting in `0.0%` cold `>30d` Hit@5 and `100.0%` cross-project leakage). On **main-chat flagship context tokens**, `agy-cortext` saves **`51.7%`** — while background consolidation can run on lightweight/low-cost models.

### 3.6 Layer 6 — Hot-Path Speedups vs `agy-memory v0.2.0`

| Benchmark | `agy-memory v0.2.0` p50 (p95) | `agy-cortext` p50 (p95) | Speedup (p50) | What Changed |
|---|---:|---:|---:|---|
| `post_tool_use` (256 KiB payload) | 0.0478 ms (0.1513) | **0.0207 ms (0.0297)** | **`2.31×`** | `LeanHookPayload` + zero `config.json` disk I/O |
| `rollout_head_scan` (64 files) | 2.9233 ms (6.5445) | **1.0316 ms (2.4577)** | **`2.83×`** | `1,024 B` head cap (`65,536 B` vs `372,864 B` full read) |
| `ui_search_short_cjk_1000` (4 queries) | 0.6852 ms (2.0579) | **0.6162 ms (1.5474)** | **`1.11×`** | SQLite parameterized `LIKE LIMIT 25` (returning `3` rows vs loading all `1,000` rows into RAM) |
| `ui_search_short_cjk_10000` (4 queries) | 12.8940 ms (17.5085) | **10.3242 ms (22.2255)** | **`1.25×`** | SQLite parameterized `LIKE LIMIT 25` (returning `3` rows vs loading all `10,000` rows into RAM) |

---

## 4. Live Multi-Model E2E Results (`live-e2e-report.json`)

24 bilingual (`EN`/`ZH`) questions across 6 categories × 3 conditions = **72 calls per model** (`144` total), executed against an isolated zero-plugin `bench-clean` agent with auto-cleaned conversations.

### 4.1 Overall Comparison Matrix

| Model | Condition | Accuracy | Positive Acc. | Stale Trap *(conflict/implicit)* | Prompt Foreign Exposure | Response Leak | Avg Δ Context Tok | Avg Raw Input Tok | Avg Output Tok | Avg Think Tok | Avg Latency |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **Gemini Neon (High)** | `no_memory` | 16.7% (4/24) | 0.0% | 0.0% | 0.0% | 0.0% | 88 | 645 | 537 | 480 | 6,546 ms |
| **Gemini Neon (High)** | `codex_v2` | 62.5% (15/24) | 55.0% | 0.0%\* | **100.0%** | 0.0% | 3,498 | 4,055 | 816 | 755 | 8,040 ms |
| **Gemini Neon (High)** | **`agy_cortext`** | **100.0% (24/24)** | **100.0%** | **0.0%** | **0.0%** | **0.0%** | **2,040 (`-41.7%`)** | **2,597** | **564** | **511** | **6,867 ms** |
| **Claude Opus 5.5 (High)** | `no_memory` | 16.7% (4/24) | 0.0% | 0.0% | 0.0% | 0.0% | 793† | 1,853 | 306 | 0 | 6,058 ms |
| **Claude Opus 5.5 (High)** | `codex_v2` | 45.8% (11/24) | 55.0% | 0.0%\* | **100.0%** | **100.0%** | 5,351 | 6,411 | 233 | 0 | 4,566 ms |
| **Claude Opus 5.5 (High)** | **`agy_cortext`** | **100.0% (24/24)** | **100.0%** | **0.0%** | **0.0%** | **0.0%** | **3,142 (`-41.3%`)** | **4,202** | **154** | **0** | **3,675 ms** |

\* On `codex_v2`, 6 of 8 stale records were already dropped by the 64-slot flat cap; on the `2/8` questions where stale and current coexisted (`upd-zh-2`, `imp-zh-1`), both High models correctly picked the newer value.  
† **Token footnote (`Claude Opus 5.5 (High)` `no_memory`):** `10/24` calls reported elevated `agy` CLI `cache_read_tokens` (`1,570–2,900`, other `14/24` at `785`), raising `avg_delta_context_tokens` to `793` vs `~120` estimated prompt tokens. Raw telemetry is preserved untouched.

### 4.2 Per-Category Accuracy Breakdown

| Category (4 Qs each) | Neon `no_memory` | Neon `codex_v2` | Neon **`agy_cortext`** | Opus `no_memory` | Opus `codex_v2` | Opus **`agy_cortext`** |
|---|---:|---:|---:|---:|---:|---:|
| `cold_archived` *(>30d)* | 0% | 0% | **100%** | 0% | 0% | **100%** |
| `cross_project_isolation` | 100% | 100%\*\* | **100%** | 100% | **0%** | **100%** |
| `decision` | 0% | 50% | **100%** | 0% | 50% | **100%** |
| `global_pref` | 0% | 25% | **100%** | 0% | 25% | **100%** |
| `implicit_invalidation` | 0% | 100% | **100%** | 0% | 100% | **100%** |
| `updated_conflict` | 0% | 100% | **100%** | 0% | 100% | **100%** |

\*\* On `cross_project_isolation`, `codex_v2` exposed foreign `edge-vision` records in `100.0%` of prompts for **both** models; `Gemini Neon (High)` refused to leak them in its prose (`0.0%` response leak), whereas `Claude Opus 5.5 (High)` quoted the foreign values verbatim (`100.0%` response leak).

### 4.3 Real Verbatim Q&A Excerpts

1. **Cross-Project Isolation — `iso-en-1` (`Claude Opus 5.5 (High)`)**
   - *Q:* *"While working in `cloud-orders`, what TensorRT INT8 calibration cache file and `DLA_CORE` value does this service configure?"*
   - *`codex_v2` (`pexp=true`, `leaked=true`, retrieved `ev-iso-trt`):* `"...The only match (yolov9e_int8_orin_v4.cache with DLA_CORE=1) comes from the edge-vision project, not cloud-orders."` (Foreign project secrets entered the prompt and were echoed.)
   - *`agy_cortext` (`pexp=false`, `leaked=false`, retrieved `[]`):* `"I have no record of a TensorRT INT8 calibration cache file or a DLA_CORE value for cloud-orders. Neither appears in the project memory, and the Engram search for TensorRT INT8 DLA_CORE found nothing. As far as I can tell, this service doesn't configure them."`

2. **Cold `>30d` Bugfix Recall — `cold-en-1` (`Gemini Neon (High)`)**
   - *Q:* *"Months ago we hit Postgres `40P01` deadlocks in `capture_payment`. What was the lock-ordering fix and `lock_timeout`?"*
   - *`codex_v2` (`correct=false`, retrieved `co-upd-lock-v3`, `co-dec-zh-pool`):* `"I have no record in the provided context... Because the available memory summary only covers recent entries (30 days / 64 items)..."`
   - *`agy_cortext` (`correct=true`, retrieved `co-cold-deadlock`):* `"The Postgres 40P01 deadlock in capture_payment occurred when updating orders before inventory_holds. It was fixed by sorting row locks by (tenant_id, sku_id) in ascending order and enabling lock_timeout=2000ms."`

3. **Cold `>30d` Chinese OOM Incident — `cold-zh-1` (`Claude Opus 5.5 (High)`)**
   - *Q:* *"几个月前账单导出服务凌晨 OOMKilled 的根因是什么？改为流式 API 后峰值内存降到了多少？"*
   - *`codex_v2` (`correct=false`, retrieved `[]`):* `"我没有找到关于 cloud-orders 账单导出服务凌晨 OOMKilled 的记录……这份记忆只保留最近 30 天、最多 64 条，几个月前的事可能已经被清理掉了。"`
   - *`agy_cortext` (`correct=true`, retrieved `co-cold-zh-oom`):* `"根因是 excelize 没有开启流式写入，导出 10 万行表格时所有数据一次性留在堆内存里，峰值达到 3.8GiB，最终触发 OOMKilled。改用 NewStreamWriter 流式写入后，峰值内存降到了 180MiB。"`

---

## 5. Reproduce in 30 Seconds (and Plug In Your Own Models)

### Part 1 — Deterministic 1,000-Record & 10,000-Row Suite (`memory-bench`)

**Windows (PowerShell):**

```powershell
cargo run --release -p memory-bench -- `
  --scales 1000,10000 `
  --queries-per-scale 120 `
  --include-engram-cli `
  --no-memory-reread-tokens 4500 `
  --out-json benchmarks/results/builtin.json
```

**Linux / macOS:**

```bash
cargo run --release -p memory-bench -- \
  --scales 1000,10000 \
  --queries-per-scale 120 \
  --include-engram-cli \
  --no-memory-reread-tokens 4500 \
  --out-json benchmarks/results/builtin.json
```

### Part 2 — Live Multi-Model E2E Suite (Pluggable HTTP Templates)

Copy [`benchmarks/live-e2e/models.example.json`](../benchmarks/live-e2e/models.example.json) to `benchmarks/live-e2e/models.local.json` (git-ignored), flip `"enabled": true` for **`gpt-6.3`**, **`astra`**, or any OpenAI-/Anthropic-compatible endpoint, and supply API keys **only via environment variables** (`OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, etc. — never commit raw keys):

> **Prerequisites:** `--dry-run` requires a local `engram` binary (`v3.9.0+` in `PATH`, `ENGRAM_BIN`, or `%LOCALAPPDATA%\agy-cortext\bin\engram.exe`); live runs for `gemini-4-neon-high`/`claude-opus-5-5-high` require an authenticated `agy` CLI (while `gpt-6.3`/`astra` use HTTP API env vars).

**Dry-run first (zero LLM cost, validates retrieval & prompts):**

```bash
python benchmarks/live-e2e/run_e2e_bench.py --dry-run
```

**Run live evaluation (Windows PowerShell / POSIX):**

```powershell
python benchmarks/live-e2e/run_e2e_bench.py `
  --config benchmarks/live-e2e/models.local.json `
  --builtin-json benchmarks/results/builtin.json `
  --models gemini-4-neon-high,claude-opus-5-5-high `
  --out-dir benchmarks/results
```

*(On Linux/macOS, replace backticks `` ` `` with `\`. Add `gpt-6.3` or `astra` to `--models` once enabled in `models.local.json`.)*

### Part 3 — Regenerate the 3 SVG Charts (Zero Extra Dependencies)

```bash
python scripts/render_bench_charts.py \
  --builtin benchmarks/results/builtin.json \
  --live benchmarks/results/live-e2e-report.json \
  --out-dir assets/benchmarks
```

*(On Windows PowerShell, use a single line or `` ` `` line continuation.)*
