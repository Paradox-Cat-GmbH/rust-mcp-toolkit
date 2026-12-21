//! Black-box command-policy coverage through the production MCP/stdio binary.
#![cfg(unix)]
#[path = "../../cmd-mcp/tests/support/command_response.rs"]
mod command_response;
#[path = "../../cmd-mcp/tests/support/git_fixture.rs"]
mod git_fixture;
use cmd_mcp::CmdResult;
use rmcp::model::CallToolRequestParams;
use rmcp::service::{RoleClient, RunningService, ServiceExt};
use rmcp::transport::{ConfigureCommandExt, TokioChildProcess};
use serde_json::{Value, json};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::TempDir;

const GH_TOKEN: &str = "SYNTHETIC_GH_PUBLIC_TOKEN_E2E";
const GITHUB_TOKEN: &str = "SYNTHETIC_GITHUB_PUBLIC_TOKEN_E2E";
const GH_SESSION_TOKEN: &str = "SYNTHETIC_GH_SESSION_TOKEN_E2E";
const GH_ENTERPRISE_TOKEN: &str = "SYNTHETIC_GH_ENTERPRISE_TOKEN_E2E";
const GITHUB_ENTERPRISE_TOKEN: &str = "SYNTHETIC_GITHUB_ENTERPRISE_TOKEN_E2E";

struct Harness {
    client: RunningService<RoleClient, ()>,
    root: TempDir,
}

fn git_at(root: &Path, args: &[&str]) {
    let output = git_fixture::git_command(root).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn real_git_executable() -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").expect("test process PATH"))
        .map(|directory| directory.join("git"))
        .find(|path| path.is_file())
        .expect("git executable in test process PATH")
        .canonicalize()
        .unwrap()
}

fn make_linked_worktree(repository: &Path, worktree: &Path) {
    git_at(repository, &["init"]);
    git_at(repository, &["config", "extensions.worktreeConfig", "true"]);
    git_at(repository, &["config", "user.name", "GitHub E2E"]);
    git_at(
        repository,
        &["config", "user.email", "github-e2e@example.invalid"],
    );
    std::fs::write(repository.join("tracked.txt"), "linked-worktree fixture\n").unwrap();
    git_at(repository, &["add", "tracked.txt"]);
    git_at(repository, &["commit", "-m", "linked-worktree fixture"]);
    git_at(
        repository,
        &[
            "worktree",
            "add",
            "--detach",
            worktree.to_str().unwrap(),
            "HEAD",
        ],
    );
    git_at(
        worktree,
        &[
            "config",
            "--worktree",
            "remote.origin.url",
            "https://GHE.example/LinkedOwner/LinkedRepo.git",
        ],
    );
    assert!(worktree.join(".git").is_file());
    let origin = git_fixture::git_command(worktree)
        .args(["remote", "get-url", "origin"])
        .output()
        .unwrap();
    assert!(origin.status.success(), "{origin:?}");
    assert_eq!(
        String::from_utf8_lossy(&origin.stdout).trim(),
        "https://GHE.example/LinkedOwner/LinkedRepo.git"
    );
}

fn make_primary_repository(repository: &Path) {
    git_at(repository, &["init"]);
    git_at(repository, &["config", "user.name", "GitHub E2E"]);
    git_at(
        repository,
        &["config", "user.email", "github-e2e@example.invalid"],
    );
    git_at(
        repository,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/primary/repo.git",
        ],
    );
    std::fs::write(repository.join("tracked.txt"), "primary fixture\n").unwrap();
    git_at(repository, &["add", "tracked.txt"]);
    git_at(repository, &["commit", "-m", "primary fixture"]);
}

