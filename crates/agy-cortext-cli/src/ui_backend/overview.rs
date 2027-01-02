//! Overview KPIs, memory list/detail/mutations, ops status, and consolidation trigger handlers.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use codex_memory_core::extensions::list_ad_hoc_notes;
use codex_memory_core::workspace_lock::MemoryWorkspaceLock;
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::Value;

use crate::config::{
    BACKEND_GATEWAY, ConfigState, Ctx, IN_FLIGHT_RUN_WINDOW_MINUTES, load_config_state,
};
use crate::engram::{EngramReader, engram_delete};
use crate::hooks::BACKLOG_WINDOW_DAYS;
use crate::sessions::count_backlog_with_index;
use crate::state_db::StateDb;
use crate::transcript::ConversationIndex;

use super::handbooks::{
    build_project_scopes, discover_project_scopes, find_paired_rollout, read_summary_budget,
};
use super::{
    DEFAULT_DASHBOARD_INIT_LIMIT, DEFAULT_LIST_LIMIT, FailedSessionItem, LastConsolidationInfo,
    ListMemoriesParams, ListMemoriesResponse, MAX_LIST_LIMIT, MemoryDetailResponse,
    MemoryListItem, MutateMemoryParams, MutateMemoryResponse, OpsStatus, OverviewData,
    ProjectSummary, RawObservationMeta, StateSnapshot, TopRecalledItem, TriggerConsolidateResult,
    TypeSummary, UI_DB_BUSY_TIMEOUT_MS, UsageIndex, WORKSPACE_LOCK_TIMEOUT,
    active_lease_from_row, active_visibility_predicates, bool_col, col_or_null,
    compute_is_important, effective_phase2_model_label, ensure_no_active_workspace_lease,
    escape_sql_like, fresh_ctx_and_config, load_content_by_ids, load_index_cached,
    load_observation_by_id, load_observations_by_ids, load_observations_meta_by_ids,
    load_observations_meta_from_conn, load_state_snapshot, load_usage_readonly, make_preview,
    now_sqlite_utc, observation_from_row, observation_meta_from_row, observation_meta_select_sql,
    observation_select_sql, open_engram_readonly, open_engram_readwrite, require_engram_bin,
    run_row_to_item, text_col,
};

const FTS_IMPORTANT_SCAN_LIMIT: usize = 10_000;

fn build_overview_from_meta(
    ctx: &Ctx,
    cfg_state: &ConfigState,
    state: &StateSnapshot,
    index: &ConversationIndex,
    engram_conn: Option<&Connection>,
    observations: &[RawObservationMeta],
) -> (OverviewData, usize) {
    let usage = &state.usage;

    let mut active_memories = 0usize;
    let mut deleted_memories = 0usize;
    let mut important_memories = 0usize;
    let mut project_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut type_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut recalled_candidates: Vec<TopRecalledItem> = Vec::new();

    for obs in observations {
        if obs.deleted_at.is_some() {
            deleted_memories += 1;
            continue;
        }
        active_memories += 1;
        let (usage_count, last_usage) = usage.engram_usage(obs.id);
        if compute_is_important(obs.pinned, &obs.mem_type, obs.topic_key.as_deref(), usage_count) {
            important_memories += 1;
        }
        *project_counts.entry(obs.project.clone()).or_insert(0) += 1;
        *type_counts.entry(obs.mem_type.clone()).or_insert(0) += 1;
        if usage_count > 0 {
            recalled_candidates.push(TopRecalledItem {
                id: obs.id,
                title: obs.title.clone(),
                project: obs.project.clone(),
                mem_type: obs.mem_type.clone(),
                usage_count,
                last_usage,
                pinned: obs.pinned,
            });
        }
    }

    let mut projects: Vec<ProjectSummary> = project_counts
        .into_iter()
        .map(|(name, active_count)| {
            let search_hits = usage
                .search_by_project_lower
                .get(&name.to_ascii_lowercase())
                .copied()
                .unwrap_or(0);
            ProjectSummary { name, active_count, search_hits }
        })
        .collect();
    projects.sort_by(|a, b| b.active_count.cmp(&a.active_count).then_with(|| a.name.cmp(&b.name)));

    let mut types: Vec<TypeSummary> = type_counts
        .into_iter()
        .map(|(name, count)| TypeSummary { name, count })
        .collect();
    types.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));

    recalled_candidates.sort_by(|a, b| {
        b.usage_count
            .cmp(&a.usage_count)
            .then_with(|| b.last_usage.cmp(&a.last_usage))
            .then_with(|| b.id.cmp(&a.id))
    });
    recalled_candidates.truncate(5);

    let disk_project_scopes = discover_project_scopes(&ctx.memory_root);
    let mut summaries = vec![read_summary_budget(&ctx.memory_root, "global", usage)];
    for repo_id in &disk_project_scopes {
        summaries.push(read_summary_budget(&ctx.memory_root, repo_id, usage));
    }

    let backlog_sessions =
        count_backlog_with_index(ctx, &state.sessions, index, None, None, BACKLOG_WINDOW_DAYS);
    let project_scopes =
        build_project_scopes(ctx, state, &disk_project_scopes, index, engram_conn);
    let last_consolidation = state.last_run.as_ref().map(|r| LastConsolidationInfo {
        finished_at: r.finished_at.clone(),
        commit_sha: r.commit_sha.clone(),
        sessions_processed: r.sessions_processed.unwrap_or(0),
    });

    (
        OverviewData {
            active_memories,
            deleted_memories,
            important_memories,
            total_exact_recalls: usage.total_exact_recalls,
            total_search_hits: usage.total_search_hits,
            projects,
            project_scopes,
            types,
            top_recalled: recalled_candidates,
            summaries,
            backlog_sessions,
            auto_consolidate_enabled: cfg_state.effective.auto_consolidate.enabled,
            auto_model: cfg_state.effective.auto_consolidate.model.clone(),
            manual_model: cfg_state.effective.manual_consolidate.model.clone(),
            last_consolidation,
        },
        backlog_sessions,
    )
}

