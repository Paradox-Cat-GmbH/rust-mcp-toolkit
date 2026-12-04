//! Isolated Git commands for disposable integration-test repositories.

use std::{ffi::OsString, fs, path::Path, process::Command};

const FIXTURE_DIRECTORY: &str = ".rust-mcp-git-fixture";
const FIXTURE_DATE: &str = "2000-01-01T00:00:00+00:00";

pub(crate) fn git_command(directory: &Path) -> Command {
    let repository = directory.canonicalize().unwrap_or_else(|error| {
        panic!(
            "failed to canonicalize Git fixture directory {}: {error}",
            directory.display()
        )
    });
    let fixture = repository.join(FIXTURE_DIRECTORY);
    let home = fixture.join("home");
    let global_config = fixture.join("global-config");
    let templates = fixture.join("templates");
    let hooks = fixture.join("hooks");
    let excludes = fixture.join("global-excludes");

    for path in [&home, &templates, &hooks] {
        fs::create_dir_all(path).unwrap_or_else(|error| {
            panic!(
                "failed to create Git fixture directory {}: {error}",
                path.display()
            )
        });
    }
    fs::create_dir_all(home.join(".config")).unwrap_or_else(|error| {
        panic!(
            "failed to create Git fixture home {}: {error}",
            home.display()
        )
    });
    fs::write(&global_config, "").unwrap_or_else(|error| {
        panic!(
            "failed to create isolated Git config {}: {error}",
            global_config.display()
        )
    });
    fs::write(&excludes, format!("{FIXTURE_DIRECTORY}/\n")).unwrap_or_else(|error| {
        panic!(
            "failed to create Git fixture excludes {}: {error}",
            excludes.display()
        )
    });

    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os().filter(|(name, _)| {
        name.to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
    }) {
        command.env_remove(name);
    }
    command
        .current_dir(directory)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", global_config)
        .env("GIT_TEMPLATE_DIR", templates)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("GIT_AUTHOR_NAME", "rust-mcp-tools test fixture")
        .env("GIT_AUTHOR_EMAIL", "rust-mcp-tools-fixture@example.invalid")
        .env("GIT_AUTHOR_DATE", FIXTURE_DATE)
        .env("GIT_COMMITTER_NAME", "rust-mcp-tools test fixture")
        .env(
            "GIT_COMMITTER_EMAIL",
            "rust-mcp-tools-fixture@example.invalid",
        )
        .env("GIT_COMMITTER_DATE", FIXTURE_DATE)
        .arg("-c")
        .arg("init.defaultBranch=main")
        .arg("-c")
        .arg("commit.gpgsign=false")
        .arg("-c")
        .arg("tag.gpgsign=false");
    set_path_config(&mut command, "core.hooksPath", &hooks);
    set_path_config(&mut command, "core.excludesFile", &excludes);
    command
}

fn set_path_config(command: &mut Command, key: &str, path: &Path) {
    let mut setting = OsString::from(key);
    setting.push("=");
    setting.push(path.as_os_str());
    command.arg("-c").arg(setting);
}
