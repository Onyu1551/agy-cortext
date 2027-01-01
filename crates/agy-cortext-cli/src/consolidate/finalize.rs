//! Strict validation, run failure/lease release, git baseline reset, and finalization.

use std::collections::BTreeSet;
use std::fs;

use anyhow::{Context, Result, bail};
use codex_memory_core::prompts::TokenBudgets;
use codex_memory_core::redact::redact_text;
use codex_memory_core::storage::MemoryScope;
use codex_memory_core::workspace::{
    ChangeStatus, compute_workspace_diff, ensure_git_repo, remove_workspace_diff,
    reset_git_repository, validate_consolidation_workspace_strict,
};
use codex_memory_core::workspace_lock::MemoryWorkspaceLock;
use serde_json::{Value, json};

use crate::config::Ctx;
use crate::state_db::{StateDb, now_rfc3339, parse_utc_timestamp, status};

use super::engram_sync::{load_native_superseded_sidecar, sync_engram};
use super::phase1::{commit_session_watermark, count_status};
use super::{
    Applied, Manifest, UnitKind, WORKSPACE_LOCK_TIMEOUT, assert_lease_owner,
    effective_owner_token, load_manifest, load_summary_snapshots, rel,
    restore_summary_snapshots_logged, staging_dir, validate_run_id,
};

/// Close the run audit record and ensure session/Engram watermarks are up to date.
/// Returns the number of sessions marked consolidated/noop in this run.
pub(super) fn finalize_state(
    ctx: &Ctx,
    db: &StateDb,
    manifest: &Manifest,
    applied: &Applied,
    commit_sha: Option<&str>,
    engram_synced: i64,
) -> Result<usize> {
    let now_dt = ctx.current_time();
    let now = now_rfc3339(now_dt);
    let mut count = 0;
    for unit in manifest.units.iter().filter(|u| u.kind == UnitKind::Session) {
        let Some(st) = applied.statuses.get(&unit.conversation_id) else {
            continue;
        };
        if st == status::FAILED {
            continue;
        }
        let final_status = if st == status::NOOP {
            status::NOOP
        } else {
            status::CONSOLIDATED
        };
        commit_session_watermark(db, unit, final_status, &manifest.run_id, &now, now_dt)?;
        count += 1;
    }
    let duration_ms = parse_utc_timestamp(&manifest.created_at)
        .map(|start| now_dt.signed_duration_since(start).num_milliseconds().max(0));
    let extracted_count = count_status(applied, status::EXTRACTED) as i64;
    let noop_count = count_status(applied, status::NOOP) as i64;
    let failed_count = (count_status(applied, status::FAILED) + applied.missing.len()) as i64;

    // Persist per-scope Engram watermarks for every succeeded/nooped Engram unit.
    for ew in &manifest.engram_unit_watermarks {
        if matches!(
            applied.statuses.get(&ew.unit_id).map(String::as_str),
            Some(status::EXTRACTED | status::NOOP)
        ) {
            let _ = db.set_engram_watermark(&ew.scope, &ew.next_watermark);
        }
    }

    let primary_engram_id = format!("engram-{}", manifest.run_id);
    let has_primary_engram = manifest
        .units
        .iter()
        .any(|u| u.conversation_id == primary_engram_id);
    let primary_engram_ok = !has_primary_engram
        || matches!(
            applied.statuses.get(&primary_engram_id).map(String::as_str),
            Some(status::EXTRACTED | status::NOOP)
        );
    let final_wm = if primary_engram_ok {
        &manifest.engram_watermark
    } else {
        &manifest.prev_engram_watermark
    };
    db.finish_run_detailed(
        &manifest.run_id,
        &manifest.repo_id,
        count as i64,
        engram_synced,
        commit_sha,
        final_wm.max_id,
        final_wm.max_updated_at.as_deref(),
        duration_ms,
        Some(extracted_count),
        Some(noop_count),
        Some(failed_count),
        now_dt,
    )?;
    Ok(count)
}

