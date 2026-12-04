//! Black-box coverage of native attachments through the production stdio server.
#![cfg(unix)]

use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[path = "../../cmd-mcp/tests/support/command_response.rs"]
mod command_response;
use cmd_mcp::CmdResult;
use rmcp::model::{CallToolRequest, CallToolRequestParams, ClientRequest, ServerResult};
use rmcp::service::{RoleClient, RunningService, ServiceExt};
use rmcp::transport::{ConfigureCommandExt, TokioChildProcess};
use serde_json::{Value, json};
use tempfile::TempDir;

const TIMEOUT: Duration = Duration::from_secs(20);
const GH_SECRET: &str = "SYNTHETIC_GH_TOKEN_\"\\XYZ789";
const GITHUB_SECRET: &str = "SYNTHETIC_GITHUB_TOKEN_\"\\456DEF";
const SESSION_SECRET: &str = "SYNTHETIC_SESSION_TOKEN_\"\\ABC123XYZ";
const GH_ENTERPRISE_SECRET: &str = "SYNTHETIC_GH_ENTERPRISE_TOKEN/\"\\END";
const GITHUB_ENTERPRISE_SECRET: &str = "SYNTHETIC_GITHUB_ENTERPRISE_TOKEN/\"\\END";
const GH_JSON_ESCAPED: &str = r#"SYNTHETIC_GH_TOKEN_\"\\XYZ789"#;
const GITHUB_JSON_ESCAPED: &str = r#"SYNTHETIC_GITHUB_TOKEN_\"\\456DEF"#;
const SESSION_JSON_ESCAPED: &str = r#"SYNTHETIC_SESSION_TOKEN_\"\\ABC123XYZ"#;
const GH_ENTERPRISE_JSON_ESCAPED: &str = r#"SYNTHETIC_GH_ENTERPRISE_TOKEN/\"\\END"#;
const GITHUB_ENTERPRISE_JSON_ESCAPED: &str = r#"SYNTHETIC_GITHUB_ENTERPRISE_TOKEN/\"\\END"#;
const GH_PERCENT_UPPER: &str = "SYNTHETIC_GH_TOKEN_%22%5CXYZ789";
const GH_PERCENT_LOWER: &str = "SYNTHETIC_GH_TOKEN_%22%5cXYZ789";
const GITHUB_PERCENT_UPPER: &str = "SYNTHETIC_GITHUB_TOKEN_%22%5C456DEF";
const GITHUB_PERCENT_LOWER: &str = "SYNTHETIC_GITHUB_TOKEN_%22%5c456DEF";
const SESSION_PERCENT_UPPER: &str = "SYNTHETIC_SESSION_TOKEN_%22%5CABC123XYZ";
const SESSION_PERCENT_LOWER: &str = "SYNTHETIC_SESSION_TOKEN_%22%5cABC123XYZ";
const GH_ENTERPRISE_PERCENT_UPPER: &str = "SYNTHETIC_GH_ENTERPRISE_TOKEN%2F%22%5CEND";
const GH_ENTERPRISE_PERCENT_LOWER: &str = "SYNTHETIC_GH_ENTERPRISE_TOKEN%2f%22%5cEND";
const GITHUB_ENTERPRISE_PERCENT_UPPER: &str = "SYNTHETIC_GITHUB_ENTERPRISE_TOKEN%2F%22%5CEND";
const GITHUB_ENTERPRISE_PERCENT_LOWER: &str = "SYNTHETIC_GITHUB_ENTERPRISE_TOKEN%2f%22%5cEND";
const CREDENTIAL_FORMS: [(&str, &str, &str, &str); 5] = [
    (
        GH_SECRET,
        GH_JSON_ESCAPED,
        GH_PERCENT_UPPER,
        GH_PERCENT_LOWER,
    ),
    (
        GITHUB_SECRET,
        GITHUB_JSON_ESCAPED,
        GITHUB_PERCENT_UPPER,
        GITHUB_PERCENT_LOWER,
    ),
    (
        SESSION_SECRET,
        SESSION_JSON_ESCAPED,
        SESSION_PERCENT_UPPER,
        SESSION_PERCENT_LOWER,
    ),
    (
        GH_ENTERPRISE_SECRET,
        GH_ENTERPRISE_JSON_ESCAPED,
        GH_ENTERPRISE_PERCENT_UPPER,
        GH_ENTERPRISE_PERCENT_LOWER,
    ),
    (
        GITHUB_ENTERPRISE_SECRET,
        GITHUB_ENTERPRISE_JSON_ESCAPED,
        GITHUB_ENTERPRISE_PERCENT_UPPER,
        GITHUB_ENTERPRISE_PERCENT_LOWER,
    ),
];