impl Harness {
    async fn start(write: bool, allowed: bool) -> Self {
        Self::start_with_fixed_repo(write, allowed, None).await
    }
    async fn start_fixed(write: bool, allowed: bool, fixed_repo: &str) -> Self {
        Self::start_with_fixed_repo(write, allowed, Some(fixed_repo)).await
    }
    async fn start_with_fixed_repo(write: bool, allowed: bool, fixed_repo: Option<&str>) -> Self {
        let root = TempDir::new().unwrap();
        for directory in [
            "home",
            "xdg-config",
            "xdg-cache",
            "xdg-data",
            "xdg-state",
            "gh-config",
        ] {
            std::fs::create_dir(root.path().join(directory)).unwrap();
        }
        for (name, contents) in [
            (
                "gh",
                "#!/bin/sh\nprintf 'CALL\\n' >> \"$RECORD\"\npwd -P >> \"$RECORD\"\nif [ \"$TRACE_ENV\" = 1 ]; then printf 'GH_REPO=%s\\nGH_HOST=%s\\n' \"$GH_REPO\" \"$GH_HOST\" >> \"$RECORD\"; fi\nprintf '%s\\n' \"$@\" >> \"$RECORD\"\nif [ -f \"$FAIL\" ]; then echo 'hostless error' >&2; exit 1; fi\necho ok\n",
            ),
            (
                "git",
                "#!/bin/sh\nprintf 'GIT\\n' >> \"$GIT_RECORD\"\nprintf '%s\\n' \"$ORIGIN\"\n",
            ),
        ] {
            let path = root.path().join(name);
            std::fs::write(&path, contents).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_github-mcp")).configure(|cmd| {
            cmd.env_clear()
                .current_dir(root.path())
                .args(["--timeout-seconds", "5"])
                .env("PATH", root.path())
                .env("HOME", root.path().join("home"))
                .env("XDG_CONFIG_HOME", root.path().join("xdg-config"))
                .env("XDG_CACHE_HOME", root.path().join("xdg-cache"))
                .env("XDG_DATA_HOME", root.path().join("xdg-data"))
                .env("XDG_STATE_HOME", root.path().join("xdg-state"))
                .env("GH_CONFIG_DIR", root.path().join("gh-config"))
                .env("TMPDIR", root.path())
                .env("RECORD", root.path().join("record"))
                .env("GIT_RECORD", root.path().join("git-record"))
                .env("FAIL", root.path().join("fail"))
                .env("ORIGIN", "git@github.com:owner/repo.git")
                .env("GH_REPO", "SYNTHETIC_OWNER/SYNTHETIC_REPO")
                .env("GH_HOST", "SYNTHETIC_HOST.INVALID")
                .env("GH_TOKEN", GH_TOKEN)
                .env("GITHUB_TOKEN", GITHUB_TOKEN)
                .env("GH_SESSION_TOKEN", GH_SESSION_TOKEN)
                .env("GH_ENTERPRISE_TOKEN", GH_ENTERPRISE_TOKEN)
                .env("GITHUB_ENTERPRISE_TOKEN", GITHUB_ENTERPRISE_TOKEN);
            if fixed_repo.is_some() {
                cmd.env("TRACE_ENV", "1");
            }
            if let Some(fixed_repo) = fixed_repo {
                cmd.args(["--fixed-repo", fixed_repo]);
            }
            if write {
                cmd.arg("--write");
            }
            if allowed {
                cmd.args([
                    "--allow-repo",
                    "owner/repo",
                    "--allow-repo",
                    "ghe.example/owner/repo",
                ]);
            }
        });
        let client = tokio::time::timeout(
            Duration::from_secs(15),
            ().serve(TokioChildProcess::new(cmd).unwrap()),
        )
        .await
        .unwrap()
        .unwrap();
        Self { client, root }
    }
    async fn call(&self, command: &str, args: Value, extra: Value) -> CmdResult {
        let mut request = json!({"command":command, "args":args, "repo":"owner/repo"});
        request
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        self.call_request(request).await
    }
    async fn call_request(&self, request: Value) -> CmdResult {
        let result = tokio::time::timeout(
            Duration::from_secs(15),
            self.client.peer().call_tool(
                CallToolRequestParams::new("gh_command")
                    .with_arguments(request.as_object().unwrap().clone()),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        command_response::decode_text(&result.content[0].as_text().unwrap().text).unwrap()
    }
    fn log(&self) -> String {
        std::fs::read_to_string(self.root.path().join("record")).unwrap_or_default()
    }
    fn git_log(&self) -> String {
        std::fs::read_to_string(self.root.path().join("git-record")).unwrap_or_default()
    }
    async fn close(mut self) {
        self.client.close().await.unwrap();
    }
}

async fn assert_diff_link_urls(h: &Harness, path: &str) {
    let result = h
        .call(
            "pr-diff-link",
            json!(["17", path, "R7"]),
            json!({"repo":"github.com/ExampleOwner/ExampleRepo"}),
        )
        .await;
    assert_eq!(
        result.output,
        [
            "https://github.com/ExampleOwner/ExampleRepo/pull/17/changes#diff-ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015adR7"
        ]
    );
    // Digest independently computed with Python hashlib over the UTF-8 path.
    let nested = h
        .call(
            "pr-diff-link",
            json!(["007", "nested/ é /file name.txt", "R007"]),
            json!({}),
        )
        .await;
    assert_eq!(
        nested.output,
        [
            "https://github.com/owner/repo/pull/7/changes#diff-cc782400ca187832671478d32b44e791d2e5d521fda6190752c6d582228867beR7"
        ]
    );
    let old = h
        .call("pr-diff-link", json!(["007", path, "L002"]), json!({}))
        .await;
    assert_eq!(
        old.output,
        [
            "https://github.com/owner/repo/pull/7/changes#diff-ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015adL2"
        ]
    );
    for (line, suffix) in [(None, ""), (Some("L2"), "L2")] {
        let mut args = vec!["17", path];
        if let Some(line) = line {
            args.push(line);
        }
        let result = h
            .call(
                "pr-diff-link",
                json!(args),
                json!({"repo":"ghe.example/owner/repo"}),
            )
            .await;
        assert_eq!(
            result.output,
            [format!(
                "https://ghe.example/owner/repo/pull/17/changes#diff-ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad{suffix}"
            )]
        );
    }
}

// Requirement: (GHMCP-016) | specs/github-mcp/spec.md#requirement-ghmcp-016-local-pr-diff-links
// Diff links are generated locally from exact path bytes.
// Scenario: (GHMCP-016-a) | specs/github-mcp/spec.md#scenario-exact-public-diff-link
// The requested public URL is exact and gh is not called.
// Scenario: (GHMCP-016-b) | specs/github-mcp/spec.md#scenario-enterprise-and-anchor-modes
// Enterprise URLs support file and old-side anchors.
// Scenario: (GHMCP-016-c) | specs/github-mcp/spec.md#scenario-invalid-link-requests
// Invalid arguments and attachment and fixed-repo misuse are rejected.
// Proves: link construction and validation through the production stdio boundary.
// Flow: start servers, request links and invalid variants, inspect results and gh log.
#[tokio::test]
async fn local_pr_diff_links() {
    let h = Harness::start(false, true).await;
    let path = "abc";
    assert_diff_link_urls(&h, path).await;
    for args in [
        json!(["0", path]),
        json!(["x", path]),
        json!(["1", ""]),
        json!(["1", "/a"]),
        json!(["1", "./a"]),
        json!(["1", "a/../b"]),
        json!(["1", "a\0b"]),
        json!(["1", path, "R0"]),
        json!(["1", path, "X1"]),
        json!(["1", path, "L"]),
        json!(["1", path, "R1", "extra"]),
    ] {
        assert_ne!(
            h.call("pr-diff-link", args, json!({})).await.exit_code,
            Some(0)
        );
    }
    assert_ne!(
        h.call(
            "pr-diff-link",
            json!(["1", path]),
            json!({"attachments":["a.png"]})
        )
        .await
        .exit_code,
        Some(0)
    );
    let spaced = h.call("pr-diff-link", json!(["1", " é "]), json!({})).await;
    let plain = h.call("pr-diff-link", json!(["1", "é"]), json!({})).await;
    assert_eq!(spaced.exit_code, Some(0));
    assert_ne!(spaced.output, plain.output);
    assert_ne!(
        h.call_request(json!({"command":"pr-diff-link","args":["1",path]}))
            .await
            .exit_code,
        Some(0)
    );
    assert_ne!(
        h.call("pr-diff-link", json!(["1", path]), json!({"cwd":"/"}))
            .await
            .exit_code,
        Some(0)
    );
    assert_ne!(
        h.call(
            "pr-diff-link",
            json!(["1", path]),
            json!({"repo":"denied.example/owner/repo"})
        )
        .await
        .exit_code,
        Some(0)
    );
    assert!(h.log().is_empty());
    assert!(h.git_log().is_empty());
    h.close().await;
    let fixed = Harness::start_fixed(false, false, "ghe.example/owner/repo").await;
    assert_eq!(
        fixed
            .call_request(json!({"command":"pr-diff-link","args":["1",path]}))
            .await
            .output,
        [
            "https://ghe.example/owner/repo/pull/1/changes#diff-ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        ]
    );
    assert_ne!(
        fixed
            .call("pr-diff-link", json!(["1", path]), json!({}))
            .await
            .exit_code,
        Some(0)
    );
    assert!(fixed.log().is_empty());
    fixed.close().await;
}

async fn assert_native_discovery(h: &Harness) {
    let tools = h
        .client
        .peer()
        .list_tools(Default::default())
        .await
        .unwrap();
    let names: Vec<_> = tools.tools.iter().map(|tool| tool.name.as_ref()).collect();
    assert_eq!(names, ["gh_command", "pr_merge_watch"]);
    let tool = serde_json::to_value(&tools.tools[0]).unwrap();
    let description = tool["description"].as_str().unwrap();
    for text in [
        "pr-diff-link",
        "/changes#diff-",
        "R=new",
        "L=old",
        "cwd origin",
        "explicit repo",
    ] {
        assert!(description.contains(text), "{text}: {description}");
    }
    let properties = &tool["inputSchema"]["properties"];
    for (field, text) in [
        ("command", "pr-diff-link"),
        ("args", "R=new"),
        ("args", "L=old"),
        ("cwd", "pr-diff-link"),
        ("repo", "cwd origin"),
        ("repo", "explicit repo"),
    ] {
        assert!(
            properties[field]["description"]
                .as_str()
                .unwrap()
                .contains(text),
            "{field}: {text}"
        );
    }
    let help = h.call("help", json!([]), json!({})).await;
    assert!(help.is_success() && help.output.join("\n").contains("--search"));
    let policy = help.output.join("\n");
    for text in [
        "/changes#diff-HASH",
        "new side",
        "old side",
        "origin lookup is never used",
        "omitted repo resolves the cwd origin",
    ] {
        assert!(policy.contains(text), "{text}");
    }
    assert!(h.log().is_empty());
}

// Requirement: (GHMCP-001) | specs/github-mcp/spec.md#requirement-ghmcp-001-read-only-issue-and-pr-listing
// Native read-only commands preserve caller-selected arguments.
// Scenario: (GHMCP-001-a) | specs/github-mcp/spec.md#scenario-open-issues-are-listed-with-caller-selected-filters
// Listing uses the supplied filters without injecting exclusions or defaults.
// Scenario: (GHMCP-001-b) | specs/github-mcp/spec.md#scenario-pr-inspection-uses-native-options
// All supported read actions run without write access.
// Scenario: (GHMCP-001-c) | specs/github-mcp/spec.md#scenario-listing-works-without-write-mode
// Public GitHub reads need neither write mode nor an allow-list.
// Requirement: (GHMCP-009) | specs/github-mcp/spec.md#requirement-ghmcp-009-command-and-argument-safety
// Discovery exposes a single native command tool with help.
// Scenario: (GHMCP-009-e) | specs/github-mcp/spec.md#scenario-exactly-two-tools-are-exposed
// Exactly gh_command and pr_merge_watch are advertised in that order.
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// The real binary serves MCP over stdio.
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// The client launches without --bind.
// Requirement: (GHMCP-011) | specs/github-mcp/spec.md#requirement-ghmcp-011-startup-fixed-repository-targeting
// Without --fixed-repo, request targeting retains its existing behavior.
// Scenario: (GHMCP-011-d) | specs/github-mcp/spec.md#scenario-default-repository-resolution-is-unchanged
// Explicit request repos and omitted repos resolved from cwd origin remain supported.
// Proves: Native read commands are workflow-free, discoverable and read-only, while default repository targeting stays unchanged.
// Flow: Start stdio with fake gh, inspect tools/help, call reads with an explicit repo and an omitted repo resolved from cwd origin, inspect literal argv and cwd, close.
#[tokio::test]
async fn native_read_commands_and_discovery() {
    let h = Harness::start(false, false).await;
    assert_native_discovery(&h).await;
    std::fs::write(
        h.root.path().join("git"),
        "#!/bin/sh\nprintf 'GIT\\n' >> \"$GIT_RECORD\"\nprintf '%s\\n' 'git@SYNTHETIC_HOST.INVALID:SYNTHETIC_OWNER/SYNTHETIC_REPO.git'\n",
    )
    .unwrap();
    let result = h
        .call(
            "issue",
            json!([
                "list",
                "--state",
                "all",
                "--search",
                "label:draft OR label:progress",
                "--limit",
                "12",
                "--json",
                "number,title",
                "--jq",
                ".[].title"
            ]),
            json!({"cwd": h.root.path()}),
        )
        .await;
    assert!(result.is_success(), "{result:?}");
    assert_eq!(
        h.log(),
        format!(
            "CALL\n{}\nissue\nlist\n--state\nall\n--search\nlabel:draft OR label:progress\n--limit\n12\n--json\nnumber,title\n--jq\n.[].title\n--repo\ngithub.com/owner/repo\n",
            h.root.path().canonicalize().unwrap().display()
        )
    );
    assert!(
        h.git_log().is_empty(),
        "explicit repo must not resolve origin"
    );
    let open_issues = h
        .call("issue", json!(["list", "--state", "open"]), json!({}))
        .await;
    assert!(open_issues.is_success(), "{open_issues:?}");
    assert!(h.log().ends_with(&format!(
        "CALL\n{}\nissue\nlist\n--state\nopen\n--repo\ngithub.com/owner/repo\n",
        h.root.path().canonicalize().unwrap().display()
    )));
    std::fs::write(
        h.root.path().join("git"),
        "#!/bin/sh\nprintf 'GIT\\n' >> \"$GIT_RECORD\"\nprintf '%s\\n' 'git@github.com:owner/repo.git'\n",
    )
    .unwrap();
    let origin_read = h
        .call_request(json!({
            "command":"issue",
            "args":["list"],
            "repo":null,
            "cwd":h.root.path()
        }))
        .await;
    assert!(origin_read.is_success(), "{origin_read:?}");
    assert!(h.log().ends_with(&format!(
        "CALL\n{}\nissue\nlist\n--repo\ngithub.com/owner/repo\n",
        h.root.path().canonicalize().unwrap().display()
    )));
    assert_eq!(h.git_log(), "GIT\n");
    for (command, args) in [
        ("pr", json!(["list", "--draft"])),
        ("issue", json!(["view", "42", "--comments"])),
        ("pr", json!(["view", "42", "--json", "body"])),
        ("pr", json!(["diff", "42", "--patch"])),
        ("pr", json!(["checks", "42", "--required"])),
        ("pr", json!(["status", "--conflict-status"])),
    ] {
        assert!(h.call(command, args, json!({})).await.is_success());
    }
    assert_eq!(h.log().matches("CALL\n").count(), 9);
    h.close().await;
}

// Requirement: (GHMCP-012) | specs/github-mcp/spec.md#requirement-ghmcp-012-read-only-release-inspection
// Release listing preserves only the filters and fields explicitly selected by the caller.
// Scenario: (GHMCP-012-a) | specs/github-mcp/spec.md#scenario-release-listing-preserves-caller-selected-filters
// Allowed release list options pass literally, with no injected exclusions or other defaults.
// Scenario: (GHMCP-012-e) | specs/github-mcp/spec.md#scenario-release-actions-are-discoverable-in-schema-and-help
// The tool schema and command help explain release list and latest-versus-tag view usage.
// Requirement: (CMD-002) | specs/cmd/spec.md#requirement-cmd-002-canonical-cwd-resolution
// Omitting request cwd leaves the native child in the server's canonical process directory.
// Scenario: (CMD-002-a) | specs/cmd/spec.md#scenario-missing-cwd-maps-to-none
// An omitted cwd uses the server process directory.
// Proves: Release listing is read-only, passes exactly the requested filters, is discoverable before execution, and an omitted request cwd keeps gh in the canonical server directory.
// Flow: Start the read-only production stdio server, inspect its only tool schema and command help, issue unfiltered and fully filtered release lists without cwd, assert exact fake-gh arguments and the logged canonical process directory, verify no git lookup, then close.
#[tokio::test]
async fn release_listing_and_discovery() {
    let h = Harness::start(false, false).await;
    let tools = h
        .client
        .peer()
        .list_tools(Default::default())
        .await
        .unwrap();
    assert_eq!(tools.tools.len(), 2);
    let names: Vec<_> = tools.tools.iter().map(|tool| tool.name.as_ref()).collect();
    assert_eq!(names, ["gh_command", "pr_merge_watch"]);
    let tool = tools
        .tools
        .iter()
        .find(|tool| tool.name == "gh_command")
        .unwrap();
    assert_eq!(tool.name, "gh_command");
    let description = tool.description.as_deref().unwrap();
    assert!(description.contains("release list/view"));
    assert!(description.contains("latest"));
    assert!(description.contains("literal tag"));
    let schema = serde_json::to_string(&tool.input_schema).unwrap();
    for fragment in [
        "release list",
        "latest release",
        "release/1.2",
        "--limit",
        "--order",
        "--json",
        "--jq",
        "--exclude-drafts",
        "--exclude-pre-releases",
    ] {
        assert!(schema.contains(fragment), "missing {fragment}: {schema}");
    }

    let help = h.call("help", json!([]), json!({})).await;
    assert!(help.is_success(), "{help:?}");
    let policy = help.output.join("\n");
    for fragment in [
        "release list",
        "release view [TAG]",
        "latest release",
        "--exclude-drafts",
        "--exclude-pre-releases",
        "even when the server starts with --write",
    ] {
        assert!(policy.contains(fragment), "missing {fragment}: {policy}");
    }
    assert!(h.log().is_empty(), "discovery must not run gh");

    let unfiltered = h.call("release", json!(["list"]), json!({})).await;
    assert!(unfiltered.is_success(), "{unfiltered:?}");
    let filtered = h
        .call(
            "release",
            json!([
                "list",
                "--limit",
                "12",
                "--order",
                "asc",
                "--exclude-drafts",
                "--exclude-pre-releases",
                "--json",
                "tagName,name,publishedAt",
                "--jq",
                ".[] | .tagName"
            ]),
            json!({}),
        )
        .await;
    assert!(filtered.is_success(), "{filtered:?}");
    let cwd = h.root.path().canonicalize().unwrap();
    assert_eq!(
        h.log(),
        format!(
            "CALL\n{}\nrelease\nlist\n--repo\ngithub.com/owner/repo\nCALL\n{}\nrelease\nlist\n--limit\n12\n--order\nasc\n--exclude-drafts\n--exclude-pre-releases\n--json\ntagName,name,publishedAt\n--jq\n.[] | .tagName\n--repo\ngithub.com/owner/repo\n",
            cwd.display(),
            cwd.display()
        )
    );
    assert!(h.git_log().is_empty());
    h.close().await;
}

// Requirement: (GHMCP-012) | specs/github-mcp/spec.md#requirement-ghmcp-012-read-only-release-inspection
// Enterprise read targeting is permitted by host authorization, not write access.
// Scenario: (GHMCP-012-c) | specs/github-mcp/spec.md#scenario-release-reads-preserve-canonical-repository-targeting
// Explicit Enterprise targets preserve canonical repository targeting without write authorization.
// Requirement: (GHMCP-015) | specs/github-mcp/spec.md#requirement-ghmcp-015-read-and-watch-host-authorization
// Read authorization distinguishes the public host from startup-approved additional hosts.
// Scenario: (GHMCP-015-a) | specs/github-mcp/spec.md#scenario-public-and-approved-additional-host-reads
// github.com reads work by default, while a host-matched --allow-repo permits canonical reads of any repository on that host without write access.
// Scenario: (GHMCP-015-b) | specs/github-mcp/spec.md#scenario-unapproved-additional-host-reads-fail-before-native-execution
// An unapproved additional host is rejected before native execution without exposing its host or credentials.
// Requirement: (GITS-001) | specs/git-support/spec.md#requirement-gits-001-canonical-host-aware-repository-identity
// Canonical host, owner, and repository identity is preserved at the native gh boundary.
// Scenario: (GITS-001-a) | specs/git-support/spec.md#scenario-mixed-case-input-normalizes-to-lowercase
// An uppercase Enterprise host and repository are passed to gh in lowercase canonical form.
// Scenario: (GITS-001-c) | specs/git-support/spec.md#scenario-display-renders-the-canonical-form
// The native --repo argument renders exactly as lowercase host/owner/repo.
// Proves: The public host remains unrestricted, an unapproved Enterprise host cannot reach gh despite five ambient credentials, and a different repository on an approved host is read without write mode using canonical host/owner/repo rendering.
// Flow: Start stdio servers with synthetic ambient credentials and fake gh/git, verify a public read without an allow-list, reject a private Enterprise target, then authorize an uppercase Enterprise repository on an approved host and inspect the canonical lowercase native argv.
#[tokio::test]
async fn enterprise_reads_require_host_authorization() {
    let unauthorized = Harness::start(false, false).await;
    let public = unauthorized
        .call_request(json!({
            "command":"release",
            "args":["view"],
            "repo":"OWNER/REPO"
        }))
        .await;
    assert!(public.is_success(), "{public:?}");
    assert!(unauthorized.log().ends_with(&format!(
        "CALL\n{}\nrelease\nview\n--repo\ngithub.com/owner/repo\n",
        unauthorized.root.path().canonicalize().unwrap().display()
    )));

    let denied = unauthorized
        .call_request(json!({
            "command":"release",
            "args":["view"],
            "repo":"PRIVATE-GHE.EXAMPLE/OWNER/REPO"
        }))
        .await;
    assert!(!denied.is_success(), "unapproved Enterprise read ran");
    let denial = denied.error.as_deref().unwrap_or_default();
    assert!(denial.contains("Enterprise host"), "{denial}");
    assert!(!denial.contains("private-ghe.example"), "{denial}");
    for credential in [
        GH_TOKEN,
        GITHUB_TOKEN,
        GH_SESSION_TOKEN,
        GH_ENTERPRISE_TOKEN,
        GITHUB_ENTERPRISE_TOKEN,
    ] {
        assert!(!denial.contains(credential), "credential leaked: {denial}");
    }
    assert_eq!(
        unauthorized.log().matches("CALL\n").count(),
        1,
        "rejected read must not run gh"
    );
    assert!(
        unauthorized.git_log().is_empty(),
        "explicit repo must not resolve origin"
    );
    unauthorized.close().await;

    let approved = Harness::start(false, true).await;
    let read = approved
        .call_request(json!({
            "command":"release",
            "args":["list"],
            "repo":"GHE.EXAMPLE/ANOTHER/READONLY"
        }))
        .await;
    assert!(read.is_success(), "{read:?}");
    assert_eq!(
        approved.log(),
        format!(
            "CALL\n{}\nrelease\nlist\n--repo\nghe.example/another/readonly\n",
            approved.root.path().canonicalize().unwrap().display()
        )
    );
    assert!(approved.git_log().is_empty());
    approved.close().await;
}

// Requirement: (GITS-002) | specs/git-support/spec.md#requirement-gits-002-allow-list-parsing
// URL allow-list parsing preserves the host after legitimate authority userinfo and rejects host-looking path suffixes.
// Scenario: (GITS-002-b) | specs/git-support/spec.md#scenario-url-forms-preserve-the-host
// A credentialed HTTPS origin keeps its authority host and reaches gh only with canonical host/owner/repo arguments.
// Scenario: (GITS-002-f) | specs/git-support/spec.md#scenario-url-allow-list-boundaries-fail-closed
// Path `@`, query/fragment syntax, dot segments, and percent escapes cannot authorize an allow-listed suffix at startup, inferred reads, or explicit writes.
// Proves: GitHub's production boundary ignores valid URL userinfo without passing it to gh, rejects ambiguous inferred and explicit repository URLs before gh, and refuses spoofed startup allow-list values.
// Flow: start writable stdio with the reserved synthetic Enterprise host and fake git/gh processes, authorize a credentialed authority URL for inferred read and write calls, reject a host-spoofing inferred URL and explicit write plus malformed startup allow-list variants, inspect child logs and diagnostics, then close the server.
#[tokio::test]
async fn github_repository_url_authority_boundaries_fail_closed() {
    let h = Harness::start(true, true).await;
    let valid_authority_url =
        "https://synthetic-user:synthetic-password@ghe.example/owner/repo.git";
    std::fs::write(
        h.root.path().join("git"),
        format!(
            "#!/bin/sh\nprintf 'GIT\\n' >> \"$GIT_RECORD\"\nprintf '%s\\n' '{valid_authority_url}'\n"
        ),
    )
    .unwrap();

    for (command, args) in [
        ("issue", json!(["list"])),
        ("issue", json!(["edit", "42", "--body", "synthetic update"])),
    ] {
        let accepted = h
            .call_request(json!({
                "command": command,
                "args": args,
                "repo": null,
                "cwd": h.root.path()
            }))
            .await;
        assert!(accepted.is_success(), "{accepted:?}");
    }
    assert!(h.log().contains("--repo\nghe.example/owner/repo\n"));
    assert!(!h.log().contains("synthetic-user"));
    assert!(!h.log().contains("synthetic-password"));

    let spoofed_url = "https://unapproved.invalid/redirect@ghe.example/owner/repo.git";
    std::fs::write(
        h.root.path().join("git"),
        format!("#!/bin/sh\nprintf 'GIT\\n' >> \"$GIT_RECORD\"\nprintf '%s\\n' '{spoofed_url}'\n"),
    )
    .unwrap();
    let denied_read = h
        .call_request(json!({
            "command":"issue",
            "args":["list"],
            "repo":null,
            "cwd":h.root.path()
        }))
        .await;
    assert!(!denied_read.is_success(), "{denied_read:?}");
    let read_error = denied_read.error.as_deref().unwrap_or_default();
    assert!(
        read_error.contains("not a valid GitHub repository identity"),
        "{read_error}"
    );
    assert!(!read_error.contains(spoofed_url));

    let calls_before_explicit_write = h.log().matches("CALL\n").count();
    let denied_write = h
        .call_request(json!({
            "command":"issue",
            "args":["edit", "42", "--body", "synthetic update"],
            "repo":spoofed_url
        }))
        .await;
    assert!(!denied_write.is_success(), "{denied_write:?}");
    assert!(
        denied_write
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("Invalid GitHub repository"),
        "{denied_write:?}"
    );
    assert_eq!(
        h.log().matches("CALL\n").count(),
        calls_before_explicit_write
    );

    for malformed in [
        spoofed_url,
        "https://unapproved.invalid/redirect@ghe.example/owner/repo?synthetic-query",
        "https://unapproved.invalid/redirect@ghe.example/owner/repo#synthetic-fragment",
        "https://ghe.example/../owner/repo",
        "https://ghe.example/%2e/owner/repo",
    ] {
        let home = tempfile::tempdir().unwrap();
        let output = tokio::time::timeout(
            Duration::from_secs(15),
            tokio::process::Command::new(env!("CARGO_BIN_EXE_github-mcp"))
                .arg("--allow-repo")
                .arg(malformed)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", home.path())
                .current_dir(h.root.path())
                .output(),
        )
        .await
        .expect("invalid allow-list startup probe timed out")
        .expect("start invalid allow-list probe");
        assert!(!output.status.success(), "{malformed}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("invalid --allow-repo value"),
            "{malformed}: {output:?}"
        );
    }

    assert_eq!(h.log().matches("CALL\n").count(), 2);
    assert_eq!(h.git_log().matches("GIT\n").count(), 3);
    h.close().await;
}

// Requirement: (GHMCP-002) | specs/github-mcp/spec.md#requirement-ghmcp-002-write-operations-require-write-and-an-exact-allow-listed-repository
// A write is authorized only for the exact canonical host/owner/repo identity.
// Scenario: (GHMCP-002-b) | specs/github-mcp/spec.md#scenario-write-to-a-matching-repository-runs-with-an-explicit-repo
// A write to an allowed Enterprise identity reaches gh with its canonical target.
// Scenario: (GHMCP-002-c) | specs/github-mcp/spec.md#scenario-write-outside-the-allow-list-is-blocked
// The same owner/repository on a different host is rejected before another gh call.
// Requirement: (GITS-001) | specs/git-support/spec.md#requirement-gits-001-canonical-host-aware-repository-identity
// Host is part of repository identity equality even when owner and repo match.
// Scenario: (GITS-001-b) | specs/git-support/spec.md#scenario-different-hosts-never-collide
// A host-mismatched write for the same owner/repo is denied by the production boundary.
// Proves: The production write authorization path distinguishes repositories by host, not just owner and repo, and passes the permitted host-qualified identity canonically to fake gh.
// Flow: Start writable stdio with the host allow-list and recording fake gh, write to the approved Enterprise identity, then request the same owner/repo on a different host and assert denial without another native invocation before closing.
#[tokio::test]
async fn host_aware_write_authorization_uses_full_identity() {
    let h = Harness::start(true, true).await;
    let allowed = h
        .call_request(json!({
            "command":"issue",
            "args":["edit", "42", "--add-label", "progress"],
            "repo":"GHE.EXAMPLE/OWNER/REPO"
        }))
        .await;
    assert!(allowed.is_success(), "{allowed:?}");
    assert_eq!(
        h.log(),
        format!(
            "CALL\n{}\nissue\nedit\n42\n--add-label\nprogress\n--repo\nghe.example/owner/repo\n",
            h.root.path().canonicalize().unwrap().display()
        )
    );

    let different_host = h
        .call_request(json!({
            "command":"issue",
            "args":["edit", "42", "--add-label", "progress"],
            "repo":"OTHER-GHE.EXAMPLE/OWNER/REPO"
        }))
        .await;
    assert!(!different_host.is_success(), "{different_host:?}");
    assert!(
        different_host
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("outside allowed repositories"),
        "{different_host:?}"
    );
    assert_eq!(h.log().matches("CALL\n").count(), 1);
    h.close().await;
}

// Requirement: (GHMCP-012) | specs/github-mcp/spec.md#requirement-ghmcp-012-read-only-release-inspection
// Release views use native optional-tag semantics and the existing canonical target resolution.
// Scenario: (GHMCP-012-b) | specs/github-mcp/spec.md#scenario-latest-and-tagged-releases-use-json-view-options
// An omitted selector reaches gh as latest, while ordinary and slash-bearing tags remain literal JSON-view selectors.
// Scenario: (GHMCP-012-c) | specs/github-mcp/spec.md#scenario-release-reads-preserve-canonical-repository-targeting
// Hostless and explicitly approved Enterprise targets work without write authorization; fixed targets remain pinned.
// Scenario: (GHMCP-012-f) | specs/github-mcp/spec.md#scenario-native-release-failures-preserve-command-diagnostics-and-repository-label
// A native nonzero release read retains its diagnostic and canonical target in the returned error.
// Proves: Latest and literal-tag reads retain exact argv across public and host-authorized Enterprise targets, omitted-repo approved origin resolution and fixed mode, while native failures expose the labeled command error without write access.
// Flow: Start read-only stdio servers with synthetic credentials and recording fake gh/git processes, inspect latest/tagged JSON reads, resolve an approved Enterprise origin, inject a native failure, pin a fixed Enterprise repo, assert argv/lookup/error behavior, then close each server.
#[tokio::test]
async fn release_view_latest_tags_and_targeting() {
    let h = Harness::start(false, true).await;
    for (args, repo) in [
        (
            json!(["view", "--json", "tagName,name", "--jq", ".name"]),
            "owner/repo",
        ),
        (
            json!(["view", "v1.2.3", "--json", "tagName,name"]),
            "GHE.EXAMPLE/OWNER/REPO",
        ),
        (
            json!(["view", "release/1.2", "--json", "tagName"]),
            "GHE.EXAMPLE/OWNER/REPO",
        ),
    ] {
        let result = h
            .call_request(json!({"command":"release", "args":args, "repo":repo}))
            .await;
        assert!(result.is_success(), "{result:?}");
    }
    assert_eq!(h.log().matches("CALL\n").count(), 3);
    assert!(h.log().contains(
        "release\nview\n--json\ntagName,name\n--jq\n.name\n--repo\ngithub.com/owner/repo\n"
    ));
    assert!(
        h.log().contains(
            "release\nview\nv1.2.3\n--json\ntagName,name\n--repo\nghe.example/owner/repo\n"
        )
    );
    assert!(
        h.log().contains(
            "release\nview\nrelease/1.2\n--json\ntagName\n--repo\nghe.example/owner/repo\n"
        )
    );
    assert!(
        h.git_log().is_empty(),
        "explicit repos must not resolve origin"
    );

    std::fs::write(
        h.root.path().join("git"),
        "#!/bin/sh\nprintf 'GIT\\n' >> \"$GIT_RECORD\"\nprintf '%s\\n' 'git@ghe.example:OWNER/REPO.git'\n",
    )
    .unwrap();
    let origin_read = h
        .call_request(json!({"command":"release", "args":["view"], "repo":null}))
        .await;
    assert!(origin_read.is_success(), "{origin_read:?}");
    assert!(
        h.log()
            .ends_with("release\nview\n--repo\nghe.example/owner/repo\n")
    );
    assert_eq!(h.git_log(), "GIT\n");

    std::fs::write(h.root.path().join("fail"), "").unwrap();
    let failure = h
        .call_request(json!({
            "command":"release",
            "args":["view", "--json", "tagName"],
            "repo":"GHE.EXAMPLE/OWNER/REPO"
        }))
        .await;
    assert!(!failure.is_success(), "{failure:?}");
    let error = failure.error.as_deref().unwrap_or_default();
    assert!(
        error.contains("gh release view (--repo ghe.example/owner/repo)"),
        "{error}"
    );
    assert_eq!(failure.exit_code, Some(1));
    assert!(
        failure.stderr.join("\n").contains("hostless error"),
        "{failure:?}"
    );
    h.close().await;

    let fixed = Harness::start_fixed(false, false, "GHE.EXAMPLE/OWNER/REPO").await;
    let result = fixed
        .call_request(json!({"command":"release", "args":["view", "--json", "tagName"]}))
        .await;
    assert!(result.is_success(), "{result:?}");
    assert!(fixed.log().ends_with(
        "GH_REPO=SYNTHETIC_OWNER/SYNTHETIC_REPO\nGH_HOST=SYNTHETIC_HOST.INVALID\nrelease\nview\n--json\ntagName\n--repo\nghe.example/owner/repo\n"
    ));
    assert!(
        fixed.git_log().is_empty(),
        "fixed repo must not resolve origin"
    );
    fixed.close().await;
}

// Requirement: (GHMCP-012) | specs/github-mcp/spec.md#requirement-ghmcp-012-read-only-release-inspection
// Only the documented release list/view read grammar is available to callers.
// Scenario: (GHMCP-012-d) | specs/github-mcp/spec.md#scenario-unsafe-release-requests-are-blocked-before-gh
// Release mutations, downloads, raw APIs, overrides, unsafe selectors, attachments and unsupported flags fail before gh, including with --write.
// Proves: The release allowlist fails closed even when write mode and repositories are authorized, and explicit targeting prevents rejected requests from triggering git lookups.
// Flow: Start the production stdio server with --write and an allowed repo plus recording fake gh/git processes, submit unsafe release actions/flags/selectors and an attachment request, assert every request fails with no child call, then close.
#[tokio::test]
async fn unsafe_release_requests_are_blocked() {
    let h = Harness::start(true, true).await;
    for (command, args) in [
        ("release", json!(["create", "--tag", "v2.0"])),
        ("release", json!(["edit", "v1.0", "--title", "new"])),
        ("release", json!(["delete", "v1.0"])),
        ("release", json!(["delete-asset", "v1.0", "asset"])),
        ("release", json!(["upload", "v1.0", "asset.tar"])),
        ("release", json!(["verify-asset", "v1.0", "asset.tar"])),
        ("release", json!(["download", "v1.0"])),
        ("release", json!(["api", "repos/owner/repo/releases"])),
        ("api", json!(["repos/owner/repo/releases"])),
        ("release", json!(["list", "v1.0"])),
        ("release", json!(["view", "v1.0", "v2.0"])),
        ("release", json!(["view", ""])),
        ("release", json!(["view", "-v1.0"])),
        (
            "release",
            json!(["view", "https://github.com/owner/repo/releases/tag/v1.0"]),
        ),
        (
            "release",
            json!(["view", "//github.com/owner/repo/releases/tag/v1.0"]),
        ),
        (
            "release",
            json!(["view", "www.github.com/owner/repo/releases/tag/v1.0"]),
        ),
        ("release", json!(["view", "https:owner/repo"])),
        ("release", json!(["view", "v1.0\0unsafe"])),
        ("release", json!(["view", "v1.0", "--comments"])),
        ("release", json!(["list", "--repo", "other/repo"])),
        ("release", json!(["list", "--hostname", "ghe.example"])),
        ("release", json!(["list", "-R", "other/repo"])),
        ("release", json!(["list", "-Rother/repo"])),
        ("release", json!(["list", "--repo=other/repo"])),
        ("release", json!(["list", "--json=tagName"])),
        ("release", json!(["list", "--limit=10"])),
        ("release", json!(["view", "--web"])),
        ("release", json!(["view", "--template", "{{.tagName}}"])),
        (
            "release",
            json!(["view", "--notes-file", "/tmp/release-notes"]),
        ),
        (
            "release",
            json!(["view", "--json-file", "/tmp/release.json"]),
        ),
        ("release", json!(["view", "--attach", "/tmp/image.png"])),
    ] {
        let result = h.call(command, args.clone(), json!({})).await;
        assert!(!result.is_success(), "{command} {args}: {result:?}");
    }
    let with_attachment = h
        .call_request(json!({
            "command":"release",
            "args":["list"],
            "repo":"owner/repo",
            "attachments":["release.png"]
        }))
        .await;
    assert!(!with_attachment.is_success(), "{with_attachment:?}");
    assert!(
        h.log().is_empty(),
        "blocked release requests must not run gh"
    );
    assert!(
        h.git_log().is_empty(),
        "explicit repos must not resolve origin"
    );
    h.close().await;
}

// Requirement: (GHMCP-011) | specs/github-mcp/spec.md#requirement-ghmcp-011-startup-fixed-repository-targeting
// A trusted startup repository pins native gh reads independently of ambient CLI defaults.
// Scenario: (GHMCP-011-a) | specs/github-mcp/spec.md#scenario-fixed-repository-pins-native-calls-despite-ambient-environment
// Hostless and enterprise startup identities are canonicalized and passed explicitly to gh.
// Scenario: (GHMCP-011-b) | specs/github-mcp/spec.md#scenario-fixed-repository-rejects-request-target-overrides
// Same-repo, different-repo, and cwd overrides fail without an additional gh or git call.
// Proves: Fixed mode is read-only capable, pins canonical identities despite hostile ambient GH variables, and rejects request targeting overrides before subprocess execution.
// Flow: Start the production stdio server with each fixed identity and recording gh/git fixtures, issue an unqualified read, try repo/cwd overrides, inspect target/environment logs and close each server.
#[tokio::test]
async fn fixed_repository_pins_reads_and_rejects_overrides() {
    let h = Harness::start_fixed(false, false, "OWNER/REPO").await;
    let result = h
        .call_request(json!({"command":"issue", "args":["list"]}))
        .await;
    assert!(result.is_success(), "{result:?}");
    assert_eq!(
        h.log(),
        format!(
            "CALL\n{}\nGH_REPO=SYNTHETIC_OWNER/SYNTHETIC_REPO\nGH_HOST=SYNTHETIC_HOST.INVALID\nissue\nlist\n--repo\ngithub.com/owner/repo\n",
            h.root.path().canonicalize().unwrap().display()
        )
    );
    assert!(
        h.git_log().is_empty(),
        "fixed repo must not resolve cwd origin"
    );

    for request in [
        json!({"command":"issue", "args":["list"], "repo":"owner/repo"}),
        json!({"command":"issue", "args":["list"], "repo":"other/repo"}),
        json!({"command":"issue", "args":["list"], "cwd":h.root.path()}),
        json!({"command":"issue", "args":["list"], "cwd":h.root.path().join("missing")}),
    ] {
        let result = h.call_request(request).await;
        assert!(!result.is_success(), "{result:?}");
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("--fixed-repo"),
            "{result:?}"
        );
    }
    assert_eq!(h.log().matches("CALL\n").count(), 1);
    assert!(h.git_log().is_empty());
    h.close().await;

    let enterprise = Harness::start_fixed(false, false, "GHE.EXAMPLE/OWNER/REPO").await;
    let result = enterprise
        .call_request(json!({"command":"pr", "args":["list"]}))
        .await;
    assert!(result.is_success(), "{result:?}");
    assert!(enterprise.log().ends_with(
        "GH_REPO=SYNTHETIC_OWNER/SYNTHETIC_REPO\nGH_HOST=SYNTHETIC_HOST.INVALID\npr\nlist\n--repo\nghe.example/owner/repo\n"
    ));
    assert!(enterprise.git_log().is_empty());
    enterprise.close().await;
}

// Requirement: (GHMCP-011) | specs/github-mcp/spec.md#requirement-ghmcp-011-startup-fixed-repository-targeting
// Request cwd resolution and fixed targeting preserve their boundaries in real linked worktrees.
// Scenario: (GHMCP-011-d) | specs/github-mcp/spec.md#scenario-default-repository-resolution-is-unchanged
// A worktree-specific origin is selected from a .git-file checkout, while an invalid cwd never falls back to the process cwd.
// Scenario: (GHMCP-011-b) | specs/github-mcp/spec.md#scenario-fixed-repository-rejects-request-target-overrides
// Fixed-repository mode rejects a linked-worktree cwd before git or gh execution.
// Proves: gh receives the canonical origin from the selected linked worktree, invalid paths cannot use the primary checkout, and fixed mode still rejects cwd overrides.
// Flow: create a primary checkout with a fallback origin and a real linked worktree with its own origin, route production stdio through real git, call with valid/invalid cwd and fixed mode, inspect canonical gh argv/cwd and close.
#[tokio::test]
async fn linked_worktree_targeting_and_cwd_fail_closed() {
    let h = Harness::start(false, true).await;
    let linked_repository = TempDir::new().unwrap();
    let worktree_parent = TempDir::new().unwrap();
    let worktree = worktree_parent.path().join("linked");
    make_primary_repository(h.root.path());
    make_linked_worktree(linked_repository.path(), &worktree);

    std::fs::remove_file(h.root.path().join("git")).unwrap();
    symlink(real_git_executable(), h.root.path().join("git")).unwrap();

    let valid = h
        .call_request(json!({
            "command":"issue",
            "args":["list"],
            "repo":null,
            "cwd":worktree
        }))
        .await;
    assert!(valid.is_success(), "{valid:?}");
    assert_eq!(
        h.log(),
        format!(
            "CALL\n{}\nissue\nlist\n--repo\nghe.example/linkedowner/linkedrepo\n",
            worktree.canonicalize().unwrap().display()
        )
    );

    let invalid = h
        .call_request(json!({
            "command":"issue",
            "args":["list"],
            "repo":null,
            "cwd":worktree.join("missing")
        }))
        .await;
    assert!(!invalid.is_success(), "{invalid:?}");
    assert_eq!(h.log().matches("CALL\n").count(), 1);
    h.close().await;

    let fixed = Harness::start_fixed(false, false, "owner/repo").await;
    let rejected = fixed
        .call_request(json!({
            "command":"issue",
            "args":["list"],
            "cwd":worktree
        }))
        .await;
    assert!(!rejected.is_success(), "{rejected:?}");
    assert!(
        rejected
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("--fixed-repo"),
        "{rejected:?}"
    );
    assert!(fixed.log().is_empty());
    assert!(fixed.git_log().is_empty());
    fixed.close().await;
}

// Requirement: (GHMCP-002) | specs/github-mcp/spec.md#requirement-ghmcp-002-write-operations-require-write-and-an-exact-allow-listed-repository
// Every mutation requires write mode and an exact canonical repository.
// Scenario: (GHMCP-002-a) | specs/github-mcp/spec.md#scenario-write-without-write-is-blocked
// All mutation actions reject read-only mode.
// Scenario: (GHMCP-002-c) | specs/github-mcp/spec.md#scenario-write-outside-the-allow-list-is-blocked
// Both explicit and inferred unauthorized identities are rejected.
// Scenario: (GHMCP-002-e) | specs/github-mcp/spec.md#scenario-no-allow-list-blocks-every-write
// Write mode alone cannot authorize a mutation.
// Scenario: (GHMCP-002-f) | specs/github-mcp/spec.md#scenario-failed-write-commands-surface-the-resolved-repository-identity
// Host-qualified identity appears in failed public command results.
// Scenario: (GHMCP-002-g) | specs/github-mcp/spec.md#scenario-omitted-repository-is-resolved-from-origin
// Origin identity is used instead of ambient gh variables.
// Requirement: (GHMCP-011) | specs/github-mcp/spec.md#requirement-ghmcp-011-startup-fixed-repository-targeting
// Invalid cwd cannot fall back to an allowed process-directory origin.
// Scenario: (GHMCP-011-d) | specs/github-mcp/spec.md#scenario-default-repository-resolution-is-unchanged
// A null-repo request with invalid cwd is rejected without using the allowed process origin.
// Proves: Write authorization, cwd validation, and identity reporting cannot be bypassed by mode, absent lists, host mismatch, or environment defaults.
// Flow: Start servers with differing access, reject unauthorized writes without gh, reject a null-repo request with invalid cwd despite the allowed process origin, infer origin for an allowed write, then simulate an enterprise failure and inspect identity.
#[tokio::test]
async fn write_authorization_and_origin() {
    for (write, allowed) in [(false, true), (true, false)] {
        let h = Harness::start(write, allowed).await;
        for command in ["issue", "pr"] {
            for mut args in [
                json!(["create", "--title", "T", "--body", "B"]),
                json!(["edit", "42", "--add-label", "progress"]),
            ] {
                if command == "pr" && args[0] == "create" {
                    args.as_array_mut()
                        .unwrap()
                        .extend([json!("--head"), json!("topic")]);
                }
                let result = h.call(command, args, json!({})).await;
                assert!(!result.is_success(), "{result:?}");
                assert!(result.error.unwrap().contains(if write {
                    "no repositories"
                } else {
                    "--write"
                }));
            }
        }
        assert!(h.log().is_empty());
        h.close().await;
    }
    let h = Harness::start(true, true).await;
    for extra in [
        json!({"repo":"SYNTHETIC_OWNER/SYNTHETIC_REPO"}),
        json!({"repo":"SYNTHETIC_HOST.INVALID/owner/repo"}),
        json!({"repo":null, "cwd":h.root.path().join("missing")}),
    ] {
        assert!(
            !h.call(
                "issue",
                json!(["edit", "42", "--add-label", "progress"]),
                extra
            )
            .await
            .is_success()
        );
    }
    std::fs::write(
        h.root.path().join("git"),
        "#!/bin/sh\nprintf '%s\\n' 'git@SYNTHETIC_HOST.INVALID:owner/repo.git'\n",
    )
    .unwrap();
    assert!(
        !h.call(
            "issue",
            json!(["edit", "42", "--add-label", "progress"]),
            json!({"repo":null})
        )
        .await
        .is_success()
    );
    assert!(h.log().is_empty());
    std::fs::write(
        h.root.path().join("git"),
        "#!/bin/sh\necho git@github.com:owner/repo.git\n",
    )
    .unwrap();
    assert!(
        h.call(
            "issue",
            json!(["edit", "42", "--add-label", "progress"]),
            json!({"repo":null})
        )
        .await
        .is_success()
    );
    assert!(h.log().ends_with("--repo\ngithub.com/owner/repo\n"));
    std::fs::write(h.root.path().join("fail"), "").unwrap();
    let result = h
        .call(
            "pr",
            json!(["edit", "42", "--body", ""]),
            json!({"repo":"ghe.example/owner/repo"}),
        )
        .await;
    assert!(!result.is_success());
    assert!(
        result
            .error
            .unwrap()
            .contains("gh pr edit (--repo ghe.example/owner/repo)")
    );
    h.close().await;
}

// Requirement: (GHMCP-002) | specs/github-mcp/spec.md#requirement-ghmcp-002-write-operations-require-write-and-an-exact-allow-listed-repository
// Fixed targeting retains the existing write-mode and allow-list gates.
// Scenario: (GHMCP-002-a) | specs/github-mcp/spec.md#scenario-write-without-write-is-blocked
// A matching fixed repository does not bypass the --write requirement.
// Scenario: (GHMCP-002-e) | specs/github-mcp/spec.md#scenario-no-allow-list-blocks-every-write
// Write mode without an allowed repository still blocks fixed-target mutations.
// Requirement: (GHMCP-011) | specs/github-mcp/spec.md#requirement-ghmcp-011-startup-fixed-repository-targeting
// A fixed target grants no mutation authority of its own.
// Scenario: (GHMCP-011-c) | specs/github-mcp/spec.md#scenario-fixed-repository-does-not-authorize-writes
// Mutations run only when --write is enabled and the fixed identity exactly matches --allow-repo.
// Proves: Fixed targeting never grants write access; the existing --write and exact allow-list checks remain mandatory, while an authorized fixed-target mutation reaches gh with the canonical repository.
// Flow: Start production stdio servers with combinations of fixed repo, write mode and allow-list values, send an issue edit without per-call overrides, assert blocked calls never reach gh, then inspect the authorized call and close each server.
#[tokio::test]
async fn fixed_repository_preserves_write_authorization() {
    for (write, allowed, fixed_repo, expected_error) in [
        (false, true, "owner/repo", "--write"),
        (true, false, "owner/repo", "no repositories"),
        (true, true, "other/repo", "outside allowed repositories"),
    ] {
        let h = Harness::start_fixed(write, allowed, fixed_repo).await;
        let result = h
            .call_request(json!({
                "command":"issue",
                "args":["edit", "42", "--add-label", "progress"]
            }))
            .await;
        assert!(!result.is_success(), "{fixed_repo}: {result:?}");
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains(expected_error),
            "{fixed_repo}: {result:?}"
        );
        assert!(h.log().is_empty(), "{fixed_repo}: {}", h.log());
        assert!(h.git_log().is_empty());
        h.close().await;
    }

    let h = Harness::start_fixed(true, true, "OWNER/REPO").await;
    let result = h
        .call_request(json!({
            "command":"issue",
            "args":["edit", "42", "--add-label", "progress"]
        }))
        .await;
    assert!(result.is_success(), "{result:?}");
    assert!(h.log().ends_with(
        "GH_REPO=SYNTHETIC_OWNER/SYNTHETIC_REPO\nGH_HOST=SYNTHETIC_HOST.INVALID\nissue\nedit\n42\n--add-label\nprogress\n--repo\ngithub.com/owner/repo\n"
    ));
    assert!(h.git_log().is_empty());
    h.close().await;
}

