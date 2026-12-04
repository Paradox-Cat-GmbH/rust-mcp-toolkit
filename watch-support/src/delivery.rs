use crate::stream::{EventLease, PendingEvent, Terminal};
use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

pub const MAX_PENDING_EVENTS: usize = 256;
pub const MAX_SEEN_KEYS: usize = 16 * 1024;

#[derive(Clone)]
pub struct WatchBuffer {
    inner: Arc<BufferInner>,
}

struct BufferInner {
    state: Mutex<DeliveryState>,
    updates: watch::Sender<u64>,
}

#[derive(Default)]
struct DeliveryState {
    active_lease: bool,
    terminal: Option<Terminal>,
    pending: VecDeque<PendingEvent>,
    seen_keys: HashSet<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseError {
    Unavailable,
    AlreadyActive,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EnqueueReport {
    pub inserted: usize,
    pub pending_full: bool,
    pub seen_full: bool,
}

impl EnqueueReport {
    pub fn backpressured(&self) -> bool {
        self.pending_full || self.seen_full
    }
}

pub struct DeliveryStats {
    pub active_lease: bool,
    pub pending: usize,
    pub seen: usize,
}

pub struct DeliveryCapacity {
    pub seen_keys: HashSet<String>,
    pub pending_remaining: usize,
    pub seen_remaining: usize,
}

pub struct WatchLease {
    buffer: WatchBuffer,
    cancellation: CancellationToken,
    receiver: watch::Receiver<u64>,
}

impl WatchBuffer {
    pub fn new(baseline_keys: impl IntoIterator<Item = String>) -> Self {
        let (updates, _) = watch::channel(0);
        Self {
            inner: Arc::new(BufferInner {
                state: Mutex::new(DeliveryState {
                    seen_keys: baseline_keys.into_iter().collect(),
                    ..DeliveryState::default()
                }),
                updates,
            }),
        }
    }

    fn lock_state(&self) -> MutexGuard<'_, DeliveryState> {
        self.inner.state.lock().expect("watch delivery lock")
    }

    pub fn stats(&self) -> DeliveryStats {
        let state = self.lock_state();
        DeliveryStats {
            active_lease: state.active_lease,
            pending: state.pending.len(),
            seen: state.seen_keys.len(),
        }
    }

    pub fn capacity(&self) -> DeliveryCapacity {
        let state = self.lock_state();
        DeliveryCapacity {
            seen_keys: state.seen_keys.clone(),
            pending_remaining: MAX_PENDING_EVENTS.saturating_sub(state.pending.len()),
            seen_remaining: MAX_SEEN_KEYS.saturating_sub(state.seen_keys.len()),
        }
    }

    pub fn enqueue(&self, key: impl Into<String>, event: PendingEvent) -> Option<EnqueueReport> {
        self.enqueue_available([(key.into(), event)], |_, event| event)
    }

    /// Queue the oldest unseen candidates that fit, leaving excess keys unseen.
    pub fn enqueue_available<T>(
        &self,
        candidates: impl IntoIterator<Item = (String, T)>,
        mut make_event: impl FnMut(&str, T) -> PendingEvent,
    ) -> Option<EnqueueReport> {
        let mut state = self.lock_state();
        if state.terminal.is_some() {
            return None;
        }

        let mut report = EnqueueReport::default();
        for (key, candidate) in candidates {
            if state.seen_keys.contains(&key) {
                continue;
            }
            let pending_full = state.pending.len() >= MAX_PENDING_EVENTS;
            let seen_full = state.seen_keys.len() >= MAX_SEEN_KEYS;
            if pending_full || seen_full {
                report.pending_full |= pending_full;
                report.seen_full |= seen_full;
                continue;
            }
            let event = make_event(&key, candidate);
            state.seen_keys.insert(key.clone());
            state.pending.push_back(event);
            report.inserted += 1;
        }
        drop(state);
        if report.inserted != 0 {
            self.notify();
        }
        Some(report)
    }

    pub fn acquire(&self, cancellation: CancellationToken) -> Result<WatchLease, LeaseError> {
        let mut state = self.lock_state();
        if cancellation.is_cancelled() || state.terminal.is_some() {
            return Err(LeaseError::Unavailable);
        }
        if state.active_lease {
            return Err(LeaseError::AlreadyActive);
        }
        state.active_lease = true;
        let receiver = self.inner.updates.subscribe();
        Ok(WatchLease {
            buffer: self.clone(),
            cancellation,
            receiver,
        })
    }

    /// Clear delivery state and make the terminal outcome visible without
    /// releasing an active lease; the lease is released only when it is dropped.
    pub fn terminate(&self, terminal: Terminal) {
        let mut state = self.lock_state();
        state.terminal = Some(terminal);
        state.pending.clear();
        state.seen_keys.clear();
        drop(state);
        self.notify();
    }

    pub fn notify(&self) {
        self.inner
            .updates
            .send_modify(|revision| *revision = revision.wrapping_add(1));
    }

    fn terminal(&self) -> Option<Terminal> {
        self.lock_state().terminal.clone()
    }

    fn pending_event(&self) -> Option<PendingEvent> {
        self.lock_state().pending.front().cloned()
    }

    fn acknowledge(&self, event_id: &str) {
        let mut state = self.lock_state();
        let acknowledged = state
            .pending
            .front()
            .is_some_and(|event| event.event_id == event_id);
        if acknowledged {
            state.pending.pop_front();
        }
        drop(state);
        if acknowledged {
            self.notify();
        }
    }

    fn release(&self) {
        self.lock_state().active_lease = false;
    }
}

impl EventLease for WatchLease {
    fn cancellation_token(&self) -> CancellationToken {
        self.cancellation.clone()
    }

    fn terminal(&self) -> Option<Terminal> {
        self.buffer.terminal()
    }

    async fn wait_for_change(&mut self) -> bool {
        if self.receiver.changed().await.is_err() {
            return false;
        }
        self.receiver.borrow_and_update();
        true
    }

    fn pending_event(&self) -> Option<PendingEvent> {
        self.buffer.pending_event()
    }

    fn acknowledge(&self, event_id: &str) {
        self.buffer.acknowledge(event_id);
    }
}

impl Drop for WatchLease {
    fn drop(&mut self) {
        self.buffer.release();
    }
}
