//! Unified pure-Rust HTTP client (`ureq` + `rustls`/`ring` + `platform-verifier`)
//! with post-DNS IP pinning and manual SSRF-hardened redirect inspection.
//!
//! Replaces all external `curl` subprocess calls in `gateway.rs` and `updater.rs`:
//! - Persistent connection pooling across multi-turn Phase 2 gateway calls.
//! - TLS 1.2+ via `rustls` (`ring` provider) + OS native root verification (`platform-verifier`).
//! - Custom `ValidatingResolver` that validates every resolved `SocketAddr` post-DNS
//!   and pins the validated addresses into `TcpConnector` (immune to DNS rebinding).
//! - Manual 301/302/303/307/308 redirect inspection blocking private/loopback/link-local/
//!   metadata targets and HTTPS->HTTP downgrades, and stripping `Authorization`,
//!   `x-api-key`, `api-key`, `Cookie`, and `Proxy-Authorization` across origins.

use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use codex_memory_core::redact::redact_text;
use ureq::config::Config;
use ureq::http::{Method, Uri};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};
use ureq::{Agent, Proxy};

pub const DEFAULT_MAX_REDIRECTS: usize = 5;
pub const MAX_DOWNLOAD_BYTES: usize = 128 * 1024 * 1024;

static CRYPTO_INIT: OnceLock<()> = OnceLock::new();

/// Ensure the process-wide `rustls` `ring` crypto provider is installed once.
/// We intentionally use `ring` instead of `aws-lc-rs` to keep cross-platform builds
/// (Windows MinGW/MSVC, Linux/macOS x86_64/arm64) free of CMake/NASM build dependencies.
pub fn ensure_crypto_provider() {
    CRYPTO_INIT.get_or_init(|| {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IpPolicy {
    /// Only globally routable public IPs allowed (production updater, public remote gateways, and all redirects).
    PublicOnly,
    /// Explicit user-configured loopback gateway (`127.0.0.1`, `localhost`, `[::1]`) on initial hop only.
    GatewayLoopback,
    /// Explicit user-configured RFC1918/ULA LAN IP literal gateway on initial hop only (blocks loopback & metadata).
    GatewaySavedPrivate,
    /// Test-only policy allowing loopback in addition to public IPs (for local mock HTTP servers).
    #[cfg(test)]
    TestAllowLoopback,
}

#[derive(Debug, Clone)]
pub struct HttpClientError {
    pub message: String,
    pub retryable: bool,
    pub ssrf_blocked: bool,
}

impl HttpClientError {
    fn ssrf(msg: impl Into<String>) -> Self {
        Self {
            message: msg.into(),
            retryable: false,
            ssrf_blocked: true,
        }
    }

    fn transport(msg: impl Into<String>, retryable: bool) -> Self {
        Self {
            message: msg.into(),
            retryable,
            ssrf_blocked: false,
        }
    }
}

impl fmt::Display for HttpClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for HttpClientError {}

#[derive(Debug, Clone)]
pub struct HttpRequestOptions<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub headers: &'a [(String, String)],
    pub body: Option<&'a [u8]>,
    pub user_agent: &'a str,
    pub connect_timeout: Duration,
    pub total_timeout: Duration,
    pub max_body_bytes: usize,
    pub https_only: bool,
    pub bypass_proxy: bool,
    pub follow_redirects: bool,
    pub max_redirects: usize,
    pub initial_ip_policy: IpPolicy,
    pub redirect_ip_policy: IpPolicy,
}

#[derive(Debug, Clone)]
pub struct HttpResponseData {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl HttpResponseData {
    pub fn body_string_lossy(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedRedirect {
    pub target_url: String,
    pub cross_origin: bool,
    pub next_method: String,
    pub drop_body: bool,
}

#[derive(Debug)]
struct SsrfBlockedError(String);

impl fmt::Display for SsrfBlockedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SsrfBlockedError {}

/// Extract the IPv4 address embedded inside an IPv4-mapped (`::ffff:x.x.x.x`),
/// IPv4-compatible (`::x.x.x.x`), or NAT64 (`64:ff9b::/96`, `64:ff9b:1::/48`) IPv6 address.
fn embedded_ipv4(v6: Ipv6Addr) -> Option<Ipv4Addr> {
    if let Some(v4) = v6.to_ipv4_mapped() {
        return Some(v4);
    }
    let seg = v6.segments();
    // IPv4-compatible ::a.b.c.d (excluding :: and ::1)
    if seg[..6] == [0, 0, 0, 0, 0, 0] && !(seg[6] == 0 && (seg[7] == 0 || seg[7] == 1)) {
        return Some(Ipv4Addr::from(((seg[6] as u32) << 16) | (seg[7] as u32)));
    }
    // NAT64 well-known prefix 64:ff9b::/96 or local-use 64:ff9b:1::/48
    let is_nat64 = (seg[0] == 0x0064 && seg[1] == 0xff9b && seg[2..6] == [0, 0, 0, 0])
        || (seg[0] == 0x0064 && seg[1] == 0xff9b && seg[2] == 0x0001);
    if is_nat64 {
        return Some(Ipv4Addr::from(((seg[6] as u32) << 16) | (seg[7] as u32)));
    }
    None
}

fn is_always_blocked_v4(v4: Ipv4Addr) -> bool {
    let oct = v4.octets();
    oct[0] == 0 // 0.0.0.0/8 ("this" network / unspecified)
        || v4.is_link_local() // 169.254.0.0/16 (AWS/GCP/Azure metadata & link-local)
        || oct == [100, 100, 100, 200] // Alibaba Cloud metadata
        || v4.is_multicast() // 224.0.0.0/4
        || v4.is_broadcast() // 255.255.255.255
        || oct[0] >= 240 // 240.0.0.0/4 reserved
        || v4.is_documentation() // 192.0.2.0/24, 198.51.100.0/24, 203.0.113.0/24
        || (oct[0] == 192 && oct[1] == 0 && oct[2] == 0) // 192.0.0.0/24 IETF protocol assignments
        || (oct[0] == 198 && (oct[1] == 18 || oct[1] == 19)) // 198.18.0.0/15 benchmarking
}

fn is_private_or_cgnat_v4(v4: Ipv4Addr) -> bool {
    let oct = v4.octets();
    v4.is_private() // 10/8, 172.16/12, 192.168/16
        || (oct[0] == 100 && (oct[1] & 0xc0) == 64) // 100.64.0.0/10 shared/CGNAT
}

pub(crate) fn is_always_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_always_blocked_v4(v4),
        IpAddr::V6(v6) => {
            let seg = v6.segments();
            v6.is_unspecified()
                || (seg[0] & 0xffc0) == 0xfe80 // fe80::/10 link-local
                || (seg[0] & 0xff00) == 0xff00 // ff00::/8 multicast
                || (seg[0] == 0x2001 && seg[1] == 0x0db8) // 2001:db8::/32 documentation
                || (seg[0] & 0xffc0) == 0xfec0 // fec0::/10 deprecated site-local
                || embedded_ipv4(v6).is_some_and(is_always_blocked_v4)
        }
    }
}

/// Direct local loopback check (`127.0.0.0/8`, `::1`, and IPv4-mapped `::ffff:127.0.0.0/8`),
/// intentionally excluding NAT64 / IPv4-compatible forms so network-routed prefixes cannot
/// bypass proxy or S1 save-before-probe checks.
fn is_direct_loopback_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback()),
    }
}

