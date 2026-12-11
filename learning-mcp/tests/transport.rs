#![forbid(unsafe_code)]
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]

use rmcp::{
    ServiceExt,
    model::CallToolRequestParams,
    service::{RoleClient, RunningService},
    transport::StreamableHttpClientTransport,
};
use serde_json::{Value, json};
use std::{process::Stdio, time::Duration};
use tokio::process::Command;
#[path = "../../cmd-mcp/tests/support/cli_response.rs"]
mod cli_response;
#[path = "../../cmd-mcp/tests/support/companion_path.rs"]
mod companion_path;

fn command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_learning-mcp"));
    command
        .env(
            "PATH",
            companion_path::path_with_companion(
                env!("CARGO_BIN_EXE_learning-cli"),
                std::env::var_os("PATH"),
            ),
        )
        .kill_on_drop(true)
        .stdin(Stdio::null());
    command
}
async fn call(client: &RunningService<RoleClient, ()>, name: &str, args: Value) -> Value {
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        client.peer().call_tool(
            CallToolRequestParams::new("learning_command").with_arguments(
                cli_response::arguments(name, args)
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_ne!(result.is_error, Some(true));
    let wire = serde_json::to_value(result).unwrap();
    assert!(wire.get("structuredContent").is_none());
    let text = wire["content"][0]["text"].as_str().unwrap();
    assert!(text.len() <= cmd_mcp::OUTPUT_LIMIT);
    assert!(serde_json::from_str::<Value>(text).is_err());
    cli_response::decode(&serde_json::from_value(wire).unwrap()).unwrap()
}

// Requirement: (LEARN-009) | specs/learning/spec.md#requirement-learn-009-startup-and-transports
// Startup fixes the repository and restricts HTTP exposure.
// Scenario: (LEARN-009-a) | specs/learning/spec.md#scenario-reject-unsafe-startup
// Directory-selection flags, non-checkout working directories and unsafe binds fail before serving.
// Requirement: (TRANS-003) | specs/transport/spec.md#requirement-trans-003-per-server-http-loopback-policies
// The learning server rejects non-loopback HTTP in every mode.
// Scenario: (TRANS-003-a) | specs/transport/spec.md#scenario-always-loopback-servers-refuse-non-loopback-binds
// Wildcard IPv4/IPv6 binds are refused at startup.
// Proves: the production process refuses directory overrides, non-checkout startup directories and invalid binds without touching learning files or Git metadata.
// Flow: create disposable checkout and non-checkout directories, run invalid startups with closed stdin and a deadline, inspect failure diagnostics and absent outputs/unchanged Git bytes, clean fixtures.
#[tokio::test]
async fn startup_rejections() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join(".git")).unwrap();
    std::fs::write(root.path().join(".git/config"), "protected\n").unwrap();
    let path = root.path().to_str().unwrap();
    let not_git = tempfile::tempdir().unwrap();
    for (args, expected) in [
        (vec!["--root"], "unexpected argument"),
        (vec!["--root", path], "unexpected argument"),
        (vec!["--cwd", path], "unexpected argument"),
        (vec![path], "unexpected argument"),
        (vec!["--surprise"], "unexpected argument"),
        (vec!["--bind", "0.0.0.0:8080"], "non-loopback"),
        (vec!["--bind", "[::]:8080"], "non-loopback"),
        (vec!["--bind", "localhost:8080"], "numeric loopback"),
        (vec!["--bind", "bad-address"], "numeric loopback"),
    ] {
        let output = tokio::time::timeout(
            Duration::from_secs(10),
            command().current_dir(root.path()).args(&args).output(),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stdout.is_empty());
    }
    let output = tokio::time::timeout(
        Duration::from_secs(10),
        command().current_dir(not_git.path()).output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("existing Git checkout"));
    assert!(output.stdout.is_empty());
    assert!(!not_git.path().join("subjects").exists());
    assert!(!root.path().join("subjects").exists());
    assert_eq!(
        std::fs::read_to_string(root.path().join(".git/config")).unwrap(),
        "protected\n"
    );
}

