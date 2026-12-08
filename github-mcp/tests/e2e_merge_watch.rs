//! Production MCP/stdio boundary tests for GitHub PR merge watches.
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]
#![cfg(unix)]

#[path = "support/response.rs"]
mod response;
#[path = "support/stdio_client.rs"]
mod stdio_client;
#[path = "support/mod.rs"]
mod support;
#[path = "support/tool_listing.rs"]
mod tool_listing;
#[path = "support/watch_environment.rs"]
mod watch_environment;
#[path = "support/watch_state.rs"]
mod watch_state;

use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

use response::{is_tool_error, tool_text, watch_record};
use stdio_client::StdioClient;
use support::environment::{IsolatedEnvironment, write_executable};
use watch_environment::{recorded_child_pid, wait_for_child_exit};
use watch_state::wait_for_watch_state as status_until;

const GH_TOKEN: &str = "SYNTHETIC_GH_TOKEN_DO_NOT_PUBLISH_31";
const GITHUB_TOKEN: &str = "SYNTHETIC_GITHUB_TOKEN_DO_NOT_PUBLISH_32";
const GH_SESSION_TOKEN: &str = "SYNTHETIC_GH_SESSION_TOKEN_DO_NOT_PUBLISH_35";
const GH_ENTERPRISE_TOKEN: &str = "SYNTHETIC_GH_ENTERPRISE_TOKEN_DO_NOT_PUBLISH_33";
const GITHUB_ENTERPRISE_TOKEN: &str = "SYNTHETIC_GITHUB_ENTERPRISE_TOKEN_DO_NOT_PUBLISH_34";

struct Fixture {
    root: IsolatedEnvironment,
    bin: PathBuf,
    log: PathBuf,
    pid_file: PathBuf,
}

impl Fixture {
    fn new(gh_script: &str) -> Self {
        let root = IsolatedEnvironment::new().unwrap();
        let bin = root.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let gh = bin.join("gh");
        write_executable(&gh, gh_script).unwrap();
        let log = root.path().join("gh-log");
        let pid_file = root.path().join("gh-pid");
        Self {
            root,
            bin,
            log,
            pid_file,
        }
    }

    fn command(&self, args: &[&str], extra_env: &[(&str, &str)]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_github-mcp"));
        self.root
            .configure_command(&mut command, &self.bin)
            .args(["--timeout-seconds", "5", "--merge-poll-seconds", "1"])
            .args(args)
            .env("LOG", &self.log)
            .env("PID_FILE", &self.pid_file)
            .env("FIRST_FILE", self.root.path().join("first-attempt"))
            .env("SECOND_FILE", self.root.path().join("second-attempt"))
            .env("GH_TOKEN", GH_TOKEN)
            .env("GITHUB_TOKEN", GITHUB_TOKEN)
            .env("GH_SESSION_TOKEN", GH_SESSION_TOKEN)
            .env("GH_ENTERPRISE_TOKEN", GH_ENTERPRISE_TOKEN)
            .env("GITHUB_ENTERPRISE_TOKEN", GITHUB_ENTERPRISE_TOKEN)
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

    async fn client(&self, args: &[&str], extra_env: &[(&str, &str)]) -> StdioClient {
        StdioClient::spawn(self.command(args, extra_env)).await
    }

    fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }
}

fn response_contains_secret(response: &Value) -> bool {
    let response = serde_json::to_string(response).unwrap();
    [
        GH_TOKEN,
        GITHUB_TOKEN,
        GH_SESSION_TOKEN,
        GH_ENTERPRISE_TOKEN,
        GITHUB_ENTERPRISE_TOKEN,
    ]
    .iter()
    .any(|secret| response.contains(secret))
}

async fn wait_for_log_count(fixture: &Fixture, expected: usize) {
    wait_for_log_count_timeout(fixture, expected, Duration::from_secs(2)).await;
}

