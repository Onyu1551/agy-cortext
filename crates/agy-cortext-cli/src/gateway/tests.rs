use std::collections::HashMap;
use std::time::Duration;

use codex_memory_core::redact::REDACTED_SECRET;
use serde_json::{Value, json};

use crate::http_client::{IpPolicy, gateway_initial_ip_policy, parse_retry_after_header};

use super::anthropic::extract_anthropic_usage;
use super::ssrf::redact_gateway_error;
use super::transport::{MAX_RETRY_AFTER_SECS, is_retryable_http_status};
use super::*;

#[test]
fn normalizes_gateway_base_and_detects_loopback() {
    assert_eq!(normalize_gateway_base("http://127.0.0.1:8241/v1/").unwrap(), "http://127.0.0.1:8241");
    assert_eq!(normalize_gateway_base("http://localhost:8241").unwrap(), "http://localhost:8241");
    assert_eq!(normalize_gateway_base("https://api.example.com/v1").unwrap(), "https://api.example.com");
    assert!(normalize_gateway_base("ftp://bad").is_err());
    assert!(normalize_gateway_base("http://127.0.0.1:8241 bad").is_err());

    assert!(is_loopback_url("http://127.0.0.1:8241"));
    assert!(is_loopback_url("http://127.0.0.2:8241"));
    assert!(is_loopback_url("http://127.255.255.254:8241"));
    assert!(is_loopback_url("http://localhost:11434"));
    assert!(is_loopback_url("http://localhost.:11434"));
    assert!(is_loopback_url("http://LOCALHOST.:8241"));
    assert!(is_loopback_url("http://[::1]:8241"));
    assert!(is_loopback_url("http://[::ffff:127.0.0.1]:8241"));
    assert!(is_loopback_url("http://0177.0.0.1:8241"));
    assert!(!is_loopback_url("http://192.168.1.50:8241"));
    assert!(!is_loopback_url("http://[64:ff9b::127.0.0.1]:8241"));
    assert!(!is_loopback_url("https://api.openai.com"));
}

#[test]
fn parses_codex_mixin_and_standard_models_catalog_verbatim() {
    let mixin_raw = r#"{
        "object": "list",
        "data": [
            {
                "id": "deepseek-flash-example",
                "display_name": "DeepSeek Flash Example (0.1x)",
                "owned_by": "example-gateway",
                "protocol": "anthropic_messages",
                "api_path": "/v1/messages",
                "ratio": "0.1x",
                "context_window": 1024000,
                "supports_thinking": true
            },
            {
                "id": "gpt-example-model",
                "protocol": "open_ai_responses",
                "api_path": "/v1/responses",
                "ratio": "0.3x"
            }
        ]
    }"#;
    let models = parse_models_catalog(mixin_raw).unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].id, "deepseek-flash-example");
    assert_eq!(models[0].suggested_protocol, PROTOCOL_ANTHROPIC_MESSAGES);
    assert_eq!(models[0].ratio.as_deref(), Some("0.1x"));
    assert_eq!(models[1].id, "gpt-example-model");
    assert_eq!(models[1].suggested_protocol, PROTOCOL_OPENAI_RESPONSES);

    let minimal_raw = r#"{"data": [{"id": "qwen2.5:14b"}]}"#;
    let minimal = parse_models_catalog(minimal_raw).unwrap();
    assert_eq!(minimal.len(), 1);
    assert_eq!(minimal[0].id, "qwen2.5:14b");
    assert_eq!(minimal[0].suggested_protocol, PROTOCOL_OPENAI_CHAT);
}

#[test]
fn parses_all_three_wire_protocols() {
    let anth = r#"{
        "content": [
            {"type": "thinking", "thinking": "hmm"},
            {"type": "text", "text": "{\"rollout_slug\":\"s\",\"rollout_summary\":\"sum\",\"raw_memory\":\"\"}"}
        ],
        "usage": {"input_tokens": 1200, "cache_read_input_tokens": 300, "output_tokens": 90}
    }"#;
    let (t, u) = parse_anthropic_messages_response(anth).unwrap();
    assert!(t.contains("\"rollout_slug\":\"s\""));
    assert_eq!((u.input_tokens, u.cached_tokens, u.output_tokens), (1200, 300, 90));

    let sse = concat!(
        "event: response.output_text.delta\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"{\\\"rollout_slug\\\":\\\"x\\\",\"}\n\n",
        "event: response.output_text.delta\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"\\\"rollout_summary\\\":\\\"y\\\",\\\"raw_memory\\\":\\\"\\\"}\"}\n\n",
        "event: response.completed\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":500,\"input_tokens_details\":{\"cached_tokens\":100},\"output_tokens\":40}}}\n\n"
    );
    let (t2, u2) = parse_openai_responses_body(sse).unwrap();
    assert!(t2.contains("\"rollout_summary\":\"y\""));
    assert_eq!((u2.input_tokens, u2.cached_tokens, u2.output_tokens), (500, 100, 40));

    let chat = r#"{
        "choices": [{"message": {"content": "```json\n{\"rollout_slug\":\"c\",\"rollout_summary\":\"ok\",\"raw_memory\":\"\"}\n```"}}],
        "usage": {"prompt_tokens": 800, "prompt_tokens_details": {"cached_tokens": 200}, "completion_tokens": 55}
    }"#;
    let (t3, u3) = parse_openai_chat_response(chat).unwrap();
    assert!(t3.contains("\"rollout_slug\":\"c\""));
    assert_eq!((u3.input_tokens, u3.cached_tokens, u3.output_tokens), (800, 200, 55));
}

