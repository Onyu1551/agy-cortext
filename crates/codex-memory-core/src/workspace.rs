//! Git-baseline workspace helpers for incremental Phase 2 consolidation.
//!
//! Derived from `openai/codex` `codex-rs/memories/write/src/workspace.rs` (Apache-2.0),
//! decoupled from `codex-git-utils` and `tokio` via standard `git` CLI invocations.

use crate::error::CoreError;
use crate::prompts::TokenBudgets;
pub use crate::storage::MemoryScope;
use crate::storage::{extract_local_cited_rollout_filenames, validate_memory_summary_strict};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
#[cfg(windows)]
use std::os::windows::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static BACKUP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Generated diff file the Phase 2 consolidation agent reads before editing memories.
pub const WORKSPACE_DIFF_FILENAME: &str = "phase2_workspace_diff.md";
/// Maximum UTF-8 bytes of unified diff written into `phase2_workspace_diff.md`.
pub const WORKSPACE_DIFF_MAX_BYTES: usize = 4 * 1024 * 1024;

/// Default `.gitignore` entries keeping local runtime state, locks, and scratch diffs out of git.
pub const DEFAULT_GITIGNORE_ENTRIES: &[&str] = &[
    "state.db*",
    ".staging/",
    WORKSPACE_DIFF_FILENAME,
    "config.json",
    "config.json.tmp*",
    "update-state.json*",
    "update.lock",
    "auto-consolidate.log",
    "*.lock",
];

/// Creates `<root>/.gitignore` if missing, or appends any missing entries from
/// [`DEFAULT_GITIGNORE_ENTRIES`] while preserving existing user entries.
/// Rejects symlinked `root` or symlinked `.gitignore`.
pub fn ensure_default_gitignore(root: &Path) -> Result<(), CoreError> {
    let clean_root = crate::strip_trailing_separators(root);
    let root_meta = fs::symlink_metadata(&clean_root).map_err(|e| CoreError::io(&clean_root, e))?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(CoreError::InvalidPath(format!(
            "memory workspace root must be a non-symlink directory: {}",
            clean_root.display()
        )));
    }

    let gitignore_path = clean_root.join(".gitignore");
    let existed = match fs::symlink_metadata(&gitignore_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(CoreError::InvalidPath(format!(
                    "refusing to modify symlinked .gitignore: {}",
                    gitignore_path.display()
                )));
            }
            if !meta.is_file() {
                return Err(CoreError::InvalidPath(format!(
                    ".gitignore path is not a regular file: {}",
                    gitignore_path.display()
                )));
            }
            true
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(err) => return Err(CoreError::io(&gitignore_path, err)),
    };
    let mut content = match fs::read_to_string(&gitignore_path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(CoreError::io(&gitignore_path, err)),
    };

    let mut changed = !existed;
    for entry in DEFAULT_GITIGNORE_ENTRIES {
        if !content.lines().any(|line| line.trim() == *entry) {
            if !content.is_empty() && !content.ends_with('\n') {
                content.push('\n');
            }
            content.push_str(entry);
            content.push('\n');
            changed = true;
        }
    }

    if changed {
        fs::write(&gitignore_path, content).map_err(|e| CoreError::io(&gitignore_path, e))?;
    }
    Ok(())
}

/// File change status relative to the previous memory git baseline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Untracked,
}

impl ChangeStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Added | Self::Untracked => "A",
            Self::Modified => "M",
            Self::Deleted => "D",
            Self::Renamed => "R",
        }
    }
}

/// A single changed path in the memory workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceChange {
    pub status: ChangeStatus,
    pub path: String,
}

/// Structured diff between the last baseline commit and the current worktree.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspaceDiff {
    pub changes: Vec<WorkspaceChange>,
    pub unified_diff: String,
}

impl WorkspaceDiff {
    pub fn has_changes(&self) -> bool {
        !self.changes.is_empty()
    }
}

/// Ensures `root` is a valid standalone git repository with an initial baseline commit.
///
/// If `.git` is missing or corrupted (or points to a parent repository), re-initializes
/// a fresh repository inside `root` without deleting existing memory files. Any stale
/// `phase2_workspace_diff.md` is removed so it never enters the diff or commit.
pub fn ensure_git_repo(root: &Path) -> Result<(), CoreError> {
    let clean_root = crate::strip_trailing_separators(root);
    let mut meta = match fs::symlink_metadata(&clean_root) {
        Ok(meta) => Some(meta),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(CoreError::io(&clean_root, err)),
    };
    if meta.is_none() {
        fs::create_dir_all(&clean_root).map_err(|e| CoreError::io(&clean_root, e))?;
        meta = Some(fs::symlink_metadata(&clean_root).map_err(|e| CoreError::io(&clean_root, e))?);
    }
    let meta = meta.expect("root metadata checked");
    if meta.file_type().is_symlink() {
        return Err(CoreError::InvalidPath(format!(
            "memory workspace cannot be a symbolic link: {}",
            clean_root.display()
        )));
    }
    if !meta.is_dir() {
        return Err(CoreError::InvalidPath(format!(
            "memory workspace must be a directory: {}",
            clean_root.display()
        )));
    }

    ensure_default_gitignore(&clean_root)?;
    let gitignore_path = clean_root.join(".gitignore");

    if !is_own_valid_git_repo(&clean_root) {
        remove_dot_git_entry(&clean_root.join(".git"))?;
        run_git(&clean_root, &["init", "-b", "main"])?;
    }

    // Configure local identity, UTF-8 path rendering & LF line endings so commits never depend on global git config.
    run_git(&clean_root, &["config", "user.name", "agy-cortext"])?;
    run_git(&clean_root, &["config", "user.email", "agy-cortext@local"])?;
    run_git(&clean_root, &["config", "core.quotepath", "false"])?;
    run_git(&clean_root, &["config", "core.autocrlf", "false"])?;

    if current_head_sha(&clean_root)?.is_none() {
        // Commit only `.gitignore` (or an empty commit) so existing memory files show as Added
        // in the first Phase 2 diff.
        if gitignore_path.exists() {
            run_git(&clean_root, &["add", "--", ".gitignore"])?;
            run_git(
                &clean_root,
                &["commit", "-m", "chore(memory): initialize baseline"],
            )?;
        } else {
            run_git(
                &clean_root,
                &[
                    "commit",
                    "--allow-empty",
                    "-m",
                    "chore(memory): initialize baseline",
                ],
            )?;
        }
    }

    Ok(())
}

/// Pure read-only git status query returning actionable `(status_code, path)` entries
/// using NUL-delimited `git status --porcelain=v1 -z -uall --no-renames`.
///
/// NEVER modifies the workspace and NEVER deletes `phase2_workspace_diff.md`.
pub fn has_actionable_git_status_readonly(root: &Path) -> Result<Vec<(String, String)>, CoreError> {
    let clean_root = crate::strip_trailing_separators(root);
    let status_out = run_git(
        &clean_root,
        &["status", "--porcelain=v1", "-z", "-uall", "--no-renames"],
    )?;
    let mut entries = parse_porcelain_z_entries(&status_out);
    entries.retain(|(_, path)| path != WORKSPACE_DIFF_FILENAME);
    entries.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(&b.0)));
    Ok(entries)
}

/// Returns `true` if the memory workspace has uncommitted tracked or untracked changes
/// (excluding `phase2_workspace_diff.md` and gitignored files).
pub fn has_workspace_changes(root: &Path) -> Result<bool, CoreError> {
    Ok(!has_actionable_git_status_readonly(root)?.is_empty())
}

/// Computes the structured workspace diff against `HEAD`, including untracked files.
///
/// Read-only with respect to `phase2_workspace_diff.md`: skips it in git status and
/// NEVER deletes an active diff file generated for an in-flight Phase 2 run.
pub fn compute_workspace_diff(root: &Path) -> Result<WorkspaceDiff, CoreError> {
    let clean_root = crate::strip_trailing_separators(root);
    let status_out = run_git(
        &clean_root,
        &["status", "--porcelain=v1", "-z", "-uall", "--no-renames"],
    )?;

    let mut changes = Vec::new();
    let mut untracked_paths = Vec::new();

    for (code, path) in parse_porcelain_z_entries(&status_out) {
        if path == WORKSPACE_DIFF_FILENAME {
            continue;
        }
        let status = match code.as_str() {
            "??" => {
                untracked_paths.push(path.clone());
                ChangeStatus::Untracked
            }
            c if c.contains('D') => ChangeStatus::Deleted,
            c if c.contains('A') => ChangeStatus::Added,
            c if c.contains('R') => ChangeStatus::Renamed,
            _ => ChangeStatus::Modified,
        };
        changes.push(WorkspaceChange { status, path });
    }

    changes.sort_by(|a, b| a.path.cmp(&b.path));
    untracked_paths.sort();

    let mut unified_diff = String::new();
    if current_head_sha(&clean_root)?.is_some() {
        let tracked_diff = run_git(&clean_root, &["diff", "--no-color", "HEAD"])?;
        if !tracked_diff.is_empty() {
            unified_diff.push_str(&tracked_diff);
            if !unified_diff.ends_with('\n') {
                unified_diff.push('\n');
            }
        }
    }

    for rel_path in &untracked_paths {
        append_untracked_file_diff(&clean_root, rel_path, &mut unified_diff)?;
    }

    Ok(WorkspaceDiff {
        changes,
        unified_diff,
    })
}

/// Computes the workspace diff against the last baseline commit and writes
/// `phase2_workspace_diff.md` inside `root`.
pub fn generate_workspace_diff(root: &Path) -> Result<(WorkspaceDiff, PathBuf), CoreError> {
    let diff = compute_workspace_diff(root)?;
    let diff_path = root.join(WORKSPACE_DIFF_FILENAME);
    let rendered = render_workspace_diff_file(&diff);
    fs::write(&diff_path, rendered).map_err(|e| CoreError::io(&diff_path, e))?;
    Ok((diff, diff_path))
}

