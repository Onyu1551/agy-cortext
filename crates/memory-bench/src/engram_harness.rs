//! Isolated Engram v3.9.0 DB builder and query backends (direct SQLite FTS5,
//! warm `engram mcp --tools=agent` JSON-RPC stdio client, and cold `engram search` CLI).
//!
//! Always operates inside a fresh `tempfile::TempDir` with `ENGRAM_DATA_DIR` overridden;
//! never reads or modifies the user's real `~/.engram/`.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use agy_cortext_cli::engram::EngramReader;
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use codex_memory_core::redact::estimate_tokens;
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OpenFlags, params, params_from_iter};
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::dataset::{BenchRecord, GLOBAL_SCOPE};

pub const DEFAULT_ENGRAM_BIN: &str = "engram";
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn is_executable_in_path(bin: &Path) -> bool {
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

/// Locate an existing `engram` binary across `ENGRAM_BIN`, `AGY_CORTEXT_ENGRAM_BIN`, `PATH`,
/// and standard user install directories. Returns `None` when no binary is installed.
pub fn resolve_engram_bin_opt() -> Option<PathBuf> {
    for env_key in ["ENGRAM_BIN", "AGY_CORTEXT_ENGRAM_BIN"] {
        if let Some(val) = std::env::var_os(env_key).filter(|v| !v.is_empty()) {
            let p = PathBuf::from(val);
            if p.is_file() || is_executable_in_path(&p) {
                return Some(p);
            }
            return None;
        }
    }
    let bare = PathBuf::from(DEFAULT_ENGRAM_BIN);
    if is_executable_in_path(&bare) {
        return Some(bare);
    }
    #[cfg(windows)]
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        let candidate = PathBuf::from(local_app_data)
            .join("agy-cortext")
            .join("bin")
            .join("engram.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let local_bin = PathBuf::from(home).join(".local").join("bin").join("engram");
            if local_bin.is_file() {
                return Some(local_bin);
            }
        }
        for candidate in ["/opt/homebrew/bin/engram", "/usr/local/bin/engram"] {
            let p = PathBuf::from(candidate);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Resolve the `engram` binary from `ENGRAM_BIN`, `AGY_CORTEXT_ENGRAM_BIN`, `PATH`,
/// or standard install paths (falling back to bare `"engram"`).
pub fn resolve_engram_bin() -> PathBuf {
    for env_key in ["ENGRAM_BIN", "AGY_CORTEXT_ENGRAM_BIN"] {
        if let Some(val) = std::env::var_os(env_key).filter(|v| !v.is_empty()) {
            return PathBuf::from(val);
        }
    }
    resolve_engram_bin_opt().unwrap_or_else(|| PathBuf::from(DEFAULT_ENGRAM_BIN))
}
/// Max preview chars per search hit for direct FTS5 / lexical backends so reply token counts
/// match compact preview semantics (`engram mem_search`) rather than dumping full 24 KB transcripts.
pub const PREVIEW_SNIPPET_CHARS: usize = 300;

/// Uniform return type for all search backends (replaces raw 3-tuples).
#[derive(Debug, Clone)]
pub struct SearchOutcome {
    pub ids: Vec<String>,
    pub reply_tokens: usize,
    pub latency_ms: f64,
}

pub fn compact_snippet(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in text.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

fn escape_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn engram_command(engram_bin: &Path, data_dir: &Path) -> Command {
    let mut cmd = Command::new(engram_bin);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.env("ENGRAM_DATA_DIR", data_dir)
        .env("ENGRAM_NO_UPDATE_CHECK", "1");
    cmd
}

fn resolve_row_id(id_map: &HashMap<i64, String>, obs_id: i64) -> String {
    id_map
        .get(&obs_id)
        .cloned()
        .unwrap_or_else(|| format!("filler-{obs_id}"))
}

pub struct IsolatedEngramDb {
    _tmp: TempDir,
    pub data_dir: PathBuf,
    pub engram_bin: PathBuf,
    pub total_rows: usize,
    pub id_map: HashMap<i64, String>,
    ref_now_sql: String,
    reader: EngramReader,
    read_conn: Connection,
}

fn bootstrap_inline_schema(conn: &Connection) -> Result<String> {
    conn.execute_batch(
        "CREATE TABLE sessions (
            id TEXT PRIMARY KEY,
            project TEXT NOT NULL,
            directory TEXT NOT NULL,
            started_at TEXT NOT NULL DEFAULT (datetime('now')),
            ended_at TEXT,
            summary TEXT
        );
        INSERT INTO sessions (id, project, directory)
        VALUES ('bench-inline-session', '__bench_init__', '.');
        CREATE TABLE observations (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            sync_id TEXT,
            session_id TEXT NOT NULL,
            type TEXT NOT NULL,
            title TEXT NOT NULL,
            content TEXT NOT NULL,
            tool_name TEXT,
            project TEXT,
            scope TEXT NOT NULL DEFAULT 'project',
            topic_key TEXT,
            normalized_hash TEXT,
            revision_count INTEGER NOT NULL DEFAULT 1,
            duplicate_count INTEGER NOT NULL DEFAULT 1,
            last_seen_at TEXT,
            pinned BOOLEAN NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            updated_at TEXT NOT NULL DEFAULT (datetime('now')),
            deleted_at TEXT,
            review_after TEXT,
            superseded_by_sync_id TEXT,
            expires_at TEXT,
            FOREIGN KEY (session_id) REFERENCES sessions(id)
        );
        CREATE INDEX idx_obs_session ON observations(session_id);
        CREATE INDEX idx_obs_type ON observations(type);
        CREATE INDEX idx_obs_project ON observations(project);
        CREATE INDEX idx_obs_project_lower ON observations(LOWER(project));
        CREATE INDEX idx_obs_scope ON observations(scope);
        CREATE INDEX idx_obs_created ON observations(created_at DESC);
        CREATE INDEX idx_obs_topic ON observations(topic_key, project, scope, updated_at DESC);
        CREATE INDEX idx_obs_deleted ON observations(deleted_at);
        CREATE VIRTUAL TABLE observations_fts USING fts5(
            title,
            content,
            tool_name,
            type,
            project,
            topic_key,
            tokenize='trigram remove_diacritics 1',
            content='observations',
            content_rowid='id'
        );
        CREATE TRIGGER obs_fts_insert AFTER INSERT ON observations
            WHEN new.deleted_at IS NULL BEGIN
                INSERT INTO observations_fts(rowid, title, content, tool_name, type, project, topic_key)
                VALUES (new.id, new.title, new.content, new.tool_name, new.type, new.project, new.topic_key);
            END;
        CREATE TRIGGER obs_fts_delete BEFORE DELETE ON observations
            WHEN old.deleted_at IS NULL BEGIN
                DELETE FROM observations_fts WHERE rowid = old.id;
            END;
        CREATE TRIGGER obs_fts_update BEFORE UPDATE ON observations
            WHEN old.deleted_at IS NULL BEGIN
                DELETE FROM observations_fts WHERE rowid = old.id;
            END;
        CREATE TRIGGER obs_fts_update_insert AFTER UPDATE ON observations
            WHEN new.deleted_at IS NULL BEGIN
                INSERT INTO observations_fts(rowid, title, content, tool_name, type, project, topic_key)
                VALUES (new.id, new.title, new.content, new.tool_name, new.type, new.project, new.topic_key);
            END;",
    )
    .context("bootstrap inline engram schema")?;
    Ok("bench-inline-session".to_string())
}

impl IsolatedEngramDb {
    /// Creates an isolated temp Engram database using the real `engram` CLI when `Some(bin)` is
    /// passed, or the matching inline SQLite FTS5 trigram schema when `None` (hermetic unit
    /// tests and `--skip-mcp` runs without an external `engram` binary), then bulk-inserts
    /// `records` (optionally deduplicating by non-empty `(project, scope, topic_key)`, matching
    /// Engram's scoped topic upsert semantics) plus realistic filler rows up to `target_rows`.
    pub fn build_with_optional_engram(
        engram_bin: Option<&Path>,
        records: &[BenchRecord],
        now: DateTime<Utc>,
        upsert_by_topic: bool,
        target_rows: usize,
        filler_project: &str,
    ) -> Result<Self> {
        let tmp = TempDir::new().context("create temp dir for isolated engram db")?;
        let data_dir = tmp.path().join("engram-data");
        std::fs::create_dir_all(&data_dir)?;
        let db_path = data_dir.join("engram.db");

        let (mut conn, session_id) = if let Some(bin) = engram_bin {
            // Bootstrap the exact production schema and triggers via the real `engram` binary.
            let init_out = engram_command(bin, &data_dir)
                .args([
                    "save",
                    "bootstrap",
                    "isolated benchmark schema init marker",
                    "--type",
                    "config",
                    "--project",
                    "__bench_init__",
                    "--topic",
                    "bench/init",
                ])
                .stdin(Stdio::null())
                .output()
                .with_context(|| format!("spawn {} save for schema init", bin.display()))?;
            if !init_out.status.success() {
                bail!(
                    "engram schema bootstrap failed: {}",
                    String::from_utf8_lossy(&init_out.stderr).trim()
                );
            }

            let conn = Connection::open(&db_path).context("open isolated engram.db")?;
            conn.busy_timeout(Duration::from_millis(5000))?;
            let session_id: String = conn.query_row(
                "SELECT session_id FROM observations LIMIT 1",
                [],
                |r| r.get(0),
            )?;
            // Remove the bootstrap row so it never interferes with counts or rankings.
            conn.execute("DELETE FROM observations", [])?;
            (conn, session_id)
        } else {
            let conn = Connection::open(&db_path).context("open isolated engram.db")?;
            conn.busy_timeout(Duration::from_millis(5000))?;
            let session_id = bootstrap_inline_schema(&conn)?;
            (conn, session_id)
        };

        let effective_records: Vec<&BenchRecord> = if upsert_by_topic {
            // Keep the newest record per non-empty `(engram_project, engram_scope, topic_key)`.
            // Records with an empty `topic_key` are kept distinctly (matching real Engram insert
            // semantics), and same-day ties prefer the later entry in input order.
            let mut best: HashMap<(&str, &str, &str), &BenchRecord> = HashMap::new();
            let mut untagged: Vec<&BenchRecord> = Vec::new();
            for r in records {
                let tk = r.topic_key.trim();
                if tk.is_empty() {
                    untagged.push(r);
                    continue;
                }
                let key = (r.engram_project.as_str(), r.engram_scope.as_str(), tk);
                best.entry(key)
                    .and_modify(|cur| {
                        if r.age_days <= cur.age_days {
                            *cur = r;
                        }
                    })
                    .or_insert(r);
            }
            let mut kept: Vec<&BenchRecord> = best.into_values().chain(untagged).collect();
            kept.sort_by(|a, b| a.id.cmp(&b.id));
            kept
        } else {
            records.iter().collect()
        };

        let mut id_map = HashMap::with_capacity(effective_records.len());
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO observations (
                    session_id, type, title, content, project, scope, topic_key,
                    pinned, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
            )?;
            for r in &effective_records {
                let ts = r.created_at_sql(now);
                stmt.execute(params![
                    session_id,
                    r.obs_type,
                    r.title,
                    r.content,
                    r.engram_project,
                    r.engram_scope,
                    r.topic_key,
                    if r.pinned { 1 } else { 0 },
                    ts,
                ])?;
                let row_id = tx.last_insert_rowid();
                id_map.insert(row_id, r.id.clone());
            }

            let existing = effective_records.len();
            if target_rows > existing {
                let ts = now.format("%Y-%m-%d %H:%M:%S").to_string();
                let active_proj = if filler_project.trim().is_empty() {
                    "feed-model"
                } else {
                    filler_project
                };
                let filler_n = target_rows - existing;
                for i in 0..filler_n {
                    // 50% of filler rows populate the active `filler_project` with varied
                    // vocabulary so FTS5 posting lists and project filters genuinely scale.
                    let (proj, title, content) = match i % 4 {
                        0 => (
                            active_proj,
                            format!("Pipeline worker checkpoint log #{i}"),
                            format!(
                                "Recorded epoch {i} telemetry snapshot on node-{} with queue latency {} ms and config checksum verified.",
                                i % 64,
                                10 + (i % 40)
                            ),
                        ),
                        1 => (
                            active_proj,
                            format!("Routine build and session trace #{i}"),
                            format!(
                                "Archived incremental artifact {i} for branch release-{}; cache hit rate {}% with zero regression.",
                                i % 16,
                                70 + (i % 29)
                            ),
                        ),
                        2 => (
                            "other-service",
                            format!("Auxiliary collector scrape #{i}"),
                            format!(
                                "Background metric sweep #{i} for collector shard {} completed within nominal budget.",
                                i % 32
                            ),
                        ),
                        _ => (
                            "docs-site",
                            format!("Handbook formatting revision #{i}"),
                            format!(
                                "Normalized table alignment and heading anchors in documentation revision #{i}."
                            ),
                        ),
                    };
                    stmt.execute(params![
                        session_id,
                        "discovery",
                        title,
                        content,
                        proj,
                        "project",
                        format!("filler/{proj}/item-{i}"),
                        0,
                        ts,
                    ])?;
                }
            }
        }
        tx.commit()?;
        let total_rows: usize =
            conn.query_row("SELECT COUNT(*) FROM observations", [], |r| r.get::<_, i64>(0))?
                as usize;
        drop(conn);

        let read_conn = Connection::open_with_flags(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        read_conn.busy_timeout(Duration::from_millis(2000))?;
        let reader = EngramReader::open(&db_path)?
            .context("open production EngramReader on isolated benchmark db")?;
        let ref_now_sql = now.format("%Y-%m-%d %H:%M:%S").to_string();

        Ok(Self {
            _tmp: tmp,
            data_dir,
            engram_bin: engram_bin
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from(DEFAULT_ENGRAM_BIN)),
            total_rows,
            id_map,
            ref_now_sql,
            reader,
            read_conn,
        })
    }

    fn collect_rows(
        &self,
        mut rows: rusqlite::Rows<'_>,
    ) -> Result<Vec<(String, String, String)>> {
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let title: String = row.get(1)?;
            let content: String = row.get(2)?;
            out.push((resolve_row_id(&self.id_map, id), title, content));
        }
        Ok(out)
    }

    fn fetch_ranked_rows(&self, obs_ids: &[i64]) -> Result<Vec<(String, String, String)>> {
        let mut out = Vec::with_capacity(obs_ids.len());
        let mut stmt = self
            .read_conn
            .prepare_cached("SELECT title, content FROM observations WHERE id = ?1")?;
        for &obs_id in obs_ids {
            if let Ok((title, content)) =
                stmt.query_row(params![obs_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            {
                out.push((resolve_row_id(&self.id_map, obs_id), title, content));
            }
        }
        Ok(out)
    }

    fn format_search_outcome(
        rows_out: Vec<(String, String, String)>,
        elapsed_ms: f64,
    ) -> SearchOutcome {
        let mut rendered = String::new();
        let mut ids = Vec::with_capacity(rows_out.len());
        for (id, title, content) in rows_out {
            ids.push(id);
            rendered.push_str(&title);
            rendered.push('\n');
            rendered.push_str(&compact_snippet(&content, PREVIEW_SNIPPET_CHARS));
            rendered.push('\n');
        }
        let reply_tokens = if rendered.is_empty() {
            0
        } else {
            estimate_tokens(&rendered)
        };
        SearchOutcome {
            ids,
            reply_tokens,
            latency_ms: elapsed_ms,
        }
    }

    /// Raw SQLite trigram FTS5 ablation with no `LIKE` fallback: returns empty hits when
    /// `EngramReader::search_fts_with_options` returns `None` (e.g. `<3`-char CJK queries).
    pub fn search_trigram_raw(
        &self,
        query: &str,
        engram_project: &str,
        limit: usize,
    ) -> Result<SearchOutcome> {
        let start = Instant::now();
        let tokens: Vec<&str> = query.split_whitespace().filter(|t| !t.is_empty()).collect();
        if tokens.is_empty() {
            return Ok(SearchOutcome {
                ids: Vec::new(),
                reply_tokens: 0,
                latency_ms: start.elapsed().as_secs_f64() * 1000.0,
            });
        }
        let rows_out = if let Some((_, obs_ids)) = self.reader.search_fts_with_options(
            query,
            Some(engram_project),
            None,
            false,
            false,
            limit,
            0,
            true,
            false,
            Some(&self.ref_now_sql),
        )? {
            self.fetch_ranked_rows(&obs_ids)?
        } else {
            Vec::new()
        };
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        Ok(Self::format_search_outcome(rows_out, elapsed_ms))
    }

    /// Faithfully models `sunstrikes/agy-memory@5e9dc64` `load_all_observations`:
    /// loads all non-deleted observations into a Rust `Vec`, filters by `engram_project` /
    /// `global` scope and case-insensitive substring tokens, sorts newest-first, and truncates
    /// to `limit`.
    pub fn search_ui_full_table_scan(
        &self,
        query: &str,
        engram_project: &str,
        limit: usize,
    ) -> Result<SearchOutcome> {
        let start = Instant::now();
        let tokens: Vec<String> = query
            .split_whitespace()
            .filter(|t| !t.is_empty())
            .map(|t| t.to_lowercase())
            .collect();
        if tokens.is_empty() {
            return Ok(SearchOutcome {
                ids: Vec::new(),
                reply_tokens: 0,
                latency_ms: start.elapsed().as_secs_f64() * 1000.0,
            });
        }
        let mut stmt = self.read_conn.prepare_cached(
            "SELECT id, title, content, COALESCE(project, ''), COALESCE(scope, ''), COALESCE(updated_at, '') \
             FROM observations \
             WHERE deleted_at IS NULL",
        )?;
        let all_rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let is_global = engram_project.eq_ignore_ascii_case(GLOBAL_SCOPE);
        let proj_low = engram_project.to_lowercase();
        let mut matched: Vec<(String, i64, String, String)> = all_rows
            .into_iter()
            .filter_map(|(id, title, content, project, scope, updated_at)| {
                let in_scope = if is_global {
                    project.eq_ignore_ascii_case("global")
                        || scope.eq_ignore_ascii_case("personal")
                } else {
                    project.to_lowercase() == proj_low
                };
                if !in_scope {
                    return None;
                }
                let title_low = title.to_lowercase();
                let content_low = content.to_lowercase();
                let hits_all = tokens
                    .iter()
                    .all(|tok| title_low.contains(tok) || content_low.contains(tok));
                hits_all.then_some((updated_at, id, title, content))
            })
            .collect();

        matched.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        matched.truncate(limit);
        let rows_out: Vec<(String, String, String)> = matched
            .into_iter()
            .map(|(_, id, title, content)| (resolve_row_id(&self.id_map, id), title, content))
            .collect();
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        Ok(Self::format_search_outcome(rows_out, elapsed_ms))
    }

    /// Production SQLite trigram FTS5 query floor delegating directly to
    /// `agy_cortext_cli::engram::EngramReader::search_fts_with_options` (tiered AND -> Quorum-2 ->
    /// high-specificity identifier OR fallback + recency/pinned-weighted BM25). Falls back to
    /// per-token `LIKE` when any token has `< 3` Unicode chars.
    pub fn search_fts5_direct(
        &self,
        query: &str,
        engram_project: &str,
        limit: usize,
    ) -> Result<SearchOutcome> {
        let start = Instant::now();
        let tokens: Vec<&str> = query.split_whitespace().filter(|t| !t.is_empty()).collect();
        if tokens.is_empty() {
            return Ok(SearchOutcome {
                ids: Vec::new(),
                reply_tokens: 0,
                latency_ms: start.elapsed().as_secs_f64() * 1000.0,
            });
        }

        let rows_out = if let Some((_, obs_ids)) = self.reader.search_fts_with_options(
            query,
            Some(engram_project),
            None,
            false,
            false,
            limit,
            0,
            true,
            false,
            Some(&self.ref_now_sql),
        )? {
            self.fetch_ranked_rows(&obs_ids)?
        } else {
            let is_global = engram_project.eq_ignore_ascii_case(GLOBAL_SCOPE);
            let mut sql_params: Vec<SqlValue> = Vec::new();
            let mut filters = vec!["o.deleted_at IS NULL".to_string()];
            if is_global {
                filters.push(
                    "(o.project IS NULL OR TRIM(o.project) = '' OR LOWER(TRIM(o.project)) = 'global')"
                        .to_string(),
                );
            } else {
                sql_params.push(SqlValue::Text(engram_project.to_lowercase()));
                filters.push(format!("LOWER(TRIM(o.project)) = ?{}", sql_params.len()));
            }
            for tok in &tokens {
                sql_params.push(SqlValue::Text(format!("%{}%", escape_like(&tok.to_lowercase()))));
                let idx = sql_params.len();
                filters.push(format!(
                    "(LOWER(COALESCE(o.title, '')) LIKE ?{idx} ESCAPE '\\' \
                      OR LOWER(COALESCE(o.content, '')) LIKE ?{idx} ESCAPE '\\' \
                      OR LOWER(COALESCE(o.topic_key, '')) LIKE ?{idx} ESCAPE '\\' \
                      OR LOWER(COALESCE(o.type, '')) LIKE ?{idx} ESCAPE '\\')"
                ));
            }
            sql_params.push(SqlValue::Integer(limit as i64));
            let limit_idx = sql_params.len();
            let sql = format!(
                "SELECT o.id, o.title, o.content \
                 FROM observations o \
                 WHERE {} \
                 ORDER BY o.updated_at DESC, o.id DESC \
                 LIMIT ?{limit_idx}",
                filters.join(" AND ")
            );
            let mut stmt = self.read_conn.prepare(&sql)?;
            let rows = stmt.query(params_from_iter(sql_params.iter()))?;
            self.collect_rows(rows)?
        };

        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        Ok(Self::format_search_outcome(rows_out, elapsed_ms))
    }

    /// Cold-start `engram search` CLI invocation (measures process spawn + DB open + query).
    pub fn search_cli(
        &self,
        query: &str,
        engram_project: &str,
        limit: usize,
    ) -> Result<SearchOutcome> {
        let start = Instant::now();
        let out = engram_command(&self.engram_bin, &self.data_dir)
            .args([
                "search",
                query,
                "--project",
                engram_project,
                "--limit",
                &limit.to_string(),
            ])
            .stdin(Stdio::null())
            .output()
            .with_context(|| format!("spawn {} search", self.engram_bin.display()))?;
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        if !out.status.success() {
            bail!(
                "engram search failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        let mut ids = Vec::new();
        for line in stdout.lines() {
            // CLI format: `[1] #42 (decision) — Title`
            if let Some(hash_pos) = line.find('#')
                && line.trim_start().starts_with('[')
            {
                let digits: String = line[hash_pos + 1..]
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                if let Ok(obs_id) = digits.parse::<i64>() {
                    ids.push(resolve_row_id(&self.id_map, obs_id));
                }
            }
        }
        let reply_tokens = if stdout.trim().is_empty() {
            0
        } else {
            estimate_tokens(&stdout)
        };
        Ok(SearchOutcome {
            ids,
            reply_tokens,
            latency_ms: elapsed_ms,
        })
    }

    pub fn spawn_warm_mcp(&self) -> Result<WarmEngramMcp> {
        WarmEngramMcp::spawn(&self.engram_bin, &self.data_dir, &self.id_map)
    }
}

/// Persistent `engram mcp --tools=agent` JSON-RPC stdio client for warm `mem_search` timing.
pub struct WarmEngramMcp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    id_map: HashMap<i64, String>,
}

impl WarmEngramMcp {
    fn spawn(
        engram_bin: &Path,
        data_dir: &Path,
        id_map: &HashMap<i64, String>,
    ) -> Result<Self> {
        let mut child = engram_command(engram_bin, data_dir)
            .args(["mcp", "--tools=agent"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("spawn {} mcp", engram_bin.display()))?;
        let stdin = child.stdin.take().context("take engram mcp stdin")?;
        let stdout = BufReader::new(child.stdout.take().context("take engram mcp stdout")?);
        let mut client = Self {
            child,
            stdin,
            stdout,
            next_id: 1,
            id_map: id_map.clone(),
        };
        let init_id = client.alloc_id();
        let init_req = json!({
            "jsonrpc": "2.0",
            "id": init_id,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "memory-bench", "version": env!("CARGO_PKG_VERSION") }
            }
        });
        let init_resp = client.send_and_read(init_id, &init_req)?;
        if let Some(err) = init_resp.get("error") {
            bail!("engram mcp initialize failed: {err}");
        }
        let notif = json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        });
        writeln!(client.stdin, "{notif}")?;
        client.stdin.flush()?;
        Ok(client)
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn send_and_read(&mut self, expected_id: u64, msg: &Value) -> Result<Value> {
        writeln!(self.stdin, "{msg}")?;
        self.stdin.flush()?;
        let mut line = String::new();
        for _ in 0..128 {
            line.clear();
            let n = self.stdout.read_line(&mut line)?;
            if n == 0 {
                bail!("engram mcp closed stdout unexpectedly");
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let val: Value = serde_json::from_str(trimmed)
                .with_context(|| format!("parse engram mcp json-rpc: {trimmed}"))?;
            // Skip server-initiated JSON-RPC notifications (no `id` field).
            let Some(resp_id) = val.get("id") else {
                continue;
            };
            if resp_id.as_u64() != Some(expected_id) {
                bail!("engram mcp response id mismatch: expected {expected_id}, got {resp_id}");
            }
            return Ok(val);
        }
        bail!("engram mcp emitted too many notifications without responding to id={expected_id}");
    }

    pub fn mem_search(
        &mut self,
        query: &str,
        engram_project: &str,
        limit: usize,
    ) -> Result<SearchOutcome> {
        let id = self.alloc_id();
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {
                "name": "mem_search",
                "arguments": {
                    "query": query,
                    "project": engram_project,
                    "limit": limit
                }
            }
        });
        let start = Instant::now();
        let resp = self.send_and_read(id, &req)?;
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        if let Some(err) = resp.get("error") {
            bail!("engram mcp mem_search JSON-RPC error: {err}");
        }
        let text = resp
            .pointer("/result/content/0/text")
            .and_then(Value::as_str)
            .unwrap_or("");
        if resp.pointer("/result/isError").and_then(Value::as_bool) == Some(true) {
            bail!("engram mcp mem_search tool error: {text}");
        }
        let reply_tokens = if text.is_empty() {
            0
        } else {
            estimate_tokens(text)
        };
        let mut ids = Vec::new();
        if let Ok(payload) = serde_json::from_str::<Value>(text)
            && let Some(results) = payload.get("results").and_then(Value::as_array)
        {
            for item in results {
                if let Some(obs_id) = item.get("id").and_then(Value::as_i64) {
                    ids.push(resolve_row_id(&self.id_map, obs_id));
                }
            }
        }
        Ok(SearchOutcome {
            ids,
            reply_tokens,
            latency_ms: elapsed_ms,
        })
    }
}

impl Drop for WarmEngramMcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dataset::{BENCH_ENGRAM_PROJECT_A, build_default_dataset, reference_now};

    #[test]
    fn trigram_raw_misses_short_cjk_while_direct_and_ui_full_scan_hit() {
        let ds = build_default_dataset();
        let db = IsolatedEngramDb::build_with_optional_engram(
            None,
            &ds.records,
            reference_now(),
            true,
            0,
            BENCH_ENGRAM_PROJECT_A,
        )
        .unwrap();

        let raw_trigram_hit = db
            .search_trigram_raw("幽灵窗", BENCH_ENGRAM_PROJECT_A, 5)
            .unwrap();
        let raw = db
            .search_trigram_raw("幽灵", BENCH_ENGRAM_PROJECT_A, 5)
            .unwrap();
        let direct = db
            .search_fts5_direct("幽灵", BENCH_ENGRAM_PROJECT_A, 5)
            .unwrap();
        let ui_scan = db
            .search_ui_full_table_scan("幽灵", BENCH_ENGRAM_PROJECT_A, 5)
            .unwrap();

        assert!(
            raw_trigram_hit.ids.contains(&"a-dec-zh-window".to_string()),
            "expected >=3-char CJK trigram hit to prove FTS5 index is active, got {:?}",
            raw_trigram_hit.ids
        );
        assert!(raw.ids.is_empty(), "expected raw trigram miss, got {:?}", raw.ids);
        assert!(
            direct.ids.contains(&"a-dec-zh-window".to_string()),
            "expected direct FTS5/LIKE hit, got {:?}",
            direct.ids
        );
        assert!(
            ui_scan.ids.contains(&"a-dec-zh-window".to_string()),
            "expected UI full-table scan hit, got {:?}",
            ui_scan.ids
        );
    }

    #[test]
    fn upsert_keeps_untagged_records_distinct_prefers_later_same_day_and_like_matches_topic_key() {
        let mk = |id: &str, topic: &str, age: i64, title: &str| BenchRecord {
            id: id.into(),
            scope: "svc-a__11111111".into(),
            engram_project: "svc-a".into(),
            engram_scope: "project".into(),
            obs_type: "config".into(),
            slug: id.into(),
            title: title.into(),
            content: "go service settings".into(),
            topic_key: topic.into(),
            age_days: age,
            last_used_days_ago: Some(age),
            usage_count: 1,
            pinned: false,
            cited_in_handbook: false,
            needed_in_future: true,
            superseded: false,
            is_global_pref: false,
            tag: "decision".into(),
        };
        let recs = vec![
            mk("untagged-1", "", 5, "First untagged"),
            mk("untagged-2", "", 5, "Second untagged"),
            mk("same-day-v1", "svc/shared", 2, "Old same-day"),
            mk("same-day-v2", "svc/shared", 2, "New same-day"),
        ];
        let db = IsolatedEngramDb::build_with_optional_engram(
            None,
            &recs,
            reference_now(),
            true,
            0,
            "svc-a",
        )
        .unwrap();
        assert_eq!(db.total_rows, 3, "two untagged rows + latest same-day row");
        let vals: Vec<&String> = db.id_map.values().collect();
        assert!(vals.iter().any(|s| *s == "untagged-1"));
        assert!(vals.iter().any(|s| *s == "untagged-2"));
        assert!(vals.iter().any(|s| *s == "same-day-v2"));
        assert!(!vals.iter().any(|s| *s == "same-day-v1"));

        // Short <3-char token triggers LIKE fallback which must match topic_key/type case-insensitively.
        let hit = db.search_fts5_direct("go svc/SHARED", "svc-a", 5).unwrap();
        assert_eq!(hit.ids, vec!["same-day-v2".to_string()]);
    }
}
