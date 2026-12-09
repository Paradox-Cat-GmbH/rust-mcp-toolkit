use chrono::{SecondsFormat, Utc};
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use std::borrow::Cow;
use uuid::Uuid;

pub(crate) const EVENT_NAME: &str = "jira.issue.matched";
pub(crate) const MAX_JQL_BYTES: usize = 8 * 1024;
pub(crate) const MAX_WATCHES: usize = 32;
pub(crate) const MAX_SEEN_ISSUES: usize = watch_support::MAX_SEEN_KEYS;
pub(crate) const MAX_SNAPSHOT_BYTES: usize = 48 * 1024 * 1024;
pub(super) const MAX_WATCH_ID_BYTES: usize = 36;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct IssueMatch {
    pub(crate) id: String,
    pub(crate) key: String,
    pub(crate) summary: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WatchState {
    Watching,
    Cancelled,
    Replaced,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct WatchSnapshot {
    pub(crate) watch_id: String,
    pub(crate) state: WatchState,
    pub(crate) created_at: String,
    pub(crate) poll_interval_seconds: u64,
    pub(crate) events_stream_active: bool,
    pub(crate) seen_issue_ids: usize,
    pub(crate) pending_events: usize,
    pub(crate) backpressure: bool,
    pub(crate) last_poll_error: Option<String>,
}

#[derive(Debug)]
pub(crate) struct WatchAction(WatchActionKind);

impl JsonSchema for WatchAction {
    fn schema_name() -> Cow<'static, str> {
        "WatchAction".into()
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        serde_json::from_value(serde_json::json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["action"],
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["create", "replace", "status", "cancel"],
                    "description": "Create an independent watch, replace a watch after scanning new JQL, inspect its status, or cancel it."
                },
                "jql": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_JQL_BYTES,
                    "description": "JQL query; required for create and replace, forbidden for status and cancel."
                },
                "watch_id": {
                    "type": "string",
                    "minLength": 36,
                    "maxLength": 36,
                    "description": "Canonical watch UUID; required for replace, status and cancel, forbidden for create."
                }
            }
        }))
        .expect("watch input schema is valid")
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum WatchActionKind {
    /// Create an independent watch and return its complete initial match set.
    Create { jql: String },
    /// Scan a new JQL before cancelling the selected watch.
    Replace { watch_id: String, jql: String },
    /// Inspect a process-owned watch without returning its private JQL.
    Status { watch_id: String },
    /// Stop a watch and its poller.
    Cancel { watch_id: String },
}

impl WatchAction {
    pub(crate) fn into_action(self) -> WatchActionKind {
        self.0
    }
}

impl<'de> Deserialize<'de> for WatchAction {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        WatchActionKind::deserialize(deserializer)
            .map(Self)
            .map_err(|_| D::Error::custom("Invalid jira_jql_watch parameters"))
    }
}

pub(crate) fn validate_jql(jql: &str) -> Result<(), &'static str> {
    if jql.trim().is_empty() || jql.len() > MAX_JQL_BYTES || jql.chars().any(char::is_control) {
        return Err(
            "jql must be a non-empty query of at most 8192 bytes without control characters",
        );
    }
    Ok(())
}

pub(crate) fn parse_watch_id(value: &str) -> Result<Uuid, &'static str> {
    if value.len() != MAX_WATCH_ID_BYTES {
        return Err("watch_id must be a canonical UUID");
    }
    let id = Uuid::parse_str(value).map_err(|_| "watch_id must be a canonical UUID")?;
    if id.to_string() != value {
        return Err("watch_id must be a canonical UUID");
    }
    Ok(id)
}

pub(crate) fn timestamp_now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}
