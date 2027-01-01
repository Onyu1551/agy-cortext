//! OpenAI Chat Completions (`/v1/chat/completions`) request builders, compat fallback, and parsers.

use anyhow::{Context, Result, anyhow, bail};
use codex_memory_core::redact::redact_text;
use serde_json::{Value, json};

use crate::config::normalize_reasoning_effort;

use super::{
    GatewayExtractRequest, GatewayTokenUsage, GatewayToolCall, GatewayToolTurnResult,
    GatewayTurnMessage, ToolTurnBodyParams, value_to_arguments_string,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct OpenAiChatFallback {
    pub drop_json_schema: bool,
    pub drop_reasoning_effort: bool,
    pub drop_parallel_tool_calls: bool,
    pub use_max_completion_tokens: bool,
}

impl OpenAiChatFallback {
    pub(super) fn any(self) -> bool {
        self.drop_json_schema
            || self.drop_reasoning_effort
            || self.drop_parallel_tool_calls
            || self.use_max_completion_tokens
    }
}

pub(super) fn detect_openai_chat_compat_fallback(
    code: u16,
    body: &str,
    used_json_schema: bool,
    used_reasoning_effort: bool,
    used_parallel_tool_calls: bool,
    used_max_tokens: bool,
) -> OpenAiChatFallback {
    let none = OpenAiChatFallback {
        drop_json_schema: false,
        drop_reasoning_effort: false,
        drop_parallel_tool_calls: false,
        use_max_completion_tokens: false,
    };
    if code != 400 && code != 422 {
        return none;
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
            return none;
        }
    }
    let mentions_max_completion = lower.contains("max_completion_tokens")
        || (lower.contains("max_tokens")
            && (lower.contains("unsupported")
                || lower.contains("not supported")
                || lower.contains("instead")));
    let mentions_schema = lower.contains("json_schema")
        || lower.contains("response_format")
        || lower.contains("structured")
        || lower.contains("strict")
        || lower.contains("schema");
    let mentions_reasoning =
        lower.contains("reasoning_effort") || lower.contains("reasoning");
    let mentions_parallel = lower.contains("parallel_tool_calls");
    let generic_unsupported = lower.contains("unsupported")
        || lower.contains("unknown field")
        || lower.contains("unrecognized")
        || lower.contains("extra inputs are not permitted")
        || lower.contains("invalid parameter");

    let use_max_completion_tokens = used_max_tokens && mentions_max_completion;
    let drop_json_schema = used_json_schema
        && (mentions_schema || (generic_unsupported && !use_max_completion_tokens));
    let drop_reasoning_effort = used_reasoning_effort
        && (mentions_reasoning
            || (generic_unsupported && !mentions_schema && !use_max_completion_tokens));
    let drop_parallel_tool_calls = used_parallel_tool_calls && mentions_parallel;

    OpenAiChatFallback {
        drop_json_schema,
        drop_reasoning_effort,
        drop_parallel_tool_calls,
        use_max_completion_tokens,
    }
}

