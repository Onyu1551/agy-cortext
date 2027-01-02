//! `agy-cortext doctor [--cwd <path>] [--json] [--probe-gateway]`.
//!
//! Strictly read-only self-diagnostics across `engram`, `git` / `~/.agy-cortext/.git`,
//! `state.db`, `config.json` & `AGY_CORTEXT_*` env overrides, dual-layer
//! `memory_summary.md` health & budgets, and optional SSRF-guarded gateway probe.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use codex_memory_core::prompts::{
    DEFAULT_GLOBAL_MAX_CHARS, DEFAULT_GLOBAL_MAX_TOKENS, DEFAULT_PROJECT_MAX_CHARS,
    DEFAULT_PROJECT_MAX_TOKENS,
};
use codex_memory_core::redact::{estimate_tokens, redact_text};
use codex_memory_core::storage::{CODEX_V2_SUMMARY_MAX_BYTES, validate_memory_summary_strict};
use codex_memory_core::workspace::{
    current_head_sha, has_actionable_git_status_readonly, is_own_valid_git_repo,
};
use serde::Serialize;
use serde_json::{Value, json};

use crate::config::{
    BACKEND_GATEWAY, CONFIG_VERSION, ConfigData, Ctx, ENV_AUTO_CONSOLIDATE,
    ENV_AUTO_CONSOLIDATE_COOLDOWN_MINUTES, ENV_AUTO_CONSOLIDATE_MAX_HOURS,
    ENV_AUTO_CONSOLIDATE_MIN_SESSIONS, ENV_AUTO_MODEL, ENV_AUTO_UPDATE, ENV_ENGRAM_BIN_FALLBACK,
    ENV_ENGRAM_DATA_DIR, ENV_EXTERNAL_CLAUDE_ENABLED, ENV_EXTERNAL_CODEX_ENABLED,
    ENV_EXTERNAL_CODEX_INCLUDE_ARCHIVED, ENV_EXTERNAL_DSH_ENABLED, ENV_MANUAL_MODEL,
    ENV_MAX_FAIL_COUNT, ENV_MIN_IDLE_MINUTES, ENV_PERIODIC_INTERVAL_MINUTES,
    ENV_PERIODIC_WINDOW_ENABLED, ENV_PERIODIC_WINDOW_END, ENV_PERIODIC_WINDOW_START,
    ENV_PHASE1_BACKEND, ENV_PHASE1_CONCURRENCY,
    ENV_PHASE1_GATEWAY_API_KEY_ENV, ENV_PHASE1_GATEWAY_MODEL, ENV_PHASE1_GATEWAY_PROTOCOL,
    ENV_PHASE1_GATEWAY_URL, ENV_PHASE1_MAX_CHARS, ENV_PHASE1_MODEL, ENV_PHASE2_DISABLE_THINKING,
    ENV_PHASE2_GATEWAY_MODEL, ENV_PHASE2_GATEWAY_PROTOCOL, ENV_PHASE2_REASONING_EFFORT,
    ENV_UPDATE_CHANNEL, ENV_UPDATE_REPO, IN_FLIGHT_RUN_WINDOW_MINUTES, PersistedConfigFile,
    is_valid_update_repo_slug, load_config_state_with_env, validate_config_data,
};
use crate::engram::EngramReader;
use crate::gateway::probe_gateway_authorized;
use crate::hooks::is_valid_v2_summary_structure;
use crate::repo_id::{RepoInfo, resolve_repo};
use crate::state_db::StateDb;
use crate::status::run_cmd_stdout_with_timeout;

const DOCTOR_CMD_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REPORTED_DIRTY_FILES: usize = 20;

const CONFIG_STATE_ENV_VARS: &[&str] = &[
    ENV_AUTO_CONSOLIDATE,
    ENV_AUTO_MODEL,
    ENV_AUTO_CONSOLIDATE_MIN_SESSIONS,
    ENV_AUTO_CONSOLIDATE_MAX_HOURS,
    ENV_AUTO_CONSOLIDATE_COOLDOWN_MINUTES,
    ENV_MIN_IDLE_MINUTES,
    ENV_MAX_FAIL_COUNT,
    ENV_PERIODIC_INTERVAL_MINUTES,
    ENV_PERIODIC_WINDOW_ENABLED,
    ENV_PERIODIC_WINDOW_START,
    ENV_PERIODIC_WINDOW_END,
    ENV_MANUAL_MODEL,
    ENV_PHASE1_BACKEND,
    ENV_PHASE1_MODEL,
    ENV_PHASE1_GATEWAY_URL,
    ENV_PHASE1_GATEWAY_MODEL,
    ENV_PHASE1_GATEWAY_PROTOCOL,
    ENV_PHASE1_GATEWAY_API_KEY_ENV,
    ENV_PHASE1_CONCURRENCY,
    ENV_PHASE2_GATEWAY_MODEL,
    ENV_PHASE2_GATEWAY_PROTOCOL,
    ENV_PHASE2_DISABLE_THINKING,
    ENV_PHASE2_REASONING_EFFORT,
    ENV_AUTO_UPDATE,
    ENV_UPDATE_CHANNEL,
    ENV_EXTERNAL_CLAUDE_ENABLED,
    ENV_EXTERNAL_DSH_ENABLED,
    ENV_EXTERNAL_CODEX_ENABLED,
    ENV_EXTERNAL_CODEX_INCLUDE_ARCHIVED,
];

const REDACTED_ENV_VALUE: &str = "[REDACTED]";

const SENSITIVE_ENV_NAME_MARKERS: &[&str] = &[
    "KEY",
    "TOKEN",
    "SECRET",
    "PASSWORD",
    "PASSWD",
    "AUTH",
    "CREDENTIAL",
];

fn normalize_env_key_for_case(key: &str, case_insensitive: bool) -> String {
    if case_insensitive {
        key.to_ascii_uppercase()
    } else {
        key.to_string()
    }
}

fn build_env_map(
    vars: impl IntoIterator<Item = (String, String)>,
    case_insensitive: bool,
) -> BTreeMap<String, String> {
    vars.into_iter()
        .filter(|(_, v)| !v.trim().is_empty())
        .map(|(k, v)| (normalize_env_key_for_case(&k, case_insensitive), v))
        .collect()
}

fn lookup_env<'a>(
    env_map: &'a BTreeMap<String, String>,
    key: &str,
    case_insensitive: bool,
) -> Option<&'a String> {
    if case_insensitive {
        env_map.get(&key.to_ascii_uppercase())
    } else {
        env_map.get(key)
    }
}

fn is_sensitive_env_var_name(
    name: &str,
    configured_gateway_api_key_envs: &[&str],
    case_insensitive: bool,
) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return false;
    }
    let upper = trimmed.to_ascii_uppercase();
    // Explicitly exempt the meta-setting that holds an env var *name*, not a secret value.
    let is_gateway_key_env_meta = if case_insensitive {
        upper == ENV_PHASE1_GATEWAY_API_KEY_ENV
    } else {
        trimmed == ENV_PHASE1_GATEWAY_API_KEY_ENV
    };
    if is_gateway_key_env_meta {
        return false;
    }
    if configured_gateway_api_key_envs.iter().any(|&configured| {
        let configured = configured.trim();
        !configured.is_empty() && upper == configured.to_ascii_uppercase()
    }) {
        return true;
    }
    SENSITIVE_ENV_NAME_MARKERS
        .iter()
        .any(|marker| upper.contains(marker))
}

