//! MCP stdio JSON-RPC 2.0 App Server (`agy-cortext mcp-ui`).
//!
//! Serves the single-file MCP App resource (`ui://agy-cortext/app.html`),
//! registers the left-sidebar `global` entrypoint `open_cortext_dashboard`
//! ("Cortext 记忆"), exposes 4 model-visible Codex V2 memory tools (`memory_list`,
//! `memory_read`, `memory_search`, `memory_add_note`), and exposes 19 app-only
//! (`visibility: ["app"]`) `ui_*` tools (24 tools total).
//!
//! Protocol notes:
//! - Standard MCP stdio uses newline-delimited JSON on stdin/stdout.
//! - Content-Length header framing is also accepted gracefully and replied to in kind.
//! - All diagnostics go strictly to stderr so stdout carries only JSON-RPC frames.

use std::borrow::Cow;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;
#[cfg(not(unix))]
use std::time::SystemTime;

use anyhow::Result;
use codex_memory_core::local_backend::{
    AddAdHocMemoryNoteRequest, DEFAULT_LIST_MAX_RESULTS, DEFAULT_READ_MAX_TOKENS,
    DEFAULT_SEARCH_MAX_RESULTS, ListMemoriesRequest, LocalMemoriesBackend, ReadMemoryRequest,
    SearchMatchMode, SearchMemoriesRequest,
};
use codex_memory_core::workspace_lock::MemoryWorkspaceLock;
use serde::Serialize;
use serde_json::{Value, json};

use crate::config::{ConfigData, Ctx, ENV_UI_HTML};
use crate::ui_backend::{
    self, ListMemoriesParams, MutateHandbookParams, MutateMemoryParams,
};
use crate::updater::ENV_SELF_BIN;

const WORKSPACE_LOCK_TIMEOUT: Duration = Duration::from_secs(5);

pub const UI_RESOURCE_URI: &str = "ui://agy-cortext/app.html";
pub const UI_RESOURCE_MIME: &str = "text/html;profile=mcp-app";
pub const DEFAULT_PROTOCOL_VERSION: &str = "2025-03-26";
pub const SERVER_NAME: &str = "agy-cortext-ui";
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Internal marker passed across in-place `exec()` so the new image emits `notifications/tools/list_changed` once.
const ENV_MCP_UI_RESTARTED: &str = "AGY_CORTEXT_MCP_UI_RESTARTED";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostResponseAction {
    None,
    ExecRestart,
}

/// Platform-specific fingerprint of the executable image captured at process startup:
/// `(dev, ino)` on Unix, `(len, modified)` on Windows/non-Unix.
#[cfg(unix)]
type StartupExeId = (u64, u64);
#[cfg(not(unix))]
type StartupExeId = (u64, Option<SystemTime>);

static STARTUP_EXE_ID: OnceLock<Option<StartupExeId>> = OnceLock::new();

fn capture_startup_exe_id() -> Option<StartupExeId> {
    *STARTUP_EXE_ID.get_or_init(|| {
        let exe = std::env::current_exe().ok()?;
        let meta = fs::metadata(exe).ok()?;
        #[cfg(unix)]
        {
            Some((meta.dev(), meta.ino()))
        }
        #[cfg(not(unix))]
        {
            Some((meta.len(), meta.modified().ok()))
        }
    })
}

/// Resolve the on-disk `agy-cortext` binary path (following symlinks) to check staleness and `exec()` into.
pub fn resolve_restart_binary() -> Result<PathBuf> {
    if let Ok(raw) = std::env::var(ENV_SELF_BIN) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Ok(crate::updater::resolve_binary_target(Path::new(trimmed)));
        }
    }
    let exe = std::env::current_exe()?;
    Ok(crate::updater::resolve_binary_target(&exe))
}

fn compute_binary_stale(
    startup_id: Option<StartupExeId>,
    exe: Option<&Path>,
    target: Option<&Path>,
) -> (bool, Option<&'static str>) {
    let deleted_suffix = exe
        .map(|p| p.to_string_lossy().ends_with(" (deleted)"))
        .unwrap_or(false);
    if deleted_suffix {
        return (true, Some("deleted"));
    }
    let Some(disk_path) = target else {
        return (false, None);
    };
    let Ok(d_meta) = fs::metadata(disk_path) else {
        return (false, None);
    };
    #[cfg(unix)]
    {
        let disk_id = (d_meta.dev(), d_meta.ino());
        if let Some(s_id) = startup_id
            && s_id != disk_id
        {
            return (true, Some("replaced"));
        }
        if let Some(running_path) = exe
            && let Ok(r_meta) = fs::metadata(running_path)
            && (r_meta.dev(), r_meta.ino()) != disk_id
        {
            return (true, Some("replaced"));
        }
    }
    #[cfg(not(unix))]
    {
        let disk_id = (d_meta.len(), d_meta.modified().ok());
        if let Some(s_id) = startup_id
            && s_id != disk_id
        {
            return (true, Some("replaced"));
        }
    }
    (false, None)
}

/// Inspect whether the running `mcp-ui` process image differs from the on-disk binary.
pub fn binary_runtime_status() -> Value {
    let exe = std::env::current_exe().ok();
    let target = resolve_restart_binary().ok();
    let (binary_stale, stale_reason) =
        compute_binary_stale(capture_startup_exe_id(), exe.as_deref(), target.as_deref());

    json!({
        "running_version": SERVER_VERSION,
        "binary_path": target.as_ref().map(|p| p.display().to_string()),
        "binary_stale": binary_stale,
        "stale_reason": stale_reason,
    })
}

/// Embedded single-file HTML built from `ui/` via Vite + `vite-plugin-singlefile`.
const EMBEDDED_UI_HTML: &str = include_str!("../../../ui/dist/index.html");

/// JSON-escaped representation of [`EMBEDDED_UI_HTML`], computed once per server process so
/// repeated `resources/read` calls stream bytes directly without re-escaping 150-200 KB of HTML.
static PREESCAPED_EMBEDDED_HTML: OnceLock<String> = OnceLock::new();

fn preescaped_embedded_html() -> &'static str {
    PREESCAPED_EMBEDDED_HTML
        .get_or_init(|| serde_json::to_string(EMBEDDED_UI_HTML).expect("serialize embedded UI HTML"))
        .as_str()
}

fn has_ui_html_override() -> bool {
    std::env::var(ENV_UI_HTML).is_ok_and(|p| !p.trim().is_empty())
}

/// Load the UI HTML from `AGY_CORTEXT_UI_HTML` (dev hot-reload) if set and readable,
/// otherwise return the embedded single-file bundle without copying.
pub fn load_ui_html() -> Cow<'static, str> {
    if let Ok(path) = std::env::var(ENV_UI_HTML) {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            match fs::read_to_string(PathBuf::from(trimmed)) {
                Ok(html) => return Cow::Owned(html),
                Err(err) => {
                    eprintln!("agy-cortext mcp-ui: failed to read {ENV_UI_HTML}={trimmed:?}: {err}; using embedded HTML");
                }
            }
        }
    }
    Cow::Borrowed(EMBEDDED_UI_HTML)
}

fn app_only_meta() -> Value {
    json!({
        "ui": {
            "visibility": ["app"]
        }
    })
}

fn tool_definitions() -> Value {
    let mut tools = model_visible_tool_definitions();
    tools.extend(app_only_tool_definitions());
    Value::Array(tools)
}

fn model_visible_tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "open_cortext_dashboard",
            "title": "Cortext 记忆",
            "description": "打开 Antigravity Cortext 记忆管理中心全页视图（记忆总览、双层手册、配置）。",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            },
            "_meta": {
                "ui": { "resourceUri": UI_RESOURCE_URI },
                "com.google.antigravity/ui": {
                    "entrypoints": [
                        { "type": "global", "title": "Cortext 记忆" }
                    ]
                }
            }
        }),
        json!({
            "name": "memory_list",
            "description": "List non-hidden, non-symlink files and directories inside ~/.agy-cortext/ in lexical path order with cursor pagination.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Optional workspace-relative path inside ~/.agy-cortext/. Omit for memory root."
                    },
                    "cursor": {
                        "type": "string",
                        "description": "Optional pagination cursor returned by a previous memory_list call."
                    },
                    "max_results": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 2000,
                        "description": "Maximum entries to return (default 2000)."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "memory_read",
            "description": "Read a UTF-8 memory file inside ~/.agy-cortext/ starting at 1-indexed line_offset, bounded by max_lines and max_tokens, and record recall heat.",
            "inputSchema": {
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Workspace-relative file path inside ~/.agy-cortext/ (e.g. global/memory_summary.md or projects/<repo_id>/rollout_summaries/<file>.md)."
                    },
                    "line_offset": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "1-indexed starting line number (default 1)."
                    },
                    "max_lines": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional maximum number of lines to return."
                    },
                    "max_tokens": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional approximate token budget (default 20000)."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "memory_search",
            "description": "Search non-hidden, non-symlink UTF-8 memory files inside ~/.agy-cortext/ for one or more queries and record recall heat for matched memory files.",
            "inputSchema": {
                "type": "object",
                "required": ["queries"],
                "properties": {
                    "queries": {
                        "type": "array",
                        "minItems": 1,
                        "items": { "type": "string" },
                        "description": "Non-empty list of search query strings."
                    },
                    "match_mode": {
                        "description": "How multiple queries match: \"any\" (default), \"all_on_same_line\", {\"all_within_lines\": {\"line_count\": N}}, or {\"type\": \"all_within_lines\", \"line_count\": N}.",
                        "oneOf": [
                            { "type": "string", "enum": ["any", "all_on_same_line", "all_within_lines"] },
                            {
                                "type": "object",
                                "required": ["all_within_lines"],
                                "properties": {
                                    "all_within_lines": {
                                        "type": "object",
                                        "required": ["line_count"],
                                        "properties": {
                                            "line_count": { "type": "integer", "minimum": 1 }
                                        }
                                    }
                                }
                            },
                            {
                                "type": "object",
                                "required": ["type"],
                                "properties": {
                                    "type": { "type": "string", "enum": ["any", "all_on_same_line", "all_within_lines"] },
                                    "line_count": { "type": "integer", "minimum": 1 }
                                }
                            }
                        ]
                    },
                    "line_count": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Line window size when match_mode is the string \"all_within_lines\"."
                    },
                    "path": {
                        "type": "string",
                        "description": "Optional workspace-relative file or directory path to search within."
                    },
                    "cursor": {
                        "type": "string",
                        "description": "Optional pagination cursor returned by a previous memory_search call."
                    },
                    "context_lines": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Number of context lines to include before and after each match (default 0)."
                    },
                    "case_sensitive": {
                        "type": "boolean",
                        "description": "Whether matching is case-sensitive (default true)."
                    },
                    "normalized": {
                        "type": "boolean",
                        "description": "Strip punctuation and whitespace before matching (default false)."
                    },
                    "max_results": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 200,
                        "description": "Maximum matches to return (default 200)."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "memory_add_note",
            "description": "Append an authoritative user ad-hoc note under extensions/ad_hoc/notes/ (secret-redacted, picked up by Phase 2 consolidation). Refuses with WorkspaceBusy while a consolidation lease is active.",
            "inputSchema": {
                "type": "object",
                "required": ["note"],
                "properties": {
                    "note": {
                        "type": "string",
                        "description": "Authoritative user note content (must be non-empty; automatically secret-redacted)."
                    },
                    "slug": {
                        "type": "string",
                        "description": "Optional slug for timestamped note filename (defaults to \"note\"; ignored when filename is given)."
                    },
                    "filename": {
                        "type": "string",
                        "description": "Optional exact filename matching YYYY-MM-DDTHH-MM-SS-<slug>.md (<= 128 bytes)."
                    }
                },
                "additionalProperties": false
            }
        }),
    ]
}

