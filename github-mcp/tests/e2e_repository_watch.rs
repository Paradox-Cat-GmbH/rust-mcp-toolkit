//! Production MCP/stdio boundary tests for repository-wide merge watches.
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]
#![cfg(unix)]

#[path = "support/response.rs"]
mod response;
#[path = "support/stdio_client.rs"]
mod stdio_client;
#[path = "support/stdio_events.rs"]
mod stdio_events;
#[path = "support/mod.rs"]
mod support;
#[path = "support/tool_listing.rs"]
mod tool_listing;
#[path = "support/watch_environment.rs"]
mod watch_environment;

use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

use response::{is_tool_error, tool_text, watch_record};
use stdio_client::StdioClient;
use stdio_events::SUBSCRIPTION_ID;
use support::environment::{IsolatedEnvironment, write_executable};
use watch_environment::{recorded_child_pid, wait_for_child_exit};

const GH_TOKEN: &str = "SYNTHETIC_GH_REPOSITORY_WATCH_TOKEN_DO_NOT_PUBLISH";
const EVENT_NAME: &str = "github.pr.merged";
const GRAPHQL_QUERY: &str = "query ($owner: String!, $name: String!, $cursor: String) { repository(owner: $owner, name: $name) { pullRequests(states: MERGED, first: 10, after: $cursor, orderBy: {field: UPDATED_AT, direction: DESC}) { nodes { number mergedAt mergeCommit { oid } url baseRefName headRefName updatedAt } pageInfo { hasNextPage endCursor } } } }";
const OLD_MERGE_AT: &str = "2020-01-02T03:04:05Z";
const OLD_UPDATE_AT: &str = "2099-01-01T00:00:10Z";
const SAME_MERGE_AT: &str = "2099-01-01T00:00:04.123456Z";

