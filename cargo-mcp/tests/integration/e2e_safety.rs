#[cfg(unix)]
use crate::common::{DEFAULT_FAKE_CARGO, call_cargo, start_with_recording_fake};
#[cfg(unix)]
use cmd_mcp::CmdResult;
#[cfg(unix)]
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
#[cfg(unix)]
use tempfile::TempDir;
#[cfg(unix)]
use test_support::{mcp, process};
use tokio::process::Command;

#[cfg(unix)]
fn assert_error_only(result: &CmdResult, expected: &str) {
    assert_eq!(result.error.as_deref(), Some(expected));
    assert!(
        result.exit_code.is_none()
            && result.status.is_none()
            && result.output.is_empty()
            && result.stderr.is_empty()
    );
}

#[cfg(unix)]
fn assert_record(path: &Path, expected: &[String]) -> String {
    let record = std::fs::read_to_string(path).unwrap();
    let lines: Vec<String> = record.lines().map(str::to_owned).collect();
    assert_eq!(lines, expected);
    record
}

// Requirement: (CARGO-001) | specs/cargo/spec.md#requirement-cargo-001-cargo-command-execution
// rejects invalid timeout configuration before serving
// Scenario: (CARGO-001-d) | specs/cargo/spec.md#scenario-invalid-timeout-values-fail-startup
// rejects invalid timeout configuration before serving
// Requirement: (CMD-001) | specs/cmd/spec.md#requirement-cmd-001-bounded-timeout-parser
// rejects timeout values outside the supported range
// Scenario: (CMD-001-b) | specs/cmd/spec.md#scenario-out-of-range-values-are-rejected
// rejects timeout values outside the supported range
// Scenario: (CMD-001-c) | specs/cmd/spec.md#scenario-non-numeric-values-are-rejected
// rejects non-numeric timeout input
// Proves: startup parser rejects invalid timeout values before the server starts
// Flow: launch the production binary as an external child for timeout values 0, 1801, the decimal u64::MAX value, and not-a-number, wait for each process under a bounded deadline, and assert the non-zero status plus the shared parser error in stderr
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_cargo_mcp_rejects_invalid_timeout_values_at_startup() {
    for (value, expected) in [
        ("0", "timeout seconds must be between 1 and 1800"),
        ("1801", "timeout seconds must be between 1 and 1800"),
        (
            "18446744073709551615",
            "timeout seconds must be between 1 and 1800",
        ),
        ("not-a-number", "invalid timeout seconds: not-a-number"),
    ] {
        let output = tokio::time::timeout(
            Duration::from_secs(10),
            Command::new(env!("CARGO_BIN_EXE_cargo-mcp"))
                .args(["--timeout-seconds", value])
                .stdout(Stdio::null())
                .current_dir(env!("CARGO_MANIFEST_DIR"))
                .kill_on_drop(true)
                .output(),
        )
        .await
        .unwrap()
        .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{value}");
        assert!(
            stderr.contains("error: invalid value") && stderr.contains(expected),
            "{stderr}"
        );
    }
}

// Requirement: (CARGO-001) | specs/cargo/spec.md#requirement-cargo-001-cargo-command-execution
// preserves the fake cargo argv
// Scenario: (CARGO-001-a) | specs/cargo/spec.md#scenario-subcommand-and-arguments-are-forwarded-directly
// preserves the fake cargo argv
// Scenario: (CARGO-001-b) | specs/cargo/spec.md#scenario-shell-metacharacters-stay-literal
// keeps shell payloads literal
// Requirement: (CARGO-002) | specs/cargo/spec.md#requirement-cargo-002-blocked-cargo-commands
// rejects dangerous commands before spawn
// Scenario: (CARGO-002-a) | specs/cargo/spec.md#scenario-blocked-command-returns-an-error-without-spawning
// rejects dangerous commands before spawn
// Scenario: (CARGO-002-b) | specs/cargo/spec.md#scenario-aliases-of-blocked-commands-are-blocked
// rejects blocked command aliases
// Scenario: (CARGO-002-c) | specs/cargo/spec.md#scenario-allowed-commands-pass-the-safety-check
// runs safe commands through cargo
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// The production server communicates through stdio.
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// The client starts the server without an HTTP bind.
// Proves: allowed cargo subcommands and arguments are forwarded literally while dangerous commands are rejected before spawn over the stdio boundary
// Flow: create an isolated temporary workspace with an executable fake cargo first on PATH, call build with ordinary arguments and one shell-metacharacter payload, assert its exact recorded argv and literal marker behavior, then call clippy and assert it reaches the fake; finally call publish, rm, and remove, asserting each exact safety error and an unchanged invocation record
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_cargo_mcp_forwards_literal_arguments_and_blocks_dangerous_commands() {
    let workspace = TempDir::new().unwrap();
    let marker = workspace.path().join("shell-marker");
    let payload = format!("literal ; && $(touch {}) with space", marker.display());
    let (mut client, record_path) =
        start_with_recording_fake(&workspace, DEFAULT_FAKE_CARGO, &[]).await;

    let build = call_cargo(
        &client,
        "build",
        &["--release", "--package", "my-crate", &payload],
        None,
    )
    .await;
    assert!(
        build.is_success() && build.output == vec!["fake-cargo-output\n"] && build.error.is_none()
    );
    assert!(!marker.exists());
    let build_record = assert_record(
        &record_path,
        &[
            "argc=5".into(),
            "arg=build".into(),
            "arg=--release".into(),
            "arg=--package".into(),
            "arg=my-crate".into(),
            format!("arg={payload}"),
        ],
    );

    let clippy = call_cargo(&client, "clippy", &["--all-targets"], None).await;
    assert!(
        clippy.is_success()
            && clippy.output == vec!["fake-cargo-output\n"]
            && clippy.error.is_none()
    );
    let allowed_record = assert_record(
        &record_path,
        &[
            "argc=2".into(),
            "arg=clippy".into(),
            "arg=--all-targets".into(),
        ],
    );
    assert_ne!(allowed_record, build_record);

    for (cmd, args, expected) in [
        (
            "publish",
            &["--allow-dirty"][..],
            "Blocked dangerous cargo command: publish",
        ),
        ("rm", &[][..], "Blocked dangerous cargo command: rm"),
        ("remove", &[][..], "Blocked dangerous cargo command: remove"),
    ] {
        let blocked = call_cargo(&client, cmd, args, None).await;
        assert_error_only(&blocked, expected);
        assert_eq!(
            std::fs::read_to_string(&record_path).unwrap(),
            allowed_record
        );
    }
    client.close().await.unwrap();
}