fn list_memories_from_meta(
    conn: Option<&Connection>,
    usage: &UsageIndex,
    observations: &[RawObservationMeta],
    params: &ListMemoriesParams,
) -> Result<ListMemoriesResponse> {
    let project_filter = params
        .project
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let type_filter = params
        .mem_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);

    let mut matched: Vec<(&RawObservationMeta, i64, Option<String>, bool)> = Vec::new();
    for obs in observations {
        let is_deleted = obs.deleted_at.is_some();
        if params.deleted_only != is_deleted {
            continue;
        }
        if let Some(ref pf) = project_filter
            && obs.project.to_ascii_lowercase() != *pf
        {
            continue;
        }
        if let Some(ref tf) = type_filter
            && obs.mem_type.to_ascii_lowercase() != *tf
        {
            continue;
        }
        let (usage_count, last_usage) = usage.engram_usage(obs.id);
        let is_important =
            compute_is_important(obs.pinned, &obs.mem_type, obs.topic_key.as_deref(), usage_count);
        if params.important_only && !is_important {
            continue;
        }
        matched.push((obs, usage_count, last_usage, is_important));
    }

    let sort_mode = params.sort_by.as_deref().unwrap_or("created").trim().to_ascii_lowercase();
    match sort_mode.as_str() {
        "usage" => matched.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| b.0.updated_at.cmp(&a.0.updated_at))
                .then_with(|| b.0.id.cmp(&a.0.id))
        }),
        "updated" => matched.sort_by(|a, b| b.0.updated_at.cmp(&a.0.updated_at).then_with(|| b.0.id.cmp(&a.0.id))),
        _ => matched.sort_by(|a, b| b.0.created_at.cmp(&a.0.created_at).then_with(|| b.0.id.cmp(&a.0.id))),
    }

    let total = matched.len();
    let limit = params.limit.unwrap_or(DEFAULT_LIST_LIMIT).clamp(1, MAX_LIST_LIMIT);
    let offset = params.offset.unwrap_or(0);
    let page: Vec<_> = matched.into_iter().skip(offset).take(limit).collect();

    let page_ids: Vec<i64> = page.iter().map(|(obs, _, _, _)| obs.id).collect();
    let contents = match conn {
        Some(c) => load_content_by_ids(c, &page_ids)?,
        None => HashMap::new(),
    };

    let items = page
        .into_iter()
        .map(|(obs, usage_count, last_usage, is_important)| {
            let preview = contents.get(&obs.id).map(|c| make_preview(c)).unwrap_or_default();
            MemoryListItem {
                id: obs.id,
                title: obs.title.clone(),
                preview,
                mem_type: obs.mem_type.clone(),
                project: obs.project.clone(),
                scope: obs.scope.clone(),
                topic_key: obs.topic_key.clone(),
                pinned: obs.pinned,
                created_at: obs.created_at.clone(),
                updated_at: obs.updated_at.clone(),
                deleted_at: obs.deleted_at.clone(),
                revision_count: obs.revision_count,
                usage_count,
                last_usage,
                is_important,
            }
        })
        .collect();

    Ok(ListMemoriesResponse { total, limit, offset, items })
}

