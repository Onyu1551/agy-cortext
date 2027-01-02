//! Backend data access and mutations for `agy-cortext mcp-ui`.
//!
//! Read operations strictly open `engram.db` and `state.db` in read-only mode
//! (`SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = ON`) and never modify disk
//! state. Memory deletions delegate to the `engram` CLI so Engram v3 tombstones
//! and sync mutations stay intact; pin toggles and restores use short `IMMEDIATE`
//! SQLite transactions with `PRAGMA busy_timeout = 5000` and
//! `PRAGMA foreign_keys = ON`. Generated handbooks and Engram memory bodies are
//! strictly read-only in the UI (no manual content editing or creation).

mod handbooks;
mod imports;
mod overview;
mod settings;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};

use crate::config::{
    BACKEND_GATEWAY, ConfigData, ConfigState, Ctx, IN_FLIGHT_RUN_WINDOW_MINUTES,
    load_config_state,
};
use crate::control::ForgetReport;
use crate::engram::CONSOLIDATED_TOPIC_PREFIX;
use crate::sessions::load_index_with_timeout;
use crate::state_db::{RunRow, SessionRow, StateDb, UsageRow};
use crate::transcript::ConversationIndex;

pub use handbooks::{get_handbooks, get_rollout_detail, mutate_handbook};
pub use imports::{
    ScanExternalSessionsParams, TriggerExternalImportParams, preview_external_session_ui,
    scan_external_sessions_ui, trigger_external_import,
};
pub use overview::{
    get_dashboard_init, get_memory_detail, get_ops_status, get_overview, list_memories,
    mutate_memory, release_lease, trigger_consolidate, trigger_consolidate_with_cwd,
};
pub(crate) use overview::resolve_trigger_cwd;
pub use settings::{apply_update, check_update, fetch_gateway_models, get_config, save_config};

const ENGRAM_READ_TIMEOUT_MS: u64 = 500;
pub(super) const ENGRAM_WRITE_TIMEOUT_MS: u64 = 5000;
pub(super) const UI_DB_BUSY_TIMEOUT_MS: u64 = 2_000;
const UI_SUMMARY_RETRY_DELAYS_MS: &[u64] = &[50];
const PREVIEW_MAX_CHARS: usize = 220;
pub(super) const DEFAULT_LIST_LIMIT: usize = 50;
pub const DEFAULT_DASHBOARD_INIT_LIMIT: usize = 25;
pub(super) const MAX_LIST_LIMIT: usize = 200;
pub(super) const MAX_RUNS: usize = 20;
pub(super) const WORKSPACE_LOCK_TIMEOUT: Duration = Duration::from_secs(5);
const SQL_IN_CHUNK_SIZE: usize = 500;

// ------------------------------------------------------------------ schemas

