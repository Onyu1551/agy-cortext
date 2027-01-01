//! Canonical Repo ID: `<repo_slug>__<hash8>`.
//!
//! * With a git remote (`origin`, else the first remote in `.git/config`): the
//!   URL is normalized to `host/owner/repo` (lowercase, no scheme, no userinfo,
//!   no port, no trailing `.git`), `hash8` = first 8 hex chars of its SHA-256
//!   and `repo_slug` is the last path segment.
//! * Without a remote: `hash8` hashes the canonical absolute path of the git
//!   root (or of `cwd` when it is not inside a repository) and the slug is that
//!   directory's name.
//!
//! Engram (v3) derives its own `project` name from the working directory and
//! refuses unknown explicit names over MCP, so [`RepoInfo::engram_project`]
//! mirrors Engram's native detection (git remote repo name, else git root
//! name, else directory name; lowercased, `--`/`__` runs collapsed). The Repo
//! ID stays the canonical key for `~/.agy-cortext/projects/` and topic keys;
//! the Engram name is what we read and write in `engram.db`.

use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;
use sha2::{Digest, Sha256};

const MAX_SLUG_LEN: usize = 40;
const MAX_TOPIC_STEM_LEN: usize = 53;
#[cfg(test)]
const MAX_TOPIC_PREFIX_LEN: usize = 48;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum RepoIdSource {
    /// Normalized git remote URL (`host/owner/repo`).
    Remote(String),
    /// Canonical absolute path.
    Path(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RepoInfo {
    pub repo_id: String,
    pub slug: String,
    pub hash8: String,
    pub source: RepoIdSource,
    pub git_root: Option<PathBuf>,
    /// Project name Engram itself assigns to this directory.
    pub engram_project: String,
}

impl RepoInfo {
    /// Every spelling under which this repo's observations may be stored in
    /// Engram: the native name, plus the Repo ID raw and `__`-collapsed.
    pub fn engram_aliases(&self) -> Vec<String> {
        let mut out = vec![self.engram_project.clone()];
        for alias in [self.repo_id.to_lowercase(), normalize_engram_project(&self.repo_id)] {
            if !out.contains(&alias) {
                out.push(alias);
            }
        }
        out
    }
}

/// Resolve the Repo ID directly from a git remote URL (e.g. Codex `session_meta.git.repository_url`).
/// Produces the exact same remote-based `RepoInfo` as [`resolve_repo`] on a live checkout.
pub fn resolve_repo_from_remote_url(url: &str) -> Option<RepoInfo> {
    let normalized = normalize_remote_url(url)?;
    let slug_source = normalized.rsplit('/').next().unwrap_or(&normalized).to_string();
    Some(build(&normalized, &slug_source, RepoIdSource::Remote(normalized.clone()), None))
}

/// Resolve the Repo ID for a working directory. Never fails: a missing or
/// unreadable directory still yields a deterministic path-based ID.
pub fn resolve_repo(cwd: &Path) -> RepoInfo {
    let abs = canonical_or_lexical(cwd);
    let git_root = find_git_root(&abs);
    if let Some(root) = &git_root
        && let Some(normalized) = read_remote_url(root).and_then(|u| normalize_remote_url(&u)) {
            let slug_source = normalized.rsplit('/').next().unwrap_or(&normalized).to_string();
            return build(&normalized, &slug_source, RepoIdSource::Remote(normalized.clone()), git_root.clone());
        }
    let base = git_root.clone().unwrap_or_else(|| abs.clone());
    let path_str = base.to_string_lossy().to_string();
    let hash_input = path_hash_key(&base);
    let name = base
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "root".to_string());
    build(&hash_input, &name, RepoIdSource::Path(path_str), git_root)
}

fn path_hash_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    #[cfg(windows)]
    {
        raw.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        raw.into_owned()
    }
}

fn build(hash_input: &str, name: &str, source: RepoIdSource, git_root: Option<PathBuf>) -> RepoInfo {
    let hash8 = hash8(hash_input);
    let slug = sanitize_slug(name);
    RepoInfo {
        repo_id: format!("{slug}__{hash8}"),
        slug,
        hash8,
        source,
        git_root,
        engram_project: normalize_engram_project(name),
    }
}

