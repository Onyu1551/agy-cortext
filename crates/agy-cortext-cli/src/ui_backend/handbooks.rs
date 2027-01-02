//! Codex V2 handbook browsing, rollout detail/deletion, scope discovery, and summary budgets.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Utc};
use codex_memory_core::extensions::list_ad_hoc_notes;
use codex_memory_core::prompts::{
    DEFAULT_GLOBAL_MAX_CHARS, DEFAULT_GLOBAL_MAX_TOKENS, DEFAULT_PROJECT_MAX_CHARS,
    DEFAULT_PROJECT_MAX_TOKENS,
};
use codex_memory_core::redact::estimate_tokens;
use codex_memory_core::storage::CODEX_V2_SUMMARY_MAX_BYTES;
use codex_memory_core::workspace::has_actionable_git_status_readonly;
use codex_memory_core::workspace_lock::MemoryWorkspaceLock;
use rusqlite::Connection;
use serde_json::Value;

use crate::config::Ctx;
use crate::engram::{CONSOLIDATED_TOPIC_PREFIX, engram_delete, topic_key};
use crate::hooks::is_valid_v2_summary_structure;
use crate::repo_id::{RepoInfo, resolve_repo};
use crate::state_db::{StateDb, now_rfc3339};
use crate::transcript::ConversationIndex;

use super::overview::get_ops_status;
use super::{
    AdHocNoteItem, BaselineInfo, ConsolidationRunItem, ENGRAM_WRITE_TIMEOUT_MS,
    HandbookSummaryDoc, HandbooksResponse, MAX_RUNS, MutateHandbookParams, MutateHandbookResponse,
    ProjectScopeMapping, RolloutDetailResponse, RolloutListItem, ScopeListItem, StateSnapshot,
    SummaryBudgetItem, UsageIndex, WORKSPACE_LOCK_TIMEOUT, ensure_no_active_workspace_lease,
    load_active_consolidated_topics, load_usage_readonly, open_engram_readonly,
    read_file_head_utf8, require_engram_bin, table_columns,
};

pub(super) fn discover_project_scopes(memory_root: &Path) -> Vec<String> {
    let projects_dir = memory_root.join("projects");
    let Ok(entries) = fs::read_dir(projects_dir) else {
        return Vec::new();
    };
    let mut scopes = Vec::new();
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() && !ft.is_symlink() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.starts_with('.') {
                scopes.push(name);
            }
        }
    }
    scopes.sort();
    scopes
}

fn scope_dir_for(memory_root: &Path, scope: &str) -> Result<PathBuf> {
    if scope == "global" {
        return Ok(memory_root.join("global"));
    }
    validate_scope_segment(scope)?;
    Ok(memory_root.join("projects").join(scope))
}

fn scope_rel_prefix(scope: &str) -> String {
    if scope == "global" {
        "global".to_string()
    } else {
        format!("projects/{scope}")
    }
}

fn validate_scope_segment(scope: &str) -> Result<()> {
    if scope.is_empty()
        || scope == "."
        || scope == ".."
        || scope.contains('/')
        || scope.contains('\\')
        || scope.contains('\0')
        || scope.starts_with('.')
    {
        bail!("invalid scope name: {scope:?}");
    }
    Ok(())
}

pub(super) fn read_summary_budget(
    memory_root: &Path,
    scope: &str,
    usage: &UsageIndex,
) -> SummaryBudgetItem {
    let (label, max_chars, max_tokens, rel_path, file_path) = if scope == "global" {
        (
            "Global 全局".to_string(),
            DEFAULT_GLOBAL_MAX_CHARS,
            DEFAULT_GLOBAL_MAX_TOKENS,
            "global/memory_summary.md".to_string(),
            memory_root.join("global/memory_summary.md"),
        )
    } else {
        (
            scope.to_string(),
            DEFAULT_PROJECT_MAX_CHARS,
            DEFAULT_PROJECT_MAX_TOKENS,
            format!("projects/{scope}/memory_summary.md"),
            memory_root.join("projects").join(scope).join("memory_summary.md"),
        )
    };
    let (injection_count, last_injected) = usage.file_usage(&rel_path);
    match fs::read_to_string(&file_path) {
        Ok(text) => {
            let bytes = text.len();
            let chars = text.chars().count();
            let est_tokens = estimate_tokens(&text);
            let over_budget =
                bytes >= CODEX_V2_SUMMARY_MAX_BYTES || chars > max_chars || est_tokens > max_tokens;
            let valid_v1 = is_valid_v2_summary_structure(&text);
            SummaryBudgetItem {
                scope: scope.to_string(),
                label,
                exists: true,
                chars,
                max_chars,
                bytes,
                est_tokens,
                max_tokens,
                over_budget,
                valid_v1,
                injection_count,
                last_injected,
            }
        }
        Err(_) => SummaryBudgetItem {
            scope: scope.to_string(),
            label,
            exists: false,
            chars: 0,
            max_chars,
            bytes: 0,
            est_tokens: 0,
            max_tokens,
            over_budget: false,
            valid_v1: false,
            injection_count,
            last_injected,
        },
    }
}

