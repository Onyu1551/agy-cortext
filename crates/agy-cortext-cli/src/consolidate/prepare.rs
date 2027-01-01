//! Phase 0 staging (`prepare`): expire stale leases, select eligible sessions and
//! separated project/global Engram observation batches, redact transcripts, and stage inputs.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use codex_memory_core::extensions::{prune_old_extension_resources, seed_ad_hoc_extension};
use codex_memory_core::prompts::{Phase1InputParams, render_phase1_input, render_phase1_system};
use codex_memory_core::redact::redact_text;
use codex_memory_core::storage::MemoryPaths;
use codex_memory_core::workspace::ensure_git_repo;
use codex_memory_core::workspace_lock::MemoryWorkspaceLock;
use serde_json::{Value, json};

use crate::config::{BACKEND_GATEWAY, Ctx, DEFAULT_PHASE1_MAX_CHARS, IN_FLIGHT_RUN_WINDOW_MINUTES};
use crate::engram::{
    CONSOLIDATED_TOPIC_PREFIX, EngramObservation, EngramReader, EngramWatermark, advance_watermark,
    render_observations,
};
use crate::external_sessions::SessionSource;
use crate::gateway::{phase1_char_budget_from_context_window, resolve_model_context_window};
use crate::repo_id::{hash8, normalize_engram_project, read_git_branch, resolve_repo};
use crate::sessions::{eligible_sessions_with_selection, load_index, parse_unit_transcript};
use crate::state_db::{SessionRow, StateDb, now_rfc3339, status};
use crate::transcript::{DEFAULT_PHASE1_MAX_LINES, EligibilityOpts, render_transcript_bounded};

use super::phase1::{build_phase1_batches, count_lines_in_str, render_phase1_plan};
use super::{
    ENGRAM_OBSERVATION_MAX_CHARS, ENGRAM_UNIT_MAX_BYTES_NATIVE, EngramUnitWatermark,
    GLOBAL_SCOPE_ID, LEASE_DURATION_MINUTES, MAX_ENGRAM_OBSERVATIONS, Manifest, ManifestUnit,
    NATIVE_FALLBACK_MAX_LINES, PrepareOpts, UnitKind, WORKSPACE_LOCK_TIMEOUT, clean_stale_staging,
    clip_utf8_bytes, detect_orphan_scopes, has_actionable_workspace_changes, new_owner_token,
    new_run_id, staging_dir, write_json,
};

/// Pack oldest-first Engram observations into `max_bytes` UTF-8 budget so watermarks
/// NEVER advance past observations dropped due to size truncation.
///
/// Always includes at least the first observation (clipped if alone > `max_bytes`)
/// so the cursor makes forward progress even on oversized single records.
pub(super) fn pack_engram_observations_oldest_first(
    observations: &[EngramObservation],
    max_bytes: usize,
) -> (String, Vec<EngramObservation>, bool) {
    if observations.is_empty() {
        return (String::new(), Vec::new(), false);
    }
    let mut rendered = String::new();
    let mut included = Vec::new();
    let mut truncated = false;

    for obs in observations {
        let single = redact_text(&render_observations(
            std::slice::from_ref(obs),
            ENGRAM_OBSERVATION_MAX_CHARS,
        ));
        if included.is_empty() {
            if single.len() > max_bytes {
                rendered.push_str(&clip_utf8_bytes(&single, max_bytes));
                included.push(obs.clone());
                if observations.len() > 1 {
                    truncated = true;
                }
                break;
            }
            rendered.push_str(&single);
            included.push(obs.clone());
            continue;
        }
        let sep = if rendered.ends_with('\n') { "\n" } else { "\n\n" };
        if rendered.len() + sep.len() + single.len() > max_bytes {
            truncated = true;
            break;
        }
        rendered.push_str(sep);
        rendered.push_str(&single);
        included.push(obs.clone());
    }

    (rendered, included, truncated)
}

/// Truncate oldest-first rendered Engram observations down to `max_bytes`, keeping
/// the newest observations intact on UTF-8/entry boundaries (used for native fallback re-staging).
pub(super) fn truncate_engram_rendered_newest(rendered: &str, max_bytes: usize) -> String {
    if rendered.len() <= max_bytes {
        return rendered.to_string();
    }
    const NOTICE: &str = "[... older Engram observations omitted to fit budget ...]\n\n";
    if max_bytes <= NOTICE.len() + 8 {
        let mut cut = max_bytes;
        while !rendered.is_char_boundary(cut) {
            cut -= 1;
        }
        return rendered[..cut].to_string();
    }
    let tail_budget = max_bytes - NOTICE.len();
    let mut start = rendered.len().saturating_sub(tail_budget);
    while start < rendered.len() && !rendered.is_char_boundary(start) {
        start += 1;
    }
    if let Some(rel_hdr) = rendered[start..].find("### engram #") {
        start += rel_hdr;
    } else if let Some(rel_nl) = rendered[start..].find('\n') {
        start += rel_nl + 1;
    }
    format!("{NOTICE}{}", &rendered[start..])
}