/// Renders `phase2_workspace_diff.md` content with bounded unified diff output and
/// a dynamic backtick fence longer than any backtick run in the diff body.
pub fn render_workspace_diff_file(diff: &WorkspaceDiff) -> String {
    let mut rendered = String::from(
        "# Memory Workspace Diff\n\n\
         Generated before Phase 2 memory consolidation. Read this file first and do not edit it.\n\n\
         ## Status\n",
    );

    if !diff.has_changes() {
        rendered.push_str("- none\n");
        return rendered;
    }

    for change in &diff.changes {
        let _ = writeln!(rendered, "- {} {}", change.status.label(), change.path);
    }

    let mut bounded = String::new();
    append_bounded_diff(&mut bounded, &diff.unified_diff);
    let fence = crate::markdown_fence_for(&bounded);
    let _ = writeln!(rendered, "\n## Diff\n\n{fence}diff");
    rendered.push_str(&bounded);
    let _ = writeln!(rendered, "{fence}");
    rendered
}

/// Removes `phase2_workspace_diff.md` if present (never follows symlinks).
pub fn remove_workspace_diff(root: &Path) -> Result<(), CoreError> {
    let clean_root = crate::strip_trailing_separators(root);
    let path = clean_root.join(WORKSPACE_DIFF_FILENAME);
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(CoreError::io(&path, err)),
    };
    if meta.file_type().is_symlink() {
        return remove_symlink_entry(&path, &meta.file_type());
    }
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(CoreError::io(&path, err)),
    }
}

/// Commits the current memory workspace as the new git baseline.
///
/// Always removes `phase2_workspace_diff.md` and stray symlinks BEFORE staging so
/// temporary diff content is never committed. Returns `Ok(Some(sha))` when a new
/// commit was created, or `Ok(None)` when the workspace had no changes to commit.
pub fn commit_baseline(root: &Path, message: &str) -> Result<Option<String>, CoreError> {
    let clean_root = crate::strip_trailing_separators(root);
    remove_workspace_diff(&clean_root)?;
    remove_memory_symlinks(&clean_root)?;

    run_git(&clean_root, &["add", "-A"])?;
    let staged_clean = git_cmd(&clean_root)
        .args(["diff", "--cached", "--quiet"])
        .status()
        .map_err(CoreError::io_plain)?;

    if staged_clean.success() {
        return Ok(None);
    }

    run_git(&clean_root, &["commit", "-m", message])?;
    current_head_sha(&clean_root)
}

/// Atomically replaces `root/.git` with a brand-new single-commit baseline (Codex forgetting
/// guarantee) so deleted memories and redacted secrets cannot linger in old git objects.
///
/// Uses backup-and-swap: moves an existing real `.git` directory into `.staging/`, initializes
/// a fresh repository with `core.autocrlf=false`, removes the backup on success, or restores
/// the original `.git` directory intact on any failure.
pub fn reset_git_repository(root: &Path, message: &str) -> Result<Option<String>, CoreError> {
    let clean_root = crate::strip_trailing_separators(root);
    if !clean_root.exists() {
        return Err(CoreError::InvalidPath(format!(
            "memory workspace does not exist: {}",
            clean_root.display()
        )));
    }
    if clean_root == Path::new("/") || clean_root.parent().is_none() {
        return Err(CoreError::InvalidPath(format!(
            "refusing to reset git repository at root path: {}",
            clean_root.display()
        )));
    }
    let meta = fs::symlink_metadata(&clean_root).map_err(|e| CoreError::io(&clean_root, e))?;
    if meta.file_type().is_symlink() {
        return Err(CoreError::InvalidPath(format!(
            "memory workspace cannot be a symbolic link: {}",
            clean_root.display()
        )));
    }
    if !meta.is_dir() {
        return Err(CoreError::InvalidPath(format!(
            "memory workspace must be a directory: {}",
            clean_root.display()
        )));
    }

    remove_workspace_diff(&clean_root)?;
    remove_memory_symlinks(&clean_root)?;
    ensure_default_gitignore(&clean_root)?;

    let dot_git = clean_root.join(".git");
    let staging_dir = clean_root.join(".staging");
    let mut created_staging = false;
    let mut backup_path: Option<PathBuf> = None;

    if let Ok(dot_meta) = fs::symlink_metadata(&dot_git) {
        if !dot_meta.file_type().is_symlink() && dot_meta.is_dir() {
            if !staging_dir.exists() {
                fs::create_dir(&staging_dir).map_err(|e| CoreError::io(&staging_dir, e))?;
                created_staging = true;
            }
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let seq = BACKUP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let backup = staging_dir.join(format!(
                "git-reset-backup-{}-{nanos}-{seq}",
                std::process::id()
            ));
            fs::rename(&dot_git, &backup).map_err(|e| CoreError::io(&dot_git, e))?;
            backup_path = Some(backup);
        } else {
            remove_dot_git_entry(&dot_git)?;
        }
    }

    let init_result = (|| -> Result<Option<String>, CoreError> {
        run_git(&clean_root, &["init", "-b", "main"])?;
        run_git(&clean_root, &["config", "user.name", "agy-cortext"])?;
        run_git(&clean_root, &["config", "user.email", "agy-cortext@local"])?;
        run_git(&clean_root, &["config", "core.quotepath", "false"])?;
        run_git(&clean_root, &["config", "core.autocrlf", "false"])?;
        run_git(&clean_root, &["add", "-A"])?;

        let staged_clean = git_cmd(&clean_root)
            .args(["diff", "--cached", "--quiet"])
            .status()
            .map_err(CoreError::io_plain)?;

        if staged_clean.success() {
            run_git(&clean_root, &["commit", "--allow-empty", "-m", message])?;
        } else {
            run_git(&clean_root, &["commit", "-m", message])?;
        }
        current_head_sha(&clean_root)
    })();

    match init_result {
        Ok(sha) => {
            if let Some(backup) = backup_path {
                let _ = fs::remove_dir_all(&backup);
            }
            if created_staging {
                let _ = fs::remove_dir(&staging_dir);
            }
            Ok(sha)
        }
        Err(err) => {
            let _ = remove_dot_git_entry(&dot_git);
            if let Some(backup) = backup_path {
                let _ = fs::rename(&backup, &dot_git);
            }
            if created_staging {
                let _ = fs::remove_dir(&staging_dir);
            }
            Err(err)
        }
    }
}

/// Restores `global/`, `projects/`, and tracked `extensions/` to the last committed
/// baseline, preserves valid `extensions/ad_hoc/` notes and runtime files, and removes
/// untracked/disallowed files or directories (such as `skills/` or stray root files).
pub fn restore_git_baseline(root: &Path) -> Result<(), CoreError> {
    if !is_own_valid_git_repo(root) || current_head_sha(root)?.is_none() {
        return Ok(());
    }
    remove_workspace_diff(root)?;
    remove_memory_symlinks(root)?;

    for dir_name in ["global", "projects"] {
        restore_tracked_path(root, dir_name)?;
        if root.join(dir_name).exists() {
            run_git(root, &["clean", "-fd", "--", dir_name])?;
        }
    }

    restore_extensions_preserving_ad_hoc(root)?;
    cleanup_disallowed_root_entries(root)?;
    Ok(())
}

fn restore_tracked_path(root: &Path, rel_path: &str) -> Result<bool, CoreError> {
    let tracked_exists = git_cmd(root)
        .args(["ls-tree", "--name-only", "HEAD", "--", rel_path])
        .output()
        .map_err(CoreError::io_plain)?;
    let has_tracked = tracked_exists.status.success()
        && !String::from_utf8_lossy(&tracked_exists.stdout).trim().is_empty();
    if has_tracked {
        run_git(root, &["checkout", "HEAD", "--", rel_path])?;
    }
    Ok(has_tracked)
}

fn restore_extensions_preserving_ad_hoc(root: &Path) -> Result<(), CoreError> {
    restore_tracked_path(root, "extensions")?;
    let ext_root = root.join("extensions");
    if !ext_root.exists() {
        return Ok(());
    }

    let untracked = run_git(
        root,
        &[
            "ls-files",
            "-z",
            "--others",
            "--exclude-standard",
            "--",
            "extensions",
        ],
    )?;
    for rel in untracked.split('\0') {
        if rel.is_empty() || is_preserved_ad_hoc_path(rel) {
            continue;
        }
        let full = root.join(rel);
        match fs::remove_file(&full) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(CoreError::io(&full, err)),
        }
    }

    prune_empty_dirs_preserving(&ext_root, &ext_root.join("ad_hoc").join("notes"))?;
    Ok(())
}

fn prune_empty_dirs_preserving(dir: &Path, preserve_dir: &Path) -> Result<bool, CoreError> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(true),
        Err(err) => return Err(CoreError::io(dir, err)),
    };
    let mut has_remaining = false;
    for entry in entries {
        let entry = entry.map_err(|e| CoreError::io(dir, e))?;
        let path = entry.path();
        let file_type = entry.file_type().map_err(|e| CoreError::io(&path, e))?;
        if file_type.is_dir() {
            let empty = prune_empty_dirs_preserving(&path, preserve_dir)?;
            if empty && path != preserve_dir {
                match fs::remove_dir(&path) {
                    Ok(()) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                    Err(err) => return Err(CoreError::io(&path, err)),
                }
            } else {
                has_remaining = true;
            }
        } else {
            has_remaining = true;
        }
    }
    Ok(!has_remaining)
}

