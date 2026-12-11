use rmcp::{
    ServiceExt,
    model::CallToolRequestParams,
    service::{RoleClient, RunningService},
    transport::StreamableHttpClientTransport,
};
use serde_json::json;
use std::{path::Path, process::Stdio, time::Duration};

#[path = "../../cmd-mcp/tests/support/companion_path.rs"]
mod companion_path;
#[path = "../../cmd-mcp/tests/support/cli_response.rs"]
mod structured_response;

type HttpClient = RunningService<RoleClient, ()>;

#[derive(Debug, PartialEq, Eq)]
struct SnapshotEntry {
    kind: &'static str,
    bytes: Vec<u8>,
    permissions: std::fs::Permissions,
}
fn snapshot(
    root: &std::path::Path,
) -> std::collections::BTreeMap<std::path::PathBuf, SnapshotEntry> {
    fn walk(
        root: &std::path::Path,
        path: &std::path::Path,
        entries: &mut std::collections::BTreeMap<std::path::PathBuf, SnapshotEntry>,
    ) {
        let metadata = std::fs::symlink_metadata(path).unwrap();
        let (kind, bytes) = if metadata.file_type().is_symlink() {
            (
                "symlink",
                std::fs::read_link(path)
                    .unwrap()
                    .as_os_str()
                    .as_encoded_bytes()
                    .to_vec(),
            )
        } else if metadata.is_file() {
            ("file", std::fs::read(path).unwrap())
        } else if metadata.is_dir() {
            ("directory", Vec::new())
        } else {
            ("special", Vec::new())
        };
        entries.insert(
            path.strip_prefix(root).unwrap().to_owned(),
            SnapshotEntry {
                kind,
                bytes,
                permissions: metadata.permissions(),
            },
        );
        if metadata.is_dir() {
            for entry in std::fs::read_dir(path).unwrap() {
                walk(root, &entry.unwrap().path(), entries);
            }
        }
    }
    let mut entries = std::collections::BTreeMap::new();
    walk(root, root, &mut entries);
    entries
}