// Requirement: (LEARN-009) | specs/learning/spec.md#requirement-learn-009-startup-and-transports
// Canonical repository identity must be representable exactly on the wire.
// Scenario: (LEARN-009-d) | specs/learning/spec.md#scenario-reject-non-utf-8-repository-paths
// A non-UTF-8 ancestor causes startup rejection before any serving or repair.
// Proves: production startup refuses a non-UTF-8 canonical checkout path with actionable diagnostics, without protocol output, learning writes or Git changes.
// Flow: create a disposable checkout under a non-UTF-8 ancestor, run stdio and loopback HTTP startups with deadlines, inspect failure/output and protected bytes, clean fixtures.
#[cfg(unix)]
#[tokio::test]
async fn reject_non_utf8_repository_path() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};
    let parent = tempfile::tempdir().unwrap();
    let root = parent
        .path()
        .join(OsString::from_vec(b"learning-\xff".to_vec()))
        .join("checkout");
    if let Err(error) = std::fs::create_dir_all(root.join(".git")) {
        // macOS filesystems can reject byte paths before the binary can see them.
        // Linux and other errors still fail this production-boundary regression.
        #[cfg(target_os = "macos")]
        if error.raw_os_error() == Some(92) {
            eprintln!(
                "non-UTF-8 startup regression unavailable: filesystem rejects byte paths (EILSEQ)"
            );
            return;
        }
        panic!("create byte-path fixture: {error}");
    }
    std::fs::write(root.join(".git/config"), "protected\n").unwrap();
    std::fs::create_dir(root.join("subjects")).unwrap();
    std::fs::write(root.join("subjects/record.md"), "authored bytes\n").unwrap();
    for args in [vec![], vec!["--bind", "127.0.0.1:0"]] {
        let output = tokio::time::timeout(
            Duration::from_secs(10),
            command().current_dir(&root).args(args).output(),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!output.status.success());
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert!(
            diagnostic.contains("canonical repository path must be UTF-8"),
            "{diagnostic}"
        );
        assert!(diagnostic.contains("move the checkout"));
        assert!(output.stdout.is_empty());
    }
    assert_eq!(
        std::fs::read_to_string(root.join(".git/config")).unwrap(),
        "protected\n"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("subjects/record.md")).unwrap(),
        "authored bytes\n"
    );
    assert!(!root.join("subjects/README.md").exists());
    assert!(!root.join("subjects/.learning-mcp.lock").exists());
}

