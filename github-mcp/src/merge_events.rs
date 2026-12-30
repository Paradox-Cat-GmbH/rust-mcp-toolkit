use crate::merge_watch::MergeWatchRegistry;
use rmcp::{
    ErrorData,
    model::{CustomRequest, CustomResult},
    service::{RequestContext, RoleServer},
};
use serde_json::{Value, json};
use std::sync::OnceLock;
use uuid::Uuid;
use watch_support::{Error, EventCatalog, EventDescriptor, EventSource, WatchLease};

const EVENT_NAME: &str = "github.pr.merged";

pub(crate) async fn on_custom_request(
    request: CustomRequest,
    context: RequestContext<RoleServer>,
    watches: MergeWatchRegistry,
) -> Result<CustomResult, ErrorData> {
    let shutdown = watches.shared_shutdown_token();
    watch_support::on_rmcp_custom_request(request, context, event_catalog(), &watches, &shutdown)
        .await
}

pub(crate) fn advertised_extension() -> Value {
    watch_support::advertised_extension()
}

fn event_catalog() -> &'static EventCatalog {
    static CATALOG: OnceLock<EventCatalog> = OnceLock::new();
    CATALOG.get_or_init(|| EventCatalog::new(vec![EventDescriptor::new(
        EVENT_NAME,
        "A monitored pull request was confirmed merged by a native GitHub read.",
        vec!["push".to_owned()],
        json!({
            "type":"object",
            "properties":{"watch_id":{"type":"string","format":"uuid"}},
            "required":["watch_id"],
            "additionalProperties":false
        }),
        json!({
            "type":"object",
            "properties":{
                "watch_id":{"type":"string","format":"uuid"},
                "repo":{"type":"string"},
                "pr_number":{"type":"integer","minimum":1},
                "merged_at":{"type":"string","format":"date-time"},
                "url":{"type":"string","format":"uri"},
                "base_branch":{"type":"string"},
                "head_branch":{"type":"string"},
                "merge_commit":{"type":["string","null"]}
            },
            "required":["watch_id","repo","pr_number","merged_at","url","base_branch","head_branch","merge_commit"],
            "additionalProperties":false
        }),
    )]))
}

impl EventSource for MergeWatchRegistry {
    type Arguments = String;
    type Lease = WatchLease;

    fn parse_arguments(
        &self,
        _event_name: &str,
        arguments: &Value,
    ) -> Result<Self::Arguments, Error> {
        watch_support::parse_watch_id_argument(arguments, |watch_id| {
            Uuid::parse_str(watch_id).map(|id| id.to_string())
        })
    }

    fn acquire(&self, _event_name: &str, watch_id: Self::Arguments) -> Result<Self::Lease, Error> {
        self.acquire_event_stream(&watch_id)
            .map_err(|error| map_watch_error(&error))
    }
}

fn map_watch_error(error: &str) -> Error {
    if error == "Unknown watch_id" || error == "Watch is cancelled" || error == "Watch has expired"
    {
        Error::new(-32023, "Merge watch is unavailable")
    } else if error == "An Events stream is already active for this watch" {
        Error::new(-32024, "Events stream is already active")
    } else {
        Error::new(-32000, "Events service is unavailable")
    }
}
