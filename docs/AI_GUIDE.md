# `agy-cortext` AI Agent Direct-Use Guide (Setup, Configuration & Operations)

> **Audience:** AI coding assistants (Antigravity, Claude Code, Codex, etc.) executing installation, onboarding configuration, initial memory consolidation, or ongoing memory operations on a user's machine.
> **Human guide:** For plain-language human instructions, see [USER_GUIDE.md](USER_GUIDE.md) / [USER_GUIDE.zh-CN.md](USER_GUIDE.zh-CN.md).

## Execution Contract

1. Reply in the **user's language** (Chinese if the user speaks Chinese, English otherwise) and keep explanations jargon-free unless asked for technical details.
2. **Never invent user preferences** for model backend, auto-consolidation frequency, or destructive actions (`reset`, `forget`, uninstalling conflicting plugins). Ask once, concisely.
3. **Never write raw API keys/secrets** into `~/.agy-cortext/config.json`, Engram, or chat output. `gateway_api_key_env` stores an **environment variable name** only (e.g. `"OPENAI_API_KEY"`), never the secret value.
4. **Never directly edit** generated `~/.agy-cortext/.../memory_summary.md` files outside Phase 2 consolidation. Record user additions/corrections via `memory_add_note` (MCP) or `agy-cortext note add`.
5. **Verify every step with fresh command output** before claiming success.

---

## Phase 0: Pre-flight Audit (Read-Only)

Run a read-only check to inspect OS/arch, installed binaries, Antigravity plugins (especially conflicting `agy-memory`), existing data dirs, and backlog.

### Windows (PowerShell 5.1+ — do not use `&&`)

```powershell
$userPath = [Environment]::GetEnvironmentVariable("Path", "User")
if ($userPath) { $env:PATH = "$userPath;$env:PATH" }

[PSCustomObject]@{
  Arch           = $env:PROCESSOR_ARCHITECTURE
  AgyCli         = (Get-Command agy -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source)
  AgyCortext     = (Get-Command agy-cortext -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source)
  Engram         = (Get-Command engram -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source)
  ConfigExists   = (Test-Path "$env:USERPROFILE\.agy-cortext\config.json")
  EngramDbExists = (Test-Path "$env:USERPROFILE\.engram\engram.db")
} | Format-List

if (Get-Command agy -ErrorAction SilentlyContinue) { agy plugin list }
if (Get-Command agy-cortext -ErrorAction SilentlyContinue) { agy-cortext status --cwd . }
```

### Linux & macOS (bash)

```bash
export PATH="${HOME}/.local/bin:${PATH}"
uname -sm
command -v agy || echo "agy: missing"
command -v agy-cortext || echo "agy-cortext: missing"
command -v engram || echo "engram: missing"
test -f "${HOME}/.agy-cortext/config.json" && echo "config.json: exists" || echo "config.json: missing"
test -f "${HOME}/.engram/engram.db" && echo "engram.db: exists" || echo "engram.db: missing"
command -v agy >/dev/null 2>&1 && agy plugin list
command -v agy-cortext >/dev/null 2>&1 && agy-cortext status --cwd .
```

### Conflict Gate

- If `agy plugin list` shows **`agy-memory` enabled**, **STOP and inform the user**: `agy-cortext` and `agy-memory` share `~/.engram/engram.db` by default and must not run concurrently. Ask the user whether to disable/uninstall `agy-memory` first (or set `ENGRAM_DATA_DIR` to isolate Engram).

---

## Phase 1: Install (Skip If Already Installed & Current)

### Supported Prebuilt Targets
- Windows `x86_64` (`AMD64`): `scripts/install.ps1`
- Linux `x86_64` & macOS `arm64`: `scripts/install.sh`
- Other architectures (`linux-arm64`, `darwin-x86_64`, `windows-arm64`): clone repo and pass `-FromSource` (Windows) or `--from-source` (Unix).

### Run Installer

- **Windows (PowerShell)**:
  - From local repo checkout (preferred if cloned):
    ```powershell
    powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\install.ps1
    ```
  - Or directly from GitHub:
    ```powershell
    irm https://raw.githubusercontent.com/Onyu1551/agy-cortext/main/scripts/install.ps1 | iex
    ```
  - Immediately refresh User `PATH` in the current shell before verification:
    ```powershell
    $env:PATH = "$([Environment]::GetEnvironmentVariable('Path','User'));$env:PATH"
    ```

