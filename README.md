<p align="center">
  <img src="assets/logo.svg" alt="agy-cortext logo" width="84" />
</p>

<h1 align="center">agy-cortext</h1>

<p align="center">
  <strong>A clean, effortless, local-first persistent memory layer built for multi-agent developers.</strong>
</p>

<p align="center">
  English | <a href="README.zh-CN.md">简体中文</a> | <a href="docs/USER_GUIDE.md">User Guide</a> | <a href="docs/AI_GUIDE.md">AI Direct-Use Guide</a> | <a href="docs/BENCHMARKS.md">Benchmarks</a>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/platform-win%20%7C%20macOS%20%7C%20linux%20(x64%20%2F%20arm64)-0ea5e9" alt="6 platforms" />
  <img src="https://img.shields.io/badge/daemon-zero%20daemon-22c55e" alt="Zero daemon" />
  <img src="https://img.shields.io/badge/storage-local--first-6366f1" alt="Local-first" />
  <img src="https://img.shields.io/badge/license-Apache--2.0-64748b" alt="Apache-2.0" />
</p>

`agy-cortext` gives Antigravity (and your imported Claude Code / DSH / Codex history) two neat local notebooks: real-time **Engram SQLite FTS5** recall plus size-capped **Codex V2** dual-layer handbooks under `~/.agy-cortext/`, complete with a native **Cortext 记忆** sidebar dashboard — zero extra daemon, 100% local storage.

---

## Why Install It? Real Measured Numbers

Every figure below comes straight from our reproducible benchmark artifacts ([`builtin.json`](benchmarks/results/builtin.json) & [`live-e2e-report.json`](benchmarks/results/live-e2e-report.json) — full methodology & raw tables in **[`docs/BENCHMARKS.md`](docs/BENCHMARKS.md)**):

| What you care about | Measured result (`agy-cortext v0.3.0`) | Plain-English context |
|---|---|---|
| **Token savings** | **`-51.7%` main-chat flagship tokens** (`217.5k` vs `450.0k` over 100 sessions) | With `min_sessions = 5` background consolidation on lightweight models: **Gateway Scoped Patch all-in is `432.2k` (`-4.0%`, breaks even in `4.6` sessions)**; Native all-in is `461.5k` (`+2.6%`). Conservative `4,500` tok/session re-read baseline (Part 2 manual runbook measured `4,460` tok). |
| **Recall after 1,000 sessions** | **`100.0%` Hit@5** (`100.0%` cold `>30d`, `100.0%` short 1–2 char CJK) | vs `codex-v2` flat 30d/64cap: `73.5%` Hit@5, `0.0%` cold `>30d`, `83.3%` short CJK. vs raw FTS5 trigram (no `LIKE` fallback): `0.0%` short CJK. |
| **Cross-project isolation** | **`0.0%` leakage & `0.0%` foreign prompt exposure** | vs `codex-v2`: `100.0%` foreign prompt exposure on both live models (`0.0%` live response leak on Gemini Neon; `100.0%` verbatim foreign-config echo on Claude Opus 5.5). |
| **Speed & accuracy vs `agy-memory v0.2.0`** | **Tied `100.0%` recall**, faster hot paths: **`2.31×`** `PostToolUse`, **`2.83×`** rollout head-scan, **`1.11×` / `1.25×`** short-CJK UI search (1k / 10k rows) | Replaces `load_all_observations` full-table RAM load with SQLite parameterized `LIKE LIMIT 25` (`3` rows returned vs `10k` loaded in RAM), plus 6-arch Windows native releases, `ureq 3` SSRF hardening, `doctor`, and periodic sync. |

> **Live Flagship Multi-Model E2E (24 bilingual tasks × 3 conditions, isolated zero-plugin `bench-clean` agent):**
> - **`Gemini Neon (High)` (`gemini-4-neon-high`):** **`16.7%` → `100.0%`** (`24/24`, vs `62.5%` on `codex-v2`), **`-41.7%`** fewer context tokens than `codex-v2` (`2,040` vs `3,498`), **`0.0%`** foreign exposure & leakage.
> - **`Claude Opus 5.5 (High)` (`claude-opus-5-5-high`):** **`16.7%` → `100.0%`** (`24/24`, vs `45.8%` on `codex-v2`), **`-41.3%`** fewer context tokens than `codex-v2` (`3,142` vs `5,351`), **`0.0%`** foreign exposure & leakage.
> - *Pluggable templates for `GPT-6.3` and `Astra` are ready in [`models.example.json`](benchmarks/live-e2e/models.example.json) (not run yet).*

