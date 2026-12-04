use serde_json::{Value, json};

/// MCP Events capability extension name.
pub const EVENTS_EXTENSION: &str = "io.modelcontextprotocol/events";

const PROTOCOL_VERSION: &str = "2026-07-28";
const PROTOCOL_VERSION_META: &str = "io.modelcontextprotocol/protocolVersion";
const CLIENT_INFO_META: &str = "io.modelcontextprotocol/clientInfo";
const CLIENT_CAPABILITIES_META: &str = "io.modelcontextprotocol/clientCapabilities";

/// Builds the static server capability advertisement for MCP Events.
pub fn advertised_extension() -> Value {
    json!({EVENTS_EXTENSION:{}})
}

/// Checks the Events protocol version, client identity, and extension opt-in.
pub fn supports_events(params: &Value, request_meta: &Value) -> bool {
    let Some(meta) = params
        .get("_meta")
        .and_then(Value::as_object)
        .or_else(|| request_meta.as_object())
    else {
        return false;
    };
    let protocol_ok =
        meta.get(PROTOCOL_VERSION_META).and_then(Value::as_str) == Some(PROTOCOL_VERSION);
    let client_info_ok = meta
        .get(CLIENT_INFO_META)
        .and_then(Value::as_object)
        .is_some_and(|info| {
            info.get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| !name.is_empty())
                && info
                    .get("version")
                    .and_then(Value::as_str)
                    .is_some_and(|version| !version.is_empty())
        });
    let capability_ok = meta
        .get(CLIENT_CAPABILITIES_META)
        .and_then(Value::as_object)
        .and_then(|capabilities| capabilities.get("extensions"))
        .and_then(Value::as_object)
        .and_then(|extensions| extensions.get(EVENTS_EXTENSION))
        .is_some_and(Value::is_object);
    protocol_ok && client_info_ok && capability_ok
}