/// Engram's project-name normalization: trim, lowercase, collapse `--` and
/// `__` runs (e.g. `"My_Repo__X"` -> `"my_repo_x"`).
pub fn normalize_engram_project(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.trim().chars().flat_map(|c| c.to_lowercase()) {
        if (ch == '-' || ch == '_') && out.ends_with(ch) {
            continue;
        }
        out.push(ch);
    }
    if out.is_empty() { "unknown".to_string() } else { out }
}

pub fn hash8(input: &str) -> String {
    let digest = Sha256::digest(input.as_bytes());
    hex::encode(digest)[..8].to_string()
}

/// Lowercase, map every non `[a-z0-9]` run to a single `-`, trim, cap length.
pub fn sanitize_slug(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut last_dash = true;
    for ch in raw.chars().flat_map(|c| c.to_lowercase()) {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    let mut slug: String = out.trim_matches('-').chars().take(MAX_SLUG_LEN).collect();
    slug = slug.trim_matches('-').to_string();
    if slug.is_empty() { "repo".to_string() } else { slug }
}

/// Sanitize a rollout/topic stem while preserving a trailing rollout hash suffix:
/// - `-<hash5>` (5 ASCII alphanumeric chars, current lowercase Base36 hash): lowercased
///   and re-attached after capping the prefix at `MAX_TOPIC_STEM_LEN - 6` (47) chars.
/// - `-<hash4>` (4 ASCII alphanumeric chars, legacy Base62 hash): preserved verbatim and
///   case-sensitively after capping the prefix at `MAX_TOPIC_STEM_LEN - 5` (48) chars.
///
/// Without a trailing 4- or 5-char hash suffix, the whole stem is lowercased to `[a-z0-9_-]`
/// (collapsing repeated separators and stripping leading/trailing separators) and capped at
/// `MAX_TOPIC_STEM_LEN` (53) chars.
pub fn sanitize_topic_stem(stem: &str) -> String {
    let trimmed = stem.trim();
    if let Some((prefix, hash)) = trimmed.rsplit_once('-')
        && matches!(hash.len(), 4 | 5)
        && hash.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        let preserved_hash: std::borrow::Cow<'_, str> = if hash.len() == 4 {
            std::borrow::Cow::Borrowed(hash)
        } else {
            std::borrow::Cow::Owned(hash.to_ascii_lowercase())
        };
        let max_prefix = MAX_TOPIC_STEM_LEN - 1 - preserved_hash.len();
        let clean_prefix = sanitize_topic_chars(prefix, max_prefix);
        return if clean_prefix.is_empty() {
            preserved_hash.into_owned()
        } else {
            format!("{clean_prefix}-{preserved_hash}")
        };
    }
    let clean = sanitize_topic_chars(trimmed, MAX_TOPIC_STEM_LEN);
    if clean.is_empty() { "topic".to_string() } else { clean }
}

fn sanitize_topic_chars(raw: &str, max_len: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_len));
    let mut last_sep = true;
    for ch in raw.chars().flat_map(|c| c.to_lowercase()) {
        if out.len() >= max_len {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            last_sep = false;
        } else if ch == '_' {
            if !last_sep {
                out.push('_');
                last_sep = true;
            }
        } else if !last_sep {
            out.push('-');
            last_sep = true;
        }
    }
    out.trim_matches(|c| c == '-' || c == '_').to_string()
}

/// Is `s` a well-formed Repo ID (`<slug>__<8 hex>`)?
pub fn is_valid_repo_id(s: &str) -> bool {
    match s.rsplit_once("__") {
        Some((slug, hash)) => {
            !slug.is_empty()
                && slug.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                && hash.len() == 8
                && hash.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        }
        None => false,
    }
}

/// Detect a Windows drive-letter local path (`C:\...`, `C:/...`) or UNC path (`\\server\share`).
fn is_windows_local_remote(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
    {
        return true;
    }
    s.starts_with(r"\\")
}

