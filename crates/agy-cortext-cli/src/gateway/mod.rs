//! Direct HTTP gateway client for Phase 1 extraction and Phase 2 multi-turn tool consolidation.
//!
//! Powered by pure-Rust `ureq` (`rustls`/`ring` + OS `platform-verifier`) via
//! `crate::http_client` with persistent connection pooling across multi-turn
//! Phase 2 calls, post-DNS IP pinning, and manual SSRF-hardened redirect inspection
//! (zero external `curl` subprocess or temp files).
//!
//! Design invariant: **NO model ID aliasing or prefix remapping**. Callers fetch
//! the exact model catalog from `GET <endpoint>/v1/models` and send the user's
//! chosen model ID verbatim.

mod anthropic;
mod openai_chat;
mod openai_responses;
mod ssrf;
mod transport;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use codex_memory_core::patch::{ScopedPhase2Output, scoped_phase2_output_schema};
use codex_memory_core::phase1_output::{Phase1Output, phase1_output_schema};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::{
    PROTOCOL_ANTHROPIC_MESSAGES, PROTOCOL_OPENAI_CHAT, PROTOCOL_OPENAI_RESPONSES,
    normalize_phase1_protocol, normalize_reasoning_effort,
};

pub use anthropic::{parse_anthropic_messages_response, parse_anthropic_messages_tool_response};
pub use openai_chat::{parse_openai_chat_response, parse_openai_chat_tool_response};
pub use openai_responses::{parse_openai_responses_body, parse_openai_responses_tool_body};
pub use ssrf::{
    authorize_gateway_probe, is_blocked_metadata_or_link_local, is_loopback_url,
    normalize_gateway_base, probe_gateway, probe_gateway_authorized, resolve_api_key,
};

use anthropic::{
    build_anthropic_messages_body, build_anthropic_messages_tool_body,
    detect_anthropic_thinking_compat_fallback,
};
use openai_chat::{
    build_openai_chat_body, build_openai_chat_tool_body, detect_openai_chat_compat_fallback,
};
use openai_responses::{build_openai_responses_body, build_openai_responses_tool_body};
use transport::{ensure_http_ok, gateway_http_with_retry};

const EXTRACT_TIMEOUT_SECS: u64 = 90;
const EXTRACT_MAX_OUTPUT_TOKENS: u64 = 8_192;
pub const EXTRACT_RETRY_MAX_OUTPUT_TOKENS: u64 = 12_288;
pub const PHASE2_TIMEOUT_SECS: u64 = 180;
/// OpenAI `/v1/responses` counts reasoning tokens inside `max_output_tokens`; 32k leaves
/// comfortable headroom for `reasoning.effort = medium` plus Codex V2 `memory_summary.md` JSON.
pub const PHASE2_MAX_OUTPUT_TOKENS: u64 = 32_768;
/// Expanded output ceiling used on Phase 2 truncation retries.
pub const PHASE2_RETRY_MAX_OUTPUT_TOKENS: u64 = 65_536;
pub const MAX_GATEWAY_RETRIES: usize = 3;
/// Fallback model context window (tokens) when `/v1/models` does not report one.
pub const DEFAULT_MODEL_CONTEXT_WINDOW_TOKENS: u64 = 128_000;
/// Minimum Phase 1 per-unit UTF-8 char/byte budget computed from model context window.
pub const PHASE1_CHAR_BUDGET_MIN: usize = 48_000;
/// Maximum Phase 1 per-unit UTF-8 char/byte budget computed from model context window.
pub const PHASE1_CHAR_BUDGET_MAX: usize = 320_000;
const MODEL_CATALOG_CACHE_TTL: Duration = Duration::from_secs(300);
const MODEL_CATALOG_CACHE_MAX_ENTRIES: usize = 32;

struct CachedModelCatalog {
    fetched_at: Instant,
    models: Vec<GatewayModelInfo>,
}

pub(super) type ModelCatalogCacheKey = (String, Option<String>);

static MODEL_CATALOG_CACHE: OnceLock<Mutex<HashMap<ModelCatalogCacheKey, CachedModelCatalog>>> =
    OnceLock::new();

