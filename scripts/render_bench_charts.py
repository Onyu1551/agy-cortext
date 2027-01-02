#!/usr/bin/env python3
"""Render publication-grade SVG benchmark charts from verified JSON results.

Uses Python 3 standard library only (zero external dependencies).
Every displayed metric is read verbatim from builtin.json and
live-e2e-report.json; unrun/skipped models are strictly excluded.
"""

from __future__ import annotations

import argparse
import json
import math
import re
from pathlib import Path
from typing import Any
from xml.sax.saxutils import escape as _xml_escape

FONT_FAMILY = (
    "system-ui, -apple-system, 'Segoe UI', 'PingFang SC', 'Microsoft YaHei', sans-serif"
)

# Dark-slate card palette aligned with assets/logo.svg — crisp on both GitHub Light & Dark.
C_BG_TOP = "#0F172A"
C_BG_BOTTOM = "#131C31"
C_PANEL = "#1E293B"
C_BORDER = "#334155"
C_GRID = "#334155"
C_TEXT = "#F8FAFC"
C_TEXT_SOFT = "#E2E8F0"
C_MUTED = "#94A3B8"
C_DIM = "#64748B"

C_NO_MEM = "#64748B"
C_CODEX = "#F59E0B"
C_TRIGRAM = "#A78BFA"
C_CORTEXT = "#22C55E"
C_CYAN = "#38BDF8"
C_INDIGO = "#818CF8"
C_TEAL = "#2DD4BF"
C_DANGER = "#EF4444"
C_DANGER_TEXT = "#FCA5A5"
C_WARN_TEXT = "#FCD34D"
C_OK_TEXT = "#4ADE80"
C_VIOLET_TEXT = "#C4B5FD"

WIDTH = 920


_XML_ILLEGAL_CTRL_RE = re.compile(r"[\x00-\x08\x0b\x0c\x0e-\x1f]")


def esc(value: Any) -> str:
    """Escape text and attribute values for strict XML 1.0 safety."""
    cleaned = _XML_ILLEGAL_CTRL_RE.sub("", str(value))
    return _xml_escape(cleaned, {'"': "&quot;", "'": "&apos;"})


def _safe_float(value: Any, default: float = 0.0) -> float:
    if value is None:
        return default
    try:
        v = float(value)
    except (TypeError, ValueError):
        return default
    return v if math.isfinite(v) else default


def _clamp_ratio(value: Any) -> float:
    v = _safe_float(value, 0.0)
    if v <= 0.0:
        return 0.0
    if v >= 1.0:
        return 1.0
    return v


def _fmt_opt_float(value: Any, fmt: str = "{:.1f}", suffix: str = "") -> str:
    if value is None:
        return "n/a"
    try:
        v = float(value)
    except (TypeError, ValueError):
        return "n/a"
    if not math.isfinite(v):
        return "n/a"
    return fmt.format(v) + suffix


def _truncate_text(text: str, max_len: int) -> str:
    if len(text) <= max_len:
        return text
    return text[: max_len - 1].rstrip() + "…"


def nice_ceil(value: float, steps: int = 5) -> float:
    """Round value up to a clean chart axis maximum divisible by `steps`."""
    v = _safe_float(value, 0.0)
    if v <= 0:
        return float(steps)
    raw_step = v / steps
    exp = math.floor(math.log10(raw_step))
    mag = 10.0**exp
    norm = raw_step / mag
    for nice in (1.0, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 7.5, 10.0):
        if norm <= nice + 1e-9:
            return nice * mag * steps
    return 10.0 * mag * steps


def fmt_int(value: float) -> str:
    return f"{round(_safe_float(value, 0.0)):,}"


def fmt_pct(ratio: float) -> str:
    if ratio is None or not math.isfinite(float(ratio)):
        return "n/a"
    return f"{float(ratio) * 100.0:.1f}%"


def fmt_signed_pct(delta_ratio: float) -> str:
    v = _safe_float(delta_ratio, 0.0)
    pct = v * 100.0
    if abs(pct) < 0.05:
        return "0.0%"
    return f"{pct:+.1f}%"


def fmt_tokens_axis(value: float) -> str:
    v = _safe_float(value, 0.0)
    if v <= 0:
        return "0"
    if v >= 1000:
        k = v / 1000.0
        if abs(k - round(k)) < 1e-6:
            return f"{int(round(k))}k"
        return f"{k:.1f}k"
    return str(int(round(v)))


def fmt_tokens_bar(value: float) -> str:
    v = _safe_float(value, 0.0)
    if v < 1000:
        return str(int(round(v)))
    return f"{v / 1000.0:.1f}k"


def fmt_ms(value: float) -> str:
    v = _safe_float(value, 0.0)
    if v < 1.0:
        return f"{v:.3f}"
    return f"{v:.2f}"


def _svg_open(height: int, title: str, desc: str, grad_prefix: str) -> list[str]:
    return [
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {WIDTH} {height}" '
        f'width="{WIDTH}" height="{height}" role="img" '
        f'aria-labelledby="{grad_prefix}-title {grad_prefix}-desc">',
        f"  <title id=\"{grad_prefix}-title\">{esc(title)}</title>",
        f"  <desc id=\"{grad_prefix}-desc\">{esc(desc)}</desc>",
        "  <defs>",
        f'    <linearGradient id="{grad_prefix}-bg" x1="0" y1="0" x2="0" y2="1">',
        f'      <stop offset="0%" stop-color="{C_BG_TOP}"/>',
        f'      <stop offset="100%" stop-color="{C_BG_BOTTOM}"/>',
        "    </linearGradient>",
        f'    <linearGradient id="{grad_prefix}-accent" x1="0" y1="0" x2="1" y2="0">',
        f'      <stop offset="0%" stop-color="{C_CYAN}"/>',
        f'      <stop offset="52%" stop-color="{C_INDIGO}"/>',
        f'      <stop offset="100%" stop-color="{C_TEAL}"/>',
        "    </linearGradient>",
        f'    <linearGradient id="{grad_prefix}-cortext" x1="0" y1="0" x2="0" y2="1">',
        '      <stop offset="0%" stop-color="#34D399"/>',
        '      <stop offset="100%" stop-color="#16A34A"/>',
        "    </linearGradient>",
        f'    <linearGradient id="{grad_prefix}-cortext-h" x1="0" y1="0" x2="1" y2="0">',
        '      <stop offset="0%" stop-color="#16A34A"/>',
        '      <stop offset="100%" stop-color="#34D399"/>',
        "    </linearGradient>",
        f'    <linearGradient id="{grad_prefix}-glow" x1="0" y1="0" x2="1" y2="1">',
        f'      <stop offset="0%" stop-color="{C_CYAN}" stop-opacity="0.09"/>',
        f'      <stop offset="55%" stop-color="{C_CYAN}" stop-opacity="0"/>',
        "    </linearGradient>",
        f'    <clipPath id="{grad_prefix}-clip">',
        f'      <rect x="0" y="0" width="{WIDTH}" height="{height}" rx="16"/>',
        "    </clipPath>",
        "  </defs>",
        f'  <g clip-path="url(#{grad_prefix}-clip)" font-family="{esc(FONT_FAMILY)}">',
        f'    <rect x="0" y="0" width="{WIDTH}" height="{height}" fill="url(#{grad_prefix}-bg)"/>',
        f'    <rect x="0" y="0" width="{WIDTH}" height="{height}" fill="url(#{grad_prefix}-glow)"/>',
        f'    <rect x="0" y="0" width="{WIDTH}" height="4" fill="url(#{grad_prefix}-accent)"/>',
    ]