fn cleanup_disallowed_root_entries(root: &Path) -> Result<(), CoreError> {
    let entries = fs::read_dir(root).map_err(|e| CoreError::io(root, e))?;
    for entry in entries {
        let entry = entry.map_err(|e| CoreError::io(root, e))?;
        let file_name = entry.file_name().to_string_lossy().into_owned();
        if matches!(
            file_name.as_str(),
            ".git" | ".gitignore" | "global" | "projects" | "extensions"
        ) || is_preserved_runtime_entry(&file_name)
            || is_git_ignored(root, &file_name)?
        {
            continue;
        }
        if restore_tracked_path(root, &file_name)? {
            continue;
        }
        let path = entry.path();
        let file_type = entry.file_type().map_err(|e| CoreError::io(&path, e))?;
        if file_type.is_dir() {
            fs::remove_dir_all(&path).map_err(|e| CoreError::io(&path, e))?;
        } else {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(CoreError::io(&path, err)),
            }
        }
    }
    Ok(())
}

fn is_preserved_runtime_entry(name: &str) -> bool {
    name == ".staging"
        || name.starts_with("state.db")
        || name.starts_with("config.json")
        || name.starts_with("update-state.json")
        || name == "update.lock"
        || name.ends_with(".lock")
}

fn is_git_ignored(root: &Path, rel_path: &str) -> Result<bool, CoreError> {
    let status = git_cmd(root)
        .args(["check-ignore", "-q", "--", rel_path])
        .status()
        .map_err(CoreError::io_plain)?;
    Ok(status.success())
}

fn is_safe_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg != "."
        && seg != ".."
        && !seg.starts_with('.')
        && !seg.ends_with('.')
        && !seg.ends_with(' ')
        && !seg.contains('/')
        && !seg.contains('\\')
        && !seg.contains('\0')
        && !seg.contains(':')
        && !crate::is_windows_reserved_name(seg)
}

fn validate_scope_segment(seg: &str, field: &str) -> Result<(), CoreError> {
    if !is_safe_segment(seg) {
        return Err(CoreError::InvalidPath(format!(
            "invalid {field} scope segment: {seg:?}"
        )));
    }
    Ok(())
}

fn is_preserved_ad_hoc_path(rel_path: &str) -> bool {
    let parts: Vec<&str> = rel_path.split('/').collect();
    match parts.as_slice() {
        ["extensions", "ad_hoc", "instructions.md"] => true,
        ["extensions", "ad_hoc", "notes", name] => {
            is_safe_segment(name) && name.ends_with(".md")
        }
        _ => false,
    }
}

/// Checks whether a workspace-relative path is allowed to be changed by Codex V2 Phase 2.
///
/// Active files are strictly `memory_summary.md`, `rollout_summaries/*.md`, and whitelisted
/// `extensions/`. Obsolete V1 files (`raw_memories.md`, `MEMORY.md`) are permitted ONLY as
/// `Deleted` cleanup (returning `Some(None)` so dormant scopes do not require `memory_summary.md`).
fn is_whitelisted_handbook_path(rel_path: &str, status: ChangeStatus) -> Option<Option<MemoryScope>> {
    if rel_path == ".gitignore" {
        return Some(None);
    }
    let parts: Vec<&str> = rel_path.split('/').collect();
    match parts.as_slice() {
        ["global", "memory_summary.md"] => Some(Some(MemoryScope::Global)),
        ["global", "raw_memories.md" | "MEMORY.md"] if status == ChangeStatus::Deleted => {
            Some(None)
        }
        ["global", "rollout_summaries", name] if is_safe_segment(name) && name.ends_with(".md") => {
            Some(Some(MemoryScope::Global))
        }
        ["projects", scope, "memory_summary.md"] if is_safe_segment(scope) => {
            Some(Some(MemoryScope::Project((*scope).to_string())))
        }
        ["projects", scope, "raw_memories.md" | "MEMORY.md"]
            if is_safe_segment(scope) && status == ChangeStatus::Deleted =>
        {
            Some(None)
        }
        ["projects", scope, "rollout_summaries", name]
            if is_safe_segment(scope) && is_safe_segment(name) && name.ends_with(".md") =>
        {
            Some(Some(MemoryScope::Project((*scope).to_string())))
        }
        ["extensions", ext, "instructions.md"] if is_safe_segment(ext) => Some(None),
        ["extensions", "ad_hoc", "notes", name]
            if is_safe_segment(name) && name.ends_with(".md") =>
        {
            Some(None)
        }
        ["extensions", ext, "resources", name]
            if is_safe_segment(ext) && is_safe_segment(name) && name.ends_with(".md") =>
        {
            Some(None)
        }
        _ => None,
    }
}

/// Pre-consolidation snapshot of all `memory_summary.md` files in the workspace.
///
/// Used for safe Phase 2 rollback that restores only `memory_summary.md` files
/// (deleting any newly created ones) without clobbering `extensions/ad_hoc/notes/`,
/// `rollout_summaries/`, or concurrent `delete_rollout` operations.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SummarySnapshots {
    /// Map of workspace-relative path (`global/memory_summary.md` or
    /// `projects/<scope>/memory_summary.md`) to its exact pre-consolidation bytes.
    pub files: BTreeMap<PathBuf, Vec<u8>>,
}

impl SummarySnapshots {
    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}

/// Captures a snapshot of all existing regular `memory_summary.md` files under
/// `global/` and `projects/<scope>/`. Skips symlinked roots, directories, and files.
pub fn snapshot_summary_files(root: &Path) -> Result<SummarySnapshots, CoreError> {
    let clean_root = crate::strip_trailing_separators(root);
    match fs::symlink_metadata(&clean_root) {
        Ok(meta) if !meta.file_type().is_symlink() && meta.is_dir() => {}
        Ok(_) => return Ok(SummarySnapshots::default()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(SummarySnapshots::default());
        }
        Err(err) => return Err(CoreError::io(&clean_root, err)),
    }
    let mut files = BTreeMap::new();
    for rel_path in discover_summary_relative_paths(&clean_root)? {
        let full_path = clean_root.join(&rel_path);
        let meta = match fs::symlink_metadata(&full_path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(CoreError::io(&full_path, err)),
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        let bytes = fs::read(&full_path).map_err(|e| CoreError::io(&full_path, e))?;
        files.insert(rel_path, bytes);
    }
    Ok(SummarySnapshots { files })
}

/// Restores all `memory_summary.md` files to `snapshots`, deleting any newly created
/// `memory_summary.md` files that were absent when the snapshot was taken.
///
/// Never touches `rollout_summaries/`, `extensions/` (including `ad_hoc/notes/`),
/// `.git/`, runtime files, or `delete_rollout` deletions.
pub fn restore_summary_snapshots(
    root: &Path,
    snapshots: &SummarySnapshots,
) -> Result<(), CoreError> {
    let clean_root = crate::strip_trailing_separators(root);
    if let Ok(root_meta) = fs::symlink_metadata(&clean_root) {
        if root_meta.file_type().is_symlink() {
            return Err(CoreError::InvalidPath(format!(
                "refusing to restore summary snapshots into symlinked root: {}",
                clean_root.display()
            )));
        }
        if !root_meta.is_dir() {
            return Err(CoreError::InvalidPath(format!(
                "memory workspace root must be a directory: {}",
                clean_root.display()
            )));
        }
    }

    // Delete any newly created `memory_summary.md` not present in the snapshot.
    for rel_path in discover_summary_relative_paths(&clean_root)? {
        if snapshots.files.contains_key(&rel_path) {
            continue;
        }
        let full_path = clean_root.join(&rel_path);
        match fs::symlink_metadata(&full_path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                remove_symlink_entry(&full_path, &meta.file_type())?;
            }
            Ok(meta) if meta.is_file() => match fs::remove_file(&full_path) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(CoreError::io(&full_path, err)),
            },
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(CoreError::io(&full_path, err)),
        }
    }

    // Restore every snapshotted `memory_summary.md` back to its exact bytes,
    // refusing to traverse any symlinked parent directory (`global`, `projects`, `projects/<scope>`).
    for (rel_path, bytes) in &snapshots.files {
        validate_summary_snapshot_rel_path(rel_path)?;
        ensure_non_symlink_parent_dirs(&clean_root, rel_path)?;
        let full_path = clean_root.join(rel_path);
        if let Ok(meta) = fs::symlink_metadata(&full_path)
            && meta.file_type().is_symlink()
        {
            remove_symlink_entry(&full_path, &meta.file_type())?;
        }
        fs::write(&full_path, bytes).map_err(|e| CoreError::io(&full_path, e))?;
    }

    Ok(())
}

fn ensure_non_symlink_parent_dirs(root: &Path, rel_path: &Path) -> Result<(), CoreError> {
    let Some(parent_rel) = rel_path.parent() else {
        return Ok(());
    };
    let mut cur = root.to_path_buf();
    for component in parent_rel.components() {
        cur.push(component.as_os_str());
        let mut meta = match fs::symlink_metadata(&cur) {
            Ok(meta) => Some(meta),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => return Err(CoreError::io(&cur, err)),
        };
        if meta.is_none() {
            if let Err(err) = fs::create_dir(&cur)
                && err.kind() != std::io::ErrorKind::AlreadyExists
            {
                return Err(CoreError::io(&cur, err));
            }
            meta = Some(fs::symlink_metadata(&cur).map_err(|e| CoreError::io(&cur, e))?);
        }
        let meta = meta.expect("directory metadata checked");
        if meta.file_type().is_symlink() {
            return Err(CoreError::InvalidPath(format!(
                "refusing to restore summary through symlinked directory: {}",
                cur.display()
            )));
        }
        if !meta.is_dir() {
            return Err(CoreError::InvalidPath(format!(
                "expected directory while restoring summary: {}",
                cur.display()
            )));
        }
    }
    Ok(())
}

