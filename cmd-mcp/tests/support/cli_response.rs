//! Test-only request construction and inspection for real CLI-wrapper boundaries.
//! Scenario fixtures retain their typed inputs; the wire always uses literal CLI args.
use serde_json::{Value, json};

pub(crate) fn arguments(operation: &str, parameters: Value) -> Value {
    if operation.ends_with("_command") {
        return parameters;
    }
    let command = if operation.ends_with("_catalog") {
        "catalog".to_owned()
    } else if operation.ends_with("_get") {
        "get".to_owned()
    } else {
        operation.replace('_', "-")
    };
    let mut args = vec![command];
    for (key, value) in parameters.as_object().unwrap() {
        if value.is_null() {
            continue;
        }
        if key == "query" || key == "path_parameters" {
            let flag = if key == "query" {
                "--query"
            } else {
                "--path-parameter"
            };
            if let Some(values) = value.as_object() {
                for (key, value) in values {
                    args.extend([
                        flag.to_owned(),
                        format!(
                            "{key}={}",
                            value
                                .as_str()
                                .map(str::to_owned)
                                .unwrap_or_else(|| value.to_string())
                        ),
                    ]);
                }
            } else {
                args.extend([flag.to_owned(), "invalid-shape".into()]);
            }
        } else {
            let flag = format!("--{}", key.replace('_', "-"));
            if value == true {
                args.push(flag);
            } else if value != false {
                args.extend([
                    flag,
                    value
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| value.to_string()),
                ]);
            }
        }
    }
    json!({"args":args})
}

/// Inspect the known fixture command envelope; raw command text is not a general
/// machine protocol. These tests separately assert real process status/stream labels.
pub(crate) fn decode(
    result: &rmcp::model::CallToolResult,
) -> Result<Value, Box<dyn std::error::Error>> {
    assert_eq!(result.content.len(), 1);
    let text = &result.content[0].as_text().unwrap().text;
    assert!(!text.starts_with('{') && !text.starts_with('['));
    let (metadata, stdout) = match text.split_once("\n\nstdout:\n") {
        Some((metadata, streams)) => (
            metadata,
            streams
                .split_once("\n\nstderr:\n")
                .map_or(streams, |(stdout, _)| stdout),
        ),
        None => (text.as_str(), ""),
    };
    if !metadata.lines().any(|line| line.starts_with("status:")) && !stdout.is_empty() {
        return Ok(serde_yaml_ng::from_str(stdout)?);
    }
    // Command failures/overflow retain the actual stream text, not invented data.
    Ok(json!({"error":text}))
}
