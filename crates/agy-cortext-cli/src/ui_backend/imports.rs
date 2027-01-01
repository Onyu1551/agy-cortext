//! External session scanning, preview, and detached import trigger handlers for the UI.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

use crate::config::{BACKEND_GATEWAY, Ctx, IN_FLIGHT_RUN_WINDOW_MINUTES};
use crate::state_db::StateDb;

use super::{TriggerConsolidateResult, active_lease_from_row, ctx_with_fresh_config};

#[derive(Debug, Clone, Default)]
pub struct ScanExternalSessionsParams {
    pub sources: Vec<String>,
    pub days: Option<i64>,
    pub target_repo: Option<String>,
    pub status_filter: Option<String>,
    pub query: Option<String>,
    pub include_archived: Option<bool>,
    pub include_subagents: bool,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

#[derive(Debug, Clone, Default)]
pub struct TriggerExternalImportParams {
    pub sources: Vec<String>,
    pub session_ids: Vec<String>,
    pub target_repo: Option<String>,
    pub days: Option<i64>,
    pub limit: Option<usize>,
    pub all_repos: bool,
    pub cwd: Option<String>,
    pub include_archived: Option<bool>,
    pub min_idle_minutes: Option<u64>,
}

pub fn scan_external_sessions_ui(
    ctx: &Ctx,
    params: &ScanExternalSessionsParams,
) -> Result<crate::sessions::ExternalScanReport> {
    let fresh = ctx_with_fresh_config(ctx);
    let sources = crate::external_sessions::parse_external_sources_arg(&params.sources)?;
    let filter = crate::sessions::ExternalScanFilter {
        sources,
        days: params.days.unwrap_or(30),
        target_repo: params
            .target_repo
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        include_imported: params
            .status_filter
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("all") || s.eq_ignore_ascii_case("imported")),
        include_archived: params.include_archived,
        include_subagents: params.include_subagents,
        status_filter: params.status_filter.clone(),
        query: params.query.clone(),
        limit: params.limit.unwrap_or(50).clamp(1, 200),
        offset: params.offset.unwrap_or(0),
    };
    Ok(crate::sessions::scan_external_sessions(&fresh, &filter, true))
}

/// Preview an external session strictly inside the configured/default roots for `source_kind`.
pub fn preview_external_session_ui(
    ctx: &Ctx,
    source_kind: &str,
    source_path: &str,
    max_turns: usize,
) -> Result<crate::external_sessions::ExternalSessionPreview> {
    let fresh = ctx_with_fresh_config(ctx);
    let Some(kind) = crate::external_sessions::ExternalSourceKind::parse_cli(source_kind) else {
        bail!("unsupported external source_kind: {source_kind:?}");
    };
    let raw_path = PathBuf::from(source_path.trim());
    if !raw_path.is_file() {
        bail!("session file does not exist: {}", raw_path.display());
    }
    let canon_target = fs::canonicalize(&raw_path)
        .with_context(|| format!("canonicalize {}", raw_path.display()))?;
    let allowed_roots = fresh.external_source_roots(kind, Some(true));
    let within_allowed = allowed_roots.iter().any(|root| {
        fs::canonicalize(root)
            .map(|canon_root| canon_target.starts_with(&canon_root))
            .unwrap_or(false)
    });
    if !within_allowed {
        bail!(
            "refusing to read session outside allowed {} roots",
            kind.display_label()
        );
    }
    crate::external_sessions::preview_external_session(
        kind,
        &canon_target,
        &fresh.home,
        &fresh.memory_root,
        max_turns,
    )
}

pub fn trigger_external_import(
    ctx: &Ctx,
    params: &TriggerExternalImportParams,
) -> Result<TriggerConsolidateResult> {
    let fresh = ctx_with_fresh_config(ctx);
    let sources = crate::external_sessions::parse_external_sources_arg(&params.sources)?;
    for sid in &params.session_ids {
        let trimmed = sid.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('-') || trimmed.chars().any(char::is_control) {
            bail!("invalid session_id: {trimmed:?}");
        }
    }
    if let Some(repo) = params.target_repo.as_deref().map(str::trim).filter(|s| !s.is_empty())
        && (repo.starts_with('-') || repo.chars().any(char::is_control))
    {
        bail!("invalid target_repo: {repo:?}");
    }
    if let Some(cwd) = params.cwd.as_deref().map(str::trim).filter(|s| !s.is_empty())
        && (cwd.starts_with('-') || cwd.chars().any(char::is_control))
    {
        bail!("invalid cwd: {cwd:?}");
    }
    if fresh.phase1.backend != BACKEND_GATEWAY {
        return Ok(TriggerConsolidateResult {
            ok: false,
            started: false,
            pid: None,
            active_lease: None,
            message: "当前处于 native 模式，请在终端运行 `agy-cortext import run --prepare-only` 后在聊天中执行 /cortext-consolidate，或在配置页切换 Phase 1 为 gateway 模式后再一键导入。".to_string(),
        });
    }
    let fallback_window = chrono::Duration::minutes(IN_FLIGHT_RUN_WINDOW_MINUTES);
    if let Some(db) = StateDb::open_readonly(&fresh.state_db_path())?
        && let Some(lease) = db.active_workspace_lease(fresh.current_time(), fallback_window)?
    {
        let info = active_lease_from_row(lease);
        return Ok(TriggerConsolidateResult {
            ok: false,
            started: false,
            pid: None,
            active_lease: Some(info.clone()),
            message: format!("已有整理/导入任务正在运行 ({})，请等待完成或先释放租约。", info.run_id),
        });
    }

    let exe = std::env::current_exe().context("resolve current executable")?;
    let mut cmd = Command::new(exe);
    cmd.args(["import", "run"]);
    for s in &sources {
        cmd.arg("--source").arg(s.as_str());
    }
    for sid in &params.session_ids {
        let trimmed = sid.trim();
        if !trimmed.is_empty() {
            cmd.arg(format!("--session={trimmed}"));
        }
    }
    if let Some(days) = params.days {
        cmd.arg(format!("--days={}", days.max(0)));
    }
    let limit = params.limit.unwrap_or(20).clamp(1, 200);
    cmd.arg(format!("--limit={limit}"));
    if let Some(repo) = params.target_repo.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        cmd.arg(format!("--repo={repo}"));
    } else if params.all_repos
        || !params.session_ids.is_empty()
        || params.cwd.as_deref().is_none_or(|s| s.trim().is_empty())
    {
        cmd.arg("--all-repos");
    } else if let Some(cwd) = params.cwd.as_deref().filter(|s| !s.trim().is_empty()) {
        cmd.arg(format!("--cwd={}", cwd.trim()));
    }
    if params.include_archived == Some(true) {
        cmd.arg("--include-archived");
    }
    if let Some(min_idle) = params.min_idle_minutes {
        cmd.arg(format!("--min-idle={min_idle}"));
    }

    crate::config::apply_detached_spawn_flags(&mut cmd);
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("spawn detached agy-cortext import run")?;
    let pid = child.id();
    let _ = std::thread::Builder::new()
        .name(format!("reap-import-{pid}"))
        .spawn(move || {
            let _ = child.wait();
        });
    let label = if !params.session_ids.is_empty() {
        format!("已在后台启动外部会话导入（已选 {} 条，pid={pid}）", params.session_ids.len())
    } else {
        format!("已在后台启动外部会话批量导入（最多 {limit} 条，pid={pid}）")
    };
    Ok(TriggerConsolidateResult {
        ok: true,
        started: true,
        pid: Some(pid),
        active_lease: None,
        message: label,
    })
}