fn format_doctor_env_value(
    name: &str,
    raw: &str,
    configured_gateway_api_key_envs: &[&str],
    case_insensitive: bool,
) -> String {
    if is_sensitive_env_var_name(name, configured_gateway_api_key_envs, case_insensitive) {
        REDACTED_ENV_VALUE.to_string()
    } else {
        redact_text(raw)
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct DoctorOpts {
    pub probe_gateway: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Ok,
    Warn,
    Fail,
}

impl CheckStatus {
    fn tag(self) -> &'static str {
        match self {
            CheckStatus::Ok => "OK",
            CheckStatus::Warn => "WARN",
            CheckStatus::Fail => "FAIL",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DoctorCheck {
    pub id: String,
    pub status: CheckStatus,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    pub details: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DoctorSummary {
    pub ok: usize,
    pub warn: usize,
    pub fail: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DoctorReport {
    pub ok: bool,
    pub status: CheckStatus,
    pub version: String,
    pub cwd: String,
    pub repo_id: String,
    pub engram_project: String,
    pub memory_root: String,
    pub summary: DoctorSummary,
    pub checks: Vec<DoctorCheck>,
}

pub fn run_doctor(ctx: &Ctx, cwd: &Path, opts: DoctorOpts) -> DoctorReport {
    run_doctor_with_env(ctx, cwd, opts, || std::env::vars().collect())
}

pub fn run_doctor_with_env<F>(
    ctx: &Ctx,
    cwd: &Path,
    opts: DoctorOpts,
    env_vars: F,
) -> DoctorReport
where
    F: Fn() -> Vec<(String, String)>,
{
    let repo = resolve_repo(cwd);
    let env_map = build_env_map(env_vars(), cfg!(windows));

    let mut checks = Vec::with_capacity(if opts.probe_gateway { 7 } else { 6 });
    checks.push(check_engram(ctx, &repo));
    checks.push(check_git(ctx));
    checks.push(check_state_db(ctx));

    let (config_check, persisted_config) = check_config(ctx, &env_map);
    checks.push(config_check);

    checks.push(check_handbook(
        "handbook_global",
        "global",
        &ctx.global_dir(),
        DEFAULT_GLOBAL_MAX_TOKENS,
        DEFAULT_GLOBAL_MAX_CHARS,
    ));
    checks.push(check_handbook(
        "handbook_project",
        &format!("project ({})", repo.repo_id),
        &ctx.project_dir(&repo.repo_id),
        DEFAULT_PROJECT_MAX_TOKENS,
        DEFAULT_PROJECT_MAX_CHARS,
    ));

    if opts.probe_gateway {
        checks.push(check_gateway(ctx, persisted_config.as_ref()));
    }

    let ok_count = checks.iter().filter(|c| c.status == CheckStatus::Ok).count();
    let warn_count = checks.iter().filter(|c| c.status == CheckStatus::Warn).count();
    let fail_count = checks.iter().filter(|c| c.status == CheckStatus::Fail).count();
    let overall = if fail_count > 0 {
        CheckStatus::Fail
    } else if warn_count > 0 {
        CheckStatus::Warn
    } else {
        CheckStatus::Ok
    };

    DoctorReport {
        ok: fail_count == 0,
        status: overall,
        version: env!("CARGO_PKG_VERSION").to_string(),
        cwd: cwd.display().to_string(),
        repo_id: repo.repo_id,
        engram_project: repo.engram_project,
        memory_root: ctx.memory_root.display().to_string(),
        summary: DoctorSummary { ok: ok_count, warn: warn_count, fail: fail_count },
        checks,
    }
}

fn check_engram(ctx: &Ctx, repo: &RepoInfo) -> DoctorCheck {
    let engram_bin = ctx.engram_bin();
    let engram_db = ctx.engram_db_path();

    let (bin_ok, bin_version, bin_error) = match &engram_bin {
        Some(bin) => {
            let mut cmd = Command::new(bin);
            cmd.arg("version").env("ENGRAM_NO_UPDATE_CHECK", "1");
            match run_cmd_stdout_with_timeout(&mut cmd, DOCTOR_CMD_TIMEOUT) {
                Some(out) if !out.is_empty() => {
                    let ver = out.lines().next().unwrap_or("").trim().to_string();
                    (true, Some(ver), None)
                }
                _ => (
                    false,
                    None,
                    Some(format!("failed to run `{} version` (non-zero exit or timeout)", bin.display())),
                ),
            }
        }
        None => (false, None, Some("engram binary not found in PATH or standard install locations".to_string())),
    };

    let mut db_exists = false;
    let mut db_missing_table = false;
    let mut obs_total: Option<i64> = None;
    let mut obs_repo: Option<i64> = None;
    let mut db_error: Option<String> = None;

    match fs::metadata(&engram_db) {
        Ok(meta) => {
            if !meta.is_file() {
                db_error = Some(format!("{} exists but is not a regular file", engram_db.display()));
            } else {
                db_exists = true;
                match EngramReader::open(&engram_db) {
                    Ok(Some(reader)) => match (
                        reader.count_all(),
                        reader.count_for_projects(&repo.engram_aliases()),
                    ) {
                        (Ok(total), Ok(repo_cnt)) => {
                            obs_total = Some(total);
                            obs_repo = Some(repo_cnt);
                        }
                        (Err(e), _) | (_, Err(e)) => {
                            db_error = Some(format!("failed to query engram.db: {e:#}"));
                        }
                    },
                    Ok(None) => {
                        db_missing_table = true;
                    }
                    Err(e) => {
                        db_error = Some(format!("failed to open engram.db: {e:#}"));
                    }
                }
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            db_error = Some(format!("cannot inspect {}: {err}", engram_db.display()));
        }
    }

    let ver_label = match bin_version.as_deref() {
        Some(v) if v.to_ascii_lowercase().starts_with("engram") => v.to_string(),
        Some(v) => format!("engram {v}"),
        None => "engram ?".to_string(),
    };
    let (status, message, hint) = if !bin_ok || db_error.is_some() {
        let mut reasons = Vec::new();
        if let Some(e) = &bin_error {
            reasons.push(e.clone());
        }
        if let Some(e) = &db_error {
            reasons.push(e.clone());
        }
        let hint = if !bin_ok {
            "Install `engram` (e.g. `agy-cortext update --target engram`) or set `AGY_CORTEXT_ENGRAM_BIN`."
        } else {
            "Verify `engram.db` permissions/integrity or point `ENGRAM_DATA_DIR` to a healthy Engram directory."
        };
        (CheckStatus::Fail, reasons.join("; "), Some(hint.to_string()))
    } else if !db_exists {
        (
            CheckStatus::Warn,
            format!(
                "{ver_label} available, but engram.db does not exist yet ({})",
                engram_db.display()
            ),
            Some("Run a session with `mem_save` or `/cortext-consolidate` to initialize engram.db.".to_string()),
        )
    } else if db_missing_table {
        (
            CheckStatus::Warn,
            format!("{ver_label} available, but engram.db is missing the `observations` table"),
            Some("Run `engram` once (or `mem_save`) to initialize its SQLite schema.".to_string()),
        )
    } else {
        (
            CheckStatus::Ok,
            format!(
                "{ver_label} ok; engram.db readable ({} total, {} for this repo)",
                obs_total.unwrap_or(0),
                obs_repo.unwrap_or(0)
            ),
            None,
        )
    };

    DoctorCheck {
        id: "engram".to_string(),
        status,
        message,
        hint,
        details: json!({
            "binary": engram_bin,
            "version": bin_version,
            "binary_error": bin_error,
            "db_path": engram_db,
            "db_exists": db_exists,
            "db_missing_table": db_missing_table,
            "observations_total": obs_total,
            "observations_repo": obs_repo,
            "db_error": db_error,
        }),
    }
}

fn check_git(ctx: &Ctx) -> DoctorCheck {
    let mut ver_cmd = Command::new("git");
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_COMMON_DIR",
        "GIT_CONFIG_PARAMETERS",
    ] {
        ver_cmd.env_remove(var);
    }
    ver_cmd.arg("--version").env("GIT_TERMINAL_PROMPT", "0");
    let git_version = run_cmd_stdout_with_timeout(&mut ver_cmd, DOCTOR_CMD_TIMEOUT)
        .filter(|s| !s.is_empty());

    let Some(git_ver) = git_version else {
        return DoctorCheck {
            id: "git".to_string(),
            status: CheckStatus::Fail,
            message: "git binary not found in PATH or timed out".to_string(),
            hint: Some("Install `git` and ensure it is available on PATH.".to_string()),
            details: json!({
                "git_available": false,
                "git_version": Value::Null,
                "memory_root": ctx.memory_root,
            }),
        };
    };

    let clean_root: PathBuf = ctx.memory_root.components().collect();
    let root_meta = match fs::symlink_metadata(&clean_root) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return DoctorCheck {
                id: "git".to_string(),
                status: CheckStatus::Warn,
                message: format!("{git_ver} available; memory root does not exist yet"),
                hint: Some("Memory workspace and its git baseline are created on first consolidation.".to_string()),
                details: json!({
                    "git_available": true,
                    "git_version": git_ver,
                    "memory_root": clean_root,
                    "root_exists": false,
                    "own_valid_git_repo": false,
                }),
            };
        }
        Err(err) => {
            return DoctorCheck {
                id: "git".to_string(),
                status: CheckStatus::Fail,
                message: format!("cannot inspect memory root {}: {err}", clean_root.display()),
                hint: None,
                details: json!({
                    "git_available": true,
                    "git_version": git_ver,
                    "memory_root": clean_root,
                }),
            };
        }
    };

    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return DoctorCheck {
            id: "git".to_string(),
            status: CheckStatus::Fail,
            message: format!("memory root must be a real directory (not a symlink): {}", clean_root.display()),
            hint: Some("Replace symlinked memory root with a dedicated local directory.".to_string()),
            details: json!({
                "git_available": true,
                "git_version": git_ver,
                "memory_root": clean_root,
                "root_is_symlink": root_meta.file_type().is_symlink(),
                "own_valid_git_repo": false,
            }),
        };
    }

    let dot_git = clean_root.join(".git");
    if let Err(err) = fs::symlink_metadata(&dot_git)
        && err.kind() == std::io::ErrorKind::NotFound
    {
        return DoctorCheck {
            id: "git".to_string(),
            status: CheckStatus::Warn,
            message: format!("{git_ver} available; {} has no .git baseline yet", clean_root.display()),
            hint: Some("Run `/cortext-consolidate` to initialize the single-commit git baseline.".to_string()),
            details: json!({
                "git_available": true,
                "git_version": git_ver,
                "memory_root": clean_root,
                "root_exists": true,
                "dot_git_exists": false,
                "own_valid_git_repo": false,
            }),
        };
    }

    if !is_own_valid_git_repo(&clean_root) {
        return DoctorCheck {
            id: "git".to_string(),
            status: CheckStatus::Fail,
            message: format!(
                "{} failed git repository integrity check (symlink, gitdir indirection, or corrupt .git)",
                dot_git.display()
            ),
            hint: Some(
                "Ensure `~/.agy-cortext/.git` is a real, non-symlink git directory belonging solely to `~/.agy-cortext`."
                    .to_string(),
            ),
            details: json!({
                "git_available": true,
                "git_version": git_ver,
                "memory_root": clean_root,
                "root_exists": true,
                "dot_git_exists": true,
                "own_valid_git_repo": false,
            }),
        };
    }

    let head_sha = match current_head_sha(&clean_root) {
        Ok(sha) => sha,
        Err(err) => {
            return DoctorCheck {
                id: "git".to_string(),
                status: CheckStatus::Fail,
                message: format!("failed to read HEAD commit in {}: {err}", clean_root.display()),
                hint: None,
                details: json!({
                    "git_available": true,
                    "git_version": git_ver,
                    "memory_root": clean_root,
                    "own_valid_git_repo": true,
                }),
            };
        }
    };

    let dirty_entries = match has_actionable_git_status_readonly(&clean_root) {
        Ok(entries) => entries,
        Err(err) => {
            return DoctorCheck {
                id: "git".to_string(),
                status: CheckStatus::Fail,
                message: format!("failed to inspect read-only git status in {}: {err}", clean_root.display()),
                hint: None,
                details: json!({
                    "git_available": true,
                    "git_version": git_ver,
                    "memory_root": clean_root,
                    "own_valid_git_repo": true,
                    "head_sha": head_sha,
                }),
            };
        }
    };

    let dirty_count = dirty_entries.len();
    let dirty_files: Vec<String> = dirty_entries
        .iter()
        .take(MAX_REPORTED_DIRTY_FILES)
        .map(|(code, path)| format!("{code} {path}"))
        .collect();

    let (status, message, hint) = if head_sha.is_none() {
        (
            CheckStatus::Warn,
            format!("{git_ver} ok; memory repo has no baseline commit yet"),
            Some("Run `/cortext-consolidate` to create the baseline commit.".to_string()),
        )
    } else if dirty_count > 0 {
        (
            CheckStatus::Warn,
            format!("{git_ver} ok; memory workspace has {dirty_count} uncommitted change(s)"),
            Some("An in-flight consolidation or manual edit may be present; check `state_db` leases or run `/cortext-consolidate`.".to_string()),
        )
    } else {
        let short_sha = head_sha.as_deref().map(|s| &s[..s.len().min(12)]).unwrap_or("-");
        (
            CheckStatus::Ok,
            format!("{git_ver} ok; memory repo clean at {short_sha}"),
            None,
        )
    };

    DoctorCheck {
        id: "git".to_string(),
        status,
        message,
        hint,
        details: json!({
            "git_available": true,
            "git_version": git_ver,
            "memory_root": clean_root,
            "root_exists": true,
            "dot_git_exists": true,
            "own_valid_git_repo": true,
            "head_sha": head_sha,
            "dirty_count": dirty_count,
            "dirty_files": dirty_files,
        }),
    }
}

fn check_state_db(ctx: &Ctx) -> DoctorCheck {
    let db_path = ctx.state_db_path();
    let fallback = chrono::Duration::minutes(IN_FLIGHT_RUN_WINDOW_MINUTES);
    match StateDb::inspect_readonly(&db_path, ctx.current_time(), fallback) {
        Err(err) => DoctorCheck {
            id: "state_db".to_string(),
            status: CheckStatus::Fail,
            message: format!("state.db inspection failed: {err:#}"),
            hint: Some(
                "Back up or inspect `~/.agy-cortext/state.db`; the next write via `StateDb::open_resilient` will move a corrupt DB aside and rebuild it."
                    .to_string(),
            ),
            details: json!({
                "path": db_path,
                "exists": db_path.exists(),
                "error": format!("{err:#}"),
            }),
        },
        Ok(insp) if !insp.exists => DoctorCheck {
            id: "state_db".to_string(),
            status: CheckStatus::Warn,
            message: format!("state.db does not exist yet ({})", db_path.display()),
            hint: Some("state.db is initialized automatically on the first hook or consolidation run.".to_string()),
            details: json!({
                "path": db_path,
                "exists": false,
                "expected_schema_version": insp.expected_schema_version,
            }),
        },
        Ok(insp) => {
            let (status, message, hint) = if !insp.quick_check_ok {
                (
                    CheckStatus::Fail,
                    format!(
                        "state.db failed SQLite PRAGMA quick_check: {}",
                        insp.quick_check_messages.join("; ")
                    ),
                    Some("Back up `~/.agy-cortext/state.db` before letting consolidation rebuild it.".to_string()),
                )
            } else if !insp.has_core_tables {
                (
                    CheckStatus::Warn,
                    format!(
                        "state.db exists (user_version={}) but core tables are missing",
                        insp.user_version
                    ),
                    Some("A migration may be in progress or the database is empty; next write will initialize tables.".to_string()),
                )
            } else if !insp.expired_leases.is_empty() {
                let first_id = &insp.expired_leases[0].run_id;
                (
                    CheckStatus::Warn,
                    format!(
                        "state.db quick_check ok (v{}), but {} stuck/expired consolidation lease(s) found",
                        insp.user_version,
                        insp.expired_leases.len()
                    ),
                    Some(format!(
                        "Next consolidation auto-expires stale leases, or clear manually with `agy-cortext consolidate fail --run-id {first_id} --reason \"stale lease\"`."
                    )),
                )
            } else if insp.user_version != insp.expected_schema_version {
                (
                    CheckStatus::Warn,
                    format!(
                        "state.db quick_check ok, but schema user_version is {} (expected {})",
                        insp.user_version, insp.expected_schema_version
                    ),
                    Some(if insp.user_version < insp.expected_schema_version {
                        "Older schema will migrate additively on the next write.".to_string()
                    } else {
                        "Database was written by a newer version of agy-cortext; consider updating this binary.".to_string()
                    }),
                )
            } else {
                let active_note = if insp.active_leases.is_empty() {
                    String::new()
                } else {
                    format!("; {} active lease(s) in flight", insp.active_leases.len())
                };
                (
                    CheckStatus::Ok,
                    format!(
                        "state.db quick_check ok (schema v{}, {} failed session(s){active_note})",
                        insp.user_version, insp.failed_sessions_count
                    ),
                    None,
                )
            };

            DoctorCheck {
                id: "state_db".to_string(),
                status,
                message,
                hint,
                details: json!({
                    "path": db_path,
                    "exists": true,
                    "quick_check_ok": insp.quick_check_ok,
                    "quick_check_messages": insp.quick_check_messages,
                    "user_version": insp.user_version,
                    "expected_schema_version": insp.expected_schema_version,
                    "has_core_tables": insp.has_core_tables,
                    "active_leases": insp.active_leases,
                    "expired_leases": insp.expired_leases,
                    "failed_sessions_count": insp.failed_sessions_count,
                }),
            }
        }
    }
}

fn check_config(
    ctx: &Ctx,
    env_map: &BTreeMap<String, String>,
) -> (DoctorCheck, Option<ConfigData>) {
    check_config_with_case(ctx, env_map, cfg!(windows))
}

fn check_config_with_case(
    ctx: &Ctx,
    env_map: &BTreeMap<String, String>,
    case_insensitive_env: bool,
) -> (DoctorCheck, Option<ConfigData>) {
    let config_path = ctx.config_path();
    let mut file_exists = false;
    let mut file_version: Option<u32> = None;
    let mut file_error: Option<String> = None;
    let mut persisted_config: Option<ConfigData> = None;

    match fs::symlink_metadata(&config_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                file_error = Some(format!(
                    "config.json must be a regular file (not a symlink or directory): {}",
                    config_path.display()
                ));
            } else {
                file_exists = true;
                match fs::read_to_string(&config_path) {
                    Ok(raw) => match serde_json::from_str::<PersistedConfigFile>(&raw) {
                        Ok(parsed) => {
                            file_version = Some(parsed.version);
                            let data: ConfigData = parsed.into();
                            match validate_config_data(&data) {
                                Ok(valid) => persisted_config = Some(valid),
                                Err(err) => {
                                    file_error = Some(format!("config.json validation failed: {err:#}"));
                                }
                            }
                        }
                        Err(err) => {
                            file_error = Some(format!("config.json parse error: {err}"));
                        }
                    },
                    Err(err) => {
                        file_error = Some(format!("failed to read config.json: {err}"));
                    }
                }
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            file_error = Some(format!("cannot inspect {}: {err}", config_path.display()));
        }
    }

    // Evaluate env overrides without re-reading a corrupt config.json (avoids stderr spam).
    let state_probe_path = if file_error.is_none() {
        config_path.as_path()
    } else {
        Path::new("")
    };
    let cfg_state = load_config_state_with_env(state_probe_path, |k| {
        lookup_env(env_map, k, case_insensitive_env).cloned()
    });
    let accepted_env_vars: HashSet<&str> = cfg_state
        .env_overrides
        .values()
        .map(|o| o.env_var.as_str())
        .collect();

    let mut sensitive_key_envs: Vec<&str> = Vec::new();
    for candidate in [
        Some(ctx.phase1.gateway_api_key_env.as_str()),
        Some(cfg_state.effective.phase1.gateway_api_key_env.as_str()),
        persisted_config
            .as_ref()
            .map(|c| c.phase1.gateway_api_key_env.as_str()),
    ]
    .into_iter()
    .flatten()
    {
        let trimmed = candidate.trim();
        if !trimmed.is_empty() && !sensitive_key_envs.contains(&trimmed) {
            sensitive_key_envs.push(trimmed);
        }
    }

    let mut active_env_overrides: BTreeMap<String, String> = BTreeMap::new();
    for (k, v) in env_map {
        if k.starts_with("AGY_CORTEXT_") || k == ENV_ENGRAM_BIN_FALLBACK || k == ENV_ENGRAM_DATA_DIR {
            active_env_overrides.insert(
                k.clone(),
                format_doctor_env_value(k, v, &sensitive_key_envs, case_insensitive_env),
            );
        }
    }

    let mut invalid_env_overrides: Vec<Value> = Vec::new();
    for &var in CONFIG_STATE_ENV_VARS {
        if let Some(raw) = lookup_env(env_map, var, case_insensitive_env)
            && !accepted_env_vars.contains(var)
        {
            invalid_env_overrides.push(json!({
                "env_var": var,
                "value": format_doctor_env_value(
                    var,
                    raw,
                    &sensitive_key_envs,
                    case_insensitive_env,
                ),
                "reason": "value ignored (failed validation or out of range)",
            }));
        }
    }
    if let Some(raw) = lookup_env(env_map, ENV_UPDATE_REPO, case_insensitive_env)
        && !is_valid_update_repo_slug(raw)
    {
        invalid_env_overrides.push(json!({
            "env_var": ENV_UPDATE_REPO,
            "value": format_doctor_env_value(
                ENV_UPDATE_REPO,
                raw,
                &sensitive_key_envs,
                case_insensitive_env,
            ),
            "reason": "must be a valid GitHub `owner/repo` slug",
        }));
    }
    if let Some(raw) = lookup_env(env_map, ENV_PHASE1_MAX_CHARS, case_insensitive_env) {
        let valid = raw.trim().parse::<usize>().is_ok_and(|v| v >= 2_000);
        if !valid {
            invalid_env_overrides.push(json!({
                "env_var": ENV_PHASE1_MAX_CHARS,
                "value": format_doctor_env_value(
                    ENV_PHASE1_MAX_CHARS,
                    raw,
                    &sensitive_key_envs,
                    case_insensitive_env,
                ),
                "reason": "must be an integer >= 2000",
            }));
        }
    }

    let version_mismatch = file_version.is_some_and(|v| v != CONFIG_VERSION);
    let key_env_name = ctx.phase1.gateway_api_key_env.trim();
    let gateway_api_key_env_present = if ctx.phase1.backend == BACKEND_GATEWAY && !key_env_name.is_empty() {
        Some(lookup_env(env_map, key_env_name, case_insensitive_env).is_some())
    } else {
        None
    };

    let (status, message, hint) = if let Some(err) = &file_error {
        (
            CheckStatus::Fail,
            err.clone(),
            Some("Fix `~/.agy-cortext/config.json` (or save valid settings from the Cortext dashboard).".to_string()),
        )
    } else if version_mismatch
        || !invalid_env_overrides.is_empty()
        || gateway_api_key_env_present == Some(false)
    {
        let mut issues = Vec::new();
        if let Some(v) = file_version
            && v != CONFIG_VERSION
        {
            issues.push(format!("unexpected config version {v} (expected {CONFIG_VERSION})"));
        }
        if !invalid_env_overrides.is_empty() {
            issues.push(format!("{} invalid AGY_CORTEXT_* env override(s) ignored", invalid_env_overrides.len()));
        }
        if gateway_api_key_env_present == Some(false) {
            issues.push(format!("configured gateway_api_key_env `{key_env_name}` is not set in environment"));
        }
        (
            CheckStatus::Warn,
            format!("config usable with warnings: {}", issues.join("; ")),
            Some("Review active environment variables and `~/.agy-cortext/config.json`.".to_string()),
        )
    } else {
        let base_msg = if file_exists {
            format!("config.json valid (v{}, backend={})", file_version.unwrap_or(CONFIG_VERSION), ctx.phase1.backend)
        } else {
            format!("using compiled defaults (no config.json, backend={})", ctx.phase1.backend)
        };
        let env_note = if active_env_overrides.is_empty() {
            String::new()
        } else {
            format!("; {} active env override(s)", active_env_overrides.len())
        };
        (CheckStatus::Ok, format!("{base_msg}{env_note}"), None)
    };

    let check = DoctorCheck {
        id: "config".to_string(),
        status,
        message,
        hint,
        details: json!({
            "path": config_path,
            "exists": file_exists,
            "version": file_version,
            "expected_version": CONFIG_VERSION,
            "backend": ctx.phase1.backend,
            "env_overrides": active_env_overrides,
            "invalid_env_overrides": invalid_env_overrides,
            "gateway_api_key_env": if key_env_name.is_empty() { Value::Null } else { json!(key_env_name) },
            "gateway_api_key_env_present": gateway_api_key_env_present,
            "error": file_error,
        }),
    };
    (check, persisted_config)
}

fn count_md_files(dir: &Path) -> usize {
    fs::read_dir(dir)
        .map(|it| {
            it.flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x == "md"))
                .count()
        })
        .unwrap_or(0)
}