// Requirement: (LEARN-009) | specs/learning/spec.md#requirement-learn-009-startup-and-transports
// Loopback HTTP provides the same command adapter and root confinement as stdio.
// Scenario: (LEARN-009-b) | specs/learning/spec.md#scenario-http-learning-tools-and-private-sessions
// Independently initialized clients observe the bound repository through YAML responses.
// Requirement: (LEARN-001) | specs/learning/spec.md#requirement-learn-001-authoring-and-discovery
// The same guide command exposes focused deployed guidance through HTTP.
// Scenario: (LEARN-001-c) | specs/learning/spec.md#scenario-retrieve-focused-help
// Bounded reference pages reconstruct exactly and training excludes other guides.
// Scenario: (LEARN-001-d) | specs/learning/spec.md#scenario-reject-invalid-help-selectors
// Unknown HTTP help sections return actionable diagnostics without substitution.
// Requirement: (TRANS-002) | specs/transport/spec.md#requirement-trans-002-streamable-http-sessions-at-mcp
// The shared HTTP transport provides independent protocol sessions.
// Scenario: (TRANS-002-a) | specs/transport/spec.md#scenario-clients-connect-to-mcp-and-get-private-sessions
// Closing one client leaves the other able to use /mcp.
// Proves: independent HTTP clients see the command adapter and emitted workspace-guidance metadata, complete focused guidance and invalid-section diagnostics, while server-enforced startup-root confinement and shared generated records do not depend on either session lifetime.
// Flow: launch the production binary in a temporary checkout with only a loopback bind argument, connect two clients, inspect metadata and discover/call/repair, close one, validate through the other, inspect Git bytes and terminate/clean.
#[tokio::test]
async fn http_learning_tools_and_private_sessions() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join(".git")).unwrap();
    std::fs::write(root.path().join(".git/config"), "protected\n").unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let mut child = command()
        .current_dir(root.path())
        .args(["--bind", &address.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let url = format!("http://{address}/mcp");
    let mut connected = None;
    for _ in 0..100 {
        match tokio::time::timeout(
            Duration::from_secs(2),
            ().serve(StreamableHttpClientTransport::from_uri(url.clone())),
        )
        .await
        {
            Ok(Ok(client)) => {
                connected = Some(client);
                break;
            }
            _ => {
                assert!(
                    child.try_wait().unwrap().is_none(),
                    "server exited before HTTP initialization"
                );
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }
    }
    let mut a = connected.expect("HTTP server started");
    let mut b = tokio::time::timeout(
        Duration::from_secs(10),
        ().serve(StreamableHttpClientTransport::from_uri(url)),
    )
    .await
    .unwrap()
    .unwrap();
    for client in [&a, &b] {
        let info = client.peer_info().unwrap();
        let instructions = info.instructions.as_ref().unwrap();
        for guidance in [
            "Compare the reported repository with the canonical workspace automatically",
            "matching paths need no learner/operator confirmation",
            "Real mismatches block local record access/saving",
            "learning/save approval and Git policy remain client responsibilities",
        ] {
            assert!(instructions.contains(guidance), "{instructions}");
        }
        let tools = tokio::time::timeout(
            Duration::from_secs(10),
            client.peer().list_tools(Default::default()),
        )
        .await
        .unwrap()
        .unwrap();
        let mut names: Vec<_> = tools.tools.iter().map(|t| t.name.as_ref()).collect();
        names.sort();
        assert_eq!(names, ["learning_command"]);
    }
    let guide = call(&a, "guide", json!({})).await;
    assert_eq!(guide["instructions"], include_str!("../docs/help.md"));
    assert_eq!(
        guide["repository"],
        json!(root.path().canonicalize().unwrap())
    );
    assert_eq!(call(&b, "guide", json!({})).await, guide);
    let mut reference = String::new();
    let mut offset = 0;
    loop {
        let page = call(
            &b,
            "guide",
            json!({"section":"record_format","offset":offset,"limit":1000}),
        )
        .await;
        assert_eq!(page["repository"], guide["repository"]);
        assert_eq!(page["offset"], offset);
        assert_eq!(page["issues"], json!([]));
        let chunk = page["instructions"].as_str().unwrap();
        assert!(chunk.chars().count() <= 1000);
        reference.push_str(chunk);
        if page["next_offset"].is_null() {
            break;
        }
        let next = page["next_offset"].as_u64().unwrap();
        assert!(next > offset);
        offset = next;
    }
    assert_eq!(reference, include_str!("../docs/learning-format.md"));
    assert_eq!(
        call(&a, "guide", json!({"section":"train"})).await["instructions"],
        include_str!("../docs/train.md")
    );
    let invalid_help = call(&b, "guide", json!({"section":"unknown"})).await;
    assert_eq!(invalid_help["issues"][0]["rule"], "help.query");
    assert!(
        !invalid_help["issues"][0]["message"]
            .as_str()
            .unwrap()
            .is_empty()
    );
    assert!(
        invalid_help["issues"][0]["fix"]
            .as_str()
            .unwrap()
            .contains("Run guide for sections")
    );
    assert!(invalid_help["instructions"].is_null());
    assert_eq!(
        call(&b, "list_subjects", json!({})).await["data"]["subjects"],
        json!([])
    );
    assert_eq!(
        call(&b, "due_reviews", json!({})).await["data"]["reviews"],
        json!([])
    );
    assert_eq!(
        call(&a, "list_topics", json!({"subject_id":"../escape"})).await["issues"][0]["rule"],
        "query.subject"
    );
    assert!(!root.path().join("subjects").exists());
    let invalid = tokio::time::timeout(
        Duration::from_secs(10),
        b.peer().call_tool(
            CallToolRequestParams::new("learning_command").with_arguments(
                json!({"args":["validate","--repair"],"cwd":"/"})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        ),
    )
    .await
    .unwrap();
    assert!(invalid.is_err() || invalid.unwrap().is_error == Some(true));
    let repaired = call(&a, "validate", json!({"repair":true,"as_of":"2026-01-10"})).await;
    assert_eq!(repaired["valid"], true);
    assert_eq!(repaired["changed_paths"], json!(["subjects/README.md"]));
    a.close().await.unwrap();
    assert_eq!(
        call(&b, "validate", json!({"as_of":"2026-01-10"})).await["valid"],
        true
    );
    assert_eq!(
        call(&b, "validate", json!({"repair":true,"as_of":"2026-01-10"})).await["changed_paths"],
        json!([])
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join(".git/config")).unwrap(),
        "protected\n"
    );
    b.close().await.unwrap();
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}