fn extract_rollout_cwd(scope_dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(scope_dir.join("rollout_summaries")).ok()?;
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| {
            e.file_type().is_ok_and(|ft| ft.is_file() && !ft.is_symlink())
                && e.path().extension().is_some_and(|x| x == "md")
        })
        .map(|e| e.path())
        .collect();
    files.sort();
    for path in files.into_iter().rev().take(5) {
        let Ok(content) = fs::read_to_string(&path) else { continue };
        for line in content.lines().take(10) {
            if let Some(rest) = line.strip_prefix("cwd:") {
                let cwd = rest.trim();
                if !cwd.is_empty() && cwd != "unknown" {
                    return Some(PathBuf::from(cwd));
                }
            }
            if line.trim().is_empty() {
                break;
            }
        }
    }
    None
}

fn load_engram_session_directories(conn: &Connection) -> Vec<PathBuf> {
    let Ok(cols) = table_columns(conn, "sessions") else {
        return Vec::new();
    };
    if !cols.contains("directory") {
        return Vec::new();
    }
    let Ok(mut stmt) = conn.prepare(
        "SELECT DISTINCT directory FROM sessions WHERE directory IS NOT NULL AND trim(directory) != ''",
    ) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) else {
        return Vec::new();
    };
    rows.flatten()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect()
}

fn fallback_engram_project_for_repo_id(repo_id: &str) -> String {
    if let Some((slug, _)) = repo_id.rsplit_once("__")
        && !slug.is_empty()
    {
        return slug.to_ascii_lowercase();
    }
    repo_id.to_ascii_lowercase()
}

fn record_project_scope_cwd(
    ws: PathBuf,
    all_repo_ids: &BTreeSet<String>,
    repo_cache: &mut HashMap<PathBuf, RepoInfo>,
    resolved_engram: &mut HashMap<String, String>,
) {
    let info = repo_cache
        .entry(ws.clone())
        .or_insert_with(|| resolve_repo(&ws));
    if all_repo_ids.contains(&info.repo_id) {
        resolved_engram
            .entry(info.repo_id.clone())
            .or_insert_with(|| info.engram_project.clone());
    }
}

pub(super) fn build_project_scopes(
    ctx: &Ctx,
    state: &StateSnapshot,
    disk_project_scopes: &[String],
    index: &ConversationIndex,
    engram_conn: Option<&Connection>,
) -> Vec<ProjectScopeMapping> {
    let mut all_repo_ids: BTreeSet<String> = BTreeSet::new();
    for rid in disk_project_scopes {
        if !rid.is_empty() && rid != "global" {
            all_repo_ids.insert(rid.clone());
        }
    }
    for rid in &state.known_repo_ids {
        let trimmed = rid.trim();
        if !trimmed.is_empty() && trimmed != "global" {
            all_repo_ids.insert(trimmed.to_string());
        }
    }
    if all_repo_ids.is_empty() {
        return Vec::new();
    }

    let mut repo_cache: HashMap<PathBuf, RepoInfo> = HashMap::new();
    let mut resolved_engram: HashMap<String, String> = HashMap::new();

    // 1. Session cwds from Antigravity's conversation_summaries.db.
    for conv_id in state.sessions.keys() {
        if resolved_engram.len() >= all_repo_ids.len() {
            break;
        }
        if let Some(ws) = index.workspace_for(conv_id) {
            record_project_scope_cwd(ws, &all_repo_ids, &mut repo_cache, &mut resolved_engram);
        }
    }

    // 2. Rollout summary `cwd:` headers for scopes still unresolved.
    for rid in &all_repo_ids {
        if resolved_engram.contains_key(rid) {
            continue;
        }
        let dir = ctx.memory_root.join("projects").join(rid);
        if let Some(ws) = extract_rollout_cwd(&dir) {
            record_project_scope_cwd(ws, &all_repo_ids, &mut repo_cache, &mut resolved_engram);
        }
    }

    // 3. Engram sessions table directories (only for scopes still unresolved).
    if resolved_engram.len() < all_repo_ids.len()
        && let Some(conn) = engram_conn
    {
        for dir in load_engram_session_directories(conn) {
            if resolved_engram.len() >= all_repo_ids.len() {
                break;
            }
            record_project_scope_cwd(dir, &all_repo_ids, &mut repo_cache, &mut resolved_engram);
        }
    }

    all_repo_ids
        .into_iter()
        .map(|repo_id| {
            let engram_project = resolved_engram
                .remove(&repo_id)
                .unwrap_or_else(|| fallback_engram_project_for_repo_id(&repo_id));
            let label = if engram_project.is_empty() {
                repo_id.clone()
            } else {
                engram_project.clone()
            };
            ProjectScopeMapping { engram_project, repo_id, label }
        })
        .collect()
}