fn app_only_tool_definitions() -> Vec<Value> {
    let mut tools = vec![
        json!({
            "name": "ui_get_overview",
            "description": "Fetch overview KPIs, project/type breakdown, top recalled items, summary budgets, and consolidation backlog.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            },
            "_meta": app_only_meta()
        }),
        json!({
            "name": "ui_list_memories",
            "description": "Query and paginate Engram memories joined with recall heat from state.db.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "project": { "type": "string" },
                    "mem_type": { "type": "string" },
                    "important_only": { "type": "boolean" },
                    "deleted_only": { "type": "boolean" },
                    "sort_by": { "type": "string", "enum": ["usage", "created", "updated"] },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200 },
                    "offset": { "type": "integer", "minimum": 0 }
                },
                "additionalProperties": false
            },
            "_meta": app_only_meta()
        }),
        json!({
            "name": "ui_get_memory_detail",
            "description": "Fetch full content, metadata, recall usage, and paired rollout path for one Engram observation.",
            "inputSchema": {
                "type": "object",
                "required": ["id"],
                "properties": {
                    "id": { "type": "integer" }
                },
                "additionalProperties": false
            },
            "_meta": app_only_meta()
        }),
        json!({
            "name": "ui_mutate_memory",
            "description": "Pin, unpin, soft-delete, restore, hard-delete, or cross-store forget Engram observations with pinned delete protection.",
            "inputSchema": {
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": [
                            "pin",
                            "unpin",
                            "soft_delete",
                            "batch_soft_delete",
                            "restore",
                            "hard_delete",
                            "forget"
                        ]
                    },
                    "ids": {
                        "type": "array",
                        "items": { "type": "integer" }
                    },
                    "force_pinned": { "type": "boolean" }
                },
                "additionalProperties": false
            },
            "_meta": app_only_meta()
        }),
        json!({
            "name": "ui_get_handbooks",
            "description": "List available Codex V2 scopes and load memory_summary.md, rollout_summaries, ad-hoc notes, and git history.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scope": { "type": "string" }
                },
                "additionalProperties": false
            },
            "_meta": app_only_meta()
        }),
        json!({
            "name": "ui_get_rollout_detail",
            "description": "Read a specific Markdown rollout summary inside ~/.agy-cortext/ with strict path validation.",
            "inputSchema": {
                "type": "object",
                "required": ["rel_path"],
                "properties": {
                    "rel_path": { "type": "string" }
                },
                "additionalProperties": false
            },
            "_meta": app_only_meta()
        }),
        json!({
            "name": "ui_mutate_handbook",
            "description": "Delete a rollout summary, manage ad-hoc notes, or reset a scope (generated memory_summary.md is strictly read-only).",
            "inputSchema": {
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["delete_rollout", "add_note", "delete_note", "reset_scope"]
                    },
                    "rel_path": { "type": "string" },
                    "also_soft_delete_engram": { "type": "boolean" },
                    "scope": { "type": "string" },
                    "keep_extensions": { "type": "boolean" },
                    "content": { "type": "string" },
                    "slug": { "type": "string" },
                    "filename": { "type": "string" }
                },
                "additionalProperties": false
            },
            "_meta": app_only_meta()
        }),
    ];
    tools.extend([
        json!({
            "name": "ui_get_config",
            "description": "Load persisted config.json, effective values after env overrides, env_overrides map, and model presets.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            },
            "_meta": app_only_meta()
        }),
        json!({
            "name": "ui_save_config",
            "description": "Validate and atomically persist ~/.agy-cortext/config.json.",
            "inputSchema": {
                "type": "object",
                "required": ["config"],
                "properties": {
                    "config": {
                        "type": "object",
                        "properties": {
                            "auto_consolidate": {
                                "type": "object",
                                "properties": {
                                    "enabled": { "type": "boolean" },
                                    "model": { "type": "string" },
                                    "min_sessions": { "type": "integer", "minimum": 1 },
                                    "max_hours": { "type": "integer", "minimum": 0 },
                                    "cooldown_minutes": { "type": "integer", "minimum": 1, "maximum": 10080 },
                                    "min_idle_minutes": { "type": "integer", "minimum": 0, "maximum": 10080 },
                                    "max_fail_count": { "type": "integer", "minimum": 1, "maximum": 100 },
                                    "periodic_interval_minutes": { "type": "integer", "minimum": 0, "maximum": 10080 },
                                    "periodic_window_enabled": { "type": "boolean" },
                                    "periodic_window_start": { "type": "string" },
                                    "periodic_window_end": { "type": "string" }
                                }
                            },
                            "manual_consolidate": {
                                "type": "object",
                                "properties": {
                                    "model": { "type": "string" }
                                }
                            },
                            "phase1": {
                                "type": "object",
                                "properties": {
                                    "backend": { "type": "string", "enum": ["native", "gateway"] },
                                    "native_model": { "type": "string" },
                                    "gateway_url": { "type": "string" },
                                    "gateway_model": { "type": "string" },
                                    "gateway_protocol": {
                                        "type": "string",
                                        "enum": ["anthropic_messages", "openai_responses", "openai_chat"]
                                    },
                                    "gateway_api_key_env": { "type": "string" },
                                    "disable_thinking": { "type": "boolean" },
                                    "concurrency": { "type": "integer", "minimum": 1, "maximum": 8 },
                                    "fallback_to_native": { "type": "boolean" }
                                }
                            },
                            "phase2": {
                                "type": "object",
                                "properties": {
                                    "gateway_model": { "type": "string" },
                                    "gateway_protocol": {
                                        "type": "string",
                                        "enum": ["", "openai_responses", "anthropic_messages", "openai_chat"]
                                    },
                                    "disable_thinking": { "type": "boolean" },
                                    "reasoning_effort": {
                                        "type": "string",
                                        "enum": ["low", "medium", "high"]
                                    }
                                }
                            },
                            "update": {
                                "type": "object",
                                "properties": {
                                    "auto_enabled": { "type": "boolean" },
                                    "channel": { "type": "string", "enum": ["stable", "beta"] },
                                    "check_interval_hours": { "type": "integer", "minimum": 1 }
                                }
                            },
                            "external_sources": {
                                "type": "object",
                                "properties": {
                                    "claude_code": {
                                        "type": "object",
                                        "properties": {
                                            "enabled": { "type": "boolean" },
                                            "roots": { "type": "array", "items": { "type": "string" } }
                                        }
                                    },
                                    "dsh": {
                                        "type": "object",
                                        "properties": {
                                            "enabled": { "type": "boolean" },
                                            "roots": { "type": "array", "items": { "type": "string" } }
                                        }
                                    },
                                    "codex": {
                                        "type": "object",
                                        "properties": {
                                            "enabled": { "type": "boolean" },
                                            "roots": { "type": "array", "items": { "type": "string" } },
                                            "include_archived": { "type": "boolean" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                },
                "additionalProperties": false
            },
            "_meta": app_only_meta()
        }),
        json!({
            "name": "ui_fetch_gateway_models",
            "description": "Connect to a configured LLM gateway (e.g. codex-mixin) and fetch its live /v1/models catalog verbatim.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "gateway_url": { "type": "string" },
                    "gateway_api_key_env": { "type": "string" }
                },
                "additionalProperties": false
            },
            "_meta": app_only_meta()
        }),
        json!({
            "name": "ui_check_update",
            "description": "Check latest GitHub Releases for agy-cortext and optionally engram.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "channel": { "type": "string", "enum": ["stable", "beta"] },
                    "include_engram": { "type": "boolean" }
                },
                "additionalProperties": false
            },
            "_meta": app_only_meta()
        }),
        json!({
            "name": "ui_apply_update",
            "description": "Download, SHA-256 verify, smoke-check, and atomically update agy-cortext or engram with rollback on failure.",
            "inputSchema": {
                "type": "object",
                "required": ["target"],
                "properties": {
                    "target": { "type": "string", "enum": ["agy_cortext", "engram"] },
                    "channel": { "type": "string", "enum": ["stable", "beta"] },
                    "force": { "type": "boolean" }
                },
                "additionalProperties": false
            },
            "_meta": app_only_meta()
        }),
        json!({
            "name": "ui_restart_server",
            "description": "In-place exec() restart of the agy-cortext mcp-ui backend onto the latest on-disk binary, preserving stdio pipes.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            },
            "_meta": app_only_meta()
        }),
        json!({
            "name": "ui_get_ops_status",
            "description": "Fetch active consolidation lease, failed sessions, global backlog, effective backend/model, and ad-hoc note count.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            },
            "_meta": app_only_meta()
        }),
        json!({
            "name": "ui_trigger_consolidate",
            "description": "Spawn a detached `agy-cortext consolidate auto` job when running in gateway mode with no active workspace lease.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "cwd": { "type": "string" }
                },
                "additionalProperties": false
            },
            "_meta": app_only_meta()
        }),
        json!({
            "name": "ui_release_lease",
            "description": "Abort an in-flight consolidation run and release its workspace lease.",
            "inputSchema": {
                "type": "object",
                "required": ["run_id"],
                "properties": {
                    "run_id": { "type": "string" }
                },
                "additionalProperties": false
            },
            "_meta": app_only_meta()
        }),
        json!({
            "name": "ui_scan_external_sessions",
            "description": "Fast-scan Claude Code, DSH, and Codex sessions with state.db fingerprint caching (zero LLM cost).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "sources": { "type": "array", "items": { "type": "string" } },
                    "days": { "type": "integer", "minimum": 0 },
                    "target_repo": { "type": "string" },
                    "status_filter": { "type": "string" },
                    "query": { "type": "string" },
                    "include_archived": { "type": "boolean" },
                    "include_subagents": { "type": "boolean" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200 },
                    "offset": { "type": "integer", "minimum": 0 }
                },
                "additionalProperties": false
            },
            "_meta": app_only_meta()
        }),
        json!({
            "name": "ui_preview_external_session",
            "description": "Return a bounded redacted preview of recent turns from an external session file.",
            "inputSchema": {
                "type": "object",
                "required": ["source_kind", "source_path"],
                "properties": {
                    "source_kind": { "type": "string" },
                    "source_path": { "type": "string" },
                    "max_turns": { "type": "integer", "minimum": 1, "maximum": 40 }
                },
                "additionalProperties": false
            },
            "_meta": app_only_meta()
        }),
        json!({
            "name": "ui_trigger_external_import",
            "description": "Spawn a detached `agy-cortext import run` job for selected external sessions or batch filters (gateway mode).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "sources": { "type": "array", "items": { "type": "string" } },
                    "session_ids": { "type": "array", "items": { "type": "string" } },
                    "target_repo": { "type": "string" },
                    "days": { "type": "integer", "minimum": 0 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200 },
                    "all_repos": { "type": "boolean" },
                    "cwd": { "type": "string" },
                    "include_archived": { "type": "boolean" },
                    "min_idle_minutes": { "type": "integer", "minimum": 0, "maximum": 10080 }
                },
                "additionalProperties": false
            },
            "_meta": app_only_meta()
        }),
    ]);
    tools
}

fn ok_response(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn err_response(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into(),
        },
    })
}

fn tool_ok(summary: impl Into<String>, structured: Value) -> Value {
    json!({
        "content": [
            { "type": "text", "text": summary.into() }
        ],
        "structuredContent": structured,
    })
}

fn tool_err(message: impl Into<String>) -> Value {
    let msg = message.into();
    json!({
        "isError": true,
        "content": [
            { "type": "text", "text": msg }
        ],
    })
}

fn parse_optional_usize(args: &Value, key: &str) -> Result<Option<usize>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .map(|n| Some(n as usize))
            .ok_or_else(|| format!("`{key}` must be a non-negative integer")),
    }
}

fn parse_optional_string(args: &Value, key: &str) -> Result<Option<String>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(format!("`{key}` must be a string")),
    }
}