fn model_catalog_cache() -> &'static Mutex<HashMap<ModelCatalogCacheKey, CachedModelCatalog>> {
    MODEL_CATALOG_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) fn cache_key(base_url: &str, api_key_env: Option<&str>) -> ModelCatalogCacheKey {
    let env_key = api_key_env
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    (base_url.to_string(), env_key)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayModelInfo {
    /// Exact verbatim model ID returned by the gateway (`data[].id`).
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owned_by: Option<String>,
    /// Raw protocol string reported by the gateway (if any).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_protocol: Option<String>,
    /// Canonical protocol suggestion for the UI (`anthropic_messages` | `openai_responses` | `openai_chat`).
    pub suggested_protocol: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ratio: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supports_thinking: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GatewayProbeResult {
    pub ok: bool,
    pub endpoint: String,
    pub healthy: bool,
    pub latency_ms: u64,
    pub models: Vec<GatewayModelInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayTokenUsage {
    pub input_tokens: u64,
    pub cached_tokens: u64,
    pub output_tokens: u64,
}

impl GatewayTokenUsage {
    pub fn add_assign(&mut self, other: &Self) {
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.cached_tokens = self.cached_tokens.saturating_add(other.cached_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
    }
}

/// Alias for [`GatewayTokenUsage`] used by the unified multi-turn tool-calling API.
pub type GatewayUsage = GatewayTokenUsage;

/// Connection & model configuration for multi-turn tool-calling gateway requests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayCallConfig {
    pub endpoint: String,
    pub protocol: String,
    /// Exact verbatim model ID configured by the user.
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}

/// Tool schema definition passed to `call_gateway_tool_turn` across all wire protocols.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GatewayToolDef {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

/// Single tool invocation emitted by the model in a multi-turn tool loop.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GatewayToolCall {
    pub call_id: String,
    pub name: String,
    /// Raw JSON arguments string (matching OpenAI Responses/Chat; serialized from `input` on Anthropic).
    pub arguments: String,
}

impl GatewayToolCall {
    /// Parse `arguments` as JSON (treating empty/whitespace as `{}`).
    pub fn parse_arguments(&self) -> Result<Value> {
        let trimmed = self.arguments.trim();
        if trimmed.is_empty() {
            return Ok(json!({}));
        }
        serde_json::from_str(trimmed)
            .with_context(|| format!("parse JSON arguments for tool `{}`", self.name))
    }
}

/// Protocol-agnostic conversation turn message for multi-turn tool calling.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum GatewayTurnMessage {
    User(String),
    Assistant {
        text: String,
        tool_calls: Vec<GatewayToolCall>,
        /// Raw provider output items (e.g. OpenAI Responses `output[]`, Anthropic `content[]`
        /// thinking blocks, or OpenAI Chat assistant message with `reasoning_content`).
        #[serde(default)]
        raw_output_items: Vec<Value>,
    },
    ToolResult {
        call_id: String,
        name: String,
        output: String,
    },
}

/// Normalized response from one turn of `call_gateway_tool_turn`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GatewayToolTurnResult {
    pub text: String,
    pub tool_calls: Vec<GatewayToolCall>,
    #[serde(default)]
    pub raw_output_items: Vec<Value>,
    pub usage: GatewayUsage,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
}

impl GatewayToolTurnResult {
    /// Convert this turn's response into a `GatewayTurnMessage::Assistant` for replay on the next turn.
    pub fn to_assistant_message(&self) -> GatewayTurnMessage {
        GatewayTurnMessage::Assistant {
            text: self.text.clone(),
            tool_calls: self.tool_calls.clone(),
            raw_output_items: self.raw_output_items.clone(),
        }
    }

    /// Consume this turn's response into a `GatewayTurnMessage::Assistant` for replay on the next turn.
    pub fn into_assistant_message(self) -> GatewayTurnMessage {
        GatewayTurnMessage::Assistant {
            text: self.text,
            tool_calls: self.tool_calls,
            raw_output_items: self.raw_output_items,
        }
    }
}

#[derive(Debug, Clone)]
pub struct GatewayExtractRequest<'a> {
    pub endpoint: &'a str,
    pub protocol: &'a str,
    /// Exact verbatim model ID configured by the user.
    pub model: &'a str,
    pub api_key_env: Option<&'a str>,
    pub disable_thinking: bool,
    pub reasoning_effort: Option<&'a str>,
    pub max_output_tokens: Option<u64>,
    pub timeout_secs: Option<u64>,
    pub system_prompt: &'a str,
    pub user_input: &'a str,
}

#[derive(Debug, Clone)]
pub struct GatewayExtractOutcome {
    pub output: Phase1Output,
    pub usage: GatewayTokenUsage,
    pub duration_ms: u64,
}