fn count_rollout_md(scope_dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(scope_dir.join("rollout_summaries")) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|e| {
            e.file_type().is_ok_and(|ft| ft.is_file() && !ft.is_symlink())
                && e.path().extension().is_some_and(|x| x == "md")
        })
        .count()
}

fn extract_rollout_created_at(content: &str, filename: &str, path: &Path) -> String {
    for line in content.lines().take(12) {
        if let Some(rest) = line.strip_prefix("updated_at:") {
            let v = rest.trim();
            if !v.is_empty() {
                return v.to_string();
            }
        }
    }
    // Filenames follow `YYYY-MM-DD_<slug>-<hash4>.md`.
    if filename.len() >= 10 {
        let prefix = &filename[..10];
        let b = prefix.as_bytes();
        if b[4] == b'-'
            && b[7] == b'-'
            && b[..4].iter().all(u8::is_ascii_digit)
            && b[5..7].iter().all(u8::is_ascii_digit)
            && b[8..10].iter().all(u8::is_ascii_digit)
        {
            return format!("{prefix}T00:00:00Z");
        }
    }
    fs::metadata(path)
        .and_then(|m| m.modified())
        .map(|t| now_rfc3339(DateTime::<Utc>::from(t)))
        .unwrap_or_default()
}

/// Resolve a `consolidated/<scope>/<sanitized_stem>` topic key back to a rollout file if present,
/// matching ASCII-case-insensitively because Engram v3 lowercases `topic_key` on save while
/// on-disk rollout filenames preserve Base62 mixed-case `-<hash4>`.
pub(super) fn find_paired_rollout(memory_root: &Path, topic_key_str: Option<&str>) -> Option<String> {
    let tk = topic_key_str?.trim();
    if !tk
        .get(..CONSOLIDATED_TOPIC_PREFIX.len())
        .is_some_and(|p| p.eq_ignore_ascii_case(CONSOLIDATED_TOPIC_PREFIX))
    {
        return None;
    }
    let rest = tk.get(CONSOLIDATED_TOPIC_PREFIX.len()..)?;
    let (raw_scope, target_stem) = rest.split_once('/')?;
    if raw_scope.is_empty()
        || target_stem.is_empty()
        || target_stem.contains('/')
        || target_stem.eq_ignore_ascii_case("memory-summary")
    {
        return None;
    }
    let effective_scope = if raw_scope.eq_ignore_ascii_case("global") {
        "global".to_string()
    } else if scope_dir_for(memory_root, raw_scope)
        .ok()
        .is_some_and(|d| d.join("rollout_summaries").is_dir())
    {
        raw_scope.to_string()
    } else {
        discover_project_scopes(memory_root)
            .into_iter()
            .find(|s| s.eq_ignore_ascii_case(raw_scope))?
    };
    let scope_dir = scope_dir_for(memory_root, &effective_scope).ok()?;
    let rollouts_dir = scope_dir.join("rollout_summaries");
    let entries = fs::read_dir(&rollouts_dir).ok()?;
    let prefix = scope_rel_prefix(&effective_scope);
    let mut files: Vec<(String, String)> = Vec::new();
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if !ft.is_file() || ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        if path.extension().is_none_or(|x| x != "md") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let filename = entry.file_name().to_string_lossy().to_string();
        files.push((stem.to_string(), filename));
    }
    files.sort_by(|a, b| a.1.cmp(&b.1));
    for (stem, filename) in files {
        if topic_key(&effective_scope, &stem).eq_ignore_ascii_case(tk) {
            return Some(format!("{prefix}/rollout_summaries/{filename}"));
        }
    }
    None
}