// ---------------------------------------------------------------- finalize

/// Secondary redaction on changed handbook files (NO silent truncation).
fn redact_changed_files(ctx: &Ctx, repo_id: &str) -> Result<Vec<String>> {
    let paths = ctx.memory_paths();
    let root = paths.root();
    let diff = compute_workspace_diff(root)?;
    let mut targets: BTreeSet<String> = diff
        .changes
        .iter()
        .filter(|c| c.status != ChangeStatus::Deleted)
        .map(|c| c.path.clone())
        .filter(|p| p.ends_with(".md") && (p.starts_with("global/") || p.starts_with("projects/")))
        .collect();
    for scope in [MemoryScope::Global, MemoryScope::Project(repo_id.to_string())] {
        let summary = paths.memory_summary_file(&scope);
        if summary.is_file() {
            targets.insert(rel(root, &summary));
        }
    }
    let mut redacted = Vec::new();
    for rel_path in targets {
        let path = root.join(&rel_path);
        let Ok(original) = fs::read_to_string(&path) else {
            continue;
        };
        let text = redact_text(&original);
        if text != original {
            fs::write(&path, &text).with_context(|| format!("write {}", path.display()))?;
            redacted.push(rel_path);
        }
    }
    Ok(redacted)
}

/// Strictly validate Phase 2 outputs without committing or restoring (for agent self-check loop).
pub fn validate(ctx: &Ctx, run_id: &str) -> Result<Value> {
    let _lock = MemoryWorkspaceLock::acquire_with_timeout(&ctx.memory_root, WORKSPACE_LOCK_TIMEOUT)
        .context("acquire memory workspace lock")?;
    validate_run_id(run_id)?;
    let manifest = load_manifest(ctx, run_id)?;
    let owner = effective_owner_token(&manifest);
    let db = StateDb::open_resilient(&ctx.state_db_path())?;
    assert_lease_owner(&db, run_id, owner, ctx.current_time())?;
    let staging = staging_dir(ctx, run_id)?;
    let applied: Applied = fs::read_to_string(staging.join("applied.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let paths = ctx.memory_paths();
    ensure_git_repo(paths.root())?;

    let redacted = redact_changed_files(ctx, &manifest.repo_id)?;
    match validate_consolidation_workspace_strict(
        paths.root(),
        &manifest.repo_id,
        TokenBudgets::default(),
        &applied.scopes,
    ) {
        Ok(()) => Ok(json!({
            "run_id": run_id,
            "valid": true,
            "errors": [],
            "redacted_files": redacted,
        })),
        Err(err) => Ok(json!({
            "run_id": run_id,
            "valid": false,
            "errors": [err.to_string()],
            "redacted_files": redacted,
        })),
    }
}

/// Abort an active in-flight run, restore pre-Phase-2 `memory_summary.md` snapshots ONLY
/// (preserving durable `stage1_outputs`, `rollout_summaries/`, and `extensions/ad_hoc/notes/`),
/// revert any `'pending'` sessions, and release the DB lease.
///
/// Refuses to touch the workspace if the run is already `finished`/`failed` or lost its lease.
pub fn fail(ctx: &Ctx, run_id: &str, reason: &str) -> Result<Value> {
    let _lock = MemoryWorkspaceLock::acquire_with_timeout(&ctx.memory_root, WORKSPACE_LOCK_TIMEOUT)
        .context("acquire memory workspace lock")?;
    fail_locked(ctx, run_id, reason)
}

/// Explicitly release an active workspace lease on user request (e.g. from the UI Ops console),
/// even when `.staging/<run_id>/manifest.json` is missing or unreadable.
///
/// Never modifies `memory_summary.md` when snapshots are unavailable, and refuses to modify
/// already-finished/failed/expired runs.
pub fn force_release_lease(ctx: &Ctx, run_id: &str, reason: &str) -> Result<Value> {
    let _lock = MemoryWorkspaceLock::acquire_with_timeout(&ctx.memory_root, WORKSPACE_LOCK_TIMEOUT)
        .context("acquire memory workspace lock")?;
    fail_locked_inner(ctx, run_id, reason, true)
}

pub(super) fn fail_locked(ctx: &Ctx, run_id: &str, reason: &str) -> Result<Value> {
    fail_locked_inner(ctx, run_id, reason, false)
}

fn fail_locked_inner(
    ctx: &Ctx,
    run_id: &str,
    reason: &str,
    force_user_release: bool,
) -> Result<Value> {
    validate_run_id(run_id)?;
    let db = StateDb::open_resilient(&ctx.state_db_path())?;
    let now = ctx.current_time();
    let manifest_opt = load_manifest(ctx, run_id).ok();
    let run_row = db.get_run(run_id)?;
    let owner = match manifest_opt.as_ref() {
        Some(m) if !force_user_release => effective_owner_token(m).to_string(),
        Some(m) => {
            let manifest_owner = effective_owner_token(m).to_string();
            if db.verify_run_owner(run_id, &manifest_owner, now)? {
                manifest_owner
            } else {
                run_row
                    .as_ref()
                    .and_then(|r| r.owner_token.clone())
                    .filter(|t| !t.trim().is_empty())
                    .unwrap_or_else(|| run_id.to_string())
            }
        }
        None => {
            // When `manifest.json` is absent, look up the active run's stored `owner_token`
            // from `consolidation_runs` so stuck opaque-token leases can still be released
            // cleanly without touching summary files (snapshots are unavailable).
            run_row
                .as_ref()
                .and_then(|r| r.owner_token.clone())
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| run_id.to_string())
        }
    };
    if !db.verify_run_owner(run_id, &owner, now)? {
        bail!(
            "consolidation run {run_id} is no longer active or lost lease ownership; refusing to modify workspace"
        );
    }

    let staging = staging_dir(ctx, run_id)?;
    let duration_ms = run_row
        .and_then(|r| r.started_at)
        .and_then(|s| parse_utc_timestamp(&s))
        .map(|start| now.signed_duration_since(start).num_milliseconds().max(0));
    let paths = ctx.memory_paths();
    let summaries_restored = if manifest_opt.is_some()
        && let Some(snapshots) = load_summary_snapshots(&staging)
    {
        restore_summary_snapshots_logged(paths.root(), &snapshots);
        true
    } else {
        false
    };
    let _ = remove_workspace_diff(paths.root());
    let pending_reverted = db.revert_pending_sessions_for_run(run_id, now).unwrap_or(0);
    db.fail_run(run_id, reason, duration_ms, now)?;
    if staging.is_dir() {
        let _ = fs::remove_dir_all(&staging);
    }
    Ok(json!({
        "run_id": run_id,
        "status": "failed",
        "reason": reason,
        "stage1_deleted": 0,
        "stage1_preserved": true,
        "summaries_restored": summaries_restored,
        "pending_sessions_reverted": pending_reverted,
        "baseline_preserved": true,
    }))
}

pub fn finalize(ctx: &Ctx, run_id: &str, no_engram_sync: bool) -> Result<Value> {
    let _lock = MemoryWorkspaceLock::acquire_with_timeout(&ctx.memory_root, WORKSPACE_LOCK_TIMEOUT)
        .context("acquire memory workspace lock")?;
    finalize_locked(ctx, run_id, no_engram_sync)
}

pub(super) fn finalize_locked(ctx: &Ctx, run_id: &str, no_engram_sync: bool) -> Result<Value> {
    validate_run_id(run_id)?;
    let db = StateDb::open_resilient(&ctx.state_db_path())?;
    let staging = staging_dir(ctx, run_id)?;
    if !staging.join("manifest.json").is_file()
        && let Some(run) = db
            .get_run(run_id)?
            .filter(|r| r.finished_at.is_some() && r.status.as_deref() == Some("finished"))
    {
        return Ok(json!({
            "run_id": run_id,
            "already_finalized": true,
            "commit_sha": run.commit_sha,
            "engram_synced": run.engram_synced.unwrap_or(0),
            "sessions_consolidated": run.sessions_processed.unwrap_or(0),
        }));
    }
    let now = ctx.current_time();
    let manifest = load_manifest(ctx, run_id)?;
    let owner = effective_owner_token(&manifest);
    assert_lease_owner(&db, run_id, owner, now)?;
    let mut applied: Applied = serde_json::from_str(
        &fs::read_to_string(staging.join("applied.json"))
            .with_context(|| format!("run {run_id}: apply-phase1 has not been run yet"))?,
    )?;
    for extra in load_native_superseded_sidecar(&staging, &manifest.repo_id) {
        if !applied.superseded_topics.iter().any(|e| {
            e.scope.eq_ignore_ascii_case(&extra.scope)
                && e.topic_key.eq_ignore_ascii_case(&extra.topic_key)
        }) {
            applied.superseded_topics.push(extra);
        }
    }

    let paths = ctx.memory_paths();
    ensure_git_repo(paths.root())?;

    let redacted = redact_changed_files(ctx, &manifest.repo_id)?;
    // Strict Codex V2 gate: refuse to commit invalid or over-budget artifacts (NEVER silently truncate,
    // and NEVER call delete_stage1_by_run or git checkout rollback!).
    if let Err(err) = validate_consolidation_workspace_strict(
        paths.root(),
        &manifest.repo_id,
        TokenBudgets::default(),
        &applied.scopes,
    ) {
        let err_msg =
            format!("consolidation artifact validation failed (baseline preserved): {err}");
        let now_fail = ctx.current_time();
        let duration_ms = parse_utc_timestamp(&manifest.created_at)
            .map(|start| now_fail.signed_duration_since(start).num_milliseconds().max(0));
        if let Some(snapshots) = load_summary_snapshots(&staging) {
            restore_summary_snapshots_logged(paths.root(), &snapshots);
        }
        let _ = remove_workspace_diff(paths.root());
        let _ = db.revert_pending_sessions_for_run(run_id, now_fail);
        let _ = db.fail_run(run_id, &err_msg, duration_ms, now_fail);
        let _ = fs::remove_dir_all(&staging);
        bail!("{err_msg}");
    }

    let (engram_synced, engram_errors) = if no_engram_sync {
        (0, Vec::new())
    } else {
        sync_engram(ctx, &manifest, &applied)
    };

    // Re-verify active run lease ownership IMMEDIATELY BEFORE resetting `.git` (after `sync_engram`).
    if !db.verify_run_owner(run_id, owner, ctx.current_time())? {
        bail!(
            "consolidation run {run_id} lost lease ownership before baseline reset; refusing to rewrite git repository"
        );
    }

    let extracted = count_status(&applied, status::EXTRACTED);
    let message = format!(
        "memory: consolidate run {run_id} ({} sessions, {extracted} extracted, repo {})",
        applied.statuses.len(),
        manifest.repo_id
    );
    let commit_sha = reset_git_repository(paths.root(), &message)?;
    let sessions = finalize_state(
        ctx,
        &db,
        &manifest,
        &applied,
        commit_sha.as_deref(),
        engram_synced,
    )?;
    fs::remove_dir_all(&staging).with_context(|| format!("remove {}", staging.display()))?;
    Ok(json!({
        "run_id": run_id,
        "commit_sha": commit_sha,
        "new_commit": true,
        "baseline_reset": true,
        "engram_synced": engram_synced,
        "engram_sync_skipped": no_engram_sync,
        "engram_errors": engram_errors,
        "sessions_consolidated": sessions,
        "redacted_files": redacted,
        "missing": applied.missing,
        "failed": applied.failed,
    }))
}