fn parse_mcp_search_match_mode(args: &Value) -> Result<SearchMatchMode, String> {
    match args.get("match_mode") {
        None | Some(Value::Null) => Ok(SearchMatchMode::Any),
        Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "any" => Ok(SearchMatchMode::Any),
            "all_on_same_line" => Ok(SearchMatchMode::AllOnSameLine),
            "all_within_lines" => {
                let line_count = parse_optional_usize(args, "line_count")?
                    .ok_or_else(|| "match_mode \"all_within_lines\" requires integer `line_count`".to_string())?;
                Ok(SearchMatchMode::AllWithinLines { line_count })
            }
            other => Err(format!(
                "unsupported match_mode `{other}`; expected \"any\", \"all_on_same_line\", or all_within_lines"
            )),
        },
        Some(Value::Object(obj)) => {
            if let Some(inner) = obj.get("all_within_lines") {
                let line_count = inner
                    .get("line_count")
                    .and_then(Value::as_u64)
                    .map(|n| n as usize)
                    .ok_or_else(|| {
                        "match_mode.all_within_lines requires non-negative integer `line_count`".to_string()
                    })?;
                return Ok(SearchMatchMode::AllWithinLines { line_count });
            }
            if let Some(ty) = obj.get("type").and_then(Value::as_str) {
                return match ty.trim().to_ascii_lowercase().as_str() {
                    "any" => Ok(SearchMatchMode::Any),
                    "all_on_same_line" => Ok(SearchMatchMode::AllOnSameLine),
                    "all_within_lines" => {
                        let line_count = obj
                            .get("line_count")
                            .and_then(Value::as_u64)
                            .map(|n| n as usize)
                            .ok_or_else(|| {
                                "match_mode with type \"all_within_lines\" requires non-negative integer `line_count`".to_string()
                            })?;
                        Ok(SearchMatchMode::AllWithinLines { line_count })
                    }
                    other => Err(format!("unsupported match_mode.type `{other}`")),
                };
            }
            Err("invalid match_mode object; expected {\"all_within_lines\": {\"line_count\": N}} or {\"type\": \"all_within_lines\", \"line_count\": N}".to_string())
        }
        Some(_) => Err("`match_mode` must be a string or object".to_string()),
    }
}