def _svg_close(height: int) -> list[str]:
    return [
        "  </g>",
        f'  <rect x="0.5" y="0.5" width="{WIDTH - 1}" height="{height - 1}" '
        f'rx="16" fill="none" stroke="{C_BORDER}" stroke-width="1"/>',
        "</svg>",
        "",
    ]


def _header(
    eyebrow: str,
    title: str,
    subtitle: str,
    badge_text: str,
    badge_bg: str = "#052E16",
    badge_border: str = C_CORTEXT,
    badge_fg: str = C_OK_TEXT,
) -> list[str]:
    return [
        f'    <text x="32" y="27" font-size="10" font-weight="700" '
        f'letter-spacing="1.2" fill="{C_CYAN}">{esc(eyebrow)}</text>',
        f'    <text x="32" y="50" font-size="17" font-weight="700" '
        f'fill="{C_TEXT}">{esc(title)}</text>',
        f'    <text x="32" y="69" font-size="11" fill="{C_MUTED}">{esc(subtitle)}</text>',
        f'    <rect x="734" y="23" width="154" height="30" rx="15" '
        f'fill="{badge_bg}" stroke="{badge_border}" stroke-width="1"/>',
        f'    <text x="811" y="42" text-anchor="middle" font-size="11.5" '
        f'font-weight="700" fill="{badge_fg}">{esc(badge_text)}</text>',
    ]


def _legend(items: list[tuple[str, str, str]], y: int = 92) -> list[str]:
    """Render legend swatches. Each item is (kind, color, label) where kind is 'box' or 'dash'."""
    out: list[str] = []
    x = 32
    for kind, color, label in items:
        if kind == "dash":
            out.append(
                f'    <line x1="{x}" y1="{y - 4}" x2="{x + 16}" y2="{y - 4}" '
                f'stroke="{color}" stroke-width="2" stroke-dasharray="4,2"/>'
            )
            tx = x + 22
        else:
            out.append(
                f'    <rect x="{x}" y="{y - 9}" width="10" height="10" rx="2.5" fill="{color}"/>'
            )
            tx = x + 16
        out.append(
            f'    <text x="{tx}" y="{y}" font-size="10.5" fill="{C_TEXT_SOFT}">{esc(label)}</text>'
        )
        # Approximate visual advance width for Latin + CJK text.
        adv = sum(11.0 if ord(ch) > 127 else 6.1 for ch in label)
        x = tx + int(math.ceil(adv)) + 22
    return out


def _find_recall(builtin: dict[str, Any], variant: str, backend: str | None = None) -> dict[str, Any]:
    for row in builtin["recall"]:
        if row.get("variant") == variant and (backend is None or row.get("backend") == backend):
            return row
    raise KeyError(f"Missing recall row for variant={variant!r} backend={backend!r}")


def _find_token_ledger(builtin: dict[str, Any], variant: str) -> dict[str, Any]:
    for row in builtin["token_ledger"]:
        if row.get("variant") == variant:
            return row
    raise KeyError(f"Missing token_ledger row for variant={variant!r}")


def _find_hot_path_opt(builtin: dict[str, Any], benchmark: str, variant: str) -> dict[str, Any] | None:
    for row in builtin.get("hot_path") or []:
        if row.get("benchmark") == benchmark and row.get("variant") == variant:
            return row
    return None


def _find_best_ui_cjk_scale(builtin: dict[str, Any]) -> tuple[int, dict[str, Any], dict[str, Any]] | None:
    rows = builtin.get("hot_path") or []
    scales: list[int] = []
    for row in rows:
        name = str(row.get("benchmark", ""))
        if name.startswith("ui_search_short_cjk_"):
            suffix = name[len("ui_search_short_cjk_") :]
            if suffix.isdigit():
                scales.append(int(suffix))
    for scale in sorted(set(scales), reverse=True):
        bench = f"ui_search_short_cjk_{scale}"
        base = _find_hot_path_opt(builtin, bench, "agy-memory-v0.2")
        cur = _find_hot_path_opt(builtin, bench, "agy-cortext")
        if base and cur:
            return scale, base, cur
    return None


def _find_best_scale_latency(
    builtin: dict[str, Any], variant: str, backend: str
) -> dict[str, Any] | None:
    matches = [
        row
        for row in (builtin.get("scale_latency") or [])
        if row.get("variant") == variant and row.get("backend") == backend
    ]
    if not matches:
        return None
    matches.sort(key=lambda r: int(r.get("db_rows") or 0), reverse=True)
    return matches[0]