<p align="center">
  <img src="assets/benchmarks/token-savings.svg" alt="Cumulative token savings over 1 to 100 sessions" width="100%" />
  <br />
  <sub><em>1–100 session ledger: <strong>-51.7%</strong> main-chat flagship tokens; transparent all-in lines include every-5-session background consolidation.</em></sub>
</p>

<p align="center">
  <img src="assets/benchmarks/recall-and-isolation.svg" alt="1,000-record recall, cold memory, short CJK, cross-project isolation, and hot-path speedups" width="100%" />
  <br />
  <sub><em>1,000-record recall &amp; isolation plus Layer 6 hot-path speedups vs upstream <code>agy-memory v0.2.0</code>.</em></sub>
</p>

<p align="center">
  <img src="assets/benchmarks/multi-model-e2e.svg" alt="Live multi-model E2E accuracy, leakage, and context tokens" width="100%" />
  <br />
  <sub><em>Real bilingual QA on <code>Gemini Neon (High)</code> &amp; <code>Claude Opus 5.5 (High)</code> — full methodology &amp; verbatim excerpts in <a href="docs/BENCHMARKS.md">docs/BENCHMARKS.md</a>.</em></sub>
</p>

Reproduce Part 1 offline in one command:

```bash
cargo run --release -p memory-bench -- --scales 1000,10000 --queries-per-scale 120 --include-engram-cli --out-json benchmarks/results/builtin.json
```

---

## Start Here & Quick Install

> **Two Dedicated Guides:**
> - **For Humans:** Read [User Guide](docs/USER_GUIDE.md) ([简体中文版](docs/USER_GUIDE.zh-CN.md)) for a jargon-free walkthrough of how the two memory layers work, sidebar tabs, and daily chat tips.
> - **For AI Assistants (Hands-Free Setup):** Copy this prompt into Antigravity (or any AI coding agent) to have it install, configure, and run your first memory consolidation automatically:
>   ```text
>   Please read https://raw.githubusercontent.com/Onyu1551/agy-cortext/main/docs/AI_GUIDE.md and follow it to install, configure, and run the initial memory consolidation for agy-cortext on my machine.
>   ```

Prebuilt GitHub Releases support 6 platforms — **Windows (`x86_64`, `arm64`)**, **Linux (`x86_64`, `arm64`)**, and **macOS (`arm64`, `x86_64`)** — all with `SHA256SUMS.txt` verification.

### Windows (`x86_64` & `arm64`, PowerShell)

```powershell
irm https://raw.githubusercontent.com/Onyu1551/agy-cortext/main/scripts/install.ps1 | iex
```

Or run the local script from a cloned checkout (supports `-FromSource`, `-SkipEngram`, `-Version v0.3.1`):

```powershell
git clone https://github.com/Onyu1551/agy-cortext.git
cd agy-cortext
powershell -ExecutionPolicy Bypass -File .\scripts\install.ps1 -FromSource
```

### Linux (`x86_64` & `arm64`) & macOS (`arm64` & `x86_64`)

```bash
curl -fsSL https://raw.githubusercontent.com/Onyu1551/agy-cortext/main/scripts/install.sh | bash
```

Pass installer flags (such as `--skip-engram`, `--version v0.3.1`, or `--bin-dir ~/.local/bin`) with `bash -s --`:

```bash
curl -fsSL https://raw.githubusercontent.com/Onyu1551/agy-cortext/main/scripts/install.sh | bash -s -- --version v0.3.1
```

Or run from a local checkout (supports `--from-source`, `--skip-engram`, `--version`, `--bin-dir`):

```bash
git clone https://github.com/Onyu1551/agy-cortext.git
cd agy-cortext
./scripts/install.sh --from-source
```

### Build from Source Manually (All Platforms)

Requires Node.js (`22+`), Rust stable, and `engram` (`v3.9.0+`).

```bash
git clone https://github.com/Onyu1551/agy-cortext.git && cd agy-cortext
npm --prefix ui ci && npm --prefix ui run build
cargo build --release -p agy-cortext-cli
mkdir -p "${HOME}/.local/bin"
install -m 0755 target/release/agy-cortext "${HOME}/.local/bin/agy-cortext"
export PATH="${HOME}/.local/bin:${PATH}"
agy plugin validate --strict "$PWD" && agy plugin install "$PWD"
```

