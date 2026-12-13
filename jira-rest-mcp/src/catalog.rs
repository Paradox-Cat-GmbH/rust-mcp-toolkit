//! Runtime OpenAPI metadata and read-only route policy.
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    io::{self, Write},
    sync::OnceLock,
};

const SOURCE: &str = "startup-configured OpenAPI document";
const VERSION_KIND: &str = "Configured OpenAPI info.version metadata only, not live version discovery or an API support promise. Execution is limited to documented GETs and the safety denylist; use GET /rest/api/2/serverInfo for the live Jira version/build.";
const MAX_PATHS: usize = 8192;
const MAX_PARAMETERS: usize = 256;
const MAX_PARAMETER_NAME_BYTES: usize = 256;
const MAX_VERSION_BYTES: usize = 128;
const MAX_EXPANDED_METADATA_BYTES: usize = 8 * 1024 * 1024;

struct Catalog {
    document: Value,
    version: String,
    entries: Vec<Entry>,
    routes: crate::policy::Routes,
    guidance: Value,
}

struct Entry {
    source_path: String,
    path: String,
    category: String,
    summary: String,
}

#[derive(Serialize)]
struct Example {
    path: String,
    query: BTreeMap<String, String>,
}

#[derive(Serialize)]
struct Endpoint<'a> {
    path: &'a str,
    category: &'a str,
    summary: &'a str,
    description: Option<&'a Value>,
    parameters: Vec<&'a Value>,
    experimental: bool,
    deprecated: bool,
    warnings: Vec<String>,
    jira_get_supported: bool,
    blocked_reason: Option<&'static str>,
    example: Example,
    example_guidance: &'static str,
    pagination: &'static str,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    /// Case-insensitive substring over endpoint path, category and summary.
    search: Option<String>,
    /// Exact category from the overview.
    category: Option<String>,
    /// Exact endpoint template, including braces for path parameters.
    path: Option<String>,
    /// Zero-based offset into filtered summaries.
    offset: Option<usize>,
    /// Summary page size: default 20, maximum 50.
    limit: Option<usize>,
}

static CATALOG: OnceLock<Catalog> = OnceLock::new();

pub(crate) fn validate_document(bytes: &[u8]) -> anyhow::Result<()> {
    Catalog::from_bytes(bytes)
        .map(|_| ())
        .map_err(anyhow::Error::msg)
}

pub(crate) fn initialize(bytes: &[u8]) -> anyhow::Result<()> {
    let catalog = Catalog::from_bytes(bytes).map_err(anyhow::Error::msg)?;
    CATALOG
        .set(catalog)
        .map_err(|_| anyhow::anyhow!("OpenAPI catalog is already initialized"))
}

pub(crate) fn authorize_get(path: &str, query: &BTreeMap<String, String>) -> Result<(), String> {
    let catalog = CATALOG.get().ok_or("--openapi-url is required")?;
    crate::policy::authorize_get(&catalog.routes, path, query)
}

pub(crate) fn rest_tools(bytes: &[u8]) -> anyhow::Result<cmd_mcp::RestToolRegistry> {
    let catalog = Catalog::from_bytes(bytes).map_err(anyhow::Error::msg)?;
    let mut specs = Vec::new();
    for entry in &catalog.entries {
        if !crate::policy::safe_template(&entry.path)
            || !crate::policy::endpoint_status(&entry.path).0
        {
            continue;
        }
        let item = &catalog.document["paths"][&entry.source_path];
        let operation = &item["get"];
        let parameters =
            merged_parameters(&catalog.document, item, operation).map_err(anyhow::Error::msg)?;
        let make_param = |parameter: &Value| cmd_mcp::RestEndpointParam {
            name: parameter["name"].as_str().unwrap_or_default().to_owned(),
            description: parameter["description"]
                .as_str()
                .map(|s| s.chars().take(512).collect()),
            required: parameter["required"].as_bool().unwrap_or(false),
            schema: parameter["schema"].as_object().cloned(),
        };
        let mut path_params = Vec::new();
        for name in cmd_mcp::extract_path_params(&entry.path) {
            path_params.push(
                parameters
                    .iter()
                    .find(|p| p["in"] == "path" && p["name"] == name)
                    .map(|p| make_param(p))
                    .unwrap_or(cmd_mcp::RestEndpointParam {
                        name,
                        description: None,
                        required: true,
                        schema: None,
                    }),
            );
        }
        let query_params = parameters
            .iter()
            .filter(|p| p["in"] == "query")
            .map(|p| make_param(p))
            .collect();
        let description = operation["summary"]
            .as_str()
            .or_else(|| operation["description"].as_str())
            .unwrap_or("Read a Jira REST endpoint")
            .chars()
            .take(512)
            .collect();
        let mut spec = cmd_mcp::RestEndpointToolSpec {
            path_template: entry.path.clone(),
            operation_id: operation["operationId"].as_str().map(str::to_owned),
            description,
            path_params,
            query_params,
            strip_prefixes: &["/rest/api/2/", "/rest/api/3/", "/rest/agile/1.0/", "/rest/"],
        };
        let generated = cmd_mcp::RestToolRegistry::build("jira", vec![spec.clone()]);
        let name = &generated.list_tools()[0].name;
        if matches!(
            name.as_ref(),
            "jira_command"
                | "jira_catalog"
                | "jira_get"
                | "jira_jql_watch"
                | "jira_download_attachment"
                | "jira_assign_self"
        ) {
            spec.operation_id = Some(format!("read_{}", name));
        }
        specs.push(spec);
    }
    Ok(cmd_mcp::RestToolRegistry::build("jira", specs))
}