async fn wait_for_log_count_timeout(fixture: &Fixture, expected: usize, timeout: Duration) {
    tokio::time::timeout(timeout, async {
        loop {
            if fixture.log().matches("CALL\n").count() >= expected {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "expected {expected} native gh calls; log: {}",
            fixture.log()
        )
    });
}

async fn status_until_error(
    client: &mut StdioClient,
    watch_id: &str,
    expected_error: &str,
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
            if snapshot["last_error"] == expected_error {
                return snapshot;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("watch {watch_id} did not report {expected_error}"))
}

const LOGGING_GH: &str = r#"#!/bin/sh
{
  printf 'CALL\n'
  printf 'GH_PROMPT_DISABLED=%s\n' "$GH_PROMPT_DISABLED"
  printf 'GH_PAGER=%s\n' "$GH_PAGER"
  printf 'GH_TOKEN=%s\n' "$GH_TOKEN"
  printf 'GH_REPO=%s\n' "$GH_REPO"
  printf 'GH_HOST=%s\n' "$GH_HOST"
  for arg do printf 'ARG=%s\n' "$arg"; done
} >> "$LOG"
printf '%s\n' "$FAKE_RESPONSE"
"#;

const BLOCKING_GH: &str = r#"#!/bin/sh
printf '%s\n' "$$" > "$PID_FILE"
{
  printf 'CALL\n'
  printf 'GH_PROMPT_DISABLED=%s\n' "$GH_PROMPT_DISABLED"
  printf 'GH_PAGER=%s\n' "$GH_PAGER"
  printf 'GH_TOKEN=%s\n' "$GH_TOKEN"
  printf 'GH_REPO=%s\n' "$GH_REPO"
  printf 'GH_HOST=%s\n' "$GH_HOST"
  for arg do printf 'ARG=%s\n' "$arg"; done
} >> "$LOG"
exec /bin/sleep 15
"#;

const FAIL_MISMATCH_THEN_MERGE_GH: &str = r#"#!/bin/sh
{
  printf 'CALL\n'
  printf 'GH_PROMPT_DISABLED=%s\n' "$GH_PROMPT_DISABLED"
  printf 'GH_PAGER=%s\n' "$GH_PAGER"
  printf 'GH_TOKEN=%s\n' "$GH_TOKEN"
  printf 'GH_REPO=%s\n' "$GH_REPO"
  printf 'GH_HOST=%s\n' "$GH_HOST"
  for arg do printf 'ARG=%s\n' "$arg"; done
} >> "$LOG"
if [ ! -e "$FIRST_FILE" ]; then
  : > "$FIRST_FILE"
  printf 'private stdout token=%s\n' "$GH_TOKEN"
  printf 'private stderr token=%s\n' "$GH_TOKEN" >&2
  exit 17
fi
if [ ! -e "$SECOND_FILE" ]; then
  : > "$SECOND_FILE"
  printf '%s\n' "$MISMATCH_RESPONSE"
  exit 0
fi
printf '%s\n' "$FAKE_RESPONSE"
"#;

const PR_NUMBER_AWARE_GH: &str = r#"#!/bin/sh
printf 'CALL\n' >> "$LOG"
printf '{"number":%s,"state":"MERGED","mergedAt":"2026-11-25T01:02:03Z","mergeCommit":null,"url":"https://github.com/example-owner/example-repo/pull/%s","baseRefName":"main","headRefName":"topic"}\n' "$3" "$3"
"#;

// Requirement: (GHMCP-013) | specs/github-mcp/spec.md#requirement-ghmcp-013-pr-merge-watches-and-mcp-events
// Registration is immediate and canonical duplicates reuse one shared in-memory watch.
// Scenario: (GHMCP-013-a) | specs/github-mcp/spec.md#scenario-immediate-idempotent-watch-registration
// Create returns an event registration before a blocked native query completes, and a canonical duplicate reuses its ID and expiry.
// Scenario: (GHMCP-013-f) | specs/github-mcp/spec.md#scenario-cancellation-invalidates-active-and-merged-watches
// Explicit cancellation stops and joins the direct native child without a late status update.
// Requirement: (GHMCP-015) | specs/github-mcp/spec.md#requirement-ghmcp-015-read-and-watch-host-authorization
// Host authorization is checked before watch registration or polling.
// Scenario: (GHMCP-015-c) | specs/github-mcp/spec.md#scenario-unapproved-additional-host-watches-fail-before-registration
// An unapproved additional host is rejected without a watch registration or native poll and without exposing its host or credentials.
// Scenario: (GHMCP-015-d) | specs/github-mcp/spec.md#scenario-approved-additional-host-explicit-pr-watches-start
// A host-matched allow-list authorizes explicit-PR watch creation for a different repository on that host.
// Proves: An unapproved Enterprise host is rejected without a poll, a host-scoped startup allow-list authorizes an explicit-PR watch for another repository on that host, and the production tool still registers immediately, preserves one poller across duplicates, and cancels its blocked child.
// Flow: With synthetic public and Enterprise credentials in an env-cleared temporary home/config and fake-only PATH, reject a private host, start with an allow-list entry for another repo on the approved host, create/duplicate/cancel an explicit-PR watch, inspect status/argv, reap the child, then close stdio.
#[tokio::test]
async fn control_registration_is_immediate_idempotent_and_cancellable() {
    let fixture = Fixture::new(BLOCKING_GH);
    let mut unauthorized = fixture.client(&[], &[]).await;
    let denied = unauthorized
        .call_tool(
            "pr_merge_watch",
            json!({
                "action":"create",
                "repo":"PRIVATE-GHE.EXAMPLE/Team/Repo",
                "pr":42,
                "ttl_seconds":30
            }),
        )
        .await;
    assert!(is_tool_error(&denied), "unapproved Enterprise watch ran");
    let denial = tool_text(&denied);
    assert!(denial.contains("Enterprise host"), "{denial}");
    assert!(!denial.contains("private-ghe.example"), "{denial}");
    for credential in [
        GH_TOKEN,
        GITHUB_TOKEN,
        GH_SESSION_TOKEN,
        GH_ENTERPRISE_TOKEN,
        GITHUB_ENTERPRISE_TOKEN,
    ] {
        assert!(!denial.contains(credential), "credential leaked: {denial}");
    }
    assert!(fixture.log().is_empty(), "rejected watch must not run gh");
    unauthorized.close().await;

    let mut client = fixture
        .client(&["--allow-repo", "ghe.example/approved/only"], &[])
        .await;
    let create = json!({
        "action":"create",
        "repo":"GHE.EXAMPLE/Team/Repo",
        "pr":42,
        "ttl_seconds":30
    });
    let response = tokio::time::timeout(
        Duration::from_secs(2),
        client.call_tool("pr_merge_watch", create.clone()),
    )
    .await
    .expect("watch registration must not wait for fake gh");
    assert!(!is_tool_error(&response), "{response}");
    let created = watch_record(&response);
    assert_eq!(created["repo"], "ghe.example/team/repo");
    assert_eq!(created["pr"], 42);
    assert_eq!(created["poll_interval_seconds"], 1);
    assert_eq!(created["event"], "github.pr.merged");
    assert_eq!(created["event_args"]["watch_id"], created["watch_id"]);
    assert!(created["watch_id"].as_str().unwrap().len() == 36);
    assert!(chrono::DateTime::parse_from_rfc3339(created["created_at"].as_str().unwrap()).is_ok());
    assert!(chrono::DateTime::parse_from_rfc3339(created["expires_at"].as_str().unwrap()).is_ok());
    assert_eq!(created["last_checked_at"], Value::Null);
    assert!(!response_contains_secret(&response));

    wait_for_log_count(&fixture, 1).await;
    let expected_log = format!(
        "CALL\nGH_PROMPT_DISABLED=1\nGH_PAGER=cat\nGH_TOKEN={GH_TOKEN}\nGH_REPO=AMBIENT_OWNER/AMBIENT_REPO\nGH_HOST=ambient.example.invalid\nARG=pr\nARG=view\nARG=42\nARG=--repo\nARG=ghe.example/team/repo\nARG=--json\nARG=number,state,mergedAt,mergeCommit,url,baseRefName,headRefName\n"
    );
    assert_eq!(fixture.log(), expected_log);

    tokio::time::sleep(Duration::from_millis(1_150)).await;
    assert_eq!(
        fixture.log().matches("CALL\n").count(),
        1,
        "queries may not overlap"
    );
    let duplicate = client
        .call_tool(
            "pr_merge_watch",
            json!({
                "action":"create",
                "repo":"ghe.example/team/repo",
                "pr":42,
                "ttl_seconds":60
            }),
        )
        .await;
    assert!(!is_tool_error(&duplicate), "{duplicate}");
    let reused = watch_record(&duplicate);
    assert_eq!(reused["watch_id"], created["watch_id"]);
    assert_eq!(reused["expires_at"], created["expires_at"]);
    assert!(!response_contains_secret(&duplicate));

    let status = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"status","watch_id":created["watch_id"]}),
        )
        .await;
    assert_eq!(watch_record(&status)["state"], "watching");
    let cancelled = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"cancel","watch_id":created["watch_id"]}),
        )
        .await;
    assert!(!is_tool_error(&cancelled), "{cancelled}");
    assert_eq!(watch_record(&cancelled)["state"], "cancelled");
    assert!(!response_contains_secret(&cancelled));
    wait_for_child_exit(recorded_child_pid(&fixture.pid_file)).await;
    let after_cancel = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"status","watch_id":created["watch_id"]}),
        )
        .await;
    assert_eq!(watch_record(&after_cancel)["state"], "cancelled");
    assert_eq!(fixture.log().matches("CALL\n").count(), 1);
    client.close().await;
}

