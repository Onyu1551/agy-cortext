//! Unified privacy and secret redaction pipeline plus token estimation.
//!
//! Replaces `codex_secrets::redact_secrets` with a standalone, zero-external-service
//! redaction pass aligned with `agy-cortext` privacy rules.

use regex::{Captures, Regex};
use std::borrow::Cow;
use std::sync::LazyLock;

pub const REDACTED_SECRET: &str = "[REDACTED_SECRET]";
pub const REDACTED_PRIVATE: &str = "[REDACTED_PRIVATE]";

static PEM_PRIVATE_KEY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----.*?-----END [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----",
    )
    .expect("valid PEM/PGP private key regex")
});

static TRUNCATED_PEM_HEADER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----")
        .expect("valid truncated PEM/PGP private key header regex")
});

static ANTHROPIC_KEY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bsk-ant-[A-Za-z0-9_-]{16,}").expect("valid Anthropic key regex")
});

static OPENAI_KEY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bsk-(?:proj-|svcacct-|admin-)?[A-Za-z0-9_-]{20,}")
        .expect("valid OpenAI key regex")
});

static GOOGLE_API_KEY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bAIza[0-9A-Za-z_-]{30,}").expect("valid Google API key regex"));

static GITHUB_TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})")
        .expect("valid GitHub token regex")
});

static SLACK_TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bxox[baprs]-[A-Za-z0-9-]{10,}").expect("valid Slack token regex")
});

static STRIPE_KEY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bsk_(?:live|test)_[A-Za-z0-9]{16,}").expect("valid Stripe key regex")
});

static HUGGINGFACE_TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bhf_[A-Za-z0-9]{20,}").expect("valid HuggingFace token regex")
});

static GITLAB_PAT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bglpat-[A-Za-z0-9_-]{16,}").expect("valid GitLab PAT regex")
});

static NPM_TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bnpm_[A-Za-z0-9]{20,}").expect("valid npm token regex")
});

static AWS_KEY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b").expect("valid AWS key regex"));

static BEARER_TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(Bearer\s+)([A-Za-z0-9._~+/=-]{16,})").expect("valid Bearer token regex")
});

static BASIC_AUTH_HEADER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)\b((?:Proxy-)?Authorization["']?\s*[:=]\s*["']?Basic\s+)([A-Za-z0-9+/=_-]{6,})"#,
    )
    .expect("valid Basic auth header regex")
});

static RAW_JWT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\beyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}")
        .expect("valid JWT regex")
});

static URL_BASIC_AUTH_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b([a-z][a-z0-9+.-]*://)([^/\s:@"'<>]*:[^/\s@"'<>]+)@"#)
        .expect("valid URL basic auth regex")
});

static URL_QUERY_SECRET_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)([?&](x-amz-signature|x-amz-security-token|x-amz-credential|sig|access_token|api_key|key)=)([^&#\s"'<>()\[\]{},;]+)"#,
    )
    .expect("valid URL query secret regex")
});

