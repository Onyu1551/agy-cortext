//! Anthropic Messages (`/v1/messages`) request builders, thinking fallback, and JSON/SSE parsers.

use std::collections::BTreeMap;

use anyhow::{Context, Result, anyhow, bail};
use codex_memory_core::redact::redact_text;
use serde_json::{Value, json};

use crate::config::{
    REASONING_EFFORT_HIGH, REASONING_EFFORT_LOW, REASONING_EFFORT_MEDIUM,
    normalize_reasoning_effort,
};

use super::{
    GatewayExtractRequest, GatewayTokenUsage, GatewayToolCall, GatewayToolTurnResult,
    GatewayTurnMessage, ToolTurnBodyParams, parse_tool_arguments_object, value_to_arguments_string,
};

const ANTHROPIC_NON_STREAMING_MAX_TOKENS: u64 = 8_192;

/// Compute Anthropic extended-thinking `budget_tokens` for `low`/`medium`/`high` effort,
/// respecting Anthropic's `1024 <= budget_tokens < max_tokens` invariant while preserving
/// at least 25% (and >=1024 tokens) for final output.
fn anthropic_thinking_budget(effort: &str, max_tokens: u64) -> Option<u64> {
    let target = match normalize_reasoning_effort(effort)? {
        REASONING_EFFORT_LOW => 2_048,
        REASONING_EFFORT_MEDIUM => 8_192,
        REASONING_EFFORT_HIGH => 16_384,
        _ => return None,
    };
    let cap = max_tokens
        .saturating_sub(1_024)
        .min(max_tokens.saturating_mul(3) / 4);
    if cap < 1_024 {
        return None;
    }
    Some(target.min(cap).max(1_024))
}

fn apply_anthropic_thinking(
    obj: &mut serde_json::Map<String, Value>,
    max_tokens: u64,
    disable_thinking: bool,
    reasoning_effort: Option<&str>,
) {
    if disable_thinking {
        obj.insert("thinking".to_string(), json!({ "type": "disabled" }));
    } else if let Some(budget) =
        reasoning_effort.and_then(|e| anthropic_thinking_budget(e, max_tokens))
    {
        obj.insert(
            "thinking".to_string(),
            json!({ "type": "enabled", "budget_tokens": budget }),
        );
    }
}

pub(super) fn detect_anthropic_thinking_compat_fallback(
    code: u16,
    body: &str,
    used_thinking: bool,
) -> bool {
    if !used_thinking || (code != 400 && code != 422) {
        return false;
    }
    let lower = body.to_ascii_lowercase();
    for fatal in [
        "context_length",
        "maximum context",
        "too many tokens",
        "model_not_found",
        "does not exist",
        "invalid_api_key",
        "unauthorized",
        "insufficient_quota",
        "rate_limit",
    ] {
        if lower.contains(fatal) {
            return false;
        }
    }
    lower.contains("thinking")
        || lower.contains("budget_tokens")
        || lower.contains("unknown field")
        || lower.contains("extra inputs are not permitted")
        || lower.contains("unsupported")
}

pub(super) fn build_anthropic_messages_body(
    model: &str,
    max_output_tokens: u64,
    req: &GatewayExtractRequest<'_>,
    include_thinking: bool,
) -> Value {
    let use_stream = max_output_tokens > ANTHROPIC_NON_STREAMING_MAX_TOKENS;
    let mut body = json!({
        "model": model,
        "max_tokens": max_output_tokens,
        "system": req.system_prompt,
        "messages": [{ "role": "user", "content": req.user_input }],
    });
    if let Some(obj) = body.as_object_mut() {
        if use_stream {
            obj.insert("stream".to_string(), json!(true));
        }
        if include_thinking {
            apply_anthropic_thinking(obj, max_output_tokens, req.disable_thinking, req.reasoning_effort);
        }
    }
    body
}