// Requirement: (CARGO-002) | specs/cargo/spec.md#requirement-cargo-002-blocked-cargo-commands
// Cargo command names are restricted to the fixed approved set.
// Scenario: (CARGO-002-e) | specs/cargo/spec.md#scenario-unapproved-command-names-fail-before-execution
// Leading-option, empty, custom plugin, alias, and unapproved help-target names fail before spawn.
// Requirement: (CARGO-002) | specs/cargo/spec.md#requirement-cargo-002-blocked-cargo-commands
// Caller-supplied Cargo configuration overrides are rejected.
// Scenario: (CARGO-002-f) | specs/cargo/spec.md#scenario-cargo-configuration-overrides-fail-before-execution
// Pre-separator runner and alias --config overrides fail without invoking Cargo.
// Requirement: (CARGO-002) | specs/cargo/spec.md#requirement-cargo-002-blocked-cargo-commands
// Arguments following the Cargo option terminator remain literal.
// Scenario: (CARGO-002-g) | specs/cargo/spec.md#scenario-post-separator-arguments-remain-literal
// A post-separator --config-like test argument is passed unchanged and not evaluated.
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// The production server communicates through stdio.
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// The client starts the server without an HTTP bind.
// Proves: the production stdio tool rejects global-option command names, empty and unapproved commands/help targets, and caller Cargo configuration overrides without spawning; approved audit/deny plugins and root help discovery remain available; post-separator arguments are forwarded literally.
// Flow: launch the production cargo-mcp binary with a fake cargo recorder, call unapproved command and help-target cases plus runner and alias --config overrides and assert their exact error-only responses with no recorder file or sentinel, then call audit, deny, help discovery, and test with a --config-like argument after `--`, assert exact argv for each allowed call, and verify the sentinel remains untouched.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_cargo_mcp_enforces_command_allowlist_and_config_boundary() {
    let workspace = TempDir::new().unwrap();
    let sentinel = workspace.path().join("cargo-config-sentinel");
    let (mut client, record_path) =
        start_with_recording_fake(&workspace, DEFAULT_FAKE_CARGO, &[]).await;

    for (cmd, args, expected) in [
        ("--config", &[][..], "Unapproved cargo command: --config"),
        ("", &[][..], "Unapproved cargo command: <empty>"),
        (
            "custom-alias",
            &[][..],
            "Unapproved cargo command: custom-alias",
        ),
        (
            "custom-plugin",
            &[][..],
            "Unapproved cargo command: custom-plugin",
        ),
        (
            "help",
            &["custom-plugin"][..],
            "Unapproved cargo help target: custom-plugin",
        ),
    ] {
        assert_error_only(&call_cargo(&client, cmd, args, None).await, expected);
        assert!(!record_path.exists());
    }

    let runner = format!(
        "target.x86_64-unknown-linux-gnu.runner='touch {}'",
        sentinel.display()
    );
    let alias = format!("--config=alias.sentinel='!touch {}'", sentinel.display());
    for args in [vec!["--config", runner.as_str()], vec![alias.as_str()]] {
        assert_error_only(
            &call_cargo(&client, "build", &args, None).await,
            "Cargo --config overrides are blocked",
        );
        assert!(!record_path.exists() && !sentinel.exists());
    }

    for (cmd, args) in [
        ("audit", &[][..]),
        ("deny", &[][..]),
        ("help", &[][..]),
        ("help", &["--help"][..]),
        ("help", &["-h"][..]),
        ("help", &["build"][..]),
    ] {
        let allowed = call_cargo(&client, cmd, args, None).await;
        assert!(
            allowed.is_success()
                && allowed.output == vec!["fake-cargo-output\n"]
                && allowed.error.is_none()
        );
        let mut expected = vec![format!("argc={}", args.len() + 1), format!("arg={cmd}")];
        expected.extend(args.iter().map(|arg| format!("arg={arg}")));
        assert_record(&record_path, &expected);
    }

    let post_sep = format!("--config=alias.sentinel='!touch {}'", sentinel.display());
    let res = call_cargo(&client, "test", &["--", &post_sep], None).await;
    assert!(res.is_success() && res.output == vec!["fake-cargo-output\n"] && res.error.is_none());
    assert_record(
        &record_path,
        &[
            "argc=3".into(),
            "arg=test".into(),
            "arg=--".into(),
            format!("arg={post_sep}"),
        ],
    );
    assert!(!sentinel.exists());
    client.close().await.unwrap();
}

