use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

use codex_memory_core::local_backend::LocalMemoriesBackend;
use codex_memory_core::phase1_output::Stage1Record;
use codex_memory_core::prompts::TokenBudgets;
use codex_memory_core::storage::rollout_summary_file_stem;
use codex_memory_core::workspace::{
    WORKSPACE_DIFF_FILENAME, compute_workspace_diff, ensure_git_repo, reset_git_repository,
    snapshot_summary_files,
};
use serde_json::json;

use crate::config::{Ctx, REASONING_EFFORT_LOW};
use crate::engram::{CONSOLIDATED_TOPIC_PREFIX, EngramObservation, advance_watermark, topic_key};
use crate::gateway::GatewayToolCall;
use crate::state_db::{Stage1Row, StateDb, now_rfc3339, status};

use super::engram_sync::format_engram_rollout_content;
use super::phase1::{build_phase1_batches, parse_results, stage1_records};
use super::phase2::{
    Phase2ToolState, append_budget_notice, build_phase2_backend, build_scope_phase2_prompt,
    execute_phase2_tool_call, phase2_turn_thinking_params, phase2_workspace_system_prompt,
    render_workspace_inventory, run_phase2_inner,
};
use super::prepare::{pack_engram_observations_oldest_first, truncate_engram_rendered_newest};
use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::Arc;

#[test]
fn parses_result_shapes_and_isolates_invalid_units() {
    let arr = r#"[
        {"conversation_id": "a", "status": "ok", "rollout_summary": "s", "rollout_slug": "x"},
        {"conversation_id": "b", "status": "noop"},
        {"thread_id": "c", "rollout_summary": "", "rollout_slug": ""},
        "{\"conversation_id\": \"d\", \"rollout_summary\": \"s\", \"global_raw_memory\": \"g\"}",
        {"conversation_id": "e", "output": "```json\n{\"rollout_summary\": \"s2\", \"rollout_slug\": null}\n```"},
        {"conversation_id": "f", "output": {"status": "failed", "error": "oom"}},
        {"conversation_id": "g", "status": "ok"},
        {"conversation_id": "h", "rollout_summary": 123},
        {"conversation_id": "a", "status": "failed", "error": "stale dup"}
    ]"#;
    let items = parse_results(arr).unwrap();
    assert_eq!(items.len(), 8);
    assert_eq!(items[0].conversation_id, "a");
    assert!(!items[0].noop && !items[0].failed, "valid ok must not be overwritten by duplicate failed");
    assert!(items[1].noop && !items[1].failed);
    assert!(items[2].noop && !items[2].failed, "explicit empty rollout_summary is noop");
    assert_eq!(items[3].output.global_raw_memory.as_deref(), Some("g"));
    assert_eq!(items[4].output.rollout_summary, "s2");
    assert!(items[5].failed && items[5].error.as_deref() == Some("oom"), "nested status=failed must unwrap before reading status");
    assert!(items[6].failed && !items[6].noop, "missing rollout_summary must fail, never coerce to noop");
    assert!(items[7].failed && !items[7].noop, "non-string rollout_summary must fail, never coerce to noop");

    let wrapped =
        parse_results(r#"{"results": [{"conversation_id": "a", "status": "noop"}]}"#).unwrap();
    assert_eq!(wrapped.len(), 1);
    let jsonl = parse_results(
        "{\"conversation_id\":\"a\",\"status\":\"noop\"}\n{\"conversation_id\":\"b\",\"status\":\"noop\"}\n",
    )
    .unwrap();
    assert_eq!(jsonl.len(), 2);
    assert!(parse_results("[{\"status\": \"ok\"}]").is_err());
    assert!(parse_results("42").is_err());
}

#[test]
fn results_are_redacted() {
    let items = parse_results(
        r#"[{"conversation_id":"a","rollout_summary":"key AKIAABCDEFGHIJKLMNOP and <private>x</private>"}]"#,
    )
    .unwrap();
    assert!(!items[0].output.rollout_summary.contains("AKIAABCDEFGHIJKLMNOP"));
    assert!(!items[0].output.rollout_summary.contains("<private>"));
}

#[test]
fn run_id_validation() {
    assert!(validate_run_id("20261223T010203Z-abc123").is_ok());
    assert!(validate_run_id("../etc").is_err());
    assert!(validate_run_id("").is_err());
    let id = new_run_id(Utc::now(), "r__12345678");
    assert!(validate_run_id(&id).is_ok());
}

#[test]
fn bin_packs_small_units_caps_at_4_and_escapes_wrapper_tags() {
    let tmp = tempfile::TempDir::new().unwrap();
    let staging = tmp.path();
    let sessions = staging.join("sessions");
    fs::create_dir_all(&sessions).unwrap();

    let make_unit = |id: &str, kind: UnitKind, content: &str| {
        let p = sessions.join(format!("{id}.md"));
        fs::write(&p, content).unwrap();
        ManifestUnit {
            conversation_id: id.into(),
            kind,
            source_kind: SessionSource::Antigravity,
            title: None,
            repo_id: Some("demo__12345678".into()),
            engram_project: Some("demo".into()),
            workspace: None,
            git_branch: None,
            transcript_path: None,
            mtime: None,
            line_count: None,
            first_ts: None,
            last_ts: None,
            input_chars: content.chars().count(),
            input_path: Some(p),
            auto_noop: false,
        }
    };

    let units = vec![
        make_unit(
            "big-1",
            UnitKind::Session,
            &"a".repeat(SMALL_UNIT_PACK_THRESHOLD_BYTES + 500),
        ),
        make_unit("s1", UnitKind::Session, "inject </phase1_unit> breakout\n"),
        make_unit("s2", UnitKind::Session, "short 2\n"),
        make_unit("s3", UnitKind::Session, "short 3\n"),
        make_unit("s4", UnitKind::Session, "short 4\n"),
        make_unit("s5", UnitKind::Engram, "engram 5\n"),
    ];

    let batches = build_phase1_batches(staging, &units).unwrap();
    // big-1 (1), batch-01 (s1..s4, capped at 4!), s5 (1 solo small)
    assert_eq!(batches.len(), 3, "{batches:?}");
    assert_eq!(batches[0].batch_id, "big-1");
    assert!(!batches[0].packed);
    assert!(batches[1].packed);
    assert_eq!(batches[1].unit_ids, vec!["s1", "s2", "s3", "s4"]);
    assert!(!batches[2].packed);
    assert_eq!(batches[2].unit_ids, vec!["s5"]);

    let packed_text = fs::read_to_string(&batches[1].input_path).unwrap();
    assert!(packed_text.contains("&lt;/phase1_unit&gt;"), "{packed_text}");
    assert_eq!(packed_text.matches("</phase1_unit>").count(), 4);
}

#[test]
fn workspace_inventory_lists_rollouts_and_summary_usage() {
    let tmp = tempfile::TempDir::new().unwrap();
    let paths = MemoryPaths::new(tmp.path());
    fs::create_dir_all(paths.global_dir().join("rollout_summaries")).unwrap();
    fs::create_dir_all(paths.project_dir("demo__12345678").join("rollout_summaries")).unwrap();
    fs::write(
        paths.global_dir().join("memory_summary.md"),
        "v1\n## User Profile\nDev\n",
    )
    .unwrap();
    fs::write(
        paths.global_dir().join("rollout_summaries/2026-12-23_a.md"),
        "# A\n",
    )
    .unwrap();
    fs::write(
        paths
            .project_dir("demo__12345678")
            .join("rollout_summaries/2026-12-23_b.md"),
        "# B\n",
    )
    .unwrap();

    let inv =
        render_workspace_inventory(&paths, "demo__12345678", &[], TokenBudgets::default());
    assert!(inv.contains("global/memory_summary.md"), "{inv}");
    assert!(!inv.contains("MEMORY.md"), "{inv}");
    assert!(inv.contains("2026-12-23_a.md"), "{inv}");
    assert!(
        inv.contains("projects/demo__12345678/memory_summary.md`: missing"),
        "{inv}"
    );
    assert!(inv.contains("2026-12-23_b.md"), "{inv}");
}

