//! Inspect readable structured MCP text at production boundaries.
pub(crate) fn decode(
    result: &rmcp::model::CallToolResult,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    assert_eq!(result.content.len(), 1);
    let text = &result.content[0].as_text().unwrap().text;
    assert!(
        !text.starts_with('{') && !text.starts_with('['),
        "response must be readable fields, not JSON"
    );
    assert!(text.contains('\n'), "response must have physical lines");
    Ok(serde_yaml_ng::from_str(text)?)
}