static CREDENTIAL_ASSIGN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)(["']?\b(?:(?:[A-Za-z0-9_-]*[_-])?(?:password|passwd|pwd|secret(?:[_-]?access[_-]?key|[_-]?key)?|api[_-]?key|access[_-]?key|access[_-]?token|refresh[_-]?token|auth[_-]?token|session[_-]?token|bearer[_-]?token|private[_-]?key|client[_-]?secret|signing[_-]?key|encryption[_-]?key|master[_-]?key|token)|(?-i:[a-z][a-z0-9]*(?:Password|Passwd|Secret|Token|ApiKey|AccessKey|PrivateKey|ClientSecret|SecretKey|SecretAccessKey)))\b["']?\s*[:=]\s*)(\[REDACTED_(?:SECRET|PRIVATE)\]|"(?:\\.|[^"\\\n]){3,}"|'(?:\\.|[^'\\\n]){3,}'|[^\s"',;}{)\]&#]{4,})"#,
    )
    .expect("valid credential assignment regex")
});

/// Linear-time, depth-counting scanner for XML-like tags (`<private>`,
/// `<agy-cortext-context>`, `<agy-memory-context>`). Supports nested tags,
/// self-closing tags, attributes, case-insensitivity, and optional EOF redaction
/// for truncated/unclosed `<private>` blocks.
fn strip_balanced_tag(
    input: &str,
    tag_name: &str,
    replacement: &str,
    redact_unclosed: bool,
) -> String {
    let bytes = input.as_bytes();
    let tag_bytes = tag_name.as_bytes();
    let tag_len = tag_bytes.len();
    let mut open_stack: Vec<usize> = Vec::new();
    let mut spans: Vec<(usize, usize)> = Vec::new();

    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let rest = &bytes[i + 1..];
        if rest.first() == Some(&b'/') {
            // Closing tag: `</tag_name\s*>`
            let after_slash = &rest[1..];
            if after_slash.len() > tag_len
                && after_slash[..tag_len].eq_ignore_ascii_case(tag_bytes)
            {
                let mut j = i + 2 + tag_len;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'>' {
                    if let Some(open_start) = open_stack.pop() {
                        spans.push((open_start, j + 1));
                    }
                    i = j + 1;
                    continue;
                }
            }
        } else if rest.len() > tag_len && rest[..tag_len].eq_ignore_ascii_case(tag_bytes) {
            let next_byte = rest[tag_len];
            if (next_byte == b'>' || next_byte == b'/' || next_byte.is_ascii_whitespace())
                && let Some(rel_gt) = bytes[i + 1 + tag_len..].iter().position(|&b| b == b'>')
            {
                let close_gt = i + 1 + tag_len + rel_gt;
                let self_closing = close_gt > i + 1 && bytes[close_gt - 1] == b'/';
                if self_closing {
                    spans.push((i, close_gt + 1));
                } else {
                    open_stack.push(i);
                }
                i = close_gt + 1;
                continue;
            }
        }
        i += 1;
    }

    if redact_unclosed && let Some(&earliest_open) = open_stack.first() {
        spans.push((earliest_open, input.len()));
    }

    if spans.is_empty() {
        return input.to_string();
    }

    // Coalesce nested/overlapping spans into disjoint top-level spans.
    spans.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(spans.len());
    for (s, e) in spans {
        if let Some(last) = merged.last_mut()
            && s <= last.1
        {
            if e > last.1 {
                last.1 = e;
            }
            continue;
        }
        merged.push((s, e));
    }

    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    for (s, e) in merged {
        out.push_str(&input[cursor..s]);
        out.push_str(replacement);
        cursor = e;
    }
    out.push_str(&input[cursor..]);
    out
}

fn redact_private_blocks(input: &str) -> String {
    strip_balanced_tag(input, "private", REDACTED_PRIVATE, true)
}

fn is_secret_like_query_value(param_lower: &str, val: &str) -> bool {
    if val == REDACTED_SECRET || val == REDACTED_PRIVATE || is_safe_placeholder_value(val) {
        return false;
    }
    match param_lower {
        "x-amz-signature" | "x-amz-security-token" | "x-amz-credential" | "access_token"
        | "api_key" => val.len() >= 8,
        "sig" | "key" => {
            if val.len() < 12 {
                return false;
            }
            let has_digit = val.bytes().any(|b| b.is_ascii_digit());
            let has_upper = val.bytes().any(|b| b.is_ascii_uppercase());
            let has_lower = val.bytes().any(|b| b.is_ascii_lowercase());
            let has_encoding = val
                .bytes()
                .any(|b| matches!(b, b'%' | b'+' | b'/' | b'=' | b'.'));
            has_digit
                || (has_upper && has_lower)
                || has_encoding
                || (param_lower == "sig" && val.bytes().all(|b| b.is_ascii_hexdigit()))
        }
        _ => false,
    }
}

fn is_member_access_identifier(val: &str) -> bool {
    let trimmed = val.trim_end_matches('?');
    let is_call = trimmed.ends_with('(');
    let base = trimmed.strip_suffix('(').unwrap_or(trimmed);
    let has_path_sep = base.contains("::");
    let parts: Vec<&str> = if has_path_sep {
        base.split("::").flat_map(|p| p.split('.')).collect()
    } else if base.contains('.') {
        base.split('.').collect()
    } else {
        return false;
    };
    if parts.len() < 2 || parts.len() > 6 {
        return false;
    }
    parts.iter().all(|seg| {
        let bytes = seg.as_bytes();
        if bytes.is_empty() || bytes.len() > 40 {
            return false;
        }
        if !(bytes[0].is_ascii_alphabetic() || bytes[0] == b'_') {
            return false;
        }
        if !bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
        {
            return false;
        }
        let digit_count = bytes.iter().filter(|b| b.is_ascii_digit()).count();
        let has_upper = bytes.iter().any(u8::is_ascii_uppercase);
        let has_lower = bytes.iter().any(u8::is_ascii_lowercase);
        if bytes.len() >= 12 && has_upper && has_lower && digit_count > 0 {
            return false;
        }
        // For bare dot-separated tokens (not `::` paths and not method calls `foo.bar(`),
        // reject leetspeak/digit-embedded segments (e.g. `s3cr3t.p4ssw0rd`) and long random segments.
        if !has_path_sep && !is_call {
            if digit_count > 0 {
                // Only allow a short trailing version/index suffix like `v1` or `s3`, never interior digits.
                let first_digit = bytes.iter().position(u8::is_ascii_digit).unwrap();
                let all_trailing_digits = bytes[first_digit..].iter().all(u8::is_ascii_digit);
                if !all_trailing_digits || digit_count > 2 || bytes.len() > 8 {
                    return false;
                }
            }
            if bytes.len() >= 20 && !bytes.contains(&b'_') {
                return false;
            }
        }
        true
    })
}

fn is_safe_angle_placeholder_or_type(val: &str) -> bool {
    // Explicit placeholder like `<your-api-key>` or `<REDACTED>`
    if let Some(inner) = val.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
        return !inner.is_empty()
            && inner
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b' '));
    }
    // Generic type annotation like `Option<String>`, `Result<T, E>`, `Vec<u8>`
    if let Some(open) = val.find('<')
        && val.ends_with('>')
        && open > 0
    {
        let head = &val[..open];
        let inner = &val[open + 1..val.len() - 1];
        let head_ok = head.as_bytes()[0].is_ascii_alphabetic()
            && head
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':'));
        let inner_ok = !inner.is_empty()
            && inner.bytes().all(|b| {
                b.is_ascii_alphanumeric()
                    || matches!(b, b'_' | b':' | b'<' | b'>' | b',' | b' ' | b'\'')
            });
        return head_ok && inner_ok;
    }
    false
}

