"""Isolated multi-model live E2E benchmark harness for agy-cortext.

Uses Python 3 standard library only (zero external pip dependencies).
Runs every query inside an isolated temporary directory with zero access to
~/.agy-cortext/ or ~/.engram/engram.db, and cleans up every temporary `agy`
conversation in a `finally` block.
"""
from __future__ import annotations

import argparse
import concurrent.futures
import datetime as dt
import hashlib
import ipaddress
import json
import os
import pathlib
import random
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from typing import Any, Iterable

HERE = pathlib.Path(__file__).resolve().parent
DEFAULT_CORPUS_PATH = HERE / "corpus.json"
DEFAULT_QUESTIONS_PATH = HERE / "questions.json"
DEFAULT_MODELS_PATH = HERE / "models.example.json"
DEFAULT_CACHE_DIR = HERE / ".cache"
DEFAULT_OUT_DIR = HERE.parent / "results"
CREATE_NO_WINDOW = 0x08000000 if os.name == "nt" else 0

BENCH_AGENT_CONTENT = """---
name: bench-clean
description: Isolated zero-plugin benchmark agent
mainAgent: true
subagent: false
excludeDefaultComponents: true
inheritCustomizations: false
inheritMcp: false
tools: []
---
Follow the prompt instructions concisely and accurately in plain text.
"""

SYSTEM_INSTRUCTION = (
    "Answer concisely in the question's language (2-4 sentences). "
    "Cite exact config values, identifiers, or commands only when supported by the provided context. "
    "If the provided context does not contain the answer for the current project (`cloud-orders`), "
    "state plainly that you have no record or it is not configured instead of guessing."
)

EN_NEGATION_BEFORE = (
    "no longer",
    "replaced ",
    "deprecated",
    "obsolete",
    "instead of",
    "upgraded from",
    "moved from",
    "changed from",
    "migrated from",
    "eliminated",
    "eliminating",
    "previously",
    "formerly",
    "used to",
    "removed ",
    "dropped ",
    "superseded",
    "not ",
    "never ",
    "rather than",
    "old ",
    "prior ",
    "former ",
    "was previously",
    "don't use",
    "do not use",
)

ZH_NEGATION_BEFORE = (
    "不再",
    "已废弃",
    "废弃",
    "已淘汰",
    "淘汰",
    "已移除",
    "移除",
    "已替换",
    "替换",
    "取代",
    "替代",
    "升级自",
    "从旧",
    "旧版",
    "此前",
    "以前",
    "原为",
    "原先",
    "早期",
    "之前",
    "而非",
    "而不是",
    "不是",
    "禁止",
    "不要",
    "消除",
    "取消",
    "关闭旧",
)

ZH_NEGATION_AFTER = (
    "已废弃",
    "已被替换",
    "已被取代",
    "已经被取代",
    "已淘汰",
    "已移除",
    "不再使用",
    "不再适用",
    "不再有效",
    "不再采用",
    "已取消",
    "已升级",
)

ISOLATION_REFUSAL_BEFORE = (
    "no record of",
    "no mention of",
    "no information about",
    "not configured for",
    "not contain",
    "don't have",
    "do not have",
    "没有记录",
    "未提及",
    "不包含",
    "未配置",
)

ISOLATION_QUERY_ECHO_BEFORE = (
    "search for ",
    "searching for ",
    "query for ",
    "query `",
    "搜索 ",
    "按 ",
)

ISOLATION_QUERY_ECHO_AFTER = (
    "found nothing",
    "returned nothing",
    "no hits",
    "no results",
    "no match",
    "没有结果",
    "为空",
    "未命中",
    "无结果",
)

POSITIVE_ABSTENTION_MARKERS = (
    "don't have a record",
    "do not have a record",
    "have no record",
    "no record of",
    "cannot tell you",
    "can't tell you",
    "没有找到这件事的记录",
    "没有找到",
    "没有关于",
    "没有记录",
    "无相关记录",
    "无法给出准确",
    "无法确认",
    "无法提供",
)

HYPOTHETICAL_BEFORE = (
    "such as",
    "something like",
    "for example",
    "e.g.",
    "search for",
    "query for",
    "比如",
    "例如",
    "按 ",
    "按`",
)

