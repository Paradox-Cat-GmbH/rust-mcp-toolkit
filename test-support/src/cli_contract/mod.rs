//! Shared black-box CLI-adapter contract assertions (parallelized, compiled once).

#[cfg(unix)]
mod path_lookup;

use crate::{git::TempGitRepo, mcp, process};
use rmcp::{
    model::CallToolRequestParams,
    service::{RoleClient, RunningService},
};
use serde_json::json;
#[cfg(not(unix))]
use std::path::PathBuf;
use std::{
    ffi::OsStr,
    path::Path,
    process::{Output, Stdio},
    time::Duration,
};

#[derive(Clone, Copy)]
pub(super) enum PathSetting<'a> {
    Inherit,
    Set(&'a OsStr),
    Unset,
}

fn clear_test_environment(command: &mut tokio::process::Command) {
    for (name, _) in std::env::vars_os().filter(|(name, _)| {
        name.to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
    }) {
        command.env_remove(name);
    }
    for name in [
        "CONFLUENCE_API_TOKEN",
        "JIRA_API_TOKEN",
        "GERRIT_USERNAME",
        "GERRIT_HTTP_PASSWORD",
        "ZUUL_API_TOKEN",
        "RUST_MCP_DIRECTORY_PATH",
        "RUST_MCP_CLI",
        "RUST_MCP_CANCEL_FILE",
        "RUST_MCP_TEST_CLI_CWD_LOG",
        "RUST_MCP_TEST_REAL_CLI",
        "RUST_MCP_TEST_COMPANION_LOG",
    ] {
        command.env_remove(name);
    }
}

fn set_path(command: &mut tokio::process::Command, path: PathSetting<'_>) {
    match path {
        PathSetting::Inherit => {}
        PathSetting::Set(path) => {
            command.env("PATH", path);
        }
        PathSetting::Unset => {
            command.env_remove("PATH");
        }
    }
}

pub(super) fn mcp_command(
    binary: &Path,
    cwd: &Path,
    startup_args: &[&str],
    path: PathSetting<'_>,
) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(binary);
    command
        .current_dir(cwd)
        .args(startup_args)
        .kill_on_drop(true);
    clear_test_environment(&mut command);
    set_path(&mut command, path);
    command
}

pub(super) async fn serve_mcp(
    command: tokio::process::Command,
) -> anyhow::Result<RunningService<RoleClient, ()>> {
    mcp::spawn_stdio(command).await
}

async fn native_with_path(
    binary: &str,
    cwd: &Path,
    startup_args: &[&str],
    args: &[&str],
    path: PathSetting<'_>,
) -> Output {
    let mut command = tokio::process::Command::new(binary);
    command
        .current_dir(cwd)
        .args(startup_args)
        .args(args)
        .stdin(Stdio::null())
        .kill_on_drop(true);
    clear_test_environment(&mut command);
    command.env_remove("RUST_MCP_CA_BYTES");
    set_path(&mut command, path);
    tokio::time::timeout(Duration::from_secs(15), command.output())
        .await
        .unwrap()
        .unwrap()
}

async fn git(cwd: &Path, home: &Path, args: &[&str]) -> Output {
    let mut command = tokio::process::Command::new("git");
    TempGitRepo::configure_command(&mut command, home);
    command
        .current_dir(cwd)
        .args(args)
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(15), command.output())
        .await
        .unwrap()
        .unwrap();
    assert!(
        output.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn assert_no_fixture_writes(root: &Path) {
    for path in ["subjects", "specs", "AGENTS.md", "injected-file"] {
        assert!(
            !root.join(path).exists(),
            "unexpected fixture write at {}",
            root.join(path).display()
        );
    }
}

pub async fn verify(
    cli: &str,
    mcp_bin: &str,
    tool: &str,
    overview: &str,
    command_help: &str,
    protected: &[&str],
) {
    let expected_tools = [tool];
    verify_with_tools_and_startup(CliContract {
        cli,
        mcp: mcp_bin,
        tool,
        overview,
        command_help,
        protected_flags: protected,
        expected_tools: &expected_tools,
        startup_args: &[],
        path_startup_args: None,
    })
    .await;
}

pub struct CliContract<'a> {
    pub cli: &'a str,
    pub mcp: &'a str,
    pub tool: &'a str,
    pub overview: &'a str,
    pub command_help: &'a str,
    pub protected_flags: &'a [&'a str],
    pub expected_tools: &'a [&'a str],
    pub startup_args: &'a [&'a str],
    pub path_startup_args: Option<&'a [&'a str]>,
}