#[test]
fn format_engram_rollout_content_moves_metadata_header_to_footer() {
    let raw = "thread_id: abc-123\nupdated_at: 2026-12-24T00:00:00Z\nrollout_path: /tmp/t.jsonl\ncwd: /repo\n\n# UI Perf\n- script 313,602 B -> 91,868 B\n";
    let formatted = format_engram_rollout_content(raw);
    assert!(
        formatted.starts_with("# UI Perf\n- script 313,602 B -> 91,868 B"),
        "{formatted}"
    );
    assert!(
        formatted.ends_with(
            "---\nthread_id: abc-123\nupdated_at: 2026-12-24T00:00:00Z\nrollout_path: /tmp/t.jsonl\ncwd: /repo"
        ),
        "{formatted}"
    );

    let plain = "# Heading\n\nBody paragraph\n";
    assert_eq!(format_engram_rollout_content(plain), plain.trim());
}

#[test]
fn phase2_workspace_system_prompt_is_clean_codex_v2() {
    let p = phase2_workspace_system_prompt(TokenBudgets::default());
    assert!(p.contains("Codex V2"), "{p}");
    assert!(p.contains("write_memory_summary"), "{p}");
    assert!(p.contains("finish_consolidation"), "{p}");
    assert!(p.contains("machine-owned"), "{p}");
    assert!(!p.contains("feed-model"), "{p}");
    assert!(!p.contains("pyflux3"), "{p}");
    assert!(!p.contains("respect manual user edits"), "{p}");
}

#[test]
fn pack_engram_observations_oldest_first_never_advances_past_truncated_rows() {
    let obs: Vec<EngramObservation> = (1..=6)
        .map(|i| EngramObservation {
            id: i,
            obs_type: Some("note".into()),
            title: Some(format!("Title {i}")),
            content: "x".repeat(120),
            project: Some("demo".into()),
            scope: Some("project".into()),
            topic_key: None,
            created_at: Some(format!("2026-12-20 00:00:0{i}")),
            updated_at: Some(format!("2026-12-20 00:00:0{i}")),
        })
        .collect();
    let (rendered, included, truncated) = pack_engram_observations_oldest_first(&obs, 420);
    assert!(truncated, "should truncate excess rows");
    assert!(!included.is_empty() && included.len() < obs.len());
    assert_eq!(included[0].id, 1);
    let wm = advance_watermark(&EngramWatermark::default(), &included);
    assert_eq!(wm.max_id, Some(included.last().unwrap().id));
    assert!(wm.max_id.unwrap() < 6);
    assert!(rendered.len() <= 420);
}

#[test]
fn truncates_engram_rendered_keeping_newest_within_budget() {
    let mut s = String::new();
    for i in 1..=20 {
        s.push_str(&format!(
            "### engram #{i} [note] Title {i}\n{}\n\n",
            "x".repeat(100)
        ));
    }
    let capped = truncate_engram_rendered_newest(&s, 500);
    assert!(capped.len() <= 500, "len={}", capped.len());
    assert!(capped.contains("omitted"), "{capped}");
    assert!(capped.contains("engram #20"), "{capped}");
    assert!(!capped.contains("engram #1 "), "{capped}");
}

#[test]
fn stale_fail_refuses_to_touch_workspace_and_active_fail_preserves_stage1_and_rollouts() {
    let tmp = tempfile::TempDir::new().unwrap();
    let ctx = Ctx::for_home(tmp.path());
    let work = tmp.path().join("work/demo");
    fs::create_dir_all(&work).unwrap();
    let repo = resolve_repo(&work);

    // Seed a completed session transcript.
    let brain = &ctx.brain_dirs[0];
    let sdir = brain.join("conv-1/.system_generated/logs");
    fs::create_dir_all(&sdir).unwrap();
    fs::write(
        sdir.join("transcript.jsonl"),
        r#"{"step_index":0,"type":"USER_INPUT","content":"Keep offline cargo"}
{"step_index":1,"type":"PLANNER_RESPONSE","content":"Using cargo --offline"}"#,
    )
    .unwrap();
    let mut ctx_later = ctx.clone();
    ctx_later.now = ctx.now + chrono::Duration::seconds(700);

    let prep = prepare(
        &ctx_later,
        &PrepareOpts {
            cwd: work.clone(),
            days: 7,
            limit: 10,
            current_conversation: None,
            include_subagents: false,
            all_repos: true,
            ..PrepareOpts::default()
        },
    )
    .unwrap();
    let run_id = prep["run_id"].as_str().unwrap().to_string();
    let res_path = PathBuf::from(prep["phase1_results_path"].as_str().unwrap());
    fs::write(
        &res_path,
        json!([{
            "conversation_id": "conv-1",
            "status": "ok",
            "rollout_slug": "offline-cargo",
            "rollout_summary": "# Offline Cargo\nAlways run cargo --offline.",
            "global_raw_memory": "- Prefer offline cargo"
        }])
        .to_string(),
    )
    .unwrap();

    // Seed a valid pre-existing global summary AND an ad-hoc note before Phase 2.
    let orig_global = "v1\n\n## User Profile\nOrig\n\n## User preferences\n- orig\n\n## General Tips\n- orig\n\n## What's in Memory\n- orig\n";
    fs::write(ctx_later.global_dir().join("memory_summary.md"), orig_global).unwrap();
    let note_path = ctx_later.memory_root.join("extensions/ad_hoc/notes/2026-12-25T00-00-00-keep.md");
    fs::create_dir_all(note_path.parent().unwrap()).unwrap();
    fs::write(&note_path, "User note must survive rollback\n").unwrap();

    let app = apply_phase1(&ctx_later, &run_id, &res_path).unwrap();
    assert_eq!(app["finalized"], json!(false));

    // Corrupt global/memory_summary.md as if Phase 2 failed mid-way.
    fs::write(ctx_later.global_dir().join("memory_summary.md"), "CORRUPTED").unwrap();

    // Active fail restores ONLY memory_summary.md, preserves stage1_outputs, rollout_summaries, and ad_hoc note!
    let fail_res = fail(&ctx_later, &run_id, "phase2 aborted").unwrap();
    assert_eq!(fail_res["stage1_deleted"], json!(0));
    assert_eq!(fail_res["stage1_preserved"], json!(true));
    assert_eq!(fail_res["summaries_restored"], json!(true));
    assert_eq!(
        fs::read_to_string(ctx_later.global_dir().join("memory_summary.md")).unwrap(),
        orig_global
    );
    assert!(note_path.is_file(), "ad-hoc note must never be clobbered by fail()");
    let db = StateDb::open_readonly(&ctx_later.state_db_path()).unwrap().unwrap();
    assert!(!db.stage1_for_scope("global").unwrap().is_empty(), "stage1 must survive fail()");
    assert_eq!(
        db.get_session("conv-1").unwrap().unwrap().status.as_deref(),
        Some(status::CONSOLIDATED),
        "decoupled Phase 1 session watermark must remain committed"
    );
    drop(db);

    // Calling fail() again on the already-failed run MUST be refused without touching workspace.
    fs::write(ctx_later.global_dir().join("memory_summary.md"), "NEWER_RUN_CONTENT").unwrap();
    assert!(fail(&ctx_later, &run_id, "stale retry").is_err());
    assert_eq!(
        fs::read_to_string(ctx_later.global_dir().join("memory_summary.md")).unwrap(),
        "NEWER_RUN_CONTENT"
    );
    let _ = repo;
}