fn dispatch_tool_call(ctx: &Ctx, name: &str, args: Value) -> (Result<Value, (i64, String)>, PostResponseAction) {
    // Refresh disk config and timestamp on every request in a long-running stdio server.
    let mut live_ctx = ui_backend::ctx_with_fresh_config(ctx);
    live_ctx.refresh_now();

    let res = match name {
        "memory_list" => {
            let path = match parse_optional_string(&args, "path") {
                Ok(p) => p.filter(|s| !s.is_empty()),
                Err(msg) => return (Ok(tool_err(msg)), PostResponseAction::None),
            };
            let cursor = match parse_optional_string(&args, "cursor") {
                Ok(c) => c.filter(|s| !s.is_empty()),
                Err(msg) => return (Ok(tool_err(msg)), PostResponseAction::None),
            };
            let max_results = match parse_optional_usize(&args, "max_results") {
                Ok(Some(0)) => {
                    return (
                        Ok(tool_err("`max_results` must be a positive integer")),
                        PostResponseAction::None,
                    );
                }
                Ok(Some(n)) => n,
                Ok(None) => DEFAULT_LIST_MAX_RESULTS,
                Err(msg) => return (Ok(tool_err(msg)), PostResponseAction::None),
            };
            let backend = LocalMemoriesBackend::new(&live_ctx.memory_root);
            match backend.list(ListMemoriesRequest { path, cursor, max_results }) {
                Ok(resp) => {
                    let structured = serde_json::to_value(&resp).unwrap_or_else(|_| json!({}));
                    let text = serde_json::to_string(&resp).unwrap_or_else(|_| "{}".to_string());
                    Ok(tool_ok(text, structured))
                }
                Err(err) => Ok(tool_err(err.to_string())),
            }
        }
        "memory_read" => {
            let Some(path) = args
                .get("path")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            else {
                return (
                    Ok(tool_err("memory_read requires non-empty string `path`")),
                    PostResponseAction::None,
                );
            };
            let line_offset = match parse_optional_usize(&args, "line_offset") {
                Ok(Some(n)) => n,
                Ok(None) => 1,
                Err(msg) => return (Ok(tool_err(msg)), PostResponseAction::None),
            };
            let max_lines = match parse_optional_usize(&args, "max_lines") {
                Ok(v) => v,
                Err(msg) => return (Ok(tool_err(msg)), PostResponseAction::None),
            };
            let max_tokens = match parse_optional_usize(&args, "max_tokens") {
                Ok(Some(0)) => {
                    return (
                        Ok(tool_err("`max_tokens` must be a positive integer")),
                        PostResponseAction::None,
                    );
                }
                Ok(Some(n)) => n,
                Ok(None) => DEFAULT_READ_MAX_TOKENS,
                Err(msg) => return (Ok(tool_err(msg)), PostResponseAction::None),
            };
            let backend = LocalMemoriesBackend::new(&live_ctx.memory_root);
            match backend.read(ReadMemoryRequest {
                path: path.to_string(),
                line_offset,
                max_lines,
                max_tokens,
            }) {
                Ok(resp) => {
                    ui_backend::record_memory_tool_usage(
                        &live_ctx,
                        std::slice::from_ref(&resp.path),
                    );
                    let structured = serde_json::to_value(&resp).unwrap_or_else(|_| json!({}));
                    let text = serde_json::to_string(&resp).unwrap_or_else(|_| "{}".to_string());
                    Ok(tool_ok(text, structured))
                }
                Err(err) => Ok(tool_err(err.to_string())),
            }
        }
        "memory_search" => {
            let Some(raw_queries) = args.get("queries").and_then(Value::as_array) else {
                return (
                    Ok(tool_err("memory_search requires array `queries`")),
                    PostResponseAction::None,
                );
            };
            let mut queries = Vec::with_capacity(raw_queries.len());
            for q in raw_queries {
                let Some(s) = q.as_str() else {
                    return (
                        Ok(tool_err("memory_search `queries` must contain only strings")),
                        PostResponseAction::None,
                    );
                };
                queries.push(s.to_string());
            }
            let match_mode = match parse_mcp_search_match_mode(&args) {
                Ok(m) => m,
                Err(msg) => return (Ok(tool_err(msg)), PostResponseAction::None),
            };
            let path = match parse_optional_string(&args, "path") {
                Ok(p) => p.filter(|s| !s.is_empty()),
                Err(msg) => return (Ok(tool_err(msg)), PostResponseAction::None),
            };
            let cursor = match parse_optional_string(&args, "cursor") {
                Ok(c) => c.filter(|s| !s.is_empty()),
                Err(msg) => return (Ok(tool_err(msg)), PostResponseAction::None),
            };
            let context_lines = match parse_optional_usize(&args, "context_lines") {
                Ok(v) => v.unwrap_or(0),
                Err(msg) => return (Ok(tool_err(msg)), PostResponseAction::None),
            };
            let case_sensitive = match args.get("case_sensitive") {
                None | Some(Value::Null) => true,
                Some(Value::Bool(b)) => *b,
                Some(_) => {
                    return (
                        Ok(tool_err("`case_sensitive` must be a boolean")),
                        PostResponseAction::None,
                    );
                }
            };
            let normalized = match args.get("normalized") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => {
                    return (
                        Ok(tool_err("`normalized` must be a boolean")),
                        PostResponseAction::None,
                    );
                }
            };
            let max_results = match parse_optional_usize(&args, "max_results") {
                Ok(Some(0)) => {
                    return (
                        Ok(tool_err("`max_results` must be a positive integer")),
                        PostResponseAction::None,
                    );
                }
                Ok(Some(n)) => n,
                Ok(None) => DEFAULT_SEARCH_MAX_RESULTS,
                Err(msg) => return (Ok(tool_err(msg)), PostResponseAction::None),
            };
            let backend = LocalMemoriesBackend::new(&live_ctx.memory_root);
            match backend.search(SearchMemoriesRequest {
                queries,
                match_mode,
                path,
                cursor,
                context_lines,
                case_sensitive,
                normalized,
                max_results,
            }) {
                Ok(resp) => {
                    let matched_paths: Vec<String> =
                        resp.matches.iter().map(|m| m.path.clone()).collect();
                    ui_backend::record_memory_tool_usage(&live_ctx, &matched_paths);
                    let structured = serde_json::to_value(&resp).unwrap_or_else(|_| json!({}));
                    let text = serde_json::to_string(&resp).unwrap_or_else(|_| "{}".to_string());
                    Ok(tool_ok(text, structured))
                }
                Err(err) => Ok(tool_err(err.to_string())),
            }
        }
        "memory_add_note" => {
            let Some(note) = args.get("note").and_then(Value::as_str) else {
                return (
                    Ok(tool_err("memory_add_note requires string `note`")),
                    PostResponseAction::None,
                );
            };
            let explicit_filename = match parse_optional_string(&args, "filename") {
                Ok(v) => v,
                Err(msg) => return (Ok(tool_err(msg)), PostResponseAction::None),
            };
            let slug_opt = match parse_optional_string(&args, "slug") {
                Ok(v) => v,
                Err(msg) => return (Ok(tool_err(msg)), PostResponseAction::None),
            };
            let _lock = match MemoryWorkspaceLock::acquire_with_timeout(
                &live_ctx.memory_root,
                WORKSPACE_LOCK_TIMEOUT,
            ) {
                Ok(lock) => lock,
                Err(err) => {
                    return (
                        Ok(tool_err(format!("acquire memory workspace lock: {err}"))),
                        PostResponseAction::None,
                    );
                }
            };
            if let Err(err) = ui_backend::ensure_no_active_workspace_lease(&live_ctx) {
                return (Ok(tool_err(format!("{err:#}"))), PostResponseAction::None);
            }
            let backend = LocalMemoriesBackend::new(&live_ctx.memory_root);
            let res = if let Some(filename) = explicit_filename {
                backend.add_ad_hoc_note(AddAdHocMemoryNoteRequest {
                    filename,
                    note: note.to_string(),
                })
            } else {
                let slug = slug_opt
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("note");
                backend.add_ad_hoc_note_by_slug(slug, note, live_ctx.current_time())
            };
            match res {
                Ok(resp) => {
                    let structured = serde_json::to_value(&resp).unwrap_or_else(|_| json!({}));
                    let text = serde_json::to_string(&resp).unwrap_or_else(|_| "{}".to_string());
                    Ok(tool_ok(text, structured))
                }
                Err(err) => Ok(tool_err(err.to_string())),
            }
        }
        "open_cortext_dashboard" => match ui_backend::get_dashboard_init(&live_ctx) {
            Ok((overview, initial_memories, ops)) => {
                let text = format!(
                    "已打开记忆管理面板（当前 {} 条有效记忆，{} 条回收站，累计精确召回 {} 次）。",
                    overview.active_memories, overview.deleted_memories, overview.total_exact_recalls
                );
                Ok(tool_ok(
                    text,
                    json!({
                        "overview": overview,
                        "initial_memories": initial_memories,
                        "ops": ops,
                    }),
                ))
            }
            Err(err) => Ok(tool_err(format!("{err:#}"))),
        },
        "ui_get_overview" => match ui_backend::get_overview(&live_ctx) {
            Ok(overview) => {
                let text = format!(
                    "有效记忆 {} 条，回收站 {} 条，精确召回 {} 次。",
                    overview.active_memories, overview.deleted_memories, overview.total_exact_recalls
                );
                Ok(tool_ok(text, serde_json::to_value(overview).unwrap_or_else(|_| json!({}))))
            }
            Err(err) => Ok(tool_err(format!("{err:#}"))),
        },
        "ui_list_memories" => {
            let params: ListMemoriesParams = match serde_json::from_value(args) {
                Ok(p) => p,
                Err(err) => return (Ok(tool_err(format!("invalid ui_list_memories params: {err}"))), PostResponseAction::None),
            };
            match ui_backend::list_memories(&live_ctx, &params) {
                Ok(resp) => {
                    let text = format!("返回 {}/{} 条记忆。", resp.items.len(), resp.total);
                    Ok(tool_ok(text, serde_json::to_value(resp).unwrap_or_else(|_| json!({}))))
                }
                Err(err) => Ok(tool_err(format!("{err:#}"))),
            }
        }
        "ui_get_memory_detail" => {
            let Some(id) = args.get("id").and_then(Value::as_i64) else {
                return (Ok(tool_err("ui_get_memory_detail requires integer `id`")), PostResponseAction::None);
            };
            match ui_backend::get_memory_detail(&live_ctx, id) {
                Ok(resp) => {
                    let text = format!("记忆 #{}: {}", resp.id, resp.title);
                    Ok(tool_ok(text, serde_json::to_value(resp).unwrap_or_else(|_| json!({}))))
                }
                Err(err) => Ok(tool_err(format!("{err:#}"))),
            }
        }
        "ui_mutate_memory" => {
            let params: MutateMemoryParams = match serde_json::from_value(args) {
                Ok(p) => p,
                Err(err) => return (Ok(tool_err(format!("invalid ui_mutate_memory params: {err}"))), PostResponseAction::None),
            };
            match ui_backend::mutate_memory(&live_ctx, &params) {
                Ok(resp) => {
                    let text = resp
                        .message
                        .clone()
                        .unwrap_or_else(|| format!("{} affected={}", resp.action, resp.affected));
                    Ok(tool_ok(text, serde_json::to_value(resp).unwrap_or_else(|_| json!({}))))
                }
                Err(err) => Ok(tool_err(format!("{err:#}"))),
            }
        }
        "ui_get_handbooks" => {
            let scope = args.get("scope").and_then(Value::as_str);
            match ui_backend::get_handbooks(&live_ctx, scope) {
                Ok(resp) => {
                    let text = format!(
                        "已加载 {} 手册（{} 个 rollout 摘要，{} 条整理运行记录）。",
                        resp.selected_scope,
                        resp.rollouts.len(),
                        resp.runs.len()
                    );
                    Ok(tool_ok(text, serde_json::to_value(resp).unwrap_or_else(|_| json!({}))))
                }
                Err(err) => Ok(tool_err(format!("{err:#}"))),
            }
        }
        "ui_get_rollout_detail" => {
            let Some(rel_path) = args.get("rel_path").and_then(Value::as_str) else {
                return (Ok(tool_err("ui_get_rollout_detail requires string `rel_path`")), PostResponseAction::None);
            };
            match ui_backend::get_rollout_detail(&live_ctx, rel_path) {
                Ok(resp) => {
                    let text = format!("已读取 {}", resp.rel_path);
                    Ok(tool_ok(text, serde_json::to_value(resp).unwrap_or_else(|_| json!({}))))
                }
                Err(err) => Ok(tool_err(format!("{err:#}"))),
            }
        }
        "ui_mutate_handbook" => {
            let params: MutateHandbookParams = match serde_json::from_value(args) {
                Ok(p) => p,
                Err(err) => return (Ok(tool_err(format!("invalid ui_mutate_handbook params: {err}"))), PostResponseAction::None),
            };
            match ui_backend::mutate_handbook(&live_ctx, &params) {
                Ok(resp) => {
                    let text = resp.message.clone();
                    Ok(tool_ok(text, serde_json::to_value(resp).unwrap_or_else(|_| json!({}))))
                }
                Err(err) => Ok(tool_err(format!("{err:#}"))),
            }
        }
        "ui_get_config" => {
            let state = ui_backend::get_config(&live_ctx);
            let mut payload = serde_json::to_value(&state).unwrap_or_else(|_| json!({}));
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("runtime".to_string(), binary_runtime_status());
                obj.insert(
                    "periodic_sync".to_string(),
                    serde_json::to_value(crate::periodic::periodic_sync_status(&live_ctx))
                        .unwrap_or(Value::Null),
                );
            }
            let text = format!(
                "当前配置：auto={}, manual={}",
                state.effective.auto_consolidate.model, state.effective.manual_consolidate.model
            );
            Ok(tool_ok(text, payload))
        }
        "ui_save_config" => {
            let Some(cfg_val) = args.get("config").cloned() else {
                return (Ok(tool_err("ui_save_config requires `config` object")), PostResponseAction::None);
            };
            let cfg: ConfigData = match serde_json::from_value(cfg_val) {
                Ok(c) => c,
                Err(err) => return (Ok(tool_err(format!("invalid config payload: {err}"))), PostResponseAction::None),
            };
            match ui_backend::save_config(&live_ctx, &cfg) {
                Ok(mut structured) => {
                    if let Some(obj) = structured.as_object_mut() {
                        obj.insert("runtime".to_string(), binary_runtime_status());
                        obj.insert(
                            "periodic_sync".to_string(),
                            serde_json::to_value(crate::periodic::periodic_sync_status(&live_ctx))
                                .unwrap_or(Value::Null),
                        );
                    }
                    Ok(tool_ok("配置已保存并立即生效。", structured))
                }
                Err(err) => Ok(tool_err(format!("{err:#}"))),
            }
        }
        "ui_fetch_gateway_models" => {
            let url = args.get("gateway_url").and_then(Value::as_str);
            let key_env = args.get("gateway_api_key_env").and_then(Value::as_str);
            let res = ui_backend::fetch_gateway_models(&live_ctx, url, key_env);
            let msg = if res.ok {
                format!("已连接网关 {}，获取到 {} 个可用模型。", res.endpoint, res.models.len())
            } else {
                format!(
                    "连接网关失败：{}",
                    res.error.as_deref().unwrap_or("unknown error")
                )
            };
            Ok(tool_ok(msg, serde_json::to_value(res).unwrap_or_else(|_| json!({}))))
        }
        "ui_check_update" => {
            let channel = args.get("channel").and_then(Value::as_str);
            let include_engram = args.get("include_engram").and_then(Value::as_bool).unwrap_or(true);
            match ui_backend::check_update(&live_ctx, channel, include_engram) {
                Ok(res) => {
                    let msg = if res.agy_cortext.update_available {
                        format!(
                            "发现 agy-cortext 新版本 {}",
                            res.agy_cortext.latest_tag.as_deref().unwrap_or("")
                        )
                    } else {
                        format!(
                            "agy-cortext 当前已是最新 v{}",
                            res.agy_cortext.current_version.as_deref().unwrap_or("?")
                        )
                    };
                    Ok(tool_ok(msg, serde_json::to_value(res).unwrap_or_else(|_| json!({}))))
                }
                Err(err) => Ok(tool_err(format!("{err:#}"))),
            }
        }
        "ui_apply_update" => {
            let Some(target) = args.get("target").and_then(Value::as_str) else {
                return (Ok(tool_err("ui_apply_update requires string `target`")), PostResponseAction::None);
            };
            let channel = args.get("channel").and_then(Value::as_str);
            let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
            match ui_backend::apply_update(&live_ctx, target, channel, force) {
                Ok(res) => Ok(tool_ok(res.message.clone(), serde_json::to_value(res).unwrap_or_else(|_| json!({})))),
                Err(err) => Ok(tool_err(format!("{err:#}"))),
            }
        }
        "ui_restart_server" => {
            #[cfg(not(unix))]
            {
                let target = resolve_restart_binary().ok();
                let msg = "Windows 不支持原地 exec 热重启，请在 Antigravity 中重新连接 MCP 服务";
                let payload = json!({
                    "ok": false,
                    "restarting": false,
                    "binary_path": target.as_ref().map(|p| p.display().to_string()),
                    "running_version": SERVER_VERSION,
                    "message": msg
                });
                return (Ok(tool_ok(msg, payload)), PostResponseAction::None);
            }
            #[cfg(unix)]
            match resolve_restart_binary() {
                Ok(target) if target.is_file() => {
                    let payload = json!({
                        "ok": true,
                        "restarting": true,
                        "binary_path": target.display().to_string(),
                        "running_version": SERVER_VERSION,
                        "message": "正在原地热重启 agy-cortext mcp-ui 后端服务…"
                    });
                    return (
                        Ok(tool_ok("正在原地热重启 agy-cortext mcp-ui 后端服务…", payload)),
                        PostResponseAction::ExecRestart,
                    );
                }
                Ok(target) => Ok(tool_err(format!(
                    "找不到可重启的二进制文件：{}",
                    target.display()
                ))),
                Err(err) => Ok(tool_err(format!("解析二进制路径失败：{err:#}"))),
            }
        }
        "ui_get_ops_status" => match ui_backend::get_ops_status(&live_ctx) {
            Ok(status) => {
                let text = format!(
                    "全局积压 {} 条，失败会话 {} 条，后端 {}。",
                    status.backlog_global,
                    status.failed_sessions.len(),
                    status.phase1_backend
                );
                Ok(tool_ok(text, serde_json::to_value(status).unwrap_or_else(|_| json!({}))))
            }
            Err(err) => Ok(tool_err(format!("{err:#}"))),
        },
        "ui_trigger_consolidate" => {
            let cwd_opt = match parse_optional_string(&args, "cwd") {
                Ok(v) => v.filter(|s| !s.trim().is_empty()),
                Err(msg) => return (Ok(tool_err(msg)), PostResponseAction::None),
            };
            match ui_backend::trigger_consolidate_with_cwd(
                &live_ctx,
                cwd_opt.as_deref().map(Path::new),
            ) {
                Ok(res) => Ok(tool_ok(
                    res.message.clone(),
                    serde_json::to_value(res).unwrap_or_else(|_| json!({})),
                )),
                Err(err) => Ok(tool_err(format!("{err:#}"))),
            }
        }
        "ui_release_lease" => {
            let Some(run_id) = args.get("run_id").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) else {
                return (Ok(tool_err("ui_release_lease requires non-empty string `run_id`")), PostResponseAction::None);
            };
            match ui_backend::release_lease(&live_ctx, run_id.trim()) {
                Ok(val) => Ok(tool_ok(format!("已释放租约 {run_id}"), val)),
                Err(err) => Ok(tool_err(format!("{err:#}"))),
            }
        }
        "ui_scan_external_sessions" => {
            let sources = args
                .get("sources")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let days = args.get("days").and_then(Value::as_i64);
            let target_repo = args
                .get("target_repo")
                .and_then(Value::as_str)
                .map(str::to_string);
            let status_filter = args
                .get("status_filter")
                .and_then(Value::as_str)
                .map(str::to_string);
            let query = args.get("query").and_then(Value::as_str).map(str::to_string);
            let include_archived = args.get("include_archived").and_then(Value::as_bool);
            let include_subagents = args
                .get("include_subagents")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .map(|n| n as usize);
            let offset = args
                .get("offset")
                .and_then(Value::as_u64)
                .map(|n| n as usize);
            let params = ui_backend::ScanExternalSessionsParams {
                sources,
                days,
                target_repo,
                status_filter,
                query,
                include_archived,
                include_subagents,
                limit,
                offset,
            };
            match ui_backend::scan_external_sessions_ui(&live_ctx, &params) {
                Ok(report) => {
                    let msg = format!("已扫描到 {} 条匹配的外部会话", report.total_matched);
                    Ok(tool_ok(msg, serde_json::to_value(report).unwrap_or_else(|_| json!({}))))
                }
                Err(err) => Ok(tool_err(format!("{err:#}"))),
            }
        }
        "ui_preview_external_session" => {
            let Some(source_kind) = args.get("source_kind").and_then(Value::as_str) else {
                return (Ok(tool_err("ui_preview_external_session requires string `source_kind`")), PostResponseAction::None);
            };
            let Some(source_path) = args.get("source_path").and_then(Value::as_str) else {
                return (Ok(tool_err("ui_preview_external_session requires string `source_path`")), PostResponseAction::None);
            };
            let max_turns = args
                .get("max_turns")
                .and_then(Value::as_u64)
                .map(|n| n as usize)
                .unwrap_or(16);
            match ui_backend::preview_external_session_ui(&live_ctx, source_kind, source_path, max_turns) {
                Ok(preview) => {
                    let msg = format!(
                        "预览 {}（{} 轮用户输入）",
                        preview.conversation_id, preview.user_turns
                    );
                    Ok(tool_ok(msg, serde_json::to_value(preview).unwrap_or_else(|_| json!({}))))
                }
                Err(err) => Ok(tool_err(format!("{err:#}"))),
            }
        }
        "ui_trigger_external_import" => {
            let sources = args
                .get("sources")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let session_ids = args
                .get("session_ids")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let params = ui_backend::TriggerExternalImportParams {
                sources,
                session_ids,
                target_repo: args
                    .get("target_repo")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                days: args.get("days").and_then(Value::as_i64),
                limit: args.get("limit").and_then(Value::as_u64).map(|n| n as usize),
                all_repos: args.get("all_repos").and_then(Value::as_bool).unwrap_or(true),
                cwd: args.get("cwd").and_then(Value::as_str).map(str::to_string),
                include_archived: args.get("include_archived").and_then(Value::as_bool),
                min_idle_minutes: args.get("min_idle_minutes").and_then(Value::as_u64),
            };
            match ui_backend::trigger_external_import(&live_ctx, &params) {
                Ok(res) => Ok(tool_ok(
                    res.message.clone(),
                    serde_json::to_value(res).unwrap_or_else(|_| json!({})),
                )),
                Err(err) => Ok(tool_err(format!("{err:#}"))),
            }
        }
        unknown => Err((-32602, format!("unknown tool: {unknown}"))),
    };
    (res, PostResponseAction::None)
}

