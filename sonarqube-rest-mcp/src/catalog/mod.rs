use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

mod schema;
pub(crate) use schema::tool_registry;

pub(crate) const ISSUE_SEARCH: &str = "/api/issues/search";
pub(crate) const ISSUE_SCOPE_ALIASES: &[&str] = &["components", "componentKeys"];

const MUTATING_VERBS: &[&str] = &[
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

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Snapshot {
    pub(super) routes: BTreeMap<String, Route>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Route {
    pub(super) description: String,
    pub(super) required: BTreeSet<String>,
    pub(super) optional: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) params: BTreeMap<String, ParamMeta>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ParamMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) param_type: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) possible_values: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) default_value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) maximum_value: Option<serde_json::Number>,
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
    #[serde(default)]
    description: PresentValue,
    #[serde(default, rename = "type")]
    param_type: PresentValue,
    #[serde(default, rename = "possibleValues")]
    possible_values: PresentValue,
    #[serde(default, rename = "defaultValue")]
    default_value: PresentValue,
    #[serde(default, rename = "maximumValue")]
    maximum_value: PresentValue,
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
            for meta in route.params.values_mut() {
                for value in [
                    &mut meta.description,
                    &mut meta.param_type,
                    &mut meta.default_value,
                ]
                .into_iter()
                .flatten()
                {
                    *value = value.replace(token, "[REDACTED]");
                }
                for value in &mut meta.possible_values {
                    *value = value.replace(token, "[REDACTED]");
                }
            }
            true
        });
    }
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
    let verb_action = action.strip_prefix("bulk_").unwrap_or(&action);
    !matches!(path, "/api/system/info" | "/api/system/logs")
        && !MUTATING_VERBS.iter().any(|verb| {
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
            let (mut required, mut optional, mut params, mut keys) = (
                BTreeSet::new(),
                BTreeSet::new(),
                BTreeMap::new(),
                BTreeSet::new(),
            );
            let mut inaccessible = false;
            for crate::JsonObject(param) in action.params {
                let key = param.key.clone();
                anyhow::ensure!(parameter_key(&key), "Invalid parameter key");
                anyhow::ensure!(keys.insert(key.clone()), "Duplicate parameter key");
                anyhow::ensure!(
                    param.internal.valid_boolean() && param.required.valid_boolean(),
                    "Invalid parameter flag"
                );
                if !param.internal.public() || unsafe_query(&key) {
                    inaccessible |= param.required.is_true();
                    continue;
                }
                if param.required.is_true() {
                    required.insert(key.clone());
                } else {
                    optional.insert(key.clone());
                }
                let meta = extract_param_meta(param);
                if meta.description.is_some()
                    || meta.param_type.is_some()
                    || !meta.possible_values.is_empty()
                    || meta.default_value.is_some()
                    || meta.maximum_value.is_some()
                {
                    params.insert(key, meta);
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
                    params,
                },
            );
        }
    }
    Ok(Snapshot { routes })
}

fn extract_param_meta(param: NativeParam) -> ParamMeta {
    let bounded_string = |value: PresentValue, limit: usize| match value {
        PresentValue::Present(Value::String(s)) if !s.is_empty() && s.len() <= limit => Some(s),
        _ => None,
    };
    let possible_values = match param.possible_values {
        PresentValue::Present(Value::Array(items)) if items.len() <= 64 => items
            .into_iter()
            .filter_map(|v| match v {
                Value::String(s) if !s.is_empty() && s.len() <= 256 => Some(s),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    let maximum_value = match param.maximum_value {
        PresentValue::Present(Value::Number(n))
            if n.is_i64() || n.is_u64() || n.as_f64().is_some_and(f64::is_finite) =>
        {
            Some(n)
        }
        _ => None,
    };
    ParamMeta {
        description: bounded_string(param.description, 4096),
        param_type: bounded_string(param.param_type, 64),
        possible_values,
        default_value: bounded_string(param.default_value, 256),
        maximum_value,
    }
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
                .all(|k| parameter_key(k) && !unsafe_query(k))
            && route
                .params
                .keys()
                .all(|k| route.required.contains(k) || route.optional.contains(k))),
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
    let mut entries: Vec<Value> = document
        .into_iter()
        .flat_map(|d| &d.routes)
        .map(|(path, route)| {
            let mut entry = json!({
                "path": path,
                "method": "GET",
                "description": route.description,
                "required_query": route.required,
                "optional_query": route.optional,
            });
            if path == ISSUE_SEARCH {
                let aliases: Vec<_> = ISSUE_SCOPE_ALIASES
                    .iter()
                    .filter(|k| route.required.contains(**k) || route.optional.contains(**k))
                    .collect();
                entry["required_query_exactly_one_of"] = json!(aliases);
                entry["advertised_project_scope"] = json!(aliases);
                entry["query_constraints"] = json!({
                    "project_scope": "Exactly one advertised project key; the component must be a project.",
                    "status_aliases": "issueStatuses and statuses cannot be used together.",
                });
            }
            entry
        })
        .collect();
    if let Some(path) = args.path {
        return entries
            .into_iter()
            .find(|v| v["path"] == path)
            .map(|endpoint| json!({"endpoint": endpoint}))
            .ok_or_else(|| "Unknown or disallowed path".into());
    }
    if let Some(search) = args.search {
        let needle = search.to_lowercase();
        entries.retain(|v| v.to_string().to_lowercase().contains(&needle));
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
    let mut result = json!({"endpoints": endpoints, "total": total});
    if next < total {
        result["next_offset"] = json!(next);
    }
    Ok(result)
}
