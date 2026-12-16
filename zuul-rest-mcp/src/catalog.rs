//! One curated table drives both offline discovery and network authorization.
use serde_json::{Value, json};
use std::collections::BTreeMap;

const SOURCE: &str = "https://zuul-ci.org/docs/zuul/14.3.0/rest-api.html";
const HISTORY: &[&str] = &[
    "project",
    "pipeline",
    "change",
    "branch",
    "patchset",
    "ref",
    "newrev",
    "uuid",
    "result",
    "complete",
    "limit",
    "skip",
    "idx_min",
    "idx_max",
    "exclude_result",
];
const BUILDS: &[&str] = &[
    "project",
    "pipeline",
    "change",
    "branch",
    "patchset",
    "ref",
    "newrev",
    "uuid",
    "result",
    "complete",
    "limit",
    "skip",
    "idx_min",
    "idx_max",
    "exclude_result",
    "job_name",
    "voting",
    "nodeset",
    "final",
    "held",
];
const CATEGORIES: &[&str] = &[
    "tenants",
    "projects",
    "jobs",
    "status",
    "builds",
    "buildsets",
];
// Some upstream administrative actions have been documented as GET. Also block
// these segments inside greedy project names so suffix routes cannot win routing.
const ACTIONS: &[&str] = &[
    "dequeue",
    "enqueue",
    "enqueue_ref",
    "promote",
    "autohold",
    "autohold_list",
    "autohold_delete",
];

struct Endpoint {
    path: &'static str,
    category: &'static str,
    summary: &'static str,
    query: &'static [&'static str],
}
const ENDPOINTS: &[Endpoint] = &[
    Endpoint {
        path: "/api/tenants",
        category: "tenants",
        summary: "Discover tenant names",
        query: &[],
    },
    Endpoint {
        path: "/api/tenant/{tenant}/projects",
        category: "projects",
        summary: "List tenant projects",
        query: &[],
    },
    Endpoint {
        path: "/api/tenant/{tenant}/project/{project}",
        category: "projects",
        summary: "Read project configuration; project may contain slash-separated namespaces",
        query: &[],
    },
    Endpoint {
        path: "/api/tenant/{tenant}/jobs",
        category: "jobs",
        summary: "List tenant jobs",
        query: &[],
    },
    Endpoint {
        path: "/api/tenant/{tenant}/job/{job}",
        category: "jobs",
        summary: "Read job variants",
        query: &[],
    },
    Endpoint {
        path: "/api/tenant/{tenant}/status",
        category: "status",
        summary: "Read pipeline status; upstream format is undocumented and subject to change",
        query: &[],
    },
    Endpoint {
        path: "/api/tenant/{tenant}/builds",
        category: "builds",
        summary: "Filter build history with explicit limit/skip",
        query: BUILDS,
    },
    Endpoint {
        path: "/api/tenant/{tenant}/build/{uuid}",
        category: "builds",
        summary: "Read a build; log/artifact links are data only",
        query: &[],
    },
    Endpoint {
        path: "/api/tenant/{tenant}/buildsets",
        category: "buildsets",
        summary: "Filter buildset history with explicit limit/skip",
        query: HISTORY,
    },
    Endpoint {
        path: "/api/tenant/{tenant}/buildset/{uuid}",
        category: "buildsets",
        summary: "Read buildset builds/events",
        query: &[],
    },
];

fn path_param(name: String) -> cmd_mcp::RestEndpointParam {
    let description = match name.as_str() {
        "tenant" => "Zuul tenant name",
        "project" => "Project name (may include slash-separated namespaces)",
        "job" => "Zuul job name",
        "uuid" => "Build or buildset UUID",
        _ => "Path parameter",
    };
    cmd_mcp::RestEndpointParam::string(name, true, description)
}