/// Strictly validate and resolve a relative Markdown path inside `memory_root`.
/// Rejects absolute paths, `..`, NUL bytes, non-`.md` files, and any symlink or
/// canonicalized path escaping `memory_root`.
fn resolve_safe_markdown_path(memory_root: &Path, rel_path: &str) -> Result<(String, PathBuf)> {
    let trimmed = rel_path.trim();
    if trimmed.is_empty() || trimmed.contains('\0') || trimmed.contains('\\') {
        bail!("invalid path: {rel_path:?}");
    }
    let p = Path::new(trimmed);
    if p.is_absolute() {
        bail!("absolute paths are not allowed: {rel_path:?}");
    }
    let mut parts = Vec::new();
    for comp in p.components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                if s.is_empty() || s.starts_with('.') {
                    bail!("hidden or empty path segment not allowed: {rel_path:?}");
                }
                parts.push(s.into_owned());
            }
            _ => bail!("path traversal or non-normal segment rejected: {rel_path:?}"),
        }
    }
    if parts.is_empty() || !trimmed.ends_with(".md") {
        bail!("only .md files inside memory root are allowed: {rel_path:?}");
    }
    if !matches!(parts[0].as_str(), "global" | "projects") {
        bail!("path must be under global/ or projects/: {rel_path:?}");
    }
    let normalized = parts.join("/");
    let canon_root = fs::canonicalize(memory_root)
        .with_context(|| format!("memory root does not exist: {}", memory_root.display()))?;

    // Check every intermediate component + leaf for symlinks BEFORE canonicalizing.
    let mut cur = memory_root.to_path_buf();
    for seg in &parts {
        cur.push(seg);
        let meta = fs::symlink_metadata(&cur)
            .with_context(|| format!("path does not exist: {normalized}"))?;
        if meta.file_type().is_symlink() {
            bail!("symlinks are not permitted inside memory root: {normalized}");
        }
    }
    let canon_target = fs::canonicalize(&cur)
        .with_context(|| format!("cannot resolve path: {normalized}"))?;
    if !canon_target.starts_with(&canon_root) {
        bail!("path escapes memory root: {normalized}");
    }
    if !canon_target.is_file() {
        bail!("path is not a regular file: {normalized}");
    }
    Ok((normalized, canon_target))
}

/// Verify a normalized relative path is specifically a file directly inside `rollout_summaries/`
/// and return `(scope, filename, stem)`.
fn parse_rollout_rel_path(normalized_rel: &str) -> Result<(String, String, String)> {
    let parts: Vec<&str> = normalized_rel.split('/').collect();
    let (scope, filename) = match parts.as_slice() {
        ["global", "rollout_summaries", file] => ("global".to_string(), (*file).to_string()),
        ["projects", repo_id, "rollout_summaries", file] => ((*repo_id).to_string(), (*file).to_string()),
        _ => bail!(
            "delete_rollout only permits files directly inside rollout_summaries/ (got {normalized_rel:?})"
        ),
    };
    let Some(stem) = filename.strip_suffix(".md").map(str::to_string) else {
        bail!("rollout file must end with .md: {normalized_rel:?}");
    };
    if stem.is_empty() {
        bail!("invalid rollout filename: {normalized_rel:?}");
    }
    Ok((scope, filename, stem))
}

fn read_baseline_info(memory_root: &Path) -> Option<BaselineInfo> {
    if !memory_root.join(".git").exists() {
        return None;
    }
    let mut cmd = Command::new("git");
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_COMMON_DIR",
        "GIT_CONFIG_PARAMETERS",
    ] {
        cmd.env_remove(var);
    }
    cmd.arg("-C")
        .arg(memory_root)
        .args(["log", "-1", "--format=%H%x1f%h%x1f%cI%x1f%s"])
        .env("GIT_TERMINAL_PROMPT", "0");
    let text = crate::status::run_cmd_stdout_with_timeout(&mut cmd, Duration::from_secs(5))?;
    let line = text.lines().next()?.trim();
    let mut parts = line.splitn(4, '\u{1f}');
    let sha = parts.next()?.trim().to_string();
    let short_sha = parts.next()?.trim().to_string();
    let date = parts.next()?.trim().to_string();
    let message = parts.next()?.trim().to_string();
    if sha.is_empty() {
        return None;
    }
    let dirty_files_count = has_actionable_git_status_readonly(memory_root)
        .map(|entries| entries.len())
        .unwrap_or(0);
    Some(BaselineInfo {
        sha,
        short_sha,
        date,
        message,
        dirty_files_count,
    })
}