def render_token_savings_svg(builtin: dict[str, Any]) -> str:
    height = 492
    reread = int(round(_safe_float(builtin.get("no_memory_reread_tokens"), 0.0)))
    rows = sorted(builtin.get("multi_session_ledger") or [], key=lambda r: int(r["sessions"]))
    if not rows:
        empty_h = 220
        lines = _svg_open(empty_h, "Token Consumption Across Sessions", "No multi-session ledger rows.", "ts")
        lines += _header(
            "AGY-CORTEXT BENCHMARK · TOKEN SAVINGS",
            "Token Consumption Across Sessions",
            "No multi_session_ledger data present in builtin.json",
            "No Data",
            badge_bg="#1E293B",
            badge_border="#475569",
            badge_fg=C_MUTED,
        )
        lines.append(
            f'    <text x="460" y="150" text-anchor="middle" font-size="14" fill="{C_MUTED}">'
            "No multi-session ledger rows available.</text>"
        )
        lines += _svg_close(empty_h)
        return "\n".join(lines)
    row_max = rows[-1]

    no_mem_last = float(row_max["no_memory_tokens"])
    codex_last = float(row_max["codex_v2_main_tokens"])
    cortext_main_last = float(row_max["cortext_main_tokens"])
    gw_all_last = float(row_max["cortext_gateway_all_in_tokens"])
    nat_all_last = float(row_max["cortext_native_all_in_tokens"])
    main_delta = (cortext_main_last - no_mem_last) / no_mem_last if no_mem_last else 0.0
    gw_delta = (gw_all_last - no_mem_last) / no_mem_last if no_mem_last else 0.0
    nat_delta = (nat_all_last - no_mem_last) / no_mem_last if no_mem_last else 0.0

    gw_ledger = _find_token_ledger(builtin, "agy-cortext-gateway-patch")
    nat_ledger = _find_token_ledger(builtin, "agy-cortext")
    codex_ledger = _find_token_ledger(builtin, "codex-v2")

    title = f"Token Consumption Across Sessions (1 → {int(row_max['sessions'])} Conversations)"
    subtitle = (
        f"Estimated offline tokens · No-memory reread baseline: {fmt_int(reread)} tok/session · "
        "Main-chat vs all-in (consolidation every 5 sessions)"
    )
    badge = f"{fmt_signed_pct(main_delta)} Main Chat"

    lines = _svg_open(
        height,
        title,
        "Grouped bar chart comparing cumulative tokens across session horizons.",
        "ts",
    )
    lines += _header("AGY-CORTEXT BENCHMARK · TOKEN LEDGER", title, subtitle, badge)
    lines += _legend(
        [
            ("box", C_NO_MEM, "No Memory (Manual Reread)"),
            ("box", C_CODEX, "Codex v2 (Main Chat)"),
            ("box", C_CORTEXT, "agy-cortext (Main Chat)"),
            ("box", C_TRIGRAM, "agy-cortext (All-in Gateway Patch)"),
        ],
        y=93,
    )

    # Plot card
    lines.append(
        f'    <rect x="32" y="108" width="856" height="284" rx="12" '
        f'fill="{C_PANEL}" fill-opacity="0.72" stroke="{C_BORDER}" stroke-width="1"/>'
    )
    plot_x, plot_y, plot_w, plot_h = 96, 142, 768, 206
    base_y = plot_y + plot_h

    lines.append(
        f'    <text x="{plot_x}" y="126" font-size="10" fill="{C_DIM}">'
        "Cumulative Tokens (lower is better)</text>"
    )

    max_val = max(
        max(
            float(r["no_memory_tokens"]),
            float(r["codex_v2_main_tokens"]),
            float(r["cortext_main_tokens"]),
            float(r["cortext_gateway_all_in_tokens"]),
        )
        for r in rows
    )
    y_max = nice_ceil(max_val * 1.05, steps=5)

    for i in range(6):
        frac = i / 5.0
        yv = y_max * frac
        yy = base_y - plot_h * frac
        stroke_op = "0.85" if i == 0 else "0.55"
        dash = "" if i == 0 else ' stroke-dasharray="4,4"'
        lines.append(
            f'    <line x1="{plot_x}" y1="{yy:.1f}" x2="{plot_x + plot_w}" y2="{yy:.1f}" '
            f'stroke="{C_GRID}" stroke-opacity="{stroke_op}" stroke-width="1"{dash}/>'
        )
        lines.append(
            f'    <text x="{plot_x - 10}" y="{yy + 3.5:.1f}" text-anchor="end" '
            f'font-size="10" fill="{C_MUTED}">{esc(fmt_tokens_axis(yv))}</text>'
        )

    n_groups = len(rows)
    group_w = plot_w / n_groups
    bar_w, bar_gap = 30.0, 8.0
    total_bars_w = 4 * bar_w + 3 * bar_gap
    if total_bars_w > group_w - 12.0:
        scale = max(0.35, (group_w - 12.0) / total_bars_w)
        bar_w *= scale
        bar_gap *= scale
        total_bars_w = 4 * bar_w + 3 * bar_gap
    series = [
        ("no_memory_tokens", C_NO_MEM, C_TEXT_SOFT),
        ("codex_v2_main_tokens", C_CODEX, C_WARN_TEXT),
        ("cortext_main_tokens", "url(#ts-cortext)", C_OK_TEXT),
        ("cortext_gateway_all_in_tokens", C_TRIGRAM, C_VIOLET_TEXT),
    ]

    deferred_overlays: list[str] = []
    for g_idx, r in enumerate(rows):
        gx = plot_x + g_idx * group_w
        start_x = gx + (group_w - total_bars_w) / 2.0
        sess = int(r["sessions"])
        cycles = int(r["consolidation_cycles"])
        is_last = g_idx == n_groups - 1

        for s_idx, (key, fill, lbl_color) in enumerate(series):
            val = float(r[key])
            bh = 0.0 if val <= 0 else max(3.0, (val / y_max) * plot_h)
            bx = start_x + s_idx * (bar_w + bar_gap)
            by = base_y - bh
            lines.append(
                f'    <rect class="bench-bar" x="{bx:.1f}" y="{by:.1f}" width="{bar_w:.1f}" height="{bh:.1f}" '
                f'rx="3.5" fill="{fill}"/>'
            )
            bcx = bx + bar_w / 2.0
            lines.append(
                f'    <text x="{bcx:.1f}" y="{by - 6:.1f}" text-anchor="middle" '
                f'font-size="9" font-weight="600" fill="{lbl_color}">'
                f"{esc(fmt_tokens_bar(val))}</text>"
            )
            # Defer highlight pill above agy-cortext main-chat bar so bars never paint over it.
            if is_last and key == "cortext_main_tokens":
                pill_w, pill_h = 48.0, 18.0
                pill_x = bcx - pill_w / 2.0
                if s_idx + 1 < len(series):
                    next_bar_x = start_x + (s_idx + 1) * (bar_w + bar_gap)
                    pill_x = min(pill_x, next_bar_x - pill_w - 3.0)
                pill_cx = pill_x + pill_w / 2.0
                pill_y = max(float(plot_y) + 2.0, by - 39.0)
                deferred_overlays.append(
                    f'    <rect class="highlight-pill" x="{pill_x:.1f}" y="{pill_y:.1f}" width="{pill_w:.1f}" '
                    f'height="{pill_h:.1f}" rx="9" fill="#052E16" stroke="{C_CORTEXT}" stroke-width="1"/>'
                )
                deferred_overlays.append(
                    f'    <text x="{pill_cx:.1f}" y="{pill_y + 12.2:.1f}" text-anchor="middle" '
                    f'font-size="9" font-weight="700" fill="{C_OK_TEXT}">'
                    f"{esc(fmt_signed_pct(main_delta))}</text>"
                )

        gcx = gx + group_w / 2.0
        sess_label = "1 Session" if sess == 1 else f"{sess} Sessions"
        cyc_label = "1 cycle" if cycles == 1 else f"{cycles} cycles"
        lines.append(
            f'    <text x="{gcx:.1f}" y="{base_y + 19}" text-anchor="middle" '
            f'font-size="11" font-weight="600" fill="{C_TEXT_SOFT}">{esc(sess_label)}</text>'
        )
        lines.append(
            f'    <text x="{gcx:.1f}" y="{base_y + 34}" text-anchor="middle" '
            f'font-size="9.5" fill="{C_DIM}">{esc(cyc_label)}</text>'
        )

    lines += deferred_overlays

    # Bottom callout pills (exact integer accounting)
    pills = [
        (
            C_CORTEXT,
            f"{int(row_max['sessions'])}-Session Main Chat",
            f"{fmt_int(cortext_main_last)} vs {fmt_int(no_mem_last)} tok ({fmt_signed_pct(main_delta)})",
            C_OK_TEXT,
            f"Codex v2 main: {fmt_int(codex_last)} · start {fmt_int(nat_ledger['session_start_tokens'])} vs {fmt_int(codex_ledger['session_start_tokens'])}",
        ),
        (
            C_TRIGRAM,
            "All-In Gateway Patch (default)",
            f"{fmt_int(gw_all_last)} tok @ {int(row_max['sessions'])} ({fmt_signed_pct(gw_delta)})",
            C_VIOLET_TEXT,
            f"1-cycle break-even: {_fmt_opt_float(gw_ledger.get('break_even_sessions_vs_no_memory'), '{:.1f}', ' sess')} · {fmt_int(gw_ledger['consolidation_total_tokens'])} tok/cycle",
        ),
        (
            C_CODEX,
            "All-In Native (honest disclosure)",
            f"{fmt_int(nat_all_last)} tok @ {int(row_max['sessions'])} ({fmt_signed_pct(nat_delta)})",
            C_WARN_TEXT,
            f"1-cycle break-even: {_fmt_opt_float(nat_ledger.get('break_even_sessions_vs_no_memory'), '{:.1f}', ' sess')} · {fmt_int(nat_ledger['consolidation_total_tokens'])} tok/cycle",
        ),
    ]
    pill_w_card = 277
    pill_gap = 12
    for i, (accent, heading, value, val_color, sub) in enumerate(pills):
        px = 32 + i * (pill_w_card + pill_gap)
        pw = pill_w_card + (1 if i == 1 else 0)
        lines.append(
            f'    <rect x="{px}" y="405" width="{pw}" height="56" rx="10" '
            f'fill="{C_PANEL}" fill-opacity="0.82" stroke="{C_BORDER}" stroke-width="1"/>'
        )
        lines.append(
            f'    <rect x="{px}" y="415" width="3.5" height="36" rx="1.75" fill="{accent}"/>'
        )
        lines.append(
            f'    <text x="{px + 14}" y="422" font-size="9.5" font-weight="600" '
            f'fill="{C_MUTED}">{esc(heading)}</text>'
        )
        lines.append(
            f'    <text x="{px + 14}" y="439" font-size="12" font-weight="700" '
            f'fill="{val_color}">{esc(value)}</text>'
        )
        lines.append(
            f'    <text x="{px + 14}" y="453" font-size="9" fill="{C_DIM}">{esc(sub)}</text>'
        )

    lines.append(
        f'    <text x="32" y="479" font-size="9.5" fill="{C_DIM}">'
        + esc(
            f"Source: benchmarks/results/builtin.json ({builtin.get('benchmark_version', 'v3')}, "
            "estimated_offline) · Consolidation cadence: 1 cycle / 5 sessions (usually low-cost background model)."
        )
        + "</text>"
    )
    lines += _svg_close(height)
    return "\n".join(lines)


