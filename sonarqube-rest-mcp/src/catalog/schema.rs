use super::{ParamMeta, Snapshot};
use serde_json::{Value, json};

fn infer_param_kind(meta: &ParamMeta) -> &'static str {
    if let Some(kind) =
        meta.param_type
            .as_deref()
            .and_then(|t| match t.to_ascii_lowercase().as_str() {
                "boolean" | "bool" => Some("boolean"),
                "integer" | "int" => Some("integer"),
                "number" | "float" | "double" => Some("number"),
                "string" => Some("string"),
                _ => None,
            })
    {
        return kind;
    }
    let boolean_possible = !meta.possible_values.is_empty()
        && meta.possible_values.iter().all(|v| {
            matches!(
                v.to_ascii_lowercase().as_str(),
                "true" | "false" | "yes" | "no"
            )
        });
    if boolean_possible {
        "boolean"
    } else if meta.maximum_value.is_some() && meta.possible_values.is_empty() {
        "integer"
    } else if meta.possible_values.is_empty()
        && meta
            .default_value
            .as_deref()
            .is_some_and(|d| matches!(d.to_ascii_lowercase().as_str(), "true" | "false"))
    {
        "boolean"
    } else if meta.possible_values.is_empty()
        && meta
            .default_value
            .as_deref()
            .is_some_and(|d| d.parse::<i64>().is_ok())
    {
        "integer"
    } else {
        "string"
    }
}

fn parse_default_value(kind: &str, raw: &str) -> Option<Value> {
    match kind {
        "boolean" => match raw.to_ascii_lowercase().as_str() {
            "true" => Some(json!(true)),
            "false" => Some(json!(false)),
            _ => None,
        },
        "integer" => raw.parse::<i64>().ok().map(|v| json!(v)),
        "number" => raw
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|v| json!(v)),
        _ => Some(json!(raw)),
    }
}

fn parse_enum_values(kind: &str, values: &[String]) -> Option<Vec<Value>> {
    if values.is_empty() {
        return None;
    }
    match kind {
        "string" => Some(values.iter().map(|v| Value::String(v.clone())).collect()),
        "integer" => values
            .iter()
            .map(|v| v.parse::<i64>().ok().map(|n| json!(n)))
            .collect(),
        "number" => values
            .iter()
            .map(|v| {
                v.parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .map(|n| json!(n))
            })
            .collect(),
        "boolean" => {
            let mut result = Vec::new();
            for value in values {
                let parsed = match value.to_ascii_lowercase().as_str() {
                    "true" | "yes" => json!(true),
                    "false" | "no" => json!(false),
                    _ => return None,
                };
                if !result.contains(&parsed) {
                    result.push(parsed);
                }
            }
            Some(result)
        }
        _ => None,
    }
}

fn build_endpoint_param(
    name: &str,
    required: bool,
    meta: Option<&ParamMeta>,
) -> cmd_mcp::RestEndpointParam {
    let Some(meta) = meta else {
        return cmd_mcp::RestEndpointParam {
            name: name.to_owned(),
            description: None,
            required,
            schema: None,
        };
    };
    let comma_separated = meta
        .description
        .as_deref()
        .is_some_and(|d| d.to_ascii_lowercase().contains("comma-separated"));
    let kind = infer_param_kind(meta);
    let mut schema = serde_json::Map::new();
    schema.insert("type".into(), json!(kind));
    if let Some(max) = &meta.maximum_value
        && (kind == "number" || (kind == "integer" && (max.is_i64() || max.is_u64())))
    {
        schema.insert("maximum".into(), Value::Number(max.clone()));
    }
    if !comma_separated && let Some(values) = parse_enum_values(kind, &meta.possible_values) {
        schema.insert("enum".into(), Value::Array(values));
    }
    if let Some(default) = meta
        .default_value
        .as_deref()
        .and_then(|raw| parse_default_value(kind, raw))
    {
        schema.insert("default".into(), default);
    }
    let mut description = meta
        .description
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(|d| d.chars().take(512).collect::<String>());
    if kind == "string" && !meta.possible_values.is_empty() && comma_separated {
        let allowed = meta.possible_values.join(", ");
        description = Some(match description {
            Some(base) => format!("{base} (allowed values: {allowed})"),
            None => format!("Comma-separated values (allowed: {allowed})"),
        });
    }
    cmd_mcp::RestEndpointParam {
        name: name.to_owned(),
        description,
        required,
        schema: Some(schema),
    }
}

pub(crate) fn tool_registry(snapshot: &Snapshot) -> cmd_mcp::RestToolRegistry {
    let specs = snapshot
        .routes
        .iter()
        .map(|(path, route)| cmd_mcp::RestEndpointToolSpec {
            path_template: path.clone(),
            operation_id: None,
            description: if route.description.trim().is_empty() {
                path.clone()
            } else {
                route.description.clone()
            },
            path_params: cmd_mcp::extract_path_params(path)
                .iter()
                .map(|name| build_endpoint_param(name, true, route.params.get(name)))
                .collect(),
            query_params: route
                .required
                .iter()
                .map(|name| build_endpoint_param(name, true, route.params.get(name)))
                .chain(
                    route
                        .optional
                        .iter()
                        .map(|name| build_endpoint_param(name, false, route.params.get(name))),
                )
                .collect(),
            strip_prefixes: &["/api/"],
        })
        .collect();
    cmd_mcp::RestToolRegistry::build("sonarqube", specs)
}