fn load_recent_runs(ctx: &Ctx, limit: usize) -> Vec<ConsolidationRunItem> {
    let Ok(Some(db)) = StateDb::open_readonly(&ctx.state_db_path()) else {
        return Vec::new();
    };
    db.recent_runs(limit)
        .unwrap_or_default()
        .into_iter()
        .map(|r| ConsolidationRunItem {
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
        })
        .collect()
}

pub fn get_handbooks(ctx: &Ctx, scope: Option<&str>) -> Result<HandbooksResponse> {
    let selected_scope = match scope.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => {
            if s != "global" {
                validate_scope_segment(s)?;
            }
            s.to_string()
        }
        None => "global".to_string(),
    };

    let usage = load_usage_readonly(ctx);

    let mut scope_names = vec!["global".to_string()];
    scope_names.extend(discover_project_scopes(&ctx.memory_root));

    let mut scopes = Vec::with_capacity(scope_names.len());
    for sc in &scope_names {
        let dir = scope_dir_for(&ctx.memory_root, sc)?;
        scopes.push(ScopeListItem {
            scope: sc.clone(),
            label: if sc == "global" { "Global 全局".to_string() } else { sc.clone() },
            has_summary: dir.join("memory_summary.md").is_file(),
            rollout_count: count_rollout_md(&dir),
        });
    }

    let sel_dir = scope_dir_for(&ctx.memory_root, &selected_scope)?;
    let prefix = scope_rel_prefix(&selected_scope);
    let (max_chars, max_tokens) = if selected_scope == "global" {
        (DEFAULT_GLOBAL_MAX_CHARS, DEFAULT_GLOBAL_MAX_TOKENS)
    } else {
        (DEFAULT_PROJECT_MAX_CHARS, DEFAULT_PROJECT_MAX_TOKENS)
    };

    let summary_rel = format!("{prefix}/memory_summary.md");
    let (sum_usage, sum_last) = usage.file_usage(&summary_rel);
    let memory_summary = match fs::read_to_string(sel_dir.join("memory_summary.md")) {
        Ok(content) => {
            let bytes = content.len();
            let chars = content.chars().count();
            let est_tokens = estimate_tokens(&content);
            let over_budget =
                bytes >= CODEX_V2_SUMMARY_MAX_BYTES || chars > max_chars || est_tokens > max_tokens;
            let valid_v1 = is_valid_v2_summary_structure(&content);
            HandbookSummaryDoc {
                rel_path: summary_rel,
                exists: true,
                content,
                chars,
                max_chars,
                bytes,
                est_tokens,
                max_tokens,
                over_budget,
                valid_v1,
                usage_count: sum_usage,
                last_usage: sum_last,
            }
        }
        Err(_) => HandbookSummaryDoc {
            rel_path: summary_rel,
            exists: false,
            content: String::new(),
            chars: 0,
            max_chars,
            bytes: 0,
            est_tokens: 0,
            max_tokens,
            over_budget: false,
            valid_v1: false,
            usage_count: sum_usage,
            last_usage: sum_last,
        },
    };

    let active_topics = load_active_consolidated_topics(ctx, &selected_scope);
    let mut rollouts = Vec::new();
    if let Ok(entries) = fs::read_dir(sel_dir.join("rollout_summaries")) {
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            if !ft.is_file() || ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            if path.extension().is_none_or(|x| x != "md") {
                continue;
            }
            let filename = entry.file_name().to_string_lossy().to_string();
            let rel_path = format!("{prefix}/rollout_summaries/{filename}");
            let head = read_file_head_utf8(&path, 1024);
            let size_bytes = fs::metadata(&path).map(|m| m.len()).unwrap_or(head.len() as u64);
            let created_at = extract_rollout_created_at(&head, &filename, &path);
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            let candidate_topic = topic_key(&selected_scope, stem);
            let (u_count, u_last) = usage.rollout_usage(&rel_path, &candidate_topic);
            let paired_engram_topic = active_topics
                .get(&candidate_topic.to_ascii_lowercase())
                .cloned();
            rollouts.push(RolloutListItem {
                rel_path,
                filename,
                created_at,
                size_bytes,
                usage_count: u_count,
                last_usage: u_last,
                paired_engram_topic,
            });
        }
    }
    rollouts.sort_by(|a, b| b.filename.cmp(&a.filename));

    let ad_hoc_notes: Vec<AdHocNoteItem> = list_ad_hoc_notes(&ctx.memory_root)
        .unwrap_or_default()
        .into_iter()
        .map(|n| AdHocNoteItem {
            filename: n.filename,
            created_at: n.created_at,
            size_bytes: n.size_bytes,
            content: n.content,
        })
        .collect();
    let ops = get_ops_status(ctx)?;
    let baseline = read_baseline_info(&ctx.memory_root);
    let runs = load_recent_runs(ctx, MAX_RUNS);

    Ok(HandbooksResponse {
        selected_scope,
        scopes,
        memory_summary,
        rollouts,
        ad_hoc_notes,
        ops,
        baseline,
        runs,
    })
}

