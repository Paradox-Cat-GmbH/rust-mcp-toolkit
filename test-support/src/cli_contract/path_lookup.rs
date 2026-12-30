//! Unix PATH-first companion executable resolution probes for CLI-first MCP adapters.
#![cfg(unix)]

use super::{PathSetting, mcp_command, serve_mcp};
use crate::{mcp, process};
use serde_json::json;
use std::{
    ffi::OsStr,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};

pub(super) const CLI_CWD_LOG_ENV: &str = "RUST_MCP_TEST_CLI_CWD_LOG";
pub(super) const REAL_CLI_ENV: &str = "RUST_MCP_TEST_REAL_CLI";
const COMPANION_LOG_ENV: &str = "RUST_MCP_TEST_COMPANION_LOG";

pub(super) fn install_unix_cwd_probe(
    fixture: &Path,
    mcp_bin: &str,
    cli: &str,
) -> (PathBuf, PathBuf, PathBuf) {
    let mcp_source = Path::new(mcp_bin).canonicalize().unwrap();
    let cli_source = Path::new(cli).canonicalize().unwrap();
    let installed = fixture.join("installed-fixture");
    std::fs::create_dir(&installed).unwrap();

    let installed_mcp = installed.join(mcp_source.file_name().unwrap());
    process::install_executable_copy(&mcp_source, &installed_mcp);

    let shim = installed.join(cli_source.file_name().unwrap());
    process::write_executable_script(
        &shim,
        format!("#!/bin/sh\npwd -P >> \"${CLI_CWD_LOG_ENV}\"\nexec \"${REAL_CLI_ENV}\" \"$@\"\n"),
    );

    (
        installed_mcp,
        fixture.join("companion-cwds.log"),
        cli_source,
    )
}

fn write_unix_companion(path: &Path, event: &str, fail_configuration: bool) {
    let behavior = if fail_configuration {
        "echo 'intentional companion configuration failure' >&2\nexit 42\n".to_owned()
    } else {
        format!("exec \"${{{REAL_CLI_ENV}}}\" \"$@\"\n")
    };
    process::write_executable_script(
        path,
        format!("#!/bin/sh\nprintf '%s\\n' '{event}' >> \"${{{COMPANION_LOG_ENV}}}\"\n{behavior}"),
    );
}

fn companion_log(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

struct ProbeEnv<'a> {
    fixture: &'a Path,
    installed_mcp: &'a Path,
    cli: &'a str,
    cwd: &'a Path,
    tool: &'a str,
    startup_args: &'a [&'a str],
}

impl ProbeEnv<'_> {
    async fn run(
        &self,
        log_name: &str,
        setting: PathSetting<'_>,
        expected: &str,
        check_tool: bool,
    ) {
        let log = self.fixture.join(log_name);
        let mut cmd = mcp_command(self.installed_mcp, self.cwd, self.startup_args, setting);
        cmd.env(REAL_CLI_ENV, self.cli).env(COMPANION_LOG_ENV, &log);
        let mut client = serve_mcp(cmd).await.unwrap();
        if check_tool {
            assert!(
                mcp::tool_names(&client)
                    .await
                    .iter()
                    .any(|n| n == self.tool)
            );
        }
        assert_eq!(companion_log(&log), vec![expected]);
        client.close().await.unwrap();
    }

    async fn run_failing(&self, failing_path: &Path) {
        let log = self.fixture.join("failing-companion.log");
        let mut cmd = mcp_command(
            self.installed_mcp,
            self.cwd,
            self.startup_args,
            PathSetting::Set(failing_path.as_os_str()),
        );
        cmd.env(REAL_CLI_ENV, self.cli).env(COMPANION_LOG_ENV, &log);
        let startup = tokio::time::timeout(Duration::from_secs(15), serve_mcp(cmd)).await;
        assert!(
            matches!(startup, Ok(Err(_))),
            "selected CLI config failure must stop startup"
        );
        assert_eq!(companion_log(&log), vec!["selected-failing-path"]);
    }

    async fn run_cwd_probes(&self, cli_filename: &OsStr) {
        let cwd_candidate = self.cwd.join(cli_filename);
        write_unix_companion(&cwd_candidate, "empty-path-entry", false);
        self.run(
            "empty-path-entry-companion.log",
            PathSetting::Set(OsStr::new("")),
            "empty-path-entry",
            false,
        )
        .await;
        std::fs::remove_file(&cwd_candidate).unwrap();

        let relative_path = self.cwd.join("relative-companion-path");
        let selected = self.cwd.join("selected-companion");
        let retargeted = self.cwd.join("retargeted-companion");
        std::fs::create_dir(&relative_path).unwrap();
        write_unix_companion(&selected, "relative-selected", false);
        write_unix_companion(&retargeted, "relative-retargeted", false);
        let path_candidate = relative_path.join(cli_filename);
        std::os::unix::fs::symlink(&selected, &path_candidate).unwrap();
        let relative_log = self.fixture.join("relative-companion.log");
        let mut cmd = mcp_command(
            self.installed_mcp,
            self.cwd,
            self.startup_args,
            PathSetting::Set(OsStr::new("relative-companion-path")),
        );
        cmd.env(REAL_CLI_ENV, self.cli)
            .env(COMPANION_LOG_ENV, &relative_log);
        let mut client = serve_mcp(cmd).await.unwrap();
        assert_eq!(companion_log(&relative_log), vec!["relative-selected"]);

        std::fs::remove_file(&path_candidate).unwrap();
        std::os::unix::fs::symlink(&retargeted, &path_candidate).unwrap();
        let text = mcp::call_text(
            &client,
            self.tool,
            json!({"args": ["--help"]}),
            Duration::from_secs(15),
        )
        .await;
        assert!(text.starts_with("exit_code: 0"));
        assert_eq!(
            companion_log(&relative_log),
            vec!["relative-selected", "relative-selected"]
        );
        client.close().await.unwrap();
        let _ = std::fs::remove_dir_all(&relative_path);
        let _ = std::fs::remove_file(&selected);
        let _ = std::fs::remove_file(&retargeted);
    }
}