impl Catalog {
    fn from_bytes(bytes: &[u8]) -> Result<Self, &'static str> {
        if bytes.len() > crate::openapi::DOCUMENT_LIMIT {
            return Err("OpenAPI document exceeds the 8 MiB limit");
        }
        let document: Value =
            serde_json::from_slice(bytes).map_err(|_| "OpenAPI document is not valid JSON")?;
        if !document.is_object() {
            return Err("OpenAPI document root must be an object");
        }
        if !document
            .get("openapi")
            .and_then(Value::as_str)
            .is_some_and(is_openapi_3)
        {
            return Err("OpenAPI document must declare a supported 3.x version");
        }
        let info = document
            .get("info")
            .and_then(Value::as_object)
            .ok_or("OpenAPI document is missing an info object")?;
        let version = info
            .get("version")
            .and_then(Value::as_str)
            .filter(|value| {
                !value.trim().is_empty()
                    && value.len() <= MAX_VERSION_BYTES
                    && !value.chars().any(char::is_control)
            })
            .ok_or("OpenAPI document is missing a bounded info.version string")?
            .to_owned();
        let paths = document
            .get("paths")
            .and_then(Value::as_object)
            .ok_or("OpenAPI document is missing an object-valued paths field")?;
        if paths.is_empty() || paths.len() > MAX_PATHS {
            return Err("OpenAPI document has an empty or oversized paths object");
        }

        let mut seen = HashSet::with_capacity(paths.len());
        let mut entries = Vec::new();
        let mut routes = BTreeMap::new();
        for (source_path, item) in paths {
            if source_path.is_empty()
                || source_path.len() > 2048
                || !source_path.starts_with('/')
                || source_path
                    .chars()
                    .any(|character| matches!(character, '?' | '#'))
                || source_path.chars().any(char::is_control)
                || !item.is_object()
            {
                return Err("OpenAPI paths contain an invalid path item");
            }
            let path = normalize_path(source_path);
            if !seen.insert(path.clone()) {
                return Err("OpenAPI document contains duplicate normalized paths");
            }
            let Some(operation) = item.get("get") else {
                routes.insert(path, None);
                continue;
            };
            let Some(operation) = operation.as_object() else {
                return Err("OpenAPI document contains a malformed reviewed GET operation");
            };
            let parameters = merged_parameters(&document, item, &item["get"])?;
            let queries = parameters
                .iter()
                .filter(|p| p["in"] == "query")
                .filter_map(|p| p["name"].as_str().map(str::to_owned))
                .collect();
            routes.insert(path.clone(), Some(queries));
            let category = item
                .get("get")
                .and_then(|value| value.get("tags"))
                .and_then(Value::as_array)
                .and_then(|tags| tags.first())
                .and_then(Value::as_str)
                .unwrap_or("other");
            let summary = operation
                .get("summary")
                .and_then(Value::as_str)
                .or_else(|| operation.get("operationId").and_then(Value::as_str))
                .unwrap_or("GET endpoint");
            entries.push(Entry {
                source_path: source_path.clone(),
                path,
                category: category.chars().take(256).collect(),
                summary: summary.chars().take(256).collect(),
            });
        }
        entries.sort_by(|left, right| left.path.cmp(&right.path));
        validate_expanded_metadata(&document, &entries)?;