#[test]
fn empty_selection_removes_zombie_rollouts_and_emits_delete_diff() {
    let tmp = tempfile::TempDir::new().unwrap();
    let ctx = Ctx::for_home(tmp.path());
    let work = tmp.path().join("work/demo");
    fs::create_dir_all(&work).unwrap();
    let repo = resolve_repo(&work);

    let paths = ctx.memory_paths();
    paths.ensure_root_layout().unwrap();
    let proj_dir = paths.project_dir(&repo.repo_id);
    fs::create_dir_all(proj_dir.join("rollout_summaries")).unwrap();
    let zombie = proj_dir.join("rollout_summaries/2025-01-01_zombie-ab12.md");
    fs::write(&zombie, "thread_id: old\n\nzombie content\n").unwrap();
    fs::write(
        proj_dir.join("memory_summary.md"),
        "v1\n\n## User Profile\nDev\n\n## User preferences\n- p\n\n## General Tips\n- t\n\n## What's in Memory\n- rollout_summaries/2025-01-01_zombie-ab12.md — old\n",
    )
    .unwrap();
    fs::write(
        paths.global_dir().join("memory_summary.md"),
        "v1\n\n## User Profile\nDev\n\n## User preferences\n- p\n\n## General Tips\n- t\n\n## What's in Memory\n- g\n",
    )
    .unwrap();
    ensure_git_repo(paths.root()).unwrap();
    reset_git_repository(paths.root(), "baseline with zombie").unwrap();

    // Insert a 120-day-old uncited stage1 row in DB matching the zombie so apply_phase1 prunes it to empty!
    let db = StateDb::open(&ctx.state_db_path()).unwrap();
    let old_ts = now_rfc3339(ctx.now - chrono::Duration::days(120));
    db.upsert_stage1(&Stage1Row {
        conversation_id: "old".into(),
        scope: repo.repo_id.clone(),
        raw_memory: String::new(),
        rollout_summary: "zombie".into(),
        rollout_slug: Some("zombie".into()),
        rollout_path: None,
        cwd: None,
        git_branch: None,
        first_seen_at: Some(old_ts.clone()),
        source_updated_at: Some(old_ts.clone()),
        generated_at: Some(old_ts),
        run_id: Some("r0".into()),
    })
    .unwrap();
    // Force prepare to run by touching an ad-hoc note.
    let note_dir = paths.root().join("extensions/ad_hoc/notes");
    fs::create_dir_all(&note_dir).unwrap();
    fs::write(note_dir.join("2026-12-25T00-00-00-trigger.md"), "Refresh\n").unwrap();
    drop(db);

    let prep = prepare(
        &ctx,
        &PrepareOpts {
            cwd: work,
            days: 7,
            limit: 10,
            current_conversation: None,
            include_subagents: false,
            all_repos: true,
            ..PrepareOpts::default()
        },
    )
    .unwrap();
    let run_id = prep["run_id"].as_str().unwrap();
    let res_path = PathBuf::from(prep["phase1_results_path"].as_str().unwrap());
    fs::write(&res_path, "[]").unwrap();

    let app = apply_phase1(&ctx, run_id, &res_path).unwrap();
    assert_eq!(app["has_changes"], json!(true));
    assert!(!zombie.exists(), "zombie rollout must be deleted when scope selection becomes empty");
    let diff_md = fs::read_to_string(paths.phase2_diff_file()).unwrap();
    assert!(diff_md.contains("D projects/"), "deleted zombie must appear in phase2 diff: {diff_md}");
}

fn read_mock_http(stream: &mut std::net::TcpStream) -> (String, String, String) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut req_line = String::new();
    let _ = reader.read_line(&mut req_line);
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("").to_string();
    let mut content_len = 0usize;
    let mut expect_continue = false;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse().unwrap_or(0);
            } else if k.eq_ignore_ascii_case("expect")
                && v.to_ascii_lowercase().contains("100-continue")
            {
                expect_continue = true;
            }
        }
    }
    if expect_continue {
        let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
        let _ = stream.flush();
    }
    let mut body = vec![0u8; content_len];
    if content_len > 0 {
        let _ = reader.read_exact(&mut body);
    }
    (method, path, String::from_utf8_lossy(&body).into_owned())
}