async fn start_http(root: &Path) -> (String, HttpClient, tokio::process::Child) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_spec-mcp"))
        .current_dir(root)
        .env(
            "PATH",
            companion_path::path_with_companion(
                env!("CARGO_BIN_EXE_spec-cli"),
                std::env::var_os("PATH"),
            ),
        )
        .args(["--bind", &address.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let url = format!("http://{address}/mcp");
    let mut connected = None;
    for _ in 0..100 {
        if let Ok(Ok(client)) = tokio::time::timeout(
            Duration::from_secs(2),
            ().serve(StreamableHttpClientTransport::from_uri(url.clone())),
        )
        .await
        {
            connected = Some(client);
            break;
        }
        assert!(child.try_wait().unwrap().is_none());
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    (url, connected.expect("Spec HTTP startup"), child)
}

// Requirement: (SPEC-010) | specs/spec-mcp/spec.md#requirement-spec-010-cli-frontends
// The Spec package wires the same command adapter over independent HTTP sessions.
// Scenario: (SPEC-010-c) | specs/spec-mcp/spec.md#scenario-http-command-adapter-and-bind-policy
// Actual HTTP startup exposes the adapter and refuses non-loopback binds.
// Requirement: (TRANS-002) | specs/transport/spec.md#requirement-trans-002-streamable-http-sessions-at-mcp
// HTTP clients retain private protocol session lifetimes.
// Scenario: (TRANS-002-a) | specs/transport/spec.md#scenario-clients-connect-to-mcp-and-get-private-sessions
// Closing one Spec client does not prevent the other's commands.
// Requirement: (TRANS-003) | specs/transport/spec.md#requirement-trans-003-per-server-http-loopback-policies
// Spec exposes repository access only on numeric loopback binds.
// Scenario: (TRANS-003-a) | specs/transport/spec.md#scenario-always-loopback-servers-refuse-non-loopback-binds
// Public IPv4/IPv6 and nonnumeric Spec bind values fail before serving or writes.
// Proves: the production Spec HTTP endpoint exposes exactly the CLI-backed command adapter, keeps sessions independent, supports persistent setup, and rejects unsafe startup binds without changing files.
// Flow: start production HTTP in a disposable directory, connect two clients, inspect inventory and execute help/setup, close one and query through the other, stop the server, reject unsafe bind startups and compare full directory paths/kinds/bytes/permissions plus marker bytes, clean fixtures.
#[tokio::test]
async fn http_adapter_sessions_and_bind_rejections() {
    let root = tempfile::tempdir().unwrap();
    let (url, mut a, mut child) = start_http(root.path()).await;
    let mut b = ().serve(StreamableHttpClientTransport::from_uri(url)).await.unwrap();
    for client in [&a, &b] {
        let tools = client.peer().list_tools(Default::default()).await.unwrap();
        assert_eq!(tools.tools.len(), 1);
        assert_eq!(tools.tools[0].name, "spec_command");
        let result = client
            .peer()
            .call_tool(
                CallToolRequestParams::new("spec_command")
                    .with_arguments(json!({"args":["--help"]}).as_object().unwrap().clone()),
            )
            .await
            .unwrap();
        let text = &result.content[0].as_text().unwrap().text;
        assert!(text.starts_with("exit_code: 0") && text.contains("spec-auth"));
    }
    let result = a
        .peer()
        .call_tool(
            CallToolRequestParams::new("spec_command")
                .with_arguments(json!({"args":["setup"]}).as_object().unwrap().clone()),
        )
        .await
        .unwrap();
    assert!(
        result.content[0]
            .as_text()
            .unwrap()
            .text
            .starts_with("exit_code: 0")
    );
    let marker = std::fs::read(root.path().join("AGENTS.md")).unwrap();
    a.close().await.unwrap();
    let result = b
        .peer()
        .call_tool(
            CallToolRequestParams::new("spec_command").with_arguments(
                json!({"args":["list-milestones"]})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .unwrap();
    assert!(
        result.content[0]
            .as_text()
            .unwrap()
            .text
            .contains("milestones: []")
    );
    b.close().await.unwrap();
    child.kill().await.unwrap();
    child.wait().await.unwrap();
    for bind in ["0.0.0.0:0", "[::]:0", "localhost:0"] {
        let before = snapshot(root.path());
        let output = tokio::time::timeout(
            Duration::from_secs(10),
            tokio::process::Command::new(env!("CARGO_BIN_EXE_spec-mcp"))
                .current_dir(root.path())
                .args(["--bind", bind])
                .stdin(Stdio::null())
                .kill_on_drop(true)
                .output(),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!output.status.success() && output.stdout.is_empty());
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert!(diagnostic.contains("non-loopback") || diagnostic.contains("must be numeric"));
        assert_eq!(
            std::fs::read(root.path().join("AGENTS.md")).unwrap(),
            marker
        );
        assert_eq!(snapshot(root.path()), before);
    }
}

#[cfg(unix)]
// Requirement: (SPEC-011) | specs/spec-mcp/spec.md#requirement-spec-011-safe-repository-filesystem-io
// Capability-rooted no-follow reads remain effective through the HTTP command adapter.
// Scenario: (SPEC-011-a) | specs/spec-mcp/spec.md#scenario-symlinked-paths-are-rejected-without-following
// HTTP validation rejects a symlinked capability parent without reading or changing its target.
// Proves: the production HTTP transport routes validation through the same confined repository IO as stdio and CLI.
// Flow: create a selected repository with a symlinked capability directory and external sentinel, start the HTTP daemon, issue validate with explicit cwd, assert a structured error and unchanged target/generated overview, close the session, and stop the process.
#[tokio::test]
async fn http_rejects_symlinked_capability_directory() {
    let root = tempfile::tempdir().unwrap();
    let external = tempfile::tempdir().unwrap();
    let marker = "This repository uses the `spec-mcp` specification workflow. For repository-changing work, use `spec-mcp` to discover and follow the applicable specification workflow.\n";
    let external_spec = external.path().join("demo/spec.md");
    std::fs::create_dir_all(root.path().join("specs")).unwrap();
    std::fs::create_dir_all(root.path().join("demo/tests")).unwrap();
    std::fs::create_dir_all(external.path().join("demo")).unwrap();
    std::fs::write(root.path().join("AGENTS.md"), marker).unwrap();
    std::fs::write(root.path().join("specs/README.md"), "# stale overview\n").unwrap();
    std::fs::write(
        &external_spec,
        "# demo Specification\n\n## Purpose\n\nReady.\n\n<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->\n\n## Capability overview\n\n<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->\n\n## Requirements\n\n### Requirement: DEMO-001 Readiness\n\nThe service SHALL report readiness.\n\n#### Scenario: (DEMO-001-a) Ready response\n- **WHEN** a client requests readiness\n- **THEN** the service returns ready\n- **Implementation:** none\n- **Tests:** none\n",
    )
    .unwrap();
    let target_directory = external.path().join("demo");
    std::os::unix::fs::symlink(&target_directory, root.path().join("specs/demo")).unwrap();
    let overview_before = std::fs::read(root.path().join("specs/README.md")).unwrap();

    let (_url, mut client, mut child) = start_http(root.path()).await;
    let arguments = structured_response::arguments(
        "spec_command",
        json!({
            "args": ["validate", "--cwd", root.path().to_str().unwrap()]
        }),
    )
    .as_object()
    .unwrap()
    .clone();
    let response = client
        .peer()
        .call_tool(CallToolRequestParams::new("spec_command").with_arguments(arguments))
        .await
        .unwrap();
    let result = structured_response::decode(&response).unwrap();
    assert_eq!(result["valid"], false, "{result}");
    assert_eq!(result["repaired"], false, "{result}");
    assert!(!result["issues"].as_array().unwrap().is_empty());
    assert_eq!(
        std::fs::read(external_spec).unwrap(),
        b"# demo Specification\n\n## Purpose\n\nReady.\n\n<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->\n\n## Capability overview\n\n<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->\n\n## Requirements\n\n### Requirement: DEMO-001 Readiness\n\nThe service SHALL report readiness.\n\n#### Scenario: (DEMO-001-a) Ready response\n- **WHEN** a client requests readiness\n- **THEN** the service returns ready\n- **Implementation:** none\n- **Tests:** none\n"
    );
    assert_eq!(
        std::fs::read(root.path().join("specs/README.md")).unwrap(),
        overview_before
    );
    client.close().await.unwrap();
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}
