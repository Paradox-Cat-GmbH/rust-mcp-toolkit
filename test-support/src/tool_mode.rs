//! Shared production-stdio tool-mode verification for native command wrappers.

use crate::{mcp, process};
use serde_json::{Value, json};
use std::{process::Command, time::Duration};

pub fn assert_described(tools: &[rmcp::model::Tool], name: &str, value: &Value) {
    let description = tools
        .iter()
        .find(|t| t.name == name)
        .unwrap()
        .description
        .as_deref()
        .unwrap();
    for key in value.as_object().unwrap().keys() {
        assert!(
            description.contains(key),
            "{name}: {key} missing in {description}"
        );
    }
}

pub fn verify_startup(binary: &str) {
    let help = Command::new(binary).arg("--help").output().unwrap();
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    for part in ["--tool-mode", "direct", "codemode"] {
        assert!(help.contains(part), "{help}");
    }
    let invalid = Command::new(binary)
        .args(["--tool-mode", "invalid"])
        .output()
        .unwrap();
    assert!(!invalid.status.success());
    let diagnostic = String::from_utf8_lossy(&invalid.stderr);
    assert!(
        diagnostic.contains("invalid")
            && diagnostic.contains("direct")
            && diagnostic.contains("codemode"),
        "{diagnostic}"
    );
}

fn requests(kind: &str) -> (&'static str, Value, Value, &'static str) {
    match kind {
        "git" => (
            "git_command",
            json!({"command":"help"}),
            json!({"command":"push"}),
            "write",
        ),
        "cargo" => (
            "cargo_command",
            json!({"command":"version"}),
            json!({"command":"publish"}),
            "Blocked dangerous cargo",
        ),
        "gradlew" => (
            "gradlew_command",
            json!({"command":"tasks"}),
            json!({"command":"clean"}),
            "Blocked dangerous gradlew",
        ),
        "android" => (
            "android_command",
            json!({"args":["--help"]}),
            json!({"args":["--tool-mode=codemode"]}),
            "Startup option --tool-mode",
        ),
        "github" => (
            "gh_command",
            json!({"command":"issue", "args":["list"], "repo":"owner/repo"}),
            json!({"command":"api"}),
            "Blocked",
        ),
        _ => unreachable!(),
    }
}

async fn verify_github(client: &mcp::Client, mode: Option<&str>) {
    let timeout = Duration::from_secs(15);
    for args in [
        json!({"command":"help"}),
        json!({"command":"pr-diff-link", "args":["1", "src/main.rs"], "repo":"owner/repo"}),
    ] {
        let result = mcp::call_text(client, "gh_command", args, timeout).await;
        if mode == Some("codemode") {
            let parsed: cmd_mcp::CmdResult = serde_json::from_str(&result).unwrap();
            assert_eq!(parsed.exit_code, Some(0));
        } else {
            assert!(result.starts_with("exit_code: 0"));
        }
    }
    let attachment = mcp::call_text(
        client,
        "gh_command",
        json!({"command":"issue", "args":["create", "--title", "title", "--body", "body"], "repo":"owner/repo", "attachments":["image.png"]}),
        timeout,
    )
    .await;
    assert!(!attachment.contains("SYNTHETIC_SECRET"), "{attachment}");
    assert!(attachment.contains("[REDACTED]"), "{attachment}");
    if mode == Some("codemode") {
        let parsed: cmd_mcp::CmdResult = serde_json::from_str(&attachment).unwrap();
        assert_eq!(parsed.exit_code, Some(0));
    } else {
        assert!(attachment.starts_with("exit_code: 0"));
    }
    let failed = mcp::call_text(
        client,
        "gh_command",
        json!({"command":"issue", "args":["create", "--title", "title", "--body", "FAIL_ATTACHMENT"], "repo":"owner/repo", "attachments":["image.png"]}),
        timeout,
    )
    .await;
    assert!(!failed.contains("SYNTHETIC_SECRET"), "{failed}");
    assert!(
        failed.contains("[REDACTED]") && failed.contains("Inspect GitHub before retrying"),
        "{failed}"
    );
    if mode == Some("codemode") {
        let parsed: cmd_mcp::CmdResult = serde_json::from_str(&failed).unwrap();
        assert!(parsed.error.unwrap().contains("--attach failed"));
    } else {
        assert!(failed.starts_with("error: "));
    }
    let watch = mcp::call_json(
        client,
        "pr_merge_watch",
        json!({"action":"create", "repo":"owner/repo", "pr":1}),
        timeout,
    )
    .await;
    assert!(watch["watch_id"].is_string());
}

