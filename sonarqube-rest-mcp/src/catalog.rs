use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const ISSUE_SEARCH: &str = "/api/issues/search";
pub(crate) const ISSUE_SCOPE_ALIASES: &[&str] = &["components", "componentKeys"];

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Snapshot {
    routes: BTreeMap<String, Route>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Route {
    description: String,
    required: BTreeSet<String>,
    optional: BTreeSet<String>,
}

#[derive(Default)]
enum PresentValue {
    #[default]
    Missing,
    Present(Value),
}

impl<'de> Deserialize<'de> for PresentValue {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Value::deserialize(deserializer).map(Self::Present)
    }
}

impl PresentValue {
    fn public(&self) -> bool {
        matches!(self, Self::Missing | Self::Present(Value::Bool(false)))
    }

    fn valid_boolean(&self) -> bool {
        matches!(self, Self::Missing | Self::Present(Value::Bool(_)))
    }

    fn is_true(&self) -> bool {
        matches!(self, Self::Present(Value::Bool(true)))
    }

    fn is_false(&self) -> bool {
        matches!(self, Self::Present(Value::Bool(false)))
    }
}

#[derive(Deserialize)]
struct NativeCatalog {
    #[serde(rename = "webServices")]
    services: Vec<crate::JsonObject<NativeService>>,
}

#[derive(Deserialize)]
struct NativeService {
    path: String,
    #[serde(default)]
    internal: PresentValue,
    actions: Vec<crate::JsonObject<NativeAction>>,
}

#[derive(Deserialize)]
struct NativeAction {
    key: String,
    #[serde(default)]
    internal: PresentValue,
    #[serde(default)]
    post: PresentValue,
    #[serde(default)]
    params: Vec<crate::JsonObject<NativeParam>>,
    #[serde(default)]
    description: PresentValue,
}

#[derive(Deserialize)]
struct NativeParam {
    key: String,
    #[serde(default)]
    internal: PresentValue,
    #[serde(default)]
    required: PresentValue,
}

impl Snapshot {
    pub(crate) fn redact(&mut self, token: &str) {
        self.routes.retain(|path, route| {
            if path.contains(token)
                || route
                    .required
                    .iter()
                    .chain(&route.optional)
                    .any(|key| key.contains(token))
            {
                return false;
            }
            route.description = route.description.replace(token, "[REDACTED]");
            true
        });
    }
}

pub(crate) fn tool_registry(snapshot: &Snapshot) -> cmd_mcp::RestToolRegistry {
    let specs = snapshot
        .routes
        .iter()
        .map(|(path, route)| {
            let param = |name: &String, required| cmd_mcp::RestEndpointParam {
                name: name.clone(),
                description: None,
                required,
                schema: None,
            };
            cmd_mcp::RestEndpointToolSpec {
                path_template: path.clone(),
                operation_id: None,
                description: if route.description.trim().is_empty() {
                    path.clone()
                } else {
                    route.description.clone()
                },
                path_params: cmd_mcp::extract_path_params(path)
                    .iter()
                    .map(|name| param(name, true))
                    .collect(),
                query_params: route
                    .required
                    .iter()
                    .map(|name| param(name, true))
                    .chain(route.optional.iter().map(|name| param(name, false)))
                    .collect(),
                strip_prefixes: &["/api/"],
            }
        })
        .collect();
    cmd_mcp::RestToolRegistry::build("sonarqube", specs)
}

fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 256
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