/// Single-pass startup loader for `open_cortext_dashboard`:
/// loads config, `state.db`, `conversation_summaries.db` (mtime-cached), and
/// `engram.db` once each, returning overview KPIs, first-page memories, and ops
/// status in one round-trip.
pub fn get_dashboard_init(ctx: &Ctx) -> Result<(OverviewData, ListMemoriesResponse, OpsStatus)> {
    let (fresh, cfg_state) = fresh_ctx_and_config(ctx);
    let state = load_state_snapshot(&fresh, true)?;
    let index = load_index_cached(&fresh);
    let engram_conn = open_engram_readonly(&fresh.engram_db_path())?;
    let observations = match engram_conn.as_ref() {
        Some((conn, cols)) => load_observations_meta_from_conn(conn, cols)?,
        None => Vec::new(),
    };
    let (overview, backlog_global) = build_overview_from_meta(
        &fresh,
        &cfg_state,
        &state,
        &index,
        engram_conn.as_ref().map(|(c, _)| c),
        &observations,
    );
    let init_params = ListMemoriesParams {
        sort_by: Some("usage".to_string()),
        limit: Some(DEFAULT_DASHBOARD_INIT_LIMIT),
        offset: Some(0),
        ..Default::default()
    };
    let initial_memories = list_memories_from_meta(
        engram_conn.as_ref().map(|(c, _)| c),
        &state.usage,
        &observations,
        &init_params,
    )?;
    let ad_hoc_notes_count = list_ad_hoc_notes(&fresh.memory_root).map(|v| v.len()).unwrap_or(0);
    let ops = OpsStatus {
        active_lease: state.active_lease,
        last_run: state.latest_run,
        failed_sessions: state.failed_sessions,
        backlog_global,
        phase1_backend: cfg_state.effective.phase1.backend.clone(),
        phase2_model: effective_phase2_model_label(&cfg_state.effective),
        gateway_url: cfg_state.effective.phase1.gateway_url.clone(),
        ad_hoc_notes_count,
    };
    Ok((overview, initial_memories, ops))
}

pub fn get_overview(ctx: &Ctx) -> Result<OverviewData> {
    let (fresh, cfg_state) = fresh_ctx_and_config(ctx);
    let state = load_state_snapshot(&fresh, false)?;
    let index = load_index_cached(&fresh);
    let engram_conn = open_engram_readonly(&fresh.engram_db_path())?;
    let observations = match engram_conn.as_ref() {
        Some((conn, cols)) => load_observations_meta_from_conn(conn, cols)?,
        None => Vec::new(),
    };
    let (overview, _) = build_overview_from_meta(
        &fresh,
        &cfg_state,
        &state,
        &index,
        engram_conn.as_ref().map(|(c, _)| c),
        &observations,
    );
    Ok(overview)
}