struct Harness {
    client: RunningService<RoleClient, ()>,
    workspace: TempDir,
    root: PathBuf,
    log: PathBuf,
}

impl Harness {
    async fn start(write: bool, timeout: u64) -> Self {
        let workspace = TempDir::new().unwrap();
        let root = workspace.path().join("uploads");
        let bin = workspace.path().join("bin");
        for directory in [
            root.clone(),
            bin.clone(),
            workspace.path().join("home"),
            workspace.path().join("xdg-config"),
            workspace.path().join("xdg-cache"),
            workspace.path().join("xdg-data"),
            workspace.path().join("xdg-state"),
            workspace.path().join("gh-config"),
        ] {
            std::fs::create_dir(directory).unwrap();
        }
        std::fs::write(root.join("screen #1.PNG"), b"image fixture").unwrap();
        std::fs::write(root.join("recording.webm"), b"video fixture").unwrap();
        let gh = bin.join("gh");
        // This fake models the documented native CLI's partial-write behavior.
        // It reads every staged file during the fixture child command and records
        // literal arguments, allowing tests to inspect staging and cleanup.
        std::fs::write(&gh, r#"#!/bin/sh
mode=$(cat "$FAKE_MODE")
printf 'CALL\n' >> "$FAKE_LOG"
attach=false
staged_paths=
for arg in "$@"; do
  printf 'ARG=%s\n' "$arg" >> "$FAKE_LOG"
  if [ "$attach" = true ]; then
    staged="$arg"
    staged_paths="${staged_paths}${staged_paths:+|}$arg"
    test -f "$arg" || exit 91
    printf 'STAGED=%s\n' "$arg" >> "$FAKE_LOG"
    printf 'BYTES=' >> "$FAKE_LOG"
    cat "$arg" >> "$FAKE_LOG"
    printf '\n' >> "$FAKE_LOG"
    attach=false
  fi
  if [ "$arg" = '--attach' ]; then attach=true; fi
done
emit_diagnostics() {
  printf 'CREDENTIALS-RAW=%s|%s|%s|%s|%s\n' "$GH_TOKEN" "$GITHUB_TOKEN" "$GH_SESSION_TOKEN" "$GH_ENTERPRISE_TOKEN" "$GITHUB_ENTERPRISE_TOKEN"
  printf 'CREDENTIALS-JSON=%s|%s|%s|%s|%s\n' "$GH_TOKEN_JSON_ESCAPED" "$GITHUB_TOKEN_JSON_ESCAPED" "$GH_SESSION_TOKEN_JSON_ESCAPED" "$GH_ENTERPRISE_TOKEN_JSON_ESCAPED" "$GITHUB_ENTERPRISE_TOKEN_JSON_ESCAPED"
  printf 'CREDENTIALS-PERCENT-UPPER=%s|%s|%s|%s|%s\n' "$GH_TOKEN_PERCENT_UPPER" "$GITHUB_TOKEN_PERCENT_UPPER" "$GH_SESSION_TOKEN_PERCENT_UPPER" "$GH_ENTERPRISE_TOKEN_PERCENT_UPPER" "$GITHUB_ENTERPRISE_TOKEN_PERCENT_UPPER"
  printf 'CREDENTIALS-PERCENT-LOWER=%s|%s|%s|%s|%s\n' "$GH_TOKEN_PERCENT_LOWER" "$GITHUB_TOKEN_PERCENT_LOWER" "$GH_SESSION_TOKEN_PERCENT_LOWER" "$GH_ENTERPRISE_TOKEN_PERCENT_LOWER" "$GITHUB_ENTERPRISE_TOKEN_PERCENT_LOWER"
  printf 'STAGED-PATHS=%s\n' "$staged_paths"
  printf 'STAGED-PARENT=%s\n' "${staged%/*}"
}
if [ "$mode" = success ]; then
  printf 'SUCCESS-STDOUT-BEGIN\n'
  emit_diagnostics
  printf 'SUCCESS-STDOUT-END\n'
  printf 'SUCCESS-STDERR-BEGIN\n' >&2
  emit_diagnostics >&2
  printf 'SUCCESS-STDERR-END\n' >&2
fi
case "$mode" in
  stderr)
    printf 'https://SYNTHETIC_HOST.INVALID/SYNTHETIC_OWNER/SYNTHETIC_REPO/issues/42\n'
    printf 'stdout credentials=%s|%s|%s|%s|%s\n' "$GH_TOKEN" "$GITHUB_TOKEN" "$GH_SESSION_TOKEN" "$GH_ENTERPRISE_TOKEN" "$GITHUB_ENTERPRISE_TOKEN"
    printf 'stdout encoded ghe=%s json=%s\n' "$GH_ENTERPRISE_TOKEN_PERCENT_UPPER" "$GITHUB_ENTERPRISE_TOKEN_JSON_ESCAPED"
    printf 'upload failed token=%s other=%s session=%s ghe=%s github_ghe=%s path=%s parent=%s\n' "$GH_TOKEN" "$GITHUB_TOKEN" "$GH_SESSION_TOKEN" "$GH_ENTERPRISE_TOKEN" "$GITHUB_ENTERPRISE_TOKEN" "$staged" "${staged%/*}" >&2
    printf 'encoded ghe=%s json=%s\n' "$GH_ENTERPRISE_TOKEN_PERCENT_UPPER" "$GITHUB_ENTERPRISE_TOKEN_JSON_ESCAPED" >&2
    for arg in "$@"; do printf 'arg=%s\n' "$arg" >&2; done
    printf 'control\001 line\n' >&2
    awk 'BEGIN{for(i=0;i<3000;i++)printf "A"}' >&2
    exit 1 ;;
  stdout) printf 'stdout fallback: policy denied\n'; exit 1 ;;
  empty) exit 1 ;;
  timeout) exec sleep 5 ;;
  overflow) awk 'BEGIN{for(i=0;i<70000;i++)printf "A"}'; exit 0 ;;
