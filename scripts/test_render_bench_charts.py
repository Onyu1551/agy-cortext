"""Unit tests for scripts/render_bench_charts.py (pure Python 3 stdlib)."""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path

SCRIPTS_DIR = Path(__file__).resolve().parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))


def _make_builtin_fixture() -> dict:
    return {
        "benchmark_version": "v3",
        "dataset_name": "builtin",
        "generated_at": "2027-01-02T05:00:00+00:00",
        "token_mode": "estimated_offline",
        "no_memory_reread_tokens": 4500,
        "recall": [
            {
                "variant": "no-memory",
                "backend": "none",
                "hit_at_5": 0.0,
                "cold_archived_hit_at_5": 0.0,
                "short_cjk_hit_at_5": 0.0,
                "cross_project_leakage": 0.0,
            },
            {
                "variant": "codex-v2",
                "backend": "hot-markdown-scan",
                "hit_at_5": 0.7352941176470589,
                "cold_archived_hit_at_5": 0.0,
                "short_cjk_hit_at_5": 0.8333333333333334,
                "cross_project_leakage": 1.0,
            },
            {
                "variant": "engram-trigram-raw",
                "backend": "engram-fts5-trigram-only",
                "hit_at_5": 0.8235294117647058,
                "cold_archived_hit_at_5": 1.0,
                "short_cjk_hit_at_5": 0.0,
                "cross_project_leakage": 0.0,
            },
            {
                "variant": "agy-memory-v0.2",
                "backend": "engram-ui-full-scan",
                "hit_at_5": 1.0,
                "cold_archived_hit_at_5": 1.0,
                "short_cjk_hit_at_5": 1.0,
                "cross_project_leakage": 0.0,
            },
            {
                "variant": "agy-cortext",
                "backend": "engram-fts5-direct",
                "hit_at_5": 1.0,
                "cold_archived_hit_at_5": 1.0,
                "short_cjk_hit_at_5": 1.0,
                "cross_project_leakage": 0.0,
            },
            {
                "variant": "agy-cortext",
                "backend": "engram-mcp-warm",
                "hit_at_5": 0.99,
                "cold_archived_hit_at_5": 0.99,
                "short_cjk_hit_at_5": 0.99,
                "cross_project_leakage": 0.0,
            },
        ],
        "scale_latency": [
            {
                "variant": "agy-cortext",
                "backend": "engram-fts5-direct",
                "db_rows": 10000,
                "query_count": 120,
                "hit_at_5": 1.0,
                "latency": {"samples": 120, "p50_ms": 0.1839, "p95_ms": 1.9016},
            }
        ],
        "token_ledger": [
            {
                "variant": "no-memory",
                "consolidation_total_tokens": 0,
                "session_start_tokens": 4500,
                "break_even_sessions_vs_no_memory": None,
            },
            {
                "variant": "codex-v2",
                "consolidation_total_tokens": 8915,
                "session_start_tokens": 2114,
                "break_even_sessions_vs_no_memory": 3.8311,
            },
            {
                "variant": "agy-cortext",
                "consolidation_total_tokens": 12200,
                "session_start_tokens": 1984,
                "break_even_sessions_vs_no_memory": 5.2473,
            },
            {
                "variant": "agy-cortext-gateway-patch",
                "consolidation_total_tokens": 10734,
                "session_start_tokens": 1984,
                "break_even_sessions_vs_no_memory": 4.6168,
            },
        ],
        "multi_session_ledger": [
            {
                "sessions": 1,
                "consolidation_cycles": 0,
                "no_memory_tokens": 4500,
                "codex_v2_main_tokens": 2173,
                "codex_v2_all_in_tokens": 2173,
                "cortext_main_tokens": 2175,
                "cortext_gateway_all_in_tokens": 2175,
                "cortext_native_all_in_tokens": 2175,
            },
            {
                "sessions": 10,
                "consolidation_cycles": 2,
                "no_memory_tokens": 45000,
                "codex_v2_main_tokens": 21730,
                "codex_v2_all_in_tokens": 39560,
                "cortext_main_tokens": 21750,
                "cortext_gateway_all_in_tokens": 43218,
                "cortext_native_all_in_tokens": 46150,
            },
            {
                "sessions": 30,
                "consolidation_cycles": 6,
                "no_memory_tokens": 135000,
                "codex_v2_main_tokens": 65190,
                "codex_v2_all_in_tokens": 118680,
                "cortext_main_tokens": 65250,
                "cortext_gateway_all_in_tokens": 129654,
                "cortext_native_all_in_tokens": 138450,
            },
            {
                "sessions": 100,
                "consolidation_cycles": 20,
                "no_memory_tokens": 450000,
                "codex_v2_main_tokens": 217300,
                "codex_v2_all_in_tokens": 395600,
                "cortext_main_tokens": 217500,
                "cortext_gateway_all_in_tokens": 432180,
                "cortext_native_all_in_tokens": 461500,
            },
        ],
        "hot_path": [
            {
                "benchmark": "post_tool_use",
                "variant": "agy-memory-v0.2",
                "rows_scanned": 1,
                "latency": {"p50_ms": 0.0478},
                "speedup_vs_baseline": None,
            },
            {
                "benchmark": "post_tool_use",
                "variant": "agy-cortext",
                "rows_scanned": 1,
                "latency": {"p50_ms": 0.0207},
                "speedup_vs_baseline": 2.3092,
            },
            {
                "benchmark": "rollout_head_scan",
                "variant": "agy-memory-v0.2",
                "detail": "64 files, 372864 B full read",
                "rows_scanned": 64,
                "latency": {"p50_ms": 2.9233},
                "speedup_vs_baseline": None,
            },
            {
                "benchmark": "rollout_head_scan",
                "variant": "agy-cortext",
                "detail": "64 files, 65536 B head read (1024 B cap)",
                "rows_scanned": 64,
                "latency": {"p50_ms": 1.0316},
                "speedup_vs_baseline": 2.8338,
            },
            {
                "benchmark": "ui_search_short_cjk_10000",
                "variant": "agy-memory-v0.2",
                "rows_scanned": 10000,
                "latency": {"p50_ms": 12.894},
                "speedup_vs_baseline": None,
            },
            {
                "benchmark": "ui_search_short_cjk_10000",
                "variant": "agy-cortext",
                "rows_scanned": 3,
                "latency": {"p50_ms": 10.3242},
                "speedup_vs_baseline": 1.2489,
            },
        ],
    }