pub async fn verify(binary: &str, kind: &str) {
    verify_startup(binary);
    let root = tempfile::tempdir().unwrap();
    let root_path = root.path().canonicalize().unwrap();
    for executable in ["git", "gh", "cargo", "gradlew"] {
        process::write_executable_script(
            &root_path.join(executable),
            "#!/bin/sh\nprintf 'called\\n' >> \"$MODE_LOG\"\nfor arg in \"$@\"; do if [ \"$arg\" = FAIL_ATTACHMENT ]; then printf 'failure SYNTHETIC_SECRET\\n' >&2; exit 1; fi; done\nprintf 'fixture output SYNTHETIC_SECRET\\n'\n",
        );
    }
    std::fs::write(root_path.join("image.png"), b"image").unwrap();
    let path_env = process::prepend_path(&root_path, std::env::var_os("PATH"));
    let (tool, success, rejected, rejection) = requests(kind);
    let timeout = Duration::from_secs(15);

    let run_mode = |label: &'static str, mode: Option<&'static str>| {
        let root_path = root_path.clone();
        let path_env = path_env.clone();
        let success = success.clone();
        let rejected = rejected.clone();
        async move {
            let log = root_path.join(format!("calls-{label}"));
            let mut command = tokio::process::Command::new(binary);
            command
                .current_dir(&root_path)
                .env("MODE_LOG", &log)
                .env("GH_TOKEN", "SYNTHETIC_SECRET")
                .env("PATH", &path_env);
            if kind == "github" {
                command.args(["--write", "--allow-repo", "owner/repo"]);
            }
            if let Some(mode) = mode {
                command.args(["--tool-mode", mode]);
            }
            let mut client = mcp::spawn_stdio(command).await.unwrap();
            let tools = mcp::list_tools(&client).await;
            let listing = serde_json::to_value(&tools).unwrap();
            let names: Vec<_> = tools.iter().map(|t| t.name.as_ref()).collect();
            if kind == "github" {
                assert_eq!(names, ["gh_command", "pr_merge_watch"]);
            } else {
                assert_eq!(names, [tool]);
            }
            let output = mcp::call_text(&client, tool, success, timeout).await;
            let before = std::fs::read(&log).unwrap_or_default();
            let error = mcp::call_text(&client, tool, rejected, timeout).await;
            assert_eq!(
                std::fs::read(&log).unwrap_or_default(),
                before,
                "rejected request spawned a command"
            );
            if mode == Some("codemode") {
                let result: cmd_mcp::CmdResult = serde_json::from_str(&output).unwrap();
                assert_eq!(result.exit_code, Some(0));
                assert!(!result.output.is_empty());
                if kind != "android" {
                    assert_eq!(result.output, ["fixture output SYNTHETIC_SECRET\n"]);
                }
                let result: cmd_mcp::CmdResult = serde_json::from_str(&error).unwrap();
                assert!(result.error.unwrap().contains(rejection), "{error}");
            } else {
                assert!(output.starts_with("exit_code: 0\n\nstdout:\n"), "{output}");
                if kind != "android" {
                    assert_eq!(
                        output,
                        "exit_code: 0\n\nstdout:\nfixture output SYNTHETIC_SECRET\n"
                    );
                }
                assert!(
                    error.starts_with("error: ")
                        && error.to_lowercase().contains(&rejection.to_lowercase()),
                    "{error}"
                );
            }
            if kind == "github" {
                verify_github(&client, mode).await;
            }
            client.close().await.unwrap();
            (listing, output, error)
        }
    };

    let (default_res, direct_res, codemode_res) = tokio::join!(
        run_mode("default", None),
        run_mode("direct", Some("direct")),
        run_mode("codemode", Some("codemode")),
    );
    assert_eq!(default_res.0, direct_res.0);
    assert_eq!(default_res.0, codemode_res.0);
    assert_eq!(default_res.1, direct_res.1);
    assert_eq!(default_res.2, direct_res.2);
}