- **Linux / macOS (bash)**:
  - From local repo checkout: `./scripts/install.sh`
  - Or directly from GitHub: `curl -fsSL https://raw.githubusercontent.com/Onyu1551/agy-cortext/main/scripts/install.sh | bash`
  - Refresh `PATH`: `export PATH="${HOME}/.local/bin:${PATH}"`

### Post-Install Verification

Run and confirm exit code `0`:
1. `agy-cortext --version`
2. `engram version`
3. `agy plugin list` → confirm `agy-cortext (enabled, <version>)` with `1 skill, 2 agents, 1 rule, 2 MCP servers, 1 hook`
4. `agy plugin validate --strict <installed_plugin_dir>` → confirm `Validation passed` (0 warnings)
5. `agy-cortext doctor --cwd <workspace> --json` → confirm `ok == true` (`summary.fail == 0`; warnings on uninitialized `state.db` / `memory_summary.md` are normal before first consolidation)
6. `agy-cortext status --cwd <workspace>`

### Restart Gate (Fresh Install Only)

If `agy-cortext` was **just installed in this session**, its MCP servers (`agy-cortext-ui`, `cortext-engram`) and hooks are not loaded into the running Antigravity process yet.
- You may either write `~/.agy-cortext/config.json` first (Phase 2–3) and then ask the user to **restart Antigravity once** before Phase 4 (initial consolidation + `open_cortext_dashboard`), **or** ask them to restart now and reply "continue" to finish configuration & consolidation.
- If `agy-cortext_cortext-engram` MCP is already loaded, verify health with `mem_doctor` (`summary.errors == 0`).

---

## Phase 2: Gather User Preferences (Ask Once — 3 Questions)

Check `agy-cortext status --cwd <workspace>` (for backlog count and detected `claude_code` / `dsh` / `codex` external sources) and any workspace rules for local gateways, then ask the user **3 concise multiple-choice questions** (use `ask_question` tool if available):

1. **Consolidation backend (整理模式)**:
   - **(Recommended) Native Antigravity Mode**: zero extra setup, uses Antigravity's built-in lightweight models (`Gemini Helium (Low)` / `Gemini Helium (Medium)`).
   - **Local HTTP LLM Gateway** (if a local OpenAI/Anthropic-compatible proxy exists, e.g. `http://127.0.0.1:<port>`): headless background consolidation with no API key required for loopback.
   - **Remote HTTPS LLM Gateway**: ask for base URL, protocol (`openai_responses` | `anthropic_messages` | `openai_chat`), model ID, and the **env var name** holding the API key.
2. **Auto-consolidation frequency (自动整理频率)**:
   - **(Recommended) Balanced default**: enabled, `min_sessions: 5`, `max_hours: 24`, `cooldown_minutes: 60`.
   - **Manual only**: `enabled: false` (runs only on `/cortext-consolidate` or dashboard click).
   - **More frequent**: enabled, `min_sessions: 3`, `max_hours: 12`, `cooldown_minutes: 30`.
3. **Initial consolidation & external sessions (首次整理与外部会话)**:
   - **(Recommended) Run initial consolidation now** (if `Backlog > 0`) and open the **Cortext 记忆** dashboard.
   - **Save config only & open dashboard** (wait for future sessions to trigger automatically).
   - **Also enable ongoing tracking for detected external sources** (`claude_code` / `dsh` / `codex`) before running consolidation.

---

## Phase 3: Write `~/.agy-cortext/config.json` (Schema v1)

Configuration precedence is strictly: `AGY_CORTEXT_* env vars > ~/.agy-cortext/config.json > compiled defaults`.

### Template A — Native Antigravity Mode (Recommended Default)

```json
{
  "version": 1,
  "auto_consolidate": {
    "enabled": true,
    "model": "Gemini Helium (Low)",
    "min_sessions": 5,
    "max_hours": 24,
    "cooldown_minutes": 60,
    "min_idle_minutes": 10,
    "max_fail_count": 3
  },
  "manual_consolidate": {
    "model": "Gemini Helium (Medium)"
  },
  "phase1": {
    "backend": "native",
    "native_model": "Gemini Helium (Low)",
    "gateway_url": "http://127.0.0.1:8241",
    "gateway_model": "",
    "gateway_protocol": "openai_responses",
    "gateway_api_key_env": "",
    "disable_thinking": true,
    "concurrency": 6,
    "fallback_to_native": true
  },
  "phase2": {
    "gateway_model": "",
    "gateway_protocol": "",
    "disable_thinking": false,
    "reasoning_effort": "medium"
  },
  "update": {
    "auto_enabled": true,
    "channel": "stable",
    "check_interval_hours": 24
  },
  "external_sources": {
    "claude_code": { "enabled": false, "roots": [] },
    "dsh": { "enabled": false, "roots": [] },
    "codex": { "enabled": false, "roots": [], "include_archived": false }
  }
}
```