#[derive(Debug, Clone)]
pub struct GatewayScopedPhase2Outcome {
    pub output: ScopedPhase2Output,
    pub usage: GatewayTokenUsage,
    pub duration_ms: u64,
}

pub(super) struct ToolTurnBodyParams<'a> {
    pub model: &'a str,
    pub system_prompt: &'a str,
    pub messages: &'a [GatewayTurnMessage],
    pub tools: &'a [GatewayToolDef],
    pub max_output_tokens: u64,
    pub reasoning_effort: Option<&'a str>,
    pub disable_thinking: bool,
}

pub(super) fn value_to_arguments_string(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => "{}".to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => serde_json::to_string(other).unwrap_or_else(|_| "{}".to_string()),
    }
}

pub(super) fn parse_tool_arguments_object(raw: &str) -> Value {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return json!({});
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(v @ Value::Object(_)) => v,
        Ok(other) => json!({ "value": other }),
        Err(_) => json!({ "_raw_arguments": raw }),
    }
}

/// Infer the best canonical protocol from a `/v1/models` entry's `protocol` and `api_path`.
fn infer_model_protocol(raw_protocol: Option<&str>, api_path: Option<&str>) -> String {
    if let Some(p) = raw_protocol.and_then(normalize_phase1_protocol) {
        return p.to_string();
    }
    if let Some(path) = api_path {
        let lower = path.trim().to_ascii_lowercase();
        if lower.contains("/messages") {
            return PROTOCOL_ANTHROPIC_MESSAGES.to_string();
        }
        if lower.contains("/responses") {
            return PROTOCOL_OPENAI_RESPONSES.to_string();
        }
        if lower.contains("/chat/completions") {
            return PROTOCOL_OPENAI_CHAT.to_string();
        }
    }
    PROTOCOL_OPENAI_CHAT.to_string()
}

/// Parse a `/v1/models` JSON response (supports both rich `codex-mixin` and standard OpenAI shapes).
pub fn parse_models_catalog(raw: &str) -> Result<Vec<GatewayModelInfo>> {
    let val: Value = serde_json::from_str(raw.trim()).context("parse /v1/models JSON")?;
    let items = val
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| val.get("models").and_then(Value::as_array))
        .or_else(|| val.as_array())
        .ok_or_else(|| anyhow!("/v1/models response has no `data` array"))?;

    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(id) = item
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let raw_protocol = item
            .get("protocol")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let api_path = item
            .get("api_path")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let suggested_protocol = infer_model_protocol(raw_protocol.as_deref(), api_path.as_deref());
        out.push(GatewayModelInfo {
            id: id.to_string(),
            display_name: item
                .get("display_name")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            owned_by: item
                .get("owned_by")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            raw_protocol,
            suggested_protocol,
            api_path,
            ratio: item
                .get("ratio")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            context_window: item
                .get("context_window")
                .or_else(|| item.get("context_length"))
                .or_else(|| item.get("max_context_length"))
                .and_then(Value::as_u64),
            max_output_tokens: item.get("max_output_tokens").and_then(Value::as_u64),
            supports_thinking: item.get("supports_thinking").and_then(Value::as_bool),
            price_type: item
                .get("price_type")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
        });
    }
    Ok(out)
}

/// Compute the conservative Phase 1 per-session UTF-8 char/byte budget from a model's
/// `context_window` (in tokens).
///
/// Uses 70% of the context window (defaulting to `128_000` tokens when `None` or `0`),
/// scaled conservatively at 3 UTF-8 bytes/chars per token for mixed CJK/English transcripts,
/// and clamped to `[PHASE1_CHAR_BUDGET_MIN, PHASE1_CHAR_BUDGET_MAX]` (`[48_000, 320_000]`).
pub fn phase1_char_budget_from_context_window(context_window: Option<u64>) -> usize {
    let tokens = context_window
        .filter(|&w| w > 0)
        .unwrap_or(DEFAULT_MODEL_CONTEXT_WINDOW_TOKENS);
    let usable_tokens = (tokens as u128).saturating_mul(70) / 100;
    let chars = usable_tokens.saturating_mul(3);
    chars.clamp(PHASE1_CHAR_BUDGET_MIN as u128, PHASE1_CHAR_BUDGET_MAX as u128) as usize
}

/// Look up a model's positive `context_window` (verbatim ID match) in a pre-fetched catalog.
pub fn find_model_context_window(models: &[GatewayModelInfo], model: &str) -> Option<u64> {
    let target = model.trim();
    if target.is_empty() {
        return None;
    }
    models
        .iter()
        .find(|m| m.id == target)
        .and_then(|m| m.context_window)
        .filter(|&w| w > 0)
}

