//! OpenAI Responses (`/v1/responses`) request builders and JSON/SSE response parsers.

use std::collections::BTreeMap;

use anyhow::{Context, Result, anyhow, bail};
use codex_memory_core::redact::redact_text;
use serde_json::{Value, json};

use crate::config::{REASONING_EFFORT_LOW, normalize_reasoning_effort};

use super::{
    GatewayExtractRequest, GatewayTokenUsage, GatewayToolCall, GatewayToolTurnResult,
    GatewayTurnMessage, ToolTurnBodyParams, value_to_arguments_string,
};

/// Resolve OpenAI `/v1/responses` `reasoning.effort`.
///
/// Gateways such as OneAPI/DeepSeek honor `reasoning: {"effort": "low"}` reliably whereas
/// omitting `reasoning` falls back to default `medium` thinking effort and can exhaust
/// `max_output_tokens`. Therefore:
/// - Explicit valid `reasoning_effort` is always honored (even if `disable_thinking` is true).
/// - When `disable_thinking` is true and no explicit effort is given, send `"low"`.
/// - Otherwise omit `"reasoning"`.
fn resolve_openai_responses_reasoning_effort(
    disable_thinking: bool,
    reasoning_effort: Option<&str>,
) -> Option<&'static str> {
    if let Some(effort) = reasoning_effort.and_then(normalize_reasoning_effort) {
        return Some(effort);
    }
    if disable_thinking {
        return Some(REASONING_EFFORT_LOW);
    }
    None
}

pub(super) fn build_openai_responses_body(
    model: &str,
    max_output_tokens: u64,
    req: &GatewayExtractRequest<'_>,
    schema_name: &str,
    schema: Value,
) -> Value {
    let mut body = json!({
        "model": model,
        "max_output_tokens": max_output_tokens,
        "instructions": req.system_prompt,
        "input": [{ "role": "user", "content": req.user_input }],
        "stream": true,
        "text": {
            "format": {
                "type": "json_schema",
                "name": schema_name,
                "strict": true,
                "schema": schema
            }
        }
    });
    if let Some(obj) = body.as_object_mut()
        && let Some(effort) =
            resolve_openai_responses_reasoning_effort(req.disable_thinking, req.reasoning_effort)
    {
        obj.insert("reasoning".to_string(), json!({ "effort": effort }));
    }
    body
}

fn check_responses_object_status(resp: &Value, context_label: &str) -> Result<Option<String>> {
    if let Some(err) = resp.get("error").filter(|e| !e.is_null()) {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| err.as_str())
            .unwrap_or("responses error");
        bail!("{context_label} error: {}", redact_text(msg));
    }
    let status = resp.get("status").and_then(Value::as_str);
    if status == Some("incomplete") {
        let reason = resp
            .get("incomplete_details")
            .and_then(|d| d.get("reason"))
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        bail!("{context_label} was incomplete/truncated (reason: {reason})");
    }
    if let Some(s) = status
        && s != "completed"
    {
        let msg = resp
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("non-completed status");
        bail!("{context_label} ended with non-completed status `{s}`: {}", redact_text(msg));
    }
    Ok(status.map(str::to_string))
}