### Template B — Local Loopback Gateway (`127.0.0.1` / `localhost`)

Start from Template A and update `phase1` / `phase2`:
- `phase1.backend`: `"gateway"`
- `phase1.gateway_url`: `"http://127.0.0.1:<port>"` (trailing `/v1` is auto-stripped by `normalize_gateway_base`; never embed `user:pass@`)
- `phase1.gateway_protocol`: `"openai_chat"` | `"openai_responses"` | `"anthropic_messages"`
- `phase1.gateway_model`: exact model ID verbatim from `GET <url>/v1/models`
- `phase1.gateway_api_key_env`: `""` (empty is allowed for loopback gateways)
- `phase2.gateway_model`: `""` (inherits `phase1.gateway_model`) or a stronger model ID

### Template C — Remote HTTPS Gateway

Same as Template B, except:
- `phase1.gateway_url`: `"https://<host>"` (metadata `169.254.0.0/16` & link-local `fe80::/10` are always blocked)
- `phase1.gateway_api_key_env`: `"<ENV_VAR_NAME>"` (e.g. `"OPENAI_API_KEY"` — valid identifier `[A-Za-z_][A-Za-z0-9_]*`; **NEVER** put the raw key here!)

### Validate Saved Config

1. Run `agy-cortext status --cwd <workspace>` and confirm the printed `Phase 1`, `Phase 2`, `Models`, `Auto-consolidate`, and `External sources` lines match the user's choices.
2. If `phase1.backend == "gateway"`, run **after saving `config.json`**:
   ```bash
   agy-cortext gateway models
   agy-cortext doctor --cwd <workspace> --probe-gateway --json
   ```
   Confirm the chosen `gateway_model` appears verbatim in the returned model list (or falls back cleanly when `/v1/models` is unsupported) and `doctor` reports `ok == true` (`--probe-gateway` enforces the same `probe_gateway_authorized` SSRF & save-before-probe guard as the dashboard).

---

## Phase 4: Initial Consolidation & Dashboard Launch

Only run if the user opted into initial consolidation and `Backlog > 0` (if `Backlog == 0`, report that there are no pending sessions yet and skip to opening the dashboard).

### Path A — Native Mode (`phase1.backend == "native"`)

Follow `skills/cortext-consolidate/SKILL.md` strictly:
1. **Prepare**:
   ```bash
   agy-cortext consolidate prepare --cwd <workspace> --days 7 --limit 20 --current-conversation <conversation_id>
   ```
   If `"nothing_to_do": true`, stop and report.
2. **Phase 1 Extraction**:
   Dispatch pre-bundled stripped subagents `TypeName="agy-cortext-phase1-extractor"` with `Model=<models.phase1>` (parallel batches of 3–5). Never copy transcript content into `Prompt`; tell each subagent to read its staged `<input_path>` in one `read_file` call and return strict JSON via `send_message`. Merge all unit objects into a JSON array at `<phase1_results_path>`.
3. **Apply Phase 1**:
   ```bash
   agy-cortext consolidate apply-phase1 --run-id <run_id> --input <phase1_results_path>
   ```
4. **Phase 2 Consolidation**:
   Dispatch **one** pre-bundled stripped subagent `TypeName="agy-cortext-phase2-consolidator"` with `Model=<models.manual>` to read `<phase2_prompt_path>`, `<diff_path>`, and `extensions/`, write/update `global/memory_summary.md` and every dirty `projects/<repo_id>/memory_summary.md` (line 1 `v1`, all 4 headings, `< 10,000` B, `global` ≤ 1000 tok / 3500 chars, `project` ≤ 1500 tok / 5200 chars, valid disk citations), and run:
   ```bash
   agy-cortext consolidate validate --run-id <run_id>
   ```
   Confirm `"valid": true`.
5. **Finalize**:
   ```bash
   agy-cortext consolidate finalize --run-id <run_id>
   ```
   On unrecoverable error mid-run, release the lease cleanly with:
   ```bash
   agy-cortext consolidate fail --run-id <run_id> --reason "<short error>"
   ```

### Path B — Gateway Mode (`phase1.backend == "gateway"`)

Run headless end-to-end consolidation directly:
```bash
agy-cortext consolidate auto --cwd <workspace> --current-conversation <conversation_id>
```

### Final Verification & Dashboard

