use crate::Error;
use serde_json::{Value, json};

/// Static description and schemas for one event exposed by a watch service.
#[derive(Clone, Debug)]
pub struct EventDescriptor {
    /// The stable event name accepted by `events/stream`.
    pub name: String,
    /// Human-readable event description.
    pub description: String,
    /// Delivery modes supported by this event.
    pub delivery: Vec<String>,
    /// JSON Schema for the event's stream arguments.
    pub input_schema: Value,
    /// JSON Schema for the event payload.
    pub payload_schema: Value,
}

impl EventDescriptor {
    /// Creates a catalog descriptor from its protocol fields.
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        delivery: Vec<String>,
        input_schema: Value,
        payload_schema: Value,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            delivery,
            input_schema,
            payload_schema,
        }
    }

    fn as_value(&self) -> Value {
        json!({
            "name":self.name,
            "description":self.description,
            "delivery":self.delivery,
            "inputSchema":self.input_schema,
            "payloadSchema":self.payload_schema
        })
    }
}

/// Complete, non-paginated Events catalog for a service.
#[derive(Clone, Debug)]
pub struct EventCatalog {
    events: Vec<EventDescriptor>,
}

impl EventCatalog {
    /// Creates a complete catalog from its event descriptors.
    pub fn new(events: Vec<EventDescriptor>) -> Self {
        Self { events }
    }

    /// Validates a complete-catalog request and builds its Events result.
    pub fn list(&self, params: &Value) -> Result<Value, Error> {
        let object = params_object(params)?;
        reject_unknown(object, &["cursor", "_meta"])?;
        if object.contains_key("cursor") {
            return Err(Error::invalid_params(
                "cursor is not a known position for this complete catalog",
            ));
        }

        Ok(json!({
            "resultType":"complete",
            "events":self.events.iter().map(EventDescriptor::as_value).collect::<Vec<_>>()
        }))
    }

    pub(crate) fn contains_event(&self, name: &str) -> bool {
        self.events.iter().any(|event| event.name == name)
    }

    pub(crate) fn invalid_name_message(&self) -> String {
        match self.events.as_slice() {
            [event] => format!("name must be {}", event.name),
            _ => "name must identify a listed event".to_owned(),
        }
    }
}

pub(crate) fn params_object(params: &Value) -> Result<&serde_json::Map<String, Value>, Error> {
    params
        .as_object()
        .ok_or_else(|| Error::invalid_params("params must be an object"))
}

pub(crate) fn reject_unknown(
    object: &serde_json::Map<String, Value>,
    allowed: &[&str],
) -> Result<(), Error> {
    if object.keys().any(|key| !allowed.contains(&key.as_str())) {
        Err(Error::invalid_params("Unexpected parameter"))
    } else {
        Ok(())
    }
}
