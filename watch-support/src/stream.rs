use crate::Error;
use crate::catalog::{EventCatalog, params_object, reject_unknown};
use serde_json::{Value, json};
use std::future::Future;
use std::time::Duration;
use tokio::time::{Instant, sleep, sleep_until};
use tokio_util::sync::CancellationToken;

const SUBSCRIPTION_ID_META: &str = "io.modelcontextprotocol/subscriptionId";
const DEFAULT_HEARTBEAT_MS: u64 = 15_000;
const MIN_HEARTBEAT_MS: u64 = 1_000;
const MAX_HEARTBEAT_MS: u64 = 60_000;
const TERMINATED_NOTIFICATION_TIMEOUT: Duration = Duration::from_secs(1);

/// A pending source event that the protocol driver can publish and acknowledge.
#[derive(Clone, Debug)]
pub struct PendingEvent {
    /// Stable source-defined event ID.
    pub event_id: String,
    /// Event timestamp rendered as an RFC3339 string.
    pub timestamp: String,
    /// Domain payload encoded as a JSON value.
    pub data: Value,
}

impl PendingEvent {
    /// Creates a pending event envelope from source-owned event data.
    pub fn new(event_id: impl Into<String>, timestamp: impl Into<String>, data: Value) -> Self {
        Self {
            event_id: event_id.into(),
            timestamp: timestamp.into(),
            data,
        }
    }
}

/// Distinct request and notification errors for a terminal source lease.
#[derive(Clone, Debug)]
pub struct Terminal {
    /// Error returned if the lease is already terminal before stream activation.
    pub request_error: Error,
    /// Error included in a best-effort `notifications/events/terminated` message.
    pub notification_error: Error,
}

impl Terminal {
    /// Creates terminal error details for both protocol outcomes.
    pub fn new(request_error: Error, notification_error: Error) -> Self {
        Self {
            request_error,
            notification_error,
        }
    }
}

/// A domain source that acquires a lease for validated Events stream arguments.
pub trait EventSource: Sync {
    /// Validated domain arguments produced before protocol cursor/heartbeat checks.
    type Arguments: Send;
    /// The source-owned stream lease type.
    type Lease: EventLease;

    /// Validates event-specific arguments before the remaining stream options.
    fn parse_arguments(
        &self,
        event_name: &str,
        arguments: &Value,
    ) -> Result<Self::Arguments, Error>;

    /// Acquires the requested event stream, mapping domain failures to protocol errors.
    fn acquire(&self, event_name: &str, arguments: Self::Arguments) -> Result<Self::Lease, Error>;
}

/// Source-owned lifecycle and pending-delivery state for one active stream.
pub trait EventLease: Send {
    /// Cancellation token set when the underlying watch becomes unavailable.
    fn cancellation_token(&self) -> CancellationToken;

    /// Current terminal request/notification errors, if the watch has terminated.
    fn terminal(&self) -> Option<Terminal>;

    /// Waits for a source update and consumes that update notification.
    fn wait_for_change(&mut self) -> impl Future<Output = bool> + Send;

    /// Returns the next event not yet acknowledged by a successful send.
    fn pending_event(&self) -> Option<PendingEvent>;

    /// Acknowledges the source event whose notification send succeeded.
    fn acknowledge(&self, event_id: &str);
}

/// A transport adapter that delivers one custom notification to its request peer.
pub trait NotificationSink: Sync {
    /// Sends a custom notification and reports whether the transport accepted it.
    fn send<'a>(&'a self, method: &'a str, params: Value)
    -> impl Future<Output = bool> + Send + 'a;
}

struct StreamRequest<A> {
    event_name: String,
    arguments: A,
    heartbeat_ms: u64,
}

struct StreamContext<'a, S> {
    sink: &'a S,
    event_name: &'a str,
    subscription_id: &'a Value,
    request_cancellation: &'a CancellationToken,
    shutdown: &'a CancellationToken,
    watch_cancellation: &'a CancellationToken,
    heartbeat: Duration,
}