pub fn list_memories(ctx: &Ctx, params: &ListMemoriesParams) -> Result<ListMemoriesResponse> {
    let usage = load_usage_readonly(ctx);
    let raw_query = params.query.as_deref().unwrap_or("").trim();
    let query_terms: Vec<String> = raw_query
        .split_whitespace()
        .map(|t| t.to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();

    // Fast path when no free-text search term is supplied: scan metadata only,
    // sort/paginate, and fetch `content` solely for the visible page rows.
    if query_terms.is_empty() {
        let engram_conn = open_engram_readonly(&ctx.engram_db_path())?;
        let observations = match engram_conn.as_ref() {
            Some((conn, cols)) => load_observations_meta_from_conn(conn, cols)?,
            None => Vec::new(),
        };
        return list_memories_from_meta(
            engram_conn.as_ref().map(|(c, _)| c),
            &usage,
            &observations,
            params,
        );
    }

    let limit = params.limit.unwrap_or(DEFAULT_LIST_LIMIT).clamp(1, MAX_LIST_LIMIT);
    let offset = params.offset.unwrap_or(0);
    let project_arg = params.project.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let type_arg = params.mem_type.as_deref().map(str::trim).filter(|s| !s.is_empty());

    let sort_arg = params
        .sort_by
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let needs_meta_sort = params.important_only
        || matches!(sort_arg.as_deref(), Some("usage" | "created" | "updated"));

    // FTS5 fast path: avoids loading all observation bodies into RAM.
    let db_path = ctx.engram_db_path();
    let Some(reader) = EngramReader::open(&db_path)? else {
        return Ok(ListMemoriesResponse {
            total: 0,
            limit,
            offset,
            items: Vec::new(),
        });
    };
    if needs_meta_sort {
        // When `important_only` or explicit `sort_by` (`usage`/`created`/`updated`) is requested,
        // fetch matching IDs from FTS5, load metadata only (not `content`), filter/sort, and
        // load bodies solely for the visible page.
        if let Some((_, matched_ids)) = reader.search_fts(
            raw_query,
            project_arg,
            type_arg,
            false,
            params.deleted_only,
            FTS_IMPORTANT_SCAN_LIMIT,
            0,
        )? {
            let Some((conn, cols)) = open_engram_readonly(&db_path)? else {
                return Ok(ListMemoriesResponse { total: 0, limit, offset, items: Vec::new() });
            };
            let metas = load_observations_meta_by_ids(&conn, &cols, &matched_ids)?;
            let mut rows: Vec<(RawObservationMeta, i64, Option<String>, bool)> = metas
                .into_iter()
                .filter_map(|obs| {
                    let (usage_count, last_usage) = usage.engram_usage(obs.id);
                    let is_important = compute_is_important(
                        obs.pinned,
                        &obs.mem_type,
                        obs.topic_key.as_deref(),
                        usage_count,
                    );
                    if params.important_only && !is_important {
                        return None;
                    }
                    Some((obs, usage_count, last_usage, is_important))
                })
                .collect();
            match sort_arg.as_deref() {
                Some("usage") => rows.sort_by(|a, b| {
                    b.1.cmp(&a.1)
                        .then_with(|| b.0.updated_at.cmp(&a.0.updated_at))
                        .then_with(|| b.0.id.cmp(&a.0.id))
                }),
                Some("updated") => rows.sort_by(|a, b| {
                    b.0.updated_at
                        .cmp(&a.0.updated_at)
                        .then_with(|| b.0.id.cmp(&a.0.id))
                }),
                Some("created") => rows.sort_by(|a, b| {
                    b.0.created_at
                        .cmp(&a.0.created_at)
                        .then_with(|| b.0.id.cmp(&a.0.id))
                }),
                _ => {} // Preserve FTS5 BM25 relevance order.
            }
            let total = rows.len();
            let page: Vec<_> = rows.into_iter().skip(offset).take(limit).collect();
            let page_ids: Vec<i64> = page.iter().map(|(obs, _, _, _)| obs.id).collect();
            let contents = load_content_by_ids(&conn, &page_ids)?;
            let items = page
                .into_iter()
                .map(|(obs, usage_count, last_usage, is_important)| {
                    let preview = contents.get(&obs.id).map(|c| make_preview(c)).unwrap_or_default();
                    MemoryListItem {
                        id: obs.id,
                        title: obs.title,
                        preview,
                        mem_type: obs.mem_type,
                        project: obs.project,
                        scope: obs.scope,
                        topic_key: obs.topic_key,
                        pinned: obs.pinned,
                        created_at: obs.created_at,
                        updated_at: obs.updated_at,
                        deleted_at: obs.deleted_at,
                        revision_count: obs.revision_count,
                        usage_count,
                        last_usage,
                        is_important,
                    }
                })
                .collect();
            return Ok(ListMemoriesResponse { total, limit, offset, items });
        }
    } else if let Some((total, ids)) = reader.search_fts(
        raw_query,
        project_arg,
        type_arg,
        false,
        params.deleted_only,
        limit,
        offset,
    )? {
        let items = if ids.is_empty() {
            Vec::new()
        } else if let Some((conn, cols)) = open_engram_readonly(&db_path)? {
            load_observations_by_ids(&conn, &cols, &ids)?
                .into_iter()
                .map(|obs| {
                    let (usage_count, last_usage) = usage.engram_usage(obs.id);
                    let is_important = compute_is_important(
                        obs.pinned,
                        &obs.mem_type,
                        obs.topic_key.as_deref(),
                        usage_count,
                    );
                    let preview = make_preview(&obs.content);
                    MemoryListItem {
                        id: obs.id,
                        title: obs.title,
                        preview,
                        mem_type: obs.mem_type,
                        project: obs.project,
                        scope: obs.scope,
                        topic_key: obs.topic_key,
                        pinned: obs.pinned,
                        created_at: obs.created_at,
                        updated_at: obs.updated_at,
                        deleted_at: obs.deleted_at,
                        revision_count: obs.revision_count,
                        usage_count,
                        last_usage,
                        is_important,
                    }
                })
                .collect()
        } else {
            Vec::new()
        };
        return Ok(ListMemoriesResponse { total, limit, offset, items });
    }

    // Parameterized SQLite LIKE fallback when `search_fts` returns `Ok(None)`
    // (1-2 char CJK / trigram query, missing `observations_fts`, or `deleted_only`).
    // Never loads the entire `observations` table content into memory.
    let Some((conn, cols)) = open_engram_readonly(&db_path)? else {
        return Ok(ListMemoriesResponse { total: 0, limit, offset, items: Vec::new() });
    };
    if params.deleted_only && !cols.contains("deleted_at") {
        return Ok(ListMemoriesResponse { total: 0, limit, offset, items: Vec::new() });
    }

    let title_expr = col_or_null(&cols, "title");
    let topic_expr = col_or_null(&cols, "topic_key");
    let project_expr = format!("COALESCE(NULLIF(TRIM({}), ''), 'global')", col_or_null(&cols, "project"));
    let type_expr = format!("COALESCE(NULLIF(TRIM({}), ''), 'observation')", col_or_null(&cols, "type"));
    let created_expr = format!("COALESCE({}, '')", col_or_null(&cols, "created_at"));
    let updated_expr = if cols.contains("updated_at") {
        format!("COALESCE(NULLIF(TRIM(updated_at), ''), {created_expr})")
    } else {
        created_expr.clone()
    };

    let mut where_parts: Vec<String> = Vec::new();
    let mut sql_params: Vec<rusqlite::types::Value> = Vec::new();
    if cols.contains("deleted_at") {
        if params.deleted_only {
            where_parts.push("(deleted_at IS NOT NULL AND TRIM(deleted_at) != '')".to_string());
        } else {
            where_parts.push("(deleted_at IS NULL OR TRIM(deleted_at) = '')".to_string());
        }
    }
    if !params.deleted_only {
        where_parts.extend(active_visibility_predicates(&cols));
    }
    if let Some(pf) = project_arg {
        where_parts.push(format!("LOWER({project_expr}) = LOWER(?)"));
        sql_params.push(rusqlite::types::Value::Text(pf.to_string()));
    }
    if let Some(tf) = type_arg {
        where_parts.push(format!("LOWER({type_expr}) = LOWER(?)"));
        sql_params.push(rusqlite::types::Value::Text(tf.to_string()));
    }
    for term in &query_terms {
        let pat = format!("%{}%", escape_sql_like(term));
        where_parts.push(format!(
            "(LOWER(COALESCE({title_expr}, '')) LIKE ? ESCAPE '\\' \
              OR LOWER(COALESCE(content, '')) LIKE ? ESCAPE '\\' \
              OR LOWER(COALESCE({topic_expr}, '')) LIKE ? ESCAPE '\\' \
              OR LOWER({project_expr}) LIKE ? ESCAPE '\\' \
              OR LOWER({type_expr}) LIKE ? ESCAPE '\\')"
        ));
        for _ in 0..5 {
            sql_params.push(rusqlite::types::Value::Text(pat.clone()));
        }
    }
    let where_sql = if where_parts.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", where_parts.join(" AND "))
    };
    let sort_mode = sort_arg.as_deref().unwrap_or("created");

    if !params.important_only && sort_mode != "usage" {
        let count_sql = format!("SELECT COUNT(*) FROM observations{where_sql}");
        let total: usize = conn
            .prepare(&count_sql)?
            .query_row(rusqlite::params_from_iter(sql_params.iter()), |r| r.get::<_, i64>(0))?
            .max(0) as usize;
        let order_col = if sort_mode == "updated" {
            updated_expr.as_str()
        } else {
            created_expr.as_str()
        };
        let page_sql = format!(
            "{}{where_sql} ORDER BY {order_col} DESC, id DESC LIMIT ? OFFSET ?",
            observation_select_sql(&cols)
        );
        let mut page_params = sql_params;
        page_params.push(rusqlite::types::Value::Integer(limit.min(i64::MAX as usize) as i64));
        page_params.push(rusqlite::types::Value::Integer(offset.min(i64::MAX as usize) as i64));
        let mut stmt = conn.prepare(&page_sql)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(page_params.iter()), observation_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let items = rows
            .into_iter()
            .map(|obs| {
                let (usage_count, last_usage) = usage.engram_usage(obs.id);
                let is_important = compute_is_important(
                    obs.pinned,
                    &obs.mem_type,
                    obs.topic_key.as_deref(),
                    usage_count,
                );
                let preview = make_preview(&obs.content);
                MemoryListItem {
                    id: obs.id,
                    title: obs.title,
                    preview,
                    mem_type: obs.mem_type,
                    project: obs.project,
                    scope: obs.scope,
                    topic_key: obs.topic_key,
                    pinned: obs.pinned,
                    created_at: obs.created_at,
                    updated_at: obs.updated_at,
                    deleted_at: obs.deleted_at,
                    revision_count: obs.revision_count,
                    usage_count,
                    last_usage,
                    is_important,
                }
            })
            .collect();
        return Ok(ListMemoriesResponse { total, limit, offset, items });
    }

    // Usage sort or `important_only` requires `state.db` heat: fetch metadata only,
    // sort/paginate, and load `content` solely for the visible page.
    let meta_sql = format!("{}{where_sql}", observation_meta_select_sql(&cols));
    let mut stmt = conn.prepare(&meta_sql)?;
    let metas = stmt
        .query_map(rusqlite::params_from_iter(sql_params.iter()), observation_meta_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut matched: Vec<(RawObservationMeta, i64, Option<String>, bool)> = metas
        .into_iter()
        .filter_map(|obs| {
            let (usage_count, last_usage) = usage.engram_usage(obs.id);
            let is_important = compute_is_important(
                obs.pinned,
                &obs.mem_type,
                obs.topic_key.as_deref(),
                usage_count,
            );
            if params.important_only && !is_important {
                return None;
            }
            Some((obs, usage_count, last_usage, is_important))
        })
        .collect();
    match sort_mode {
        "usage" => matched.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| b.0.updated_at.cmp(&a.0.updated_at))
                .then_with(|| b.0.id.cmp(&a.0.id))
        }),
        "updated" => matched.sort_by(|a, b| {
            b.0.updated_at
                .cmp(&a.0.updated_at)
                .then_with(|| b.0.id.cmp(&a.0.id))
        }),
        _ => matched.sort_by(|a, b| {
            b.0.created_at
                .cmp(&a.0.created_at)
                .then_with(|| b.0.id.cmp(&a.0.id))
        }),
    }
    let total = matched.len();
    let page: Vec<_> = matched.into_iter().skip(offset).take(limit).collect();
    let page_ids: Vec<i64> = page.iter().map(|(obs, _, _, _)| obs.id).collect();
    let contents = load_content_by_ids(&conn, &page_ids)?;
    let items = page
        .into_iter()
        .map(|(obs, usage_count, last_usage, is_important)| {
            let preview = contents.get(&obs.id).map(|c| make_preview(c)).unwrap_or_default();
            MemoryListItem {
                id: obs.id,
                title: obs.title,
                preview,
                mem_type: obs.mem_type,
                project: obs.project,
                scope: obs.scope,
                topic_key: obs.topic_key,
                pinned: obs.pinned,
                created_at: obs.created_at,
                updated_at: obs.updated_at,
                deleted_at: obs.deleted_at,
                revision_count: obs.revision_count,
                usage_count,
                last_usage,
                is_important,
            }
        })
        .collect();

    Ok(ListMemoriesResponse { total, limit, offset, items })
}