        Ok(Self {
            document,
            version,
            entries,
            routes,
            guidance: serde_json::from_str(include_str!("../catalog/guidance.json"))
                .expect("bundled authored guidance"),
        })
    }
}

fn is_openapi_3(version: &str) -> bool {
    let mut parts = version.split('.');
    parts.next() == Some("3")
        && parts
            .next()
            .is_some_and(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        && parts
            .next()
            .is_some_and(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        && parts.next().is_none()
}

fn normalize_path(path: &str) -> String {
    if path.starts_with("/api/2/") {
        format!("/rest{path}")
    } else {
        path.to_owned()
    }
}

fn resolve_parameter<'a>(
    document: &'a Value,
    parameter: &'a Value,
) -> Result<&'a Value, &'static str> {
    let Some(object) = parameter.as_object() else {
        return Err("OpenAPI document contains a malformed parameter");
    };
    let Some(reference) = object.get("$ref") else {
        return Ok(parameter);
    };
    let Some(reference) = reference.as_str() else {
        return Err("OpenAPI document contains an invalid parameter reference");
    };
    let Some(pointer) = reference
        .strip_prefix('#')
        .filter(|pointer| pointer.starts_with('/'))
    else {
        return Err("OpenAPI parameter references must be local and non-recursive");
    };
    let target = document
        .pointer(pointer)
        .ok_or("OpenAPI document contains an unresolved parameter reference")?;
    if !target.is_object() || target.get("$ref").is_some() {
        return Err("OpenAPI parameter references must resolve directly to an object");
    }
    Ok(target)
}

fn merged_parameters<'a>(
    document: &'a Value,
    path_item: &'a Value,
    operation: &'a Value,
) -> Result<Vec<&'a Value>, &'static str> {
    let mut parameters: Vec<&Value> = Vec::new();
    for owner in [path_item, operation] {
        let Some(value) = owner.get("parameters") else {
            continue;
        };
        let values = value
            .as_array()
            .ok_or("OpenAPI parameter lists must be arrays")?;
        if values.len() > MAX_PARAMETERS {
            return Err("OpenAPI operation has too many parameters");
        }
        for raw_parameter in values {
            let parameter = resolve_parameter(document, raw_parameter)?;
            let name = parameter
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| {
                    !name.is_empty()
                        && name.len() <= MAX_PARAMETER_NAME_BYTES
                        && !name.chars().any(char::is_control)
                })
                .ok_or("OpenAPI parameter has a missing or oversized name")?;
            let location = parameter
                .get("in")
                .and_then(Value::as_str)
                .filter(|location| matches!(*location, "path" | "query" | "header" | "cookie"))
                .ok_or("OpenAPI parameter has an invalid location")?;
            if let Some(index) = parameters.iter().position(|old| {
                old.get("name").and_then(Value::as_str) == Some(name)
                    && old.get("in").and_then(Value::as_str) == Some(location)
            }) {
                parameters[index] = parameter;
            } else {
                if parameters.len() == MAX_PARAMETERS {
                    return Err("OpenAPI operation has too many parameters");
                }
                parameters.push(parameter);
            }
        }
    }
    Ok(parameters)
}

