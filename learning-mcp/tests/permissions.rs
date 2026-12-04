#![cfg(unix)]
#![forbid(unsafe_code)]

#[expect(
    dead_code,
    reason = "the shared fixture module has helpers unused by this focused boundary test"
)]
mod common;
use common::{Client, checkout, seed, subject, write};
use rmcp::service::ServiceError;
use serde_json::{Value, json, to_value};
use std::{fs, os::unix::fs::PermissionsExt, path::Path};
use tempfile::TempDir;
use tokio::process::Command as TokioCommand;

fn zero_umask_command(root: &Path, wrapper_dir: &TempDir) -> TokioCommand {
    let wrapper = wrapper_dir.path().join("learning-mcp-zero-umask");
    fs::write(
        &wrapper,
        "#!/bin/sh\numask 000\nexec \"$LEARNING_MCP_BIN\" \"$@\"\n",
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();

    let cli_directory = Path::new(env!("CARGO_BIN_EXE_learning-cli"))
        .parent()
        .unwrap();
    let mut search_path = vec![cli_directory.to_path_buf()];
    search_path.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    let path = std::env::join_paths(search_path).unwrap();

    let mut command = TokioCommand::new(wrapper);
    command
        .current_dir(root)
        .kill_on_drop(true)
        .env("LEARNING_MCP_BIN", env!("CARGO_BIN_EXE_learning-mcp"))
        .env("PATH", path);
    command
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

fn add_authored_wrapper(path: &Path, marker: &str) {
    let text = fs::read_to_string(path).unwrap();
    let start_marker = format!("<!-- LEARNING-MCP:{marker}:START -->");
    let end_marker = format!("<!-- LEARNING-MCP:{marker}:END -->");
    let start = text.find(&start_marker).unwrap();
    let end = text.find(&end_marker).unwrap();
    assert!(start < end);
    let after_end = end + end_marker.len();
    fs::write(
        path,
        format!(
            "{}Authored prefix.\n{}{}\nAuthored suffix.\n{}",
            &text[..start],
            &text[start..end],
            end_marker,
            &text[after_end..]
        ),
    )
    .unwrap();
}

fn repair(client: &mut Client) -> Value {
    let result = match client.send_request(
        "tools/call",
        json!({"name":"learning_command","arguments":{"args":["validate","--repair","--as-of","2026-01-10"]}}),
    ) {
        Ok(result) => to_value(result).unwrap(),
        Err(ServiceError::McpError(error)) => panic!("MCP request rejected: {error}"),
        Err(error) => panic!("MCP transport failed: {error}"),
    };
    assert_ne!(result["isError"], true);
    decode(&result)
}

fn decode(result: &Value) -> Value {
    assert_eq!(result["content"].as_array().unwrap().len(), 1);
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.len() <= cmd_mcp::OUTPUT_LIMIT);
    let (metadata, streams) = text
        .split_once("\n\nstdout:\n")
        .map_or(("", text), |(metadata, streams)| (metadata, streams));
    let stdout = streams
        .split_once("\n\nstderr:\n")
        .map_or(streams, |(stdout, _)| stdout);
    if metadata.lines().any(|line| line.starts_with("status:")) {
        assert!(
            metadata.lines().any(|line| line == "status: 0"),
            "{metadata}"
        );
    }
    serde_yaml_ng::from_str(stdout).unwrap()
}

// Requirement: (LEARN-005) | specs/learning/spec.md#requirement-learn-005-repository-confinement
// Atomic generated writes remain private and confined to the learning directory.
// Scenario: (LEARN-005-c) | specs/learning/spec.md#scenario-preserve-generated-file-permissions
// New output uses a private mode and replacement preserves an existing regular target's mode.
// Proves: the production MCP adapter and its real CLI child create generated outputs privately under umask 000, preserve existing Unix modes and authored wrappers when atomically replacing targets, and remain correct and idempotent.
// Flow: seed a temporary checkout, repair under a zero-umask production process, inspect new and replaced output modes and contents, repeat repair and recreate the overview, compare authored bytes and Git metadata, then stop and clean.
#[test]
fn repair_permissions_are_private_and_preserved() {
    let root = checkout();
    seed(root.path());
    let overview = root.path().join("subjects/README.md");
    let progress = root.path().join("subjects/cs/progress.md");
    let authored = root.path().join("subjects/cs/overview.md");
    let wrapper_dir = tempfile::tempdir().unwrap();
    let command = zero_umask_command(root.path(), &wrapper_dir);
    let mut client = Client::new_with_command(command);

    let created = repair(&mut client);
    assert_eq!(created["valid"], true, "{created}");
    assert_eq!(
        created["changed_paths"],
        json!(["subjects/README.md", "subjects/cs/progress.md"])
    );
    assert_eq!(mode(&overview), 0o600);
    assert_eq!(mode(&progress), 0o600);
    let overview_text = fs::read_to_string(&overview).unwrap();
    let progress_text = fs::read_to_string(&progress).unwrap();
    assert!(overview_text.contains("[Computer science](cs/overview.md)"));
    assert!(progress_text.contains("[cs-attempt-one](assessments/one.md)"));

    add_authored_wrapper(&overview, "OVERVIEW");
    add_authored_wrapper(&progress, "PROGRESS");
    fs::set_permissions(&overview, fs::Permissions::from_mode(0o640)).unwrap();
    fs::set_permissions(&progress, fs::Permissions::from_mode(0o600)).unwrap();
    let mut changed_subject = subject();
    changed_subject["title"] = json!("Computer science revised");
    changed_subject["plans"][0]["topics"][1]["title"] = json!("Binary search revised");
    write(root.path(), "subjects/cs/overview.md", &changed_subject);
    let authored_bytes = fs::read(&authored).unwrap();

    let replaced = repair(&mut client);
    assert_eq!(replaced["valid"], true, "{replaced}");
    assert_eq!(
        replaced["changed_paths"],
        json!(["subjects/README.md", "subjects/cs/progress.md"])
    );
    assert_eq!(mode(&overview), 0o640);
    assert_eq!(mode(&progress), 0o600);
    let overview_text = fs::read_to_string(&overview).unwrap();
    let progress_text = fs::read_to_string(&progress).unwrap();
    for text in [
        "Authored prefix.",
        "Authored suffix.",
        "Computer science revised",
    ] {
        assert!(overview_text.contains(text), "{text}");
    }
    for text in [
        "Authored prefix.",
        "Authored suffix.",
        "Binary search revised",
        "[cs-attempt-one](assessments/one.md)",
    ] {
        assert!(progress_text.contains(text), "{text}");
    }
    assert_eq!(fs::read(&authored).unwrap(), authored_bytes);
    let overview_bytes = fs::read(&overview).unwrap();
    let progress_bytes = fs::read(&progress).unwrap();

    let repeated = repair(&mut client);
    assert_eq!(repeated["valid"], true, "{repeated}");
    assert_eq!(repeated["repaired"], false);
    assert_eq!(repeated["changed_paths"], json!([]));
    assert_eq!(fs::read(&overview).unwrap(), overview_bytes);
    assert_eq!(fs::read(&progress).unwrap(), progress_bytes);
    assert_eq!(fs::read(&authored).unwrap(), authored_bytes);
    assert_eq!(mode(&overview), 0o640);
    assert_eq!(mode(&progress), 0o600);

    fs::remove_file(&overview).unwrap();
    let recreated = repair(&mut client);
    assert_eq!(recreated["valid"], true, "{recreated}");
    assert_eq!(recreated["changed_paths"], json!(["subjects/README.md"]));
    assert_eq!(mode(&overview), 0o600);
    assert!(
        fs::read_to_string(&overview)
            .unwrap()
            .contains("[Computer science revised](cs/overview.md)")
    );
    assert_eq!(fs::read(&authored).unwrap(), authored_bytes);
    let recreated_bytes = fs::read(&overview).unwrap();
    let repeat_recreated = repair(&mut client);
    assert_eq!(repeat_recreated["valid"], true, "{repeat_recreated}");
    assert_eq!(repeat_recreated["repaired"], false);
    assert_eq!(repeat_recreated["changed_paths"], json!([]));
    assert_eq!(fs::read(&overview).unwrap(), recreated_bytes);
    assert_eq!(mode(&overview), 0o600);
    assert_eq!(mode(&progress), 0o600);
    assert!(!root.path().join("subjects/.learning-mcp.lock").exists());
    assert_eq!(
        fs::read_to_string(root.path().join(".git/config")).unwrap(),
        "protected Git metadata\n"
    );
}