pub fn get_memory_detail(ctx: &Ctx, id: i64) -> Result<MemoryDetailResponse> {
    let obs = load_observation_by_id(ctx, id)?
        .ok_or_else(|| anyhow!("memory #{id} not found"))?;
    let usage = load_usage_readonly(ctx);
    let (usage_count, last_usage) = usage.engram_usage(obs.id);
    let is_important =
        compute_is_important(obs.pinned, &obs.mem_type, obs.topic_key.as_deref(), usage_count);
    let paired_rollout_rel_path = find_paired_rollout(&ctx.memory_root, obs.topic_key.as_deref());

    Ok(MemoryDetailResponse {
        id: obs.id,
        title: obs.title,
        content: obs.content,
        mem_type: obs.mem_type,
        project: obs.project,
        scope: obs.scope,
        topic_key: obs.topic_key,
        pinned: obs.pinned,
        created_at: obs.created_at,
        updated_at: obs.updated_at,
        deleted_at: obs.deleted_at,
        revision_count: obs.revision_count,
        duplicate_count: obs.duplicate_count,
        usage_count,
        last_usage,
        is_important,
        paired_rollout_rel_path,
    })
}

pub fn mutate_memory(ctx: &Ctx, req: &MutateMemoryParams) -> Result<MutateMemoryResponse> {
    let action = req.action.trim();
    match action {
        "forget" => {
            let Some(&id) = req.ids.first() else {
                bail!("forget requires one memory id");
            };
            let report = crate::control::forget_by_engram_id(ctx, id, false)?;
            let ok = report.engram_errors.is_empty() || !report.deleted_engram_ids.is_empty();
            let message = if !report.engram_errors.is_empty() {
                format!(
                    "遗忘 #{id} 部分失败：{}（已清理 rollout {} 个，stage1 {} 条）",
                    report.engram_errors.join("; "),
                    report.deleted_rollouts.len(),
                    report.deleted_stage1
                )
            } else {
                format!(
                    "已彻底遗忘记忆 #{id}（Engram {} 条，rollout {} 份，stage1 {} 条，会话 {} 个）",
                    report.deleted_engram_ids.len(),
                    report.deleted_rollouts.len(),
                    report.deleted_stage1,
                    report.deleted_sessions
                )
            };
            return Ok(MutateMemoryResponse {
                ok,
                affected: report.deleted_engram_ids.len() + report.deleted_rollouts.len() + report.deleted_stage1,
                action: action.to_string(),
                pinned_blocked_ids: None,
                forget_report: Some(report),
                message: Some(message),
            });
        }
        "pin" | "unpin" | "soft_delete" | "batch_soft_delete" | "restore" | "hard_delete" => {}
        _ => bail!("unsupported ui_mutate_memory action: {action:?}"),
    }

    let mut ids: Vec<i64> = req.ids.clone();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Ok(MutateMemoryResponse {
            ok: false,
            affected: 0,
            action: action.to_string(),
            pinned_blocked_ids: None,
            forget_report: None,
            message: Some("未指定任何记忆 ID".to_string()),
        });
    }

    let _lock = MemoryWorkspaceLock::acquire_with_timeout(&ctx.memory_root, WORKSPACE_LOCK_TIMEOUT)
        .context("acquire memory workspace lock")?;
    ensure_no_active_workspace_lease(ctx)?;

    if matches!(action, "soft_delete" | "batch_soft_delete" | "hard_delete") {
        let mut target_ids = Vec::with_capacity(ids.len());
        if let Some((conn, cols)) = open_engram_readonly(&ctx.engram_db_path())? {
            let has_pinned = cols.contains("pinned");
            let has_deleted = cols.contains("deleted_at");
            let mut blocked = Vec::new();
            let select_sql = format!(
                "SELECT {}, {} FROM observations WHERE id = ?1",
                if has_pinned { "COALESCE(pinned, 0)" } else { "0" },
                if has_deleted { "deleted_at" } else { "NULL" },
            );
            let mut stmt = conn.prepare(&select_sql)?;
            for &id in &ids {
                let mut rows = stmt.query([id])?;
                if let Some(row) = rows.next()? {
                    let is_pinned = bool_col(row, 0)?;
                    let is_deleted = text_col(row, 1)?.is_some_and(|s| !s.trim().is_empty());
                    if action != "hard_delete" && is_deleted {
                        continue;
                    }
                    if !req.force_pinned && is_pinned {
                        blocked.push(id);
                    }
                    target_ids.push(id);
                }
            }
            if !blocked.is_empty() {
                return Ok(MutateMemoryResponse {
                    ok: false,
                    affected: 0,
                    action: action.to_string(),
                    pinned_blocked_ids: Some(blocked.clone()),
                    forget_report: None,
                    message: Some(format!(
                        "包含 {} 条已置顶记忆 ({:?})，请先取消置顶或确认强制删除。",
                        blocked.len(),
                        blocked
                    )),
                });
            }
        } else {
            bail!("Engram database does not exist at {}", ctx.engram_db_path().display());
        }

        if target_ids.is_empty() {
            return Ok(MutateMemoryResponse {
                ok: true,
                affected: 0,
                action: action.to_string(),
                pinned_blocked_ids: None,
                forget_report: None,
                message: Some(format!("操作 {action} 已完成，影响 0 条记忆")),
            });
        }

        let bin = require_engram_bin(ctx)?;
        let hard = action == "hard_delete";
        let mut affected = 0usize;
        for id in target_ids {
            engram_delete(&bin, &ctx.engram_data_dir, id, hard)
                .with_context(|| format!("engram delete #{id} (hard={hard})"))?;
            affected += 1;
        }
        return Ok(MutateMemoryResponse {
            ok: true,
            affected,
            action: action.to_string(),
            pinned_blocked_ids: None,
            forget_report: None,
            message: Some(format!("操作 {action} 已完成，影响 {affected} 条记忆")),
        });
    }

    let (mut conn, cols) = open_engram_readwrite(&ctx.engram_db_path())?;
    let has_pinned = cols.contains("pinned");
    let has_deleted = cols.contains("deleted_at");
    let has_updated = cols.contains("updated_at");

    if matches!(action, "pin" | "unpin") && !has_pinned {
        bail!("observations table is missing required column `pinned`");
    }
    if action == "restore" && !has_deleted {
        bail!("observations table is missing required column `deleted_at`");
    }

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now_sql = now_sqlite_utc(ctx.current_time());
    let mut affected = 0usize;
    match action {
        "pin" | "unpin" => {
            // Do NOT touch `updated_at` so pinning never triggers pointless re-ingestion.
            let val: i64 = if action == "pin" { 1 } else { 0 };
            let mut stmt = tx.prepare("UPDATE observations SET pinned = ?1 WHERE id = ?2")?;
            for &id in &ids {
                affected += stmt.execute(params![val, id])?;
            }
        }
        "restore" => {
            if has_updated {
                let mut stmt = tx.prepare(
                    "UPDATE observations SET deleted_at = NULL, updated_at = ?1 WHERE id = ?2 AND deleted_at IS NOT NULL",
                )?;
                for &id in &ids {
                    affected += stmt.execute(params![&now_sql, id])?;
                }
            } else {
                let mut stmt =
                    tx.prepare("UPDATE observations SET deleted_at = NULL WHERE id = ?1 AND deleted_at IS NOT NULL")?;
                for &id in &ids {
                    affected += stmt.execute(params![id])?;
                }
            }
        }
        _ => unreachable!(),
    }

    tx.commit()?;
    Ok(MutateMemoryResponse {
        ok: true,
        affected,
        action: action.to_string(),
        pinned_blocked_ids: None,
        forget_report: None,
        message: Some(format!("操作 {action} 已完成，影响 {affected} 条记忆")),
    })
}