pub fn parse_anthropic_messages_response(raw: &str) -> Result<(String, GatewayTokenUsage)> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('{') {
        let turn = parse_anthropic_messages_sse(trimmed)?;
        if turn.text.trim().is_empty() {
            bail!("Anthropic /v1/messages SSE stream contained no text block");
        }
        return Ok((turn.text, turn.usage));
    }
    let v: Value = serde_json::from_str(trimmed).context("parse Anthropic /v1/messages JSON")?;
    if v.get("type").and_then(Value::as_str) == Some("error") {
        let msg = v
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("Anthropic /v1/messages error");
        bail!("Anthropic /v1/messages error: {}", redact_text(msg));
    }
    if v.get("stop_reason").and_then(Value::as_str) == Some("max_tokens") {
        bail!("Anthropic /v1/messages response was truncated (stop_reason == \"max_tokens\")");
    }
    let mut text = String::new();
    if let Some(blocks) = v.get("content").and_then(Value::as_array) {
        for block in blocks {
            if block.get("type").and_then(Value::as_str) == Some("text")
                && let Some(t) = block.get("text").and_then(Value::as_str)
            {
                text.push_str(t);
            }
        }
    }
    if text.trim().is_empty() {
        bail!("Anthropic /v1/messages response contained no text block");
    }
    let u = v.get("usage");
    let usage = extract_anthropic_usage(u);
    Ok((text, usage))
}