def _make_model(
    model_id: str,
    display_name: str,
    status: str = "completed",
    harness_base: int = 557,
    nm_delta: float = 88.0,
    cv_acc: float = 0.625,
    cv_leak: float = 0.0,
    cv_exp: float = 1.0,
    cv_delta: float = 3498.0,
    ac_acc: float = 1.0,
    ac_delta: float = 2040.0,
    cache_samples: list[int] | None = None,
) -> dict:
    nm_samples = [{"cache_read_tokens": v} for v in (cache_samples or [0] * 24)]
    return {
        "id": model_id,
        "display_name": display_name,
        "channel": "agy_cli",
        "status": status,
        "harness_base_tokens": harness_base,
        "conditions": {
            "no_memory": {
                "count": 24,
                "accuracy": 0.1667,
                "stale_trap_rate": 0.0,
                "cross_project_leakage": 0.0,
                "prompt_foreign_exposure": 0.0,
                "avg_delta_context_tokens": nm_delta,
                "avg_prompt_estimated_tokens": 120.2,
                "samples": nm_samples,
            },
            "codex_v2": {
                "count": 24,
                "accuracy": cv_acc,
                "stale_trap_rate": 0.0,
                "cross_project_leakage": cv_leak,
                "prompt_foreign_exposure": cv_exp,
                "avg_delta_context_tokens": cv_delta,
                "avg_prompt_estimated_tokens": 3245.6,
                "samples": [{"cache_read_tokens": 0}] * 24,
            },
            "agy_cortext": {
                "count": 24,
                "accuracy": ac_acc,
                "stale_trap_rate": 0.0,
                "cross_project_leakage": 0.0,
                "prompt_foreign_exposure": 0.0,
                "avg_delta_context_tokens": ac_delta,
                "avg_prompt_estimated_tokens": 2049.4,
                "samples": [{"cache_read_tokens": 0}] * 24,
            },
        },
    }


def _svg_text(path: Path) -> str:
    root = ET.parse(path).getroot()
    return " ".join(t.strip() for t in root.itertext() if t and t.strip())


