use crate::response::{is_tool_error, watch_record};
use crate::stdio_client::StdioClient;
use serde_json::{Value, json};
use std::time::Duration;

pub(crate) async fn wait_for_watch_state(
    client: &mut StdioClient,
    watch_id: &str,
    expected_state: &str,
) -> Value {
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            let response = client
                .call_tool(
                    "pr_merge_watch",
                    json!({"action":"status","watch_id":watch_id}),
                )
                .await;
            assert!(!is_tool_error(&response), "{response}");
            let snapshot = watch_record(&response);
            if snapshot["state"] == expected_state {
                return snapshot;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("watch {watch_id} did not reach {expected_state}"))
}