pub(super) fn extract_anthropic_usage(u: Option<&Value>) -> GatewayTokenUsage {
    let base_input = u.and_then(|x| x.get("input_tokens")).and_then(Value::as_u64).unwrap_or(0);
    let cache_creation = u
        .and_then(|x| x.get("cache_creation_input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    GatewayTokenUsage {
        input_tokens: base_input.saturating_add(cache_creation),
        cached_tokens: u
            .and_then(|x| x.get("cache_read_input_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        output_tokens: u.and_then(|x| x.get("output_tokens")).and_then(Value::as_u64).unwrap_or(0),
    }
}

fn parse_anthropic_messages_sse(raw: &str) -> Result<GatewayToolTurnResult> {
    let mut text = String::new();
    let mut usage = GatewayTokenUsage::default();
    let mut stop_reason: Option<String> = None;
    let mut blocks: BTreeMap<u64, Value> = BTreeMap::new();
    let mut tool_json_bufs: BTreeMap<u64, String> = BTreeMap::new();

    for line in raw.lines() {
        let Some(data) = line.strip_prefix("data:").map(str::trim) else {
            continue;
        };
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(ev) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        match ev.get("type").and_then(Value::as_str).unwrap_or("") {
            "error" => {
                let msg = ev
                    .get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("Anthropic SSE error");
                bail!("Anthropic /v1/messages error: {}", redact_text(msg));
            }
            "message_start" => {
                if let Some(u) = ev.get("message").and_then(|m| m.get("usage")) {
                    let u_parsed = extract_anthropic_usage(Some(u));
                    usage.input_tokens = usage.input_tokens.max(u_parsed.input_tokens);
                    usage.cached_tokens = usage.cached_tokens.max(u_parsed.cached_tokens);
                    usage.output_tokens = usage.output_tokens.max(u_parsed.output_tokens);
                }
            }
            "content_block_start" => {
                if let (Some(idx), Some(block)) = (
                    ev.get("index").and_then(Value::as_u64),
                    ev.get("content_block").cloned(),
                ) {
                    if block.get("type").and_then(Value::as_str) == Some("text")
                        && let Some(t) = block.get("text").and_then(Value::as_str)
                    {
                        text.push_str(t);
                    }
                    blocks.insert(idx, block);
                }
            }
            "content_block_delta" => {
                let idx = ev.get("index").and_then(Value::as_u64).unwrap_or(0);
                if let Some(delta) = ev.get("delta") {
                    match delta.get("type").and_then(Value::as_str) {
                        Some("text_delta") => {
                            if let Some(t) = delta.get("text").and_then(Value::as_str) {
                                text.push_str(t);
                                if let Some(b) = blocks.get_mut(&idx) {
                                    let prev = b.get("text").and_then(Value::as_str).unwrap_or("");
                                    b["text"] = Value::String(format!("{prev}{t}"));
                                }
                            }
                        }
                        Some("input_json_delta") => {
                            if let Some(part) = delta.get("partial_json").and_then(Value::as_str) {
                                tool_json_bufs.entry(idx).or_default().push_str(part);
                            }
                        }
                        Some("thinking_delta") => {
                            if let Some(t) = delta.get("thinking").and_then(Value::as_str)
                                && let Some(b) = blocks.get_mut(&idx)
                            {
                                let prev = b.get("thinking").and_then(Value::as_str).unwrap_or("");
                                b["thinking"] = Value::String(format!("{prev}{t}"));
                            }
                        }
                        Some("signature_delta") => {
                            if let Some(sig) = delta.get("signature").and_then(Value::as_str)
                                && let Some(b) = blocks.get_mut(&idx)
                            {
                                let prev = b.get("signature").and_then(Value::as_str).unwrap_or("");
                                b["signature"] = Value::String(format!("{prev}{sig}"));
                            }
                        }
                        _ => {}
                    }
                }
            }
            "message_delta" => {
                if let Some(sr) = ev
                    .get("delta")
                    .and_then(|d| d.get("stop_reason"))
                    .and_then(Value::as_str)
                {
                    stop_reason = Some(sr.to_string());
                }
                if let Some(u) = ev.get("usage") {
                    let u_parsed = extract_anthropic_usage(Some(u));
                    if u_parsed.output_tokens > 0 {
                        usage.output_tokens = u_parsed.output_tokens;
                    }
                    if u_parsed.input_tokens > 0 {
                        usage.input_tokens = usage.input_tokens.max(u_parsed.input_tokens);
                    }
                    if u_parsed.cached_tokens > 0 {
                        usage.cached_tokens = usage.cached_tokens.max(u_parsed.cached_tokens);
                    }
                }
            }
            _ => {}
        }
    }

    if stop_reason.as_deref() == Some("max_tokens") {
        bail!("Anthropic /v1/messages response was truncated (stop_reason == \"max_tokens\")");
    }

    let mut tool_calls = Vec::new();
    let mut raw_output_items = Vec::new();
    for (idx, mut block) in blocks {
        if block.get("type").and_then(Value::as_str) == Some("tool_use") {
            let call_id = block
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("Anthropic SSE tool_use block missing `id`"))?
                .to_string();
            let name = block
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("Anthropic SSE tool_use block missing `name`"))?
                .to_string();
            let arguments = if let Some(buf) = tool_json_bufs.get(&idx).filter(|s| !s.trim().is_empty()) {
                block["input"] = parse_tool_arguments_object(buf);
                buf.clone()
            } else {
                value_to_arguments_string(block.get("input"))
            };
            tool_calls.push(GatewayToolCall { call_id, name, arguments });
        }
        raw_output_items.push(block);
    }

    if text.trim().is_empty() && tool_calls.is_empty() {
        bail!("Anthropic /v1/messages SSE stream contained neither text nor tool_use blocks");
    }

    Ok(GatewayToolTurnResult {
        text,
        tool_calls,
        raw_output_items,
        usage,
        duration_ms: 0,
        stop_reason,
    })
}

fn append_anthropic_user_block(out_messages: &mut Vec<Value>, block: Value) {
    if let Some(last) = out_messages.last_mut()
        && last.get("role").and_then(Value::as_str) == Some("user")
    {
        match last.get_mut("content") {
            Some(Value::Array(arr)) => {
                arr.push(block);
                return;
            }
            Some(Value::String(existing)) => {
                let prev = std::mem::take(existing);
                last["content"] = Value::Array(vec![
                    json!({ "type": "text", "text": prev }),
                    block,
                ]);
                return;
            }
            _ => {}
        }
    }
    out_messages.push(json!({
        "role": "user",
        "content": [block]
    }));
}

pub(super) fn build_anthropic_messages_tool_body(
    p: &ToolTurnBodyParams<'_>,
    include_thinking: bool,
) -> Value {
    let mut out_messages: Vec<Value> = Vec::new();
    for msg in p.messages {
        match msg {
            GatewayTurnMessage::User(text) => {
                if let Some(last) = out_messages.last()
                    && last.get("role").and_then(Value::as_str) == Some("user")
                {
                    append_anthropic_user_block(
                        &mut out_messages,
                        json!({ "type": "text", "text": text }),
                    );
                } else {
                    out_messages.push(json!({ "role": "user", "content": text }));
                }
            }
            GatewayTurnMessage::Assistant {
                text,
                tool_calls,
                raw_output_items,
            } => {
                let mut blocks: Vec<Value> = Vec::new();
                for item in raw_output_items {
                    if matches!(
                        item.get("type").and_then(Value::as_str),
                        Some("thinking" | "redacted_thinking")
                    ) {
                        blocks.push(item.clone());
                    }
                }
                if !text.is_empty() {
                    blocks.push(json!({ "type": "text", "text": text }));
                }
                for tc in tool_calls {
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": tc.call_id,
                        "name": tc.name,
                        "input": parse_tool_arguments_object(&tc.arguments)
                    }));
                }
                if !blocks.is_empty() {
                    out_messages.push(json!({ "role": "assistant", "content": blocks }));
                }
            }
            GatewayTurnMessage::ToolResult { call_id, output, .. } => {
                append_anthropic_user_block(
                    &mut out_messages,
                    json!({
                        "type": "tool_result",
                        "tool_use_id": call_id,
                        "content": output
                    }),
                );
            }
        }
    }

    let use_stream = p.max_output_tokens > ANTHROPIC_NON_STREAMING_MAX_TOKENS;
    let mut body = json!({
        "model": p.model,
        "max_tokens": p.max_output_tokens,
        "system": p.system_prompt,
        "messages": out_messages
    });

    if let Some(obj) = body.as_object_mut() {
        if use_stream {
            obj.insert("stream".to_string(), json!(true));
        }
        if !p.tools.is_empty() {
            let tools_json: Vec<Value> = p
                .tools
                .iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "input_schema": t.parameters
                    })
                })
                .collect();
            obj.insert("tools".to_string(), Value::Array(tools_json));
        }
        if include_thinking {
            apply_anthropic_thinking(obj, p.max_output_tokens, p.disable_thinking, p.reasoning_effort);
        }
    }
    body
}