pub fn get_ops_status(ctx: &Ctx) -> Result<OpsStatus> {
    let (fresh, cfg_state) = fresh_ctx_and_config(ctx);
    let fallback_window = chrono::Duration::minutes(IN_FLIGHT_RUN_WINDOW_MINUTES);
    let now = fresh.current_time();
    let (active_lease, last_run, failed_sessions, session_rows) =
        match StateDb::open_readonly_with_timeout(
            &fresh.state_db_path(),
            Duration::from_millis(UI_DB_BUSY_TIMEOUT_MS),
        )? {
            Some(db) => {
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
                let sessions = db.all_sessions().unwrap_or_default();
                (lease, latest, failed, sessions)
            }
            None => (None, None, Vec::new(), HashMap::new()),
        };
    let index = load_index_cached(&fresh);
    let backlog_global = count_backlog_with_index(
        &fresh,
        &session_rows,
        &index,
        None,
        None,
        BACKLOG_WINDOW_DAYS,
    );
    let ad_hoc_notes_count = list_ad_hoc_notes(&fresh.memory_root).map(|v| v.len()).unwrap_or(0);
    let phase1_backend = cfg_state.effective.phase1.backend.clone();
    let phase2_model = effective_phase2_model_label(&cfg_state.effective);
    let gateway_url = cfg_state.effective.phase1.gateway_url.clone();

    Ok(OpsStatus {
        active_lease,
        last_run,
        failed_sessions,
        backlog_global,
        phase1_backend,
        phase2_model,
        gateway_url,
        ad_hoc_notes_count,
    })
}