// Requirement: (GHMCP-009) | specs/github-mcp/spec.md#requirement-ghmcp-009-command-and-argument-safety
// Only known native actions and explicit argument forms can reach gh.
// Scenario: (GHMCP-009-b) | specs/github-mcp/spec.md#scenario-unsafe-commands-and-arguments-are-blocked
// Commands, overrides, URLs, file reads, shell expansion and unknown flags fail closed.
// Scenario: (GHMCP-009-c) | specs/github-mcp/spec.md#scenario-attachments-cannot-bypass-command-policy
// Attachments cannot be used on reads or issue edit and raw paths are rejected.
// Requirement: (GHMCP-003) | specs/github-mcp/spec.md#requirement-ghmcp-003-literal-pr-create-and-description-update-arguments
// Native edit requires positive numeric selectors.
// Scenario: (GHMCP-003-e) | specs/github-mcp/spec.md#scenario-pr-number-zero-is-rejected
// Zero is rejected before gh execution.
// Proves: Argument grammar rejects bypass routes and ambiguous/interactive forms before any gh command.
// Flow: Send blocked families/actions/flags/positions and invalid attachment combinations over stdio, assert errors and zero child invocations.
#[tokio::test]
async fn rejects_command_and_argument_bypasses() {
    let h = Harness::start(true, true).await;
    for (command, args) in [
        ("api", json!(["repos/owner/repo"])),
        ("alias", json!(["run", "x"])),
        ("extension", json!(["exec", "x"])),
        ("auth", json!(["token"])),
        ("config", json!(["get", "token"])),
        ("custom-alias", json!([])),
        ("--repo", json!(["SYNTHETIC_OWNER/SYNTHETIC_REPO"])),
        ("issue", json!(["delete", "42"])),
        ("pr", json!(["merge", "42"])),
        (
            "issue",
            json!(["list", "--repo", "SYNTHETIC_OWNER/SYNTHETIC_REPO"]),
        ),
        ("issue", json!(["list", "-RSYNTHETIC_OWNER/SYNTHETIC_REPO"])),
        (
            "issue",
            json!(["list", "--repo=SYNTHETIC_OWNER/SYNTHETIC_REPO"]),
        ),
        (
            "issue",
            json!(["list", "--hostname", "SYNTHETIC_HOST.INVALID"]),
        ),
        (
            "pr",
            json!([
                "view",
                "https://SYNTHETIC_HOST.INVALID/SYNTHETIC_OWNER/SYNTHETIC_REPO/pull/42"
            ]),
        ),
        ("issue", json!(["edit", "0", "--body", "B"])),
        ("pr", json!(["edit", "0", "--body", "B"])),
        ("pr", json!(["edit", "42", "43", "--body", "B"])),
        ("pr", json!(["edit", "branch", "--body", "B"])),
        ("pr", json!(["view", "42", "--web"])),
        ("pr", json!(["view", "42", "--template", "{{.body}}"])),
        ("issue", json!(["list", "--unknown"])),
        ("issue", json!(["list", "--search"])),
        ("pr", json!(["create", "--title", "T"])),
        ("pr", json!(["edit", "42"])),
        (
            "pr",
            json!([
                "create",
                "--title",
                "T",
                "--body",
                "B",
                "--body-file",
                "/etc/passwd"
            ]),
        ),
        (
            "pr",
            json!([
                "create",
                "--title",
                "T",
                "--body",
                "B",
                "--attach",
                "/etc/passwd"
            ]),
        ),
        ("pr", json!(["edit", "42", "--body=B"])),
        ("issue", json!(["list", ";", "echo", "oops"])),
    ] {
        let result = h.call(command, args.clone(), json!({})).await;
        assert!(!result.is_success(), "{command} {args}: {result:?}");
    }
    for (command, args) in [
        ("issue", json!(["list"])),
        ("issue", json!(["edit", "42", "--body", "B"])),
        ("pr", json!(["edit", "42", "--title", "--body"])),
    ] {
        assert!(
            !h.call(command, args, json!({"attachments":["image.png"]}))
                .await
                .is_success()
        );
    }
    assert!(h.log().is_empty());
    h.close().await;
}

