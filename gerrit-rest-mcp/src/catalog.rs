//! One curated table governs offline discovery and executable GET authorization.
use serde_json::{Value, json};
use std::collections::BTreeMap;

const SOURCE: &str = "https://gerrit-review.googlesource.com/Documentation/rest-api.html";
const REFERENCE: &str = "Curated upstream Gerrit REST subset, consulted 2026-11-05 (documentation v3.15.0-rc2-350-gb865a813ed); not live deployment version/permission discovery";
const CATEGORIES: &[&str] = &["server", "changes", "reviews", "files", "projects"];
const DEFAULT_LIST_LIMIT: &str = "25";
const DEFAULT_LIST_START: &str = "0";
const GUIDANCE: &str = "Use the exact template and raw path_parameters; the client encodes each identifier as one URL segment. change_id: positive change number or I plus 40 hex digits; revision_id: current, positive patch number or 4..40 hex commit ID (no change edits). project_name/file_id may contain slash-separated names and Unicode; empty/dot/traversal/control/percent/backslash/query/fragment components and reserved action components are rejected. /COMMIT_MSG and /MERGE_LIST are supported file IDs. Lists default to n=25 and S=0 within wrapper bounds n=1..200 and S=0..4294967295; change search also requires nonempty q. No repeated query keys or o expansions. One page per call; preserve _more_changes/_more_projects in data and choose the next S explicitly. Branch header-only pagination tokens are not supported; use n/S and verify compatibility with your Gerrit version (upstream branch skip documentation is inconsistent). Never follow returned links. Live deployment compatibility has not been tested.";

struct Endpoint {
    path: &'static str,
    category: &'static str,
    summary: &'static str,
    query: &'static [&'static str],
    list: bool,
    reference: &'static str,
}

const ENDPOINTS: &[Endpoint] = &[
    Endpoint {
        path: "/config/server/version",
        category: "server",
        summary: "Read the Gerrit version string",
        query: &[],
        list: false,
        reference: "rest-api-config.html#get-version",
    },
    Endpoint {
        path: "/changes/",
        category: "changes",
        summary: "Search changes with narrow q and bounded n/S pagination (defaults n=25, S=0)",
        query: &["q", "n", "S"],
        list: true,
        reference: "rest-api-changes.html#list-changes",
    },
    Endpoint {
        path: "/changes/{change_id}/detail",
        category: "changes",
        summary: "Read change details, labels, reviewers and messages",
        query: &[],
        list: false,
        reference: "rest-api-changes.html#get-change-detail",
    },
    Endpoint {
        path: "/changes/{change_id}/messages",
        category: "reviews",
        summary: "Read review messages",
        query: &[],
        list: false,
        reference: "rest-api-changes.html#list-change-messages",
    },
    Endpoint {
        path: "/changes/{change_id}/comments",
        category: "reviews",
        summary: "Read published comments across revisions; no drafts",
        query: &[],
        list: false,
        reference: "rest-api-changes.html#list-change-comments",
    },
    Endpoint {
        path: "/changes/{change_id}/revisions/{revision_id}/files/",
        category: "files",
        summary: "List changed files in a patch set",
        query: &[],
        list: false,
        reference: "rest-api-changes.html#list-files",
    },
    Endpoint {
        path: "/changes/{change_id}/revisions/{revision_id}/files/{file_id}/diff",
        category: "files",
        summary: "Read a structured file diff; not a patch download",
        query: &["whitespace", "base", "parent"],
        list: false,
        reference: "rest-api-changes.html#get-diff",
    },
    Endpoint {
        path: "/projects/",
        category: "projects",
        summary: "Discover visible projects with optional prefix or substring filtering",
        query: &["n", "S", "p", "m"],
        list: true,
        reference: "rest-api-projects.html#list-projects",
    },
    Endpoint {
        path: "/projects/{project_name}/branches/",
        category: "projects",
        summary: "List project branches with optional substring filtering",
        query: &["n", "S", "m"],
        list: true,
        reference: "rest-api-projects.html#list-branches",
    },
];