fn discover_summary_relative_paths(root: &Path) -> Result<Vec<PathBuf>, CoreError> {
    let mut paths = Vec::new();
    let global_dir = root.join("global");
    if let Ok(meta) = fs::symlink_metadata(&global_dir)
        && !meta.file_type().is_symlink()
        && meta.is_dir()
    {
        let global_summary = global_dir.join("memory_summary.md");
        if fs::symlink_metadata(&global_summary).is_ok() {
            paths.push(PathBuf::from("global").join("memory_summary.md"));
        }
    }

    let projects_dir = root.join("projects");
    if let Ok(meta) = fs::symlink_metadata(&projects_dir)
        && !meta.file_type().is_symlink()
        && meta.is_dir()
    {
        let entries = match fs::read_dir(&projects_dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(paths),
            Err(err) => return Err(CoreError::io(&projects_dir, err)),
        };
        for entry in entries {
            let entry = entry.map_err(|e| CoreError::io(&projects_dir, e))?;
            let file_type = entry
                .file_type()
                .map_err(|e| CoreError::io(entry.path(), e))?;
            if file_type.is_symlink() || !file_type.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(ToString::to_string) else {
                continue;
            };
            if name.starts_with('.') || !is_safe_segment(&name) {
                continue;
            }
            let summary_path = entry.path().join("memory_summary.md");
            if fs::symlink_metadata(&summary_path).is_ok() {
                paths.push(PathBuf::from("projects").join(&name).join("memory_summary.md"));
            }
        }
    }

    paths.sort();
    Ok(paths)
}

fn validate_summary_snapshot_rel_path(rel_path: &Path) -> Result<(), CoreError> {
    let parts: Vec<&str> = rel_path
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect();
    let valid = rel_path.components().count() == parts.len()
        && match parts.as_slice() {
            ["global", "memory_summary.md"] => true,
            ["projects", scope, "memory_summary.md"] => is_safe_segment(scope),
            _ => false,
        };
    if !valid {
        return Err(CoreError::InvalidPath(format!(
            "invalid summary snapshot path: {}",
            rel_path.display()
        )));
    }
    Ok(())
}

/// Strictly validates the consolidated Codex V2 workspace before baseline reset:
/// 1. Rejects (after removing) any symbolic links inside `root`.
/// 2. Rejects any changed path outside the Codex V2 `memory_summary.md`, `rollout_summaries/`,
///    and `extensions/` whitelist (blocks `skills/`, stray files, and added/modified legacy V1
///    `MEMORY.md` or `raw_memories.md`; permits V1 files only as `Deleted` cleanup, and permits
///    generic `extensions/<ext>/instructions.md`, `extensions/<ext>/resources/*.md`, and
///    `extensions/ad_hoc/notes/*.md` for added/modified/deleted).
/// 3. For every active scope (any scope with `rollout_summaries/*.md` on disk, any workspace
///    change, or an existing `memory_summary.md`), requires `memory_summary.md` to exist and
///    pass `v1`, all 4 headings, `< 10,000` UTF-8 bytes, and exact token/char budgets (never
///    silently truncates).
/// 4. Unconditionally verifies that every local `rollout_summaries/<file>.md` cited in every
///    existing `memory_summary.md` exists on disk (even when `memory_summary.md` was not
///    modified in this run), while ignoring explicit cross-scope references such as
///    `global/rollout_summaries/<file>.md` inside a project summary.
pub fn validate_consolidation_workspace_strict(
    root: &Path,
    repo_id: &str,
    budgets: TokenBudgets,
    extra_scopes: &[String],
) -> Result<(), CoreError> {
    let clean_root = crate::strip_trailing_separators(root);

    let mut scopes: BTreeSet<MemoryScope> = BTreeSet::new();
    scopes.insert(MemoryScope::Global);
    if !repo_id.trim().is_empty() {
        validate_scope_segment(repo_id, "repo_id")?;
        if repo_id != "global" {
            scopes.insert(MemoryScope::Project(repo_id.to_string()));
        }
    }
    for s in extra_scopes {
        if !s.trim().is_empty() {
            validate_scope_segment(s, "extra_scope")?;
            if s == "global" {
                scopes.insert(MemoryScope::Global);
            } else {
                scopes.insert(MemoryScope::Project(s.to_string()));
            }
        }
    }

    let removed_symlinks = remove_memory_symlinks(&clean_root)?;
    if removed_symlinks > 0 {
        return Err(CoreError::Validation(format!(
            "removed {removed_symlinks} disallowed symbolic link(s) from memory workspace"
        )));
    }

    let diff = compute_workspace_diff(&clean_root)?;
    let mut errors = Vec::new();

    // Also discover any existing project scopes on disk that hold a summary or rollout summaries.
    let projects_dir = clean_root.join("projects");
    if let Ok(meta) = fs::symlink_metadata(&projects_dir)
        && !meta.file_type().is_symlink()
        && meta.is_dir()
        && let Ok(entries) = fs::read_dir(&projects_dir)
    {
        for entry in entries.flatten() {
            if let Ok(ft) = entry.file_type()
                && !ft.is_symlink()
                && ft.is_dir()
                && let Some(name) = entry.file_name().to_str()
                && !name.starts_with('.')
                && is_safe_segment(name)
            {
                let dir = entry.path();
                if dir.join("memory_summary.md").exists()
                    || scope_has_rollout_summaries(&dir).unwrap_or(false)
                {
                    scopes.insert(MemoryScope::Project(name.to_string()));
                }
            }
        }
    }

    let mut scopes_with_changes: BTreeSet<MemoryScope> = BTreeSet::new();
    for change in &diff.changes {
        match is_whitelisted_handbook_path(&change.path, change.status) {
            Some(Some(scope)) => {
                scopes.insert(scope.clone());
                scopes_with_changes.insert(scope);
            }
            Some(None) => {}
            None => {
                errors.push(format!(
                    "disallowed path modified outside Codex V2 whitelist: {} ({})",
                    change.path,
                    change.status.label()
                ));
            }
        }
    }

    for scope in scopes {
        let (scope_dir, scope_prefix, label, max_tokens, max_chars) = match &scope {
            MemoryScope::Global => (
                clean_root.join("global"),
                "global".to_string(),
                "global".to_string(),
                budgets.global_max_tokens,
                budgets.global_max_chars,
            ),
            MemoryScope::Project(project_id) => (
                clean_root.join("projects").join(project_id),
                format!("projects/{project_id}"),
                format!("projects/{project_id}"),
                budgets.project_max_tokens,
                budgets.project_max_chars,
            ),
        };
        let summary_path = scope_dir.join("memory_summary.md");
        let has_rollouts = scope_has_rollout_summaries(&scope_dir)?;
        let has_change = scopes_with_changes.contains(&scope);
        let must_exist = has_rollouts || has_change || summary_path.exists();
        if !must_exist {
            continue;
        }

        match fs::read_to_string(&summary_path) {
            Ok(summary) => {
                if let Err(err) = validate_memory_summary_strict(&summary, max_tokens, max_chars) {
                    errors.push(format!("{label}: {err}"));
                }
                let cited: BTreeSet<String> =
                    extract_local_cited_rollout_filenames(&summary, &scope_prefix)
                        .into_iter()
                        .collect();
                let summaries_dir = scope_dir.join("rollout_summaries");
                for filename in cited {
                    if !summaries_dir.join(&filename).is_file() {
                        errors.push(format!(
                            "{label}/memory_summary.md cites missing rollout summary: rollout_summaries/{filename}"
                        ));
                    }
                }
            }
            Err(_) => errors.push(format!("{label}/memory_summary.md is missing")),
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(CoreError::Validation(errors.join("; ")))
    }
}

fn scope_has_rollout_summaries(scope_dir: &Path) -> Result<bool, CoreError> {
    let summaries_dir = scope_dir.join("rollout_summaries");
    match fs::symlink_metadata(&summaries_dir) {
        Ok(meta) if !meta.file_type().is_symlink() && meta.is_dir() => {}
        Ok(_) => return Ok(false),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(CoreError::io(&summaries_dir, err)),
    }
    let entries = match fs::read_dir(&summaries_dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(CoreError::io(&summaries_dir, err)),
    };
    for entry in entries {
        let entry = entry.map_err(|e| CoreError::io(&summaries_dir, e))?;
        let file_type = entry
            .file_type()
            .map_err(|e| CoreError::io(entry.path(), e))?;
        if file_type.is_file()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|name| !name.starts_with('.') && name.ends_with(".md"))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Returns the current `HEAD` commit SHA, or `None` if the repo has no commits yet.
pub fn current_head_sha(root: &Path) -> Result<Option<String>, CoreError> {
    let clean_root = crate::strip_trailing_separators(root);
    let output = git_cmd(&clean_root)
        .args(["rev-parse", "--verify", "HEAD"])
        .output()
        .map_err(CoreError::io_plain)?;

    if output.status.success() {
        let sha = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if sha.is_empty() {
            Ok(None)
        } else {
            Ok(Some(sha))
        }
    } else {
        Ok(None)
    }
}

/// Removes a single symbolic link (or Windows directory junction) without following it.
fn remove_symlink_entry(path: &Path, file_type: &fs::FileType) -> Result<(), CoreError> {
    #[cfg(windows)]
    if file_type.is_symlink_dir() {
        return match fs::remove_dir(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(CoreError::io(path, err)),
        };
    }
    #[cfg(not(windows))]
    let _ = file_type;
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(CoreError::io(path, err)),
    }
}

/// Removes a `.git` entry safely: unlinks symlinks/junctions without touching targets,
/// removes real `.git` directories recursively, or removes regular `.git` (`gitdir:`) files.
fn remove_dot_git_entry(dot_git: &Path) -> Result<(), CoreError> {
    let meta = match fs::symlink_metadata(dot_git) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(CoreError::io(dot_git, err)),
    };
    if meta.file_type().is_symlink() {
        remove_symlink_entry(dot_git, &meta.file_type())
    } else if meta.is_dir() {
        fs::remove_dir_all(dot_git).map_err(|e| CoreError::io(dot_git, e))
    } else {
        match fs::remove_file(dot_git) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(CoreError::io(dot_git, err)),
        }
    }
}

