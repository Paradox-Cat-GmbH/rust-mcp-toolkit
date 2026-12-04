//! Shared black-box assertions; only production binaries and MCP boundaries.
use rmcp::{
    ServiceExt,
    model::CallToolRequestParams,
    service::{RoleClient, RunningService},
    transport::TokioChildProcess,
};
use serde_json::json;
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::{Output, Stdio},
    time::Duration,
};

#[cfg(unix)]
const CLI_CWD_LOG_ENV: &str = "RUST_MCP_TEST_CLI_CWD_LOG";
#[cfg(unix)]
const REAL_CLI_ENV: &str = "RUST_MCP_TEST_REAL_CLI";
#[cfg(unix)]
const COMPANION_LOG_ENV: &str = "RUST_MCP_TEST_COMPANION_LOG";

#[derive(Clone, Copy)]
enum PathSetting<'a> {
    Inherit,
    Set(&'a OsStr),
    Unset,
}

fn clear_git_environment(command: &mut tokio::process::Command) {
    for (name, _) in std::env::vars_os().filter(|(name, _)| {
        name.to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
    }) {
        command.env_remove(name);
    }
}

fn clear_test_environment(command: &mut tokio::process::Command) {
    clear_git_environment(command);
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

fn mcp_command(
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

async fn serve_mcp(
    command: tokio::process::Command,
) -> anyhow::Result<RunningService<RoleClient, ()>> {
    Ok(().serve(TokioChildProcess::new(command)?).await?)
}

async fn native(
    binary: &str,
    cwd: &Path,
    startup_args: &[&str],
    args: &[&str],
) -> std::process::Output {
    native_with_path(binary, cwd, startup_args, args, PathSetting::Inherit).await
}

async fn native_with_path(
    binary: &str,
    cwd: &Path,
    startup_args: &[&str],
    args: &[&str],
    path: PathSetting<'_>,
) -> std::process::Output {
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

async fn git(
    cwd: &Path,
    global_config: &Path,
    home: &Path,
    templates: &Path,
    args: &[&str],
) -> Output {
    let mut command = tokio::process::Command::new("git");
    command
        .current_dir(cwd)
        .args(args)
        .stdin(Stdio::null())
        .kill_on_drop(true);
    clear_git_environment(&mut command);
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", global_config)
        .env("GIT_TEMPLATE_DIR", templates)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("GIT_AUTHOR_NAME", "CLI contract")
        .env("GIT_AUTHOR_EMAIL", "cli-contract@example.invalid")
        .env("GIT_AUTHOR_DATE", "2000-01-01T00:00:00+00:00")
        .env("GIT_COMMITTER_NAME", "CLI contract")
        .env("GIT_COMMITTER_EMAIL", "cli-contract@example.invalid")
        .env("GIT_COMMITTER_DATE", "2000-01-01T00:00:00+00:00");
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

/// Install an unchanged production adapter beside a Unix-only black-box shim.
/// The shim records the adapter's actual child cwd, then execs the real CLI.
/// Other platforms keep the direct production-adapter case without this probe.
#[cfg(unix)]
fn install_unix_cwd_probe(fixture: &Path, mcp: &str, cli: &str) -> (PathBuf, PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;

    let mcp_source = Path::new(mcp).canonicalize().unwrap();
    let cli_source = Path::new(cli).canonicalize().unwrap();
    let installed = fixture.join("installed-fixture");
    std::fs::create_dir(&installed).unwrap();

    let installed_mcp = installed.join(mcp_source.file_name().unwrap());
    std::fs::copy(&mcp_source, &installed_mcp).unwrap();
    std::fs::set_permissions(
        &installed_mcp,
        std::fs::metadata(&mcp_source).unwrap().permissions(),
    )
    .unwrap();

    let shim = installed.join(cli_source.file_name().unwrap());
    std::fs::write(
        &shim,
        format!("#!/bin/sh\npwd -P >> \"${CLI_CWD_LOG_ENV}\"\nexec \"${REAL_CLI_ENV}\" \"$@\"\n"),
    )
    .unwrap();
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();

    let cwd_log = fixture.join("companion-cwds.log");
    (installed_mcp, cwd_log, cli_source)
}

#[cfg(unix)]
fn write_unix_companion(path: &Path, event: &str, fail_configuration: bool) {
    use std::os::unix::fs::PermissionsExt;

    let behavior = if fail_configuration {
        "echo 'intentional companion configuration failure' >&2\nexit 42\n".to_owned()
    } else {
        format!("exec \"${{{REAL_CLI_ENV}}}\" \"$@\"\n")
    };
    let script =
        format!("#!/bin/sh\nprintf '%s\\n' '{event}' >> \"${{{COMPANION_LOG_ENV}}}\"\n{behavior}");
    std::fs::write(path, script).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
fn install_unix_path_probe(fixture: &Path, mcp: &str, cli: &str) -> PathBuf {
    let mcp_source = Path::new(mcp).canonicalize().unwrap();
    let cli_source = Path::new(cli).canonicalize().unwrap();
    let installed = fixture.join("path-probe-installed");
    std::fs::create_dir(&installed).unwrap();

    let installed_mcp = installed.join(mcp_source.file_name().unwrap());
    std::fs::copy(&mcp_source, &installed_mcp).unwrap();
    std::fs::set_permissions(
        &installed_mcp,
        std::fs::metadata(&mcp_source).unwrap().permissions(),
    )
    .unwrap();

    let sibling = installed.join(cli_source.file_name().unwrap());
    write_unix_companion(&sibling, "sibling", false);
    installed_mcp
}

#[cfg(unix)]
fn companion_log(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[cfg(unix)]
async fn verify_path_companion_lookup(
    fixture: &Path,
    mcp: &str,
    cli: &str,
    cwd: &Path,
    tool: &str,
    startup_args: &[&str],
) {
    use std::os::unix::fs::PermissionsExt;

    let installed_mcp = install_unix_path_probe(fixture, mcp, cli);
    let cli_filename = Path::new(cli)
        .canonicalize()
        .unwrap()
        .file_name()
        .unwrap()
        .to_os_string();

    let missing_path = fixture.join("missing-path-entry");
    let file_path = fixture.join("file-path-entry");
    let directory_path = fixture.join("directory-path-entry");
    let non_executable_path = fixture.join("non-executable-path-entry");
    let looping_path = fixture.join("looping-path-entry");
    let first_path = fixture.join("first-path-entry");
    let later_path = fixture.join("later-path-entry");
    std::fs::write(&file_path, "not a directory").unwrap();
    std::fs::create_dir(&directory_path).unwrap();
    std::fs::create_dir(directory_path.join(&cli_filename)).unwrap();
    std::fs::create_dir(&non_executable_path).unwrap();
    std::fs::write(non_executable_path.join(&cli_filename), "not executable").unwrap();
    std::fs::set_permissions(
        non_executable_path.join(&cli_filename),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    std::fs::create_dir(&looping_path).unwrap();
    let looping_candidate = looping_path.join(&cli_filename);
    std::os::unix::fs::symlink(&looping_candidate, &looping_candidate).unwrap();
    std::fs::create_dir(&first_path).unwrap();
    std::fs::create_dir(&later_path).unwrap();
    write_unix_companion(&first_path.join(&cli_filename), "first-path", false);
    write_unix_companion(&later_path.join(&cli_filename), "later-path", false);

    let ordered_path = std::env::join_paths([
        missing_path.as_os_str(),
        file_path.as_os_str(),
        directory_path.as_os_str(),
        non_executable_path.as_os_str(),
        looping_path.as_os_str(),
        first_path.as_os_str(),
        later_path.as_os_str(),
    ])
    .unwrap();
    let ordered_log = fixture.join("ordered-companion.log");
    let mut command = mcp_command(
        &installed_mcp,
        cwd,
        startup_args,
        PathSetting::Set(ordered_path.as_os_str()),
    );
    command
        .env(REAL_CLI_ENV, cli)
        .env(COMPANION_LOG_ENV, &ordered_log);
    let mut client = serve_mcp(command).await.unwrap();
    let tools = client.peer().list_tools(Default::default()).await.unwrap();
    assert!(
        tools
            .tools
            .iter()
            .any(|candidate| candidate.name.as_ref() == tool)
    );
    assert_eq!(companion_log(&ordered_log), vec!["first-path"]);
    client.close().await.unwrap();

    let loop_only_log = fixture.join("loop-only-path-companion.log");
    let mut command = mcp_command(
        &installed_mcp,
        cwd,
        startup_args,
        PathSetting::Set(looping_path.as_os_str()),
    );
    command
        .env(REAL_CLI_ENV, cli)
        .env(COMPANION_LOG_ENV, &loop_only_log);
    let mut client = serve_mcp(command).await.unwrap();
    assert_eq!(companion_log(&loop_only_log), vec!["sibling"]);
    client.close().await.unwrap();

    let cwd_candidate = cwd.join(&cli_filename);
    let empty_entry_log = fixture.join("empty-path-entry-companion.log");
    write_unix_companion(&cwd_candidate, "empty-path-entry", false);
    let mut command = mcp_command(
        &installed_mcp,
        cwd,
        startup_args,
        PathSetting::Set(OsStr::new("")),
    );
    command
        .env(REAL_CLI_ENV, cli)
        .env(COMPANION_LOG_ENV, &empty_entry_log);
    let mut client = serve_mcp(command).await.unwrap();
    assert_eq!(companion_log(&empty_entry_log), vec!["empty-path-entry"]);
    client.close().await.unwrap();
    std::fs::remove_file(cwd_candidate).unwrap();

    let relative_path = cwd.join("relative-companion-path");
    let selected = cwd.join("selected-companion");
    let retargeted = cwd.join("retargeted-companion");
    std::fs::create_dir(&relative_path).unwrap();
    write_unix_companion(&selected, "relative-selected", false);
    write_unix_companion(&retargeted, "relative-retargeted", false);
    let path_candidate = relative_path.join(&cli_filename);
    std::os::unix::fs::symlink(&selected, &path_candidate).unwrap();
    let relative_log = fixture.join("relative-companion.log");
    let mut command = mcp_command(
        &installed_mcp,
        cwd,
        startup_args,
        PathSetting::Set(OsStr::new("relative-companion-path")),
    );
    command
        .env(REAL_CLI_ENV, cli)
        .env(COMPANION_LOG_ENV, &relative_log);
    let mut client = serve_mcp(command).await.unwrap();
    assert_eq!(companion_log(&relative_log), vec!["relative-selected"]);

    std::fs::remove_file(&path_candidate).unwrap();
    std::os::unix::fs::symlink(&retargeted, &path_candidate).unwrap();
    let result = client
        .peer()
        .call_tool(
            CallToolRequestParams::new(tool.to_owned())
                .with_arguments(json!({"args":["--help"]}).as_object().unwrap().clone()),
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
    assert_eq!(
        companion_log(&relative_log),
        vec!["relative-selected", "relative-selected"]
    );
    client.close().await.unwrap();

    let unset_log = fixture.join("unset-path-companion.log");
    let mut command = mcp_command(&installed_mcp, cwd, startup_args, PathSetting::Unset);
    command
        .env(REAL_CLI_ENV, cli)
        .env(COMPANION_LOG_ENV, &unset_log);
    let mut client = serve_mcp(command).await.unwrap();
    assert_eq!(companion_log(&unset_log), vec!["sibling"]);
    client.close().await.unwrap();

    let failing_path = fixture.join("failing-path-entry");
    std::fs::create_dir(&failing_path).unwrap();
    write_unix_companion(
        &failing_path.join(&cli_filename),
        "selected-failing-path",
        true,
    );
    let failing_log = fixture.join("failing-companion.log");
    let mut command = mcp_command(
        &installed_mcp,
        cwd,
        startup_args,
        PathSetting::Set(failing_path.as_os_str()),
    );
    command
        .env(REAL_CLI_ENV, cli)
        .env(COMPANION_LOG_ENV, &failing_log);
    let startup = tokio::time::timeout(Duration::from_secs(15), serve_mcp(command)).await;
    assert!(
        matches!(startup, Ok(Err(_))),
        "selected CLI configuration failure must stop startup"
    );
    assert_eq!(companion_log(&failing_log), vec!["selected-failing-path"]);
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

#[allow(
    dead_code,
    reason = "single-tool wrapper remains used by sibling package contracts"
)]
pub(crate) async fn verify(
    cli: &str,
    mcp: &str,
    tool: &str,
    overview: &str,
    command_help: &str,
    protected: &[&str],
) {
    let expected_tools = [tool];
    verify_with_tools_and_startup(CliContract {
        cli,
        mcp,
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

pub(crate) struct CliContract<'a> {
    pub(crate) cli: &'a str,
    pub(crate) mcp: &'a str,
    pub(crate) tool: &'a str,
    pub(crate) overview: &'a str,
    pub(crate) command_help: &'a str,
    pub(crate) protected_flags: &'a [&'a str],
    pub(crate) expected_tools: &'a [&'a str],
    pub(crate) startup_args: &'a [&'a str],
    pub(crate) path_startup_args: Option<&'a [&'a str]>,
}

pub(crate) async fn verify_with_tools_and_startup(contract: CliContract<'_>) {
    let CliContract {
        cli,
        mcp,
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
    let global_config = fixture.path().join("gitconfig");
    let home = fixture.path().join("home");
    let templates = fixture.path().join("git-templates");
    std::fs::create_dir(&outside).unwrap();
    std::fs::create_dir(&empty_path).unwrap();
    std::fs::write(&global_config, "").unwrap();
    std::fs::create_dir(&home).unwrap();
    std::fs::create_dir(&templates).unwrap();

    // Help works even outside a Git checkout and without credentials.
    for args in [vec!["--help"], vec![command_help, "--help"]] {
        let result = native(cli, &outside, &[], &args).await;
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let text = String::from_utf8(result.stdout).unwrap();
        assert!(text.contains("Usage:") && text.contains("--help"));
        assert!(result.stderr.is_empty());
    }

    std::fs::create_dir(&main).unwrap();
    git(
        &main,
        &global_config,
        &home,
        &templates,
        &["init", "--quiet", "--initial-branch=main"],
    )
    .await;
    std::fs::write(main.join("guard"), "preserve user bytes").unwrap();
    std::fs::write(main.join("tracked.txt"), "main repository fixture\n").unwrap();
    git(
        &main,
        &global_config,
        &home,
        &templates,
        &["add", "guard", "tracked.txt"],
    )
    .await;
    git(
        &main,
        &global_config,
        &home,
        &templates,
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
    git(
        &main,
        &global_config,
        &home,
        &templates,
        &[
            "worktree",
            "add",
            "--quiet",
            "-b",
            "cli-contract",
            "../linked",
        ],
    )
    .await;
    git(
        &main,
        &global_config,
        &home,
        &templates,
        &[
            "worktree",
            "add",
            "--quiet",
            "-b",
            "cli-sibling",
            "../sibling",
        ],
    )
    .await;
    assert!(main.join(".git").is_dir());
    assert!(root.join(".git").is_file());
    assert!(sibling.join(".git").is_file());

    let reference = native(cli, &root, startup_args, &[overview]).await;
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
        install_unix_cwd_probe(fixture.path(), mcp, cli);
    #[cfg(not(unix))]
    let mcp_executable = PathBuf::from(mcp);

    #[cfg(unix)]
    verify_path_companion_lookup(fixture.path(), mcp, cli, &root, tool, path_startup_args).await;
    #[cfg(not(unix))]
    let _ = path_startup_args;

    let mut command = mcp_command(
        &mcp_executable,
        &root,
        startup_args,
        PathSetting::Set(empty_path.as_os_str()),
    );
    #[cfg(unix)]
    command
        .env(CLI_CWD_LOG_ENV, &child_cwd_log)
        .env(REAL_CLI_ENV, &real_cli);
    let mut client = ().serve(TokioChildProcess::new(command).unwrap()).await.unwrap();
    let tools = client.peer().list_tools(Default::default()).await.unwrap();
    let names: Vec<_> = tools
        .tools
        .iter()
        .map(|candidate| candidate.name.as_ref())
        .collect();
    assert_eq!(names, expected_tools);
    let command_tool = tools
        .tools
        .iter()
        .find(|candidate| candidate.name.as_ref() == tool)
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
        let result = client
            .peer()
            .call_tool(
                CallToolRequestParams::new(tool.to_owned())
                    .with_arguments(json!({"args":args}).as_object().unwrap().clone()),
            )
            .await
            .unwrap();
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
        let startup_invocations = String::from_utf8(startup_cwd_log.clone())
            .unwrap()
            .lines()
            .count();
        assert_eq!(
            entries.len(),
            startup_invocations + 4,
            "each normal forwarded command must execute its companion once: {contents:?}"
        );
        let canonical_root = root.canonicalize().unwrap();
        let canonical_main = main.canonicalize().unwrap();
        let canonical_sibling = sibling.canonicalize().unwrap();
        assert!(
            entries
                .iter()
                .all(|entry| Path::new(entry) == canonical_root),
            "every companion cwd must be the canonical linked startup root: {contents:?}"
        );
        assert!(entries.iter().all(|entry| {
            Path::new(entry) != canonical_main && Path::new(entry) != canonical_sibling
        }));
        std::fs::read(&child_cwd_log).unwrap()
    };
    for flag in protected_flags {
        for arg in [flag.to_string(), format!("{flag}=override")] {
            let result = client
                .peer()
                .call_tool(
                    CallToolRequestParams::new(tool.to_owned())
                        .with_arguments(json!({"args":[arg]}).as_object().unwrap().clone()),
                )
                .await
                .unwrap();
            let text = &result.content[0].as_text().unwrap().text;
            assert!(text.contains("pinned") && !text.contains("exit_code:"));
        }
    }
    for args in [
        json!({"args":[true]}),
        json!({"args":"--help"}),
        json!({"args":["--help"],"cwd":".."}),
    ] {
        let result = client
            .peer()
            .call_tool(
                CallToolRequestParams::new(tool.to_owned())
                    .with_arguments(args.as_object().unwrap().clone()),
            )
            .await;
        assert!(result.is_err() || result.unwrap().is_error == Some(true));
    }
    for args in [
        vec!["x".to_owned(); 257],
        vec!["x".repeat(65_537)],
        vec!["x\0y".to_owned()],
    ] {
        let result = client
            .peer()
            .call_tool(
                CallToolRequestParams::new(tool.to_owned())
                    .with_arguments(json!({"args":args}).as_object().unwrap().clone()),
            )
            .await
            .unwrap();
        let text = &result.content[0].as_text().unwrap().text;
        assert!(text.contains("safe count/byte limit") && !text.contains("exit_code:"));
    }
    #[cfg(unix)]
    assert_eq!(
        std::fs::read(&child_cwd_log).unwrap(),
        cwd_log_after_forwarding,
        "rejected requests must not spawn the companion"
    );
    // Keep the original root reachable under a new name so this exercises the
    // pinned pathname check, not an inaccessible directory/download-root guard.
    let moved_root = fixture.path().join("moved-linked");
    let renamed = match std::fs::rename(&root, &moved_root) {
        Ok(()) => true,
        Err(error) if cfg!(windows) && error.kind() == std::io::ErrorKind::PermissionDenied => {
            eprintln!("skipping cwd-rename regression: platform forbids renaming a live cwd");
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

        // A valid repository at the old pathname must not silently become the
        // server's new root, and the sibling worktree must remain untouched.
        std::fs::create_dir(&root).unwrap();
        git(
            &root,
            &global_config,
            &home,
            &templates,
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
                    .with_arguments(json!({"args":["--help"]}).as_object().unwrap().clone()),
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
        assert!(!text.contains("exit_code:"));
        assert!(!text.contains("Usage:"));
        #[cfg(unix)]
        assert_eq!(
            std::fs::read(&child_cwd_log).unwrap(),
            cwd_log_before_help,
            "changed-root --help must fail before spawning the companion"
        );
        assert!(
            serde_json::to_value(&result)
                .unwrap()
                .get("structuredContent")
                .is_none()
        );
    }

    client.close().await.unwrap();
    let active_root = if renamed { &moved_root } else { &root };
    assert_eq!(
        std::fs::read_to_string(active_root.join("guard")).unwrap(),
        "preserve user bytes"
    );
    assert_eq!(
        std::fs::read_to_string(main.join("guard")).unwrap(),
        "preserve user bytes"
    );
    assert_eq!(
        std::fs::read_to_string(sibling.join("guard")).unwrap(),
        "preserve user bytes"
    );
    for path in [active_root.as_path(), main.as_path(), sibling.as_path()] {
        assert_no_fixture_writes(path);
    }
    if renamed {
        assert_eq!(
            std::fs::read_to_string(root.join("guard")).unwrap(),
            "replacement root bytes"
        );
        assert_no_fixture_writes(&root);
    }

    // A copied MCP executable cannot operate without the actual companion CLI.
    let copied = fixture
        .path()
        .join(format!("isolated-mcp{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(mcp, &copied).unwrap();
    let result = native_with_path(
        copied.to_str().unwrap(),
        active_root,
        startup_args,
        &[],
        PathSetting::Set(empty_path.as_os_str()),
    )
    .await;
    assert!(!result.status.success());
    assert!(result.stdout.is_empty());
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(error.contains("Missing companion CLI"));
    assert!(error.contains("PATH") && error.contains("beside"));
    assert!(!error.contains(&empty_path.display().to_string()));
}