// Requirement: (GHMCP-009) | specs/github-mcp/spec.md#requirement-ghmcp-009-command-and-argument-safety
// Native PR creation must not implicitly push or fork through local Git configuration.
// Scenario: (GHMCP-009-d) | specs/github-mcp/spec.md#scenario-pr-creation-cannot-implicitly-push-or-fork
// Only an explicit nonempty final head value reaches the native CLI boundary.
// Proves: Missing/empty heads cannot trigger gh's implicit Git mutation path, even through repeated flags.
// Flow: Start stdio with a fake modeling implicit pushes, reject unsafe heads before invocation, create with an explicit head, verify no implicit push marker, close.
#[tokio::test]
async fn pr_creation_requires_explicit_head() {
    let h = Harness::start(true, true).await;
    // Models the relevant native gh behavior: a missing/empty head enables
    // implicit push/fork work, independent of the base repository's --repo.
    std::fs::write(
        h.root.path().join("gh"),
        r#"#!/bin/sh
head=
pending=false
for arg in "$@"; do
  if [ "$pending" = true ]; then head="$arg"; pending=false
  elif [ "$arg" = '--head' ]; then pending=true; fi
done
if [ -z "$head" ]; then printf 'IMPLICIT_PUSH\n' >> "$RECORD"; fi
printf 'CALL\n' >> "$RECORD"
printf '%s\n' "$@" >> "$RECORD"
echo ok
"#,
    )
    .unwrap();
    for tail in [
        json!([]),
        json!(["--head", ""]),
        json!(["--head", "  "]),
        json!(["--head", "topic", "--head", ""]),
    ] {
        let mut args = json!(["create", "--title", "T", "--body", "B"]);
        args.as_array_mut()
            .unwrap()
            .extend(tail.as_array().unwrap().clone());
        let result = h.call("pr", args, json!({})).await;
        assert!(!result.is_success(), "{result:?}");
        assert!(result.error.unwrap().contains("nonempty explicit --head"));
    }
    assert!(h.log().is_empty(), "unsafe heads must never reach gh");
    let result = h
        .call(
            "pr",
            json!(["create", "--title", "T", "--body", "B", "--head", "topic"]),
            json!({}),
        )
        .await;
    assert!(result.is_success(), "{result:?}");
    assert_eq!(h.log().matches("CALL\n").count(), 1);
    assert!(h.log().contains("--head\ntopic\n"));
    assert!(!h.log().contains("IMPLICIT_PUSH"));
    h.close().await;
}

