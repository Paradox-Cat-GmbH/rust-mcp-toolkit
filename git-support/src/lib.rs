//! Host-aware Git repository identity parsing shared by the git-family MCP
//! servers (git-mcp, github-mcp, and rm-mcp).
//!
//! This crate contains only the demonstrated shared repository-identity
//! domain: the canonical [`RepoIdentity`] value, the two input parsers
//! ([`parse_allow_list`] for CLI allow-list values and [`parse_origin`] for
//! configured remote/origin URLs), and the startup allow-list normalizer
//! [`normalize_allowed_repos`]. The authoritative contract for the identity
//! model and the accepted input forms is the repository spec at
//! `specs/git-support/spec.md`; the crate README is a summary of
//! that spec, not a second authority.

use std::fmt;

/// Canonical host-aware repository identity
/// (specs/git-support/spec.md#requirement-gits-001-canonical-host-aware-repository-identity,
/// GITS-001). Host, owner, and repo are normalized to
/// ASCII lowercase and compared with structural equality, so identities from
/// different hosts can never collide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoIdentity {
    pub host: String,
    pub owner: String,
    pub repo: String,
}

impl RepoIdentity {
    /// Constructs an identity from already-normalized host, owner, and repo parts.
    ///
    /// For untrusted repository inputs, use [`parse_allow_list`] or [`parse_origin`]
    /// so their accepted forms are checked and their parts normalized.
    pub fn new(host: String, owner: String, repo: String) -> Self {
        Self { host, owner, repo }
    }
}

impl fmt::Display for RepoIdentity {
    /// The stable canonical representation `host/owner/repo` used for error
    /// messages, tool arguments, and ambiguity reporting.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}/{}", self.host, self.owner, self.repo)
    }
}

/// Parses a CLI `--allow-repo` value into a host-aware identity
/// (specs/git-support/spec.md#requirement-gits-002-allow-list-parsing,
/// GITS-002). `OWNER/REPO` defaults
/// to the `github.com` host; explicit `HOST/OWNER/REPO` and common Git URL
/// forms (`git@HOST:...`, `ssh://`, `https://`, `http://`) preserve the host.
/// A URL's optional userinfo is accepted only in its authority, before the
/// authority/path separator. One trailing `/` and a `.git` suffix are accepted;
/// queries, fragments, path `@`, percent escapes, backslashes, dot segments,
/// and ambiguous or empty path segments are rejected.
pub fn parse_allow_list(repo: &str) -> Option<RepoIdentity> {
    let repo = repo.trim();
    if has_ambiguous_url_delimiter(repo) {
        return None;
    }

    if let Some(rest) = repo.strip_prefix("git@") {
        return parse_scp_style_repo(rest);
    }

    if let Some(rest) = repo.strip_prefix("ssh://") {
        return parse_url_like_repo(rest);
    }

    if let Some(rest) = repo.strip_prefix("https://") {
        return parse_url_like_repo(rest);
    }

    if let Some(rest) = repo.strip_prefix("http://") {
        return parse_url_like_repo(rest);
    }

    let parts: Vec<&str> = repo.split('/').collect();
    match parts.as_slice() {
        [owner, name] => parse_repo_identity("github.com", &format!("{}/{}", owner, name)),
        [host, owner, name] => parse_repo_identity(host, &format!("{}/{}", owner, name)),
        _ => None,
    }
}

/// Parses a configured remote or origin URL into a host-aware identity
/// (specs/git-support/spec.md#requirement-gits-003-explicit-host-remote-or-origin-parsing,
/// GITS-003).
/// Unlike [`parse_allow_list`] (CLI values, where `OWNER/REPO` may default to
/// the `github.com` host), the remote must carry explicit host identity in a
/// supported URL form (`git@HOST:...`, `ssh://`, `https://`, `http://`).
/// Hostless or local paths (`owner/repo`, `/path/repo`, `../repo`) and
/// `file://` URLs are rejected, so an allowed shorthand can never authorize a
/// hostless remote. One trailing `/` and a `.git` suffix are accepted. URL
/// userinfo is ignored only inside the authority; queries,
/// fragments, path `@`, percent escapes, backslashes, dot segments, and
/// ambiguous or empty path segments are rejected.
pub fn parse_origin(origin: &str) -> Option<RepoIdentity> {
    let origin = origin.trim();
    if has_ambiguous_url_delimiter(origin) {
        return None;
    }

    if let Some(rest) = origin.strip_prefix("git@") {
        return parse_scp_style_repo(rest);
    }

    if let Some(rest) = origin.strip_prefix("ssh://") {
        return parse_url_like_repo(rest);
    }

    if let Some(rest) = origin.strip_prefix("https://") {
        return parse_url_like_repo(rest);
    }

    if let Some(rest) = origin.strip_prefix("http://") {
        return parse_url_like_repo(rest);
    }

    None
}