fn endpoint<'a>(document: &'a Value, entry: &'a Entry) -> Result<Endpoint<'a>, &'static str> {
    let path_item = document
        .get("paths")
        .and_then(|paths| paths.get(&entry.source_path))
        .ok_or("OpenAPI catalog path disappeared during validation")?;
    let operation_value = path_item
        .get("get")
        .filter(|value| value.is_object())
        .ok_or("OpenAPI catalog operation disappeared during validation")?;
    let operation = operation_value
        .as_object()
        .ok_or("OpenAPI catalog operation disappeared during validation")?;
    let parameters = merged_parameters(document, path_item, operation_value)?;

    let mut example_path = entry.path.clone();
    let mut query = BTreeMap::new();
    let mut warnings = Vec::new();
    for parameter in &parameters {
        let name = parameter
            .get("name")
            .and_then(Value::as_str)
            .ok_or("OpenAPI parameter has a missing name")?;
        match parameter.get("in").and_then(Value::as_str) {
            Some("path") => {
                let placeholder = format!("{{{name}}}");
                if !entry.path.contains(&placeholder) {
                    warnings.push(format!("OpenAPI inconsistency: {name} is declared as a path parameter but has no placeholder. Confirm the instance's parameter location; this catalog does not silently correct the source."));
                }
                example_path = example_path.replace(&placeholder, &format!("<{name}>"));
            }
            Some("query") => {
                let example = if name == "updateHistory" || name == "flush" {
                    "false".to_owned()
                } else {
                    format!("<{name}>")
                };
                query.insert(name.to_owned(), example);
            }
            Some("header") => warnings.push(format!(
                "OpenAPI documents header {name}; jira_get does not accept caller-supplied headers."
            )),
            _ => {}
        }
    }
    if entry.path == "/rest/api/2/screens" {
        warnings.push("OpenAPI inconsistency: the GET summary describes listing screens, but its description/responses describe adding a field. Confirm behavior against the instance; no correction is inferred.".into());
    }
    let experimental = operation
        .get("x-experimental")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if experimental {
        warnings.push("Experimental API: the source document may require X-ExperimentalApi: true. jira_get does not send this opt-in header; this documented endpoint may be rejected by your Jira instance.".into());
    }
    let (mut jira_get_supported, mut blocked_reason) = crate::policy::endpoint_status(&entry.path);
    if !crate::policy::safe_template(&entry.path) {
        jira_get_supported = false;
        blocked_reason = Some("Only safe unencoded path templates beneath /rest/ are callable.");
    }
    Ok(Endpoint {
        path: &entry.path,
        category: &entry.category,
        summary: &entry.summary,
        description: operation.get("description"),
        parameters,
        experimental,
        deprecated: operation
            .get("deprecated")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        warnings,
        jira_get_supported,
        blocked_reason,
        example: Example {
            path: example_path,
            query,
        },
        example_guidance: "Replace <placeholders> with real values. Query placeholders enumerate only policy-permitted documented options, not required defaults; omit unused optional parameters. Parameter schemas/descriptions are the authority.",
        pagination: "Use only this endpoint's documented pagination parameters. GET does not auto-page. Each response is complete up to 64 MiB; overflow is an explicit incomplete error containing a redacted tail.",
    })
}

struct CountingWriter {
    bytes: usize,
}

impl Write for CountingWriter {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let Some(bytes) = self.bytes.checked_add(buffer.len()) else {
            return Err(io::Error::other("catalog metadata limit"));
        };
        if bytes > MAX_EXPANDED_METADATA_BYTES {
            return Err(io::Error::other("catalog metadata limit"));
        }
        self.bytes = bytes;
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn validate_expanded_metadata(document: &Value, entries: &[Entry]) -> Result<(), &'static str> {
    let mut writer = CountingWriter { bytes: 0 };
    for entry in entries {
        let projection = endpoint(document, entry)?;
        serde_json::to_writer(&mut writer, &projection)
            .map_err(|_| "Expanded OpenAPI metadata exceeds the 8 MiB limit")?;
    }
    Ok(())
}