#[derive(Debug, Clone, Serialize)]
pub struct ProjectSummary {
    pub name: String,
    pub active_count: usize,
    pub search_hits: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TypeSummary {
    pub name: String,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct TopRecalledItem {
    pub id: i64,
    pub title: String,
    pub project: String,
    pub mem_type: String,
    pub usage_count: i64,
    pub last_usage: Option<String>,
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectScopeMapping {
    pub engram_project: String,
    pub repo_id: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SummaryBudgetItem {
    pub scope: String,
    pub label: String,
    pub exists: bool,
    pub chars: usize,
    pub max_chars: usize,
    pub bytes: usize,
    pub est_tokens: usize,
    pub max_tokens: usize,
    pub over_budget: bool,
    pub valid_v1: bool,
    pub injection_count: i64,
    pub last_injected: Option<String>,
}

pub type SummaryHealth = SummaryBudgetItem;

#[derive(Debug, Clone, Serialize)]
pub struct LastConsolidationInfo {
    pub finished_at: Option<String>,
    pub commit_sha: Option<String>,
    pub sessions_processed: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct OverviewData {
    pub active_memories: usize,
    pub deleted_memories: usize,
    pub important_memories: usize,
    pub total_exact_recalls: i64,
    pub total_search_hits: i64,
    pub projects: Vec<ProjectSummary>,
    pub project_scopes: Vec<ProjectScopeMapping>,
    pub types: Vec<TypeSummary>,
    pub top_recalled: Vec<TopRecalledItem>,
    pub summaries: Vec<SummaryBudgetItem>,
    pub backlog_sessions: usize,
    pub auto_consolidate_enabled: bool,
    pub auto_model: String,
    pub manual_model: String,
    pub last_consolidation: Option<LastConsolidationInfo>,
}

pub type OverviewResponse = OverviewData;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ListMemoriesParams {
    pub query: Option<String>,
    pub project: Option<String>,
    pub mem_type: Option<String>,
    #[serde(default)]
    pub important_only: bool,
    #[serde(default)]
    pub deleted_only: bool,
    pub sort_by: Option<String>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MemoryListItem {
    pub id: i64,
    pub title: String,
    pub preview: String,
    pub mem_type: String,
    pub project: String,
    pub scope: String,
    pub topic_key: Option<String>,
    pub pinned: bool,
    pub created_at: String,
    pub updated_at: String,
    pub deleted_at: Option<String>,
    pub revision_count: i64,
    pub usage_count: i64,
    pub last_usage: Option<String>,
    pub is_important: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ListMemoriesResponse {
    pub total: usize,
    pub limit: usize,
    pub offset: usize,
    pub items: Vec<MemoryListItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MemoryDetailResponse {
    pub id: i64,
    pub title: String,
    pub content: String,
    pub mem_type: String,
    pub project: String,
    pub scope: String,
    pub topic_key: Option<String>,
    pub pinned: bool,
    pub created_at: String,
    pub updated_at: String,
    pub deleted_at: Option<String>,
    pub revision_count: i64,
    pub duplicate_count: i64,
    pub usage_count: i64,
    pub last_usage: Option<String>,
    pub is_important: bool,
    pub paired_rollout_rel_path: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MutateMemoryParams {
    pub action: String,
    #[serde(default)]
    pub ids: Vec<i64>,
    #[serde(default)]
    pub force_pinned: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct MutateMemoryResponse {
    pub ok: bool,
    pub affected: usize,
    pub action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pinned_blocked_ids: Option<Vec<i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forget_report: Option<ForgetReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ActiveLeaseInfo {
    pub run_id: String,
    pub repo_id: Option<String>,
    pub status: String,
    pub started_at: Option<String>,
    pub lease_expires_at: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FailedSessionItem {
    pub conversation_id: String,
    pub repo_id: Option<String>,
    pub fail_count: i64,
    pub retry_after: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OpsStatus {
    pub active_lease: Option<ActiveLeaseInfo>,
    pub last_run: Option<ConsolidationRunItem>,
    pub failed_sessions: Vec<FailedSessionItem>,
    pub backlog_global: usize,
    pub phase1_backend: String,
    pub phase2_model: String,
    pub gateway_url: String,
    pub ad_hoc_notes_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct TriggerConsolidateResult {
    pub ok: bool,
    pub started: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_lease: Option<ActiveLeaseInfo>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AdHocNoteItem {
    pub filename: String,
    pub created_at: String,
    pub size_bytes: u64,
    pub content: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScopeListItem {
    pub scope: String,
    pub label: String,
    pub has_summary: bool,
    pub rollout_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct HandbookSummaryDoc {
    pub rel_path: String,
    pub exists: bool,
    pub content: String,
    pub chars: usize,
    pub max_chars: usize,
    pub bytes: usize,
    pub est_tokens: usize,
    pub max_tokens: usize,
    pub over_budget: bool,
    pub valid_v1: bool,
    pub usage_count: i64,
    pub last_usage: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RolloutListItem {
    pub rel_path: String,
    pub filename: String,
    pub created_at: String,
    pub size_bytes: u64,
    pub usage_count: i64,
    pub last_usage: Option<String>,
    pub paired_engram_topic: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BaselineInfo {
    pub sha: String,
    pub short_sha: String,
    pub date: String,
    pub message: String,
    pub dirty_files_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConsolidationRunItem {
    pub run_id: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub repo_id: Option<String>,
    pub status: String,
    pub duration_ms: Option<i64>,
    pub sessions_processed: i64,
    pub extracted_count: Option<i64>,
    pub noop_count: Option<i64>,
    pub failed_count: Option<i64>,
    pub engram_synced: i64,
    pub commit_sha: Option<String>,
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HandbooksResponse {
    pub selected_scope: String,
    pub scopes: Vec<ScopeListItem>,
    pub memory_summary: HandbookSummaryDoc,
    pub rollouts: Vec<RolloutListItem>,
    pub ad_hoc_notes: Vec<AdHocNoteItem>,
    pub ops: OpsStatus,
    pub baseline: Option<BaselineInfo>,
    pub runs: Vec<ConsolidationRunItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RolloutDetailResponse {
    pub rel_path: String,
    pub filename: String,
    pub content: String,
    pub created_at: String,
    pub size_bytes: u64,
    pub usage_count: i64,
    pub last_usage: Option<String>,
    pub paired_engram_topic: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MutateHandbookParams {
    pub action: String,
    pub rel_path: Option<String>,
    #[serde(default)]
    pub also_soft_delete_engram: bool,
    pub scope: Option<String>,
    pub keep_extensions: Option<bool>,
    pub content: Option<String>,
    pub slug: Option<String>,
    pub filename: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MutateHandbookResponse {
    pub ok: bool,
    pub action: String,
    pub commit_sha: Option<String>,
    pub engram_soft_deleted: usize,
    pub stage1_deleted: usize,
    pub message: String,
}

// --------------------------------------------------------- internal helpers

#[derive(Debug, Clone)]
pub(super) struct RawObservationMeta {
    pub id: i64,
    pub title: String,
    pub mem_type: String,
    pub project: String,
    pub scope: String,
    pub topic_key: Option<String>,
    pub pinned: bool,
    pub created_at: String,
    pub updated_at: String,
    pub deleted_at: Option<String>,
    pub revision_count: i64,
}

#[derive(Debug, Clone)]
pub(super) struct RawObservation {
    pub id: i64,
    pub title: String,
    pub content: String,
    pub mem_type: String,
    pub project: String,
    pub scope: String,
    pub topic_key: Option<String>,
    pub pinned: bool,
    pub created_at: String,
    pub updated_at: String,
    pub deleted_at: Option<String>,
    pub revision_count: i64,
    pub duplicate_count: i64,
}

type FileFingerprint = Option<(Option<SystemTime>, u64)>;

fn file_fingerprint(path: &Path) -> FileFingerprint {
    fs::metadata(path)
        .ok()
        .map(|m| (m.modified().ok(), m.len()))
}

fn wal_path_for(db_path: &Path) -> PathBuf {
    let mut os = db_path.as_os_str().to_os_string();
    os.push("-wal");
    PathBuf::from(os)
}

type IndexCacheKey = Vec<(PathBuf, FileFingerprint, FileFingerprint)>;
type IndexCacheEntry = (IndexCacheKey, Arc<ConversationIndex>);
static CONVERSATION_INDEX_CACHE: OnceLock<Mutex<Option<IndexCacheEntry>>> = OnceLock::new();

pub(super) fn load_index_cached(ctx: &Ctx) -> Arc<ConversationIndex> {
    let mut key: IndexCacheKey = Vec::with_capacity(ctx.brain_dirs.len());
    let mut seen = HashSet::new();
    for brain in &ctx.brain_dirs {
        let Some(app_dir) = brain.parent() else { continue };
        let app_dir_buf = app_dir.to_path_buf();
        if !seen.insert(app_dir_buf.clone()) {
            continue;
        }
        let db = app_dir_buf.join("conversation_summaries.db");
        let wal = wal_path_for(&db);
        key.push((db.clone(), file_fingerprint(&db), file_fingerprint(&wal)));
    }
    let cache = CONVERSATION_INDEX_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some((cached_key, cached_idx)) = guard.as_ref()
        && *cached_key == key
    {
        return Arc::clone(cached_idx);
    }
    let loaded = Arc::new(load_index_with_timeout(
        ctx,
        UI_DB_BUSY_TIMEOUT_MS,
        UI_SUMMARY_RETRY_DELAYS_MS,
    ));
    if !loaded.load_failed()
        && let Ok(mut guard) = cache.lock()
    {
        *guard = Some((key, Arc::clone(&loaded)));
    }
    loaded
}

type EngramColsKey = (PathBuf, FileFingerprint, FileFingerprint);
type EngramColsEntry = (EngramColsKey, HashSet<String>);
static ENGRAM_COLS_CACHE: OnceLock<Mutex<Option<EngramColsEntry>>> = OnceLock::new();

fn cached_engram_observation_columns(conn: &Connection, db_path: &Path) -> Result<HashSet<String>> {
    let key = (
        db_path.to_path_buf(),
        file_fingerprint(db_path),
        file_fingerprint(&wal_path_for(db_path)),
    );
    let cache = ENGRAM_COLS_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some((cached_key, cols)) = guard.as_ref()
        && *cached_key == key
    {
        return Ok(cols.clone());
    }
    let cols = table_columns(conn, "observations")?;
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((key, cols.clone()));
    }
    Ok(cols)
}

/// Best-effort background cache warm-up triggered right after MCP `initialize`
/// so the first dashboard open after plugin startup/update hits warm metadata caches.
pub fn prewarm_startup_caches(ctx: &Ctx) {
    let (fresh, _) = fresh_ctx_and_config(ctx);
    let _ = load_index_cached(&fresh);
    let _ = open_engram_readonly(&fresh.engram_db_path());
}

#[derive(Default)]
pub(super) struct StateSnapshot {
    pub usage: UsageIndex,
    pub sessions: HashMap<String, SessionRow>,
    pub known_repo_ids: Vec<String>,
    pub last_run: Option<RunRow>,
    pub active_lease: Option<ActiveLeaseInfo>,
    pub latest_run: Option<ConsolidationRunItem>,
    pub failed_sessions: Vec<FailedSessionItem>,
}

pub(super) fn run_row_to_item(r: RunRow) -> ConsolidationRunItem {
    ConsolidationRunItem {
        run_id: r.run_id,
        started_at: r.started_at,
        finished_at: r.finished_at,
        repo_id: r.repo_id,
        status: r.status.unwrap_or_else(|| "finished".to_string()),
        duration_ms: r.duration_ms,
        sessions_processed: r.sessions_processed.unwrap_or(0),
        extracted_count: r.extracted_count,
        noop_count: r.noop_count,
        failed_count: r.failed_count,
        engram_synced: r.engram_synced.unwrap_or(0),
        commit_sha: r.commit_sha,
        error_message: r.error_message,
    }
}

pub(super) fn load_state_snapshot(ctx: &Ctx, include_ops: bool) -> Result<StateSnapshot> {
    let Some(db) = StateDb::open_readonly_with_timeout(
        &ctx.state_db_path(),
        Duration::from_millis(UI_DB_BUSY_TIMEOUT_MS),
    )?
    else {
        return Ok(StateSnapshot::default());
    };
    let usage = UsageIndex::from_rows(db.all_usage().context("read memory_usage")?);
    let sessions = db.all_sessions().context("read sessions")?;
    let known_repo_ids = db.list_known_repo_ids().unwrap_or_default();
    let last_run = db.last_finished_run(None).ok().flatten();
    let (active_lease, latest_run, failed_sessions) = if include_ops {
        let fallback_window = chrono::Duration::minutes(IN_FLIGHT_RUN_WINDOW_MINUTES);
        let now = ctx.current_time();
        let lease = db
            .active_workspace_lease(now, fallback_window)?
            .map(active_lease_from_row);
        let latest = db
            .recent_runs(1)
            .ok()
            .and_then(|rows| rows.into_iter().next())
            .map(run_row_to_item);
        let failed = db
            .list_failed_sessions(20)?
            .into_iter()
            .map(|s| FailedSessionItem {
                conversation_id: s.conversation_id,
                repo_id: s.repo_id,
                fail_count: s.fail_count,
                retry_after: s.retry_after,
                last_error: s.last_error,
            })
            .collect();
        (lease, latest, failed)
    } else {
        (None, None, Vec::new())
    };
    Ok(StateSnapshot {
        usage,
        sessions,
        known_repo_ids,
        last_run,
        active_lease,
        latest_run,
        failed_sessions,
    })
}

#[derive(Default)]
pub(super) struct UsageIndex {
    engram_by_id: HashMap<i64, (i64, Option<String>)>,
    file_by_rel: HashMap<String, (i64, Option<String>)>,
    topic_by_key: HashMap<String, (i64, Option<String>)>,
    pub search_by_project_lower: HashMap<String, i64>,
    pub total_exact_recalls: i64,
    pub total_search_hits: i64,
}

impl UsageIndex {
    pub(super) fn from_rows(rows: HashMap<String, UsageRow>) -> Self {
        let mut idx = Self::default();
        for (key, row) in rows {
            let count = row.usage_count.max(0);
            if let Some(rest) = key.strip_prefix("engram:") {
                if let Ok(id) = rest.parse::<i64>() {
                    idx.total_exact_recalls += count;
                    idx.engram_by_id.insert(id, (count, row.last_usage));
                } else if let Some(proj) = rest.strip_prefix("mem_search:") {
                    idx.total_search_hits += count;
                    let norm = proj.trim().to_ascii_lowercase();
                    if !norm.is_empty() && norm != "all" && norm != "*" {
                        *idx.search_by_project_lower.entry(norm).or_insert(0) += count;
                    }
                }
            } else if let Some(rel) = key.strip_prefix("file:") {
                idx.total_exact_recalls += count;
                idx.file_by_rel.insert(rel.to_string(), (count, row.last_usage));
            } else if let Some(tk) = key.strip_prefix("topic:") {
                // Paired `topic:*` rows mirror `engram:<id>` recalls for rollout heat
                // attribution (matching `consolidate::stage1_records`), so do NOT
                // double-count them in `total_exact_recalls`.
                // Normalize ASCII-case-insensitively and coalesce counts/timestamps so
                // legacy mixed-case rows and Engram v3 lowercase rows merge cleanly.
                let norm = tk.trim().to_ascii_lowercase();
                if !norm.is_empty() {
                    let entry = idx.topic_by_key.entry(norm).or_insert((0, None));
                    entry.0 = entry.0.saturating_add(count);
                    entry.1 = match (entry.1.take(), row.last_usage) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (Some(a), None) => Some(a),
                        (None, Some(b)) => Some(b),
                        (None, None) => None,
                    };
                }
            }
        }
        idx
    }

    pub(super) fn engram_usage(&self, id: i64) -> (i64, Option<String>) {
        self.engram_by_id.get(&id).cloned().unwrap_or((0, None))
    }

    pub(super) fn file_usage(&self, rel: &str) -> (i64, Option<String>) {
        self.file_by_rel.get(rel).cloned().unwrap_or((0, None))
    }

    /// Merge `file:<rel>` and `topic:<tk>` usage matching `consolidate::stage1_records`.
    pub(super) fn rollout_usage(&self, rel: &str, tk: &str) -> (i64, Option<String>) {
        let (fc, fl) = self.file_by_rel.get(rel).cloned().unwrap_or((0, None));
        let (tc, tl) = self
            .topic_by_key
            .get(&tk.trim().to_ascii_lowercase())
            .cloned()
            .unwrap_or((0, None));
        let last = match (fl, tl) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        (fc.saturating_add(tc), last)
    }
}

pub fn compute_is_important(pinned: bool, mem_type: &str, topic_key: Option<&str>, usage_count: i64) -> bool {
    if pinned || usage_count > 0 {
        return true;
    }
    if matches!(mem_type.to_ascii_lowercase().as_str(), "decision" | "architecture" | "preference") {
        return true;
    }
    if let Some(tk) = topic_key
        && tk.to_ascii_lowercase().starts_with("global/")
    {
        return true;
    }
    false
}

pub(super) fn load_usage_readonly(ctx: &Ctx) -> UsageIndex {
    match StateDb::open_readonly(&ctx.state_db_path()) {
        Ok(Some(db)) => match db.all_usage() {
            Ok(rows) => UsageIndex::from_rows(rows),
            Err(err) => {
                eprintln!("agy-cortext mcp-ui: failed to read memory_usage: {err:#}");
                UsageIndex::default()
            }
        },
        Ok(None) => UsageIndex::default(),
        Err(err) => {
            eprintln!("agy-cortext mcp-ui: failed to open state.db read-only: {err:#}");
            UsageIndex::default()
        }
    }
}

pub(super) fn open_engram_readonly(db_path: &Path) -> Result<Option<(Connection, HashSet<String>)>> {
    if !db_path.is_file() {
        return Ok(None);
    }
    let conn = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| format!("open read-only {}", db_path.display()))?;
    conn.busy_timeout(Duration::from_millis(ENGRAM_READ_TIMEOUT_MS))?;
    let _ = conn.execute_batch("PRAGMA query_only = ON;");
    let cols = cached_engram_observation_columns(&conn, db_path)?;
    if !cols.contains("id") || !cols.contains("content") {
        return Ok(None);
    }
    Ok(Some((conn, cols)))
}

pub(super) fn open_engram_readwrite(db_path: &Path) -> Result<(Connection, HashSet<String>)> {
    if !db_path.is_file() {
        bail!("Engram database does not exist at {}", db_path.display());
    }
    let conn = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| format!("open read-write {}", db_path.display()))?;
    conn.busy_timeout(Duration::from_millis(ENGRAM_WRITE_TIMEOUT_MS))?;
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    let cols = table_columns(&conn, "observations")?;
    if !cols.contains("id") || !cols.contains("content") {
        bail!("Engram database at {} does not have a valid `observations` table", db_path.display());
    }
    Ok((conn, cols))
}

pub(super) fn table_columns(conn: &Connection, table: &str) -> Result<HashSet<String>> {
    let mut cols = HashSet::new();
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    for name in stmt.query_map([], |r| r.get::<_, String>(1))? {
        cols.insert(name?.to_ascii_lowercase());
    }
    Ok(cols)
}

pub(super) fn text_col(r: &rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<Option<String>> {
    use rusqlite::types::ValueRef;
    Ok(match r.get_ref(idx)? {
        ValueRef::Null => None,
        ValueRef::Integer(i) => Some(i.to_string()),
        ValueRef::Real(f) => Some(f.to_string()),
        ValueRef::Text(t) | ValueRef::Blob(t) => Some(String::from_utf8_lossy(t).into_owned()),
    })
}

fn int_col(r: &rusqlite::Row<'_>, idx: usize, default: i64) -> rusqlite::Result<i64> {
    use rusqlite::types::ValueRef;
    Ok(match r.get_ref(idx)? {
        ValueRef::Null => default,
        ValueRef::Integer(i) => i,
        ValueRef::Real(f) => f as i64,
        ValueRef::Text(t) | ValueRef::Blob(t) => String::from_utf8_lossy(t).trim().parse().unwrap_or(default),
    })
}

pub(super) fn bool_col(r: &rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<bool> {
    use rusqlite::types::ValueRef;
    Ok(match r.get_ref(idx)? {
        ValueRef::Null => false,
        ValueRef::Integer(i) => i != 0,
        ValueRef::Real(f) => f != 0.0,
        ValueRef::Text(t) | ValueRef::Blob(t) => {
            let s = String::from_utf8_lossy(t);
            matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")
        }
    })
}

pub(super) fn col_or_null(cols: &HashSet<String>, name: &str) -> String {
    if cols.contains(name) { name.to_string() } else { format!("NULL AS {name}") }
}

pub(super) fn observation_meta_select_sql(cols: &HashSet<String>) -> String {
    format!(
        "SELECT id, {}, {}, {}, {}, {}, {}, {}, {}, {}, {} FROM observations",
        col_or_null(cols, "title"),
        col_or_null(cols, "type"),
        col_or_null(cols, "project"),
        col_or_null(cols, "scope"),
        col_or_null(cols, "topic_key"),
        col_or_null(cols, "pinned"),
        col_or_null(cols, "created_at"),
        col_or_null(cols, "updated_at"),
        col_or_null(cols, "deleted_at"),
        col_or_null(cols, "revision_count"),
    )
}

pub(super) fn observation_meta_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RawObservationMeta> {
    let created_at = text_col(r, 7)?.unwrap_or_default();
    let updated_at = text_col(r, 8)?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| created_at.clone());
    Ok(RawObservationMeta {
        id: r.get(0)?,
        title: text_col(r, 1)?.unwrap_or_default(),
        mem_type: text_col(r, 2)?
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "observation".to_string()),
        project: text_col(r, 3)?
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "global".to_string()),
        scope: text_col(r, 4)?
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "project".to_string()),
        topic_key: text_col(r, 5)?.filter(|s| !s.trim().is_empty()),
        pinned: bool_col(r, 6)?,
        created_at,
        updated_at,
        deleted_at: text_col(r, 9)?.filter(|s| !s.trim().is_empty()),
        revision_count: int_col(r, 10, 1)?,
    })
}

pub(super) fn active_visibility_predicates(cols: &HashSet<String>) -> Vec<String> {
    let mut preds = Vec::new();
    if cols.contains("superseded_by_sync_id") {
        preds.push(
            "(superseded_by_sync_id IS NULL OR TRIM(superseded_by_sync_id) = '')".to_string(),
        );
    }
    if cols.contains("expires_at") {
        preds.push(
            "(expires_at IS NULL OR TRIM(expires_at) = '' OR replace(substr(TRIM(expires_at), 1, 19), 'T', ' ') > datetime('now'))"
                .to_string(),
        );
    }
    preds
}

pub(super) fn load_observations_meta_from_conn(conn: &Connection, cols: &HashSet<String>) -> Result<Vec<RawObservationMeta>> {
    let vis = active_visibility_predicates(cols);
    let sql = if vis.is_empty() {
        observation_meta_select_sql(cols)
    } else if cols.contains("deleted_at") {
        format!(
            "{} WHERE (deleted_at IS NOT NULL AND TRIM(deleted_at) != '') OR ({})",
            observation_meta_select_sql(cols),
            vis.join(" AND ")
        )
    } else {
        format!(
            "{} WHERE {}",
            observation_meta_select_sql(cols),
            vis.join(" AND ")
        )
    };
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], observation_meta_from_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub(super) fn load_content_by_ids(conn: &Connection, ids: &[i64]) -> Result<HashMap<i64, String>> {
    let mut out = HashMap::with_capacity(ids.len());
    if ids.is_empty() {
        return Ok(out);
    }
    let placeholders = std::iter::repeat_n("?", ids.len()).collect::<Vec<_>>().join(",");
    let sql = format!("SELECT id, content FROM observations WHERE id IN ({placeholders})");
    let mut stmt = conn.prepare(&sql)?;
    let params = rusqlite::params_from_iter(ids.iter().copied());
    let rows = stmt.query_map(params, |r| Ok((r.get::<_, i64>(0)?, text_col(r, 1)?.unwrap_or_default())))?;
    for row in rows {
        let (id, content) = row?;
        out.insert(id, content);
    }
    Ok(out)
}

pub(super) fn observation_select_sql(cols: &HashSet<String>) -> String {
    format!(
        "SELECT id, {}, content, {}, {}, {}, {}, {}, {}, {}, {}, {}, {} FROM observations",
        col_or_null(cols, "title"),
        col_or_null(cols, "type"),
        col_or_null(cols, "project"),
        col_or_null(cols, "scope"),
        col_or_null(cols, "topic_key"),
        col_or_null(cols, "pinned"),
        col_or_null(cols, "created_at"),
        col_or_null(cols, "updated_at"),
        col_or_null(cols, "deleted_at"),
        col_or_null(cols, "revision_count"),
        col_or_null(cols, "duplicate_count"),
    )
}

pub(super) fn observation_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RawObservation> {
    let created_at = text_col(r, 8)?.unwrap_or_default();
    let updated_at = text_col(r, 9)?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| created_at.clone());
    Ok(RawObservation {
        id: r.get(0)?,
        title: text_col(r, 1)?.unwrap_or_default(),
        content: text_col(r, 2)?.unwrap_or_default(),
        mem_type: text_col(r, 3)?
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "observation".to_string()),
        project: text_col(r, 4)?
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "global".to_string()),
        scope: text_col(r, 5)?
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "project".to_string()),
        topic_key: text_col(r, 6)?.filter(|s| !s.trim().is_empty()),
        pinned: bool_col(r, 7)?,
        created_at,
        updated_at,
        deleted_at: text_col(r, 10)?.filter(|s| !s.trim().is_empty()),
        revision_count: int_col(r, 11, 1)?,
        duplicate_count: int_col(r, 12, 1)?,
    })
}

pub(super) fn escape_sql_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

pub(super) fn read_file_head_utf8(path: &Path, max_bytes: usize) -> String {
    use std::io::Read;
    let Ok(file) = fs::File::open(path) else {
        return String::new();
    };
    let mut buf = Vec::with_capacity(max_bytes.min(4096));
    let _ = file.take(max_bytes as u64).read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

pub(super) fn load_observation_by_id(ctx: &Ctx, id: i64) -> Result<Option<RawObservation>> {
    let Some((conn, cols)) = open_engram_readonly(&ctx.engram_db_path())? else {
        return Ok(None);
    };
    let sql = format!("{} WHERE id = ?1", observation_select_sql(&cols));
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query_map([id], observation_from_row)?;
    match rows.next() {
        Some(row) => Ok(Some(row?)),
        None => Ok(None),
    }
}

pub(super) fn load_active_consolidated_topics(ctx: &Ctx, scope: &str) -> HashMap<String, String> {
    let Ok(Some((conn, cols))) = open_engram_readonly(&ctx.engram_db_path()) else {
        return HashMap::new();
    };
    if !cols.contains("topic_key") {
        return HashMap::new();
    }
    let deleted_filter = if cols.contains("deleted_at") {
        "AND deleted_at IS NULL"
    } else {
        ""
    };
    let mut escaped_scope = String::with_capacity(scope.len());
    for ch in scope.trim().chars() {
        if matches!(ch, '\\' | '%' | '_') {
            escaped_scope.push('\\');
        }
        escaped_scope.push(ch);
    }
    let prefix = format!("{CONSOLIDATED_TOPIC_PREFIX}{escaped_scope}/%");
    let sql = format!(
        "SELECT topic_key FROM observations WHERE LOWER(topic_key) LIKE LOWER(?1) ESCAPE '\\' {deleted_filter}"
    );
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return HashMap::new();
    };
    let Ok(rows) = stmt.query_map([prefix], |r| r.get::<_, Option<String>>(0)) else {
        return HashMap::new();
    };
    let mut out = HashMap::new();
    for tk in rows.filter_map(|r| r.ok().flatten()) {
        let trimmed = tk.trim();
        if !trimmed.is_empty() {
            out.entry(trimmed.to_ascii_lowercase())
                .or_insert_with(|| trimmed.to_string());
        }
    }
    out
}

pub(super) fn make_preview(content: &str) -> String {
    let mut out = String::with_capacity(content.len().min(PREVIEW_MAX_CHARS + 8));
    let mut count = 0usize;
    let mut in_ws = true;
    let mut truncated = false;
    for ch in content.chars() {
        if ch.is_whitespace() {
            if !in_ws {
                in_ws = true;
            }
            continue;
        }
        if in_ws && count > 0 {
            if count >= PREVIEW_MAX_CHARS {
                truncated = true;
                break;
            }
            out.push(' ');
            count += 1;
        }
        if count >= PREVIEW_MAX_CHARS {
            truncated = true;
            break;
        }
        out.push(ch);
        count += 1;
        in_ws = false;
    }
    if truncated {
        if out.chars().count() >= PREVIEW_MAX_CHARS {
            out.pop();
        }
        out.push('…');
    }
    out
}

pub(super) fn now_sqlite_utc(now: DateTime<Utc>) -> String {
    now.format("%Y-%m-%d %H:%M:%S").to_string()
}

pub(super) fn load_observations_meta_by_ids(conn: &Connection, cols: &HashSet<String>, ids: &[i64]) -> Result<Vec<RawObservationMeta>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut by_id = HashMap::with_capacity(ids.len());
    for chunk in ids.chunks(SQL_IN_CHUNK_SIZE) {
        let placeholders = std::iter::repeat_n("?", chunk.len()).collect::<Vec<_>>().join(",");
        let sql = format!("{} WHERE id IN ({placeholders})", observation_meta_select_sql(cols));
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(chunk.iter().copied()), observation_meta_from_row)?;
        for row in rows {
            let obs = row?;
            by_id.insert(obs.id, obs);
        }
    }
    Ok(ids.iter().filter_map(|id| by_id.remove(id)).collect())
}

pub(super) fn load_observations_by_ids(conn: &Connection, cols: &HashSet<String>, ids: &[i64]) -> Result<Vec<RawObservation>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = std::iter::repeat_n("?", ids.len()).collect::<Vec<_>>().join(",");
    let sql = format!("{} WHERE id IN ({placeholders})", observation_select_sql(cols));
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(ids.iter().copied()), observation_from_row)?;
    let mut by_id = HashMap::with_capacity(ids.len());
    for row in rows {
        let obs = row?;
        by_id.insert(obs.id, obs);
    }
    Ok(ids.iter().filter_map(|id| by_id.remove(id)).collect())
}

pub(super) fn require_engram_bin(ctx: &Ctx) -> Result<PathBuf> {
    ctx.engram_bin().ok_or_else(|| {
        anyhow!("未找到 engram 可执行文件（请检查 PATH 或 AGY_CORTEXT_ENGRAM_BIN），拒绝绕过 Engram CLI 执行写操作")
    })
}

/// Refuse mutating workspace operations while an active consolidation lease is held.
pub fn ensure_no_active_workspace_lease(ctx: &Ctx) -> Result<()> {
    if let Ok(Some(db)) = StateDb::open_readonly(&ctx.state_db_path())
        && let Some(active) = db.active_workspace_lease(
            ctx.current_time(),
            chrono::Duration::minutes(IN_FLIGHT_RUN_WINDOW_MINUTES),
        )?
    {
        bail!(
            "WorkspaceBusy: active consolidation run `{}` (repo `{}`) holds workspace lease until {}; wait for it to finish or abort it first",
            active.run_id,
            active.repo_id.as_deref().unwrap_or("?"),
            active.lease_expires_at.as_deref().unwrap_or("?")
        );
    }
    Ok(())
}

fn normalize_memory_usage_target(raw: &str) -> Option<(String, String)> {
    let replaced = raw.trim().replace('\\', "/");
    if replaced.is_empty() || replaced.contains('\0') {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for seg in replaced.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." || seg.starts_with('.') {
            return None;
        }
        parts.push(seg);
    }
    let scope = match parts.as_slice() {
        ["global", "memory_summary.md"] => "global".to_string(),
        ["global", "rollout_summaries", file] if file.ends_with(".md") => "global".to_string(),
        ["projects", repo_id, "memory_summary.md"] if !repo_id.is_empty() => (*repo_id).to_string(),
        ["projects", repo_id, "rollout_summaries", file]
            if !repo_id.is_empty() && file.ends_with(".md") =>
        {
            (*repo_id).to_string()
        }
        _ => return None,
    };
    Some((parts.join("/"), scope))
}

/// Best-effort direct recall heat tracking for Codex V2 `memory_read` / `memory_search` MCP tools.
///
/// Normalizes path separators (`/`), deduplicates paths, skips non-memory/non-summary paths,
/// and records `file:<rel_path>` with inferred scope (`global` or `<repo_id>`) into `state.db`
/// `memory_usage`. Never fails or panics on DB/I/O errors.
pub fn record_memory_tool_usage(ctx: &Ctx, rel_paths: &[String]) {
    let mut targets: BTreeMap<String, String> = BTreeMap::new();
    for raw in rel_paths {
        if let Some((normalized, scope)) = normalize_memory_usage_target(raw) {
            targets.entry(normalized).or_insert(scope);
        }
    }
    if targets.is_empty() {
        return;
    }
    let now = ctx.current_time();
    match StateDb::open_with_timeout(&ctx.state_db_path(), Duration::from_millis(500)) {
        Ok(db) => {
            for (rel, scope) in targets {
                let key = format!("file:{rel}");
                if let Err(err) = db.record_usage(&key, "file", Some(&scope), now) {
                    eprintln!("agy-cortext mcp-ui: failed to record usage for {key}: {err:#}");
                }
            }
        }
        Err(err) => {
            eprintln!("agy-cortext mcp-ui: failed to open state.db for recall heat: {err:#}");
        }
    }
}

pub(super) fn active_lease_from_row(row: RunRow) -> ActiveLeaseInfo {
    ActiveLeaseInfo {
        run_id: row.run_id,
        repo_id: row.repo_id,
        status: row.status.unwrap_or_else(|| "prepared".to_string()),
        started_at: row.started_at,
        lease_expires_at: row.lease_expires_at,
    }
}

pub(super) fn effective_phase2_model_label(cfg: &ConfigData) -> String {
    if cfg.phase1.backend == BACKEND_GATEWAY {
        if !cfg.phase2.gateway_model.trim().is_empty() {
            return cfg.phase2.gateway_model.clone();
        }
        if !cfg.phase1.gateway_model.trim().is_empty() {
            return cfg.phase1.gateway_model.clone();
        }
    }
    cfg.manual_consolidate.model.clone()
}

pub(super) fn fresh_ctx_and_config(ctx: &Ctx) -> (Ctx, ConfigState) {
    let cfg_path = ctx.config_path();
    let cfg_state = if ctx.use_external_env {
        load_config_state(&cfg_path)
    } else {
        crate::config::load_config_state_with_env(&cfg_path, |_| None)
    };
    if !ctx.use_external_env && !cfg_path.is_file() {
        let mut synthetic = cfg_state;
        synthetic.effective.auto_consolidate.enabled = ctx.auto_consolidate.enabled;
        synthetic.effective.auto_consolidate.model = ctx.auto_consolidate.model.clone();
        synthetic.effective.auto_consolidate.periodic_interval_minutes =
            ctx.auto_consolidate.periodic_interval_minutes;
        synthetic.effective.auto_consolidate.periodic_window_enabled =
            ctx.auto_consolidate.periodic_window_enabled;
        synthetic.effective.auto_consolidate.periodic_window_start =
            ctx.auto_consolidate.periodic_window_start.clone();
        synthetic.effective.auto_consolidate.periodic_window_end =
            ctx.auto_consolidate.periodic_window_end.clone();
        synthetic.effective.manual_consolidate.model = ctx.manual_model.clone();
        synthetic.effective.phase1 = ctx.phase1.clone();
        synthetic.effective.phase2 = ctx.phase2.clone();
        synthetic.effective.external_sources = ctx.external_sources.clone();
        return (ctx.clone(), synthetic);
    }
    let mut fresh = ctx.clone();
    fresh.external_sources = cfg_state.effective.external_sources.clone();
    fresh.phase1 = cfg_state.effective.phase1.clone();
    fresh.phase2 = cfg_state.effective.phase2.clone();
    fresh.manual_model = cfg_state.effective.manual_consolidate.model.clone();
    fresh.auto_consolidate.enabled = cfg_state.effective.auto_consolidate.enabled;
    fresh.auto_consolidate.model = cfg_state.effective.auto_consolidate.model.clone();
    fresh.auto_consolidate.min_sessions = cfg_state.effective.auto_consolidate.min_sessions;
    fresh.auto_consolidate.max_hours = cfg_state.effective.auto_consolidate.max_hours;
    fresh.auto_consolidate.cooldown_minutes = cfg_state.effective.auto_consolidate.cooldown_minutes;
    fresh.auto_consolidate.min_idle_minutes = cfg_state.effective.auto_consolidate.min_idle_minutes;
    fresh.auto_consolidate.max_fail_count = cfg_state.effective.auto_consolidate.max_fail_count;
    fresh.auto_consolidate.periodic_interval_minutes =
        cfg_state.effective.auto_consolidate.periodic_interval_minutes;
    fresh.auto_consolidate.periodic_window_enabled =
        cfg_state.effective.auto_consolidate.periodic_window_enabled;
    fresh.auto_consolidate.periodic_window_start =
        cfg_state.effective.auto_consolidate.periodic_window_start.clone();
    fresh.auto_consolidate.periodic_window_end =
        cfg_state.effective.auto_consolidate.periodic_window_end.clone();
    (fresh, cfg_state)
}

/// Reload disk/env configuration onto a cloned `Ctx` so a long-running `mcp-ui`
/// server observes `ui_save_config` changes immediately without restarting.
pub fn ctx_with_fresh_config(ctx: &Ctx) -> Ctx {
    fresh_ctx_and_config(ctx).0
}
