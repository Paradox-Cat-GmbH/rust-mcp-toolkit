use super::api::{MAX_WATCH_ID_BYTES, WatchScope, WatchSnapshot, WatchState, validate_ttl};
use super::entry::WatchEntry;
use super::poll::poll_watch;
use git_support::RepoIdentity;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use watch_support::{LeaseError, WatchLease};

const MAX_RETAINED_WATCHES: usize = 32;

#[derive(Clone)]
pub(crate) struct MergeWatchRegistry {
    inner: Arc<RegistryInner>,
}

struct RegistryInner {
    watches: Mutex<RegistryState>,
    shutdown: CancellationToken,
    timeout: Duration,
    poll_interval: Duration,
    poll_interval_seconds: u64,
}

#[derive(Default)]
struct RegistryState {
    watches: HashMap<Uuid, Arc<WatchEntry>>,
    next_sequence: u64,
}

impl MergeWatchRegistry {
    pub(crate) fn new(timeout: Duration, poll_interval_seconds: u64) -> Self {
        Self {
            inner: Arc::new(RegistryInner {
                watches: Mutex::new(RegistryState::default()),
                shutdown: CancellationToken::new(),
                timeout,
                poll_interval: Duration::from_secs(poll_interval_seconds),
                poll_interval_seconds,
            }),
        }
    }

    pub(crate) async fn create(
        &self,
        repo: RepoIdentity,
        pr: Option<u64>,
        ttl_seconds: Option<u64>,
    ) -> Result<WatchSnapshot, String> {
        let ttl_seconds = validate_ttl(pr, ttl_seconds)?;
        if self.inner.shutdown.is_cancelled() {
            return Err("Merge-watch service is shutting down".into());
        }
        let canonical_repo = repo.to_string();

        loop {
            let handle_to_join = {
                let mut registry = self
                    .inner
                    .watches
                    .lock()
                    .expect("merge-watch registry lock");
                if self.inner.shutdown.is_cancelled() {
                    return Err("Merge-watch service is shutting down".into());
                }
                for entry in registry.watches.values() {
                    entry.expire_if_due();
                }

                if let Some(pr) = pr
                    && let Some(existing) = registry.watches.values().find(|entry| {
                        let snapshot = entry.current_snapshot();
                        snapshot.scope == WatchScope::PullRequest
                            && snapshot.repo == canonical_repo
                            && snapshot.pr == Some(pr)
                            && matches!(snapshot.state, WatchState::Watching | WatchState::Merged)
                    })
                {
                    return Ok(existing.status_snapshot());
                }

                if registry.watches.len() < MAX_RETAINED_WATCHES {
                    let sequence = registry.next_sequence;
                    registry.next_sequence = registry.next_sequence.wrapping_add(1);
                    let (entry, snapshot) = WatchEntry::new(
                        repo.clone(),
                        pr,
                        ttl_seconds,
                        self.inner.poll_interval_seconds,
                        sequence,
                        self.inner.shutdown.child_token(),
                    );
                    let task = tokio::spawn(poll_watch(
                        Arc::clone(&entry),
                        repo.clone(),
                        self.inner.timeout,
                        self.inner.poll_interval,
                    ));
                    entry.set_task(task);
                    let watch_id =
                        Uuid::parse_str(&snapshot.watch_id).expect("new UUID watch id is valid");
                    let status = entry.status_snapshot();
                    registry.watches.insert(watch_id, entry);
                    return Ok(status);
                }

                let oldest_terminal = registry
                    .watches
                    .iter()
                    .filter(|(_, entry)| {
                        entry.expire_if_due();
                        matches!(
                            entry.current_snapshot().state,
                            WatchState::Cancelled | WatchState::Expired
                        )
                    })
                    .min_by_key(|(_, entry)| entry.sequence)
                    .map(|(id, _)| *id);
                let Some(oldest_terminal) = oldest_terminal else {
                    return Err(format!(
                        "Maximum of {MAX_RETAINED_WATCHES} live merge watches reached"
                    ));
                };
                let entry = registry
                    .watches
                    .remove(&oldest_terminal)
                    .expect("selected terminal watch exists");
                entry.stop_task();
                entry.take_task()
            };

            if let Some(task) = handle_to_join {
                let _ = task.await;
            }
            if self.inner.shutdown.is_cancelled() {
                return Err("Merge-watch service is shutting down".into());
            }
        }
    }

