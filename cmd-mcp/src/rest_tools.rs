//! Shared construction and argument resolution for read-only REST tools.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use rmcp::model::Tool;
use serde_json::{Map, Value, json};

/// A path or query parameter exposed by a REST endpoint.
#[derive(Clone, Debug)]
pub struct RestEndpointParam {
    pub name: String,
    pub description: Option<String>,
    pub required: bool,
    pub schema: Option<Map<String, Value>>,
}

impl RestEndpointParam {
    pub fn string(name: impl Into<String>, required: bool, description: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            description: Some(description.into()),
            required,
            schema: None,
        }
    }

    pub fn string_enum(
        name: impl Into<String>,
        required: bool,
        description: impl Into<String>,
        values: &[&str],
    ) -> Self {
        let mut schema = Map::new();
        schema.insert("type".into(), json!("string"));
        schema.insert(
            "enum".into(),
            Value::Array(values.iter().map(|v| Value::String((*v).into())).collect()),
        );
        Self {
            name: name.into(),
            description: Some(description.into()),
            required,
            schema: Some(schema),
        }
    }

    pub fn integer(
        name: impl Into<String>,
        required: bool,
        description: impl Into<String>,
        minimum: Option<i64>,
        maximum: Option<i64>,
        default: Option<i64>,
    ) -> Self {
        let mut schema = Map::new();
        schema.insert("type".into(), json!("integer"));
        if let Some(min) = minimum {
            schema.insert("minimum".into(), json!(min));
        }
        if let Some(max) = maximum {
            schema.insert("maximum".into(), json!(max));
        }
        if let Some(default) = default {
            schema.insert("default".into(), json!(default));
        }
        Self {
            name: name.into(),
            description: Some(description.into()),
            required,
            schema: Some(schema),
        }
    }

    pub fn boolean(
        name: impl Into<String>,
        required: bool,
        description: impl Into<String>,
        default: Option<bool>,
    ) -> Self {
        let mut schema = Map::new();
        schema.insert("type".into(), json!("boolean"));
        if let Some(default) = default {
            schema.insert("default".into(), json!(default));
        }
        Self {
            name: name.into(),
            description: Some(description.into()),
            required,
            schema: Some(schema),
        }
    }
}

/// The metadata needed to expose a REST GET endpoint as a tool.
#[derive(Clone, Debug)]
pub struct RestEndpointToolSpec {
    pub path_template: String,
    pub operation_id: Option<String>,
    pub description: String,
    pub path_params: Vec<RestEndpointParam>,
    pub query_params: Vec<RestEndpointParam>,
    pub strip_prefixes: &'static [&'static str],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ParameterKind {
    String,
    Integer,
    Number,
    Boolean,
}

#[derive(Clone, Debug)]
struct ParameterMapping {
    argument: String,
    original: String,
    required: bool,
    path: bool,
    kind: ParameterKind,
}

/// A tool and its originating REST path.
#[derive(Clone, Debug)]
pub struct RestToolEntry {
    pub name: String,
    pub path_template: String,
    pub tool: Tool,
    parameters: Vec<ParameterMapping>,
}

/// The resolved path and raw path and query parameter values for a GET.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedRestGet {
    pub path: String,
    pub path_params: BTreeMap<String, String>,
    pub query: BTreeMap<String, String>,
}

#[derive(Debug, Default)]
struct RestToolRegistryInner {
    entries: BTreeMap<String, RestToolEntry>,
    tools: Vec<Tool>,
}

/// A deterministic catalog of REST endpoint tools. Cheap to clone across sessions.
#[derive(Clone, Debug, Default)]
pub struct RestToolRegistry {
    inner: Arc<RestToolRegistryInner>,
}