/// Removes any symbolic links anywhere inside `root` (skipping ONLY a real, non-symlink
/// top-level `.git` directory), mirroring Codex's symlink defense in `workspace.rs`.
pub fn remove_memory_symlinks(root: &Path) -> Result<usize, CoreError> {
    let clean_root = crate::strip_trailing_separators(root);
    match fs::symlink_metadata(&clean_root) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(CoreError::InvalidPath(format!(
                "memory workspace cannot be a symbolic link: {}",
                clean_root.display()
            )));
        }
        Ok(meta) if !meta.is_dir() => return Ok(0),
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(err) => return Err(CoreError::io(&clean_root, err)),
    }

    let mut dirs = vec![clean_root.clone()];
    let mut removed = 0usize;

    while let Some(dir) = dirs.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(CoreError::io(&dir, err)),
        };

        for entry in entries {
            let entry = entry.map_err(|e| CoreError::io(&dir, e))?;
            let path = entry.path();
            let file_type = entry.file_type().map_err(|e| CoreError::io(&path, e))?;
            if dir == clean_root
                && entry.file_name() == ".git"
                && !file_type.is_symlink()
                && file_type.is_dir()
            {
                continue;
            }
            if file_type.is_symlink() {
                remove_symlink_entry(&path, &file_type)?;
                removed += 1;
            } else if file_type.is_dir() {
                dirs.push(path);
            }
        }
    }

    Ok(removed)
}

pub fn is_own_valid_git_repo(root: &Path) -> bool {
    let clean_root = crate::strip_trailing_separators(root);
    let Ok(root_meta) = fs::symlink_metadata(&clean_root) else {
        return false;
    };
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return false;
    }

    let dot_git = clean_root.join(".git");
    let Ok(dot_git_meta) = fs::symlink_metadata(&dot_git) else {
        return false;
    };
    if dot_git_meta.file_type().is_symlink() || !dot_git_meta.is_dir() {
        return false;
    }

    let Ok(toplevel) = run_git(&clean_root, &["rev-parse", "--show-toplevel"]) else {
        return false;
    };
    let Ok(git_dir) = run_git(&clean_root, &["rev-parse", "--absolute-git-dir"]) else {
        return false;
    };
    let Ok(expected_root) = fs::canonicalize(&clean_root) else {
        return false;
    };
    let Ok(actual_root) = fs::canonicalize(toplevel.trim()) else {
        return false;
    };
    let Ok(expected_git) = fs::canonicalize(&dot_git) else {
        return false;
    };
    let Ok(actual_git) = fs::canonicalize(git_dir.trim()) else {
        return false;
    };
    expected_root == actual_root && expected_git == actual_git
}