fn send_mock_http(stream: &mut std::net::TcpStream, status: u16, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

#[test]
fn workspace_wide_multi_turn_tool_phase2_self_corrects_and_finishes() {
    let tmp = tempfile::TempDir::new().unwrap();
    let work = tmp.path().join("work/demo");
    fs::create_dir_all(&work).unwrap();
    let repo = resolve_repo(&work);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let gw_url = format!("http://127.0.0.1:{port}");
    let global_turns = Arc::new(Mutex::new(0usize));
    let global_turns_srv = Arc::clone(&global_turns);
    let saw_validation_error = Arc::new(Mutex::new(false));
    let err_srv = Arc::clone(&saw_validation_error);
    let repo_id_srv = repo.repo_id.clone();

    let handle = std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut s = stream;
            let (method, path, body) = read_mock_http(&mut s);
            if path == "/__stop" {
                send_mock_http(&mut s, 200, "{}");
                break;
            }
            if method == "GET" && path == "/healthz" {
                send_mock_http(&mut s, 200, "{}");
                continue;
            }
            if method == "GET" && path == "/v1/models" {
                send_mock_http(
                    &mut s,
                    200,
                    r#"{"data":[{"id":"tool-model","protocol":"openai_chat","context_window":200000}]}"#,
                );
                continue;
            }
            if method == "POST" && path == "/v1/chat/completions" {
                let req: Value = serde_json::from_str(&body).unwrap_or_default();
                let msgs = req["messages"].as_array().cloned().unwrap_or_default();
                // Check if this is Phase 1 (has response_format) vs Phase 2 (has tools).
                if req.get("tools").is_none() {
                    let p1 = json!({
                        "rollout_slug": "offline-test",
                        "rollout_summary": "# Offline Test\nUse cargo --offline.",
                        "global_raw_memory": "- Always run offline"
                    });
                    send_mock_http(
                        &mut s,
                        200,
                        &json!({
                            "choices": [{"finish_reason": "stop", "message": {"content": p1.to_string()}}],
                            "usage": {"prompt_tokens": 20, "completion_tokens": 15}
                        })
                        .to_string(),
                    );
                    continue;
                }

                let first_user = msgs
                    .iter()
                    .find(|m| m["role"] == "user")
                    .and_then(|m| m["content"].as_str())
                    .unwrap_or("");
                let is_global = first_user.contains("# Phase 2 Scope Consolidation: `global`");

                if is_global {
                    let mut n = global_turns_srv.lock().unwrap();
                    *n += 1;
                    let turn = *n;

                    if turn == 1 {
                        // Turn 1: intentionally write an INVALID summary (missing headings) to verify self-correction!
                        send_mock_http(
                            &mut s,
                            200,
                            &json!({
                                "choices": [{
                                    "finish_reason": "tool_calls",
                                    "message": {
                                        "content": null,
                                        "tool_calls": [{
                                            "id": "call_1",
                                            "type": "function",
                                            "function": {
                                                "name": "write_memory_summary",
                                                "arguments": json!({
                                                    "scope": "global",
                                                    "content": "v1\nbroken missing headings"
                                                }).to_string()
                                            }
                                        }]
                                    }
                                }],
                                "usage": {"prompt_tokens": 40, "completion_tokens": 20}
                            })
                            .to_string(),
                        );
                        continue;
                    }

                    let tool_msg = msgs
                        .iter()
                        .rev()
                        .find(|m| m["role"] == "tool")
                        .and_then(|m| m["content"].as_str())
                        .unwrap_or("");
                    if tool_msg.contains("missing required heading") {
                        *err_srv.lock().unwrap() = true;
                    }
                    // Turn 2: self-correct global (auto-completes this scope on valid write!).
                    send_mock_http(
                        &mut s,
                        200,
                        &json!({
                            "choices": [{
                                "finish_reason": "tool_calls",
                                "message": {
                                    "content": null,
                                    "tool_calls": [{
                                        "id": "call_2a",
                                        "type": "function",
                                        "function": {
                                            "name": "write_memory_summary",
                                            "arguments": json!({
                                                "scope": "global",
                                                "content": "v1\n\n## User Profile\nDev\n\n## User preferences\n- Always run offline\n\n## General Tips\n- Verify\n\n## What's in Memory\n- offline builds\n",
                                                "superseded_topics": ["consolidated/global/must-be-filtered", "global/unbatched-topic", "global/old-topic"]
                                            }).to_string()
                                        }
                                    }]
                                }
                            }],
                            "usage": {"prompt_tokens": 60, "completion_tokens": 30}
                        })
                        .to_string(),
                    );
                    continue;
                }

                // Project scope: 1-turn valid write (auto-completes without extra finish_consolidation turn).
                send_mock_http(
                    &mut s,
                    200,
                    &json!({
                        "choices": [{
                            "finish_reason": "tool_calls",
                            "message": {
                                "content": null,
                                "tool_calls": [{
                                    "id": "call_proj",
                                    "type": "function",
                                    "function": {
                                        "name": "write_memory_summary",
                                        "arguments": json!({
                                            "scope": repo_id_srv,
                                            "content": "v1\n\n## User Profile\nRepo\n\n## User preferences\n- Offline cargo\n\n## General Tips\n- Run cargo --offline\n\n## What's in Memory\n- offline test\n"
                                        }).to_string()
                                    }
                                }]
                            }
                        }],
                        "usage": {"prompt_tokens": 50, "completion_tokens": 30}
                    })
                    .to_string(),
                );
            }
        }
    });

    let mut ctx = Ctx::for_home(tmp.path());
    ctx.phase1.backend = BACKEND_GATEWAY.to_string();
    ctx.phase1.gateway_url = gw_url.clone();
    ctx.phase1.gateway_model = "tool-model".to_string();
    ctx.phase1.gateway_protocol = "openai_chat".to_string();
    ctx.phase2.gateway_model = "tool-model".to_string();
    ctx.phase2.gateway_protocol = "openai_chat".to_string();

    let sdir = ctx.brain_dirs[0].join("conv-tool/.system_generated/logs");
    fs::create_dir_all(&sdir).unwrap();
    fs::write(
        sdir.join("transcript.jsonl"),
        r#"{"step_index":0,"type":"USER_INPUT","content":"Use cargo --offline"}
{"step_index":1,"type":"PLANNER_RESPONSE","content":"Done"}"#,
    )
    .unwrap();
    let app_dir = ctx.brain_dirs[0].parent().unwrap();
    let conn = rusqlite::Connection::open(app_dir.join("conversation_summaries.db")).unwrap();
    let ws_uris = serde_json::json!([format!("file://{}", work.display())]).to_string();
    conn.execute(
        "CREATE TABLE conversation_summaries (conversation_id text PRIMARY KEY, title text, workspace_uris text NOT NULL, parent_conversation_id text NOT NULL DEFAULT '', status text NOT NULL DEFAULT '', not_fully_idle numeric NOT NULL DEFAULT false);",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO conversation_summaries VALUES ('conv-tool', 'Tool', ?1, '', 'IDLE', 0)",
        [&ws_uris],
    )
    .unwrap();
    drop(conn);
    // Seed an Engram global observation for `global/old-topic` so only topics present in the
    // current run's Engram batch can be marked superseded (`global/unbatched-topic` must be rejected).
    fs::create_dir_all(&ctx.engram_data_dir).unwrap();
    let econn = rusqlite::Connection::open(ctx.engram_db_path()).unwrap();
    econn
        .execute_batch(
            "CREATE TABLE observations (
                id INTEGER PRIMARY KEY, type TEXT, title TEXT, content TEXT,
                project TEXT, scope TEXT, topic_key TEXT, created_at TEXT, updated_at TEXT
            );
            INSERT INTO observations VALUES (1, 'preference', 'Old pref', 'Old content', 'global', 'personal', 'global/old-topic', '2026-12-20 00:00:01', '2026-12-20 00:00:01');",
        )
        .unwrap();
    drop(econn);
    ctx.now += chrono::Duration::seconds(700);

    let res = consolidate_auto(&ctx, &work, None, 7, 10).unwrap();
    assert_eq!(res["status"], json!("finished"), "{res}");
    assert_eq!(res["phase2"]["turns"], json!(3), "{res}");
    assert_eq!(res["phase2"]["retries_used"], json!(1), "{res}");
    assert_eq!(res["phase2"]["superseded_topics_count"], json!(1), "consolidated/ prefix must be filtered out: {res}");
    assert!(*saw_validation_error.lock().unwrap(), "model must receive exact validation error on turn 2");
    assert!(fs::read_to_string(ctx.global_dir().join("memory_summary.md")).unwrap().contains("Always run offline"));
    assert!(fs::read_to_string(ctx.project_dir(&repo.repo_id).join("memory_summary.md")).unwrap().contains("cargo --offline"));

    if let Some(addr) = gw_url.strip_prefix("http://")
        && let Ok(mut s) = std::net::TcpStream::connect(addr)
    {
        use std::io::Write;
        let _ = s.write_all(b"GET /__stop HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    }
    let _ = handle.join();
}

#[test]
fn prepare_separates_project_and_global_engram_across_multiple_repos() {
    let tmp = tempfile::TempDir::new().unwrap();
    let ctx = Ctx::for_home(tmp.path());
    let repo_a = tmp.path().join("work/alpha-app");
    let repo_b = tmp.path().join("work/beta-svc");
    fs::create_dir_all(&repo_a).unwrap();
    fs::create_dir_all(&repo_b).unwrap();
    crate::repo_id::tests::fake_git(&repo_a, Some("[remote \"origin\"]\n\turl = https://github.com/org/alpha-app.git\n"));
    crate::repo_id::tests::fake_git(&repo_b, Some("[remote \"origin\"]\n\turl = https://github.com/org/beta-svc.git\n"));
    let info_a = resolve_repo(&repo_a);
    let info_b = resolve_repo(&repo_b);

    // Register repo_b as a known project directory on disk so all_repos=true maps it.
    fs::create_dir_all(ctx.project_dir(&info_b.repo_id).join("rollout_summaries")).unwrap();

    // Populate engram.db with alpha-app, beta-svc, and global/personal observations.
    fs::create_dir_all(&ctx.engram_data_dir).unwrap();
    let econn = rusqlite::Connection::open(ctx.engram_db_path()).unwrap();
    econn
        .execute_batch(
            "CREATE TABLE observations (
                id INTEGER PRIMARY KEY, type TEXT, title TEXT, content TEXT,
                project TEXT, scope TEXT, topic_key TEXT, created_at TEXT, updated_at TEXT
            );
            INSERT INTO observations VALUES (1, 'decision', 'Alpha fact', 'ALPHA_ONLY_MARKER', 'alpha-app', 'project', 'alpha/t1', '2026-12-20 00:00:01', '2026-12-20 00:00:01');
            INSERT INTO observations VALUES (2, 'decision', 'Beta fact', 'BETA_ONLY_MARKER', 'beta-svc', 'project', 'beta/t1', '2026-12-20 00:00:02', '2026-12-20 00:00:02');
            INSERT INTO observations VALUES (3, 'preference', 'Global pref', 'GLOBAL_ONLY_MARKER', 'global', 'personal', 'global/t1', '2026-12-20 00:00:03', '2026-12-20 00:00:03');",
        )
        .unwrap();
    drop(econn);

    let prep = prepare(
        &ctx,
        &PrepareOpts {
            cwd: repo_a.clone(),
            days: 7,
            limit: 10,
            current_conversation: None,
            include_subagents: false,
            all_repos: true,
            ..PrepareOpts::default()
        },
    )
    .unwrap();
    assert_eq!(prep["nothing_to_do"], json!(false), "{prep}");
    assert_eq!(prep["engram_observations_count"], json!(3), "{prep}");
    let run_id = prep["run_id"].as_str().unwrap();
    let manifest = load_manifest(&ctx, run_id).unwrap();

    let alpha_unit = manifest
        .units
        .iter()
        .find(|u| u.repo_id.as_deref() == Some(info_a.repo_id.as_str()))
        .expect("alpha engram unit");
    let beta_unit = manifest
        .units
        .iter()
        .find(|u| u.repo_id.as_deref() == Some(info_b.repo_id.as_str()))
        .expect("beta engram unit");
    let global_unit = manifest
        .units
        .iter()
        .find(|u| u.repo_id.is_none() && u.kind == UnitKind::Engram)
        .expect("global engram unit");

    let alpha_text = fs::read_to_string(alpha_unit.input_path.as_ref().unwrap()).unwrap();
    let beta_text = fs::read_to_string(beta_unit.input_path.as_ref().unwrap()).unwrap();
    let global_text = fs::read_to_string(global_unit.input_path.as_ref().unwrap()).unwrap();

    assert!(alpha_text.contains("ALPHA_ONLY_MARKER"));
    assert!(!alpha_text.contains("GLOBAL_ONLY_MARKER"), "global obs must NEVER mix into project unit");
    assert!(!alpha_text.contains("BETA_ONLY_MARKER"));
    assert!(beta_text.contains("BETA_ONLY_MARKER"));
    assert!(!beta_text.contains("GLOBAL_ONLY_MARKER"));
    assert!(global_text.contains("GLOBAL_ONLY_MARKER"));
    assert!(!global_text.contains("ALPHA_ONLY_MARKER"));
    assert_eq!(manifest.engram_unit_watermarks.len(), 3);
}