/// Handle a single JSON-RPC 2.0 message, returning an optional response and post-flush action.
pub fn handle_jsonrpc_message_with_action(ctx: &Ctx, msg: &Value) -> (Option<Value>, PostResponseAction) {
    let method = msg.get("method").and_then(Value::as_str);
    // JSON-RPC notification (no `id` field): do not reply.
    let Some(id) = msg.get("id").cloned() else {
        return (None, PostResponseAction::None);
    };

    let Some(method) = method else {
        return (Some(err_response(id, -32600, "Invalid Request: missing method")), PostResponseAction::None);
    };
    let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));

    match method {
        "initialize" => {
            let version = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(DEFAULT_PROTOCOL_VERSION);
            (
                Some(ok_response(
                    id,
                    json!({
                        "protocolVersion": version,
                        "capabilities": {
                            "tools": { "listChanged": true },
                            "resources": {}
                        },
                        "serverInfo": {
                            "name": SERVER_NAME,
                            "version": SERVER_VERSION
                        }
                    }),
                )),
                PostResponseAction::None,
            )
        }
        "ping" => (Some(ok_response(id, json!({}))), PostResponseAction::None),
        "resources/list" => (
            Some(ok_response(
                id,
                json!({
                    "resources": [
                        {
                            "uri": UI_RESOURCE_URI,
                            "name": "Cortext 记忆管理面板",
                            "description": "Antigravity 双层记忆总览、手册管理与整理模型配置界面",
                            "mimeType": UI_RESOURCE_MIME,
                            "_meta": {
                                "ui": { "prefersBorder": false }
                            }
                        }
                    ]
                }),
            )),
            PostResponseAction::None,
        ),
        "resources/templates/list" => (
            Some(ok_response(id, json!({ "resourceTemplates": [] }))),
            PostResponseAction::None,
        ),
        "resources/read" => {
            let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
            if uri != UI_RESOURCE_URI {
                return (
                    Some(err_response(id, -32002, format!("Resource not found: {uri}"))),
                    PostResponseAction::None,
                );
            }
            let html = load_ui_html();
            (
                Some(ok_response(
                    id,
                    json!({
                        "contents": [
                            {
                                "uri": UI_RESOURCE_URI,
                                "mimeType": UI_RESOURCE_MIME,
                                "text": html.as_ref(),
                                "_meta": {
                                    "ui": { "prefersBorder": false }
                                }
                            }
                        ]
                    }),
                )),
                PostResponseAction::None,
            )
        }
        "tools/list" => (
            Some(ok_response(id, json!({ "tools": tool_definitions() }))),
            PostResponseAction::None,
        ),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return (
                    Some(err_response(id, -32602, "Invalid params: missing tool name")),
                    PostResponseAction::None,
                );
            };
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let (result, action) = dispatch_tool_call(ctx, name, args);
            match result {
                Ok(res) => (Some(ok_response(id, res)), action),
                Err((code, message)) => (Some(err_response(id, code, message)), PostResponseAction::None),
            }
        }
        other => (
            Some(err_response(id, -32601, format!("Method not found: {other}"))),
            PostResponseAction::None,
        ),
    }
}

/// Handle a single JSON-RPC 2.0 message; returns `None` for notifications.
pub fn handle_jsonrpc_message(ctx: &Ctx, msg: &Value) -> Option<Value> {
    handle_jsonrpc_message_with_action(ctx, msg).0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Framing {
    NewlineJson,
    ContentLength,
}

const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
const MAX_HEADER_LINE_BYTES: usize = 8 * 1024;
const MAX_HEADER_COUNT: usize = 32;

/// Read a single `\n`-terminated line up to `max_bytes`, failing with `InvalidData`
/// before allocating unbounded memory if a peer sends an oversized line.
fn read_bounded_line<R: BufRead>(reader: &mut R, max_bytes: usize) -> io::Result<Option<String>> {
    let mut buf = Vec::new();
    loop {
        let avail = reader.fill_buf()?;
        if avail.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            break;
        }
        if let Some(nl) = avail.iter().position(|&b| b == b'\n') {
            let take = nl + 1;
            if buf.len().saturating_add(take) > max_bytes {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("MCP frame line exceeds limit ({max_bytes} bytes)"),
                ));
            }
            buf.extend_from_slice(&avail[..take]);
            reader.consume(take);
            break;
        }
        let chunk_len = avail.len();
        if buf.len().saturating_add(chunk_len) > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("MCP frame line exceeds limit ({max_bytes} bytes)"),
            ));
        }
        buf.extend_from_slice(avail);
        reader.consume(chunk_len);
    }
    String::from_utf8(buf)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn read_next_frame<R: BufRead>(reader: &mut R) -> io::Result<Option<(Framing, String)>> {
    loop {
        let Some(first) = read_bounded_line(reader, MAX_FRAME_BYTES)? else {
            return Ok(None);
        };
        let trimmed = first.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Standard MCP stdio newline-delimited JSON starts with `{` or `[`.
        if trimmed.starts_with('{') || trimmed.starts_with('[') {
            return Ok(Some((Framing::NewlineJson, trimmed.to_string())));
        }
        // Otherwise check whether this is a Content-Length / header-framed LSP/MCP message
        // (accepting arbitrary header order such as `Content-Type` before `Content-Length`).
        if let Some((hdr_name, hdr_val)) = trimmed.split_once(':') {
            let name_ok = !hdr_name.is_empty()
                && hdr_name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-');
            if name_ok {
                let mut content_len: Option<usize> = None;
                if hdr_name.eq_ignore_ascii_case("content-length") {
                    let parsed: usize = hdr_val.trim().parse().map_err(|_| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("invalid Content-Length: {:?}", hdr_val.trim()),
                        )
                    })?;
                    content_len = Some(parsed);
                }
                for _ in 0..MAX_HEADER_COUNT {
                    let Some(hdr_line) = read_bounded_line(reader, MAX_HEADER_LINE_BYTES)? else {
                        break;
                    };
                    let h = hdr_line.trim();
                    if h.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':')
                        && k.trim().eq_ignore_ascii_case("content-length")
                    {
                        let parsed: usize = v.trim().parse().map_err(|_| {
                            io::Error::new(
                                io::ErrorKind::InvalidData,
                                format!("invalid Content-Length: {:?}", v.trim()),
                            )
                        })?;
                        content_len = Some(parsed);
                    }
                }
                let len = content_len.ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "header-framed MCP message missing Content-Length",
                    )
                })?;
                if len > MAX_FRAME_BYTES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("Content-Length {len} exceeds maximum allowed frame size ({MAX_FRAME_BYTES} bytes)"),
                    ));
                }
                let mut buf = vec![0u8; len];
                reader.read_exact(&mut buf)?;
                let body = String::from_utf8(buf)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                return Ok(Some((Framing::ContentLength, body)));
            }
        }
        return Ok(Some((Framing::NewlineJson, trimmed.to_string())));
    }
}

#[derive(Serialize)]
struct UiResourceMeta {
    #[serde(rename = "prefersBorder")]
    prefers_border: bool,
}

#[derive(Serialize)]
struct ResourceMetaEnvelope {
    ui: UiResourceMeta,
}

#[derive(Serialize)]
struct BorrowedResourceContent<'a> {
    uri: &'static str,
    #[serde(rename = "mimeType")]
    mime_type: &'static str,
    text: &'a str,
    #[serde(rename = "_meta")]
    meta: ResourceMetaEnvelope,
}

#[derive(Serialize)]
struct BorrowedResourcesReadResult<'a> {
    contents: [BorrowedResourceContent<'a>; 1],
}

#[derive(Serialize)]
struct BorrowedJsonRpcOk<'a, T: Serialize> {
    jsonrpc: &'static str,
    id: &'a Value,
    result: T,
}

fn write_raw_frame<W: Write>(
    writer: &mut W,
    framing: Framing,
    serialized: &[u8],
) -> io::Result<()> {
    match framing {
        Framing::NewlineJson => {
            writer.write_all(serialized)?;
            writer.write_all(b"\n")?;
        }
        Framing::ContentLength => {
            write!(writer, "Content-Length: {}\r\n\r\n", serialized.len())?;
            writer.write_all(serialized)?;
        }
    }
    writer.flush()
}

fn write_frame_serializable<W: Write, T: Serialize>(
    writer: &mut W,
    framing: Framing,
    payload: &T,
) -> io::Result<()> {
    let serialized = serde_json::to_vec(payload)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_raw_frame(writer, framing, &serialized)
}

fn write_frame<W: Write>(writer: &mut W, framing: Framing, payload: &Value) -> io::Result<()> {
    write_frame_serializable(writer, framing, payload)
}

/// Write `resources/read` directly from the pre-escaped embedded HTML (or borrowed override)
/// without cloning into `serde_json::Value` or re-escaping 150-200 KB on every view open.
fn try_write_ui_resource_direct<W: Write>(
    writer: &mut W,
    framing: Framing,
    msg: &Value,
) -> io::Result<bool> {
    if msg.get("method").and_then(Value::as_str) != Some("resources/read") {
        return Ok(false);
    }
    let Some(id) = msg.get("id") else {
        return Ok(false);
    };
    let uri = msg
        .get("params")
        .and_then(|p| p.get("uri"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if uri != UI_RESOURCE_URI {
        return Ok(false);
    }
    if !has_ui_html_override() {
        let id_json = serde_json::to_string(id)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let html_json = preescaped_embedded_html();
        let mut serialized = Vec::with_capacity(html_json.len() + id_json.len() + 192);
        serialized.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":");
        serialized.extend_from_slice(id_json.as_bytes());
        serialized.extend_from_slice(b",\"result\":{\"contents\":[{\"uri\":\"");
        serialized.extend_from_slice(UI_RESOURCE_URI.as_bytes());
        serialized.extend_from_slice(b"\",\"mimeType\":\"");
        serialized.extend_from_slice(UI_RESOURCE_MIME.as_bytes());
        serialized.extend_from_slice(b"\",\"text\":");
        serialized.extend_from_slice(html_json.as_bytes());
        serialized.extend_from_slice(b",\"_meta\":{\"ui\":{\"prefersBorder\":false}}}]}}");
        write_raw_frame(writer, framing, &serialized)?;
        return Ok(true);
    }
    let html = load_ui_html();
    let payload = BorrowedJsonRpcOk {
        jsonrpc: "2.0",
        id,
        result: BorrowedResourcesReadResult {
            contents: [BorrowedResourceContent {
                uri: UI_RESOURCE_URI,
                mime_type: UI_RESOURCE_MIME,
                text: html.as_ref(),
                meta: ResourceMetaEnvelope {
                    ui: UiResourceMeta {
                        prefers_border: false,
                    },
                },
            }],
        },
    };
    write_frame_serializable(writer, framing, &payload)?;
    Ok(true)
}

/// Slow network-bound or heavy scan UI tools that run off the stdin/stdout loop so
/// they never head-of-line block `resources/read`, `ping`, or `open_cortext_dashboard`.
/// Mutating tools and fast local reads stay on the main loop to preserve causal ordering.
fn is_offthread_network_tool(msg: &Value) -> bool {
    if msg.get("method").and_then(Value::as_str) != Some("tools/call") {
        return false;
    }
    matches!(
        msg.get("params")
            .and_then(|p| p.get("name"))
            .and_then(Value::as_str),
        Some(
            "ui_check_update"
                | "ui_fetch_gateway_models"
                | "ui_apply_update"
                | "ui_scan_external_sessions"
        )
    )
}

/// Main-loop mutating tools that drain any in-flight off-thread workers before executing
/// so config/state changes never race with earlier background scans or updates.
fn is_mutating_tool(msg: &Value) -> bool {
    if msg.get("method").and_then(Value::as_str) != Some("tools/call") {
        return false;
    }
    matches!(
        msg.get("params")
            .and_then(|p| p.get("name"))
            .and_then(Value::as_str),
        Some(
            "ui_mutate_memory"
                | "ui_mutate_handbook"
                | "ui_save_config"
                | "ui_release_lease"
                | "ui_trigger_consolidate"
                | "ui_trigger_external_import"
                | "memory_add_note"
        )
    )
}

const MAX_OFFTHREAD_WORKERS: usize = 4;

struct InFlightGuard(Arc<(Mutex<usize>, Condvar)>);

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.0;
        let mut count = lock.lock().unwrap_or_else(|e| e.into_inner());
        *count = count.saturating_sub(1);
        cvar.notify_all();
    }
}