fn is_safe_placeholder_value(raw_val: &str) -> bool {
    let is_quoted = (raw_val.starts_with('"') && raw_val.ends_with('"'))
        || (raw_val.starts_with('\'') && raw_val.ends_with('\''));
    let trimmed = raw_val.trim().trim_matches(|c| c == '"' || c == '\'');
    if trimmed == REDACTED_SECRET || trimmed == REDACTED_PRIVATE {
        return true;
    }
    if !is_quoted
        && (is_safe_angle_placeholder_or_type(trimmed)
            || (trimmed.starts_with("std::")
                && trimmed
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'<' | b'>')))
            || is_member_access_identifier(trimmed))
    {
        return true;
    }
    matches!(
        trimmed.to_ascii_lowercase().as_str(),
        "true"
            | "false"
            | "null"
            | "none"
            | "nil"
            | "undefined"
            | "string"
            | "str"
            | "option"
            | "bool"
            | "usize"
            | "number"
            | "empty"
            | "redacted"
            | "<redacted>"
            | "[redacted]"
            | "example"
            | "placeholder"
    )
}

fn is_pem_armor_header_line(trimmed: &str) -> bool {
    if trimmed.contains('"') || trimmed.contains('\'') {
        return false;
    }
    const HEADERS: &[&str] = &[
        "Proc-Type:",
        "DEK-Info:",
        "Version:",
        "Comment:",
        "MessageID:",
        "Hash:",
        "Charset:",
    ];
    HEADERS.iter().any(|prefix| {
        trimmed
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with(' ') || rest.starts_with('\t'))
    })
}

fn is_pem_base64_line(trimmed: &str) -> bool {
    if trimmed.is_empty() {
        return false;
    }
    let body = trimmed.strip_prefix('=').unwrap_or(trimmed);
    !body.is_empty()
        && body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'_' | b'-'))
}