/// Normalize a Windows local path (or `file:///C:/...` path) into lowercase forward-slash form.
fn normalize_windows_local_path(raw: &str) -> Option<String> {
    let mut s = raw.trim().replace('\\', "/");
    while let Some(rest) = s.strip_prefix("//?/") {
        s = rest.to_string();
    }
    let s = s.trim_start_matches('/');
    let bytes = s.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let drive = (bytes[0] as char).to_ascii_lowercase();
        let tail = &s[2..];
        let segments: Vec<&str> = tail
            .split('/')
            .filter(|seg| !seg.is_empty() && *seg != ".")
            .collect();
        let mut path = segments.join("/");
        while let Some(stripped) = path.strip_suffix(".git") {
            path = stripped.trim_end_matches('/').to_string();
        }
        if path.is_empty() {
            return Some(format!("{drive}:"));
        }
        return Some(format!("{drive}:/{path}"));
    }
    let segments: Vec<&str> = s
        .split('/')
        .filter(|seg| !seg.is_empty() && *seg != ".")
        .collect();
    let mut path = segments.join("/");
    while let Some(stripped) = path.strip_suffix(".git") {
        path = stripped.trim_end_matches('/').to_string();
    }
    (!path.is_empty()).then_some(path)
}

/// Normalize a git remote URL to `host/owner/repo` (or a cleaned local path).
pub fn normalize_remote_url(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_lowercase();
    if let Some(rest) = lower.strip_prefix("file://") {
        let local = rest.strip_prefix("localhost").unwrap_or(rest);
        if is_windows_local_remote(local.trim_start_matches('/')) {
            return normalize_windows_local_path(local);
        }
    }
    if is_windows_local_remote(&lower) {
        return normalize_windows_local_path(&lower);
    }
    let (host, path) = if let Some(idx) = lower.find("://") {
        let rest = &lower[idx + 3..];
        let (hostpart, path) = rest.split_once('/').unwrap_or((rest, ""));
        (strip_user_and_port(hostpart), path.to_string())
    } else if let Some(colon) = lower.find(':') {
        let (before, after) = (&lower[..colon], &lower[colon + 1..]);
        if before.contains('/') || before.contains('\\') || before.is_empty() {
            (String::new(), lower.replace('\\', "/"))
        } else {
            // Standard git SCP-like syntax: `[user@]host:path` (never strip numeric orgs as ports;
            // explicit ports in git require `ssh://host:port/path`).
            let host = before.rsplit('@').next().unwrap_or(before).to_string();
            (host, after.to_string())
        }
    } else {
        (String::new(), lower.replace('\\', "/"))
    };
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty() && *s != ".").collect();
    let mut path = segments.join("/");
    while let Some(stripped) = path.strip_suffix(".git") {
        path = stripped.trim_end_matches('/').to_string();
    }
    let joined = match (host.is_empty(), path.is_empty()) {
        (true, true) => return None,
        (true, false) => path,
        (false, true) => host,
        (false, false) => format!("{host}/{path}"),
    };
    Some(joined)
}

fn strip_user_and_port(hostpart: &str) -> String {
    let no_user = hostpart.rsplit('@').next().unwrap_or(hostpart);
    // IPv6 literals ([::1]:22) keep their brackets; strip only a trailing :port.
    if let Some(end) = no_user.find(']') {
        return no_user[..=end].to_string();
    }
    no_user.split(':').next().unwrap_or(no_user).to_string()
}

/// Walk up from `start` to the first directory with a valid `.git` marker: a
/// directory containing `HEAD`, or a `gitdir:` file (worktrees/submodules).
/// Stray empty `.git` directories (e.g. `/tmp/.git`) are ignored, like git does.
pub fn find_git_root(start: &Path) -> Option<PathBuf> {
    let mut cur = Some(start);
    while let Some(dir) = cur {
        if is_git_marker(&dir.join(".git")) {
            return Some(dir.to_path_buf());
        }
        cur = dir.parent();
    }
    None
}

fn is_git_marker(dotgit: &Path) -> bool {
    if dotgit.is_dir() {
        return dotgit.join("HEAD").is_file();
    }
    fs::read_to_string(dotgit).is_ok_and(|c| c.trim_start().starts_with("gitdir:"))
}