impl RestToolRegistry {
    pub fn build(prefix: &str, specs: Vec<RestEndpointToolSpec>) -> Self {
        let prefix = snake_case(prefix);
        let mut entries = BTreeMap::new();
        for spec in specs {
            let base = tool_name(&prefix, &spec);
            let mut name = base.clone();
            let mut suffix = 2usize;
            while entries.contains_key(&name) {
                let ending = format!("_{suffix}");
                let trimmed = base[..base.len().min(64 - ending.len())].trim_end_matches('_');
                name = format!("{trimmed}{ending}");
                suffix += 1;
            }
            let entry = build_entry(name.clone(), spec);
            entries.insert(name, entry);
        }
        let tools = entries.values().map(|entry| entry.tool.clone()).collect();
        Self {
            inner: Arc::new(RestToolRegistryInner { entries, tools }),
        }
    }

    pub fn list_tools(&self) -> Vec<Tool> {
        self.inner.tools.clone()
    }

    pub fn get_tool(&self, name: &str) -> Option<Tool> {
        self.inner.entries.get(name).map(|entry| entry.tool.clone())
    }

    pub fn contains(&self, name: &str) -> bool {
        self.inner.entries.contains_key(name)
    }

    pub fn len(&self) -> usize {
        self.inner.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.entries.is_empty()
    }

    pub fn resolve_call(
        &self,
        name: &str,
        arguments: Option<&Map<String, Value>>,
    ) -> Result<(&RestToolEntry, ResolvedRestGet), String> {
        let entry = self
            .inner
            .entries
            .get(name)
            .ok_or_else(|| format!("Unknown tool: {name}"))?;
        if let Some(arguments) = arguments {
            for key in arguments.keys() {
                if !entry.parameters.iter().any(|param| &param.argument == key) {
                    return Err(format!("Unknown parameter: {key}"));
                }
            }
        }
        let mut path_params = BTreeMap::new();
        let mut query = BTreeMap::new();
        for param in &entry.parameters {
            let value = arguments.and_then(|args| args.get(&param.argument));
            let value = match (value, param.kind) {
                (None | Some(Value::Null), _) if param.required => {
                    return Err(format!("Missing required parameter: {}", param.argument));
                }
                (None | Some(Value::Null), _) => continue,
                (Some(Value::String(value)), _) => value.clone(),
                (Some(Value::Number(value)), ParameterKind::Integer) => {
                    format_integer_number(value)
                        .ok_or_else(|| format!("Parameter {} must be an integer", param.argument))?
                }
                (Some(Value::Number(value)), ParameterKind::Number | ParameterKind::String) => {
                    value.to_string()
                }
                (Some(Value::Number(_)), ParameterKind::Boolean) => {
                    return Err(format!("Parameter {} must be a boolean", param.argument));
                }
                (Some(Value::Bool(value)), ParameterKind::Boolean | ParameterKind::String) => {
                    value.to_string()
                }
                (Some(Value::Bool(_)), ParameterKind::Integer) => {
                    return Err(format!("Parameter {} must be an integer", param.argument));
                }
                (Some(Value::Bool(_)), ParameterKind::Number) => {
                    return Err(format!("Parameter {} must be a number", param.argument));
                }
                (Some(_), _) => {
                    return Err(format!(
                        "Parameter {} must be a string, number, or boolean",
                        param.argument
                    ));
                }
            };
            if param.path {
                path_params.insert(param.original.clone(), value);
            } else {
                query.insert(param.original.clone(), value);
            }
        }
        let path = substitute_path(&entry.path_template, &path_params);
        Ok((
            entry,
            ResolvedRestGet {
                path,
                path_params,
                query,
            },
        ))
    }
}