// Requirement: (GHMCP-010) | specs/github-mcp/spec.md#requirement-ghmcp-010-workflow-free-native-writes
// Native issue commands do not impose lifecycle conventions or quotas.
// Scenario: (GHMCP-010-a) | specs/github-mcp/spec.md#scenario-issue-creation-has-no-forced-label-or-session-quota
// More than ten creates run with exactly caller-supplied labels.
// Scenario: (GHMCP-010-b) | specs/github-mcp/spec.md#scenario-label-edits-have-no-pickup-preflight
// A label edit issues one native mutation, without reading labels first.
// Requirement: (GHMCP-003) | specs/github-mcp/spec.md#requirement-ghmcp-003-literal-pr-create-and-description-update-arguments
// Literal values preserve shell characters and empty strings.
// Scenario: (GHMCP-003-d) | specs/github-mcp/spec.md#scenario-empty-body-clears-the-description
// An empty replacement body is passed as an argument.
// Proves: Workflow policy is removed while native literal values and authorized targeting remain.
// Flow: Create eleven issues, edit a label with no view preflight, clear a PR body and inspect exact recorded argv.
#[tokio::test]
async fn workflow_free_writes_preserve_literal_values() {
    let h = Harness::start(true, true).await;
    for _ in 0..11 {
        let result = h
            .call(
                "issue",
                json!([
                    "create",
                    "--title",
                    "--repo",
                    "--body",
                    "$(not-run); body\nline",
                    "--label",
                    "bug"
                ]),
                json!({}),
            )
            .await;
        assert!(result.is_success(), "{result:?}");
    }
    assert_eq!(h.log().matches("CALL\n").count(), 11);
    assert!(!h.log().contains("draft"));
    assert!(
        h.call(
            "issue",
            json!(["edit", "42", "--add-label", "progress"]),
            json!({})
        )
        .await
        .is_success()
    );
    assert_eq!(h.log().matches("CALL\n").count(), 12);
    assert!(!h.log().contains("\nview\n"));
    assert!(
        h.call("pr", json!(["edit", "42", "--body", ""]), json!({}))
            .await
            .is_success()
    );
    assert!(h.log().contains("--body\n\n--repo\n"));
    assert!(
        h.log()
            .contains("--title\n--repo\n--body\n$(not-run); body\nline\n--label\nbug\n")
    );
    h.close().await;
}

