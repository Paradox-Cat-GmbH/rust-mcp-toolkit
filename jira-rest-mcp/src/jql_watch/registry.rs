use super::api::{
    IssueMatch, MAX_WATCHES, WatchSnapshot, WatchState, parse_watch_id, validate_jql,
};
use super::entry::WatchEntry;
use super::{poll, scan};
use crate::rest::Jira;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use watch_support::{Error, WatchLease};

const MAX_WATCHES_ERROR: &str = "Maximum of 32 retained JQL watches reached";

#[derive(Clone)]
pub(crate) struct JqlWatchRegistry {
    inner: Arc<RegistryInner>,
}

struct RegistryInner {
    watches: Mutex<RegistryState>,
    creation_gate: tokio::sync::Mutex<()>,
    shutdown: CancellationToken,
    jira: Option<Jira>,
    poll_interval: Duration,
    poll_interval_seconds: u64,
    scan_timeout: Duration,
}

#[derive(Default)]
struct RegistryState {
    watches: VecDeque<Arc<WatchEntry>>,
}

impl RegistryState {
    fn remove_oldest_terminal(&mut self, exclude: Option<Uuid>) -> Option<Arc<WatchEntry>> {
        let index = self
            .watches
            .iter()
            .position(|entry| Some(entry.id) != exclude && entry.state() != WatchState::Watching)?;
        self.watches.remove(index)
    }
}

pub(crate) struct CreatedWatch {
    pub(crate) snapshot: WatchSnapshot,
    pub(crate) matches: Vec<IssueMatch>,
    pub(crate) replaced_watch_id: Option<String>,
}

impl JqlWatchRegistry {
    pub(crate) fn new(
        jira: Option<Jira>,
        poll_interval_seconds: u64,
        scan_timeout: Duration,
    ) -> Self {
        Self {
            inner: Arc::new(RegistryInner {
                watches: Mutex::new(RegistryState::default()),
                creation_gate: tokio::sync::Mutex::new(()),
                shutdown: CancellationToken::new(),
                jira,
                poll_interval: Duration::from_secs(poll_interval_seconds),
                poll_interval_seconds,
                scan_timeout,
            }),
        }
    }

    pub(crate) async fn create(
        &self,
        jql: String,
        request_cancellation: &CancellationToken,
    ) -> Result<CreatedWatch, String> {
        self.register(jql, None, request_cancellation).await
    }

    pub(crate) async fn replace(
        &self,
        watch_id: &str,
        jql: String,
        request_cancellation: &CancellationToken,
    ) -> Result<CreatedWatch, String> {
        self.register(jql, Some(watch_id), request_cancellation)
            .await
    }

    async fn register(
        &self,
        jql: String,
        old_watch_id: Option<&str>,
        request_cancellation: &CancellationToken,
    ) -> Result<CreatedWatch, String> {
        validate_jql(&jql).map_err(str::to_owned)?;
        let old_id = old_watch_id
            .map(parse_watch_id)
            .transpose()
            .map_err(str::to_owned)?;
        let _creation = self.creation_lock(request_cancellation).await?;
        let jira = self.require_jira()?;
        let old = match old_id {
            Some(id) => {
                let old = self.find_watch(id)?;
                if old.state() != WatchState::Watching {
                    return Err("JQL watch is not active".into());
                }
                Some(old)
            }
            None => {
                self.ensure_room()?;
                None
            }
        };
        let matches = self.scan_initial(&jira, &jql, request_cancellation).await?;

        let (entry, snapshot, old_task, evicted_task) = {
            let mut registry = self.inner.watches.lock().expect("JQL watch registry lock");
            self.ensure_not_shutting_down()?;

            let old_task = if let (Some(id), Some(old)) = (old_id, old.as_ref()) {
                let current = registry
                    .watches
                    .iter()
                    .find(|entry| entry.id == id && Arc::ptr_eq(entry, old))
                    .ok_or("JQL watch is no longer retained")?;
                if current.state() != WatchState::Watching {
                    return Err("JQL watch is not active".into());
                }
                old.cancel_by_replace();
                old.take_task()
            } else {
                None
            };

            let evicted_task = if registry.watches.len() >= MAX_WATCHES {
                let evicted = registry.remove_oldest_terminal(old_id);
                if let Some(evicted) = evicted {
                    evicted.stop_task();
                    evicted.take_task()
                } else if let Some((id, old)) = old_id.zip(old.as_ref()) {
                    let index = registry
                        .watches
                        .iter()
                        .position(|entry| entry.id == id && Arc::ptr_eq(entry, old))
                        .expect("replacement JQL watch remains registered");
                    let removed = registry
                        .watches
                        .remove(index)
                        .expect("selected replacement slot exists");
                    debug_assert!(Arc::ptr_eq(&removed, old));
                    None
                } else {
                    return Err(MAX_WATCHES_ERROR.into());
                }
            } else {
                None
            };

            let id = Uuid::new_v4();
            let entry = self.make_entry(id, jql, &matches, &jira);
            let snapshot = entry.snapshot();
            registry.watches.push_back(Arc::clone(&entry));
            (entry, snapshot, old_task, evicted_task)
        };

        join_task(evicted_task).await;
        join_task(old_task).await;
        if self.inner.shutdown.is_cancelled() {
            entry.stop_for_shutdown();
            join_task(entry.take_task()).await;
            return Err("JQL watch service is shutting down".into());
        }
        Ok(CreatedWatch {
            snapshot,
            matches,
            replaced_watch_id: old_id.map(|id| id.to_string()),
        })
    }

