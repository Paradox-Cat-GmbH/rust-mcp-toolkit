use super::MergePayload;
use super::api::{WatchScope, WatchSnapshot, WatchState, merge_event_id, timestamp};
use chrono::{DateTime, Utc};
use git_support::RepoIdentity;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use watch_support::{PendingEvent, Terminal, WatchBuffer};

pub(super) struct WatchEntry {
    pub(super) snapshot: Mutex<WatchSnapshot>,
    pub(super) delivery: WatchBuffer,
    pub(super) cancellation: CancellationToken,
    pub(super) scope: WatchScope,
    pub(super) baseline: DateTime<Utc>,
    pub(super) deadline: Option<Instant>,
    pub(super) sequence: u64,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl WatchEntry {
    pub(super) fn new(
        repo: RepoIdentity,
        pr: Option<u64>,
        ttl_seconds: Option<u64>,
        poll_interval_seconds: u64,
        sequence: u64,
        manager_cancellation: CancellationToken,
    ) -> (Arc<Self>, WatchSnapshot) {
        let now = Utc::now();
        let deadline = ttl_seconds.map(|seconds| Instant::now() + Duration::from_secs(seconds));
        let watch_id = Uuid::new_v4().to_string();
        let scope = if pr.is_some() {
            WatchScope::PullRequest
        } else {
            WatchScope::Repository
        };
        let snapshot = WatchSnapshot {
            watch_id,
            repo: repo.to_string(),
            scope,
            pr,
            state: WatchState::Watching,
            events_stream_active: false,
            created_at: timestamp(now),
            expires_at: ttl_seconds
                .map(|seconds| timestamp(now + chrono::Duration::seconds(seconds as i64))),
            poll_interval_seconds,
            last_checked_at: None,
            last_error: None,
            merged_payload: None,
        };
        let entry = Arc::new(Self {
            snapshot: Mutex::new(snapshot.clone()),
            delivery: WatchBuffer::new(std::iter::empty::<String>()),
            cancellation: manager_cancellation,
            scope,
            baseline: now,
            deadline,
            sequence,
            task: Mutex::new(None),
        });
        (entry, snapshot)
    }

    pub(super) fn set_task(&self, task: JoinHandle<()>) {
        *self.task.lock().expect("merge-watch task lock") = Some(task);
    }

    pub(super) fn take_task(&self) -> Option<JoinHandle<()>> {
        self.task.lock().expect("merge-watch task lock").take()
    }

    pub(super) fn current_snapshot(&self) -> WatchSnapshot {
        self.snapshot
            .lock()
            .expect("merge-watch snapshot lock")
            .clone()
    }

    /// Sample lease activity with the snapshot-before-delivery lock order used
    /// by stream acquisition.
    pub(super) fn status_snapshot(&self) -> WatchSnapshot {
        let snapshot = self.snapshot.lock().expect("merge-watch snapshot lock");
        let delivery = self.delivery.stats();
        let mut status = snapshot.clone();
        status.events_stream_active = delivery.active_lease;
        status
    }

    pub(super) fn expire_if_due(&self) {
        if self
            .deadline
            .is_none_or(|deadline| Instant::now() < deadline)
        {
            return;
        }
        let mut snapshot = self.snapshot.lock().expect("merge-watch snapshot lock");
        if snapshot.state == WatchState::Expired {
            return;
        }
        self.set_terminal(&mut snapshot, WatchState::Expired);
    }

    pub(super) fn cancel_by_request(&self) {
        let mut snapshot = self.snapshot.lock().expect("merge-watch snapshot lock");
        if self
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
            && snapshot.state != WatchState::Expired
        {
            self.set_terminal(&mut snapshot, WatchState::Expired);
            return;
        }
        match snapshot.state {
            WatchState::Watching | WatchState::Merged => {
                self.set_terminal(&mut snapshot, WatchState::Cancelled);
            }
            WatchState::Cancelled | WatchState::Expired => self.cancellation.cancel(),
        }
    }

    pub(super) fn stop_task(&self) {
        self.cancellation.cancel();
    }

    pub(super) fn stop_for_shutdown(&self) {
        let mut snapshot = self.snapshot.lock().expect("merge-watch snapshot lock");
        if self
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
            && snapshot.state != WatchState::Expired
        {
            self.set_terminal(&mut snapshot, WatchState::Expired);
        } else if snapshot.state == WatchState::Watching {
            self.set_terminal(&mut snapshot, WatchState::Cancelled);
        }
        self.cancellation.cancel();
    }

    pub(super) fn record_poll(&self, checked_at: String, error: Option<&'static str>) -> bool {
        let mut snapshot = self.snapshot.lock().expect("merge-watch snapshot lock");
        if self.expire_or_reject_update(&mut snapshot) {
            return false;
        }
        snapshot.last_checked_at = Some(checked_at);
        snapshot.last_error = error.map(str::to_owned);
        self.delivery.notify();
        true
    }

    pub(super) fn record_merge(&self, checked_at: String, payload: MergePayload) -> bool {
        let mut snapshot = self.snapshot.lock().expect("merge-watch snapshot lock");
        if self.expire_or_reject_update(&mut snapshot) {
            return false;
        }
        snapshot.state = WatchState::Merged;
        snapshot.last_checked_at = Some(checked_at);
        snapshot.last_error = None;
        let event_id = merge_event_id(&payload);
        let timestamp = payload.merged_at.clone();
        let data = serde_json::to_value(&payload).expect("merge payload is serializable");
        snapshot.merged_payload = Some(payload);
        let enqueued = self
            .delivery
            .enqueue(
                event_id.clone(),
                PendingEvent::new(event_id, timestamp, data),
            )
            .is_some_and(|report| report.inserted != 0);
        if !enqueued {
            self.delivery.notify();
        }
        true
    }

    pub(super) fn repository_scan_capacity(&self) -> (HashSet<String>, usize, &'static str) {
        let capacity = self.delivery.capacity();
        let capacity_error = if capacity.seen_remaining <= capacity.pending_remaining {
            "repository deduplication capacity reached"
        } else {
            "repository event backlog is full"
        };
        (
            capacity.seen_keys,
            capacity.pending_remaining.min(capacity.seen_remaining),
            capacity_error,
        )
    }

    pub(super) fn record_repository_scan(
        &self,
        checked_at: String,
        matches: Result<RepositoryScan, &'static str>,
    ) -> bool {
        let mut snapshot = self.snapshot.lock().expect("merge-watch snapshot lock");
        if self.expire_or_reject_update(&mut snapshot) {
            return false;
        }
        snapshot.last_checked_at = Some(checked_at);

        let notify = match matches {
            Err(error) => {
                snapshot.last_error = Some(error.to_owned());
                true
            }
            Ok(scan) => {
                let Some(report) = self.delivery.enqueue_available(
                    scan.matches.into_iter().map(|payload| {
                        let event_id = merge_event_id(&payload);
                        (event_id, payload)
                    }),
                    |event_id, payload| pending_merge(event_id.to_owned(), payload),
                ) else {
                    return false;
                };
                snapshot.last_error = if report.backpressured() {
                    Some(
                        if report.seen_full {
                            "repository deduplication capacity reached"
                        } else {
                            "repository event backlog is full"
                        }
                        .into(),
                    )
                } else {
                    scan.overflow_error.map(str::to_owned)
                };
                report.inserted == 0
            }
        };
        if notify {
            self.delivery.notify();
        }
        true
    }

    /// Reject updates after cancellation, terminal state, or TTL expiry.
    fn expire_or_reject_update(&self, snapshot: &mut WatchSnapshot) -> bool {
        if snapshot.state != WatchState::Watching || self.cancellation.is_cancelled() {
            return true;
        }
        if self
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.set_terminal(snapshot, WatchState::Expired);
            return true;
        }
        false
    }

    pub(super) fn set_terminal(&self, snapshot: &mut WatchSnapshot, state: WatchState) {
        snapshot.state = state;
        snapshot.last_error = None;
        snapshot.merged_payload = None;
        let reason = match state {
            WatchState::Cancelled => "watch_cancelled",
            WatchState::Expired => "watch_expired",
            WatchState::Watching | WatchState::Merged => unreachable!("terminal watch state"),
        };
        self.delivery.terminate(Terminal::new(
            watch_support::Error::new(-32023, "Merge watch is unavailable"),
            watch_support::Error::with_data(
                -32023,
                "Merge watch is no longer available",
                serde_json::json!({"reason":reason}),
            ),
        ));
        self.cancellation.cancel();
    }
}

fn pending_merge(event_id: String, payload: MergePayload) -> PendingEvent {
    PendingEvent::new(
        event_id,
        payload.merged_at.clone(),
        serde_json::to_value(payload).expect("merge payload is serializable"),
    )
}

pub(super) struct RepositoryScan {
    pub(super) matches: Vec<MergePayload>,
    pub(super) overflow_error: Option<&'static str>,
}
