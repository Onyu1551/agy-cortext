use std::fs;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;

use codex_memory_core::prompts::DEFAULT_GLOBAL_MAX_CHARS;
use codex_memory_core::storage::CODEX_V2_SUMMARY_MAX_BYTES;
use rusqlite::{Connection, params};
use serde_json::json;
use tempfile::TempDir;

use crate::config::{ConfigData, Ctx, save_config_data};
use crate::engram::topic_key;
use crate::repo_id::resolve_repo;
use crate::state_db::{SessionRow, StateDb, now_rfc3339};

use super::handbooks::find_paired_rollout;
use super::overview::resolve_trigger_cwd;
use super::*;

fn create_engram_with_fts(path: &Path) -> Connection {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "CREATE TABLE sessions (id TEXT PRIMARY KEY, project TEXT NOT NULL, directory TEXT NOT NULL);
         INSERT INTO sessions VALUES ('s1', 'demo-repo', '/ws/demo-repo');
         CREATE TABLE observations (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL,
            type TEXT NOT NULL,
            title TEXT NOT NULL,
            content TEXT NOT NULL,
            tool_name TEXT,
            project TEXT,
            scope TEXT NOT NULL DEFAULT 'project',
            topic_key TEXT,
            revision_count INTEGER NOT NULL DEFAULT 1,
            duplicate_count INTEGER NOT NULL DEFAULT 1,
            pinned BOOLEAN NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            updated_at TEXT NOT NULL DEFAULT (datetime('now')),
            deleted_at TEXT
         );
         CREATE VIRTUAL TABLE observations_fts USING fts5(
            title, content, tool_name, type, project, topic_key,
            -- Omit `remove_diacritics 1` (SQLite 3.45+) so mock-engram's system Python sqlite3
            -- works on older runners such as Ubuntu 22.04 (SQLite 3.37).
            tokenize='trigram',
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
    .unwrap();
    conn
}

#[cfg(unix)]
fn write_mock_engram_bin(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("mock-engram");
    let script = r#"#!/usr/bin/env python3
import os, sqlite3, sys
from datetime import datetime, timezone

db = os.path.join(os.environ["ENGRAM_DATA_DIR"], "engram.db")
os.makedirs(os.path.dirname(db), exist_ok=True)
conn = sqlite3.connect(db)
args = sys.argv[1:]
now = datetime.now(timezone.utc).strftime("%Y-%m-%d %H:%M:%S")
cmd = args[0] if args else ""

if cmd == "delete":
    obs_id = int(args[1])
    hard = "--hard" in args[2:]
    if hard:
        conn.execute("DELETE FROM observations WHERE id = ?", (obs_id,))
    else:
        conn.execute("UPDATE observations SET deleted_at = ?, updated_at = ? WHERE id = ?", (now, now, obs_id))
    conn.commit()
elif cmd == "save":
    obs_type, project, scope, topic = "manual", "global", "project", None
    pos = []
    i = 1
    while i < len(args):
        if args[i] == "--":
            pos.extend(args[i + 1:])
            break
        elif args[i] == "--type": obs_type = args[i + 1]; i += 2
        elif args[i] == "--project": project = args[i + 1]; i += 2
        elif args[i] == "--scope": scope = args[i + 1]; i += 2
        elif args[i] == "--topic": topic = args[i + 1]; i += 2
        else:
            pos.append(args[i])
            i += 1
    title, content = pos[0], pos[1]
    if topic:
        topic = topic.lower()
        row = conn.execute("SELECT id FROM observations WHERE LOWER(topic_key) = LOWER(?) AND deleted_at IS NULL", (topic,)).fetchone()
        if row:
            conn.execute(
                "UPDATE observations SET title=?, content=?, type=?, project=?, scope=?, revision_count=revision_count+1, updated_at=? WHERE id=?",
                (title, content, obs_type, project, scope, now, row[0]),
            )
            conn.commit()
            sys.exit(0)
    conn.execute(
        "INSERT INTO observations (session_id, type, title, content, project, scope, topic_key, created_at, updated_at) VALUES ('s1',?,?,?,?,?,?,?,?)",
        (obs_type, title, content, project, scope, topic, now, now),
    )
    conn.commit()
else:
    sys.stderr.write(f"unknown cmd: {cmd}\n")
    sys.exit(2)
"#;
    fs::write(&path, script).unwrap();
    let mut perms = fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).unwrap();
    path
}