// Requirement: (GHMCP-017) | specs/github-mcp/spec.md#requirement-ghmcp-017-read-only-pr-inline-review-comments
// PR inline review comments are fetched through a fixed read-only gh api invocation with canonical targeting.
// Scenario: (GHMCP-017-a) | specs/github-mcp/spec.md#scenario-inline-review-comments-are-fetched-with-canonical-targeting-and-optional-jq
// Public, origin-resolved, and fixed-repo requests invoke the fixed paginated GET endpoint with normalized PR numbers and optional literal jq filters without write mode.
// Scenario: (GHMCP-017-b) | specs/github-mcp/spec.md#scenario-enterprise-host-authorization-and-native-error-reporting
// Unapproved Enterprise hosts fail closed without leaking host or credentials, approved hosts pass --hostname, and native failures preserve diagnostics and the canonical command label.
// Proves: pr review-comments reads inline diff comments across explicit, origin-resolved, fixed-repo, and Enterprise targets without write mode or raw API exposure.
// Flow: Start read-only stdio servers (public-only, host-authorized, and fixed-repo) with recording fake gh/git binaries, call pr review-comments with and without --jq and leading zeroes, verify unapproved host rejection, approved Enterprise execution, native failure diagnostics, and fixed-repo pinning, then close.
#[tokio::test]
async fn pr_review_comments_targeting_and_diagnostics() {
    let public_only = Harness::start(false, false).await;
    for (args, repo, expected_tail) in [
        (
            json!(["review-comments", "0042"]),
            json!("OWNER/REPO"),
            "api\n--hostname\ngithub.com\n--method\nGET\n--paginate\nrepos/owner/repo/pulls/42/comments?per_page=100\n",
        ),
        (
            json!([
                "review-comments",
                "--jq",
                ".[] | {path, line, body}",
                "2591"
            ]),
            json!("owner/repo"),
            "api\n--hostname\ngithub.com\n--method\nGET\n--paginate\nrepos/owner/repo/pulls/2591/comments?per_page=100\n--jq\n.[] | {path, line, body}\n",
        ),
    ] {
        let result = public_only
            .call_request(json!({"command": "pr", "args": args, "repo": repo}))
            .await;
        assert!(result.is_success(), "{result:?}");
        assert!(public_only.log().ends_with(expected_tail));
    }
    assert!(
        public_only.git_log().is_empty(),
        "explicit repo must not resolve origin"
    );

    let origin_read = public_only
        .call_request(json!({"command": "pr", "args": ["review-comments", "7"], "repo": null}))
        .await;
    assert!(origin_read.is_success(), "{origin_read:?}");
    assert_eq!(public_only.git_log(), "GIT\n");
    assert!(public_only.log().ends_with(
        "api\n--hostname\ngithub.com\n--method\nGET\n--paginate\nrepos/owner/repo/pulls/7/comments?per_page=100\n"
    ));

    let blocked_host = public_only
        .call_request(json!({
            "command": "pr",
            "args": ["review-comments", "42"],
            "repo": "PRIVATE.EXAMPLE/TEAM/APP"
        }))
        .await;
    assert!(!blocked_host.is_success(), "{blocked_host:?}");
    let blocked_text = format!(
        "{}\n{}",
        blocked_host.error.as_deref().unwrap_or_default(),
        blocked_host.stderr.join("\n")
    );
    for secret in [
        "private.example",
        "PRIVATE.EXAMPLE",
        GH_TOKEN,
        GITHUB_TOKEN,
        GH_ENTERPRISE_TOKEN,
        GITHUB_ENTERPRISE_TOKEN,
    ] {
        assert!(!blocked_text.contains(secret), "{secret}: {blocked_text}");
    }
    assert_eq!(public_only.log().matches("CALL\n").count(), 3);
    public_only.close().await;
    assert_enterprise_and_fixed_review_comments().await;
}

