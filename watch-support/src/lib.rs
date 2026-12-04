//! Reusable, transport-agnostic MCP Events protocol support for watch services.
//!
//! Sources own their domain state and provide a per-subscription lease; adapters
//! supply request metadata, cancellation, and a notification sink.

mod catalog;
mod delivery;
mod error;
mod negotiation;
mod stream;

pub use catalog::{EventCatalog, EventDescriptor};
pub use delivery::{
    DeliveryCapacity, DeliveryStats, EnqueueReport, LeaseError, MAX_PENDING_EVENTS, MAX_SEEN_KEYS,
    WatchBuffer, WatchLease,
};
pub use error::Error;
pub use negotiation::{EVENTS_EXTENSION, advertised_extension, supports_events};
pub use stream::{EventLease, EventSource, NotificationSink, PendingEvent, Terminal, stream};
