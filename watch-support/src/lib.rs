//! Reusable, transport-agnostic MCP Events protocol support for watch services.
//!
//! Sources own their domain state and provide a per-subscription lease; adapters
//! supply request metadata, cancellation, and a notification sink.

mod catalog;
mod delivery;
mod error;
mod negotiation;
#[cfg(feature = "rmcp")]
mod rmcp_adapter;
mod stream;

pub use catalog::{EventCatalog, EventDescriptor};
pub use delivery::{
    DeliveryStats, EnqueueReport, LeaseError, MAX_PENDING_EVENTS, MAX_SEEN_KEYS, WatchBuffer,
    WatchLease,
};
pub use error::Error;
pub use negotiation::{EVENTS_EXTENSION, advertised_extension, supports_events};
#[cfg(feature = "rmcp")]
pub use rmcp_adapter::{on_rmcp_custom_request, parse_watch_id_argument, to_rmcp_error};
pub use stream::{EventLease, EventSource, NotificationSink, PendingEvent, Terminal, stream};