esac
printf 'https://SYNTHETIC_HOST.INVALID/SYNTHETIC_OWNER/SYNTHETIC_REPO/pull/42\n'
"#).unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mode = workspace.path().join("mode");
        let log = workspace.path().join("log");
        std::fs::write(&mode, "success").unwrap();
        let command =
            tokio::process::Command::new(env!("CARGO_BIN_EXE_github-mcp")).configure(|cmd| {
                cmd.env_clear()
                    .args([
                        "--allow-repo",
                        "owner/repo",
                        "--allow-repo",
                        "ghe.example/owner/repo",
                    ])
                    .arg("--upload-root")
                    .arg(&root)
                    .arg("--timeout-seconds")
                    .arg(timeout.to_string())
                    .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
                    .env("HOME", workspace.path().join("home"))
                    .env("XDG_CONFIG_HOME", workspace.path().join("xdg-config"))
                    .env("XDG_CACHE_HOME", workspace.path().join("xdg-cache"))
                    .env("XDG_DATA_HOME", workspace.path().join("xdg-data"))
                    .env("XDG_STATE_HOME", workspace.path().join("xdg-state"))
                    .env("GH_CONFIG_DIR", workspace.path().join("gh-config"))
                    .env("TMPDIR", workspace.path())
                    .env("FAKE_MODE", &mode)
                    .env("FAKE_LOG", &log)
                    .env("GH_TOKEN", GH_SECRET)
                    .env("GITHUB_TOKEN", GITHUB_SECRET)
                    .env("GH_SESSION_TOKEN", SESSION_SECRET)
                    .env("GH_ENTERPRISE_TOKEN", GH_ENTERPRISE_SECRET)
                    .env("GITHUB_ENTERPRISE_TOKEN", GITHUB_ENTERPRISE_SECRET)
                    .env("GH_TOKEN_JSON_ESCAPED", GH_JSON_ESCAPED)
                    .env("GITHUB_TOKEN_JSON_ESCAPED", GITHUB_JSON_ESCAPED)
                    .env("GH_SESSION_TOKEN_JSON_ESCAPED", SESSION_JSON_ESCAPED)
                    .env(
                        "GH_ENTERPRISE_TOKEN_JSON_ESCAPED",
                        GH_ENTERPRISE_JSON_ESCAPED,
                    )
                    .env(
                        "GITHUB_ENTERPRISE_TOKEN_JSON_ESCAPED",
                        GITHUB_ENTERPRISE_JSON_ESCAPED,
                    )
                    .env("GH_TOKEN_PERCENT_UPPER", GH_PERCENT_UPPER)
                    .env("GH_TOKEN_PERCENT_LOWER", GH_PERCENT_LOWER)
                    .env("GITHUB_TOKEN_PERCENT_UPPER", GITHUB_PERCENT_UPPER)
                    .env("GITHUB_TOKEN_PERCENT_LOWER", GITHUB_PERCENT_LOWER)
                    .env("GH_SESSION_TOKEN_PERCENT_UPPER", SESSION_PERCENT_UPPER)
                    .env("GH_SESSION_TOKEN_PERCENT_LOWER", SESSION_PERCENT_LOWER)
                    .env(
                        "GH_ENTERPRISE_TOKEN_PERCENT_UPPER",
                        GH_ENTERPRISE_PERCENT_UPPER,
                    )
                    .env(
                        "GH_ENTERPRISE_TOKEN_PERCENT_LOWER",
                        GH_ENTERPRISE_PERCENT_LOWER,
                    )
                    .env(
                        "GITHUB_ENTERPRISE_TOKEN_PERCENT_UPPER",
                        GITHUB_ENTERPRISE_PERCENT_UPPER,
                    )
                    .env(
                        "GITHUB_ENTERPRISE_TOKEN_PERCENT_LOWER",
                        GITHUB_ENTERPRISE_PERCENT_LOWER,
                    )
                    // An ambient repo must not redirect authorized writes.
                    .env("GH_REPO", "SYNTHETIC_OWNER/SYNTHETIC_REPO")
                    .env("GH_HOST", "SYNTHETIC_HOST.INVALID")
                    .current_dir(workspace.path());
                if write {
                    cmd.arg("--write");
                }
            });
        let transport = TokioChildProcess::new(command).unwrap();
        let client = tokio::time::timeout(TIMEOUT, ().serve(transport))
            .await
            .unwrap()
            .unwrap();
        Self {
            client,
            workspace,
            root,
            log,
        }
    }

    fn mode(&self, mode: &str) {
        std::fs::write(self.workspace.path().join("mode"), mode).unwrap();
    }

    fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    async fn call(&self, tool: &str, overrides: Value) -> CmdResult {
        let mut arguments = json!({
            "repo": "owner/repo", "title": "literal title", "body": "literal body", "head": "topic",
            "attachments": ["screen #1.PNG", "recording.webm"],
        });
        arguments
            .as_object_mut()
            .unwrap()
            .extend(overrides.as_object().unwrap().clone());
        let action = if tool == "edit" { "edit" } else { "create" };
        let command = if tool == "issue" { "issue" } else { "pr" };
        let mut args = vec![json!(action)];
        if action == "edit" {
            args.push(json!(42.to_string()));
        } else {
            args.extend([json!("--title"), arguments["title"].clone()]);
        }
        args.extend([json!("--body"), arguments["body"].clone()]);
        if command == "pr" && action == "create" {
            for flag in ["base", "head"] {
                if let Some(value) = arguments.get(flag) {
                    args.extend([json!(format!("--{flag}")), value.clone()]);
                }
            }
            if arguments["draft"] == true {
                args.push(json!("--draft"));
            }
        }
        let mut native = json!({"command":command, "args":args, "repo":arguments["repo"], "attachments":arguments["attachments"]});
        if let Some(cwd) = arguments.get("cwd") {
            native["cwd"] = cwd.clone();
        }
        let request = CallToolRequestParams::new("gh_command")
            .with_arguments(native.as_object().unwrap().clone());
        let handle = self
            .client
            .peer()
            .send_cancellable_request(
                ClientRequest::CallToolRequest(CallToolRequest::new(request)),
                Default::default(),
            )
            .await
            .unwrap();
        match tokio::time::timeout(TIMEOUT, handle.await_response())
            .await
            .unwrap()
            .unwrap()
        {
            ServerResult::CallToolResult(result) => {
                command_response::decode_text(&result.content[0].as_text().unwrap().text).unwrap()
            }
            other => panic!("unexpected MCP response: {other:?}"),
        }
    }

    async fn close(mut self) {
        tokio::time::timeout(TIMEOUT, self.client.close())
            .await
            .unwrap()
            .unwrap();
    }
}