struct Fixture {
    root: IsolatedEnvironment,
    bin: PathBuf,
    call_log_dir: PathBuf,
    page_one: PathBuf,
    page_two: PathBuf,
    page_directory: PathBuf,
    fail_second_page: PathBuf,
    pid_file: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = IsolatedEnvironment::new().unwrap();
        let bin = root.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let call_log_dir = root.path().join("gh-calls");
        std::fs::create_dir(&call_log_dir).unwrap();
        let page_directory = root.path().join("pages");
        std::fs::create_dir(&page_directory).unwrap();
        write_executable(&bin.join("gh"), GRAPHQL_GH).unwrap();
        let fixture = Self {
            call_log_dir,
            page_one: root.path().join("page-one.json"),
            page_two: root.path().join("page-two.json"),
            page_directory,
            fail_second_page: root.path().join("fail-second-page"),
            pid_file: root.path().join("gh-pid"),
            root,
            bin,
        };
        fixture.set_old_merge_pages();
        fixture
    }

    fn command(&self, args: &[&str], extra_env: &[(&str, &str)]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_github-mcp"));
        self.root
            .configure_command(&mut command, &self.bin)
            .args(["--timeout-seconds", "5", "--merge-poll-seconds", "1"])
            .args(["--allow-repo", "ghe.example/approved/only"])
            .args(args)
            .env("CALL_LOG_DIR", &self.call_log_dir)
            .env("PAGE_ONE", &self.page_one)
            .env("PAGE_TWO", &self.page_two)
            .env("PAGE_DIR", &self.page_directory)
            .env("FAIL_SECOND_PAGE", &self.fail_second_page)
            .env("PID_FILE", &self.pid_file)
            .env("GH_TOKEN", GH_TOKEN)
            .env("GH_REPO", "AMBIENT_OWNER/AMBIENT_REPO")
            .env("GH_HOST", "ambient.example.invalid")
            .env("GH_PROMPT_DISABLED", "0")
            .env("GH_PAGER", "less")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        for (key, value) in extra_env {
            command.env(key, value);
        }
        command
    }

    async fn client(&self, args: &[&str]) -> StdioClient {
        self.client_with_env(args, &[]).await
    }

    async fn client_with_env(&self, args: &[&str], extra_env: &[(&str, &str)]) -> StdioClient {
        StdioClient::spawn(self.command(args, extra_env)).await
    }

    fn log(&self) -> String {
        let mut records = std::fs::read_dir(&self.call_log_dir)
            .unwrap()
            .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
            .collect::<Vec<_>>();
        records.sort();
        records.concat()
    }

    fn set_old_merge_pages(&self) {
        self.set_pages(vec![old_merge()], vec![]);
    }

    fn set_live_pages(&self, mut additional: Vec<Value>) {
        let mut first = vec![old_merge()];
        first.append(&mut additional);
        first.extend([
            pull_request(102, SAME_MERGE_AT, "release/1"),
            pull_request(101, SAME_MERGE_AT, "main"),
        ]);
        let second = vec![
            pull_request(101, SAME_MERGE_AT, "main"),
            pull_request(103, "2099-01-01T00:00:03Z", "development"),
        ];
        self.set_pages(first, second);
    }

    fn set_pages(&self, mut first: Vec<Value>, second: Vec<Value>) {
        first.sort_by(|left, right| right["updatedAt"].as_str().cmp(&left["updatedAt"].as_str()));
        write_json_atomically(
            &self.page_one,
            &repository_page(first, true, Some("next-cursor")),
        );
        write_json_atomically(
            &self.page_two,
            &repository_page(second, false, Some("last-cursor")),
        );
    }

    fn set_literal_cursor_pages(&self, cursor: &str) {
        write_json_atomically(
            &self.page_one,
            &repository_page(vec![old_merge()], true, Some(cursor)),
        );
        write_json_atomically(
            &self.page_directory.join(format!("{cursor}.json")),
            &repository_page(vec![], false, None),
        );
    }

    fn set_many_merge_pages(&self, count: usize) {
        let latest = chrono::DateTime::parse_from_rfc3339("2099-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let nodes = (1..=count)
            .map(|number| {
                let merged_at = (latest - chrono::Duration::seconds(number as i64))
                    .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true);
                pull_request(number as u64, &merged_at, "main")
            })
            .collect::<Vec<_>>();
        let page_count = nodes.len().div_ceil(10);
        for (page_number, page_nodes) in nodes.chunks(10).enumerate() {
            let has_next = page_number + 1 < page_count;
            let cursor = if has_next {
                format!("capacity-{}", page_number + 1)
            } else {
                "capacity-end".into()
            };
            let path = if page_number == 0 {
                self.page_one.clone()
            } else {
                self.page_directory
                    .join(format!("capacity-{page_number}.json"))
            };
            write_json_atomically(
                &path,
                &repository_page(page_nodes.to_vec(), has_next, Some(&cursor)),
            );
        }
    }

    fn set_second_page_failure(&self, fail: bool) {
        if fail {
            std::fs::write(&self.fail_second_page, "fail\n").unwrap();
        } else if self.fail_second_page.exists() {
            std::fs::remove_file(&self.fail_second_page).unwrap();
        }
    }
}

// This fake checks argv only; it does not emulate gh's typed-field coercion.
const GRAPHQL_GH: &str = r##"#!/bin/sh
{
  printf 'CALL\nGH_PROMPT_DISABLED=%s\nGH_PAGER=%s\nGH_TOKEN=%s\nGH_REPO=%s\nGH_HOST=%s\n' \
    "$GH_PROMPT_DISABLED" "$GH_PAGER" "$GH_TOKEN" "$GH_REPO" "$GH_HOST"
  for arg do printf 'ARG=%s\n' "$arg"; done
} > "$CALL_LOG_DIR/call-$$"
[ "$1" = api ] && [ "$2" = graphql ] || exit 64
previous=
owner_seen=0
name_seen=0
query_seen=0
cursor=
for arg do
  case "$arg" in
    --field|--field=*) exit 64 ;;
    query=*|owner=*|name=*|cursor=*)
      [ "$previous" = --raw-field ] || exit 64
      case "$arg" in
        owner=*) owner_seen=1 ;;
        name=*) name_seen=1 ;;
        query=*) query_seen=1 ;;
        cursor=*) cursor=${arg#cursor=} ;;
      esac
      ;;
  esac
  previous=$arg
done
[ "$owner_seen" -eq 1 ] && [ "$name_seen" -eq 1 ] && [ "$query_seen" -eq 1 ] || exit 64
if [ "$BLOCK_QUERY" = 1 ]; then
  printf '%s\n' "$$" > "$PID_FILE"
  exec /bin/sleep 15
fi
if [ "$cursor" = next-cursor ] && [ -e "$FAIL_SECOND_PAGE" ]; then
  printf 'private stdout token=%s\n' "$GH_TOKEN"
  printf 'private stderr token=%s\n' "$GH_TOKEN" >&2
  exit 17
fi
case "$cursor" in
  next-cursor) /bin/cat "$PAGE_TWO" ;;
  "") /bin/cat "$PAGE_ONE" ;;
  *) /bin/cat "$PAGE_DIR/$cursor.json" ;;