pub fn parse_openai_responses_body(raw: &str) -> Result<(String, GatewayTokenUsage)> {
    let trimmed = raw.trim();
    // Handle non-streaming JSON fallback if a gateway returns a plain JSON object.
    if trimmed.starts_with('{') {
        let v: Value = serde_json::from_str(trimmed).context("parse /v1/responses JSON")?;
        check_responses_object_status(&v, "/v1/responses output")?;
        let text = extract_responses_object_text(&v)
            .ok_or_else(|| anyhow!("/v1/responses JSON contained no output text"))?;
        let usage = extract_responses_usage(v.get("usage"));
        return Ok((text, usage));
    }

    let mut delta_text = String::new();
    let mut completed_text: Option<String> = None;
    let mut usage = GatewayTokenUsage::default();
    let mut saw_completed = false;

    for line in trimmed.lines() {
        let Some(data) = line.strip_prefix("data:").map(str::trim) else { continue };
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(ev) = serde_json::from_str::<Value>(data) else { continue };
        match ev.get("type").and_then(Value::as_str).unwrap_or("") {
            "response.output_text.delta" => {
                if let Some(d) = ev.get("delta").and_then(Value::as_str) {
                    delta_text.push_str(d);
                }
            }
            "response.output_text.done" => {
                if delta_text.is_empty()
                    && let Some(t) = ev.get("text").and_then(Value::as_str)
                {
                    delta_text.push_str(t);
                }
            }
            "response.completed" => {
                let resp = ev
                    .get("response")
                    .ok_or_else(|| anyhow!("/v1/responses response.completed event missing `response` object"))?;
                check_responses_object_status(resp, "/v1/responses stream")?;
                saw_completed = true;
                usage = extract_responses_usage(resp.get("usage"));
                if completed_text.is_none() {
                    completed_text = extract_responses_object_text(resp);
                }
            }
            "response.incomplete" => {
                let reason = ev
                    .get("response")
                    .and_then(|r| r.get("incomplete_details"))
                    .and_then(|d| d.get("reason"))
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                bail!("/v1/responses stream was incomplete/truncated (reason: {reason})");
            }
            "error" | "response.failed" => {
                let msg = ev
                    .get("error")
                    .or_else(|| ev.get("response").and_then(|r| r.get("error")))
                    .and_then(|e| e.get("message").and_then(Value::as_str).or_else(|| e.as_str()))
                    .unwrap_or("responses stream failed");
                bail!("/v1/responses stream error: {}", redact_text(msg));
            }
            "" if ev.get("error").is_some_and(|e| !e.is_null()) => {
                let msg = ev
                    .get("error")
                    .and_then(|e| e.get("message").and_then(Value::as_str).or_else(|| e.as_str()))
                    .unwrap_or("responses stream error");
                bail!("/v1/responses stream error: {}", redact_text(msg));
            }
            _ => {}
        }
    }

    if !saw_completed {
        bail!(
            "/v1/responses SSE stream ended without terminal response.completed event (incomplete stream)"
        );
    }

    let final_text = if !delta_text.trim().is_empty() {
        delta_text
    } else if let Some(ct) = completed_text {
        ct
    } else {
        bail!("/v1/responses SSE stream produced no output text");
    };
    Ok((final_text, usage))
}

fn extract_responses_object_text(resp: &Value) -> Option<String> {
    if let Some(t) = resp.get("output_text").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
        return Some(t.to_string());
    }
    let mut buf = String::new();
    if let Some(output) = resp.get("output").and_then(Value::as_array) {
        for item in output {
            if !matches!(item.get("type").and_then(Value::as_str), Some("message") | None) {
                continue;
            }
            if let Some(parts) = item.get("content").and_then(Value::as_array) {
                for part in parts {
                    if matches!(part.get("type").and_then(Value::as_str), Some("output_text" | "text"))
                        && let Some(t) = part.get("text").and_then(Value::as_str)
                    {
                        buf.push_str(t);
                    }
                }
            }
        }
    }
    (!buf.trim().is_empty()).then_some(buf)
}