/// Resolve a model's `context_window` (tokens) from the gateway's `/v1/models` catalog,
/// reusing an in-process TTL cache (populated by both this helper and `probe_gateway`).
pub fn resolve_model_context_window(
    endpoint: &str,
    api_key_env: Option<&str>,
    model: &str,
) -> Option<u64> {
    let target = model.trim();
    if target.is_empty() {
        return None;
    }
    let base = normalize_gateway_base(endpoint).ok()?;
    let key = cache_key(&base, api_key_env);
    {
        let cache = model_catalog_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = cache.get(&key)
            && entry.fetched_at.elapsed() < MODEL_CATALOG_CACHE_TTL
        {
            return find_model_context_window(&entry.models, target);
        }
    }
    let probe = probe_gateway(&base, api_key_env);
    if !probe.ok {
        return None;
    }
    find_model_context_window(&probe.models, target)
}

pub(super) fn insert_model_catalog_cache(key: ModelCatalogCacheKey, models: Vec<GatewayModelInfo>) {
    let mut cache = model_catalog_cache().lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|_, v| v.fetched_at.elapsed() < MODEL_CATALOG_CACHE_TTL);
    while cache.len() >= MODEL_CATALOG_CACHE_MAX_ENTRIES {
        let Some(oldest_key) = cache
            .iter()
            .min_by_key(|(_, v)| v.fetched_at)
            .map(|(k, _)| k.clone())
        else {
            break;
        };
        cache.remove(&oldest_key);
    }
    cache.insert(
        key,
        CachedModelCatalog {
            fetched_at: Instant::now(),
            models,
        },
    );
}

/// Run a single stateless Phase 1 extraction against the configured gateway using the exact model ID.
pub fn extract_phase1_unit(req: &GatewayExtractRequest<'_>) -> Result<GatewayExtractOutcome> {
    let start = Instant::now();
    let mut schema = phase1_output_schema();
    // Strict OpenAI Responses JSON Schema requires every property in `required` and plain string types.
    if let Some(obj) = schema.as_object_mut() {
        obj.insert(
            "properties".to_string(),
            json!({
                "rollout_summary": { "type": "string" },
                "rollout_slug": { "type": "string" },
                "global_raw_memory": { "type": "string" }
            }),
        );
        obj.insert(
            "required".to_string(),
            json!(["rollout_summary", "rollout_slug", "global_raw_memory"]),
        );
        obj.insert("additionalProperties".to_string(), json!(false));
    }
    let (raw_text, usage) = call_gateway_raw(
        req,
        "phase1_output",
        schema,
        EXTRACT_MAX_OUTPUT_TOKENS,
        EXTRACT_TIMEOUT_SECS,
    )?;
    let model = req.model.trim();
    let output = Phase1Output::parse_lenient(&raw_text)
        .map_err(|e| anyhow!("invalid Phase 1 JSON from model `{model}`: {e}"))?;

    Ok(GatewayExtractOutcome {
        output,
        usage,
        duration_ms: start.elapsed().as_millis() as u64,
    })
}

/// Run a single scoped Phase 2 patch consolidation call against the configured gateway.
pub fn consolidate_phase2_scope_via_gateway(
    req: &GatewayExtractRequest<'_>,
) -> Result<GatewayScopedPhase2Outcome> {
    let start = Instant::now();
    let (raw_text, usage) = call_gateway_raw(
        req,
        "scoped_phase2_output",
        scoped_phase2_output_schema(),
        PHASE2_MAX_OUTPUT_TOKENS,
        PHASE2_TIMEOUT_SECS,
    )?;
    let model = req.model.trim();
    let output = ScopedPhase2Output::parse_lenient(&raw_text)
        .map_err(|e| anyhow!("invalid Phase 2 JSON from model `{model}`: {e}"))?;

    Ok(GatewayScopedPhase2Outcome {
        output,
        usage,
        duration_ms: start.elapsed().as_millis() as u64,
    })
}