fn git_cmd(root: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(root).args([
        "-c",
        "core.autocrlf=false",
        "-c",
        "core.quotepath=false",
        "-c",
        "commit.gpgsign=false",
        "-c",
        "core.longpaths=true",
        "-c",
        "core.symlinks=false",
        "-c",
        "core.fsmonitor=false",
    ]);
    cmd.env("GIT_TERMINAL_PROMPT", "0");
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
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn run_git(root: &Path, args: &[&str]) -> Result<String, CoreError> {
    let output = git_cmd(root).args(args).output().map_err(CoreError::io_plain)?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let message = if stderr.is_empty() { stdout } else { stderr };
        return Err(CoreError::Git {
            command: format!("git {}", args.join(" ")),
            message,
        });
    }

    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn parse_porcelain_z_entries(status_out: &str) -> Vec<(String, String)> {
    let mut entries = Vec::new();
    let mut parts = status_out.split('\0');
    while let Some(rec) = parts.next() {
        if rec.len() < 4 {
            continue;
        }
        let code = &rec[..2];
        let path = &rec[3..];
        if code.starts_with('R') || code.starts_with('C') {
            // Rename/copy records in `-z` format emit an extra NUL-terminated original path.
            let _ = parts.next();
        }
        if !path.is_empty() {
            entries.push((code.to_string(), path.to_string()));
        }
    }
    entries
}

fn append_untracked_file_diff(
    root: &Path,
    rel_path: &str,
    out: &mut String,
) -> Result<(), CoreError> {
    let full_path = root.join(rel_path);
    let meta = match fs::symlink_metadata(&full_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(CoreError::io(&full_path, err)),
    };
    if !meta.is_file() {
        return Ok(());
    }

    let bytes = fs::read(&full_path).map_err(|e| CoreError::io(&full_path, e))?;
    let _ = writeln!(out, "diff --git a/{rel_path} b/{rel_path}");
    let _ = writeln!(out, "new file mode 100644");
    let _ = writeln!(out, "--- /dev/null");
    let _ = writeln!(out, "+++ b/{rel_path}");

    match String::from_utf8(bytes) {
        Ok(text) => {
            if !text.is_empty() {
                let lines: Vec<&str> = text.lines().collect();
                let _ = writeln!(out, "@@ -0,0 +1,{} @@", lines.len());
                for line in lines {
                    let _ = writeln!(out, "+{line}");
                }
            }
        }
        Err(_) => {
            let _ = writeln!(out, "Binary files /dev/null and b/{rel_path} differ");
        }
    }
    Ok(())
}

fn append_bounded_diff(rendered: &mut String, diff: &str) {
    if diff.len() <= WORKSPACE_DIFF_MAX_BYTES {
        rendered.push_str(diff);
        if !diff.ends_with('\n') {
            rendered.push('\n');
        }
        return;
    }

    let boundary = previous_char_boundary(diff, WORKSPACE_DIFF_MAX_BYTES);
    rendered.push_str(&diff[..boundary]);
    if !rendered.ends_with('\n') {
        rendered.push('\n');
    }
    let _ = writeln!(
        rendered,
        "\n[workspace diff truncated at {WORKSPACE_DIFF_MAX_BYTES} bytes]"
    );
}

fn previous_char_boundary(value: &str, max_bytes: usize) -> usize {
    if max_bytes >= value.len() {
        return value.len();
    }
    let mut index = max_bytes;
    while !value.is_char_boundary(index) {
        index -= 1;
    }
    index
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn git_baseline_lifecycle_and_diff_cleanup() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("agy-cortext");
        ensure_git_repo(&root).unwrap();

        assert!(!has_workspace_changes(&root).unwrap());
        assert!(current_head_sha(&root).unwrap().is_some());

        // Write new memory file -> must appear in diff.
        fs::create_dir_all(root.join("global")).unwrap();
        fs::write(root.join("global/MEMORY.md"), "# Task Group: Demo\n").unwrap();
        assert!(has_workspace_changes(&root).unwrap());

        let (diff, diff_path) = generate_workspace_diff(&root).unwrap();
        assert!(diff.has_changes());
        assert_eq!(diff.changes.len(), 1);
        assert_eq!(diff.changes[0].path, "global/MEMORY.md");
        assert!(diff_path.exists());
        let diff_file_text = fs::read_to_string(&diff_path).unwrap();
        assert!(diff_file_text.contains("- A global/MEMORY.md"));
        assert!(diff_file_text.contains("+# Task Group: Demo"));

        // Commit baseline -> removes phase2_workspace_diff.md before committing.
        let sha = commit_baseline(&root, "chore(memory): test commit")
            .unwrap()
            .expect("commit sha expected");
        assert!(!sha.is_empty());
        assert!(
            !root.join(WORKSPACE_DIFF_FILENAME).exists(),
            "diff file must be removed before commit"
        );
        assert!(!has_workspace_changes(&root).unwrap());

        // Committing again with clean tree returns None.
        assert_eq!(
            commit_baseline(&root, "chore(memory): noop").unwrap(),
            None
        );

        // Modify tracked file -> shows as Modified in next diff.
        fs::write(
            root.join("global/MEMORY.md"),
            "# Task Group: Demo\nUpdated line\n",
        )
        .unwrap();
        let (diff2, _) = generate_workspace_diff(&root).unwrap();
        assert_eq!(diff2.changes.len(), 1);
        assert_eq!(diff2.changes[0].status, ChangeStatus::Modified);
        assert!(diff2.unified_diff.contains("+Updated line"));

        // Delete tracked file -> shows as Deleted in next diff.
        fs::remove_file(root.join("global/MEMORY.md")).unwrap();
        let (diff3, _) = generate_workspace_diff(&root).unwrap();
        assert_eq!(diff3.changes.len(), 1);
        assert_eq!(diff3.changes[0].status, ChangeStatus::Deleted);
        assert!(diff3.unified_diff.contains("-# Task Group: Demo"));
    }

    #[test]
    fn recovers_from_corrupt_git_dir() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("agy-cortext");
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join("MEMORY.md"), "existing memory\n").unwrap();

        ensure_git_repo(&root).unwrap();
        let (diff, _) = generate_workspace_diff(&root).unwrap();
        assert!(diff.has_changes());
        assert_eq!(diff.changes[0].path, "MEMORY.md");
    }

    #[test]
    fn render_workspace_diff_file_bounds_large_diff() {
        let diff = WorkspaceDiff {
            changes: vec![WorkspaceChange {
                status: ChangeStatus::Modified,
                path: "global/MEMORY.md".to_string(),
            }],
            unified_diff: "a".repeat(WORKSPACE_DIFF_MAX_BYTES + 128),
        };
        let rendered = render_workspace_diff_file(&diff);
        assert!(rendered.contains("- M global/MEMORY.md"));
        assert!(rendered.contains("[workspace diff truncated at 4194304 bytes]"));
        assert!(rendered.ends_with("```\n"));
    }

    #[test]
    fn previous_char_boundary_handles_multibyte_utf8() {
        let text = "a中";
        assert_eq!(previous_char_boundary(text, 2), 1);
        assert_eq!(previous_char_boundary(text, 4), 4);
    }

    #[cfg(unix)]
    #[test]
    fn commit_baseline_removes_symlinks() {
        use std::os::unix::fs::symlink;
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("agy-cortext");
        ensure_git_repo(&root).unwrap();
        fs::write(root.join("real.md"), "ok\n").unwrap();
        symlink(root.join("real.md"), root.join("link.md")).unwrap();

        let _ = commit_baseline(&root, "chore(memory): test symlink removal").unwrap();
        assert!(!root.join("link.md").exists());
        assert!(root.join("real.md").exists());
    }

    #[test]
    fn reset_git_repository_keeps_single_commit_and_erases_deleted_history() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("agy-cortext");
        ensure_git_repo(&root).unwrap();
        fs::create_dir_all(root.join("global")).unwrap();
        fs::write(root.join("global/secret.md"), "TOP_SECRET_HISTORICAL_TOKEN_XYZ\n").unwrap();
        let c1 = commit_baseline(&root, "add secret").unwrap().unwrap();
        fs::remove_file(root.join("global/secret.md")).unwrap();
        fs::write(root.join("global/keep.md"), "kept content\n").unwrap();

        let c2 = reset_git_repository(&root, "single baseline").unwrap().unwrap();
        assert_ne!(c1, c2);

        let count = run_git(&root, &["rev-list", "--count", "HEAD"]).unwrap();
        assert_eq!(count.trim(), "1");
        let log_all = run_git(&root, &["log", "--all", "-p"]).unwrap();
        assert!(!log_all.contains("TOP_SECRET_HISTORICAL_TOKEN_XYZ"));
        assert!(log_all.contains("kept content"));
    }

    #[test]
    fn validate_consolidation_workspace_and_restore_baseline() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("agy-cortext");
        ensure_git_repo(&root).unwrap();

        let valid_summary = "v1\n\n## User Profile\nDev\n\n## User preferences\n- Brief\n\n## General Tips\n- Test\n\n## What's in Memory\n- Item\n";
        fs::create_dir_all(root.join("global")).unwrap();
        fs::write(root.join("global/memory_summary.md"), valid_summary).unwrap();
        commit_baseline(&root, "valid baseline").unwrap().unwrap();

        // Valid baseline passes.
        assert!(
            validate_consolidation_workspace_strict(&root, "repo__12345678", TokenBudgets::default(), &[])
                .is_ok()
        );

        // Corrupt summary + disallowed skills/ file fail strict validation.
        fs::write(root.join("global/memory_summary.md"), "v1\n- truncated").unwrap();
        fs::create_dir_all(root.join("skills/bad")).unwrap();
        fs::write(root.join("skills/bad/SKILL.md"), "nope").unwrap();
        let err =
            validate_consolidation_workspace_strict(&root, "repo__12345678", TokenBudgets::default(), &[])
                .unwrap_err()
                .to_string();
        assert!(err.contains("skills/bad/SKILL.md"), "{err}");
        assert!(err.contains("missing required heading"), "{err}");

        // Restore baseline rolls back global/memory_summary.md, removes disallowed skills/,
        // and preserves state.db and all runtime files.
        fs::write(root.join("state.db"), "db-bytes").unwrap();
        restore_git_baseline(&root).unwrap();
        assert_eq!(
            fs::read_to_string(root.join("global/memory_summary.md")).unwrap(),
            valid_summary
        );
        assert_eq!(fs::read_to_string(root.join("state.db")).unwrap(), "db-bytes");
        assert!(!root.join("skills").exists(), "disallowed skills/ must be cleaned up");
        assert!(
            validate_consolidation_workspace_strict(&root, "repo__12345678", TokenBudgets::default(), &[])
                .is_ok()
        );
    }

    #[test]
    fn validate_allows_v1_files_only_on_delete_and_checks_extensions_whitelist() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("agy-cortext");
        ensure_git_repo(&root).unwrap();

        let valid_summary = "v1\n\n## User Profile\nDev\n\n## User preferences\n- Brief\n\n## General Tips\n- Test\n\n## What's in Memory\n- Item\n";
        fs::create_dir_all(root.join("global")).unwrap();
        fs::write(root.join("global/memory_summary.md"), valid_summary).unwrap();
        fs::create_dir_all(root.join("projects/legacy__00000000")).unwrap();
        fs::write(root.join("projects/legacy__00000000/raw_memories.md"), "old raw\n").unwrap();
        fs::write(root.join("projects/legacy__00000000/MEMORY.md"), "# Old V1\n").unwrap();
        commit_baseline(&root, "baseline with legacy V1 files").unwrap().unwrap();

        // Modifying legacy raw_memories.md or MEMORY.md is rejected in Codex V2 strict mode.
        fs::write(root.join("projects/legacy__00000000/raw_memories.md"), "updated raw\n").unwrap();
        fs::write(root.join("projects/legacy__00000000/MEMORY.md"), "# Updated V1\n").unwrap();
        let mod_err = validate_consolidation_workspace_strict(
            &root,
            "repo__12345678",
            TokenBudgets::default(),
            &[],
        )
        .unwrap_err()
        .to_string();
        assert!(mod_err.contains("projects/legacy__00000000/raw_memories.md"), "{mod_err}");
        assert!(mod_err.contains("projects/legacy__00000000/MEMORY.md"), "{mod_err}");

        // Deleting legacy raw_memories.md and MEMORY.md is allowed as cleanup without forcing summary creation.
        fs::remove_file(root.join("projects/legacy__00000000/raw_memories.md")).unwrap();
        fs::remove_file(root.join("projects/legacy__00000000/MEMORY.md")).unwrap();
        assert!(
            validate_consolidation_workspace_strict(
                &root,
                "repo__12345678",
                TokenBudgets::default(),
                &[],
            )
            .is_ok()
        );

        // Valid extensions paths pass; disallowed ones fail.
        fs::create_dir_all(root.join("extensions/ad_hoc/notes")).unwrap();
        fs::create_dir_all(root.join("extensions/custom/resources")).unwrap();
        fs::write(root.join("extensions/ad_hoc/instructions.md"), "# ad hoc\n").unwrap();
        fs::write(root.join("extensions/ad_hoc/notes/2026-12-24T00-00-00-n.md"), "note\n").unwrap();
        fs::write(root.join("extensions/custom/instructions.md"), "# custom\n").unwrap();
        fs::write(root.join("extensions/custom/resources/2026-12-24T00-00-00-r.md"), "res\n").unwrap();
        assert!(
            validate_consolidation_workspace_strict(&root, "repo__12345678", TokenBudgets::default(), &[])
                .is_ok()
        );

        // Deleting whitelisted extension resources and modifying instructions also passes.
        commit_baseline(&root, "baseline with extensions").unwrap().unwrap();
        fs::remove_file(root.join("extensions/custom/resources/2026-12-24T00-00-00-r.md")).unwrap();
        fs::write(root.join("extensions/custom/instructions.md"), "# custom v2\n").unwrap();
        assert!(
            validate_consolidation_workspace_strict(&root, "repo__12345678", TokenBudgets::default(), &[])
                .is_ok()
        );

        fs::write(root.join("extensions/ad_hoc/extra.md"), "nope\n").unwrap();
        fs::create_dir_all(root.join("extensions/custom/notes")).unwrap();
        fs::write(root.join("extensions/custom/notes/bad.md"), "nope\n").unwrap();
        let ext_err =
            validate_consolidation_workspace_strict(&root, "repo__12345678", TokenBudgets::default(), &[])
                .unwrap_err()
                .to_string();
        assert!(ext_err.contains("extensions/ad_hoc/extra.md"), "{ext_err}");
        assert!(ext_err.contains("extensions/custom/notes/bad.md"), "{ext_err}");
    }

    #[test]
    fn validate_enforces_summary_presence_unconditional_citations_and_cross_scope_refs() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("agy-cortext");
        ensure_git_repo(&root).unwrap();

        let summary_citing_old = "v1\n\n## User Profile\nDev\n\n## User preferences\n- Brief\n\n## General Tips\n- Test\n\n## What's in Memory\n- rollout_summaries/2026-01-01_old.md — old\n";
        fs::create_dir_all(root.join("global/rollout_summaries")).unwrap();
        fs::create_dir_all(root.join("projects/demo__12345678/rollout_summaries")).unwrap();
        fs::write(root.join("global/memory_summary.md"), summary_citing_old).unwrap();
        fs::write(
            root.join("projects/demo__12345678/memory_summary.md"),
            summary_citing_old,
        )
        .unwrap();
        commit_baseline(&root, "baseline").unwrap().unwrap();

        // Even when memory_summary.md was NOT modified (has_summary_change == false),
        // missing local cited rollout summaries MUST unconditionally fail validation.
        let dangling_err = validate_consolidation_workspace_strict(
            &root,
            "demo__12345678",
            TokenBudgets::default(),
            &[],
        )
        .unwrap_err()
        .to_string();
        assert!(dangling_err.contains("global/memory_summary.md cites missing rollout summary: rollout_summaries/2026-01-01_old.md"), "{dangling_err}");
        assert!(dangling_err.contains("demo__12345678/memory_summary.md cites missing rollout summary: rollout_summaries/2026-01-01_old.md"), "{dangling_err}");

        // Adding the cited rollout summaries makes validation pass.
        fs::write(
            root.join("global/rollout_summaries/2026-01-01_old.md"),
            "global summary\n",
        )
        .unwrap();
        fs::write(
            root.join("projects/demo__12345678/rollout_summaries/2026-01-01_old.md"),
            "project summary\n",
        )
        .unwrap();
        assert!(
            validate_consolidation_workspace_strict(&root, "demo__12345678", TokenBudgets::default(), &[])
                .is_ok()
        );

        // Cross-scope reference `global/rollout_summaries/foo.md` inside a project summary
        // is NOT mis-validated as a missing local project file.
        let cross_scope_summary = "v1\n\n## User Profile\nDev\n\n## User preferences\n- Brief\n\n## General Tips\n- See global/rollout_summaries/2026-01-01_old.md\n\n## What's in Memory\n- rollout_summaries/2026-01-01_old.md — ok\n";
        fs::write(
            root.join("projects/demo__12345678/memory_summary.md"),
            cross_scope_summary,
        )
        .unwrap();
        assert!(
            validate_consolidation_workspace_strict(&root, "demo__12345678", TokenBudgets::default(), &[])
                .is_ok()
        );

        // A scope that has rollout_summaries/*.md on disk MUST have memory_summary.md.
        fs::create_dir_all(root.join("projects/newproj__abcdef01/rollout_summaries")).unwrap();
        fs::write(
            root.join("projects/newproj__abcdef01/rollout_summaries/2026-12-25_first.md"),
            "first rollout\n",
        )
        .unwrap();
        let missing_sum_err = validate_consolidation_workspace_strict(
            &root,
            "demo__12345678",
            TokenBudgets::default(),
            &[],
        )
        .unwrap_err()
        .to_string();
        assert!(
            missing_sum_err.contains("newproj__abcdef01/memory_summary.md is missing"),
            "{missing_sum_err}"
        );

        // Exceeding summary budget fails validation.
        fs::remove_dir_all(root.join("projects/newproj__abcdef01")).unwrap();
        let budgets = TokenBudgets::default();
        fs::write(
            root.join("global/memory_summary.md"),
            format!("{summary_citing_old}{}", "a".repeat(budgets.global_max_chars + 10)),
        )
        .unwrap();
        let cap_err =
            validate_consolidation_workspace_strict(&root, "demo__12345678", budgets, &[])
                .unwrap_err()
                .to_string();
        assert!(cap_err.contains("global:") && cap_err.contains("exceeds budget"), "{cap_err}");
    }

    #[test]
    fn snapshot_and_restore_summary_files_never_clobbers_ad_hoc_notes_or_delete_rollout() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("agy-cortext");
        fs::create_dir_all(root.join("global/rollout_summaries")).unwrap();
        fs::create_dir_all(root.join("projects/alpha/rollout_summaries")).unwrap();
        fs::create_dir_all(root.join("projects/beta")).unwrap();
        fs::create_dir_all(root.join("extensions/ad_hoc/notes")).unwrap();

        fs::write(root.join("global/memory_summary.md"), "v1\n# orig global\n").unwrap();
        fs::write(root.join("projects/alpha/memory_summary.md"), "v1\n# orig alpha\n").unwrap();
        fs::write(
            root.join("projects/alpha/rollout_summaries/2026-12-25_deleted.md"),
            "to be deleted\n",
        )
        .unwrap();

        let snaps = snapshot_summary_files(&root).unwrap();
        assert_eq!(snaps.len(), 2);
        assert!(!snaps.is_empty());

        // Simulate failed Phase 2 mutation + concurrent ad-hoc note + delete_rollout.
        fs::write(root.join("global/memory_summary.md"), "BROKEN").unwrap();
        fs::remove_file(root.join("projects/alpha/memory_summary.md")).unwrap();
        fs::write(root.join("projects/beta/memory_summary.md"), "SPURIOUS NEW").unwrap();
        fs::write(
            root.join("extensions/ad_hoc/notes/2026-12-25T00-00-00-user-note.md"),
            "must survive rollback\n",
        )
        .unwrap();
        fs::remove_file(root.join("projects/alpha/rollout_summaries/2026-12-25_deleted.md"))
            .unwrap();

        restore_summary_snapshots(&root, &snaps).unwrap();

        assert_eq!(
            fs::read_to_string(root.join("global/memory_summary.md")).unwrap(),
            "v1\n# orig global\n"
        );
        assert_eq!(
            fs::read_to_string(root.join("projects/alpha/memory_summary.md")).unwrap(),
            "v1\n# orig alpha\n"
        );
        assert!(
            !root.join("projects/beta/memory_summary.md").exists(),
            "newly created summary absent from snapshot must be removed"
        );
        assert_eq!(
            fs::read_to_string(
                root.join("extensions/ad_hoc/notes/2026-12-25T00-00-00-user-note.md")
            )
            .unwrap(),
            "must survive rollback\n"
        );
        assert!(
            !root
                .join("projects/alpha/rollout_summaries/2026-12-25_deleted.md")
                .exists(),
            "deleted rollout must remain deleted"
        );
    }

    #[cfg(unix)]
    #[test]
    fn snapshot_and_restore_reject_symlinked_parent_directories() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("agy-cortext");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("memory_summary.md"), "EXTERNAL_SECRET\n").unwrap();

        // Symlinked `global` directory is skipped during snapshot discovery.
        std::os::unix::fs::symlink(&outside, root.join("global")).unwrap();
        let skipped = snapshot_summary_files(&root).unwrap();
        assert!(skipped.is_empty());

        // Restore refuses to write through symlinked `global` or `projects/<scope>`.
        let mut fake_snaps = SummarySnapshots::default();
        fake_snaps.files.insert(
            PathBuf::from("global/memory_summary.md"),
            b"OVERWRITTEN\n".to_vec(),
        );
        let err = restore_summary_snapshots(&root, &fake_snaps).unwrap_err();
        assert!(matches!(err, CoreError::InvalidPath(_)), "unexpected err: {err}");
        assert_eq!(
            fs::read_to_string(outside.join("memory_summary.md")).unwrap(),
            "EXTERNAL_SECRET\n"
        );

        // Also check symlinked `projects/<scope>` parent directory.
        fs::remove_file(root.join("global")).unwrap();
        fs::create_dir_all(root.join("projects")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("projects/alpha")).unwrap();
        let mut proj_snaps = SummarySnapshots::default();
        proj_snaps.files.insert(
            PathBuf::from("projects/alpha/memory_summary.md"),
            b"OVERWRITTEN\n".to_vec(),
        );
        let proj_err = restore_summary_snapshots(&root, &proj_snaps).unwrap_err();
        assert!(
            matches!(proj_err, CoreError::InvalidPath(_)),
            "unexpected err: {proj_err}"
        );
        assert_eq!(
            fs::read_to_string(outside.join("memory_summary.md")).unwrap(),
            "EXTERNAL_SECRET\n"
        );
    }

    #[test]
    fn restore_git_baseline_handles_extensions_ad_hoc_and_runtime_preservation() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("agy-cortext");
        ensure_git_repo(&root).unwrap();

        fs::create_dir_all(root.join("extensions/tracked")).unwrap();
        fs::write(root.join("extensions/tracked/instructions.md"), "original\n").unwrap();
        commit_baseline(&root, "baseline with tracked ext").unwrap().unwrap();

        // Modify tracked extension, add valid ad_hoc note + instructions, add bad ext & root files.
        fs::write(root.join("extensions/tracked/instructions.md"), "mutated\n").unwrap();
        fs::create_dir_all(root.join("extensions/ad_hoc/notes")).unwrap();
        fs::write(root.join("extensions/ad_hoc/instructions.md"), "ad hoc rules\n").unwrap();
        fs::write(
            root.join("extensions/ad_hoc/notes/2026-12-24T00-00-00-keep.md"),
            "keep me\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("extensions/rogue")).unwrap();
        fs::write(root.join("extensions/rogue/bad.sh"), "evil\n").unwrap();
        fs::create_dir_all(root.join("skills/bad")).unwrap();
        fs::write(root.join("skills/bad/SKILL.md"), "bad\n").unwrap();
        fs::write(root.join("stray.txt"), "stray\n").unwrap();

        // Runtime files matching DEFAULT_GITIGNORE_ENTRIES must all survive.
        fs::create_dir_all(root.join(".staging/run1")).unwrap();
        fs::write(root.join(".staging/run1/manifest.json"), "{}").unwrap();
        fs::write(root.join("state.db"), "db").unwrap();
        fs::write(root.join("state.db-wal"), "wal").unwrap();
        fs::write(root.join("config.json"), "{}").unwrap();
        fs::write(root.join("config.json.tmp"), "{}").unwrap();
        fs::write(root.join("update-state.json"), "{}").unwrap();
        fs::write(root.join("update.lock"), "").unwrap();
        fs::write(root.join("custom.lock"), "").unwrap();

        restore_git_baseline(&root).unwrap();

        assert_eq!(
            fs::read_to_string(root.join("extensions/tracked/instructions.md")).unwrap(),
            "original\n"
        );
        assert!(root.join("extensions/ad_hoc/instructions.md").is_file());
        assert!(
            root.join("extensions/ad_hoc/notes/2026-12-24T00-00-00-keep.md")
                .is_file()
        );
        assert!(!root.join("extensions/rogue").exists());
        assert!(!root.join("skills").exists());
        assert!(!root.join("stray.txt").exists());
        assert!(root.join(".git").is_dir());
        assert!(root.join(".gitignore").is_file());
        assert!(root.join(".staging/run1/manifest.json").is_file());
        assert!(root.join("state.db").is_file());
        assert!(root.join("state.db-wal").is_file());
        assert!(root.join("config.json").is_file());
        assert!(root.join("config.json.tmp").is_file());
        assert!(root.join("update-state.json").is_file());
        assert!(root.join("update.lock").is_file());
        assert!(root.join("custom.lock").is_file());
    }

    #[test]
    fn whitelist_rejects_traversal_under_extensions_and_projects() {
        assert!(is_whitelisted_handbook_path("extensions/../x/instructions.md", ChangeStatus::Added).is_none());
        assert!(is_whitelisted_handbook_path("extensions/ad_hoc/notes/sub/a.md", ChangeStatus::Added).is_none());
        assert!(is_whitelisted_handbook_path("extensions/ad_hoc/notes/a.txt", ChangeStatus::Added).is_none());
        assert!(is_whitelisted_handbook_path("projects/../global/MEMORY.md", ChangeStatus::Modified).is_none());
        assert!(is_whitelisted_handbook_path("global/raw_memories.md", ChangeStatus::Added).is_none());
        assert!(is_whitelisted_handbook_path("global/raw_memories.md", ChangeStatus::Deleted).is_some());
    }

    fn test_symlink_dir(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        if std::os::windows::fs::symlink_dir(target, link).is_err() {
            let link_win = link.to_string_lossy().replace('/', "\\");
            let target_win = target.to_string_lossy().replace('/', "\\");
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J", &link_win, &target_win])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .expect("mklink /J fallback");
            assert!(status.success(), "mklink /J failed");
        }
    }

    #[test]
    fn is_own_valid_git_repo_rejects_symlink_and_gitdir_file() {
        let dir = TempDir::new().unwrap();
        let external = dir.path().join("external-repo");
        ensure_git_repo(&external).unwrap();

        // Case 1: `.git` is a symlink pointing to external repo's `.git`.
        let sym_ws = dir.path().join("sym-ws");
        fs::create_dir_all(&sym_ws).unwrap();
        test_symlink_dir(&external.join(".git"), &sym_ws.join(".git"));
        assert!(
            !is_own_valid_git_repo(&sym_ws),
            "symlinked .git must be rejected by is_own_valid_git_repo"
        );
        // remove_memory_symlinks must remove symlinked .git without touching external repo.
        let removed = remove_memory_symlinks(&sym_ws).unwrap();
        assert_eq!(removed, 1);
        assert!(external.join(".git").is_dir());

        // Case 2: `.git` is a `gitdir:` pointer file pointing to external repo's `.git`.
        let gitdir_ws = dir.path().join("gitdir-ws");
        fs::create_dir_all(&gitdir_ws).unwrap();
        fs::write(
            gitdir_ws.join(".git"),
            format!("gitdir: {}\n", external.join(".git").display()),
        )
        .unwrap();
        assert!(
            !is_own_valid_git_repo(&gitdir_ws),
            "gitdir: file must be rejected by is_own_valid_git_repo"
        );
    }

    #[test]
    fn validate_strict_rejects_traversal_and_distinguishes_projects_global() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("agy-cortext");
        ensure_git_repo(&root).unwrap();

        let valid_summary = "v1\n\n## User Profile\nDev\n\n## User preferences\n- Brief\n\n## General Tips\n- Test\n\n## What's in Memory\n- Item\n";
        fs::create_dir_all(root.join("global")).unwrap();
        fs::write(root.join("global/memory_summary.md"), valid_summary).unwrap();
        commit_baseline(&root, "baseline").unwrap().unwrap();

        // Reject traversal, NTFS ADS `:`, and Windows reserved names in repo_id / extra_scopes.
        for bad in ["../escape", "a/b", "a\\b", "foo:bar", "CON", "nul.md", "COM1"] {
            assert!(
                validate_consolidation_workspace_strict(&root, bad, TokenBudgets::default(), &[])
                    .is_err(),
                "expected invalid repo_id error for {bad:?}"
            );
            assert!(
                validate_consolidation_workspace_strict(
                    &root,
                    "demo__12345678",
                    TokenBudgets::default(),
                    &[bad.to_string()],
                )
                .is_err(),
                "expected invalid extra_scope error for {bad:?}"
            );
        }

        // `projects/global/` with rollout summaries but missing `memory_summary.md` MUST fail
        // even though `global/memory_summary.md` is valid (no String key collision!).
        fs::create_dir_all(root.join("projects/global/rollout_summaries")).unwrap();
        fs::write(
            root.join("projects/global/rollout_summaries/2026-12-25_proj.md"),
            "project named global\n",
        )
        .unwrap();
        let err = validate_consolidation_workspace_strict(
            &root,
            "demo__12345678",
            TokenBudgets::default(),
            &[],
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("projects/global/memory_summary.md is missing"),
            "expected projects/global missing summary error, got: {err}"
        );

        // A missing local explicit citation `projects/global/rollout_summaries/missing.md`
        // inside `projects/global/memory_summary.md` MUST be caught (not misclassified as `global`).
        let proj_global_dangling = "v1\n\n## User Profile\nProjGlobal\n\n## User preferences\n- Brief\n\n## General Tips\n- Tip\n\n## What's in Memory\n- projects/global/rollout_summaries/missing_proj_global.md — missing\n";
        fs::write(root.join("projects/global/memory_summary.md"), proj_global_dangling).unwrap();
        let dangling_err = validate_consolidation_workspace_strict(
            &root,
            "demo__12345678",
            TokenBudgets::default(),
            &[],
        )
        .unwrap_err()
        .to_string();
        assert!(
            dangling_err.contains(
                "projects/global/memory_summary.md cites missing rollout summary: rollout_summaries/missing_proj_global.md"
            ),
            "expected projects/global dangling citation error, got: {dangling_err}"
        );

        // Fixing `projects/global/memory_summary.md` and adding a valid cross-scope citation
        // from `global/memory_summary.md` to `projects/global/rollout_summaries/2026-12-25_proj.md`
        // MUST pass strict validation (must NOT falsely fail as a missing `global` rollout).
        let proj_global_valid = "v1\n\n## User Profile\nProjGlobal\n\n## User preferences\n- Brief\n\n## General Tips\n- Tip\n\n## What's in Memory\n- projects/global/rollout_summaries/2026-12-25_proj.md — ok\n";
        let global_with_cross_ref = "v1\n\n## User Profile\nDev\n\n## User preferences\n- Brief\n\n## General Tips\n- Cross-ref projects/global/rollout_summaries/2026-12-25_proj.md\n\n## What's in Memory\n- Item\n";
        fs::write(root.join("projects/global/memory_summary.md"), proj_global_valid).unwrap();
        fs::write(root.join("global/memory_summary.md"), global_with_cross_ref).unwrap();
        assert!(
            validate_consolidation_workspace_strict(
                &root,
                "demo__12345678",
                TokenBudgets::default(),
                &[],
            )
            .is_ok(),
            "valid cross-scope citation to projects/global from global/memory_summary.md must pass"
        );

        // Dynamic fence length prevents embedded triple backticks from closing diff fence.
        let diff = WorkspaceDiff {
            changes: vec![WorkspaceChange {
                status: ChangeStatus::Modified,
                path: "global/memory_summary.md".into(),
            }],
            unified_diff: "+```rust\n+fn main() {}\n+```\n".into(),
        };
        let rendered = render_workspace_diff_file(&diff);
        assert!(rendered.contains("````diff\n"), "expected 4-backtick fence in:\n{rendered}");
        assert!(rendered.ends_with("````\n"), "expected 4-backtick closing fence in:\n{rendered}");
    }

    #[test]
    fn reset_git_repository_sets_autocrlf_false_and_preserves_on_error() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("agy-cortext");
        ensure_git_repo(&root).unwrap();
        fs::create_dir_all(root.join("global")).unwrap();
        fs::write(root.join("global/note.md"), "line1\nline2\n").unwrap();
        let _ = commit_baseline(&root, "initial").unwrap().unwrap();

        let reset_sha = reset_git_repository(&root, "clean reset").unwrap().unwrap();
        let autocrlf = run_git(&root, &["config", "--local", "--get", "core.autocrlf"]).unwrap();
        assert_eq!(autocrlf.trim(), "false");

        // Trigger commit failure (empty commit message) -> existing .git baseline must survive intact!
        let err = reset_git_repository(&root, "");
        assert!(err.is_err(), "empty commit message should fail reset_git_repository");
        assert!(is_own_valid_git_repo(&root), "original .git must be restored on error");
        assert_eq!(
            current_head_sha(&root).unwrap().as_deref(),
            Some(reset_sha.as_str()),
            "original HEAD commit must be preserved when reset fails"
        );
    }

    #[test]
    fn has_actionable_git_status_readonly_preserves_workspace_diff() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("agy-cortext");
        ensure_git_repo(&root).unwrap();
        fs::create_dir_all(root.join("global")).unwrap();
        fs::write(root.join("global/memory_summary.md"), "v1\ncontent\n").unwrap();

        let diff_path = root.join(WORKSPACE_DIFF_FILENAME);
        fs::write(&diff_path, "# in-progress diff\n").unwrap();

        let entries = has_actionable_git_status_readonly(&root).unwrap();
        assert!(
            diff_path.exists(),
            "readonly git status check MUST NEVER delete phase2_workspace_diff.md"
        );
        assert_eq!(
            entries,
            vec![("??".to_string(), "global/memory_summary.md".to_string())]
        );
    }

    #[test]
    fn compute_workspace_diff_preserves_existing_workspace_diff_file() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("agy-cortext");
        ensure_git_repo(&root).unwrap();
        fs::create_dir_all(root.join("global")).unwrap();
        fs::write(root.join("global/memory_summary.md"), "v1\ncontent\n").unwrap();

        let diff_path = root.join(WORKSPACE_DIFF_FILENAME);
        fs::write(&diff_path, "# active phase2 diff sentinel\n").unwrap();

        let diff = compute_workspace_diff(&root).unwrap();
        assert!(
            diff_path.is_file(),
            "compute_workspace_diff MUST NOT delete an active phase2_workspace_diff.md"
        );
        assert_eq!(
            fs::read_to_string(&diff_path).unwrap(),
            "# active phase2 diff sentinel\n"
        );
        assert_eq!(diff.changes.len(), 1);
        assert_eq!(diff.changes[0].path, "global/memory_summary.md");
    }
}