#[derive(Debug, Clone)]
struct KnownRepoMapping {
    engram_project: String,
    aliases: Vec<String>,
    workspace: Option<PathBuf>,
    git_branch: Option<String>,
}

fn build_known_repo_mappings(
    paths: &MemoryPaths,
    db: &StateDb,
    primary_repo: &crate::repo_id::RepoInfo,
    primary_cwd: &Path,
    primary_branch: Option<&str>,
    units: &[ManifestUnit],
) -> BTreeMap<String, KnownRepoMapping> {
    let mut map: BTreeMap<String, KnownRepoMapping> = BTreeMap::new();
    map.insert(
        primary_repo.repo_id.clone(),
        KnownRepoMapping {
            engram_project: primary_repo.engram_project.clone(),
            aliases: primary_repo.engram_aliases(),
            workspace: Some(primary_cwd.to_path_buf()),
            git_branch: primary_branch.map(str::to_string),
        },
    );

    for u in units {
        let Some(rid) = u.repo_id.as_deref().filter(|s| !s.is_empty() && *s != GLOBAL_SCOPE_ID) else {
            continue;
        };
        if let Some(ws) = u.workspace.as_deref().filter(|w| w.is_dir()) {
            let info = resolve_repo(ws);
            if info.repo_id == rid {
                map.entry(rid.to_string()).or_insert_with(|| KnownRepoMapping {
                    engram_project: info.engram_project.clone(),
                    aliases: info.engram_aliases(),
                    workspace: Some(ws.to_path_buf()),
                    git_branch: u.git_branch.clone(),
                });
                continue;
            }
        }
        if let Some(proj) = u.engram_project.as_deref().filter(|s| !s.is_empty()) {
            let mut aliases = vec![proj.to_string()];
            for alias in [rid.to_lowercase(), normalize_engram_project(rid)] {
                if !aliases.contains(&alias) {
                    aliases.push(alias);
                }
            }
            map.entry(rid.to_string()).or_insert_with(|| KnownRepoMapping {
                engram_project: proj.to_string(),
                aliases,
                workspace: u.workspace.clone().filter(|w| w.is_dir()),
                git_branch: u.git_branch.clone(),
            });
        }
    }

    let mut extra_ids = BTreeSet::new();
    if let Ok(ids) = db.list_known_repo_ids() {
        extra_ids.extend(ids);
    }
    if let Ok(entries) = fs::read_dir(paths.projects_dir()) {
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                let name = entry.file_name().to_string_lossy().to_string();
                if !name.is_empty() && !name.starts_with('.') {
                    extra_ids.insert(name);
                }
            }
        }
    }

    // Count slug occurrences so ambiguous bare slugs across two distinct hashes don't cross-match.
    let mut slug_counts: HashMap<String, usize> = HashMap::new();
    let all_ids: BTreeSet<String> = map.keys().cloned().chain(extra_ids.iter().cloned()).collect();
    for rid in &all_ids {
        if let Some((slug, _)) = rid.rsplit_once("__")
            && !slug.is_empty()
        {
            *slug_counts.entry(slug.to_lowercase()).or_insert(0) += 1;
        }
    }

    for rid in extra_ids {
        if map.contains_key(&rid) {
            continue;
        }
        let mut aliases = vec![rid.to_lowercase(), normalize_engram_project(&rid)];
        let mut engram_project = rid.clone();
        if let Some((slug, _)) = rid.rsplit_once("__")
            && !slug.is_empty()
            && slug_counts.get(&slug.to_lowercase()).copied().unwrap_or(0) == 1
        {
            engram_project = slug.to_string();
            for cand in [slug.to_lowercase(), slug.to_lowercase().replace('-', "_")] {
                if !aliases.contains(&cand) {
                    aliases.push(cand);
                }
            }
        }
        map.insert(
            rid,
            KnownRepoMapping {
                engram_project,
                aliases,
                workspace: None,
                git_branch: None,
            },
        );
    }
    map
}