fn path_param(name: String) -> cmd_mcp::RestEndpointParam {
    let description = match name.as_str() {
        "change_id" => "Positive numeric change ID or I plus 40 hex digits",
        "revision_id" => {
            "\"current\", positive patch set number, or 4..40 hex commit ID (no change edits)"
        }
        "file_id" => "Relative file path (slash-separated), \"/COMMIT_MSG\", or \"/MERGE_LIST\"",
        "project_name" => "Raw project name (may contain slashes; do not percent-encode)",
        _ => "Raw URL path parameter",
    };
    cmd_mcp::RestEndpointParam::string(name, true, description)
}

fn query_param(endpoint: &Endpoint, name: &str) -> cmd_mcp::RestEndpointParam {
    match name {
        "q" => cmd_mcp::RestEndpointParam::string(
            name,
            endpoint.path == "/changes/",
            "Nonempty, narrowly scoped Gerrit change search query",
        ),
        "n" => cmd_mcp::RestEndpointParam::integer(
            name,
            false,
            "Maximum results per page (1..=200, default 25)",
            Some(1),
            Some(200),
            Some(25),
        ),
        "S" => cmd_mcp::RestEndpointParam::integer(
            name,
            false,
            "Number of results to skip (0..=4294967295, default 0)",
            Some(0),
            Some(i64::from(u32::MAX)),
            Some(0),
        ),
        "p" => cmd_mcp::RestEndpointParam::string(name, false, "Project name prefix filter"),
        "m" => cmd_mcp::RestEndpointParam::string(name, false, "Case-insensitive substring filter"),
        "whitespace" => cmd_mcp::RestEndpointParam::string_enum(
            name,
            false,
            "Diff whitespace handling mode",
            &[
                "IGNORE_NONE",
                "IGNORE_TRAILING",
                "IGNORE_LEADING_AND_TRAILING",
                "IGNORE_ALL",
            ],
        ),
        "base" => cmd_mcp::RestEndpointParam::integer(
            name,
            false,
            "Positive base patch set number to diff against (mutually exclusive with parent)",
            Some(1),
            Some(i64::from(u32::MAX)),
            None,
        ),
        "parent" => cmd_mcp::RestEndpointParam::integer(
            name,
            false,
            "Positive 1-based parent number for merge diffs (mutually exclusive with base)",
            Some(1),
            Some(i64::from(u32::MAX)),
            None,
        ),
        _ => cmd_mcp::RestEndpointParam::string(name, false, "Query parameter"),
    }
}

pub(crate) fn rest_tool_registry() -> cmd_mcp::RestToolRegistry {
    let specs = ENDPOINTS
        .iter()
        .map(|endpoint| cmd_mcp::RestEndpointToolSpec {
            path_template: endpoint.path.to_string(),
            operation_id: None,
            description: endpoint.summary.to_string(),
            path_params: cmd_mcp::extract_path_params(endpoint.path)
                .into_iter()
                .map(path_param)
                .collect(),
            query_params: endpoint
                .query
                .iter()
                .map(|name| query_param(endpoint, name))
                .collect(),
            strip_prefixes: &["/"],
        })
        .collect();
    cmd_mcp::RestToolRegistry::build("gerrit", specs)
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    search: Option<String>,
    category: Option<String>,
    /// Exact template alone, including placeholders.
    path: Option<String>,
    offset: Option<usize>,
    /// Default 20, range 1..50.
    limit: Option<usize>,
}

fn number(value: &str, min: u64, max: u64) -> bool {
    !value.is_empty()
        && value.bytes().all(|b| b.is_ascii_digit())
        && value.parse::<u64>().is_ok_and(|n| (min..=max).contains(&n))
}

fn safe_name(value: &str) -> bool {
    let actions = [
        "submit", "abandon", "restore", "rebase", "revert", "review", "delete", "access", "config",
        "password", "token", "tokens", "sshkeys", "plugins",
    ];
    !value.is_empty()
        && value.len() <= 2048
        && !value.chars().any(|c| c.is_control() || "%\\?#".contains(c))
        && value.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && !actions.iter().any(|a| part.eq_ignore_ascii_case(a))
        })
}