async fn assert_enterprise_and_fixed_review_comments() {
    let enterprise = Harness::start(false, true).await;
    let approved_read = enterprise
        .call_request(json!({
            "command": "pr",
            "args": ["review-comments", "99", "--jq", ".[].body"],
            "repo": "GHE.EXAMPLE/OTHER/PROJECT"
        }))
        .await;
    assert!(approved_read.is_success(), "{approved_read:?}");
    assert!(enterprise.log().contains(
        "api\n--hostname\nghe.example\n--method\nGET\n--paginate\nrepos/other/project/pulls/99/comments?per_page=100\n--jq\n.[].body\n"
    ));

    std::fs::write(enterprise.root.path().join("fail"), "").unwrap();
    let failure = enterprise
        .call_request(json!({
            "command": "pr",
            "args": ["review-comments", "99"],
            "repo": "GHE.EXAMPLE/OTHER/PROJECT"
        }))
        .await;
    assert!(!failure.is_success(), "{failure:?}");
    let error = failure.error.as_deref().unwrap_or_default();
    assert!(
        error.contains("gh pr review-comments (--repo ghe.example/other/project)"),
        "{error}"
    );
    assert_eq!(failure.exit_code, Some(1));
    assert!(
        failure.stderr.join("\n").contains("hostless error"),
        "{failure:?}"
    );
    enterprise.close().await;

    let fixed = Harness::start_fixed(false, false, "GHE.EXAMPLE/OWNER/REPO").await;
    let fixed_read = fixed
        .call_request(json!({"command": "pr", "args": ["review-comments", "15"]}))
        .await;
    assert!(fixed_read.is_success(), "{fixed_read:?}");
    assert!(fixed.log().ends_with(
        "GH_REPO=SYNTHETIC_OWNER/SYNTHETIC_REPO\nGH_HOST=SYNTHETIC_HOST.INVALID\napi\n--hostname\nghe.example\n--method\nGET\n--paginate\nrepos/owner/repo/pulls/15/comments?per_page=100\n"
    ));
    assert!(fixed.git_log().is_empty());
    fixed.close().await;
}

