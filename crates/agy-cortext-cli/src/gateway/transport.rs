//! Gateway HTTP transport wrapper with exponential backoff retry and error redaction.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Result, anyhow, bail};

use crate::http_client::{
    DEFAULT_MAX_REDIRECTS, HttpRequestOptions, IpPolicy, gateway_initial_ip_policy,
    parse_retry_after_header, send_request,
};

use super::MAX_GATEWAY_RETRIES;
use super::ssrf::redact_gateway_error;

pub(super) const MAX_RETRY_AFTER_SECS: u64 = 10;
const BASE_RETRY_BACKOFF_MS: u64 = 500;
const MAX_GATEWAY_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const GATEWAY_CONNECT_TIMEOUT_SECS: u64 = 5;
const GATEWAY_USER_AGENT: &str = concat!("agy-cortext/", env!("CARGO_PKG_VERSION"));

pub(super) fn ensure_http_ok(label: &str, code: u16, body: &str, api_key: &str) -> Result<()> {
    if (200..300).contains(&code) {
        return Ok(());
    }
    let snippet: String = redact_gateway_error(body.trim(), api_key).chars().take(320).collect();
    bail!("{label} returned HTTP {code}: {snippet}");
}

pub(super) fn is_retryable_http_status(code: u16) -> bool {
    matches!(code, 429 | 500 | 502 | 503 | 504)
}

fn compute_retry_delay(attempt: usize, retry_after_secs: Option<u64>) -> Duration {
    if let Some(secs) = retry_after_secs {
        return Duration::from_secs(secs.min(MAX_RETRY_AFTER_SECS));
    }
    let mult = 1u64.checked_shl(attempt.min(6) as u32).unwrap_or(64);
    let base_ms = (BASE_RETRY_BACKOFF_MS.saturating_mul(mult)).min(MAX_RETRY_AFTER_SECS * 1000);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    let jitter_span = (base_ms / 4).max(1);
    let jitter_ms = nanos % jitter_span;
    Duration::from_millis((base_ms.saturating_add(jitter_ms)).min(MAX_RETRY_AFTER_SECS * 1000))
}

pub(super) fn gateway_http_with_retry(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    timeout_secs: u64,
    bypass_proxy: bool,
) -> Result<(u16, String)> {
    for attempt in 0..=MAX_GATEWAY_RETRIES {
        match gateway_http_once(method, url, headers, body, timeout_secs, bypass_proxy) {
            Ok((code, resp_body, retry_after)) => {
                if is_retryable_http_status(code) && attempt < MAX_GATEWAY_RETRIES {
                    std::thread::sleep(compute_retry_delay(attempt, retry_after));
                    continue;
                }
                return Ok((code, resp_body));
            }
            Err((retryable, err)) => {
                if retryable && attempt < MAX_GATEWAY_RETRIES {
                    std::thread::sleep(compute_retry_delay(attempt, None));
                    continue;
                }
                return Err(err);
            }
        }
    }
    unreachable!("retry loop always returns on attempt == MAX_GATEWAY_RETRIES")
}

pub(super) fn gateway_http(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    timeout_secs: u64,
    bypass_proxy: bool,
) -> Result<(u16, String)> {
    gateway_http_once(method, url, headers, body, timeout_secs, bypass_proxy)
        .map(|(code, body, _)| (code, body))
        .map_err(|(_, err)| err)
}

type HttpOnceResult = std::result::Result<(u16, String, Option<u64>), (bool, anyhow::Error)>;

fn gateway_http_once(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    timeout_secs: u64,
    bypass_proxy: bool,
) -> HttpOnceResult {
    let opts = HttpRequestOptions {
        method,
        url,
        headers,
        body,
        user_agent: GATEWAY_USER_AGENT,
        connect_timeout: Duration::from_secs(GATEWAY_CONNECT_TIMEOUT_SECS),
        total_timeout: Duration::from_secs(timeout_secs.max(1)),
        max_body_bytes: MAX_GATEWAY_RESPONSE_BYTES,
        https_only: false,
        bypass_proxy,
        follow_redirects: true,
        max_redirects: DEFAULT_MAX_REDIRECTS,
        initial_ip_policy: gateway_initial_ip_policy(url),
        redirect_ip_policy: IpPolicy::PublicOnly,
    };
    match send_request(&opts) {
        Ok(resp) => {
            let retry_after = parse_retry_after_header(&resp.headers, MAX_RETRY_AFTER_SECS);
            Ok((resp.status, resp.body_string_lossy(), retry_after))
        }
        Err(err) => Err((err.retryable, anyhow!("{}", err.message))),
    }
}