pub(super) fn build_openai_chat_body(
    model: &str,
    max_output_tokens: u64,
    req: &GatewayExtractRequest<'_>,
    schema_name: Option<&str>,
    schema: Option<&Value>,
    include_reasoning_effort: bool,
    use_max_completion_tokens: bool,
) -> Value {
    let response_format = match (schema_name, schema) {
        (Some(name), Some(s)) => json!({
            "type": "json_schema",
            "json_schema": {
                "name": name,
                "strict": true,
                "schema": s
            }
        }),
        _ => json!({ "type": "json_object" }),
    };
    let mut body = json!({
        "model": model,
        "stream": false,
        "response_format": response_format,
        "messages": [
            { "role": "system", "content": req.system_prompt },
            { "role": "user", "content": req.user_input }
        ]
    });
    if let Some(obj) = body.as_object_mut() {
        let token_key = if use_max_completion_tokens {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        obj.insert(token_key.to_string(), json!(max_output_tokens));
        if include_reasoning_effort
            && !req.disable_thinking
            && let Some(effort) = req.reasoning_effort.and_then(normalize_reasoning_effort)
        {
            obj.insert("reasoning_effort".to_string(), json!(effort));
        }
    }
    body
}

fn extract_openai_chat_usage(u: Option<&Value>) -> GatewayTokenUsage {
    GatewayTokenUsage {
        input_tokens: u.and_then(|x| x.get("prompt_tokens")).and_then(Value::as_u64).unwrap_or(0),
        cached_tokens: u
            .and_then(|x| x.get("prompt_tokens_details"))
            .and_then(|d| d.get("cached_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        output_tokens: u
            .and_then(|x| x.get("completion_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
    }
}

fn extract_chat_message_text(content: Option<&Value>) -> Option<String> {
    match content? {
        Value::String(s) => Some(s.clone()),
        Value::Array(parts) => {
            let mut out = String::new();
            for part in parts {
                if let Some(s) = part.as_str() {
                    out.push_str(s);
                } else if matches!(
                    part.get("type").and_then(Value::as_str),
                    Some("text" | "output_text") | None
                ) && let Some(t) = part.get("text").and_then(Value::as_str)
                {
                    out.push_str(t);
                }
            }
            Some(out)
        }
        _ => None,
    }
}

pub fn parse_openai_chat_response(raw: &str) -> Result<(String, GatewayTokenUsage)> {
    let v: Value = serde_json::from_str(raw.trim()).context("parse /v1/chat/completions JSON")?;
    if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| err.as_str())
            .unwrap_or("chat completions error");
        bail!("/v1/chat/completions error: {}", redact_text(msg));
    }
    let choice = v
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .ok_or_else(|| anyhow!("/v1/chat/completions response has no choices[0]"))?;
    if choice.get("finish_reason").and_then(Value::as_str) == Some("length") {
        bail!("/v1/chat/completions response was truncated (finish_reason == \"length\")");
    }
    let content = extract_chat_message_text(choice.get("message").and_then(|m| m.get("content")))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("/v1/chat/completions response has no choices[0].message.content"))?;
    let usage = extract_openai_chat_usage(v.get("usage"));
    Ok((content, usage))
}

pub(super) fn build_openai_chat_tool_body(
    p: &ToolTurnBodyParams<'_>,
    include_reasoning_effort: bool,
    include_parallel_tool_calls: bool,
    use_max_completion_tokens: bool,
) -> Value {
    let mut out_messages: Vec<Value> = Vec::new();
    if !p.system_prompt.is_empty() {
        out_messages.push(json!({ "role": "system", "content": p.system_prompt }));
    }
    for msg in p.messages {
        match msg {
            GatewayTurnMessage::User(content) => {
                out_messages.push(json!({ "role": "user", "content": content }));
            }
            GatewayTurnMessage::Assistant {
                text,
                tool_calls,
                raw_output_items,
            } => {
                let mut m = serde_json::Map::new();
                m.insert("role".to_string(), json!("assistant"));
                if text.is_empty() && !tool_calls.is_empty() {
                    m.insert("content".to_string(), Value::Null);
                } else {
                    m.insert("content".to_string(), json!(text));
                }
                if !tool_calls.is_empty() {
                    let tcs: Vec<Value> = tool_calls
                        .iter()
                        .map(|tc| {
                            json!({
                                "id": tc.call_id,
                                "type": "function",
                                "function": {
                                    "name": tc.name,
                                    "arguments": tc.arguments
                                }
                            })
                        })
                        .collect();
                    m.insert("tool_calls".to_string(), Value::Array(tcs));
                }
                if let Some(rc) = raw_output_items
                    .iter()
                    .find_map(|item| item.get("reasoning_content").and_then(Value::as_str))
                {
                    m.insert("reasoning_content".to_string(), json!(rc));
                }
                out_messages.push(Value::Object(m));
            }
            GatewayTurnMessage::ToolResult { call_id, output, .. } => {
                out_messages.push(json!({
                    "role": "tool",
                    "tool_call_id": call_id,
                    "content": output
                }));
            }
        }
    }

    let mut body = json!({
        "model": p.model,
        "stream": false,
        "messages": out_messages
    });

    if let Some(obj) = body.as_object_mut() {
        let token_key = if use_max_completion_tokens {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        obj.insert(token_key.to_string(), json!(p.max_output_tokens));
        if !p.tools.is_empty() {
            let tools_json: Vec<Value> = p
                .tools
                .iter()
                .map(|t| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": t.name,
                            "description": t.description,
                            "parameters": t.parameters
                        }
                    })
                })
                .collect();
            obj.insert("tools".to_string(), Value::Array(tools_json));
            obj.insert("tool_choice".to_string(), json!("auto"));
            if include_parallel_tool_calls {
                obj.insert("parallel_tool_calls".to_string(), json!(true));
            }
        }
        if include_reasoning_effort
            && !p.disable_thinking
            && let Some(effort) = p.reasoning_effort.and_then(normalize_reasoning_effort)
        {
            obj.insert("reasoning_effort".to_string(), json!(effort));
        }
    }
    body
}

/// Parse an OpenAI `/v1/chat/completions` JSON response for a multi-turn tool call.
pub fn parse_openai_chat_tool_response(raw: &str) -> Result<GatewayToolTurnResult> {
    let v: Value = serde_json::from_str(raw.trim()).context("parse /v1/chat/completions JSON")?;
    if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| err.as_str())
            .unwrap_or("chat completions error");
        bail!("/v1/chat/completions error: {}", redact_text(msg));
    }
    let choice = v
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .ok_or_else(|| anyhow!("/v1/chat/completions response has no choices[0]"))?;
    let stop_reason = choice
        .get("finish_reason")
        .and_then(Value::as_str)
        .map(str::to_string);
    if stop_reason.as_deref() == Some("length") {
        bail!("/v1/chat/completions response was truncated (finish_reason == \"length\")");
    }
    let message = choice
        .get("message")
        .ok_or_else(|| anyhow!("/v1/chat/completions response has no choices[0].message"))?;
    let text = extract_chat_message_text(message.get("content")).unwrap_or_default();
    let mut tool_calls = Vec::new();
    if let Some(tcs) = message.get("tool_calls").and_then(Value::as_array) {
        for tc in tcs {
            let call_id = tc
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("/v1/chat/completions tool_call missing `id`"))?;
            let func = tc
                .get("function")
                .ok_or_else(|| anyhow!("/v1/chat/completions tool_call missing `function`"))?;
            let name = func
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("/v1/chat/completions tool_call missing `function.name`"))?;
            let arguments = value_to_arguments_string(func.get("arguments"));
            tool_calls.push(GatewayToolCall {
                call_id: call_id.to_string(),
                name: name.to_string(),
                arguments,
            });
        }
    }
    if text.trim().is_empty() && tool_calls.is_empty() {
        bail!("/v1/chat/completions response contained neither message.content nor tool_calls");
    }
    Ok(GatewayToolTurnResult {
        text,
        tool_calls,
        raw_output_items: vec![message.clone()],
        usage: extract_openai_chat_usage(v.get("usage")),
        duration_ms: 0,
        stop_reason,
    })
}