fn parameter_key(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 256
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn unsafe_query(s: &str) -> bool {
    matches!(
        s.to_ascii_lowercase().as_str(),
        "force" | "execute" | "commit" | "dryrun" | "dry_run" | "flush" | "include_internals"
    )
}

fn safe_path(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("/api/") else {
        return false;
    };
    let parts: Vec<_> = rest.split('/').collect();
    if parts.len() < 2 || !parts.iter().all(|p| identifier(p)) {
        return false;
    }
    let action = parts
        .last()
        .expect("at least two segments")
        .to_ascii_lowercase()
        .replace('-', "_");
    const VERBS: &[&str] = &[
        "create",
        "update",
        "delete",
        "do_transition",
        "transition",
        "restart",
        "rotate",
        "submit",
        "add",
        "remove",
        "set",
        "unset",
        "reset",
        "enable",
        "disable",
        "activate",
        "deactivate",
        "assign",
        "unassign",
        "apply",
        "execute",
        "cancel",
        "stop",
        "start",
        "restore",
        "backup",
        "import",
        "upload",
        "install",
        "uninstall",
        "provision",
        "reindex",
        "generate",
        "revoke",
        "renew",
        "purge",
        "clear",
        "flush",
        "change",
        "edit",
        "copy",
        "move",
        "rename",
        "login",
        "logout",
        "merge",
        "bind",
        "unbind",
        "publish",
        "unpublish",
        "pause",
        "resume",
    ];
    let verb_action = action.strip_prefix("bulk_").unwrap_or(&action);
    !matches!(path, "/api/system/info" | "/api/system/logs")
        && !VERBS.iter().any(|verb| {
            verb_action == *verb
                || verb_action
                    .strip_prefix(verb)
                    .is_some_and(|s| s.starts_with('_'))
        })
}

pub(crate) fn preflight(path: &str, query: &BTreeMap<String, String>) -> Result<(), String> {
    if !safe_path(path)
        || query.iter().any(|(k, v)| {
            !parameter_key(k)
                || unsafe_query(k)
                || v.is_empty()
                || v.len() > 8192
                || v.chars().any(char::is_control)
        })
    {
        return Err("Invalid or disallowed path or query parameters".into());
    }
    if path == ISSUE_SEARCH {
        let scopes: Vec<_> = ISSUE_SCOPE_ALIASES
            .iter()
            .filter_map(|k| query.get(*k))
            .collect();
        if scopes.len() != 1
            || !scopes[0]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
        {
            return Err("Invalid project scope".into());
        }
    }
    Ok(())
}

pub(crate) fn authorize(
    snapshot: &Snapshot,
    path: &str,
    query: &BTreeMap<String, String>,
) -> Result<(), String> {
    preflight(path, query)?;
    let route = snapshot
        .routes
        .get(path)
        .ok_or("Unknown or disallowed path")?;
    if query
        .keys()
        .any(|k| !route.required.contains(k) && !route.optional.contains(k))
        || route.required.iter().any(|k| !query.contains_key(k))
        || path == ISSUE_SEARCH
            && query.contains_key("issueStatuses")
            && query.contains_key("statuses")
    {
        return Err("Invalid, missing, conflicting or disallowed query parameters".into());
    }
    Ok(())
}

pub(crate) fn project(bytes: &[u8]) -> anyhow::Result<Snapshot> {
    let crate::JsonObject(NativeCatalog { services }) = serde_json::from_slice(bytes)
        .map_err(|_| anyhow::anyhow!("Invalid native webServices document"))?;
    anyhow::ensure!(services.len() <= 8192, "Too many web services");
    let mut routes = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for crate::JsonObject(service) in services {
        let controller = &service.path;
        for crate::JsonObject(action) in service.actions {
            let key = &action.key;
            if !identifier(key) {
                continue;
            }
            let path = format!("/{controller}/{key}");
            if !safe_path(&path) {
                continue;
            }
            anyhow::ensure!(seen.insert(path.clone()), "Duplicate web service route");
            if !service.internal.public() || !action.internal.public() || !action.post.is_false() {
                continue;
            }
            let mut required = BTreeSet::new();
            let mut optional = BTreeSet::new();
            let mut keys = BTreeSet::new();
            let mut inaccessible = false;
            {
                for crate::JsonObject(param) in action.params {
                    let key = &param.key;
                    anyhow::ensure!(parameter_key(key), "Invalid parameter key");
                    anyhow::ensure!(keys.insert(key.to_owned()), "Duplicate parameter key");
                    anyhow::ensure!(
                        param.internal.valid_boolean() && param.required.valid_boolean(),
                        "Invalid parameter flag"
                    );
                    if !param.internal.public() || unsafe_query(key) {
                        inaccessible |= param.required.is_true();
                        continue;
                    }
                    if param.required.is_true() {
                        required.insert(key.to_owned());
                    } else {
                        optional.insert(key.to_owned());
                    }
                }
            }
            if inaccessible {
                continue;
            }
            let description = match action.description {
                PresentValue::Missing => String::new(),
                PresentValue::Present(Value::String(s)) if s.len() <= 16384 => s,
                _ => anyhow::bail!("Invalid description"),
            };
            routes.insert(
                path,
                Route {
                    description,
                    required,
                    optional,
                },
            );
        }
    }
    Ok(Snapshot { routes })
}

pub(crate) fn read_snapshot(bytes: &[u8]) -> anyhow::Result<Snapshot> {
    let snapshot: Snapshot =
        serde_json::from_slice(bytes).map_err(|_| anyhow::anyhow!("Invalid catalog snapshot"))?;
    anyhow::ensure!(
        snapshot.routes.iter().all(|(path, route)| safe_path(path)
            && route.description.len() <= 16384
            && route.required.is_disjoint(&route.optional)
            && route
                .required
                .iter()
                .chain(&route.optional)
                .all(|k| parameter_key(k) && !unsafe_query(k))),
        "Invalid catalog snapshot"
    );
    Ok(snapshot)
}

pub(crate) fn respond(
    args: cmd_mcp::CatalogArgs,
    document: Option<&Snapshot>,
) -> Result<Value, String> {
    if args.path.is_some()
        && (args.search.is_some()
            || args.category.is_some()
            || args.offset.is_some()
            || args.limit.is_some())
    {
        return Err("path is exclusive with filters and paging".into());
    }
    let mut entries: Vec<Value> = document.into_iter().flat_map(|d| &d.routes).map(|(path, route)| {
        let mut entry = json!({"path":path,"method":"GET","description":route.description,"required_query":route.required,"optional_query":route.optional});
        if path == ISSUE_SEARCH {
            let aliases: Vec<_> = ISSUE_SCOPE_ALIASES.iter().filter(|k| route.required.contains(**k) || route.optional.contains(**k)).collect();
            entry["required_query_exactly_one_of"] = json!(aliases);
            entry["advertised_project_scope"] = json!(aliases);
            entry["query_constraints"] = json!({"project_scope":"Exactly one advertised project key; the component must be a project.","status_aliases":"issueStatuses and statuses cannot be used together."});
        }
        entry
    }).collect();
    if let Some(path) = args.path {
        return entries
            .into_iter()
            .find(|v| v["path"] == path)
            .map(|endpoint| json!({"endpoint":endpoint}))
            .ok_or_else(|| "Unknown or disallowed path".into());
    }
    if let Some(search) = args.search {
        entries.retain(|v| {
            v.to_string()
                .to_lowercase()
                .contains(&search.to_lowercase())
        });
    }
    if let Some(category) = args.category {
        entries.retain(|v| {
            v["path"]
                .as_str()
                .is_some_and(|p| p.split('/').nth(2) == Some(&category))
        });
    }
    let total = entries.len();
    let limit = args.limit.unwrap_or(20);
    if limit == 0 || limit > 50 {
        return Err("limit must be 1..=50".into());
    }
    let offset = args.offset.unwrap_or(0);
    let endpoints: Vec<_> = entries.into_iter().skip(offset).take(limit).collect();
    let next = offset.saturating_add(endpoints.len());
    let mut result = json!({"endpoints":endpoints,"total":total});
    if next < total {
        result["next_offset"] = json!(next);
    }
    Ok(result)
}