fn is_loopback_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => v6.is_loopback() || embedded_ipv4(v6).is_some_and(|v4| v4.is_loopback()),
    }
}

fn is_private_or_cgnat_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_private_or_cgnat_v4(v4),
        IpAddr::V6(v6) => {
            let seg = v6.segments();
            (seg[0] & 0xfe00) == 0xfc00 // fc00::/7 ULA
                || embedded_ipv4(v6).is_some_and(is_private_or_cgnat_v4)
        }
    }
}

/// Check whether an IP address is allowed under `policy`.
pub fn validate_ip_for_policy(ip: IpAddr, policy: IpPolicy) -> std::result::Result<(), String> {
    if is_always_blocked_ip(ip) {
        return Err(format!("blocked SSRF destination IP `{ip}` (metadata, link-local, or reserved)"));
    }
    let loopback = is_loopback_ip(ip);
    let private = is_private_or_cgnat_ip(ip);
    match policy {
        IpPolicy::PublicOnly => {
            if loopback {
                return Err(format!("blocked SSRF loopback IP `{ip}`"));
            }
            if private {
                return Err(format!("blocked SSRF private/internal IP `{ip}`"));
            }
            Ok(())
        }
        IpPolicy::GatewayLoopback => {
            if is_direct_loopback_ip(ip) {
                Ok(())
            } else {
                Err(format!(
                    "loopback gateway resolved to non-loopback IP `{ip}`"
                ))
            }
        }
        IpPolicy::GatewaySavedPrivate => {
            if loopback {
                return Err(format!("blocked unexpected loopback IP `{ip}` for LAN gateway"));
            }
            Ok(())
        }
        #[cfg(test)]
        IpPolicy::TestAllowLoopback => {
            if private {
                return Err(format!("blocked SSRF private/internal IP `{ip}`"));
            }
            Ok(())
        }
    }
}

/// Validate a set of resolved `SocketAddr`s against `policy` (fail-closed: every IP must pass).
pub fn validate_resolved_addrs(
    addrs: &[SocketAddr],
    policy: IpPolicy,
) -> std::result::Result<(), String> {
    if addrs.is_empty() {
        return Err("DNS resolution returned no socket addresses".to_string());
    }
    for addr in addrs {
        validate_ip_for_policy(addr.ip(), policy)?;
    }
    Ok(())
}

/// Parse a POSIX `inet_aton` IPv4 literal (1–4 dot-separated decimal, `0`-prefixed octal,
/// or `0x`/`0X`-prefixed hexadecimal parts, e.g. `0251.0376.0251.0376`, `0xa9fea9fe`,
/// `169.254.43518`, `0x0`, `0177.0.0.1`).
pub(crate) fn parse_inet_aton_ipv4(host: &str) -> Option<Ipv4Addr> {
    let parts: Vec<&str> = host.split('.').collect();
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let mut vals = Vec::with_capacity(parts.len());
    for part in parts {
        if part.is_empty() {
            return None;
        }
        let val = if let Some(hex_digits) = part
            .strip_prefix("0x")
            .or_else(|| part.strip_prefix("0X"))
        {
            if hex_digits.is_empty() || !hex_digits.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            u64::from_str_radix(hex_digits, 16).ok()?
        } else if part.len() > 1 && part.starts_with('0') {
            if !part.bytes().all(|b| matches!(b, b'0'..=b'7')) {
                return None;
            }
            u64::from_str_radix(&part[1..], 8).ok()?
        } else {
            if !part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            part.parse::<u64>().ok()?
        };
        vals.push(val);
    }
    let addr: u32 = match vals.as_slice() {
        [a] if *a <= 0xffff_ffff => *a as u32,
        [a, b] if *a <= 0xff && *b <= 0xff_ffff => ((*a << 24) | *b) as u32,
        [a, b, c] if *a <= 0xff && *b <= 0xff && *c <= 0xffff => {
            ((*a << 24) | (*b << 16) | *c) as u32
        }
        [a, b, c, d] if *a <= 0xff && *b <= 0xff && *c <= 0xff && *d <= 0xff => {
            ((*a << 24) | (*b << 16) | (*c << 8) | *d) as u32
        }
        _ => return None,
    };
    Some(Ipv4Addr::from(addr))
}

pub(crate) fn is_blocked_metadata_hostname(host_lower: &str) -> bool {
    matches!(
        host_lower,
        "metadata.google.internal"
            | "metadata.goog"
            | "metadata"
            | "instance-data"
            | "metadata.azure.internal"
    ) || host_lower.ends_with(".metadata.google.internal")
}

pub(crate) fn extract_host_clean(url: &str) -> Option<String> {
    let trimmed = url.trim();
    let rest = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))?;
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

pub(crate) fn parse_host_ip_literal(host_lower: &str) -> Option<IpAddr> {
    let candidate = host_lower.split('%').next().unwrap_or(host_lower);
    if let Ok(ip) = candidate.parse::<IpAddr>() {
        return Some(ip);
    }
    parse_inet_aton_ipv4(candidate).map(IpAddr::V4)
}

/// Choose the initial-hop IP policy for a user-configured gateway URL:
/// - `localhost` / `127.0.0.0/8` / `[::1]` -> `GatewayLoopback`
/// - Explicit RFC1918 / ULA / CGNAT LAN IP literal (e.g. `192.168.1.50`, `10.0.0.5`) -> `GatewaySavedPrivate`
/// - Public hostname / IP -> `PublicOnly` (blocks DNS rebinding to loopback/private/metadata!)
pub fn gateway_initial_ip_policy(url: &str) -> IpPolicy {
    let Some(raw_host) = extract_host_clean(url) else {
        return IpPolicy::PublicOnly;
    };
    let host = raw_host.trim().trim_end_matches('.').to_ascii_lowercase();
    if host == "localhost" || host == "127.0.0.1" || host == "::1" {
        return IpPolicy::GatewayLoopback;
    }
    if let Some(ip) = parse_host_ip_literal(&host) {
        if is_always_blocked_ip(ip) {
            return IpPolicy::PublicOnly;
        }
        if is_direct_loopback_ip(ip) {
            return IpPolicy::GatewayLoopback;
        }
        if is_private_or_cgnat_ip(ip) {
            return IpPolicy::GatewaySavedPrivate;
        }
    }
    IpPolicy::PublicOnly
}

pub(crate) fn is_loopback_url_host(url: &str) -> bool {
    let Some(raw_host) = extract_host_clean(url) else {
        return false;
    };
    let host = raw_host.trim().trim_end_matches('.').to_ascii_lowercase();
    host == "localhost"
        || parse_host_ip_literal(&host).is_some_and(is_direct_loopback_ip)
}

fn canonical_origin(uri: &Uri) -> Option<(String, String, u16)> {
    let scheme = uri.scheme_str()?.to_ascii_lowercase();
    let host = uri.host()?.trim_matches(['[', ']']).trim_end_matches('.').to_ascii_lowercase();
    let port = uri.port_u16().unwrap_or(if scheme == "https" { 443 } else { 80 });
    Some((scheme, host, port))
}

