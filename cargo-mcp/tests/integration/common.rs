use cmd_mcp::CmdResult;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::TempDir;
use test_support::{mcp, process};

pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

pub(crate) async fn call_cargo(
    client: &mcp::Client,
    command: &str,
    args: &[&str],
    cwd: Option<Value>,
) -> CmdResult {
    let mut payload = json!({"command": command, "args": args});
    if let Some(cwd) = cwd {
        payload["cwd"] = cwd;
    }
    mcp::call_cmd(client, "cargo_command", payload, REQUEST_TIMEOUT).await
}

#[cfg(unix)]
pub(crate) async fn start_with_recording_fake(
    workspace: &TempDir,
    script: &str,
    extra_env: &[(&str, &Path)],
) -> (mcp::Client, PathBuf) {
    let fake_bin = workspace.path().join("bin");
    let record_path = workspace.path().join("cargo-record.txt");
    process::write_executable_script(&fake_bin.join("cargo"), script);
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_cargo-mcp"));
    command
        .args(["--timeout-seconds", "10"])
        .env(
            "PATH",
            process::prepend_path(&fake_bin, std::env::var_os("PATH")),
        )
        .env("FAKE_CARGO_RECORD", &record_path)
        .current_dir(workspace.path());
    for (k, v) in extra_env {
        command.env(k, v);
    }
    (mcp::spawn_stdio(command).await.unwrap(), record_path)
}

#[cfg(unix)]
pub(crate) const DEFAULT_FAKE_CARGO: &str = "#!/bin/sh\n{\n  printf 'argc=%s\\n' \"$#\"\n  for arg in \"$@\"; do printf 'arg=%s\\n' \"$arg\"; done\n} > \"$FAKE_CARGO_RECORD\"\nprintf 'fake-cargo-output\\n'\n";
