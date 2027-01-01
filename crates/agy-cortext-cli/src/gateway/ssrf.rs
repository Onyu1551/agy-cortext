//! Gateway URL normalization, SSRF/metadata guards, credential resolution, and probing.

use std::net::IpAddr;
use std::time::Instant;

use anyhow::{Result, anyhow, bail};
use codex_memory_core::redact::{REDACTED_SECRET, redact_text};

use crate::config::is_valid_env_var_name;
use crate::http_client::parse_inet_aton_ipv4;

use super::transport::gateway_http;
use super::{GatewayProbeResult, cache_key, insert_model_catalog_cache, parse_models_catalog};

const HEALTH_TIMEOUT_SECS: u64 = 3;
const MODELS_TIMEOUT_SECS: u64 = 10;

fn extract_url_host(url: &str) -> Option<String> {
    let rest = url
        .trim()
        .strip_prefix("http://")
        .or_else(|| url.trim().strip_prefix("https://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    if let Some(after_bracket) = authority.strip_prefix('[') {
        let end = after_bracket.find(']')?;
        return Some(after_bracket[..end].to_string());
    }
    Some(authority.split(':').next().unwrap_or(authority).to_string())
}

/// Returns `true` if `url` targets cloud metadata endpoints or link-local ranges
/// (`169.254.0.0/16`, `fe80::/10`, `metadata.google.internal`, etc.) while allowing
/// loopback (`127.0.0.1`, `localhost`, `[::1]`) and user-configured RFC1918 LAN gateways.
pub fn is_blocked_metadata_or_link_local(url: &str) -> bool {
    let Some(raw_host) = extract_url_host(url) else {
        return true;
    };
    let host = raw_host.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return true;
    }
    if matches!(
        host.as_str(),
        "metadata.google.internal"
            | "metadata.goog"
            | "metadata"
            | "instance-data"
            | "metadata.azure.internal"
    ) || host.ends_with(".metadata.google.internal")
    {
        return true;
    }
    let ip_candidate = host.split('%').next().unwrap_or(&host);
    if let Ok(ip) = ip_candidate.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => v4.is_link_local() || v4.is_unspecified(),
            IpAddr::V6(v6) => {
                let seg0 = v6.segments()[0];
                let is_link_local = (seg0 & 0xffc0) == 0xfe80;
                let mapped_blocked = v6
                    .to_ipv4_mapped()
                    .is_some_and(|v4| v4.is_link_local() || v4.is_unspecified());
                is_link_local || mapped_blocked || v6.is_unspecified()
            }
        };
    }
    if let Some(v4) = parse_inet_aton_ipv4(ip_candidate) {
        return v4.is_link_local() || v4.is_unspecified();
    }
    false
}

/// Normalize gateway base URL by trimming whitespace and stripping trailing `/` or `/v1`.
/// Rejects non-http(s) schemes, whitespace/control chars, embedded `user:pass@` credentials,
/// and cloud metadata / link-local addresses.
pub fn normalize_gateway_base(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        bail!("gateway_url is empty");
    }
    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        bail!("gateway_url must start with http:// or https://");
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("gateway_url cannot contain whitespace or control characters");
    }
    let rest = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
        .unwrap_or("");
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        bail!("gateway_url is missing host");
    }
    if authority.contains('@') {
        bail!("gateway_url must not contain embedded userinfo credentials");
    }
    if is_blocked_metadata_or_link_local(trimmed) {
        bail!("gateway_url targets a blocked metadata or link-local address");
    }
    let stripped = trimmed.strip_suffix("/v1").unwrap_or(trimmed).trim_end_matches('/');
    Ok(stripped.to_string())
}

/// Returns `true` when `url` targets a loopback address (`127.0.0.1`, `localhost`, `[::1]`).
pub fn is_loopback_url(url: &str) -> bool {
    let Some(host) = extract_url_host(url) else {
        return false;
    };
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1"
}

/// Resolve API key value from an optional environment variable name.
/// For local loopback gateways with no env var configured, returns a harmless placeholder token.
pub fn resolve_api_key(api_key_env: Option<&str>, base_url: &str) -> Result<String> {
    let env_name = api_key_env.map(str::trim).filter(|s| !s.is_empty());
    match env_name {
        Some(name) => {
            if !is_valid_env_var_name(name) {
                bail!("invalid environment variable name `{name}`");
            }
            std::env::var(name)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .ok_or_else(|| anyhow!("environment variable `{name}` is not set or empty"))
        }
        None if is_loopback_url(base_url) => Ok("agy-cortext-local".to_string()),
        None => Ok(String::new()),
    }
}