/// Pre-flight URL validation executed before every hop (initial and redirect) before dialing.
fn prevalidate_hop_url(
    url: &str,
    https_only: bool,
    policy: IpPolicy,
) -> std::result::Result<Uri, HttpClientError> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(HttpClientError::ssrf(
            "HTTP URL cannot be empty or contain whitespace/control characters",
        ));
    }
    let uri: Uri = trimmed
        .parse()
        .map_err(|e| HttpClientError::ssrf(format!("invalid HTTP URL `{trimmed}`: {e}")))?;
    let scheme = uri
        .scheme_str()
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| HttpClientError::ssrf(format!("URL missing scheme: `{trimmed}`")))?;
    if scheme != "http" && scheme != "https" {
        return Err(HttpClientError::ssrf(format!(
            "refusing non-http(s) URL scheme `{scheme}`"
        )));
    }
    if https_only && scheme != "https" {
        return Err(HttpClientError::ssrf(format!(
            "refusing plaintext HTTP URL under https-only policy: `{trimmed}`"
        )));
    }
    let authority = uri
        .authority()
        .ok_or_else(|| HttpClientError::ssrf(format!("URL missing host authority: `{trimmed}`")))?;
    if authority.as_str().contains('@') {
        return Err(HttpClientError::ssrf(
            "refusing URL with embedded userinfo credentials",
        ));
    }
    let raw_host = authority.host().trim_matches(['[', ']']);
    let host = raw_host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return Err(HttpClientError::ssrf("URL has empty host"));
    }
    if is_blocked_metadata_hostname(&host) {
        return Err(HttpClientError::ssrf(format!(
            "blocked SSRF metadata hostname `{host}`"
        )));
    }
    if let Some(ip) = parse_host_ip_literal(&host) {
        validate_ip_for_policy(ip, policy).map_err(HttpClientError::ssrf)?;
    }
    Ok(uri)
}

/// Resolve and strictly validate a redirect `Location` header against SSRF & downgrade rules.
pub fn resolve_redirect_target(
    current_url: &str,
    location: &str,
    status: u16,
    current_method: &str,
    https_only: bool,
) -> std::result::Result<ValidatedRedirect, HttpClientError> {
    let cur_uri: Uri = current_url
        .trim()
        .parse()
        .map_err(|e| HttpClientError::ssrf(format!("invalid current URL: {e}")))?;
    let (cur_scheme, cur_host, cur_port) = canonical_origin(&cur_uri)
        .ok_or_else(|| HttpClientError::ssrf("current URL missing scheme or host"))?;

    let loc = location.trim();
    if loc.is_empty() || loc.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(HttpClientError::ssrf(
            "redirect Location header is empty or contains invalid characters",
        ));
    }

    let resolved_url = if loc.starts_with("//") {
        format!("{cur_scheme}:{loc}")
    } else if let Some(scheme_end) = loc.find("://")
        && !loc[..scheme_end].contains(['/', '?', '#'])
    {
        loc.to_string()
    } else if let Some(colon_pos) = loc.find(':')
        && !loc[..colon_pos].contains(['/', '?', '#'])
    {
        // Reject scheme-prefixed URIs like `file:///...`, `javascript:...`, `data:...`
        return Err(HttpClientError::ssrf(format!(
            "refusing non-http(s) redirect Location `{loc}`"
        )));
    } else {
        let authority = cur_uri
            .authority()
            .ok_or_else(|| HttpClientError::ssrf("current URL missing authority"))?;
        if loc.starts_with('/') {
            format!("{cur_scheme}://{authority}{loc}")
        } else if loc.starts_with('?') {
            let cur_path = cur_uri.path();
            format!("{cur_scheme}://{authority}{cur_path}{loc}")
        } else if loc.starts_with('#') {
            let cur_path_and_query = cur_uri
                .path_and_query()
                .map(|pq| pq.as_str())
                .unwrap_or("/");
            format!("{cur_scheme}://{authority}{cur_path_and_query}{loc}")
        } else {
            let cur_path = cur_uri.path();
            let dir = match cur_path.rfind('/') {
                Some(idx) => &cur_path[..=idx],
                None => "/",
            };
            format!("{cur_scheme}://{authority}{dir}{loc}")
        }
    };

    let next_uri: Uri = resolved_url
        .parse()
        .map_err(|e| HttpClientError::ssrf(format!("invalid redirect target `{resolved_url}`: {e}")))?;
    let (next_scheme, next_host, next_port) = canonical_origin(&next_uri)
        .ok_or_else(|| HttpClientError::ssrf(format!("redirect target missing host: `{resolved_url}`")))?;

    if next_scheme != "http" && next_scheme != "https" {
        return Err(HttpClientError::ssrf(format!(
            "refusing non-http(s) redirect scheme `{next_scheme}`"
        )));
    }
    if cur_scheme == "https" && next_scheme == "http" {
        return Err(HttpClientError::ssrf(format!(
            "refusing HTTPS->HTTP downgrade redirect to `{resolved_url}`"
        )));
    }
    if https_only && next_scheme != "https" {
        return Err(HttpClientError::ssrf(format!(
            "refusing plaintext HTTP redirect under https-only policy: `{resolved_url}`"
        )));
    }
    if next_uri
        .authority()
        .is_none_or(|a| a.as_str().contains('@'))
    {
        return Err(HttpClientError::ssrf(
            "refusing redirect target with embedded userinfo credentials",
        ));
    }
    if is_blocked_metadata_hostname(&next_host) {
        return Err(HttpClientError::ssrf(format!(
            "blocked SSRF redirect to metadata hostname `{next_host}`"
        )));
    }

    let cross_origin =
        cur_scheme != next_scheme || cur_host != next_host || cur_port != next_port;

    let method_upper = current_method.to_ascii_uppercase();
    let (next_method, drop_body) = match status {
        301..=303 => {
            if method_upper == "GET" || method_upper == "HEAD" {
                (method_upper, false)
            } else {
                ("GET".to_string(), true)
            }
        }
        307 | 308 => (method_upper, false),
        _ => (method_upper, false),
    };

    Ok(ValidatedRedirect {
        target_url: resolved_url,
        cross_origin,
        next_method,
        drop_body,
    })
}

/// Strip sensitive auth/cookie headers on cross-origin redirects.
pub fn strip_sensitive_headers(headers: &[(String, String)]) -> Vec<(String, String)> {
    headers
        .iter()
        .filter(|(k, _)| {
            !matches!(
                k.trim().to_ascii_lowercase().as_str(),
                "authorization" | "proxy-authorization" | "x-api-key" | "api-key" | "cookie"
            )
        })
        .cloned()
        .collect()
}

fn strip_body_headers(headers: &[(String, String)]) -> Vec<(String, String)> {
    headers
        .iter()
        .filter(|(k, _)| {
            !matches!(
                k.trim().to_ascii_lowercase().as_str(),
                "content-type" | "content-length" | "content-encoding" | "transfer-encoding"
            )
        })
        .cloned()
        .collect()
}

fn sanitize_header_value(s: &str) -> String {
    s.chars().filter(|&c| c != '\r' && c != '\n').collect()
}