/// Redacts truncated PEM/PGP private key blocks (missing `-----END ...-----`) line-by-line
/// for both raw newlines and JSON-escaped `\n` strings. Consumes full base64/armor lines
/// (including 1–3 char truncated base64 stubs) without eating the first word of a following
/// prose line.
fn redact_truncated_pem_keys(input: &str) -> Cow<'_, str> {
    if !input.contains("-----BEGIN ") {
        return Cow::Borrowed(input);
    }
    let bytes = input.as_bytes();
    let mut out = String::new();
    let mut cursor = 0usize;
    let mut matched_any = false;

    while let Some(m) = TRUNCATED_PEM_HEADER_RE.find_at(input, cursor) {
        matched_any = true;
        out.push_str(&input[cursor..m.start()]);
        let mut end = m.end();
        let mut scan = end;
        let mut saw_body = false;
        let mut used_blank_after_header = false;

        loop {
            let (delim_len, json_escaped) = if scan + 1 < bytes.len()
                && bytes[scan] == b'\r'
                && bytes[scan + 1] == b'\n'
            {
                (2, false)
            } else if scan < bytes.len() && bytes[scan] == b'\n' {
                (1, false)
            } else if scan + 1 < bytes.len() && bytes[scan] == b'\\' && bytes[scan + 1] == b'n' {
                (2, true)
            } else {
                break;
            };

            let line_start = scan + delim_len;
            let mut line_end = line_start;
            while line_end < bytes.len() {
                let b = bytes[line_end];
                if b == b'\r' || b == b'\n' {
                    break;
                }
                if json_escaped {
                    if b == b'"' || b == b'\'' {
                        break;
                    }
                    if b == b'\\'
                        && line_end + 1 < bytes.len()
                        && matches!(bytes[line_end + 1], b'n' | b'r')
                    {
                        break;
                    }
                }
                line_end += 1;
            }

            let trimmed = input[line_start..line_end].trim_matches([' ', '\t']);
            if trimmed.is_empty() {
                if !saw_body && !used_blank_after_header {
                    used_blank_after_header = true;
                    scan = line_end;
                    continue;
                }
                break;
            }
            if !saw_body && is_pem_armor_header_line(trimmed) {
                end = line_end;
                scan = line_end;
                continue;
            }
            if is_pem_base64_line(trimmed) {
                saw_body = true;
                end = line_end;
                scan = line_end;
                continue;
            }
            break;
        }

        out.push_str(REDACTED_SECRET);
        cursor = end;
    }

    if !matched_any {
        return Cow::Borrowed(input);
    }
    out.push_str(&input[cursor..]);
    Cow::Owned(out)
}

/// Applies the full `agy-cortext` privacy and secret redaction pipeline.
///
/// Operations are strictly idempotent (`redact_text(&redact_text(s)) == redact_text(s)`):
/// 1. Strips `<agy-cortext-context>...</agy-cortext-context>` (and legacy `<agy-memory-context>...</agy-memory-context>`) blocks completely.
/// 2. Replaces `<private>...</private>` blocks with `[REDACTED_PRIVATE]`.
/// 3. Replaces PEM private keys, URL query-string secrets, API keys / tokens
///    (OpenAI, Anthropic, Google, GitHub, Slack, Stripe, HuggingFace, GitLab, npm, AWS),
///    Bearer tokens, JWTs, URL basic-auth credentials, and credential key/value
///    assignments with `[REDACTED_SECRET]`.
pub fn redact_text(input: &str) -> String {
    if input.is_empty() {
        return String::new();
    }

    let step1a = strip_balanced_tag(input, "agy-cortext-context", "", false);
    let step1 = strip_balanced_tag(&step1a, "agy-memory-context", "", false);
    let step2 = redact_private_blocks(&step1);
    let step3a = PEM_PRIVATE_KEY_RE.replace_all(&step2, REDACTED_SECRET);
    let step3 = redact_truncated_pem_keys(&step3a);
    let step4 = URL_QUERY_SECRET_RE.replace_all(&step3, |caps: &Captures<'_>| {
        let prefix = &caps[1];
        let param_lower = caps[2].to_ascii_lowercase();
        let raw_val = &caps[3];
        let val = raw_val.trim_end_matches('.');
        let trailing_dots = &raw_val[val.len()..];
        if is_secret_like_query_value(&param_lower, val) {
            format!("{prefix}{REDACTED_SECRET}{trailing_dots}")
        } else {
            caps[0].to_string()
        }
    });
    let step5 = ANTHROPIC_KEY_RE.replace_all(&step4, REDACTED_SECRET);
    let step6 = OPENAI_KEY_RE.replace_all(&step5, REDACTED_SECRET);
    let step7 = GOOGLE_API_KEY_RE.replace_all(&step6, REDACTED_SECRET);
    let step8 = GITHUB_TOKEN_RE.replace_all(&step7, REDACTED_SECRET);
    let step9 = SLACK_TOKEN_RE.replace_all(&step8, REDACTED_SECRET);
    let step10 = STRIPE_KEY_RE.replace_all(&step9, REDACTED_SECRET);
    let step11 = HUGGINGFACE_TOKEN_RE.replace_all(&step10, REDACTED_SECRET);
    let step12 = GITLAB_PAT_RE.replace_all(&step11, REDACTED_SECRET);
    let step13 = NPM_TOKEN_RE.replace_all(&step12, REDACTED_SECRET);
    let step14 = AWS_KEY_RE.replace_all(&step13, REDACTED_SECRET);
    let step15a = BEARER_TOKEN_RE.replace_all(&step14, |caps: &Captures<'_>| {
        let prefix = &caps[1];
        let val = &caps[2];
        if val == REDACTED_SECRET {
            caps[0].to_string()
        } else {
            format!("{prefix}{REDACTED_SECRET}")
        }
    });
    let step15 = BASIC_AUTH_HEADER_RE.replace_all(&step15a, |caps: &Captures<'_>| {
        format!("{}{REDACTED_SECRET}", &caps[1])
    });
    let step16 = RAW_JWT_RE.replace_all(&step15, REDACTED_SECRET);
    let step17 = URL_BASIC_AUTH_RE.replace_all(&step16, |caps: &Captures<'_>| {
        format!("{}{REDACTED_SECRET}@", &caps[1])
    });
    let step18 = CREDENTIAL_ASSIGN_RE.replace_all(&step17, |caps: &Captures<'_>| {
        let prefix = &caps[1];
        let raw_val = &caps[2];
        if is_safe_placeholder_value(raw_val) {
            return caps[0].to_string();
        }
        if raw_val.starts_with('"') && raw_val.ends_with('"') {
            format!("{prefix}\"{REDACTED_SECRET}\"")
        } else if raw_val.starts_with('\'') && raw_val.ends_with('\'') {
            format!("{prefix}'{REDACTED_SECRET}'")
        } else {
            format!("{prefix}{REDACTED_SECRET}")
        }
    });

    step18.into_owned()
}