/// Validate that a gateway probe triggered via MCP/UI cannot exfiltrate arbitrary process
/// environment variables to an untrusted remote URL (S1).
pub fn authorize_gateway_probe(
    endpoint: &str,
    api_key_env: Option<&str>,
    saved_endpoint: Option<&str>,
    saved_key_env: Option<&str>,
) -> Result<(String, Option<String>)> {
    let base = normalize_gateway_base(endpoint)?;
    let env_name = api_key_env
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if let Some(ref name) = env_name
        && !is_valid_env_var_name(name)
    {
        bail!("gateway_api_key_env must be a valid environment variable name");
    }
    if !is_loopback_url(&base) && env_name.is_some() {
        let saved_base = saved_endpoint.and_then(|s| normalize_gateway_base(s).ok());
        let saved_env = saved_key_env.map(str::trim).filter(|s| !s.is_empty());
        let url_matches = saved_base
            .as_deref()
            .is_some_and(|sb| sb.eq_ignore_ascii_case(&base));
        let env_matches = saved_env == env_name.as_deref();
        if !url_matches || !env_matches {
            bail!(
                "for remote gateways with an API key env var, save gateway_url and gateway_api_key_env to config.json before fetching models"
            );
        }
    }
    Ok((base, env_name))
}

/// Authorized variant of [`probe_gateway`] for MCP/UI callers (enforces S1 save-before-probe).
pub fn probe_gateway_authorized(
    endpoint: &str,
    api_key_env: Option<&str>,
    saved_endpoint: Option<&str>,
    saved_key_env: Option<&str>,
) -> GatewayProbeResult {
    let start = Instant::now();
    let (base, env_name) =
        match authorize_gateway_probe(endpoint, api_key_env, saved_endpoint, saved_key_env) {
            Ok(pair) => pair,
            Err(err) => {
                return GatewayProbeResult {
                    ok: false,
                    endpoint: endpoint.trim().to_string(),
                    healthy: false,
                    latency_ms: start.elapsed().as_millis() as u64,
                    models: Vec::new(),
                    error: Some(err.to_string()),
                };
            }
        };
    probe_gateway(&base, env_name.as_deref())
}

/// Connect to a gateway endpoint, check `/healthz` (best-effort), and fetch exact models from `/v1/models`.
pub fn probe_gateway(endpoint: &str, api_key_env: Option<&str>) -> GatewayProbeResult {
    let start = Instant::now();
    let base = match normalize_gateway_base(endpoint) {
        Ok(b) => b,
        Err(err) => {
            return GatewayProbeResult {
                ok: false,
                endpoint: endpoint.trim().to_string(),
                healthy: false,
                latency_ms: start.elapsed().as_millis() as u64,
                models: Vec::new(),
                error: Some(err.to_string()),
            };
        }
    };

    let api_key = match resolve_api_key(api_key_env, &base) {
        Ok(k) => k,
        Err(err) => {
            return GatewayProbeResult {
                ok: false,
                endpoint: base,
                healthy: false,
                latency_ms: start.elapsed().as_millis() as u64,
                models: Vec::new(),
                error: Some(err.to_string()),
            };
        }
    };

    // Best-effort health probe (optional; standard OpenAI / Ollama endpoints may return 404).
    let health_ok = gateway_http(
        "GET",
        &format!("{base}/healthz"),
        &[],
        None,
        HEALTH_TIMEOUT_SECS,
        is_loopback_url(&base),
    )
    .is_ok_and(|(code, _)| (200..300).contains(&code));

    let mut headers = Vec::new();
    if !api_key.is_empty() {
        headers.push(("Authorization".to_string(), format!("Bearer {api_key}")));
        headers.push(("x-api-key".to_string(), api_key.clone()));
    }

    let models_url = format!("{base}/v1/models");
    match gateway_http("GET", &models_url, &headers, None, MODELS_TIMEOUT_SECS, is_loopback_url(&base)) {
        Ok((code, body)) if (200..300).contains(&code) => match parse_models_catalog(&body) {
            Ok(models) => {
                insert_model_catalog_cache(cache_key(&base, api_key_env), models.clone());
                GatewayProbeResult {
                    ok: true,
                    endpoint: base,
                    healthy: health_ok || !models.is_empty(),
                    latency_ms: start.elapsed().as_millis() as u64,
                    models,
                    error: None,
                }
            }
            Err(err) => GatewayProbeResult {
                ok: false,
                endpoint: base,
                healthy: health_ok,
                latency_ms: start.elapsed().as_millis() as u64,
                models: Vec::new(),
                error: Some(redact_gateway_error(
                    &format!("failed to parse {models_url}: {err:#}"),
                    &api_key,
                )),
            },
        },
        Ok((code, body)) => {
            let snippet: String = redact_gateway_error(body.trim(), &api_key).chars().take(240).collect();
            GatewayProbeResult {
                ok: false,
                endpoint: base,
                healthy: health_ok,
                latency_ms: start.elapsed().as_millis() as u64,
                models: Vec::new(),
                error: Some(format!("GET {models_url} returned HTTP {code}: {snippet}")),
            }
        }
        Err(err) => GatewayProbeResult {
            ok: false,
            endpoint: base,
            healthy: false,
            latency_ms: start.elapsed().as_millis() as u64,
            models: Vec::new(),
            error: Some(redact_gateway_error(
                &format!("cannot reach {models_url}: {err:#}"),
                &api_key,
            )),
        },
    }
}

pub(super) fn redact_gateway_error(raw: &str, api_key: &str) -> String {
    let mut scrubbed = redact_text(raw);
    let key = api_key.trim();
    if !key.is_empty() && key != "agy-cortext-local" {
        scrubbed = scrubbed.replace(key, REDACTED_SECRET);
    }
    scrubbed
}