/// Resolve the git directory for a work tree (follows `.git` files used by worktrees/submodules).
fn resolve_git_dir(root: &Path) -> Option<PathBuf> {
    let dotgit = root.join(".git");
    if dotgit.is_dir() {
        Some(dotgit)
    } else {
        let content = fs::read_to_string(&dotgit).ok()?;
        let rel = content.lines().find_map(|l| l.trim().strip_prefix("gitdir:"))?.trim();
        let p = PathBuf::from(rel);
        Some(if p.is_absolute() { p } else { root.join(p) })
    }
}

/// Locate the git config for a work tree, following `.git` files used by
/// worktrees and submodules (`gitdir:` + `commondir`).
fn git_config_path(root: &Path) -> Option<PathBuf> {
    let git_dir = resolve_git_dir(root)?;
    let common = fs::read_to_string(git_dir.join("commondir"))
        .ok()
        .map(|c| {
            let p = PathBuf::from(c.trim());
            if p.is_absolute() { p } else { git_dir.join(p) }
        })
        .unwrap_or_else(|| git_dir.clone());
    let config = common.join("config");
    if config.is_file() { Some(config) } else { git_dir.join("config").is_file().then(|| git_dir.join("config")) }
}

/// Read the current branch name (or 8-char detached HEAD SHA) without spawning git.
pub fn read_git_branch(git_root: &Path) -> Option<String> {
    let git_dir = resolve_git_dir(git_root)?;
    let head = fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let trimmed = head.trim();
    if let Some(ref_path) = trimmed.strip_prefix("ref:") {
        let ref_name = ref_path.trim();
        if let Some(branch) = ref_name.strip_prefix("refs/heads/") {
            let branch = branch.trim();
            return (!branch.is_empty()).then(|| branch.to_string());
        }
        return (!ref_name.is_empty()).then(|| ref_name.to_string());
    }
    if trimmed.len() >= 8 && trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
        return Some(trimmed[..8].to_ascii_lowercase());
    }
    None
}

/// Read `remote.origin.url` (falling back to the first remote URL) by parsing
/// the git config directly: no subprocess, so it is cheap enough for hooks.
pub fn read_remote_url(root: &Path) -> Option<String> {
    let content = fs::read_to_string(git_config_path(root)?).ok()?;
    parse_remote_url(&content)
}

fn parse_git_config_value(raw: &str) -> String {
    let mut out = String::new();
    let mut in_quotes = false;
    let mut escaped = false;
    for ch in raw.trim().chars() {
        if escaped {
            out.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && in_quotes {
            escaped = true;
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
            continue;
        }
        if !in_quotes && matches!(ch, '#' | ';') {
            break;
        }
        out.push(ch);
    }
    out.trim().to_string()
}

pub fn parse_remote_url(config: &str) -> Option<String> {
    let mut current_remote: Option<String> = None;
    let mut first: Option<String> = None;
    for line in config.lines() {
        let line = line.trim();
        if line.starts_with('#') || line.starts_with(';') || line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            // Strip any trailing inline comment after `]` and match `[remote ...]` ASCII-case-insensitively.
            let header = line.split(']').next().unwrap_or("");
            let inner = header.strip_prefix('[').unwrap_or("").trim();
            current_remote = if inner.len() >= 6 && inner[..6].eq_ignore_ascii_case("remote") {
                let rest = &inner[6..];
                if rest.is_empty() || rest.starts_with(char::is_whitespace) || rest.starts_with('"') {
                    let name = rest.trim().trim_matches('"').to_string();
                    (!name.is_empty()).then_some(name)
                } else {
                    None
                }
            } else {
                None
            };
            continue;
        }
        let Some(remote) = &current_remote else { continue };
        let Some((key, value)) = line.split_once('=') else { continue };
        if !key.trim().eq_ignore_ascii_case("url") {
            continue;
        }
        let value = parse_git_config_value(value);
        if value.is_empty() {
            continue;
        }
        if remote == "origin" {
            return Some(value);
        }
        if first.is_none() {
            first = Some(value);
        }
    }
    first
}