/// Parse an Anthropic `/v1/messages` JSON (or SSE stream) response for a multi-turn tool call.
pub fn parse_anthropic_messages_tool_response(raw: &str) -> Result<GatewayToolTurnResult> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('{') {
        return parse_anthropic_messages_sse(trimmed);
    }
    let v: Value = serde_json::from_str(trimmed).context("parse Anthropic /v1/messages JSON")?;
    if v.get("type").and_then(Value::as_str) == Some("error") {
        let msg = v
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("Anthropic /v1/messages error");
        bail!("Anthropic /v1/messages error: {}", redact_text(msg));
    }
    let stop_reason = v.get("stop_reason").and_then(Value::as_str).map(str::to_string);
    if stop_reason.as_deref() == Some("max_tokens") {
        bail!("Anthropic /v1/messages response was truncated (stop_reason == \"max_tokens\")");
    }

    let mut text = String::new();
    let mut tool_calls = Vec::new();
    let mut raw_output_items = Vec::new();
    if let Some(blocks) = v.get("content").and_then(Value::as_array) {
        raw_output_items = blocks.clone();
        for block in blocks {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(t) = block.get("text").and_then(Value::as_str) {
                        text.push_str(t);
                    }
                }
                Some("tool_use") => {
                    let call_id = block
                        .get("id")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| anyhow!("Anthropic tool_use block missing `id`"))?;
                    let name = block
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| anyhow!("Anthropic tool_use block missing `name`"))?;
                    let arguments = value_to_arguments_string(block.get("input"));
                    tool_calls.push(GatewayToolCall {
                        call_id: call_id.to_string(),
                        name: name.to_string(),
                        arguments,
                    });
                }
                _ => {}
            }
        }
    }

    if text.trim().is_empty() && tool_calls.is_empty() {
        bail!("Anthropic /v1/messages response contained neither text nor tool_use blocks");
    }

    Ok(GatewayToolTurnResult {
        text,
        tool_calls,
        raw_output_items,
        usage: extract_anthropic_usage(v.get("usage")),
        duration_ms: 0,
        stop_reason,
    })
}