class RenderBenchChartsTest(unittest.TestCase):
    def _write_inputs(self, tmp: Path, builtin: dict, live: dict) -> tuple[Path, Path, Path]:
        builtin_path = tmp / "builtin.json"
        live_path = tmp / "live-e2e-report.json"
        out_dir = tmp / "out"
        builtin_path.write_text(json.dumps(builtin, ensure_ascii=False), encoding="utf-8")
        live_path.write_text(json.dumps(live, ensure_ascii=False), encoding="utf-8")
        return builtin_path, live_path, out_dir

    def test_renders_three_valid_xml_svgs_bound_to_json_numbers(self) -> None:
        from render_bench_charts import render_all_charts

        live = {
            "benchmark_version": "v1",
            "questions_count": 24,
            "manual_rebrief_reference_tokens": 4460,
            "models": [
                _make_model("gemini-4-neon-high", "Gemini Neon (High)"),
                _make_model(
                    "claude-opus-5-5-high",
                    "Claude Opus 5.5 (High)",
                    harness_base=1060,
                    nm_delta=792.7,
                    cv_acc=0.4583,
                    cv_leak=1.0,
                    cv_exp=1.0,
                    cv_delta=5351.1,
                    ac_acc=1.0,
                    ac_delta=3142.1,
                    cache_samples=[785] * 14 + [1570] * 9 + [2900],
                ),
            ],
        }
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            b_path, l_path, out_dir = self._write_inputs(tmp, _make_builtin_fixture(), live)
            paths = render_all_charts(b_path, l_path, out_dir)
            self.assertEqual(len(paths), 3)
            names = {p.name for p in paths}
            self.assertEqual(
                names,
                {"token-savings.svg", "recall-and-isolation.svg", "multi-model-e2e.svg"},
            )

            token_text = _svg_text(out_dir / "token-savings.svg")
            for expected in ("4,500", "217,500", "450,000", "432,180", "461,500", "-51.7%", "4.6"):
                self.assertIn(expected, token_text)

            recall_text = _svg_text(out_dir / "recall-and-isolation.svg")
            for expected in (
                "73.5%",
                "82.4%",
                "83.3%",
                "100.0%",
                "0.0%",
                "2.31",
                "2.83",
                "1.25",
                "0.184 ms",
                "10,000",
                "3 rows returned vs 10,000 in RAM",
            ):
                self.assertIn(expected, recall_text)
            self.assertNotIn("rows scanned", recall_text)

            # Verify token-savings highlight pill renders after all bars and does not clip next bar.
            ts_elems = list(ET.parse(out_dir / "token-savings.svg").getroot().iter())
            bar_indices = [
                i
                for i, el in enumerate(ts_elems)
                if el.tag.endswith("rect") and el.attrib.get("class") == "bench-bar"
            ]
            pill_indices = [
                i
                for i, el in enumerate(ts_elems)
                if el.tag.endswith("rect") and el.attrib.get("class") == "highlight-pill"
            ]
            self.assertEqual(len(pill_indices), 1)
            self.assertGreater(pill_indices[0], max(bar_indices))
            pill_el = ts_elems[pill_indices[0]]
            pill_right = float(pill_el.attrib["x"]) + float(pill_el.attrib["width"])
            next_bar_el = ts_elems[bar_indices[-1]]
            next_bar_left = float(next_bar_el.attrib["x"])
            self.assertLess(pill_right + 0.5, next_bar_left)

            e2e_text = _svg_text(out_dir / "multi-model-e2e.svg")
            for expected in (
                "Gemini Neon (High)",
                "Claude Opus 5.5 (High)",
                "62.5%",
                "45.8%",
                "100.0%",
                "4,460",
                "2,040",
                "3,498",
                "5,351",
                "3,142",
                "10/24",
                "1570",
                "2900",
            ):
                self.assertIn(expected, e2e_text)

    def test_excludes_skipped_models_from_multi_model_chart(self) -> None:
        from render_bench_charts import render_all_charts

        live_mixed = {
            "benchmark_version": "v1",
            "questions_count": 24,
            "manual_rebrief_reference_tokens": 4460,
            "models": [
                _make_model("gemini-4-neon-high", "Gemini Neon (High)", status="completed"),
                _make_model("gpt-6-3", "GPT-6.3 (Skipped)", status="skipped"),
                _make_model("astra", "Astra Preview", status="error"),
            ],
        }
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            b_path, l_path, out_dir = self._write_inputs(tmp, _make_builtin_fixture(), live_mixed)
            render_all_charts(b_path, l_path, out_dir)
            text = _svg_text(out_dir / "multi-model-e2e.svg")
            self.assertIn("Gemini Neon (High)", text)
            self.assertIn("62.5%", text)
            self.assertNotIn("GPT-6.3 (Skipped)", text)
            self.assertNotIn("Astra Preview", text)

        live_all_skipped = {
            "benchmark_version": "v1",
            "questions_count": 24,
            "manual_rebrief_reference_tokens": 4460,
            "models": [
                _make_model("gpt-6-3", "GPT-6.3 (Skipped)", status="skipped"),
            ],
        }
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            b_path, l_path, out_dir = self._write_inputs(
                tmp, _make_builtin_fixture(), live_all_skipped
            )
            render_all_charts(b_path, l_path, out_dir)
            e2e_svg = out_dir / "multi-model-e2e.svg"
            root = ET.parse(e2e_svg).getroot()
            text = " ".join(t.strip() for t in root.itertext() if t and t.strip())
            self.assertIn("No completed live model runs yet", text)
            self.assertNotIn("GPT-6.3 (Skipped)", text)
            # Zero data bars drawn in fallback notice card.
            data_bars = [
                el
                for el in root.iter()
                if el.tag.endswith("rect") and el.attrib.get("class") == "bench-bar"
            ]
            self.assertEqual(data_bars, [])

    def test_escapes_xml_special_chars_and_handles_cjk_labels(self) -> None:
        from render_bench_charts import render_all_charts

        weird_name = '模型 <A> & "B" 测试版'
        live = {
            "benchmark_version": "v1",
            "questions_count": 24,
            "manual_rebrief_reference_tokens": 4460,
            "models": [
                _make_model("weird-model", weird_name, status="completed"),
            ],
        }
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            b_path, l_path, out_dir = self._write_inputs(tmp, _make_builtin_fixture(), live)
            paths = render_all_charts(b_path, l_path, out_dir)
            for p in paths:
                ET.parse(p)
            text = _svg_text(out_dir / "multi-model-e2e.svg")
            self.assertIn(weird_name, text)

    def test_handles_null_optional_metrics_nan_control_chars_and_normal_caching(self) -> None:
        from render_bench_charts import (
            _detect_cache_anomaly,
            render_all_charts,
            render_recall_and_isolation_svg,
            render_token_savings_svg,
        )

        # 1. Null Option<f64> fields (`break_even_sessions_vs_no_memory`, `speedup_vs_baseline`)
        #    and NaN ratios must never crash or fabricate 100.0%.
        builtin = _make_builtin_fixture()
        for row in builtin["token_ledger"]:
            row["break_even_sessions_vs_no_memory"] = None
        for row in builtin["hot_path"]:
            row["speedup_vs_baseline"] = None
        builtin["recall"][0]["hit_at_5"] = float("nan")

        ts_svg = render_token_savings_svg(builtin)
        ri_svg = render_recall_and_isolation_svg(builtin)
        ET.fromstring(ts_svg)
        ET.fromstring(ri_svg)
        self.assertIn("n/a", ts_svg)
        self.assertIn("n/a", ri_svg)

        # 2. Normal prompt caching (avg_delta_context_tokens == avg_prompt_estimated_tokens)
        #    must NOT be flagged as a CLI cache anomaly.
        normal_cached_model = _make_model(
            "openai-normal",
            "Model\x1b[31m Red",
            nm_delta=120.0,
            cache_samples=[0] + [96] * 23,
        )
        self.assertIsNone(_detect_cache_anomaly(normal_cached_model))

        # 3. Illegal XML control chars (\x1b) are stripped so output remains well-formed XML.
        live = {
            "benchmark_version": "v1",
            "questions_count": 24,
            "manual_rebrief_reference_tokens": 4460,
            "models": [normal_cached_model],
        }
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            b_path, l_path, out_dir = self._write_inputs(tmp, builtin, live)
            paths = render_all_charts(b_path, l_path, out_dir)
            for p in paths:
                ET.parse(p)


if __name__ == "__main__":
    unittest.main()