fn build_entry(name: String, spec: RestEndpointToolSpec) -> RestToolEntry {
    let mut properties = Map::new();
    let mut required = Vec::new();
    let mut parameters = Vec::new();
    let path_names: BTreeSet<_> = spec
        .path_params
        .iter()
        .map(|param| param.name.clone())
        .collect();
    for (path, params) in [(true, spec.path_params), (false, spec.query_params)] {
        for param in params {
            // Repeated path declarations refer to the same placeholder.
            if path && properties.contains_key(&param.name) {
                continue;
            }
            let base = if !path && path_names.contains(&param.name) {
                format!("query_{}", param.name)
            } else {
                param.name.clone()
            };
            let mut argument = base.clone();
            let mut suffix = 2;
            while properties.contains_key(&argument) {
                argument = format!("{base}_{suffix}");
                suffix += 1;
            }
            let (kind, schema) = scalar_schema(param.schema.as_ref(), param.description);
            let is_required = path || param.required;
            if is_required {
                required.push(Value::String(argument.clone()));
            }
            properties.insert(argument.clone(), Value::Object(schema));
            parameters.push(ParameterMapping {
                argument,
                original: param.name,
                required: is_required,
                path,
                kind,
            });
        }
    }
    let mut schema = Map::new();
    schema.insert("type".into(), json!("object"));
    schema.insert("additionalProperties".into(), json!(false));
    schema.insert("properties".into(), Value::Object(properties));
    if !required.is_empty() {
        schema.insert("required".into(), Value::Array(required));
    }
    let tool = serde_json::from_value(json!({
        "name": name,
        "description": spec.description,
        "inputSchema": schema,
    }))
    .expect("generated REST tool schema");
    RestToolEntry {
        name,
        path_template: spec.path_template,
        tool,
        parameters,
    }
}

const MAX_EXACT_FLOAT_INT: f64 = 9_007_199_254_740_992.0; // 2^53

fn is_integer_value(value: &Value) -> bool {
    value.as_number().is_some_and(is_integer_number)
}

fn is_integer_number(number: &serde_json::Number) -> bool {
    number.is_i64()
        || number.is_u64()
        || number
            .as_f64()
            .is_some_and(|value| value.is_finite() && value.fract() == 0.0)
}

fn format_integer_number(number: &serde_json::Number) -> Option<String> {
    if let Some(value) = number.as_i64() {
        Some(value.to_string())
    } else if let Some(value) = number.as_u64() {
        Some(value.to_string())
    } else if let Some(value) = number.as_f64() {
        if value.is_finite()
            && value.fract() == 0.0
            && (-MAX_EXACT_FLOAT_INT..=MAX_EXACT_FLOAT_INT).contains(&value)
        {
            Some((value as i64).to_string())
        } else {
            None
        }
    } else {
        None
    }
}

fn value_matches_kind(value: &Value, kind: ParameterKind) -> bool {
    match kind {
        ParameterKind::String => value.is_string(),
        ParameterKind::Integer => is_integer_value(value),
        ParameterKind::Number => value.is_number(),
        ParameterKind::Boolean => value.is_boolean(),
    }
}