def _extract_kib_pair(base_detail: str, cur_detail: str) -> str:
    base_m = re.search(r"(\d+)\s*B\b", base_detail or "")
    cur_m = re.search(r"(\d+)\s*B\b", cur_detail or "")
    if base_m and cur_m:
        cur_kib = int(cur_m.group(1)) / 1024.0
        base_kib = int(base_m.group(1)) / 1024.0
        return f"64 files · {cur_kib:.0f} vs {base_kib:.0f} KiB"
    return "64 files · 1 KiB head read"


def render_recall_and_isolation_svg(builtin: dict[str, Any]) -> str:
    height = 524
    r_none = _find_recall(builtin, "no-memory")
    r_codex = _find_recall(builtin, "codex-v2")
    r_trigram = _find_recall(builtin, "engram-trigram-raw")
    r_cortext = _find_recall(builtin, "agy-cortext", backend="engram-fts5-direct")

    ptu_base = _find_hot_path_opt(builtin, "post_tool_use", "agy-memory-v0.2")
    ptu_cur = _find_hot_path_opt(builtin, "post_tool_use", "agy-cortext")
    rol_base = _find_hot_path_opt(builtin, "rollout_head_scan", "agy-memory-v0.2")
    rol_cur = _find_hot_path_opt(builtin, "rollout_head_scan", "agy-cortext")
    ui_best = _find_best_ui_cjk_scale(builtin)
    fts_best = _find_best_scale_latency(builtin, "agy-cortext", "engram-fts5-direct")

    q_count_builtin = int(r_cortext.get("query_count") or 46)
    title = "1,000-Record Multi-Project Recall, Isolation & Hot-Path Speed"
    subtitle = (
        f"Deterministic bilingual timeline ({q_count_builtin} queries) · "
        "agy-cortext vs Codex v2, Raw Trigram & agy-memory v0.2.0"
    )
    badge = f"{fmt_pct(_clamp_ratio(r_cortext.get('cross_project_leakage', 0.0)))} Leakage"

    lines = _svg_open(
        height,
        title,
        "Recall, isolation, and hot-path latency benchmark comparison.",
        "ri",
    )
    lines += _header("AGY-CORTEXT BENCHMARK · RECALL & ISOLATION", title, subtitle, badge)
    lines += _legend(
        [
            ("box", C_NO_MEM, "No Memory"),
            ("box", C_CODEX, "Codex v2 (flat 30d/64)"),
            ("box", C_TRIGRAM, "Engram Raw Trigram (no LIKE)"),
            ("box", C_CORTEXT, "agy-cortext (v0.3.0)"),
            ("box", C_DANGER, "Leakage Alert"),
        ],
        y=93,
    )

    # Top panel
    lines.append(
        f'    <rect x="32" y="108" width="856" height="268" rx="12" '
        f'fill="{C_PANEL}" fill-opacity="0.72" stroke="{C_BORDER}" stroke-width="1"/>'
    )
    plot_x, plot_y, plot_w, plot_h = 80, 148, 784, 178
    base_y = plot_y + plot_h

    for i in range(5):
        frac = i / 4.0
        yy = base_y - plot_h * frac
        stroke_op = "0.85" if i == 0 else "0.55"
        dash = "" if i == 0 else ' stroke-dasharray="4,4"'
        lines.append(
            f'    <line x1="{plot_x}" y1="{yy:.1f}" x2="{plot_x + plot_w}" y2="{yy:.1f}" '
            f'stroke="{C_GRID}" stroke-opacity="{stroke_op}" stroke-width="1"{dash}/>'
        )
        lines.append(
            f'    <text x="{plot_x - 10}" y="{yy + 3.5:.1f}" text-anchor="end" '
            f'font-size="10" fill="{C_MUTED}">{int(round(frac * 100))}%</text>'
        )

    groups = [
        ("Overall Hit@5", f"{q_count_builtin}-query suite", "hit_at_5", False),
        ("Cold Memory (>30d)", ">30d archived records", "cold_archived_hit_at_5", False),
        ("Short CJK (1–2 Chars)", "LIKE fallback vs trigram", "short_cjk_hit_at_5", False),
        ("Cross-Project Leakage", "Foreign-project exposure", "cross_project_leakage", True),
    ]
    group_w = plot_w / len(groups)
    bar_w, bar_gap = 30.0, 8.0
    total_bars_w = 4 * bar_w + 3 * bar_gap

    # Direction labels above the plot
    lines.append(
        f'    <text x="{plot_x + 1.5 * group_w:.1f}" y="125" text-anchor="middle" '
        f'font-size="9" font-weight="700" letter-spacing="0.9" fill="{C_OK_TEXT}">'
        "HIGHER IS BETTER ↑</text>"
    )
    lines.append(
        f'    <text x="{plot_x + 3.5 * group_w:.1f}" y="125" text-anchor="middle" '
        f'font-size="9" font-weight="700" letter-spacing="0.9" fill="{C_DANGER_TEXT}">'
        "LOWER IS BETTER ↓</text>"
    )
    sep_x = plot_x + 3 * group_w
    lines.append(
        f'    <line x1="{sep_x:.1f}" y1="120" x2="{sep_x:.1f}" y2="{base_y + 38}" '
        f'stroke="#475569" stroke-width="1" stroke-dasharray="4,4"/>'
    )

    variants = [
        (r_none, C_NO_MEM, C_TEXT_SOFT),
        (r_codex, C_CODEX, C_WARN_TEXT),
        (r_trigram, C_TRIGRAM, C_VIOLET_TEXT),
        (r_cortext, "url(#ri-cortext)", C_OK_TEXT),
    ]

    for g_idx, (g_label, g_sub, metric_key, is_lower_better) in enumerate(groups):
        gx = plot_x + g_idx * group_w
        start_x = gx + (group_w - total_bars_w) / 2.0
        for s_idx, (row, fill, lbl_color) in enumerate(variants):
            val = _clamp_ratio(row.get(metric_key, 0.0))
            is_danger = is_lower_better and val > 0.0
            bar_fill = C_DANGER if is_danger else fill
            text_fill = C_DANGER_TEXT if is_danger else lbl_color
            if is_lower_better and val == 0.0 and s_idx == 3:
                text_fill = C_OK_TEXT

            if val <= 0.0:
                bh = 3.0
                opacity = ' fill-opacity="0.45"'
            else:
                bh = max(4.0, val * plot_h)
                opacity = ""
            bx = start_x + s_idx * (bar_w + bar_gap)
            by = base_y - bh
            lines.append(
                f'    <rect class="bench-bar" x="{bx:.1f}" y="{by:.1f}" width="{bar_w:.1f}" height="{bh:.1f}" '
                f'rx="3" fill="{bar_fill}"{opacity}/>'
            )
            bcx = bx + bar_w / 2.0
            lines.append(
                f'    <text x="{bcx:.1f}" y="{by - 6:.1f}" text-anchor="middle" '
                f'font-size="9" font-weight="600" fill="{text_fill}">'
                f"{esc(fmt_pct(val))}</text>"
            )

        gcx = gx + group_w / 2.0
        lines.append(
            f'    <text x="{gcx:.1f}" y="{base_y + 19}" text-anchor="middle" '
            f'font-size="11" font-weight="600" fill="{C_TEXT_SOFT}">{esc(g_label)}</text>'
        )
        lines.append(
            f'    <text x="{gcx:.1f}" y="{base_y + 34}" text-anchor="middle" '
            f'font-size="9.5" fill="{C_DIM}">{esc(g_sub)}</text>'
        )

    # Bottom KPI strip
    lines.append(
        f'    <text x="32" y="399" font-size="10" font-weight="700" '
        f'letter-spacing="0.9" fill="{C_MUTED}">'
        "HOT-PATH SPEEDUPS VS AGY-MEMORY v0.2.0 &amp; 10K ENGRAM SCALE</text>"
    )

    kpis = [
        (
            C_CYAN,
            "PostToolUse Hook",
            _fmt_opt_float(ptu_cur.get("speedup_vs_baseline") if ptu_cur else None, "{:.2f}", "× faster"),
            (
                f"{fmt_ms(_safe_float(ptu_cur['latency']['p50_ms']))} vs {fmt_ms(_safe_float(ptu_base['latency']['p50_ms']))} ms p50"
                if (ptu_cur and ptu_base)
                else "hot-path skipped"
            ),
            "LeanHookPayload · 0 config I/O",
        ),
        (
            C_CYAN,
            "Rollout 1 KiB Head-Scan",
            _fmt_opt_float(rol_cur.get("speedup_vs_baseline") if rol_cur else None, "{:.2f}", "× faster"),
            (
                f"{fmt_ms(_safe_float(rol_cur['latency']['p50_ms']))} vs {fmt_ms(_safe_float(rol_base['latency']['p50_ms']))} ms p50"
                if (rol_cur and rol_base)
                else "hot-path skipped"
            ),
            (
                _extract_kib_pair(str(rol_base.get("detail", "")), str(rol_cur.get("detail", "")))
                if (rol_cur and rol_base)
                else "n/a"
            ),
        ),
        (
            C_CORTEXT,
            f"Short-CJK UI Search ({fmt_tokens_axis(ui_best[0]) if ui_best else 'n/a'})",
            _fmt_opt_float(ui_best[2].get("speedup_vs_baseline") if ui_best else None, "{:.2f}", "× faster"),
            (
                f"{fmt_ms(_safe_float(ui_best[2]['latency']['p50_ms']))} vs {fmt_ms(_safe_float(ui_best[1]['latency']['p50_ms']))} ms p50"
                if ui_best
                else "hot-path skipped"
            ),
            (
                f"{fmt_int(ui_best[2]['rows_scanned'])} rows returned vs {fmt_int(ui_best[1]['rows_scanned'])} in RAM"
                if ui_best
                else "n/a"
            ),
        ),
        (
            C_TRIGRAM,
            f"Engram FTS5 ({fmt_tokens_axis(int(fts_best['db_rows'])) + ' Rows' if fts_best else 'n/a'})",
            f"{fmt_ms(_safe_float(fts_best['latency']['p50_ms']))} ms" if fts_best else "n/a",
            f"p50 · p95 {fmt_ms(_safe_float(fts_best['latency']['p95_ms']))} ms" if fts_best else "scale sweep skipped",
            (
                f"Hit@5 {fmt_pct(_clamp_ratio(fts_best.get('hit_at_5', 0.0)))} · {int(fts_best['query_count'])} queries"
                if fts_best
                else "n/a"
            ),
        ),
    ]
    card_w, card_gap = 205, 12
    for i, (accent, label, metric, sub1, sub2) in enumerate(kpis):
        kx = 32 + i * (card_w + card_gap)
        lines.append(
            f'    <rect x="{kx}" y="408" width="{card_w}" height="82" rx="10" '
            f'fill="{C_PANEL}" fill-opacity="0.82" stroke="{C_BORDER}" stroke-width="1"/>'
        )
        lines.append(
            f'    <rect x="{kx + 12}" y="408" width="{card_w - 24}" height="2.5" '
            f'rx="1.25" fill="{accent}"/>'
        )
        lines.append(
            f'    <text x="{kx + 14}" y="428" font-size="10" font-weight="600" '
            f'fill="{C_MUTED}">{esc(label)}</text>'
        )
        lines.append(
            f'    <text x="{kx + 14}" y="454" font-size="20" font-weight="700" '
            f'fill="{accent}">{esc(metric)}</text>'
        )
        lines.append(
            f'    <text x="{kx + 14}" y="470" font-size="9.5" fill="{C_TEXT_SOFT}">'
            f"{esc(sub1)}</text>"
        )
        lines.append(
            f'    <text x="{kx + 14}" y="483" font-size="9" fill="{C_DIM}">{esc(sub2)}</text>'
        )

    lines.append(
        f'    <text x="32" y="509" font-size="9.5" fill="{C_DIM}">'
        + esc(
            f"Source: benchmarks/results/builtin.json ({builtin.get('benchmark_version', 'v3')}) · "
            "Recall tied w/ agy-memory v0.2.0 (engram-ui-full-scan); engram-trigram-raw isolates FTS5 without LIKE fallback."
        )
        + "</text>"
    )
    lines += _svg_close(height)
    return "\n".join(lines)