/// Validates a stream request, owns its lease, and drives the Events lifecycle.
pub async fn stream<S, N>(
    params: &Value,
    catalog: &EventCatalog,
    source: &S,
    sink: &N,
    subscription_id: Value,
    request_cancellation: &CancellationToken,
    shutdown: &CancellationToken,
) -> Result<Value, Error>
where
    S: EventSource,
    N: NotificationSink,
{
    let request = parse_stream_request(params, catalog, |event_name, arguments| {
        source.parse_arguments(event_name, arguments)
    })?;
    let mut lease = source.acquire(&request.event_name, request.arguments)?;
    if let Some(terminal) = lease.terminal() {
        return Err(terminal.request_error);
    }

    let watch_cancellation = lease.cancellation_token();
    let context = StreamContext {
        sink,
        event_name: &request.event_name,
        subscription_id: &subscription_id,
        request_cancellation,
        shutdown,
        watch_cancellation: &watch_cancellation,
        heartbeat: Duration::from_millis(request.heartbeat_ms),
    };

    if !send_notification(
        &context,
        "notifications/events/active",
        json!({
            "cursor":null,
            "truncated":false,
            "heartbeatMs":request.heartbeat_ms,
            "_meta":subscription_meta(&subscription_id)
        }),
    )
    .await
    {
        send_current_termination(&lease, &context).await;
        return Ok(complete_result(&subscription_id));
    }

    publish_pending(&lease, &context).await;
    run_stream_loop(&mut lease, &context).await;
    Ok(complete_result(&subscription_id))
}

fn parse_stream_request<A, F>(
    params: &Value,
    catalog: &EventCatalog,
    parse_arguments: F,
) -> Result<StreamRequest<A>, Error>
where
    F: FnOnce(&str, &Value) -> Result<A, Error>,
{
    let object = params_object(params)?;
    reject_unknown(
        object,
        &[
            "name",
            "arguments",
            "cursor",
            "maxAgeMs",
            "heartbeatMs",
            "_meta",
        ],
    )?;
    let event_name = object.get("name").and_then(Value::as_str);
    if !event_name.is_some_and(|name| catalog.contains_event(name)) {
        return Err(Error::invalid_params(catalog.invalid_name_message()));
    }
    let event_name = event_name.expect("validated event name").to_owned();
    let arguments = object
        .get("arguments")
        .filter(|arguments| arguments.is_object())
        .ok_or_else(|| Error::invalid_params("arguments must be an object"))?;
    let arguments = parse_arguments(&event_name, arguments)?;
    if object.get("cursor").is_some_and(|cursor| !cursor.is_null()) {
        return Err(Error::unsupported_replay());
    }
    match object.get("maxAgeMs") {
        None => {}
        Some(Value::Number(age)) if age.as_u64().is_some() => {}
        _ => {
            return Err(Error::invalid_params(
                "maxAgeMs must be a nonnegative integer",
            ));
        }
    }
    let requested_heartbeat = match object.get("heartbeatMs") {
        None => None,
        Some(Value::Number(heartbeat)) => Some(
            heartbeat
                .as_u64()
                .filter(|value| *value > 0)
                .ok_or_else(|| Error::invalid_params("heartbeatMs must be a positive integer"))?,
        ),
        _ => {
            return Err(Error::invalid_params(
                "heartbeatMs must be a positive integer",
            ));
        }
    };
    let heartbeat_ms = requested_heartbeat
        .unwrap_or(DEFAULT_HEARTBEAT_MS)
        .clamp(MIN_HEARTBEAT_MS, MAX_HEARTBEAT_MS);
    Ok(StreamRequest {
        event_name,
        arguments,
        heartbeat_ms,
    })
}