const TOOLS: [&str; 3] = ["issue", "pr", "edit"];

fn staged_paths(log: &str) -> Vec<&Path> {
    log.lines()
        .filter_map(|line| line.strip_prefix("STAGED="))
        .map(Path::new)
        .collect()
}

fn assert_success_result_is_sanitized(
    result: &CmdResult,
    log: &str,
    workspace: &Path,
    upload_root: &Path,
) {
    let stdout = result.output.join("\n");
    let stderr = result.stderr.join("\n");
    let error = result.error.as_deref().unwrap_or_default();
    let serialized = serde_json::to_string(result).unwrap();
    let five_redacted = "[REDACTED]|[REDACTED]|[REDACTED]|[REDACTED]|[REDACTED]";
    for (stream, output, start, end) in [
        (
            "stdout",
            stdout.as_str(),
            "SUCCESS-STDOUT-BEGIN",
            "SUCCESS-STDOUT-END",
        ),
        (
            "stderr",
            stderr.as_str(),
            "SUCCESS-STDERR-BEGIN",
            "SUCCESS-STDERR-END",
        ),
    ] {
        for marker in [
            start,
            "CREDENTIALS-RAW=",
            "CREDENTIALS-JSON=",
            "CREDENTIALS-PERCENT-UPPER=",
            "CREDENTIALS-PERCENT-LOWER=",
            "STAGED-PATHS=",
            "STAGED-PARENT=",
            end,
        ] {
            assert!(
                output.contains(marker),
                "{stream} lost non-sensitive diagnostic marker {marker}: {output}"
            );
        }
        for marker in [
            format!("CREDENTIALS-RAW={five_redacted}"),
            format!("CREDENTIALS-JSON={five_redacted}"),
            format!("CREDENTIALS-PERCENT-UPPER={five_redacted}"),
            format!("CREDENTIALS-PERCENT-LOWER={five_redacted}"),
            "STAGED-PATHS=[REDACTED]|[REDACTED]".to_owned(),
            "STAGED-PARENT=[REDACTED]".to_owned(),
        ] {
            assert!(
                output.contains(&marker),
                "{stream} did not retain marker with all private values redacted: {output}"
            );
        }
    }

    for (raw, json, upper, lower) in CREDENTIAL_FORMS {
        for representation in [raw, json, upper, lower] {
            for output in [&stdout, &stderr, error, &serialized] {
                assert!(
                    !output.contains(representation),
                    "successful attachment output exposed {representation:?}: {output}"
                );
            }
        }
    }

    for path in staged_paths(log) {
        let display = path.to_str().unwrap();
        let parent = path.parent().unwrap().to_str().unwrap();
        for output in [&stdout, &stderr, error, &serialized] {
            assert!(!output.contains(display), "staged path leaked: {output}");
            assert!(
                !output.contains(parent),
                "staging directory leaked: {output}"
            );
        }
    }
    for private_path in [workspace, upload_root] {
        let display = private_path.to_str().unwrap();
        for output in [&stdout, &stderr, error, &serialized] {
            assert!(!output.contains(display), "private path leaked: {output}");
        }
    }
}