fn call_gateway_raw(
    req: &GatewayExtractRequest<'_>,
    schema_name: &str,
    schema: Value,
    default_max_output_tokens: u64,
    default_timeout_secs: u64,
) -> Result<(String, GatewayTokenUsage)> {
    let base = normalize_gateway_base(req.endpoint)?;
    let model = req.model.trim();
    if model.is_empty() {
        bail!("gateway model is empty; connect to your gateway and select a model first");
    }
    let protocol = normalize_phase1_protocol(req.protocol)
        .ok_or_else(|| anyhow!("unsupported gateway protocol: {:?}", req.protocol))?;
    let api_key = resolve_api_key(req.api_key_env, &base)?;
    let loopback = is_loopback_url(&base);
    let max_output_tokens = req.max_output_tokens.unwrap_or(default_max_output_tokens);
    let timeout_secs = req.timeout_secs.unwrap_or(default_timeout_secs);

    match protocol {
        PROTOCOL_ANTHROPIC_MESSAGES => {
            let mut include_thinking = true;
            let mut headers = vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("anthropic-version".to_string(), "2023-06-01".to_string()),
            ];
            if !api_key.is_empty() {
                headers.push(("x-api-key".to_string(), api_key.clone()));
            }
            let url = format!("{base}/v1/messages");
            let (code, resp) = loop {
                let body = build_anthropic_messages_body(model, max_output_tokens, req, include_thinking);
                let sent_thinking = body.get("thinking").is_some();
                let payload = serde_json::to_vec(&body)?;
                let (code, resp) = gateway_http_with_retry(
                    "POST",
                    &url,
                    &headers,
                    Some(&payload),
                    timeout_secs,
                    loopback,
                )?;
                if detect_anthropic_thinking_compat_fallback(code, &resp, sent_thinking) {
                    include_thinking = false;
                    continue;
                }
                break (code, resp);
            };
            ensure_http_ok("POST /v1/messages", code, &resp, &api_key)?;
            parse_anthropic_messages_response(&resp)
        }
        PROTOCOL_OPENAI_RESPONSES => {
            let body = build_openai_responses_body(model, max_output_tokens, req, schema_name, schema);
            let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
            if !api_key.is_empty() {
                headers.push(("Authorization".to_string(), format!("Bearer {api_key}")));
            }
            let payload = serde_json::to_vec(&body)?;
            let (code, resp) = gateway_http_with_retry(
                "POST",
                &format!("{base}/v1/responses"),
                &headers,
                Some(&payload),
                timeout_secs,
                loopback,
            )?;
            ensure_http_ok("POST /v1/responses", code, &resp, &api_key)?;
            parse_openai_responses_body(&resp)
        }
        PROTOCOL_OPENAI_CHAT => {
            let mut use_schema = true;
            let mut use_reasoning = !req.disable_thinking
                && req.reasoning_effort.and_then(normalize_reasoning_effort).is_some();
            let mut use_max_completion_tokens = false;
            let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
            if !api_key.is_empty() {
                headers.push(("Authorization".to_string(), format!("Bearer {api_key}")));
            }
            let url = format!("{base}/v1/chat/completions");
            let (code, resp) = loop {
                let body = build_openai_chat_body(
                    model,
                    max_output_tokens,
                    req,
                    use_schema.then_some(schema_name),
                    use_schema.then_some(&schema),
                    use_reasoning,
                    use_max_completion_tokens,
                );
                let payload = serde_json::to_vec(&body)?;
                let (code, resp) = gateway_http_with_retry(
                    "POST",
                    &url,
                    &headers,
                    Some(&payload),
                    timeout_secs,
                    loopback,
                )?;
                let fallback = detect_openai_chat_compat_fallback(
                    code,
                    &resp,
                    use_schema,
                    use_reasoning,
                    false,
                    !use_max_completion_tokens,
                );
                if !fallback.any() {
                    break (code, resp);
                }
                if fallback.drop_json_schema {
                    use_schema = false;
                }
                if fallback.drop_reasoning_effort {
                    use_reasoning = false;
                }
                if fallback.use_max_completion_tokens {
                    use_max_completion_tokens = true;
                }
            };
            ensure_http_ok("POST /v1/chat/completions", code, &resp, &api_key)?;
            parse_openai_chat_response(&resp)
        }
        _ => bail!("unsupported protocol: {protocol}"),
    }
}

