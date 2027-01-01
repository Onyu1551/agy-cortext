//! `agy-cortext consolidate prepare | run-phase1 | apply-phase1 | run-phase2 | finalize | validate | fail | auto`.
//!
//! Deterministic two-phase consolidation pipeline aligned with Codex V2:
//!
//! 1. `prepare` expires stale leases, selects eligible transcripts + separated
//!    project/global Engram observation batches, redacts them and stages one
//!    Phase 1 input per unit under `~/.agy-cortext/.staging/<run_id>/`.
//! 2. `run-phase1` executes stateless Phase 1 extraction against the configured
//!    gateway (or signals native subagent fallback in manual mode).
//! 3. `apply-phase1` parses and isolates per-unit Phase 1 outputs, persists
//!    durable Stage 1 records in `state.db`, immediately commits session/Engram
//!    watermarks for succeeded/noop units, prunes expired Stage 1 rows across
//!    all scopes using `cited_thread_ids_from_summary`, rebuilds `rollout_summaries/`,
//!    cleans up legacy V1 files, snapshots existing `memory_summary.md` files,
//!    and generates `phase2_workspace_diff.md`.
//! 4. `run-phase2` runs bounded-concurrency, per-scope multi-turn tool-calling
//!    consolidation loops (`memory_list`, `memory_read` with batch `paths`,
//!    `memory_search`, `write_memory_summary`, `finish_consolidation`) across
//!    `global/` and every dirty or orphan `projects/<repo_id>/` scope uniformly
//!    across `openai_responses`, `anthropic_messages`, and `openai_chat`,
//!    followed by workspace-wide strict validation.
//! 5. `finalize` redacts and strictly validates handbooks, syncs curated summaries
//!    and superseded topics into Engram, re-verifies run lease ownership right before
//!    resetting the single-commit git baseline, and closes the run audit record.

mod engram_sync;
mod finalize;
mod phase1;
mod phase2;
mod prepare;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Utc};
use codex_memory_core::extensions::discover_extensions;
use codex_memory_core::prompts::{TokenBudgets, format_extensions_prompt_block};
use codex_memory_core::storage::{
    MemoryPaths, MemoryScope, extract_local_cited_rollout_filenames,
    validate_memory_summary_strict,
};
use codex_memory_core::workspace::{
    ChangeStatus, SummarySnapshots, has_actionable_git_status_readonly, restore_summary_snapshots,
};
use codex_memory_core::workspace_lock::MemoryWorkspaceLock;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::config::{BACKEND_GATEWAY, Ctx, IN_FLIGHT_RUN_WINDOW_MINUTES};
use crate::engram::EngramWatermark;
use crate::external_sessions::{ExternalSourceKind, SessionSource};
use crate::gateway::probe_gateway;
use crate::repo_id::{hash8, resolve_repo};
use crate::sessions::{SourceSelection, eligible_sessions_with_selection, load_session_rows};
use crate::state_db::{StateDb, now_rfc3339, parse_utc_timestamp};
use crate::transcript::EligibilityOpts;

pub use finalize::{fail, finalize, force_release_lease, validate};
pub use phase1::{apply_phase1, run_phase1};
pub use phase2::run_phase2;
pub use prepare::prepare;

use finalize::{fail_locked, finalize_locked};
use phase1::{apply_phase1_locked, run_phase1_inner};
use phase2::run_phase2_inner;
use prepare::prepare_locked;