fn extract_responses_usage(u: Option<&Value>) -> GatewayTokenUsage {
    GatewayTokenUsage {
        input_tokens: u.and_then(|x| x.get("input_tokens")).and_then(Value::as_u64).unwrap_or(0),
        cached_tokens: u
            .and_then(|x| x.get("input_tokens_details"))
            .and_then(|d| d.get("cached_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        output_tokens: u.and_then(|x| x.get("output_tokens")).and_then(Value::as_u64).unwrap_or(0),
    }
}

pub(super) fn build_openai_responses_tool_body(p: &ToolTurnBodyParams<'_>) -> Value {
    let mut input: Vec<Value> = Vec::new();
    for msg in p.messages {
        match msg {
            GatewayTurnMessage::User(content) => {
                input.push(json!({ "role": "user", "content": content }));
            }
            GatewayTurnMessage::Assistant {
                text,
                tool_calls,
                raw_output_items,
            } => {
                for item in raw_output_items {
                    if item.get("type").and_then(Value::as_str) == Some("reasoning") {
                        input.push(item.clone());
                    }
                }
                if !text.trim().is_empty() {
                    input.push(json!({ "role": "assistant", "content": text }));
                }
                for tc in tool_calls {
                    input.push(json!({
                        "type": "function_call",
                        "call_id": tc.call_id,
                        "name": tc.name,
                        "arguments": tc.arguments
                    }));
                }
                if text.trim().is_empty() && tool_calls.is_empty() {
                    for item in raw_output_items {
                        if item.get("type").and_then(Value::as_str) != Some("reasoning") {
                            input.push(item.clone());
                        }
                    }
                }
            }
            GatewayTurnMessage::ToolResult { call_id, output, .. } => {
                input.push(json!({
                    "type": "function_call_output",
                    "call_id": call_id,
                    "output": output
                }));
            }
        }
    }

    let mut body = json!({
        "model": p.model,
        "max_output_tokens": p.max_output_tokens,
        "instructions": p.system_prompt,
        "input": input,
        "stream": true
    });

    if let Some(obj) = body.as_object_mut() {
        if !p.tools.is_empty() {
            let tools_json: Vec<Value> = p
                .tools
                .iter()
                .map(|t| {
                    json!({
                        "type": "function",
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters
                    })
                })
                .collect();
            obj.insert("tools".to_string(), Value::Array(tools_json));
            obj.insert("tool_choice".to_string(), json!("auto"));
            obj.insert("parallel_tool_calls".to_string(), json!(true));
        }
        if let Some(effort) =
            resolve_openai_responses_reasoning_effort(p.disable_thinking, p.reasoning_effort)
        {
            obj.insert("reasoning".to_string(), json!({ "effort": effort }));
        }
    }
    body
}

fn extract_responses_function_calls(resp: &Value) -> Result<Vec<GatewayToolCall>> {
    let mut calls = Vec::new();
    let Some(output) = resp.get("output").and_then(Value::as_array) else {
        return Ok(calls);
    };
    for item in output {
        if item.get("type").and_then(Value::as_str) != Some("function_call") {
            continue;
        }
        let call_id = item
            .get("call_id")
            .or_else(|| item.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!("/v1/responses function_call item missing `call_id`"))?;
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!("/v1/responses function_call item missing `name`"))?;
        let arguments = value_to_arguments_string(item.get("arguments"));
        calls.push(GatewayToolCall {
            call_id: call_id.to_string(),
            name: name.to_string(),
            arguments,
        });
    }
    Ok(calls)
}

#[derive(Default)]
struct StreamedFunctionCall {
    item_id: Option<String>,
    call_id: String,
    name: String,
    arguments: String,
}

/// Parse an OpenAI `/v1/responses` SSE stream (or non-streaming JSON fallback) for a multi-turn tool call.
pub fn parse_openai_responses_tool_body(raw: &str) -> Result<GatewayToolTurnResult> {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') {
        let v: Value = serde_json::from_str(trimmed).context("parse /v1/responses JSON")?;
        let status = check_responses_object_status(&v, "/v1/responses output")?;
        let text = extract_responses_object_text(&v).unwrap_or_default();
        let tool_calls = extract_responses_function_calls(&v)?;
        if text.trim().is_empty() && tool_calls.is_empty() {
            bail!("/v1/responses JSON contained neither output text nor function_call items");
        }
        let raw_output_items = v
            .get("output")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        return Ok(GatewayToolTurnResult {
            text,
            tool_calls,
            raw_output_items,
            usage: extract_responses_usage(v.get("usage")),
            duration_ms: 0,
            stop_reason: status.or_else(|| Some("completed".to_string())),
        });
    }

    let mut delta_text = String::new();
    let mut completed_text: Option<String> = None;
    let mut completed_calls: Vec<GatewayToolCall> = Vec::new();
    let mut streamed_calls: BTreeMap<u64, StreamedFunctionCall> = BTreeMap::new();
    let mut raw_output_items: Vec<Value> = Vec::new();
    let mut usage = GatewayTokenUsage::default();
    let mut stop_reason: Option<String> = None;
    let mut saw_completed = false;

    for line in trimmed.lines() {
        let Some(data) = line.strip_prefix("data:").map(str::trim) else { continue };
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(ev) = serde_json::from_str::<Value>(data) else { continue };
        match ev.get("type").and_then(Value::as_str).unwrap_or("") {
            "response.output_text.delta" => {
                if let Some(d) = ev.get("delta").and_then(Value::as_str) {
                    delta_text.push_str(d);
                }
            }
            "response.output_text.done" => {
                if delta_text.is_empty()
                    && let Some(t) = ev.get("text").and_then(Value::as_str)
                {
                    delta_text.push_str(t);
                }
            }
            "response.output_item.added" | "response.output_item.done" => {
                if let Some(item) = ev.get("item")
                    && item.get("type").and_then(Value::as_str) == Some("function_call")
                {
                    let item_id = item.get("id").and_then(Value::as_str);
                    let call_id = item
                        .get("call_id")
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let idx = ev
                        .get("output_index")
                        .and_then(Value::as_u64)
                        .or_else(|| {
                            streamed_calls.iter().find_map(|(&k, existing)| {
                                let id_match = item_id.is_some()
                                    && existing.item_id.as_deref() == item_id;
                                let cid_match = call_id.is_some()
                                    && !existing.call_id.is_empty()
                                    && Some(existing.call_id.as_str()) == call_id;
                                (id_match || cid_match).then_some(k)
                            })
                        })
                        .unwrap_or(streamed_calls.len() as u64);
                    let entry = streamed_calls.entry(idx).or_default();
                    if let Some(id) = item_id {
                        entry.item_id = Some(id.to_string());
                    }
                    if let Some(cid) = call_id {
                        entry.call_id = cid.to_string();
                    }
                    if let Some(name) = item.get("name").and_then(Value::as_str)
                        && !name.trim().is_empty()
                    {
                        entry.name = name.trim().to_string();
                    }
                    if let Some(args) = item.get("arguments")
                        && !args.is_null()
                    {
                        let rendered = value_to_arguments_string(Some(args));
                        if !rendered.is_empty() {
                            entry.arguments = rendered;
                        }
                    }
                }
            }
            "response.function_call_arguments.delta" => {
                if let Some(delta) = ev.get("delta").and_then(Value::as_str) {
                    let target = if let Some(idx) = ev.get("output_index").and_then(Value::as_u64) {
                        Some(streamed_calls.entry(idx).or_default())
                    } else if let Some(item_id) = ev.get("item_id").and_then(Value::as_str) {
                        streamed_calls
                            .values_mut()
                            .find(|c| c.item_id.as_deref() == Some(item_id))
                    } else {
                        None
                    };
                    if let Some(entry) = target {
                        entry.arguments.push_str(delta);
                    }
                }
            }
            "response.function_call_arguments.done" => {
                if let Some(args) = ev.get("arguments").and_then(Value::as_str) {
                    let target = if let Some(idx) = ev.get("output_index").and_then(Value::as_u64) {
                        Some(streamed_calls.entry(idx).or_default())
                    } else if let Some(item_id) = ev.get("item_id").and_then(Value::as_str) {
                        streamed_calls
                            .values_mut()
                            .find(|c| c.item_id.as_deref() == Some(item_id))
                    } else {
                        None
                    };
                    if let Some(entry) = target {
                        entry.arguments = args.to_string();
                    }
                }
            }
            "response.completed" => {
                let resp = ev
                    .get("response")
                    .ok_or_else(|| anyhow!("/v1/responses response.completed event missing `response` object"))?;
                let status = check_responses_object_status(resp, "/v1/responses stream")?;
                saw_completed = true;
                stop_reason = status.or_else(|| Some("completed".to_string()));
                usage = extract_responses_usage(resp.get("usage"));
                completed_text = extract_responses_object_text(resp);
                completed_calls = extract_responses_function_calls(resp)?;
                if let Some(items) = resp.get("output").and_then(Value::as_array) {
                    raw_output_items = items.clone();
                }
            }
            "response.incomplete" => {
                let reason = ev
                    .get("response")
                    .and_then(|r| r.get("incomplete_details"))
                    .and_then(|d| d.get("reason"))
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                bail!("/v1/responses stream was incomplete/truncated (reason: {reason})");
            }
            "error" | "response.failed" => {
                let msg = ev
                    .get("error")
                    .or_else(|| ev.get("response").and_then(|r| r.get("error")))
                    .and_then(|e| e.get("message").and_then(Value::as_str).or_else(|| e.as_str()))
                    .unwrap_or("responses stream failed");
                bail!("/v1/responses stream error: {}", redact_text(msg));
            }
            "" if ev.get("error").is_some_and(|e| !e.is_null()) => {
                let msg = ev
                    .get("error")
                    .and_then(|e| e.get("message").and_then(Value::as_str).or_else(|| e.as_str()))
                    .unwrap_or("responses stream error");
                bail!("/v1/responses stream error: {}", redact_text(msg));
            }
            _ => {}
        }
    }

    if !saw_completed {
        bail!(
            "/v1/responses SSE stream ended without terminal response.completed event (incomplete stream)"
        );
    }

    let tool_calls = if !completed_calls.is_empty() {
        completed_calls
    } else {
        streamed_calls
            .into_values()
            .filter(|c| !c.call_id.is_empty() && !c.name.is_empty())
            .map(|c| GatewayToolCall {
                call_id: c.call_id,
                name: c.name,
                arguments: if c.arguments.trim().is_empty() {
                    "{}".to_string()
                } else {
                    c.arguments
                },
            })
            .collect()
    };

    let text = match completed_text {
        Some(ct) if !ct.trim().is_empty() => ct,
        _ => delta_text,
    };

    if text.trim().is_empty() && tool_calls.is_empty() {
        bail!("/v1/responses SSE stream completed with neither output text nor function_call items");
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