// Requirement: (GHMCP-013) | specs/github-mcp/spec.md#requirement-ghmcp-013-pr-merge-watches-and-mcp-events
// Native failures stay private, mismatched targets are retried, and a valid response confirms merged state.
// Scenario: (GHMCP-013-b) | specs/github-mcp/spec.md#scenario-native-polling-confirms-merged-pull-requests
// A canonical --repo query accepts only the matching PR response and bounds the cached merge fields.
// Scenario: (GHMCP-013-c) | specs/github-mcp/spec.md#scenario-native-query-errors-remain-private-and-retry
// Private process output and a mismatched PR number update safe errors, then a later valid response confirms the merge.
// Proves: The production stdio poller retries a private native failure and wrong-target response no earlier than the configured interval, uses the pinned canonical repository despite hostile ambient targeting, and caches a valid merge without requiring mergeCommit.
// Flow: In an env-cleared temporary home/config with fake-only PATH, return a token-bearing failure, a mismatched PR, then the requested Enterprise PR; compare bounded last-check timestamp deltas with the reported interval and assert safe errors, exact calls, merged fields and no later poll.
#[tokio::test]
async fn native_errors_retry_then_valid_merge_is_private_and_bounded() {
    let fixture = Fixture::new(FAIL_MISMATCH_THEN_MERGE_GH);
    let good = r#"{"number":42,"state":"MERGED","mergedAt":"2026-11-25T01:02:03.250+00:00","mergeCommit":null,"url":"https://ghe.example/team/repo/pull/42","baseRefName":"main","headRefName":"feature/squash"}"#;
    let mismatch = r#"{"number":41,"state":"MERGED","mergedAt":"2026-11-25T01:02:03Z","mergeCommit":null,"url":"https://ghe.example/team/repo/pull/41","baseRefName":"main","headRefName":"topic"}"#;
    let mut client = fixture
        .client(
            &["--fixed-repo", "GHE.EXAMPLE/Team/Repo"],
            &[("FAKE_RESPONSE", good), ("MISMATCH_RESPONSE", mismatch)],
        )
        .await;
    let created = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"create","pr":42,"ttl_seconds":30}),
        )
        .await;
    assert!(!is_tool_error(&created), "{created}");
    let created_record = watch_record(&created);
    let watch_id = created_record["watch_id"].as_str().unwrap().to_owned();
    assert_eq!(created_record["repo"], "ghe.example/team/repo");
    assert_eq!(created_record["poll_interval_seconds"], 1);
    let failed = status_until_error(
        &mut client,
        &watch_id,
        "native gh query exited unsuccessfully",
    )
    .await;
    assert!(failed["last_checked_at"].is_string());
    assert!(failed["last_error"].as_str().unwrap().len() <= 128);
    assert_eq!(fixture.log().matches("CALL\n").count(), 1);

    let mismatched = status_until_error(
        &mut client,
        &watch_id,
        "native gh returned a different PR number",
    )
    .await;
    assert_eq!(mismatched["state"], "watching");
    assert_eq!(fixture.log().matches("CALL\n").count(), 2);
    assert_check_interval(&failed, &mismatched, Duration::from_secs(1));

    let merged = status_until(&mut client, &watch_id, "merged").await;
    assert_eq!(merged["repo"], "ghe.example/team/repo");
    assert_eq!(merged["pr"], 42);
    assert_eq!(merged["last_error"], Value::Null);
    assert!(
        chrono::DateTime::parse_from_rfc3339(merged["last_checked_at"].as_str().unwrap()).is_ok()
    );
    let payload = &merged["merged_payload"];
    assert_eq!(payload["watch_id"], watch_id);
    assert_eq!(payload["repo"], "ghe.example/team/repo");
    assert_eq!(payload["pr_number"], 42);
    assert_eq!(payload["merged_at"], "2026-11-25T01:02:03.250Z");
    assert_eq!(payload["url"], "https://ghe.example/team/repo/pull/42");
    assert_eq!(payload["base_branch"], "main");
    assert_eq!(payload["head_branch"], "feature/squash");
    assert_eq!(payload["merge_commit"], Value::Null);
    assert_eq!(fixture.log().matches("CALL\n").count(), 3);
    assert_check_interval(&mismatched, &merged, Duration::from_secs(1));

    let expected_call = format!(
        "CALL\nGH_PROMPT_DISABLED=1\nGH_PAGER=cat\nGH_TOKEN={GH_TOKEN}\nGH_REPO=AMBIENT_OWNER/AMBIENT_REPO\nGH_HOST=ambient.example.invalid\nARG=pr\nARG=view\nARG=42\nARG=--repo\nARG=ghe.example/team/repo\nARG=--json\nARG=number,state,mergedAt,mergeCommit,url,baseRefName,headRefName\n"
    );
    assert_eq!(fixture.log(), expected_call.repeat(3));
    for response in [&created, &failed, &mismatched, &merged] {
        assert!(!response_contains_secret(response));
        let text = serde_json::to_string(response).unwrap();
        assert!(!text.contains("private stdout"));
        assert!(!text.contains("private stderr"));
    }
    tokio::time::sleep(Duration::from_millis(1_150)).await;
    assert_eq!(
        fixture.log().matches("CALL\n").count(),
        3,
        "merged watches stop polling"
    );
    client.close().await;
}