/// Max rendered transcript UTF-8 bytes per Phase 1 unit in native mode.
pub const MAX_SESSION_CHARS: usize = crate::config::DEFAULT_PHASE1_MAX_CHARS;
/// Max lines per unit in native fallback mode (safely below `read_file`'s 800-line cap).
pub(super) const NATIVE_FALLBACK_MAX_LINES: usize = 720;
/// Max staged Engram unit UTF-8 bytes in native mode.
pub(super) const ENGRAM_UNIT_MAX_BYTES_NATIVE: usize = 38_000;
/// Small units below this UTF-8 byte size are bin-packed together into one Phase 1 worker batch.
pub const SMALL_UNIT_PACK_THRESHOLD_BYTES: usize = 12_000;
/// Max UTF-8 bytes per bin-packed Phase 1 batch file (fits comfortably inside one `read_file` call).
pub const PACKED_BATCH_MAX_BYTES: usize = 36_000;
/// Max line count per bin-packed Phase 1 batch file (well below `read_file`'s 800-line cap).
pub const PACKED_BATCH_MAX_LINES: usize = 700;
/// Hard ceiling on how many small units may be bin-packed into one Phase 1 worker batch.
pub const MAX_PACKED_UNITS_PER_BATCH: usize = 4;
/// Max Engram observations pulled per scope per run (oldest-first pagination).
pub const MAX_ENGRAM_OBSERVATIONS: usize = 200;
pub(super) const ENGRAM_OBSERVATION_MAX_CHARS: usize = 1_500;
/// Run lease duration in minutes.
pub const LEASE_DURATION_MINUTES: i64 = 30;
/// Retry backoff for failed Phase 1 sessions (60 min, matching Codex `JOB_RETRY_DELAY_SECONDS`).
pub const SESSION_RETRY_BACKOFF_SECS: i64 = 3_600;
/// Staging dirs of abandoned runs older than this are removed by `prepare`.
const STALE_STAGING: Duration = Duration::from_secs(7 * 86_400);
pub(super) const WORKSPACE_LOCK_TIMEOUT: Duration = Duration::from_secs(5);
const SUMMARY_SNAPSHOTS_FILENAME: &str = "summary_snapshots.json";
pub(super) const SUPERSEDED_TOPICS_SIDECAR: &str = "superseded_topics.json";
pub const GLOBAL_SCOPE_ID: &str = "global";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnitKind {
    Session,
    Engram,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestUnit {
    pub conversation_id: String,
    pub kind: UnitKind,
    #[serde(default)]
    pub source_kind: SessionSource,
    pub title: Option<String>,
    /// Repo the unit belongs to; `None` = global-only.
    pub repo_id: Option<String>,
    /// Engram-native project name of the unit's workspace.
    #[serde(default)]
    pub engram_project: Option<String>,
    pub workspace: Option<PathBuf>,
    #[serde(default)]
    pub git_branch: Option<String>,
    pub transcript_path: Option<PathBuf>,
    pub mtime: Option<f64>,
    pub line_count: Option<i64>,
    pub first_ts: Option<String>,
    pub last_ts: Option<String>,
    /// Staged Phase 1 input (absent for auto-noop sessions).
    pub input_path: Option<PathBuf>,
    pub input_chars: usize,
    /// Sessions without any user turn are No-op without spending a model call.
    #[serde(default)]
    pub auto_noop: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Phase1Batch {
    pub batch_id: String,
    pub unit_ids: Vec<String>,
    pub input_path: PathBuf,
    pub input_bytes: usize,
    pub input_lines: usize,
    pub packed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EngramUnitWatermark {
    pub unit_id: String,
    /// `"global"` or `<repo_id>`.
    pub scope: String,
    pub prev_watermark: EngramWatermark,
    pub next_watermark: EngramWatermark,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub run_id: String,
    /// Opaque per-run lease ownership token (separate from public `run_id`).
    #[serde(default)]
    pub owner_token: String,
    pub repo_id: String,
    /// Engram-native project name for `cwd` (what Engram itself files saves under).
    pub engram_project: String,
    pub cwd: PathBuf,
    pub created_at: String,
    pub memory_root: PathBuf,
    pub staging_dir: PathBuf,
    pub days: i64,
    pub limit: usize,
    pub units: Vec<ManifestUnit>,
    #[serde(default)]
    pub phase1_batches: Vec<Phase1Batch>,
    #[serde(default)]
    pub orphan_scopes: Vec<String>,
    pub engram_observations_count: usize,
    /// Non-`consolidated/` Engram `topic_key` values included in this run's Engram batch.
    /// Phase 2 `superseded_topics` are filtered strictly to this set.
    #[serde(default)]
    pub engram_batch_topics: Vec<String>,
    #[serde(default)]
    pub prev_engram_watermark: EngramWatermark,
    pub engram_watermark: EngramWatermark,
    #[serde(default)]
    pub engram_has_more: bool,
    #[serde(default)]
    pub engram_unit_watermarks: Vec<EngramUnitWatermark>,
    pub phase1_system_path: PathBuf,
    pub phase1_prompt_path: PathBuf,
    pub phase1_results_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupersededTopicRef {
    pub scope: String,
    pub topic_key: String,
}

/// Persisted by `apply-phase1`, updated by `run-phase2`, consumed by `finalize`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Applied {
    /// conversation_id -> `extracted` | `noop` | `failed`.
    pub statuses: BTreeMap<String, String>,
    pub missing: Vec<String>,
    pub unknown: Vec<String>,
    #[serde(default)]
    pub failed: Vec<String>,
    pub scopes: Vec<String>,
    pub rollouts: Vec<RolloutRef>,
    pub pruning_candidates: Vec<String>,
    pub has_changes: bool,
    /// Obsolete Engram topic_keys flagged by Phase 2 for safe non-pinned soft-deletion at finalize.
    #[serde(default)]
    pub superseded_topics: Vec<SupersededTopicRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RolloutRef {
    /// `global` or Repo ID.
    pub scope: String,
    pub conversation_id: String,
    /// Path relative to the memory root.
    pub rel_path: String,
    pub slug: Option<String>,
}

pub struct PrepareOpts {
    pub cwd: PathBuf,
    pub days: i64,
    pub limit: usize,
    pub current_conversation: Option<String>,
    pub include_subagents: bool,
    pub all_repos: bool,
    pub sources: SourceSelection,
    pub session_ids: Option<Vec<String>>,
    pub target_repo_override: Option<String>,
    pub min_idle_override: Option<u64>,
    pub include_archived: Option<bool>,
}

impl Default for PrepareOpts {
    fn default() -> Self {
        Self {
            cwd: PathBuf::from("/"),
            days: 7,
            limit: 20,
            current_conversation: None,
            include_subagents: false,
            all_repos: false,
            sources: SourceSelection::Configured,
            session_ids: None,
            target_repo_override: None,
            min_idle_override: None,
            include_archived: None,
        }
    }
}

/// Options for explicit `agy-cortext import run` (CLI & MCP UI).
#[derive(Debug, Clone)]
pub struct ImportRunOpts {
    pub cwd: PathBuf,
    pub sources: Vec<ExternalSourceKind>,
    pub session_ids: Option<Vec<String>>,
    /// Exact repo_id filter (or `"global"`), taking precedence over `cwd` / `all_repos`.
    pub target_repo: Option<String>,
    /// `0` = no age cutoff.
    pub days: i64,
    pub limit: usize,
    pub all_repos: bool,
    pub include_archived: Option<bool>,
    pub include_subagents: bool,
    pub min_idle_override: Option<u64>,
    pub dry_run: bool,
    pub prepare_only: bool,
}

pub(super) fn scope_of(id: &str) -> MemoryScope {
    if id == GLOBAL_SCOPE_ID {
        MemoryScope::Global
    } else {
        MemoryScope::Project(id.to_string())
    }
}

pub(super) fn rel(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .to_string()
}

pub(super) fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    fs::write(path, serde_json::to_string_pretty(value)?)
        .with_context(|| format!("write {}", path.display()))
}

pub(super) fn save_summary_snapshots(staging: &Path, snapshots: &SummarySnapshots) -> Result<()> {
    let encoded: BTreeMap<String, Vec<u8>> = snapshots
        .files
        .iter()
        .map(|(k, v)| (k.to_string_lossy().to_string(), v.clone()))
        .collect();
    write_json(&staging.join(SUMMARY_SNAPSHOTS_FILENAME), &encoded)
}

pub(super) fn load_summary_snapshots(staging: &Path) -> Option<SummarySnapshots> {
    let raw = fs::read_to_string(staging.join(SUMMARY_SNAPSHOTS_FILENAME)).ok()?;
    let decoded: BTreeMap<String, Vec<u8>> = serde_json::from_str(&raw).ok()?;
    Some(SummarySnapshots {
        files: decoded.into_iter().map(|(k, v)| (PathBuf::from(k), v)).collect(),
    })
}

pub(super) fn validate_run_id(run_id: &str) -> Result<()> {
    if run_id.is_empty()
        || !run_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        bail!("invalid run id: {run_id:?}");
    }
    Ok(())
}

pub(super) fn staging_dir(ctx: &Ctx, run_id: &str) -> Result<PathBuf> {
    validate_run_id(run_id)?;
    Ok(ctx.staging_root().join(run_id))
}

pub(super) fn load_manifest(ctx: &Ctx, run_id: &str) -> Result<Manifest> {
    let path = staging_dir(ctx, run_id)?.join("manifest.json");
    let text = fs::read_to_string(&path).with_context(|| {
        format!(
            "run {run_id} has no staging manifest at {} (unknown or already finalized run)",
            path.display()
        )
    })?;
    serde_json::from_str(&text).with_context(|| format!("parse {}", path.display()))
}

pub(super) fn new_run_id(now: DateTime<Utc>, repo_id: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let salt = hash8(&format!("{repo_id}:{nanos}:{}", std::process::id()));
    format!("{}-{}", now.format("%Y%m%dT%H%M%SZ"), &salt[..6])
}

pub(super) fn new_owner_token(run_id: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut hasher = Sha256::new();
    hasher.update(run_id.as_bytes());
    hasher.update(b":");
    hasher.update(std::process::id().to_le_bytes());
    hasher.update(nanos.to_le_bytes());
    hasher.update(seq.to_le_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

pub(super) fn effective_owner_token(manifest: &Manifest) -> &str {
    let trimmed = manifest.owner_token.trim();
    if trimmed.is_empty() {
        manifest.run_id.as_str()
    } else {
        trimmed
    }
}

pub(super) fn restore_summary_snapshots_logged(root: &Path, snapshots: &SummarySnapshots) {
    if let Err(err) = restore_summary_snapshots(root, snapshots) {
        eprintln!("agy-cortext: failed to restore memory_summary.md snapshots: {err:#}");
    }
}

pub(super) struct SummaryRollbackGuard<'a> {
    root: &'a Path,
    snapshots: &'a SummarySnapshots,
    armed: bool,
    acquire_lock_on_drop: bool,
    lease_lost: Option<&'a AtomicBool>,
}

impl<'a> SummaryRollbackGuard<'a> {
    /// Guard for sections where the caller ALREADY holds `MemoryWorkspaceLock`
    /// (declared AFTER the lock so Rust's drop order runs rollback before unlocking).
    pub(super) fn new(root: &'a Path, snapshots: &'a SummarySnapshots) -> Self {
        Self {
            root,
            snapshots,
            armed: true,
            acquire_lock_on_drop: false,
            lease_lost: None,
        }
    }

    /// Guard for unlocked sections (e.g. concurrent Phase 2 LLM execution). On unwind,
    /// skips rollback if `lease_lost` is set and otherwise acquires a short workspace lock
    /// before restoring pre-Phase-2 snapshots.
    pub(super) fn new_unlocked(
        root: &'a Path,
        snapshots: &'a SummarySnapshots,
        lease_lost: Option<&'a AtomicBool>,
    ) -> Self {
        Self {
            root,
            snapshots,
            armed: true,
            acquire_lock_on_drop: true,
            lease_lost,
        }
    }

    pub(super) fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for SummaryRollbackGuard<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if self
            .lease_lost
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            return;
        }
        if self.acquire_lock_on_drop {
            match MemoryWorkspaceLock::acquire_with_timeout(
                self.root,
                Duration::from_secs(5),
            ) {
                Ok(_guard) => restore_summary_snapshots_logged(self.root, self.snapshots),
                Err(err) => eprintln!(
                    "agy-cortext: skipping unlocked rollback after failing to acquire workspace lock: {err:#}"
                ),
            }
        } else {
            restore_summary_snapshots_logged(self.root, self.snapshots);
        }
    }
}

pub(super) fn clean_stale_staging(ctx: &Ctx) {
    let Ok(entries) = fs::read_dir(ctx.staging_root()) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > STALE_STAGING);
        if old && entry.path().is_dir() {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

pub(super) fn parse_ts(raw: Option<&str>, fallback: DateTime<Utc>) -> DateTime<Utc> {
    raw.and_then(parse_utc_timestamp).unwrap_or(fallback)
}

pub(super) fn assert_lease_owner(db: &StateDb, run_id: &str, owner: &str, now: DateTime<Utc>) -> Result<()> {
    let lease_expires_at = now_rfc3339(now + chrono::Duration::minutes(LEASE_DURATION_MINUTES));
    if !db.heartbeat_run_lease(run_id, owner, &lease_expires_at, now)? {
        bail!("consolidation run {run_id} lost lease ownership or is no longer active");
    }
    Ok(())
}

pub(super) fn dir_has_md_files(dir: &Path) -> bool {
    fs::read_dir(dir)
        .ok()
        .is_some_and(|it| it.flatten().any(|e| e.path().extension().is_some_and(|x| x == "md")))
}

pub(super) fn scope_budgets(scope_id: &str, budgets: TokenBudgets) -> (usize, usize) {
    if scope_id == GLOBAL_SCOPE_ID {
        (budgets.global_max_tokens, budgets.global_max_chars)
    } else {
        (budgets.project_max_tokens, budgets.project_max_chars)
    }
}

pub(super) fn summary_invalid_or_dangling(scope_dir: &Path, scope_id: &str, budgets: TokenBudgets) -> bool {
    let (max_toks, max_chars) = scope_budgets(scope_id, budgets);
    let Ok(summary) = fs::read_to_string(scope_dir.join("memory_summary.md")) else {
        return true;
    };
    if validate_memory_summary_strict(&summary, max_toks, max_chars).is_err() {
        return true;
    }
    let scope_prefix = if scope_id == GLOBAL_SCOPE_ID {
        GLOBAL_SCOPE_ID.to_string()
    } else {
        format!("projects/{scope_id}")
    };
    let summaries_dir = scope_dir.join("rollout_summaries");
    extract_local_cited_rollout_filenames(&summary, &scope_prefix)
        .into_iter()
        .any(|f| !summaries_dir.join(&f).is_file())
}

/// Detect scopes that have rollout summaries or `stage1_outputs` records
/// but are missing or hold an invalid/dangling Codex V2 `memory_summary.md`.
pub(super) fn detect_orphan_scopes(paths: &MemoryPaths, db: &StateDb, include_all_projects: bool, current_repo: &str) -> Vec<String> {
    let mut candidates = BTreeSet::new();
    candidates.insert(GLOBAL_SCOPE_ID.to_string());
    if !current_repo.trim().is_empty() {
        candidates.insert(current_repo.to_string());
    }
    if include_all_projects {
        if let Ok(entries) = fs::read_dir(paths.projects_dir()) {
            for entry in entries.flatten() {
                if entry.file_type().is_ok_and(|t| t.is_dir()) {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if !name.is_empty() && !name.starts_with('.') {
                        candidates.insert(name);
                    }
                }
            }
        }
        if let Ok(scopes) = db.list_all_stage1_scopes() {
            for scope in scopes {
                if !scope.trim().is_empty() {
                    candidates.insert(scope);
                }
            }
        }
    }
    let budgets = TokenBudgets::default();
    let mut orphans = Vec::new();
    for scope in candidates {
        let dir = paths.scope_dir(&scope_of(&scope));
        let has_rollouts = dir_has_md_files(&dir.join("rollout_summaries"));
        let has_stage1 = db.stage1_for_scope(&scope).is_ok_and(|rows| !rows.is_empty());
        if (has_rollouts || has_stage1) && summary_invalid_or_dangling(&dir, &scope, budgets) {
            orphans.push(scope);
        }
    }
    orphans
}

pub(super) fn is_obsolete_v1_cleanup(path: &str, status: ChangeStatus) -> bool {
    status == ChangeStatus::Deleted
        && (path.ends_with("/raw_memories.md") || path.ends_with("/MEMORY.md"))
}

pub(super) fn is_actionable_extension_path(path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    matches!(
        parts.as_slice(),
        ["extensions", "ad_hoc", "notes", name] if !name.starts_with('.') && name.ends_with(".md")
    ) || matches!(
        parts.as_slice(),
        ["extensions", ext, "instructions.md"] if !ext.is_empty() && !ext.starts_with('.')
    ) || matches!(
        parts.as_slice(),
        ["extensions", ext, "resources", name]
            if !ext.is_empty() && !ext.starts_with('.') && !name.starts_with('.') && name.ends_with(".md")
    )
}

pub(super) fn has_actionable_workspace_changes(root: &Path) -> bool {
    let Ok(entries) = has_actionable_git_status_readonly(root) else {
        return false;
    };
    entries.iter().any(|(code, path)| {
        let status = if code.contains('D') {
            ChangeStatus::Deleted
        } else {
            ChangeStatus::Modified
        };
        !is_obsolete_v1_cleanup(path, status)
            && (path.starts_with("global/")
                || path.starts_with("projects/")
                || is_actionable_extension_path(path))
    })
}

pub(super) fn build_extensions_prompt_block(root: &Path) -> Option<String> {
    let discovered = discover_extensions(root).ok()?;
    format_extensions_prompt_block(&discovered)
}

pub(super) fn clip_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    const SUFFIX: &str = "…[truncated]";
    if max_bytes <= SUFFIX.len() {
        let mut cut = max_bytes;
        while cut > 0 && !s.is_char_boundary(cut) {
            cut -= 1;
        }
        return s[..cut].to_string();
    }
    let mut cut = max_bytes - SUFFIX.len();
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}{SUFFIX}", &s[..cut])
}