After installation, **restart Antigravity once**. `agy plugin list` should show `agy-cortext` with `1 skill, 2 agents, 1 rule, 2 MCP servers, 1 hook`.

---

## Features & Everyday Usage

| Feature | What it does | How to use |
|---|---|---|
| **Auto Save & Recall** | Saves bugfixes, architecture decisions, and preferences locally in Engram (`cortext-engram` MCP server) and injects `<agy-cortext-context>` at session start. | Works automatically during normal Antigravity chats. |
| **Dual-Layer Codex V2** | Maintains `~/.agy-cortext/global/` and `projects/<repo_id>/` (`memory_summary.md` + `rollout_summaries/`) with `< 10,000` B strict summary caps, CJK-calibrated token estimation, and citation-extended retention (`project`: 90d cited / 30d uncited; `global`: 365d cited / 180d uncited). | Loaded automatically at session start; inspect read-only handbooks and Git history in **Cortext 记忆**. |
| **Dedicated Memory MCP Tools** | Exposes `memory_list`, `memory_read`, `memory_search`, and `memory_add_note` on `agy-cortext-ui`, recording recall heat automatically while keeping generated handbooks read-only. | Invoked automatically by agents when rollout detail or ad-hoc notes are needed. |
| **Manual & Auto Consolidation** | Distills eligible sessions into multi-scope summaries + rollouts and syncs back to Engram. Supports Antigravity native subagents or direct HTTP LLM gateways (`openai_responses`, `anthropic_messages`, `openai_chat`) plus an in-process periodic sync timer. | Run `/cortext-consolidate` in chat, or configure background/periodic consolidation in **Cortext 记忆 → 设置**. |
| **External Session Import** | Strictly read-only importers for **Claude Code** (`~/.claude/projects/`), **DSH / dsh-tui** (`~/.dsh/sessions/`, multi-frame Zstd with `window_log_max(23)` and Windows lock detection), and **Codex** (`~/.codex/sessions/`). | Browse, preview, and import in **Cortext 记忆 → 会话导入** or via `agy-cortext import scan` / `import run`. |
| **Cross-Store Forget & Reset** | `agy-cortext forget` removes matching memories across Engram, handbooks, `rollout_summaries/`, and `state.db` with permanent `forgotten` tombstones; `agy-cortext reset` resets one scope while preserving tombstones by default. | Run `agy-cortext forget` or `agy-cortext reset --scope <scope> --yes [--keep-extensions]`. |
| **Sidebar Dashboard (`Cortext 记忆`)** | Native Antigravity sidebar panel (`open_cortext_dashboard`) with Overview, Dual-Layer Handbooks, External Session Import, and plain-language Settings tabs. | Click **Cortext 记忆** in Antigravity's left sidebar. |

---

## Compatibility & FAQ

**Q: Does `agy-cortext` conflict with `agy-dart`?**  
**No — zero conflict, and they are highly complementary.** `agy-cortext` handles **cross-session persistent memory** (handbooks + Engram recall), while `agy-dart` handles **in-session batched search, edits, and context filtering**. They use independent MCP server names (`agy-cortext-ui` / `cortext-engram` vs `agy-dart_*`), independent storage directories, and **non-overlapping `PreToolUse` matchers** (`call_mcp_tool|mcp_.*|engram.*|mem_.*|memory_(list|read|search)` vs `run_command|read_file|view_file`). `agy-cortext`'s `PostToolUse` hook even natively tracks memory recall heat for `agy-dart`'s `fast_read_slices` and `fast_batch_search` when invoked via `call_mcp_tool`.

**Q: Can I run upstream `agy-memory` at the same time?**  
**Please don't.** Although `agy-cortext` isolates its handbooks and `state.db` under `~/.agy-cortext/` with `AGY_CORTEXT_*` env vars, both plugins share `~/.engram/engram.db` by default so your existing real-time observations remain searchable. Disable or uninstall `agy-memory` before enabling `agy-cortext` — or set `ENGRAM_DATA_DIR` if you want a completely separate Engram database.

**Q: Where does my data live, and are secrets protected?**  
100% locally in `~/.agy-cortext/` and `~/.engram/engram.db` (zero telemetry). Common API keys, tokens, Bearer/Basic headers, URIs with credentials, PEM blocks, and `<private>...</private>` sections are redacted before hitting disk. Run `agy-cortext doctor --cwd .` anytime for a strictly read-only health check.