fn assert_check_interval(previous: &Value, current: &Value, configured: Duration) {
    let previous = chrono::DateTime::parse_from_rfc3339(
        previous["last_checked_at"]
            .as_str()
            .expect("previous check timestamp"),
    )
    .expect("previous check timestamp is RFC3339");
    let current = chrono::DateTime::parse_from_rfc3339(
        current["last_checked_at"]
            .as_str()
            .expect("current check timestamp"),
    )
    .expect("current check timestamp is RFC3339");
    let elapsed = current
        .signed_duration_since(previous)
        .to_std()
        .expect("poll timestamps are monotonic");
    assert!(
        elapsed >= configured,
        "retry ran before the configured {configured:?} interval: {elapsed:?}"
    );
    assert!(
        elapsed <= Duration::from_secs(6),
        "retry exceeded the bounded interval: {elapsed:?}"
    );
}

// Requirement: (GHMCP-013) | specs/github-mcp/spec.md#requirement-ghmcp-013-pr-merge-watches-and-mcp-events
// Strict actions reject mixed fields and fixed targeting rejects every request repository override.
// Scenario: (GHMCP-013-d) | specs/github-mcp/spec.md#scenario-request-validation-and-fixed-targeting-fail-closed
// Invalid action combinations, inferred targets, zero PRs, invalid TTLs and fixed-mode repo fields fail before native gh runs; fixed mode pins the startup identity.
// Proves: The tool exposes a flat closed schema and enforces action-specific request rules in production, including fixed-repository behavior and no cwd/origin inference.
// Flow: Use an env-cleared temporary home/config and fake-only PATH; reject representative request shapes before gh, then start fixed mode, reject repo overrides, create without repo and inspect canonical argv/schema.
#[tokio::test]
async fn request_shapes_fail_closed_and_fixed_targeting_is_pinned() {
    let fixture = Fixture::new(LOGGING_GH);
    let mut client = fixture.client(&[], &[]).await;
    let tools = client.list_tools().await;
    assert!(tools.get("error").is_none(), "{tools}");
    let names: Vec<_> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["gh_command", "pr_merge_watch"]);
    let watch_tool = &tools["result"]["tools"][1];
    let schema = &watch_tool["inputSchema"];
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(schema["required"], json!(["action"]));
    assert_eq!(
        schema["properties"]["action"]["enum"],
        json!(["create", "status", "cancel"])
    );
    for property in ["repo", "pr", "ttl_seconds", "watch_id"] {
        assert!(schema["properties"].get(property).is_some());
    }
    assert!(schema["properties"]["ttl_seconds"].get("default").is_none());
    for keyword in ["oneOf", "anyOf", "allOf"] {
        assert!(schema.get(keyword).is_none());
    }

    for invalid in [
        json!({"action":"other"}),
        json!({"action":"create","pr":42}),
        json!({"action":"create","repo":"example-owner/example-repo","pr":0}),
        json!({"action":"create","repo":"example-owner/example-repo","pr":42,"ttl_seconds":0}),
        json!({"action":"create","repo":"example-owner/example-repo","ttl_seconds":86_400}),
        json!({"action":"create","repo":"example-owner/example-repo","pr":42,"args":["pr","merge"]}),
        json!({"action":"status","watch_id":"not-a-uuid"}),
        json!({"action":"cancel","watch_id":"00000000-0000-4000-8000-000000000001","ttl_seconds":30}),
    ] {
        let response = client.call_tool("pr_merge_watch", invalid).await;
        assert!(
            is_tool_error(&response),
            "expected fail-closed error: {response}"
        );
    }
    assert!(fixture.log().is_empty(), "invalid requests must not run gh");
    client.close().await;

    let open_response = r#"{"number":42,"state":"OPEN","mergedAt":null,"mergeCommit":null,"url":"https://ghe.example/team/repo/pull/42","baseRefName":"main","headRefName":"topic"}"#;
    let mut fixed = fixture
        .client(
            &["--fixed-repo", "GHE.EXAMPLE/Team/Repo"],
            &[("FAKE_RESPONSE", open_response)],
        )
        .await;
    let fixed_tools = fixed.list_tools().await;
    let fixed_schema = &fixed_tools["result"]["tools"][1]["inputSchema"];
    assert!(fixed_schema["properties"].get("repo").is_none());
    assert_eq!(fixed_schema["required"], json!(["action"]));
    assert_eq!(fixed_schema["additionalProperties"], false);
    for keyword in ["oneOf", "anyOf", "allOf"] {
        assert!(fixed_schema.get(keyword).is_none());
    }
    for repo in [json!("ghe.example/team/repo"), Value::Null] {
        let response = fixed
            .call_tool(
                "pr_merge_watch",
                json!({"action":"create","repo":repo,"pr":42}),
            )
            .await;
        assert!(
            is_tool_error(&response),
            "fixed repo override accepted: {response}"
        );
    }
    assert!(fixture.log().is_empty());

    let response = fixed
        .call_tool(
            "pr_merge_watch",
            json!({"action":"create","pr":42,"ttl_seconds":30}),
        )
        .await;
    assert!(!is_tool_error(&response), "{response}");
    let watch_id = watch_record(&response)["watch_id"]
        .as_str()
        .unwrap()
        .to_owned();
    wait_for_log_count_timeout(&fixture, 2, Duration::from_secs(5)).await;
    let open_status = fixed
        .call_tool(
            "pr_merge_watch",
            json!({"action":"status","watch_id":watch_id}),
        )
        .await;
    let open_status = watch_record(&open_status);
    assert_eq!(open_status["state"], "watching");
    assert!(open_status["last_checked_at"].is_string());
    assert!(
        fixture
            .log()
            .contains("ARG=--repo\nARG=ghe.example/team/repo\n")
    );
    assert!(!fixture.log().contains("ARG=api\n"));
    let cancelled = fixed
        .call_tool(
            "pr_merge_watch",
            json!({"action":"cancel","watch_id":watch_id}),
        )
        .await;
    assert!(!is_tool_error(&cancelled));
    fixed.close().await;
}