// Requirement: (GHMCP-017) | specs/github-mcp/spec.md#requirement-ghmcp-017-read-only-pr-inline-review-comments
// Unsafe review-comments requests fail closed and the action is discoverable without invoking gh.
// Scenario: (GHMCP-017-c) | specs/github-mcp/spec.md#scenario-invalid-review-comments-requests-and-raw-api-stay-blocked
// Missing/zero/URL/extra selectors, unsupported flags, attachments, fixed-repo overrides, and raw api fail before gh even with --write.
// Scenario: (GHMCP-017-d) | specs/github-mcp/spec.md#scenario-review-comments-action-is-discoverable-in-schema-and-help
// Tool listing, schema properties, and command=help document pr review-comments and --jq without running gh.
// Proves: The review-comments grammar fails closed without weakening raw API restrictions and exposes clear discovery docs.
// Flow: Start a --write server with allowed repos and a fixed-repo server, inspect tool schema and help, submit invalid review-comments/raw-api/attachment/override requests, assert zero gh invocations, then close.
#[tokio::test]
async fn pr_review_comments_validation_and_discovery() {
    let h = Harness::start(true, true).await;
    let tools = h
        .client
        .peer()
        .list_tools(Default::default())
        .await
        .unwrap();
    let tool = serde_json::to_value(&tools.tools[0]).unwrap();
    assert!(
        tool["description"]
            .as_str()
            .unwrap()
            .contains("pr review-comments")
    );
    assert!(
        tool["inputSchema"]["properties"]["args"]["description"]
            .as_str()
            .unwrap()
            .contains("pr review-comments")
    );
    let help = h.call("help", json!([]), json!({})).await;
    assert!(help.is_success(), "{help:?}");
    let policy = help.output.join("\n");
    assert!(
        policy.contains("pr review-comments NUMBER: --jq"),
        "{policy}"
    );

    for (command, args) in [
        ("pr", json!(["review-comments"])),
        ("pr", json!(["review-comments", "0"])),
        ("pr", json!(["review-comments", "-1"])),
        ("pr", json!(["review-comments", "42", "43"])),
        ("pr", json!(["review-comments", "main"])),
        (
            "pr",
            json!(["review-comments", "https://github.com/owner/repo/pull/42"]),
        ),
        ("pr", json!(["review-comments", "42", "--jq"])),
        ("pr", json!(["review-comments", "42", "--jq=.[].body"])),
        ("pr", json!(["review-comments", "42", "--json", "body"])),
        ("pr", json!(["review-comments", "42", "--comments"])),
        ("pr", json!(["review-comments", "42", "--method", "POST"])),
        (
            "pr",
            json!(["review-comments", "42", "--hostname", "ghe.example"]),
        ),
        (
            "pr",
            json!(["review-comments", "42", "--repo", "owner/repo"]),
        ),
        ("pr", json!(["review-comments", "42", "--slurp"])),
        ("pr", json!(["review-comments", "42", "--paginate"])),
        ("pr", json!(["review-comments", "42", "--jq", "bad\0jq"])),
        ("api", json!(["repos/owner/repo/pulls/42/comments"])),
    ] {
        let result = h.call(command, args.clone(), json!({})).await;
        assert!(!result.is_success(), "{command} {args}: {result:?}");
    }
    let with_attachment = h
        .call(
            "pr",
            json!(["review-comments", "42"]),
            json!({"attachments": ["shot.png"]}),
        )
        .await;
    assert!(!with_attachment.is_success(), "{with_attachment:?}");
    assert!(h.log().is_empty());
    assert!(h.git_log().is_empty());
    h.close().await;

    let fixed = Harness::start_fixed(false, false, "owner/repo").await;
    for override_req in [
        json!({"command": "pr", "args": ["review-comments", "42"], "repo": "owner/repo"}),
        json!({"command": "pr", "args": ["review-comments", "42"], "cwd": fixed.root.path()}),
    ] {
        let result = fixed.call_request(override_req.clone()).await;
        assert!(!result.is_success(), "{override_req}: {result:?}");
    }
    assert!(fixed.log().is_empty());
    assert!(fixed.git_log().is_empty());
    fixed.close().await;
}