/// Normalizes a CLI `--allow-repo` value list into host-aware identities
/// (specs/git-support/spec.md#requirement-gits-002-allow-list-parsing,
/// GITS-002). Every value must parse via [`parse_allow_list`]; the first
/// malformed value fails with the canonical `invalid --allow-repo value: {}`
/// startup error shared by all consuming servers.
pub fn normalize_allowed_repos(repos: Vec<String>) -> Result<Vec<RepoIdentity>, String> {
    repos
        .into_iter()
        .map(|repo| {
            parse_allow_list(&repo).ok_or_else(|| format!("invalid --allow-repo value: {}", repo))
        })
        .collect()
}

/// Parses the authority before interpreting optional URL userinfo, so an `@`
/// in a repository path can never replace the real host.
fn parse_url_like_repo(repo: &str) -> Option<RepoIdentity> {
    if has_ambiguous_url_delimiter(repo) {
        return None;
    }
    let (authority, path) = repo.split_once('/')?;
    let host = parse_url_authority(authority)?;
    parse_repo_identity(host, path)
}

/// Returns the host portion of a nonempty URL authority. A single `@` may
/// delimit nonempty userinfo from the host; a second one is ambiguous.
fn parse_url_authority(authority: &str) -> Option<&str> {
    match authority.split_once('@') {
        Some((userinfo, host))
            if !userinfo.is_empty() && !host.is_empty() && !host.contains('@') =>
        {
            Some(host)
        }
        Some(_) => None,
        None if !authority.is_empty() => Some(authority),
        None => None,
    }
}

/// Parses the supported `git@HOST:path` form. SCP-style syntax has a fixed
/// `git` user and a colon authority/path boundary; an optional single leading
/// path slash remains accepted, but repeated slashes are not collapsed.
fn parse_scp_style_repo(repo: &str) -> Option<RepoIdentity> {
    let (host, path) = repo.split_once(':')?;
    let path = path.strip_prefix('/').unwrap_or(path);
    if path.starts_with('/') {
        return None;
    }
    parse_repo_identity(host, path)
}

/// Reject URL syntax whose interpretation can differ between parsers or
/// transports. Percent escapes are checked separately in the host and path so
/// percent-encoded credentials remain accepted without normalizing identity.
fn has_ambiguous_url_delimiter(value: &str) -> bool {
    value.chars().any(|character| {
        matches!(character, '?' | '#' | '\\') || character.is_control() || character.is_whitespace()
    })
}

fn is_ambiguous_identity_character(character: char) -> bool {
    matches!(character, '@' | '?' | '#' | '%' | '\\')
        || character.is_control()
        || character.is_whitespace()
}

/// Parses an explicit `host/path` pair into an identity. The path must carry
/// exactly one owner segment and one repo name: nested subgroup paths such as
/// `HOST/GROUP/SUBGROUP/REPO` are rejected
/// (specs/git-support/spec.md#requirement-gits-004-single-owner-limitation,
/// GITS-004). All three parts are ASCII-lowercased.
fn parse_repo_identity(host: &str, path: &str) -> Option<RepoIdentity> {
    if host.is_empty()
        || host.contains('/')
        || host.chars().any(is_ambiguous_identity_character)
        || path.starts_with('/')
        || path.chars().any(is_ambiguous_identity_character)
    {
        return None;
    }

    let path = if let Some(path) = path.strip_suffix('/') {
        if path.ends_with('/') {
            return None;
        }
        path
    } else {
        path
    };
    let path = path.strip_suffix(".git").unwrap_or(path);
    let mut parts = path.split('/');
    let owner = parts.next()?;
    let name = parts.next()?;
    if !is_valid_identity_segment(owner)
        || !is_valid_identity_segment(name)
        || parts.next().is_some()
    {
        None
    } else {
        Some(RepoIdentity::new(
            host.to_ascii_lowercase(),
            owner.to_ascii_lowercase(),
            name.to_ascii_lowercase(),
        ))
    }
}

fn is_valid_identity_segment(segment: &str) -> bool {
    !segment.is_empty() && segment != "." && segment != ".."
}