pub(crate) fn resolve_trigger_cwd(ctx: &Ctx, requested_cwd: Option<&Path>) -> PathBuf {
    if let Some(raw) = requested_cwd {
        let expanded = raw
            .to_str()
            .map(|s| ctx.expand(s))
            .unwrap_or_else(|| raw.to_path_buf());
        if expanded.is_dir() {
            return expanded;
        }
    }
    if let Ok(cur) = std::env::current_dir()
        && cur.is_dir()
        && cur != Path::new("/")
        && cur != ctx.home
    {
        return cur;
    }
    // Look up a valid recent workspace directory from state.db sessions / ConversationIndex.
    let index = load_index_cached(ctx);
    if let Ok(Some(db)) = StateDb::open_readonly(&ctx.state_db_path())
        && let Ok(sessions) = db.all_sessions()
    {
        let mut by_mtime: Vec<(f64, &str)> = sessions
            .iter()
            .map(|(id, row)| (row.last_mtime.unwrap_or(0.0), id.as_str()))
            .collect();
        by_mtime.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (_, conv_id) in by_mtime {
            if let Some(ws) = index.workspace_for(conv_id)
                && ws.is_dir()
            {
                return ws;
            }
        }
    }
    if let Ok(cur) = std::env::current_dir()
        && cur.is_dir()
    {
        return cur;
    }
    if ctx.home.is_dir() {
        return ctx.home.clone();
    }
    PathBuf::from("/")
}