// Requirement: (GHMCP-013) | specs/github-mcp/spec.md#requirement-ghmcp-013-pr-merge-watches-and-mcp-events
// TTL expiry, graceful shutdown, and restart all stop or discard process-local watches.
// Scenario: (GHMCP-013-e) | specs/github-mcp/spec.md#scenario-ttl-expiry-stops-an-in-flight-query
// The monotonic watch deadline interrupts a blocked direct child, prevents any late update, and stops further polling.
// Scenario: (GHMCP-013-g) | specs/github-mcp/spec.md#scenario-watch-identifiers-do-not-survive-restart
// After restart the former watch_id is rejected instead of being restored from disk or an inferred repository.
// Scenario: (GHMCP-013-j) | specs/github-mcp/spec.md#scenario-graceful-stdio-shutdown-stops-watch-jobs
// Graceful stdio shutdown cancels and joins a blocked native query before the process exits.
// Proves: TTL expiry stops a blocked child independently of command timeout, graceful shutdown joins another blocked child, and restart does not restore either watch.
// Flow: With an env-cleared temporary home/config and fake-only PATH, expire a blocked watch, shut down a second blocked watch and reap its child, then restart and reject the former ID without another call.
#[tokio::test]
async fn expiry_shutdown_and_restart_discard_blocked_watches() {
    let fixture = Fixture::new(BLOCKING_GH);
    let mut client = fixture.client(&[], &[]).await;
    let expiring = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"create","repo":"example-owner/example-repo","pr":42,"ttl_seconds":3}),
        )
        .await;
    assert!(!is_tool_error(&expiring), "{expiring}");
    let expiring_id = watch_record(&expiring)["watch_id"]
        .as_str()
        .unwrap()
        .to_owned();
    wait_for_log_count_timeout(&fixture, 1, Duration::from_secs(4)).await;
    let expired_pid = recorded_child_pid(&fixture.pid_file);
    let expired = status_until(&mut client, &expiring_id, "expired").await;
    assert_eq!(expired["merged_payload"], Value::Null);
    wait_for_child_exit(expired_pid).await;
    tokio::time::sleep(Duration::from_millis(1_100)).await;
    assert_eq!(fixture.log().matches("CALL\n").count(), 1);

    let blocked = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"create","repo":"example-owner/example-repo","pr":43,"ttl_seconds":60}),
        )
        .await;
    assert!(!is_tool_error(&blocked), "{blocked}");
    let blocked_id = watch_record(&blocked)["watch_id"]
        .as_str()
        .unwrap()
        .to_owned();
    wait_for_log_count_timeout(&fixture, 2, Duration::from_secs(3)).await;
    let blocked_pid = recorded_child_pid(&fixture.pid_file);
    client.close().await;
    wait_for_child_exit(blocked_pid).await;

    let mut restarted = fixture.client(&[], &[]).await;
    let old_id = restarted
        .call_tool(
            "pr_merge_watch",
            json!({"action":"status","watch_id":blocked_id}),
        )
        .await;
    assert!(
        is_tool_error(&old_id),
        "old watch survived process restart: {old_id}"
    );
    assert!(tool_text(&old_id).contains("Unknown watch_id"));
    assert_eq!(fixture.log().matches("CALL\n").count(), 2);
    restarted.close().await;
}