/// Strip Windows verbatim `\\?\` / `\\?\UNC\` prefixes and normalize drive letter casing.
fn normalize_platform_path(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let raw = path.to_string_lossy();
        let stripped = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{rest}")
        } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
            rest.to_string()
        } else {
            raw.into_owned()
        };
        let bytes = stripped.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            let mut normalized = String::with_capacity(stripped.len());
            normalized.push((bytes[0] as char).to_ascii_uppercase());
            normalized.push_str(&stripped[1..]);
            return PathBuf::from(normalized);
        }
        PathBuf::from(stripped)
    }
    #[cfg(not(windows))]
    {
        path
    }
}

/// `fs::canonicalize`, or a purely lexical absolute normalization when the
/// path does not exist.
pub fn canonical_or_lexical(path: &Path) -> PathBuf {
    if let Ok(p) = fs::canonicalize(path) {
        return normalize_platform_path(p);
    }
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")).join(path)
    };
    let mut out = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    let out = if out.as_os_str().is_empty() { PathBuf::from("/") } else { out };
    normalize_platform_path(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use tempfile::TempDir;

    /// Minimal valid git dir (HEAD + optional config).
    pub(crate) fn fake_git(dir: &Path, config: Option<&str>) {
        fs::create_dir_all(dir.join(".git")).unwrap();
        fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        if let Some(cfg) = config {
            fs::write(dir.join(".git/config"), cfg).unwrap();
        }
    }

    #[test]
    fn normalizes_equivalent_remotes() {
        let expected = Some("github.com/openai/codex".to_string());
        for url in [
            "git@github.com:openai/codex.git",
            "https://github.com/openai/codex.git",
            "https://github.com/openai/codex",
            "https://user:tok@GitHub.com/OpenAI/Codex.git/",
            "ssh://git@github.com:22/openai/codex.git",
            "ssh://git@github.com/openai/codex",
            "git://github.com/openai/codex.git",
            "  HTTPS://github.com//openai/codex.git  ",
        ] {
            assert_eq!(normalize_remote_url(url), expected, "{url}");
        }
    }

    #[test]
    fn normalizes_local_and_empty() {
        assert_eq!(normalize_remote_url(""), None);
        assert_eq!(normalize_remote_url("/srv/git/Repo.git"), Some("srv/git/repo".into()));
        assert_eq!(normalize_remote_url("file:///srv/git/repo.git"), Some("srv/git/repo".into()));
        assert_eq!(normalize_remote_url("ssh://git@git.example.com:8235/org/demo-repo.git"), Some("git.example.com/org/demo-repo".into()));
        assert_eq!(normalize_remote_url("git@git.example.com:123456/org/demo-repo"), Some("git.example.com/123456/org/demo-repo".into()));
        assert_eq!(normalize_remote_url("git@git.example.com:0/org/demo-repo"), Some("git.example.com/0/org/demo-repo".into()));
    }

    #[test]
    fn ssh_port_and_https_yield_identical_repo_id() {
        let tmp = TempDir::new().unwrap();
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        fake_git(&a, Some("[remote \"origin\"]\n\turl = https://git.example.com/org/demo-repo.git\n"));
        fake_git(&b, Some("[remote \"origin\"]\n\turl = ssh://git@git.example.com:8235/org/demo-repo\n"));
        let ra = resolve_repo(&a);
        let rb = resolve_repo(&b);
        assert_eq!(ra.source, RepoIdSource::Remote("git.example.com/org/demo-repo".into()));
        assert_eq!(ra.repo_id, rb.repo_id);
    }

    #[test]
    fn topic_stem_sanitization_preserves_hash4_verbatim() {
        assert_eq!(
            sanitize_topic_stem("2026-12-23_Demo__Rollout-Ab3Z"),
            "2026-12-23_demo_rollout-Ab3Z"
        );
        // Long prefix capped at 48 chars before re-attaching `-<hash4>` verbatim.
        let long_prefix = "2026-12-23_alpha_beta_gamma_delta_epsilon_zeta_eta_theta_iota";
        let got = sanitize_topic_stem(&format!("{long_prefix}-Xy9Q"));
        assert!(got.ends_with("-Xy9Q"), "got={got}");
        assert!(got.len() <= MAX_TOPIC_STEM_LEN, "len={} got={got}", got.len());
        let (p, h) = got.rsplit_once('-').unwrap();
        assert!(p.len() <= MAX_TOPIC_PREFIX_LEN, "prefix len={} p={p}", p.len());
        assert_eq!(h, "Xy9Q");
        assert!(!p.ends_with('-') && !p.ends_with('_'));

        // No trailing `-<hash4>`: lowercased, capped at 53 chars.
        assert_eq!(sanitize_topic_stem("memory-summary"), "memory-summary");
        assert_eq!(sanitize_topic_stem("Fix Login_Bug"), "fix-login_bug");
        assert_eq!(sanitize_topic_stem(&"a".repeat(80)).len(), MAX_TOPIC_STEM_LEN);
        assert_eq!(sanitize_topic_stem("__..--"), "topic");
        assert_eq!(sanitize_topic_stem("-Ab12"), "Ab12");
        // Collapses repeated mixed separators and strips leading/trailing separators.
        assert_eq!(sanitize_topic_stem("___Foo--__Bar  Baz..-a1B2"), "foo-bar-baz-a1B2");
        // 5-char mixed-case suffix is normalized to lowercase.
        assert_eq!(sanitize_topic_stem("Demo-Ab123"), "demo-ab123");
    }

    #[test]
    fn topic_stem_sanitization_preserves_5char_base36_hash_on_long_slugs() {
        let long_prefix = "2026-12-23_alpha_beta_gamma_delta_epsilon_zeta_eta_theta_iota";
        let s1 = sanitize_topic_stem(&format!("{long_prefix}-a1b2c"));
        let s2 = sanitize_topic_stem(&format!("{long_prefix}-z9y8x"));
        assert!(s1.ends_with("-a1b2c"), "expected 5-char Base36 hash preserved: {s1}");
        assert!(s2.ends_with("-z9y8x"), "expected 5-char Base36 hash preserved: {s2}");
        assert_ne!(s1, s2, "long slugs with different Base36 hashes must not collide");
        assert!(s1.len() <= MAX_TOPIC_STEM_LEN, "len={} got={s1}", s1.len());
        assert!(s2.len() <= MAX_TOPIC_STEM_LEN, "len={} got={s2}", s2.len());
        let (p1, h1) = s1.rsplit_once('-').unwrap();
        assert_eq!(h1, "a1b2c");
        assert!(!p1.ends_with('-') && !p1.ends_with('_'));

        // Also verify against real `rollout_summary_file_stem` output with a 60-char slug.
        let ts = chrono::DateTime::parse_from_rfc3339("2026-12-25T10:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let mk = |tid: &str| {
            codex_memory_core::storage::rollout_summary_file_stem(
                &codex_memory_core::phase1_output::Stage1Record {
                    thread_id: tid.into(),
                    first_seen_at: Some(ts),
                    source_updated_at: ts,
                    generated_at: ts,
                    raw_memory: String::new(),
                    rollout_summary: String::new(),
                    rollout_slug: Some(
                        "implement_very_long_descriptive_rollout_slug_that_exceeds_fifty_three_chars"
                            .into(),
                    ),
                    rollout_path: PathBuf::new(),
                    cwd: PathBuf::new(),
                    git_branch: None,
                    usage_count: 0,
                    last_usage: None,
                    pinned: false,
                },
            )
        };
        let r1 = mk("thread-alpha-001");
        let r2 = mk("thread-beta-002");
        let (_, expected_h1) = r1.rsplit_once('-').unwrap();
        let (_, expected_h2) = r2.rsplit_once('-').unwrap();
        assert_eq!(expected_h1.len(), 5);
        assert_eq!(expected_h2.len(), 5);
        let t1 = sanitize_topic_stem(&r1);
        let t2 = sanitize_topic_stem(&r2);
        assert!(t1.ends_with(&format!("-{expected_h1}")), "r1={r1} t1={t1}");
        assert!(t2.ends_with(&format!("-{expected_h2}")), "r2={r2} t2={t2}");
        assert_ne!(t1, t2);
        assert!(t1.len() <= MAX_TOPIC_STEM_LEN);
        assert!(t2.len() <= MAX_TOPIC_STEM_LEN);
    }

    #[test]
    fn slug_sanitization() {
        assert_eq!(sanitize_slug("Demo_Repo"), "demo-repo");
        assert_eq!(sanitize_slug("__weird..name__"), "weird-name");
        assert_eq!(sanitize_slug("中文"), "repo");
        assert_eq!(sanitize_slug(&"a".repeat(80)).len(), MAX_SLUG_LEN);
        assert!(!sanitize_slug("a__b").contains("__"));
    }

    #[test]
    fn parses_git_config() {
        let cfg = "[core]\n\tbare = false\n[remote \"upstream\"]\n\turl = https://x.com/a/up.git\n[remote \"origin\"]\n\turl = git@github.com:me/proj.git\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n";
        assert_eq!(parse_remote_url(cfg), Some("git@github.com:me/proj.git".into()));
        let only_up = "[remote \"upstream\"]\n url = https://x.com/a/up.git\n";
        assert_eq!(parse_remote_url(only_up), Some("https://x.com/a/up.git".into()));
        assert_eq!(parse_remote_url("[core]\n bare = false\n"), None);
    }

    #[test]
    fn normalizes_windows_local_remote_and_strips_verbatim_prefix() {
        assert_eq!(
            normalize_remote_url(r"C:\Work\MyRepo.git"),
            Some("c:/work/myrepo".into())
        );
        assert_eq!(
            normalize_remote_url("D:/Repos/App.git"),
            Some("d:/repos/app".into())
        );
        assert_eq!(
            normalize_remote_url("file:///C:/Work/MyRepo.git"),
            Some("c:/work/myrepo".into())
        );
        if cfg!(windows) {
            let tmp = TempDir::new().unwrap();
            let got = canonical_or_lexical(tmp.path());
            let s = got.to_string_lossy();
            assert!(!s.starts_with(r"\\?\"), "must strip verbatim prefix: {s}");
            let r_upper = resolve_repo(Path::new(r"C:\Work\CaseTest\MyRepo"));
            let r_lower = resolve_repo(Path::new(r"c:\work\casetest\myrepo"));
            assert_eq!(r_upper.repo_id, r_lower.repo_id, "Windows path repo_id must be case-insensitive");
        }
    }

    #[test]
    fn preserves_numeric_github_org_in_scp_remote() {
        assert_eq!(
            normalize_remote_url("git@github.com:1234/repo.git"),
            Some("github.com/1234/repo".into())
        );
        assert_eq!(
            normalize_remote_url("git@git.example.com:8235/org/demo-repo.git"),
            Some("git.example.com/8235/org/demo-repo".into())
        );
        assert_eq!(
            normalize_remote_url("ssh://git@git.example.com:8235/org/demo-repo.git"),
            Some("git.example.com/org/demo-repo".into())
        );
    }

    #[test]
    fn parses_case_insensitive_remote_and_strips_inline_comment() {
        let cfg = "[REMOTE \"origin\"]\n\tURL = https://github.com/Org/Repo.git # main remote\n";
        assert_eq!(
            parse_remote_url(cfg),
            Some("https://github.com/Org/Repo.git".into())
        );
        let cfg_semi = "[Remote \"upstream\"]\n\turl = git@github.com:Org/Up.git ; semicolon comment\n";
        assert_eq!(
            parse_remote_url(cfg_semi),
            Some("git@github.com:Org/Up.git".into())
        );
        let cfg_quoted = "[remote \"origin\"]\n\turl = \"https://github.com/Org/Hash#Repo.git\" # comment\n";
        assert_eq!(
            parse_remote_url(cfg_quoted),
            Some("https://github.com/Org/Hash#Repo.git".into())
        );
    }

    #[test]
    fn remote_based_id_is_stable_across_subdirs_and_url_forms() {
        let tmp = TempDir::new().unwrap();
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        for (dir, url) in [(&a, "git@github.com:Me/My_Proj.git"), (&b, "https://github.com/me/my_proj")] {
            fake_git(dir, Some(&format!("[remote \"origin\"]\n\turl = {url}\n")));
            fs::create_dir_all(dir.join("src/deep")).unwrap();
        }
        let ra = resolve_repo(&a.join("src/deep"));
        let rb = resolve_repo(&b);
        assert_eq!(ra.repo_id, rb.repo_id);
        assert_eq!(ra.slug, "my-proj");
        assert_eq!(ra.hash8, hash8("github.com/me/my_proj"));
        assert_eq!(ra.repo_id, format!("my-proj__{}", hash8("github.com/me/my_proj")));
        assert!(is_valid_repo_id(&ra.repo_id));
        assert_eq!(ra.source, RepoIdSource::Remote("github.com/me/my_proj".into()));
        // Engram-native name: remote repo basename, lowercased, `_` kept.
        assert_eq!(ra.engram_project, "my_proj");
        assert_eq!(ra.engram_aliases(), vec!["my_proj".to_string(), ra.repo_id.clone(), format!("my-proj_{}", ra.hash8)]);
    }

    #[test]
    fn worktree_gitfile_is_followed() {
        let tmp = TempDir::new().unwrap();
        let main_git = tmp.path().join("main/.git");
        fs::create_dir_all(main_git.join("worktrees/wt")).unwrap();
        fs::write(main_git.join("config"), "[remote \"origin\"]\n url = https://github.com/o/r.git\n").unwrap();
        fs::write(main_git.join("worktrees/wt/commondir"), "../..\n").unwrap();
        let wt = tmp.path().join("wt");
        fs::create_dir_all(&wt).unwrap();
        fs::write(wt.join(".git"), format!("gitdir: {}\n", main_git.join("worktrees/wt").display())).unwrap();
        let info = resolve_repo(&wt);
        assert_eq!(info.source, RepoIdSource::Remote("github.com/o/r".into()));
    }

    #[test]
    fn path_based_id_without_remote() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("Plain Dir");
        fs::create_dir_all(dir.join("sub")).unwrap();
        let info = resolve_repo(&dir.join("sub"));
        let canon = canonical_or_lexical(&dir.join("sub"));
        assert_eq!(info.git_root, None);
        assert_eq!(info.hash8, hash8(&path_hash_key(&canon)));
        assert_eq!(info.slug, "sub");
        assert_eq!(info.engram_project, "sub");

        // Inside a git repo without remotes: hash the repo root.
        fake_git(&dir, None);
        let info = resolve_repo(&dir.join("sub"));
        let root = canonical_or_lexical(&dir);
        assert_eq!(info.hash8, hash8(&path_hash_key(&root)));
        assert_eq!(info.slug, "plain-dir");
        assert_eq!(info.engram_project, "plain dir");
        assert!(matches!(info.source, RepoIdSource::Path(_)));
    }

    #[test]
    fn stray_empty_dotgit_is_not_a_repo() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("x/y");
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(tmp.path().join("x/.git")).unwrap();
        assert_ne!(find_git_root(&dir), Some(tmp.path().join("x")));
    }

    #[test]
    fn missing_dir_still_resolves() {
        let info = resolve_repo(Path::new("/definitely/not/here/../there"));
        assert_eq!(info.slug, "there");
        let expected = canonical_or_lexical(Path::new("/definitely/not/there"));
        assert_eq!(info.hash8, hash8(&path_hash_key(&expected)));
    }

    #[test]
    fn engram_name_normalization() {
        assert_eq!(normalize_engram_project("My Repo.X--y__z"), "my repo.x-y_z");
        assert_eq!(normalize_engram_project("proj__1234abcd"), "proj_1234abcd");
        assert_eq!(normalize_engram_project("  "), "unknown");
        assert!(!is_valid_repo_id("Proj__1234abcd"));
        assert!(!is_valid_repo_id("proj_1234abcd"));
        assert!(!is_valid_repo_id("proj__1234abcz"));
    }

    #[test]
    fn reads_git_branch_and_detached_head() {
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path().join("r");
        fake_git(&repo, None);
        assert_eq!(read_git_branch(&repo).as_deref(), Some("main"));

        fs::write(repo.join(".git/HEAD"), "ref: refs/heads/feat/memory-v2\n").unwrap();
        assert_eq!(read_git_branch(&repo).as_deref(), Some("feat/memory-v2"));

        fs::write(repo.join(".git/HEAD"), "ABCDEF0123456789abcdef0123456789abcdef01\n").unwrap();
        assert_eq!(read_git_branch(&repo).as_deref(), Some("abcdef01"));
    }
}