// Requirement: (GHMCP-006) | specs/github-mcp/spec.md#requirement-ghmcp-006-attachment-confinement-limits-and-upload-validation
// Confined files are staged for native gh writes.
// Scenario: (GHMCP-006-a) | specs/github-mcp/spec.md#scenario-valid-attachments-are-staged-and-uploaded
// All three supported attachment actions use native flags and literal body arguments.
// Requirement: (GHMCP-002) | specs/github-mcp/spec.md#requirement-ghmcp-002-write-operations-require-write-and-an-exact-allow-listed-repository
// Native writes retain exact repository authorization.
// Scenario: (GHMCP-002-b) | specs/github-mcp/spec.md#scenario-write-to-a-matching-repository-runs-with-an-explicit-repo
// All three commands receive the explicit authorized repository despite ambient GH_REPO/GH_HOST.
// Scenario: (GHMCP-002-d) | specs/github-mcp/spec.md#scenario-hostless-request-repos-default-to-github-com
// Hostless request repositories authorize against github.com.
// Requirement: (GHMCP-003) | specs/github-mcp/spec.md#requirement-ghmcp-003-literal-pr-create-and-description-update-arguments
// Native attachments preserve ordinary PR arguments and literal body passing.
// Scenario: (GHMCP-003-a) | specs/github-mcp/spec.md#scenario-pr-creation-passes-title-and-body-literally
// Shell characters and newlines remain literal body data.
// Scenario: (GHMCP-003-b) | specs/github-mcp/spec.md#scenario-draft-flag-is-passed-when-requested
// Draft creation retains its explicit flag.
// Scenario: (GHMCP-003-c) | specs/github-mcp/spec.md#scenario-description-update-uses-the-literal-body-form
// Editing retains the numbered PR and literal replacement body form.
// Requirement: (CMD-012) | specs/cmd/spec.md#requirement-cmd-012-sensitive-attachment-diagnostics
// Private attachment output is not exposed as a transcript.
// Scenario: (CMD-012-i) | specs/cmd/spec.md#scenario-attachment-diagnostics-remain-sanitized
// Successful attachment writes have no retained-run handle.
// Proves: Native write commands receive private staged image/video bytes and their ordinary authorized arguments, while successful native stdout/stderr redact all five synthetic credentials in raw, JSON-escaped and percent-encoded forms plus private staging paths.
// Flow: Start the real stdio server with a fake gh that emits sensitive-looking success diagnostics and safe markers, inspect tool schemas, call all three writes, assert redaction and retained markers alongside argv/staging cleanup, verify an attachment-free write, then close.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_attachments_on_all_writes_and_agent_discovery() {
    let h = Harness::start(true, 10).await;
    let tools = h
        .client
        .peer()
        .list_tools(Default::default())
        .await
        .unwrap();
    assert_eq!(tools.tools.len(), 2);
    assert!(tools.tools.iter().any(|tool| tool.name == "pr_merge_watch"));
    {
        let name = "gh_command";
        let tool = tools.tools.iter().find(|tool| tool.name == name).unwrap();
        let description = tool.description.as_deref().unwrap();
        assert!(description.contains("gh --attach"));
        assert!(!description.contains("gh-image"));
        assert!(description.contains("retrying"));
        let schema = serde_json::to_string(&tool.input_schema).unwrap();
        assert!(schema.contains("--upload-root") && schema.contains("2.99.0+"));
        assert!(schema.contains("repository write access") && schema.contains("PATH#alt-text"));
    }
    let body = "--literal; $(do-not-run)\nbody with spaces";
    for tool in TOOLS {
        let result = h
            .call(
                tool,
                json!({"body": body, "base": "main", "head": "topic", "draft": true}),
            )
            .await;
        assert!(result.is_success(), "{tool}: {result:?}");
        assert!(
            result
                .output
                .join("\n")
                .contains("https://SYNTHETIC_HOST.INVALID/SYNTHETIC_OWNER/SYNTHETIC_REPO/pull/42")
        );
        let log = h.log();
        assert_success_result_is_sanitized(&result, &log, h.workspace.path(), &h.root);
        assert!(log.contains(&format!("ARG=--body\nARG={body}\n")), "{log}");
        let paths = staged_paths(&log);
        assert_eq!(
            paths.len(),
            (TOOLS.iter().position(|name| *name == tool).unwrap() + 1) * 2
        );
        for path in paths {
            assert!(!path.starts_with(&h.root), "gh must only see staged paths");
            assert!(
                !path.exists(),
                "staging must be cleaned after the command: {path:?}"
            );
        }
    }
    let log = h.log();
    assert_eq!(log.matches("ARG=--attach\n").count(), 6);
    assert_eq!(
        log.matches("ARG=--repo\nARG=github.com/owner/repo\n")
            .count(),
        3
    );
    assert_eq!(log.matches("BYTES=image fixture\n").count(), 3);
    assert_eq!(log.matches("BYTES=video fixture\n").count(), 3);
    assert!(log.contains("ARG=issue\nARG=create\n"));
    assert_eq!(log.matches("ARG=--title\nARG=literal title\n").count(), 2);
    assert!(!log.contains("ARG=--label\nARG=draft\n"));
    assert!(log.contains("ARG=pr\nARG=create\n"));
    assert!(log.contains("ARG=--base\nARG=main\nARG=--head\nARG=topic\nARG=--draft\n"));
    assert!(log.contains("ARG=pr\nARG=edit\nARG=42\n"));
    assert!(!log.contains("ARG=image\n"));
    let result = h.call("pr", json!({"attachments": [], "body": ""})).await;
    assert!(
        result.is_success(),
        "attachment-free writes remain supported: {result:?}"
    );
    assert_eq!(h.log().matches("ARG=--attach\n").count(), 6);
    h.close().await;
}