fn query_param(name: &str) -> cmd_mcp::RestEndpointParam {
    match name {
        "limit" => cmd_mcp::RestEndpointParam::integer(
            name,
            false,
            "Maximum results to return (1..=200)",
            Some(1),
            Some(200),
            None,
        ),
        "skip" => cmd_mcp::RestEndpointParam::integer(
            name,
            false,
            "Number of results to skip (0..=4294967295)",
            Some(0),
            Some(i64::from(u32::MAX)),
            None,
        ),
        "idx_min" => cmd_mcp::RestEndpointParam::integer(
            name,
            false,
            "Minimum index bound (0..=4294967295)",
            Some(0),
            Some(i64::from(u32::MAX)),
            None,
        ),
        "idx_max" => cmd_mcp::RestEndpointParam::integer(
            name,
            false,
            "Maximum index bound (0..=4294967295)",
            Some(0),
            Some(i64::from(u32::MAX)),
            None,
        ),
        "complete" => {
            cmd_mcp::RestEndpointParam::boolean(name, false, "Filter by completion status", None)
        }
        "final" => {
            cmd_mcp::RestEndpointParam::boolean(name, false, "Filter by final build status", None)
        }
        "held" => {
            cmd_mcp::RestEndpointParam::boolean(name, false, "Filter by autohold status", None)
        }
        "voting" => {
            cmd_mcp::RestEndpointParam::boolean(name, false, "Filter by job voting status", None)
        }
        "project" => cmd_mcp::RestEndpointParam::string(name, false, "Project name filter"),
        "pipeline" => cmd_mcp::RestEndpointParam::string(name, false, "Pipeline name filter"),
        "change" => cmd_mcp::RestEndpointParam::string(name, false, "Change identifier filter"),
        "branch" => cmd_mcp::RestEndpointParam::string(name, false, "Git branch name filter"),
        "patchset" => cmd_mcp::RestEndpointParam::string(name, false, "Patchset identifier filter"),
        "ref" => cmd_mcp::RestEndpointParam::string(name, false, "Git ref filter"),
        "newrev" => cmd_mcp::RestEndpointParam::string(name, false, "Target Git revision filter"),
        "uuid" => cmd_mcp::RestEndpointParam::string(name, false, "Build or buildset UUID filter"),
        "result" => {
            cmd_mcp::RestEndpointParam::string(name, false, "Result status filter (e.g. SUCCESS)")
        }
        "exclude_result" => {
            cmd_mcp::RestEndpointParam::string(name, false, "Result status to exclude")
        }
        "job_name" => cmd_mcp::RestEndpointParam::string(name, false, "Zuul job name filter"),
        "nodeset" => cmd_mcp::RestEndpointParam::string(name, false, "Nodeset name filter"),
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
                .map(|name| query_param(name))
                .collect(),
            strip_prefixes: &["/api/"],
        })
        .collect();
    cmd_mcp::RestToolRegistry::build("zuul", specs)
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    /// Case-insensitive substring over path/category/summary, at most 256 bytes.
    search: Option<String>,
    /// Exact category returned by overview.
    category: Option<String>,
    /// Exact template including placeholders, alone (not a concrete path).
    path: Option<String>,
    /// Zero-based offset into matching summaries.
    offset: Option<usize>,
    /// Default 20, range 1..=50.
    limit: Option<usize>,
}

fn matches(template: &str, path: &str) -> bool {
    let expected: Vec<_> = template.split('/').collect();
    let actual: Vec<_> = path.split('/').collect();
    let project = template.ends_with("/{project}");
    if (!project && expected.len() != actual.len()) || (project && actual.len() < expected.len()) {
        return false;
    }
    expected
        .iter()
        .zip(actual)
        .all(|(a, b)| a.starts_with('{') || *a == b)
}

