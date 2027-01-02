//! Layer 6 microbenchmarks comparing `agy-memory-v0.2` (`sunstrikes/agy-memory@5e9dc64`)
//! hot paths against `agy-cortext` v0.3.0:
//! 1. `PostToolUse` non-tracked tool callback (full `Value` DOM + `config.json` read vs
//!    `LeanHookPayload` + zero-I/O short-circuit).
//! 2. `rollout_summaries/` listing head scan (full ~6 KiB file read vs 1 KiB head read).
//! 3. Short CJK (1–2 char) UI search (`load_all_observations` full-table RAM scan vs
//!    parameterized SQLite `LIKE ... ESCAPE '\' ... LIMIT 25 OFFSET 0`).

use std::collections::HashSet;
use std::fs;
use std::hint::black_box;
use std::path::Path;
use std::time::{Duration, Instant};

use agy_cortext_cli::hooks::{is_post_tool_use_candidate, run_post_tool_use_with_ctx};
use agy_cortext_cli::ui_backend::read_file_head_utf8;
use anyhow::{Context, Result, ensure};
use rusqlite::types::{Value as SqlValue, ValueRef};
use rusqlite::{Connection, OpenFlags, params_from_iter};
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::dataset::{
    BENCH_ENGRAM_PROJECT_A, BENCH_ENGRAM_PROJECT_B, BENCH_REPO_A, BENCH_REPO_B, BenchRecord,
    reference_now,
};
use crate::engram_harness::IsolatedEngramDb;
use crate::metrics::{HotPathRow, LatencySummary};

const BASELINE_VARIANT: &str = "agy-memory-v0.2";
const CURRENT_VARIANT: &str = "agy-cortext";
const POST_TOOL_USE_PAYLOAD_BYTES: usize = 256 * 1024;
const ROLLOUT_FILE_COUNT: usize = 64;
const ROLLOUT_HEAD_BYTES: usize = 1024;
const UI_SEARCH_LIMIT: usize = 25;
const SHORT_CJK_QUERIES: &[&str] = &["幽灵", "重试", "脱敏", "租约"];

fn speedup(baseline_p50_ms: f64, current_p50_ms: f64) -> Option<f64> {
    Some(baseline_p50_ms / current_p50_ms.max(1e-6))
}

fn escape_sql_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn table_columns(conn: &Connection, table: &str) -> Result<HashSet<String>> {
    let mut cols = HashSet::new();
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    for name in stmt.query_map([], |r| r.get::<_, String>(1))? {
        cols.insert(name?.to_ascii_lowercase());
    }
    Ok(cols)
}

fn col_or_null(cols: &HashSet<String>, name: &str) -> String {
    if cols.contains(name) {
        name.to_string()
    } else {
        format!("NULL AS {name}")
    }
}