/// Returns `true` if `input` contains any secret, `<private>` block, or
/// `<agy-cortext-context>` (or legacy `<agy-memory-context>`) block that `redact_text` would modify.
pub fn contains_redacted_targets(input: &str) -> bool {
    redact_text(input) != input
}

/// Estimates LLM token count for mixed English, CJK, and emoji text without external
/// tokenizer models.
///
/// Calibrated conservatively against real BPE tokenizers:
/// - ASCII: ~4 chars per token (`ceil(ascii / 4)`)
/// - BMP non-ASCII (CJK, Cyrillic, etc.): ~1.25 tokens per char (`ceil(bmp * 5 / 4)`)
/// - Supplementary-plane Unicode (emoji, etc.): 2 tokens per char (`supp * 2`)
pub fn estimate_tokens(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let mut ascii = 0usize;
    let mut bmp_non_ascii = 0usize;
    let mut supp_non_ascii = 0usize;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else if (ch as u32) <= 0xFFFF {
            bmp_non_ascii += 1;
        } else {
            supp_non_ascii += 1;
        }
    }
    let ascii_tokens = ascii.div_ceil(4);
    let bmp_tokens = bmp_non_ascii.saturating_mul(5).div_ceil(4);
    let supp_tokens = supp_non_ascii.saturating_mul(2);
    (ascii_tokens + bmp_tokens + supp_tokens).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_agy_cortext_and_legacy_memory_context_and_redacts_private_blocks() {
        let input = "Before\n<agy-cortext-context>\nv1\nsecret cortext loop\n</agy-cortext-context>\n<agy-memory-context>\nv1\nsecret memory loop\n</agy-memory-context>\nMiddle <private>my SSN 123-45-6789</private> After";
        let out = redact_text(input);
        assert!(!out.contains("secret cortext loop"));
        assert!(!out.contains("<agy-cortext-context>"));
        assert!(!out.contains("secret memory loop"));
        assert!(!out.contains("<agy-memory-context>"));
        assert!(!out.contains("123-45-6789"));
        assert!(out.contains("Middle [REDACTED_PRIVATE] After"));
        assert_eq!(redact_text(&out), out, "redaction must be idempotent");
    }

    #[test]
    fn redacts_all_supported_secret_patterns() {
        let pem = "-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEA123456\n-----END RSA PRIVATE KEY-----";
        let jwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U";
        let fake_google = concat!("AIza", "SyA1234567890abcdefghijklmnopqrstuv");
        let sample = format!(
            "openai=sk-proj-abcdefghijklmnopqrstuvwxyz123456\n\
             anthropic=sk-ant-api03-abcdefghijklmnopqrstuvwx\n\
             google={fake_google}\n\
             gh1=ghp_1234567890abcdefghijklmnopqrstuv\n\
             gh2=gho_1234567890abcdefghijklmnopqrstuv\n\
             gh3=github_pat_11AAAAAA_1234567890abcdefghij\n\
             aws=AKIAIOSFODNN7EXAMPLE\n\
             auth=Bearer {jwt}\n\
             raw_jwt={jwt}\n\
             url=https://alice:hunter2@git.example.com/repo.git\n\
             password=superSecretValue99\n\
             \"api_key\": \"my-custom-secret-key\"\n\
             {pem}"
        );

        let out = redact_text(&sample);
        for forbidden in [
            "sk-proj-",
            "sk-ant-",
            "AIzaSy",
            "ghp_1234",
            "gho_1234",
            "github_pat_",
            "AKIAIOSFODNN7EXAMPLE",
            "eyJhbGciOi",
            "alice:hunter2",
            "superSecretValue99",
            "my-custom-secret-key",
            "MIIEpAIBAAKCAQEA",
        ] {
            assert!(
                !out.contains(forbidden),
                "expected `{forbidden}` to be redacted in:\n{out}"
            );
        }
        assert!(out.contains(REDACTED_SECRET));
        assert!(out.contains("\"api_key\": \"[REDACTED_SECRET]\""));
        assert!(out.contains("https://[REDACTED_SECRET]@git.example.com/repo.git"));
        assert_eq!(redact_text(&out), out, "redaction must be idempotent");
    }

    #[test]
    fn preserves_safe_code_literals_and_non_secrets() {
        let input = "struct Config { token: Option<String>, password: bool }\n\
                     let secret = None;\n\
                     let auth_token = req.auth_token;\n\
                     let token = self.token;\n\
                     let api_key = Config::default_api_key;\n\
                     let access_token = ctx.auth.get_token();\n\
                     https://example.com/items?key=sort_order&sig=v1&page=2\n";
        let out = redact_text(input);
        assert_eq!(out, input);
        assert!(!contains_redacted_targets(input));
    }

    #[test]
    fn redacts_url_query_secrets_without_swallowing_sibling_params() {
        let input = "\
            https://bucket.s3.amazonaws.com/a.tar.gz?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=AKIAIOSFODNN7EXAMPLE%2F20260101%2Fus-east-1%2Fs3%2Faws4_request&X-Amz-Security-Token=IQoJb3JpZ2luX2VjEC123456&X-Amz-Signature=deadbeef0123456789abcdef&response-content-type=text/plain\n\
            https://api.example.com/v1?sig=aGVsbG8td29ybGQxMjM%3D&access_token=tok_secret_value_99&api_key=my_api_secret_val&key=AbCdEf1234567890&other=keep_me\n\
            https://api.example.com/v2?key=public_docs_page&other=keep_too\n";

        let out = redact_text(input);
        for forbidden in [
            "AKIAIOSFODNN7EXAMPLE",
            "IQoJb3JpZ2luX2VjEC123456",
            "deadbeef0123456789abcdef",
            "aGVsbG8td29ybGQxMjM%3D",
            "tok_secret_value_99",
            "my_api_secret_val",
            "AbCdEf1234567890",
        ] {
            assert!(!out.contains(forbidden), "expected `{forbidden}` redacted in:\n{out}");
        }
        assert!(out.contains("X-Amz-Algorithm=AWS4-HMAC-SHA256&"));
        assert!(out.contains("&response-content-type=text/plain"));
        assert!(out.contains("&other=keep_me"));
        assert!(out.contains("?key=public_docs_page&other=keep_too"));
        assert_eq!(redact_text(&out), out, "redaction must be idempotent");
    }

    #[test]
    fn redacts_common_provider_token_prefixes() {
        // Construct synthetic token fixtures dynamically so source scanners do not flag test literals.
        let slack_bot = ["xox", "b-1234567890-123456789012-AbCdEfGhIjKlMnOp"].concat();
        let slack_user = ["xox", "p-1234567890-abcdef123456"].concat();
        let stripe_live = ["sk_", "live_51AbCdEfGhIjKlMnOpQrStUvWx"].concat();
        let stripe_test = ["sk_", "test_51AbCdEfGhIjKlMnOpQrStUvWx"].concat();
        let hf_tok = ["hf", "_AbCdEfGhIjKlMnOpQrStUvWxYz12345678"].concat();
        let gitlab_tok = ["glp", "at-AbCdEfGhIjKlMnOpQrSt"].concat();
        let npm_tok = ["npm", "_AbCdEfGhIjKlMnOpQrStUvWxYz1234567890"].concat();
        let sample = format!(
            "slack_bot={slack_bot}\n\
             slack_user={slack_user}\n\
             stripe_live={stripe_live}\n\
             stripe_test={stripe_test}\n\
             hf={hf_tok}\n\
             gitlab={gitlab_tok}\n\
             npm={npm_tok}\n\
             safe_ident=hf_model_config_name npm_package_version_str\n"
        );
        let out = redact_text(&sample);
        for forbidden in [
            ["xox", "b-"].concat(),
            ["xox", "p-"].concat(),
            ["sk_", "live_"].concat(),
            ["sk_", "test_"].concat(),
            ["hf", "_AbCdEf"].concat(),
            ["glp", "at-"].concat(),
            ["npm", "_AbCdEf"].concat(),
        ] {
            assert!(
                !out.contains(&forbidden),
                "expected `{forbidden}` redacted in:\n{out}"
            );
        }
        assert!(out.contains("safe_ident=hf_model_config_name npm_package_version_str"));
        assert_eq!(redact_text(&out), out, "redaction must be idempotent");
    }

    #[test]
    fn credential_assign_stops_at_ampersand() {
        let input = "token=my_real_secret_val&other=visible&page=3";
        let out = redact_text(input);
        assert_eq!(out, "token=[REDACTED_SECRET]&other=visible&page=3");
        assert_eq!(redact_text(&out), out);
    }

    #[test]
    fn estimates_tokens_for_english_and_cjk() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("abcd"), 1);
        assert_eq!(estimate_tokens(&"a".repeat(3500)), 875);
        assert_eq!(estimate_tokens("中文记忆系统测试"), 10);
    }

    #[test]
    fn redacts_snake_case_env_and_aws_secret() {
        let sample = concat!(
            "DB_PASSWORD=myDbPassword123\n",
            "POSTGRES_PASSWORD=pgSuperSecret99\n",
            "JWT_SECRET=jwtSigningSecretValue42\n",
            "GITHUB_TOKEN=custom_non_ghp_token_value\n",
            "AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY\n",
            "\"db_password\": \"jsonSecretPass99\"\n",
            "password=my<Secret>Pass123!\n",
            "token=s3cr3t.p4ssw0rd\n",
        );
        let out = redact_text(sample);
        for leaked in [
            "myDbPassword123",
            "pgSuperSecret99",
            "jwtSigningSecretValue42",
            "custom_non_ghp_token_value",
            "wJalrXUtnFEMI",
            "jsonSecretPass99",
            "my<Secret>Pass123!",
            "s3cr3t.p4ssw0rd",
        ] {
            assert!(!out.contains(leaked), "expected `{leaked}` redacted in:\n{out}");
        }
        assert_eq!(redact_text(&out), out, "redaction must be idempotent");
    }

    #[test]
    fn redacts_nested_and_unclosed_private_and_legacy_context() {
        let nested_priv = "pre <private>outer <private>inner</private> STILL_SECRET</private> post";
        let out1 = redact_text(nested_priv);
        assert!(!out1.contains("STILL_SECRET"), "nested private leaked: {out1}");
        assert_eq!(out1, "pre [REDACTED_PRIVATE] post");
        assert_eq!(redact_text(&out1), out1);

        let unclosed_priv = "hello <private>truncated secret to eof";
        let out2 = redact_text(unclosed_priv);
        assert!(!out2.contains("truncated secret"), "unclosed private leaked: {out2}");
        assert_eq!(out2, "hello [REDACTED_PRIVATE]");
        assert_eq!(redact_text(&out2), out2);

        let nested_ctx = "A<agy-cortext-context>x<agy-cortext-context>y</agy-cortext-context>LEAK1</agy-cortext-context>B<agy-memory-context>p<agy-memory-context>q</agy-memory-context>LEAK2</agy-memory-context>C";
        let out3 = redact_text(nested_ctx);
        assert_eq!(out3, "ABC");
        assert_eq!(redact_text(&out3), out3);
    }

    #[test]
    fn redacts_escaped_json_quotes_and_db_uris_and_basic_auth() {
        let sample = concat!(
            "\"db_password\": \"pa\\\"ssword99\"\n",
            "pg=postgres://admin:pg_secret_123@db.internal:5432/app\n",
            "redis=redis://:redis_secret_tok@127.0.0.1:6379/0\n",
            "mongo=mongodb+srv://user:mongoPass99@cluster.example.net/db\n",
            "amqp=amqp://guest:rabbitSecret@broker:5672/\n",
            "sftp=sftp://deploy:sftpPass99@host/path\n",
            "empty_user=https://:tok_only_secret@example.com/api\n",
            "hdr=Authorization: Basic dXNlcjpzZWNyZXRwYXNz\n",
            "-----BEGIN PGP PRIVATE KEY BLOCK-----\nVersion: GnuPG v2\n\nlQOYBGXSECRETKEYDATA123456\n-----END PGP PRIVATE KEY BLOCK-----\n",
            "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAA\nTRUNCATED_KEY_BODY_SECRET\n",
        );
        let out = redact_text(sample);
        for leaked in [
            "ssword99",
            "pg_secret_123",
            "redis_secret_tok",
            "mongoPass99",
            "rabbitSecret",
            "sftpPass99",
            "tok_only_secret",
            "dXNlcjpzZWNyZXRwYXNz",
            "lQOYBGXSECRETKEYDATA123456",
            "TRUNCATED_KEY_BODY_SECRET",
        ] {
            assert!(!out.contains(leaked), "expected `{leaked}` redacted in:\n{out}");
        }
        assert!(out.contains("\"db_password\": \"[REDACTED_SECRET]\""));
        assert!(out.contains("postgres://[REDACTED_SECRET]@db.internal:5432/app"));
        assert!(out.contains("redis://[REDACTED_SECRET]@127.0.0.1:6379/0"));
        assert!(out.contains("Authorization: Basic [REDACTED_SECRET]"));
        assert_eq!(redact_text(&out), out, "redaction must be idempotent");
    }

    #[test]
    fn estimate_tokens_cjk_not_underestimated() {
        // 100 CJK chars must estimate >= 100 tokens (real BPE is 1.0-1.5 tok/char, never 0.67).
        let cjk = "中".repeat(100);
        let est = estimate_tokens(&cjk);
        assert!(est >= 100, "expected >= 100 tokens for 100 CJK chars, got {est}");
        assert_eq!(est, 125);
        // Supplementary plane emoji should estimate >= 2 tokens per emoji.
        assert!(estimate_tokens("📚📚📚") >= 6);
    }

    #[test]
    fn truncated_pem_preserves_following_prose_and_redacts_short_base64_stubs() {
        let raw_with_prose = concat!(
            "-----BEGIN RSA PRIVATE KEY-----\n",
            "MIIEpAIBAAKCAQEA1234567890\n",
            "ab=\n",
            "Please rotate this key immediately.\n",
        );
        let out_prose = redact_text(raw_with_prose);
        assert!(!out_prose.contains("MIIEpAIBAAKCAQEA"), "{out_prose}");
        assert!(!out_prose.contains("\nab=\n"), "short 3-char base64 stub leaked:\n{out_prose}");
        assert!(
            out_prose.contains("\nPlease rotate this key immediately.\n"),
            "first word of following prose line was eaten:\n{out_prose}"
        );
        assert_eq!(redact_text(&out_prose), out_prose, "must be idempotent");

        // Direct prose line right after base64 (no short stub in between) must stay intact.
        let direct_prose = concat!(
            "-----BEGIN RSA PRIVATE KEY-----\n",
            "MIIEpAIBAAKCAQEA1234567890\n",
            "Please rotate this key immediately.\n",
        );
        let out_direct = redact_text(direct_prose);
        assert_eq!(
            out_direct,
            "[REDACTED_SECRET]\nPlease rotate this key immediately.\n"
        );

        // 1-char and 2-char base64 stubs at EOF are also removed cleanly.
        let one_char_stub = "-----BEGIN EC PRIVATE KEY-----\nMHcCAQEEIA==\nQ";
        let out_one = redact_text(one_char_stub);
        assert_eq!(out_one, REDACTED_SECRET, "1-char base64 stub leaked: {out_one:?}");
        assert_eq!(redact_text(&out_one), out_one);

        // JSON-escaped truncated PEM with 3-char stub and trailing prose line.
        let json_pem = r#"{"msg": "-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEA\nab=\nPlease rotate this key."}"#;
        let out_json = redact_text(json_pem);
        assert!(!out_json.contains("MIIEpAIBAAKCAQEA"), "{out_json}");
        assert!(!out_json.contains("ab="), "{out_json}");
        assert!(
            out_json.contains(r#"[REDACTED_SECRET]\nPlease rotate this key.""#),
            "JSON prose line corrupted: {out_json}"
        );
        assert_eq!(redact_text(&out_json), out_json, "JSON PEM redaction must be idempotent");
    }

    #[test]
    fn redacts_json_quoted_basic_auth_headers() {
        let sample = concat!(
            "\"Authorization\": \"Basic dXNlcjpzZWNyZXRwYXNz\"\n",
            "'Authorization': 'Basic YWxpY2U6aHVudGVyMg=='\n",
            "\"Proxy-Authorization\": \"Basic cHJveHk6c2VjcmV0\"\n",
        );
        let out = redact_text(sample);
        for leaked in ["dXNlcjpzZWNyZXRwYXNz", "YWxpY2U6aHVudGVyMg==", "cHJveHk6c2VjcmV0"] {
            assert!(!out.contains(leaked), "JSON-quoted Basic auth leaked `{leaked}` in:\n{out}");
        }
        assert!(out.contains("\"Authorization\": \"Basic [REDACTED_SECRET]\""), "{out}");
        assert!(out.contains("'Authorization': 'Basic [REDACTED_SECRET]'"), "{out}");
        assert!(out.contains("\"Proxy-Authorization\": \"Basic [REDACTED_SECRET]\""), "{out}");
        assert_eq!(redact_text(&out), out, "must be idempotent");
    }
}
