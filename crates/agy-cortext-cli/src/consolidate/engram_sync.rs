//! Engram upsert & superseded-topic soft-deletion sync executed during `finalize`.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::Path;

use codex_memory_core::redact::redact_text;
use serde_json::Value;

use crate::config::Ctx;
use crate::engram::{
    CONSOLIDATED_TOPIC_PREFIX, EngramReader, EngramUpsert, engram_delete, engram_save, topic_key,
};

use super::{Applied, GLOBAL_SCOPE_ID, Manifest, SUPERSEDED_TOPICS_SIDECAR, SupersededTopicRef, scope_of};

/// Reorders a rendered rollout file so substantive summary text appears first in Engram
/// search previews (~250 chars) instead of being buried under `thread_id`/`rollout_path` headers.
pub(super) fn format_engram_rollout_content(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n");
    let Some((head, body)) = normalized.split_once("\n\n") else {
        return raw.trim().to_string();
    };
    let head_trimmed = head.trim();
    let body_trimmed = body.trim();
    if body_trimmed.is_empty() || head_trimmed.is_empty() {
        return raw.trim().to_string();
    }
    let is_meta_header = head_trimmed.lines().all(|line| {
        matches!(
            line.split_once(':').map(|(k, _)| k.trim()),
            Some("thread_id" | "updated_at" | "rollout_path" | "source_repo_id" | "cwd" | "git_branch")
        )
    });
    if !is_meta_header {
        return raw.trim().to_string();
    }
    format!("{body_trimmed}\n\n---\n{head_trimmed}")
}

pub(super) fn load_native_superseded_sidecar(staging: &Path, default_scope: &str) -> Vec<SupersededTopicRef> {
    let Ok(raw) = fs::read_to_string(staging.join(SUPERSEDED_TOPICS_SIDECAR)) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        match item {
            Value::String(tk) => {
                let t = tk.trim();
                if !t.is_empty() && !t.to_ascii_lowercase().starts_with(CONSOLIDATED_TOPIC_PREFIX) {
                    out.push(SupersededTopicRef {
                        scope: default_scope.to_string(),
                        topic_key: t.to_string(),
                    });
                }
            }
            Value::Object(obj) => {
                let scope = obj
                    .get("scope")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(default_scope);
                if let Some(tk) = obj.get("topic_key").and_then(Value::as_str).map(str::trim)
                    && !tk.is_empty()
                    && !tk
                        .to_ascii_lowercase()
                        .starts_with(CONSOLIDATED_TOPIC_PREFIX)
                {
                    out.push(SupersededTopicRef {
                        scope: scope.to_string(),
                        topic_key: tk.to_string(),
                    });
                }
            }
            _ => {}
        }
    }
    out
}