esac
"##;

fn pull_request(number: u64, merged_at: &str, base: &str) -> Value {
    json!({
        "number":number,
        "mergedAt":merged_at,
        "updatedAt":merged_at,
        "mergeCommit":null,
        "url":format!("https://ghe.example/team/repo/pull/{number}"),
        "baseRefName":base,
        "headRefName":format!("feature/{number}")
    })
}

fn old_merge() -> Value {
    let mut old = pull_request(7, OLD_MERGE_AT, "main");
    old["updatedAt"] = json!(OLD_UPDATE_AT);
    old
}

fn repository_page(nodes: Vec<Value>, has_next_page: bool, end_cursor: Option<&str>) -> Value {
    json!({
        "data":{
            "repository":{
                "pullRequests":{
                    "nodes":nodes,
                    "pageInfo":{
                        "hasNextPage":has_next_page,
                        "endCursor":end_cursor
                    }
                }
            }
        }
    })
}

fn write_json_atomically(path: &std::path::Path, value: &Value) {
    let temp_path = path.with_extension("json.tmp");
    std::fs::write(&temp_path, serde_json::to_vec(value).unwrap()).unwrap();
    std::fs::rename(temp_path, path).unwrap();
}

async fn wait_for_watch(
    client: &mut StdioClient,
    watch_id: &str,
    mut predicate: impl FnMut(&Value) -> bool,
) -> Value {
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let response = client
                .call_tool(
                    "pr_merge_watch",
                    json!({"action":"status","watch_id":watch_id}),
                )
                .await;
            assert!(!is_tool_error(&response), "{response}");
            let snapshot = watch_record(&response);
            if predicate(&snapshot) {
                return snapshot;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("watch {watch_id} did not reach the expected status"))
}

async fn create_watch(client: &mut StdioClient) -> Value {
    let response = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"create","repo":"GHE.EXAMPLE/Team/Repo"}),
        )
        .await;
    assert!(!is_tool_error(&response), "{response}");
    watch_record(&response)
}

async fn open_stream(client: &mut StdioClient, watch_id: &str, id: Value) {
    client
        .begin_request(
            "events/stream",
            json!({"name":EVENT_NAME,"arguments":{"watch_id":watch_id}}),
            id.clone(),
        )
        .await;
    let active = client
        .wait_for_method("notifications/events/active", &id)
        .await;
    assert_eq!(active["params"]["_meta"][SUBSCRIPTION_ID], id);
}

async fn next_merge(client: &mut StdioClient, subscription_id: &Value, watch_id: &str) -> Value {
    let event = client
        .wait_for_method("notifications/events/event", subscription_id)
        .await;
    let payload = &event["params"]["data"];
    assert_eq!(event["params"]["name"], EVENT_NAME);
    assert_eq!(payload["watch_id"], watch_id);
    assert_eq!(payload["repo"], "ghe.example/team/repo");
    assert_eq!(event["params"]["cursor"], Value::Null);
    assert_eq!(
        event["params"]["_meta"][SUBSCRIPTION_ID],
        subscription_id.clone()
    );
    let number = payload["pr_number"].as_u64().unwrap();
    assert_eq!(
        event["params"]["eventId"],
        format!(
            "ghe.example/team/repo:{number}:{}",
            payload["merged_at"].as_str().unwrap()
        )
    );
    event
}

async fn wait_for_merge(
    client: &mut StdioClient,
    subscription_id: &Value,
    watch_id: &str,
    expected_pr: u64,
) -> Value {
    let event = next_merge(client, subscription_id, watch_id).await;
    assert_eq!(event["params"]["data"]["pr_number"], expected_pr);
    event
}

