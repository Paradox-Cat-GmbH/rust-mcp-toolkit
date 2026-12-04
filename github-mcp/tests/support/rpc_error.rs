use serde_json::Value;

pub(crate) fn rpc_error_code(response: &Value) -> i64 {
    response["error"]["code"]
        .as_i64()
        .unwrap_or_else(|| panic!("expected JSON-RPC error: {response}"))
}