#[test]
fn rejects_truncated_responses_and_parses_retry_after() {
    let anth_trunc = r#"{"stop_reason":"max_tokens","content":[{"type":"text","text":"{\"a\":1"}]}"#;
    assert!(parse_anthropic_messages_response(anth_trunc).unwrap_err().to_string().contains("truncated"));

    let chat_trunc = r#"{"choices":[{"finish_reason":"length","message":{"content":"{\"a\":"}}]}"#;
    assert!(parse_openai_chat_response(chat_trunc).unwrap_err().to_string().contains("truncated"));

    let resp_trunc = r#"{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},"output_text":"{}"}"#;
    assert!(parse_openai_responses_body(resp_trunc).unwrap_err().to_string().contains("incomplete"));

    let resp_sse_trunc = "data: {\"type\":\"response.incomplete\",\"response\":{\"incomplete_details\":{\"reason\":\"max_output_tokens\"}}}\n\n";
    assert!(parse_openai_responses_body(resp_sse_trunc).unwrap_err().to_string().contains("incomplete"));

    let mut h1 = HashMap::new();
    h1.insert("retry-after".to_string(), "4".to_string());
    assert_eq!(parse_retry_after_header(&h1, MAX_RETRY_AFTER_SECS), Some(4));

    let mut h2 = HashMap::new();
    h2.insert("retry-after".to_string(), "999".to_string());
    assert_eq!(parse_retry_after_header(&h2, MAX_RETRY_AFTER_SECS), Some(MAX_RETRY_AFTER_SECS));

    assert_eq!(parse_retry_after_header(&HashMap::new(), MAX_RETRY_AFTER_SECS), None);

    assert!(is_retryable_http_status(429));
    assert!(is_retryable_http_status(503));
    assert!(!is_retryable_http_status(400));
    assert_eq!(gateway_initial_ip_policy("http://127.0.0.1:8241"), IpPolicy::GatewayLoopback);
    assert_eq!(gateway_initial_ip_policy("http://192.168.1.50:8241"), IpPolicy::GatewaySavedPrivate);
    assert_eq!(gateway_initial_ip_policy("https://api.example.com"), IpPolicy::PublicOnly);
}

#[test]
fn openai_responses_reasoning_effort_and_disable_thinking() {
    let base_req = |disable_thinking: bool, reasoning_effort: Option<&'static str>| GatewayExtractRequest {
        endpoint: "http://127.0.0.1:8241",
        protocol: PROTOCOL_OPENAI_RESPONSES,
        model: "mock-model",
        api_key_env: None,
        disable_thinking,
        reasoning_effort,
        max_output_tokens: None,
        timeout_secs: None,
        system_prompt: "sys",
        user_input: "usr",
    };
    // disable_thinking=true with None sends effort="low" instead of omitting reasoning
    let b_dis_none = build_openai_responses_body("mock-model", 1024, &base_req(true, None), "s", json!({}));
    assert_eq!(b_dis_none["reasoning"]["effort"], "low");

    // Explicit reasoning_effort is honored even when disable_thinking=true
    let b_dis_low = build_openai_responses_body("mock-model", 1024, &base_req(true, Some("low")), "s", json!({}));
    assert_eq!(b_dis_low["reasoning"]["effort"], "low");
    let b_dis_high = build_openai_responses_body("mock-model", 1024, &base_req(true, Some("high")), "s", json!({}));
    assert_eq!(b_dis_high["reasoning"]["effort"], "high");

    let b_med = build_openai_responses_body("mock-model", 1024, &base_req(false, Some("medium")), "s", json!({}));
    assert_eq!(b_med["reasoning"]["effort"], "medium");

    let b_none = build_openai_responses_body("mock-model", 1024, &base_req(false, None), "s", json!({}));
    assert!(b_none.get("reasoning").is_none());
}

#[test]
fn phase1_char_budget_from_context_window_bounds_and_lookup() {
    // Fallback 128k -> 70% = 89_600 tokens * 3 = 268_800
    assert_eq!(phase1_char_budget_from_context_window(None), 268_800);
    assert_eq!(phase1_char_budget_from_context_window(Some(0)), 268_800);
    // Small context window clamps to min 48_000
    assert_eq!(phase1_char_budget_from_context_window(Some(8_192)), PHASE1_CHAR_BUDGET_MIN);
    assert_eq!(phase1_char_budget_from_context_window(Some(16_000)), PHASE1_CHAR_BUDGET_MIN);
    // Mid-size scales proportionally: 32_000 * 70% * 3 = 67_200, 64_000 * 70% * 3 = 134_400
    assert_eq!(phase1_char_budget_from_context_window(Some(32_000)), 67_200);
    assert_eq!(phase1_char_budget_from_context_window(Some(64_000)), 134_400);
    // Large context window clamps to max 320_000 without overflowing
    assert_eq!(phase1_char_budget_from_context_window(Some(200_000)), PHASE1_CHAR_BUDGET_MAX);
    assert_eq!(phase1_char_budget_from_context_window(Some(1_024_000)), PHASE1_CHAR_BUDGET_MAX);
    assert_eq!(phase1_char_budget_from_context_window(Some(u64::MAX)), PHASE1_CHAR_BUDGET_MAX);

    let catalog = parse_models_catalog(
        r#"{"data":[
            {"id":"model-a","context_window":200000},
            {"id":"model-b","context_length":65536},
            {"id":"model-zero","context_window":0}
        ]}"#,
    )
    .unwrap();
    assert_eq!(find_model_context_window(&catalog, "model-a"), Some(200_000));
    assert_eq!(find_model_context_window(&catalog, "model-b"), Some(65_536));
    assert_eq!(find_model_context_window(&catalog, "model-zero"), None);
    assert_eq!(find_model_context_window(&catalog, "missing"), None);
}