pub(super) fn sync_engram(ctx: &Ctx, manifest: &Manifest, applied: &Applied) -> (i64, Vec<String>) {
    let Some(bin) = ctx.engram_bin() else {
        return (0, vec!["engram binary not found; skipped Engram sync".into()]);
    };
    if let Err(err) = fs::create_dir_all(&ctx.engram_data_dir) {
        return (
            0,
            vec![format!("cannot create {}: {err}", ctx.engram_data_dir.display())],
        );
    }
    let paths = ctx.memory_paths();
    let mut upserts = Vec::new();
    let mut native: HashMap<String, String> =
        HashMap::from([(manifest.repo_id.clone(), manifest.engram_project.clone())]);
    for u in &manifest.units {
        if let (Some(repo), Some(name)) = (&u.repo_id, &u.engram_project) {
            native.entry(repo.clone()).or_insert_with(|| name.clone());
        }
    }
    let project_for = |scope: &str| -> (String, Option<String>) {
        if scope == GLOBAL_SCOPE_ID {
            (GLOBAL_SCOPE_ID.to_string(), Some("personal".to_string()))
        } else {
            (
                native.get(scope).cloned().unwrap_or_else(|| scope.to_string()),
                None,
            )
        }
    };
    for r in &applied.rollouts {
        let path = paths.root().join(&r.rel_path);
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        if r.scope == GLOBAL_SCOPE_ID {
            let has_body = content
                .split_once("\n\n")
                .is_some_and(|(_, body)| !body.trim().is_empty());
            let is_standalone_global = content
                .lines()
                .take(6)
                .any(|l| l.trim() == "source_repo_id: none");
            let cap = if is_standalone_global {
                codex_memory_core::storage::DEFAULT_GLOBAL_STANDALONE_ROLLOUT_MAX_BYTES
            } else {
                codex_memory_core::storage::DEFAULT_GLOBAL_SIGNAL_MAX_BYTES
            };
            if !has_body || content.len() > cap {
                continue;
            }
        }
        let stem = Path::new(&r.rel_path)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let (project, scope) = project_for(&r.scope);
        upserts.push(EngramUpsert {
            title: format!(
                "Consolidated session: {}",
                r.slug.clone().unwrap_or_else(|| stem.clone())
            ),
            content: redact_text(&format_engram_rollout_content(&content)),
            obs_type: "summary".into(),
            project,
            scope,
            topic_key: topic_key(&r.scope, &stem),
        });
    }
    let mut summary_scopes: BTreeSet<String> =
        BTreeSet::from([GLOBAL_SCOPE_ID.to_string(), manifest.repo_id.clone()]);
    for s in &applied.scopes {
        if !s.trim().is_empty() {
            summary_scopes.insert(s.clone());
        }
    }
    for s in &manifest.orphan_scopes {
        if !s.trim().is_empty() {
            summary_scopes.insert(s.clone());
        }
    }
    for scope_id in summary_scopes {
        let path = paths.memory_summary_file(&scope_of(&scope_id));
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        if content.trim().is_empty() || content.trim() == "v1" {
            continue;
        }
        let (project, scope) = project_for(&scope_id);
        upserts.push(EngramUpsert {
            title: format!("agy-cortext summary ({scope_id})"),
            content: redact_text(&content),
            obs_type: "summary".into(),
            project,
            scope,
            topic_key: topic_key(&scope_id, "memory-summary"),
        });
    }
    let mut synced = 0;
    let mut errors = Vec::new();
    for up in &upserts {
        match engram_save(&bin, &ctx.engram_data_dir, up) {
            Ok(()) => synced += 1,
            Err(err) => errors.push(format!("{}: {err:#}", up.topic_key)),
        }
    }
    // Soft-delete non-pinned Engram observations explicitly superseded by Phase 2 implicit invalidation,
    // strictly filtered to topic keys present in the current run's Engram batch.
    let allowed_batch_topics: BTreeSet<String> = manifest
        .engram_batch_topics
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && !s.starts_with(CONSOLIDATED_TOPIC_PREFIX))
        .collect();
    if !applied.superseded_topics.is_empty()
        && !allowed_batch_topics.is_empty()
        && let Ok(Some(reader)) = EngramReader::open(&ctx.engram_db_path())
    {
        let mut seen_ids = BTreeSet::new();
        for sup in &applied.superseded_topics {
            let tk_lower = sup.topic_key.trim().to_ascii_lowercase();
            if tk_lower.starts_with(CONSOLIDATED_TOPIC_PREFIX)
                || !allowed_batch_topics.contains(&tk_lower)
            {
                continue;
            }
            let (proj, _) = project_for(&sup.scope);
            let mut aliases = vec![proj];
            if sup.scope != GLOBAL_SCOPE_ID && !aliases.contains(&sup.scope) {
                aliases.push(sup.scope.clone());
            }
            match reader.find_ids_by_exact_topic(&sup.topic_key, &aliases) {
                Ok(ids) => {
                    for id in ids {
                        if seen_ids.insert(id)
                            && let Err(err) = engram_delete(&bin, &ctx.engram_data_dir, id, false)
                        {
                            errors.push(format!("supersede {} (#{}): {err:#}", sup.topic_key, id));
                        }
                    }
                }
                Err(err) => errors.push(format!("lookup superseded {}: {err:#}", sup.topic_key)),
            }
        }
    }
    (synced, errors)
}