// Requirement: (GHMCP-006) | specs/github-mcp/spec.md#requirement-ghmcp-006-attachment-confinement-limits-and-upload-validation
// Invalid inputs fail before any external write.
// Scenario: (GHMCP-006-b) | specs/github-mcp/spec.md#scenario-traversal-absolute-and-symlinked-paths-are-rejected
// Traversal, absolute paths, and symlink components cannot escape the upload root.
// Scenario: (GHMCP-006-c) | specs/github-mcp/spec.md#scenario-unsupported-or-oversized-attachments-are-rejected
// Type, count, regular-file, per-file, and aggregate limits are enforced.
// Scenario: (GHMCP-006-d) | specs/github-mcp/spec.md#scenario-enterprise-repositories-cannot-use-attachments
// Unsupported enterprise uploads are blocked before gh runs.
// Requirement: (GHMCP-002) | specs/github-mcp/spec.md#requirement-ghmcp-002-write-operations-require-write-and-an-exact-allow-listed-repository
// Write mode and repository authorization remain mandatory before native uploads.
// Scenario: (GHMCP-002-a) | specs/github-mcp/spec.md#scenario-write-without-write-is-blocked
// All three attachment actions reject read-only servers without invoking gh.
// Scenario: (GHMCP-002-c) | specs/github-mcp/spec.md#scenario-write-outside-the-allow-list-is-blocked
// An unauthorized request repository never reaches gh.
// Proves: Attachment validation and write/repository authorization happen before gh.
// Flow: Start stdio, construct invalid files and symlinks, assert rejected calls cause no writes, perform valid writes, then verify read-only rejection and close both servers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejects_unsafe_attachments_before_write() {
    let h = Harness::start(true, 10).await;
    std::fs::write(h.workspace.path().join("outside.png"), b"outside fixture").unwrap();
    std::fs::write(h.root.join("unsupported.svg"), b"unsupported fixture").unwrap();
    symlink(h.root.join("recording.webm"), h.root.join("link.webm")).unwrap();
    symlink(&h.root, h.root.join("linked-dir")).unwrap();
    std::fs::create_dir(h.root.join("directory.png")).unwrap();
    for (name, length) in [
        ("huge.mp4", 25 * 1024 * 1024 + 1),
        ("full.mp4", 25 * 1024 * 1024),
    ] {
        std::fs::File::create(h.root.join(name))
            .unwrap()
            .set_len(length)
            .unwrap();
    }
    let cases = vec![
        json!({"attachments": ["../outside.png"]}),
        json!({"attachments": [h.root.join("recording.webm")]}),
        json!({"attachments": ["link.webm"]}),
        json!({"attachments": ["linked-dir/recording.webm"]}),
        json!({"attachments": ["missing.png"]}),
        json!({"attachments": ["directory.png"]}),
        json!({"attachments": ["unsupported.svg"]}),
        json!({"attachments": ["recording.webm#alt text"]}),
        json!({"attachments": ["huge.mp4"]}),
        json!({"attachments": ["full.mp4", "full.mp4", "recording.webm"]}),
        json!({"attachments": vec!["recording.webm"; 6]}),
        json!({"repo": "ghe.example/owner/repo"}),
        json!({"repo": "SYNTHETIC_OWNER/SYNTHETIC_REPO"}),
        json!({"cwd": h.root.join("missing-cwd")}),
    ];
    for case in cases {
        let result = h.call("issue", case.clone()).await;
        assert!(!result.is_success(), "must reject {case}: {result:?}");
        let expected = match case["attachments"][0].as_str() {
            Some("../outside.png") => Some("traversal"),
            Some("unsupported.svg") => Some("unsupported attachment extension"),
            Some("huge.mp4") => Some("per-file limit"),
            Some("full.mp4") => Some("aggregate limit"),
            _ if case["repo"] == "ghe.example/owner/repo" => Some("attachments require github.com"),
            _ => None,
        };
        if let Some(expected) = expected {
            assert!(
                result.error.as_deref().unwrap().contains(expected),
                "{case}: {result:?}"
            );
        }
        assert!(h.log().is_empty(), "no gh on rejection: {}", h.log());
    }
    assert!(h.call("issue", json!({})).await.is_success());
    assert!(h.call("issue", json!({})).await.is_success());
    assert_eq!(h.log().matches("CALL\n").count(), 2);
    h.close().await;
    let h = Harness::start(false, 10).await;
    for tool in TOOLS {
        assert!(!h.call(tool, json!({})).await.is_success());
    }
    assert!(h.log().is_empty());
    h.close().await;
}

