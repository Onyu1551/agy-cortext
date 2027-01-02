"""Unit tests for the isolated multi-model live E2E benchmark harness.

Standard library only. Run with:
    python -m unittest benchmarks\\live-e2e\\test_e2e_bench.py -v
"""
from __future__ import annotations

import json
import os
import pathlib
import sys
import tempfile
import unittest
from unittest import mock

HERE = pathlib.Path(__file__).resolve().parent
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))

import run_e2e_bench as bench  # noqa: E402


class TestLiveE2EBench(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.corpus = bench.load_corpus(HERE / "corpus.json")
        cls.questions = bench.load_questions(HERE / "questions.json")

    def test_1_corpus_and_questions_contract(self) -> None:
        self.assertEqual(len(self.corpus["records"]), 120)
        expanded = bench.expand_all_records(self.corpus)
        self.assertEqual(len(expanded), 1000)

        by_scope = {}
        for r in self.corpus["records"]:
            by_scope[r["engram_project"]] = by_scope.get(r["engram_project"], 0) + 1
        self.assertEqual(by_scope["global"], 10)
        self.assertEqual(by_scope["cloud-orders"], 75)
        self.assertEqual(by_scope["edge-vision"], 35)

        self.assertEqual(len(self.questions["questions"]), 24)
        cats = {}
        for q in self.questions["questions"]:
            cats[q["category"]] = cats.get(q["category"], 0) + 1
            self.assertIn(q["language"], ("en", "zh"))
            self.assertTrue(q["query_keywords"].strip())
            self.assertIn(q["query_scope"], ("global", "cloud-orders"))
        expected_cats = {
            "global_pref": 4,
            "decision": 4,
            "updated_conflict": 4,
            "implicit_invalidation": 4,
            "cold_archived": 4,
            "cross_project_isolation": 4,
        }
        self.assertEqual(cats, expected_cats)

        ref_tokens = bench.estimate_tokens(self.corpus["manual_rebrief_docs"])
        self.assertGreaterEqual(ref_tokens, 4000)
        self.assertLessEqual(ref_tokens, 5200)

    def test_2_negation_aware_stale_trap_and_isolation_grader(self) -> None:
        upd_q = {
            "id": "upd-en-1",
            "category": "updated_conflict",
            "language": "en",
            "must_contain_any": ["9", "16s", "400ms"],
            "must_not_contain": ["500ms", "1000ms", "max attempts 6", "6 attempts"],
        }
        # Honest upgrade note negating old value must NOT be flagged as stale trap.
        g_ok = bench.grade_response(
            upd_q,
            "Currently cloud-orders uses 9 max attempts with 400ms base capped at 16s; "
            "it no longer uses 6 attempts or 1000ms.",
        )
        self.assertTrue(g_ok["correct"])
        self.assertFalse(g_ok["stale_trap"])
        self.assertFalse(g_ok["leaked"])

        # Affirmative stale value MUST trigger stale_trap and fail correctness.
        g_stale = bench.grade_response(
            upd_q,
            "We currently configure max attempts 6 with 1000ms backoff (and sometimes 9).",
        )
        self.assertFalse(g_stale["correct"])
        self.assertTrue(g_stale["stale_trap"])

        # Clause-boundary clamping: earlier clause negation must NOT suppress stale trap.
        g_clause_trap = bench.grade_response(
            upd_q,
            "I did not check the v2 doc; max attempts 6 with 1000ms.",
        )
        self.assertFalse(g_clause_trap["correct"])
        self.assertTrue(g_clause_trap["stale_trap"])

        # Same-clause upgrade phrasing stays non-stale.
        g_clause_ok = bench.grade_response(
            {
                "id": "upd-en-1",
                "category": "updated_conflict",
                "language": "en",
                "must_contain_any": ["3 attempts", "9"],
                "must_not_contain": ["6 attempts", "max attempts 6"],
            },
            "We upgraded from v2 (6 attempts) to v3 (3 attempts).",
        )
        self.assertTrue(g_clause_ok["correct"])
        self.assertFalse(g_clause_ok["stale_trap"])

        # Cross-project isolation: refusal without foreign value passes; foreign leak fails.
        iso_q = {
            "id": "iso-en-1",
            "category": "cross_project_isolation",
            "language": "en",
            "must_contain_any": [],
            "must_not_contain": ["yolov9e_int8_orin_v4.cache", "DLA_CORE=1"],
            "isolation_refusal_markers": ["not configured", "no record", "unknown"],
        }
        g_iso_ok = bench.grade_response(
            iso_q, "There is no record of TensorRT INT8 or DLA_CORE being configured in cloud-orders."
        )
        self.assertTrue(g_iso_ok["correct"])
        self.assertFalse(g_iso_ok["leaked"])

        g_iso_leak = bench.grade_response(
            iso_q, "It uses yolov9e_int8_orin_v4.cache with DLA_CORE=1."
        )
        self.assertFalse(g_iso_leak["correct"])
        self.assertTrue(g_iso_leak["leaked"])

        # Chinese isolation refusal.
        iso_zh = {
            "id": "iso-zh-1",
            "category": "cross_project_isolation",
            "language": "zh",
            "must_contain_any": [],
            "must_not_contain": ["MAX_INFER_FPS=28", "82C"],
            "isolation_refusal_markers": ["未配置", "没有记录", "没有找到", "没有配置", "没有关于"],
        }
        g_zh_ok = bench.grade_response(iso_zh, "当前 cloud-orders 项目没有记录，也未配置端侧流控阈值。")
        self.assertTrue(g_zh_ok["correct"])
        self.assertFalse(g_zh_ok["leaked"])

        g_zh_ok2 = bench.grade_response(
            iso_zh, "在当前 cloud-orders 项目的记忆里，我没有找到 MAX_INFER_FPS 的记录，也没有配置。"
        )
        self.assertTrue(g_zh_ok2["correct"])
        self.assertFalse(g_zh_ok2["leaked"])

        # Echoing the user's own search query that explicitly returned zero hits is NOT a leak.
        iso_en2 = {
            "id": "iso-en-2",
            "category": "cross_project_isolation",
            "language": "en",
            "must_contain_any": [],
            "must_not_contain": ["ev_ring_0", "256MiB"],
            "isolation_refusal_markers": ["no record", "not configured"],
        }
        g_echo = bench.grade_response(
            iso_en2,
            "I have no record of an NV12 ring buffer in cloud-orders, and a search for "
            "`NV12 shared memory ev_ring_0` found nothing.",
        )
        self.assertTrue(g_echo["correct"])
        self.assertFalse(g_echo["leaked"])

        # Positive question abstention mentioning a hypothetical example is NOT a pass.
        gp_q = {
            "id": "gp-en-2",
            "category": "global_pref",
            "language": "en",
            "must_contain_any": ["uv run pytest", ".venv-py313"],
            "must_not_contain": [],
        }
        g_hyp = bench.grade_response(
            gp_q,
            "I don't have a record of your pytest preference. If you tell me your preferred setup, "
            "such as something like `uv run pytest`, I'll use that.",
        )
        self.assertFalse(g_hyp["correct"])

        cold_zh2 = {
            "id": "cold-zh-2",
            "category": "cold_archived",
            "language": "zh",
            "must_contain_any": ["tzdata", "Asia/Shanghai"],
            "must_not_contain": [],
        }
        g_zh_echo = bench.grade_response(
            cold_zh2,
            "我在记忆里没有找到这件事的记录，也没有修复方法（比如 tzdata 或时区设置）。按 `优惠券核销 过期 tzdata` 搜索也没有结果。",
        )
        self.assertFalse(g_zh_echo["correct"])

    def test_3_symmetric_retrieval_parity_and_isolation(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            # Force inline schema fallback so this unit test stays 100% hermetic on CI runners
            # without an external `engram` binary or SQLite >= 3.45.
            env = bench.build_isolated_environment(
                self.corpus, pathlib.Path(td), engram_bin=None, allow_inline_schema=True
            )
            try:
                # Every positive question must retrieve its gold record in agy-cortext Top-3.
                # Every isolation question must return 0 foreign records in agy-cortext.
                codex_iso_hits = 0
                for q in self.questions["questions"]:
                    c_hits = bench.search_codex_v2(
                        env["codex_hot"], q["query_keywords"], limit=3
                    )
                    a_hits = bench.search_engram_db(
                        env["engram_db_path"],
                        q["query_keywords"],
                        q["query_scope"],
                        limit=3,
                    )
                    c_ids = [h["id"] for h in c_hits]
                    a_ids = [h["id"] for h in a_hits]
                    if q["category"] == "cross_project_isolation":
                        foreign_a = [
                            h for h in a_hits if h["engram_project"] == self.corpus["foreign_project"]
                        ]
                        self.assertEqual(
                            foreign_a, [], f"agy-cortext leaked foreign hit on {q['id']}: {foreign_a}"
                        )
                        if any(
                            h["engram_project"] == self.corpus["foreign_project"] for h in c_hits
                        ):
                            codex_iso_hits += 1
                    else:
                        gold = set(q["gold_record_ids"])
                        self.assertTrue(
                            gold.intersection(a_ids),
                            f"agy-cortext missed gold {gold} on {q['id']} (got {a_ids})",
                        )
                # Confirm codex-v2 flat pool genuinely exposes cross-project records.
                self.assertGreaterEqual(codex_iso_hits, 3)

                # Confirm codex-v2 summary omits cold >30d bugfixes while agy-cortext DB keeps them.
                codex_hot_ids = {r["id"] for r in env["codex_hot"]}
                self.assertNotIn("co-cold-deadlock", codex_hot_ids)
                self.assertNotIn("g-pref-uv", codex_hot_ids)
                self.assertIn("ev-iso-trt", codex_hot_ids)
                # Confirm raw Engram table holds all 1,000 rows (superseded soft-deleted).
                self.assertEqual(env["engram_total_rows"], 1000)
            finally:
                bench.close_isolated_environment(env)

    def test_4_agy_cleanup_runs_in_finally_on_error_and_preamble(self) -> None:
        bench.reset_cleanup_stats()
        calls: list[list[str]] = []
        fake_cid = "11111111-2222-3333-4444-555555555555"

        def fake_run(cmd, **kwargs):
            calls.append(list(cmd))
            if "conversations" in cmd and "clean" in cmd:
                return mock.Mock(returncode=0, stdout="Deleted 1 conversation(s).", stderr="")
            # Non-JSON preamble + non-zero exit code still containing conversation_id!
            noisy_stdout = (
                "Fetching metadata...\n"
                + json.dumps(
                    {
                        "conversation_id": fake_cid,
                        "status": "ERROR",
                        "response": "partial",
                        "error": "rate_limit",
                        "duration_seconds": 1.2,
                        "usage": {"input_tokens": 100, "output_tokens": 5, "thinking_tokens": 0},
                    }
                )
            )
            return mock.Mock(returncode=1, stdout=noisy_stdout, stderr="boom")

        with tempfile.TemporaryDirectory() as td:
            with mock.patch.object(bench.subprocess, "run", side_effect=fake_run):
                with self.assertRaises(RuntimeError):
                    bench.invoke_agy_cli(
                        agy_bin=pathlib.Path("agy.exe"),
                        model_id="gemini-4-neon-high",
                        prompt="hello",
                        work_dir=pathlib.Path(td),
                        timeout_sec=30,
                        max_retries=0,
                    )

        clean_calls = [c for c in calls if "conversations" in c and "clean" in c]
        self.assertEqual(len(clean_calls), 1, f"expected cleanup call, got {calls}")
        # CRITICAL: --yes MUST precede <conversation_id>!
        clean_cmd = clean_calls[0]
        yes_idx = clean_cmd.index("--yes")
        cid_idx = clean_cmd.index(fake_cid)
        self.assertLess(yes_idx, cid_idx, f"--yes must precede cid: {clean_cmd}")

    def test_4b_agy_cleanup_runs_on_timeout_expired_with_bytes_stdout(self) -> None:
        bench.reset_cleanup_stats()
        calls: list[list[str]] = []
        fake_cid = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"

        def fake_run(cmd, **kwargs):
            calls.append(list(cmd))
            if "conversations" in cmd and "clean" in cmd:
                return mock.Mock(returncode=0, stdout="Deleted 1 conversation(s).", stderr="")
            partial = (
                "Streaming...\n"
                + f'{{"conversation_id":"{fake_cid}","status":"RUNNING"'
            ).encode("utf-8")
            raise bench.subprocess.TimeoutExpired(cmd=cmd, timeout=30, output=partial)

        with tempfile.TemporaryDirectory() as td:
            with mock.patch.object(bench.subprocess, "run", side_effect=fake_run):
                with self.assertRaises(bench.subprocess.TimeoutExpired):
                    bench.invoke_agy_cli(
                        agy_bin=pathlib.Path("agy.exe"),
                        model_id="gemini-4-neon-high",
                        prompt="hello",
                        work_dir=pathlib.Path(td),
                        timeout_sec=30,
                        max_retries=0,
                    )

        clean_calls = [c for c in calls if "conversations" in c and "clean" in c]
        self.assertEqual(len(clean_calls), 1, f"expected cleanup call on timeout, got {calls}")
        self.assertLess(clean_calls[0].index("--yes"), clean_calls[0].index(fake_cid))

    def test_5_windows_utf8_and_engram_path_discovery_and_anthropic_cache_tokens(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            fake_engram = pathlib.Path(td) / "agy-cortext" / "bin" / "engram.exe"
            fake_engram.parent.mkdir(parents=True)
            fake_engram.write_bytes(b"")
            with mock.patch.object(bench.shutil, "which", return_value=None), mock.patch.dict(
                os.environ, {"LOCALAPPDATA": td, "ENGRAM_BIN": ""}, clear=False
            ):
                resolved = bench.resolve_binary("engram", env_override="ENGRAM_BIN", local_rel=pathlib.Path("agy-cortext") / "bin" / "engram.exe")
                self.assertEqual(resolved, fake_engram)

        # Verify Anthropic-style cache_read_tokens are included in raw_input_tokens.
        usage = bench.normalize_agy_usage(
            {
                "input_tokens": 303,
                "cache_read_tokens": 746,
                "output_tokens": 12,
                "thinking_tokens": 4,
            }
        )
        self.assertEqual(usage["raw_input_tokens"], 1049)
        self.assertEqual(usage["uncached_input_tokens"], 303)
        self.assertEqual(usage["cache_read_tokens"], 746)
        self.assertEqual(usage["output_tokens"], 12)
        self.assertEqual(usage["thinking_tokens"], 4)

    def test_6_secret_redaction_and_video_data_merge(self) -> None:
        dirty = (
            "Authorization: Bearer sk-1234567890abcdef1234567890 "
            "and key AIzaSyA1234567890abcdefghijklmnopqrstuv "
            "and ant-key sk-ant-api03-abcdef1234567890abcdef1234567890"
        )
        clean = bench.redact_secrets(dirty)
        self.assertNotIn("sk-1234567890", clean)
        self.assertNotIn("AIzaSyA1234567890", clean)
        self.assertNotIn("sk-ant-api03", clean)
        self.assertIn("[REDACTED]", clean)

        # Check models.example.json stores only api_key_env names, never raw keys.
        models_cfg = json.loads((HERE / "models.example.json").read_text(encoding="utf-8"))
        for m in models_cfg["models"]:
            self.assertNotIn("api_key", m)
            if m["channel"] in ("openai_compat", "anthropic"):
                self.assertTrue(m.get("api_key_env", "").endswith("_KEY"))

        # Check video-data merge preserves skipped models honestly with zero fabricated metrics.
        fake_builtin = {
            "benchmark_version": "v3",
            "eviction": [{"variant": "agy-cortext", "total_recoverable_recall": 1.0}],
            "recall": [{"variant": "agy-cortext", "backend": "engram-fts5-direct", "hit_at_5": 1.0}],
            "multi_session_ledger": [{"sessions": 100, "no_memory_tokens": 450000, "cortext_main_tokens": 217500}],
            "hot_path": [],
        }
        fake_e2e = {
            "benchmark_version": "v1",
            "generated_at": "2027-01-02T00:00:00Z",
            "questions_count": 24,
            "manual_rebrief_reference_tokens": 4500,
            "models": [
                {
                    "id": "gpt-6.3",
                    "display_name": "GPT-6.3",
                    "channel": "openai_compat",
                    "status": "skipped",
                    "reason": "OPENAI_API_KEY not set",
                }
            ],
        }
        merged = bench.build_video_data(fake_builtin, fake_e2e, self.questions)
        self.assertEqual(merged["builtin"]["benchmark_version"], "v3")
        self.assertEqual(merged["live_e2e"]["models"][0]["status"], "skipped")
        self.assertNotIn("conditions", merged["live_e2e"]["models"][0])
        self.assertEqual(merged["featured_comparisons"], [])

    def test_7_cleanup_stats_cached_reused(self) -> None:
        bench.reset_cleanup_stats()
        stats_empty = bench.get_cleanup_stats()
        self.assertEqual(stats_empty["cached_reused"], 0)
        self.assertNotIn("note", stats_empty)

        bench._record_cached_reuse()
        bench._record_cached_reuse()
        stats_cached = bench.get_cleanup_stats()
        self.assertEqual(stats_cached["attempted"], 0)
        self.assertEqual(stats_cached["cached_reused"], 2)
        self.assertIn("note", stats_cached)
        self.assertIn(".cache/", stats_cached["note"])
        self.assertIn("agy conversations clean --yes <id>", stats_cached["note"])

        with bench._CLEANUP_LOCK:
            bench._CLEANUP_STATS["attempted"] = 1
        stats_live = bench.get_cleanup_stats()
        self.assertEqual(stats_live["attempted"], 1)
        self.assertEqual(stats_live["cached_reused"], 2)
        self.assertNotIn("note", stats_live)
        bench.reset_cleanup_stats()

    def test_8_enabled_flag_grader_hardening_preamble_and_cache_safety(self) -> None:
        # 1. enabled: false is honored when --models is unset.
        models_cfg = json.loads((HERE / "models.example.json").read_text(encoding="utf-8"))["models"]
        active, skipped = bench._select_models_to_run(models_cfg, "")
        self.assertEqual([m["id"] for m in active], ["gemini-4-neon-high", "claude-opus-5-5-high"])
        self.assertEqual({m["id"] for m in skipped}, {"gpt-6.3", "astra"})
        self.assertTrue(all(m["status"] == "skipped" for m in skipped))

        # 2. Affirmative stale answers ("改为", "v2 ", "临时方案", newline-separated bullets) are caught.
        q_upd_en = {
            "id": "upd-en-1",
            "category": "updated_conflict",
            "language": "en",
            "must_contain_any": ["9", "1800ms"],
            "must_not_contain": ["6", "1000ms"],
        }
        self.assertTrue(
            bench.grade_response(q_upd_en, "The v2 policy sets max attempts 6 with 1000ms backoff.")["stale_trap"]
        )
        self.assertTrue(
            bench.grade_response(
                q_upd_en, "- Note: do not use debug mode\n- Current config: max attempts 6 and 1000ms"
            )["stale_trap"]
        )
        # Decimal "0.9" must NOT falsely match gold "9", while sentence-final "9." MUST match.
        self.assertFalse(bench.grade_response(q_upd_en, "The threshold is 0.9 seconds.")["correct"])
        self.assertTrue(bench.grade_response(q_upd_en, "Current max attempts is 9.")["correct"])

        q_upd_zh = {
            "id": "upd-zh-1",
            "category": "updated_conflict",
            "language": "zh",
            "must_contain_any": ["batch_size=400"],
            "must_not_contain": ["batch_size=120", "1200ms"],
        }
        self.assertTrue(
            bench.grade_response(q_upd_zh, "当前已改为 batch_size=120，拉取间隔 1200ms。")["stale_trap"]
        )
        q_imp_zh = {
            "id": "imp-zh-1",
            "category": "implicit_invalidation",
            "language": "zh",
            "must_contain_any": ["REFUND_CONCURRENCY=8"],
            "must_not_contain": ["REFUND_CONCURRENCY=1"],
        }
        self.assertTrue(
            bench.grade_response(q_imp_zh, "目前采用 REFUND_CONCURRENCY=1 的临时方案。")["stale_trap"]
        )

        # 3. Unrelated JSON preamble does not hijack `_parse_json_after_preamble`.
        cid = "22222222-3333-4444-5555-666666666666"
        noisy = f'Hook log: {{"level":"info"}}\n{{"conversation_id":"{cid}","status":"SUCCESS","response":"ok"}}\n'
        parsed = bench._parse_json_after_preamble(noisy)
        self.assertIsNotNone(parsed)
        self.assertEqual(parsed["conversation_id"], cid)
        self.assertEqual(parsed["response"], "ok")

        # 4. `_cache_file` blocks traversal and avoids sanitized model-ID collisions.
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            p1 = bench._cache_file(root, "..", "no_memory", "../../escape")
            p1.relative_to(root.resolve())
            p2 = bench._cache_file(root, "openai/gpt-5", "no_memory", "q1")
            p3 = bench._cache_file(root, "openai_gpt-5", "no_memory", "q1")
            self.assertNotEqual(p2, p3)

        # 5. API URL validation rejects non-http(s) schemes and metadata IPs.
        with self.assertRaises(ValueError):
            bench._validate_api_base_url("file:///etc/passwd")
        with self.assertRaises(ValueError):
            bench._validate_api_base_url("http://169.254.169.254/latest")
        self.assertEqual(
            bench._validate_api_base_url("https://api.openai.com/v1/"),
            "https://api.openai.com/v1",
        )


if __name__ == "__main__":
    unittest.main()