def _detect_cache_anomaly(model: dict[str, Any]) -> tuple[int, int, int, int] | None:
    """Detect elevated agy CLI cache_read_tokens in no_memory samples relative to min baseline.

    Matches `run_e2e_bench.py`: only flags when `avg_delta_context_tokens` exceeds `2.5x`
    the estimated prompt size so standard prefix prompt caching is not falsely flagged.
    """
    nm = model.get("conditions", {}).get("no_memory") or {}
    samples = nm.get("samples") or []
    est_avg = _safe_float(nm.get("avg_prompt_estimated_tokens"), 0.0)
    delta_avg = _safe_float(nm.get("avg_delta_context_tokens"), 0.0)
    if not samples or est_avg <= 0.0 or delta_avg <= est_avg * 2.5:
        return None
    vals = [int(s.get("cache_read_tokens", 0) or 0) for s in samples]
    if not vals:
        return None
    baseline = min(vals)
    elevated = [v for v in vals if v > baseline]
    if not elevated:
        return None
    return len(elevated), len(vals), min(elevated), max(elevated)


def _pill_cell(cx: float, cy: float, ratio: float, kind: str) -> list[str]:
    """Render a compact rounded percentage pill for isolation/trap cells."""
    pw, ph = 56.0, 18.0
    r = _clamp_ratio(ratio)
    if r <= 0.0:
        bg, stroke, fg = "#052E16", "#166534", C_OK_TEXT
    elif kind == "exposure":
        bg, stroke, fg = "#451A03", "#B45309", C_WARN_TEXT
    else:
        bg, stroke, fg = "#450A0A", "#991B1B", C_DANGER_TEXT
    return [
        f'    <rect x="{cx - pw / 2:.1f}" y="{cy - ph / 2:.1f}" width="{pw:.1f}" '
        f'height="{ph:.1f}" rx="9" fill="{bg}" stroke="{stroke}" stroke-width="1"/>',
        f'    <text x="{cx:.1f}" y="{cy + 3.5:.1f}" text-anchor="middle" '
        f'font-size="9.5" font-weight="700" fill="{fg}">{esc(fmt_pct(r))}</text>',
    ]


