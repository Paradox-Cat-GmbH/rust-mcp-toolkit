//! Shared response decoding and wire-limit assertions for MCP black-box tests.

use cmd_mcp::CmdResult;
use rmcp::model::CallToolResult;
use serde_json::{Value, json};

/// Verify every text content item stays within the shared 16 MiB MCP wire ceiling.
pub fn assert_wire_limit(result: &CallToolResult) {
    let wire = serde_json::to_value(result).expect("CallToolResult serializes");
    for content in wire["content"].as_array().expect("content array") {
        if let Some(text) = content["text"].as_str() {
            assert!(
                text.len() <= cmd_mcp::OUTPUT_LIMIT,
                "wire text length {} exceeds OUTPUT_LIMIT {}",
                text.len(),
                cmd_mcp::OUTPUT_LIMIT
            );
        }
    }
}

/// Extract the single text payload from a `CallToolResult`.
pub fn single_text(result: &CallToolResult) -> &str {
    assert_eq!(
        result.content.len(),
        1,
        "expected single text block: {result:?}"
    );
    result.content[0]
        .as_text()
        .expect("expected text content block")
        .text
        .as_str()
}

/// Decode a human-readable direct-mode command response envelope into `CmdResult`.
pub fn decode_command_text(text: &str) -> Result<CmdResult, Box<dyn std::error::Error>> {
    let mut result = CmdResult::default();
    let (metadata, streams) = if let Some((metadata, streams)) = text.split_once("\n\nstdout:\n") {
        (metadata, Some((true, streams)))
    } else if let Some((metadata, streams)) = text.split_once("\n\nstderr:\n") {
        (metadata, Some((false, streams)))
    } else if let Some(stream) = text.strip_prefix("stdout:\n") {
        ("", Some((true, stream)))
    } else if let Some(stream) = text.strip_prefix("stderr:\n") {
        ("", Some((false, stream)))
    } else {
        (text, None)
    };
    for line in metadata.split('\n') {
        if let Some(code) = line.strip_prefix("exit_code: ") {
            result.exit_code = Some(code.parse()?);
        } else if let Some(error) = line.strip_prefix("error: ") {
            result.error = Some(error.into());
        } else if let Some(status) = line.strip_prefix("status: ") {
            result.status = Some(status.into());
        } else if let Some(error) = result.error.as_mut() {
            error.push('\n');
            error.push_str(line);
        } else if !line.is_empty() {
            return Err(format!("Unexpected command metadata: {line}").into());
        }
    }
    if let Some((stdout, stream)) = streams {
        if stdout {
            if let Some((out, err)) = stream.split_once("\n\nstderr:\n") {
                result.output.push(out.into());
                result.stderr.push(err.into());
            } else {
                result.output.push(stream.into());
            }
        } else {
            result.stderr.push(stream.into());
        }
    }
    Ok(result)
}

/// Convert typed legacy fixture inputs into literal CLI `{"args": [...]}` payloads.
pub fn cli_arguments(operation: &str, parameters: Value) -> Value {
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
                for (k, v) in values {
                    args.extend([
                        flag.to_owned(),
                        format!(
                            "{k}={}",
                            v.as_str()
                                .map(str::to_owned)
                                .unwrap_or_else(|| v.to_string())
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
    json!({"args": args})
}

/// Decode a CLI-adapter direct-mode YAML response (or return `{"error": text}` on failure).
pub fn decode_cli(result: &CallToolResult) -> Result<Value, Box<dyn std::error::Error>> {
    let text = single_text(result);
    assert!(!text.starts_with('{') && !text.starts_with('['));
    let (metadata, stdout) = match text.split_once("\n\nstdout:\n") {
        Some((metadata, streams)) => (
            metadata,
            streams
                .split_once("\n\nstderr:\n")
                .map_or(streams, |(stdout, _)| stdout),
        ),
        None => (text, ""),
    };
    if !metadata.lines().any(|line| line.starts_with("status:")) && !stdout.is_empty() {
        return Ok(serde_yaml_ng::from_str(stdout)?);
    }
    Ok(json!({"error": text}))
}

/// Decode a readable structured YAML response (non-JSON with physical lines).
pub fn decode_structured(result: &CallToolResult) -> Result<Value, Box<dyn std::error::Error>> {
    let text = single_text(result);
    assert!(
        !text.starts_with('{') && !text.starts_with('['),
        "response must be readable fields, not JSON"
    );
    assert!(text.contains('\n'), "response must have physical lines");
    Ok(serde_yaml_ng::from_str(text)?)
}