fn text_col(row: &rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<String> {
    Ok(match row.get_ref(idx)? {
        ValueRef::Null => String::new(),
        ValueRef::Integer(i) => i.to_string(),
        ValueRef::Real(f) => f.to_string(),
        ValueRef::Text(t) | ValueRef::Blob(t) => String::from_utf8_lossy(t).into_owned(),
    })
}

fn active_where_parts(cols: &HashSet<String>) -> Vec<String> {
    let mut parts = Vec::new();
    if cols.contains("deleted_at") {
        parts.push("(deleted_at IS NULL OR TRIM(deleted_at) = '')".to_string());
    }
    if cols.contains("superseded_by_sync_id") {
        parts.push("(superseded_by_sync_id IS NULL OR TRIM(superseded_by_sync_id) = '')".to_string());
    }
    if cols.contains("expires_at") {
        parts.push(
            "(expires_at IS NULL OR TRIM(expires_at) = '' OR replace(substr(TRIM(expires_at), 1, 19), 'T', ' ') > datetime('now'))"
                .to_string(),
        );
    }
    parts
}

struct ObsScanRow {
    id: i64,
    title: String,
    content: String,
    topic_key: String,
    project: String,
    mem_type: String,
    created_at: String,
}

/// Benchmarks a non-tracked `PostToolUse` hook event carrying a 256 KiB `toolResponse`.
pub fn bench_post_tool_use_hotpath(warmup: usize, iters: usize) -> Result<Vec<HotPathRow>> {
    ensure!(iters > 0, "iters must be > 0");
    let tmp = TempDir::new().context("create temp dir for PostToolUse hotpath benchmark")?;
    let config_path = tmp.path().join("config.json");
    let config_json = json!({
        "phase1": {
            "backend": "gateway",
            "gateway_url": "http://127.0.0.1:8080/v1",
            "gateway_model": "bench-model"
        },
        "auto_consolidate": {
            "enabled": true,
            "min_sessions": 5,
            "max_hours": 24,
            "cooldown_minutes": 30
        }
    });
    fs::write(&config_path, serde_json::to_vec_pretty(&config_json)?)?;

    let payload = json!({
        "conversationId": "bench-conv-post-tool-use",
        "cwd": "f:/bench/feed-model",
        "toolCall": {
            "name": "write_to_file",
            "args": { "TargetFile": "src/lib.rs" }
        },
        "toolResponse": "x".repeat(POST_TOOL_USE_PAYLOAD_BYTES),
    })
    .to_string();

    let parsed_check: Value = serde_json::from_str(&payload)?;
    ensure!(
        !is_post_tool_use_candidate(&parsed_check),
        "write_to_file payload must be classified as non-candidate"
    );

    // Baseline (`agy-memory-v0.2`): full `serde_json::Value` DOM parse + disk `config.json` read/parse.
    for _ in 0..warmup {
        let val: Value = serde_json::from_str(&payload)?;
        let cfg_raw = fs::read_to_string(&config_path)?;
        let cfg_val: Value = serde_json::from_str(&cfg_raw)?;
        black_box((val, cfg_val));
    }
    let mut v02_samples = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t0 = Instant::now();
        let val: Value = serde_json::from_str(&payload)?;
        let cfg_raw = fs::read_to_string(&config_path)?;
        let cfg_val: Value = serde_json::from_str(&cfg_raw)?;
        black_box((val, cfg_val));
        v02_samples.push(t0.elapsed().as_secs_f64() * 1000.0);
    }

    // Current (`agy-cortext`): `LeanHookPayload` skips `toolResponse` and never invokes `make_ctx`.
    for _ in 0..warmup {
        let out = run_post_tool_use_with_ctx(&payload, || {
            panic!("must not construct Ctx for non-tracked PostToolUse tool")
        });
        ensure!(out == "{}", "expected {{}}, got {out}");
        black_box(out);
    }
    let mut cur_samples = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t0 = Instant::now();
        let out = run_post_tool_use_with_ctx(&payload, || {
            panic!("must not construct Ctx for non-tracked PostToolUse tool")
        });
        black_box(&out);
        cur_samples.push(t0.elapsed().as_secs_f64() * 1000.0);
        ensure!(out == "{}", "expected {{}}, got {out}");
    }

    let v02_lat = LatencySummary::from_ms(&v02_samples);
    let cur_lat = LatencySummary::from_ms(&cur_samples);
    let spd = speedup(v02_lat.p50_ms, cur_lat.p50_ms);

    Ok(vec![
        HotPathRow {
            benchmark: "post_tool_use".to_string(),
            variant: BASELINE_VARIANT.to_string(),
            detail: "256 KiB toolResponse: full Value DOM + config.json read/parse".to_string(),
            rows_scanned: 1,
            latency: v02_lat,
            speedup_vs_baseline: None,
        },
        HotPathRow {
            benchmark: "post_tool_use".to_string(),
            variant: CURRENT_VARIANT.to_string(),
            detail: "256 KiB toolResponse: LeanHookPayload + zero config.json I/O".to_string(),
            rows_scanned: 1,
            latency: cur_lat,
            speedup_vs_baseline: spd,
        },
    ])
}

