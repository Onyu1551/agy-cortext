# `agy-cortext` User Guide (For Humans)

English | [简体中文](USER_GUIDE.zh-CN.md) | [AI Direct-Use Setup & Operations Guide](AI_GUIDE.md)

This guide is written for **everyday human users** — no Rust internals or flag walls, just **how it works, the fastest way to set it up, and how to use it day-to-day**.

---

## 1. The 30-Second Mental Model

Think of `agy-cortext` as **two local notebooks** for your AI assistant (zero extra background daemon, 100% local storage):

1. **Real-Time Sticky Notes (Engram)**
   During normal chats, architecture decisions, bugfixes, repo conventions, and preferences are saved into `~/.engram/engram.db` so they stay searchable across sessions.
2. **Periodically Distilled Handbooks (Codex V2 Dual-Layer)**
   As conversations accumulate, `agy-cortext` distills them into two strictly size-capped Markdown handbooks under `~/.agy-cortext/`:
   - **Global Handbook (`global/`)**: Cross-project host environment, local toolchain paths, and personal preferences.
   - **Project Handbook (`projects/<repo_id>/`)**: Repository-specific architecture, debugging lessons, and past decisions.

Every time you start a new chat, Antigravity automatically injects both handbooks as context — **so you never have to re-explain your machine, habits, or project history**.

---

## 2. Easiest Setup: Let Your AI Do Everything (Recommended)

If you don't want to run commands or edit JSON yourself, copy and send this single prompt to Antigravity (or any AI coding assistant). It will check your environment, install everything, ask you 3 short preference questions, write the config, and run your first consolidation:

```text
Please read https://raw.githubusercontent.com/Onyu1551/agy-cortext/main/docs/AI_GUIDE.md and follow it to install, configure, and run the initial memory consolidation for agy-cortext on my machine.
```

> If you already cloned this repository locally, you can simply say: `Read docs/AI_GUIDE.md and set up agy-cortext for me.`

---

## 3. Manual Quick Install (~1 Minute)

### Windows (`x86_64` & `arm64`, PowerShell)

```powershell
irm https://raw.githubusercontent.com/Onyu1551/agy-cortext/main/scripts/install.ps1 | iex
```

### Linux (`x86_64` & `arm64`) & macOS (`arm64` & `x86_64`)

```bash
curl -fsSL https://raw.githubusercontent.com/Onyu1551/agy-cortext/main/scripts/install.sh | bash
```

> The installer downloads `agy-cortext` and `engram`, verifies SHA-256 checksums, updates your `PATH`, and registers the Antigravity plugin.
>
> **Most important step after installing: restart Antigravity once.**
> Restarting loads the updated `PATH`, starts the MCP memory servers, and mounts the **Cortext 记忆** sidebar panel.

---

## 4. 5-Minute First-Time Setup & Initial Consolidation

After restarting Antigravity, open **Cortext 记忆** from the left sidebar (or ask in chat: `Open the Cortext memory dashboard`).

### Step 1: Pick a Consolidation Backend (Default Works Out of the Box)

| Mode | Best for | Extra setup needed | How it works |
|---|---|---|---|
| **Native Antigravity Mode (Recommended Default)** | Most users | **None** — works immediately | Uses Antigravity's built-in lightweight models (`Gemini Helium (Low/Medium)`) to distill handbooks |
| **HTTP LLM Gateway Mode** | Users running a local OpenAI/Anthropic-compatible proxy or using an external API | Gateway URL, protocol, model ID (and env var **name** holding the key for remote gateways) | Runs completely headless in the background without spawning chat subagents |

- **Native mode**: No edits needed. By default, background consolidation runs automatically once **5 sessions accumulate or 24 hours pass** (with a **60-minute cooldown**).
- **Gateway mode**: Open **Cortext 记忆 → 设置 (Settings)** → switch to Gateway mode → enter URL & optional API key env var name → click **Probe / Fetch Models** (remote URLs are auto-saved before probing) to pick an exact model ID → click **Save Config** at the bottom.
  > Saving before probing is an intentional SSRF protection so unsaved endpoints or arbitrary environment variables are never probed.

### Optional: Periodic Sync & Allowed Time Window

In **Cortext 记忆 → Settings → Auto & Periodic Sync**, you can enable **Periodic Sync** (e.g., every 15 / 30 / 60 minutes, or a custom interval) so finished conversations and enabled external sessions (Claude Code / DSH / Codex) are swept into Cortext automatically without waiting for a new chat:

- **Optional time window**: Toggle **Restrict to time window** to limit periodic sync to a local 24-hour window — both daytime (e.g. `09:00`–`23:00`) and overnight wrap-around windows (e.g. `22:00`–`06:00`) are supported.
- **Gateway mode**: Runs silently inside the existing `agy-cortext mcp-ui` server while Antigravity is open (zero extra daemon, zero LLM calls when nothing is pending, multi-window deduplicated via SQLite).
- **Native mode**: Displays a ready-to-copy Antigravity `/automation` prompt tailored to your chosen interval and window so native users can also schedule unattended runs.
- **Need offline overnight runs (Gateway mode only, when Antigravity is closed)?** Register a standard OS task calling `agy-cortext consolidate auto`:
  - Windows (PowerShell): `schtasks /create /tn "AgyCortextSync" /sc hourly /tr "\"%LOCALAPPDATA%\agy-cortext\bin\agy-cortext.exe\" consolidate auto"`
  - macOS / Linux (`crontab -e`): `0 * * * * ~/.local/bin/agy-cortext consolidate auto >/dev/null 2>&1`