async fn wait_for_merges(
    client: &mut StdioClient,
    subscription_id: &Value,
    watch_id: &str,
    count: usize,
) -> Vec<u64> {
    let mut numbers = Vec::with_capacity(count);
    let mut seen = BTreeSet::new();
    for _ in 0..count {
        let event = next_merge(client, subscription_id, watch_id).await;
        let payload = &event["params"]["data"];
        let number = payload["pr_number"].as_u64().unwrap();
        assert!(seen.insert(number), "duplicate PR merge event: {event}");
        numbers.push(number);
    }
    numbers
}

async fn disconnect_stream(client: &mut StdioClient, id: Value) {
    client
        .notify(
            "notifications/cancelled",
            json!({"requestId":id,"reason":"watch test ended"}),
        )
        .await;
}

async fn assert_no_event(client: &mut StdioClient, subscription_id: Value, duration: Duration) {
    let waiting = client.wait_for_method("notifications/events/event", &subscription_id);
    assert!(
        tokio::time::timeout(duration, waiting).await.is_err(),
        "unexpected merge event on subscription {subscription_id}"
    );
}

// Requirement: (GHMCP-014) | specs/github-mcp/spec.md#requirement-ghmcp-014-continuous-repository-merge-watches
// Repository mode has no TTL, has an explicit repository scope, starts immediately, and does not replay merges from before creation.
// Scenario: (GHMCP-014-a) | specs/github-mcp/spec.md#scenario-repository-watch-scope-and-lifetime
// Omitting pr creates an unexpiring repository watch, while fixed-repository schemas stay pinned and repository TTLs are rejected.
// Scenario: (GHMCP-014-b) | specs/github-mcp/spec.md#scenario-all-new-merges-are-found-across-pages
// The fixed native GraphQL query follows opaque string-valued cursors through all relevant pages, excludes old merges, and emits any base branch without duplicate IDs.
// Scenario: (GHMCP-014-e) | specs/github-mcp/spec.md#scenario-independent-watchers-survive-stream-disconnects
// Same-repository create calls have distinct IDs, each receives every new merge, stream disconnect/reconnect retains the producer, and cancelling one watcher leaves the other live.
// Requirement: (GHMCP-015) | specs/github-mcp/spec.md#requirement-ghmcp-015-read-and-watch-host-authorization
// Repository-wide watches use the same host-scoped authorization before polling.
// Scenario: (GHMCP-015-e) | specs/github-mcp/spec.md#scenario-approved-additional-host-repository-watches-start
// A host-matched allow-list authorizes a repository-wide watch and its poll for a different repository on that host.
// Proves: The production stdio server uses startup host authorization for Enterprise repository watches and creates independent nonexpiring pollers that deliver fresh multi-page merges across stream disconnects and explicit sibling cancellation.
// Flow: Launch with env_clear, temporary HOME/GH_CONFIG_DIR, fake-only PATH, and a --allow-repo entry for another repository on ghe.example; reject repository TTL shapes, create two same-repository watches, drive multi-page merges through separate streams, disconnect/reconnect one stream, cancel that watch, and prove its peer continues.
#[tokio::test]
async fn repository_watch_scans_pages_and_delivers_across_stream_disconnects() {
    let fixture = Fixture::new();
    let mut client = fixture.client(&[]).await;

    let listed = client.list_tools().await;
    assert!(listed.get("error").is_none(), "{listed}");
    let tool = &listed["result"]["tools"][1];
    let create_schemas = tool["inputSchema"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|schema| schema["properties"]["action"]["enum"][0] == "create")
        .collect::<Vec<_>>();
    assert_eq!(create_schemas.len(), 2);
    let repository_schema = create_schemas
        .iter()
        .find(|schema| schema["properties"].get("pr").is_none())
        .unwrap();
    assert_eq!(repository_schema["required"], json!(["action", "repo"]));
    assert!(repository_schema["properties"].get("ttl_seconds").is_none());

    for invalid in [
        json!({"action":"create","repo":"example-owner/example-repo","ttl_seconds":86_400}),
        json!({"action":"create","repo":"example-owner/example-repo","pr":null}),
        json!({"action":"create","repo":"example-owner/example-repo","pr":0}),
    ] {
        let response = client.call_tool("pr_merge_watch", invalid).await;
        assert!(
            is_tool_error(&response),
            "invalid request was accepted: {response}"
        );
    }
    assert!(fixture.log().is_empty(), "invalid requests must not run gh");

    let first = create_watch(&mut client).await;
    let second = create_watch(&mut client).await;
    let first_id = first["watch_id"].as_str().unwrap().to_owned();
    let second_id = second["watch_id"].as_str().unwrap().to_owned();
    assert_ne!(first_id, second_id, "repository watches are independent");
    for created in [&first, &second] {
        assert_eq!(created["repo"], "ghe.example/team/repo");
        assert_eq!(created["scope"], "repository");
        assert_eq!(created["state"], "watching");
        assert!(created.get("pr").is_none());
        assert!(created.get("expires_at").is_none());
        assert_eq!(created["event"], EVENT_NAME);
        assert_eq!(created["event_args"]["watch_id"], created["watch_id"]);
    }

    let first_ready = wait_for_watch(&mut client, &first_id, |snapshot| {
        snapshot["last_checked_at"].is_string()
    })
    .await;
    assert_eq!(first_ready["state"], "watching");
    assert!(first_ready.get("expires_at").is_none());
    assert_eq!(first_ready["last_error"], Value::Null, "{}", fixture.log());

    let initial_log = fixture.log();
    assert!(
        initial_log.contains("ARG=--hostname\nARG=ghe.example\n"),
        "{initial_log}"
    );
    assert!(initial_log.contains(&format!("ARG=--raw-field\nARG=query={GRAPHQL_QUERY}\n")));
    assert!(
        initial_log.contains("ARG=--raw-field\nARG=owner=team\nARG=--raw-field\nARG=name=repo\n")
    );
    assert!(initial_log.contains("ARG=--raw-field\nARG=cursor=next-cursor\n"));
    assert!(initial_log.contains("GH_PROMPT_DISABLED=1\nGH_PAGER=cat\n"));
    assert!(initial_log.contains(&format!("GH_TOKEN={GH_TOKEN}\n")));
    assert!(!initial_log.contains("ARG=--repo\n"));

    let first_stream = json!("repo-first-stream");
    let second_stream = json!("repo-second-stream");
    open_stream(&mut client, &first_id, first_stream.clone()).await;
    open_stream(&mut client, &second_id, second_stream.clone()).await;

    fixture.set_live_pages(vec![]);
    let expected_initial = BTreeSet::from([101, 102, 103]);
    assert_eq!(
        wait_for_merges(&mut client, &first_stream, &first_id, 3)
            .await
            .into_iter()
            .collect::<BTreeSet<_>>(),
        expected_initial
    );
    assert_eq!(
        wait_for_merges(&mut client, &second_stream, &second_id, 3)
            .await
            .into_iter()
            .collect::<BTreeSet<_>>(),
        expected_initial
    );
    // Let a later complete scan observe the same set. Deduplication is by the
    // canonical repo/PR/mergedAt event id, not by the wakeup channel version.
    let before_dedup = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"status","watch_id":first_id}),
        )
        .await;
    let before_dedup = watch_record(&before_dedup);
    wait_for_watch(&mut client, &first_id, |snapshot| {
        snapshot["last_checked_at"] != before_dedup["last_checked_at"]
            && snapshot["last_error"] == Value::Null
    })
    .await;
    assert_no_event(
        &mut client,
        first_stream.clone(),
        Duration::from_millis(200),
    )
    .await;

    // Cancelling a stream releases only its lease. The watch scans the later
    // merge without a subscriber, and the next stream drains that pending item.
    disconnect_stream(&mut client, first_stream.clone()).await;
    let offline = wait_for_watch(&mut client, &first_id, |snapshot| {
        snapshot["events_stream_active"] == false
    })
    .await;
    fixture.set_live_pages(vec![pull_request(
        104,
        "2099-01-01T00:00:05Z",
        "hotfix/production",
    )]);
    wait_for_watch(&mut client, &first_id, |snapshot| {
        snapshot["last_checked_at"] != offline["last_checked_at"]
            && snapshot["events_stream_active"] == false
    })
    .await;
    let fourth = wait_for_merge(&mut client, &second_stream, &second_id, 104).await;
    assert_eq!(fourth["params"]["data"]["base_branch"], "hotfix/production");
    let reconnected_stream = json!("repo-reconnected-stream");
    open_stream(&mut client, &first_id, reconnected_stream.clone()).await;
    wait_for_merge(&mut client, &reconnected_stream, &first_id, 104).await;

    disconnect_stream(&mut client, reconnected_stream.clone()).await;
    let offline = wait_for_watch(&mut client, &first_id, |snapshot| {
        snapshot["events_stream_active"] == false
    })
    .await;
    fixture.set_live_pages(vec![
        pull_request(105, "2099-01-01T00:00:06Z", "maintenance"),
        pull_request(104, "2099-01-01T00:00:05Z", "hotfix/production"),
    ]);
    let queued_without_stream = wait_for_watch(&mut client, &first_id, |snapshot| {
        snapshot["last_checked_at"] != offline["last_checked_at"]
    })
    .await;
    assert_eq!(queued_without_stream["last_error"], Value::Null);
    assert_eq!(queued_without_stream["events_stream_active"], false);
    wait_for_merge(&mut client, &second_stream, &second_id, 105).await;

    let cancelled = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"cancel","watch_id":first_id}),
        )
        .await;
    assert!(!is_tool_error(&cancelled), "{cancelled}");
    assert_eq!(watch_record(&cancelled)["state"], "cancelled");
    let cancelled_stream = json!("cancelled-repo-watch");
    client
        .begin_request(
            "events/stream",
            json!({"name":EVENT_NAME,"arguments":{"watch_id":first_id}}),
            cancelled_stream.clone(),
        )
        .await;
    let unavailable = client.wait_for_id(&cancelled_stream).await;
    assert_eq!(unavailable["error"]["code"], -32023, "{unavailable}");

    fixture.set_live_pages(vec![
        pull_request(106, "2099-01-01T00:00:07Z", "release/next"),
        pull_request(105, "2099-01-01T00:00:06Z", "maintenance"),
        pull_request(104, "2099-01-01T00:00:05Z", "hotfix/production"),
    ]);
    wait_for_merge(&mut client, &second_stream, &second_id, 106).await;
    let second_status = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"status","watch_id":second_id}),
        )
        .await;
    assert_eq!(watch_record(&second_status)["state"], "watching");
    client.close().await;
}