#[cfg(unix)]
#[test]
fn memory_lifecycle_pinned_guard_and_fts5_integrity() {
    let tmp = TempDir::new().unwrap();
    let mut ctx = Ctx::for_home(tmp.path());
    let conn = create_engram_with_fts(&ctx.engram_db_path());
    conn.execute_batch(
        "INSERT INTO observations (session_id, type, title, content, project, scope, topic_key, pinned, created_at, updated_at) VALUES
         ('s1', 'decision', 'ADR 001 RingBuffer', 'Ring buffer design decision', 'demo-repo', 'project', 'adr/ring-buffer', 0, '2026-12-20 10:00:00', '2026-12-20 10:00:00'),
         ('s1', 'bugfix', 'Fix CUDA stream', 'Fixed stream hol blocking', 'demo-repo', 'project', NULL, 0, '2026-12-21 10:00:00', '2026-12-22 10:00:00'),
         ('s1', 'summary', 'Global pref', 'Always reply in Chinese', 'global', 'personal', 'global/language', 0, '2026-12-22 10:00:00', '2026-12-22 10:00:00');",
    )
    .unwrap();
    drop(conn);

    // Missing engram binary must refuse soft_delete / hard_delete cleanly;
    // removed manual `create` / `update` actions are always rejected (Q13).
    ctx.engram_bin_override = Some(tmp.path().join("nonexistent-engram"));
    assert!(
        mutate_memory(
            &ctx,
            &MutateMemoryParams { action: "soft_delete".into(), ids: vec![2], ..Default::default() },
        )
        .is_err()
    );
    for removed_action in ["create", "update"] {
        assert!(
            mutate_memory(
                &ctx,
                &MutateMemoryParams {
                    action: removed_action.into(),
                    ids: vec![1],
                    ..Default::default()
                },
            )
            .is_err(),
            "{removed_action} must be rejected"
        );
    }

    // Wire mock engram CLI.
    ctx.engram_bin_override = Some(write_mock_engram_bin(tmp.path()));

    // Record usage for id=2 and search hits.
    let sdb = StateDb::open(&ctx.state_db_path()).unwrap();
    sdb.record_usage("engram:2", "engram", Some("demo-repo"), ctx.now).unwrap();
    sdb.record_usage("engram:2", "engram", Some("demo-repo"), ctx.now).unwrap();
    sdb.record_usage("engram:mem_search:demo-repo", "engram", Some("demo-repo"), ctx.now).unwrap();
    drop(sdb);

    // Overview counts and joins.
    let ov = get_overview(&ctx).unwrap();
    assert_eq!(ov.active_memories, 3);
    assert_eq!(ov.deleted_memories, 0);
    assert_eq!(ov.important_memories, 3); // decision + usage_count>0 + global/ topic
    assert_eq!(ov.total_exact_recalls, 2);
    assert_eq!(ov.total_search_hits, 1);
    assert_eq!(ov.top_recalled.len(), 1);
    assert_eq!(ov.top_recalled[0].id, 2);
    assert_eq!(ov.top_recalled[0].usage_count, 2);

    // FTS5 query path finds RingBuffer and short trigram falls back to linear scan.
    let fts_res = list_memories(
        &ctx,
        &ListMemoriesParams {
            query: Some("RingBuffer".into()),
            project: Some("demo-repo".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(fts_res.total, 1);
    assert_eq!(fts_res.items[0].id, 1);
    // FTS5 + `important_only: true` must retain id=2 (bugfix, unpinned, no global/ topic,
    // important solely via `state.db` `usage_count > 0`).
    let fts_imp_usage = list_memories(
        &ctx,
        &ListMemoriesParams {
            query: Some("CUDA stream".into()),
            important_only: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(fts_imp_usage.total, 1);
    assert_eq!(fts_imp_usage.items[0].id, 2);
    assert!(fts_imp_usage.items[0].is_important);
    assert_eq!(fts_imp_usage.items[0].usage_count, 2);
    let fallback_res = list_memories(
        &ctx,
        &ListMemoriesParams { query: Some("hi".into()), ..Default::default() },
    )
    .unwrap();
    assert_eq!(fallback_res.total, 1, "2-char trigram query must fall back to linear scan (matches Chinese)");
    assert_eq!(fallback_res.items[0].id, 3);

    // Single-pass dashboard init matches get_overview + default list_memories + ops.
    let (init_ov, init_list, init_ops) = get_dashboard_init(&ctx).unwrap();
    assert_eq!(init_ov.active_memories, ov.active_memories);
    assert_eq!(init_ov.total_exact_recalls, ov.total_exact_recalls);
    assert_eq!(init_ops.backlog_global, init_ov.backlog_sessions);
    assert_eq!(init_list.total, 3);
    assert_eq!(init_list.limit, DEFAULT_DASHBOARD_INIT_LIMIT);
    assert_eq!(init_list.items[0].id, 2);
    assert_eq!(init_list.items[0].usage_count, 2);
    assert!(init_list.items[0].preview.contains("stream hol blocking"));

    // Pin id=1 WITHOUT modifying `updated_at`.
    let before_pin = get_memory_detail(&ctx, 1).unwrap().updated_at;
    let r_pin = mutate_memory(
        &ctx,
        &MutateMemoryParams { action: "pin".into(), ids: vec![1], ..Default::default() },
    )
    .unwrap();
    assert!(r_pin.ok);
    assert_eq!(r_pin.affected, 1);
    let after_pin = get_memory_detail(&ctx, 1).unwrap();
    assert!(after_pin.pinned);
    assert_eq!(after_pin.updated_at, before_pin, "pin must not modify updated_at");

    // Unforced soft_delete blocked by pinned guard!
    let r_blocked = mutate_memory(
        &ctx,
        &MutateMemoryParams { action: "soft_delete".into(), ids: vec![1, 2], ..Default::default() },
    )
    .unwrap();
    assert!(!r_blocked.ok);
    assert_eq!(r_blocked.affected, 0);
    assert_eq!(r_blocked.pinned_blocked_ids, Some(vec![1]));

    // Verify id=2 was NOT mutated either (atomic refusal).
    let active_after_block = list_memories(&ctx, &ListMemoriesParams::default()).unwrap();
    assert_eq!(active_after_block.total, 3);

    // Force soft_delete id=1 via engram CLI -> disappears from active & FTS5, appears in recycle bin.
    let r_force = mutate_memory(
        &ctx,
        &MutateMemoryParams { action: "soft_delete".into(), ids: vec![1], force_pinned: true },
    )
    .unwrap();
    assert!(r_force.ok);
    assert_eq!(r_force.affected, 1);

    let fts_hits: i64 = Connection::open(ctx.engram_db_path())
        .unwrap()
        .query_row("SELECT COUNT(*) FROM observations_fts WHERE observations_fts MATCH '\"RingBuffer\"'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(fts_hits, 0, "soft-deleted observation must be removed from FTS5");

    let bin = list_memories(
        &ctx,
        &ListMemoriesParams { deleted_only: true, ..Default::default() },
    )
    .unwrap();
    assert_eq!(bin.total, 1);
    assert_eq!(bin.items[0].id, 1);

    // Restore id=1 -> back in active & FTS5.
    let r_restore = mutate_memory(
        &ctx,
        &MutateMemoryParams { action: "restore".into(), ids: vec![1], ..Default::default() },
    )
    .unwrap();
    assert!(r_restore.ok);
    assert_eq!(r_restore.affected, 1);

    let fts_hits_after_restore: i64 = Connection::open(ctx.engram_db_path())
        .unwrap()
        .query_row("SELECT COUNT(*) FROM observations_fts WHERE observations_fts MATCH '\"RingBuffer\"'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(fts_hits_after_restore, 1, "restored observation must reappear in FTS5");

    // Removed manual edit actions remain rejected even when engram binary is wired.
    for removed_action in ["create", "update"] {
        let err = mutate_memory(
            &ctx,
            &MutateMemoryParams { action: removed_action.into(), ids: vec![1], ..Default::default() },
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("unsupported ui_mutate_memory action"), "{err}");
    }

    // Hard delete id=1 (force_pinned since still pinned) + check FTS5 integrity.
    let r_hard = mutate_memory(
        &ctx,
        &MutateMemoryParams { action: "hard_delete".into(), ids: vec![1], force_pinned: true },
    )
    .unwrap();
    assert!(r_hard.ok);
    assert_eq!(r_hard.affected, 1);

    // Forget id=2 cross-store.
    let r_forget = mutate_memory(
        &ctx,
        &MutateMemoryParams { action: "forget".into(), ids: vec![2], ..Default::default() },
    )
    .unwrap();
    assert!(r_forget.ok);
    assert!(get_memory_detail(&ctx, 2).is_err());

    let check_conn = Connection::open(ctx.engram_db_path()).unwrap();
    check_conn
        .execute("INSERT INTO observations_fts(observations_fts) VALUES('integrity-check')", [])
        .unwrap();
    let fts_after_hard: i64 = check_conn
        .query_row("SELECT COUNT(*) FROM observations_fts WHERE observations_fts MATCH '\"RingBuffer\"'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(fts_after_hard, 0);
}

#[test]
fn usage_index_merges_topic_rows_and_paired_rollout_matches_case_insensitively() {
    let tmp = TempDir::new().unwrap();
    let ctx = Ctx::for_home(tmp.path());
    ctx.memory_paths().ensure_root_layout().unwrap();

    let stem = "2026-12-23_Demo__Rollout-Ab3Z";
    let rel = format!("global/rollout_summaries/{stem}.md");
    fs::write(ctx.memory_root.join(&rel), "thread_id: t1\nupdated_at: 2026-12-23T08:00:00Z\n\nBody\n").unwrap();
    let tk = topic_key("global", stem);
    assert!(tk.ends_with("-ab3z"), "canonical topic_key must match engram v3 lowercasing: tk={tk}");
    assert_eq!(find_paired_rollout(&ctx.memory_root, Some(&tk)).as_deref(), Some(rel.as_str()));
    // Legacy mixed-case hash4 in engram.db MUST ALSO pair cleanly with the on-disk rollout.
    let legacy_mixed = tk.replace("-ab3z", "-Ab3Z");
    assert_eq!(find_paired_rollout(&ctx.memory_root, Some(&legacy_mixed)).as_deref(), Some(rel.as_str()));
    // Non-ASCII topic keys crossing byte index 13 must return None without panicking.
    assert_eq!(find_paired_rollout(&ctx.memory_root, Some("中文记忆主题测试/abc")), None);
    assert_eq!(find_paired_rollout(&ctx.memory_root, Some("中文记忆主题测试")), None);

    // Merge file:* + canonical lowercase topic:* + legacy mixed-case topic:* usage
    // without double-counting total_exact_recalls.
    let sdb = StateDb::open(&ctx.state_db_path()).unwrap();
    sdb.record_usage(&format!("file:{rel}"), "file", Some("global"), ctx.now).unwrap();
    sdb.record_usage(&format!("topic:{tk}"), "topic", Some("global"), ctx.now).unwrap();
    let ts = now_rfc3339(ctx.now);
    sdb.conn()
        .execute(
            "INSERT INTO memory_usage (item_key, kind, repo_id, usage_count, last_usage, created_at)
             VALUES (?1, 'topic', 'global', 1, ?2, ?2)",
            params![format!("topic:{legacy_mixed}"), &ts],
        )
        .unwrap();
    sdb.record_usage("engram:42", "engram", Some("global"), ctx.now).unwrap();
    drop(sdb);

    let hb = get_handbooks(&ctx, Some("global")).unwrap();
    assert_eq!(hb.rollouts.len(), 1);
    assert_eq!(hb.rollouts[0].usage_count, 3);
    let det = get_rollout_detail(&ctx, &rel).unwrap();
    assert_eq!(det.usage_count, 3);
    let ov = get_overview(&ctx).unwrap();
    assert_eq!(ov.total_exact_recalls, 2, "must count file:+engram: without double-counting topic:");
}

#[test]
fn read_only_handbook_notes_ops_lease_and_v2_config_roundtrip() {
    use crate::config::{
        ENV_MAX_FAIL_COUNT, ENV_MIN_IDLE_MINUTES, ENV_PHASE2_GATEWAY_PROTOCOL,
        load_config_state_with_env,
    };
    use codex_memory_core::workspace::{commit_baseline, ensure_git_repo};
    let tmp = TempDir::new().unwrap();
    let ctx = Ctx::for_home(tmp.path());
    ctx.memory_paths().ensure_root_layout().unwrap();
    ensure_git_repo(&ctx.memory_root).unwrap();

    let valid_summary = "v1\n\n## User Profile\nDev\n\n## User preferences\n- Chinese\n\n## General Tips\n- Use rg\n\n## What's in Memory\n- None\n";
    fs::write(ctx.global_dir().join("memory_summary.md"), valid_summary).unwrap();
    let rollout_rel = "global/rollout_summaries/2026-12-23_busy-test-Ab12.md";
    fs::write(
        ctx.memory_root.join(rollout_rel),
        "thread_id: t-busy\nupdated_at: 2026-12-23T08:00:00Z\n\nBody\n",
    )
    .unwrap();
    commit_baseline(&ctx.memory_root, "seed").unwrap();

    // Manual save_handbook is permanently removed (Q13).
    let save_err = mutate_handbook(
        &ctx,
        &MutateHandbookParams {
            action: "save_handbook".into(),
            scope: Some("global".into()),
            content: Some(valid_summary.into()),
            ..Default::default()
        },
    )
    .unwrap_err()
    .to_string();
    assert!(save_err.contains("unsupported ui_mutate_handbook action"), "{save_err}");

    // Ad-hoc notes add / list / delete.
    let added = mutate_handbook(
        &ctx,
        &MutateHandbookParams {
            action: "add_note".into(),
            slug: Some("pref-lang".into()),
            content: Some("Always respond concisely in Chinese.".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(added.ok);
    let hb_notes = get_handbooks(&ctx, Some("global")).unwrap();
    assert_eq!(hb_notes.ad_hoc_notes.len(), 1);
    assert_eq!(hb_notes.ops.ad_hoc_notes_count, 1);
    let note_file = hb_notes.ad_hoc_notes[0].filename.clone();

    // Active lease blocks delete_rollout, add_note, delete_note, and reset_scope with WorkspaceBusy (Q11).
    let sdb = StateDb::open(&ctx.state_db_path()).unwrap();
    sdb.start_run("run-ui-lease", "global", &ctx.staging_root().join("run-ui-lease"), ctx.now).unwrap();
    sdb.mark_session_failed("conv-fail-1", "/tmp/s", Some("demo"), "run-prev", "timeout", 3600, None, ctx.now).unwrap();
    drop(sdb);

    let err_del_rollout = mutate_handbook(
        &ctx,
        &MutateHandbookParams {
            action: "delete_rollout".into(),
            rel_path: Some(rollout_rel.into()),
            ..Default::default()
        },
    )
    .unwrap_err()
    .to_string();
    assert!(err_del_rollout.contains("WorkspaceBusy"), "{err_del_rollout}");
    assert!(ctx.memory_root.join(rollout_rel).is_file(), "rollout must survive WorkspaceBusy refusal");

    let err_add_note = mutate_handbook(
        &ctx,
        &MutateHandbookParams {
            action: "add_note".into(),
            slug: Some("blocked".into()),
            content: Some("should fail".into()),
            ..Default::default()
        },
    )
    .unwrap_err()
    .to_string();
    assert!(err_add_note.contains("WorkspaceBusy"), "{err_add_note}");

    let err_del_note = mutate_handbook(
        &ctx,
        &MutateHandbookParams {
            action: "delete_note".into(),
            filename: Some(note_file.clone()),
            ..Default::default()
        },
    )
    .unwrap_err()
    .to_string();
    assert!(err_del_note.contains("WorkspaceBusy"), "{err_del_note}");

    let err_reset = mutate_handbook(
        &ctx,
        &MutateHandbookParams {
            action: "reset_scope".into(),
            scope: Some("global".into()),
            ..Default::default()
        },
    )
    .unwrap_err()
    .to_string();
    assert!(err_reset.contains("WorkspaceBusy"), "{err_reset}");

    let ops = get_ops_status(&ctx).unwrap();
    assert_eq!(ops.active_lease.as_ref().map(|l| l.run_id.as_str()), Some("run-ui-lease"));
    assert_eq!(ops.failed_sessions.len(), 1);
    assert_eq!(ops.failed_sessions[0].conversation_id, "conv-fail-1");

    // Releasing lease restores workspace mutations.
    release_lease(&ctx, "run-ui-lease").unwrap();
    let ops_after = get_ops_status(&ctx).unwrap();
    assert!(ops_after.active_lease.is_none());
    let last_run = ops_after.last_run.expect("last_run populated after release");
    assert_eq!(last_run.run_id, "run-ui-lease");
    assert_eq!(last_run.status, "failed");
    assert_eq!(last_run.error_message.as_deref(), Some("released via UI"));

    // reset_scope rejects wildcard "all", while scoped reset with keep_extensions=true preserves ad_hoc notes.
    assert!(
        mutate_handbook(
            &ctx,
            &MutateHandbookParams {
                action: "reset_scope".into(),
                scope: Some("all".into()),
                keep_extensions: Some(true),
                ..Default::default()
            },
        )
        .is_err()
    );
    let rst_keep = mutate_handbook(
        &ctx,
        &MutateHandbookParams {
            action: "reset_scope".into(),
            scope: Some("global".into()),
            keep_extensions: Some(true),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(rst_keep.ok);
    assert_eq!(get_handbooks(&ctx, Some("global")).unwrap().ad_hoc_notes.len(), 1);

    let removed = mutate_handbook(
        &ctx,
        &MutateHandbookParams {
            action: "delete_note".into(),
            filename: Some(note_file),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(removed.ok);
    assert!(get_handbooks(&ctx, Some("global")).unwrap().ad_hoc_notes.is_empty());

    // Config round-trip for phase2 + min_idle_minutes + max_fail_count + gateway_protocol + env overrides.
    let mut cfg = ConfigData::default();
    cfg.auto_consolidate.cooldown_minutes = 120;
    cfg.auto_consolidate.min_idle_minutes = 25;
    cfg.auto_consolidate.max_fail_count = 7;
    cfg.phase2.gateway_model = "gpt-5.4-mini".into();
    cfg.phase2.gateway_protocol = "anthropic_messages".into();
    cfg.phase2.disable_thinking = true;
    cfg.phase2.reasoning_effort = "high".into();
    let saved_cfg = save_config(&ctx, &cfg).unwrap();
    assert_eq!(saved_cfg["effective"]["auto_consolidate"]["cooldown_minutes"], 120);
    assert_eq!(saved_cfg["effective"]["auto_consolidate"]["min_idle_minutes"], 25);
    assert_eq!(saved_cfg["effective"]["auto_consolidate"]["max_fail_count"], 7);
    assert_eq!(saved_cfg["effective"]["phase2"]["gateway_model"], "gpt-5.4-mini");
    assert_eq!(saved_cfg["effective"]["phase2"]["gateway_protocol"], "anthropic_messages");
    assert_eq!(saved_cfg["effective"]["phase2"]["disable_thinking"], true);
    assert_eq!(saved_cfg["effective"]["phase2"]["reasoning_effort"], "high");
    let loaded = get_config(&ctx);
    assert_eq!(loaded.config.auto_consolidate.cooldown_minutes, 120);
    assert_eq!(loaded.config.auto_consolidate.min_idle_minutes, 25);
    assert_eq!(loaded.config.auto_consolidate.max_fail_count, 7);
    assert_eq!(loaded.config.phase2, cfg.phase2);

    let env_state = load_config_state_with_env(&ctx.config_path(), |k| match k {
        ENV_MIN_IDLE_MINUTES => Some("45".to_string()),
        ENV_MAX_FAIL_COUNT => Some("9".to_string()),
        ENV_PHASE2_GATEWAY_PROTOCOL => Some("openai_chat".to_string()),
        _ => None,
    });
    assert_eq!(env_state.effective.auto_consolidate.min_idle_minutes, 45);
    assert_eq!(env_state.effective.auto_consolidate.max_fail_count, 9);
    assert_eq!(env_state.effective.phase2.gateway_protocol, "openai_chat");
    assert_eq!(
        env_state.env_overrides["auto_consolidate.min_idle_minutes"].env_var,
        ENV_MIN_IDLE_MINUTES
    );
    assert_eq!(
        env_state.env_overrides["auto_consolidate.max_fail_count"].env_var,
        ENV_MAX_FAIL_COUNT
    );
    assert_eq!(
        env_state.env_overrides["phase2.gateway_protocol"].env_var,
        ENV_PHASE2_GATEWAY_PROTOCOL
    );
}

#[test]
fn overview_project_scopes_v2_summary_health_and_recall_heat_tracking() {
    let tmp = TempDir::new().unwrap();
    let ctx = Ctx::for_home(tmp.path());
    ctx.memory_paths().ensure_root_layout().unwrap();

    // 1. Seed a real workspace with underscore in directory name so resolve_repo preserves `my_app`.
    let ws_dir = tmp.path().join("work/My_App");
    fs::create_dir_all(&ws_dir).unwrap();
    let ws_info = resolve_repo(&ws_dir);
    assert_eq!(ws_info.engram_project, "my_app");
    assert!(ws_info.repo_id.starts_with("my-app__"));

    // Seed disk scope + state.db known repo_id (including a DB-only scope without disk dir).
    fs::create_dir_all(ctx.project_dir(&ws_info.repo_id).join("rollout_summaries")).unwrap();
    let db_only_repo = "Legacy-Svc__deadbeef";
    let sdb = StateDb::open(&ctx.state_db_path()).unwrap();
    sdb.upsert_session(
        &SessionRow {
            conversation_id: "conv-ws".into(),
            source_path: Some("/t.jsonl".into()),
            repo_id: Some(ws_info.repo_id.clone()),
            last_mtime: Some(500.0),
            last_line_count: Some(10),
            consolidated_at: None,
            status: Some("consolidated".into()),
            run_id: None,
            fail_count: 0,
            retry_after: None,
            last_error: None,
        },
        ctx.now,
    )
    .unwrap();
    sdb.upsert_session(
        &SessionRow {
            conversation_id: "conv-db-only".into(),
            source_path: Some("/t2.jsonl".into()),
            repo_id: Some(db_only_repo.into()),
            last_mtime: Some(100.0),
            last_line_count: Some(5),
            consolidated_at: None,
            status: Some("consolidated".into()),
            run_id: None,
            fail_count: 0,
            retry_after: None,
            last_error: None,
        },
        ctx.now,
    )
    .unwrap();
    drop(sdb);

    // Index conv-ws -> ws_dir in Antigravity conversation_summaries.db.
    let app_dir = ctx.brain_dirs[0].parent().unwrap();
    fs::create_dir_all(app_dir).unwrap();
    let idx_conn = Connection::open(app_dir.join("conversation_summaries.db")).unwrap();
    let ws_uri = serde_json::json!([format!("file://{}", ws_dir.display())]).to_string();
    idx_conn
        .execute_batch(
            "CREATE TABLE conversation_summaries (conversation_id text PRIMARY KEY, title text, workspace_uris text NOT NULL, parent_conversation_id text NOT NULL DEFAULT '');",
        )
        .unwrap();
    idx_conn
        .execute(
            "INSERT INTO conversation_summaries VALUES ('conv-ws', 'My App', ?1, '')",
            [&ws_uri],
        )
        .unwrap();
    drop(idx_conn);

    // 2. Seed V2 summary health test fixtures:
    //    - global: valid v1 + 4 headings, <= 3500 chars, BUT >= 10_000 UTF-8 bytes (CJK)!
    //    - project: starts with `v1` but missing required 4 headings -> valid_v1 == false!
    let big_cjk = "中".repeat(3_350); // 3350 chars <= 3500, but 10050 bytes >= 10000
    let big_global = format!(
        "v1\n\n## User Profile\nDev\n\n## User preferences\n- {big_cjk}\n\n## General Tips\n- t\n\n## What's in Memory\n- m\n"
    );
    assert!(big_global.chars().count() <= DEFAULT_GLOBAL_MAX_CHARS);
    assert!(big_global.len() >= CODEX_V2_SUMMARY_MAX_BYTES);
    fs::write(ctx.global_dir().join("memory_summary.md"), &big_global).unwrap();
    let invalid_proj = "v1\n- Missing required headings\n";
    fs::write(ctx.project_dir(&ws_info.repo_id).join("memory_summary.md"), invalid_proj).unwrap();

    let ov = get_overview(&ctx).unwrap();
    // Verify project_scopes mappings.
    let ws_map = ov
        .project_scopes
        .iter()
        .find(|m| m.repo_id == ws_info.repo_id)
        .expect("ws_info repo_id in project_scopes");
    assert_eq!(ws_map.engram_project, "my_app");
    assert_eq!(ws_map.label, "my_app");

    let db_map = ov
        .project_scopes
        .iter()
        .find(|m| m.repo_id == db_only_repo)
        .expect("state.db-only repo_id in project_scopes");
    assert_eq!(db_map.engram_project, "legacy-svc");
    assert_eq!(db_map.label, "legacy-svc");

    // Verify V2 summary health parity on Overview and Handbooks.
    let g_sum = ov.summaries.iter().find(|s| s.scope == "global").unwrap();
    assert_eq!(g_sum.bytes, big_global.len());
    assert!(g_sum.valid_v1);
    assert!(g_sum.over_budget, "bytes >= 10000 must trigger over_budget");

    let p_sum = ov.summaries.iter().find(|s| s.scope == ws_info.repo_id).unwrap();
    assert_eq!(p_sum.bytes, invalid_proj.len());
    assert!(!p_sum.valid_v1, "missing 4 headings must fail valid_v1");
    assert!(!p_sum.over_budget);

    let hb_g = get_handbooks(&ctx, Some("global")).unwrap();
    assert_eq!(hb_g.memory_summary.bytes, big_global.len());
    assert!(hb_g.memory_summary.valid_v1);
    assert!(hb_g.memory_summary.over_budget);

    let hb_p = get_handbooks(&ctx, Some(&ws_info.repo_id)).unwrap();
    assert_eq!(hb_p.memory_summary.bytes, invalid_proj.len());
    assert!(!hb_p.memory_summary.valid_v1);

    // 3. Direct recall heat tracking normalizes, deduplicates, infers scope, and skips non-memory paths.
    record_memory_tool_usage(
        &ctx,
        &[
            "./global/memory_summary.md".into(),
            "global\\memory_summary.md".into(),
            format!("projects\\{}\\rollout_summaries\\2026-12-25_demo-Ab12.md", ws_info.repo_id),
            format!("projects/{}/rollout_summaries/2026-12-25_demo-Ab12.md", ws_info.repo_id),
            "extensions/ad_hoc/notes/2026-12-25T00-00-00-pref.md".into(),
            "phase2_workspace_diff.md".into(),
            "state.db".into(),
            "../escape/memory_summary.md".into(),
        ],
    );
    let db = StateDb::open_readonly(&ctx.state_db_path()).unwrap().unwrap();
    let all_u = db.all_usage().unwrap();
    assert_eq!(all_u.len(), 2, "only global summary + project rollout should be recorded: {all_u:?}");
    let g_u = all_u.get("file:global/memory_summary.md").unwrap();
    assert_eq!(g_u.usage_count, 1, "duplicates in one call must be deduplicated");
    assert_eq!(g_u.repo_id.as_deref(), Some("global"));
    let p_key = format!("file:projects/{}/rollout_summaries/2026-12-25_demo-Ab12.md", ws_info.repo_id);
    let p_u = all_u.get(&p_key).unwrap();
    assert_eq!(p_u.usage_count, 1);
    assert_eq!(p_u.repo_id.as_deref(), Some(ws_info.repo_id.as_str()));

    // 4. resolve_trigger_cwd prefers explicit valid directory.
    assert_eq!(resolve_trigger_cwd(&ctx, Some(&ws_dir)), ws_dir);
}

#[cfg(unix)]
#[test]
fn handbook_path_traversal_rollout_delete_leaves_dirty_diff_and_returns_audit_runs() {
    use codex_memory_core::workspace::{commit_baseline, ensure_git_repo};
    let tmp = TempDir::new().unwrap();
    let mut ctx = Ctx::for_home(tmp.path());
    ctx.engram_bin_override = Some(write_mock_engram_bin(tmp.path()));
    ctx.memory_paths().ensure_root_layout().unwrap();
    ensure_git_repo(&ctx.memory_root).unwrap();

    // Seed global summary + one rollout with mixed-case Base62 `-wmdC` + paired lowercased Engram observation.
    fs::write(ctx.global_dir().join("memory_summary.md"), "v1\n- Rule 1\n").unwrap();
    let rollout_name = "2026-12-25_demo_rollout-wmdC.md";
    let rollout_rel = format!("global/rollout_summaries/{rollout_name}");
    fs::write(
        ctx.global_dir().join("rollout_summaries").join(rollout_name),
        "thread_id: t1\nupdated_at: 2026-12-25T08:00:00Z\n\nSummary body\n",
    )
    .unwrap();
    let _c1 = commit_baseline(&ctx.memory_root, "seed handbooks").unwrap().unwrap();

    // Store lowercased `-wmdc` in engram.db (matching real engram 3.9.0!).
    let tk = "consolidated/global/2026-12-25_demo_rollout-wmdc".to_string();
    assert_eq!(tk, topic_key("global", "2026-12-25_demo_rollout-wmdC"));
    let conn = create_engram_with_fts(&ctx.engram_db_path());
    conn.execute(
        "INSERT INTO observations (session_id, type, title, content, project, scope, topic_key) VALUES ('s1', 'summary', 'Demo', 'Body', 'global', 'personal', ?1)",
        [&tk],
    )
    .unwrap();
    drop(conn);

    // Verify memory detail pairs lowercased Engram observation back to mixed-case rollout on disk.
    let mem_det = get_memory_detail(&ctx, 1).unwrap();
    assert_eq!(mem_det.paired_rollout_rel_path.as_deref(), Some(rollout_rel.as_str()));

    // Seed a consolidation run audit row.
    let sdb = StateDb::open(&ctx.state_db_path()).unwrap();
    sdb.start_run("run-audit-1", "demo__12345678", Path::new("/tmp/s"), ctx.now).unwrap();
    sdb.fail_run("run-audit-1", "budget exceeded", Some(2500), ctx.now).unwrap();
    drop(sdb);

    // Path traversal & non-rollout protections.
    for bad in [
        "../etc/passwd",
        "/etc/passwd",
        "global/../../secret.md",
        "global/rollout_summaries/../../MEMORY.md",
        "state.db",
        "global/not-md.txt",
    ] {
        assert!(get_rollout_detail(&ctx, bad).is_err(), "should reject {bad}");
    }
    for protected in ["global/memory_summary.md", "global/MEMORY.md"] {
        let res = mutate_handbook(
            &ctx,
            &MutateHandbookParams {
                action: "delete_rollout".into(),
                rel_path: Some(protected.into()),
                also_soft_delete_engram: false,
                ..Default::default()
            },
        );
        assert!(res.is_err(), "must forbid deleting {protected}");
    }

    // Valid detail lookup + paired topic detection + audit run visibility.
    let hb = get_handbooks(&ctx, Some("global")).unwrap();
    assert_eq!(hb.rollouts.len(), 1);
    assert_eq!(hb.rollouts[0].paired_engram_topic.as_deref(), Some(tk.as_str()));
    assert_eq!(hb.runs.len(), 1);
    assert_eq!(hb.runs[0].status, "failed");
    assert_eq!(hb.runs[0].error_message.as_deref(), Some("budget exceeded"));
    assert!(hb.baseline.is_some());

    // Delete rollout + paired Engram soft-delete WITHOUT committing git baseline.
    let del = mutate_handbook(
        &ctx,
        &MutateHandbookParams {
            action: "delete_rollout".into(),
            rel_path: Some(rollout_rel.clone()),
            also_soft_delete_engram: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(del.ok);
    assert!(del.commit_sha.is_none());
    assert_eq!(del.engram_soft_deleted, 1);
    assert!(!ctx.memory_root.join(&rollout_rel).exists());

    // Baseline must show 1 pending dirty file for next Phase 2 diff cleanup.
    let hb_after = get_handbooks(&ctx, Some("global")).unwrap();
    assert_eq!(hb_after.baseline.unwrap().dirty_files_count, 1);

    // Verify paired Engram observation was soft-deleted.
    let active_engram: i64 = Connection::open(ctx.engram_db_path())
        .unwrap()
        .query_row("SELECT COUNT(*) FROM observations WHERE deleted_at IS NULL", [], |r| r.get(0))
        .unwrap();
    assert_eq!(active_engram, 0);

    // Unsupported revert_to_commit action is rejected.
    assert!(
        mutate_handbook(
            &ctx,
            &MutateHandbookParams {
                action: "revert_to_commit".into(),
                rel_path: None,
                also_soft_delete_engram: false,
                ..Default::default()
            },
        )
        .is_err()
    );
}

#[test]
fn reset_scope_rejects_all_wildcard_and_defaults_keep_extensions_true() {
    let tmp = TempDir::new().unwrap();
    let ctx = Ctx::for_home(tmp.path());
    ctx.memory_paths().ensure_root_layout().unwrap();
    let ext_note = ctx.memory_root.join("extensions/ad_hoc/notes/2026-12-25T00-00-00-keep.md");
    fs::create_dir_all(ext_note.parent().unwrap()).unwrap();
    fs::write(&ext_note, "keep me").unwrap();

    // D3: wildcard "all" must be rejected via UI reset_scope.
    for bad in ["all", "ALL", " All "] {
        let err = mutate_handbook(
            &ctx,
            &MutateHandbookParams {
                action: "reset_scope".into(),
                scope: Some(bad.into()),
                keep_extensions: None,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(
            err.to_string().to_ascii_lowercase().contains("all"),
            "unexpected error for {bad}: {err:#}"
        );
    }

    // Default keep_extensions must be true (preserves extensions/ad_hoc/notes/).
    let res = mutate_handbook(
        &ctx,
        &MutateHandbookParams {
            action: "reset_scope".into(),
            scope: Some("global".into()),
            keep_extensions: None,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(res.ok, "{res:?}");
    assert!(
        ext_note.is_file(),
        "reset_scope with keep_extensions=None must default to true and preserve extensions/"
    );
}

#[test]
fn list_memories_fts_and_short_cjk_query_respect_sort_by() {
    let tmp = TempDir::new().unwrap();
    let ctx = Ctx::for_home(tmp.path());
    let conn = create_engram_with_fts(&ctx.engram_db_path());
    conn.execute_batch(
        "INSERT INTO observations (id, session_id, type, title, content, project, scope, created_at, updated_at) VALUES
         (1, 's1', 'decision', '内存缓存 architecture A', '内存 architecture alpha', 'demo-repo', 'project', '2026-12-01 00:00:00', '2026-12-10 00:00:00'),
         (2, 's1', 'decision', '内存隔离 architecture B', '内存 architecture beta',  'demo-repo', 'project', '2026-12-03 00:00:00', '2026-12-05 00:00:00'),
         (3, 's1', 'decision', '内存优化 architecture C', '内存 architecture gamma', 'demo-repo', 'project', '2026-12-02 00:00:00', '2026-12-20 00:00:00');",
    )
    .unwrap();
    drop(conn);

    let sdb = StateDb::open(&ctx.state_db_path()).unwrap();
    // Give id=3 highest usage (3), id=1 medium usage (1), id=2 zero usage (0).
    sdb.record_usage("engram:3", "engram", Some("demo-repo"), ctx.now).unwrap();
    sdb.record_usage("engram:3", "engram", Some("demo-repo"), ctx.now).unwrap();
    sdb.record_usage("engram:3", "engram", Some("demo-repo"), ctx.now).unwrap();
    sdb.record_usage("engram:1", "engram", Some("demo-repo"), ctx.now).unwrap();
    drop(sdb);

    // 1) FTS5 path (query >= 3 chars) must honor sort_by="usage", "created", "updated".
    let by_usage = list_memories(
        &ctx,
        &ListMemoriesParams {
            query: Some("architecture".into()),
            sort_by: Some("usage".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(by_usage.total, 3);
    let usage_ids: Vec<i64> = by_usage.items.iter().map(|i| i.id).collect();
    assert_eq!(usage_ids, vec![3, 1, 2], "FTS5 must sort by usage: {usage_ids:?}");

    let by_created = list_memories(
        &ctx,
        &ListMemoriesParams {
            query: Some("architecture".into()),
            sort_by: Some("created".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let created_ids: Vec<i64> = by_created.items.iter().map(|i| i.id).collect();
    assert_eq!(created_ids, vec![2, 3, 1], "FTS5 must sort by created: {created_ids:?}");

    let by_updated = list_memories(
        &ctx,
        &ListMemoriesParams {
            query: Some("architecture".into()),
            sort_by: Some("updated".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let updated_ids: Vec<i64> = by_updated.items.iter().map(|i| i.id).collect();
    assert_eq!(updated_ids, vec![3, 1, 2], "FTS5 must sort by updated: {updated_ids:?}");

    // 2) Short 2-char CJK query ("内存") bypasses trigram FTS5 -> SQL LIKE path must also sort & paginate.
    let cjk_usage = list_memories(
        &ctx,
        &ListMemoriesParams {
            query: Some("内存".into()),
            sort_by: Some("usage".into()),
            limit: Some(2),
            offset: Some(0),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(cjk_usage.total, 3);
    let cjk_ids: Vec<i64> = cjk_usage.items.iter().map(|i| i.id).collect();
    assert_eq!(cjk_ids, vec![3, 1], "Short CJK SQL LIKE must sort by usage & paginate");
}

#[test]
fn fetch_gateway_models_uses_authorized_probe() {
    let tmp = TempDir::new().unwrap();
    let ctx = Ctx::for_home(tmp.path());
    let mut cfg = ConfigData::default();
    cfg.phase1.gateway_url = "http://127.0.0.1:8241".into();
    cfg.phase1.gateway_api_key_env = "SAVED_GW_KEY".into();
    save_config_data(&ctx.memory_root, &cfg).unwrap();

    let exfil = fetch_gateway_models(
        &ctx,
        Some("https://evil.example/v1"),
        Some("AWS_SECRET_ACCESS_KEY"),
    );
    assert!(!exfil.ok);
    assert!(
        exfil.error.as_deref().unwrap_or("").contains("save gateway_url"),
        "unsaved remote + env must be blocked: {exfil:?}"
    );

    let meta = fetch_gateway_models(&ctx, Some("http://169.254.169.254/latest"), None);
    assert!(!meta.ok);
    assert!(
        meta.error.as_deref().unwrap_or("").contains("blocked"),
        "metadata IP must be blocked: {meta:?}"
    );
}

#[test]
fn get_handbooks_preserves_active_phase2_workspace_diff() {
    let tmp = TempDir::new().unwrap();
    let ctx = Ctx::for_home(tmp.path());
    let paths = ctx.memory_paths();
    paths.ensure_root_layout().unwrap();
    codex_memory_core::workspace::reset_git_repository(paths.root(), "seed").unwrap();
    fs::write(
        paths.global_dir().join("rollout_summaries/2026-12-25_demo-ab12c.md"),
        "thread_id: conv-1\nupdated_at: 2026-12-25T00:00:00Z\n\nBody\n",
    )
    .unwrap();
    let diff_path = paths.root().join(codex_memory_core::workspace::WORKSPACE_DIFF_FILENAME);
    fs::write(&diff_path, "# active phase2 diff\n").unwrap();

    let resp = get_handbooks(&ctx, Some("global")).unwrap();
    assert!(
        diff_path.is_file(),
        "opening Handbooks tab (read_baseline_info) must not delete active phase2_workspace_diff.md"
    );
    assert_eq!(
        resp.baseline.as_ref().map(|b| b.dirty_files_count),
        Some(1)
    );
}

#[test]
fn list_memories_excludes_superseded_and_expired_across_all_paths() {
    let tmp = TempDir::new().unwrap();
    let ctx = Ctx::for_home(tmp.path());
    fs::create_dir_all(&ctx.engram_data_dir).unwrap();
    let conn = Connection::open(ctx.engram_db_path()).unwrap();
    conn.execute_batch(
        "CREATE TABLE observations (id INTEGER PRIMARY KEY AUTOINCREMENT, type TEXT, title TEXT, content TEXT,
            tool_name TEXT, project TEXT, scope TEXT, topic_key TEXT, pinned INTEGER DEFAULT 0,
            revision_count INTEGER DEFAULT 1, duplicate_count INTEGER DEFAULT 1,
            created_at TEXT DEFAULT '2026-12-25 00:00:00', updated_at TEXT DEFAULT '2026-12-25 00:00:00',
            deleted_at TEXT, superseded_by_sync_id TEXT, expires_at TEXT);
         CREATE VIRTUAL TABLE observations_fts USING fts5(
            title, content, tool_name, type, project, topic_key,
            tokenize='trigram remove_diacritics 1',
            content='observations',
            content_rowid='id'
         );
         CREATE TRIGGER obs_fts_insert AFTER INSERT ON observations WHEN new.deleted_at IS NULL BEGIN
            INSERT INTO observations_fts(rowid, title, content, tool_name, type, project, topic_key)
            VALUES (new.id, new.title, new.content, new.tool_name, new.type, new.project, new.topic_key);
         END;
         INSERT INTO observations (type, title, content, project, scope, deleted_at, superseded_by_sync_id, expires_at) VALUES
          ('decision', '量子缓存 live', 'QuantumCache 量子 live', 'demo', 'project', NULL, NULL, NULL),
          ('decision', '量子缓存 future', 'QuantumCache 量子 future', 'demo', 'project', NULL, '', '2999-01-01 00:00:00'),
          ('decision', '量子缓存 superseded', 'QuantumCache 量子 superseded', 'demo', 'project', NULL, 'sync-42', NULL),
          ('decision', '量子缓存 expired', 'QuantumCache 量子 expired', 'demo', 'project', NULL, NULL, '2000-01-01 00:00:00'),
          ('decision', '量子缓存 deleted', 'QuantumCache 量子 deleted', 'demo', 'project', '2026-12-24 00:00:00', NULL, NULL);",
    )
    .unwrap();
    drop(conn);

    // 1. No-query fast path
    let all = list_memories(&ctx, &ListMemoriesParams::default()).unwrap();
    let mut all_ids: Vec<i64> = all.items.iter().map(|i| i.id).collect();
    all_ids.sort_unstable();
    assert_eq!(all.total, 2, "no-query list must hide superseded/expired");
    assert_eq!(all_ids, vec![1, 2]);

    // 2. FTS5 search path (>= 3 chars)
    let fts = list_memories(
        &ctx,
        &ListMemoriesParams {
            query: Some("QuantumCache".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let mut fts_ids: Vec<i64> = fts.items.iter().map(|i| i.id).collect();
    fts_ids.sort_unstable();
    assert_eq!(fts.total, 2, "FTS5 search must hide superseded/expired");
    assert_eq!(fts_ids, vec![1, 2]);

    // 3. SQL LIKE fallback path (2-char CJK bypasses trigram FTS5)
    let like = list_memories(
        &ctx,
        &ListMemoriesParams {
            query: Some("量子".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let mut like_ids: Vec<i64> = like.items.iter().map(|i| i.id).collect();
    like_ids.sort_unstable();
    assert_eq!(like.total, 2, "LIKE fallback search must hide superseded/expired");
    assert_eq!(like_ids, vec![1, 2]);

    // 4. Recycle bin (`deleted_only = true`) still returns soft-deleted row #5
    let bin = list_memories(
        &ctx,
        &ListMemoriesParams {
            query: Some("量子".into()),
            deleted_only: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(bin.total, 1);
    assert_eq!(bin.items[0].id, 5);
}

#[test]
fn release_lease_and_fail_recover_active_opaque_token_lease_without_manifest() {
    let tmp = TempDir::new().unwrap();
    let ctx = Ctx::for_home(tmp.path());
    let paths = ctx.memory_paths();
    paths.ensure_root_layout().unwrap();
    let summary_path = paths.global_dir().join("memory_summary.md");
    let sentinel = "v1\n\n## User Profile\nMust stay untouched\n";
    fs::write(&summary_path, sentinel).unwrap();

    let db = StateDb::open(&ctx.state_db_path()).unwrap();
    let now = ctx.current_time();
    let exp = now_rfc3339(now + chrono::Duration::minutes(30));

    // Case 1: Active run with opaque 64-hex owner_token != run_id and NO staging/manifest.json.
    let run1 = "run-stuck-opaque-ui";
    let opaque1 = "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2";
    db.start_run_with_lease(run1, "global", &ctx.staging_root().join(run1), opaque1, &exp, now)
        .unwrap();
    drop(db);

    let res1 = release_lease(&ctx, run1).unwrap();
    assert_eq!(res1["status"], json!("failed"), "{res1}");
    assert_eq!(res1["summaries_restored"], json!(false), "{res1}");
    assert_eq!(fs::read_to_string(&summary_path).unwrap(), sentinel);
    assert!(get_ops_status(&ctx).unwrap().active_lease.is_none());

    // Calling release_lease again on the already-failed run must fail cleanly.
    assert!(release_lease(&ctx, run1).is_err());

    // Case 2: `consolidate::fail` also recovers an active opaque-token lease when manifest.json is missing.
    let db = StateDb::open(&ctx.state_db_path()).unwrap();
    let run2 = "run-stuck-opaque-cli";
    let opaque2 = "f6e5d4c3b2a1f6e5d4c3b2a1f6e5d4c3b2a1f6e5d4c3b2a1f6e5d4c3b2a1f6e5";
    db.start_run_with_lease(run2, "global", &ctx.staging_root().join(run2), opaque2, &exp, now)
        .unwrap();
    drop(db);

    let res2 = crate::consolidate::fail(&ctx, run2, "manual cli abort").unwrap();
    assert_eq!(res2["status"], json!("failed"), "{res2}");
    assert_eq!(res2["summaries_restored"], json!(false), "{res2}");
    assert_eq!(fs::read_to_string(&summary_path).unwrap(), sentinel);
    assert!(get_ops_status(&ctx).unwrap().active_lease.is_none());
}

#[test]
fn list_memories_global_parity_and_huge_offset_clamp() {
    let tmp = TempDir::new().unwrap();
    let ctx = Ctx::for_home(tmp.path());
    let conn = create_engram_with_fts(&ctx.engram_db_path());
    conn.execute_batch(
        "INSERT INTO observations (session_id, type, title, content, project, scope, created_at, updated_at) VALUES
         ('s1', 'note', '幽灵窗 NULL 项目', '幽灵窗细节', NULL, 'project', '2026-12-20 10:00:00', '2026-12-20 10:00:00'),
         ('s1', 'note', '幽灵窗空白项目', '幽灵窗细节', '', 'project', '2026-12-21 10:00:00', '2026-12-21 10:00:00'),
         ('s1', 'note', '幽灵窗全局项目', '幽灵窗细节', 'global', 'personal', '2026-12-22 10:00:00', '2026-12-22 10:00:00'),
         ('s1', 'note', '幽灵窗项目个人', '幽灵窗细节', 'demo-repo', 'personal', '2026-12-23 10:00:00', '2026-12-23 10:00:00');",
    )
    .unwrap();
    drop(conn);

    // Empty query, 2-char LIKE fallback, and 3-char FTS5 fast path must agree on project="global".
    for q in [None, Some("幽灵".to_string()), Some("幽灵窗".to_string())] {
        let res = list_memories(
            &ctx,
            &ListMemoriesParams {
                project: Some("global".into()),
                query: q.clone(),
                ..Default::default()
            },
        )
        .unwrap();
        let mut ids: Vec<i64> = res.items.iter().map(|i| i.id).collect();
        ids.sort_unstable();
        assert_eq!(res.total, 3, "mismatch for query={q:?}");
        assert_eq!(ids, vec![1, 2, 3], "mismatch for query={q:?}");
    }

    // Huge offset in LIKE fallback must clamp to i64::MAX (empty page), never wrap to -1 (page 1).
    let huge = list_memories(
        &ctx,
        &ListMemoriesParams {
            query: Some("幽灵".into()),
            offset: Some(usize::MAX),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(huge.total, 4);
    assert!(huge.items.is_empty(), "huge offset must return empty items, got {:?}", huge.items.len());
}

#[test]
fn delete_rollout_preserves_local_file_and_stage1_when_engram_delete_fails() {
    let tmp = TempDir::new().unwrap();
    let mut ctx = Ctx::for_home(tmp.path());
    let paths = ctx.memory_paths();
    paths.ensure_root_layout().unwrap();

    let stem = "2026-12-25_rollout_engram_fail-abc12";
    let rollout_rel = format!("global/rollout_summaries/{stem}.md");
    let rollout_abs = ctx.memory_root.join(&rollout_rel);
    fs::write(&rollout_abs, "# Rollout\nMust remain intact when engram delete fails.\n").unwrap();

    let tk = crate::engram::topic_key("global", stem);
    let conn = create_engram_with_fts(&ctx.engram_db_path());
    conn.execute(
        "INSERT INTO observations (session_id, type, title, content, project, scope, topic_key)
         VALUES ('s1', 'summary', 'Rollout', 'Body', 'global', 'personal', ?1)",
        [&tk],
    )
    .unwrap();
    drop(conn);

    // Create a failing stub engram executable so `engram_delete` returns Err.
    #[cfg(windows)]
    let fail_bin = {
        let p = tmp.path().join("fail-engram.cmd");
        fs::write(&p, "@echo simulated engram error 1>&2\r\n@exit /b 1\r\n").unwrap();
        p
    };
    #[cfg(unix)]
    let fail_bin = {
        use std::os::unix::fs::PermissionsExt;
        let p = tmp.path().join("fail-engram");
        fs::write(&p, "#!/bin/sh\necho 'simulated engram error' >&2\nexit 1\n").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        p
    };
    ctx.engram_bin_override = Some(fail_bin);

    let err = mutate_handbook(
        &ctx,
        &MutateHandbookParams {
            action: "delete_rollout".into(),
            rel_path: Some(rollout_rel.clone()),
            also_soft_delete_engram: true,
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("engram delete"), "unexpected error: {err}");
    assert!(
        rollout_abs.is_file(),
        "local rollout file must stay intact when engram_delete fails"
    );
}