### Step 2: Run Your First Consolidation

If you already have recent Antigravity conversations from the past 7 days, run an initial consolidation right away:

- Type `/cortext-consolidate` in chat, or
- Click **Consolidate Now** in **Cortext 记忆 → Overview**.

From the very next new chat onward, your Global and Project handbooks will be injected automatically.

---

## 5. Sidebar Dashboard Tour (`Cortext 记忆`)

| Tab | What it's for |
|---|---|
| **Overview (总览)** | Search/filter real-time Engram memories, **Pin** critical items so they never expire, delete or restore from trash, check backlog count, and trigger consolidation |
| **Handbooks (双层手册)** | Read-only viewer for Global & Project `memory_summary.md`, expandable per-session `rollout_summaries/`, Git baseline status, and permanent **Ad-hoc Notes** |
| **External Import (会话导入)** | Strictly read-only importer for existing **Claude Code**, **DSH**, and **Codex** sessions — zero-cost scan, conversation preview, and selective import |
| **Settings (设置)** | Plain-language two-step guide, switch Native vs Gateway mode, configure Periodic Sync interval & local time window (with one-click `/automation` prompt for Native mode), tune thresholds, enable/disable ongoing external sources, and check/apply updates |

---

## 6. Daily Usage Cheat Sheet (Just Talk Naturally)

Once configured, **95% of the time you don't need to touch anything**. When you do want to steer memory explicitly, just say it in chat:

| Goal | What to say in chat | What happens |
|---|---|---|
| Permanently remember a rule or preference | `Remember: always write tests first and reply in concise English` | Saved as an authoritative ad-hoc note (`extensions/ad_hoc/notes/`) or Engram observation so future consolidations preserve it |
| Permanently forget a topic or decision | `Forget everything about the old XYZ approach` | Removes matching entries across Engram, handbooks, and rollouts, writing permanent tombstones so it never comes back |
| Distill recent chats immediately | `/cortext-consolidate` | Runs two-phase handbook consolidation and syncs results to Engram |
| Recall an older detail | `Check memory for how we fixed the XYZ error last week` | Reads handbooks first, then drills into `rollout_summaries/` or Engram cold history as needed |
| Open the visual dashboard | `Open the Cortext memory dashboard` | Launches the interactive **Cortext 记忆** view |
| Keep sensitive text out of memory | Wrap it in `<private>...</private>` | Automatically stripped before anything is written to disk |

> **Tip**: Never hand-edit generated `memory_summary.md` files — they are machine-owned and overwritten on the next consolidation. Use chat ("Remember ...") or Ad-hoc Notes in the dashboard for durable overrides.

---

## 7. Privacy, Data Locations & FAQ

### Where is my data stored?
- Handbooks, config, and consolidation state: `~/.agy-cortext/`
- Real-time Engram SQLite database: `~/.engram/engram.db`
- Everything stays local on your machine. Common secrets (API keys, tokens, Bearer/Basic auth, DB URIs, private keys, and `<private>` blocks) are automatically redacted before persistence.

### FAQ

1. **`agy-cortext` command not found or sidebar panel missing after install?**
   - Restart Antigravity and open a fresh terminal so the updated `PATH` takes effect.
2. **Something looks off (e.g. consolidation stuck, config warning, or gateway connection issue)?**
   - Run a one-command strictly read-only self-check:
     ```bash
     agy-cortext doctor --cwd .
     ```
   - It checks `engram` & `engram.db`, `git` & `~/.agy-cortext/.git`, `state.db` integrity & stuck leases, `config.json` & `AGY_CORTEXT_*` env overrides, and Global/Project `memory_summary.md` health/budgets without modifying any file.
   - If you use **Gateway mode**, add `--probe-gateway` (after saving `config.json`) to also verify live reachability and configured model IDs, or `--json` for machine-readable output.
3. **I previously installed upstream `agy-memory`. Will they conflict?**
   - Handbooks are isolated (`~/.agy-cortext/` vs `~/.agy-memory/`), but both default to `~/.engram/engram.db`. **Disable or uninstall `agy-memory` before enabling `agy-cortext`**, or set `ENGRAM_DATA_DIR` to isolate the Engram DB.
4. **How do I update?**
   - Click **Check / Apply Update** in **Cortext 记忆 → Settings**, or run `agy-cortext update --target all`.
5. **How do I wipe one project's memory and start fresh?**
   - Run `agy-cortext reset --scope <repo_id_or_global> --yes --keep-extensions` (`--keep-extensions` preserves your ad-hoc notes).
6. **How do I uninstall?**
   - Run `agy plugin uninstall agy-cortext`, and optionally delete `~/.agy-cortext/` if you want to remove stored handbooks and config.