def render_multi_model_e2e_svg(live: dict[str, Any]) -> str:
    completed = [m for m in live.get("models", []) if m.get("status") == "completed"]
    q_count = int(live.get("questions_count", 24))
    manual_ref = float(live.get("manual_rebrief_reference_tokens", 0))
    title = f"Live Flagship Model E2E Comparison ({q_count} Bilingual Multi-Project Tasks)"

    if not completed:
        height = 240
        subtitle = "Zero-plugin isolated harness (bench-clean) · Unrun/skipped models are excluded"
        lines = _svg_open(
            height,
            title,
            "No completed live model runs yet.",
            "mm",
        )
        lines += _header(
            "AGY-CORTEXT LIVE E2E BENCHMARK",
            title,
            subtitle,
            "Pending Runs",
            badge_bg="#1E293B",
            badge_border="#475569",
            badge_fg=C_MUTED,
        )
        lines.append(
            f'    <rect x="32" y="102" width="856" height="106" rx="12" '
            f'fill="{C_PANEL}" fill-opacity="0.72" stroke="{C_BORDER}" stroke-width="1"/>'
        )
        lines.append(
            f'    <text x="460" y="148" text-anchor="middle" font-size="16" '
            f'font-weight="700" fill="{C_TEXT_SOFT}">No completed live model runs yet</text>'
        )
        lines.append(
            f'    <text x="460" y="172" text-anchor="middle" font-size="11" fill="{C_MUTED}">'
            "Skipped or unconfigured models are never plotted with placeholder bars."
            "</text>"
        )
        lines.append(
            f'    <text x="460" y="191" text-anchor="middle" font-size="10" fill="{C_DIM}">'
            "Run benchmarks/live-e2e/run_e2e_bench.py to populate live-e2e-report.json."
            "</text>"
        )
        lines += _svg_close(height)
        return "\n".join(lines)

    # Detect any CLI cache_read_tokens anomalies dynamically.
    footnotes: list[str] = []
    flagged_ids: set[str] = set()
    for m in completed:
        anom = _detect_cache_anomaly(m)
        if anom is not None:
            elev_n, total_n, min_v, max_v = anom
            nm = m["conditions"]["no_memory"]
            flagged_ids.add(str(m.get("id", m.get("display_name"))))
            footnotes.append(
                f"* {m['display_name']} no_memory: {elev_n}/{total_n} calls reported elevated "
                f"cache_read_tokens ({min_v}–{max_v}), raising avg delta to "
                f"{fmt_int(nm['avg_delta_context_tokens'])} vs ~{fmt_int(nm.get('avg_prompt_estimated_tokens', 0))} est. prompt tok."
            )

    card_h = 180
    card_gap = 14
    cards_top = 106
    cards_end = cards_top + len(completed) * card_h + (len(completed) - 1) * card_gap
    footnote_h = len(footnotes) * 16 + (6 if footnotes else 0)
    footer_y = cards_end + 18 + footnote_h
    height = footer_y + 18

    model_names = " · ".join(str(m["display_name"]) for m in completed)
    subtitle = _truncate_text(
        f"Completed: {model_names} | Isolated harness (bench-clean) · Unrun models excluded", 118
    )
    ac_vals = [
        _clamp_ratio(m.get("conditions", {}).get("agy_cortext", {}).get("accuracy", 0.0))
        for m in completed
        if "agy_cortext" in (m.get("conditions") or {})
    ]
    avg_ac_acc = (sum(ac_vals) / len(ac_vals)) if ac_vals else 0.0
    badge = f"{fmt_pct(avg_ac_acc)} agy-cortext"

    lines = _svg_open(
        height,
        title,
        "Live multi-model end-to-end accuracy, isolation, and context token comparison.",
        "mm",
    )
    lines += _header("AGY-CORTEXT LIVE E2E BENCHMARK", title, subtitle, badge)
    legend_items: list[tuple[str, str, str]] = [
        ("box", C_NO_MEM, "No Memory"),
        ("box", C_CODEX, "Codex v2 (flat 30d/64)"),
        ("box", C_CORTEXT, "agy-cortext (v0.3.0)"),
    ]
    if manual_ref > 0:
        legend_items.append(("dash", C_CODEX, f"Manual Re-Brief Ref ({fmt_int(manual_ref)} tok)"))
    lines += _legend(legend_items, y=93)

    # Consistent delta-context token scale across all model cards.
    delta_samples = [
        _safe_float(m.get("conditions", {}).get(c, {}).get("avg_delta_context_tokens", 0.0))
        for m in completed
        for c in ("no_memory", "codex_v2", "agy_cortext")
        if c in (m.get("conditions") or {})
    ]
    max_delta = max(delta_samples) if delta_samples else 0.0
    tok_max = nice_ceil(max(manual_ref, max_delta) * 1.12, steps=4)

    cond_rows = [
        ("no_memory", "No Memory", C_NO_MEM, C_TEXT_SOFT),
        ("codex_v2", "Codex v2", C_CODEX, C_WARN_TEXT),
        ("agy_cortext", "agy-cortext", "url(#mm-cortext-h)", C_OK_TEXT),
    ]

    for idx, m in enumerate(completed):
        cy = cards_top + idx * (card_h + card_gap)
        cx = 32
        cw = 856
        m_key = str(m.get("id", m.get("display_name")))
        is_flagged = m_key in flagged_ids
        conds = m["conditions"]
        base_tok = int(round(float(m.get("harness_base_tokens", 0))))
        channel = str(m.get("channel", "api"))

        lines.append(
            f'    <rect x="{cx}" y="{cy}" width="{cw}" height="{card_h}" rx="12" '
            f'fill="{C_PANEL}" fill-opacity="0.76" stroke="{C_BORDER}" stroke-width="1"/>'
        )
        lines.append(
            f'    <text x="{cx + 16}" y="{cy + 23}" font-size="14" font-weight="700" '
            f'fill="{C_TEXT}">{esc(m["display_name"])}</text>'
        )
        meta = f"{q_count} tasks · channel: {channel} · harness base: {fmt_int(base_tok)} tok"
        lines.append(
            f'    <text x="{cx + cw - 16}" y="{cy + 22}" text-anchor="end" '
            f'font-size="10" fill="{C_MUTED}">{esc(meta)}</text>'
        )
        lines.append(
            f'    <line x1="{cx + 16}" y1="{cy + 34}" x2="{cx + cw - 16}" y2="{cy + 34}" '
            f'stroke="{C_BORDER}" stroke-width="1"/>'
        )

        y_sub = cy + 46
        # Vertical dividers between the 3 sub-panels
        lines.append(
            f'    <line x1="{cx + 275}" y1="{y_sub}" x2="{cx + 275}" y2="{cy + 148}" '
            f'stroke="{C_BORDER}" stroke-opacity="0.7" stroke-width="1"/>'
        )
        lines.append(
            f'    <line x1="{cx + 581}" y1="{y_sub}" x2="{cx + 581}" y2="{cy + 148}" '
            f'stroke="{C_BORDER}" stroke-opacity="0.7" stroke-width="1"/>'
        )

        # Panel 1: First-Turn Accuracy (x=48..298, w=250)
        p1x = cx + 16
        lines.append(
            f'    <text x="{p1x}" y="{y_sub + 9}" font-size="9.5" font-weight="700" '
            f'letter-spacing="0.6" fill="{C_MUTED}">FIRST-TURN ACCURACY (↑)</text>'
        )
        acc_track_x = p1x + 72
        acc_track_w = 128.0
        for r_i, (ck, label, fill, txt_col) in enumerate(cond_rows):
            ry = y_sub + 28 + r_i * 25
            c_obj = conds.get(ck)
            acc = _clamp_ratio(c_obj.get("accuracy", 0.0)) if c_obj else 0.0
            bw = 0.0 if (not c_obj or acc <= 0) else max(3.0, acc * acc_track_w)
            lines.append(
                f'    <text x="{p1x}" y="{ry + 11}" font-size="10" fill="{C_TEXT_SOFT}">'
                f"{esc(label)}</text>"
            )
            lines.append(
                f'    <rect x="{acc_track_x}" y="{ry}" width="{acc_track_w:.1f}" height="14" '
                f'rx="4" fill="{C_BG_TOP}"/>'
            )
            if bw > 0:
                lines.append(
                    f'    <rect class="bench-bar" x="{acc_track_x}" y="{ry}" width="{bw:.1f}" height="14" '
                    f'rx="4" fill="{fill}"/>'
                )
            acc_lbl = fmt_pct(acc) if c_obj else "n/a"
            lines.append(
                f'    <text x="{p1x + 250}" y="{ry + 11}" text-anchor="end" '
                f'font-size="10.5" font-weight="700" fill="{txt_col}">{esc(acc_lbl)}</text>'
            )

        # Panel 2: Isolation & Stale Traps (x=316..604, w=288)
        p2x = cx + 284
        lines.append(
            f'    <text x="{p2x}" y="{y_sub + 9}" font-size="9.5" font-weight="700" '
            f'letter-spacing="0.6" fill="{C_MUTED}">ISOLATION &amp; TRAPS (↓ LOWER IS BETTER)</text>'
        )
        col_exp, col_leak, col_stale = p2x + 116, p2x + 186, p2x + 256
        lines.append(
            f'    <text x="{col_exp}" y="{y_sub + 23}" text-anchor="middle" '
            f'font-size="8.5" fill="{C_DIM}">Prompt Exp.</text>'
        )
        lines.append(
            f'    <text x="{col_leak}" y="{y_sub + 23}" text-anchor="middle" '
            f'font-size="8.5" fill="{C_DIM}">Resp. Leak</text>'
        )
        lines.append(
            f'    <text x="{col_stale}" y="{y_sub + 23}" text-anchor="middle" '
            f'font-size="8.5" fill="{C_DIM}">Stale Trap</text>'
        )
        for r_i, (ck, label, _fill, _txt_col) in enumerate(cond_rows):
            rcy = y_sub + 38 + r_i * 25
            c_obj = conds.get(ck) or {}
            lines.append(
                f'    <text x="{p2x}" y="{rcy + 3.5}" font-size="10" fill="{C_TEXT_SOFT}">'
                f"{esc(label)}</text>"
            )
            lines += _pill_cell(col_exp, rcy, _safe_float(c_obj.get("prompt_foreign_exposure"), 0.0), "exposure")
            lines += _pill_cell(col_leak, rcy, _safe_float(c_obj.get("cross_project_leakage"), 0.0), "leak")
            lines += _pill_cell(col_stale, rcy, _safe_float(c_obj.get("stale_trap_rate"), 0.0), "stale")

        # Panel 3: Avg Delta Context Tokens (x=622..872, w=250)
        p3x = cx + 590
        lines.append(
            f'    <text x="{p3x}" y="{y_sub + 9}" font-size="9.5" font-weight="700" '
            f'letter-spacing="0.6" fill="{C_MUTED}">AVG DELTA CONTEXT TOK (↓)</text>'
        )
        tok_track_x = p3x + 72
        tok_track_w = 122.0
        for r_i, (ck, label, fill, txt_col) in enumerate(cond_rows):
            ry = y_sub + 30 + r_i * 25
            c_obj = conds.get(ck)
            d_tok = _safe_float(c_obj.get("avg_delta_context_tokens"), 0.0) if c_obj else 0.0
            bw = 0.0 if (not c_obj or d_tok <= 0) else max(3.0, min(tok_track_w, (d_tok / tok_max) * tok_track_w))
            lines.append(
                f'    <text x="{p3x}" y="{ry + 11}" font-size="10" fill="{C_TEXT_SOFT}">'
                f"{esc(label)}</text>"
            )
            lines.append(
                f'    <rect x="{tok_track_x}" y="{ry}" width="{tok_track_w:.1f}" height="14" '
                f'rx="4" fill="{C_BG_TOP}"/>'
            )
            if bw > 0:
                lines.append(
                    f'    <rect class="bench-bar" x="{tok_track_x}" y="{ry}" width="{bw:.1f}" height="14" '
                    f'rx="4" fill="{fill}"/>'
                )
            val_label = (fmt_int(d_tok) + ("*" if (is_flagged and ck == "no_memory") else "")) if c_obj else "n/a"
            lines.append(
                f'    <text x="{p3x + 250}" y="{ry + 11}" text-anchor="end" '
                f'font-size="10.5" font-weight="700" fill="{txt_col}">{esc(val_label)}</text>'
            )

        if manual_ref > 0:
            ref_x = tok_track_x + (manual_ref / tok_max) * tok_track_w
            lines.append(
                f'    <line x1="{ref_x:.1f}" y1="{y_sub + 25}" x2="{ref_x:.1f}" y2="{y_sub + 98}" '
                f'stroke="{C_CODEX}" stroke-width="1.5" stroke-dasharray="3,2"/>'
            )
            lbl_x = max(tok_track_x + 14.0, min(tok_track_x + tok_track_w - 10.0, ref_x))
            lines.append(
                f'    <text x="{lbl_x:.1f}" y="{y_sub + 22}" text-anchor="middle" '
                f'font-size="8" font-weight="700" fill="{C_WARN_TEXT}">'
                f"{esc(fmt_int(manual_ref))}</text>"
            )

        # Bottom summary strip inside card
        ac_obj = conds.get("agy_cortext") or {}
        cv_obj = conds.get("codex_v2") or {}
        ac_delta = _safe_float(ac_obj.get("avg_delta_context_tokens"), 0.0)
        cv_delta = _safe_float(cv_obj.get("avg_delta_context_tokens"), 0.0)
        vs_cv = fmt_signed_pct((ac_delta - cv_delta) / cv_delta) if cv_delta > 0 else "n/a"
        vs_ref = fmt_signed_pct((ac_delta - manual_ref) / manual_ref) if manual_ref > 0 else "n/a"
        summary_left = (
            f"agy-cortext delta ctx: {fmt_int(ac_delta)} vs Codex v2 {fmt_int(cv_delta)} ({vs_cv})"
            f" · vs manual re-brief {fmt_int(manual_ref)} ({vs_ref})"
        )
        est_ac = ac_obj.get("avg_prompt_estimated_tokens")
        summary_right = (
            f"Avg prompt est: {fmt_int(float(est_ac))} tok" if est_ac is not None else ""
        )
        lines.append(
            f'    <line x1="{cx + 16}" y1="{cy + 153}" x2="{cx + cw - 16}" y2="{cy + 153}" '
            f'stroke="{C_BORDER}" stroke-opacity="0.5" stroke-width="1"/>'
        )
        lines.append(
            f'    <text x="{cx + 16}" y="{cy + 169}" font-size="9.5" fill="{C_MUTED}">'
            f"{esc(summary_left)}</text>"
        )
        if summary_right:
            lines.append(
                f'    <text x="{cx + cw - 16}" y="{cy + 169}" text-anchor="end" '
                f'font-size="9.5" fill="{C_DIM}">{esc(summary_right)}</text>'
            )

    fy = cards_end + 19
    for note in footnotes:
        lines.append(
            f'    <text x="32" y="{fy}" font-size="9.5" fill="{C_WARN_TEXT}">{esc(note)}</text>'
        )
        fy += 16

    lines.append(
        f'    <text x="32" y="{footer_y}" font-size="9.5" fill="{C_DIM}">'
        + esc(
            "Source: benchmarks/results/live-e2e-report.json · "
            "Equal Top-3 query_keywords across codex_v2 & agy_cortext · Raw CLI telemetry untouched."
        )
        + "</text>"
    )
    lines += _svg_close(height)
    return "\n".join(lines)