/// Full headless consolidation pipeline acquiring short `MemoryWorkspaceLock`s around
/// disk/git/DB sections while releasing the OS lock across long LLM network calls
/// (protected by the active opaque-token DB lease + per-unit/per-turn heartbeats).
pub fn consolidate_auto(
    ctx: &Ctx,
    cwd: &Path,
    current_conversation: Option<&str>,
    days: i64,
    limit: usize,
) -> Result<Value> {
    let prep_opts = PrepareOpts {
        cwd: cwd.to_path_buf(),
        days,
        limit,
        current_conversation: current_conversation.map(str::to_string),
        include_subagents: false,
        all_repos: true,
        ..PrepareOpts::default()
    };
    run_headless_consolidation(ctx, &prep_opts)
}

/// Shared headless gateway runner for both `consolidate auto` and `import run`.
fn run_headless_consolidation(ctx: &Ctx, prep_opts: &PrepareOpts) -> Result<Value> {
    if ctx.phase1.backend != BACKEND_GATEWAY {
        return Ok(json!({
            "status": "skipped",
            "reason": "phase1.backend is not `gateway`",
        }));
    }
    let gateway_url = ctx.phase1.gateway_url.trim();
    let p1_model = ctx.phase1.gateway_model.trim();
    if gateway_url.is_empty() || p1_model.is_empty() {
        return Ok(json!({
            "status": "skipped",
            "reason": "gateway_url or gateway_model is not configured",
        }));
    }
    let api_key_env = (!ctx.phase1.gateway_api_key_env.trim().is_empty())
        .then_some(ctx.phase1.gateway_api_key_env.trim());

    // Fast health check before acquiring the workspace lock.
    let probe = probe_gateway(gateway_url, api_key_env);
    if !probe.ok {
        return Ok(json!({
            "status": "skipped",
            "reason": format!(
                "gateway unreachable: {}",
                probe.error.unwrap_or_else(|| "probe failed".to_string())
            ),
        }));
    }
    if !probe.models.is_empty() && !probe.models.iter().any(|m| m.id == p1_model) {
        return Ok(json!({
            "status": "skipped",
            "reason": format!("configured phase1.gateway_model `{p1_model}` not found on gateway"),
        }));
    }
    let effective_p2_model = if !ctx.phase2.gateway_model.trim().is_empty() {
        ctx.phase2.gateway_model.trim()
    } else {
        p1_model
    };
    if !probe.models.is_empty() && !probe.models.iter().any(|m| m.id == effective_p2_model) {
        return Ok(json!({
            "status": "skipped",
            "reason": format!(
                "configured phase2 gateway model `{effective_p2_model}` not found on gateway"
            ),
        }));
    }

    // Short lock #1: check active lease & prepare staging (released before Phase 1 HTTP calls).
    let (run_id, owner_token, results_path) = {
        let _prep_lock =
            MemoryWorkspaceLock::acquire_with_timeout(&ctx.memory_root, WORKSPACE_LOCK_TIMEOUT)
                .context("acquire memory workspace lock")?;

        if let Ok(Some(db)) = StateDb::open_readonly(&ctx.state_db_path())
            && db
                .has_active_workspace_lease(
                    ctx.current_time(),
                    chrono::Duration::minutes(IN_FLIGHT_RUN_WINDOW_MINUTES),
                )
                .unwrap_or(false)
        {
            return Ok(json!({
                "status": "skipped",
                "reason": "another consolidation run is already active",
            }));
        }

        let prep = prepare_locked(ctx, prep_opts)?;
        if prep["nothing_to_do"].as_bool() == Some(true) {
            return Ok(json!({
                "status": "noop",
                "reason": "nothing_to_do",
                "run_id": prep["run_id"],
            }));
        }

        let run_id = prep["run_id"]
            .as_str()
            .ok_or_else(|| anyhow!("prepare returned no run_id"))?
            .to_string();
        let results_path = PathBuf::from(
            prep["phase1_results_path"]
                .as_str()
                .ok_or_else(|| anyhow!("prepare returned no phase1_results_path"))?,
        );
        let manifest = load_manifest(ctx, &run_id)?;
        let owner_token = effective_owner_token(&manifest).to_string();
        (run_id, owner_token, results_path)
    };

    let heartbeat_step = |step: &str| -> Result<()> {
        let db = StateDb::open_resilient(&ctx.state_db_path())?;
        assert_lease_owner(&db, &run_id, &owner_token, ctx.current_time())
            .with_context(|| format!("lease lost before {step}"))
    };
    let pipeline = (|| -> Result<Value> {
        // Phase 1 runs WITHOUT holding `MemoryWorkspaceLock` (DB lease + per-unit heartbeat active).
        let p1 = run_phase1_inner(ctx, &run_id, None, false)?;
        if p1["executed"].as_bool() != Some(true) {
            bail!(
                "run-phase1 did not execute: {}",
                p1["reason"].as_str().unwrap_or("gateway failed")
            );
        }

        // Short lock #2: apply Phase 1 results to DB + rollout files.
        let app = {
            let _apply_lock =
                MemoryWorkspaceLock::acquire_with_timeout(&ctx.memory_root, WORKSPACE_LOCK_TIMEOUT)
                    .context("acquire memory workspace lock")?;
            heartbeat_step("apply-phase1")?;
            apply_phase1_locked(ctx, &run_id, &results_path)?
        };
        if app["status"].as_str() == Some("failed") {
            return Ok(json!({
                "status": "failed",
                "run_id": run_id,
                "phase1": p1,
                "applied": app,
            }));
        }
        if app["finalized"].as_bool() == Some(true) {
            return Ok(json!({
                "status": "noop",
                "run_id": run_id,
                "phase1": p1,
                "applied": app,
            }));
        }

        // Phase 2 manages short locks internally around prep/writes/commit, releasing during HTTP.
        heartbeat_step("run-phase2")?;
        let p2 = run_phase2_inner(ctx, &run_id, false)?;
        if p2["executed"].as_bool() != Some(true) || p2["valid"].as_bool() != Some(true) {
            bail!(
                "run-phase2 did not complete cleanly: {}",
                p2["reason"].as_str().unwrap_or("invalid output")
            );
        }

        // Short lock #3: finalize (validate, Engram sync, git reset, close run).
        let fin = {
            let _fin_lock =
                MemoryWorkspaceLock::acquire_with_timeout(&ctx.memory_root, WORKSPACE_LOCK_TIMEOUT)
                    .context("acquire memory workspace lock")?;
            heartbeat_step("finalize")?;
            finalize_locked(ctx, &run_id, false)?
        };
        Ok(json!({
            "status": "finished",
            "run_id": run_id,
            "phase1": p1,
            "applied": app,
            "phase2": p2,
            "finalize": fin,
        }))
    })();

    match pipeline {
        Ok(val) => Ok(val),
        Err(err) => {
            let reason = format!("headless consolidation failed: {err:#}");
            if let Ok(_fail_lock) =
                MemoryWorkspaceLock::acquire_with_timeout(&ctx.memory_root, WORKSPACE_LOCK_TIMEOUT)
                && let Err(ferr) = fail_locked(ctx, &run_id, &reason)
            {
                eprintln!("agy-cortext: fail_locked({run_id}) error: {ferr:#}");
            }
            Err(err)
        }
    }
}