fn run_offthread_worker<W, F>(
    tracker: Arc<(Mutex<usize>, Condvar)>,
    writer: Arc<Mutex<W>>,
    framing: Framing,
    req_id: Value,
    work: F,
) where
    W: Write,
    F: FnOnce() -> Option<Value>,
{
    let _guard = InFlightGuard(tracker);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
    let resp = match outcome {
        Ok(maybe_resp) => maybe_resp,
        Err(_) => Some(err_response(
            req_id,
            -32603,
            "Internal server error (worker panicked)",
        )),
    };
    if let Some(resp) = resp {
        let mut out = writer.lock().unwrap_or_else(|e| e.into_inner());
        let _ = write_frame(&mut *out, framing, &resp);
    }
}

fn serve_io_concurrent<R: Read, W: Write + Send + 'static>(
    ctx: &Ctx,
    input: R,
    output: W,
    allow_exec_restart: bool,
    enable_prewarm: bool,
    periodic: Option<&crate::periodic::PeriodicSchedulerHandle>,
) -> Result<Option<Framing>> {
    let mut reader = BufReader::new(input);
    let writer = Arc::new(Mutex::new(output));
    let in_flight = Arc::new((Mutex::new(0usize), Condvar::new()));
    let prewarmed = AtomicBool::new(false);

    let wait_in_flight_zero = |tracker: &Arc<(Mutex<usize>, Condvar)>| {
        let (lock, cvar) = &**tracker;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        while *guard > 0 {
            guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
    };

    while let Some((framing, raw)) = read_next_frame(&mut reader)? {
        let parsed: Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(err) => {
                let resp = err_response(Value::Null, -32700, format!("Parse error: {err}"));
                let mut out = writer.lock().unwrap_or_else(|e| e.into_inner());
                write_frame(&mut *out, framing, &resp)?;
                continue;
            }
        };
        if parsed.get("method").and_then(Value::as_str) == Some("resources/read") {
            let mut out = writer.lock().unwrap_or_else(|e| e.into_inner());
            if try_write_ui_resource_direct(&mut *out, framing, &parsed)? {
                continue;
            }
        }
        if is_offthread_network_tool(&parsed)
            && let Some(req_id) = parsed.get("id").cloned()
        {
            let (lock, cvar) = &*in_flight;
            let mut count = lock.lock().unwrap_or_else(|e| e.into_inner());
            while *count >= MAX_OFFTHREAD_WORKERS {
                count = cvar.wait(count).unwrap_or_else(|e| e.into_inner());
            }
            *count += 1;
            drop(count);

            let worker_ctx = ctx.clone();
            let worker_writer = Arc::clone(&writer);
            let worker_tracker = Arc::clone(&in_flight);
            let worker_msg = parsed;
            let spawn_err_id = req_id.clone();
            if let Err(spawn_err) = std::thread::Builder::new()
                .name("agy-cortext-mcp-worker".to_string())
                .spawn(move || {
                    run_offthread_worker(
                        worker_tracker,
                        worker_writer,
                        framing,
                        req_id,
                        move || handle_jsonrpc_message_with_action(&worker_ctx, &worker_msg).0,
                    );
                })
            {
                let _guard = InFlightGuard(Arc::clone(&in_flight));
                let resp = err_response(
                    spawn_err_id,
                    -32603,
                    format!("Failed to spawn worker thread: {spawn_err}"),
                );
                let mut out = writer.lock().unwrap_or_else(|e| e.into_inner());
                write_frame(&mut *out, framing, &resp)?;
            }
            continue;
        }

        if is_mutating_tool(&parsed) {
            wait_in_flight_zero(&in_flight);
        }
        let is_init = parsed.get("method").and_then(Value::as_str) == Some("initialize");
        let (resp, action) = handle_jsonrpc_message_with_action(ctx, &parsed);
        if allow_exec_restart && action == PostResponseAction::ExecRestart {
            wait_in_flight_zero(&in_flight);
            if let Some(resp) = resp {
                let mut out = writer.lock().unwrap_or_else(|e| e.into_inner());
                write_frame(&mut *out, framing, &resp)?;
            }
            return Ok(Some(framing));
        }
        if let Some(resp) = resp {
            let mut out = writer.lock().unwrap_or_else(|e| e.into_inner());
            write_frame(&mut *out, framing, &resp)?;
        }
        if let Some(sched) = periodic
            && parsed.get("method").and_then(Value::as_str) == Some("tools/call")
            && parsed
                .get("params")
                .and_then(|p| p.get("name"))
                .and_then(Value::as_str)
                == Some("ui_save_config")
        {
            sched.notify_config_changed();
        }
        if enable_prewarm && is_init && !prewarmed.swap(true, Ordering::AcqRel) {
            let warm_ctx = ctx.clone();
            let _ = std::thread::Builder::new()
                .name("agy-cortext-prewarm".to_string())
                .spawn(move || {
                    let _ = preescaped_embedded_html();
                    ui_backend::prewarm_startup_caches(&warm_ctx);
                });
        }
    }
    wait_in_flight_zero(&in_flight);
    Ok(None)
}

/// Run the MCP stdio loop against arbitrary reader/writer streams (used by tests & main).
pub fn serve_io<R: Read, W: Write>(ctx: &Ctx, input: R, output: W) -> Result<()> {
    let _ = serve_io_with_restart(ctx, input, output, false)?;
    Ok(())
}

fn serve_io_with_restart<R: Read, W: Write>(
    ctx: &Ctx,
    input: R,
    mut output: W,
    allow_exec_restart: bool,
) -> Result<Option<Framing>> {
    let mut reader = BufReader::new(input);
    while let Some((framing, raw)) = read_next_frame(&mut reader)? {
        let parsed: Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(err) => {
                let resp = err_response(Value::Null, -32700, format!("Parse error: {err}"));
                write_frame(&mut output, framing, &resp)?;
                continue;
            }
        };
        if try_write_ui_resource_direct(&mut output, framing, &parsed)? {
            continue;
        }
        let (resp, action) = handle_jsonrpc_message_with_action(ctx, &parsed);
        if let Some(resp) = resp {
            write_frame(&mut output, framing, &resp)?;
        }
        if allow_exec_restart && action == PostResponseAction::ExecRestart {
            return Ok(Some(framing));
        }
    }
    Ok(None)
}

fn exec_restart(framing: Framing) -> io::Error {
    #[cfg(unix)]
    {
        let target = match resolve_restart_binary() {
            Ok(p) => p,
            Err(err) => return io::Error::other(format!("resolve restart binary: {err}")),
        };
        let tag = match framing {
            Framing::ContentLength => "cl",
            Framing::NewlineJson => "nl",
        };
        Command::new(target)
            .arg("mcp-ui")
            .env(ENV_MCP_UI_RESTARTED, tag)
            .exec()
    }
    #[cfg(not(unix))]
    {
        let _ = framing;
        io::Error::new(
            io::ErrorKind::Unsupported,
            "in-place exec restart is only supported on Unix",
        )
    }
}