// Requirement: (GHMCP-013) | specs/github-mcp/spec.md#requirement-ghmcp-013-pr-merge-watches-and-mcp-events
// The registry retains at most 32 records without evicting an unexpired merged result.
// Scenario: (GHMCP-013-h) | specs/github-mcp/spec.md#scenario-unexpired-merges-remain-live-at-capacity
// A 33rd watch is rejected while all 32 merged records are unexpired; explicit cancellation clears one payload so a new watch can evict that cancelled record.
// Scenario: (GHMCP-013-f) | specs/github-mcp/spec.md#scenario-cancellation-invalidates-active-and-merged-watches
// A merged UUID is cancelled before event subscription, its cached merge payload is cleared, and repeated cancellation remains cancelled.
// Requirement: (GHMCP-015) | specs/github-mcp/spec.md#requirement-ghmcp-015-read-and-watch-host-authorization
// Additional-host authorization fails before registry capacity can be consumed.
// Scenario: (GHMCP-015-c) | specs/github-mcp/spec.md#scenario-unapproved-additional-host-watches-fail-before-registration
// An unapproved host returns an opaque error without a watch ID or native call, and 32 later public watches still register.
// Proves: Unauthorized additional-host watches consume neither a native call nor registry capacity; pending merge payloads remain addressable until TTL or explicit cancellation, and capacity eviction only removes cancelled/expired records.
// Flow: In an env-cleared temporary home/config with fake-only PATH and five synthetic credentials, reject an unapproved Enterprise watch before gh, create 32 merged public watches, verify capacity refusal, cancel one twice, retry, and check retention/eviction before closing.
#[tokio::test]
async fn terminal_retention_is_bounded_to_32_records() {
    let fixture = Fixture::new(PR_NUMBER_AWARE_GH);
    let mut client = fixture.client(&[], &[]).await;
    let unauthorized = client
        .call_tool(
            "pr_merge_watch",
            json!({
                "action":"create",
                "repo":"PRIVATE-GHE.EXAMPLE/owner/repo",
                "pr":99,
                "ttl_seconds":86_400
            }),
        )
        .await;
    assert!(is_tool_error(&unauthorized), "{unauthorized}");
    let denial = tool_text(&unauthorized);
    assert!(denial.contains("Enterprise host"), "{denial}");
    assert!(!denial.contains("private-ghe.example"), "{denial}");
    assert!(
        !denial.contains("watch_id"),
        "rejected create exposed an ID: {denial}"
    );
    assert!(!response_contains_secret(&unauthorized));
    for credential in [
        GH_TOKEN,
        GITHUB_TOKEN,
        GH_SESSION_TOKEN,
        GH_ENTERPRISE_TOKEN,
        GITHUB_ENTERPRISE_TOKEN,
    ] {
        assert!(!denial.contains(credential), "credential leaked: {denial}");
    }
    assert!(fixture.log().is_empty(), "rejected watch must not run gh");

    let mut first_id = String::new();
    let mut thirty_second_id = String::new();
    for pr in 1..=32 {
        let created = client
            .call_tool(
                "pr_merge_watch",
                json!({"action":"create","repo":"example-owner/example-repo","pr":pr,"ttl_seconds":86_400}),
            )
            .await;
        assert!(!is_tool_error(&created), "PR {pr}: {created}");
        let watch_id = watch_record(&created)["watch_id"]
            .as_str()
            .unwrap()
            .to_owned();
        if pr == 1 {
            first_id = watch_id.clone();
        }
        if pr == 32 {
            thirty_second_id = watch_id.clone();
        }
        status_until(&mut client, &watch_id, "merged").await;
    }

    let rejected = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"create","repo":"example-owner/example-repo","pr":33,"ttl_seconds":86_400}),
        )
        .await;
    assert!(
        is_tool_error(&rejected),
        "an unexpired merged record was evicted to make room"
    );
    assert!(tool_text(&rejected).contains("Maximum of 32 live merge watches"));
    assert_eq!(fixture.log().matches("CALL\n").count(), 32);
    let oldest_before_cancel = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"status","watch_id":first_id}),
        )
        .await;
    let oldest_before_cancel = watch_record(&oldest_before_cancel);
    assert_eq!(oldest_before_cancel["state"], "merged");
    assert!(oldest_before_cancel["merged_payload"].is_object());

    let cancelled = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"cancel","watch_id":first_id}),
        )
        .await;
    let cancelled = watch_record(&cancelled);
    assert_eq!(cancelled["state"], "cancelled");
    assert_eq!(cancelled["merged_payload"], Value::Null);
    let repeated_cancel = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"cancel","watch_id":first_id}),
        )
        .await;
    assert_eq!(watch_record(&repeated_cancel)["state"], "cancelled");

    let created = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"create","repo":"example-owner/example-repo","pr":33,"ttl_seconds":86_400}),
        )
        .await;
    assert!(!is_tool_error(&created), "{created}");
    let thirty_third_id = watch_record(&created)["watch_id"]
        .as_str()
        .unwrap()
        .to_owned();
    status_until(&mut client, &thirty_third_id, "merged").await;

    let evicted = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"status","watch_id":first_id}),
        )
        .await;
    assert!(is_tool_error(&evicted));
    assert!(tool_text(&evicted).contains("Unknown watch_id"));
    let retained = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"status","watch_id":thirty_second_id}),
        )
        .await;
    assert_eq!(watch_record(&retained)["state"], "merged");
    assert_eq!(fixture.log().matches("CALL\n").count(), 33);
    client.close().await;
}