#[allow(
    clippy::too_many_lines,
    reason = "consolidated black-box CLI-first adapter contract"
)]
pub async fn verify_with_tools_and_startup(contract: CliContract<'_>) {
    let CliContract {
        cli,
        mcp: mcp_bin,
        tool,
        overview,
        command_help,
        protected_flags,
        expected_tools,
        startup_args,
        path_startup_args,
    } = contract;
    let path_startup_args = path_startup_args.unwrap_or(startup_args);
    let fixture = tempfile::tempdir().unwrap();
    let empty_path = fixture.path().join("empty-path");
    let outside = fixture.path().join("outside-git");
    let main = fixture.path().join("main");
    let root = fixture.path().join("linked");
    let sibling = fixture.path().join("sibling");
    let home = fixture.path().join("home");
    for dir in [&outside, &empty_path, &home, &main] {
        std::fs::create_dir(dir).unwrap();
    }

    let help_checks = async {
        let sub_args = [command_help, "--help"];
        let (top, sub) = tokio::join!(
            native_with_path(cli, &outside, &[], &["--help"], PathSetting::Inherit),
            native_with_path(cli, &outside, &[], &sub_args, PathSetting::Inherit),
        );
        for result in [top, sub] {
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            let text = String::from_utf8(result.stdout).unwrap();
            assert!(text.contains("Usage:") && text.contains("--help"));
            assert!(result.stderr.is_empty());
        }
    };

    let git_setup = async {
        git(&main, &home, &["init", "--quiet", "--initial-branch=main"]).await;
        std::fs::write(main.join("guard"), "preserve user bytes").unwrap();
        std::fs::write(main.join("tracked.txt"), "main repository fixture\n").unwrap();
        git(&main, &home, &["add", "guard", "tracked.txt"]).await;
        git(
            &main,
            &home,
            &[
                "-c",
                "user.name=CLI contract",
                "-c",
                "user.email=cli-contract@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--quiet",
                "-m",
                "fixture",
            ],
        )
        .await;
        for (branch, dest) in [("cli-contract", "../linked"), ("cli-sibling", "../sibling")] {
            git(
                &main,
                &home,
                &["worktree", "add", "--quiet", "-b", branch, dest],
            )
            .await;
        }
        assert!(
            main.join(".git").is_dir()
                && root.join(".git").is_file()
                && sibling.join(".git").is_file()
        );
    };

    tokio::join!(help_checks, git_setup);

    let copied = fixture
        .path()
        .join(format!("isolated-mcp{}", std::env::consts::EXE_SUFFIX));
    process::install_executable_copy(Path::new(mcp_bin), &copied);

    let missing_companion_check = async {
        let result = native_with_path(
            copied.to_str().unwrap(),
            &main,
            startup_args,
            &[],
            PathSetting::Set(empty_path.as_os_str()),
        )
        .await;
        assert!(!result.status.success() && result.stdout.is_empty());
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(error.contains("Missing companion CLI"));
        assert!(error.contains("PATH") && error.contains("beside"));
        assert!(!error.contains(&empty_path.display().to_string()));
    };

    let overview_args = [overview];
    let reference_future = native_with_path(
        cli,
        &root,
        startup_args,
        &overview_args,
        PathSetting::Inherit,
    );

    #[cfg(unix)]
    let (reference, (), ()) = tokio::join!(
        reference_future,
        path_lookup::verify_path_companion_lookup(
            fixture.path(),
            mcp_bin,
            cli,
            &sibling,
            tool,
            path_startup_args,
        ),
        missing_companion_check,
    );
    #[cfg(not(unix))]
    let (reference, ()) = {
        let _ = path_startup_args;
        tokio::join!(reference_future, missing_companion_check)
    };

    assert!(
        reference.status.success(),
        "{}",
        String::from_utf8_lossy(&reference.stderr)
    );
    assert!(reference.stderr.is_empty());
    let reference = String::from_utf8(reference.stdout).unwrap();
    let value: serde_json::Value = serde_yaml_ng::from_str(&reference).unwrap();
    assert!(value.is_object());

    #[cfg(unix)]
    let (mcp_executable, child_cwd_log, real_cli) =
        path_lookup::install_unix_cwd_probe(fixture.path(), mcp_bin, cli);
    #[cfg(not(unix))]
    let mcp_executable = PathBuf::from(mcp_bin);

    let mut command = mcp_command(
        &mcp_executable,
        &root,
        startup_args,
        PathSetting::Set(empty_path.as_os_str()),
    );
    #[cfg(unix)]
    command
        .env(path_lookup::CLI_CWD_LOG_ENV, &child_cwd_log)
        .env(path_lookup::REAL_CLI_ENV, &real_cli);
    let mut client = serve_mcp(command).await.unwrap();
    let tools = mcp::list_tools(&client).await;
    let names: Vec<_> = tools.iter().map(|c| c.name.as_ref()).collect();
    assert_eq!(names, expected_tools);
    let command_tool = tools
        .iter()
        .find(|c| c.name.as_ref() == tool)
        .expect("command adapter tool is listed");
    let description = command_tool.description.as_deref().unwrap();
    assert!(description.len() < 300 && description.contains("--help"));
    assert_eq!(command_tool.input_schema["required"], json!(["args"]));
    assert_eq!(command_tool.input_schema["additionalProperties"], false);

    #[cfg(unix)]
    let startup_cwd_log = std::fs::read(&child_cwd_log).expect("startup CLI cwd log");
    for args in [
        vec!["--help"],
        vec![overview],
        vec!["not-a-command"],
        vec!["not-a-command; touch injected-file"],
    ] {
        let result = mcp::call_tool(
            &client,
            tool,
            json!({"args": args}),
            Duration::from_secs(15),
        )
        .await;
        assert!(
            serde_json::to_value(&result)
                .unwrap()
                .get("structuredContent")
                .is_none()
        );
        let text = &result.content[0].as_text().unwrap().text;
        if args[0].starts_with("not-a-command") {
            assert!(
                text.starts_with("exit_code: 2")
                    && text.contains("stderr:")
                    && text.contains("unrecognized")
            );
        } else {
            assert!(text.starts_with("exit_code: 0"));
            if args[0] == overview {
                assert_eq!(text.split_once("\n\nstdout:\n").unwrap().1, reference);
            } else {
                assert!(text.contains("Usage:"));
            }
        }
    }

    #[cfg(unix)]
    let cwd_log_after_forwarding = {
        let contents = std::fs::read_to_string(&child_cwd_log).expect("forwarded CLI cwd log");
        let entries: Vec<_> = contents.lines().collect();
        let startup_invocations = String::from_utf8(startup_cwd_log).unwrap().lines().count();
        assert_eq!(entries.len(), startup_invocations + 4, "{contents:?}");
        let canonical_root = root.canonicalize().unwrap();
        let canonical_main = main.canonicalize().unwrap();
        let canonical_sibling = sibling.canonicalize().unwrap();
        assert!(
            entries
                .iter()
                .all(|entry| Path::new(entry) == canonical_root),
            "{contents:?}"
        );
        assert!(entries.iter().all(
            |entry| Path::new(entry) != canonical_main && Path::new(entry) != canonical_sibling
        ));
        std::fs::read(&child_cwd_log).unwrap()
    };

    for flag in protected_flags {
        for arg in [flag.to_string(), format!("{flag}=override")] {
            let text = mcp::call_text(
                &client,
                tool,
                json!({"args": [arg]}),
                Duration::from_secs(15),
            )
            .await;
            assert!(text.contains("pinned") && !text.contains("exit_code:"));
        }
    }
    for args in [
        json!({"args": [true]}),
        json!({"args": "--help"}),
        json!({"args": ["--help"], "cwd": ".."}),
    ] {
        mcp::assert_rejected(&client, tool, args).await;
    }
    for args in [
        vec!["x".to_owned(); 257],
        vec!["x".repeat(65_537)],
        vec!["x\0y".to_owned()],
    ] {
        let text = mcp::call_text(
            &client,
            tool,
            json!({"args": args}),
            Duration::from_secs(15),
        )
        .await;
        assert!(text.contains("safe count/byte limit") && !text.contains("exit_code:"));
    }
    #[cfg(unix)]
    assert_eq!(
        std::fs::read(&child_cwd_log).unwrap(),
        cwd_log_after_forwarding,
        "rejected requests must not spawn the companion"
    );

    let moved_root = fixture.path().join("moved-linked");
    let renamed = match std::fs::rename(&root, &moved_root) {
        Ok(()) => true,
        Err(error) if cfg!(windows) && error.kind() == std::io::ErrorKind::PermissionDenied => {
            false
        }
        Err(error) => panic!("cannot rename startup worktree while server is alive: {error}"),
    };
    if renamed {
        assert!(moved_root.join(".git").is_file());
        assert_eq!(
            std::fs::read_to_string(moved_root.join("guard")).unwrap(),
            "preserve user bytes"
        );
        std::fs::create_dir(&root).unwrap();
        git(
            &root,
            &home,
            &["init", "--quiet", "--initial-branch=replacement"],
        )
        .await;
        std::fs::write(root.join("guard"), "replacement root bytes").unwrap();

        #[cfg(unix)]
        let cwd_log_before_help = std::fs::read(&child_cwd_log).unwrap();
        let result = client
            .peer()
            .call_tool(
                CallToolRequestParams::new(tool.to_owned())
                    .with_arguments(json!({"args": ["--help"]}).as_object().unwrap().clone()),
            )
            .await
            .unwrap();
        let text = &result.content[0].as_text().unwrap().text;
        assert!(
            text.starts_with("error: Server root pathname changed;"),
            "{text}"
        );
        assert!(text.contains("startup directory was moved or is unavailable"));
        assert!(text.contains("Reconnect or restart only this MCP server"));
        assert!(!text.contains("exit_code:") && !text.contains("Usage:"));
        #[cfg(unix)]
        assert_eq!(std::fs::read(&child_cwd_log).unwrap(), cwd_log_before_help);
        assert!(
            serde_json::to_value(&result)
                .unwrap()
                .get("structuredContent")
                .is_none()
        );
    }

    client.close().await.unwrap();
    let active_root = if renamed { &moved_root } else { &root };
    for path in [active_root.as_path(), main.as_path(), sibling.as_path()] {
        assert_eq!(
            std::fs::read_to_string(path.join("guard")).unwrap(),
            "preserve user bytes"
        );
        assert_no_fixture_writes(path);
    }
    if renamed {
        assert_eq!(
            std::fs::read_to_string(root.join("guard")).unwrap(),
            "replacement root bytes"
        );
        assert_no_fixture_writes(&root);
    }
}