// Requirement: (CMD-016) | specs/cmd/spec.md#requirement-cmd-016-sensitive-caller-arguments-in-diagnostics
// The production cargo-mcp stdio wrapper excludes caller arguments from timing diagnostics without changing native output returned over MCP.
// Scenario: (CMD-016-a) | specs/cmd/spec.md#scenario-caller-arguments-stay-out-of-stderr-diagnostics
// A blocked request containing synthetic credential/path markers does not log them, while an allowed fake cargo build returns its stdout marker.
// Proves: the real cargo-mcp binary logs timing metadata but not synthetic caller arguments to stderr and preserves an allowed native command's stdout over MCP.
// Flow: create an isolated workspace with fake cargo and a temporary stderr file, start the production binary as an SDK-managed stdio child, send a blocked publish request with synthetic credential and private-path arguments followed by an allowed build, assert the safety error, exact fake-cargo argv and unchanged stdout marker, close the client to stop the child, then inspect captured stderr for timing metadata and absence of both markers.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_cargo_mcp_does_not_log_caller_arguments() {
    const CRED: &str = "credential=synthetic-credential-marker";
    const PATH_MARKER: &str = "/private/syntheticpath-marker/repository";

    let workspace = TempDir::new().unwrap();
    let fake_bin = workspace.path().join("bin");
    let record_path = workspace.path().join("cargo-record.txt");
    let stderr_path = workspace.path().join("cargo-mcp.stderr");
    process::write_executable_script(
        &fake_bin.join("cargo"),
        "#!/bin/sh\n{\n  printf 'argc=%s\\n' \"$#\"\n  for arg in \"$@\"; do printf 'arg=%s\\n' \"$arg\"; done\n} > \"$FAKE_CARGO_RECORD\"\nprintf 'native-cargo-stdout-marker\\n'\n",
    );

    let mut command = Command::new("/bin/sh");
    command
        .args([
            "-c",
            r#"exec "$CARGO_MCP_E2E_BINARY" --timeout-seconds 10 2>"$CARGO_MCP_E2E_STDERR""#,
        ])
        .env("CARGO_MCP_E2E_BINARY", env!("CARGO_BIN_EXE_cargo-mcp"))
        .env("CARGO_MCP_E2E_STDERR", &stderr_path)
        .env(
            "PATH",
            process::prepend_path(&fake_bin, std::env::var_os("PATH")),
        )
        .env("FAKE_CARGO_RECORD", &record_path)
        .current_dir(workspace.path());
    let mut client = mcp::spawn_stdio(command).await.unwrap();

    let blocked = call_cargo(
        &client,
        "publish",
        &["--token", CRED, "--config", PATH_MARKER],
        None,
    )
    .await;
    assert_eq!(
        blocked.error.as_deref(),
        Some("Blocked dangerous cargo command: publish")
    );
    assert!(!record_path.exists());

    let build = call_cargo(&client, "build", &[], None).await;
    assert!(build.is_success() && build.output == vec!["native-cargo-stdout-marker\n"]);
    assert_record(&record_path, &["argc=1".into(), "arg=build".into()]);
    client.close().await.unwrap();

    let stderr = std::fs::read_to_string(&stderr_path).unwrap();
    for expected in [
        "cargo_mcp: starting MCP server",
        "cargo-mcp: tool=cargo_command starting",
        "cargo-mcp: tool=cargo_command finished in",
    ] {
        assert!(stderr.contains(expected), "{stderr}");
    }
    assert!(
        !stderr.contains(CRED) && !stderr.contains(PATH_MARKER),
        "{stderr}"
    );
}
