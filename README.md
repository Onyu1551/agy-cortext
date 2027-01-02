# agy-cortext

English | [简体中文](README.zh-CN.md) | [User Guide (For Humans)](docs/USER_GUIDE.md) | [AI Direct-Use Guide](docs/AI_GUIDE.md)

Security-hardened, cross-platform dual-layer persistent memory plugin for Antigravity (**Windows `x86_64` / `arm64`**, **macOS `arm64` / `x86_64`**, **Linux `x86_64` / `arm64`**). Derived from [`sunstrikes/agy-memory`](https://github.com/sunstrikes/agy-memory) (`v0.2.0`, Apache-2.0) and [`openai/codex`](https://github.com/openai/codex) (`codex-rs/memories/` + `codex-rs/ext/memories/`, Apache-2.0).

It automatically remembers decisions, bugfixes, and preferences across sessions, distills them into strictly validated Codex V2 Markdown handbooks under `~/.agy-cortext/`, and embeds a native Antigravity sidebar dashboard (**Cortext 记忆**) with zero extra daemon.

> **Start Here (Two Dedicated Guides):**
> - **For Humans:** Read [User Guide](docs/USER_GUIDE.md) ([简体中文版](docs/USER_GUIDE.zh-CN.md)) for a jargon-free walkthrough of how the two memory layers work, sidebar tabs, and daily chat tips.
> - **For AI Assistants (Hands-Free Setup):** Copy this prompt into Antigravity (or any AI coding agent) to have it install, configure, and run your first memory consolidation automatically:
>   ```text
>   Please read https://raw.githubusercontent.com/Onyu1551/agy-cortext/main/docs/AI_GUIDE.md and follow it to install, configure, and run the initial memory consolidation for agy-cortext on my machine.
>   ```

> **Shared Engram Compatibility Notice:** `agy-cortext` uses an isolated workspace directory (`~/.agy-cortext/`) and `AGY_CORTEXT_*` environment variables, so it does not collide with `agy-memory`'s handbooks or `state.db`. By default, it shares `~/.engram/engram.db` with Engram so existing real-time observations remain searchable; set `ENGRAM_DATA_DIR` if you prefer an isolated Engram database.

## Quick Install

Prebuilt GitHub Releases support 6 platforms — **Windows (`x86_64`, `arm64`)**, **Linux (`x86_64`, `arm64`)**, and **macOS (`arm64`, `x86_64`)** — all with `SHA256SUMS.txt` verification.

### Windows (`x86_64` & `arm64`, PowerShell)

#### Option A: One-Line Installer (Recommended)

Automatically detects `x86_64` (`AMD64`) or `arm64` (`ARM64`), downloads the matching `agy-cortext-windows-{x86_64,arm64}.zip` and `engram` Windows releases, verifies SHA-256 checksums, installs into `%LOCALAPPDATA%\agy-cortext\bin`, registers User `PATH` idempotently, and runs `agy plugin validate --strict` + `agy plugin install`:

```powershell
irm https://raw.githubusercontent.com/Onyu1551/agy-cortext/main/scripts/install.ps1 | iex
```

Or run the local script from a cloned checkout (supports `-FromSource`, `-SkipEngram`, `-Version v0.3.0`):

```powershell
git clone https://github.com/Onyu1551/agy-cortext.git
cd agy-cortext
powershell -ExecutionPolicy Bypass -File .\scripts\install.ps1 -FromSource
```

### Linux (`x86_64` & `arm64`) & macOS (`arm64` & `x86_64`)

#### Option A: One-Line Installer (Recommended)

Downloads the latest `agy-cortext` (`linux-x86_64`, `linux-arm64`, `darwin-arm64`, or `darwin-x86_64`) and `engram` releases over TLS 1.2+, verifies SHA-256 checksums, safely extracts archives, installs atomically into `~/.local/bin`, and runs `agy plugin validate --strict` + `agy plugin install`:

```bash
curl -fsSL https://raw.githubusercontent.com/Onyu1551/agy-cortext/main/scripts/install.sh | bash
```

Pass installer flags (such as `--skip-engram`, `--version v0.3.0`, or `--bin-dir ~/.local/bin`) with `bash -s --`:

```bash
curl -fsSL https://raw.githubusercontent.com/Onyu1551/agy-cortext/main/scripts/install.sh | bash -s -- --version v0.3.0
```

Or run the local script from a cloned checkout (supports `--from-source`, `--skip-engram`, `--version`, `--bin-dir`):

```bash
git clone https://github.com/Onyu1551/agy-cortext.git
cd agy-cortext
./scripts/install.sh --from-source
```

#### Option B: Build from Source Manually (All Platforms)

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

After installation, `agy plugin list` should show `agy-cortext` with `1 skill, 2 agents, 1 rule, 2 MCP servers, 1 hook`.

## What's New in `v0.3.0`

- **In-process Periodic Sync & Optional Local Time Window**: New lightweight background scheduler inside `agy-cortext mcp-ui` (zero extra OS daemon) that periodically sweeps idle Antigravity and external sessions on a configurable interval (`1–10080` min) with an optional 24-hour local time window (supporting both daytime e.g. `09:00–23:00` and overnight wrap-around e.g. `22:00–06:00`), strict read-only no-work short-circuiting, atomic SQLite multi-window deduplication (`try_claim_periodic_trigger`), and a one-click copyable Antigravity `/automation` scheduling prompt for Native mode.
- **Human-Friendly Settings Dashboard Overhaul**: Added a 30-second plain-language two-step guide ("Phase 1 extraction" vs "Phase 2 handbook consolidation"), rewrote Settings labels and hints for everyday clarity, and added interval/window preset chips and 24-hour time pickers (24 Vitest UI tests, 0 npm vulnerabilities).

## What's New in `v0.2.1`

- **`doctor` secret redaction & Windows env parity**: Unconditionally redacts opaque secrets in `env_overrides` / `invalid_env_overrides` by sensitive variable name (`KEY`/`TOKEN`/`SECRET`/`PASSWORD`/`PASSWD`/`AUTH`/`CREDENTIAL` or configured `gateway_api_key_env`), explicitly exempts `AGY_CORTEXT_PHASE1_GATEWAY_API_KEY_ENV`, and normalizes Windows env keys case-insensitively.
- **Redirect & SSRF alignment**: Fixed `resolve_redirect_target` handling of relative `Location` headers containing `://` in query/path/fragment (e.g. `/auth?next=https://example.com`); unified `gateway/ssrf.rs` with `http_client.rs` to block `100.100.100.200`, `0.0.0.0/8`, and NAT64/IPv4-compatible metadata/loopback bypasses while keeping loopback (`localhost.`, `127.0.0.2`) and RFC1918/ULA LAN gateways working.
- **Auto-consolidate `max_hours = 0` fix**: Setting `max_hours = 0` now properly disables time-based auto-consolidation triggers while retaining session-count (`min_sessions`) triggers.

## What's New in `v0.2.0`

- **6-architecture prebuilt releases & installers**: Expanded GitHub Releases, self-updater (`updater.rs`), `scripts/install.sh`, and `scripts/install.ps1` from 3 to 6 platforms — **Windows (`x86_64`, `arm64`)**, **Linux (`x86_64`, `arm64`)**, and **macOS (`arm64`, `x86_64`)**.
- **Pure-Rust HTTP client & post-DNS SSRF hardening**: Replaced runtime `curl` subprocesses with `ureq 3` (`rustls` + `ring` + OS `platform-verifier`) featuring `ValidatingResolver` post-DNS IP pinning, DNS rebinding guards, manual redirect/downgrade inspection, and cross-origin credential header stripping.
- **Strictly read-only self-diagnosis (`agy-cortext doctor`)**: Added `agy-cortext doctor [--cwd <path>] [--json] [--probe-gateway]` to inspect `engram`, Git repository integrity, `state.db` health & leases, redacted `config.json`/env overrides, dual-layer summary budgets, and optional SSRF-guarded gateway connectivity.
- **Modularized core, frontend Vitest suite & bilingual guides**: Split monolithic CLI modules into `gateway/`, `ui_backend/`, and `consolidate/` submodules; added 22 Vitest + `happy-dom` UI unit tests (security, XSS, origin pinning, Save-Before-Probe, UI guards) wired into CI and Release; added `docs/USER_GUIDE.md`, `docs/USER_GUIDE.zh-CN.md`, and `docs/AI_GUIDE.md`.

## What's New in `v0.1.1`

- **Linux & macOS one-line installer (`scripts/install.sh`)**: TLS 1.2+ downloads, SHA-256 verification, safe `tar.gz` extraction (blocking path traversal, absolute paths, symlinks, and hardlinks), atomic install into `~/.local/bin`, and `--from-source` / `--skip-engram` / `--version` / `--bin-dir` flags.
- **Slimmer release binaries (~42.5% smaller)**: Enabled `[profile.release]` `lto = "thin"`, `strip = "symbols"`, and `codegen-units = 1` (keeping `panic = "unwind"` for RAII rollback guards and `catch_unwind`).
- **Faster `PostToolUse` hook hot path**: Zero `config.json` disk I/O on tracked tool calls via `Ctx::from_env_without_config()` and early short-circuiting for subagents, failed calls, and untracked tools.
- **Branded plugin icon & Node 24-native CI/Release**: Added `assets/logo.svg` (packaged in all release archives and synced by self-updates) and upgraded GitHub Actions to Node 24-native majors with 0 deprecation warnings.

## What's New in `v0.1.0`

- **First-class Windows support**: `USERPROFILE` / `HOMEDRIVE+HOMEPATH` resolution, `std::env::split_paths` brain dir lists, `file:///C:/` and UNC URI parsing, `CREATE_NO_WINDOW` / detached subprocess flags, Windows move-aside `.old.<pid>` self-update with startup sweep, `%LOCALAPPDATA%\agy-cortext\bin` default install layout, and `scripts/install.ps1`.
- **Security hardening**:
  - Gateway SSRF & env-exfiltration guard (`probe_gateway_authorized` blocks metadata/link-local IPs, embedded URL credentials, and unsaved remote env-var probes; Save-Before-Probe UX in Config).
  - Pure-Rust safe archive extraction (`flate2` + `tar` + `zip`) rejecting Zip Slip, symlinks, hardlinks, Windows reserved names, NTFS ADS, and decompression bombs (`128 MiB` cap), with `--proto =https --tlsv1.2` enforcement.
  - Expanded secret redaction covering `SNAKE_CASE` & JSON-escaped assignments, universal URI basic auth, `Authorization: Basic`, PEM headers, and linear depth-counting `<private>` / `<agy-cortext-context>` / `<agy-memory-context>` stripping.
  - Phase 2 tool scope confinement (`LocalMemoriesBackend::with_allowed_prefixes`), per-turn tool-call caps (`<= 8`), token budget caps, batch-scoped `superseded_topics` filtering, and opaque per-run lease tokens.
  - MCP UI 16 MiB bounded framing, panic-safe off-thread workers, CSP `<meta>`, `postMessage` origin pinning, `</script` escaping, and `--*` CSS custom-property sanitization.
- **Data-integrity & reliability fixes**:
  - **D1**: `SessionStart` short-circuits on `in_flight || in_cooldown` and uses read-only git status checks so `phase2_workspace_diff.md` is never deleted mid-run.
  - **D2**: `reset` preserves `forgotten` tombstones by default (opt-in `--purge-tombstones`); `forget` deletes Engram entries first before touching local metadata.
  - **D3**: UI `reset_scope` rejects wildcard `"all"` and defaults `keep_extensions = true`.
  - **Performance**: Lean `PostToolUse` stdin parsing (skips DOM allocation of huge `toolResponse`), short workspace locks released during multi-minute LLM HTTP turns, SQLite parameterized `LIKE` search for short CJK queries, FTS5 `sort_by` support, and 1 KiB head reads for rollout lists.

## Features & Usage

| Feature | What it does | How to use |
|---|---|---|
| **Auto Save & Recall** | Saves bugfixes, architecture decisions, and preferences locally in Engram (`cortext-engram` MCP server) and injects `<agy-cortext-context>` at session start. | Works automatically during normal Antigravity chats. |
| **Dual-Layer Codex V2** | Maintains `~/.agy-cortext/global/` and `projects/<repo_id>/` (`memory_summary.md` + `rollout_summaries/`) with `< 10,000` B strict summary caps, CJK-calibrated token estimation, and summary-cited retention windows (`project`: 90d cited / 30d uncited; `global`: 365d cited / 180d uncited). | Loaded automatically at session start; inspect read-only handbooks and Git history in **Cortext 记忆**. |
| **Dedicated Memory MCP Tools** | Exposes `memory_list`, `memory_read`, `memory_search`, and `memory_add_note` on `agy-cortext-ui`, recording recall heat automatically while keeping generated handbooks read-only. | Invoked automatically by agents when rollout detail or ad-hoc notes are needed. |
| **Manual & Auto Consolidation** | Distills eligible sessions into multi-scope summaries + rollouts and syncs back to Engram. Supports Antigravity native subagents or direct HTTP LLM gateways (`openai_responses`, `anthropic_messages`, `openai_chat`). | Run `/cortext-consolidate` in chat, or configure background gateway consolidation in **Cortext 记忆 → 设置**. |
| **External Session Import** | Strictly read-only importers for **Claude Code** (`~/.claude/projects/`), **DSH / dsh-tui** (`~/.dsh/sessions/`, multi-frame Zstd with `window_log_max(23)` and Windows lock detection), and **Codex** (`~/.codex/sessions/`). | Browse, preview, and import in **Cortext 记忆 → 会话导入** or via `agy-cortext import scan` / `import run`. |
| **Cross-Store Forget & Reset** | `agy-cortext forget` removes matching memories across Engram, handbooks, `rollout_summaries/`, and `state.db` with permanent `forgotten` tombstones; `agy-cortext reset` resets one scope while preserving tombstones by default. | Run `agy-cortext forget` or `agy-cortext reset --scope <scope> --yes [--keep-extensions]`. |
| **Sidebar Dashboard (`Cortext 记忆`)** | Native Antigravity sidebar panel (`open_cortext_dashboard`) with Overview, Dual-Layer Handbooks, External Session Import, and Settings tabs. | Click **Cortext 记忆** in Antigravity's left sidebar. |

## Configuration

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

## Common Commands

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

## Credits & License

Licensed under [Apache License 2.0](LICENSE) — see [`NOTICE`](NOTICE) for full upstream attribution:

- Derived from [`sunstrikes/agy-memory`](https://github.com/sunstrikes/agy-memory) (`v0.2.0`, commit `5e9dc64`, Apache-2.0).
- Consolidation pipeline, storage engine, and local memory backend adapted from [`openai/codex`](https://github.com/openai/codex) ([`codex-rs/memories`](https://github.com/openai/codex/tree/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/memories) and [`codex-rs/ext/memories`](https://github.com/openai/codex/tree/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/ext/memories); see [`upstream/UPSTREAM_SYNC.md`](upstream/UPSTREAM_SYNC.md)).
