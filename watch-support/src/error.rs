use serde_json::{Map, Value};

/// A protocol error independent of any particular MCP transport.
#[derive(Clone, Debug)]
pub struct Error {
    /// JSON-RPC error code.
    pub code: i32,
    /// Human-readable protocol message.
    pub message: String,
    /// Optional JSON-RPC error data.
    pub data: Option<Value>,
}

impl Error {
    /// Creates an error without additional data.
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    /// Creates an error with additional JSON data.
    pub fn with_data(code: i32, message: impl Into<String>, data: Value) -> Self {
        Self {
            code,
            message: message.into(),
            data: Some(data),
        }
    }

    /// Returns the standard method-not-found error.
    pub fn method_not_found() -> Self {
        Self::new(-32601, "Method not found")
    }

    /// Returns an invalid-parameters error with the supplied message.
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(-32602, message)
    }

    /// Returns the Events unsupported-replay error.
    pub fn unsupported_replay() -> Self {
        Self::new(-32026, "Cursor-based event replay is not supported")
    }

    /// Splits the transport-neutral error into the fields used by MCP adapters.
    pub fn into_parts(self) -> (i32, String, Option<Value>) {
        (self.code, self.message, self.data)
    }

    pub(crate) fn as_value(&self) -> Value {
        let mut object = Map::new();
        object.insert("code".into(), Value::from(self.code));
        object.insert("message".into(), Value::String(self.message.clone()));
        if let Some(data) = &self.data {
            object.insert("data".into(), data.clone());
        }
        Value::Object(object)
    }
}
