//! Markdown, JSON, and JSONL report formatters.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde_json::json;

use crate::metrics::{BenchmarkReport, CategoryBreakdown};

fn fmt_opt_pct(val: Option<f64>, decimals: usize) -> String {
    match val {
        Some(v) => format!("{:.prec$}%", v * 100.0, prec = decimals),
        None => "n/a".into(),
    }
}

fn fmt_category_cell(c: Option<&CategoryBreakdown>) -> String {
    let Some(c) = c else {
        return "n/a".into();
    };
    if c.queries_positive == 0 && c.queries_negative > 0 {
        return format!("abst {}", fmt_opt_pct(c.abstention_acc, 0));
    }
    let mut parts = vec![format!("H@5 {:.0}%", c.hit_at_5 * 100.0)];
    if let Some(contam) = c.contamination_at_5 {
        parts.push(format!("C@5 {:.0}%", contam * 100.0));
    }
    if let Some(abst) = c.abstention_acc {
        parts.push(format!("abst {:.0}%", abst * 100.0));
    }
    parts.join(" / ")
}

fn fmt_opt_f64(val: Option<f64>, decimals: usize) -> String {
    match val {
        Some(v) => format!("{v:.decimals$}"),
        None => "n/a".into(),
    }
}

fn pct_delta(base: usize, cand: usize) -> String {
    if base == 0 {
        return "n/a".into();
    }
    let delta = (cand as f64 - base as f64) / base as f64 * 100.0;
    format!("{delta:+.1}%")
}

fn ordered_categories(report: &BenchmarkReport) -> Vec<String> {
    let preferred = [
        "global_pref",
        "decision",
        "updated_conflict",
        "implicit_invalidation",
        "cold_archived",
        "short_cjk",
        "cross_project_isolation",
        "negative_abstention",
    ];
    let mut all: Vec<String> = report
        .recall
        .iter()
        .flat_map(|r| r.by_category.iter().map(|c| c.category.clone()))
        .collect();
    all.sort();
    all.dedup();

    let mut ordered = Vec::with_capacity(all.len());
    for p in preferred {
        if let Some(pos) = all.iter().position(|c| c == p) {
            ordered.push(all.remove(pos));
        }
    }
    ordered.extend(all);
    ordered
}

fn ordered_languages(report: &BenchmarkReport) -> Vec<String> {
    let mut langs: Vec<String> = report
        .recall
        .iter()
        .flat_map(|r| r.by_language.iter().map(|c| c.category.clone()))
        .collect();
    langs.sort();
    langs.dedup();
    langs
}

