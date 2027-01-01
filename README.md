# agy-cortext

English | [简体中文](README.zh-CN.md)

Security-hardened, cross-platform dual-layer persistent memory plugin for Antigravity (**Windows `x86_64`**, **macOS `arm64`**, **Linux `x86_64`**). Derived from [`sunstrikes/agy-memory`](https://github.com/sunstrikes/agy-memory) (`v0.2.0`, Apache-2.0) and [`openai/codex`](https://github.com/openai/codex) (`codex-rs/memories/` + `codex-rs/ext/memories/`, Apache-2.0).

It automatically remembers decisions, bugfixes, and preferences across sessions, distills them into strictly validated Codex V2 Markdown handbooks under `~/.agy-cortext/`, and embeds a native Antigravity sidebar dashboard (**Cortext 记忆**) with zero extra daemon.

> **Shared Engram Compatibility Notice:** `agy-cortext` uses an isolated workspace directory (`~/.agy-cortext/`) and `AGY_CORTEXT_*` environment variables, so it does not collide with `agy-memory`'s handbooks or `state.db`. By default, it shares `~/.engram/engram.db` with Engram so existing real-time observations remain searchable; set `ENGRAM_DATA_DIR` if you prefer an isolated Engram database.

## Quick Install

Prebuilt GitHub Releases support **Windows `x86_64`**, **Linux `x86_64`**, and **macOS `arm64`** with `SHA256SUMS.txt` verification.

### Windows (`x86_64`, PowerShell)

#### Option A: One-Line Installer (Recommended)

Downloads the latest `agy-cortext-windows-x86_64.zip` and `engram` Windows releases, verifies SHA-256 checksums, installs into `%LOCALAPPDATA%\agy-cortext\bin`, registers User `PATH` idempotently, and runs `agy plugin validate --strict` + `agy plugin install`:

```powershell
irm https://raw.githubusercontent.com/Onyu1551/agy-cortext/main/scripts/install.ps1 | iex
```

Or run the local script from a cloned checkout (supports `-FromSource`, `-SkipEngram`, `-Version v0.1.0`):

```powershell
git clone https://github.com/Onyu1551/agy-cortext.git
cd agy-cortext
powershell -ExecutionPolicy Bypass -File .\scripts\install.ps1 -FromSource
```

### Linux (`x86_64`) & macOS (`arm64`)

#### Option A: Prebuilt Release Script

```bash
set -euo pipefail
OS="$(uname -s)"; ARCH="$(uname -m)"
case "${OS}/${ARCH}" in
  Linux/x86_64) AGY_TARGET="linux-x86_64"; ENGRAM_SUFFIX="linux_amd64.tar.gz" ;;
  Darwin/arm64) AGY_TARGET="darwin-arm64"; ENGRAM_SUFFIX="darwin_arm64.tar.gz" ;;
  *) echo "Unsupported prebuilt target: ${OS}/${ARCH}"; exit 1 ;;
esac

TMP="$(mktemp -d)"; trap 'rm -rf "$TMP"' EXIT
BIN_DIR="${HOME}/.local/bin"
mkdir -p "${BIN_DIR}"

sha256_check() {
  local actual
  if command -v sha256sum >/dev/null 2>&1; then
    actual="$(sha256sum "$1" | awk '{print $1}')"
  else
    actual="$(shasum -a 256 "$1" | awk '{print $1}')"
  fi
  [ "$actual" = "$2" ] || { echo "SHA-256 mismatch for $1"; exit 1; }
}

fetch_asset() {
  local repo="$1" match="$2" out="$3" name url
  read -r name url <<<"$(curl -fsSL "https://api.github.com/repos/${repo}/releases/latest" | python3 -c '
import json, sys
m = sys.argv[1].lower()
for a in json.load(sys.stdin).get("assets", []):
    if a["name"].lower().endswith(m) or a["name"].lower() == m:
        print(a["name"], a["browser_download_url"]); break
' "$match")"
  [ -n "$name" ] || { echo "Missing asset $match in $repo"; exit 1; }
  curl -fsSL -o "${out}/${name}" "$url"
  echo "$name"
}

ENGRAM_TAR="$(fetch_asset Gentleman-Programming/engram "$ENGRAM_SUFFIX" "$TMP")"
ENGRAM_SUMS="$(fetch_asset Gentleman-Programming/engram "checksums.txt" "$TMP")"
sha256_check "${TMP}/${ENGRAM_TAR}" "$(awk -v f="$ENGRAM_TAR" '$2==f || $2=="*"f {print $1; exit}' "${TMP}/${ENGRAM_SUMS}")"
mkdir -p "${TMP}/engram" && tar -xzf "${TMP}/${ENGRAM_TAR}" -C "${TMP}/engram"
install -m 0755 "$(find "${TMP}/engram" -type f -name engram | head -n1)" "${BIN_DIR}/engram"

AGY_TAR="$(fetch_asset Onyu1551/agy-cortext "agy-cortext-${AGY_TARGET}.tar.gz" "$TMP")"
AGY_SUMS="$(fetch_asset Onyu1551/agy-cortext "SHA256SUMS.txt" "$TMP")"
sha256_check "${TMP}/${AGY_TAR}" "$(awk -v f="$AGY_TAR" '$2==f || $2=="*"f {print $1; exit}' "${TMP}/${AGY_SUMS}")"
mkdir -p "${TMP}/agy" && tar -xzf "${TMP}/${AGY_TAR}" -C "${TMP}/agy"
install -m 0755 "${TMP}/agy/bin/agy-cortext" "${BIN_DIR}/agy-cortext"

# Ensure ~/.local/bin is on PATH (and optionally symlink into /usr/local/bin if Antigravity does not inherit ~/.local/bin)
export PATH="${BIN_DIR}:${PATH}"
agy plugin validate --strict "${TMP}/agy/plugin"
agy plugin install "${TMP}/agy/plugin"
engram version && agy-cortext --version && agy plugin list
```

#### Option B: Build from Source (All Platforms)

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