fn check_handbook(
    id: &str,
    label: &str,
    dir: &Path,
    max_tokens: usize,
    max_chars: usize,
) -> DoctorCheck {
    let summary_path = dir.join("memory_summary.md");
    let rollout_count = count_md_files(&dir.join("rollout_summaries"));

    let meta = match fs::symlink_metadata(&summary_path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return DoctorCheck {
                id: id.to_string(),
                status: CheckStatus::Warn,
                message: format!("{label} memory_summary.md not yet generated ({rollout_count} rollout(s))"),
                hint: Some("Run `/cortext-consolidate` to generate this handbook.".to_string()),
                details: json!({
                    "scope": label,
                    "path": summary_path,
                    "exists": false,
                    "rollout_summaries": rollout_count,
                    "max_bytes": CODEX_V2_SUMMARY_MAX_BYTES,
                    "max_tokens": max_tokens,
                    "max_chars": max_chars,
                }),
            };
        }
        Err(err) => {
            return DoctorCheck {
                id: id.to_string(),
                status: CheckStatus::Fail,
                message: format!("cannot inspect {label} memory_summary.md: {err}"),
                hint: None,
                details: json!({
                    "scope": label,
                    "path": summary_path,
                    "error": err.to_string(),
                }),
            };
        }
    };

    if meta.file_type().is_symlink() || !meta.is_file() {
        return DoctorCheck {
            id: id.to_string(),
            status: CheckStatus::Fail,
            message: format!("{label} memory_summary.md must be a regular file (not a symlink)"),
            hint: Some("Remove the symlink and regenerate the handbook via `/cortext-consolidate`.".to_string()),
            details: json!({
                "scope": label,
                "path": summary_path,
                "exists": true,
                "is_symlink": meta.file_type().is_symlink(),
            }),
        };
    }

    let text = match fs::read_to_string(&summary_path) {
        Ok(t) => t,
        Err(err) => {
            return DoctorCheck {
                id: id.to_string(),
                status: CheckStatus::Fail,
                message: format!("failed to read {label} memory_summary.md: {err}"),
                hint: None,
                details: json!({
                    "scope": label,
                    "path": summary_path,
                    "exists": true,
                    "error": err.to_string(),
                }),
            };
        }
    };

    let bytes = text.len();
    let chars = text.chars().count();
    let tokens = estimate_tokens(&text);
    let valid_v1 = is_valid_v2_summary_structure(&text);
    let over_byte_cap = bytes >= CODEX_V2_SUMMARY_MAX_BYTES;
    let over_soft_budget = chars > max_chars || tokens > max_tokens;
    let over_budget = over_byte_cap || over_soft_budget;
    let validation_error = validate_memory_summary_strict(&text, max_tokens, max_chars)
        .err()
        .map(|e| e.to_string());

    let (status, message, hint) = if !valid_v1 || over_byte_cap {
        (
            CheckStatus::Fail,
            format!(
                "{label} memory_summary.md failed strict v1 check: {}",
                validation_error.as_deref().unwrap_or("invalid structure or >= 10,000 bytes")
            ),
            Some("Run `/cortext-consolidate` to re-distill a valid v1 summary under 10,000 bytes.".to_string()),
        )
    } else if over_soft_budget {
        (
            CheckStatus::Warn,
            format!(
                "{label} memory_summary.md exceeds soft budget ({chars}/{max_chars} chars, ~{tokens}/{max_tokens} tokens; {bytes} B < {CODEX_V2_SUMMARY_MAX_BYTES} B)"
            ),
            Some("Next consolidation will trim the summary back within token/char budgets.".to_string()),
        )
    } else {
        (
            CheckStatus::Ok,
            format!(
                "{label} summary healthy ({bytes} B, {chars} chars, ~{tokens} tokens, {rollout_count} rollout(s))"
            ),
            None,
        )
    };

    DoctorCheck {
        id: id.to_string(),
        status,
        message,
        hint,
        details: json!({
            "scope": label,
            "path": summary_path,
            "exists": true,
            "bytes": bytes,
            "max_bytes": CODEX_V2_SUMMARY_MAX_BYTES,
            "chars": chars,
            "max_chars": max_chars,
            "tokens_estimate": tokens,
            "max_tokens": max_tokens,
            "valid_v1": valid_v1,
            "over_byte_cap": over_byte_cap,
            "over_budget": over_budget,
            "rollout_summaries": rollout_count,
            "validation_error": validation_error,
        }),
    }
}