#[test]
fn phase2_supports_no_changes_scopes_memory_tools_and_truncation_retry_on_responses() {
    let tmp = tempfile::TempDir::new().unwrap();
    let work = tmp.path().join("work/demo");
    fs::create_dir_all(&work).unwrap();
    let repo = resolve_repo(&work);

    // Pre-seed valid global + project summaries and a custom extension resource.
    let mut ctx = Ctx::for_home(tmp.path());
    let paths = ctx.memory_paths();
    paths.ensure_root_layout().unwrap();
    let proj_dir = paths.project_dir(&repo.repo_id);
    fs::create_dir_all(proj_dir.join("rollout_summaries")).unwrap();
    let valid_global = "v1\n\n## User Profile\nDev\n\n## User preferences\n- Keep concise\n\n## General Tips\n- Verify\n\n## What's in Memory\n- global baseline\n";
    let valid_proj = "v1\n\n## User Profile\nRepo\n\n## User preferences\n- Rust\n\n## General Tips\n- Test offline\n\n## What's in Memory\n- project baseline\n";
    fs::write(paths.global_dir().join("memory_summary.md"), valid_global).unwrap();
    fs::write(proj_dir.join("memory_summary.md"), valid_proj).unwrap();
    ensure_git_repo(paths.root()).unwrap();
    reset_git_repository(paths.root(), "initial baseline").unwrap();

    // Add a custom extension instructions + resource file to trigger extension-driven consolidation.
    let ext_dir = paths.root().join("extensions/jira");
    fs::create_dir_all(ext_dir.join("resources")).unwrap();
    fs::write(ext_dir.join("instructions.md"), "# Jira Extension\nSummarize active tickets in project summary.\n").unwrap();
    fs::write(ext_dir.join("resources/2026-12-25T00-00-00-ticket.md"), "TICKET-777: migrate gateway\n").unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let gw_url = format!("http://127.0.0.1:{port}");
    let call_num = Arc::new(Mutex::new(0usize));
    let call_srv = Arc::clone(&call_num);
    type EffortRecord = (Option<u64>, Option<String>);
    let observed_efforts: Arc<Mutex<Vec<EffortRecord>>> =
        Arc::new(Mutex::new(Vec::new()));
    let efforts_srv = Arc::clone(&observed_efforts);
    let repo_id_srv = repo.repo_id.clone();

    let handle = std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut s = stream;
            let (method, path, body) = read_mock_http(&mut s);
            if path == "/__stop" {
                send_mock_http(&mut s, 200, "{}");
                break;
            }
            if method == "GET" && path == "/healthz" {
                send_mock_http(&mut s, 200, "{}");
                continue;
            }
            if method == "GET" && path == "/v1/models" {
                send_mock_http(
                    &mut s,
                    200,
                    r#"{"data":[{"id":"resp-model","protocol":"openai_responses","context_window":128000}]}"#,
                );
                continue;
            }
            if method == "POST" && path == "/v1/responses" {
                let req: Value = serde_json::from_str(&body).unwrap_or_default();
                let first_user = req["input"][0]["content"].as_str().unwrap_or("");
                if first_user.contains("# Phase 2 Scope Consolidation: `global`") {
                    // Global scope is valid and unchanged: mark via finish_consolidation(no_changes_scopes=["global"]).
                    send_mock_http(
                        &mut s,
                        200,
                        &json!({
                            "status": "completed",
                            "output": [{
                                "type": "function_call",
                                "call_id": "fc_g_noop",
                                "name": "finish_consolidation",
                                "arguments": json!({
                                    "summary": "Global unchanged.",
                                    "no_changes_scopes": ["global"]
                                }).to_string()
                            }],
                            "usage": {"input_tokens": 30, "output_tokens": 15}
                        })
                        .to_string(),
                    );
                    continue;
                }

                let mut n = call_srv.lock().unwrap();
                *n += 1;
                let step = *n;
                let max_out = req["max_output_tokens"].as_u64();
                let effort = req.pointer("/reasoning/effort").and_then(Value::as_str).map(str::to_string);
                efforts_srv.lock().unwrap().push((max_out, effort));

                if step == 1 {
                    // Simulate truncation -> must retry with 65536 + reasoning.effort = "low".
                    send_mock_http(
                        &mut s,
                        200,
                        &json!({
                            "status": "incomplete",
                            "incomplete_details": {"reason": "max_output_tokens"},
                            "output": []
                        })
                        .to_string(),
                    );
                    continue;
                }
                if step == 2 {
                    // Call memory_read on the custom extension resource.
                    send_mock_http(
                        &mut s,
                        200,
                        &json!({
                            "status": "completed",
                            "output": [{
                                "type": "function_call",
                                "call_id": "fc_read",
                                "name": "memory_read",
                                "arguments": json!({"path": "extensions/jira/resources/2026-12-25T00-00-00-ticket.md"}).to_string()
                            }],
                            "usage": {"input_tokens": 50, "output_tokens": 20}
                        })
                        .to_string(),
                    );
                    continue;
                }
                // Step 3: update project summary (auto-completes this scope on valid write).
                send_mock_http(
                    &mut s,
                    200,
                    &json!({
                        "status": "completed",
                        "output": [{
                            "type": "function_call",
                            "call_id": "fc_write",
                            "name": "write_memory_summary",
                            "arguments": json!({
                                "scope": repo_id_srv,
                                "content": "v1\n\n## User Profile\nRepo\n\n## User preferences\n- Rust\n\n## General Tips\n- Test offline\n\n## What's in Memory\n- TICKET-777: migrate gateway\n"
                            }).to_string()
                        }],
                        "usage": {"input_tokens": 80, "output_tokens": 60}
                    })
                    .to_string(),
                );
            }
        }
    });

    ctx.phase1.backend = BACKEND_GATEWAY.to_string();
    ctx.phase1.gateway_url = gw_url.clone();
    ctx.phase1.gateway_model = "resp-model".to_string();
    ctx.phase1.gateway_protocol = "openai_responses".to_string();

    let res = consolidate_auto(&ctx, &work, None, 7, 10).unwrap();
    assert_eq!(res["status"], json!("finished"), "{res}");
    assert_eq!(res["phase2"]["scopes_updated"], json!([repo.repo_id]));
    assert_eq!(res["phase2"]["retries_used"], json!(1));
    assert!(fs::read_to_string(proj_dir.join("memory_summary.md")).unwrap().contains("TICKET-777"));
    assert_eq!(fs::read_to_string(paths.global_dir().join("memory_summary.md")).unwrap(), valid_global);

    let efforts = observed_efforts.lock().unwrap().clone();
    assert_eq!(efforts[0], (Some(32_768), Some("medium".to_string())));
    assert_eq!(efforts[1], (Some(65_536), Some("low".to_string())));

    if let Some(addr) = gw_url.strip_prefix("http://")
        && let Ok(mut s) = std::net::TcpStream::connect(addr)
    {
        use std::io::Write;
        let _ = s.write_all(b"GET /__stop HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    }
    let _ = handle.join();
}

#[test]
fn phase2_turn_thinking_params_honors_disable_thinking_and_rejects_symlinked_projects() {
    // User-configured disable_thinking=true MUST pass effort=None even when reasoning_effort="medium".
    assert_eq!(phase2_turn_thinking_params(true, "medium", 0), (true, None));
    assert_eq!(phase2_turn_thinking_params(true, "high", 1), (true, None));
    assert_eq!(phase2_turn_thinking_params(false, "medium", 0), (false, Some("medium")));
    assert_eq!(phase2_turn_thinking_params(false, "medium", 1), (false, Some(REASONING_EFFORT_LOW)));
    assert_eq!(phase2_turn_thinking_params(false, "medium", 2), (true, None));

    // Symlinked `projects/` directory must be rejected by `write_memory_summary`.
    #[cfg(unix)]
    {
        let tmp = tempfile::TempDir::new().unwrap();
        let root = tmp.path().join("mem");
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("projects")).unwrap();

        let paths = MemoryPaths::new(&root);
        let mut state = Phase2ToolState {
            paths: &paths,
            backend: LocalMemoriesBackend::new(&root),
            target_scope: "demo__12345678".to_string(),
            budgets: TokenBudgets::default(),
            allowed_superseded_topics: BTreeSet::new(),
            scopes_updated: BTreeSet::new(),
            superseded_by_scope: BTreeMap::new(),
            tool_calls_count: 0,
            read_calls_count: 0,
            write_calls_count: 0,
            validation_retries: 0,
            last_tool_error: None,
            finished: false,
            finish_summary: None,
        };
        let call = GatewayToolCall {
            call_id: "c1".into(),
            name: "write_memory_summary".into(),
            arguments: json!({
                "scope": "demo__12345678",
                "content": "v1\n\n## User Profile\nDev\n\n## User preferences\n- p\n\n## General Tips\n- t\n\n## What's in Memory\n- m\n"
            })
            .to_string(),
        };
        let resp: Value = serde_json::from_str(&execute_phase2_tool_call(&mut state, &call)).unwrap();
        assert_eq!(resp["ok"], json!(false), "{resp}");
        assert!(resp["error"].as_str().unwrap().contains("symlink"), "{resp}");
        assert!(!outside.join("demo__12345678").exists());
    }
}