fn match_engram_project_to_repo(
    raw_project: &str,
    mappings: &BTreeMap<String, KnownRepoMapping>,
) -> Option<String> {
    let needle = raw_project.trim().to_lowercase();
    if needle.is_empty() || needle == GLOBAL_SCOPE_ID {
        return None;
    }
    let needle_norm = normalize_engram_project(&needle);
    for (rid, m) in mappings {
        if m.aliases
            .iter()
            .any(|a| a.eq_ignore_ascii_case(&needle) || normalize_engram_project(a) == needle_norm)
        {
            return Some(rid.clone());
        }
    }
    None
}

// ----------------------------------------------------------------- prepare

pub fn prepare(ctx: &Ctx, opts: &PrepareOpts) -> Result<Value> {
    let _lock = MemoryWorkspaceLock::acquire_with_timeout(&ctx.memory_root, WORKSPACE_LOCK_TIMEOUT)
        .context("acquire memory workspace lock")?;
    prepare_locked(ctx, opts)
}

pub(super) fn prepare_locked(ctx: &Ctx, opts: &PrepareOpts) -> Result<Value> {
    let paths = ctx.memory_paths();
    paths.ensure_root_layout().context("initialize memory root")?;
    ensure_git_repo(paths.root()).context("initialize memory git repo")?;
    let now = ctx.current_time();
    let _ = prune_old_extension_resources(paths.root(), now);
    clean_stale_staging(ctx);

    let repo = resolve_repo(&opts.cwd);
    let repo_id = repo.repo_id.clone();
    let repo_branch = repo.git_root.as_deref().and_then(read_git_branch);

    let db = StateDb::open_resilient(&ctx.state_db_path())?;
    let _ = db.expire_stale_runs(now);
    if let Some(active) =
        db.active_workspace_lease(now, chrono::Duration::minutes(IN_FLIGHT_RUN_WINDOW_MINUTES))?
    {
        bail!(
            "another consolidation run is already active: run_id={} repo_id={} started_at={} lease_expires_at={}",
            active.run_id,
            active.repo_id.as_deref().unwrap_or("?"),
            active.started_at.as_deref().unwrap_or("?"),
            active.lease_expires_at.as_deref().unwrap_or("?")
        );
    }

    let orphan_scopes = if opts.sources.is_external_only() {
        Vec::new()
    } else {
        detect_orphan_scopes(&paths, &db, opts.all_repos, &repo_id)
    };

    let run_id = new_run_id(now, &repo_id);
    let staging = staging_dir(ctx, &run_id)?;
    let sessions_dir = staging.join("sessions");

    let rows = db.all_sessions()?;
    let index = if opts.sources.includes_antigravity() {
        load_index(ctx)
    } else {
        crate::transcript::ConversationIndex::default()
    };
    let mut elig = EligibilityOpts::for_ctx(ctx, opts.days);
    elig.current_conversation = opts.current_conversation.clone();
    elig.include_subagents = opts.include_subagents;
    if let Some(mins) = opts.min_idle_override {
        elig.min_idle_secs = (mins as f64) * 60.0;
    } else if opts.session_ids.is_some() {
        // Explicitly selected sessions exempt the idle cooldown (DSH `session.lock` still blocks).
        elig.min_idle_secs = 0.0;
    }
    let session_id_set: Option<HashSet<String>> = opts
        .session_ids
        .as_ref()
        .map(|ids| ids.iter().cloned().collect());
    let target_repo = if let Some(explicit_repo) = opts.target_repo_override.as_deref() {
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
        &opts.sources,
        session_id_set.as_ref(),
        opts.include_archived,
        true,
    );

    // Dynamic Phase 1 per-unit budget from model context window in gateway mode (no hardcoded 100KB / 2000-line cap).
    let (phase1_max_bytes, phase1_max_lines, engram_max_bytes) =
        if ctx.phase1.backend == BACKEND_GATEWAY {
            let max_bytes = if ctx.phase1_max_chars_explicit {
                ctx.phase1_max_chars
            } else {
                let api_key_env = (!ctx.phase1.gateway_api_key_env.trim().is_empty())
                    .then_some(ctx.phase1.gateway_api_key_env.trim());
                let ctx_window = (!ctx.phase1.gateway_model.trim().is_empty())
                    .then(|| {
                        resolve_model_context_window(
                            &ctx.phase1.gateway_url,
                            api_key_env,
                            &ctx.phase1.gateway_model,
                        )
                    })
                    .flatten();
                phase1_char_budget_from_context_window(ctx_window)
            };
            (max_bytes, usize::MAX, max_bytes)
        } else {
            (
                ctx.effective_phase1_max_bytes(),
                DEFAULT_PHASE1_MAX_LINES,
                ENGRAM_UNIT_MAX_BYTES_NATIVE,
            )
        };

    let mut staged_files: Vec<(PathBuf, String)> = Vec::new();
    let mut units = Vec::new();
    for cand in candidates {
        let parsed_unit = match parse_unit_transcript(cand.source_kind, &cand.file.transcript_path) {
            Ok(p) => p,
            Err(err) => {
                eprintln!(
                    "agy-cortext: skipping {}: {err:#}",
                    cand.file.transcript_path.display()
                );
                continue;
            }
        };
        if parsed_unit.is_migrated_copy
            || parsed_unit.is_consolidation
            || (!opts.include_subagents && parsed_unit.is_subagent)
        {
            continue;
        }
        let parsed = parsed_unit.transcript;
        let unit_branch = parsed.git_branch.clone().or_else(|| cand.git_branch.clone());
        let mut unit = ManifestUnit {
            conversation_id: cand.file.conversation_id.clone(),
            kind: UnitKind::Session,
            source_kind: cand.source_kind,
            title: cand.title.clone(),
            repo_id: cand.repo_id.clone(),
            engram_project: cand.engram_project.clone().or_else(|| {
                cand.workspace
                    .as_deref()
                    .filter(|w| w.is_dir())
                    .map(|ws| resolve_repo(ws).engram_project)
            }),
            workspace: cand.workspace.clone(),
            git_branch: unit_branch.clone(),
            transcript_path: Some(cand.file.transcript_path.clone()),
            mtime: Some(cand.file.mtime),
            line_count: Some(parsed.line_count as i64),
            first_ts: parsed.first_ts.clone(),
            last_ts: parsed.last_ts.clone(),
            input_path: None,
            input_chars: 0,
            auto_noop: false,
        };
        if parsed.user_turns == 0 || parsed.entries.is_empty() {
            unit.auto_noop = true;
        } else {
            let rendered_body =
                render_transcript_bounded(&parsed, phase1_max_bytes, phase1_max_lines);
            let contents = if cand.source_kind.is_external() {
                format!(
                    "Source agent: {}\n\n{rendered_body}",
                    cand.source_kind.display_label()
                )
            } else {
                rendered_body
            };
            let cwd = cand
                .workspace
                .clone()
                .unwrap_or_else(|| PathBuf::from("unknown"));
            let input = render_phase1_input(&Phase1InputParams {
                rollout_path: &cand.file.transcript_path,
                rollout_cwd: &cwd,
                repo_id: cand.repo_id.as_deref().unwrap_or(GLOBAL_SCOPE_ID),
                rollout_git_branch: unit_branch.as_deref(),
                rollout_contents: &contents,
                engram_observations: None,
                max_input_chars: None,
            });
            let input = redact_text(&input);
            let path = sessions_dir.join(format!("{}.md", unit.conversation_id));
            unit.input_chars = input.chars().count();
            unit.input_path = Some(path.clone());
            staged_files.push((path, input));
        }
        units.push(unit);
    }

    // Separated Engram ingestion (Q10):
    // - Project-scoped observations via `fetch_project_since_batch` (never mixed with global/personal)
    // - Dedicated global/personal unit via `fetch_global_since_batch` (`repo_id = None`)
    // - Multi-repo (`all_repos = true`) pulls active projects via `active_projects_since`
    // - Watermarks advance strictly across observations that survived truncation.
    let mut engram_count = 0usize;
    let mut engram_batch_topics_set: BTreeSet<String> = BTreeSet::new();
    let mut prev_engram_watermark = db.get_engram_watermark(&repo_id).unwrap_or_default();
    let mut engram_watermark = prev_engram_watermark.clone();
    let mut engram_has_more = false;
    let mut engram_unit_watermarks: Vec<EngramUnitWatermark> = Vec::new();
    let mut engram_rendered_files: Vec<(String, String)> = Vec::new();

    // Explicit external-only imports skip Engram batch ingestion so only requested external sessions run.
    let engram_reader = if opts.sources.is_external_only() {
        Ok(None)
    } else {
        EngramReader::open(&ctx.engram_db_path())
    };
    match engram_reader {
        Ok(Some(reader)) => {
            let repo_mappings = build_known_repo_mappings(
                &paths,
                &db,
                &repo,
                &opts.cwd,
                repo_branch.as_deref(),
                &units,
            );
            let mut target_repo_ids: Vec<String> = vec![repo_id.clone()];
            if opts.all_repos {
                match reader.active_projects_since(&EngramWatermark::default()) {
                    Ok(active_projects) => {
                        for proj in active_projects {
                            if let Some(mapped_rid) =
                                match_engram_project_to_repo(&proj, &repo_mappings)
                                && !target_repo_ids.contains(&mapped_rid)
                            {
                                target_repo_ids.push(mapped_rid);
                            }
                        }
                    }
                    Err(err) => eprintln!("agy-cortext: engram active_projects_since failed: {err:#}"),
                }
            }

            // 1. Project-scoped Engram units.
            for target_rid in target_repo_ids {
                let Some(mapping) = repo_mappings.get(&target_rid) else {
                    continue;
                };
                let prev_wm = db.get_engram_watermark(&target_rid).unwrap_or_default();
                match reader.fetch_project_since_batch(
                    &prev_wm,
                    &mapping.aliases,
                    MAX_ENGRAM_OBSERVATIONS,
                ) {
                    Ok(batch) => {
                        if batch.observations.is_empty() {
                            if target_rid == repo_id {
                                prev_engram_watermark = prev_wm.clone();
                                engram_watermark = prev_wm;
                            }
                            continue;
                        }
                        let (rendered, included, truncated) = pack_engram_observations_oldest_first(
                            &batch.observations,
                            engram_max_bytes,
                        );
                        let next_wm = advance_watermark(&prev_wm, &included);
                        engram_has_more |= batch.has_more || truncated;
                        engram_count += included.len();
                        for obs in &included {
                            if let Some(tk) = obs.topic_key.as_deref().map(str::trim)
                                && !tk.is_empty()
                                && !tk.to_ascii_lowercase().starts_with(CONSOLIDATED_TOPIC_PREFIX)
                            {
                                engram_batch_topics_set.insert(tk.to_string());
                            }
                        }
                        if target_rid == repo_id {
                            prev_engram_watermark = prev_wm.clone();
                            engram_watermark = next_wm.clone();
                        }
                        let unit_id = if target_rid == repo_id {
                            format!("engram-{run_id}")
                        } else {
                            format!("engram-{}-{run_id}", hash8(&target_rid))
                        };
                        let unit_cwd = mapping
                            .workspace
                            .clone()
                            .unwrap_or_else(|| opts.cwd.clone());
                        let input = redact_text(&render_phase1_input(&Phase1InputParams {
                            rollout_path: &ctx.engram_db_path(),
                            rollout_cwd: &unit_cwd,
                            repo_id: &target_rid,
                            rollout_git_branch: mapping.git_branch.as_deref(),
                            rollout_contents: "(No conversation transcript for this unit: it batches the project-scoped Engram observations \
                                               saved in real time since the last consolidation. Extract the durable memories they contain.)",
                            engram_observations: Some(&rendered),
                            max_input_chars: None,
                        }));
                        let path = sessions_dir.join(format!("{unit_id}.md"));
                        units.push(ManifestUnit {
                            conversation_id: unit_id.clone(),
                            kind: UnitKind::Engram,
                            source_kind: SessionSource::Antigravity,
                            title: Some(format!(
                                "{} new Engram observations ({target_rid})",
                                included.len()
                            )),
                            repo_id: Some(target_rid.clone()),
                            engram_project: Some(mapping.engram_project.clone()),
                            workspace: Some(unit_cwd),
                            git_branch: mapping.git_branch.clone(),
                            transcript_path: None,
                            mtime: None,
                            line_count: None,
                            first_ts: included.first().and_then(|o| o.created_at.clone()),
                            last_ts: included.last().and_then(|o| o.updated_at.clone()),
                            input_chars: input.chars().count(),
                            input_path: Some(path.clone()),
                            auto_noop: false,
                        });
                        engram_unit_watermarks.push(EngramUnitWatermark {
                            unit_id: unit_id.clone(),
                            scope: target_rid,
                            prev_watermark: prev_wm,
                            next_watermark: next_wm,
                        });
                        engram_rendered_files.push((unit_id, rendered));
                        staged_files.push((path, input));
                    }
                    Err(err) => {
                        eprintln!("agy-cortext: engram project read ({target_rid}) failed: {err:#}");
                    }
                }
            }

            // 2. Dedicated global/personal Engram unit (`repo_id = None`).
            let global_prev_wm = db.get_engram_watermark(GLOBAL_SCOPE_ID).unwrap_or_default();
            match reader.fetch_global_since_batch(&global_prev_wm, MAX_ENGRAM_OBSERVATIONS) {
                Ok(batch) if !batch.observations.is_empty() => {
                    let (rendered, included, truncated) = pack_engram_observations_oldest_first(
                        &batch.observations,
                        engram_max_bytes,
                    );
                    let next_wm = advance_watermark(&global_prev_wm, &included);
                    engram_has_more |= batch.has_more || truncated;
                    engram_count += included.len();
                    for obs in &included {
                        if let Some(tk) = obs.topic_key.as_deref().map(str::trim)
                            && !tk.is_empty()
                            && !tk.to_ascii_lowercase().starts_with(CONSOLIDATED_TOPIC_PREFIX)
                        {
                            engram_batch_topics_set.insert(tk.to_string());
                        }
                    }
                    let unit_id = format!("engram-global-{run_id}");
                    let input = redact_text(&render_phase1_input(&Phase1InputParams {
                        rollout_path: &ctx.engram_db_path(),
                        rollout_cwd: &ctx.home,
                        repo_id: GLOBAL_SCOPE_ID,
                        rollout_git_branch: None,
                        rollout_contents: "(No conversation transcript for this unit: it batches the global/personal Engram observations \
                                           saved in real time since the last consolidation. Extract cross-project preferences and durable global memories.)",
                        engram_observations: Some(&rendered),
                        max_input_chars: None,
                    }));
                    let path = sessions_dir.join(format!("{unit_id}.md"));
                    units.push(ManifestUnit {
                        conversation_id: unit_id.clone(),
                        kind: UnitKind::Engram,
                        source_kind: SessionSource::Antigravity,
                        title: Some(format!(
                            "{} new global Engram observations",
                            included.len()
                        )),
                        repo_id: None,
                        engram_project: Some(GLOBAL_SCOPE_ID.to_string()),
                        workspace: None,
                        git_branch: None,
                        transcript_path: None,
                        mtime: None,
                        line_count: None,
                        first_ts: included.first().and_then(|o| o.created_at.clone()),
                        last_ts: included.last().and_then(|o| o.updated_at.clone()),
                        input_chars: input.chars().count(),
                        input_path: Some(path.clone()),
                        auto_noop: false,
                    });
                    engram_unit_watermarks.push(EngramUnitWatermark {
                        unit_id: unit_id.clone(),
                        scope: GLOBAL_SCOPE_ID.to_string(),
                        prev_watermark: global_prev_wm,
                        next_watermark: next_wm,
                    });
                    engram_rendered_files.push((unit_id, rendered));
                    staged_files.push((path, input));
                }
                Ok(_) => {}
                Err(err) => eprintln!("agy-cortext: engram global read failed: {err:#}"),
            }
        }
        Ok(None) => {}
        Err(err) => eprintln!("agy-cortext: engram db unavailable: {err:#}"),
    }

    let work_units_empty = !units.iter().any(|u| !u.auto_noop);
    let dirty_on_disk = if opts.sources.is_external_only() {
        false
    } else {
        has_actionable_workspace_changes(paths.root())
    };
    let effective_orphans_empty = opts.sources.is_external_only() || orphan_scopes.is_empty();
    // Fix nothing_to_do lease leak: check before calling start_run_with_lease or writing staging files.
    if work_units_empty && effective_orphans_empty && !dirty_on_disk {
        let now_done = ctx.current_time();
        let now_s = now_rfc3339(now_done);
        let mut auto_noop_marked = 0usize;
        for unit in units
            .iter()
            .filter(|u| u.kind == UnitKind::Session && u.auto_noop)
        {
            db.upsert_session(
                &SessionRow {
                    conversation_id: unit.conversation_id.clone(),
                    source_path: unit
                        .transcript_path
                        .as_ref()
                        .map(|p| p.to_string_lossy().to_string()),
                    repo_id: unit.repo_id.clone(),
                    last_mtime: unit.mtime,
                    last_line_count: unit.line_count,
                    consolidated_at: Some(now_s.clone()),
                    status: Some(status::NOOP.to_string()),
                    run_id: Some(run_id.clone()),
                    fail_count: 0,
                    retry_after: None,
                    last_error: None,
                },
                now_done,
            )?;
            auto_noop_marked += 1;
        }
        return Ok(json!({
            "run_id": run_id,
            "repo_id": repo_id,
            "memory_root": ctx.memory_root,
            "staging_dir": Value::Null,
            "sessions": units.iter().filter(|u| u.kind == UnitKind::Session).map(|u| json!({
                "conversation_id": u.conversation_id,
                "source_kind": u.source_kind.as_str(),
                "title": u.title,
                "repo_id": u.repo_id,
                "input_path": u.input_path,
                "input_chars": u.input_chars,
                "auto_noop": u.auto_noop,
            })).collect::<Vec<_>>(),
            "units": [],
            "units_count": 0,
            "phase1_batches": [],
            "phase1_batches_count": 0,
            "orphan_scopes": [],
            "engram_observations_count": engram_count,
            "engram_has_more": engram_has_more,
            "auto_noop_marked": auto_noop_marked,
            "nothing_to_do": true,
            "lease_acquired": false,
        }));
    }

    // Materialize staging directory, seed ad_hoc instructions, and record pending session rows only when there is actual work.
    let _ = seed_ad_hoc_extension(paths.root());
    fs::create_dir_all(&sessions_dir)
        .with_context(|| format!("create {}", sessions_dir.display()))?;
    for (path, content) in staged_files {
        fs::write(&path, &content).with_context(|| format!("write {}", path.display()))?;
    }
    for (idx, (unit_id, rendered)) in engram_rendered_files.iter().enumerate() {
        fs::write(staging.join(format!("engram_observations_{unit_id}.md")), rendered)?;
        if idx == 0 {
            fs::write(staging.join("engram_observations.md"), rendered)?;
        }
    }
    let now_start = ctx.current_time();
    for unit in units.iter().filter(|u| u.kind == UnitKind::Session) {
        if let Some(tpath) = unit.transcript_path.as_deref() {
            db.set_session_status(
                &unit.conversation_id,
                &tpath.to_string_lossy(),
                unit.repo_id.as_deref(),
                status::PENDING,
                &run_id,
                now_start,
            )?;
        }
    }

    // Heat snapshot (informational; apply-phase1 re-reads live values).
    let heat: Vec<_> = db
        .all_usage()?
        .into_values()
        .filter(|u| {
            matches!(u.repo_id.as_deref(), Some(r) if r == repo_id || r == GLOBAL_SCOPE_ID)
                || u.repo_id.is_none()
        })
        .collect();
    write_json(&staging.join("heat.json"), &heat)?;

    let phase1_system_path = staging.join("phase1_system.md");
    fs::write(&phase1_system_path, render_phase1_system())?;
    let phase1_results_path = staging.join("phase1_results.json");
    let phase1_prompt_path = staging.join("phase1_prompt.md");
    let phase1_batches = build_phase1_batches(&staging, &units)?;
    let owner_token = new_owner_token(&run_id);
    let manifest = Manifest {
        run_id: run_id.clone(),
        owner_token: owner_token.clone(),
        repo_id: repo_id.clone(),
        engram_project: repo.engram_project.clone(),
        cwd: opts.cwd.clone(),
        created_at: now_rfc3339(now_start),
        memory_root: ctx.memory_root.clone(),
        staging_dir: staging.clone(),
        days: opts.days,
        limit: opts.limit,
        units,
        phase1_batches,
        orphan_scopes,
        engram_observations_count: engram_count,
        engram_batch_topics: engram_batch_topics_set.into_iter().collect(),
        prev_engram_watermark,
        engram_watermark,
        engram_has_more,
        engram_unit_watermarks,
        phase1_system_path: phase1_system_path.clone(),
        phase1_prompt_path: phase1_prompt_path.clone(),
        phase1_results_path: phase1_results_path.clone(),
    };
    fs::write(&phase1_prompt_path, render_phase1_plan(&manifest))?;
    write_json(&staging.join("manifest.json"), &manifest)?;
    let lease_expires_at = now_rfc3339(now_start + chrono::Duration::minutes(LEASE_DURATION_MINUTES));
    db.start_run_with_lease(
        &run_id,
        &repo_id,
        &staging,
        &owner_token,
        &lease_expires_at,
        now_start,
    )?;

    let work_units: Vec<&ManifestUnit> = manifest.units.iter().filter(|u| !u.auto_noop).collect();
    Ok(json!({
        "run_id": run_id,
        "repo_id": repo_id,
        "memory_root": ctx.memory_root,
        "staging_dir": staging,
        "sessions": manifest.units.iter().filter(|u| u.kind == UnitKind::Session).map(|u| json!({
            "conversation_id": u.conversation_id,
            "title": u.title,
            "repo_id": u.repo_id,
            "input_path": u.input_path,
            "input_chars": u.input_chars,
            "auto_noop": u.auto_noop,
        })).collect::<Vec<_>>(),
        "units": work_units.iter().map(|u| json!({
            "conversation_id": u.conversation_id,
            "kind": u.kind,
            "input_path": u.input_path,
            "input_chars": u.input_chars,
        })).collect::<Vec<_>>(),
        "units_count": work_units.len(),
        "phase1_batches": manifest.phase1_batches,
        "phase1_batches_count": manifest.phase1_batches.len(),
        "orphan_scopes": manifest.orphan_scopes,
        "engram_observations_count": engram_count,
        "engram_has_more": manifest.engram_has_more,
        "phase1_system_path": phase1_system_path,
        "phase1_prompt_path": phase1_prompt_path,
        "phase1_results_path": phase1_results_path,
        "models": {
            "manual": ctx.manual_model,
            "auto": ctx.auto_consolidate.model,
            "phase1": ctx.phase1_model,
        },
        "phase1": {
            "backend": ctx.phase1.backend,
            "native_model": ctx.phase1.native_model,
            "gateway_url": ctx.phase1.gateway_url,
            "gateway_model": ctx.phase1.gateway_model,
            "gateway_protocol": ctx.phase1.gateway_protocol,
            "concurrency": ctx.phase1.concurrency,
            "fallback_to_native": ctx.phase1.fallback_to_native,
            "max_bytes": phase1_max_bytes,
        },
        "phase2": {
            "gateway_model": ctx.phase2.gateway_model,
            "disable_thinking": ctx.phase2.disable_thinking,
            "reasoning_effort": ctx.phase2.reasoning_effort,
        },
        "nothing_to_do": false,
        "lease_acquired": true,
    }))
}