def render_all_charts(builtin_path: Path, live_path: Path, out_dir: Path) -> list[Path]:
    """Read available verified benchmark JSON files and write the SVG charts to out_dir."""
    outputs: list[tuple[Path, str]] = []
    if builtin_path.is_file():
        builtin = json.loads(builtin_path.read_text(encoding="utf-8"))
        outputs.append((out_dir / "token-savings.svg", render_token_savings_svg(builtin)))
        outputs.append((out_dir / "recall-and-isolation.svg", render_recall_and_isolation_svg(builtin)))
    if live_path.is_file():
        live = json.loads(live_path.read_text(encoding="utf-8"))
        outputs.append((out_dir / "multi-model-e2e.svg", render_multi_model_e2e_svg(live)))
    if not outputs:
        raise FileNotFoundError(
            f"Neither builtin ({builtin_path}) nor live ({live_path}) benchmark JSON exists"
        )

    out_dir.mkdir(parents=True, exist_ok=True)
    written: list[Path] = []
    for path, svg_content in outputs:
        path.write_text(svg_content, encoding="utf-8", newline="\n")
        written.append(path)
    return written


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Generate dark-slate SVG benchmark charts from agy-cortext JSON outputs."
    )
    parser.add_argument(
        "--builtin",
        type=Path,
        default=Path("benchmarks/results/builtin.json"),
        help="Path to builtin benchmark JSON (v3).",
    )
    parser.add_argument(
        "--live",
        type=Path,
        default=Path("benchmarks/results/live-e2e-report.json"),
        help="Path to live E2E multi-model benchmark JSON.",
    )
    parser.add_argument(
        "--out-dir",
        type=Path,
        default=Path("assets/benchmarks"),
        help="Output directory for generated SVG files.",
    )
    args = parser.parse_args(argv)
    written = render_all_charts(args.builtin, args.live, args.out_dir)
    for path in written:
        print(f"wrote {path} ({path.stat().st_size} bytes)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