/// Entrypoint for `agy-cortext mcp-ui`.
pub fn run_stdio_server(ctx: &Ctx) -> Result<()> {
    let _ = capture_startup_exe_id();
    if let Ok(tag) = std::env::var(ENV_MCP_UI_RESTARTED) {
        // SAFETY: `run_stdio_server` runs single-threaded at process start before any worker threads exist.
        unsafe { std::env::remove_var(ENV_MCP_UI_RESTARTED) };
        let framing = if tag == "cl" {
            Framing::ContentLength
        } else {
            Framing::NewlineJson
        };
        let stdout = io::stdout();
        let mut out = stdout.lock();
        let _ = write_frame(
            &mut out,
            framing,
            &json!({
                "jsonrpc": "2.0",
                "method": "notifications/tools/list_changed"
            }),
        );
    }

    loop {
        let scheduler = crate::periodic::PeriodicSchedulerHandle::start(ctx);
        let stdin = io::stdin();
        let restart_framing =
            serve_io_concurrent(ctx, stdin.lock(), io::stdout(), true, true, Some(&scheduler))?;
        scheduler.stop();
        match restart_framing {
            Some(framing) => {
                let err = exec_restart(framing);
                eprintln!("agy-cortext mcp-ui: in-place exec restart failed: {err}");
            }
            None => return Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn mcp_protocol_initialize_resources_and_tools_metadata() {
        let tmp = TempDir::new().unwrap();
        let ctx = Ctx::for_home(tmp.path());

        let init = handle_jsonrpc_message(
            &ctx,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}),
        )
        .unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
        assert!(init["result"]["capabilities"]["tools"].is_object());
        assert!(init["result"]["capabilities"]["resources"].is_object());
        assert_eq!(init["result"]["serverInfo"]["name"], SERVER_NAME);

        // Notification yields no response.
        assert!(handle_jsonrpc_message(&ctx, &json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).is_none());

        // Ping.
        let ping = handle_jsonrpc_message(&ctx, &json!({"jsonrpc": "2.0", "id": 2, "method": "ping"})).unwrap();
        assert_eq!(ping["result"], json!({}));

        // Resources list & read.
        let rlist = handle_jsonrpc_message(&ctx, &json!({"jsonrpc": "2.0", "id": 3, "method": "resources/list"})).unwrap();
        let resources = rlist["result"]["resources"].as_array().unwrap();
        assert_eq!(resources.len(), 1);
        assert_eq!(resources[0]["uri"], UI_RESOURCE_URI);
        assert_eq!(resources[0]["mimeType"], UI_RESOURCE_MIME);
        assert_eq!(resources[0]["_meta"]["ui"]["prefersBorder"], false);

        let rread = handle_jsonrpc_message(
            &ctx,
            &json!({"jsonrpc": "2.0", "id": 4, "method": "resources/read", "params": {"uri": UI_RESOURCE_URI}}),
        )
        .unwrap();
        let content = &rread["result"]["contents"][0];
        assert_eq!(content["mimeType"], UI_RESOURCE_MIME);
        assert!(!content["text"].as_str().unwrap().is_empty());

        // Tools list: open_cortext_dashboard + 4 model-visible memory_* tools + 19 app-only ui_* tools (24 total).
        let tlist = handle_jsonrpc_message(&ctx, &json!({"jsonrpc": "2.0", "id": 5, "method": "tools/list"})).unwrap();
        let tools = tlist["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 24);

        let open = tools.iter().find(|t| t["name"] == "open_cortext_dashboard").unwrap();
        assert_eq!(open["_meta"]["ui"]["resourceUri"], UI_RESOURCE_URI);
        assert_eq!(
            open["_meta"]["com.google.antigravity/ui"]["entrypoints"],
            json!([{"type": "global", "title": "Cortext 记忆"}])
        );

        for name in ["memory_list", "memory_read", "memory_search", "memory_add_note"] {
            let tool = tools
                .iter()
                .find(|t| t["name"] == name)
                .unwrap_or_else(|| panic!("missing model-visible tool {name}"));
            assert!(
                tool.get("_meta").is_none(),
                "{name} must be model-visible (no app-only visibility metadata)"
            );
        }

        let app_tools: Vec<&Value> = tools.iter().filter(|t| t["name"].as_str().unwrap().starts_with("ui_")).collect();
        assert_eq!(app_tools.len(), 19);
        for t in &app_tools {
            assert_eq!(t["_meta"]["ui"]["visibility"], json!(["app"]), "{}", t["name"]);
        }
        for name in [
            "ui_scan_external_sessions",
            "ui_preview_external_session",
            "ui_trigger_external_import",
        ] {
            assert!(
                app_tools.iter().any(|t| t["name"] == name),
                "missing external import app tool {name}"
            );
        }

        // Verify Q13 & config schema contracts.
        let mut_hb = tools.iter().find(|t| t["name"] == "ui_mutate_handbook").unwrap();
        let hb_actions = mut_hb["inputSchema"]["properties"]["action"]["enum"].as_array().unwrap();
        assert!(!hb_actions.contains(&json!("save_handbook")));
        assert!(mut_hb["inputSchema"]["properties"]["keep_extensions"].is_object());

        let mut_mem = tools.iter().find(|t| t["name"] == "ui_mutate_memory").unwrap();
        let mem_actions = mut_mem["inputSchema"]["properties"]["action"]["enum"].as_array().unwrap();
        assert!(!mem_actions.contains(&json!("create")));
        assert!(!mem_actions.contains(&json!("update")));

        let save_cfg = tools.iter().find(|t| t["name"] == "ui_save_config").unwrap();
        let auto_props = &save_cfg["inputSchema"]["properties"]["config"]["properties"]["auto_consolidate"]["properties"];
        assert_eq!(auto_props["min_idle_minutes"]["maximum"], 10080);
        assert_eq!(auto_props["max_fail_count"]["maximum"], 100);
        assert_eq!(auto_props["periodic_interval_minutes"]["maximum"], 10080);
        assert_eq!(auto_props["periodic_window_enabled"]["type"], "boolean");
        assert_eq!(auto_props["periodic_window_start"]["type"], "string");
        assert_eq!(auto_props["periodic_window_end"]["type"], "string");
        let p2_proto = save_cfg["inputSchema"]["properties"]["config"]["properties"]["phase2"]["properties"]["gateway_protocol"]["enum"]
            .as_array()
            .unwrap();
        for expected in ["", "anthropic_messages", "openai_responses", "openai_chat"] {
            assert!(p2_proto.contains(&json!(expected)), "missing {expected}");
        }
        let ext_props = &save_cfg["inputSchema"]["properties"]["config"]["properties"]["external_sources"]["properties"];
        assert!(ext_props["claude_code"].is_object());
        assert!(ext_props["dsh"].is_object());
        assert!(ext_props["codex"].is_object());

        // ui_get_ops_status works on an empty home.
        let ops = handle_jsonrpc_message(
            &ctx,
            &json!({"jsonrpc": "2.0", "id": 8, "method": "tools/call", "params": {"name": "ui_get_ops_status", "arguments": {}}}),
        )
        .unwrap();
        assert!(ops["result"]["isError"].is_null());
        assert_eq!(ops["result"]["structuredContent"]["backlog_global"], 0);
        assert_eq!(ops["result"]["structuredContent"]["phase1_backend"], "native");

        // ui_trigger_consolidate refuses cleanly in native mode.
        let trig = handle_jsonrpc_message(
            &ctx,
            &json!({"jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": {"name": "ui_trigger_consolidate", "arguments": {}}}),
        )
        .unwrap();
        assert_eq!(trig["result"]["structuredContent"]["started"], false);

        // ui_release_lease validates required run_id.
        let bad_rel = handle_jsonrpc_message(
            &ctx,
            &json!({"jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": {"name": "ui_release_lease", "arguments": {}}}),
        )
        .unwrap();
        assert_eq!(bad_rel["result"]["isError"], true);

        // ui_get_config includes runtime binary status.
        let cfg = handle_jsonrpc_message(
            &ctx,
            &json!({"jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {"name": "ui_get_config", "arguments": {}}}),
        )
        .unwrap();
        let runtime = &cfg["result"]["structuredContent"]["runtime"];
        assert_eq!(runtime["running_version"], SERVER_VERSION);
        assert!(runtime["binary_stale"].is_boolean());

        // ui_restart_server requests an in-place exec restart on Unix, and honestly reports unsupported on Windows.
        let (restart_resp, action) = handle_jsonrpc_message_with_action(
            &ctx,
            &json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": "ui_restart_server", "arguments": {}}}),
        );
        let restart_val = restart_resp.unwrap();
        #[cfg(unix)]
        {
            assert_eq!(action, PostResponseAction::ExecRestart);
            assert_eq!(restart_val["result"]["structuredContent"]["ok"], true);
            assert_eq!(restart_val["result"]["structuredContent"]["restarting"], true);
        }
        #[cfg(not(unix))]
        {
            assert_eq!(action, PostResponseAction::None);
            assert_eq!(restart_val["result"]["structuredContent"]["ok"], false);
            assert_eq!(restart_val["result"]["structuredContent"]["restarting"], false);
        }
        assert_eq!(init["result"]["capabilities"]["tools"]["listChanged"], true);
    }

    #[test]
    fn memory_tools_list_read_search_add_note_heat_and_workspace_busy() {
        use crate::state_db::StateDb;
        let tmp = TempDir::new().unwrap();
        let ctx = Ctx::for_home(tmp.path());
        ctx.memory_paths().ensure_root_layout().unwrap();

        let repo_id = "demo__12345678";
        let proj_rollouts = ctx.project_dir(repo_id).join("rollout_summaries");
        fs::create_dir_all(&proj_rollouts).unwrap();
        fs::write(
            ctx.global_dir().join("memory_summary.md"),
            "v1\n\n## User Profile\nDev\n\n## User preferences\n- Prefer offline builds\n\n## General Tips\n- Check logs\n\n## What's in Memory\n- global\n",
        )
        .unwrap();
        let rollout_rel = format!("projects/{repo_id}/rollout_summaries/2026-12-25_kernel-Ab12.md");
        fs::write(
            ctx.memory_root.join(&rollout_rel),
            "thread_id: t-kern\nupdated_at: 2026-12-25T00:00:00Z\n\nLine1: Alpha-Token\nLine2: spacer\nLine3: Beta_Marker!\n",
        )
        .unwrap();

        // 1. memory_list
        let listed = handle_jsonrpc_message(
            &ctx,
            &json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_list","arguments":{"path":"global"}}}),
        )
        .unwrap();
        assert!(listed["result"]["isError"].is_null(), "{listed}");
        let entries = listed["result"]["structuredContent"]["entries"].as_array().unwrap();
        assert!(entries.iter().any(|e| e["path"] == "global/memory_summary.md"));

        // 2. memory_read records direct recall heat into state.db
        let read_resp = handle_jsonrpc_message(
            &ctx,
            &json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"memory_read","arguments":{"path":rollout_rel,"line_offset":4,"max_lines":3}}}),
        )
        .unwrap();
        assert!(read_resp["result"]["isError"].is_null(), "{read_resp}");
        assert!(read_resp["result"]["structuredContent"]["content"].as_str().unwrap().contains("Alpha-Token"));
        let db = StateDb::open_readonly(&ctx.state_db_path()).unwrap().unwrap();
        let u = db.usage(&format!("file:{rollout_rel}")).unwrap().unwrap();
        assert_eq!(u.usage_count, 1);
        assert_eq!(u.repo_id.as_deref(), Some(repo_id));
        drop(db);

        // 3. memory_search supports both all_within_lines forms + normalized and records recall heat
        for mode in [
            json!({"all_within_lines": {"line_count": 3}}),
            json!({"type": "all_within_lines", "line_count": 3}),
        ] {
            let sr = handle_jsonrpc_message(
                &ctx,
                &json!({
                    "jsonrpc": "2.0",
                    "id": 3,
                    "method": "tools/call",
                    "params": {
                        "name": "memory_search",
                        "arguments": {
                            "queries": ["alpha token", "beta marker"],
                            "match_mode": mode,
                            "case_sensitive": false,
                            "normalized": true
                        }
                    }
                }),
            )
            .unwrap();
            assert!(sr["result"]["isError"].is_null(), "{sr}");
            let matches = sr["result"]["structuredContent"]["matches"].as_array().unwrap();
            assert_eq!(matches.len(), 1, "{sr}");
            assert_eq!(matches[0]["path"], rollout_rel);
        }
        let db = StateDb::open_readonly(&ctx.state_db_path()).unwrap().unwrap();
        assert_eq!(db.usage(&format!("file:{rollout_rel}")).unwrap().unwrap().usage_count, 3);
        drop(db);

        // 4. memory_add_note writes by slug and explicit filename, and rejects under active workspace lease
        let note_slug = handle_jsonrpc_message(
            &ctx,
            &json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"memory_add_note","arguments":{"slug":"pref-test","note":"Use offline mode sk-abcdefghijklmnopqrstuvwxyz123456"}}}),
        )
        .unwrap();
        assert!(note_slug["result"]["isError"].is_null(), "{note_slug}");
        let note_path = note_slug["result"]["structuredContent"]["path"].as_str().unwrap();
        let saved_note = fs::read_to_string(ctx.memory_root.join(note_path)).unwrap();
        assert!(saved_note.contains("[REDACTED_SECRET]"));
        assert!(!saved_note.contains("sk-abcdefghijklmnopqrstuvwxyz"));

        let note_exact = handle_jsonrpc_message(
            &ctx,
            &json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"memory_add_note","arguments":{"filename":"2026-12-25T10-11-12-exact.md","note":"Exact filename note"}}}),
        )
        .unwrap();
        assert!(note_exact["result"]["isError"].is_null(), "{note_exact}");
        assert_eq!(note_exact["result"]["structuredContent"]["filename"], "2026-12-25T10-11-12-exact.md");

        // Active lease blocks memory_add_note with WorkspaceBusy
        let db = StateDb::open(&ctx.state_db_path()).unwrap();
        let now = chrono::Utc::now();
        let exp = crate::state_db::now_rfc3339(now + chrono::Duration::minutes(20));
        db.start_run_with_lease("run-mcp-busy", "global", &ctx.staging_root().join("run-mcp-busy"), "run-mcp-busy", &exp, now)
            .unwrap();
        drop(db);
        let busy = handle_jsonrpc_message(
            &ctx,
            &json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"memory_add_note","arguments":{"note":"Blocked note"}}}),
        )
        .unwrap();
        assert_eq!(busy["result"]["isError"], true);
        assert!(
            busy["result"]["content"][0]["text"].as_str().unwrap().contains("WorkspaceBusy"),
            "{busy}"
        );

        // 5. Removed save_handbook / create / update actions return tool errors
        let bad_save = handle_jsonrpc_message(
            &ctx,
            &json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"ui_mutate_handbook","arguments":{"action":"save_handbook","scope":"global","content":"v1\n"}}}),
        )
        .unwrap();
        assert_eq!(bad_save["result"]["isError"], true);
        for act in ["create", "update"] {
            let bad_mem = handle_jsonrpc_message(
                &ctx,
                &json!({"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"ui_mutate_memory","arguments":{"action":act,"ids":[1]}}}),
            )
            .unwrap();
            assert_eq!(bad_mem["result"]["isError"], true);
        }
    }

    #[test]
    fn stdio_handles_newline_and_content_length_framing() {
        let tmp = TempDir::new().unwrap();
        let ctx = Ctx::for_home(tmp.path());

        let nl_in = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n";
        let mut nl_out = Vec::new();
        serve_io(&ctx, nl_in.as_bytes(), &mut nl_out).unwrap();
        let out_str = String::from_utf8(nl_out).unwrap();
        assert_eq!(out_str.lines().count(), 1);
        let parsed: Value = serde_json::from_str(out_str.trim()).unwrap();
        assert_eq!(parsed["id"], 1);
        assert_eq!(parsed["result"], json!({}));

        let body = r#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#;
        let cl_in = format!("Content-Length: {}\r\n\r\n{body}", body.len());
        let mut cl_out = Vec::new();
        serve_io(&ctx, cl_in.as_bytes(), &mut cl_out).unwrap();
        let cl_str = String::from_utf8(cl_out).unwrap();
        assert!(cl_str.starts_with("Content-Length:"));
        let (_, json_part) = cl_str.split_once("\r\n\r\n").unwrap();
        let cl_parsed: Value = serde_json::from_str(json_part).unwrap();
        assert_eq!(cl_parsed["id"], 7);
    }

    #[test]
    fn open_dashboard_returns_ops_and_direct_resource_matches_value_path() {
        let tmp = TempDir::new().unwrap();
        let ctx = Ctx::for_home(tmp.path());

        let dash = handle_jsonrpc_message(
            &ctx,
            &json!({"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"open_cortext_dashboard","arguments":{}}}),
        )
        .unwrap();
        assert!(dash["result"]["isError"].is_null(), "{dash}");
        let sc = &dash["result"]["structuredContent"];
        assert!(sc["overview"].is_object(), "{sc}");
        assert!(sc["initial_memories"].is_object(), "{sc}");
        assert_eq!(sc["ops"]["backlog_global"], sc["overview"]["backlog_sessions"], "{sc}");
        assert_eq!(sc["ops"]["phase1_backend"], "native", "{sc}");

        let req = json!({"jsonrpc":"2.0","id":12,"method":"resources/read","params":{"uri":UI_RESOURCE_URI}});
        let via_value = handle_jsonrpc_message(&ctx, &req).unwrap();
        let mut raw_buf = Vec::new();
        assert!(try_write_ui_resource_direct(&mut raw_buf, Framing::NewlineJson, &req).unwrap());
        let via_direct: Value = serde_json::from_slice(&raw_buf).unwrap();
        assert_eq!(via_direct, via_value);
    }

    #[test]
    fn serve_io_concurrent_delivers_fast_and_offthread_responses() {
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex};

        struct SharedBuf(Arc<Mutex<Vec<u8>>>);
        impl Write for SharedBuf {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let tmp = TempDir::new().unwrap();
        let ctx = Ctx::for_home(tmp.path());
        let input = format!(
            "{}\n{}\n{}\n{}\n",
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"ui_fetch_gateway_models","arguments":{"gateway_url":"http://127.0.0.1:1"}}}),
            json!({"jsonrpc":"2.0","id":3,"method":"ping"}),
            json!({"jsonrpc":"2.0","id":4,"method":"resources/read","params":{"uri":UI_RESOURCE_URI}}),
        );
        let shared = Arc::new(Mutex::new(Vec::new()));
        let action = serve_io_concurrent(
            &ctx,
            input.as_bytes(),
            SharedBuf(Arc::clone(&shared)),
            false,
            false,
            None,
        )
        .unwrap();
        assert!(action.is_none());

        let text = String::from_utf8(shared.lock().unwrap().clone()).unwrap();
        let by_id: HashMap<i64, Value> = text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| {
                let v: Value = serde_json::from_str(l).unwrap();
                (v["id"].as_i64().unwrap(), v)
            })
            .collect();
        assert_eq!(by_id.len(), 4, "expected all 4 responses: {by_id:?}");
        assert!(by_id[&1]["result"]["serverInfo"]["name"].is_string());
        assert!(by_id[&2]["result"]["structuredContent"]["ok"].is_boolean());
        assert_eq!(by_id[&3]["result"], json!({}));
        assert_eq!(by_id[&4]["result"]["contents"][0]["uri"], UI_RESOURCE_URI);
    }

    #[cfg(unix)]
    #[test]
    fn compute_binary_stale_detects_atomic_replacement_through_symlink() {
        use std::os::unix::fs::symlink;
        let tmp = TempDir::new().unwrap();
        let real_dir = tmp.path().join("user-bin");
        let link_dir = tmp.path().join("sys-bin");
        fs::create_dir_all(&real_dir).unwrap();
        fs::create_dir_all(&link_dir).unwrap();

        let real_bin = real_dir.join("agy-cortext");
        fs::write(&real_bin, b"v1").unwrap();
        let link_bin = link_dir.join("agy-cortext");
        symlink(&real_bin, &link_bin).unwrap();

        let resolved = crate::updater::resolve_binary_target(&link_bin);
        let initial_meta = fs::metadata(&resolved).unwrap();
        let startup_id = Some((initial_meta.dev(), initial_meta.ino()));
        assert_eq!(
            compute_binary_stale(startup_id, Some(&link_bin), Some(&resolved)),
            (false, None)
        );

        // Atomic rename creates a new inode while keeping the symlink path identical.
        let tmp_new = real_dir.join(".agy-cortext.tmp");
        fs::write(&tmp_new, b"v2").unwrap();
        fs::rename(&tmp_new, &real_bin).unwrap();
        assert_eq!(
            compute_binary_stale(startup_id, Some(&link_bin), Some(&resolved)),
            (true, Some("replaced"))
        );
        assert_eq!(
            compute_binary_stale(startup_id, Some(Path::new("/tmp/agy-cortext (deleted)")), Some(&resolved)),
            (true, Some("deleted"))
        );
    }

    #[test]
    fn read_next_frame_rejects_oversized_content_length_and_handles_content_type_first() {
        // Content-Type header BEFORE Content-Length must still parse as Content-Length framing.
        let body = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
        let wire = format!(
            "Content-Type: application/vscode-jsonrpc; charset=utf-8\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let mut reader = BufReader::new(wire.as_bytes());
        let (framing, parsed_body) = read_next_frame(&mut reader).unwrap().unwrap();
        assert_eq!(framing, Framing::ContentLength);
        assert_eq!(parsed_body, body);

        // Oversized Content-Length (> 16 MiB) must be rejected immediately with InvalidData.
        let huge = b"Content-Length: 16777217\r\n\r\n{}";
        let mut huge_reader = BufReader::new(&huge[..]);
        let err = read_next_frame(&mut huge_reader).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{err}");
    }

    #[cfg(not(unix))]
    #[test]
    fn ui_restart_server_reports_unsupported_on_non_unix() {
        let tmp = TempDir::new().unwrap();
        let ctx = Ctx::for_home(tmp.path());
        let (resp, action) = handle_jsonrpc_message_with_action(
            &ctx,
            &json!({
                "jsonrpc": "2.0",
                "id": 99,
                "method": "tools/call",
                "params": { "name": "ui_restart_server", "arguments": {} }
            }),
        );
        assert_eq!(action, PostResponseAction::None);
        let resp = resp.unwrap();
        let sc = &resp["result"]["structuredContent"];
        assert_eq!(sc["ok"], json!(false), "{resp}");
        assert_eq!(sc["restarting"], json!(false), "{resp}");
        assert!(sc["message"].as_str().unwrap_or("").contains("Windows"), "{resp}");
    }

    #[test]
    fn worker_panic_releases_in_flight_guard_without_deadlock() {
        let tracker = Arc::new((Mutex::new(1usize), Condvar::new()));
        let out = Arc::new(Mutex::new(Vec::<u8>::new()));
        let t_clone = Arc::clone(&tracker);
        let o_clone = Arc::clone(&out);
        std::thread::spawn(move || {
            run_offthread_worker(t_clone, o_clone, Framing::NewlineJson, json!(42), || {
                panic!("simulated worker panic");
            });
        })
        .join()
        .unwrap();

        let (lock, _cvar) = &*tracker;
        assert_eq!(*lock.lock().unwrap(), 0, "InFlightGuard must decrement count on panic");
        let text = String::from_utf8(out.lock().unwrap().clone()).unwrap();
        let parsed: Value = serde_json::from_str(text.trim()).unwrap();
        assert_eq!(parsed["id"], json!(42));
        assert_eq!(parsed["error"]["code"], json!(-32603));
    }

    #[test]
    fn offthread_dispatch_excludes_mutations_and_handbook_reads() {
        for sync_tool in [
            "ui_mutate_memory",
            "ui_get_handbooks",
            "ui_mutate_handbook",
            "ui_save_config",
            "ui_release_lease",
            "ui_list_memories",
        ] {
            let msg = json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": sync_tool, "arguments": {} }
            });
            assert!(
                !is_offthread_network_tool(&msg),
                "{sync_tool} must run synchronously on the main loop to preserve causal ordering"
            );
        }
        for async_tool in [
            "ui_check_update",
            "ui_fetch_gateway_models",
            "ui_apply_update",
            "ui_scan_external_sessions",
        ] {
            let msg = json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": { "name": async_tool, "arguments": {} }
            });
            assert!(
                is_offthread_network_tool(&msg),
                "{async_tool} should remain off-thread"
            );
        }
    }

    #[test]
    fn serve_io_concurrent_preserves_causal_order_for_handbooks_and_memory_mutations() {
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex};

        struct SharedBuf(Arc<Mutex<Vec<u8>>>);
        impl Write for SharedBuf {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        for iter in 0..8 {
            let tmp = TempDir::new().unwrap();
            let ctx = Ctx::for_home(tmp.path());
            let global_rollouts = ctx.memory_root.join("global/rollout_summaries");
            fs::create_dir_all(&global_rollouts).unwrap();
            let rel = "global/rollout_summaries/2026-12-25_order_check-ab12c.md";
            fs::write(
                ctx.memory_root.join(rel),
                "thread_id: conv-order\nupdated_at: 2026-12-25T00:00:00Z\n\nOrder test\n",
            )
            .unwrap();
            codex_memory_core::workspace::reset_git_repository(&ctx.memory_root, "seed").unwrap();

            // Seed Engram observation for pin -> unforced soft_delete (blocked) -> forced soft_delete -> list.
            fs::create_dir_all(&ctx.engram_data_dir).unwrap();
            let conn = rusqlite::Connection::open(ctx.engram_db_path()).unwrap();
            conn.execute_batch(
                "CREATE TABLE observations (id INTEGER PRIMARY KEY AUTOINCREMENT, type TEXT, title TEXT, content TEXT,
                    project TEXT, scope TEXT, topic_key TEXT, pinned INTEGER DEFAULT 0,
                    revision_count INTEGER DEFAULT 1, duplicate_count INTEGER DEFAULT 1,
                    created_at TEXT DEFAULT '2026-12-25 00:00:00', updated_at TEXT DEFAULT '2026-12-25 00:00:00',
                    deleted_at TEXT);
                 INSERT INTO observations (type, title, content, project, scope, topic_key, pinned)
                 VALUES ('decision', 'Order Test', 'Body', 'global', 'personal', 'order/test', 0);",
            )
            .unwrap();
            drop(conn);

            let input = format!(
                "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n",
                json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"ui_get_handbooks","arguments":{"scope":"global"}}}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"ui_mutate_handbook","arguments":{"action":"delete_rollout","rel_path":rel}}}),
                json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"ui_get_handbooks","arguments":{"scope":"global"}}}),
                json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"ui_mutate_memory","arguments":{"action":"pin","ids":[1]}}}),
                json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"ui_mutate_memory","arguments":{"action":"soft_delete","ids":[1]}}}),
                json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"ui_mutate_memory","arguments":{"action":"unpin","ids":[1]}}}),
                json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"ui_list_memories","arguments":{}}}),
                json!({"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"ui_mutate_memory","arguments":{"action":"pin","ids":[1]}}}),
            );
            let shared = Arc::new(Mutex::new(Vec::new()));
            serve_io_concurrent(&ctx, input.as_bytes(), SharedBuf(Arc::clone(&shared)), false, false, None)
                .unwrap();

            let text = String::from_utf8(shared.lock().unwrap().clone()).unwrap();
            let by_id: HashMap<i64, Value> = text
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(|l| {
                    let v: Value = serde_json::from_str(l).unwrap();
                    (v["id"].as_i64().unwrap(), v)
                })
                .collect();
            assert_eq!(by_id.len(), 8, "iter={iter}");
            assert_eq!(
                by_id[&1]["result"]["structuredContent"]["rollouts"].as_array().unwrap().len(),
                1,
                "iter={iter}: initial ui_get_handbooks must see rollout before delete_rollout"
            );
            assert_eq!(by_id[&2]["result"]["structuredContent"]["ok"], json!(true), "iter={iter}");
            assert_eq!(
                by_id[&3]["result"]["structuredContent"]["rollouts"].as_array().unwrap().len(),
                0,
                "iter={iter}: post-delete ui_get_handbooks must see rollout removed"
            );
            assert_eq!(by_id[&4]["result"]["structuredContent"]["ok"], json!(true), "iter={iter}");
            assert_eq!(
                by_id[&5]["result"]["structuredContent"]["ok"],
                json!(false),
                "iter={iter}: unforced soft_delete after pin must be blocked"
            );
            assert_eq!(
                by_id[&5]["result"]["structuredContent"]["pinned_blocked_ids"],
                json!([1]),
                "iter={iter}"
            );
            assert_eq!(by_id[&6]["result"]["structuredContent"]["ok"], json!(true), "iter={iter}");
            assert_eq!(
                by_id[&7]["result"]["structuredContent"]["items"][0]["pinned"],
                json!(false),
                "iter={iter}: ui_list_memories must observe unpin before subsequent pin"
            );
            assert_eq!(by_id[&8]["result"]["structuredContent"]["ok"], json!(true), "iter={iter}");
        }
    }
}