fn apply_list_pagination(query: &mut BTreeMap<String, String>) -> Result<(), String> {
    let n_valid = match query.get("n") {
        Some(v) => number(v, 1, 200),
        None => {
            query.insert("n".into(), DEFAULT_LIST_LIMIT.into());
            true
        }
    };
    let s_valid = match query.get("S") {
        Some(v) => number(v, 0, u32::MAX as u64),
        None => {
            query.insert("S".into(), DEFAULT_LIST_START.into());
            true
        }
    };
    if !n_valid || !s_valid {
        return Err(
            "List reads require n=1..200 and S=0..4294967295 (wrapper bounds; defaults n=25, S=0)"
                .into(),
        );
    }
    Ok(())
}

/// Returns unencoded URL segments and effective query parameters after authorizing the request.
pub(crate) fn authorize_get(
    path: &str,
    params: &BTreeMap<String, String>,
    query: &BTreeMap<String, String>,
) -> Result<(Vec<String>, BTreeMap<String, String>), String> {
    let e = ENDPOINTS
        .iter()
        .find(|e| e.path == path)
        .ok_or("Only exact catalog GET templates are allowed; put raw IDs in path_parameters")?;
    let required: Vec<_> = path
        .split('/')
        .filter_map(|s| s.strip_prefix('{').and_then(|s| s.strip_suffix('}')))
        .collect();
    if params.len() != required.len() || required.iter().any(|key| !params.contains_key(*key)) {
        return Err("Supply exactly the path_parameters named by the template".into());
    }
    for (key, value) in params {
        let valid = match key.as_str() {
            "change_id" => {
                number(value, 1, u32::MAX as u64)
                    || (value.len() == 41
                        && value.starts_with('I')
                        && value[1..].bytes().all(|b| b.is_ascii_hexdigit()))
            }
            "revision_id" => {
                value == "current"
                    || if value.bytes().all(|b| b.is_ascii_digit()) {
                        number(value, 1, u32::MAX as u64)
                    } else {
                        (4..=40).contains(&value.len())
                            && value.bytes().all(|b| b.is_ascii_hexdigit())
                    }
            }
            "file_id" if matches!(value.as_str(), "/COMMIT_MSG" | "/MERGE_LIST") => true,
            "file_id" | "project_name" => safe_name(value),
            _ => false,
        };
        if !valid {
            return Err(
                "Invalid path parameter; consult the catalog identifier restrictions".into(),
            );
        }
    }
    if query.iter().any(|(key, value)| {
        !e.query.contains(&key.as_str())
            || value.len() > 8192
            || value.chars().any(char::is_control)
    }) {
        return Err("Unknown/oversized query parameter; consult the exact catalog template".into());
    }
    let mut effective_query = query.clone();
    if e.list {
        apply_list_pagination(&mut effective_query)?;
    }
    if path == "/changes/" && effective_query.get("q").is_none_or(|q| q.trim().is_empty()) {
        return Err("Change search requires a nonempty, narrowly scoped q".into());
    }
    if effective_query
        .iter()
        .any(|(k, v)| matches!(k.as_str(), "base" | "parent") && !number(v, 1, u32::MAX as u64))
        || effective_query.contains_key("base") && effective_query.contains_key("parent")
    {
        return Err(
            "base or parent must be a positive patch/parent number; do not combine them".into(),
        );
    }
    if effective_query.get("whitespace").is_some_and(|v| {
        ![
            "IGNORE_NONE",
            "IGNORE_TRAILING",
            "IGNORE_LEADING_AND_TRAILING",
            "IGNORE_ALL",
        ]
        .contains(&v.as_str())
    }) {
        return Err("Unsupported diff whitespace option".into());
    }
    Ok((
        path.strip_prefix('/')
            .unwrap()
            .split('/')
            .map(|s| {
                s.strip_prefix('{')
                    .and_then(|s| s.strip_suffix('}'))
                    .map_or_else(|| s.to_owned(), |key| params[key].clone())
            })
            .collect(),
        effective_query,
    ))
}