---

## Roadmap (Clean × Effortless × Multi-Agent)

- **Milestone 1 ✅ — Public Reproducible Benchmarks, Multi-Model E2E & Human-First UX** *(Done)*: 1,000-record & 10,000-row deterministic suite, isolated live E2E harness (`Gemini Neon (High)` & `Claude Opus 5.5 (High)`), pure-stdlib SVG charts, bilingual benchmark report, and redesigned READMEs.
- **Milestone 2 🔜 — Memory Conflict Detection & Correction Console**: Wire `mem_judge` / `mem_review` into an auditable supersede-chain workflow and dedicated review UI so stale or conflicting facts can be verified and corrected in one click.
- **Milestone 3 🔜 — Obsidian-Style Interactive Knowledge Graph & One-Click Vault Export**: Zero-dependency interactive graph inside **Cortext 记忆** plus one-click Markdown + wikilink Vault mirror export.
- **Milestone 4 🔜 — Multi-Client Bidirectional Memory Sync**: `client setup` flows for **Claude Code / Codex / Cursor / Antigravity** with unified project mapping and shared dual-layer handbooks.

---

## Release Highlights

<details open>
<summary><strong>v0.3.1</strong> — Reproducible benchmarks, Windows installer & core/UI/harness hardening</summary>

- **Milestone 1 Reproducible Benchmarks & README Overhaul**: 1,000-record 4-way deterministic suite (`memory-bench`) with Layer 6 hot-path benchmarks and automatic inline SQLite FTS5 fallback, isolated multi-model live E2E harness (`Gemini Neon (High)` & `Claude Opus 5.5 (High)`), pure-stdlib SVG charts, bilingual `docs/BENCHMARKS*.md`, and redesigned READMEs.
- **Installer, Core & UI Hardening**: Fixed single-entry Windows User `PATH` corruption in `scripts/install.ps1` + strict slug/tag/HTTPS checks; hardened Engram FTS5 `global` filtering and `updated_at` ranking, `overview.rs` offset clamping, handbook `git` isolation/timeouts and Engram-first deletion, external importer `git_branch` preservation, and Settings periodic-sync hidden-field save deadlock + clipboard fallback (25 Vitest UI tests, 0 vulnerabilities).
- **CI & Benchmark Reliability**: Hardened `memory-bench`, `benchmarks/live-e2e`, and `scripts/render_bench_charts.py`, and added cross-platform Python unit tests, SVG drift checks, and `memory-bench` release builds to CI.

</details>

<details>
<summary><strong>v0.3.0</strong> — In-process periodic sync, time windows & human-friendly Settings</summary>

- **In-process Periodic Sync & Optional Local Time Window**: Lightweight background scheduler inside `agy-cortext mcp-ui` (zero extra OS daemon) sweeps idle Antigravity and external sessions on a configurable interval (`1–10080` min) with an optional 24-hour local time window (daytime e.g. `09:00–23:00` or overnight e.g. `22:00–06:00`), strict read-only no-work short-circuiting, atomic SQLite multi-window deduplication (`try_claim_periodic_trigger`), and a one-click copyable Antigravity `/automation` prompt for Native mode.
- **Human-Friendly Settings Dashboard Overhaul**: Plain-language 30-second two-step guide ("Phase 1 extraction" vs "Phase 2 handbook consolidation"), rewritten Settings labels/hints, interval/window preset chips, and 24-hour time pickers (24 Vitest UI tests, 0 npm vulnerabilities).

</details>

<details>
<summary><strong>v0.2.1 – v0.1.0</strong> — Security hardening, 6-platform releases, <code>doctor</code> & Windows support</summary>

