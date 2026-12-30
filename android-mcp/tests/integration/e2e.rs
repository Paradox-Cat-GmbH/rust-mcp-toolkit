use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::Duration,
};
use tempfile::TempDir;
use test_support::{mcp, process::write_executable_script};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout},
};

const ENTRIES: [&str; 6] = [
    "adb",
    "record_android_trace",
    "java_heap_dump",
    "heap_profile",
    "cpu_profile",
    "trace_processor",
];

struct Fixture {
    _dir: TempDir,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        Self { _dir: dir, root }
    }

    fn path(&self) -> &Path {
        &self.root
    }

    fn install(&self) {
        for name in ENTRIES {
            write_executable_script(
                &self.root.join(name),
                "#!/bin/sh\nprintf '%s\\n' \"$0\" \"$@\" > \"$ANDROID_TEST_RECORD\"\nprintf 'native stdout\\n'\nprintf 'native stderr\\n' >&2\nif [ \"${ANDROID_TEST_FAIL:-}\" = yes ]; then exit 23; fi\nif [ \"${ANDROID_TEST_SLEEP:-}\" = yes ]; then exec /bin/sleep 20; fi\n",
            );
        }
    }

    fn command(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_android-cli"))
            .args(args)
            .env("PATH", &self.root)
            .env("ANDROID_TEST_RECORD", self.root.join("record"))
            .current_dir(&self.root)
            .output()
            .unwrap()
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

// Requirement: (ANDROID-001) | specs/android-mcp/spec.md#requirement-android-001-entrypoint-forwarding
// Native entrypoints receive literal arguments and preserve results.
// Scenario: (ANDROID-001-a) | specs/android-mcp/spec.md#scenario-literal-native-forwarding
// Each installed fixture receives exact arguments including adb mutation and shell syntax.
// Scenario: (ANDROID-001-b) | specs/android-mcp/spec.md#scenario-unknown-entrypoint-is-rejected
// An unknown entrypoint never runs any fixture.
// Requirement: (ANDROID-002) | specs/android-mcp/spec.md#requirement-android-002-help-and-setup
// Native help is delegated to the selected entrypoint.
// Scenario: (ANDROID-002-b) | specs/android-mcp/spec.md#scenario-native-help-is-forwarded
// Native help reaches the fixture as an argument.
// Proves: all entrypoints forward exact argv, adb mutations are permitted, shell syntax stays literal, native streams and status survive, failures include guidance, and unknown names cannot spawn a helper.
// Flow: install six controlled PATH fixtures, invoke each with literal arguments and native help, inspect their records and streams, invoke adb with a failing fixture, then try an unknown entrypoint and check the unchanged record and absent sentinel.
#[test]
fn cli_forwards_native_entrypoints() {
    let fixture = Fixture::new();
    fixture.install();
    let literal = "$(/bin/touch injected); echo nope";
    for entry in ENTRIES {
        let args = if entry == "adb" {
            vec!["shell", "rm", "-rf", literal, "two words", ""]
        } else {
            vec!["--help", literal, "two words", ""]
        };
        let mut argv = vec![entry];
        argv.extend(&args);
        let out = fixture.command(&argv);
        assert!(out.status.success(), "{}", text(&out.stderr));
        assert_eq!(text(&out.stdout), "native stdout\n");
        assert_eq!(text(&out.stderr), "native stderr\n");
        assert_eq!(
            fs::read_to_string(fixture.path().join("record")).unwrap(),
            format!(
                "{}\n{}\n",
                fixture.path().join(entry).display(),
                args.join("\n")
            )
        );
    }
    assert!(fixture.command(&["adb", "--help"]).status.success());
    assert!(
        fs::read_to_string(fixture.path().join("record"))
            .unwrap()
            .ends_with("\n--help\n")
    );

    let failed = Command::new(env!("CARGO_BIN_EXE_android-cli"))
        .args(["adb", "devices"])
        .env("PATH", fixture.path())
        .env("ANDROID_TEST_RECORD", fixture.path().join("record"))
        .env("ANDROID_TEST_FAIL", "yes")
        .output()
        .unwrap();
    assert_eq!(failed.status.code(), Some(23));
    assert_eq!(text(&failed.stdout), "native stdout\n");
    let stderr = text(&failed.stderr);
    assert!(
        stderr.contains("native stderr")
            && stderr.contains("performance-setup")
            && !stderr.contains("missing"),
        "{stderr}"
    );

    let before = fs::read(fixture.path().join("record")).unwrap();
    assert!(
        !fixture
            .command(&["not-a-tool;/bin/touch injected"])
            .status
            .success()
    );
    assert_eq!(fs::read(fixture.path().join("record")).unwrap(), before);
    assert!(!fixture.path().join("injected").exists());
}

// Requirement: (ANDROID-002) | specs/android-mcp/spec.md#requirement-android-002-help-and-setup
// Discovery and dependency guidance are available offline.
// Scenario: (ANDROID-002-a) | specs/android-mcp/spec.md#scenario-offline-discovery-and-missing-dependencies
// Missing helpers do not prevent help or setup and produce actionable errors.
// Proves: help works without dependencies, setup reports checks and guidance without running helpers, missing commands point to setup, and adb works without unrelated helpers.
// Flow: run help and setup with empty PATH, inspect all checks and references and try each absent entrypoint; install fixtures, run setup without invoking them, remove one unrelated helper, and invoke adb.
#[test]
fn cli_discovery_and_missing_dependencies() {
    let fixture = Fixture::new();
    let help = fixture.command(&["--help"]);
    assert!(help.status.success());
    let help = text(&help.stdout);
    for name in ENTRIES.into_iter().chain(["performance-setup"]) {
        assert!(help.contains(name), "{help}");
    }
    let setup = fixture.command(&["performance-setup"]);
    let setup = format!("{}{}", text(&setup.stdout), text(&setup.stderr));
    for name in ENTRIES.into_iter().chain(["python3"]) {
        assert!(setup.contains(&format!("{name}: missing")), "{setup}");
    }
    assert!(
        setup.contains(
            "https://github.com/android/skills/blob/main/profilers/android-profiler/SKILL.md"
        ),
        "{setup}"
    );
    for term in ["record", "environment", "Perfetto"] {
        assert!(
            setup.to_lowercase().contains(&term.to_lowercase()),
            "{setup}"
        );
    }
    for link in [
        "references/env_setup.md",
        "workflows/perfetto-trace-recording/perfetto-trace-recording.md",
        "references/perfetto/setup.md",
        "$SKILL_ROOT/references/perfetto/bin",
    ] {
        assert!(setup.contains(link), "{setup}");
    }
    for entry in ENTRIES {
        let missing = fixture.command(&[entry, "--help"]);
        assert!(!missing.status.success());
        assert!(text(&missing.stderr).contains("performance-setup"));
    }
    fixture.install();
    fs::copy(fixture.path().join("adb"), fixture.path().join("python3")).unwrap();
    let _ = fixture.command(&["performance-setup"]);
    assert!(!fixture.path().join("record").exists());
    fs::remove_file(fixture.path().join("cpu_profile")).unwrap();
    assert!(fixture.command(&["adb", "devices"]).status.success());
}

struct StdioClient {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl StdioClient {
    async fn start(fixture: &Fixture, timeout_seconds: &str) -> Self {
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_android-mcp"))
            .args(["--timeout-seconds", timeout_seconds])
            .env("PATH", fixture.path())
            .env("ANDROID_TEST_RECORD", fixture.path().join("record"))
            .env("ANDROID_TEST_PID", fixture.path().join("pid"))
            .current_dir(fixture.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut client = Self {
            input: child.stdin.take().unwrap(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
        };
        let resp = client.request(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#).await;
        assert!(resp.contains("result"), "{resp}");
        client
            .send(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .await;
        client
    }

    async fn send(&mut self, msg: &str) {
        self.input.write_all(msg.as_bytes()).await.unwrap();
        self.input.write_all(b"\n").await.unwrap();
        self.input.flush().await.unwrap();
    }

    async fn request(&mut self, msg: &str) -> String {
        self.send(msg).await;
        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(15), self.output.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        assert!(!line.is_empty());
        line
    }
}

// Requirement: (ANDROID-003) | specs/android-mcp/spec.md#requirement-android-003-adapter-contract
// The stdio adapter exposes one args-only tool and delegates bounded execution.
// Scenario: (ANDROID-003-a) | specs/android-mcp/spec.md#scenario-stdio-tool-contract-and-execution
// Tool discovery and literal execution operate through the real server.
// Scenario: (ANDROID-003-c) | specs/android-mcp/spec.md#scenario-deadline-terminates-a-long-command
// The configured deadline ends a long-running helper.
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// Android defaults to the standard MCP stdio transport.
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// A client initializes and invokes the Android server without a bind flag.
// Proves: stdio exposes one args-only Android tool, forwards literal arguments, reports native diagnostics, and applies the command deadline.
// Flow: start the production stdio server with fixture PATH and a two-second timeout, initialize and inspect tools/list, execute adb with literal arguments, force a native failure and a long invocation in turn, inspect the responses, and stop the server.
#[tokio::test]
async fn mcp_stdio_contract() {
    let fixture = Fixture::new();
    fixture.install();
    let mut client = StdioClient::start(&fixture, "2").await;
    let tools = client
        .request(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#)
        .await;
    assert_eq!(tools.matches("\"name\":").count(), 1, "{tools}");
    for expected in [
        "\"name\":\"android_command\"",
        "\"args\"",
        "unrestricted",
        "device shell",
        "privileges",
        "\"required\":[\"args\"]",
    ] {
        assert!(tools.contains(expected), "{tools}");
    }
    assert!(!tools.contains("\"cwd\""), "{tools}");

    let result = client.request(r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"android_command","arguments":{"args":["adb","shell","$(/bin/touch injected)"]}}}"#).await;
    assert!(
        result.contains("exit_code: 0")
            && result.contains("native stdout")
            && result.contains("native stderr"),
        "{result}"
    );
    let record = fs::read_to_string(fixture.path().join("record")).unwrap();
    assert!(
        record.ends_with("\nshell\n$(/bin/touch injected)\n"),
        "{record}"
    );
    assert!(!fixture.path().join("injected").exists());

    let invalid = client.request(r#"{"jsonrpc":"2.0","id":30,"method":"tools/call","params":{"name":"android_command","arguments":{"args":["adb","devices"],"cwd":"/"}}}"#).await;
    assert!(
        invalid.contains("error") || invalid.contains("isError\":true"),
        "{invalid}"
    );
    assert_eq!(
        fs::read_to_string(fixture.path().join("record")).unwrap(),
        record
    );

    let adb = fixture.path().join("adb");
    fs::write(
        &adb,
        "#!/bin/sh\nprintf 'failed diagnostic\\n' >&2\nexit 23\n",
    )
    .unwrap();
    let failed = client.request(r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"android_command","arguments":{"args":["adb","devices"]}}}"#).await;
    assert!(
        failed.contains("failed diagnostic")
            && failed.contains("performance-setup")
            && failed.contains("23"),
        "{failed}"
    );

    fs::write(
        &adb,
        "#!/bin/sh\nprintf '%s' \"$$\" > \"$ANDROID_TEST_PID\"\nexec /bin/sleep 20\n",
    )
    .unwrap();
    let timeout = client.request(r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"android_command","arguments":{"args":["adb","devices"]}}}"#).await;
    assert!(
        timeout.contains("timed_out") || timeout.to_lowercase().contains("timed out"),
        "{timeout}"
    );
    assert!(timeout.contains("incomplete"), "{timeout}");
    let pid = fs::read_to_string(fixture.path().join("pid")).unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while Command::new("/bin/kill")
            .args(["-0", &pid])
            .output()
            .unwrap()
            .status
            .success()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("direct helper survived timeout");
    client.child.kill().await.unwrap();
}

// Requirement: (ANDROID-003) | specs/android-mcp/spec.md#requirement-android-003-adapter-contract
// The stdio adapter propagates client cancellation to its direct helper.
// Scenario: (ANDROID-003-d) | specs/android-mcp/spec.md#scenario-cancellation-terminates-the-direct-helper
// A cancelled native helper exits and subsequent requests are still served.
// Proves: cancelling an in-flight call kills its direct helper while the server remains usable.
// Flow: install a PID-recording long-running adb fixture, start the production stdio server, begin the call and wait for its PID, send MCP cancellation, assert the process exits, and list tools again.
#[tokio::test]
async fn mcp_cancellation_reaps_helper() {
    let fixture = Fixture::new();
    fixture.install();
    fs::write(
        fixture.path().join("adb"),
        "#!/bin/sh\nprintf '%s' \"$$\" > \"$ANDROID_TEST_PID\"\nexec /bin/sleep 20\n",
    )
    .unwrap();
    let mut client = StdioClient::start(&fixture, "10").await;
    client.send(r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"android_command","arguments":{"args":["adb","devices"]}}}"#).await;
    let pid_path = fixture.path().join("pid");
    let pid = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(p) = fs::read_to_string(&pid_path)
                && !p.is_empty()
            {
                break p;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    client.send(r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":3,"reason":"test cancellation"}}"#).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while Command::new("/bin/kill")
            .args(["-0", &pid])
            .output()
            .unwrap()
            .status
            .success()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("direct helper must be killed and reaped");
    client
        .send(r#"{"jsonrpc":"2.0","id":4,"method":"tools/list","params":{}}"#)
        .await;
    let list = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let mut line = String::new();
            assert_ne!(client.output.read_line(&mut line).await.unwrap(), 0);
            if line.contains("\"id\":4") {
                break line;
            }
        }
    })
    .await
    .unwrap();
    assert!(list.contains("android_command"), "{list}");
    client.child.kill().await.unwrap();
}

// Requirement: (ANDROID-003) | specs/android-mcp/spec.md#requirement-android-003-adapter-contract
// HTTP is restricted to loopback addresses.
// Scenario: (ANDROID-003-b) | specs/android-mcp/spec.md#scenario-http-bind-rejects-non-loopback
// Non-loopback startup is refused before serving.
// Requirement: (TRANS-003) | specs/transport/spec.md#requirement-trans-003-per-server-http-loopback-policies
// Android refuses non-loopback HTTP.
// Scenario: (TRANS-003-a) | specs/transport/spec.md#scenario-always-loopback-servers-refuse-non-loopback-binds
// A wildcard bind fails with a loopback refusal.
// Proves: wildcard and non-loopback HTTP addresses are rejected.
// Flow: start the production server with two non-loopback bind addresses and assert both exit unsuccessfully with loopback diagnostics.
#[test]
fn mcp_rejects_non_loopback_bind() {
    for address in ["0.0.0.0:8080", "192.0.2.1:8080"] {
        let out = Command::new(env!("CARGO_BIN_EXE_android-mcp"))
            .args(["--bind", address])
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(text(&out.stderr).contains("loopback"));
    }
}

// Requirement: (ANDROID-003) | specs/android-mcp/spec.md#requirement-android-003-adapter-contract
// The Android command adapter is available over loopback HTTP.
// Scenario: (ANDROID-003-e) | specs/android-mcp/spec.md#scenario-loopback-http-serves-independent-sessions
// Two initialized clients discover and execute commands independently.
// Requirement: (TRANS-002) | specs/transport/spec.md#requirement-trans-002-streamable-http-sessions-at-mcp
// The shared HTTP transport provides independent protocol sessions.
// Scenario: (TRANS-002-a) | specs/transport/spec.md#scenario-clients-connect-to-mcp-and-get-private-sessions
// Closing one Android client leaves the other able to invoke commands.
// Proves: the production loopback endpoint initializes two MCP sessions, exposes the Android tool, forwards literal native calls with their streams, rejects invalid Origin and Host headers, and keeps the remaining session usable after the first closes.
// Flow: install a fake adb, start the real HTTP server, initialize two clients at /mcp, list tools and invoke adb, send invalid-header HTTP requests, close the first client, invoke adb through the second, inspect the fixture record, and stop the server.
#[tokio::test]
async fn mcp_loopback_http_sessions() {
    let fixture = Fixture::new();
    fixture.install();
    let address = mcp::free_loopback_addr();
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_android-mcp"))
        .args(["--bind", &address.to_string()])
        .env("PATH", fixture.path())
        .env("ANDROID_TEST_RECORD", fixture.path().join("record"))
        .current_dir(fixture.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let url = format!("http://{address}/mcp");
    let mut first = mcp::connect_http(&url, Duration::from_secs(10)).await;
    let mut second = mcp::connect_http(&url, Duration::from_secs(10)).await;
    for client in [&first, &second] {
        assert_eq!(mcp::tool_names(client).await, ["android_command"]);
    }

    let result = mcp::call_text(
        &first,
        "android_command",
        json!({"args":["adb","shell","$(/bin/touch injected)"]}),
        Duration::from_secs(10),
    )
    .await;
    assert!(
        result.contains("exit_code: 0")
            && result.contains("native stdout")
            && result.contains("native stderr"),
        "{result}"
    );
    let record = fs::read_to_string(fixture.path().join("record")).unwrap();
    assert!(
        record.ends_with("\nshell\n$(/bin/touch injected)\n"),
        "{record}"
    );
    assert!(!fixture.path().join("injected").exists());

    let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"header-test","version":"1"}}}"#;
    for (headers, expected) in [
        (format!("Host: {address}\r\n"), "HTTP/1.1 200"),
        (
            format!("Host: {address}\r\nOrigin: https://example.invalid\r\n"),
            "HTTP/1.1 4",
        ),
        ("Host: example.invalid\r\n".to_owned(), "HTTP/1.1 4"),
    ] {
        let mut conn = tokio::net::TcpStream::connect(address).await.unwrap();
        conn.write_all(format!("POST /mcp HTTP/1.1\r\n{headers}Content-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{init}", init.len()).as_bytes()).await.unwrap();
        let mut status = String::new();
        tokio::time::timeout(
            Duration::from_secs(5),
            BufReader::new(conn).read_line(&mut status),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(status.starts_with(expected), "{status}");
    }
    assert_eq!(
        fs::read_to_string(fixture.path().join("record")).unwrap(),
        record
    );

    first.close().await.unwrap();
    let result = mcp::call_text(
        &second,
        "android_command",
        json!({"args":["adb","devices"]}),
        Duration::from_secs(10),
    )
    .await;
    assert!(
        result.contains("exit_code: 0") && result.contains("native stdout"),
        "{result}"
    );
    assert!(
        fs::read_to_string(fixture.path().join("record"))
            .unwrap()
            .ends_with("\ndevices\n")
    );
    second.close().await.unwrap();
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}