// Requirement: (GHMCP-006) | specs/github-mcp/spec.md#requirement-ghmcp-006-attachment-confinement-limits-and-upload-validation
// Native failures can follow successful writes and must not leak secrets.
// Scenario: (GHMCP-006-f) | specs/github-mcp/spec.md#scenario-native-attachment-failures-surface-sanitized-diagnostics-and-partial-write-guidance
// Failure diagnostics are bounded and redacted, retain the returned URL, and warn against blind retry.
// Requirement: (CMD-012) | specs/cmd/spec.md#requirement-cmd-012-sensitive-attachment-diagnostics
// Private attachment output is not exposed as a transcript.
// Scenario: (CMD-012-i) | specs/cmd/spec.md#scenario-attachment-diagnostics-remain-sanitized
// Failed attachment writes have no raw transcript handle.
// Proves: Native attachment failures report uncertain mutation with bounded diagnostics and stdout fallback while redacting all five synthetic token sources and their JSON-/percent-encoded forms.
// Flow: Start stdio with five synthetic public/Enterprise credentials, emit raw and encoded forms on both native output streams during partial failures on all actions, verify returned output/error secrecy and staged cleanup, then exercise empty/stdout-only failures and close.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reports_partial_writes_and_sanitizes_native_failures() {
    let h = Harness::start(true, 10).await;
    h.mode("stderr");
    for tool in TOOLS {
        let result = h.call(tool, json!({})).await;
        assert!(!result.is_success(), "{tool}: {result:?}");
        let error = result.error.as_deref().unwrap();
        assert!(error.contains("upload failed token=[REDACTED]"), "{error}");
        assert!(
            error.contains("may already have been created or updated")
                && error.contains("do not retry blindly")
        );
        let detail = error
            .split_once(" failed: ")
            .unwrap()
            .1
            .split("; The issue")
            .next()
            .unwrap();
        assert!(error.contains("--repo github.com/owner/repo"));
        assert!(detail.len() <= 1024 && !detail.chars().any(char::is_control));
        assert!(
            result.output.join("\n").contains(
                "https://SYNTHETIC_HOST.INVALID/SYNTHETIC_OWNER/SYNTHETIC_REPO/issues/42"
            )
        );
        let stdout = result.output.join("\n");
        let stderr = result.stderr.join("\n");
        let error = result.error.as_deref().unwrap_or_default();
        let serialized = serde_json::to_string(&result).unwrap();
        for secret in [
            GH_SECRET,
            GITHUB_SECRET,
            SESSION_SECRET,
            GH_ENTERPRISE_SECRET,
            GITHUB_ENTERPRISE_SECRET,
        ] {
            for output in [&stdout, &stderr, error, &serialized] {
                assert!(!output.contains(secret), "credential leaked: {output}");
            }
        }
        for (_, json, upper, lower) in CREDENTIAL_FORMS {
            for representation in [json, upper, lower] {
                for output in [&stdout, &stderr, error, &serialized] {
                    assert!(
                        !output.contains(representation),
                        "credential leaked: {output}"
                    );
                }
            }
        }
        let encoded_github_enterprise = serde_json::to_string(GITHUB_ENTERPRISE_SECRET).unwrap();
        let encoded_github_enterprise =
            &encoded_github_enterprise[1..encoded_github_enterprise.len() - 1];
        for output in [&stdout, &stderr, error, &serialized] {
            assert!(!output.contains("SYNTHETIC_GH_ENTERPRISE_TOKEN%2F%22%5CEND"));
            assert!(!output.contains("SYNTHETIC_GH_ENTERPRISE_TOKEN%2f%22%5cEND"));
            assert!(!output.contains(encoded_github_enterprise));
        }
        for path in staged_paths(&h.log()) {
            assert!(!serialized.contains(path.to_str().unwrap()));
            assert!(!serialized.contains(path.parent().unwrap().to_str().unwrap()));
            assert!(!path.exists());
        }
    }
    assert_eq!(h.log().matches("CALL\n").count(), 3);
    h.mode("stdout");
    let result = h.call("pr", json!({})).await;
    assert!(
        result
            .error
            .unwrap()
            .contains("stdout fallback: policy denied")
    );
    h.mode("empty");
    let result = h.call("edit", json!({})).await;
    assert!(result.error.unwrap().contains("no diagnostic output"));
    assert_eq!(h.log().matches("CALL\n").count(), 5, "no automatic retries");
    h.close().await;
}

