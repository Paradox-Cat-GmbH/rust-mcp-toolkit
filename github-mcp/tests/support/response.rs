use serde_json::Value;

pub(crate) fn tool_text(response: &Value) -> &str {
    response["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("expected tool text: {response}"))
}

pub(crate) fn watch_record(response: &Value) -> Value {
    serde_json::from_str(tool_text(response)).expect("watch record is JSON text")
}

pub(crate) fn is_tool_error(response: &Value) -> bool {
    response["result"]["isError"].as_bool() == Some(true)
}