pub fn get_rollout_detail(ctx: &Ctx, rel_path: &str) -> Result<RolloutDetailResponse> {
    let (normalized, abs_path) = resolve_safe_markdown_path(&ctx.memory_root, rel_path)?;
    let content = fs::read_to_string(&abs_path)
        .with_context(|| format!("read {normalized}"))?;
    let size_bytes = fs::metadata(&abs_path).map(|m| m.len()).unwrap_or(content.len() as u64);
    let filename = abs_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| normalized.clone());
    let created_at = extract_rollout_created_at(&content, &filename, &abs_path);
    let usage = load_usage_readonly(ctx);
    let parsed_rollout = parse_rollout_rel_path(&normalized).ok();
    let (usage_count, last_usage) = if let Some((scope, _, stem)) = parsed_rollout.as_ref() {
        let tk = topic_key(scope, stem);
        usage.rollout_usage(&normalized, &tk)
    } else {
        usage.file_usage(&normalized)
    };

    let paired_engram_topic = parsed_rollout.and_then(|(scope, _, stem)| {
        let tk = topic_key(&scope, &stem);
        let active = load_active_consolidated_topics(ctx, &scope);
        active.get(&tk.to_ascii_lowercase()).cloned()
    });

    Ok(RolloutDetailResponse {
        rel_path: normalized,
        filename,
        content,
        created_at,
        size_bytes,
        usage_count,
        last_usage,
        paired_engram_topic,
    })
}