async fn run_stream_loop<L, S>(lease: &mut L, context: &StreamContext<'_, S>)
where
    L: EventLease,
    S: NotificationSink,
{
    let mut heartbeat_at = Instant::now() + context.heartbeat;
    loop {
        if send_current_termination(lease, context).await {
            break;
        }

        let wake = tokio::select! {
            biased;
            _ = context.request_cancellation.cancelled() => StreamWake::RequestCancelled,
            _ = context.shutdown.cancelled() => StreamWake::Shutdown,
            _ = context.watch_cancellation.cancelled() => StreamWake::WatchCancelled,
            _ = sleep_until(heartbeat_at) => StreamWake::Heartbeat,
            changed = lease.wait_for_change() => StreamWake::Changed(changed),
        };

        match wake {
            StreamWake::RequestCancelled | StreamWake::Shutdown => break,
            StreamWake::WatchCancelled => {
                send_current_termination(lease, context).await;
                break;
            }
            StreamWake::Heartbeat => {
                if !send_notification(
                    context,
                    "notifications/events/heartbeat",
                    json!({"cursor":null,"_meta":subscription_meta(context.subscription_id)}),
                )
                .await
                {
                    send_current_termination(lease, context).await;
                    break;
                }
                heartbeat_at += context.heartbeat;
                if heartbeat_at <= Instant::now() {
                    heartbeat_at = Instant::now() + context.heartbeat;
                }
            }
            StreamWake::Changed(false) => break,
            StreamWake::Changed(true) => {
                if send_current_termination(lease, context).await {
                    break;
                }
                publish_pending(lease, context).await;
            }
        }
    }
}

enum StreamWake {
    RequestCancelled,
    Shutdown,
    WatchCancelled,
    Heartbeat,
    Changed(bool),
}

async fn publish_pending<L, S>(lease: &L, context: &StreamContext<'_, S>)
where
    L: EventLease,
    S: NotificationSink,
{
    while let Some(event) = lease.pending_event() {
        let params = json!({
            "eventId":event.event_id,
            "name":context.event_name,
            "timestamp":event.timestamp,
            "data":event.data,
            "cursor":null,
            "_meta":subscription_meta(context.subscription_id)
        });
        if !send_notification(context, "notifications/events/event", params).await {
            return;
        }
        lease.acknowledge(&event.event_id);
    }
}

async fn send_notification<S: NotificationSink>(
    context: &StreamContext<'_, S>,
    method: &str,
    params: Value,
) -> bool {
    if context.request_cancellation.is_cancelled()
        || context.shutdown.is_cancelled()
        || context.watch_cancellation.is_cancelled()
    {
        return false;
    }
    let send = context.sink.send(method, params);
    tokio::select! {
        biased;
        _ = context.request_cancellation.cancelled() => false,
        _ = context.shutdown.cancelled() => false,
        _ = context.watch_cancellation.cancelled() => false,
        result = send => result,
    }
}

async fn send_current_termination<L, S>(lease: &L, context: &StreamContext<'_, S>) -> bool
where
    L: EventLease,
    S: NotificationSink,
{
    let Some(terminal) = lease.terminal() else {
        return false;
    };
    send_terminated(
        context.sink,
        context.subscription_id,
        &terminal.notification_error,
        context.request_cancellation,
        context.shutdown,
    )
    .await;
    true
}

async fn send_terminated<S: NotificationSink>(
    sink: &S,
    subscription_id: &Value,
    error: &Error,
    request_cancellation: &CancellationToken,
    shutdown: &CancellationToken,
) {
    let params = json!({
        "error":error.as_value(),
        "_meta":subscription_meta(subscription_id)
    });
    let send = sink.send("notifications/events/terminated", params);
    tokio::select! {
        biased;
        _ = request_cancellation.cancelled() => {},
        _ = shutdown.cancelled() => {},
        result = send => { let _ = result; },
        _ = sleep(TERMINATED_NOTIFICATION_TIMEOUT) => {},
    }
}

fn subscription_meta(subscription_id: &Value) -> Value {
    json!({SUBSCRIPTION_ID_META:subscription_id})
}

fn complete_result(subscription_id: &Value) -> Value {
    json!({
        "resultType":"complete",
        "_meta":subscription_meta(subscription_id)
    })
}