/// Explicit on-demand external session import (`agy-cortext import run`).
///
/// - `dry_run`: previews matching candidates without acquiring locks, mutating DB, or calling LLMs.
/// - `gateway` mode (and `!prepare_only`): runs the full headless Phase 1 -> Phase 2 -> Finalize pipeline.
/// - `native` mode (or `prepare_only`): stages inputs and returns `run_id` + `phase1_batches` for `/cortext-consolidate`.
pub fn import_run(ctx: &Ctx, opts: &ImportRunOpts) -> Result<Value> {
    let sources = if opts.sources.is_empty() {
        ExternalSourceKind::ALL.to_vec()
    } else {
        opts.sources.clone()
    };
    let selection = SourceSelection::ExternalOnly(sources.clone());
    let repo_id = resolve_repo(&opts.cwd).repo_id;

    if opts.dry_run {
        let rows = load_session_rows(ctx);
        let index = crate::transcript::ConversationIndex::default();
        let mut elig = EligibilityOpts::for_ctx(ctx, opts.days);
        elig.include_subagents = opts.include_subagents;
        if let Some(mins) = opts.min_idle_override {
            elig.min_idle_secs = (mins as f64) * 60.0;
        } else if opts.session_ids.is_some() {
            elig.min_idle_secs = 0.0;
        }
        let wanted: Option<HashSet<String>> = opts
            .session_ids
            .as_ref()
            .map(|ids| ids.iter().cloned().collect());
        let target_repo = if let Some(explicit_repo) = opts.target_repo.as_deref() {
            Some(explicit_repo)
        } else {
            (!opts.all_repos).then_some(repo_id.as_str())
        };
        let candidates = eligible_sessions_with_selection(
            ctx,
            &rows,
            &index,
            target_repo,
            &elig,
            opts.limit,
            true,
            &selection,
            wanted.as_ref(),
            opts.include_archived,
            false,
        );
        return Ok(json!({
            "dry_run": true,
            "sources": sources.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
            "days": opts.days,
            "limit": opts.limit,
            "all_repos": opts.all_repos,
            "count": candidates.len(),
            "candidates": candidates.iter().map(|c| json!({
                "conversation_id": c.file.conversation_id,
                "source_kind": c.source_kind.as_str(),
                "source_path": c.file.transcript_path,
                "title": c.title,
                "repo_id": c.repo_id,
                "workspace": c.workspace,
                "git_branch": c.git_branch,
                "mtime": c.file.mtime,
                "size": c.file.size,
            })).collect::<Vec<_>>(),
        }));
    }

    let prep_opts = PrepareOpts {
        cwd: opts.cwd.clone(),
        days: opts.days,
        limit: opts.limit,
        current_conversation: None,
        include_subagents: opts.include_subagents,
        all_repos: opts.all_repos,
        sources: selection,
        session_ids: opts.session_ids.clone(),
        target_repo_override: opts.target_repo.clone(),
        min_idle_override: opts.min_idle_override,
        include_archived: opts.include_archived,
    };

    if opts.prepare_only || ctx.phase1.backend != BACKEND_GATEWAY {
        let mut prep = prepare(ctx, &prep_opts)?;
        if let Some(obj) = prep.as_object_mut() {
            obj.insert("mode".to_string(), json!("native_staged"));
            if obj.get("nothing_to_do").and_then(Value::as_bool) != Some(true) {
                obj.insert(
                    "hint".to_string(),
                    json!("Staged external sessions for native extraction. Run /cortext-consolidate or switch phase1.backend to `gateway` for headless execution."),
                );
            }
        }
        return Ok(prep);
    }

    run_headless_consolidation(ctx, &prep_opts)
}