// Requirement: (GHMCP-006) | specs/github-mcp/spec.md#requirement-ghmcp-006-attachment-confinement-limits-and-upload-validation
// Uncertain native writes fail closed without automatic retry.
// Scenario: (GHMCP-006-e) | specs/github-mcp/spec.md#scenario-native-command-timeouts-and-output-overflow-report-uncertain-writes
// Timeouts and output overflow warn of possible mutation.
// Requirement: (CMD-001) | specs/cmd/spec.md#requirement-cmd-001-bounded-timeout-parser
// A valid one-second timeout configures the native-command deadline.
// Scenario: (CMD-001-a) | specs/cmd/spec.md#scenario-valid-timeout-values-are-accepted
// The configured deadline expires during a blocked native call.
// Proves: Bounded native execution honors the configured one-second deadline and does not treat timeout or overflowing output as reliable success.
// Flow: Start stdio with a one-second timeout, simulate timeout and overflow, assert the timeout diagnostic, each failure kind, and exactly one invocation per mode, verify warnings and staged cleanup, then close.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uncertain_execution_is_bounded() {
    let h = Harness::start(true, 1).await;
    for mode in ["timeout", "overflow"] {
        let before = h.log().matches("CALL\n").count();
        h.mode(mode);
        let result = h.call("issue", json!({})).await;
        assert!(!result.is_success(), "{mode}: {result:?}");
        assert!(
            result
                .error
                .as_deref()
                .unwrap()
                .contains("Inspect GitHub before retrying"),
            "{mode}: {result:?}"
        );
        assert_eq!(
            h.log().matches("CALL\n").count() - before,
            1,
            "{mode} must invoke gh exactly once: {result:?}; log: {}",
            h.log()
        );
        let expected = if mode == "timeout" {
            "timed out"
        } else {
            "64 KiB"
        };
        assert!(
            result.error.as_deref().unwrap().contains(expected),
            "{mode} must exercise its intended failure, not another error: {result:?}"
        );
        for path in staged_paths(&h.log()) {
            assert!(!path.exists());
        }
    }
    assert_eq!(h.log().matches("CALL\n").count(), 2);
    h.close().await;
}