1. Run `agy-cortext status --cwd <workspace>` and confirm:
   - `Backlog: 0` (or reduced as expected), `in_flight: false`, `Failed sessions: 0`
   - `global/memory_summary.md` and `projects/<repo_id>/memory_summary.md` exist within budget
   - `Engram` observation count reflects synced items
2. Call MCP tool `open_cortext_dashboard` on server `agy-cortext-ui` (if the MCP server is live in this session) to open the **Cortext 记忆** panel for the user.
3. Give the user a concise plain-language summary: config saved, `run_id`, counts (`extracted` / `noop` / `failed`), `commit_sha`, `engram_synced`, 2–4 highlights of what was remembered, and 3 short daily-usage tips (normal chatting is automatic, "Remember / Forget ..." for explicit control, `/cortext-consolidate` for manual refresh).

---

## Phase 5: Ongoing AI Operations Quick Reference

### Critical Identifier Distinction (Never Swap)

| Identifier | Format / Source | Used Where |
|---|---|---|
| **Repo ID** | `<repo_slug>__<hash8>` (from `<agy-cortext-context>` or `agy-cortext repo-id --cwd <cwd>`) | `~/.agy-cortext/projects/<repo_id>/`, `agy-cortext reset --scope <repo_id>` |
| **Engram project** | Lowercased git remote repo name or dir basename (from `mem_session_start` or `mem_current_project`) | `cortext-engram` MCP `project` argument (**never pass Repo ID here**) |

### MCP Tools Reference

- **`agy-cortext-ui`** (curated handbooks, notes, dashboard):
  - `open_cortext_dashboard` — open full-page **Cortext 记忆** UI
  - `memory_list` / `memory_read` / `memory_search` — progressively inspect handbooks and `rollout_summaries/` (automatically records recall heat)
  - `memory_add_note` — write authoritative user preference/correction into `extensions/ad_hoc/notes/`
- **`cortext-engram`** (real-time SQLite FTS5 cold & hot recall):
  - `mem_session_start(id=<conversation_id>, directory=<cwd>)` — bind once before first mid-session save
  - `mem_save` — save durable `bugfix`, `decision`, `architecture`, `pattern`, `config`, `discovery`, or `learning` (use `scope: "personal"` only for cross-repo preferences; use stable `topic_key` to update in place)
  - `mem_search` → `mem_timeline` → `mem_get_observation` — 3-step cold recall
  - `mem_doctor` / `mem_stats` — read-only health diagnostics and counts

### CLI Command Quick Reference

| Task | Command |
|---|---|
| Run read-only self-diagnostics (`engram`, `git`, `state.db`, `config`, handbooks, optional SSRF-guarded gateway probe) | `agy-cortext doctor [--cwd <dir>] [--json] [--probe-gateway]` |
| Inspect status, Repo ID, budgets, backlog, lease | `agy-cortext status --cwd <dir> [--json]` |
| Print canonical Repo ID | `agy-cortext repo-id --cwd <dir> [--json]` |
| Probe saved gateway `/v1/models` | `agy-cortext gateway models [--url <url>] [--api-key-env <ENV>]` |
| Manage authoritative ad-hoc notes | `agy-cortext note add --slug <slug> --content "<text>"` / `note list` / `note rm <file>` |
| Scan external sessions (zero LLM cost) | `agy-cortext import scan --all-repos --days 30 [--source claude\|dsh\|codex\|all] [--json]` |
| Import external sessions | `agy-cortext import run --source <src> --days 30 --limit 20 [--dry-run] [--prepare-only]` |
| Cross-store forget (permanent tombstone) | `agy-cortext forget (--session <id> \| --topic <key> \| --query "<kw>") [--dry-run]` |
| Reset a scope (confirm with user first!) | `agy-cortext reset --scope <global\|<repo_id>\|all> --yes [--keep-extensions] [--purge-tombstones]` |
| Check or apply self-updates | `agy-cortext update --check --target all` / `agy-cortext update --target all` |

### Hard Safety Invariants

1. **Read-only handbooks**: Never hand-edit `memory_summary.md` outside Phase 2 consolidation; use `memory_add_note` / `agy-cortext note add`.
2. **Destructive operations require explicit consent**: Always run `agy-cortext forget ... --dry-run` first or confirm with the user before `forget` or `reset --yes`. Never pass `--purge-tombstones` unless the user explicitly wants forgotten sessions re-extractable.
3. **Zero secret leakage**: Never store raw API keys, passwords, tokens, or `<private>` blocks in `config.json`, Engram, or ad-hoc notes.
4. **Response hygiene**: Answer users in plain prose; never emit internal `<oai-mem-citation>`, `<citation_entries>`, or memory metadata tags.