pub(crate) fn respond(request: Request) -> Value {
    let Some(catalog) = CATALOG.get() else {
        return json!({"error":"Configured OpenAPI catalog is unavailable"});
    };
    let entries = &catalog.entries;
    if entries.is_empty() {
        return json!({"error":"Configured catalog contains no reviewed Jira GET operations"});
    }
    if request.path.is_some()
        && (request.search.is_some()
            || request.category.is_some()
            || request.offset.is_some()
            || request.limit.is_some())
    {
        return json!({"error":"Use exact path alone, or search/category with pagination"});
    }
    if let Some(path) = request.path {
        match entries.iter().find(|entry| entry.path == path) {
            Some(entry) => match endpoint(&catalog.document, entry).and_then(|projection| {
                serde_json::to_value(projection)
                    .map_err(|_| "Could not serialize bounded OpenAPI endpoint metadata")
            }) {
                Ok(endpoint) => json!({"version":&catalog.version,"version_kind":VERSION_KIND,
                    "method":"GET","endpoint":endpoint,
                    "guidance":catalog.guidance.get(&path),"source":SOURCE,
                    "usage":"Check jira_get_supported before calling. Only policy-permitted query parameters are accepted; unknown and write-only routes fail closed. Replace placeholders; path segments accept ASCII letters/digits/dot/underscore/hyphen only, not encoded values. Use IDs where names need other characters. Jira permissions apply. updateHistory and flush must be omitted or false. Caller/experimental opt-in headers are unsupported."}),
                Err(message) => json!({"error":message}),
            },
            None => {
                json!({"error":"Unknown endpoint template; search jira_catalog for its exact path"})
            }
        }
    } else if request.search.is_none()
        && request.category.is_none()
        && request.offset.is_none()
        && request.limit.is_none()
    {
        let mut categories: Vec<_> = entries
            .iter()
            .map(|entry| entry.category.as_str())
            .collect();
        categories.sort();
        categories.dedup();
        json!({"version":&catalog.version,
            "source":SOURCE,"scope":"Configured OpenAPI info.version and endpoint details are metadata only, not live version discovery or an API support promise. Documented GET routes under /rest/ are subject to the safety denylist; live permission discovery is excluded.",
            "endpoint_count":entries.len(),"categories":categories,
            "callable_endpoint_count":entries.iter().filter(|entry| crate::policy::safe_template(&entry.path) && crate::policy::endpoint_status(&entry.path).0).count(),
            "security":"Fixed startup HTTPS Jira origin; Bearer token from JIRA_API_TOKEN, never tool arguments. GET only, no redirects.",
            "catalog_usage":[{"search":"attachment"},{"category":"issue","limit":10},{"path":"/rest/api/2/issue/{issueIdOrKey}"}],
            "get_example":{"path":"/rest/api/2/issue/TEST-123","query":{"fields":"summary,status"}},
            "response_selection":"For issue GET/search explicitly request only needed query.fields; avoid broad expand. Issue GET defaults to *all, search to *navigable; neither omitting expand nor small pages replaces field selection. Identify issues before fetching details, reuse unchanged data, and bound search maxResults. Exact issue/search catalog entries give syntax, projections and count/completeness guidance.",
            "attachment_example":{"attachment_id":"12345","save_as":"requirements.pdf"},
            "downloads":"Unix: defaults to server startup cwd, pinned once; --download-root overrides it. Server cwd is not client/agent/repository cwd and is not transmitted by the client. New safe basename, no overwrite, max 25 MiB; returns absolute path and verified bytes. Never render/execute HTML or supply a content URL.",
            "query_guidance":"Request exact /rest/api/2/search for JQL examples, quoting/dates/ORDER BY, pagination, diagnostics and latest-comment workflow; /rest/api/2/issue/{issueIdOrKey}/comment for created/-created sorting; /rest/api/2/jql/autocompletedata for deployment function/field discovery.",
            "limitations":"Only documented GET templates and query names under /rest/ are callable. Email-template ZIP creation, ambiguous screens GET and mutation action paths are blocked. Experimental endpoints may need an unsupported opt-in header. updateHistory/flush must be omitted or false. Jira may still log requests or update internal read caches; the wrapper cannot control server internals. Downloads intentionally create local files. Instance availability is not guaranteed.",
            "pagination":"Use documented endpoint parameters (commonly startAt/maxResults). No automatic paging. Results are complete up to 64 MiB; overflow returns an explicit incomplete error and redacted tail."})
    } else {
        let limit = request.limit.unwrap_or(20);
        if !(1..=50).contains(&limit) || request.search.as_ref().is_some_and(|s| s.len() > 256) {
            return json!({"error":"limit must be 1..=50 and search at most 256 bytes"});
        }
        let search = request.search.unwrap_or_default().to_lowercase();
        let filtered: Vec<_> = entries
            .iter()
            .filter(|entry| {
                request
                    .category
                    .as_ref()
                    .is_none_or(|category| &entry.category == category)
                    && [
                        entry.path.as_str(),
                        entry.category.as_str(),
                        entry.summary.as_str(),
                    ]
                    .iter()
                    .any(|value| value.to_lowercase().contains(&search))
            })
            .collect();
        let offset = request.offset.unwrap_or(0);
        if offset > filtered.len() {
            return json!({"error":"offset exceeds filtered endpoint count"});
        }
        let page: Vec<_> = filtered.iter().skip(offset).take(limit).map(|entry| json!({"path":entry.path,"category":entry.category,"summary":entry.summary})).collect();
        json!({"version":&catalog.version,"total":filtered.len(),"offset":offset,"endpoints":page,
            "next_offset":(offset+page.len()<filtered.len()).then_some(offset+page.len())})
    }
}