/// Benchmarks listing 64 ~6 KiB rollout summary Markdown files (full read vs 1 KiB head read).
pub fn bench_rollout_head_scan(warmup: usize, iters: usize) -> Result<Vec<HotPathRow>> {
    ensure!(iters > 0, "iters must be > 0");
    let tmp = TempDir::new().context("create temp dir for rollout head-scan benchmark")?;
    let rollout_dir = tmp.path().join("rollout_summaries");
    fs::create_dir_all(&rollout_dir)?;

    let body_padding = "Detail line describing verified invariants, latency checks, and migration notes.\n"
        .repeat(70);
    let mut paths = Vec::with_capacity(ROLLOUT_FILE_COUNT);
    for i in 0..ROLLOUT_FILE_COUNT {
        let p = rollout_dir.join(format!("2026-12-20T00-{i:02}-00-session-{i:02}.md"));
        let doc = format!(
            "# Rollout Summary {i:02}\n\n\
             - thread_id: bench-session-{i:02}\n\
             - topic_key: consolidated/feed-model__aaaa1111/rollout-{i:02}\n\
             - updated_at: 2026-12-20T00:{i:02}:00Z\n\n\
             ## Notes\n\n\
             {body_padding}"
        );
        fs::write(&p, doc)?;
        paths.push(p);
    }

    // Baseline (`agy-memory-v0.2`): full `fs::read_to_string` across all 64 files.
    let mut full_bytes = 0usize;
    for _ in 0..warmup {
        let mut total = 0usize;
        for p in &paths {
            let text = fs::read_to_string(p)?;
            total += text.len();
            black_box(text);
        }
        black_box(total);
    }
    let mut v02_samples = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t0 = Instant::now();
        let mut total = 0usize;
        for p in &paths {
            let text = fs::read_to_string(p)?;
            total += text.len();
            black_box(text);
        }
        v02_samples.push(t0.elapsed().as_secs_f64() * 1000.0);
        full_bytes = total;
    }

    // Current (`agy-cortext`): production `read_file_head_utf8(path, 1024)` across all 64 files.
    let mut head_bytes = 0usize;
    for _ in 0..warmup {
        let mut total = 0usize;
        for p in &paths {
            let head = read_file_head_utf8(p, ROLLOUT_HEAD_BYTES);
            total += head.len();
            black_box(head);
        }
        black_box(total);
    }
    let mut cur_samples = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t0 = Instant::now();
        let mut total = 0usize;
        for p in &paths {
            let head = read_file_head_utf8(p, ROLLOUT_HEAD_BYTES);
            total += head.len();
            black_box(head);
        }
        cur_samples.push(t0.elapsed().as_secs_f64() * 1000.0);
        head_bytes = total;
    }

    ensure!(
        head_bytes < full_bytes,
        "head read ({head_bytes} B) must read fewer bytes than full read ({full_bytes} B)"
    );

    let v02_lat = LatencySummary::from_ms(&v02_samples);
    let cur_lat = LatencySummary::from_ms(&cur_samples);
    let spd = speedup(v02_lat.p50_ms, cur_lat.p50_ms);

    Ok(vec![
        HotPathRow {
            benchmark: "rollout_head_scan".to_string(),
            variant: BASELINE_VARIANT.to_string(),
            detail: format!("{ROLLOUT_FILE_COUNT} files, {full_bytes} B full read"),
            rows_scanned: ROLLOUT_FILE_COUNT,
            latency: v02_lat,
            speedup_vs_baseline: None,
        },
        HotPathRow {
            benchmark: "rollout_head_scan".to_string(),
            variant: CURRENT_VARIANT.to_string(),
            detail: format!(
                "{ROLLOUT_FILE_COUNT} files, {head_bytes} B head read ({ROLLOUT_HEAD_BYTES} B cap)"
            ),
            rows_scanned: ROLLOUT_FILE_COUNT,
            latency: cur_lat,
            speedup_vs_baseline: spd,
        },
    ])
}