pub fn mutate_handbook(ctx: &Ctx, req: &MutateHandbookParams) -> Result<MutateHandbookResponse> {
    match req.action.trim() {
        "delete_rollout" => {
            let _lock = MemoryWorkspaceLock::acquire_with_timeout(&ctx.memory_root, WORKSPACE_LOCK_TIMEOUT)
                .context("acquire memory workspace lock")?;
            ensure_no_active_workspace_lease(ctx)?;
            let rel_path = req
                .rel_path
                .as_deref()
                .ok_or_else(|| anyhow!("delete_rollout requires `rel_path`"))?;
            let (normalized, abs_path) = resolve_safe_markdown_path(&ctx.memory_root, rel_path)?;
            let (scope, filename, stem) = parse_rollout_rel_path(&normalized)?;

            // Resolve paired Engram IDs and verify `engram` CLI availability BEFORE removing the rollout file.
            let mut engram_ids = Vec::new();
            let mut engram_bin = None;
            if req.also_soft_delete_engram && ctx.engram_db_path().is_file() {
                let tk = topic_key(&scope, &stem);
                if let Some((conn, cols)) = open_engram_readonly(&ctx.engram_db_path())?
                    && cols.contains("topic_key")
                {
                    let deleted_filter = if cols.contains("deleted_at") {
                        " AND deleted_at IS NULL"
                    } else {
                        ""
                    };
                    let sql = format!("SELECT id FROM observations WHERE LOWER(topic_key) = LOWER(?1){deleted_filter} ORDER BY id ASC");
                    let mut stmt = conn.prepare(&sql)?;
                    for row in stmt.query_map([&tk], |r| r.get::<_, i64>(0))? {
                        engram_ids.push(row?);
                    }
                }
                if !engram_ids.is_empty() {
                    engram_bin = Some(require_engram_bin(ctx)?);
                }
            }

            // Enforce Engram-first deletion (D2): delete paired Engram rows BEFORE removing the
            // local rollout file or `stage1_outputs` so a failed Engram call leaves local state intact.
            let mut engram_soft_deleted = 0usize;
            if let Some(bin) = engram_bin {
                for id in engram_ids {
                    engram_delete(&bin, &ctx.engram_data_dir, id, false)
                        .with_context(|| format!("engram delete #{id} (hard=false)"))?;
                    engram_soft_deleted += 1;
                }
            }

            // Do NOT commit or reset git baseline here so the deletion stays visible in the
            // next Phase 2 `phase2_workspace_diff.md` and automatically cleans up stale references.
            fs::remove_file(&abs_path).with_context(|| format!("delete {normalized}"))?;

            let mut stage1_deleted = 0usize;
            if ctx.state_db_path().is_file()
                && let Ok(db) = StateDb::open_with_timeout(&ctx.state_db_path(), Duration::from_millis(ENGRAM_WRITE_TIMEOUT_MS))
            {
                stage1_deleted = db.delete_stage1_by_stem(&scope, &stem).unwrap_or(0);
            }

            Ok(MutateHandbookResponse {
                ok: true,
                action: "delete_rollout".to_string(),
                commit_sha: None,
                engram_soft_deleted,
                stage1_deleted,
                message: format!("已删除 {filename}，下次整理时将自动清理手册中的关联引用"),
            })
        }
        "add_note" => {
            let slug = req
                .slug
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("note");
            let content = req
                .content
                .as_deref()
                .ok_or_else(|| anyhow!("add_note requires `content`"))?;
            let res = crate::control::note_add(ctx, slug, content)?;
            let filename = res
                .get("filename")
                .and_then(Value::as_str)
                .unwrap_or(slug);
            Ok(MutateHandbookResponse {
                ok: true,
                action: "add_note".to_string(),
                commit_sha: None,
                engram_soft_deleted: 0,
                stage1_deleted: 0,
                message: format!("已添加 Ad-hoc 笔记：{filename}"),
            })
        }
        "delete_note" => {
            let filename = req
                .filename
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("delete_note requires `filename`"))?;
            let res = crate::control::note_rm(ctx, filename)?;
            let removed = res.get("removed").and_then(Value::as_bool).unwrap_or(false);
            Ok(MutateHandbookResponse {
                ok: removed,
                action: "delete_note".to_string(),
                commit_sha: None,
                engram_soft_deleted: 0,
                stage1_deleted: 0,
                message: if removed {
                    format!("已删除 Ad-hoc 笔记：{filename}")
                } else {
                    format!("未找到 Ad-hoc 笔记：{filename}")
                },
            })
        }
        "reset_scope" => {
            let scope = req
                .scope
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("reset_scope requires `scope`"))?;
            if scope.eq_ignore_ascii_case("all") {
                bail!(
                    "refusing wildcard reset_scope \"all\" via UI; specify a single scope (`global` or one project repo_id)"
                );
            }
            let keep_extensions = req.keep_extensions.unwrap_or(true);
            let res = crate::control::reset_scope_with_opts(ctx, scope, keep_extensions)?;
            let commit_sha = res.get("commit_sha").and_then(Value::as_str).map(str::to_string);
            let engram_errors = res
                .get("engram_errors")
                .and_then(Value::as_array)
                .map(|a| a.len())
                .unwrap_or(0);
            let message = if engram_errors > 0 {
                format!("已重置作用域 {scope}（有 {engram_errors} 条 Engram 清理告警）")
            } else {
                format!("已重置作用域 {scope}")
            };
            Ok(MutateHandbookResponse {
                ok: engram_errors == 0,
                action: "reset_scope".to_string(),
                commit_sha,
                engram_soft_deleted: res
                    .get("deleted_engram_ids")
                    .and_then(Value::as_array)
                    .map(|a| a.len())
                    .unwrap_or(0),
                stage1_deleted: res
                    .get("deleted_stage1")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize,
                message,
            })
        }
        other => bail!("unsupported ui_mutate_handbook action: {other:?}"),
    }
}