pub(super) async fn verify_path_companion_lookup(
    fixture: &Path,
    mcp_bin: &str,
    cli: &str,
    cwd: &Path,
    tool: &str,
    startup_args: &[&str],
) {
    let mcp_source = Path::new(mcp_bin).canonicalize().unwrap();
    let cli_source = Path::new(cli).canonicalize().unwrap();
    let cli_filename = cli_source.file_name().unwrap().to_os_string();
    let installed = fixture.join("path-probe-installed");
    std::fs::create_dir(&installed).unwrap();
    let installed_mcp = installed.join(mcp_source.file_name().unwrap());
    process::install_executable_copy(&mcp_source, &installed_mcp);
    write_unix_companion(&installed.join(&cli_filename), "sibling", false);

    let missing_path = fixture.join("missing-path-entry");
    let file_path = fixture.join("file-path-entry");
    let directory_path = fixture.join("directory-path-entry");
    let non_executable_path = fixture.join("non-executable-path-entry");
    let looping_path = fixture.join("looping-path-entry");
    let first_path = fixture.join("first-path-entry");
    let later_path = fixture.join("later-path-entry");
    let failing_path = fixture.join("failing-path-entry");

    std::fs::write(&file_path, "not a directory").unwrap();
    for dir in [
        &directory_path,
        &non_executable_path,
        &looping_path,
        &first_path,
        &later_path,
        &failing_path,
    ] {
        std::fs::create_dir(dir).unwrap();
    }
    std::fs::create_dir(directory_path.join(&cli_filename)).unwrap();
    std::fs::write(non_executable_path.join(&cli_filename), "not executable").unwrap();
    std::fs::set_permissions(
        non_executable_path.join(&cli_filename),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    let looping_candidate = looping_path.join(&cli_filename);
    std::os::unix::fs::symlink(&looping_candidate, &looping_candidate).unwrap();
    write_unix_companion(&first_path.join(&cli_filename), "first-path", false);
    write_unix_companion(&later_path.join(&cli_filename), "later-path", false);
    write_unix_companion(
        &failing_path.join(&cli_filename),
        "selected-failing-path",
        true,
    );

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

    let probe = ProbeEnv {
        fixture,
        installed_mcp: &installed_mcp,
        cli,
        cwd,
        tool,
        startup_args,
    };

    tokio::join!(
        probe.run(
            "ordered-companion.log",
            PathSetting::Set(ordered_path.as_os_str()),
            "first-path",
            true,
        ),
        probe.run(
            "loop-only-path-companion.log",
            PathSetting::Set(looping_path.as_os_str()),
            "sibling",
            false,
        ),
        probe.run(
            "unset-path-companion.log",
            PathSetting::Unset,
            "sibling",
            false,
        ),
        probe.run_failing(&failing_path),
        probe.run_cwd_probes(&cli_filename),
    );
}