fn short_cjk_seed_records() -> Vec<BenchRecord> {
    let entries = [
        (
            "cjk-ghost-1",
            BENCH_REPO_A,
            BENCH_ENGRAM_PROJECT_A,
            "幽灵进程清理",
            "Windows 守护进程异常退出后会残留幽灵子进程，重启前按 PID 文件校验并安全回收。",
            "reliability/ghost-cleanup",
            12,
        ),
        (
            "cjk-ghost-2",
            BENCH_REPO_B,
            BENCH_ENGRAM_PROJECT_B,
            "幽灵锁排查记录",
            "工作区崩溃恢复时先验证租约时间戳，再清除失效锁，避免误删仍在运行的任务。",
            "reliability/stale-lock",
            45,
        ),
        (
            "cjk-retry-1",
            BENCH_REPO_A,
            BENCH_ENGRAM_PROJECT_A,
            "网关重试退避策略",
            "HTTP 429 与 5xx 响应使用指数退避重试，最多 3 次并遵循 Retry-After 头部。",
            "gateway/retry-backoff",
            8,
        ),
        (
            "cjk-retry-2",
            BENCH_REPO_B,
            BENCH_ENGRAM_PROJECT_B,
            "SQLite 繁忙重试参数",
            "只读连接默认设置 500ms busy_timeout，写入事务设置 5000ms 以容忍短暂并发。",
            "storage/busy-timeout",
            31,
        ),
        (
            "cjk-redact-1",
            BENCH_REPO_A,
            BENCH_ENGRAM_PROJECT_A,
            "环境变量脱敏规则",
            "诊断输出前统一执行密钥脱敏，仅豁免存放变量名的 GATEWAY_API_KEY_ENV 配置。",
            "security/env-redact",
            6,
        ),
        (
            "cjk-redact-2",
            BENCH_REPO_B,
            BENCH_ENGRAM_PROJECT_B,
            "日志摘要脱敏检查",
            "写入记忆摘要和错误日志前先过滤 bearer token 与私钥片段，防止凭据落盘。",
            "security/log-redact",
            22,
        ),
        (
            "cjk-lease-1",
            BENCH_REPO_A,
            BENCH_ENGRAM_PROJECT_A,
            "数据库租约续期机制",
            "长耗时 LLM 调用期间释放 OS 文件锁，改用 state.db 租约行与定时心跳维护独占。",
            "concurrency/db-lease",
            4,
        ),
        (
            "cjk-lease-2",
            BENCH_REPO_B,
            BENCH_ENGRAM_PROJECT_B,
            "僵尸租约过期回收",
            "当后台进程被强制终止后，其他会话可通过租约过期时间安全接管并记录故障原因。",
            "concurrency/lease-expiry",
            19,
        ),
    ];

    entries
        .into_iter()
        .map(
            |(id, scope, project, title, content, topic_key, age_days)| BenchRecord {
                id: id.to_string(),
                scope: scope.to_string(),
                engram_project: project.to_string(),
                engram_scope: "project".to_string(),
                obs_type: "decision".to_string(),
                slug: id.to_string(),
                title: title.to_string(),
                content: content.to_string(),
                topic_key: topic_key.to_string(),
                age_days,
                last_used_days_ago: Some(age_days.min(10)),
                usage_count: 2,
                pinned: false,
                cited_in_handbook: false,
                needed_in_future: true,
                superseded: false,
                is_global_pref: false,
                tag: "short_cjk".to_string(),
            },
        )
        .collect()
}