/// Parse `Retry-After` integer seconds header value capped to `max_secs`.
pub fn parse_retry_after_header(headers: &HashMap<String, String>, max_secs: u64) -> Option<u64> {
    headers
        .get("retry-after")
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|s| s.min(max_secs))
}

#[derive(Debug)]
struct ValidatingResolver {
    policy: IpPolicy,
    inner: DefaultResolver,
}

impl ValidatingResolver {
    fn new(policy: IpPolicy) -> Self {
        Self {
            policy,
            inner: DefaultResolver::default(),
        }
    }
}

impl Resolver for ValidatingResolver {
    fn resolve(
        &self,
        uri: &Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let is_configured_proxy = config.proxy().is_some_and(|p| p.uri() == uri);
        let addrs = self.inner.resolve(uri, config, timeout)?;

        if is_configured_proxy {
            for addr in &addrs {
                if is_always_blocked_ip(addr.ip()) {
                    return Err(ureq::Error::Other(Box::new(SsrfBlockedError(format!(
                        "blocked SSRF proxy address `{}`",
                        addr.ip()
                    )))));
                }
            }
            return Ok(addrs);
        }

        if let Some(host) = uri.host() {
            let clean = host.trim_matches(['[', ']']).trim_end_matches('.').to_ascii_lowercase();
            if is_blocked_metadata_hostname(&clean) {
                return Err(ureq::Error::Other(Box::new(SsrfBlockedError(format!(
                    "blocked SSRF metadata hostname `{clean}`"
                )))));
            }
        }

        validate_resolved_addrs(&addrs, self.policy)
            .map_err(|msg| ureq::Error::Other(Box::new(SsrfBlockedError(msg))))?;
        Ok(addrs)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct PoolKey {
    policy: IpPolicy,
    bypass_proxy: bool,
    https_only: bool,
}

static AGENT_POOL: OnceLock<Mutex<HashMap<PoolKey, Agent>>> = OnceLock::new();

fn agent_for(policy: IpPolicy, bypass_proxy: bool, https_only: bool) -> Agent {
    ensure_crypto_provider();
    let key = PoolKey { policy, bypass_proxy, https_only };
    let map = AGENT_POOL.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(agent) = guard.get(&key) {
        return agent.clone();
    }
    let tls = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    let proxy = if bypass_proxy {
        None
    } else {
        Proxy::try_from_env()
    };
    let config = Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .https_only(https_only)
        .proxy(proxy)
        .tls_config(tls)
        .max_idle_connections(16)
        .max_idle_connections_per_host(6)
        .max_idle_age(Duration::from_secs(60))
        .build();
    let agent = Agent::with_parts(
        config,
        DefaultConnector::default(),
        ValidatingResolver::new(policy),
    );
    guard.insert(key, agent.clone());
    agent
}

fn map_ureq_error(err: ureq::Error, url: &str) -> HttpClientError {
    match err {
        ureq::Error::Other(inner) => {
            if let Some(ssrf) = inner.downcast_ref::<SsrfBlockedError>() {
                return HttpClientError::ssrf(ssrf.0.clone());
            }
            HttpClientError::transport(
                format!("HTTP request failed for {}: {}", redact_text(url), redact_text(&inner.to_string())),
                false,
            )
        }
        ureq::Error::RequireHttpsOnly(msg) => {
            HttpClientError::ssrf(format!("HTTPS required for {}: {msg}", redact_text(url)))
        }
        ureq::Error::Timeout(kind) => HttpClientError::transport(
            format!("HTTP timeout ({kind:?}) for {}", redact_text(url)),
            true,
        ),
        ureq::Error::Io(io_err) => {
            let retryable = matches!(
                io_err.kind(),
                io::ErrorKind::TimedOut
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::UnexpectedEof
                    | io::ErrorKind::BrokenPipe
                    | io::ErrorKind::Interrupted
                    | io::ErrorKind::WouldBlock
            );
            HttpClientError::transport(
                format!("HTTP I/O error for {}: {}", redact_text(url), redact_text(&io_err.to_string())),
                retryable,
            )
        }
        ureq::Error::BodyExceedsLimit(limit) => HttpClientError::transport(
            format!("HTTP response exceeded {limit} byte safety limit for {}", redact_text(url)),
            false,
        ),
        other => HttpClientError::transport(
            format!("HTTP request failed for {}: {}", redact_text(url), redact_text(&other.to_string())),
            false,
        ),
    }
}

fn extract_response_headers(resp: &ureq::http::Response<ureq::Body>) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for (name, val) in resp.headers() {
        if let Ok(s) = val.to_str() {
            out.insert(name.as_str().to_ascii_lowercase(), s.trim().to_string());
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn execute_hop(
    agent: &Agent,
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    user_agent: &str,
    connect_timeout: Duration,
    remaining_timeout: Duration,
) -> std::result::Result<ureq::http::Response<ureq::Body>, HttpClientError> {
    let method_upper = method.trim().to_ascii_uppercase();
    let http_method = Method::from_bytes(method_upper.as_bytes()).map_err(|e| {
        HttpClientError::transport(format!("invalid HTTP method `{method}`: {e}"), false)
    })?;

    let mut req_builder = ureq::http::Request::builder().method(http_method).uri(url);
    if !user_agent.trim().is_empty() {
        req_builder = req_builder.header("User-Agent", sanitize_header_value(user_agent));
    }
    for (k, v) in headers {
        let clean_k = sanitize_header_value(k).trim().to_string();
        if clean_k.is_empty() {
            continue;
        }
        req_builder = req_builder.header(clean_k.as_str(), sanitize_header_value(v));
    }

    let eff_connect = connect_timeout.min(remaining_timeout);
    if let Some(payload) = body {
        let req = req_builder
            .body(payload)
            .map_err(|e| HttpClientError::transport(format!("build HTTP request: {e}"), false))?;
        let configured = agent
            .configure_request(req)
            .timeout_connect(Some(eff_connect))
            .timeout_global(Some(remaining_timeout))
            .build();
        agent.run(configured).map_err(|e| map_ureq_error(e, url))
    } else {
        let req = req_builder
            .body(())
            .map_err(|e| HttpClientError::transport(format!("build HTTP request: {e}"), false))?;
        let configured = agent
            .configure_request(req)
            .timeout_connect(Some(eff_connect))
            .timeout_global(Some(remaining_timeout))
            .build();
        agent.run(configured).map_err(|e| map_ureq_error(e, url))
    }
}

fn execute_with_redirects(
    opts: &HttpRequestOptions<'_>,
) -> std::result::Result<(ureq::http::Response<ureq::Body>, String), HttpClientError> {
    let deadline = Instant::now() + opts.total_timeout;
    let mut current_url = opts.url.trim().to_string();
    let mut current_method = opts.method.trim().to_ascii_uppercase();
    let mut current_headers: Vec<(String, String)> = opts.headers.to_vec();
    let mut current_body: Option<&[u8]> = opts.body;
    let mut current_policy = opts.initial_ip_policy;

    for hop in 0..=opts.max_redirects {
        let _ = prevalidate_hop_url(&current_url, opts.https_only, current_policy)?;

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(HttpClientError::transport(
                format!("HTTP request timed out before hop {hop} for {}", redact_text(&current_url)),
                true,
            ));
        }

        let hop_bypass_proxy = opts.bypass_proxy && is_loopback_url_host(&current_url);
        let agent = agent_for(current_policy, hop_bypass_proxy, opts.https_only);
        let mut resp = execute_hop(
            &agent,
            &current_method,
            &current_url,
            &current_headers,
            current_body,
            opts.user_agent,
            opts.connect_timeout,
            remaining,
        )?;

        let status = resp.status().as_u16();
        if opts.follow_redirects && matches!(status, 301 | 302 | 303 | 307 | 308) {
            if hop >= opts.max_redirects {
                return Err(HttpClientError::transport(
                    format!("too many HTTP redirects (>{}) for {}", opts.max_redirects, redact_text(opts.url)),
                    false,
                ));
            }
            let location = resp
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
                .ok_or_else(|| {
                    HttpClientError::ssrf(format!(
                        "HTTP {status} redirect missing Location header for {}",
                        redact_text(&current_url)
                    ))
                })?;

            // Drain small redirect body (<= 4 KiB) so keep-alive connections can cleanly reuse.
            let _ = resp.body_mut().with_config().limit(4096).read_to_vec();

            let redir = resolve_redirect_target(
                &current_url,
                &location,
                status,
                &current_method,
                opts.https_only,
            )?;

            if redir.cross_origin {
                current_headers = strip_sensitive_headers(&current_headers);
            }
            if redir.drop_body {
                current_body = None;
                current_headers = strip_body_headers(&current_headers);
            }
            current_url = redir.target_url;
            current_method = redir.next_method;
            current_policy = opts.redirect_ip_policy;
            continue;
        }

        return Ok((resp, current_url));
    }

    Err(HttpClientError::transport(
        format!("too many HTTP redirects for {}", redact_text(opts.url)),
        false,
    ))
}

/// Execute an HTTP request with post-DNS IP pinning, manual redirect validation, and bounded body read.
pub fn send_request(
    opts: &HttpRequestOptions<'_>,
) -> std::result::Result<HttpResponseData, HttpClientError> {
    let (mut resp, final_url) = execute_with_redirects(opts)?;
    let status = resp.status().as_u16();
    let headers = extract_response_headers(&resp);
    let body = if opts.method.eq_ignore_ascii_case("HEAD") {
        Vec::new()
    } else {
        resp.body_mut()
            .with_config()
            .limit(opts.max_body_bytes as u64)
            .read_to_vec()
            .map_err(|e| map_ureq_error(e, &final_url))?
    };
    Ok(HttpResponseData { status, headers, body })
}

/// Stream an HTTP download directly to `dest` with post-DNS IP pinning, manual redirect validation,
/// and a strict byte cap (`max_bytes`). Cleans up `dest` on any error.
pub fn download_to_file(
    opts: &HttpRequestOptions<'_>,
    dest: &Path,
    max_bytes: usize,
) -> std::result::Result<u16, HttpClientError> {
    let (mut resp, final_url) = execute_with_redirects(opts)?;
    let status = resp.status().as_u16();
    if !(200..=299).contains(&status) {
        let _ = fs::remove_file(dest);
        return Ok(status);
    }

    let mut file = File::create(dest).map_err(|e| {
        HttpClientError::transport(format!("create download file {}: {e}", dest.display()), false)
    })?;

    let mut reader = resp.body_mut().with_config().limit(max_bytes as u64).reader();
    let mut buf = [0u8; 32 * 1024];
    let mut total: usize = 0;
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                total = total.saturating_add(n);
                if total > max_bytes {
                    drop(file);
                    let _ = fs::remove_file(dest);
                    return Err(HttpClientError::transport(
                        format!(
                            "download exceeded {max_bytes} byte safety limit for {}",
                            redact_text(&final_url)
                        ),
                        false,
                    ));
                }
                if let Err(err) = file.write_all(&buf[..n]) {
                    drop(file);
                    let _ = fs::remove_file(dest);
                    return Err(HttpClientError::transport(
                        format!("write download file {}: {err}", dest.display()),
                        false,
                    ));
                }
            }
            Err(err) => {
                drop(file);
                let _ = fs::remove_file(dest);
                let ureq_err: ureq::Error = err.into();
                return Err(map_ureq_error(ureq_err, &final_url));
            }
        }
    }
    if let Err(err) = file.flush() {
        drop(file);
        let _ = fs::remove_file(dest);
        return Err(HttpClientError::transport(
            format!("flush download file {}: {err}", dest.display()),
            false,
        ));
    }
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;
    use tempfile::TempDir;