fn scalar_schema(
    source: Option<&Map<String, Value>>,
    description: Option<String>,
) -> (ParameterKind, Map<String, Value>) {
    let (kind_str, kind) = match source
        .and_then(|schema| schema.get("type"))
        .and_then(Value::as_str)
    {
        Some("integer") => ("integer", ParameterKind::Integer),
        Some("number") => ("number", ParameterKind::Number),
        Some("boolean") => ("boolean", ParameterKind::Boolean),
        _ => ("string", ParameterKind::String),
    };
    let mut schema = Map::new();
    schema.insert("type".into(), json!(kind_str));
    let enum_values = source
        .and_then(|schema| schema.get("enum"))
        .and_then(Value::as_array)
        .filter(|values| {
            !values.is_empty() && values.iter().all(|value| value_matches_kind(value, kind))
        });
    if let Some(values) = enum_values {
        schema.insert("enum".into(), Value::Array(values.clone()));
    }
    if matches!(kind, ParameterKind::Integer | ParameterKind::Number) {
        for bound in ["minimum", "maximum"] {
            if let Some(value) = source
                .and_then(|schema| schema.get(bound))
                .filter(|value| value_matches_kind(value, kind))
            {
                schema.insert(bound.into(), value.clone());
            }
        }
    }
    if let Some(default) = source
        .and_then(|schema| schema.get("default"))
        .filter(|value| {
            value_matches_kind(value, kind)
                && enum_values.is_none_or(|values| values.contains(value))
        })
    {
        schema.insert("default".into(), default.clone());
    }
    if let Some(description) = description.or_else(|| {
        source
            .and_then(|schema| schema.get("description"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    }) {
        schema.insert("description".into(), Value::String(description));
    }
    (kind, schema)
}

fn snake_case(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut result = String::new();
    for (index, &ch) in chars.iter().enumerate() {
        if ch.is_ascii_alphanumeric() {
            let previous = index.checked_sub(1).map(|i| chars[i]);
            let next = chars.get(index + 1).copied();
            if ch.is_ascii_uppercase()
                && (previous.is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                    || (previous.is_some_and(|c| c.is_ascii_uppercase())
                        && next.is_some_and(|c| c.is_ascii_lowercase())))
                && !result.is_empty()
                && !result.ends_with('_')
            {
                result.push('_');
            }
            result.push(ch.to_ascii_lowercase());
        } else if !result.is_empty() && !result.ends_with('_') {
            result.push('_');
        }
    }
    result.trim_end_matches('_').to_owned()
}

fn tool_name(prefix: &str, spec: &RestEndpointToolSpec) -> String {
    let operation = spec
        .operation_id
        .as_deref()
        .map(snake_case)
        .unwrap_or_default();
    let has_operation = !operation.is_empty();
    let suffix = if operation.is_empty() {
        let path = spec
            .strip_prefixes
            .iter()
            .find_map(|p| spec.path_template.strip_prefix(p))
            .unwrap_or(&spec.path_template);
        let segments: Vec<_> = path
            .split('/')
            .filter(|segment| !segment.is_empty())
            .collect();
        let mut parts = Vec::new();
        for (index, segment) in segments.iter().enumerate() {
            if let Some(param) = segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
                if index + 1 == segments.len() {
                    let param = snake_case(param);
                    if !param.is_empty() {
                        parts.push(format!("by_{param}"));
                    }
                }
            } else {
                let part = snake_case(segment);
                if !part.is_empty() {
                    parts.push(part);
                }
            }
        }
        if parts.is_empty() {
            "root".to_owned()
        } else {
            parts.join("_")
        }
    } else {
        operation
    };
    let candidate =
        if prefix.is_empty() || (has_operation && suffix.starts_with(&format!("{prefix}_"))) {
            suffix
        } else {
            format!("{prefix}_{suffix}")
        };
    if candidate.len() <= 64 {
        return candidate;
    }
    let hash = spec
        .path_template
        .bytes()
        .fold(0x811c9dc5u32, |hash, byte| {
            (hash ^ u32::from(byte)).wrapping_mul(0x01000193)
        });
    format!("{}_{hash:08x}", candidate[..55].trim_end_matches('_'))
}

/// Extracts nonempty brace-delimited path parameter names in template order.
pub fn extract_path_params(path_template: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut remaining = path_template;
    while let Some(start) = remaining.find('{') {
        remaining = &remaining[start + 1..];
        let Some(end) = remaining.find('}') else {
            break;
        };
        if end > 0 {
            result.push(remaining[..end].to_owned());
        }
        remaining = &remaining[end + 1..];
    }
    result
}

fn substitute_path(template: &str, params: &BTreeMap<String, String>) -> String {
    let mut result = String::new();
    let mut remaining = template;
    while let Some(start) = remaining.find('{') {
        result.push_str(&remaining[..start]);
        remaining = &remaining[start..];
        let Some(end) = remaining.find('}') else {
            break;
        };
        let placeholder = &remaining[..=end];
        result.push_str(
            params
                .get(&remaining[1..end])
                .map_or(placeholder, String::as_str),
        );
        remaining = &remaining[end + 1..];
    }
    result.push_str(remaining);
    result
}