#[test]
fn phase2_batch_memory_read_scope_guard_and_inline_preload() {
    let tmp = tempfile::TempDir::new().unwrap();
    let root = tmp.path().join("mem");
    let paths = MemoryPaths::new(&root);
    paths.ensure_root_layout().unwrap();
    let proj_dir = paths.project_dir("demo__12345678");
    let rdir = proj_dir.join("rollout_summaries");
    fs::create_dir_all(&rdir).unwrap();

    // Seed 8 sizable rollouts (~11 KB each -> total ~88 KB > 64 KB inline cap) to verify overflow + newest-first order.
    let body = "x".repeat(10_500);
    for i in 1..=8 {
        let fname = format!("2026-12-2{i}_topic_{i}-aA0{i}.md");
        fs::write(rdir.join(&fname), format!("# Rollout {i}\n{body}\n")).unwrap();
    }
    // Seed existing summary citing a deleted rollout to verify dangling citation detection.
    fs::write(
        proj_dir.join("memory_summary.md"),
        "v1\n\n## User Profile\nDev\n\n## User preferences\n- p\n\n## General Tips\n- t\n\n## What's in Memory\n- rollout_summaries/2026-12-01_gone-zzzz.md — gone\n",
    )
    .unwrap();

    ensure_git_repo(paths.root()).unwrap();
    let diff = compute_workspace_diff(paths.root()).unwrap();
    let prompt = build_scope_phase2_prompt(
        &paths,
        "run-preload",
        "demo__12345678",
        "demo__12345678",
        &diff,
        TokenBudgets::default(),
        false,
        None,
        &[],
    );
    assert!(prompt.initial_user.contains("## Dangling Citations to Remove/Fix"), "{}", prompt.initial_user);
    assert!(prompt.initial_user.contains("2026-12-01_gone-zzzz.md"));
    assert!(prompt.initial_user.contains("## Current `projects/demo__12345678/memory_summary.md`"));
    assert!(prompt.initial_user.contains("2026-12-28_topic_8-aA08.md"), "newest rollout must be inlined first");
    assert!(prompt.unread_rollout_count >= 2, "excess rollouts must spill into Remaining Unread Rollouts");
    assert!(prompt.initial_user.contains("## Remaining Unread Rollouts"));

    // Verify batch `memory_read(paths=[...])`, scope guard, auto-finish, and budget notice.
    let mut state = Phase2ToolState {
        paths: &paths,
        backend: LocalMemoriesBackend::new(paths.root()),
        target_scope: "demo__12345678".to_string(),
        budgets: TokenBudgets::default(),
        allowed_superseded_topics: BTreeSet::new(),
        scopes_updated: BTreeSet::new(),
        superseded_by_scope: BTreeMap::new(),
        tool_calls_count: 0,
        read_calls_count: 0,
        write_calls_count: 0,
        validation_retries: 0,
        last_tool_error: None,
        finished: false,
        finish_summary: None,
    };
    let batch_call = GatewayToolCall {
        call_id: "c_batch".into(),
        name: "memory_read".into(),
        arguments: json!({
            "paths": [
                "projects/demo__12345678/rollout_summaries/2026-12-21_topic_1-aA01.md",
                "projects/demo__12345678/rollout_summaries/does-not-exist.md"
            ]
        })
        .to_string(),
    };
    let batch_raw = execute_phase2_tool_call(&mut state, &batch_call);
    let batch_with_notice = append_budget_notice(batch_raw, 2, "demo__12345678");
    let batch_resp: Value = serde_json::from_str(&batch_with_notice).unwrap();
    assert_eq!(batch_resp["ok"], json!(true), "{batch_resp}");
    assert_eq!(batch_resp["files"].as_array().unwrap().len(), 2);
    assert!(batch_resp["files"][0]["content"].as_str().unwrap().contains("# Rollout 1"));
    assert_eq!(batch_resp["files"][1]["ok"], json!(false));
    assert!(batch_resp["_budget_notice"].as_str().unwrap().contains("Only 2 turn(s) remaining"));

    // Wrong scope must be rejected.
    let wrong_scope = GatewayToolCall {
        call_id: "c_wrong".into(),
        name: "write_memory_summary".into(),
        arguments: json!({
            "scope": "global",
            "content": "v1\n\n## User Profile\nDev\n\n## User preferences\n- p\n\n## General Tips\n- t\n\n## What's in Memory\n- m\n"
        })
        .to_string(),
    };
    let wrong_resp: Value = serde_json::from_str(&execute_phase2_tool_call(&mut state, &wrong_scope)).unwrap();
    assert_eq!(wrong_resp["ok"], json!(false), "{wrong_resp}");
    assert!(wrong_resp["error"].as_str().unwrap().contains("scoped strictly to `demo__12345678`"));
    assert!(!state.finished);

    // Valid write for target scope must auto-finish immediately.
    let valid_write = GatewayToolCall {
        call_id: "c_ok".into(),
        name: "write_memory_summary".into(),
        arguments: json!({
            "scope": "demo__12345678",
            "content": "v1\n\n## User Profile\nDev\n\n## User preferences\n- p\n\n## General Tips\n- t\n\n## What's in Memory\n- rollout_summaries/2026-12-28_topic_8-aA08.md — summary\n"
        })
        .to_string(),
    };
    let ok_resp: Value = serde_json::from_str(&execute_phase2_tool_call(&mut state, &valid_write)).unwrap();
    assert_eq!(ok_resp["ok"], json!(true), "{ok_resp}");
    assert_eq!(ok_resp["completed"], json!(true), "{ok_resp}");
    assert!(state.finished);
}

#[test]
fn stage1_records_matches_pinned_and_topic_usage_case_insensitively() {
    let tmp = tempfile::TempDir::new().unwrap();
    let ctx = Ctx::for_home(tmp.path());
    let db = StateDb::open(&ctx.state_db_path()).unwrap();
    let ts = now_rfc3339(ctx.now);
    let scope = "demo-repo__682b7cf6";

    // Pick a conversation ID whose derived lowercase Base36 stem contains ASCII letters
    // so we can seed a legacy mixed/uppercase `topic:*` row alongside the canonical lowercase key.
    let mut chosen = None;
    for idx in 0..100 {
        let cid = format!("conv-stage1-case-{idx}");
        let rec = Stage1Record {
            thread_id: cid.clone(),
            first_seen_at: Some(ctx.now),
            source_updated_at: ctx.now,
            generated_at: ctx.now,
            raw_memory: String::new(),
            rollout_summary: "body".into(),
            rollout_slug: Some("ringbuffer_fix".into()),
            rollout_path: PathBuf::new(),
            cwd: PathBuf::new(),
            git_branch: None,
            usage_count: 0,
            last_usage: None,
            pinned: false,
        };
        let stem = rollout_summary_file_stem(&rec);
        if stem.chars().any(|c| c.is_ascii_alphabetic()) {
            chosen = Some((cid, stem));
            break;
        }
    }
    let (cid, stem) = chosen.expect("alphabetic Base36 stem");
    db.upsert_stage1(&Stage1Row {
        conversation_id: cid.clone(),
        scope: scope.into(),
        raw_memory: "raw".into(),
        rollout_summary: "body".into(),
        rollout_slug: Some("ringbuffer_fix".into()),
        rollout_path: None,
        cwd: None,
        git_branch: None,
        first_seen_at: Some(ts.clone()),
        source_updated_at: Some(ts.clone()),
        generated_at: Some(ts.clone()),
        run_id: Some("r1".into()),
    })
    .unwrap();

    // Seed both canonical lowercase (engram 3.9.0) AND legacy mixed/uppercase topic:* usage rows.
    let lower_tk = topic_key(scope, &stem);
    let legacy_mixed_tk = format!(
        "{CONSOLIDATED_TOPIC_PREFIX}{scope}/{}",
        crate::repo_id::sanitize_topic_stem(&stem).to_ascii_uppercase()
    );
    assert!(legacy_mixed_tk.chars().any(|c| c.is_ascii_uppercase()));
    let t1 = now_rfc3339(ctx.now - chrono::Duration::hours(2));
    let t2 = now_rfc3339(ctx.now - chrono::Duration::hours(1));
    db.record_usage(&format!("topic:{lower_tk}"), "topic", Some(scope), ctx.now - chrono::Duration::hours(2))
        .unwrap();
    db.conn()
        .execute(
            "INSERT INTO memory_usage (item_key, kind, repo_id, usage_count, last_usage, created_at)
             VALUES (?1, 'topic', ?2, 3, ?3, ?4)",
            rusqlite::params![format!("topic:{legacy_mixed_tk}"), scope, &t2, &t1],
        )
        .unwrap();

    let usage = db.all_usage().unwrap();
    // Pinned set uses lowercased key from Engram 3.9.0.
    let pinned = HashSet::from([lower_tk]);
    let records = stage1_records(&ctx, &db, scope, &usage, &pinned).unwrap();
    assert_eq!(records.len(), 1);
    assert!(records[0].pinned, "lowercased pinned topic must match mixed-case rollout stem");
    assert_eq!(records[0].usage_count, 4, "must merge lowercase + legacy mixed-case topic:* usage");
    assert_eq!(
        records[0].last_usage.map(now_rfc3339).as_deref(),
        Some(t2.as_str())
    );
}