/// Execute one turn of a multi-turn tool-calling conversation across any supported gateway
/// protocol (`openai_responses`, `anthropic_messages`, `openai_chat`).
pub fn call_gateway_tool_turn(
    cfg: &GatewayCallConfig,
    system_prompt: &str,
    messages: &[GatewayTurnMessage],
    tools: &[GatewayToolDef],
    max_output_tokens: u32,
    reasoning_effort: Option<&str>,
    disable_thinking: bool,
) -> Result<GatewayToolTurnResult> {
    let start = Instant::now();
    let base = normalize_gateway_base(&cfg.endpoint)?;
    let model = cfg.model.trim();
    if model.is_empty() {
        bail!("gateway model is empty; connect to your gateway and select a model first");
    }
    let protocol = normalize_phase1_protocol(&cfg.protocol)
        .ok_or_else(|| anyhow!("unsupported gateway protocol: {:?}", cfg.protocol))?;
    let api_key = resolve_api_key(cfg.api_key_env.as_deref(), &base)?;
    let loopback = is_loopback_url(&base);
    let timeout_secs = cfg.timeout_secs.unwrap_or(PHASE2_TIMEOUT_SECS);
    let params = ToolTurnBodyParams {
        model,
        system_prompt,
        messages,
        tools,
        max_output_tokens: u64::from(max_output_tokens),
        reasoning_effort,
        disable_thinking,
    };

    let mut result = match protocol {
        PROTOCOL_OPENAI_RESPONSES => {
            let body = build_openai_responses_tool_body(&params);
            let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
            if !api_key.is_empty() {
                headers.push(("Authorization".to_string(), format!("Bearer {api_key}")));
            }
            let payload = serde_json::to_vec(&body)?;
            let (code, resp) = gateway_http_with_retry(
                "POST",
                &format!("{base}/v1/responses"),
                &headers,
                Some(&payload),
                timeout_secs,
                loopback,
            )?;
            ensure_http_ok("POST /v1/responses", code, &resp, &api_key)?;
            parse_openai_responses_tool_body(&resp)?
        }
        PROTOCOL_ANTHROPIC_MESSAGES => {
            let mut include_thinking = true;
            let mut headers = vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("anthropic-version".to_string(), "2023-06-01".to_string()),
            ];
            if !api_key.is_empty() {
                headers.push(("x-api-key".to_string(), api_key.clone()));
            }
            let url = format!("{base}/v1/messages");
            let (code, resp) = loop {
                let body = build_anthropic_messages_tool_body(&params, include_thinking);
                let sent_thinking = body.get("thinking").is_some();
                let payload = serde_json::to_vec(&body)?;
                let (code, resp) = gateway_http_with_retry(
                    "POST",
                    &url,
                    &headers,
                    Some(&payload),
                    timeout_secs,
                    loopback,
                )?;
                if detect_anthropic_thinking_compat_fallback(code, &resp, sent_thinking) {
                    include_thinking = false;
                    continue;
                }
                break (code, resp);
            };
            ensure_http_ok("POST /v1/messages", code, &resp, &api_key)?;
            parse_anthropic_messages_tool_response(&resp)?
        }
        PROTOCOL_OPENAI_CHAT => {
            let mut use_reasoning = !disable_thinking
                && reasoning_effort.and_then(normalize_reasoning_effort).is_some();
            let mut use_parallel = !tools.is_empty();
            let mut use_max_completion_tokens = false;
            let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
            if !api_key.is_empty() {
                headers.push(("Authorization".to_string(), format!("Bearer {api_key}")));
            }
            let url = format!("{base}/v1/chat/completions");
            let (code, resp) = loop {
                let body = build_openai_chat_tool_body(
                    &params,
                    use_reasoning,
                    use_parallel,
                    use_max_completion_tokens,
                );
                let payload = serde_json::to_vec(&body)?;
                let (code, resp) = gateway_http_with_retry(
                    "POST",
                    &url,
                    &headers,
                    Some(&payload),
                    timeout_secs,
                    loopback,
                )?;
                let fallback = detect_openai_chat_compat_fallback(
                    code,
                    &resp,
                    false,
                    use_reasoning,
                    use_parallel,
                    !use_max_completion_tokens,
                );
                if !fallback.any() {
                    break (code, resp);
                }
                if fallback.drop_reasoning_effort {
                    use_reasoning = false;
                }
                if fallback.drop_parallel_tool_calls {
                    use_parallel = false;
                }
                if fallback.use_max_completion_tokens {
                    use_max_completion_tokens = true;
                }
            };
            ensure_http_ok("POST /v1/chat/completions", code, &resp, &api_key)?;
            parse_openai_chat_tool_response(&resp)?
        }
        _ => bail!("unsupported protocol: {protocol}"),
    };
    result.duration_ms = start.elapsed().as_millis() as u64;
    Ok(result)
}