    type ParsedTestRequest = (String, String, HashMap<String, String>, Vec<u8>);

    fn read_single_http_request(
        stream: &mut std::net::TcpStream,
    ) -> Option<ParsedTestRequest> {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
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
                let head = String::from_utf8_lossy(&buf[..pos]);
                for line in head.lines().skip(1) {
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
        let end = header_end?;
        let head = String::from_utf8_lossy(&buf[..end]).to_string();
        let mut lines = head.lines();
        let first = lines.next().unwrap_or("");
        let mut parts = first.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let path = parts.next().unwrap_or("").to_string();
        let mut headers = HashMap::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        let body = buf[end..(end + content_len).min(buf.len())].to_vec();
        Some((method, path, headers, body))
    }

    fn base_opts<'a>(url: &'a str, headers: &'a [(String, String)]) -> HttpRequestOptions<'a> {
        HttpRequestOptions {
            method: "GET",
            url,
            headers,
            body: None,
            user_agent: "agy-cortext-test",
            connect_timeout: Duration::from_secs(5),
            total_timeout: Duration::from_secs(10),
            max_body_bytes: 1024 * 1024,
            https_only: false,
            bypass_proxy: true,
            follow_redirects: true,
            max_redirects: DEFAULT_MAX_REDIRECTS,
            initial_ip_policy: IpPolicy::GatewayLoopback,
            redirect_ip_policy: IpPolicy::PublicOnly,
        }
    }

    #[test]
    fn validate_ip_for_policy_blocks_metadata_link_local_private_loopback_and_ipv6_mapped() {
        let always_blocked: &[IpAddr] = &[
            IpAddr::V4(Ipv4Addr::new(0, 0, 0, 0)),
            IpAddr::V4(Ipv4Addr::new(0, 10, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
            IpAddr::V4(Ipv4Addr::new(169, 254, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(100, 100, 100, 200)),
            IpAddr::V4(Ipv4Addr::new(224, 0, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(240, 0, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(255, 255, 255, 255)),
            IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)),
            IpAddr::V6(Ipv6Addr::UNSPECIFIED),
            IpAddr::V6("fe80::1".parse().unwrap()),
            IpAddr::V6("ff02::1".parse().unwrap()),
            IpAddr::V6("::ffff:169.254.169.254".parse().unwrap()),
            IpAddr::V6("::ffff:0.0.0.0".parse().unwrap()),
            IpAddr::V6("64:ff9b::169.254.169.254".parse().unwrap()),
        ];
        for &ip in always_blocked {
            for policy in [
                IpPolicy::PublicOnly,
                IpPolicy::GatewayLoopback,
                IpPolicy::GatewaySavedPrivate,
                IpPolicy::TestAllowLoopback,
            ] {
                assert!(
                    validate_ip_for_policy(ip, policy).is_err(),
                    "expected {ip} to be blocked under {policy:?}"
                );
            }
        }

        let loopback_ips: &[IpAddr] = &[
            IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(127, 255, 255, 254)),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            IpAddr::V6("::ffff:127.0.0.1".parse().unwrap()),
        ];
        for &ip in loopback_ips {
            assert!(validate_ip_for_policy(ip, IpPolicy::PublicOnly).is_err(), "{ip}");
            assert!(validate_ip_for_policy(ip, IpPolicy::GatewaySavedPrivate).is_err(), "{ip}");
            assert!(validate_ip_for_policy(ip, IpPolicy::GatewayLoopback).is_ok(), "{ip}");
            assert!(validate_ip_for_policy(ip, IpPolicy::TestAllowLoopback).is_ok(), "{ip}");
        }

        let private_ips: &[IpAddr] = &[
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(172, 16, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50)),
            IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1)),
            IpAddr::V6("fc00::1".parse().unwrap()),
            IpAddr::V6("fd12:3456::1".parse().unwrap()),
            IpAddr::V6("::ffff:10.0.0.1".parse().unwrap()),
            IpAddr::V6("64:ff9b::192.168.1.1".parse().unwrap()),
        ];
        for &ip in private_ips {
            assert!(validate_ip_for_policy(ip, IpPolicy::PublicOnly).is_err(), "{ip}");
            assert!(validate_ip_for_policy(ip, IpPolicy::GatewayLoopback).is_err(), "{ip}");
            assert!(validate_ip_for_policy(ip, IpPolicy::GatewaySavedPrivate).is_ok(), "{ip}");
        }

        let public_ips: &[IpAddr] = &[
            IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
            IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)),
            IpAddr::V6("2606:2800:220:1:248:1893:25c8:1946".parse().unwrap()),
        ];
        for &ip in public_ips {
            assert!(validate_ip_for_policy(ip, IpPolicy::PublicOnly).is_ok(), "{ip}");
            assert!(validate_ip_for_policy(ip, IpPolicy::TestAllowLoopback).is_ok(), "{ip}");
        }
    }

    #[test]
    fn validate_resolved_addrs_fails_closed_on_mixed_dns_rebinding_records() {
        let public_addr: SocketAddr = "93.184.216.34:443".parse().unwrap();
        let loopback_addr: SocketAddr = "127.0.0.1:443".parse().unwrap();
        let private_addr: SocketAddr = "10.0.0.5:443".parse().unwrap();
        let meta_addr: SocketAddr = "169.254.169.254:443".parse().unwrap();

        assert!(validate_resolved_addrs(&[public_addr], IpPolicy::PublicOnly).is_ok());
        assert!(validate_resolved_addrs(&[], IpPolicy::PublicOnly).is_err());
        assert!(validate_resolved_addrs(&[public_addr, loopback_addr], IpPolicy::PublicOnly).is_err());
        assert!(validate_resolved_addrs(&[public_addr, private_addr], IpPolicy::PublicOnly).is_err());
        assert!(validate_resolved_addrs(&[public_addr, meta_addr], IpPolicy::PublicOnly).is_err());
        assert!(validate_resolved_addrs(&[loopback_addr], IpPolicy::GatewayLoopback).is_ok());
        assert!(validate_resolved_addrs(&[loopback_addr, meta_addr], IpPolicy::GatewayLoopback).is_err());
    }

    #[test]
    fn validating_resolver_blocks_post_dns_rebinding_before_tcp_connect() {
        #[derive(Debug)]
        struct MockRebindResolver {
            policy: IpPolicy,
            fixed: Vec<SocketAddr>,
        }
        impl Resolver for MockRebindResolver {
            fn resolve(
                &self,
                _uri: &Uri,
                _config: &Config,
                _timeout: NextTimeout,
            ) -> Result<ResolvedSocketAddrs, ureq::Error> {
                validate_resolved_addrs(&self.fixed, self.policy)
                    .map_err(|msg| ureq::Error::Other(Box::new(SsrfBlockedError(msg))))?;
                let mut out = self.empty();
                for addr in &self.fixed {
                    out.push(*addr);
                }
                Ok(out)
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);
        let _srv = thread::spawn(move || {
            if let Ok((_s, _)) = listener.accept() {
                hits_srv.fetch_add(1, Ordering::SeqCst);
            }
        });

        let config = Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .proxy(None)
            .build();
        let agent = Agent::with_parts(
            config,
            DefaultConnector::default(),
            MockRebindResolver {
                policy: IpPolicy::PublicOnly,
                fixed: vec![addr],
            },
        );
        let url = format!("http://rebind.example.test:{}/secret", addr.port());
        let err = map_ureq_error(agent.get(&url).call().unwrap_err(), &url);
        assert!(err.ssrf_blocked, "DNS rebinding to loopback must be blocked: {err:?}");
        assert_eq!(hits.load(Ordering::SeqCst), 0, "TCP connect must never occur after DNS block");
    }

    #[test]
    fn redirect_validation_blocks_downgrade_schemes_userinfo_and_detects_cross_origin() {
        // HTTPS -> HTTP downgrade must be blocked.
        let err = resolve_redirect_target(
            "https://api.example.com/v1/models",
            "http://api.example.com/v1/models",
            302,
            "GET",
            false,
        )
        .unwrap_err();
        assert!(err.ssrf_blocked);
        assert!(err.message.to_ascii_lowercase().contains("downgrade") || err.message.contains("https"), "{err}");

        // Non-http(s) schemes and embedded userinfo must be blocked.
        for bad_loc in [
            "file:///etc/passwd",
            "gopher://127.0.0.1:70/",
            "ftp://example.com/file",
            "https://user:pass@api.example.com/x",
            "javascript:alert(1)",
            "",
        ] {
            assert!(
                resolve_redirect_target("https://api.example.com/a", bad_loc, 302, "GET", false).is_err(),
                "expected blocked redirect location: {bad_loc:?}"
            );
        }

        // Relative same-origin redirect preserves origin.
        let same = resolve_redirect_target(
            "https://api.example.com/v1/a",
            "/v2/b?x=1",
            302,
            "GET",
            true,
        )
        .unwrap();
        assert_eq!(same.target_url, "https://api.example.com/v2/b?x=1");
        assert!(!same.cross_origin);
        assert_eq!(same.next_method, "GET");

        // Cross-host and cross-port redirects flag cross_origin = true.
        let cross_host = resolve_redirect_target(
            "https://api.github.com/repos/a/b/releases/assets/1",
            "https://objects.githubusercontent.com/signed",
            302,
            "GET",
            true,
        )
        .unwrap();
        assert!(cross_host.cross_origin);

        let cross_port = resolve_redirect_target(
            "https://api.example.com:8443/a",
            "https://api.example.com:9443/b",
            307,
            "POST",
            true,
        )
        .unwrap();
        assert!(cross_port.cross_origin);
        assert_eq!(cross_port.next_method, "POST");
        assert!(!cross_port.drop_body);

        // 302 on POST converts to GET and drops body.
        let post_302 = resolve_redirect_target(
            "https://api.example.com/a",
            "https://api.example.com/b",
            302,
            "POST",
            true,
        )
        .unwrap();
        assert_eq!(post_302.next_method, "GET");
        assert!(post_302.drop_body);

        // Sensitive header stripping drops Authorization, x-api-key, Cookie, etc.
        let stripped = strip_sensitive_headers(&[
            ("Authorization".into(), "Bearer secret".into()),
            ("x-api-key".into(), "sk-123".into()),
            ("Cookie".into(), "sid=abc".into()),
            ("Accept".into(), "application/json".into()),
        ]);
        assert_eq!(stripped, vec![("Accept".to_string(), "application/json".to_string())]);
    }

    #[test]
    fn resolve_redirect_target_preserves_relative_locations_containing_scheme_in_query_or_path() {
        // Root-relative redirect whose query string contains `://` must stay relative & same-origin.
        let auth_redir = resolve_redirect_target(
            "https://api.example.com/v1/models",
            "/auth?next=https://example.com/cb",
            302,
            "GET",
            true,
        )
        .unwrap();
        assert_eq!(
            auth_redir.target_url,
            "https://api.example.com/auth?next=https://example.com/cb"
        );
        assert!(!auth_redir.cross_origin);

        // Even an `http://` query param inside a relative redirect must NOT trigger HTTPS->HTTP downgrade.
        let auth_http_next = resolve_redirect_target(
            "https://api.example.com/v1/models",
            "/auth?next=http://example.com/cb",
            302,
            "GET",
            true,
        )
        .unwrap();
        assert_eq!(
            auth_http_next.target_url,
            "https://api.example.com/auth?next=http://example.com/cb"
        );
        assert!(!auth_http_next.cross_origin);

        // Query-only, relative-segment, and slash-prefixed paths with `://` stay relative.
        let query_only = resolve_redirect_target(
            "https://api.example.com/v1/login",
            "?next=https://example.com",
            302,
            "GET",
            true,
        )
        .unwrap();
        assert_eq!(
            query_only.target_url,
            "https://api.example.com/v1/login?next=https://example.com"
        );
        assert!(!query_only.cross_origin);

        let rel_segment = resolve_redirect_target(
            "https://api.example.com/v1/login",
            "callback?next=https://example.com",
            302,
            "GET",
            true,
        )
        .unwrap();
        assert_eq!(
            rel_segment.target_url,
            "https://api.example.com/v1/callback?next=https://example.com"
        );
        assert!(!rel_segment.cross_origin);

        let path_with_scheme = resolve_redirect_target(
            "https://api.example.com/v1/login",
            "/proxy/https://example.com/item",
            302,
            "GET",
            true,
        )
        .unwrap();
        assert_eq!(
            path_with_scheme.target_url,
            "https://api.example.com/proxy/https://example.com/item"
        );
        assert!(!path_with_scheme.cross_origin);

        // Fragment-prefixed Location containing `://` stays relative to current origin (never an absolute redirect).
        let fragment_with_scheme = resolve_redirect_target(
            "https://api.example.com/v1/login",
            "#https://evil.example.com",
            302,
            "GET",
            true,
        )
        .unwrap();
        assert_eq!(
            fragment_with_scheme.target_url,
            "https://api.example.com/v1/login#https://evil.example.com"
        );
        assert!(!fragment_with_scheme.cross_origin);

        // Genuine absolute redirects containing another `://` in query still work & detect cross-origin/downgrade.
        let abs_cross = resolve_redirect_target(
            "https://api.example.com/v1/login",
            "https://sso.example.com/auth?next=https://api.example.com/v1/login",
            302,
            "GET",
            true,
        )
        .unwrap();
        assert_eq!(
            abs_cross.target_url,
            "https://sso.example.com/auth?next=https://api.example.com/v1/login"
        );
        assert!(abs_cross.cross_origin);

        assert!(
            resolve_redirect_target(
                "https://api.example.com/v1/login",
                "http://api.example.com/auth?next=https://api.example.com/v1/login",
                302,
                "GET",
                false,
            )
            .is_err()
        );
    }

    #[test]
    fn loopback_host_and_gateway_policy_handle_trailing_dot_127_subnet_and_reject_nat64_loopback() {
        for url in [
            "http://127.0.0.1:8241",
            "http://127.0.0.2:8241",
            "http://127.255.255.254:8241",
            "http://localhost:11434",
            "http://localhost.:11434",
            "http://LOCALHOST.:8241",
            "http://[::1]:8241",
            "http://[::ffff:127.0.0.1]:8241",
            "http://0177.0.0.1:8241",
        ] {
            assert!(is_loopback_url_host(url), "expected loopback host: {url}");
            assert_eq!(
                gateway_initial_ip_policy(url),
                IpPolicy::GatewayLoopback,
                "expected GatewayLoopback policy for {url}"
            );
        }

        // NAT64-wrapped loopback must NOT be treated as local loopback or allowed under any policy.
        let nat64_loopback_url = "http://[64:ff9b::127.0.0.1]:8241";
        assert!(!is_loopback_url_host(nat64_loopback_url));
        assert_eq!(gateway_initial_ip_policy(nat64_loopback_url), IpPolicy::PublicOnly);
        let nat64_loopback_ip: IpAddr = "64:ff9b::127.0.0.1".parse().unwrap();
        for policy in [
            IpPolicy::PublicOnly,
            IpPolicy::GatewayLoopback,
            IpPolicy::GatewaySavedPrivate,
        ] {
            assert!(
                validate_ip_for_policy(nat64_loopback_ip, policy).is_err(),
                "expected NAT64 loopback to be blocked under {policy:?}"
            );
        }
    }

    #[test]
    fn live_loopback_redirect_to_loopback_private_and_metadata_is_blocked_without_dialing_target() {
        let target_hits = Arc::new(AtomicUsize::new(0));
        let target_hits_srv = Arc::clone(&target_hits);
        let target_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let target_addr = target_listener.local_addr().unwrap();
        let _target_thread = thread::spawn(move || {
            if let Ok((_s, _)) = target_listener.accept() {
                target_hits_srv.fetch_add(1, Ordering::SeqCst);
            }
        });

        let locations = vec![
            (302u16, format!("http://{target_addr}/secret")),
            (307u16, "http://169.254.169.254/latest/meta-data".to_string()),
            (301u16, "http://10.0.0.1/admin".to_string()),
            (308u16, format!("http://[::1]:{}/secret", target_addr.port())),
            (302u16, "http://0251.0376.0251.0376/latest".to_string()),
        ];

        let redir_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let redir_addr = redir_listener.local_addr().unwrap();
        let locs_srv = locations.clone();
        let srv = thread::spawn(move || {
            for (code, loc) in locs_srv {
                let Ok((mut stream, _)) = redir_listener.accept() else { break };
                let _ = read_single_http_request(&mut stream);
                let resp = format!(
                    "HTTP/1.1 {code} Redirect\r\nLocation: {loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let url = format!("http://{redir_addr}/start");
        for (i, (_, loc)) in locations.iter().enumerate() {
            let opts = base_opts(&url, &[]);
            let err = send_request(&opts).unwrap_err();
            assert!(
                err.ssrf_blocked,
                "redirect #{i} ({loc}) must be SSRF-blocked, got: {err:?}"
            );
            assert!(!err.retryable, "SSRF block must never be retryable");
        }
        srv.join().unwrap();
        assert_eq!(
            target_hits.load(Ordering::SeqCst),
            0,
            "blocked loopback redirect must never connect to target server"
        );
    }

    #[test]
    fn live_cross_origin_redirect_strips_auth_and_preserves_307_body() {
        let target_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let target_addr = target_listener.local_addr().unwrap();
        let target_srv = thread::spawn(move || {
            let mut seen = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = target_listener.accept().unwrap();
                let (method, path, headers, body) = read_single_http_request(&mut stream).unwrap();
                let leaked = headers.contains_key("authorization") || headers.contains_key("x-api-key");
                let payload = format!(
                    "{{\"method\":\"{method}\",\"path\":\"{path}\",\"leaked\":{leaked},\"body\":\"{}\"}}",
                    String::from_utf8_lossy(&body)
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                    payload.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
                seen.push((method, leaked, body));
            }
            seen
        });

        let redir_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let redir_addr = redir_listener.local_addr().unwrap();
        let redir_srv = thread::spawn(move || {
            for (code, path) in [(302u16, "/from-302"), (307u16, "/from-307")] {
                let (mut stream, _) = redir_listener.accept().unwrap();
                let _ = read_single_http_request(&mut stream);
                let resp = format!(
                    "HTTP/1.1 {code} Redirect\r\nLocation: http://{target_addr}{path}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let url = format!("http://{redir_addr}/start");
        let headers = vec![
            ("Authorization".into(), "Bearer super-secret".into()),
            ("x-api-key".into(), "sk-secret".into()),
            ("Content-Type".into(), "text/plain".into()),
        ];

        // 1) 302 on POST -> switches to GET, drops body, strips Authorization & x-api-key.
        let mut opts1 = base_opts(&url, &headers);
        opts1.method = "POST";
        opts1.body = Some(b"hello-302");
        opts1.redirect_ip_policy = IpPolicy::TestAllowLoopback;
        let r1 = send_request(&opts1).unwrap();
        assert_eq!(r1.status, 200);
        assert_eq!(
            r1.body_string_lossy(),
            r#"{"method":"GET","path":"/from-302","leaked":false,"body":""}"#
        );

        // 2) 307 on POST -> preserves POST + body, still strips Authorization & x-api-key across ports.
        let mut opts2 = base_opts(&url, &headers);
        opts2.method = "POST";
        opts2.body = Some(b"hello-307");
        opts2.redirect_ip_policy = IpPolicy::TestAllowLoopback;
        let r2 = send_request(&opts2).unwrap();
        assert_eq!(r2.status, 200);
        assert_eq!(
            r2.body_string_lossy(),
            r#"{"method":"POST","path":"/from-307","leaked":false,"body":"hello-307"}"#
        );

        redir_srv.join().unwrap();
        let seen = target_srv.join().unwrap();
        assert_eq!(seen.len(), 2);
    }

    #[test]
    fn live_loopback_connection_pooling_bounded_body_sse_streaming_and_download_cap() {
        // 1) Keep-alive connection pooling: 2 sequential requests served over 1 accepted TCP socket!
        let pool_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let pool_addr = pool_listener.local_addr().unwrap();
        let accepts = Arc::new(AtomicUsize::new(0));
        let accepts_srv = Arc::clone(&accepts);
        let pool_srv = thread::spawn(move || {
            let (mut stream, _) = pool_listener.accept().unwrap();
            accepts_srv.fetch_add(1, Ordering::SeqCst);
            for i in 1..=2 {
                let Some(_) = read_single_http_request(&mut stream) else { break };
                let body = format!("turn-{i}");
                let conn_hdr = if i == 1 { "keep-alive" } else { "close" };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: {conn_hdr}\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });
        let pool_url = format!("http://{pool_addr}/turn");
        let r1 = send_request(&base_opts(&pool_url, &[])).unwrap();
        let r2 = send_request(&base_opts(&pool_url, &[])).unwrap();
        pool_srv.join().unwrap();
        assert_eq!(r1.body_string_lossy(), "turn-1");
        assert_eq!(r2.body_string_lossy(), "turn-2");
        assert_eq!(accepts.load(Ordering::SeqCst), 1, "ureq pool must reuse keep-alive socket");

        // 2) Chunked SSE streaming parity + bounded body limit + streaming file download cap.
        let sse_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let sse_addr = sse_listener.local_addr().unwrap();
        let sse_srv = thread::spawn(move || {
            // Req 1: chunked SSE
            {
                let (mut stream, _) = sse_listener.accept().unwrap();
                let _ = read_single_http_request(&mut stream);
                let c1 = "event: delta\ndata: {\"t\":\"hi\"}\n\n";
                let c2 = "event: done\ndata: {\"t\":\"!\"}\n\n";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{}\r\n{:x}\r\n{}\r\n0\r\n\r\n",
                    c1.len(),
                    c1,
                    c2.len(),
                    c2
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
            // Req 2: oversized body (> 64 bytes)
            {
                let (mut stream, _) = sse_listener.accept().unwrap();
                let _ = read_single_http_request(&mut stream);
                let big = "x".repeat(256);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{big}",
                    big.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
            // Req 3: download ok (32 bytes)
            {
                let (mut stream, _) = sse_listener.accept().unwrap();
                let _ = read_single_http_request(&mut stream);
                let body = "downloaded-binary-payload-123456";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
            // Req 4: download exceeds cap (200 bytes > 64 bytes)
            {
                let (mut stream, _) = sse_listener.accept().unwrap();
                let _ = read_single_http_request(&mut stream);
                let big = "y".repeat(200);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{big}",
                    big.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let sse_url = format!("http://{sse_addr}/stream");
        let sse_res = send_request(&base_opts(&sse_url, &[])).unwrap();
        assert_eq!(
            sse_res.body_string_lossy(),
            "event: delta\ndata: {\"t\":\"hi\"}\n\nevent: done\ndata: {\"t\":\"!\"}\n\n"
        );

        let mut capped_opts = base_opts(&sse_url, &[]);
        capped_opts.max_body_bytes = 64;
        assert!(send_request(&capped_opts).is_err(), "oversized body must fail");

        let tmp = TempDir::new().unwrap();
        let ok_dest = tmp.path().join("ok.bin");
        let dl_status = download_to_file(&base_opts(&sse_url, &[]), &ok_dest, 1024).unwrap();
        assert_eq!(dl_status, 200);
        assert_eq!(fs::read_to_string(&ok_dest).unwrap(), "downloaded-binary-payload-123456");

        let big_dest = tmp.path().join("big.bin");
        assert!(download_to_file(&base_opts(&sse_url, &[]), &big_dest, 64).is_err());
        assert!(!big_dest.exists(), "oversized download must remove partial file");

        sse_srv.join().unwrap();
    }

    #[test]
    fn https_only_rejects_plaintext_http_url() {
        let mut opts = base_opts("http://127.0.0.1:1/test", &[]);
        opts.https_only = true;
        let err = send_request(&opts).unwrap_err();
        assert!(err.ssrf_blocked);
        assert!(err.message.to_ascii_lowercase().contains("https"), "{err}");
    }
}