#[test]
fn clip_utf8_bytes_never_exceeds_max_bytes() {
    let a = clip_utf8_bytes("abcdefghijklmnopqrstuvwxyz0123456789", 20);
    assert!(a.len() <= 20, "len={} got={a:?}", a.len());
    let b = clip_utf8_bytes("中文测试字符串非常长非常长", 18);
    assert!(b.len() <= 18, "len={} got={b:?}", b.len());
    let c = clip_utf8_bytes("abcdef", 4);
    assert!(c.len() <= 4, "len={} got={c:?}", c.len());
}

#[test]
fn phase2_tools_cannot_read_config_or_other_project_scope() {
    let tmp = tempfile::TempDir::new().unwrap();
    let root = tmp.path().join("mem");
    let paths = MemoryPaths::new(&root);
    paths.ensure_root_layout().unwrap();
    fs::write(root.join("config.json"), r#"{"secret":"do-not-read"}"#).unwrap();
    fs::write(root.join("state.db"), b"sqlite-bytes").unwrap();
    fs::write(paths.global_dir().join("memory_summary.md"), "v1\nglobal ok\n").unwrap();
    let target_dir = paths.project_dir("demo__12345678");
    let other_dir = paths.project_dir("other__99999999");
    fs::create_dir_all(&target_dir).unwrap();
    fs::create_dir_all(&other_dir).unwrap();
    fs::write(target_dir.join("memory_summary.md"), "v1\ntarget ok\n").unwrap();
    fs::write(other_dir.join("memory_summary.md"), "v1\nother secret\n").unwrap();

    let mut state = Phase2ToolState {
        paths: &paths,
        backend: build_phase2_backend(paths.root(), "demo__12345678"),
        target_scope: "demo__12345678".to_string(),
        budgets: TokenBudgets::default(),
        allowed_superseded_topics: BTreeSet::from(["allowed/topic".to_string()]),
        scopes_updated: BTreeSet::new(),
        superseded_by_scope: BTreeMap::new(),
        tool_calls_count: 0,
        read_calls_count: 0,
        write_calls_count: 0,
        validation_retries: 0,
        last_tool_error: None,
        finished: false,
        finish_summary: None,
    };

    for denied in [
        "config.json",
        "state.db",
        "projects/other__99999999/memory_summary.md",
    ] {
        let call = GatewayToolCall {
            call_id: "c_deny".into(),
            name: "memory_read".into(),
            arguments: json!({ "path": denied }).to_string(),
        };
        let resp: Value =
            serde_json::from_str(&execute_phase2_tool_call(&mut state, &call)).unwrap();
        assert_eq!(resp["ok"], json!(false), "expected {denied} denied: {resp}");
    }

    for allowed in [
        "projects/demo__12345678/memory_summary.md",
        "global/memory_summary.md",
    ] {
        let call = GatewayToolCall {
            call_id: "c_allow".into(),
            name: "memory_read".into(),
            arguments: json!({ "path": allowed }).to_string(),
        };
        let resp: Value =
            serde_json::from_str(&execute_phase2_tool_call(&mut state, &call)).unwrap();
        assert!(resp["content"].as_str().unwrap().contains("v1"), "{allowed}: {resp}");
    }

    // Write with both allowed and unbatched superseded_topics filters strictly to batch topics.
    let write_call = GatewayToolCall {
        call_id: "c_w".into(),
        name: "write_memory_summary".into(),
        arguments: json!({
            "scope": "demo__12345678",
            "content": "v1\n\n## User Profile\nDev\n\n## User preferences\n- p\n\n## General Tips\n- t\n\n## What's in Memory\n- m\n",
            "superseded_topics": ["allowed/topic", "unbatched/topic", "consolidated/demo/x"]
        })
        .to_string(),
    };
    let w_resp: Value =
        serde_json::from_str(&execute_phase2_tool_call(&mut state, &write_call)).unwrap();
    assert_eq!(w_resp["ok"], json!(true), "{w_resp}");
    assert_eq!(w_resp["superseded_topics_recorded"], json!(1), "{w_resp}");
    assert_eq!(
        state.superseded_by_scope.get("demo__12345678").unwrap(),
        &vec!["allowed/topic".to_string()]
    );
}

#[test]
fn run_phase2_recovers_poisoned_mutex_and_rolls_back() {
    let tmp = tempfile::TempDir::new().unwrap();
    let root = tmp.path().join("mem");
    let paths = MemoryPaths::new(&root);
    paths.ensure_root_layout().unwrap();
    let summary_path = paths.global_dir().join("memory_summary.md");
    fs::write(&summary_path, "v1\noriginal-baseline\n").unwrap();
    let snapshots = snapshot_summary_files(&root).unwrap();

    // Simulate a worker panic mid-Phase-2: SummaryRollbackGuard must restore baseline on unwind,
    // and poisoned Mutex recovery must not panic.
    let poisoned = Mutex::new(vec![1usize]);
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = SummaryRollbackGuard::new(&root, &snapshots);
        fs::write(&summary_path, "v1\ncorrupted-partial\n").unwrap();
        let _lock = poisoned.lock().unwrap();
        panic!("simulated worker panic");
    }));

    assert_eq!(
        fs::read_to_string(&summary_path).unwrap(),
        "v1\noriginal-baseline\n",
        "SummaryRollbackGuard must restore snapshot on panic unwind"
    );
    let recovered = poisoned.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(*recovered, vec![1usize]);
    drop(recovered);

    // Opaque owner_token is distinct from run_id and non-empty.
    let tok1 = new_owner_token("run-abc");
    let tok2 = new_owner_token("run-abc");
    assert_ne!(tok1, "run-abc");
    assert_ne!(tok1, tok2);
    assert_eq!(tok1.len(), 64);
}