pub(crate) fn authorize_get(path: &str, query: &BTreeMap<String, String>) -> Result<(), String> {
    if path.len() > 2048
        || !path.starts_with("/api/")
        || path.split('/').skip(1).any(|s| {
            s.is_empty()
                || s == "."
                || s == ".."
                || ACTIONS.iter().any(|a| s.eq_ignore_ascii_case(a))
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
    {
        return Err("Use an unencoded /api/ path; URLs, traversal, ambiguous encodings and administrative action segments are blocked".into());
    }
    let endpoint = ENDPOINTS
        .iter()
        .find(|e| matches(e.path, path))
        .ok_or("Read-only policy allows only catalogued safe GET routes")?;
    if query.len() > 24
        || query.iter().any(|(key, value)| {
            !endpoint.query.contains(&key.as_str())
                || value.len() > 8192
                || value.chars().any(char::is_control)
        })
    {
        return Err("Unknown/oversized query parameter; consult the exact catalog template".into());
    }
    for (key, value) in query {
        if matches!(key.as_str(), "limit" | "skip" | "idx_min" | "idx_max") {
            let number = (!value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()))
                .then(|| value.parse::<u64>().ok())
                .flatten();
            let valid = if key == "limit" {
                number.is_some_and(|n| (1..=200).contains(&n))
            } else {
                number.is_some_and(|n| n <= u32::MAX as u64)
            };
            if !valid {
                return Err("limit must be 1..200; skip/idx_min/idx_max must be nonnegative decimals at most 4294967295 (wrapper policy)".into());
            }
        }
    }
    Ok(())
}

fn example(e: &Endpoint) -> Value {
    let path = e
        .path
        .replace("{tenant}", "example")
        .replace("{project}", "org/repo")
        .replace("{job}", "example-job")
        .replace("{uuid}", "0123456789abcdef0123456789abcdef");
    if !e.query.is_empty() {
        json!({"path":path,"query":{"project":"org/repo","limit":"25","skip":"0"}})
    } else {
        json!({"path":path})
    }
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
            json!({"source":SOURCE,"reference_kind":"Curated upstream 14.3.0 subset, not live version/permission discovery",
            "endpoint":{"path":e.path,"method":"GET","category":e.category,"summary":e.summary,"query_parameters":e.query,"example":example(e)},
            "guidance":"Use unencoded ASCII names (letters, digits, dot, underscore, hyphen); only project names may contain slash-separated components. Empty/dot/traversal components, all percent encodings, and administrative action segments are blocked even within names. UUID is an opaque safe segment, not a validated UUID format. Narrow history with project/job/pipeline filters. limit 1..200; skip/idx_min/idx_max 0..4294967295 are wrapper bounds, not upstream limits. Other filter values are passed as strings. Query encoding is automatic. One remote page per call; never follow log_url, artifacts or other returned links. Status response format may change. Project slash routing depends on deployment/proxy compatibility; no live deployment compatibility claim."}),
        );
    }
    if request.search.is_none()
        && request.category.is_none()
        && request.offset.is_none()
        && request.limit.is_none()
    {
        return Ok(
            json!({"source":SOURCE,"reference_kind":"Curated upstream 14.3.0 subset, not live version/permission discovery",
            "endpoint_count":ENDPOINTS.len(),"categories":CATEGORIES,
            "security":"Safe route allowlist, not blanket GET access: administrative GETs including promote/dequeue are blocked. Fixed HTTPS origin; optional startup ZUUL_API_TOKEN Bearer auth. No caller credentials, writes, redirects, proxies, downloads or local file writes; verified TLS.",
            "usage":[{"category":"builds","limit":2},{"search":"status"},{"path":"/api/tenant/{tenant}/builds"}],
            "get_example":{"path":"/api/tenants"},
            "limits":"16 MiB raw/serialized responses; explicit redacted incomplete errors on overflow. No automatic pagination. Deadline default 300 seconds, range 1..1800. Use bounded history limit/skip. Status schema is unstable."}),
        );
    }
    let limit = request.limit.unwrap_or(20);
    if !(1..=50).contains(&limit)
        || request.search.as_ref().is_some_and(|s| s.len() > 256)
        || request
            .category
            .as_ref()
            .is_some_and(|c| !CATEGORIES.contains(&c.as_str()))
    {
        return Err(
            "Invalid category/search/limit; limit must be 1..50 and search at most 256 bytes"
                .into(),
        );
    }
    let search = request.search.unwrap_or_default().to_ascii_lowercase();
    let entries: Vec<_> = ENDPOINTS
        .iter()
        .filter(|e| {
            request.category.as_ref().is_none_or(|c| c == e.category)
                && format!("{} {} {}", e.path, e.category, e.summary)
                    .to_ascii_lowercase()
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
        json!({"source":SOURCE,"total":entries.len(),"offset":offset,"endpoints":page,
        "next_offset":if next < entries.len() {Some(next)} else {None}}),
    )
}