/// Re-stage oversized units at native `read_file` limits (42 KB / 720 lines) and rebuild batches.
pub(super) fn restage_for_native_limits(ctx: &Ctx, manifest: &mut Manifest) -> Result<usize> {
    let staging = staging_dir(ctx, &manifest.run_id)?;
    let mut restaged = 0usize;
    for unit in manifest.units.iter_mut().filter(|u| !u.auto_noop) {
        let Some(input_path) = unit.input_path.clone() else {
            continue;
        };
        let Ok(current) = fs::read_to_string(&input_path) else {
            continue;
        };
        let lines = count_lines_in_str(&current);
        if current.len() <= DEFAULT_PHASE1_MAX_CHARS && lines <= NATIVE_FALLBACK_MAX_LINES {
            continue;
        }
        let rewritten = match unit.kind {
            UnitKind::Session => {
                let Some(tpath) = unit.transcript_path.as_deref() else {
                    continue;
                };
                let Ok(parsed_unit) = parse_unit_transcript(unit.source_kind, tpath) else {
                    continue;
                };
                let parsed = parsed_unit.transcript;
                let rendered_body = render_transcript_bounded(
                    &parsed,
                    DEFAULT_PHASE1_MAX_CHARS,
                    NATIVE_FALLBACK_MAX_LINES,
                );
                let contents = if unit.source_kind.is_external() {
                    format!(
                        "Source agent: {}\n\n{rendered_body}",
                        unit.source_kind.display_label()
                    )
                } else {
                    rendered_body
                };
                let cwd = unit
                    .workspace
                    .clone()
                    .unwrap_or_else(|| PathBuf::from("unknown"));
                redact_text(&render_phase1_input(&Phase1InputParams {
                    rollout_path: tpath,
                    rollout_cwd: &cwd,
                    repo_id: unit.repo_id.as_deref().unwrap_or(GLOBAL_SCOPE_ID),
                    rollout_git_branch: unit.git_branch.as_deref(),
                    rollout_contents: &contents,
                    engram_observations: None,
                    max_input_chars: None,
                }))
            }
            UnitKind::Engram => {
                let per_unit_path =
                    staging.join(format!("engram_observations_{}.md", unit.conversation_id));
                let obs_raw = fs::read_to_string(&per_unit_path)
                    .or_else(|_| fs::read_to_string(staging.join("engram_observations.md")))
                    .unwrap_or_default();
                let obs = truncate_engram_rendered_newest(&obs_raw, ENGRAM_UNIT_MAX_BYTES_NATIVE);
                let scope_label = unit.repo_id.as_deref().unwrap_or(GLOBAL_SCOPE_ID);
                let unit_cwd = unit
                    .workspace
                    .clone()
                    .unwrap_or_else(|| manifest.cwd.clone());
                redact_text(&render_phase1_input(&Phase1InputParams {
                    rollout_path: &ctx.engram_db_path(),
                    rollout_cwd: &unit_cwd,
                    repo_id: scope_label,
                    rollout_git_branch: unit.git_branch.as_deref(),
                    rollout_contents: "(No conversation transcript for this unit: it batches the Engram observations \
                                       saved in real time since the last consolidation. Extract the durable memories they contain.)",
                    engram_observations: Some(&obs),
                    max_input_chars: None,
                }))
            }
        };
        fs::write(&input_path, &rewritten)
            .with_context(|| format!("write {}", input_path.display()))?;
        unit.input_chars = rewritten.chars().count();
        restaged += 1;
    }
    if restaged > 0 {
        manifest.phase1_batches = build_phase1_batches(&staging, &manifest.units)?;
        fs::write(&manifest.phase1_prompt_path, render_phase1_plan(manifest))?;
        write_json(&staging.join("manifest.json"), manifest)?;
    }
    Ok(restaged)
}