#[test]
fn validate_and_actionable_check_preserve_phase2_workspace_diff() {
    let tmp = tempfile::TempDir::new().unwrap();
    let repo_dir = tmp.path().join("repo");
    fs::create_dir_all(&repo_dir).unwrap();
    let ctx = Ctx::for_home(tmp.path());
    let repo = resolve_repo(&repo_dir);
    let paths = ctx.memory_paths();
    paths.ensure_root_layout().unwrap();
    let valid_summary = "v1\n\n## User Profile\nDev\n\n## User preferences\n- Brief\n\n## General Tips\n- Tip\n\n## What's in Memory\n- Item\n";
    fs::write(paths.global_dir().join("memory_summary.md"), valid_summary).unwrap();
    fs::create_dir_all(paths.project_dir(&repo.repo_id).join("rollout_summaries")).unwrap();
    fs::write(
        paths.project_dir(&repo.repo_id).join("memory_summary.md"),
        valid_summary,
    )
    .unwrap();
    reset_git_repository(paths.root(), "seed").unwrap();

    // Create an active run + manifest + dirty rollout + phase2_workspace_diff.md
    let run_id = "run-val-preserve";
    let owner = new_owner_token(run_id);
    let staging = staging_dir(&ctx, run_id).unwrap();
    fs::create_dir_all(&staging).unwrap();
    let manifest = Manifest {
        run_id: run_id.into(),
        owner_token: owner.clone(),
        repo_id: repo.repo_id.clone(),
        engram_project: repo.engram_project.clone(),
        cwd: repo_dir.clone(),
        created_at: now_rfc3339(ctx.now),
        memory_root: ctx.memory_root.clone(),
        staging_dir: staging.clone(),
        days: 7,
        limit: 64,
        units: Vec::new(),
        phase1_batches: Vec::new(),
        orphan_scopes: Vec::new(),
        engram_observations_count: 0,
        engram_batch_topics: Vec::new(),
        prev_engram_watermark: EngramWatermark::default(),
        engram_watermark: EngramWatermark::default(),
        engram_has_more: false,
        engram_unit_watermarks: Vec::new(),
        phase1_system_path: staging.join("p1_sys.md"),
        phase1_prompt_path: staging.join("p1_prompt.md"),
        phase1_results_path: staging.join("p1_results.json"),
    };
    write_json(&staging.join("manifest.json"), &manifest).unwrap();
    let db = StateDb::open(&ctx.state_db_path()).unwrap();
    let exp = now_rfc3339(ctx.current_time() + chrono::Duration::minutes(30));
    db.start_run_with_lease(run_id, &repo.repo_id, &staging, &owner, &exp, ctx.current_time())
        .unwrap();
    drop(db);

    fs::write(
        paths.global_dir().join("rollout_summaries/2026-12-25_new-abc12.md"),
        "thread_id: c1\nupdated_at: 2026-12-25T00:00:00Z\n\nBody\n",
    )
    .unwrap();
    let diff_path = paths.root().join(WORKSPACE_DIFF_FILENAME);
    fs::write(&diff_path, "# active phase2 diff sentinel\n").unwrap();

    assert!(has_actionable_workspace_changes(paths.root()));
    assert!(
        diff_path.is_file(),
        "has_actionable_workspace_changes must not delete phase2_workspace_diff.md"
    );

    let v = validate(&ctx, run_id).unwrap();
    assert_eq!(v["valid"], json!(true), "{v}");
    assert!(
        diff_path.is_file(),
        "consolidate::validate must not delete active phase2_workspace_diff.md"
    );
}

#[test]
fn run_phase2_does_not_clobber_newer_owner_summary_after_lease_loss() {
    let tmp = tempfile::TempDir::new().unwrap();
    let repo_dir = tmp.path().join("repo");
    fs::create_dir_all(&repo_dir).unwrap();
    let mut ctx = Ctx::for_home(tmp.path());
    let repo = resolve_repo(&repo_dir);
    let paths = ctx.memory_paths();
    paths.ensure_root_layout().unwrap();

    let original_summary = "v1\n\n## User Profile\nOriginal stale snapshot\n\n## User preferences\n- Old\n\n## General Tips\n- Old\n\n## What's in Memory\n- Old\n";
    let newer_owner_summary = "v1\n\n## User Profile\nNewer lease owner update\n\n## User preferences\n- New\n\n## General Tips\n- New\n\n## What's in Memory\n- New\n";
    let global_summary_path = paths.global_dir().join("memory_summary.md");
    fs::write(&global_summary_path, original_summary).unwrap();
    fs::create_dir_all(paths.project_dir(&repo.repo_id).join("rollout_summaries")).unwrap();
    fs::write(
        paths.project_dir(&repo.repo_id).join("memory_summary.md"),
        original_summary,
    )
    .unwrap();
    reset_git_repository(paths.root(), "seed").unwrap();

    // Add a dirty rollout so `global` enters Phase 2.
    fs::write(
        paths.global_dir().join("rollout_summaries/2026-12-25_dirty-ab12c.md"),
        "thread_id: c-dirty\nupdated_at: 2026-12-25T00:00:00Z\n\nDirty rollout\n",
    )
    .unwrap();

    let run_id = "run-stale-owner";
    let owner = new_owner_token(run_id);
    let staging = staging_dir(&ctx, run_id).unwrap();
    fs::create_dir_all(&staging).unwrap();
    let manifest = Manifest {
        run_id: run_id.into(),
        owner_token: owner.clone(),
        repo_id: repo.repo_id.clone(),
        engram_project: repo.engram_project.clone(),
        cwd: repo_dir.clone(),
        created_at: now_rfc3339(ctx.now),
        memory_root: ctx.memory_root.clone(),
        staging_dir: staging.clone(),
        days: 7,
        limit: 64,
        units: Vec::new(),
        phase1_batches: Vec::new(),
        orphan_scopes: Vec::new(),
        engram_observations_count: 0,
        engram_batch_topics: Vec::new(),
        prev_engram_watermark: EngramWatermark::default(),
        engram_watermark: EngramWatermark::default(),
        engram_has_more: false,
        engram_unit_watermarks: Vec::new(),
        phase1_system_path: staging.join("p1_sys.md"),
        phase1_prompt_path: staging.join("p1_prompt.md"),
        phase1_results_path: staging.join("p1_results.json"),
    };
    write_json(&staging.join("manifest.json"), &manifest).unwrap();
    write_json(
        &staging.join("applied.json"),
        &Applied {
            scopes: vec!["global".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let db = StateDb::open(&ctx.state_db_path()).unwrap();
    let exp = now_rfc3339(ctx.current_time() + chrono::Duration::minutes(30));
    db.start_run_with_lease(run_id, &repo.repo_id, &staging, &owner, &exp, ctx.current_time())
        .unwrap();
    drop(db);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    ctx.phase1.backend = crate::config::BACKEND_GATEWAY.into();
    ctx.phase1.gateway_url = format!("http://127.0.0.1:{port}");
    ctx.phase1.gateway_model = "resp-model".into();
    ctx.phase2.gateway_model = "resp-model".into();
    ctx.phase2.gateway_protocol = "openai_responses".into();

    let state_db_srv = ctx.state_db_path();
    let summary_srv = global_summary_path.clone();
    let newer_srv = newer_owner_summary.to_string();
    let repo_id_srv = repo.repo_id.clone();
    let handle = std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut s = stream;
            let (method, path, _body) = read_mock_http(&mut s);
            if path == "/__stop" {
                send_mock_http(&mut s, 200, "{}");
                break;
            }
            if method == "GET" && path == "/healthz" {
                send_mock_http(&mut s, 200, "{}");
                continue;
            }
            if method == "GET" && path == "/v1/models" {
                send_mock_http(
                    &mut s,
                    200,
                    r#"{"data":[{"id":"resp-model","protocol":"openai_responses","context_window":128000}]}"#,
                );
                continue;
            }
            if method == "POST" && path == "/v1/responses" {
                // Simulate another process taking over the lease AND writing a newer summary
                // while THIS stale Phase 2 run is in flight!
                let db = StateDb::open(&state_db_srv).unwrap();
                let now = Utc::now();
                db.fail_run("run-stale-owner", "expired by newer run", None, now)
                    .unwrap();
                let exp2 = now_rfc3339(now + chrono::Duration::minutes(30));
                db.start_run_with_lease(
                    "run-newer-owner",
                    &repo_id_srv,
                    Path::new("/tmp/newer"),
                    "newer-tok",
                    &exp2,
                    now,
                )
                .unwrap();
                fs::write(&summary_srv, &newer_srv).unwrap();

                send_mock_http(
                    &mut s,
                    200,
                    &json!({
                        "status": "completed",
                        "output": [{
                            "type": "function_call",
                            "call_id": "fc_fin",
                            "name": "finish_consolidation",
                            "arguments": json!({
                                "summary": "Stale finish",
                                "no_changes_scopes": ["global"]
                            }).to_string()
                        }],
                        "usage": {"input_tokens": 10, "output_tokens": 5}
                    })
                    .to_string(),
                );
            }
        }
    });

    let err = run_phase2_inner(&ctx, run_id, false)
        .expect_err("stale Phase 2 run must fail after losing lease");
    let _ = std::net::TcpStream::connect(("127.0.0.1", port)).map(|mut s| {
        let _ = std::io::Write::write_all(&mut s, b"GET /__stop HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
    });
    let _ = handle.join();

    assert!(
        err.to_string().contains("lease"),
        "expected lease loss error, got: {err:#}"
    );
    assert_eq!(
        fs::read_to_string(&global_summary_path).unwrap(),
        newer_owner_summary,
        "stale Phase 2 run MUST NOT roll back its pre-Phase-2 snapshot over a newer lease owner's summary!"
    );
}