// Requirement: (GHMCP-014) | specs/github-mcp/spec.md#requirement-ghmcp-014-continuous-repository-merge-watches
// Incomplete scans do not acknowledge earlier unseen matches or expose native output.
// Scenario: (GHMCP-014-c) | specs/github-mcp/spec.md#scenario-failed-page-does-not-acknowledge-a-partial-scan
// A later-page failure queues nothing, and a complete retry discovers the earlier-page merge.
// Proves: The production stdio poller retries an incomplete paginated scan without publishing a partial result or leaking fake native output.
// Flow: Launch in a fresh env-cleared temporary environment with only fixture gh on PATH, fail page two after page one contains a fresh merge, assert safe status and no event, then clear the failure and receive both matches.
#[tokio::test]
async fn repository_failed_page_retries_without_partial_delivery() {
    let fixture = Fixture::new();
    fixture.set_second_page_failure(true);
    fixture.set_pages(
        vec![
            old_merge(),
            pull_request(105, "2099-01-01T00:00:06Z", "maintenance"),
        ],
        vec![pull_request(106, "2099-01-01T00:00:05Z", "release/next")],
    );
    let mut client = fixture.client(&[]).await;
    let created = create_watch(&mut client).await;
    let watch_id = created["watch_id"].as_str().unwrap().to_owned();
    let stream = json!("failed-page-stream");
    open_stream(&mut client, &watch_id, stream.clone()).await;

    let safe_error = "native gh repository query exited unsuccessfully";
    let failed = wait_for_watch(&mut client, &watch_id, |snapshot| {
        snapshot["last_error"] == safe_error
    })
    .await;
    let text = serde_json::to_string(&failed).unwrap();
    assert_eq!(failed["state"], "watching");
    assert!(!text.contains(GH_TOKEN));
    assert!(!text.contains("private stdout"));
    assert!(!text.contains("private stderr"));
    assert_no_event(&mut client, stream.clone(), Duration::from_millis(250)).await;

    fixture.set_second_page_failure(false);
    assert_eq!(
        wait_for_merges(&mut client, &stream, &watch_id, 2)
            .await
            .into_iter()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([105, 106])
    );
    let recovered = wait_for_watch(&mut client, &watch_id, |snapshot| {
        snapshot["last_error"] == Value::Null
    })
    .await;
    assert_eq!(recovered["state"], "watching");
    client.close().await;
}

