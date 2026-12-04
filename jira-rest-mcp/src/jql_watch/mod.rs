mod api;
mod entry;
mod events;
mod poll;
mod registry;
mod scan;

pub(crate) use api::{EVENT_NAME, MAX_SNAPSHOT_BYTES, WatchAction, WatchActionKind, WatchSnapshot};
pub(crate) use events::{advertised_extension, on_custom_request};
pub(crate) use registry::{CreatedWatch, JqlWatchRegistry};

pub(crate) fn parse_poll_seconds(value: &str) -> Result<u64, String> {
    let seconds = value
        .parse::<u64>()
        .map_err(|_| format!("invalid JQL poll seconds: {value}"))?;
    if (1..=3600).contains(&seconds) {
        Ok(seconds)
    } else {
        Err("JQL poll seconds must be between 1 and 3600".into())
    }
}