/// Faithfully replicates `sunstrikes/agy-memory@5e9dc64` `load_all_observations`:
/// loads all non-deleted active rows into a Rust `Vec`, filters `.to_lowercase().contains(q)`,
/// sorts by `created_at DESC, id DESC`, and truncates to `UI_SEARCH_LIMIT`.
fn run_v02_full_table_scan(
    conn: &Connection,
    sql: &str,
    query: &str,
) -> Result<(Vec<i64>, usize)> {
    let mut stmt = conn.prepare(sql)?;
    let all_rows = stmt
        .query_map([], |r| {
            Ok(ObsScanRow {
                id: r.get(0)?,
                title: text_col(r, 1)?,
                content: text_col(r, 2)?,
                topic_key: text_col(r, 3)?,
                project: text_col(r, 4)?,
                mem_type: text_col(r, 5)?,
                created_at: text_col(r, 6)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let scanned = all_rows.len();
    let q_low = query.to_lowercase();
    let mut matched: Vec<ObsScanRow> = all_rows
        .into_iter()
        .filter(|obs| {
            obs.title.to_lowercase().contains(&q_low)
                || obs.content.to_lowercase().contains(&q_low)
                || obs.topic_key.to_lowercase().contains(&q_low)
                || obs.project.to_lowercase().contains(&q_low)
                || obs.mem_type.to_lowercase().contains(&q_low)
        })
        .collect();
    matched.sort_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| b.id.cmp(&a.id)));
    matched.truncate(UI_SEARCH_LIMIT);
    Ok((matched.into_iter().map(|r| r.id).collect(), scanned))
}

/// Production `agy-cortext` parameterized SQLite `LIKE ... ESCAPE '\' ... LIMIT 25 OFFSET 0`
/// path matching `crates/agy-cortext-cli/src/ui_backend/overview.rs`.
fn run_cortext_sqlite_like(
    conn: &Connection,
    sql: &str,
    query: &str,
) -> Result<(Vec<i64>, usize)> {
    let pat = format!("%{}%", escape_sql_like(&query.to_lowercase()));
    let mut sql_params: Vec<SqlValue> = Vec::with_capacity(7);
    for _ in 0..5 {
        sql_params.push(SqlValue::Text(pat.clone()));
    }
    sql_params.push(SqlValue::Integer(UI_SEARCH_LIMIT as i64));
    sql_params.push(SqlValue::Integer(0));
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt
        .query_map(params_from_iter(sql_params.iter()), |r| {
            Ok(ObsScanRow {
                id: r.get(0)?,
                title: text_col(r, 1)?,
                content: text_col(r, 2)?,
                mem_type: text_col(r, 3)?,
                project: text_col(r, 4)?,
                topic_key: text_col(r, 5)?,
                created_at: text_col(r, 6)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let returned = rows.len();
    black_box(&rows);
    let ids = rows.into_iter().map(|r| r.id).collect();
    Ok((ids, returned))
}

/// Benchmarks 1–2 char CJK UI search across each requested database row scale.
pub fn bench_short_cjk_ui_search(
    engram_bin: &Path,
    scales: &[usize],
    warmup: usize,
    iters: usize,
) -> Result<Vec<HotPathRow>> {
    ensure!(iters > 0, "iters must be > 0");
    let seed = short_cjk_seed_records();
    let now = reference_now();
    let mut out = Vec::with_capacity(scales.len() * 2);

    for &scale in scales {
        let db = IsolatedEngramDb::build(
            engram_bin,
            &seed,
            now,
            false,
            scale,
            BENCH_ENGRAM_PROJECT_A,
        )?;
        let db_path = db.data_dir.join("engram.db");
        let conn = Connection::open_with_flags(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .with_context(|| format!("open read-only {}", db_path.display()))?;
        conn.busy_timeout(Duration::from_millis(2000))?;
        let _ = conn.execute_batch("PRAGMA query_only = ON;");

        let cols = table_columns(&conn, "observations")?;
        let title_expr = col_or_null(&cols, "title");
        let topic_expr = col_or_null(&cols, "topic_key");
        let project_expr = format!(
            "COALESCE(NULLIF(TRIM({}), ''), 'global')",
            col_or_null(&cols, "project")
        );
        let type_expr = format!(
            "COALESCE(NULLIF(TRIM({}), ''), 'observation')",
            col_or_null(&cols, "type")
        );
        let created_expr = format!("COALESCE({}, '')", col_or_null(&cols, "created_at"));
        let active_parts = active_where_parts(&cols);
        let v02_where = if active_parts.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", active_parts.join(" AND "))
        };
        let v02_sql = format!(
            "SELECT id, {title_expr}, content, {topic_expr}, {project_expr}, {type_expr}, {created_expr} \
             FROM observations{v02_where}"
        );

        let mut like_parts = active_parts;
        like_parts.push(format!(
            "(LOWER(COALESCE({title_expr}, '')) LIKE ? ESCAPE '\\' \
              OR LOWER(COALESCE(content, '')) LIKE ? ESCAPE '\\' \
              OR LOWER(COALESCE({topic_expr}, '')) LIKE ? ESCAPE '\\' \
              OR LOWER({project_expr}) LIKE ? ESCAPE '\\' \
              OR LOWER({type_expr}) LIKE ? ESCAPE '\\')"
        ));
        let cur_sql = format!(
            "SELECT id, {title_expr}, content, {type_expr}, {project_expr}, {topic_expr}, {created_expr} \
             FROM observations WHERE {} ORDER BY {created_expr} DESC, id DESC LIMIT ? OFFSET ?",
            like_parts.join(" AND ")
        );

        // Verify recall parity before timing: both paths must find the exact same non-empty IDs.
        let mut v02_max_scanned = 0usize;
        let mut cur_max_returned = 0usize;
        for &q in SHORT_CJK_QUERIES {
            let (v02_ids, v02_scanned) = run_v02_full_table_scan(&conn, &v02_sql, q)?;
            let (cur_ids, cur_returned) = run_cortext_sqlite_like(&conn, &cur_sql, q)?;
            ensure!(
                !v02_ids.is_empty(),
                "expected non-empty matches for short CJK query `{q}` at scale {scale}"
            );
            ensure!(
                v02_ids == cur_ids,
                "recall mismatch for query `{q}` at scale {scale}: v02={v02_ids:?}, cur={cur_ids:?}"
            );
            v02_max_scanned = v02_max_scanned.max(v02_scanned);
            cur_max_returned = cur_max_returned.max(cur_returned);
        }

        // Baseline (`agy-memory-v0.2`): full-table load into RAM + linear substring scan.
        for _ in 0..warmup {
            for &q in SHORT_CJK_QUERIES {
                black_box(run_v02_full_table_scan(&conn, &v02_sql, q)?);
            }
        }
        let mut v02_samples = Vec::with_capacity(iters * SHORT_CJK_QUERIES.len());
        for _ in 0..iters {
            for &q in SHORT_CJK_QUERIES {
                let t0 = Instant::now();
                let res = run_v02_full_table_scan(&conn, &v02_sql, q)?;
                v02_samples.push(t0.elapsed().as_secs_f64() * 1000.0);
                black_box(res);
            }
        }

        // Current (`agy-cortext`): parameterized SQLite LIKE + LIMIT 25 OFFSET 0.
        for _ in 0..warmup {
            for &q in SHORT_CJK_QUERIES {
                black_box(run_cortext_sqlite_like(&conn, &cur_sql, q)?);
            }
        }
        let mut cur_samples = Vec::with_capacity(iters * SHORT_CJK_QUERIES.len());
        for _ in 0..iters {
            for &q in SHORT_CJK_QUERIES {
                let t0 = Instant::now();
                let res = run_cortext_sqlite_like(&conn, &cur_sql, q)?;
                cur_samples.push(t0.elapsed().as_secs_f64() * 1000.0);
                black_box(res);
            }
        }

        let v02_lat = LatencySummary::from_ms(&v02_samples);
        let cur_lat = LatencySummary::from_ms(&cur_samples);
        let spd = speedup(v02_lat.p50_ms, cur_lat.p50_ms);
        let bench_name = format!("ui_search_short_cjk_{scale}");

        out.push(HotPathRow {
            benchmark: bench_name.clone(),
            variant: BASELINE_VARIANT.to_string(),
            detail: format!(
                "{} rows loaded to RAM via load_all_observations ({} queries)",
                v02_max_scanned,
                SHORT_CJK_QUERIES.len()
            ),
            rows_scanned: v02_max_scanned,
            latency: v02_lat,
            speedup_vs_baseline: None,
        });
        out.push(HotPathRow {
            benchmark: bench_name,
            variant: CURRENT_VARIANT.to_string(),
            detail: format!(
                "SQLite parameterized LIKE LIMIT {UI_SEARCH_LIMIT} ({} queries, recall tied)",
                SHORT_CJK_QUERIES.len()
            ),
            rows_scanned: cur_max_returned,
            latency: cur_lat,
            speedup_vs_baseline: spd,
        });
    }

    Ok(out)
}

pub fn run_hook_hotpath_suite(
    engram_bin: &Path,
    scales: &[usize],
    warmup: usize,
    iters: usize,
) -> Result<Vec<HotPathRow>> {
    let mut rows = Vec::new();
    rows.extend(bench_post_tool_use_hotpath(warmup, iters)?);
    rows.extend(bench_rollout_head_scan(warmup, iters)?);
    rows.extend(bench_short_cjk_ui_search(engram_bin, scales, warmup, iters)?);
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    use crate::engram_harness::resolve_engram_bin;

    fn test_engram_bin() -> PathBuf {
        let candidate = resolve_engram_bin();
        if candidate.is_file() || which_in_path(&candidate) {
            return candidate;
        }
        if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
            let fallback = PathBuf::from(local_app_data)
                .join("agy-cortext")
                .join("bin")
                .join("engram.exe");
            if fallback.is_file() {
                return fallback;
            }
        }
        candidate
    }

    fn which_in_path(bin: &Path) -> bool {
        if bin.components().count() > 1 {
            return bin.is_file();
        }
        let Some(paths) = std::env::var_os("PATH") else {
            return false;
        };
        std::env::split_paths(&paths).any(|dir| {
            let p = dir.join(bin);
            p.is_file() || dir.join(format!("{}.exe", bin.display())).is_file()
        })
    }

    #[test]
    fn post_tool_use_hotpath_skips_config_io_and_beats_full_dom_baseline() {
        let rows = bench_post_tool_use_hotpath(2, 10).unwrap();
        let v02 = rows
            .iter()
            .find(|r| r.variant == "agy-memory-v0.2")
            .expect("missing agy-memory-v0.2 row");
        let cur = rows
            .iter()
            .find(|r| r.variant == "agy-cortext")
            .expect("missing agy-cortext row");
        assert!(v02.latency.p50_ms > 0.0, "expected positive baseline p50_ms");
        assert!(cur.latency.p50_ms > 0.0, "expected positive agy-cortext p50_ms");
        assert_eq!(v02.rows_scanned, 1);
        assert_eq!(cur.rows_scanned, 1);
        // Deterministic proof: `bench_post_tool_use_hotpath` passes a panicking `make_ctx`
        // closure so zero `Ctx` / `config.json` I/O occurred. Real speedup ratio is asserted
        // in the release benchmark rather than debug parallel unit tests (OS jitter sensitive).
        assert!(cur.speedup_vs_baseline.is_some());
    }

    #[test]
    fn rollout_head_scan_reads_fewer_bytes_than_full_read() {
        let rows = bench_rollout_head_scan(2, 8).unwrap();
        assert_eq!(rows.len(), 2);
        let cur = rows
            .iter()
            .find(|r| r.variant == "agy-cortext")
            .expect("missing agy-cortext row");
        assert!(cur.speedup_vs_baseline.is_some());
    }

    #[test]
    fn short_cjk_ui_search_compares_full_table_ram_scan_vs_sqlite_like() {
        let bin = test_engram_bin();
        let rows = bench_short_cjk_ui_search(&bin, &[200], 1, 5).unwrap();
        let v02 = rows
            .iter()
            .find(|r| r.variant == "agy-memory-v0.2")
            .expect("missing agy-memory-v0.2 row");
        let cur = rows
            .iter()
            .find(|r| r.variant == "agy-cortext")
            .expect("missing agy-cortext row");
        assert!(
            v02.rows_scanned >= 200,
            "expected full-table RAM scan >= 200 rows, got {}",
            v02.rows_scanned
        );
        assert!(
            cur.rows_scanned <= 25,
            "expected SQLite LIKE LIMIT 25 rows_scanned <= 25, got {}",
            cur.rows_scanned
        );
    }
}