pub fn trigger_consolidate(ctx: &Ctx) -> Result<TriggerConsolidateResult> {
    trigger_consolidate_with_cwd(ctx, None)
}

pub fn trigger_consolidate_with_cwd(
    ctx: &Ctx,
    requested_cwd: Option<&Path>,
) -> Result<TriggerConsolidateResult> {
    let cfg_state = load_config_state(&ctx.config_path());
    if cfg_state.effective.phase1.backend != BACKEND_GATEWAY {
        return Ok(TriggerConsolidateResult {
            ok: false,
            started: false,
            pid: None,
            active_lease: None,
            message: "当前处于 native 模式，请在聊天中使用 /cortext-consolidate，或在配置页切换 Phase 1 为 gateway 模式后再一键整理。".to_string(),
        });
    }
    let fallback_window = chrono::Duration::minutes(IN_FLIGHT_RUN_WINDOW_MINUTES);
    if let Some(db) = StateDb::open_readonly(&ctx.state_db_path())?
        && let Some(lease) = db.active_workspace_lease(ctx.current_time(), fallback_window)?
    {
        let info = active_lease_from_row(lease);
        return Ok(TriggerConsolidateResult {
            ok: false,
            started: false,
            pid: None,
            active_lease: Some(info.clone()),
            message: format!("已有整理任务正在运行 ({})，请等待完成或先释放租约。", info.run_id),
        });
    }
    if let Some(raw_cwd) = requested_cwd {
        let s = raw_cwd.to_string_lossy();
        let trimmed = s.trim();
        if trimmed.starts_with('-') || trimmed.chars().any(char::is_control) {
            bail!("invalid cwd: {trimmed:?}");
        }
    }
    let cwd = resolve_trigger_cwd(ctx, requested_cwd);
    let exe = std::env::current_exe().context("resolve current executable")?;
    let mut cmd = Command::new(exe);
    cmd.args(["consolidate", "auto"])
        .arg(format!("--cwd={}", cwd.display()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    crate::config::apply_detached_spawn_flags(&mut cmd);
    let mut child = cmd
        .spawn()
        .context("spawn detached consolidate auto")?;
    let pid = child.id();
    // Reap the detached child on a background thread so long-lived `mcp-ui` never leaves `<defunct>` zombies.
    let _ = std::thread::Builder::new()
        .name(format!("reap-consolidate-{pid}"))
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(TriggerConsolidateResult {
        ok: true,
        started: true,
        pid: Some(pid),
        active_lease: None,
        message: format!("已在后台启动全量整理任务 (pid={pid})"),
    })
}

pub fn release_lease(ctx: &Ctx, run_id: &str) -> Result<Value> {
    crate::consolidate::force_release_lease(ctx, run_id, "released via UI")
}