fn example(e: &Endpoint) -> Value {
    let mut params = BTreeMap::new();
    for (key, value) in [
        ("change_id", "123"),
        ("revision_id", "current"),
        ("file_id", "src/main.rs"),
        ("project_name", "org/repo"),
    ] {
        if e.path.contains(&format!("{{{key}}}")) {
            params.insert(key, value);
        }
    }
    let mut value = json!({"path":e.path});
    if !params.is_empty() {
        value["path_parameters"] = json!(params);
    }
    if e.list {
        value["query"] = json!({"n":"25", "S":"0"});
        if e.path == "/changes/" {
            value["query"]["q"] = json!("status:open project:org/repo");
        }
    }
    value
}

pub(crate) fn respond(request: Request) -> Result<Value, String> {
    if let Some(path) = request.path {
        if request.search.is_some()
            || request.category.is_some()
            || request.offset.is_some()
            || request.limit.is_some()
        {
            return Err("Use exact path alone, or search/category with offset/limit".into());
        }
        let e = ENDPOINTS
            .iter()
            .find(|e| e.path == path)
            .ok_or("Unknown endpoint template")?;
        return Ok(
            json!({"source":SOURCE,"reference_kind":REFERENCE,"endpoint":{"path":e.path,"method":"GET","category":e.category,"summary":e.summary,"query_parameters":e.query,"reference":format!("https://gerrit-review.googlesource.com/Documentation/{}",e.reference),"example":example(e)},"guidance":GUIDANCE}),
        );
    }
    if request.search.is_none()
        && request.category.is_none()
        && request.offset.is_none()
        && request.limit.is_none()
    {
        return Ok(
            json!({"source":SOURCE,"reference_kind":REFERENCE,"endpoint_count":ENDPOINTS.len(),"categories":CATEGORIES,"security":"Exact GET route/query allowlist, fixed HTTPS origin and startup Basic auth via /a/. No writes, plugins, caller credentials/headers/body/method, redirects, proxies or downloads. Verified TLS. Loopback MCP HTTP is unauthenticated; local clients share credentials.","usage":[{"category":"files","limit":2},{"search":"comments"},{"path":"/changes/"}],"get_example":{"path":"/config/server/version"},"guidance":GUIDANCE,"limits":"64 MiB raw/rendered results; explicit incomplete redacted errors on overflow. Deadline default 300 seconds, range 1..1800. No automatic pagination or link fetching."}),
        );
    }
    let limit = request.limit.unwrap_or(20);
    let category = request.category.map(|value| value.to_ascii_lowercase());
    if !(1..=50).contains(&limit)
        || request.search.as_ref().is_some_and(|s| s.len() > 256)
        || category
            .as_ref()
            .is_some_and(|c| !CATEGORIES.contains(&c.as_str()))
    {
        return Err(
            "Invalid category/search/limit; limit must be 1..50 and search at most 256 bytes"
                .into(),
        );
    }
    let search = request.search.unwrap_or_default().to_lowercase();
    let entries: Vec<_> = ENDPOINTS
        .iter()
        .filter(|e| {
            category.as_ref().is_none_or(|c| c == e.category)
                && format!("{} {} {}", e.path, e.category, e.summary)
                    .to_lowercase()
                    .contains(&search)
        })
        .collect();
    let offset = request.offset.unwrap_or(0);
    if offset > entries.len() {
        return Err("offset exceeds matching endpoint count".into());
    }
    let page: Vec<_> = entries
        .iter()
        .skip(offset)
        .take(limit)
        .map(|e| json!({"path":e.path,"category":e.category,"summary":e.summary}))
        .collect();
    let next = offset + page.len();
    Ok(
        json!({"source":SOURCE,"total":entries.len(),"offset":offset,"endpoints":page,"next_offset":if next < entries.len() { Some(next) } else { None }}),
    )
}
