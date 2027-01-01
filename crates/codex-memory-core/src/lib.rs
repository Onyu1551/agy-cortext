//! Reusable Codex V2-derived two-phase memory core for `agy-cortext`.
//!
//! Modules and prompt templates in this crate are adapted from `openai/codex`
//! (`codex-rs/memories/`, Apache-2.0, `MemoryVersion::V2`) and intentionally decoupled
//! from `codex-core`, `codex-state`, `codex-protocol`, and Antigravity-specific code.
//! See `upstream/UPSTREAM_SYNC.md` for the upstream file mapping and sync playbook.

pub mod error;
pub mod extensions;
pub mod local_backend;
pub mod patch;
pub mod phase1_output;
pub mod prompts;
pub mod redact;
pub mod selection;
pub mod storage;
pub mod workspace;
pub mod workspace_lock;

pub use error::CoreError;
pub use extensions::{
    AD_HOC_EXTENSION_NAME, AD_HOC_NOTES_SUBDIR, AdHocNote, EXTENSION_INSTRUCTIONS_FILENAME,
    EXTENSION_RESOURCE_RETENTION_DAYS, EXTENSION_RESOURCES_SUBDIR, EXTENSIONS_SUBDIR,
    ExtensionFile, ExtensionInfo, add_ad_hoc_note, discover_extensions, list_ad_hoc_notes,
    prune_old_extension_resources, remove_ad_hoc_note, seed_ad_hoc_extension,
};
pub use local_backend::{
    AddAdHocMemoryNoteRequest, AddAdHocMemoryNoteResponse, DEFAULT_LIST_MAX_RESULTS,
    DEFAULT_READ_MAX_TOKENS, DEFAULT_SEARCH_MAX_RESULTS, ListMemoriesRequest, ListMemoriesResponse,
    LocalMemoriesBackend, MAX_LIST_RESULTS, MAX_SEARCH_RESULTS, MemoriesBackendError, MemoryEntry,
    MemoryEntryType, MemorySearchMatch, ReadMemoryRequest, ReadMemoryResponse, SearchMatchMode,
    SearchMemoriesRequest, SearchMemoriesResponse,
};
pub use patch::{ScopedPhase2Output, scoped_phase2_output_schema};
pub use phase1_output::{
    PHASE1_ROLLOUT_SUMMARY_MAX_BYTES, Phase1Output, Stage1Record, phase1_output_schema,
};
pub use prompts::{
    DEFAULT_GLOBAL_MAX_CHARS, DEFAULT_GLOBAL_MAX_TOKENS, DEFAULT_PROJECT_MAX_CHARS,
    DEFAULT_PROJECT_MAX_TOKENS, Phase1InputParams, Phase2ConsolidationParams, TokenBudgets,
    format_extensions_prompt_block, render_phase1_input, render_phase1_system,
    render_phase2_consolidation, render_phase2_consolidation_with_extensions,
};
pub use redact::{
    REDACTED_PRIVATE, REDACTED_SECRET, contains_redacted_targets, estimate_tokens, redact_text,
};
pub use selection::{
    CitedSelectionPolicy, DEFAULT_CITED_GLOBAL_MAX_UNUSED_DAYS,
    DEFAULT_CITED_PROJECT_MAX_UNUSED_DAYS, DEFAULT_GLOBAL_MAX_UNUSED_DAYS, DEFAULT_MAX_SELECTED,
    DEFAULT_MAX_UNUSED_DAYS, PruneReason, PrunedRecord, SelectionPolicy, SelectionResult,
    cited_thread_ids_from_summary, select_phase2_memories, select_phase2_memories_with_citations,
};
pub use storage::{
    CODEX_V2_SUMMARY_MAX_BYTES, DEFAULT_GLOBAL_SIGNAL_MAX_BYTES,
    DEFAULT_GLOBAL_STANDALONE_ROLLOUT_MAX_BYTES, MemoryPaths, MemoryScope,
    REQUIRED_SUMMARY_HEADINGS, extract_cited_rollout_filenames,
    extract_local_cited_rollout_filenames, remove_obsolete_v1_files, render_global_signal_rollout,
    rollout_summary_file_stem, sync_rollout_summaries, truncate_memory_summary,
    validate_memory_summary, validate_memory_summary_strict,
};
pub use workspace::{
    ChangeStatus, DEFAULT_GITIGNORE_ENTRIES, SummarySnapshots, WORKSPACE_DIFF_FILENAME,
    WORKSPACE_DIFF_MAX_BYTES, WorkspaceChange, WorkspaceDiff, commit_baseline,
    compute_workspace_diff, current_head_sha, ensure_default_gitignore, ensure_git_repo,
    generate_workspace_diff, has_actionable_git_status_readonly, has_workspace_changes,
    is_own_valid_git_repo, remove_memory_symlinks, remove_workspace_diff,
    render_workspace_diff_file,
    reset_git_repository, restore_git_baseline, restore_summary_snapshots,
    snapshot_summary_files, validate_consolidation_workspace_strict,
};
pub use workspace_lock::MemoryWorkspaceLock;

/// Strips trailing path separators (and trailing `.` components) while preserving
/// filesystem roots (`/` or `C:\`) so `fs::symlink_metadata` inspects a symlink itself
/// rather than following it.
pub(crate) fn strip_trailing_separators(path: &std::path::Path) -> std::path::PathBuf {
    path.components().collect()
}

/// Returns `true` if `name` matches a Windows reserved DOS device basename
/// (`CON`, `PRN`, `AUX`, `NUL`, `COM1`..`COM9`, `LPT1`..`LPT9`), case-insensitively,
/// with or without extensions or trailing dots/spaces.
pub(crate) fn is_windows_reserved_name(name: &str) -> bool {
    let trimmed = name.trim_end_matches([' ', '.']);
    let stem = trimmed
        .split('.')
        .next()
        .unwrap_or(trimmed)
        .trim_end_matches(' ');
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Returns a backtick fence string strictly longer than any backtick run in `content`
/// (minimum 3 backticks) so embedded fenced code blocks cannot break out of Markdown fences.
pub(crate) fn markdown_fence_for(content: &str) -> String {
    let mut max_run = 0usize;
    let mut current_run = 0usize;
    for byte in content.bytes() {
        if byte == b'`' {
            current_run += 1;
            if current_run > max_run {
                max_run = current_run;
            }
        } else {
            current_run = 0;
        }
    }
    "`".repeat(max_run.max(2) + 1)
}