pub fn render_markdown(report: &BenchmarkReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# agy-cortext 4-Way Memory Benchmark");
    let _ = writeln!(out, "- benchmark_version: `{}`", report.benchmark_version);
    let _ = writeln!(out, "- dataset: `{}`", report.dataset_name);
    let _ = writeln!(out, "- generated_at: `{}`", report.generated_at);
    let _ = writeln!(out, "- reference_now: `{}`", report.reference_now);
    let _ = writeln!(out, "- token_mode: `{}`", report.token_mode);
    if report.no_memory_reread_tokens > 0 {
        let _ = writeln!(
            out,
            "- no_memory_reread_tokens: `{}` / session",
            report.no_memory_reread_tokens
        );
    }
    let _ = writeln!(out, "- baseline_note: {}\n", report.baseline_note);

    // Section 0: 30-Second Plain-Language Summary
    let _ = writeln!(out, "## 0. 30-Second Plain-Language Summary");
    let _ = writeln!(out, "| Question | Answer |");
    let _ = writeln!(out, "| :--- | :--- |");

    let tok_answer = if let Some(m100) = report.multi_session_ledger.iter().find(|m| m.sessions == 100) {
        let gw_be = report
            .token_ledger
            .iter()
            .find(|t| t.variant == "agy-cortext-gateway-patch")
            .and_then(|t| t.break_even_sessions_vs_no_memory);
        let be_txt = gw_be
            .map(|n| format!("; 1st Gateway batch breaks even in {n:.1} sessions"))
            .unwrap_or_default();
        format!(
            "vs `no-memory` ({} tok, {} tok/session assumed): `agy-cortext` main chat uses {} tok ({}), Gateway all-in uses {} tok ({}), Native all-in uses {} tok ({}) — vs `codex-v2` main {} / all-in {} ({} consolidation cycles at `min_sessions = 5`{be_txt})",
            m100.no_memory_tokens,
            report.no_memory_reread_tokens,
            m100.cortext_main_tokens,
            pct_delta(m100.no_memory_tokens, m100.cortext_main_tokens),
            m100.cortext_gateway_all_in_tokens,
            pct_delta(m100.no_memory_tokens, m100.cortext_gateway_all_in_tokens),
            m100.cortext_native_all_in_tokens,
            pct_delta(m100.no_memory_tokens, m100.cortext_native_all_in_tokens),
            m100.codex_v2_main_tokens,
            m100.codex_v2_all_in_tokens,
            m100.consolidation_cycles,
        )
    } else {
        "n/a".into()
    };
    let _ = writeln!(out, "| Token Savings (100 sessions) | {tok_answer} |");

    let find_recall = |variant: &str, backend: Option<&str>| {
        report
            .recall
            .iter()
            .find(|r| r.variant == variant && backend.is_none_or(|b| r.backend == b))
    };
    let r_nomem = find_recall("no-memory", None);
    let r_codex = find_recall("codex-v2", None);
    let r_trigram = find_recall("engram-trigram-raw", None);
    let r_v02 = find_recall("agy-memory-v0.2", None);
    let r_cortext = find_recall("agy-cortext", Some("engram-fts5-direct"))
        .or_else(|| find_recall("agy-cortext", None));
    let fmt_r_triple = |r: Option<&crate::metrics::RecallMetrics>| -> String {
        let Some(r) = r else {
            return "n/a".into();
        };
        format!(
            "{:.1}% / {} / {}",
            r.hit_at_5 * 100.0,
            fmt_opt_pct(r.cold_archived_hit_at_5, 1),
            fmt_opt_pct(r.short_cjk_hit_at_5, 1),
        )
    };
    let recall_answer = format!(
        "`no-memory`: {} · `codex-v2`: {} · `agy-memory-v0.2`: {} · `agy-cortext`: {} (ablation `engram-trigram-raw` Short CJK: {})",
        fmt_r_triple(r_nomem),
        fmt_r_triple(r_codex),
        fmt_r_triple(r_v02),
        fmt_r_triple(r_cortext),
        fmt_opt_pct(r_trigram.and_then(|r| r.short_cjk_hit_at_5), 1),
    );
    let _ = writeln!(
        out,
        "| 1,000-Record Recall (Hit@5 / Cold >30d / Short CJK) | {recall_answer} |"
    );

    let leak_answer = format!(
        "`no-memory`: {} · `codex-v2`: {} · `agy-memory-v0.2`: {} · `agy-cortext`: {}",
        fmt_opt_pct(r_nomem.and_then(|r| r.cross_project_leakage), 1),
        fmt_opt_pct(r_codex.and_then(|r| r.cross_project_leakage), 1),
        fmt_opt_pct(r_v02.and_then(|r| r.cross_project_leakage), 1),
        fmt_opt_pct(r_cortext.and_then(|r| r.cross_project_leakage), 1),
    );
    let _ = writeln!(out, "| Cross-Project Leakage | {leak_answer} |");

    let mut speed_parts = Vec::new();
    if let Some(ss_agy) = report.session_start.iter().find(|s| s.variant == "agy-cortext") {
        speed_parts.push(format!("`SessionStart` p50 {:.3} ms", ss_agy.latency.p50_ms));
    }
    if let Some(rc) = r_cortext {
        speed_parts.push(format!(
            "`{}` p50 {:.3} ms (vs `agy-memory-v0.2` {:.3} ms)",
            rc.backend,
            rc.latency.p50_ms,
            r_v02.map(|v| v.latency.p50_ms).unwrap_or(0.0)
        ));
    }
    for hp in report.hot_path.iter().filter(|h| h.variant == "agy-cortext") {
        if let Some(spd) = hp.speedup_vs_baseline {
            speed_parts.push(format!("`{}` {:.2}x ({:.3} ms)", hp.benchmark, spd, hp.latency.p50_ms));
        }
    }
    let speed_answer = if speed_parts.is_empty() {
        "n/a".into()
    } else {
        speed_parts.join(" · ")
    };
    let _ = writeln!(out, "| Speed & Hot-Path vs Originals | {speed_answer} |\n");

    if !report.eviction.is_empty() {
        let _ = writeln!(out, "## 1. Eviction & Selection Replay (Layer 1 — deterministic)");
        let _ = writeln!(
            out,
            "| variant | sel/slots | pruned | hot_recall | total_recall | evict_prec | pin_surv | cited_surv | global_surv | stale_in_sel | hot_tok | cold_tok |"
        );
        let _ = writeln!(
            out,
            "| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"
        );
        for e in &report.eviction {
            let _ = writeln!(
                out,
                "| `{}` | {}/{} | {} | {:.1}% | {:.1}% | {:.1}% | {:.1}% | {} | {:.1}% | {:.1}% | {} | {} |",
                e.variant,
                e.selected_count,
                e.max_hot_slots,
                e.pruned_count,
                e.hot_retention_recall * 100.0,
                e.total_recoverable_recall * 100.0,
                e.eviction_precision * 100.0,
                e.pinned_survival_rate * 100.0,
                fmt_opt_pct(e.cited_survival_rate, 1),
                e.global_pref_survival_rate * 100.0,
                e.stale_contamination_rate * 100.0,
                e.active_pool_tokens,
                e.cold_archive_tokens,
            );
        }
    }

    let _ = writeln!(out, "\n## 2. SessionStart Injection Tokens & Latency");
    let _ = writeln!(
        out,
        "| variant | injected_tok | cap_tok | util | mem_bytes | mem_cap | truncated | p50_ms | p95_ms | p99_ms |"
    );
    let _ = writeln!(
        out,
        "| :--- | ---: | ---: | ---: | ---: | ---: | :---: | ---: | ---: | ---: |"
    );
    for s in &report.session_start {
        let cap = s
            .budget_cap_tokens
            .map(|c| c.to_string())
            .unwrap_or_else(|| "none".into());
        let util = s
            .budget_utilization
            .map(|u| format!("{:.1}%", u * 100.0))
            .unwrap_or_else(|| "n/a".into());
        let mem_cap = s
            .memory_md_cap_bytes
            .map(|c| c.to_string())
            .unwrap_or_else(|| "none".into());
        let _ = writeln!(
            out,
            "| `{}` | {} | {} | {} | {} | {} | {} | {:.3} | {:.3} | {:.3} |",
            s.variant,
            s.injected_tokens,
            cap,
            util,
            s.memory_md_bytes,
            mem_cap,
            if s.truncated { "yes" } else { "no" },
            s.latency.p50_ms,
            s.latency.p95_ms,
            s.latency.p99_ms,
        );
    }

    let _ = writeln!(out, "\n## 3. Recall, Contamination@5, Tokens & Latency");
    let _ = writeln!(
        out,
        "| variant | backend | rows | hit@1 | hit@5 | mrr | contam@5 | abst | leakage | short_cjk | cold_h@5 | q_tok_p50 | q_tok_p95 | p50_ms | p95_ms |"
    );
    let _ = writeln!(
        out,
        "| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"
    );
    for r in &report.recall {
        let _ = writeln!(
            out,
            "| `{}` | `{}` | {} | {:.1}% | {:.1}% | {:.3} | {} | {} | {} | {} | {} | {:.0} | {:.0} | {:.3} | {:.3} |",
            r.variant,
            r.backend,
            r.db_rows,
            r.hit_at_1 * 100.0,
            r.hit_at_5 * 100.0,
            r.mrr,
            fmt_opt_pct(r.contamination_at_5, 1),
            fmt_opt_pct(r.abstention_acc, 1),
            fmt_opt_pct(r.cross_project_leakage, 1),
            fmt_opt_pct(r.short_cjk_hit_at_5, 1),
            fmt_opt_pct(r.cold_archived_hit_at_5, 1),
            r.reply_tokens_p50,
            r.reply_tokens_p95,
            r.latency.p50_ms,
            r.latency.p95_ms,
        );
    }

    let categories = ordered_categories(report);
    if !categories.is_empty() {
        let _ = writeln!(out, "\n### Per-Category Breakdown (Hit@5 / Contam@5 / Abstention)");
        let mut header = String::from("| variant | backend |");
        let mut sep = String::from("| :--- | :--- |");
        for cat in &categories {
            let _ = write!(header, " {cat} |");
            sep.push_str(" :--- |");
        }
        let _ = writeln!(out, "{header}");
        let _ = writeln!(out, "{sep}");
        for r in &report.recall {
            let mut row = format!("| `{}` | `{}` |", r.variant, r.backend);
            for cat in &categories {
                let c = r.by_category.iter().find(|x| x.category == *cat);
                let _ = write!(row, " {} |", fmt_category_cell(c));
            }
            let _ = writeln!(out, "{row}");
        }
    }

    let langs = ordered_languages(report);
    if langs.len() >= 2 {
        let _ = writeln!(out, "\n### Per-Language Breakdown (Hit@5 / Contam@5 / Abstention)");
        let mut header = String::from("| variant | backend |");
        let mut sep = String::from("| :--- | :--- |");
        for lang in &langs {
            let _ = write!(header, " {lang} |");
            sep.push_str(" :--- |");
        }
        let _ = writeln!(out, "{header}");
        let _ = writeln!(out, "{sep}");
        for r in &report.recall {
            let mut row = format!("| `{}` | `{}` |", r.variant, r.backend);
            for lang in &langs {
                let c = r.by_language.iter().find(|x| x.category == *lang);
                let _ = write!(row, " {} |", fmt_category_cell(c));
            }
            let _ = writeln!(out, "{row}");
        }
    }

    if !report.scale_latency.is_empty() {
        let _ = writeln!(out, "\n## 4. Recall Latency & Stability Scale Sweep");
        let _ = writeln!(
            out,
            "| variant | backend | db_rows | queries | hit@5 | mrr | q_tok_p50 | p50_ms | p95_ms | p99_ms |"
        );
        let _ = writeln!(
            out,
            "| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"
        );
        for s in &report.scale_latency {
            let _ = writeln!(
                out,
                "| `{}` | `{}` | {} | {} | {:.1}% | {:.3} | {:.0} | {:.3} | {:.3} | {:.3} |",
                s.variant,
                s.backend,
                s.db_rows,
                s.query_count,
                s.hit_at_5 * 100.0,
                s.mrr,
                s.reply_tokens_p50,
                s.latency.p50_ms,
                s.latency.p95_ms,
                s.latency.p99_ms,
            );
        }
    }

    let _ = writeln!(out, "\n## 5. Token Consumption Ledger (`estimated_offline`)");
    let _ = writeln!(
        out,
        "| variant | phase1_tok | phase2_tok | consol_total | session_start_tok | q_tok_p50 | q_tok_p95 | amort_vs_codex | break_even_no_mem |"
    );
    let _ = writeln!(
        out,
        "| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"
    );
    for t in &report.token_ledger {
        let _ = writeln!(
            out,
            "| `{}` | {} | {} | {} | {} | {:.0} | {:.0} | {} | {} |",
            t.variant,
            t.phase1_prompt_tokens,
            t.phase2_prompt_tokens,
            t.consolidation_total_tokens,
            t.session_start_tokens,
            t.recall_reply_tokens_p50,
            t.recall_reply_tokens_p95,
            fmt_opt_f64(t.amortization_sessions_vs_codex, 1),
            fmt_opt_f64(t.break_even_sessions_vs_no_memory, 1),
        );
    }

    if !report.multi_session_ledger.is_empty() {
        let _ = writeln!(
            out,
            "\n### Multi-Session Cumulative Token Ledger (1 / 10 / 30 / 100 Sessions)"
        );
        let _ = writeln!(
            out,
            "Assumes `no_memory_reread_tokens = {}` tok/session and background consolidation every `min_sessions = 5` sessions.\n",
            report.no_memory_reread_tokens
        );
        let _ = writeln!(
            out,
            "Note: `break_even_no_mem` compares one consolidation batch against per-session savings vs `no_memory_reread_tokens` — at `min_sessions = 5`, values `< 5` break even in steady state (net saving vs `no-memory`), whereas values `> 5` trade slightly more cheap background tokens to reduce flagship main-chat tokens. `amort_vs_codex` compares full per-session main tokens (`session_start_tok + q_tok_p50`) and prints `n/a` when `agy-cortext` main tokens >= `codex-v2`.\n"
        );
        let _ = writeln!(
            out,
            "| sessions | cycles | no_memory | codex_v2_main | codex_v2_all_in | cortext_main | cortext_gw_all_in | cortext_native_all_in |"
        );
        let _ = writeln!(
            out,
            "| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"
        );
        for m in &report.multi_session_ledger {
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {} | {} | {} | {} |",
                m.sessions,
                m.consolidation_cycles,
                m.no_memory_tokens,
                m.codex_v2_main_tokens,
                m.codex_v2_all_in_tokens,
                m.cortext_main_tokens,
                m.cortext_gateway_all_in_tokens,
                m.cortext_native_all_in_tokens,
            );
        }
    }

    if !report.hot_path.is_empty() {
        let _ = writeln!(
            out,
            "\n## 6. Hot-Path Latency (In-Process Handler vs agy-memory v0.2.0)"
        );
        let _ = writeln!(
            out,
            "| benchmark | variant | rows_scanned | p50_ms | p95_ms | p99_ms | speedup | detail |"
        );
        let _ = writeln!(
            out,
            "| :--- | :--- | ---: | ---: | ---: | ---: | ---: | :--- |"
        );
        for h in &report.hot_path {
            let spd = h
                .speedup_vs_baseline
                .map(|s| format!("{s:.2}x"))
                .unwrap_or_else(|| "1.00x (base)".into());
            let _ = writeln!(
                out,
                "| `{}` | `{}` | {} | {:.3} | {:.3} | {:.3} | {} | {} |",
                h.benchmark,
                h.variant,
                h.rows_scanned,
                h.latency.p50_ms,
                h.latency.p95_ms,
                h.latency.p99_ms,
                spd,
                h.detail,
            );
        }
    }

    out
}