// Requirement: (GHMCP-014) | specs/github-mcp/spec.md#requirement-ghmcp-014-continuous-repository-merge-watches
// Repository and pagination values that resemble typed literals remain strings in GraphQL requests.
// Scenario: (GHMCP-014-b) | specs/github-mcp/spec.md#scenario-all-new-merges-are-found-across-pages
// Numeric-, boolean-, null-, and file-reference-looking values remain unchanged across paginated queries.
// Proves: The production repository watch passes literal-looking repository names and opaque cursors through the MCP boundary as string-valued variables.
// Flow: In an env-cleared temporary home with only fixture gh on PATH, run the four representative repo/cursor pairs serially, verify raw argv and successful scans, cancel each watch, and close the production process.
#[tokio::test]
async fn repository_graphql_string_variables_preserve_literal_looking_values() {
    let fixture = Fixture::new();
    let mut client = fixture.client(&[]).await;
    for (repo_name, cursor) in [
        ("123", "123"),
        ("true", "true"),
        ("null", "null"),
        ("repo", "@opaque-cursor"),
    ] {
        fixture.set_literal_cursor_pages(cursor);
        let response = client
            .call_tool(
                "pr_merge_watch",
                json!({"action":"create","repo":format!("example-owner/{repo_name}")}),
            )
            .await;
        assert!(!is_tool_error(&response), "{response}");
        let created = watch_record(&response);
        assert_eq!(
            created["repo"],
            format!("github.com/example-owner/{repo_name}")
        );
        let watch_id = created["watch_id"].as_str().unwrap().to_owned();
        let cursor_arg = format!("ARG=--raw-field\nARG=cursor={cursor}\n");
        tokio::time::timeout(Duration::from_secs(8), async {
            while !fixture.log().contains(&cursor_arg) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("fake gh receives the paginated cursor");

        let scanned = wait_for_watch(&mut client, &watch_id, |snapshot| {
            snapshot["last_checked_at"].is_string() && snapshot["last_error"] == Value::Null
        })
        .await;
        assert_eq!(scanned["state"], "watching");

        let log = fixture.log();
        assert!(!log.contains("ARG=--field\n"), "{log}");
        assert!(
            log.contains(&format!(
                "ARG=--raw-field\nARG=owner=example-owner\nARG=--raw-field\nARG=name={repo_name}\n"
            )),
            "{log}"
        );
        assert!(
            log.contains(&format!("ARG=--raw-field\nARG=cursor={cursor}\n")),
            "{log}"
        );
        let cancelled = client
            .call_tool(
                "pr_merge_watch",
                json!({"action":"cancel","watch_id":watch_id}),
            )
            .await;
        assert_eq!(watch_record(&cancelled)["state"], "cancelled");
    }
    client.close().await;
}

// Requirement: (GHMCP-014) | specs/github-mcp/spec.md#requirement-ghmcp-014-continuous-repository-merge-watches
// Pending-event backlog capacity remains observable while accepted batches recover without loss.
// Scenario: (GHMCP-014-d) | specs/github-mcp/spec.md#scenario-bounded-repository-delivery-reports-backpressure
// A scan with more matches than the pending FIFO can hold reports backpressure, queues only its oldest fitting batch, then rediscovers and delivers the remainder after a subscriber drains it.
// Proves: The production stdio boundary bounds repository event storage, surfaces backpressure in status, validates the complete scan before acknowledging a bounded prefix, and eventually drains every match.
// Flow: In an env-cleared temporary home with only fixture gh on PATH, serve 257 matches over 10-node pages, verify backpressure, then drain the oldest 256 and the recovered remainder before shutdown.
#[tokio::test]
async fn repository_delivery_capacity_reports_backpressure_and_recovers() {
    let fixture = Fixture::new();
    fixture.set_many_merge_pages(257);
    let mut client = fixture.client(&[]).await;
    let created = create_watch(&mut client).await;
    let watch_id = created["watch_id"].as_str().unwrap().to_owned();

    let overloaded = wait_for_watch(&mut client, &watch_id, |snapshot| {
        snapshot["last_error"] == "repository event backlog is full"
    })
    .await;
    assert_eq!(overloaded["state"], "watching");
    assert_eq!(overloaded["scope"], "repository");
    assert!(overloaded.get("expires_at").is_none());
    let stream_id = json!("repository-capacity-stream");
    open_stream(&mut client, &watch_id, stream_id.clone()).await;
    assert_eq!(
        wait_for_merges(&mut client, &stream_id, &watch_id, 256).await,
        (2..=257).rev().collect::<Vec<_>>()
    );
    let remaining = wait_for_merge(&mut client, &stream_id, &watch_id, 1).await;
    assert_eq!(
        remaining["params"]["data"]["merged_at"],
        "2098-12-31T23:59:59Z"
    );
    let recovered = wait_for_watch(&mut client, &watch_id, |snapshot| {
        snapshot["last_error"] == Value::Null
    })
    .await;
    assert_eq!(recovered["state"], "watching");
    client.close().await;
}

// Requirement: (GHMCP-014) | specs/github-mcp/spec.md#requirement-ghmcp-014-continuous-repository-merge-watches
// Repository-mode jobs remain process-owned, are not tied to a logical MCP session, and stop on explicit cancellation or server shutdown.
// Scenario: (GHMCP-014-a) | specs/github-mcp/spec.md#scenario-repository-watch-scope-and-lifetime
// Fixed-repository create omits repo but still creates a nonexpiring repository-scoped watch, and supplied repo overrides are rejected.
// Scenario: (GHMCP-014-f) | specs/github-mcp/spec.md#scenario-repository-watch-jobs-stop-on-server-shutdown
// Server shutdown cancels and joins a repository poller and its blocked direct GraphQL child without waiting for a TTL.
// Proves: The production fixed-repository stdio binary retains pinned schema targeting in repository mode and cancels its blocked direct GraphQL child during process shutdown without relying on a repository TTL.
// Flow: In an env-cleared temporary home/config with fake-only PATH, start fixed mode with a blocked fake child, inspect schema/overrides, create a nonexpiring watch, then send stdio exit and reap the child.
#[tokio::test]
async fn fixed_repository_watch_schema_and_shutdown_are_process_scoped() {
    let fixture = Fixture::new();
    let mut client = fixture
        .client_with_env(
            &["--fixed-repo", "GHE.EXAMPLE/Team/Repo"],
            &[("BLOCK_QUERY", "1")],
        )
        .await;
    let listed = client.list_tools().await;
    let create_schemas = listed["result"]["tools"][1]["inputSchema"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|schema| schema["properties"]["action"]["enum"][0] == "create")
        .collect::<Vec<_>>();
    assert_eq!(create_schemas.len(), 2);
    for schema in create_schemas {
        assert!(schema["properties"].get("repo").is_none());
    }

    for repo in [json!("ghe.example/team/repo"), Value::Null] {
        let response = client
            .call_tool("pr_merge_watch", json!({"action":"create","repo":repo}))
            .await;
        assert!(
            is_tool_error(&response),
            "fixed repo override was accepted: {response}"
        );
        assert!(tool_text(&response).contains("repo is not accepted"));
    }
    assert!(fixture.log().is_empty());

    let created = client
        .call_tool("pr_merge_watch", json!({"action":"create"}))
        .await;
    assert!(!is_tool_error(&created), "{created}");
    let watch = watch_record(&created);
    assert_eq!(watch["repo"], "ghe.example/team/repo");
    assert_eq!(watch["scope"], "repository");
    assert!(watch.get("expires_at").is_none());
    tokio::time::timeout(Duration::from_secs(2), async {
        while !fixture.pid_file.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("fake gh should record its pid before blocking");
    let pid = recorded_child_pid(&fixture.pid_file);
    assert!(fixture.log().contains("ARG=--hostname\nARG=ghe.example\n"));

    client.close().await;
    wait_for_child_exit(pid).await;
}