    pub(crate) fn status(&self, watch_id: &str) -> Result<WatchSnapshot, String> {
        let id = parse_watch_id(watch_id).map_err(str::to_owned)?;
        Ok(self.find_watch(id)?.snapshot())
    }

    pub(crate) async fn cancel(&self, watch_id: &str) -> Result<WatchSnapshot, String> {
        let id = parse_watch_id(watch_id).map_err(str::to_owned)?;
        let entry = self.find_watch(id)?;
        entry.cancel_by_request();
        join_task(entry.take_task()).await;
        Ok(entry.snapshot())
    }

    pub(crate) fn acquire_event_stream(&self, watch_id: &str) -> Result<WatchLease, Error> {
        if self.inner.shutdown.is_cancelled() {
            return Err(Error::new(-32000, "JQL watch service is shutting down"));
        }
        let id = parse_watch_id(watch_id)
            .map_err(|_| Error::invalid_params("watch_id must be a UUID"))?;
        let entry = self
            .inner
            .watches
            .lock()
            .expect("JQL watch registry lock")
            .watches
            .iter()
            .find(|entry| entry.id == id)
            .cloned()
            .ok_or_else(|| Error::new(-32023, "JQL watch is unavailable"))?;
        entry.begin_stream().map_err(|reason| match reason {
            "An Events stream is already active for this watch" => {
                Error::new(-32024, "Events stream is already active")
            }
            _ => Error::new(-32023, "JQL watch is unavailable"),
        })
    }

    pub(crate) fn shared_shutdown_token(&self) -> CancellationToken {
        self.inner.shutdown.clone()
    }

    pub(crate) fn begin_shutdown(&self) {
        self.inner.shutdown.cancel();
    }

    pub(crate) async fn shutdown(&self) {
        self.begin_shutdown();
        let _creation = self.inner.creation_gate.lock().await;
        let entries = self
            .inner
            .watches
            .lock()
            .expect("JQL watch registry lock")
            .watches
            .iter()
            .cloned()
            .collect::<Vec<_>>();
        for entry in &entries {
            entry.stop_for_shutdown();
        }
        for entry in entries {
            join_task(entry.take_task()).await;
        }
    }

    async fn creation_lock<'a>(
        &'a self,
        request_cancellation: &CancellationToken,
    ) -> Result<tokio::sync::MutexGuard<'a, ()>, String> {
        tokio::select! {
            biased;
            _ = request_cancellation.cancelled() => Err("JQL watch request was cancelled".into()),
            _ = self.inner.shutdown.cancelled() => Err("JQL watch service is shutting down".into()),
            guard = self.inner.creation_gate.lock() => Ok(guard),
        }
    }

    fn require_jira(&self) -> Result<Jira, String> {
        self.inner
            .jira
            .clone()
            .ok_or_else(|| "JQL watches require startup --jira-site and JIRA_API_TOKEN".into())
    }

    fn ensure_not_shutting_down(&self) -> Result<(), String> {
        if self.inner.shutdown.is_cancelled() {
            Err("JQL watch service is shutting down".into())
        } else {
            Ok(())
        }
    }

    fn ensure_room(&self) -> Result<(), String> {
        let registry = self.inner.watches.lock().expect("JQL watch registry lock");
        if registry.watches.len() < MAX_WATCHES
            || registry
                .watches
                .iter()
                .any(|entry| entry.state() != WatchState::Watching)
        {
            Ok(())
        } else {
            Err(MAX_WATCHES_ERROR.into())
        }
    }

    fn make_entry(
        &self,
        id: Uuid,
        jql: String,
        matches: &[IssueMatch],
        jira: &Jira,
    ) -> Arc<WatchEntry> {
        let entry = WatchEntry::new(
            id,
            jql,
            matches,
            self.inner.poll_interval_seconds,
            self.inner.shutdown.child_token(),
        );
        entry.set_task(tokio::spawn(poll::poll_watch(
            Arc::clone(&entry),
            jira.clone(),
            self.inner.poll_interval,
            self.inner.scan_timeout,
        )));
        entry
    }

    async fn scan_initial(
        &self,
        jira: &Jira,
        jql: &str,
        request_cancellation: &CancellationToken,
    ) -> Result<Vec<IssueMatch>, String> {
        tokio::select! {
            biased;
            _ = request_cancellation.cancelled() => Err("JQL watch request was cancelled".into()),
            _ = self.inner.shutdown.cancelled() => Err("JQL watch service is shutting down".into()),
            result = tokio::time::timeout(
                self.inner.scan_timeout,
                scan::scan(jira, jql, request_cancellation),
            ) => match result {
                Ok(result) => result,
                Err(_) => Err("Jira search scan exceeded the startup deadline".into()),
            },
        }
    }

    fn find_watch(&self, id: Uuid) -> Result<Arc<WatchEntry>, String> {
        self.inner
            .watches
            .lock()
            .expect("JQL watch registry lock")
            .watches
            .iter()
            .find(|entry| entry.id == id)
            .cloned()
            .ok_or_else(|| "Unknown watch_id".into())
    }
}

impl Drop for RegistryInner {
    fn drop(&mut self) {
        self.shutdown.cancel();
        if let Ok(registry) = self.watches.get_mut() {
            for entry in &registry.watches {
                entry.stop_task();
            }
        }
    }
}

async fn join_task(task: Option<JoinHandle<()>>) {
    if let Some(task) = task {
        let _ = task.await;
    }
}
