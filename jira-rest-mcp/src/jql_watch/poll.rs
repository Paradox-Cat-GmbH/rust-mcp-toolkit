use super::{entry::WatchEntry, scan};
use crate::rest::Jira;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::sleep;

pub(super) async fn poll_watch(
    entry: Arc<WatchEntry>,
    jira: Jira,
    poll_interval: Duration,
    scan_timeout: Duration,
) {
    loop {
        tokio::select! {
            biased;
            _ = entry.cancellation.cancelled() => return,
            _ = sleep(poll_interval) => {}
        }

        let Some(jql) = entry.active_jql() else {
            return;
        };
        let result =
            tokio::time::timeout(scan_timeout, scan::scan(&jira, &jql, &entry.cancellation)).await;
        let recorded = match result {
            Ok(Ok(matches)) => entry.record_scan(matches),
            Ok(Err(_)) | Err(_) => entry.record_failed_scan(),
        };
        if !recorded {
            return;
        }
    }
}
