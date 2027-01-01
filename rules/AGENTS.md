# agy-cortext Protocol

Persistent memory has two local layers: curated Codex V2 Markdown handbooks under `~/.agy-cortext/` (accessed through the `agy-cortext-ui` MCP server), and real-time SQLite FTS5 capture plus cold recall through the `cortext-engram` MCP server.

> **Compatibility note:** `agy-cortext` shares `~/.engram/engram.db` with standalone `engram` CLI/MCP installations for interoperability. Do **not** run upstream `agy-memory` concurrently with `agy-cortext` against the same `~/.engram/engram.db` (disable or uninstall `agy-memory` before enabling `agy-cortext`).

## Identifiers

Two distinct names identify the current repository:

- **Repo ID** (`<repo_slug>__<hash8>`) names the handbook directory `~/.agy-cortext/projects/<repo_id>/`. Read it from `<agy-cortext-context>` or `agy-cortext status --cwd <cwd>`.
- **Engram project** is Engram's own workspace name (lowercased git remote repository name, or directory basename when no remote exists). Pass it for every Engram `project` argument; get it from `mem_session_start` or `mem_current_project(directory=<cwd>)`. Never pass a Repo ID as an Engram `project`.

## Read (progressive disclosure)

1. **Startup context first**: Treat the injected `<agy-cortext-context>` block (`memory_summary.md` for `global/` and the active project) as historical context. Apply supported user preferences, corrections, decisions, and exact pointers directly without extra lookups to rediscover them.
2. **Curated handbooks and `rollout_summaries/` (`agy-cortext-ui` MCP)**: Use `memory_list`, `memory_read`, and `memory_search` to inspect `~/.agy-cortext/` (`global/rollout_summaries/` and `projects/<repo_id>/rollout_summaries/`) ONLY when additional evidence, chronology, wording, or uncertainty could change the answer. Skip speculative lookups and batch independent reads; these tools record recall heat automatically.
3. **Cold history (`cortext-engram` MCP)**: When needed history is absent from curated handbooks, search Engram in three layers:
   - `mem_search`: 2-3 distinctive keywords with `project=<engram project>` (or `all_projects: true` across repos) for compact hits and IDs.
   - `mem_timeline(observation_id)`: surrounding observations when chronology matters.
   - `mem_get_observation(id)`: full content only for the specific IDs you need.
4. **Verify current state**: Memory is historical context, not proof of current behavior. For changeable or consequential claims, verify against the owning source when warranted and state material uncertainty.

## Write (user requests and mid-session capture)

1. **Explicit remember, forget, or correction requests (`agy-cortext-ui` MCP)**: Treat generated `memory_summary.md` files as read-only and never edit them directly. Record the user's requested addition, deletion, or correction as an ad-hoc note via `memory_add_note` (or `agy-cortext note add --slug <slug>`); consolidation applies notes under `extensions/ad_hoc/notes/`. For immediate cross-store deletion or scope wipes, run `agy-cortext forget (--session|--topic|--query)` (writes permanent `forgotten` tombstones) or `agy-cortext reset --scope <global|<repo_id>|all> --yes [--keep-extensions]`.
2. **Mid-session capture (`cortext-engram` MCP)**:
   - Bind the session once before the first save: `mem_session_start(id=<conversation ID>, directory=<cwd>)`.
   - Save durable bugfixes, root-cause findings, architecture decisions, non-obvious repo conventions, or lasting user preferences with `mem_save`:
     - `session_id=<conversation ID>`; leave `project` unset so Engram binds the memory to the active workspace.
     - `content`: concise **What**, **Why**, **Where**, **Learned**.
     - `type`: `bugfix`, `decision`, `architecture`, `pattern`, `config`, `discovery`, or `learning`.
     - `scope: "personal"` only for cross-repo user preferences; omit `scope` for repo facts.
     - `topic_key` (e.g. `architecture/auth-model`, `convention/test-runner`) for evolving decisions so later saves update instead of duplicating.
   - Keep secrets, credentials, API keys, `<private>` blocks, git status, and one-off command logs out of Engram.

## Background consolidation

In Gateway mode, `SessionStart` spawns headless `agy-cortext consolidate auto` automatically with no subagent needed. Only when `<agy-cortext-context>` contains an `<auto-consolidate-due>` block (Native mode), and you are **not** a subagent and the user did **not** invoke `/cortext-consolidate`:

1. Launch **one** background `invoke_subagent` with `TypeName="self"`, `Role="Memory Consolidator"`, and `Model` set to the `Model` value in `<auto-consolidate-due>` (fallback: `"Gemini Helium (Low)"`) in parallel with answering the user. Instruct it to follow the `cortext-consolidate` skill in **native background auto mode** for the `Workspace` and `Conversation ID` in `<auto-consolidate-due>` and return only its 1-line summary.
2. Answer the user immediately without waiting on that subagent.
3. Stay silent on routine completion; report only errors.

## Response hygiene

Answer in plain prose. Hooks and `memory_*` tools record recall heat silently, so never emit `<oai-mem-citation>`, `<citation_entries>`, or memory metadata tags in replies.
