//! Deterministic local Git fixture with a real registered linked worktree.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

#[path = "git_fixture.rs"]
mod git_fixture;

pub(crate) struct LinkedWorktree {
    main_checkout: PathBuf,
    linked_checkout: PathBuf,
}

impl LinkedWorktree {
    pub(crate) fn create_at(main_checkout: &Path, linked_checkout: &Path) -> Self {
        fs::create_dir_all(main_checkout.parent().expect("main checkout parent")).unwrap();
        fs::create_dir_all(linked_checkout.parent().expect("linked checkout parent")).unwrap();
        assert!(
            !main_checkout.exists(),
            "main checkout must start absent: {}",
            main_checkout.display()
        );
        assert!(
            !linked_checkout.exists(),
            "linked checkout must start absent: {}",
            linked_checkout.display()
        );
        fs::create_dir(main_checkout).expect("create main checkout");

        let mut init = git(main_checkout);
        init.args(["init", "--quiet"]);
        run_git(&mut init, "initialize fixture repository");

        for (key, value) in [
            ("user.name", "rust-mcp-tools E2E"),
            ("user.email", "rust-mcp-tools-e2e@example.invalid"),
        ] {
            let mut configure = git(main_checkout);
            configure.args(["config", key, value]);
            run_git(&mut configure, "configure fixture repository identity");
        }

        fs::write(
            main_checkout.join("fixture.txt"),
            "deterministic linked worktree fixture\n",
        )
        .expect("write tracked fixture file");
        let mut add = git(main_checkout);
        add.args(["add", "--", "fixture.txt"]);
        run_git(&mut add, "stage fixture file");

        let mut commit = git(main_checkout);
        commit
            .args(["commit", "--quiet", "--message", "fixture commit"])
            .env("GIT_AUTHOR_DATE", "2000-01-01T00:00:00Z")
            .env("GIT_COMMITTER_DATE", "2000-01-01T00:00:00Z");
        run_git(&mut commit, "commit fixture file");

        let mut worktree_add = git(main_checkout);
        worktree_add.args(["worktree", "add", "--quiet", "--detach"]);
        worktree_add.arg(linked_checkout).arg("HEAD");
        run_git(&mut worktree_add, "add linked checkout");

        let main_checkout = fs::canonicalize(main_checkout).expect("canonicalize main checkout");
        let linked_checkout =
            fs::canonicalize(linked_checkout).expect("canonicalize linked checkout");
        let git_file =
            fs::read_to_string(linked_checkout.join(".git")).expect("linked checkout .git file");
        assert!(
            git_file.starts_with("gitdir: "),
            "linked checkout must contain a .git file, got {git_file:?}"
        );

        let mut list = git(&main_checkout);
        list.args(["worktree", "list", "--porcelain"]);
        let output = run_git(&mut list, "list registered worktrees");
        let registered = String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| line.strip_prefix("worktree "))
            .map(PathBuf::from)
            .any(|path| path == linked_checkout);
        assert!(
            registered,
            "Git did not register linked checkout {}:\n{}",
            linked_checkout.display(),
            String::from_utf8_lossy(&output.stdout)
        );

        Self {
            main_checkout,
            linked_checkout,
        }
    }

    pub(crate) fn main_checkout(&self) -> &Path {
        &self.main_checkout
    }

    pub(crate) fn linked_checkout(&self) -> &Path {
        &self.linked_checkout
    }
}

fn git(directory: &Path) -> Command {
    git_fixture::git_command(directory)
}

fn run_git(command: &mut Command, action: &str) -> std::process::Output {
    let output = command
        .output()
        .unwrap_or_else(|error| panic!("failed to {action} with git: {error}"));
    assert!(
        output.status.success(),
        "failed to {action} with git ({}):\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}