#[test]
fn openai_responses_sse_requires_terminal_completed_event() {
    // Delta-only stream that drops before response.completed MUST fail closed
    let truncated_sse = concat!(
        "event: response.output_text.delta\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"{\\\"rollout_slug\\\":\\\"partial\\\"}\"}\n\n"
    );
    let err = parse_openai_responses_body(truncated_sse).unwrap_err().to_string();
    assert!(err.contains("response.completed") || err.contains("incomplete"), "{err}");

    // response.completed with status=incomplete fails with reason
    let completed_incomplete = concat!(
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"partial\"}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"incomplete\",\"incomplete_details\":{\"reason\":\"max_output_tokens\"}}}\n\n"
    );
    let err2 = parse_openai_responses_body(completed_incomplete).unwrap_err().to_string();
    assert!(err2.contains("max_output_tokens"), "{err2}");

    // response.failed fails cleanly with redacted error
    let failed_sse = "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"message\":\"upstream failure sk-secret12345678901234567890\"}}}\n\n";
    let err3 = parse_openai_responses_body(failed_sse).unwrap_err().to_string();
    assert!(err3.contains("upstream failure"), "{err3}");
    assert!(!err3.contains("sk-secret12345678901234567890"), "{err3}");

    // Completed stream with output[] only (no deltas) succeeds and skips reasoning items
    let output_only = concat!(
        "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[",
        "{\"type\":\"reasoning\",\"content\":[{\"type\":\"text\",\"text\":\"internal thought\"}]},",
        "{\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"{\\\"ok\\\":true}\"}]}",
        "],\"usage\":{\"input_tokens\":10,\"output_tokens\":5}}}\n\n"
    );
    let (text, usage) = parse_openai_responses_body(output_only).unwrap();
    assert_eq!(text, "{\"ok\":true}");
    assert_eq!(usage.input_tokens, 10);
    assert_eq!(usage.output_tokens, 5);
}

#[test]
fn anthropic_and_openai_chat_reasoning_and_schema_builders() {
    let make_req = |disable_thinking: bool, reasoning_effort: Option<&'static str>| GatewayExtractRequest {
        endpoint: "http://127.0.0.1:8241",
        protocol: PROTOCOL_ANTHROPIC_MESSAGES,
        model: "claude-test",
        api_key_env: None,
        disable_thinking,
        reasoning_effort,
        max_output_tokens: None,
        timeout_secs: None,
        system_prompt: "sys",
        user_input: "usr",
    };

    let a_dis = build_anthropic_messages_body("claude-test", 32_768, &make_req(true, Some("high")), true);
    assert_eq!(a_dis["thinking"]["type"], "disabled");

    let a_low = build_anthropic_messages_body("claude-test", 32_768, &make_req(false, Some("low")), true);
    assert_eq!(a_low["thinking"]["type"], "enabled");
    assert_eq!(a_low["thinking"]["budget_tokens"], 2_048);

    let a_med = build_anthropic_messages_body("claude-test", 32_768, &make_req(false, Some("medium")), true);
    assert_eq!(a_med["thinking"]["budget_tokens"], 8_192);

    let a_high = build_anthropic_messages_body("claude-test", 32_768, &make_req(false, Some("high")), true);
    assert_eq!(a_high["thinking"]["budget_tokens"], 16_384);

    // Budget clamps strictly below max_tokens and omits when max_tokens <= 1024
    let a_clamped = build_anthropic_messages_body("claude-test", 4_096, &make_req(false, Some("high")), true);
    assert_eq!(a_clamped["thinking"]["budget_tokens"], 3_072);
    let a_tiny = build_anthropic_messages_body("claude-test", 1_024, &make_req(false, Some("low")), true);
    assert!(a_tiny.get("thinking").is_none());

    // OpenAI chat strict json_schema + reasoning_effort
    let schema = json!({"type": "object", "properties": {"ok": {"type": "boolean"}}, "required": ["ok"], "additionalProperties": false});
    let c_strict = build_openai_chat_body(
        "gpt-test",
        8_192,
        &make_req(false, Some("medium")),
        Some("phase1_output"),
        Some(&schema),
        true,
        false,
    );
    assert_eq!(c_strict["response_format"]["type"], "json_schema");
    assert_eq!(c_strict["response_format"]["json_schema"]["name"], "phase1_output");
    assert_eq!(c_strict["response_format"]["json_schema"]["strict"], true);
    assert_eq!(c_strict["reasoning_effort"], "medium");

    let c_fallback = build_openai_chat_body(
        "gpt-test",
        8_192,
        &make_req(true, Some("high")),
        None,
        None,
        true,
        false,
    );
    assert_eq!(c_fallback["response_format"]["type"], "json_object");
    assert!(c_fallback.get("reasoning_effort").is_none());

    // Fallback detection distinguishes unsupported schema/effort from context/auth errors
    let fb_schema = detect_openai_chat_compat_fallback(
        400,
        r#"{"error":{"message":"response_format json_schema is not supported"}}"#,
        true,
        true,
        false,
        true,
    );
    assert!(fb_schema.drop_json_schema);
    assert!(!fb_schema.drop_reasoning_effort);

    let fb_effort = detect_openai_chat_compat_fallback(
        422,
        r#"{"error":{"message":"unknown parameter reasoning_effort"}}"#,
        true,
        true,
        false,
        true,
    );
    assert!(fb_effort.drop_reasoning_effort);

    let fb_ctx = detect_openai_chat_compat_fallback(
        400,
        r#"{"error":{"message":"context_length_exceeded"}}"#,
        true,
        true,
        true,
        true,
    );
    assert!(!fb_ctx.any());
}

#[test]
fn builds_and_parses_openai_responses_tool_turns() {
    let tools = vec![GatewayToolDef {
        name: "memory_read".to_string(),
        description: "Read a memory file".to_string(),
        parameters: json!({"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}),
    }];
    let messages = vec![
        GatewayTurnMessage::User("Consolidate workspace".to_string()),
        GatewayTurnMessage::Assistant {
            text: "Let me inspect two files.".to_string(),
            tool_calls: vec![
                GatewayToolCall {
                    call_id: "call_1".to_string(),
                    name: "memory_read".to_string(),
                    arguments: r#"{"path":"global/memory_summary.md"}"#.to_string(),
                },
                GatewayToolCall {
                    call_id: "call_2".to_string(),
                    name: "memory_read".to_string(),
                    arguments: r#"{"path":"projects/demo/memory_summary.md"}"#.to_string(),
                },
            ],
            raw_output_items: vec![],
        },
        GatewayTurnMessage::ToolResult {
            call_id: "call_1".to_string(),
            name: "memory_read".to_string(),
            output: "global content".to_string(),
        },
        GatewayTurnMessage::ToolResult {
            call_id: "call_2".to_string(),
            name: "memory_read".to_string(),
            output: "project content".to_string(),
        },
    ];

    let body = build_openai_responses_tool_body(&ToolTurnBodyParams {
        model: "deepseek-v4.1-flash",
        system_prompt: "You are consolidator",
        messages: &messages,
        tools: &tools,
        max_output_tokens: 16_384,
        reasoning_effort: None,
        disable_thinking: true,
    });
    assert_eq!(body["stream"], true);
    assert_eq!(body["tool_choice"], "auto");
    assert_eq!(body["parallel_tool_calls"], true);
    assert_eq!(body["reasoning"]["effort"], "low");
    assert_eq!(body["tools"][0]["type"], "function");
    assert_eq!(body["tools"][0]["name"], "memory_read");
    let input = body["input"].as_array().unwrap();
    assert_eq!(input.len(), 6);
    assert_eq!(input[0]["role"], "user");
    assert_eq!(input[1]["role"], "assistant");
    assert_eq!(input[2]["type"], "function_call");
    assert_eq!(input[2]["call_id"], "call_1");
    assert_eq!(input[3]["type"], "function_call");
    assert_eq!(input[3]["call_id"], "call_2");
    assert_eq!(input[4]["type"], "function_call_output");
    assert_eq!(input[4]["call_id"], "call_1");
    assert_eq!(input[5]["type"], "function_call_output");
    assert_eq!(input[5]["call_id"], "call_2");

    // Parse SSE with parallel function_call items in response.completed
    let sse_parallel = concat!(
        "event: response.completed\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[",
        "{\"type\":\"reasoning\",\"summary\":[]},",
        "{\"type\":\"function_call\",\"call_id\":\"fc_a\",\"name\":\"memory_list\",\"arguments\":\"{}\"},",
        "{\"type\":\"function_call\",\"call_id\":\"fc_b\",\"name\":\"memory_read\",\"arguments\":\"{\\\"path\\\":\\\"a.md\\\"}\"}",
        "],\"usage\":{\"input_tokens\":400,\"input_tokens_details\":{\"cached_tokens\":100},\"output_tokens\":80}}}\n\n"
    );
    let parsed = parse_openai_responses_tool_body(sse_parallel).unwrap();
    assert_eq!(parsed.text, "");
    assert_eq!(parsed.tool_calls.len(), 2);
    assert_eq!(parsed.tool_calls[0].call_id, "fc_a");
    assert_eq!(parsed.tool_calls[0].name, "memory_list");
    assert_eq!(parsed.tool_calls[1].call_id, "fc_b");
    assert_eq!(parsed.tool_calls[1].parse_arguments().unwrap()["path"], "a.md");
    assert_eq!(parsed.raw_output_items.len(), 3);
    assert_eq!(parsed.stop_reason.as_deref(), Some("completed"));
    assert_eq!(parsed.usage, GatewayUsage { input_tokens: 400, cached_tokens: 100, output_tokens: 80 });

    // Parse SSE when function_call arrives only via streamed item + argument delta events
    let sse_streamed = concat!(
        "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"id\":\"item_1\",\"call_id\":\"call_s1\",\"name\":\"memory_search\",\"arguments\":\"\"}}\n\n",
        "data: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":0,\"item_id\":\"item_1\",\"delta\":\"{\\\"query\\\":\\\"foo\\\"}\"}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":50,\"output_tokens\":12}}}\n\n"
    );
    let streamed = parse_openai_responses_tool_body(sse_streamed).unwrap();
    assert_eq!(streamed.tool_calls.len(), 1);
    assert_eq!(streamed.tool_calls[0].call_id, "call_s1");
    assert_eq!(streamed.tool_calls[0].arguments, "{\"query\":\"foo\"}");

    // Reject incomplete max_output_tokens and missing response.completed
    let sse_incomplete = "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"incomplete\",\"incomplete_details\":{\"reason\":\"max_output_tokens\"},\"output\":[]}}\n\n";
    assert!(parse_openai_responses_tool_body(sse_incomplete).unwrap_err().to_string().contains("max_output_tokens"));

    let sse_eof = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n";
    assert!(parse_openai_responses_tool_body(sse_eof).unwrap_err().to_string().contains("response.completed"));
}

#[test]
fn builds_and_parses_anthropic_tool_turns_with_coalescing() {
    let tools = vec![GatewayToolDef {
        name: "memory_read".to_string(),
        description: "Read file".to_string(),
        parameters: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
    }];
    let messages = vec![
        GatewayTurnMessage::User("Start".to_string()),
        GatewayTurnMessage::Assistant {
            text: "Checking both.".to_string(),
            tool_calls: vec![
                GatewayToolCall {
                    call_id: "toolu_1".to_string(),
                    name: "memory_read".to_string(),
                    arguments: r#"{"path":"a.md"}"#.to_string(),
                },
                GatewayToolCall {
                    call_id: "toolu_2".to_string(),
                    name: "memory_read".to_string(),
                    arguments: r#"{"path":"b.md"}"#.to_string(),
                },
            ],
            raw_output_items: vec![json!({"type": "thinking", "thinking": "plan", "signature": "sig123"})],
        },
        GatewayTurnMessage::ToolResult {
            call_id: "toolu_1".to_string(),
            name: "memory_read".to_string(),
            output: "content a".to_string(),
        },
        GatewayTurnMessage::ToolResult {
            call_id: "toolu_2".to_string(),
            name: "memory_read".to_string(),
            output: "content b".to_string(),
        },
    ];

    let body = build_anthropic_messages_tool_body(
        &ToolTurnBodyParams {
            model: "claude-sonnet",
            system_prompt: "sys",
            messages: &messages,
            tools: &tools,
            max_output_tokens: 32_768,
            reasoning_effort: Some("medium"),
            disable_thinking: false,
        },
        true,
    );
    assert_eq!(body["tools"][0]["name"], "memory_read");
    assert_eq!(body["tools"][0]["input_schema"]["type"], "object");
    assert_eq!(body["thinking"]["type"], "enabled");
    assert_eq!(body["thinking"]["budget_tokens"], 8_192);

    let msgs = body["messages"].as_array().unwrap();
    // User, Assistant, ONE coalesced User message holding both tool_results
    assert_eq!(msgs.len(), 3);
    assert_eq!(msgs[0]["role"], "user");
    assert_eq!(msgs[1]["role"], "assistant");
    let assistant_blocks = msgs[1]["content"].as_array().unwrap();
    assert_eq!(assistant_blocks[0]["type"], "thinking");
    assert_eq!(assistant_blocks[0]["signature"], "sig123");
    assert_eq!(assistant_blocks[1]["type"], "text");
    assert_eq!(assistant_blocks[2]["type"], "tool_use");
    assert_eq!(assistant_blocks[2]["input"]["path"], "a.md");
    assert_eq!(assistant_blocks[3]["type"], "tool_use");
    assert_eq!(msgs[2]["role"], "user");
    let tool_results = msgs[2]["content"].as_array().unwrap();
    assert_eq!(tool_results.len(), 2);
    assert_eq!(tool_results[0]["type"], "tool_result");
    assert_eq!(tool_results[0]["tool_use_id"], "toolu_1");
    assert_eq!(tool_results[1]["tool_use_id"], "toolu_2");

    // Parse Anthropic tool_use response
    let raw_resp = r#"{
        "stop_reason": "tool_use",
        "content": [
            {"type": "thinking", "thinking": "hmm", "signature": "sig9"},
            {"type": "text", "text": "Reading summary."},
            {"type": "tool_use", "id": "toolu_9", "name": "memory_read", "input": {"path": "x.md"}}
        ],
        "usage": {"input_tokens": 900, "cache_read_input_tokens": 250, "output_tokens": 60}
    }"#;
    let parsed = parse_anthropic_messages_tool_response(raw_resp).unwrap();
    assert_eq!(parsed.text, "Reading summary.");
    assert_eq!(parsed.stop_reason.as_deref(), Some("tool_use"));
    assert_eq!(parsed.tool_calls.len(), 1);
    assert_eq!(parsed.tool_calls[0].call_id, "toolu_9");
    assert_eq!(parsed.tool_calls[0].parse_arguments().unwrap()["path"], "x.md");
    assert_eq!(parsed.raw_output_items.len(), 3);
    assert_eq!(parsed.usage, GatewayUsage { input_tokens: 900, cached_tokens: 250, output_tokens: 60 });

    let trunc = r#"{"stop_reason":"max_tokens","content":[{"type":"text","text":"cut"}]}"#;
    assert!(parse_anthropic_messages_tool_response(trunc).unwrap_err().to_string().contains("max_tokens"));
}

#[test]
fn builds_and_parses_openai_chat_tool_turns() {
    let tools = vec![GatewayToolDef {
        name: "write_memory_summary".to_string(),
        description: "Write summary".to_string(),
        parameters: json!({"type": "object", "properties": {"scope": {"type": "string"}}}),
    }];
    let messages = vec![
        GatewayTurnMessage::User("Update summaries".to_string()),
        GatewayTurnMessage::Assistant {
            text: String::new(),
            tool_calls: vec![GatewayToolCall {
                call_id: "call_c1".to_string(),
                name: "write_memory_summary".to_string(),
                arguments: r#"{"scope":"global"}"#.to_string(),
            }],
            raw_output_items: vec![json!({"role": "assistant", "reasoning_content": "step by step"})],
        },
        GatewayTurnMessage::ToolResult {
            call_id: "call_c1".to_string(),
            name: "write_memory_summary".to_string(),
            output: r#"{"ok":true}"#.to_string(),
        },
    ];

    let body = build_openai_chat_tool_body(
        &ToolTurnBodyParams {
            model: "gpt-chat-test",
            system_prompt: "sys",
            messages: &messages,
            tools: &tools,
            max_output_tokens: 16_384,
            reasoning_effort: Some("high"),
            disable_thinking: false,
        },
        true,
        true,
        false,
    );
    assert_eq!(body["tools"][0]["type"], "function");
    assert_eq!(body["tools"][0]["function"]["name"], "write_memory_summary");
    assert_eq!(body["tool_choice"], "auto");
    assert_eq!(body["parallel_tool_calls"], true);
    assert_eq!(body["reasoning_effort"], "high");

    let msgs = body["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 4);
    assert_eq!(msgs[0]["role"], "system");
    assert_eq!(msgs[1]["role"], "user");
    assert_eq!(msgs[2]["role"], "assistant");
    assert!(msgs[2]["content"].is_null());
    assert_eq!(msgs[2]["reasoning_content"], "step by step");
    assert_eq!(msgs[2]["tool_calls"][0]["id"], "call_c1");
    assert_eq!(msgs[2]["tool_calls"][0]["function"]["name"], "write_memory_summary");
    assert_eq!(msgs[3]["role"], "tool");
    assert_eq!(msgs[3]["tool_call_id"], "call_c1");

    // Parse Chat tool_calls response
    let raw_resp = r#"{
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": null,
                "reasoning_content": "thinking trace",
                "tool_calls": [
                    {"id": "call_1", "type": "function", "function": {"name": "a", "arguments": "{\"x\":1}"}},
                    {"id": "call_2", "type": "function", "function": {"name": "b", "arguments": "{\"y\":2}"}}
                ]
            }
        }],
        "usage": {"prompt_tokens": 300, "prompt_tokens_details": {"cached_tokens": 50}, "completion_tokens": 45}
    }"#;
    let parsed = parse_openai_chat_tool_response(raw_resp).unwrap();
    assert_eq!(parsed.text, "");
    assert_eq!(parsed.stop_reason.as_deref(), Some("tool_calls"));
    assert_eq!(parsed.tool_calls.len(), 2);
    assert_eq!(parsed.tool_calls[0].call_id, "call_1");
    assert_eq!(parsed.tool_calls[1].name, "b");
    assert_eq!(parsed.raw_output_items[0]["reasoning_content"], "thinking trace");
    assert_eq!(parsed.usage, GatewayUsage { input_tokens: 300, cached_tokens: 50, output_tokens: 45 });

    let trunc = r#"{"choices":[{"finish_reason":"length","message":{"content":"partial"}}]}"#;
    assert!(parse_openai_chat_tool_response(trunc).unwrap_err().to_string().contains("length"));
}