fn check_gateway(ctx: &Ctx, persisted_config: Option<&ConfigData>) -> DoctorCheck {
    let endpoint = ctx.phase1.gateway_url.trim();
    let key_env = Some(ctx.phase1.gateway_api_key_env.trim()).filter(|s| !s.is_empty());
    let saved_endpoint = persisted_config
        .map(|c| c.phase1.gateway_url.trim())
        .filter(|s| !s.is_empty());
    let saved_key_env = persisted_config
        .map(|c| c.phase1.gateway_api_key_env.trim())
        .filter(|s| !s.is_empty());

    let res = probe_gateway_authorized(endpoint, key_env, saved_endpoint, saved_key_env);

    if !res.ok {
        let err_msg = res
            .error
            .clone()
            .unwrap_or_else(|| "gateway probe failed".to_string());
        return DoctorCheck {
            id: "gateway".to_string(),
            status: CheckStatus::Fail,
            message: format!("gateway probe failed ({}): {err_msg}", res.endpoint),
            hint: Some(
                "Verify gateway URL/reachability; for remote gateways with an API key env var, save both fields in `~/.agy-cortext/config.json` before probing."
                    .to_string(),
            ),
            details: json!({
                "endpoint": res.endpoint,
                "backend": ctx.phase1.backend,
                "healthy": res.healthy,
                "latency_ms": res.latency_ms,
                "models_count": res.models.len(),
                "error": err_msg,
            }),
        };
    }

    let mut missing_models = Vec::new();
    if ctx.phase1.backend == BACKEND_GATEWAY && !res.models.is_empty() {
        let p1_model = ctx.phase1.gateway_model.trim();
        if !p1_model.is_empty() && !res.models.iter().any(|m| m.id == p1_model) {
            missing_models.push(format!("phase1.gateway_model={p1_model}"));
        }
        let p2_model = ctx.phase2.gateway_model.trim();
        if !p2_model.is_empty() && !res.models.iter().any(|m| m.id == p2_model) {
            missing_models.push(format!("phase2.gateway_model={p2_model}"));
        }
    }

    let (status, message, hint) = if !missing_models.is_empty() {
        (
            CheckStatus::Warn,
            format!(
                "gateway {} reachable ({} model(s), {} ms), but configured model(s) not listed: {}",
                res.endpoint,
                res.models.len(),
                res.latency_ms,
                missing_models.join(", ")
            ),
            Some("Run `agy-cortext gateway models` and select an exact model ID returned by `/v1/models`.".to_string()),
        )
    } else {
        (
            CheckStatus::Ok,
            format!(
                "gateway {} reachable ({} model(s), {} ms)",
                res.endpoint,
                res.models.len(),
                res.latency_ms
            ),
            None,
        )
    };

    DoctorCheck {
        id: "gateway".to_string(),
        status,
        message,
        hint,
        details: json!({
            "endpoint": res.endpoint,
            "backend": ctx.phase1.backend,
            "healthy": res.healthy,
            "latency_ms": res.latency_ms,
            "models_count": res.models.len(),
            "missing_models": missing_models,
        }),
    }
}

