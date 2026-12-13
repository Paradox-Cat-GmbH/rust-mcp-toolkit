//! Shared production-stdio checks for the native command wrappers.
use rmcp::{ServiceExt, model::CallToolRequestParams, transport::TokioChildProcess};
use serde_json::{Value, json};
use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "tool-mode-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn call(
    client: &rmcp::service::RunningService<rmcp::RoleClient, ()>,
    tool: &str,
    args: Value,
) -> String {
    let response = tokio::time::timeout(
        Duration::from_secs(15),
        client.peer().call_tool(
            CallToolRequestParams::new(tool.to_owned())
                .with_arguments(args.as_object().unwrap().clone()),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    response.content[0].as_text().unwrap().text.clone()
}

fn verify_startup(binary: &str) {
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

async fn verify_github(
    client: &rmcp::service::RunningService<rmcp::RoleClient, ()>,
    mode: Option<&str>,
) {
    for args in [
        json!({"command":"help"}),
        json!({"command":"pr-diff-link", "args":["1", "src/main.rs"], "repo":"owner/repo"}),
    ] {
        let result = call(client, "gh_command", args).await;
        if mode == Some("codemode") {
            let parsed: cmd_mcp::CmdResult = serde_json::from_str(&result).unwrap();
            assert_eq!(parsed.exit_code, Some(0));
        } else {
            assert!(result.starts_with("exit_code: 0"));
        }
    }
    let attachment = call(client, "gh_command", json!({"command":"issue", "args":["create", "--title", "title", "--body", "body"], "repo":"owner/repo", "attachments":["image.png"]})).await;
    assert!(!attachment.contains("SYNTHETIC_SECRET"), "{attachment}");
    assert!(attachment.contains("[REDACTED]"), "{attachment}");
    if mode == Some("codemode") {
        let parsed: cmd_mcp::CmdResult = serde_json::from_str(&attachment).unwrap();
        assert_eq!(parsed.exit_code, Some(0));
    } else {
        assert!(attachment.starts_with("exit_code: 0"));
    }
    let failed = call(client, "gh_command", json!({"command":"issue", "args":["create", "--title", "title", "--body", "FAIL_ATTACHMENT"], "repo":"owner/repo", "attachments":["image.png"]})).await;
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
    let watch = call(
        client,
        "pr_merge_watch",
        json!({"action":"create", "repo":"owner/repo", "pr":1}),
    )
    .await;
    let watch: Value = serde_json::from_str(&watch).unwrap();
    assert!(watch["watch_id"].is_string());
}

pub(crate) async fn verify(binary: &str, kind: &str) {
    verify_startup(binary);
    let root = Fixture::new();
    for executable in ["git", "gh", "cargo", "gradlew"] {
        let path = root.path().join(executable);
        std::fs::write(&path, "#!/bin/sh\nprintf 'called\\n' >> \"$MODE_LOG\"\nfor arg in \"$@\"; do if [ \"$arg\" = FAIL_ATTACHMENT ]; then printf 'failure SYNTHETIC_SECRET\\n' >&2; exit 1; fi; done\nprintf 'fixture output SYNTHETIC_SECRET\\n'\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(root.path().join("image.png"), b"image").unwrap();
    let log = root.path().join("calls");
    let (tool, success, rejected, rejection) = requests(kind);
    let mut baseline = None;
    let mut direct_output = None;
    let mut direct_error = None;
    for mode in [None, Some("direct"), Some("codemode")] {
        let mut command = tokio::process::Command::new(binary);
        command
            .current_dir(root.path())
            .env("MODE_LOG", &log)
            .env("GH_TOKEN", "SYNTHETIC_SECRET")
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    root.path().display(),
                    std::env::var("PATH").unwrap_or_default()
                ),
            )
            .kill_on_drop(true);
        if kind == "github" {
            command.args(["--write", "--allow-repo", "owner/repo"]);
        }
        if let Some(mode) = mode {
            command.args(["--tool-mode", mode]);
        }
        let mut client = ().serve(TokioChildProcess::new(command).unwrap()).await.unwrap();
        let tools = client.peer().list_tools(Default::default()).await.unwrap();
        let listing = serde_json::to_value(&tools.tools).unwrap();
        let names: Vec<_> = tools.tools.iter().map(|tool| tool.name.as_ref()).collect();
        if kind == "github" {
            assert_eq!(names, ["gh_command", "pr_merge_watch"]);
        } else {
            assert_eq!(names, [tool]);
        }
        if let Some(expected) = &baseline {
            assert_eq!(&listing, expected);
        } else {
            baseline = Some(listing);
        }
        let output = call(&client, tool, success.clone()).await;
        let before = std::fs::read(&log).unwrap_or_default();
        let error = call(&client, tool, rejected.clone()).await;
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
            if let Some(expected) = &direct_output {
                assert_eq!(&output, expected);
            } else {
                direct_output = Some(output);
            }
            if let Some(expected) = &direct_error {
                assert_eq!(&error, expected);
            } else {
                direct_error = Some(error);
            }
        }
        if kind == "github" {
            verify_github(&client, mode).await;
        }
        client.close().await.unwrap();
    }
}