pub fn write_json(path: &Path, report: &BenchmarkReport) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let content = serde_json::to_string_pretty(report)?;
    fs::write(path, content).with_context(|| format!("write JSON report {}", path.display()))
}

/// Appends one compact JSONL line per recall variant so runs can be tracked over time.
pub fn append_jsonl(path: &Path, report: &BenchmarkReport) -> Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("open JSONL report {}", path.display()))?;
    for r in &report.recall {
        let ss = report.session_start.iter().find(|s| s.variant == r.variant);
        let tl = report.token_ledger.iter().find(|t| t.variant == r.variant);
        let line = json!({
            "generated_at": report.generated_at,
            "dataset": report.dataset_name,
            "variant": r.variant,
            "backend": r.backend,
            "db_rows": r.db_rows,
            "hit@1": r.hit_at_1,
            "hit@5": r.hit_at_5,
            "mrr": r.mrr,
            "contam@5": r.contamination_at_5,
            "queries_with_stale": r.queries_with_stale,
            "abstention_acc": r.abstention_acc,
            "ss_tok": ss.map(|x| x.injected_tokens),
            "q_tok_p50": r.reply_tokens_p50,
            "q_tok_p95": r.reply_tokens_p95,
            "consol_tok": tl.map(|x| x.consolidation_total_tokens),
            "ss_ms_p95": ss.map(|x| x.latency.p95_ms),
            "recall_ms_p50": r.latency.p50_ms,
            "recall_ms_p95": r.latency.p95_ms,
        });
        writeln!(f, "{line}")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::{HotPathRow, LatencySummary, MultiSessionRow, RecallMetrics, TokenLedger};

    #[test]
    fn render_markdown_includes_summary_isolation_cjk_multisession_and_hot_path() {
        let rep = BenchmarkReport {
            benchmark_version: "v3".into(),
            dataset_name: "builtin".into(),
            no_memory_reread_tokens: 4500,
            recall: vec![
                RecallMetrics {
                    variant: "no-memory".into(),
                    backend: "none".into(),
                    hit_at_5: 0.0,
                    cross_project_leakage: Some(0.0),
                    short_cjk_hit_at_5: Some(0.0),
                    cold_archived_hit_at_5: Some(0.0),
                    abstention_acc: Some(1.0),
                    ..Default::default()
                },
                RecallMetrics {
                    variant: "codex-v2".into(),
                    backend: "hot-markdown-scan".into(),
                    hit_at_5: 0.5,
                    cross_project_leakage: Some(0.5),
                    short_cjk_hit_at_5: Some(0.8),
                    cold_archived_hit_at_5: Some(0.0),
                    abstention_acc: Some(0.5),
                    ..Default::default()
                },
                RecallMetrics {
                    variant: "engram-trigram-raw".into(),
                    backend: "engram-fts5-trigram-only".into(),
                    hit_at_5: 0.7,
                    cross_project_leakage: Some(0.0),
                    short_cjk_hit_at_5: Some(0.0),
                    cold_archived_hit_at_5: Some(1.0),
                    abstention_acc: Some(1.0),
                    ..Default::default()
                },
                RecallMetrics {
                    variant: "agy-memory-v0.2".into(),
                    backend: "engram-ui-full-scan".into(),
                    hit_at_5: 1.0,
                    cross_project_leakage: Some(0.0),
                    short_cjk_hit_at_5: Some(1.0),
                    cold_archived_hit_at_5: Some(1.0),
                    abstention_acc: Some(1.0),
                    ..Default::default()
                },
                RecallMetrics {
                    variant: "agy-cortext".into(),
                    backend: "engram-fts5-direct".into(),
                    hit_at_5: 1.0,
                    cross_project_leakage: Some(0.0),
                    short_cjk_hit_at_5: Some(1.0),
                    cold_archived_hit_at_5: Some(1.0),
                    abstention_acc: Some(1.0),
                    ..Default::default()
                },
            ],
            token_ledger: vec![TokenLedger {
                variant: "agy-cortext-gateway-patch".into(),
                session_start_tokens: 1200,
                consolidation_total_tokens: 9000,
                break_even_sessions_vs_no_memory: Some(2.7),
                ..Default::default()
            }],
            multi_session_ledger: vec![MultiSessionRow {
                sessions: 100,
                consolidation_cycles: 20,
                no_memory_tokens: 450_000,
                codex_v2_main_tokens: 180_000,
                codex_v2_all_in_tokens: 390_000,
                cortext_main_tokens: 150_000,
                cortext_gateway_all_in_tokens: 330_000,
                cortext_native_all_in_tokens: 420_000,
            }],
            hot_path: vec![
                HotPathRow {
                    benchmark: "post_tool_use".into(),
                    variant: "agy-memory-v0.2".into(),
                    detail: "full DOM".into(),
                    rows_scanned: 1,
                    latency: LatencySummary {
                        samples: 25,
                        p50_ms: 0.8,
                        p95_ms: 1.2,
                        p99_ms: 1.5,
                        mean_ms: 0.9,
                    },
                    speedup_vs_baseline: None,
                },
                HotPathRow {
                    benchmark: "post_tool_use".into(),
                    variant: "agy-cortext".into(),
                    detail: "LeanHookPayload".into(),
                    rows_scanned: 1,
                    latency: LatencySummary {
                        samples: 25,
                        p50_ms: 0.05,
                        p95_ms: 0.08,
                        p99_ms: 0.1,
                        mean_ms: 0.06,
                    },
                    speedup_vs_baseline: Some(16.0),
                },
            ],
            ..Default::default()
        };

        let md = render_markdown(&rep);
        assert!(md.contains("## 0. 30-Second Plain-Language Summary"), "missing section 0:\n{md}");
        assert!(md.contains("Cross-Project Leakage"), "missing Cross-Project Leakage:\n{md}");
        assert!(md.contains("Short CJK"), "missing Short CJK:\n{md}");
        assert!(
            md.contains("Multi-Session Cumulative Token Ledger"),
            "missing Multi-Session Cumulative Token Ledger:\n{md}"
        );
        assert!(md.contains("## 6. Hot-Path Latency"), "missing section 6:\n{md}");
    }
}
