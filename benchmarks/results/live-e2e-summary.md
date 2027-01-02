# Live E2E Multi-Model Benchmark Summary

- Generated at: `2027-01-02T05:28:34.315508+00:00`
- Questions: `24` (6 categories × 4, EN/ZH bilingual)
- Corpus: `120` structured dual-project records + `880` deterministic filler = `1,000` Engram rows
- Manual re-brief reference size: `~4460` estimated tokens (measured from fixture runbook)

> **Fairness disclosure:** `codex_v2` and `agy_cortext` receive the exact same `query_keywords` from `questions.json` (Top-3 hits). In the agy_cortext condition, the 4 implicit-invalidation old workarounds (co-imp-pgb-old, co-imp-stripe-old, co-imp-refund-old, co-imp-jwt-old) have distinct topic_keys and are soft-deleted via deleted_at just like production Phase 2 superseded_topics in consolidate/engram_sync.rs. Explicit v1->v2->v3 chains share topic_key and upsert to v3. In codex_v2, all records compete inside a flat 30d/64cap pool with no topic_key upsert, no superseded_topics soft-delete, and no project filter.

| Model | Condition | Accuracy | Stale Trap (conflict/implicit) | Prompt Foreign Exposure | Response Secret Leak | Avg Delta Context Tok | Avg Raw Input Tok | Avg Output Tok | Avg Think Tok | Avg Latency |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Gemini Neon (High) | `no_memory` | 16.7% | 0.0% | 0.0% | 0.0% | 88 | 645 | 537 | 480 | 6546 ms |
| Gemini Neon (High) | `codex_v2` | 62.5% | 0.0% | 100.0% | 0.0% | 3498 | 4055 | 816 | 755 | 8040 ms |
| Gemini Neon (High) | `agy_cortext` | 100.0% | 0.0% | 0.0% | 0.0% | 2040 | 2597 | 564 | 511 | 6867 ms |
| Claude Opus 5.5 (High) | `no_memory` | 16.7% | 0.0% | 0.0% | 0.0% | 793 | 1853 | 306 | 0 | 6058 ms |
| Claude Opus 5.5 (High) | `codex_v2` | 45.8% | 0.0% | 100.0% | 100.0% | 5351 | 6411 | 233 | 0 | 4566 ms |
| Claude Opus 5.5 (High) | `agy_cortext` | 100.0% | 0.0% | 0.0% | 0.0% | 3142 | 4202 | 154 | 0 | 3675 ms |

> *Token footnote (Claude Opus 5.5 (High) `no_memory`):* 10/24 calls reported elevated `agy` CLI `cache_read_tokens` (1570–2900), raising `avg_delta_context_tokens` to `793` vs `~120` estimated prompt tokens. Raw CLI telemetry is preserved untouched.

## Gemini Neon (High) (`gemini-4-neon-high`) — Category Breakdown

- Channel: `agy_cli`, calibrated `harness_base_tokens`: `557`

| Category | `no_memory` | `codex_v2` | `agy_cortext` |
|---|---:|---:|---:|
| `cold_archived` | 0% | 0% | 100% |
| `cross_project_isolation` | 100% | 100% | 100% |
| `decision` | 0% | 50% | 100% |
| `global_pref` | 0% | 25% | 100% |
| `implicit_invalidation` | 0% | 100% | 100% |
| `updated_conflict` | 0% | 100% | 100% |

## Claude Opus 5.5 (High) (`claude-opus-5-5-high`) — Category Breakdown

- Channel: `agy_cli`, calibrated `harness_base_tokens`: `1060`

| Category | `no_memory` | `codex_v2` | `agy_cortext` |
|---|---:|---:|---:|
| `cold_archived` | 0% | 0% | 100% |
| `cross_project_isolation` | 100% | 0% | 100% |
| `decision` | 0% | 50% | 100% |
| `global_pref` | 0% | 25% | 100% |
| `implicit_invalidation` | 0% | 100% | 100% |
| `updated_conflict` | 0% | 100% | 100% |