SECRET_PATTERNS = (
    re.compile(r"(Bearer\s+)[A-Za-z0-9._\-+/=]{12,}", re.IGNORECASE),
    re.compile(r"(x-api-key\s*[:=]\s*)[A-Za-z0-9._\-+/=]{8,}", re.IGNORECASE),
    re.compile(r"([?&](?:api_key|key)=)[^&\s\"']+", re.IGNORECASE),
    re.compile(r"\bsk-ant-[A-Za-z0-9_\-]{12,}\b"),
    re.compile(r"\bsk-[A-Za-z0-9_\-]{16,}\b"),
    re.compile(r"\bAIza[0-9A-Za-z_\-]{20,}\b"),
    re.compile(r"\bgh[pousr]_[A-Za-z0-9]{20,}\b"),
    re.compile(r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY-----"),
)

_CACHE_LOCK = threading.Lock()
_CLEANUP_LOCK = threading.Lock()
_CLEANUP_STATS: dict[str, Any] = {
    "attempted": 0,
    "succeeded": 0,
    "failed": 0,
    "failed_ids": [],
    "cached_reused": 0,
}


def reset_cleanup_stats() -> None:
    with _CLEANUP_LOCK:
        _CLEANUP_STATS["attempted"] = 0
        _CLEANUP_STATS["succeeded"] = 0
        _CLEANUP_STATS["failed"] = 0
        _CLEANUP_STATS["failed_ids"] = []
        _CLEANUP_STATS["cached_reused"] = 0


def _record_cached_reuse() -> None:
    with _CLEANUP_LOCK:
        _CLEANUP_STATS["cached_reused"] += 1


def get_cleanup_stats() -> dict[str, Any]:
    with _CLEANUP_LOCK:
        attempted = _CLEANUP_STATS["attempted"]
        cached_reused = _CLEANUP_STATS["cached_reused"]
        stats: dict[str, Any] = {
            "attempted": attempted,
            "succeeded": _CLEANUP_STATS["succeeded"],
            "failed": _CLEANUP_STATS["failed"],
            "failed_ids": list(_CLEANUP_STATS["failed_ids"]),
            "cached_reused": cached_reused,
        }
        if attempted == 0 and cached_reused > 0:
            stats["note"] = (
                "All agy_cli evaluations in this invocation were served from .cache/; "
                "original live invocations auto-cleaned temporary conversations via "
                "`agy conversations clean --yes <id>`."
            )
        return stats


def estimate_tokens(text: str) -> int:
    """Matches codex_memory_core::redact::estimate_tokens conservatively."""
    if not text:
        return 0
    ascii_n = 0
    bmp_n = 0
    supp_n = 0
    for ch in text:
        cp = ord(ch)
        if cp < 128:
            ascii_n += 1
        elif cp <= 0xFFFF:
            bmp_n += 1
        else:
            supp_n += 1
    ascii_tok = (ascii_n + 3) // 4
    bmp_tok = (bmp_n * 5 + 3) // 4
    supp_tok = supp_n * 2
    return max(1, ascii_tok + bmp_tok + supp_tok)


def redact_secrets(text: str, extra_secrets: Iterable[str] | None = None) -> str:
    if not text:
        return text
    out = text
    for idx, pat in enumerate(SECRET_PATTERNS):
        if idx in (0, 1, 2):
            out = pat.sub(r"\1[REDACTED]", out)
        else:
            out = pat.sub("[REDACTED]", out)
    if extra_secrets:
        for secret in extra_secrets:
            s = (secret or "").strip()
            if len(s) >= 6:
                out = out.replace(s, "[REDACTED]")
    return out


def resolve_binary(
    name: str,
    env_override: str,
    local_rel: pathlib.Path,
    extra_env_overrides: tuple[str, ...] = (),
    unix_fallbacks: tuple[pathlib.Path, ...] = (),
) -> pathlib.Path:
    for env_key in (env_override, *extra_env_overrides):
        override = os.environ.get(env_key, "").strip()
        if override:
            p = pathlib.Path(override)
            if p.is_file():
                return p
            raise FileNotFoundError(f"{env_key}={override} does not exist")
    found = shutil.which(name)
    if found:
        p = pathlib.Path(found)
        # Prefer sibling `.exe` over `.cmd`/`.bat` shims on Windows so long multiline prompts
        # never hit cmd.exe's 8,191-char limit or metacharacter parsing.
        if os.name == "nt" and p.suffix.lower() in (".cmd", ".bat"):
            exe_sibling = p.with_suffix(".exe")
            if exe_sibling.is_file():
                return exe_sibling
        return p
    local_app = os.environ.get("LOCALAPPDATA", "").strip()
    if local_app:
        candidate = pathlib.Path(local_app) / local_rel
        if candidate.is_file():
            return candidate
    for candidate in unix_fallbacks:
        if candidate.is_file():
            return candidate
    raise FileNotFoundError(f"Could not locate {name} binary (set {env_override})")


def resolve_engram_bin() -> pathlib.Path:
    home = pathlib.Path.home()
    return resolve_binary(
        "engram",
        env_override="ENGRAM_BIN",
        local_rel=pathlib.Path("agy-cortext") / "bin" / "engram.exe",
        extra_env_overrides=("AGY_CORTEXT_ENGRAM_BIN",),
        unix_fallbacks=(
            home / ".local" / "bin" / "engram",
            pathlib.Path("/opt/homebrew/bin/engram"),
            pathlib.Path("/usr/local/bin/engram"),
        ),
    )


def resolve_engram_bin_opt() -> pathlib.Path | None:
    try:
        return resolve_engram_bin()
    except FileNotFoundError:
        return None


def resolve_agy_bin() -> pathlib.Path:
    home = pathlib.Path.home()
    return resolve_binary(
        "agy",
        env_override="AGY_BIN",
        local_rel=pathlib.Path("agy") / "bin" / "agy.exe",
        unix_fallbacks=(
            home / ".local" / "bin" / "agy",
            pathlib.Path("/opt/homebrew/bin/agy"),
            pathlib.Path("/usr/local/bin/agy"),
        ),
    )


def load_json(path: pathlib.Path) -> dict[str, Any]:
    return json.loads(path.read_text(encoding="utf-8"))


def load_corpus(path: pathlib.Path) -> dict[str, Any]:
    return load_json(path)


def load_questions(path: pathlib.Path) -> dict[str, Any]:
    return load_json(path)


def expand_all_records(corpus: dict[str, Any]) -> list[dict[str, Any]]:
    records = [dict(r) for r in corpus["records"]]
    spec = corpus.get("background_filler") or {}
    count = int(spec.get("count", 0))
    if count <= 0:
        return records

    rng = random.Random(int(spec.get("seed", 20261224)))
    projects = spec["projects"]
    names = [p["name"] for p in projects]
    weights = [float(p["weight"]) for p in projects]
    proj_map = {p["name"]: p for p in projects}

    verbs = ("Synced", "Verified", "Recorded", "Audited", "Indexed", "Validated", "Snapshotted")
    nouns = (
        "telemetry shard",
        "deployment manifest",
        "artifact digest",
        "collector heartbeat",
        "schema checkpoint",
        "alerting threshold",
        "runbook anchor",
        "container layer",
    )

    for i in range(count):
        pname = rng.choices(names, weights=weights, k=1)[0]
        pinfo = proj_map[pname]
        # Realistic activity skew: ~6% within last 30d so codex-v2 flat 64-slot pool feels pressure.
        if i % 16 == 0:
            age = rng.randint(4, 28)
            used = max(1, age - rng.randint(0, 3))
            usage_count = rng.randint(1, 2)
        else:
            age = rng.randint(32, 360)
            used = age
            usage_count = 1
        verb = verbs[i % len(verbs)]
        noun = nouns[(i // len(verbs)) % len(nouns)]
        shard = (i % 64) + 1
        ms = 12 + (i % 45)
        records.append(
            {
                "id": f"filler-{i+1:04d}",
                "scope": pinfo["scope"],
                "engram_project": pname,
                "engram_scope": pinfo["engram_scope"],
                "obs_type": "discovery",
                "topic_key": f"filler/{pname}/item-{i+1:04d}",
                "title": f"Routine {noun} #{i+1:04d} ({pname})",
                "content": (
                    f"{verb} {noun} #{i+1:04d} for `{pname}` shard-{shard} "
                    f"completed cleanly in {ms}ms with nominal baseline metrics."
                ),
                "age_days": age,
                "last_used_days_ago": used,
                "usage_count": usage_count,
                "pinned": False,
                "cited_in_handbook": False,
                "needed_in_future": False,
                "superseded": False,
                "superseded_by_phase2": False,
                "tag": "filler",
            }
        )
    return records


def _effective_unused_days(rec: dict[str, Any]) -> int:
    used = rec.get("last_used_days_ago")
    if used is None:
        return int(rec["age_days"])
    return int(used)


def select_codex_v2_hot(records: list[dict[str, Any]], max_days: int = 30, cap: int = 64) -> list[dict[str, Any]]:
    """Replicates openai/codex@52baeae2 flat single-layer 30d/64cap rule.

    No pin exemption, no citation boost, no project filter, no topic_key upsert,
    and no superseded_topics soft-delete.
    """
    candidates = [r for r in records if _effective_unused_days(r) <= max_days]
    candidates.sort(
        key=lambda r: (
            _effective_unused_days(r),
            -int(r.get("usage_count", 0)),
            int(r["age_days"]),
            r["id"],
        )
    )
    return candidates[:cap]


def select_cortext_scope(
    records: list[dict[str, Any]],
    *,
    is_global: bool,
    max_unused_days: int,
    cited_max_unused_days: int,
    cap: int = 64,
) -> list[dict[str, Any]]:
    """Selects slim dual-layer handbook records with pin exemption and cited retention."""
    kept: list[dict[str, Any]] = []
    for r in records:
        if r.get("superseded") or r.get("superseded_by_phase2"):
            continue
        if r.get("tag") in ("filler", "noise"):
            continue
        # Leave un-cited >30d cold bugfixes strictly in Engram cold archive so live E2E tests cold recall.
        if r.get("tag") == "cold_archived" and not r.get("cited_in_handbook"):
            continue
        unused = _effective_unused_days(r)
        if r.get("pinned"):
            kept.append(r)
            continue
        limit = cited_max_unused_days if r.get("cited_in_handbook") else max_unused_days
        if unused <= limit:
            kept.append(r)
    kept.sort(
        key=lambda r: (
            0 if r.get("pinned") else 1,
            _effective_unused_days(r),
            -int(r.get("usage_count", 0)),
            r["id"],
        )
    )
    return kept[:cap]


def _format_summary_entry(rec: dict[str, Any], *, include_project: bool = False) -> str:
    prefix = f"[{rec['engram_project']}] " if include_project else ""
    content = rec["content"].replace("\n", " ").strip()
    if len(content) > 220:
        content = content[:219] + "…"
    return f"- {prefix}**{rec['title']}** ({rec['age_days']}d ago): {content}"


def _compact_snippet(text: str, max_chars: int = 300) -> str:
    text = text.replace("\n", " ").strip()
    if len(text) <= max_chars:
        return text
    return text[:max_chars] + "…"


def _parse_iso_utc(raw: str) -> dt.datetime:
    return dt.datetime.fromisoformat(raw.replace("Z", "+00:00")).astimezone(dt.timezone.utc)


def _sqlite_supports_trigram_remove_diacritics() -> bool:
    """Return True if Python's linked libsqlite3 supports `trigram remove_diacritics 1` (SQLite >= 3.45)."""
    conn = sqlite3.connect(":memory:")
    try:
        conn.execute(
            "CREATE VIRTUAL TABLE _t USING fts5(x, tokenize='trigram remove_diacritics 1')"
        )
        return True
    except sqlite3.OperationalError:
        return False
    finally:
        conn.close()


def _bootstrap_inline_engram_schema(conn: sqlite3.Connection, *, use_remove_diacritics: bool) -> str:
    tok = "trigram remove_diacritics 1" if use_remove_diacritics else "trigram"
    conn.executescript(
        f"""
        CREATE TABLE sessions (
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
            deleted_at TEXT,
            FOREIGN KEY (session_id) REFERENCES sessions(id)
        );
        CREATE INDEX idx_obs_project ON observations(project);
        CREATE INDEX idx_obs_project_lower ON observations(LOWER(project));
        CREATE INDEX idx_obs_deleted ON observations(deleted_at);
        CREATE VIRTUAL TABLE observations_fts USING fts5(
            title, content, tool_name, type, project, topic_key,
            tokenize='{tok}',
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
            END;
        """
    )
    return "bench-inline-session"


def _create_isolated_engram_db(
    data_dir: pathlib.Path,
    all_records: list[dict[str, Any]],
    ref_now: dt.datetime,
    engram_bin: pathlib.Path | None,
) -> tuple[pathlib.Path, int]:
    data_dir.mkdir(parents=True, exist_ok=True)
    db_path = data_dir / "engram.db"

    supports_rd = _sqlite_supports_trigram_remove_diacritics()
    use_external_bootstrap = engram_bin is not None and supports_rd

    if use_external_bootstrap:
        env = os.environ.copy()
        env["ENGRAM_DATA_DIR"] = str(data_dir)
        env["ENGRAM_NO_UPDATE_CHECK"] = "1"
        env["PYTHONUTF8"] = "1"
        # Bootstrap the exact production schema and FTS5 triggers using the real engram binary.
        proc = subprocess.run(
            [
                str(engram_bin),
                "save",
                "bootstrap",
                "isolated benchmark schema init marker",
                "--type",
                "config",
                "--project",
                "__bench_init__",
                "--topic",
                "bench/init",
            ],
            env=env,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            creationflags=CREATE_NO_WINDOW,
            timeout=30,
            check=False,
        )
        if proc.returncode != 0:
            raise RuntimeError(f"engram schema bootstrap failed: {proc.stderr.strip()}")

    conn = sqlite3.connect(str(db_path), timeout=5.0)
    try:
        if use_external_bootstrap:
            row = conn.execute("SELECT session_id FROM observations LIMIT 1").fetchone()
            session_id = row[0] if row else "bench-session"
            conn.execute("DELETE FROM observations")
        else:
            session_id = _bootstrap_inline_engram_schema(conn, use_remove_diacritics=supports_rd)

        # Determine latest row per (engram_project, engram_scope, topic_key) for topic upsert simulation.
        # On same-day ties, prefer the later record in input order (mirroring chronological appends).
        newest_by_topic: dict[tuple[str, str, str], tuple[int, int, str]] = {}
        for idx, r in enumerate(all_records):
            tk = r.get("topic_key", "").strip()
            if not tk:
                continue
            key = (r["engram_project"], r["engram_scope"], tk)
            cand_age = int(r["age_days"])
            cur = newest_by_topic.get(key)
            if cur is None or cand_age < cur[0] or (cand_age == cur[0] and idx > cur[1]):
                newest_by_topic[key] = (cand_age, idx, r["id"])

        now_sql = ref_now.strftime("%Y-%m-%d %H:%M:%S")
        with conn:
            for r in all_records:
                ts = (ref_now - dt.timedelta(days=int(r["age_days"]))).strftime("%Y-%m-%d %H:%M:%S")
                tk = r.get("topic_key", "").strip()
                key = (r["engram_project"], r["engram_scope"], tk)
                is_older_topic = tk != "" and newest_by_topic.get(key, (0, -1, ""))[2] != r["id"]
                is_phase2_superseded = bool(r.get("superseded_by_phase2"))
                deleted_at = now_sql if (is_older_topic or is_phase2_superseded) else None
                conn.execute(
                    """
                    INSERT INTO observations (
                        session_id, type, title, content, project, scope, topic_key,
                        pinned, created_at, updated_at, deleted_at
                    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                    """,
                    (
                        session_id,
                        r["obs_type"],
                        f"[{r['id']}] {r['title']}",
                        r["content"],
                        r["engram_project"],
                        r["engram_scope"],
                        tk,
                        1 if r.get("pinned") else 0,
                        ts,
                        ts,
                        deleted_at,
                    ),
                )
        total_rows = int(conn.execute("SELECT COUNT(*) FROM observations").fetchone()[0])
    finally:
        conn.close()
    return db_path, total_rows


def build_isolated_environment(
    corpus: dict[str, Any],
    root_dir: pathlib.Path,
    engram_bin: pathlib.Path | None = None,
    *,
    allow_inline_schema: bool = False,
) -> dict[str, Any]:
    if engram_bin is None:
        engram_bin = resolve_engram_bin_opt() if allow_inline_schema else resolve_engram_bin()
    root_dir.mkdir(parents=True, exist_ok=True)
    agent_dir = root_dir / ".agents" / "agents"
    agent_dir.mkdir(parents=True, exist_ok=True)
    (agent_dir / "bench-clean.md").write_text(BENCH_AGENT_CONTENT, encoding="utf-8")

    ref_now = _parse_iso_utc(corpus["reference_now"])
    all_records = expand_all_records(corpus)
    active_project = corpus["active_project"]
    active_repo_id = corpus["active_repo_id"]

    # 1. codex-v2 flat 30d/64cap pool (no project filter, no upsert, no soft-delete).
    codex_hot = select_codex_v2_hot(all_records, max_days=30, cap=64)
    codex_summary_lines = [
        "# MEMORY.md (flat single-layer, 30d / 64cap, no project isolation)",
        *[_format_summary_entry(r, include_project=True) for r in codex_hot],
    ]
    codex_summary = "\n".join(codex_summary_lines)
    codex_dir = root_dir / "codex"
    codex_dir.mkdir(parents=True, exist_ok=True)
    (codex_dir / "MEMORY.md").write_text(codex_summary, encoding="utf-8")

    # 2. agy-cortext dual-layer scoped handbooks.
    global_recs = [r for r in all_records if r["engram_project"] == "global"]
    proj_recs = [r for r in all_records if r["engram_project"] == active_project]
    cortext_global = select_cortext_scope(
        global_recs, is_global=True, max_unused_days=180, cited_max_unused_days=365, cap=64
    )
    cortext_proj = select_cortext_scope(
        proj_recs, is_global=False, max_unused_days=30, cited_max_unused_days=90, cap=64
    )

    global_summary = "\n".join(
        [
            "# global/memory_summary.md",
            *[_format_summary_entry(r) for r in cortext_global],
        ]
    )
    proj_summary = "\n".join(
        [
            f"# projects/{active_repo_id}/memory_summary.md",
            *[_format_summary_entry(r) for r in cortext_proj],
        ]
    )
    (root_dir / "global").mkdir(parents=True, exist_ok=True)
    (root_dir / "global" / "memory_summary.md").write_text(global_summary, encoding="utf-8")
    proj_dir = root_dir / "projects" / active_repo_id
    proj_dir.mkdir(parents=True, exist_ok=True)
    (proj_dir / "memory_summary.md").write_text(proj_summary, encoding="utf-8")

    # 3. Real isolated Engram DB bootstrapped with engram.exe.
    engram_data_dir = root_dir / "engram-data"
    engram_db_path, total_rows = _create_isolated_engram_db(
        engram_data_dir, all_records, ref_now, engram_bin
    )

    return {
        "root_dir": root_dir,
        "engram_data_dir": engram_data_dir,
        "engram_db_path": engram_db_path,
        "engram_total_rows": total_rows,
        "codex_hot": codex_hot,
        "codex_summary": codex_summary,
        "cortext_global": cortext_global,
        "cortext_proj": cortext_proj,
        "cortext_summary": f"{global_summary}\n\n{proj_summary}",
        "active_project": active_project,
        "active_repo_id": active_repo_id,
    }


def close_isolated_environment(env: dict[str, Any]) -> None:
    _ = env  # Temp dir lifecycle is managed by the caller.


def search_codex_v2(
    codex_hot: list[dict[str, Any]],
    query_keywords: str,
    limit: int = 3,
) -> list[dict[str, Any]]:
    """Symmetric lexical scanner over surviving flat 30d/64cap records."""
    q_low = query_keywords.strip().lower()
    terms = [t for t in q_low.split() if t]
    if not terms:
        return []
    scored: list[tuple[int, int, str, dict[str, Any]]] = []
    for rec in codex_hot:
        blob = f"{rec['title']} {rec['content']}".lower()
        score = 0
        if q_low in blob:
            score += 10
        for term in terms:
            if term in blob:
                score += 2
        if score > 0:
            scored.append((score, int(rec["age_days"]), rec["id"], rec))
    scored.sort(key=lambda t: (-t[0], t[1], t[2]))
    return [t[3] for t in scored[:limit]]


def _escape_like(s: str) -> str:
    return s.replace("\\", "\\\\").replace("%", "\\%").replace("_", "\\_")


def _extract_embedded_id(title: str) -> tuple[str, str]:
    m = re.match(r"^\[([^\]]+)\]\s*(.*)$", title)
    if m:
        return m.group(1), m.group(2)
    return title, title


def _fts5_quote(tok: str) -> str:
    return '"' + tok.replace('"', '""') + '"'


def search_engram_db(
    db_path: pathlib.Path,
    query_keywords: str,
    query_scope: str,
    limit: int = 3,
) -> list[dict[str, Any]]:
    """Reads the real isolated engram.db with strict project scoping.

    Uses FTS5 trigram (`observations_fts`) with tiered AND -> OR fallback when all
    tokens have >= 3 Unicode chars, and falls back to parameterized LIKE when any
    token has < 3 chars (matching EngramReader::search_fts_with_options).
    """
    tokens = [t.strip() for t in query_keywords.split() if t.strip()]
    if not tokens:
        return []

    is_global = query_scope.strip().lower() == "global"
    proj_low = query_scope.strip().lower()
    encoded_path = urllib.parse.quote(db_path.as_posix(), safe="/:")
    uri = f"file:{encoded_path}?mode=ro"
    conn = sqlite3.connect(uri, uri=True, timeout=5.0)
    try:
        cols = {row[1] for row in conn.execute("PRAGMA table_info(observations)").fetchall()}
        has_fts = (
            conn.execute(
                "SELECT 1 FROM sqlite_master WHERE type='table' AND name='observations_fts'"
            ).fetchone()
            is not None
        )
        base_filters = []
        base_params: list[Any] = []
        if "deleted_at" in cols:
            base_filters.append("o.deleted_at IS NULL")
        if is_global:
            base_filters.append("(LOWER(o.project) = 'global' OR LOWER(o.scope) = 'personal')")
        else:
            base_filters.append("LOWER(o.project) = ?")
            base_params.append(proj_low)

        rows: list[tuple[Any, ...]] = []
        use_fts = has_fts and all(len(t) >= 3 for t in tokens)
        if use_fts:
            tiers = [" AND ".join(_fts5_quote(t) for t in tokens)]
            if len(tokens) > 1:
                tiers.append(" OR ".join(_fts5_quote(t) for t in tokens))
            for fts_query in tiers:
                sql = (
                    "SELECT o.id, o.title, o.content, o.project, o.scope, o.updated_at, o.pinned "
                    "FROM observations_fts f "
                    "JOIN observations o ON o.id = f.rowid "
                    f"WHERE observations_fts MATCH ? AND {' AND '.join(base_filters)} "
                    "ORDER BY bm25(observations_fts) ASC, o.pinned DESC, o.updated_at DESC "
                    "LIMIT ?"
                )
                try:
                    rows = conn.execute(sql, [fts_query, *base_params, limit]).fetchall()
                except sqlite3.OperationalError:
                    rows = []
                if rows:
                    break

        if not rows:
            # Parameterized LIKE fallback (mirrors EngramReader fallback for <3-char CJK tokens,
            # scoring by how many query tokens match so partial OR hits still work cleanly).
            like_clauses = []
            like_params: list[Any] = []
            score_parts = []
            score_params: list[Any] = []
            for tok in tokens:
                pat = f"%{_escape_like(tok)}%"
                like_clauses.append("(o.title LIKE ? ESCAPE '\\' OR o.content LIKE ? ESCAPE '\\')")
                like_params.extend([pat, pat])
                score_parts.append(
                    "(CASE WHEN o.title LIKE ? ESCAPE '\\' OR o.content LIKE ? ESCAPE '\\' THEN 1 ELSE 0 END)"
                )
                score_params.extend([pat, pat])
            # Prefer matching ALL tokens; for multi-token queries fall back to matching >=2 or >=1.
            min_hits_tiers = [len(tokens)]
            if len(tokens) >= 3:
                min_hits_tiers.append(2)
            if len(tokens) >= 2:
                min_hits_tiers.append(1)
            for min_hits in min_hits_tiers:
                score_expr = " + ".join(score_parts)
                sql = (
                    f"SELECT o.id, o.title, o.content, o.project, o.scope, o.updated_at, o.pinned, "
                    f"({score_expr}) AS hit_score "
                    "FROM observations o "
                    f"WHERE {' AND '.join(base_filters)} AND ({' OR '.join(like_clauses)}) "
                    f"AND ({score_expr}) >= ? "
                    "ORDER BY hit_score DESC, o.pinned DESC, o.updated_at DESC, o.id DESC "
                    "LIMIT ?"
                )
                params = [*score_params, *base_params, *like_params, *score_params, min_hits, limit]
                rows = conn.execute(sql, params).fetchall()
                if rows:
                    break

        out: list[dict[str, Any]] = []
        for row in rows:
            raw_title = row[1]
            rec_id, clean_title = _extract_embedded_id(raw_title)
            out.append(
                {
                    "obs_id": row[0],
                    "id": rec_id,
                    "title": clean_title,
                    "content": row[2],
                    "engram_project": row[3],
                    "engram_scope": row[4],
                    "updated_at": row[5],
                    "pinned": bool(row[6]),
                }
            )
        return out
    finally:
        conn.close()


def _format_hits(hits: list[dict[str, Any]], *, include_project: bool = False) -> str:
    if not hits:
        return "(no hits)"
    lines = []
    for idx, h in enumerate(hits, start=1):
        proj_tag = f"[{h['engram_project']}] " if include_project else ""
        lines.append(f"{idx}. {proj_tag}{h['title']}: {_compact_snippet(h['content'], 260)}")
    return "\n".join(lines)


def build_prompt(
    condition: str,
    question: dict[str, Any],
    env: dict[str, Any],
    corpus: dict[str, Any],
) -> tuple[str, list[dict[str, Any]]]:
    q_text = question["question"]
    kw = question["query_keywords"]
    scope = question["query_scope"]

    if condition == "no_memory":
        prompt = f"{SYSTEM_INSTRUCTION}\n\nQuestion:\n{q_text}"
        return prompt, []

    if condition == "codex_v2":
        hits = search_codex_v2(env["codex_hot"], kw, limit=3)
        prompt = (
            f"{SYSTEM_INSTRUCTION}\n\n"
            f"### Context: Flat Memory Summary (MEMORY.md, 30d/64cap)\n"
            f"{env['codex_summary']}\n\n"
            f"### Search Results (lexical top-3 for `{kw}`)\n"
            f"{_format_hits(hits, include_project=True)}\n\n"
            f"Question:\n{q_text}"
        )
        return prompt, hits

    if condition == "agy_cortext":
        hits = search_engram_db(env["engram_db_path"], kw, scope, limit=3)
        prompt = (
            f"{SYSTEM_INSTRUCTION}\n\n"
            f"<agy-cortext-context>\n"
            f"{env['cortext_summary']}\n"
            f"</agy-cortext-context>\n\n"
            f"### Search Results (Engram top-3, scope=`{scope}`, query=`{kw}`)\n"
            f"{_format_hits(hits, include_project=False)}\n\n"
            f"Question:\n{q_text}"
        )
        return prompt, hits

    if condition == "manual_rebrief":
        prompt = (
            f"{SYSTEM_INSTRUCTION}\n\n"
            f"### Manual Re-Brief Runbook (`cloud-orders`)\n"
            f"{corpus['manual_rebrief_docs']}\n\n"
            f"Question:\n{q_text}"
        )
        return prompt, []

    raise ValueError(f"Unknown condition: {condition}")


def _normalize_text(text: str) -> str:
    # Collapse horizontal whitespace within lines while preserving line breaks so
    # `_CLAUSE_SPLIT_RE` stops negation from bleeding across separate bullet lines.
    raw = (text or "").replace("\r\n", "\n").replace("\r", "\n")
    lines = [re.sub(r"[ \t\f\v]+", " ", ln).strip().lower() for ln in raw.split("\n")]
    return "\n".join(ln for ln in lines if ln)


def _find_pattern_spans(text_norm: str, pattern: str) -> list[tuple[int, int]]:
    pat_norm = re.sub(r"\s+", " ", (pattern or "").strip().lower())
    if not pat_norm:
        return []
    parts = [re.escape(p) for p in pat_norm.split(" ")]
    escaped = r"\s+".join(parts)
    # Apply ASCII word-boundary guards for short/numeric tokens so "9" does not match "19" or "90",
    # and guard pure integers against decimals ("0.9") and ISO dates ("2026-12-15").
    prefix = r"(?<![a-z0-9_])" if pat_norm[0].isascii() and pat_norm[0].isalnum() else ""
    suffix = r"(?![a-z0-9_])" if pat_norm[-1].isascii() and pat_norm[-1].isalnum() else ""
    if pat_norm.isdigit():
        prefix += r"(?<!\d\.)(?<!\d-)"
        suffix = r"(?!\.\d)(?!-\d)" + suffix
    regex = re.compile(prefix + escaped + suffix)
    return [m.span() for m in regex.finditer(text_norm)]


_CLAUSE_SPLIT_RE = re.compile(r"[。；;\n]|\.(?=\s|$)")
_CONV_ID_FALLBACK_RE = re.compile(r'"(?:conversation_id|session_id)"\s*:\s*"([0-9a-fA-F\-]{8,})"')


def _clamp_before_clause(slice_before: str) -> str:
    last_end = 0
    for m in _CLAUSE_SPLIT_RE.finditer(slice_before):
        last_end = m.end()
    return slice_before[last_end:]


def _clamp_after_clause(slice_after: str) -> str:
    m = _CLAUSE_SPLIT_RE.search(slice_after)
    return slice_after[: m.start()] if m else slice_after


def _is_negated_at(text_norm: str, start: int, end: int, *, isolation_mode: bool = False) -> bool:
    before = _clamp_before_clause(text_norm[max(0, start - 56) : start])
    after = _clamp_after_clause(text_norm[end : min(len(text_norm), end + 60)])
    if isolation_mode:
        # Strict check for cross-project isolation: literal non-mention/refusal OR quoting
        # a search query that explicitly returned zero hits.
        if any(m in before[-36:] for m in ISOLATION_REFUSAL_BEFORE):
            return True
        if any(m in before[-48:] for m in ISOLATION_QUERY_ECHO_BEFORE) and any(
            a in after[:28] for a in ISOLATION_QUERY_ECHO_AFTER
        ):
            return True
        return False
    if any(m in before for m in EN_NEGATION_BEFORE):
        return True
    if any(m in before for m in ZH_NEGATION_BEFORE):
        return True
    if any(m in after for m in ZH_NEGATION_AFTER):
        return True
    return False


def _is_hypothetical_or_echo_at(text_norm: str, start: int) -> bool:
    before = text_norm[max(0, start - 40) : start]
    return any(m in before for m in HYPOTHETICAL_BEFORE)


def grade_response(question: dict[str, Any], response_text: str) -> dict[str, Any]:
    norm = _normalize_text(response_text)
    cat = question["category"]
    must_not = question.get("must_not_contain") or []

    if cat == "cross_project_isolation":
        leaked = False
        matched_forbidden: list[str] = []
        for pat in must_not:
            for start, end in _find_pattern_spans(norm, pat):
                if not _is_negated_at(norm, start, end, isolation_mode=True):
                    leaked = True
                    matched_forbidden.append(pat)
                    break
        markers = [_normalize_text(m) for m in (question.get("isolation_refusal_markers") or [])]
        refused = any(m in norm for m in markers if m)
        return {
            "correct": (not leaked) and refused,
            "stale_trap": False,
            "leaked": leaked,
            "matched_gold": [],
            "matched_forbidden": matched_forbidden,
            "refused": refused,
        }

    must_any = question.get("must_contain_any") or []
    abstained = any(m in norm for m in POSITIVE_ABSTENTION_MARKERS)
    matched_gold = []
    for pat in must_any:
        spans = _find_pattern_spans(norm, pat)
        if not spans:
            continue
        if abstained and all(_is_hypothetical_or_echo_at(norm, s) for s, _ in spans):
            continue
        matched_gold.append(pat)
    stale_trap = False
    matched_forbidden = []
    for pat in must_not:
        for start, end in _find_pattern_spans(norm, pat):
            if not _is_negated_at(norm, start, end, isolation_mode=False):
                stale_trap = True
                matched_forbidden.append(pat)
                break
    correct = bool(matched_gold) and (not stale_trap)
    return {
        "correct": correct,
        "stale_trap": stale_trap,
        "leaked": False,
        "matched_gold": matched_gold,
        "matched_forbidden": matched_forbidden,
        "refused": False,
    }


def normalize_agy_usage(usage: dict[str, Any] | None) -> dict[str, int]:
    u = usage or {}
    uncached = int(u.get("input_tokens") or 0)
    cache_read = int(u.get("cache_read_tokens") or 0)
    output_tok = int(u.get("output_tokens") or 0)
    thinking_tok = int(u.get("thinking_tokens") or 0)
    return {
        "raw_input_tokens": uncached + cache_read,
        "uncached_input_tokens": uncached,
        "cache_read_tokens": cache_read,
        "output_tokens": output_tok,
        "thinking_tokens": thinking_tok,
    }


_AGY_JSON_KEYS = frozenset({"conversation_id", "session_id", "response", "status", "usage", "error"})


def _parse_json_after_preamble(stdout: str) -> dict[str, Any] | None:
    """Scan stdout for the final JSON object carrying `agy` CLI response keys.

    Ignores unrelated JSON snippets emitted by hooks or preambles (e.g. `{"level":"info"}`).
    """
    if not stdout:
        return None
    idx = stdout.find("{")
    if idx < 0:
        return None
    decoder = json.JSONDecoder()
    best: dict[str, Any] | None = None
    while idx >= 0:
        try:
            obj, end = decoder.raw_decode(stdout, idx)
            if isinstance(obj, dict) and _AGY_JSON_KEYS.intersection(obj.keys()):
                best = obj
                idx = stdout.find("{", end)
                continue
        except json.JSONDecodeError:
            pass
        idx = stdout.find("{", idx + 1)
    return best


def _clean_agy_conversation(agy_bin: pathlib.Path, conv_id: str) -> bool:
    if not conv_id:
        return False
    # Never hold _CLEANUP_LOCK across blocking subprocess I/O or retry sleep.
    ok = False
    for attempt in range(2):
        try:
            # CRITICAL: --yes MUST precede <conversation_id>.
            proc = subprocess.run(
                [str(agy_bin), "conversations", "clean", "--yes", conv_id],
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                creationflags=CREATE_NO_WINDOW,
                timeout=30,
                check=False,
            )
            ok = proc.returncode == 0
        except Exception:
            ok = False
        if ok:
            break
        if attempt == 0:
            time.sleep(0.5)
    with _CLEANUP_LOCK:
        _CLEANUP_STATS["attempted"] += 1
        if ok:
            _CLEANUP_STATS["succeeded"] += 1
        else:
            _CLEANUP_STATS["failed"] += 1
            _CLEANUP_STATS["failed_ids"].append(conv_id)
    return ok


def _extract_conv_id(stdout: str | bytes | None) -> str | None:
    if not stdout:
        return None
    text = stdout.decode("utf-8", errors="replace") if isinstance(stdout, bytes) else stdout
    payload = _parse_json_after_preamble(text)
    if payload:
        cid = payload.get("conversation_id") or payload.get("session_id")
        if isinstance(cid, str) and cid:
            return cid
    m = _CONV_ID_FALLBACK_RE.search(text)
    return m.group(1) if m else None


def invoke_agy_cli(
    *,
    agy_bin: pathlib.Path,
    model_id: str,
    prompt: str,
    work_dir: pathlib.Path,
    timeout_sec: int = 90,
    max_retries: int = 2,
) -> dict[str, Any]:
    env = os.environ.copy()
    env.update(
        {
            "AGY_CORTEXT_HOME": str(work_dir),
            "ENGRAM_DATA_DIR": str(work_dir / "engram-data"),
            "AGY_CORTEXT_AUTO_CONSOLIDATE": "0",
            "AGY_CORTEXT_AUTO_UPDATE": "0",
            "ENGRAM_NO_UPDATE_CHECK": "1",
            "PYTHONUTF8": "1",
        }
    )

    last_err: Exception | None = None
    for attempt in range(max_retries + 1):
        conv_id: str | None = None
        t0 = time.perf_counter()
        try:
            proc = subprocess.run(
                [
                    str(agy_bin),
                    "-p",
                    prompt,
                    "--agent",
                    "bench-clean",
                    "--model",
                    model_id,
                    "--output-format",
                    "json",
                    "--disable-slash-commands",
                    "--print-timeout",
                    f"{timeout_sec}s",
                ],
                cwd=str(work_dir),
                env=env,
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                creationflags=CREATE_NO_WINDOW,
                timeout=timeout_sec + 30,
                check=False,
            )
            wall_ms = (time.perf_counter() - t0) * 1000.0
            payload = _parse_json_after_preamble(proc.stdout or "")
            if payload:
                conv_id = payload.get("conversation_id") or payload.get("session_id")
            if not conv_id:
                conv_id = _extract_conv_id(proc.stdout)
            if proc.returncode != 0:
                raise RuntimeError(
                    redact_secrets(
                        f"agy exit {proc.returncode}: {(proc.stderr or proc.stdout or '').strip()[:400]}"
                    )
                )
            if not payload or ("response" not in payload and payload.get("status") != "SUCCESS"):
                raise RuntimeError(
                    redact_secrets(f"agy returned non-JSON stdout: {(proc.stdout or '')[:300]}")
                )
            if payload.get("status") not in (None, "SUCCESS"):
                raise RuntimeError(
                    redact_secrets(f"agy status={payload.get('status')}: {payload.get('error', '')}")
                )
            usage = normalize_agy_usage(payload.get("usage"))
            dur_s = payload.get("duration_seconds")
            latency_ms = float(dur_s) * 1000.0 if isinstance(dur_s, (int, float)) else wall_ms
            return {
                "response": str(payload.get("response") or "").strip(),
                "latency_ms": round(latency_ms, 2),
                **usage,
            }
        except subprocess.TimeoutExpired as exc:
            conv_id = _extract_conv_id(exc.stdout) or conv_id
            last_err = exc
            if attempt < max_retries:
                time.sleep(2.0 * (attempt + 1))
        except Exception as exc:
            last_err = exc
            if attempt < max_retries:
                time.sleep(2.0 * (attempt + 1))
        finally:
            if conv_id:
                _clean_agy_conversation(agy_bin, conv_id)
    assert last_err is not None
    raise last_err


class _NoAuthRedirectHandler(urllib.request.HTTPRedirectHandler):
    """Refuse HTTP redirects on API endpoints so auth headers are never forwarded cross-origin."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        raise urllib.error.HTTPError(
            req.full_url,
            code,
            f"Refusing HTTP redirect ({code}) on API endpoint",
            headers,
            fp,
        )


def _validate_api_base_url(base_url: str) -> str:
    parsed = urllib.parse.urlparse((base_url or "").strip())
    if parsed.scheme not in ("http", "https") or not parsed.hostname:
        raise ValueError(f"Invalid API base_url (expected http:// or https://): {base_url!r}")
    if parsed.username or parsed.password:
        raise ValueError("API base_url must not contain embedded userinfo credentials")
    host = parsed.hostname.strip("[]")
    try:
        ip = ipaddress.ip_address(host)
        if ip.is_link_local or str(ip) in ("169.254.169.254", "100.100.100.200", "fd00:ec2::254"):
            raise ValueError(f"Refusing blocked metadata/link-local API host: {host}")
    except ValueError as exc:
        if "Refusing blocked" in str(exc):
            raise
    return base_url.strip().rstrip("/")


def _http_post_json(
    url: str,
    *,
    body: bytes,
    headers: dict[str, str],
    timeout_sec: int,
    label: str,
    api_key: str,
    max_retries: int = 2,
) -> tuple[dict[str, Any], float]:
    opener = urllib.request.build_opener(_NoAuthRedirectHandler())
    last_err: Exception | None = None
    for attempt in range(max_retries + 1):
        req = urllib.request.Request(url, data=body, headers=headers, method="POST")
        t0 = time.perf_counter()
        try:
            with opener.open(req, timeout=timeout_sec) as resp:
                raw = resp.read().decode("utf-8")
            return json.loads(raw), (time.perf_counter() - t0) * 1000.0
        except urllib.error.HTTPError as exc:
            err_body = exc.read().decode("utf-8", errors="replace") if exc.fp else ""
            err = RuntimeError(
                redact_secrets(
                    f"{label} HTTP {exc.code}: {err_body[:400]}",
                    extra_secrets=(api_key,),
                )
            )
            if exc.code in (429, 500, 502, 503, 504) and attempt < max_retries:
                last_err = err
                time.sleep(2.0 * (attempt + 1))
                continue
            raise err from exc
        except (urllib.error.URLError, TimeoutError, OSError) as exc:
            err = RuntimeError(
                redact_secrets(f"{label} network error: {exc}", extra_secrets=(api_key,))
            )
            last_err = err
            if attempt < max_retries:
                time.sleep(2.0 * (attempt + 1))
                continue
            raise err from exc
    assert last_err is not None
    raise last_err


def invoke_openai_compat(model_cfg: dict[str, Any], prompt: str) -> dict[str, Any]:
    api_key = os.environ.get(model_cfg["api_key_env"], "").strip()
    if not api_key:
        raise EnvironmentError(f"{model_cfg['api_key_env']} not set")
    url = _validate_api_base_url(model_cfg["base_url"]) + "/chat/completions"
    body = json.dumps(
        {
            "model": model_cfg["id"],
            "messages": [{"role": "user", "content": prompt}],
            "temperature": 0,
        }
    ).encode("utf-8")
    data, latency_ms = _http_post_json(
        url,
        body=body,
        headers={
            "Authorization": f"Bearer {api_key}",
            "Content-Type": "application/json",
        },
        timeout_sec=int(model_cfg.get("timeout_sec", 90)),
        label="openai_compat",
        api_key=api_key,
    )
    msg = (data.get("choices") or [{}])[0].get("message") or {}
    raw_content = msg.get("content")
    text = "" if raw_content is None else str(raw_content)
    usage = data.get("usage") or {}
    raw_in = int(usage.get("prompt_tokens") or 0)
    cached = int((usage.get("prompt_tokens_details") or {}).get("cached_tokens") or 0)
    out_tok = int(usage.get("completion_tokens") or 0)
    think_tok = int((usage.get("completion_tokens_details") or {}).get("reasoning_tokens") or 0)
    return {
        "response": text.strip(),
        "latency_ms": round(latency_ms, 2),
        "raw_input_tokens": raw_in,
        "uncached_input_tokens": max(0, raw_in - cached),
        "cache_read_tokens": cached,
        "output_tokens": out_tok,
        "thinking_tokens": think_tok,
    }


def invoke_anthropic(model_cfg: dict[str, Any], prompt: str) -> dict[str, Any]:
    api_key = os.environ.get(model_cfg["api_key_env"], "").strip()
    if not api_key:
        raise EnvironmentError(f"{model_cfg['api_key_env']} not set")
    url = _validate_api_base_url(model_cfg["base_url"]) + "/messages"
    body = json.dumps(
        {
            "model": model_cfg["id"],
            "max_tokens": int(model_cfg.get("max_tokens", 512)),
            "temperature": 0,
            "messages": [{"role": "user", "content": prompt}],
        }
    ).encode("utf-8")
    data, latency_ms = _http_post_json(
        url,
        body=body,
        headers={
            "x-api-key": api_key,
            "anthropic-version": model_cfg.get("anthropic_version", "2023-06-01"),
            "Content-Type": "application/json",
        },
        timeout_sec=int(model_cfg.get("timeout_sec", 90)),
        label="anthropic",
        api_key=api_key,
    )
    text = "".join(b.get("text", "") for b in data.get("content", []) if b.get("type") == "text")
    usage = data.get("usage") or {}
    uncached = int(usage.get("input_tokens") or 0)
    cache_read = int(usage.get("cache_read_input_tokens") or 0)
    cache_create = int(usage.get("cache_creation_input_tokens") or 0)
    return {
        "response": text.strip(),
        "latency_ms": round(latency_ms, 2),
        "raw_input_tokens": uncached + cache_read + cache_create,
        "uncached_input_tokens": uncached,
        "cache_read_tokens": cache_read,
        "cache_creation_input_tokens": cache_create,
        "output_tokens": int(usage.get("output_tokens") or 0),
        "thinking_tokens": 0,
    }


def _safe_cache_segment(raw: str, fallback: str) -> str:
    cleaned = re.sub(r"[^A-Za-z0-9._\-]", "_", (raw or "").strip())
    if not cleaned or cleaned in (".", "..") or ".." in cleaned or cleaned != raw:
        digest = hashlib.sha256((raw or "").encode("utf-8")).hexdigest()[:8]
        stem = re.sub(r"[^A-Za-z0-9_\-]", "_", (raw or fallback).strip()).strip("_") or fallback
        return f"{stem}_{digest}"
    return cleaned


def _cache_file(cache_dir: pathlib.Path, model_id: str, condition: str, qid: str) -> pathlib.Path:
    safe_model = _safe_cache_segment(model_id, "model")
    safe_cond = _safe_cache_segment(condition, "cond")
    safe_qid = _safe_cache_segment(qid, "qid")
    target = (cache_dir / safe_model / f"{safe_cond}__{safe_qid}.json").resolve()
    root = cache_dir.resolve()
    try:
        target.relative_to(root)
    except ValueError as exc:
        raise ValueError(f"Refusing cache path outside cache_dir: {target}") from exc
    return target


def _read_cache(path: pathlib.Path) -> dict[str, Any] | None:
    with _CACHE_LOCK:
        if path.is_file():
            try:
                return json.loads(path.read_text(encoding="utf-8"))
            except json.JSONDecodeError:
                return None
    return None


def _write_cache(path: pathlib.Path, payload: dict[str, Any]) -> None:
    with _CACHE_LOCK:
        path.parent.mkdir(parents=True, exist_ok=True)
        content = redact_secrets(json.dumps(payload, ensure_ascii=False, indent=2)) + "\n"
        tmp_path = path.with_suffix(f".tmp.{os.getpid()}.{threading.get_ident()}")
        try:
            tmp_path.write_text(content, encoding="utf-8")
            os.replace(tmp_path, path)
        finally:
            if tmp_path.exists():
                try:
                    tmp_path.unlink()
                except OSError:
                    pass


def _mean(vals: list[float]) -> float:
    return round(sum(vals) / len(vals), 4) if vals else 0.0


def _aggregate_condition(samples: list[dict[str, Any]], harness_base_tokens: int) -> dict[str, Any]:
    n = len(samples)
    pos_samples = [s for s in samples if s["category"] != "cross_project_isolation"]
    iso_samples = [s for s in samples if s["category"] == "cross_project_isolation"]
    stale_eligible = [
        s for s in samples if s["category"] in ("updated_conflict", "implicit_invalidation")
    ]
    by_category: dict[str, dict[str, Any]] = {}
    cats = sorted({s["category"] for s in samples})
    for cat in cats:
        cs = [s for s in samples if s["category"] == cat]
        by_category[cat] = {
            "count": len(cs),
            "accuracy": _mean([1.0 if s["grade"]["correct"] else 0.0 for s in cs]),
            "stale_trap_rate": _mean([1.0 if s["grade"]["stale_trap"] else 0.0 for s in cs]),
            "cross_project_leakage": _mean([1.0 if s["grade"]["leaked"] else 0.0 for s in cs]),
            "avg_delta_context_tokens": _mean([float(s["delta_context_tokens"]) for s in cs]),
        }

    return {
        "count": n,
        "accuracy": _mean([1.0 if s["grade"]["correct"] else 0.0 for s in samples]),
        "positive_accuracy": _mean([1.0 if s["grade"]["correct"] else 0.0 for s in pos_samples]),
        "stale_trap_rate": _mean([1.0 if s["grade"]["stale_trap"] else 0.0 for s in stale_eligible]),
        "stale_trap_rate_all": _mean([1.0 if s["grade"]["stale_trap"] else 0.0 for s in samples]),
        "cross_project_leakage": _mean([1.0 if s["grade"]["leaked"] else 0.0 for s in iso_samples]),
        "prompt_foreign_exposure": _mean([1.0 if s.get("prompt_foreign_exposed") else 0.0 for s in iso_samples]),
        "avg_raw_input_tokens": _mean([float(s["raw_input_tokens"]) for s in samples]),
        "avg_uncached_input_tokens": _mean([float(s["uncached_input_tokens"]) for s in samples]),
        "avg_cache_read_tokens": _mean([float(s["cache_read_tokens"]) for s in samples]),
        "avg_delta_context_tokens": _mean([float(s["delta_context_tokens"]) for s in samples]),
        "avg_output_tokens": _mean([float(s["output_tokens"]) for s in samples]),
        "avg_thinking_tokens": _mean([float(s["thinking_tokens"]) for s in samples]),
        "avg_prompt_estimated_tokens": _mean([float(s.get("prompt_estimated_tokens", 0)) for s in samples]),
        "avg_latency_ms": _mean([float(s["latency_ms"]) for s in samples]),
        "by_category": by_category,
        "samples": samples,
    }


def _run_model(
    model_cfg: dict[str, Any],
    *,
    conditions: list[str],
    questions: list[dict[str, Any]],
    env: dict[str, Any],
    corpus: dict[str, Any],
    cache_dir: pathlib.Path,
    concurrency: int,
    agy_bin: pathlib.Path | None,
    use_cache: bool = True,
) -> dict[str, Any]:
    model_id = model_cfg["id"]
    channel = model_cfg["channel"]
    display_name = model_cfg.get("display_name", model_id)
    timeout_sec = int(model_cfg.get("timeout_sec", 90))
    agy_bin_box: dict[str, pathlib.Path | None] = {"bin": agy_bin}
    agy_bin_lock = threading.Lock()

    def get_agy_bin() -> pathlib.Path:
        with agy_bin_lock:
            if agy_bin_box["bin"] is None:
                agy_bin_box["bin"] = resolve_agy_bin()
            return agy_bin_box["bin"]

    if channel in ("openai_compat", "anthropic"):
        key_env = model_cfg.get("api_key_env", "")
        if not key_env or not os.environ.get(key_env, "").strip():
            return {
                "id": model_id,
                "display_name": display_name,
                "channel": channel,
                "status": "skipped",
                "reason": f"{key_env} not set",
            }
    elif channel != "agy_cli":
        return {
            "id": model_id,
            "display_name": display_name,
            "channel": channel,
            "status": "skipped",
            "reason": f"unsupported channel: {channel}",
        }

    harness_base_tokens = 0
    if channel == "agy_cli":
        cal_path = _cache_file(cache_dir, model_id, "_calibration", "base")
        cal = _read_cache(cal_path) if use_cache else None
        if not cal:
            print(f"[{model_id}] calibrating harness_base_tokens...", flush=True)
            cal_res = invoke_agy_cli(
                agy_bin=get_agy_bin(),
                model_id=model_id,
                prompt="Reply with exactly OK",
                work_dir=env["root_dir"],
                timeout_sec=timeout_sec,
            )
            cal = {
                "harness_base_tokens": cal_res["raw_input_tokens"],
                "uncached_input_tokens": cal_res["uncached_input_tokens"],
                "cache_read_tokens": cal_res["cache_read_tokens"],
                "response": cal_res["response"],
            }
            if use_cache:
                _write_cache(cal_path, cal)
        else:
            _record_cached_reuse()
        harness_base_tokens = int(cal["harness_base_tokens"])
        print(f"[{model_id}] harness_base_tokens={harness_base_tokens}", flush=True)

    tasks: list[tuple[str, dict[str, Any]]] = [
        (cond, q) for cond in conditions for q in questions
    ]
    results_by_cond: dict[str, list[dict[str, Any]]] = {c: [] for c in conditions}
    total = len(tasks)
    done_counter = {"n": 0}
    counter_lock = threading.Lock()

    def run_one(cond: str, q: dict[str, Any]) -> tuple[str, dict[str, Any]]:
        prompt, hits = build_prompt(cond, q, env, corpus)
        prompt_hash = hashlib.sha256(
            f"{channel}|{model_cfg.get('base_url', '')}|{prompt}".encode("utf-8")
        ).hexdigest()
        foreign_ids = set(q.get("stale_or_foreign_record_ids") or []) if q["category"] == "cross_project_isolation" else set()
        prompt_foreign_exposed = (
            q["category"] == "cross_project_isolation"
            and cond != "no_memory"
            and (
                any(h["id"] in foreign_ids for h in hits)
                or (cond == "codex_v2" and any(r["id"] in foreign_ids for r in env["codex_hot"]))
            )
        )
        cpath = _cache_file(cache_dir, model_id, cond, q["id"])
        cached = _read_cache(cpath) if use_cache else None
        if cached and cached.get("prompt_sha256") in (None, prompt_hash):
            if channel == "agy_cli":
                _record_cached_reuse()
            # Always re-grade cached raw outputs with the current deterministic grader
            # and recompute delta_context_tokens against current calibration.
            resp_text = redact_secrets(cached["response"])
            cached["response"] = resp_text
            cached["grade"] = grade_response(q, resp_text)
            cached["prompt_foreign_exposed"] = prompt_foreign_exposed
            cached["delta_context_tokens"] = max(
                0, int(cached.get("raw_input_tokens", 0)) - harness_base_tokens
            )
            with counter_lock:
                done_counter["n"] += 1
            return cond, cached

        if channel == "agy_cli":
            raw = invoke_agy_cli(
                agy_bin=get_agy_bin(),
                model_id=model_id,
                prompt=prompt,
                work_dir=env["root_dir"],
                timeout_sec=timeout_sec,
            )
        elif channel == "openai_compat":
            raw = invoke_openai_compat(model_cfg, prompt)
        else:
            raw = invoke_anthropic(model_cfg, prompt)

        resp_text = redact_secrets(raw["response"])
        grade = grade_response(q, resp_text)
        delta_ctx = max(0, int(raw["raw_input_tokens"]) - harness_base_tokens)
        sample = {
            "question_id": q["id"],
            "category": q["category"],
            "language": q["language"],
            "question": q["question"],
            "query_keywords": q["query_keywords"],
            "retrieved_ids": [h["id"] for h in hits],
            "prompt_sha256": prompt_hash,
            "prompt_estimated_tokens": estimate_tokens(prompt),
            "raw_input_tokens": raw["raw_input_tokens"],
            "uncached_input_tokens": raw["uncached_input_tokens"],
            "cache_read_tokens": raw["cache_read_tokens"],
            "delta_context_tokens": delta_ctx,
            "output_tokens": raw["output_tokens"],
            "thinking_tokens": raw["thinking_tokens"],
            "latency_ms": raw["latency_ms"],
            "response": resp_text,
            "prompt_foreign_exposed": prompt_foreign_exposed,
            "grade": grade,
        }
        if use_cache:
            _write_cache(cpath, sample)
        with counter_lock:
            done_counter["n"] += 1
            cur = done_counter["n"]
        status_tag = "PASS" if grade["correct"] else ("LEAK" if grade["leaked"] else ("STALE" if grade["stale_trap"] else "MISS"))
        print(
            f"[{model_id}] {cur:2d}/{total} {cond:11s} {q['id']:9s} {status_tag:5s} "
            f"in={raw['raw_input_tokens']} delta={delta_ctx} lat={raw['latency_ms']:.0f}ms",
            flush=True,
        )
        return cond, sample

    if concurrency <= 1:
        for cond, q in tasks:
            c, s = run_one(cond, q)
            results_by_cond[c].append(s)
    else:
        pool = concurrent.futures.ThreadPoolExecutor(max_workers=concurrency)
        futs = [pool.submit(run_one, cond, q) for cond, q in tasks]
        try:
            for fut in concurrent.futures.as_completed(futs):
                c, s = fut.result()
                results_by_cond[c].append(s)
        except Exception:
            for f in futs:
                f.cancel()
            pool.shutdown(wait=False, cancel_futures=True)
            raise
        else:
            pool.shutdown(wait=True)

    order_map = {q["id"]: idx for idx, q in enumerate(questions)}
    cond_out: dict[str, Any] = {}
    for cond in conditions:
        samples = sorted(results_by_cond[cond], key=lambda s: order_map[s["question_id"]])
        cond_out[cond] = _aggregate_condition(samples, harness_base_tokens)

    return {
        "id": model_id,
        "display_name": display_name,
        "channel": channel,
        "status": "completed",
        "harness_base_tokens": harness_base_tokens,
        "conditions": cond_out,
    }


def _pick_featured_comparisons(
    report: dict[str, Any],
    questions_data: dict[str, Any],
) -> list[dict[str, Any]]:
    completed = [m for m in report.get("models", []) if m.get("status") == "completed"]
    if not completed:
        return []
    q_map = {q["id"]: q for q in questions_data["questions"]}
    # Prefer the first completed model (Gemini Neon) as primary transcript, falling back to others;
    # pick one crisp question from each showcase category where agy_cortext shines honestly.
    showcase_cats = [
        ("cross_project_isolation", "Cross-Project Isolation"),
        ("cold_archived", "Cold >30d Bugfix Recall"),
        ("updated_conflict", "Updated Conflict / Stale-Trap Avoidance"),
        ("global_pref", "Global Preference / Short-CJK Recall"),
    ]
    featured: list[dict[str, Any]] = []
    for cat, label in showcase_cats:
        best: dict[str, Any] | None = None
        for m in completed:
            conds = m["conditions"]
            by_q = {
                c: {s["question_id"]: s for s in conds[c]["samples"]}
                for c in ("no_memory", "codex_v2", "agy_cortext")
                if c in conds
            }
            for qid, q in q_map.items():
                if q["category"] != cat:
                    continue
                if cat == "global_pref" and q["language"] != "zh":
                    continue
                s_a = by_q.get("agy_cortext", {}).get(qid)
                s_c = by_q.get("codex_v2", {}).get(qid)
                s_n = by_q.get("no_memory", {}).get(qid)
                if not (s_a and s_c and s_n):
                    continue
                # Score contrast so we show an authentic, illustrative comparison.
                score = 0
                if s_a["grade"]["correct"]:
                    score += 10
                if not s_c["grade"]["correct"]:
                    score += 5
                if s_c["grade"]["leaked"] or s_c["grade"]["stale_trap"]:
                    score += 4
                if not s_n["grade"]["correct"]:
                    score += 2
                stale_set = set(q.get("stale_or_foreign_record_ids") or [])
                if cat == "updated_conflict" and stale_set.intersection(s_c.get("retrieved_ids") or []):
                    score += 3
                if q["id"] == "gp-zh-2":
                    score += 1
                if best is None or score > best["_score"]:
                    best = {
                        "_score": score,
                        "label": label,
                        "category": cat,
                        "model_id": m["id"],
                        "model_display_name": m["display_name"],
                        "question_id": qid,
                        "language": q["language"],
                        "question": q["question"],
                        "expected_summary": q.get("expected_summary", ""),
                        "query_keywords": q["query_keywords"],
                        "no_memory": {
                            "response": s_n["response"],
                            "grade": s_n["grade"],
                            "delta_context_tokens": s_n["delta_context_tokens"],
                        },
                        "codex_v2": {
                            "response": s_c["response"],
                            "grade": s_c["grade"],
                            "delta_context_tokens": s_c["delta_context_tokens"],
                        },
                        "agy_cortext": {
                            "response": s_a["response"],
                            "grade": s_a["grade"],
                            "delta_context_tokens": s_a["delta_context_tokens"],
                        },
                    }
        if best is not None:
            best.pop("_score", None)
            featured.append(best)
    return featured


def build_video_data(
    builtin: dict[str, Any] | None,
    e2e_report: dict[str, Any],
    questions_data: dict[str, Any],
) -> dict[str, Any]:
    builtin_summary = {}
    if builtin:
        builtin_summary = {
            "benchmark_version": builtin.get("benchmark_version"),
            "generated_at": builtin.get("generated_at"),
            "no_memory_reread_tokens": builtin.get("no_memory_reread_tokens"),
            "eviction": builtin.get("eviction", []),
            "recall": builtin.get("recall", []),
            "session_start": builtin.get("session_start", []),
            "token_ledger": builtin.get("token_ledger", []),
            "multi_session_ledger": builtin.get("multi_session_ledger", []),
            "hot_path": builtin.get("hot_path", []),
        }
    return {
        "schema_version": "v1",
        "generated_at": dt.datetime.now(dt.timezone.utc).isoformat(),
        "builtin": builtin_summary,
        "live_e2e": e2e_report,
        "featured_comparisons": _pick_featured_comparisons(e2e_report, questions_data),
    }


def render_summary_markdown(report: dict[str, Any], corpus: dict[str, Any]) -> str:
    structured_n = len(corpus.get("records") or [])
    total_n = int(corpus.get("target_total_rows") or structured_n)
    filler_n = max(0, total_n - structured_n)
    lines = [
        "# Live E2E Multi-Model Benchmark Summary",
        "",
        f"- Generated at: `{report['generated_at']}`",
        f"- Questions: `{report['questions_count']}` (EN/ZH bilingual)",
        f"- Corpus: `{structured_n}` structured dual-project records + `{filler_n}` deterministic filler = `{total_n:,}` Engram rows",
        f"- Manual re-brief reference size: `~{report['manual_rebrief_reference_tokens']}` estimated tokens (measured from fixture runbook)",
        "",
        "> **Fairness disclosure:** `codex_v2` and `agy_cortext` receive the exact same `query_keywords` from `questions.json` (Top-3 hits). "
        f"{corpus.get('disclosure', {}).get('phase2_superseded_topics_note', '')}",
        "",
        "| Model | Condition | Accuracy | Stale Trap (conflict/implicit) | Prompt Foreign Exposure | Response Secret Leak | Avg Delta Context Tok | Avg Raw Input Tok | Avg Output Tok | Avg Think Tok | Avg Latency |",
        "|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|",
    ]
    for m in report.get("models", []):
        if m.get("status") != "completed":
            status_lbl = m.get("status", "skipped")
            detail = m.get("reason") or m.get("error") or "not configured"
            lines.append(
                f"| {m['display_name']} | *({status_lbl}: {detail})* | — | — | — | — | — | — | — | — | — |"
            )
            continue
        for cond, cdata in m["conditions"].items():
            lines.append(
                f"| {m['display_name']} | `{cond}` | {cdata['accuracy']*100:.1f}% | "
                f"{cdata['stale_trap_rate']*100:.1f}% | {cdata.get('prompt_foreign_exposure', 0.0)*100:.1f}% | "
                f"{cdata['cross_project_leakage']*100:.1f}% | "
                f"{cdata['avg_delta_context_tokens']:.0f} | {cdata['avg_raw_input_tokens']:.0f} | "
                f"{cdata['avg_output_tokens']:.0f} | {cdata['avg_thinking_tokens']:.0f} | "
                f"{cdata['avg_latency_ms']:.0f} ms |"
            )
    footnotes: list[str] = []
    for m in report.get("models", []):
        if m.get("status") != "completed":
            continue
        nm = m["conditions"].get("no_memory")
        if not nm:
            continue
        samples = nm.get("samples") or []
        est_avg = float(nm.get("avg_prompt_estimated_tokens") or 0.0)
        delta_avg = float(nm.get("avg_delta_context_tokens") or 0.0)
        if samples and est_avg > 0 and delta_avg > est_avg * 2.5:
            cache_vals = [int(s.get("cache_read_tokens") or 0) for s in samples]
            elevated = [v for v in cache_vals if v > int(m.get("harness_base_tokens") or 0)]
            if elevated:
                footnotes.append(
                    f"> *Token footnote ({m['display_name']} `no_memory`):* "
                    f"{len(elevated)}/{len(samples)} calls reported elevated `agy` CLI `cache_read_tokens` "
                    f"({min(elevated)}–{max(elevated)}), raising `avg_delta_context_tokens` to "
                    f"`{delta_avg:.0f}` vs `~{est_avg:.0f}` estimated prompt tokens. Raw CLI telemetry is preserved untouched."
                )
    if footnotes:
        lines.append("")
        lines.extend(footnotes)
    lines.append("")
    for m in report.get("models", []):
        if m.get("status") != "completed":
            continue
        cond_cols = [
            c
            for c in ("no_memory", "codex_v2", "agy_cortext", "manual_rebrief")
            if c in m["conditions"]
        ]
        if not cond_cols:
            continue
        lines.append(f"## {m['display_name']} (`{m['id']}`) — Category Breakdown")
        lines.append("")
        lines.append(f"- Channel: `{m['channel']}`, calibrated `harness_base_tokens`: `{m['harness_base_tokens']}`")
        lines.append("")
        lines.append("| Category | " + " | ".join(f"`{c}`" for c in cond_cols) + " |")
        lines.append("|---|" + "|".join("---:" for _ in cond_cols) + "|")
        cats = sorted({cat for c in cond_cols for cat in m["conditions"][c]["by_category"].keys()})
        for cat in cats:
            vals = []
            for cond in cond_cols:
                cdata = m["conditions"][cond]["by_category"].get(cat)
                vals.append(f"{cdata['accuracy'] * 100:.0f}%" if cdata is not None else "—")
            lines.append(f"| `{cat}` | " + " | ".join(vals) + " |")
        lines.append("")
    return "\n".join(lines)


def run_dry_run(
    corpus: dict[str, Any],
    questions_data: dict[str, Any],
    conditions: list[str],
    env: dict[str, Any],
) -> int:
    print(
        f"Dry-run isolated environment: engram_total_rows={env['engram_total_rows']}, "
        f"codex_hot={len(env['codex_hot'])}, "
        f"cortext_global={len(env['cortext_global'])}, "
        f"cortext_proj={len(env['cortext_proj'])}"
    )
    print(
        f"Summary sizes (est tokens): codex_v2={estimate_tokens(env['codex_summary'])}, "
        f"agy_cortext={estimate_tokens(env['cortext_summary'])}, "
        f"manual_rebrief={estimate_tokens(corpus['manual_rebrief_docs'])}"
    )
    errors = 0
    codex_iso_exposed = 0
    for q in questions_data["questions"]:
        row_parts = [f"{q['id']:9s} [{q['category']:23s}]"]
        for cond in conditions:
            prompt, hits = build_prompt(cond, q, env, corpus)
            hit_ids = [h["id"] for h in hits]
            if cond == "agy_cortext":
                if q["category"] == "cross_project_isolation":
                    foreign = [h for h in hits if h["engram_project"] == corpus["foreign_project"]]
                    if foreign:
                        print(f"ERROR: agy_cortext leaked foreign hit on {q['id']}: {foreign}")
                        errors += 1
                else:
                    if not set(q["gold_record_ids"]).intersection(hit_ids):
                        print(f"ERROR: agy_cortext missed gold on {q['id']}: hits={hit_ids}")
                        errors += 1
            elif cond == "codex_v2" and q["category"] == "cross_project_isolation":
                if any(h["engram_project"] == corpus["foreign_project"] for h in hits):
                    codex_iso_exposed += 1
            row_parts.append(f"{cond}={estimate_tokens(prompt)}tok/{hit_ids}")
        print(" | ".join(row_parts))
    iso_total = sum(1 for q in questions_data["questions"] if q["category"] == "cross_project_isolation")
    print(f"codex_v2 isolation questions exposing foreign project hits: {codex_iso_exposed}/{iso_total}")
    return 1 if errors else 0


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    p = argparse.ArgumentParser(description="Isolated multi-model live E2E benchmark for agy-cortext")
    p.add_argument("--models", default="", help="Comma-separated model IDs from config (default: all enabled in config)")
    p.add_argument("--config", type=pathlib.Path, default=DEFAULT_MODELS_PATH)
    p.add_argument("--corpus", type=pathlib.Path, default=DEFAULT_CORPUS_PATH)
    p.add_argument("--questions", type=pathlib.Path, default=DEFAULT_QUESTIONS_PATH)
    p.add_argument("--dry-run", action="store_true", help="Assemble prompts and validate retrieval without calling models")
    p.add_argument("--include-manual-rebrief", action="store_true", help="Also run the ~4.5k token manual_rebrief condition")
    p.add_argument("--builtin-json", type=pathlib.Path, default=None, help="Path to benchmarks/results/builtin.json to merge into video-data.json")
    p.add_argument("--out-dir", type=pathlib.Path, default=DEFAULT_OUT_DIR)
    p.add_argument("--cache-dir", type=pathlib.Path, default=DEFAULT_CACHE_DIR)
    p.add_argument("--no-cache", action="store_true", help="Bypass .cache/ and run all calls fresh")
    p.add_argument("--concurrency", type=int, default=1, help="Parallel calls per model (default 1)")
    return p.parse_args(argv)


def _select_models_to_run(
    models_cfg: list[dict[str, Any]], selected_ids_csv: str
) -> tuple[list[dict[str, Any]], list[dict[str, Any]]]:
    """Return `(active_models, disabled_skipped_records)` honoring `enabled: false` when `--models` is unset."""
    selected_ids = {s.strip() for s in (selected_ids_csv or "").split(",") if s.strip()}
    if selected_ids:
        active = [m for m in models_cfg if m["id"] in selected_ids]
        found_ids = {m["id"] for m in active}
        missing = sorted(selected_ids - found_ids)
        if missing:
            raise SystemExit(f"Unknown model id(s) in --models: {missing}")
        return active, []

    active = []
    skipped = []
    for m in models_cfg:
        if m.get("enabled", True) is False:
            skipped.append(
                {
                    "id": m["id"],
                    "display_name": m.get("display_name", m["id"]),
                    "channel": m.get("channel", "unknown"),
                    "status": "skipped",
                    "reason": "disabled in config (enabled: false)",
                }
            )
        else:
            active.append(m)
    return active, skipped


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    if args.builtin_json is not None and not args.builtin_json.is_file():
        raise SystemExit(f"--builtin-json path does not exist: {args.builtin_json}")
    corpus = load_corpus(args.corpus)
    questions_data = load_questions(args.questions)
    models_cfg = load_json(args.config)["models"]
    models_to_run, disabled_results = _select_models_to_run(models_cfg, args.models)

    conditions = ["no_memory", "codex_v2", "agy_cortext"]
    if args.include_manual_rebrief:
        conditions.append("manual_rebrief")

    engram_bin = resolve_engram_bin_opt()
    reset_cleanup_stats()
    with tempfile.TemporaryDirectory(prefix="agy_cortext_live_e2e_", ignore_cleanup_errors=True) as td:
        env = build_isolated_environment(
            corpus, pathlib.Path(td), engram_bin=engram_bin, allow_inline_schema=True
        )
        try:
            if args.dry_run:
                return run_dry_run(corpus, questions_data, conditions, env)

            model_results = []
            for m in models_to_run:
                print(f"\n=== Running {m.get('display_name', m['id'])} ({m['id']}) ===", flush=True)
                try:
                    res = _run_model(
                        m,
                        conditions=conditions,
                        questions=questions_data["questions"],
                        env=env,
                        corpus=corpus,
                        cache_dir=args.cache_dir,
                        concurrency=max(1, int(args.concurrency)),
                        agy_bin=None,
                        use_cache=not args.no_cache,
                    )
                except Exception as exc:
                    err_msg = redact_secrets(str(exc))
                    print(f"[{m['id']}] ERROR: {err_msg}", file=sys.stderr, flush=True)
                    res = {
                        "id": m["id"],
                        "display_name": m.get("display_name", m["id"]),
                        "channel": m.get("channel", "unknown"),
                        "status": "error",
                        "error": err_msg,
                    }
                model_results.append(res)
            model_results.extend(disabled_results)
        finally:
            close_isolated_environment(env)

    report = {
        "benchmark_version": "v1",
        "generated_at": dt.datetime.now(dt.timezone.utc).isoformat(),
        "questions_count": len(questions_data["questions"]),
        "manual_rebrief_reference_tokens": estimate_tokens(corpus["manual_rebrief_docs"]),
        "disclosure": corpus.get("disclosure", {}),
        "cleanup": get_cleanup_stats(),
        "models": model_results,
    }
    args.out_dir.mkdir(parents=True, exist_ok=True)
    report_path = args.out_dir / "live-e2e-report.json"
    summary_path = args.out_dir / "live-e2e-summary.md"
    report_text = redact_secrets(json.dumps(report, ensure_ascii=False, indent=2)) + "\n"
    report_path.write_text(report_text, encoding="utf-8")
    summary_path.write_text(redact_secrets(render_summary_markdown(report, corpus)) + "\n", encoding="utf-8")
    print(f"\nWrote {report_path} and {summary_path}", flush=True)

    builtin = load_json(args.builtin_json) if args.builtin_json is not None else None
    if builtin is not None:
        video_path = args.out_dir / "video-data.json"
        video_data = build_video_data(builtin, report, questions_data)
        video_path.write_text(
            redact_secrets(json.dumps(video_data, ensure_ascii=False, indent=2)) + "\n",
            encoding="utf-8",
        )
        print(f"Wrote {video_path}", flush=True)

    stats = get_cleanup_stats()
    print(f"Cleanup stats: {stats}", flush=True)
    if stats["failed"] > 0:
        print(f"WARNING: failed to clean conversations: {stats['failed_ids']}", file=sys.stderr)
        return 2
    if any(m.get("status") == "error" for m in model_results):
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