pub fn render_human(report: &DoctorReport) -> String {
    let mut out = Vec::new();
    out.push(format!("agy-cortext doctor v{}", report.version));
    out.push(format!("Workspace: {}", report.cwd));
    out.push(format!(
        "Repo ID: {} (Engram project: {})",
        report.repo_id, report.engram_project
    ));
    out.push(format!("Memory root: {}", report.memory_root));
    out.push(String::new());
    for check in &report.checks {
        let badge = format!("[{}]", check.status.tag());
        out.push(format!("  {badge:<6} {}: {}", check.id, check.message));
        if let Some(hint) = &check.hint {
            out.push(format!("         hint: {hint}"));
        }
    }
    out.push(String::new());
    out.push(format!(
        "Summary: {} ok, {} warn, {} fail (overall: {})",
        report.summary.ok,
        report.summary.warn,
        report.summary.fail,
        report.status.tag()
    ));
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::thread;

    use chrono::Duration;
    use codex_memory_core::workspace::{WORKSPACE_DIFF_FILENAME, commit_baseline, ensure_git_repo};
    use rusqlite::Connection;
    use serde_json::json;
    use tempfile::TempDir;

    use crate::config::{BACKEND_GATEWAY, ConfigData, save_config_data};
    use crate::repo_id::resolve_repo;
    use crate::state_db::{StateDb, now_rfc3339};

    fn write_mock_engram_version_bin(dir: &Path) -> PathBuf {
        #[cfg(windows)]
        {
            let path = dir.join("mock-engram.cmd");
            fs::write(&path, "@echo off\r\necho engram 3.10.0-mock\r\n").unwrap();
            path
        }
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = dir.join("mock-engram");
            fs::write(&path, "#!/bin/sh\necho 'engram 3.10.0-mock'\n").unwrap();
            let mut perms = fs::metadata(&path).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&path, perms).unwrap();
            path
        }
    }

    fn seed_valid_engram_db(path: &Path, project: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(
            "CREATE TABLE observations (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                type TEXT,
                title TEXT,
                content TEXT,
                project TEXT,
                scope TEXT DEFAULT 'project',
                topic_key TEXT,
                deleted_at TEXT
            );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO observations (type, title, content, project, scope) VALUES ('decision', 't', 'c', ?1, 'project')",
            [project],
        )
        .unwrap();
    }

    fn valid_summary(body: &str) -> String {
        format!(
            "v1\n\n## User Profile\nDeveloper\n\n## User preferences\n- Concise\n\n## General Tips\n- {body}\n\n## What's in Memory\n- Seeded\n"
        )
    }

    fn check_by_id<'a>(report: &'a DoctorReport, id: &str) -> &'a DoctorCheck {
        report
            .checks
            .iter()
            .find(|c| c.id == id)
            .unwrap_or_else(|| panic!("missing doctor check `{id}` in {:?}", report.checks))
    }

    fn start_one_shot_models_server(body: &'static str) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            // Serve up to 2 requests (/healthz + /v1/models) then exit.
            for _ in 0..2 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let is_models = req.starts_with("GET /v1/models");
                let (status, payload) = if is_models {
                    ("200 OK", body)
                } else {
                    ("200 OK", r#"{"ok":true}"#)
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                    payload.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
                if is_models {
                    break;
                }
            }
        });
        (format!("http://{addr}"), handle)
    }

    #[test]
    fn doctor_fresh_uninitialized_home_is_readonly_and_warns_without_creating_files() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let work = tmp.path().join("repo");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&work).unwrap();

        let mut ctx = Ctx::for_home(&home);
        ctx.engram_bin_override = Some(write_mock_engram_version_bin(tmp.path()));

        let report = run_doctor_with_env(&ctx, &work, DoctorOpts::default(), Vec::new);

        // Strictly read-only: must not create ~/.agy-cortext, state.db, config.json, or engram.db.
        assert!(!ctx.memory_root.exists(), "doctor must not create memory_root");
        assert!(!ctx.state_db_path().exists(), "doctor must not create state.db");
        assert!(!ctx.config_path().exists(), "doctor must not create config.json");
        assert!(!ctx.engram_db_path().exists(), "doctor must not create engram.db");

        assert!(report.ok, "fresh install with engram binary present should have 0 fails: {report:?}");
        assert_eq!(report.status, CheckStatus::Warn);
        assert_eq!(check_by_id(&report, "engram").status, CheckStatus::Warn);
        assert_eq!(check_by_id(&report, "git").status, CheckStatus::Warn);
        assert_eq!(check_by_id(&report, "state_db").status, CheckStatus::Warn);
        assert_eq!(check_by_id(&report, "config").status, CheckStatus::Ok);
        assert_eq!(check_by_id(&report, "handbook_global").status, CheckStatus::Warn);
        assert_eq!(check_by_id(&report, "handbook_project").status, CheckStatus::Warn);
        assert!(
            report.checks.iter().all(|c| c.id != "gateway"),
            "gateway check must not run when probe_gateway is false"
        );
    }

    #[test]
    fn doctor_healthy_workspace_passes_all_checks() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let work = tmp.path().join("my-project");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&work).unwrap();

        let mut ctx = Ctx::for_home(&home);
        ctx.engram_bin_override = Some(write_mock_engram_version_bin(tmp.path()));

        let repo = resolve_repo(&work);
        seed_valid_engram_db(&ctx.engram_db_path(), &repo.engram_project);
        ctx.memory_paths().ensure_root_layout().unwrap();
        fs::create_dir_all(ctx.project_dir(&repo.repo_id)).unwrap();
        fs::write(ctx.global_dir().join("memory_summary.md"), valid_summary("global ok")).unwrap();
        fs::write(ctx.project_dir(&repo.repo_id).join("memory_summary.md"), valid_summary("project ok")).unwrap();
        ensure_git_repo(&ctx.memory_root).unwrap();
        commit_baseline(&ctx.memory_root, "seed").unwrap();
        save_config_data(&ctx.memory_root, &ConfigData::default()).unwrap();
        let _db = StateDb::open(&ctx.state_db_path()).unwrap();

        let report = run_doctor_with_env(&ctx, &work, DoctorOpts::default(), Vec::new);
        assert!(report.ok, "expected all checks ok: {report:?}");
        assert_eq!(report.status, CheckStatus::Ok, "{report:?}");
        assert_eq!(report.summary.fail, 0);
        assert_eq!(report.summary.warn, 0);
        assert_eq!(report.summary.ok, 6);
        assert_eq!(check_by_id(&report, "engram").details["observations_total"], json!(1));
        assert_eq!(check_by_id(&report, "engram").details["observations_repo"], json!(1));
        assert_eq!(check_by_id(&report, "state_db").details["quick_check_ok"], json!(true));
    }

    #[test]
    fn doctor_detects_engram_missing_binary_and_corrupt_db() {
        let tmp = TempDir::new().unwrap();
        let work = tmp.path().join("repo");
        fs::create_dir_all(&work).unwrap();

        // Missing binary -> Fail
        let mut ctx = Ctx::for_home(&tmp.path().join("h1"));
        ctx.engram_bin_override = Some(tmp.path().join("does-not-exist-engram"));
        let r1 = run_doctor_with_env(&ctx, &work, DoctorOpts::default(), Vec::new);
        assert!(!r1.ok);
        assert_eq!(check_by_id(&r1, "engram").status, CheckStatus::Fail);

        // Present binary + corrupt engram.db -> Fail
        let mut ctx2 = Ctx::for_home(&tmp.path().join("h2"));
        ctx2.engram_bin_override = Some(write_mock_engram_version_bin(tmp.path()));
        fs::create_dir_all(ctx2.engram_db_path().parent().unwrap()).unwrap();
        fs::write(ctx2.engram_db_path(), b"corrupt sqlite payload").unwrap();
        let r2 = run_doctor_with_env(&ctx2, &work, DoctorOpts::default(), Vec::new);
        assert!(!r2.ok);
        assert_eq!(check_by_id(&r2, "engram").status, CheckStatus::Fail);
    }

    #[test]
    fn doctor_detects_invalid_gitdir_file_and_dirty_workspace_without_removing_phase2_diff() {
        let tmp = TempDir::new().unwrap();
        let work = tmp.path().join("repo");
        fs::create_dir_all(&work).unwrap();

        // 1) gitdir: file (external indirection) must fail `is_own_valid_git_repo`.
        let mut ctx_bad = Ctx::for_home(&tmp.path().join("h-bad"));
        ctx_bad.engram_bin_override = Some(write_mock_engram_version_bin(tmp.path()));
        fs::create_dir_all(&ctx_bad.memory_root).unwrap();
        fs::write(ctx_bad.memory_root.join(".git"), "gitdir: /tmp/external-repo\n").unwrap();
        let r_bad = run_doctor_with_env(&ctx_bad, &work, DoctorOpts::default(), Vec::new);
        assert_eq!(check_by_id(&r_bad, "git").status, CheckStatus::Fail);

        // 2) Valid repo with ONLY phase2_workspace_diff.md -> Ok & diff file preserved.
        let mut ctx_ok = Ctx::for_home(&tmp.path().join("h-ok"));
        ctx_ok.engram_bin_override = Some(write_mock_engram_version_bin(tmp.path()));
        ctx_ok.memory_paths().ensure_root_layout().unwrap();
        ensure_git_repo(&ctx_ok.memory_root).unwrap();
        let diff_file = ctx_ok.memory_root.join(WORKSPACE_DIFF_FILENAME);
        fs::write(&diff_file, "# in-flight diff\n").unwrap();
        let r_clean = run_doctor_with_env(&ctx_ok, &work, DoctorOpts::default(), Vec::new);
        assert_eq!(check_by_id(&r_clean, "git").status, CheckStatus::Ok, "{r_clean:?}");
        assert!(diff_file.is_file(), "doctor must never delete phase2_workspace_diff.md");

        // 3) Dirty tracked/untracked handbook file -> Warn & diff file still preserved.
        fs::write(ctx_ok.global_dir().join("memory_summary.md"), valid_summary("uncommitted")).unwrap();
        let r_dirty = run_doctor_with_env(&ctx_ok, &work, DoctorOpts::default(), Vec::new);
        assert_eq!(check_by_id(&r_dirty, "git").status, CheckStatus::Warn);
        assert_eq!(check_by_id(&r_dirty, "git").details["dirty_count"], json!(1));
        assert!(diff_file.is_file(), "doctor must still preserve phase2_workspace_diff.md");
    }

    #[test]
    fn doctor_detects_state_db_corruption_old_schema_and_stuck_lease() {
        let tmp = TempDir::new().unwrap();
        let work = tmp.path().join("repo");
        fs::create_dir_all(&work).unwrap();
        let mock_engram = write_mock_engram_version_bin(tmp.path());

        // 1) Corrupt state.db -> Fail and file untouched.
        let mut ctx1 = Ctx::for_home(&tmp.path().join("h1"));
        ctx1.engram_bin_override = Some(mock_engram.clone());
        fs::create_dir_all(&ctx1.memory_root).unwrap();
        fs::write(ctx1.state_db_path(), b"not-a-sqlite-db").unwrap();
        let r1 = run_doctor_with_env(&ctx1, &work, DoctorOpts::default(), Vec::new);
        assert_eq!(check_by_id(&r1, "state_db").status, CheckStatus::Fail);
        assert!(ctx1.state_db_path().is_file());

        // 2) Older schema user_version -> Warn without mutating user_version.
        let mut ctx2 = Ctx::for_home(&tmp.path().join("h2"));
        ctx2.engram_bin_override = Some(mock_engram.clone());
        {
            let db = StateDb::open(&ctx2.state_db_path()).unwrap();
            db.conn().execute_batch("PRAGMA user_version = 4;").unwrap();
        }
        let r2 = run_doctor_with_env(&ctx2, &work, DoctorOpts::default(), Vec::new);
        assert_eq!(check_by_id(&r2, "state_db").status, CheckStatus::Warn);
        assert_eq!(check_by_id(&r2, "state_db").details["user_version"], json!(4));

        // 3) Stuck/expired lease -> Warn with expired_leases list.
        let mut ctx3 = Ctx::for_home(&tmp.path().join("h3"));
        ctx3.engram_bin_override = Some(mock_engram);
        {
            let db = StateDb::open(&ctx3.state_db_path()).unwrap();
            let expired = now_rfc3339(ctx3.now - Duration::minutes(15));
            db.start_run_with_lease(
                "run-stuck-1",
                "repo__deadbeef",
                Path::new("/tmp/s"),
                "tok",
                &expired,
                ctx3.now - Duration::minutes(45),
            )
            .unwrap();
        }
        let r3 = run_doctor_with_env(&ctx3, &work, DoctorOpts::default(), Vec::new);
        let st_check = check_by_id(&r3, "state_db");
        assert_eq!(st_check.status, CheckStatus::Warn);
        assert_eq!(st_check.details["expired_leases"].as_array().unwrap().len(), 1);
        assert_eq!(st_check.details["expired_leases"][0]["run_id"], json!("run-stuck-1"));
    }

    #[test]
    fn doctor_detects_corrupt_config_invalid_values_and_active_env_overrides() {
        let tmp = TempDir::new().unwrap();
        let work = tmp.path().join("repo");
        fs::create_dir_all(&work).unwrap();
        let mock_engram = write_mock_engram_version_bin(tmp.path());

        // 1) Corrupt JSON -> Fail.
        let mut ctx1 = Ctx::for_home(&tmp.path().join("h1"));
        ctx1.engram_bin_override = Some(mock_engram.clone());
        fs::create_dir_all(&ctx1.memory_root).unwrap();
        fs::write(ctx1.config_path(), "{ bad json").unwrap();
        let r1 = run_doctor_with_env(&ctx1, &work, DoctorOpts::default(), Vec::new);
        assert_eq!(check_by_id(&r1, "config").status, CheckStatus::Fail);

        // 2) Valid JSON but raw API key put into gateway_api_key_env -> Fail.
        let mut ctx2 = Ctx::for_home(&tmp.path().join("h2"));
        ctx2.engram_bin_override = Some(mock_engram.clone());
        fs::create_dir_all(&ctx2.memory_root).unwrap();
        fs::write(
            ctx2.config_path(),
            r#"{"version":1,"phase1":{"backend":"gateway","gateway_url":"https://api.example.com","gateway_api_key_env":"sk-raw-secret-123"}}"#,
        )
        .unwrap();
        let r2 = run_doctor_with_env(&ctx2, &work, DoctorOpts::default(), Vec::new);
        assert_eq!(check_by_id(&r2, "config").status, CheckStatus::Fail);

        // 3) Valid config + active AGY_CORTEXT_* overrides (valid + invalid + missing key env).
        let mut ctx3 = Ctx::for_home(&tmp.path().join("h3"));
        ctx3.engram_bin_override = Some(mock_engram);
        let mut cfg = ConfigData::default();
        cfg.phase1.backend = BACKEND_GATEWAY.to_string();
        cfg.phase1.gateway_url = "https://api.example.com".to_string();
        cfg.phase1.gateway_api_key_env = "MISSING_DOCTOR_API_KEY".to_string();
        save_config_data(&ctx3.memory_root, &cfg).unwrap();
        ctx3.phase1 = cfg.phase1.clone();

        let fake_secret = concat!("sk-proj-", "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789abcd");
        let r3 = run_doctor_with_env(&ctx3, &work, DoctorOpts::default(), || {
            vec![
                ("AGY_CORTEXT_AUTO_CONSOLIDATE".into(), "0".into()),
                ("AGY_CORTEXT_PHASE1_BACKEND".into(), "invalid_backend".into()),
                ("AGY_CORTEXT_AUTO_MODEL".into(), fake_secret.into()),
            ]
        });
        let cfg_check = check_by_id(&r3, "config");
        assert_eq!(cfg_check.status, CheckStatus::Warn, "{cfg_check:?}");
        let serialized = serde_json::to_string(&cfg_check).unwrap();
        assert!(
            !serialized.contains(fake_secret),
            "doctor must redact secret-shaped env override values: {serialized}"
        );
        assert!(
            cfg_check.details["env_overrides"]
                .as_object()
                .unwrap()
                .contains_key("AGY_CORTEXT_AUTO_CONSOLIDATE")
        );
        assert!(
            cfg_check.details["invalid_env_overrides"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["env_var"] == json!("AGY_CORTEXT_PHASE1_BACKEND"))
        );
        assert_eq!(cfg_check.details["gateway_api_key_env_present"], json!(false));
    }

    #[test]
    fn doctor_redacts_sensitive_env_names_in_overrides_and_exempts_gateway_key_env_meta() {
        let tmp = TempDir::new().unwrap();
        let work = tmp.path().join("repo");
        fs::create_dir_all(&work).unwrap();
        let mock_engram = write_mock_engram_version_bin(tmp.path());

        // 1) All sensitive markers (KEY/TOKEN/SECRET/PASSWORD/PASSWD/AUTH/CREDENTIAL) plus
        //    an opaque env var matching configured `gateway_api_key_env` are forced to `[REDACTED]`,
        //    while `AGY_CORTEXT_PHASE1_GATEWAY_API_KEY_ENV` remains visible when holding a var name.
        let mut ctx = Ctx::for_home(&tmp.path().join("h-redact"));
        ctx.engram_bin_override = Some(mock_engram.clone());
        let mut cfg = ConfigData::default();
        cfg.phase1.backend = BACKEND_GATEWAY.to_string();
        cfg.phase1.gateway_url = "https://api.example.com".to_string();
        cfg.phase1.gateway_api_key_env = "AGY_CORTEXT_CUSTOM_GW_HEADER".to_string();
        save_config_data(&ctx.memory_root, &cfg).unwrap();
        ctx.phase1 = cfg.phase1.clone();

        let opaque_secrets = [
            ("AGY_CORTEXT_CUSTOM_API_KEY", "opaque-key-value-101"),
            ("AGY_CORTEXT_GATEWAY_TOKEN", "opaque-token-value-102"),
            ("AGY_CORTEXT_CLIENT_SECRET", "opaque-secret-value-103"),
            ("AGY_CORTEXT_PROXY_PASSWORD", "opaque-password-value-104"),
            ("AGY_CORTEXT_DB_PASSWD", "opaque-passwd-value-105"),
            ("AGY_CORTEXT_CUSTOM_AUTH", "opaque-auth-value-106"),
            ("AGY_CORTEXT_CLOUD_CREDENTIAL", "opaque-credential-value-107"),
            ("AGY_CORTEXT_CUSTOM_GW_HEADER", "opaque-custom-gw-value-108"),
        ];

        let report = run_doctor_with_env(&ctx, &work, DoctorOpts::default(), || {
            let mut vars: Vec<(String, String)> = opaque_secrets
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect();
            vars.push((
                ENV_PHASE1_GATEWAY_API_KEY_ENV.to_string(),
                "AGY_CORTEXT_CUSTOM_GW_HEADER".to_string(),
            ));
            vars
        });
        let cfg_check = check_by_id(&report, "config");
        assert_eq!(cfg_check.status, CheckStatus::Ok, "{cfg_check:?}");
        let env_overrides = cfg_check.details["env_overrides"].as_object().unwrap();
        let serialized = serde_json::to_string(&cfg_check).unwrap();

        for (k, v) in opaque_secrets {
            assert_eq!(
                env_overrides.get(k).and_then(Value::as_str),
                Some(REDACTED_ENV_VALUE),
                "expected {k} to be forced to {REDACTED_ENV_VALUE}"
            );
            assert!(
                !serialized.contains(v),
                "opaque secret for {k} leaked into doctor report: {serialized}"
            );
        }
        assert_eq!(
            env_overrides
                .get(ENV_PHASE1_GATEWAY_API_KEY_ENV)
                .and_then(Value::as_str),
            Some("AGY_CORTEXT_CUSTOM_GW_HEADER"),
            "meta env var holding var name must be exempted from forced [REDACTED]"
        );
        assert_eq!(cfg_check.details["gateway_api_key_env_present"], json!(true));

        // 2) `invalid_env_overrides` also masks sensitive names (e.g., when a checked var matches
        //    configured `gateway_api_key_env`), and still applies `redact_text` if a raw secret is
        //    mistakenly placed into the exempted `AGY_CORTEXT_PHASE1_GATEWAY_API_KEY_ENV`.
        let mut ctx2 = Ctx::for_home(&tmp.path().join("h-invalid-redact"));
        ctx2.engram_bin_override = Some(mock_engram);
        let mut cfg2 = ConfigData::default();
        cfg2.phase1.backend = BACKEND_GATEWAY.to_string();
        cfg2.phase1.gateway_url = "https://api.example.com".to_string();
        cfg2.phase1.gateway_api_key_env = ENV_UPDATE_REPO.to_string();
        save_config_data(&ctx2.memory_root, &cfg2).unwrap();
        ctx2.phase1 = cfg2.phase1.clone();

        let opaque_invalid = "opaque-secret-not-a-repo-slug";
        let synthetic_sk_key = concat!("sk-proj-", "DoctorTestInvalidKeyEnv0123456789abcd");
        let report2 = run_doctor_with_env(&ctx2, &work, DoctorOpts::default(), || {
            vec![
                (ENV_UPDATE_REPO.to_string(), opaque_invalid.to_string()),
                (
                    ENV_PHASE1_GATEWAY_API_KEY_ENV.to_string(),
                    synthetic_sk_key.to_string(),
                ),
            ]
        });
        let cfg_check2 = check_by_id(&report2, "config");
        assert_eq!(cfg_check2.status, CheckStatus::Warn, "{cfg_check2:?}");
        let serialized2 = serde_json::to_string(&cfg_check2).unwrap();
        assert!(
            !serialized2.contains(opaque_invalid),
            "sensitive invalid_env_overrides value leaked: {serialized2}"
        );
        assert!(
            !serialized2.contains(synthetic_sk_key),
            "secret-shaped value in exempted meta var leaked: {serialized2}"
        );
        let invalids = cfg_check2.details["invalid_env_overrides"].as_array().unwrap();
        let repo_invalid = invalids
            .iter()
            .find(|v| v["env_var"] == json!(ENV_UPDATE_REPO))
            .expect("expected ENV_UPDATE_REPO in invalid_env_overrides");
        assert_eq!(repo_invalid["value"], json!(REDACTED_ENV_VALUE));
        assert_eq!(
            cfg_check2.details["env_overrides"][ENV_UPDATE_REPO],
            json!(REDACTED_ENV_VALUE)
        );
        let meta_invalid = invalids
            .iter()
            .find(|v| v["env_var"] == json!(ENV_PHASE1_GATEWAY_API_KEY_ENV))
            .expect("expected ENV_PHASE1_GATEWAY_API_KEY_ENV in invalid_env_overrides");
        assert_ne!(
            meta_invalid["value"],
            json!(synthetic_sk_key),
            "redact_text must still mask raw secret inside exempted meta var"
        );
    }

    #[test]
    fn doctor_handles_case_insensitive_windows_env_vars_and_case_sensitive_unix() {
        let tmp = TempDir::new().unwrap();
        let work = tmp.path().join("repo");
        fs::create_dir_all(&work).unwrap();

        let mut ctx = Ctx::for_home(&tmp.path().join("h-win-case"));
        let mut cfg = ConfigData::default();
        cfg.phase1.backend = BACKEND_GATEWAY.to_string();
        cfg.phase1.gateway_url = "https://api.example.com".to_string();
        cfg.phase1.gateway_api_key_env = "MY_GATEWAY_KEY".to_string();
        save_config_data(&ctx.memory_root, &cfg).unwrap();
        ctx.phase1 = cfg.phase1.clone();

        let mixed_case_vars = vec![
            ("agy_cortext_auto_consolidate".to_string(), "0".to_string()),
            ("Agy_Cortext_Phase1_Backend".to_string(), "bogus_backend".to_string()),
            ("agy_cortext_gateway_token".to_string(), "opaque-win-token-999".to_string()),
            ("agy_cortext_phase1_gateway_api_key_env".to_string(), "MY_GATEWAY_KEY".to_string()),
            ("my_gateway_key".to_string(), "opaque-real-key".to_string()),
            ("engram_bin".to_string(), "C:\\tools\\engram.exe".to_string()),
        ];

        // Case-insensitive (Windows semantics): all lowercase/mixed-case keys are detected,
        // sensitive ones redacted, meta key-env exempted, and key presence resolved.
        let win_env_map = build_env_map(mixed_case_vars.clone(), true);
        let (win_check, _) = check_config_with_case(&ctx, &win_env_map, true);
        assert_eq!(win_check.status, CheckStatus::Warn, "{win_check:?}");
        let win_overrides = win_check.details["env_overrides"].as_object().unwrap();
        assert_eq!(
            win_overrides.get("AGY_CORTEXT_AUTO_CONSOLIDATE").and_then(Value::as_str),
            Some("0")
        );
        assert_eq!(
            win_overrides.get("AGY_CORTEXT_GATEWAY_TOKEN").and_then(Value::as_str),
            Some(REDACTED_ENV_VALUE)
        );
        assert_eq!(
            win_overrides
                .get(ENV_PHASE1_GATEWAY_API_KEY_ENV)
                .and_then(Value::as_str),
            Some("MY_GATEWAY_KEY")
        );
        assert_eq!(
            win_overrides.get(ENV_ENGRAM_BIN_FALLBACK).and_then(Value::as_str),
            Some("C:\\tools\\engram.exe")
        );
        assert!(
            win_check.details["invalid_env_overrides"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["env_var"] == json!(ENV_PHASE1_BACKEND)),
            "expected mixed-case invalid backend override to be detected on Windows"
        );
        assert_eq!(win_check.details["gateway_api_key_env_present"], json!(true));
        assert!(!serde_json::to_string(&win_check).unwrap().contains("opaque-win-token-999"));

        // Case-sensitive (Unix semantics): lowercase keys do not match uppercase AGY_CORTEXT_*.
        let unix_env_map = build_env_map(mixed_case_vars.clone(), false);
        let (unix_check, _) = check_config_with_case(&ctx, &unix_env_map, false);
        assert!(
            unix_check.details["env_overrides"]
                .as_object()
                .unwrap()
                .is_empty(),
            "lowercase vars must not match on case-sensitive Unix"
        );
        assert_eq!(unix_check.details["gateway_api_key_env_present"], json!(false));

        // End-to-end check through `run_doctor_with_env` verifying active OS behavior.
        let mock_engram = write_mock_engram_version_bin(tmp.path());
        ctx.engram_bin_override = Some(mock_engram);
        let report = run_doctor_with_env(&ctx, &work, DoctorOpts::default(), || {
            mixed_case_vars.clone()
        });
        let cfg_check = check_by_id(&report, "config");
        assert_eq!(cfg_check.status, CheckStatus::Warn, "{cfg_check:?}");
        #[cfg(windows)]
        {
            assert_eq!(
                cfg_check.details["env_overrides"]["AGY_CORTEXT_AUTO_CONSOLIDATE"],
                json!("0")
            );
            assert_eq!(
                cfg_check.details["env_overrides"]["AGY_CORTEXT_GATEWAY_TOKEN"],
                json!(REDACTED_ENV_VALUE)
            );
            assert_eq!(cfg_check.details["gateway_api_key_env_present"], json!(true));
        }
        #[cfg(not(windows))]
        {
            assert!(
                cfg_check.details["env_overrides"]
                    .as_object()
                    .unwrap()
                    .is_empty()
            );
            assert_eq!(cfg_check.details["gateway_api_key_env_present"], json!(false));
        }
    }

    #[test]
    fn doctor_detects_summary_invalid_v1_byte_cap_and_soft_budget() {
        let tmp = TempDir::new().unwrap();
        let work = tmp.path().join("repo");
        fs::create_dir_all(&work).unwrap();
        let repo = resolve_repo(&work);
        let mock_engram = write_mock_engram_version_bin(tmp.path());

        // 1) Global exceeds 10,000 byte hard cap (CJK chars <= 3500 chars, >= 10000 bytes) -> Fail;
        //    Project missing required headings -> Fail.
        let mut ctx1 = Ctx::for_home(&tmp.path().join("h1"));
        ctx1.engram_bin_override = Some(mock_engram.clone());
        fs::create_dir_all(ctx1.global_dir()).unwrap();
        fs::create_dir_all(ctx1.project_dir(&repo.repo_id)).unwrap();
        fs::write(ctx1.global_dir().join("memory_summary.md"), valid_summary(&"中".repeat(3_400))).unwrap();
        fs::write(ctx1.project_dir(&repo.repo_id).join("memory_summary.md"), "v1\n- incomplete\n").unwrap();
        let r1 = run_doctor_with_env(&ctx1, &work, DoctorOpts::default(), Vec::new);
        assert_eq!(check_by_id(&r1, "handbook_global").status, CheckStatus::Fail);
        assert_eq!(check_by_id(&r1, "handbook_project").status, CheckStatus::Fail);

        // 2) Global valid v1 & < 10,000 bytes, but exceeds soft char/token budget (3600 ASCII chars) -> Warn.
        let mut ctx2 = Ctx::for_home(&tmp.path().join("h2"));
        ctx2.engram_bin_override = Some(mock_engram);
        fs::create_dir_all(ctx2.global_dir()).unwrap();
        fs::write(ctx2.global_dir().join("memory_summary.md"), valid_summary(&"a".repeat(3_600))).unwrap();
        let r2 = run_doctor_with_env(&ctx2, &work, DoctorOpts::default(), Vec::new);
        assert_eq!(check_by_id(&r2, "handbook_global").status, CheckStatus::Warn);
        assert_eq!(check_by_id(&r2, "handbook_global").details["over_budget"], json!(true));
        assert_eq!(check_by_id(&r2, "handbook_global").details["over_byte_cap"], json!(false));
    }

    #[test]
    fn doctor_probe_gateway_enforces_ssrf_guard_and_succeeds_against_loopback_server() {
        let tmp = TempDir::new().unwrap();
        let work = tmp.path().join("repo");
        fs::create_dir_all(&work).unwrap();
        let mock_engram = write_mock_engram_version_bin(tmp.path());

        // 1) Metadata IP blocked by probe_gateway_authorized -> Fail.
        let mut ctx_meta = Ctx::for_home(&tmp.path().join("h-meta"));
        ctx_meta.engram_bin_override = Some(mock_engram.clone());
        ctx_meta.phase1.gateway_url = "http://169.254.169.254".to_string();
        let r_meta = run_doctor_with_env(
            &ctx_meta,
            &work,
            DoctorOpts { probe_gateway: true },
            Vec::new,
        );
        let gw_meta = check_by_id(&r_meta, "gateway");
        assert_eq!(gw_meta.status, CheckStatus::Fail);
        assert!(
            gw_meta.message.to_ascii_lowercase().contains("blocked")
                || gw_meta.message.to_ascii_lowercase().contains("metadata")
                || gw_meta.message.to_ascii_lowercase().contains("link-local"),
            "unexpected message: {}",
            gw_meta.message
        );

        // 2) Unsaved remote gateway with api_key_env (not persisted in config.json) -> blocked!
        let mut ctx_unsaved = Ctx::for_home(&tmp.path().join("h-unsaved"));
        ctx_unsaved.engram_bin_override = Some(mock_engram.clone());
        ctx_unsaved.phase1.backend = BACKEND_GATEWAY.to_string();
        ctx_unsaved.phase1.gateway_url = "https://untrusted.example.com".to_string();
        ctx_unsaved.phase1.gateway_api_key_env = "AWS_SECRET_ACCESS_KEY".to_string();
        let r_unsaved = run_doctor_with_env(
            &ctx_unsaved,
            &work,
            DoctorOpts { probe_gateway: true },
            Vec::new,
        );
        let gw_unsaved = check_by_id(&r_unsaved, "gateway");
        assert_eq!(gw_unsaved.status, CheckStatus::Fail);
        assert!(
            gw_unsaved.message.contains("save gateway_url and gateway_api_key_env to config.json"),
            "expected save-before-probe SSRF error, got: {}",
            gw_unsaved.message
        );

        // 3) Loopback mock server returning /v1/models -> Ok when model matches, Warn when missing.
        let (url, handle) = start_one_shot_models_server(r#"{"data":[{"id":"demo-model"}]}"#);
        let mut ctx_ok = Ctx::for_home(&tmp.path().join("h-ok"));
        ctx_ok.engram_bin_override = Some(mock_engram.clone());
        ctx_ok.phase1.backend = BACKEND_GATEWAY.to_string();
        ctx_ok.phase1.gateway_url = url;
        ctx_ok.phase1.gateway_model = "demo-model".to_string();
        let r_ok = run_doctor_with_env(
            &ctx_ok,
            &work,
            DoctorOpts { probe_gateway: true },
            Vec::new,
        );
        handle.join().unwrap();
        let gw_ok = check_by_id(&r_ok, "gateway");
        assert_eq!(gw_ok.status, CheckStatus::Ok, "{gw_ok:?}");
        assert_eq!(gw_ok.details["models_count"], json!(1));

        let (url2, handle2) = start_one_shot_models_server(r#"{"data":[{"id":"other-model"}]}"#);
        let mut ctx_warn = Ctx::for_home(&tmp.path().join("h-warn"));
        ctx_warn.engram_bin_override = Some(mock_engram);
        ctx_warn.phase1.backend = BACKEND_GATEWAY.to_string();
        ctx_warn.phase1.gateway_url = url2;
        ctx_warn.phase1.gateway_model = "missing-model".to_string();
        let r_warn = run_doctor_with_env(
            &ctx_warn,
            &work,
            DoctorOpts { probe_gateway: true },
            Vec::new,
        );
        handle2.join().unwrap();
        assert_eq!(check_by_id(&r_warn, "gateway").status, CheckStatus::Warn);
    }

    #[test]
    fn doctor_render_human_includes_statuses_messages_and_hints() {
        let report = DoctorReport {
            ok: false,
            status: CheckStatus::Fail,
            version: "0.1.1".to_string(),
            cwd: "/tmp/demo".to_string(),
            repo_id: "demo__12345678".to_string(),
            engram_project: "demo".to_string(),
            memory_root: "/tmp/.agy-cortext".to_string(),
            summary: DoctorSummary { ok: 1, warn: 1, fail: 1 },
            checks: vec![
                DoctorCheck {
                    id: "config".into(),
                    status: CheckStatus::Ok,
                    message: "config valid".into(),
                    hint: None,
                    details: json!({}),
                },
                DoctorCheck {
                    id: "state_db".into(),
                    status: CheckStatus::Warn,
                    message: "1 expired lease".into(),
                    hint: Some("run consolidate fail".into()),
                    details: json!({}),
                },
                DoctorCheck {
                    id: "engram".into(),
                    status: CheckStatus::Fail,
                    message: "engram binary not found".into(),
                    hint: Some("install engram".into()),
                    details: json!({}),
                },
            ],
        };
        let human = render_human(&report);
        assert!(human.contains("[OK]"), "{human}");
        assert!(human.contains("[WARN]"), "{human}");
        assert!(human.contains("[FAIL]"), "{human}");
        assert!(human.contains("demo__12345678"), "{human}");
        assert!(human.contains("run consolidate fail"), "{human}");
        assert!(human.contains("install engram"), "{human}");
        assert!(human.contains("1 ok, 1 warn, 1 fail"), "{human}");
    }
}