    pub(crate) fn status(&self, watch_id: &str) -> Result<WatchSnapshot, String> {
        let entry = self.find_watch(watch_id)?;
        entry.expire_if_due();
        Ok(entry.status_snapshot())
    }

    pub(crate) async fn cancel(&self, watch_id: &str) -> Result<WatchSnapshot, String> {
        let entry = self.find_watch(watch_id)?;
        entry.expire_if_due();
        entry.cancel_by_request();
        if let Some(task) = entry.take_task() {
            let _ = task.await;
        }
        entry.expire_if_due();
        Ok(entry.status_snapshot())
    }

    /// Acquire the single active Events stream permitted for a live watch.
    /// Subscribe while holding the snapshot lock so a racing merge is either
    /// already visible or pending on the state receiver.
    pub(crate) fn acquire_event_stream(&self, watch_id: &str) -> Result<WatchLease, String> {
        if self.inner.shutdown.is_cancelled() {
            return Err("Merge-watch service is shutting down".into());
        }
        let entry = self.find_watch(watch_id)?;
        entry.expire_if_due();

        let mut snapshot = entry.snapshot.lock().expect("merge-watch snapshot lock");
        if entry
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
            && snapshot.state != WatchState::Expired
        {
            entry.set_terminal(&mut snapshot, WatchState::Expired);
        }
        match snapshot.state {
            WatchState::Watching | WatchState::Merged => {}
            WatchState::Cancelled => return Err("Watch is cancelled".into()),
            WatchState::Expired => return Err("Watch has expired".into()),
        }

        let lease =
            entry
                .delivery
                .acquire(entry.cancellation.clone())
                .map_err(|error| match error {
                    LeaseError::AlreadyActive => {
                        "An Events stream is already active for this watch".to_owned()
                    }
                    LeaseError::Unavailable => match snapshot.state {
                        WatchState::Cancelled => "Watch is cancelled".to_owned(),
                        WatchState::Expired => "Watch has expired".to_owned(),
                        WatchState::Watching | WatchState::Merged => {
                            "Merge-watch service is shutting down".to_owned()
                        }
                    },
                })?;
        drop(snapshot);
        Ok(lease)
    }

    pub(crate) fn shared_shutdown_token(&self) -> CancellationToken {
        self.inner.shutdown.clone()
    }

    /// Begin process-wide shutdown before a transport drains long-lived event
    /// requests. `shutdown` later joins all poller jobs after the transport has
    /// drained.
    pub(crate) fn begin_shutdown(&self) {
        self.inner.shutdown.cancel();
    }

    pub(crate) async fn shutdown(&self) {
        self.begin_shutdown();
        let entries = {
            let registry = self
                .inner
                .watches
                .lock()
                .expect("merge-watch registry lock");
            registry.watches.values().cloned().collect::<Vec<_>>()
        };
        for entry in &entries {
            entry.expire_if_due();
            entry.stop_for_shutdown();
        }
        let tasks = entries
            .iter()
            .filter_map(|entry| entry.take_task())
            .collect::<Vec<_>>();
        for task in tasks {
            let _ = task.await;
        }
    }

    fn find_watch(&self, watch_id: &str) -> Result<Arc<WatchEntry>, String> {
        if watch_id.len() > MAX_WATCH_ID_BYTES {
            return Err("watch_id must be a UUID".into());
        }
        let id = Uuid::parse_str(watch_id).map_err(|_| "watch_id must be a UUID".to_owned())?;
        self.inner
            .watches
            .lock()
            .expect("merge-watch registry lock")
            .watches
            .get(&id)
            .cloned()
            .ok_or_else(|| "Unknown watch_id".to_owned())
    }
}

impl Drop for RegistryInner {
    fn drop(&mut self) {
        self.shutdown.cancel();
        if let Ok(registry) = self.watches.get_mut() {
            for entry in registry.watches.values() {
                entry.cancellation.cancel();
            }
        }
    }
}