- **`v0.2.1`**: Unconditional `doctor` redaction of sensitive `env_overrides` (exempting `AGY_CORTEXT_PHASE1_GATEWAY_API_KEY_ENV`, case-insensitive on Windows), `resolve_redirect_target` fix for relative `Location` headers containing `://`, unified `gateway/ssrf.rs` + `http_client.rs` blocking rules, and `max_hours = 0` fix.
- **`v0.2.0`**: 6-architecture prebuilt releases (`windows`/`linux`/`darwin` × `x86_64`/`arm64`), pure-Rust `ureq 3` HTTP client with post-DNS IP pinning (`ValidatingResolver`) and redirect/downgrade checks, strictly read-only `agy-cortext doctor`, modularized core + 22 Vitest UI tests, and bilingual guides (`docs/USER_GUIDE*.md`, `docs/AI_GUIDE.md`).
- **`v0.1.1`**: Linux/macOS `scripts/install.sh`, ~42.5% slimmer release binaries (`lto = "thin"`, `strip = "symbols"`, `codegen-units = 1`, keeping `panic = "unwind"`), zero-config-I/O `PostToolUse` hot path, `assets/logo.svg`, and Node 24-native CI/Release.
- **`v0.1.0`**: First-class Windows support (`CREATE_NO_WINDOW`, move-aside `.old.<pid>` self-update, `scripts/install.ps1`), SSRF & Save-Before-Probe guards, pure-Rust safe archive extraction, expanded redaction, Phase 2 scope confinement, MCP UI 16 MiB framing + CSP + `postMessage` origin pinning, D1/D2/D3 data-integrity fixes, SQLite parameterized `LIKE` for short CJK, and 1 KiB rollout head reads.

</details>

Full version history is in [`CHANGELOG.md`](CHANGELOG.md).

---

## Configuration & Common Commands

Most settings are edited in **Cortext 记忆 → 设置** (saved atomically to `~/.agy-cortext/config.json`, no Antigravity restart needed). Common environment overrides:

```bash
# POSIX (bash/zsh) — on Windows PowerShell use $env:AGY_CORTEXT_... = "..."
export AGY_CORTEXT_AUTO_CONSOLIDATE=0                   # Disable automatic background consolidation
export AGY_CORTEXT_AUTO_CONSOLIDATE_COOLDOWN_MINUTES=60 # Override per-repo cooldown window
export AGY_CORTEXT_MIN_IDLE_MINUTES=10                  # Wait before consolidating recently active sessions
export AGY_CORTEXT_MAX_FAIL_COUNT=3                     # Max retries for failed Phase 1 sessions
export AGY_CORTEXT_PHASE2_GATEWAY_MODEL=<model-id>      # Override Phase 2 gateway model
export AGY_CORTEXT_PHASE2_REASONING_EFFORT=medium       # low | medium | high
export AGY_CORTEXT_AUTO_UPDATE=0                        # Disable background update checks
export AGY_CORTEXT_EXTERNAL_CLAUDE_ENABLED=1            # Enable ongoing Claude Code consolidation
export AGY_CORTEXT_EXTERNAL_DSH_ENABLED=1               # Enable ongoing DSH consolidation
export AGY_CORTEXT_EXTERNAL_CODEX_ENABLED=1             # Enable ongoing Codex consolidation
export ENGRAM_DATA_DIR=/custom/path                     # Optional isolated Engram DB directory
```

```bash
agy-cortext status --cwd .                                         # Repo ID, budgets, lease, notes & backlog
agy-cortext doctor --cwd . --probe-gateway                         # Read-only health check (+ optional gateway probe)
agy-cortext import scan --all-repos --days 30                      # Fast-scan Claude Code / DSH / Codex sessions
agy-cortext import run --source claude --days 30 --limit 20 --dry-run
agy-cortext consolidate auto --cwd .                               # Run headless gateway consolidation end-to-end
agy-cortext note add --slug <slug> --content "<note>"              # Add authoritative ad-hoc note (list, rm)
agy-cortext forget --query "<kw>" --dry-run                        # Preview cross-store removal & tombstones
agy-cortext reset --scope <global|<repo_id>> --yes --keep-extensions
agy-cortext gateway models                                         # List models from the configured gateway
agy-cortext update --check --target all                            # Check updates for agy-cortext and engram
agy-cortext update --target agy_cortext                            # Update agy-cortext (or --target engram | all)
```

---

## Credits & License

Licensed under [Apache License 2.0](LICENSE) — see [`NOTICE`](NOTICE) for full upstream attribution:

- Derived from [`sunstrikes/agy-memory`](https://github.com/sunstrikes/agy-memory) (`v0.2.0`, commit `5e9dc64`, Apache-2.0).
- Consolidation pipeline, storage engine, and local memory backend adapted from [`openai/codex`](https://github.com/openai/codex) ([`codex-rs/memories`](https://github.com/openai/codex/tree/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/memories) and [`codex-rs/ext/memories`](https://github.com/openai/codex/tree/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/ext/memories); see [`upstream/UPSTREAM_SYNC.md`](upstream/UPSTREAM_SYNC.md)).
