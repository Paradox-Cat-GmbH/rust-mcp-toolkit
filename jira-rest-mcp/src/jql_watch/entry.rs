use super::api::{IssueMatch, WatchSnapshot, WatchState, timestamp_now};
use serde_json::json;
use std::sync::{Arc, Mutex};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use watch_support::{Error, PendingEvent, Terminal, WatchBuffer, WatchLease};

const POLL_FAILURE: &str = "Jira search scan failed; will retry";

pub(super) struct WatchEntry {
    pub(super) id: Uuid,
    pub(super) cancellation: CancellationToken,
    pub(super) delivery: WatchBuffer,
    // Lock order is data then delivery; active leases access delivery only.
    data: Mutex<WatchData>,
    task: Mutex<Option<JoinHandle<()>>>,
}

struct WatchData {
    state: WatchState,
    jql: Option<String>,
    created_at: String,
    poll_interval_seconds: u64,
    backpressure: bool,
    last_poll_error: Option<String>,
}

impl WatchEntry {
    pub(super) fn new(
        id: Uuid,
        jql: String,
        initial_matches: &[IssueMatch],
        poll_interval_seconds: u64,
        cancellation: CancellationToken,
    ) -> Arc<Self> {
        Arc::new(Self {
            id,
            cancellation,
            delivery: WatchBuffer::new(initial_matches.iter().map(|issue| issue.id.clone())),
            data: Mutex::new(WatchData {
                state: WatchState::Watching,
                jql: Some(jql),
                created_at: timestamp_now(),
                poll_interval_seconds,
                backpressure: false,
                last_poll_error: None,
            }),
            task: Mutex::new(None),
        })
    }

    pub(super) fn set_task(&self, task: JoinHandle<()>) {
        *self.task.lock().expect("JQL watch task lock") = Some(task);
    }

    pub(super) fn take_task(&self) -> Option<JoinHandle<()>> {
        self.task.lock().expect("JQL watch task lock").take()
    }

    pub(super) fn snapshot(&self) -> WatchSnapshot {
        let data = self.data.lock().expect("JQL watch state lock");
        let delivery = self.delivery.stats();
        WatchSnapshot {
            watch_id: self.id.to_string(),
            state: data.state,
            created_at: data.created_at.clone(),
            poll_interval_seconds: data.poll_interval_seconds,
            events_stream_active: delivery.active_lease,
            seen_issue_ids: delivery.seen,
            pending_events: delivery.pending,
            backpressure: data.backpressure,
            last_poll_error: data.last_poll_error.clone(),
        }
    }

    pub(super) fn state(&self) -> WatchState {
        self.data.lock().expect("JQL watch state lock").state
    }

    pub(super) fn active_jql(&self) -> Option<String> {
        let data = self.data.lock().expect("JQL watch state lock");
        (data.state == WatchState::Watching)
            .then(|| data.jql.clone())
            .flatten()
    }

    pub(super) fn begin_stream(&self) -> Result<WatchLease, &'static str> {
        let data = self.data.lock().expect("JQL watch state lock");
        if data.state != WatchState::Watching || self.cancellation.is_cancelled() {
            return Err("Watch is no longer active");
        }
        self.delivery
            .acquire(self.cancellation.clone())
            .map_err(|error| match error {
                watch_support::LeaseError::AlreadyActive => {
                    "An Events stream is already active for this watch"
                }
                watch_support::LeaseError::Unavailable => "Watch is no longer active",
            })
    }

    pub(super) fn cancel_by_request(&self) {
        let mut data = self.data.lock().expect("JQL watch state lock");
        if data.state == WatchState::Watching {
            data.state = WatchState::Cancelled;
            discard_active_data(&mut data);
            self.delivery.terminate(terminal("watch_cancelled"));
            self.cancellation.cancel();
        }
    }

    pub(super) fn cancel_by_replace(&self) {
        let mut data = self.data.lock().expect("JQL watch state lock");
        if data.state == WatchState::Watching {
            data.state = WatchState::Replaced;
            discard_active_data(&mut data);
            self.delivery.terminate(terminal("watch_replaced"));
            self.cancellation.cancel();
        }
    }

    pub(super) fn stop_for_shutdown(&self) {
        let mut data = self.data.lock().expect("JQL watch state lock");
        if data.state == WatchState::Watching {
            data.state = WatchState::Cancelled;
            discard_active_data(&mut data);
            self.delivery.terminate(terminal("watch_cancelled"));
        } else {
            discard_active_data(&mut data);
            self.delivery.notify();
        }
        self.cancellation.cancel();
    }

    pub(super) fn stop_task(&self) {
        self.cancellation.cancel();
    }

    pub(super) fn record_scan(&self, matches: Vec<IssueMatch>) -> bool {
        let mut data = self.data.lock().expect("JQL watch state lock");
        if data.state != WatchState::Watching || self.cancellation.is_cancelled() {
            return false;
        }

        let watch_id = self.id.to_string();
        let Some(report) = self.delivery.enqueue_available(
            matches.into_iter().map(|issue| (issue.id.clone(), issue)),
            |_, issue| {
                let matched_at = timestamp_now();
                PendingEvent::new(
                    Uuid::new_v4().to_string(),
                    matched_at.clone(),
                    json!({
                        "watch_id":watch_id,
                        "issue":issue,
                        "matched_at":matched_at
                    }),
                )
            },
        ) else {
            return false;
        };
        data.last_poll_error = None;
        data.backpressure = report.backpressured();
        if report.inserted == 0 {
            self.delivery.notify();
        }
        true
    }

    pub(super) fn record_failed_scan(&self) -> bool {
        let mut data = self.data.lock().expect("JQL watch state lock");
        if data.state != WatchState::Watching || self.cancellation.is_cancelled() {
            return false;
        }
        data.last_poll_error = Some(POLL_FAILURE.to_owned());
        self.delivery.notify();
        true
    }
}

fn terminal(reason: &str) -> Terminal {
    Terminal::new(
        Error::new(-32023, "JQL watch is unavailable"),
        Error::with_data(
            -32023,
            "JQL watch is no longer available",
            json!({"reason":reason}),
        ),
    )
}

fn discard_active_data(data: &mut WatchData) {
    data.jql = None;
    data.backpressure = false;
    data.last_poll_error = None;
}
