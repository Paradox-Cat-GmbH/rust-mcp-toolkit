use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value, json};

const DEFAULT_TTL_SECONDS: u64 = 86_400;
const MAX_TTL_SECONDS: u64 = 604_800;
pub(crate) const MAX_REPO_BYTES: usize = 1_024;
pub(crate) const MAX_RESPONSE_BYTES: usize = 16 * 1024;
pub(super) const MAX_WATCH_ID_BYTES: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WatchState {
    Watching,
    Merged,
    Cancelled,
    Expired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WatchScope {
    PullRequest,
    Repository,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct WatchSnapshot {
    pub(crate) watch_id: String,
    pub(crate) repo: String,
    pub(crate) scope: WatchScope,
    #[serde(rename = "pr")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) pr: Option<u64>,
    pub(crate) state: WatchState,
    pub(crate) events_stream_active: bool,
    pub(crate) created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) expires_at: Option<String>,
    pub(crate) poll_interval_seconds: u64,
    pub(crate) last_checked_at: Option<String>,
    pub(crate) last_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) merged_payload: Option<MergePayload>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct MergePayload {
    pub(crate) watch_id: String,
    pub(crate) repo: String,
    pub(crate) pr_number: u64,
    pub(crate) merged_at: String,
    pub(crate) url: String,
    pub(crate) base_branch: String,
    pub(crate) head_branch: String,
    pub(crate) merge_commit: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum MergeWatchAction {
    Create {
        #[serde(default, deserialize_with = "deserialize_present_string")]
        repo: Option<String>,
        #[serde(default, deserialize_with = "deserialize_present_u64")]
        pr: Option<u64>,
        #[serde(default, deserialize_with = "deserialize_present_u64")]
        ttl_seconds: Option<u64>,
    },
    Status {
        watch_id: String,
    },
    Cancel {
        watch_id: String,
    },
}

fn deserialize_present_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    String::deserialize(deserializer).map(Some)
}

fn deserialize_present_u64<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    u64::deserialize(deserializer).map(Some)
}

pub(crate) fn parse_request(arguments: Value) -> Result<MergeWatchAction, String> {
    let action: MergeWatchAction = serde_json::from_value(arguments)
        .map_err(|_| "action must be create, status, or cancel with valid fields".to_owned())?;
    match &action {
        MergeWatchAction::Create {
            repo,
            pr,
            ttl_seconds,
        } => {
            match (pr, ttl_seconds) {
                (Some(0), _) => return Err("pr must be a positive integer".into()),
                (Some(_), Some(ttl_seconds)) if !(1..=MAX_TTL_SECONDS).contains(ttl_seconds) => {
                    return Err(format!(
                        "ttl_seconds must be between 1 and {MAX_TTL_SECONDS}"
                    ));
                }
                (None, Some(_)) => {
                    return Err("ttl_seconds is only supported when pr is provided".into());
                }
                _ => {}
            }
            if repo
                .as_ref()
                .is_some_and(|repo| repo.len() > MAX_REPO_BYTES)
            {
                return Err("repo exceeds the maximum supported length".into());
            }
        }
        MergeWatchAction::Status { watch_id } | MergeWatchAction::Cancel { watch_id } => {
            if watch_id.is_empty() || watch_id.len() > MAX_WATCH_ID_BYTES {
                return Err("watch_id must be a UUID".into());
            }
        }
    }
    Ok(action)
}

pub(crate) fn input_schema(fixed_repo: bool) -> Value {
    let mut repository_create_properties = Map::new();
    repository_create_properties
        .insert("action".into(), json!({"type":"string", "enum":["create"]}));
    if !fixed_repo {
        repository_create_properties.insert(
            "repo".into(),
            json!({"type":"string", "minLength":1, "maxLength":MAX_REPO_BYTES}),
        );
    }
    let mut repository_create_required = vec!["action"];
    if !fixed_repo {
        repository_create_required.push("repo");
    }

    let mut pull_request_create_properties = repository_create_properties.clone();
    pull_request_create_properties.insert("pr".into(), json!({"type":"integer", "minimum":1}));
    pull_request_create_properties.insert(
        "ttl_seconds".into(),
        json!({"type":"integer", "minimum":1, "maximum":MAX_TTL_SECONDS, "default":DEFAULT_TTL_SECONDS}),
    );
    let mut pull_request_create_required = repository_create_required.clone();
    pull_request_create_required.push("pr");

    json!({
        "type": "object",
        "oneOf": [
            {
                "type": "object",
                "properties": repository_create_properties,
                "required": repository_create_required,
                "additionalProperties": false
            },
            {
                "type": "object",
                "properties": pull_request_create_properties,
                "required": pull_request_create_required,
                "additionalProperties": false
            },
            {
                "type": "object",
                "properties": {
                    "action": {"type":"string", "enum":["status"]},
                    "watch_id": {"type":"string", "format":"uuid", "minLength":36, "maxLength":36}
                },
                "required": ["action", "watch_id"],
                "additionalProperties": false
            },
            {
                "type": "object",
                "properties": {
                    "action": {"type":"string", "enum":["cancel"]},
                    "watch_id": {"type":"string", "format":"uuid", "minLength":36, "maxLength":36}
                },
                "required": ["action", "watch_id"],
                "additionalProperties": false
            }
        ]
    })
}

pub(super) fn validate_ttl(
    pr: Option<u64>,
    ttl_seconds: Option<u64>,
) -> Result<Option<u64>, String> {
    match (pr, ttl_seconds) {
        (Some(0), _) => Err("pr must be a positive integer".into()),
        (Some(_), ttl_seconds) => {
            let ttl_seconds = ttl_seconds.unwrap_or(DEFAULT_TTL_SECONDS);
            if !(1..=MAX_TTL_SECONDS).contains(&ttl_seconds) {
                return Err(format!(
                    "ttl_seconds must be between 1 and {MAX_TTL_SECONDS}"
                ));
            }
            Ok(Some(ttl_seconds))
        }
        (None, Some(_)) => Err("ttl_seconds is only supported when pr is provided".into()),
        (None, None) => Ok(None),
    }
}

pub(crate) fn merge_event_id(payload: &MergePayload) -> String {
    format!(
        "{}:{}:{}",
        payload.repo, payload.pr_number, payload.merged_at
    )
}

pub(super) fn timestamp(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}