#[test]
fn gateway_probe_blocks_metadata_redirect_ssrf() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = std::thread::spawn(move || {
        for _ in 0..2 {
            let Ok((mut stream, _)) = listener.accept() else { break };
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let resp = "HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/latest/meta-data\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
    });
    let probe = probe_gateway(&format!("http://{addr}"), None);
    srv.join().unwrap();
    assert!(!probe.ok, "metadata redirect must fail probe_gateway");
    let err = probe.error.unwrap_or_default().to_ascii_lowercase();
    assert!(err.contains("blocked") || err.contains("ssrf") || err.contains("metadata"), "{err}");
}

#[test]
fn redacts_secrets_in_gateway_errors() {
    let secret = "my-super-secret-gateway-token-9999";
    let raw = format!("Authorization: Bearer {secret} and key sk-ant-api03-abcdefghijklmnopqrstuv");
    let redacted = redact_gateway_error(&raw, secret);
    assert!(!redacted.contains(secret), "{redacted}");
    assert!(!redacted.contains("sk-ant-api03-abcdefghijklmnopqrstuv"), "{redacted}");
    assert!(redacted.contains(REDACTED_SECRET), "{redacted}");
}

fn spawn_test_http_server<F>(
    max_requests: usize,
    handler: F,
) -> (String, std::thread::JoinHandle<()>)
where
    F: Fn(&str, &str, &[u8]) -> Option<(u16, &'static str, String)> + Send + 'static,
{
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback test server");
    let addr = listener.local_addr().unwrap();
    let url = format!("http://127.0.0.1:{}", addr.port());
    let handle = std::thread::spawn(move || {
        for _ in 0..max_requests {
            let Ok((mut stream, _)) = listener.accept() else { break };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut buf = Vec::new();
            let mut tmp = [0u8; 8192];
            let mut header_end = None;
            let mut content_len = 0usize;
            while let Ok(n) = stream.read(&mut tmp) {
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                if header_end.is_none()
                    && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    header_end = Some(pos + 4);
                    let hdr_str = String::from_utf8_lossy(&buf[..pos]);
                    for line in hdr_str.lines() {
                        if let Some((k, v)) = line.split_once(':')
                            && k.trim().eq_ignore_ascii_case("content-length")
                        {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
                if let Some(end) = header_end
                    && buf.len() >= end + content_len
                {
                    break;
                }
            }
            let Some(end) = header_end else { continue };
            let head = String::from_utf8_lossy(&buf[..end]).to_string();
            let first = head.lines().next().unwrap_or("");
            let mut parts = first.split_whitespace();
            let method = parts.next().unwrap_or("");
            let path = parts.next().unwrap_or("");
            let body = &buf[end..(end + content_len).min(buf.len())];
            if let Some((status, content_type, resp_body)) = handler(method, path, body) {
                let reason = match status {
                    200 => "OK",
                    400 => "Bad Request",
                    503 => "Service Unavailable",
                    _ => "Status",
                };
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        }
    });
    (url, handle)
}

#[test]
fn loopback_roundtrip_large_payload_cache_and_all_three_tool_protocols() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // 1. Large (>128 KB) body roundtrip via temp file without pipe deadlock / broken-pipe masking
    let seen_len = Arc::new(AtomicUsize::new(0));
    let seen_len_srv = Arc::clone(&seen_len);
    let (large_url, large_handle) = spawn_test_http_server(1, move |_m, _p, body| {
        seen_len_srv.store(body.len(), Ordering::SeqCst);
        Some((200, "application/json", r#"{"ok":true}"#.to_string()))
    });
    let big_body = vec![b'a'; 150 * 1024];
    let (code, resp) = gateway_http_with_retry(
        "POST",
        &format!("{large_url}/large"),
        &[("Content-Type".into(), "application/octet-stream".into())],
        Some(&big_body),
        10,
        true,
    )
    .unwrap();
    large_handle.join().unwrap();
    assert_eq!(code, 200);
    assert_eq!(resp, r#"{"ok":true}"#);
    assert_eq!(seen_len.load(Ordering::SeqCst), big_body.len());

    // 2. resolve_model_context_window caches /v1/models lookup
    let models_hits = Arc::new(AtomicUsize::new(0));
    let models_hits_srv = Arc::clone(&models_hits);
    let (models_url, models_handle) = spawn_test_http_server(2, move |_m, path, _body| {
        if path == "/healthz" {
            return Some((200, "text/plain", "ok".to_string()));
        }
        if path == "/v1/models" {
            models_hits_srv.fetch_add(1, Ordering::SeqCst);
            return Some((
                200,
                "application/json",
                r#"{"data":[{"id":"ctx-model","context_window":256000}]}"#.to_string(),
            ));
        }
        Some((404, "text/plain", "not found".to_string()))
    });
    assert_eq!(resolve_model_context_window(&models_url, None, "ctx-model"), Some(256_000));
    // Second call must hit cache (0 additional network calls)
    assert_eq!(resolve_model_context_window(&models_url, None, "ctx-model"), Some(256_000));
    models_handle.join().unwrap();
    assert_eq!(models_hits.load(Ordering::SeqCst), 1);

    // 3. call_gateway_tool_turn end-to-end across all 3 protocols (including openai_chat 400 fallback)
    let chat_calls = Arc::new(AtomicUsize::new(0));
    let chat_calls_srv = Arc::clone(&chat_calls);
    let (tool_url, tool_handle) = spawn_test_http_server(4, move |_m, path, body| {
        let req_json: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
        match path {
            "/v1/responses" => {
                assert_eq!(req_json["stream"], true);
                assert_eq!(req_json["reasoning"]["effort"], "low");
                let sse = concat!(
                    "event: response.completed\n",
                    "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[",
                    "{\"type\":\"function_call\",\"call_id\":\"r1\",\"name\":\"memory_list\",\"arguments\":\"{}\"}",
                    "],\"usage\":{\"input_tokens\":10,\"output_tokens\":4}}}\n\n"
                );
                Some((200, "text/event-stream", sse.to_string()))
            }
            "/v1/messages" => {
                assert_eq!(req_json["thinking"]["type"], "enabled");
                let resp = r#"{"stop_reason":"tool_use","content":[{"type":"tool_use","id":"a1","name":"memory_list","input":{}}],"usage":{"input_tokens":20,"output_tokens":6}}"#;
                Some((200, "application/json", resp.to_string()))
            }
            "/v1/chat/completions" => {
                let n = chat_calls_srv.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    assert_eq!(req_json["reasoning_effort"], "medium");
                    return Some((
                        400,
                        "application/json",
                        r#"{"error":{"message":"unknown field reasoning_effort"}}"#.to_string(),
                    ));
                }
                assert!(req_json.get("reasoning_effort").is_none());
                let resp = r#"{"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","content":null,"tool_calls":[{"id":"c1","type":"function","function":{"name":"memory_list","arguments":"{}"}}]}}],"usage":{"prompt_tokens":30,"completion_tokens":8}}"#;
                Some((200, "application/json", resp.to_string()))
            }
            _ => Some((404, "text/plain", "not found".to_string())),
        }
    });

    let tools = vec![GatewayToolDef {
        name: "memory_list".into(),
        description: "List memories".into(),
        parameters: json!({"type": "object", "properties": {}}),
    }];
    let msgs = vec![GatewayTurnMessage::User("list all".into())];

    let r_resp = call_gateway_tool_turn(
        &GatewayCallConfig {
            endpoint: tool_url.clone(),
            protocol: PROTOCOL_OPENAI_RESPONSES.into(),
            model: "m1".into(),
            api_key_env: None,
            timeout_secs: Some(10),
        },
        "sys",
        &msgs,
        &tools,
        4096,
        None,
        true,
    )
    .unwrap();
    assert_eq!(r_resp.tool_calls[0].call_id, "r1");

    let r_anth = call_gateway_tool_turn(
        &GatewayCallConfig {
            endpoint: tool_url.clone(),
            protocol: PROTOCOL_ANTHROPIC_MESSAGES.into(),
            model: "m2".into(),
            api_key_env: None,
            timeout_secs: Some(10),
        },
        "sys",
        &msgs,
        &tools,
        8192,
        Some("low"),
        false,
    )
    .unwrap();
    assert_eq!(r_anth.tool_calls[0].call_id, "a1");

    let r_chat = call_gateway_tool_turn(
        &GatewayCallConfig {
            endpoint: tool_url,
            protocol: PROTOCOL_OPENAI_CHAT.into(),
            model: "m3".into(),
            api_key_env: None,
            timeout_secs: Some(10),
        },
        "sys",
        &msgs,
        &tools,
        4096,
        Some("medium"),
        false,
    )
    .unwrap();
    tool_handle.join().unwrap();
    assert_eq!(r_chat.tool_calls[0].call_id, "c1");
    assert_eq!(chat_calls.load(Ordering::SeqCst), 2);
}

#[test]
fn openai_chat_parses_content_parts_and_responses_replays_reasoning_and_typeless_error() {
    // 1) OpenAI Chat array-shaped message.content (both single-turn and tool-turn).
    let chat_parts = r#"{
        "choices": [{
            "finish_reason": "stop",
            "message": {
                "role": "assistant",
                "content": [
                    {"type": "text", "text": "hello "},
                    {"type": "text", "text": "world"}
                ]
            }
        }],
        "usage": {"prompt_tokens": 10, "completion_tokens": 5}
    }"#;
    let (text, _) = parse_openai_chat_response(chat_parts).unwrap();
    assert_eq!(text, "hello world");
    let turn = parse_openai_chat_tool_response(chat_parts).unwrap();
    assert_eq!(turn.text, "hello world");

    // 2) OpenAI Responses replays `reasoning` items from raw_output_items even when tool_calls exist.
    let msgs = vec![
        GatewayTurnMessage::User("hi".into()),
        GatewayTurnMessage::Assistant {
            text: String::new(),
            tool_calls: vec![GatewayToolCall {
                call_id: "c1".into(),
                name: "memory_read".into(),
                arguments: "{}".into(),
            }],
            raw_output_items: vec![
                json!({"type": "reasoning", "id": "rs_1", "summary": []}),
                json!({"type": "function_call", "call_id": "c1", "name": "memory_read", "arguments": "{}"}),
            ],
        },
    ];
    let body = build_openai_responses_tool_body(&ToolTurnBodyParams {
        model: "o3-mini",
        system_prompt: "sys",
        messages: &msgs,
        tools: &[],
        max_output_tokens: 4096,
        reasoning_effort: Some("medium"),
        disable_thinking: false,
    });
    let input = body["input"].as_array().unwrap();
    assert!(
        input.iter().any(|item| item.get("type").and_then(Value::as_str) == Some("reasoning")),
        "reasoning item must be replayed alongside function_call: {body}"
    );

    // 3) Typeless SSE error frame `data: {"error": ...}` must be surfaced as stream error.
    let typeless_err = "data: {\"error\":{\"message\":\"upstream overloaded\"}}\n\n";
    let err1 = parse_openai_responses_body(typeless_err).unwrap_err().to_string();
    assert!(err1.contains("upstream overloaded"), "{err1}");
    let err2 = parse_openai_responses_tool_body(typeless_err).unwrap_err().to_string();
    assert!(err2.contains("upstream overloaded"), "{err2}");

    // 4) Short API key redaction works for any non-empty key length (e.g. 5-char key).
    let red = redact_gateway_error("auth failed with key k1234", "k1234");
    assert!(!red.contains("k1234"), "{red}");
}

#[test]
fn probe_gateway_authorized_blocks_unsaved_remote_env_exfil_and_metadata_ip() {
    assert!(is_blocked_metadata_or_link_local("http://169.254.169.254/latest/meta-data"));
    assert!(is_blocked_metadata_or_link_local("http://[fe80::1]/v1"));
    assert!(is_blocked_metadata_or_link_local("http://metadata.google.internal/v1"));
    assert!(is_blocked_metadata_or_link_local("http://2852039166/latest"));
    assert!(!is_blocked_metadata_or_link_local("http://127.0.0.1:8241"));
    assert!(!is_blocked_metadata_or_link_local("http://192.168.1.50:8241"));

    // Unsaved remote URL + arbitrary env var is blocked before any network call.
    let r_exfil = probe_gateway_authorized(
        "https://attacker.example/v1",
        Some("AWS_SECRET_ACCESS_KEY"),
        Some("http://127.0.0.1:8241"),
        Some("MY_GW_KEY"),
    );
    assert!(!r_exfil.ok);
    assert!(r_exfil.error.as_deref().unwrap_or("").contains("save gateway_url"));

    // Matching remote URL but different env var is also blocked.
    let r_diff_env = probe_gateway_authorized(
        "https://gateway.example.com/v1",
        Some("GITHUB_TOKEN"),
        Some("https://gateway.example.com"),
        Some("MY_GW_KEY"),
    );
    assert!(!r_diff_env.ok);

    // Cloud metadata IP is blocked even if somehow persisted.
    let r_meta = probe_gateway_authorized(
        "http://169.254.169.254",
        None,
        Some("http://169.254.169.254"),
        None,
    );
    assert!(!r_meta.ok);
    assert!(r_meta.error.as_deref().unwrap_or("").contains("blocked"));

    // Embedded userinfo is blocked.
    assert!(normalize_gateway_base("https://user:pass@gateway.example.com").is_err());
}

#[test]
fn is_blocked_metadata_or_link_local_blocks_octal_hex_and_shorthand_ipv4() {
    for blocked in [
        "http://0251.0376.0251.0376/latest/meta-data",
        "http://0251.254.169.254/latest",
        "http://0xa9fea9fe/latest",
        "http://0xA9FEA9FE/latest",
        "http://0xa9.0xfe.0xa9.0xfe/latest",
        "http://0x0/latest",
        "http://0.0/latest",
        "http://00/latest",
        "http://0.0.0.0:8080",
        "http://0.1.2.3:8080",
        "http://0.255.255.254:8080",
        "http://100.100.100.200/latest/meta-data",
        "http://0x646464c8/latest",
        "http://[::ffff:100.100.100.200]/latest",
        "http://[::ffff:0.1.2.3]:8080",
        "http://[::169.254.169.254]/latest",
        "http://[::100.100.100.200]/latest",
        "http://[::0.1.2.3]:8080",
        "http://[64:ff9b::169.254.169.254]/latest",
        "http://[64:ff9b:1::169.254.169.254]/latest",
        "http://[64:ff9b::100.100.100.200]/latest",
        "http://[64:ff9b::0.1.2.3]:8080",
        "http://[::]:8080",
        "http://[ff02::1]/",
        "http://[fec0::1]/",
        "http://[2001:db8::1]/",
        "http://224.0.0.1/",
        "http://240.0.0.1/",
        "http://255.255.255.255/",
        "http://169.254.43518/latest",
        "http://169.16689662/latest",
        "http://0251.0376.43518/latest",
        "http://0xa9.0376.43518/latest",
    ] {
        assert!(
            is_blocked_metadata_or_link_local(blocked),
            "expected SSRF literal to be blocked: {blocked}"
        );
        assert!(
            normalize_gateway_base(blocked).is_err(),
            "normalize_gateway_base must reject SSRF literal: {blocked}"
        );
    }

    for allowed in [
        "http://127.0.0.1:8241",
        "http://127.0.0.2:8241",
        "http://localhost:8241",
        "http://localhost.:8241",
        "http://[::1]:8241",
        "http://192.168.1.50:8241",
        "http://10.0.0.5:8241",
        "http://172.16.0.10:8241",
        "http://172.31.255.1:8241",
        "http://100.64.0.1:8241",
        "http://[fc00::1]:8241",
        "http://[fd12:3456::1]:8241",
        "https://gateway.example.com/v1",
    ] {
        assert!(
            !is_blocked_metadata_or_link_local(allowed),
            "expected legitimate gateway URL to be allowed: {allowed}"
        );
        assert!(
            normalize_gateway_base(allowed).is_ok(),
            "normalize_gateway_base must allow legitimate gateway URL: {allowed}"
        );
    }
}

#[test]
fn probe_gateway_authorized_allows_saved_lan_gateway_with_saved_env() {
    let (base, env_name) = authorize_gateway_probe(
        "http://192.168.1.50:8241/v1/",
        Some("MY_LAN_GW_KEY"),
        Some("http://192.168.1.50:8241"),
        Some("MY_LAN_GW_KEY"),
    )
    .unwrap();
    assert_eq!(base, "http://192.168.1.50:8241");
    assert_eq!(env_name.as_deref(), Some("MY_LAN_GW_KEY"));
}

#[test]
fn openai_chat_falls_back_to_max_completion_tokens_and_anthropic_falls_back_on_thinking_400() {
    let fb = detect_openai_chat_compat_fallback(
        400,
        r#"{"error":{"message":"Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead."}}"#,
        true,
        false,
        false,
        true,
    );
    assert!(fb.use_max_completion_tokens);
    assert!(!fb.drop_json_schema);

    assert!(detect_anthropic_thinking_compat_fallback(
        400,
        r#"{"type":"error","error":{"message":"thinking.type: unknown field"}}"#,
        true
    ));
    assert!(!detect_anthropic_thinking_compat_fallback(
        400,
        r#"{"type":"error","error":{"message":"invalid_api_key"}}"#,
        true
    ));

    // Anthropic usage includes cache_creation_input_tokens.
    let usage = extract_anthropic_usage(Some(&json!({
        "input_tokens": 100,
        "cache_creation_input_tokens": 50,
        "cache_read_input_tokens": 20,
        "output_tokens": 30
    })));
    assert_eq!((usage.input_tokens, usage.cached_tokens, usage.output_tokens), (150, 20, 30));

    // Anthropic SSE streaming parser handles text + tool_use.
    let sse = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":80,\"cache_creation_input_tokens\":20}}}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"done\"}}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_1\",\"name\":\"memory_list\",\"input\":{}}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"global\\\"}\"}}\n\n",
        "event: message_delta\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":15}}\n\n"
    );
    let parsed = parse_anthropic_messages_tool_response(sse).unwrap();
    assert_eq!(parsed.text, "done");
    assert_eq!(parsed.tool_calls.len(), 1);
    assert_eq!(parsed.tool_calls[0].name, "memory_list");
    assert_eq!(parsed.usage.input_tokens, 100);
    assert_eq!(parsed.usage.output_tokens, 15);
}
