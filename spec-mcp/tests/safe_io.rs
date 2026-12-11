#[path = "../../cmd-mcp/tests/support/git_fixture.rs"]
mod git_fixture;
#[path = "../../cmd-mcp/tests/support/cli_response.rs"]
mod structured_response;

use rmcp::{
    model::{CallToolRequest, CallToolRequestParams, ClientRequest},
    service::ServiceExt,
    transport::TokioChildProcess,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    error::Error,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    thread,
    time::Duration,
};
use tempfile::TempDir;

#[path = "support/stdio.rs"]
mod stdio;
use stdio::{Client, TestResult, call, companion_path, spawn};

const MARKER: &str = "This repository uses the `spec-mcp` specification workflow. For repository-changing work, use `spec-mcp` to discover and follow the applicable specification workflow.";
const SPEC: &str = r#"# demo Specification

## Purpose

The demo capability reports readiness.

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->

## Capability overview

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->

## Requirements

### Requirement: DEMO-001 Readiness

The service SHALL report readiness.

#### Scenario: (DEMO-001-a) Ready response
- **WHEN** a client requests readiness
- **THEN** the service returns ready
- **Implementation:** none
- **Tests:** none
"#;
const EVIDENCE: &str = "// Requirement: (DEMO-001) | specs/demo/spec.md#requirement-demo-001-readiness\n// Readiness is observable through the test boundary.\n// Scenario: (DEMO-001-a) | specs/demo/spec.md#scenario-ready-response\n// The client observes a ready response.\n// Proves: the response is available through the production-facing test boundary.\n// Flow: invoke the readiness boundary, assert the result, stop the fixture.\n#[test]\nfn readiness() {}\n";
const ROADMAP_START: &str = "<!-- SPEC-MCP:ROADMAP-TABLE:START -->";
const ROADMAP_END: &str = "<!-- SPEC-MCP:ROADMAP-TABLE:END -->";
const ATOMIC_TEMP_DIRECTORY: &str = ".nested.spec-mcp-123e4567-e89b-12d3-a456-426614174000.tmp";
const ATOMIC_TEMP_FILE: &str = ".spec.md.spec-mcp-123e4567-e89b-12d3-a456-426614174000.tmp";

fn fixture(root: &Path) -> std::io::Result<()> {
    fs::create_dir_all(root.join("specs/demo"))?;
    fs::create_dir_all(root.join("demo/tests"))?;
    fs::write(root.join("AGENTS.md"), format!("{MARKER}\n"))?;
    fs::write(root.join("specs/demo/spec.md"), SPEC)?;
    fs::write(root.join("demo/tests/evidence.rs"), EVIDENCE)?;
    fs::write(
        root.join("specs/README.md"),
        "# stale overview\n\n## Custom notes\n\nPreserve this.\n",
    )
}

#[cfg(unix)]
fn real_git_executable() -> Result<PathBuf, Box<dyn Error>> {
    let path = std::env::var_os("PATH").ok_or("PATH is not set")?;
    for directory in std::env::split_paths(&path) {
        let candidate = directory.join("git");
        if candidate.is_file() {
            return Ok(candidate.canonicalize()?);
        }
    }
    Err("git executable is not on PATH".into())
}

#[cfg(unix)]
fn write_git_wrapper(directory: &Path, script: &str) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    fs::create_dir_all(directory)?;
    let path = directory.join("git");
    fs::write(&path, script)?;
    let mut permissions = fs::metadata(&path)?.permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions)
}

#[cfg(unix)]
fn path_with_prefix(prefix: &Path) -> Result<std::ffi::OsString, Box<dyn Error>> {
    let inherited = std::env::var_os("PATH").ok_or("PATH is not set")?;
    let paths = std::iter::once(prefix.to_owned())
        .chain(std::env::split_paths(&inherited))
        .collect::<Vec<_>>();
    Ok(std::env::join_paths(paths)?)
}

#[cfg(unix)]
struct ReleaseGitGateOnDrop(PathBuf);

#[cfg(unix)]
impl Drop for ReleaseGitGateOnDrop {
    fn drop(&mut self) {
        let _ = fs::write(&self.0, b"release");
    }
}

#[cfg(unix)]
async fn wait_for_fixture_file(path: &Path) -> std::io::Result<()> {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !path.is_file() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .map_err(|error| {
        std::io::Error::other(format!(
            "timed out waiting for fixture marker {path:?}: {error}"
        ))
    })
}

async fn spawn_with_git_overrides(
    root: &Path,
    allowed_git_dir: &Path,
    home: &Path,
) -> Result<Client, Box<dyn Error>> {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_spec-mcp"));
    #[cfg(unix)]
    let git_bin = home.join("bin");
    #[cfg(unix)]
    let git_log = home.join("git-environment.log");
    #[cfg(unix)]
    {
        let script = r#"#!/bin/sh
{
  printf 'HOME=%s\n' "${HOME-<unset>}"
  printf 'XDG_CONFIG_HOME=%s\n' "${XDG_CONFIG_HOME-<unset>}"
  printf 'SPEC_MCP_UNRELATED_ENV=%s\n' "${SPEC_MCP_UNRELATED_ENV-<unset>}"
  printf 'GIT_DIR=%s\n' "${GIT_DIR-<unset>}"
  printf 'GIT_CONFIG_COUNT=%s\n' "${GIT_CONFIG_COUNT-<unset>}"
  printf 'GIT_CONFIG_KEY_0=%s\n' "${GIT_CONFIG_KEY_0-<unset>}"
  printf 'GIT_CONFIG_VALUE_0=%s\n' "${GIT_CONFIG_VALUE_0-<unset>}"
} >> "$SPEC_MCP_GIT_ENV_LOG"
exec "$SPEC_MCP_REAL_GIT" "$@"
"#;
        write_git_wrapper(&git_bin, script)?;
    }
    let git_env_names = if cfg!(windows) {
        (
            "gIt_DiR",
            "gIt_CoNfIg_CoUnT",
            "gIt_CoNfIg_KeY_0",
            "gIt_CoNfIg_VaLuE_0",
        )
    } else {
        (
            "GIT_DIR",
            "GIT_CONFIG_COUNT",
            "GIT_CONFIG_KEY_0",
            "GIT_CONFIG_VALUE_0",
        )
    };
    command
        .current_dir(root)
        .arg("--allow-repo")
        .arg("owner/repo")
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home)
        .env(git_env_names.0, allowed_git_dir)
        .env(git_env_names.1, "1")
        .env(git_env_names.2, "remote.origin.url")
        .env(git_env_names.3, "https://github.com/owner/repo.git");
    #[cfg(unix)]
    command
        .env(
            "PATH",
            companion_path::path_with_companion(
                env!("CARGO_BIN_EXE_spec-cli"),
                Some(path_with_prefix(&git_bin)?),
            ),
        )
        .env("SPEC_MCP_GIT_ENV_LOG", &git_log)
        .env("SPEC_MCP_REAL_GIT", real_git_executable()?)
        .env("SPEC_MCP_UNRELATED_ENV", "preserve-this-native-env");
    Ok(().serve(TokioChildProcess::new(command)?).await?)
}

fn issues_only(value: &Value) {
    assert!(
        value["issues"]
            .as_array()
            .is_some_and(|issues| !issues.is_empty()),
        "{value}"
    );
    assert_eq!(value.as_object().unwrap().len(), 1, "{value}");
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, path: &Path, entries: &mut BTreeMap<PathBuf, Vec<u8>>) {
        let metadata = fs::symlink_metadata(path).unwrap();
        let bytes = if metadata.file_type().is_symlink() {
            let mut value = b"symlink:".to_vec();
            value.extend_from_slice(fs::read_link(path).unwrap().as_os_str().as_encoded_bytes());
            value
        } else if metadata.is_file() {
            fs::read(path).unwrap()
        } else if metadata.is_dir() {
            Vec::new()
        } else {
            b"special".to_vec()
        };
        entries.insert(path.strip_prefix(root).unwrap().to_owned(), bytes);
        if metadata.is_dir() {
            for entry in fs::read_dir(path).unwrap() {
                walk(root, &entry.unwrap().path(), entries);
            }
        }
    }

    let mut entries = BTreeMap::new();
    walk(root, root, &mut entries);
    entries
}

fn generated_snapshot(root: &Path) -> std::io::Result<BTreeMap<String, Option<Vec<u8>>>> {
    ["specs/demo/spec.md", "specs/README.md", "specs/roadmap.md"]
        .into_iter()
        .map(|relative| {
            let path = root.join(relative);
            let value = match fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.file_type().is_symlink() => {
                    let mut bytes = b"symlink:".to_vec();
                    bytes.extend_from_slice(fs::read_link(path)?.as_os_str().as_encoded_bytes());
                    Some(bytes)
                }
                Ok(metadata) if metadata.is_file() => Some(fs::read(path)?),
                Ok(_) => Some(Vec::new()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(error),
            };
            Ok((relative.to_owned(), value))
        })
        .collect()
}

fn cli_output(root: &Path, command: &str) -> std::io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_spec-cli"))
        .arg(command)
        .arg("--cwd")
        .arg(root)
        .output()
}

fn parse_cli_output(output: &Output) -> Result<Value, Box<dyn Error>> {
    let stdout = String::from_utf8_lossy(&output.stdout);
    serde_yaml_ng::from_str(&stdout).map_err(|error| {
        format!(
            "spec-cli output was not structured YAML (status {}): {error}; stdout={stdout:?}; stderr={:?}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        )
        .into()
    })
}

fn git(root: &Path, args: &[&str]) -> std::io::Result<()> {
    let output = git_fixture::git_command(root).args(args).output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "git fixture command failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )))
    }
}

fn git_repository(root: &Path, origin: &str) -> std::io::Result<()> {
    git(root, &["init"])?;
    git(root, &["remote", "add", "origin", origin])
}

fn roadmap_with_description(description: &str) -> String {
    format!(
        "# Roadmap\n\n{ROADMAP_START}\n\n<a id=\"milestone-001-long\"></a>\n## MILESTONE-001 — Long\n\n<a id=\"task-milestone-001-task-001\"></a>\n- [ ] **TASK-001 — Large task**\n  - {description}\n  - Implements: [Readiness](demo/spec.md#requirement-demo-001-readiness)\n  - Blocked-by: None\n\n{ROADMAP_END}\n"
    )
}

#[cfg(unix)]
// Requirement: (SPEC-011) | specs/spec-mcp/spec.md#requirement-spec-011-safe-repository-filesystem-io
// Repository IO remains confined to the selected root and uses no-follow path traversal.
// Scenario: (SPEC-011-a) | specs/spec-mcp/spec.md#scenario-symlinked-paths-are-rejected-without-following
// Symlinked parent and leaf entries fail closed without modifying their external targets.
// Requirement: (SPEC-004) | specs/spec-mcp/spec.md#requirement-spec-004-overview-consistency-validation
// Invalid repository inputs prevent generated publication.
// Scenario: (SPEC-004-d) | specs/spec-mcp/spec.md#scenario-invalid-input-prevents-generated-writes
// Unsafe spec, evidence, overview, and roadmap paths leave generated files unchanged.
// Requirement: (SPEC-005) | specs/spec-mcp/spec.md#requirement-spec-005-mcp-listing-and-validation-tools
// Request cwd remains selected without escaping through repository content links.
// Scenario: (SPEC-005-h) | specs/spec-mcp/spec.md#scenario-request-cwd-selects-the-spec-repository
// Each request operates on its selected root and rejects linked content paths.
// Proves: production stdio validation and roadmap discovery reject symlinked parent/leaf paths without following or modifying external sentinels or generated repository files.
// Flow: build isolated valid repositories, replace specs/capability/source/overview/roadmap paths with external symlinks, call validate and roadmap discovery through stdio using request cwd, compare safe root/external snapshots, and close.
#[tokio::test]
async fn request_root_rejects_symlinked_repository_paths() -> TestResult {
    let server = TempDir::new()?;
    let mut client = spawn(server.path(), &[]).await?;
    let external_roadmap = roadmap_with_description("External roadmap.");
    for (case, relative, target_name, content) in [
        ("specs-parent", "specs", "specs", None),
        ("capability-parent", "specs/demo", "demo", None),
        ("capability-leaf", "specs/demo/spec.md", "spec.md", None),
        ("source-parent", "demo/tests", "tests", None),
        ("source-leaf", "demo/tests/evidence.rs", "evidence.rs", None),
        (
            "overview-leaf",
            "specs/README.md",
            "README.md",
            Some("# External overview\n"),
        ),
        (
            "roadmap-leaf",
            "specs/roadmap.md",
            "roadmap.md",
            Some(external_roadmap.as_str()),
        ),
    ] {
        let root = TempDir::new()?;
        let external = TempDir::new()?;
        fixture(root.path())?;
        let path = root.path().join(relative);
        let target = external.path().join(target_name);
        if let Some(content) = content {
            fs::write(&target, content)?;
            if path.exists() {
                fs::remove_file(&path)?;
            }
        } else {
            fs::rename(&path, &target)?;
        }
        std::os::unix::fs::symlink(target, path)?;

        let root_before = snapshot(root.path());
        let external_before = snapshot(external.path());
        let result = call(&client, "validate", json!({"cwd": root.path()})).await?;
        assert_eq!(result["valid"], false, "{case}: {result}");
        assert_eq!(result["repaired"], false, "{case}: {result}");
        assert_eq!(root_before, snapshot(root.path()), "{case}");
        assert_eq!(external_before, snapshot(external.path()), "{case}");

        if case == "roadmap-leaf" {
            issues_only(&call(&client, "list_milestones", json!({"cwd": root.path()})).await?);
            assert_eq!(external_before, snapshot(external.path()), "{case} listing");
        }
    }
    client.close().await?;
    Ok(())
}

#[cfg(unix)]
// Requirement: (SPEC-011) | specs/spec-mcp/spec.md#requirement-spec-011-safe-repository-filesystem-io
// Temporary-looking directories are still recursively inspected; only regular temp files are ignored.
// Scenario: (SPEC-011-f) | specs/spec-mcp/spec.md#scenario-temporary-looking-directories-remain-traversable
// Valid and invalid specs beneath a temp-shaped directory remain visible to discovery and validation.
// Requirement: (SPEC-011) | specs/spec-mcp/spec.md#requirement-spec-011-safe-repository-filesystem-io
// A temp-shaped symlink is rejected rather than skipped or followed.
// Scenario: (SPEC-011-a) | specs/spec-mcp/spec.md#scenario-symlinked-paths-are-rejected-without-following
// The symlink target and generated files remain unchanged.
// Requirement: (SPEC-004) | specs/spec-mcp/spec.md#requirement-spec-004-overview-consistency-validation
// Invalid specs under unusual directory names still prevent generated writes.
// Scenario: (SPEC-004-d) | specs/spec-mcp/spec.md#scenario-invalid-input-prevents-generated-writes
// A malformed nested capability is not hidden by its temporary-looking parent.
// Proves: production stdio discovery traverses temp-shaped real directories, reads nested direct evidence, ignores a temp-looking regular file containing valid spec text, reports invalid nested specs, and rejects temp-shaped symlinks without touching external targets.
// Flow: create a valid nested capability and linked evidence under a fixed temp-shaped directory, add valid spec text in regular temp files and assert the capability set, query and validate through request cwd, test a malformed nested spec, then replace the directory with a symlink and compare complete root/external snapshots.
#[tokio::test]
async fn temporary_named_directories_are_traversed_and_symlinks_rejected() -> TestResult {
    let server = TempDir::new()?;
    let mut client = spawn(server.path(), &[]).await?;

    let valid = TempDir::new()?;
    fixture(valid.path())?;
    let nested = valid.path().join("specs").join(ATOMIC_TEMP_DIRECTORY);
    fs::create_dir(&nested)?;
    let nested_spec = SPEC
        .replace("# demo Specification", "# nested Specification")
        .replace("DEMO-001", "NESTED-001");
    fs::write(nested.join("spec.md"), &nested_spec)?;
    let nested_tests = nested.join("tests");
    fs::create_dir(&nested_tests)?;
    let nested_target = format!("specs/{ATOMIC_TEMP_DIRECTORY}/spec.md");
    let nested_evidence = EVIDENCE
        .replace("DEMO-001", "NESTED-001")
        .replace("demo-001", "nested-001")
        .replace("specs/demo/spec.md", &nested_target);
    fs::write(nested_tests.join("evidence.rs"), nested_evidence)?;
    fs::write(
        valid
            .path()
            .join("specs/demo/.regular.spec-mcp-123e4567-e89b-12d3-a456-426614174000.tmp"),
        "not a spec input",
    )?;
    let ignored_temporary = valid.path().join("specs").join(ATOMIC_TEMP_FILE);
    fs::write(&ignored_temporary, SPEC)?;
    let listed = call(&client, "list_capabilities", json!({"cwd": valid.path()})).await?;
    let capabilities = listed["capabilities"].as_array().expect("capabilities");
    assert_eq!(capabilities.len(), 2, "{listed}");
    assert_eq!(
        capabilities
            .iter()
            .map(|capability| capability["code"].as_str().unwrap())
            .collect::<std::collections::BTreeSet<_>>(),
        [ATOMIC_TEMP_DIRECTORY, "demo"].into_iter().collect()
    );
    assert!(
        capabilities
            .iter()
            .any(|capability| capability["code"] == ATOMIC_TEMP_DIRECTORY),
        "{listed}"
    );
    assert_eq!(
        capabilities
            .iter()
            .find(|capability| capability["code"] == ATOMIC_TEMP_DIRECTORY)
            .unwrap()["covered_count"],
        1,
        "{listed}"
    );
    let validated = call(&client, "validate", json!({"cwd": valid.path()})).await?;
    assert_eq!(validated["valid"], true, "{validated}");
    assert!(
        valid
            .path()
            .join("specs/demo/.regular.spec-mcp-123e4567-e89b-12d3-a456-426614174000.tmp")
            .is_file()
    );
    assert!(ignored_temporary.is_file());

    let invalid = TempDir::new()?;
    fixture(invalid.path())?;
    let invalid_nested = invalid.path().join("specs").join(ATOMIC_TEMP_DIRECTORY);
    fs::create_dir(&invalid_nested)?;
    fs::write(
        invalid_nested.join("spec.md"),
        SPEC.replace("- **THEN** the service returns ready\n", ""),
    )?;
    let before = snapshot(invalid.path());
    let result = call(&client, "validate", json!({"cwd": invalid.path()})).await?;
    assert_eq!(result["valid"], false, "{result}");
    assert_eq!(result["repaired"], false, "{result}");
    assert_eq!(before, snapshot(invalid.path()));

    let symlinked = TempDir::new()?;
    let external = TempDir::new()?;
    fixture(symlinked.path())?;
    let external_directory = external.path().join("capability");
    fs::create_dir(&external_directory)?;
    fs::write(external_directory.join("sentinel"), "external data")?;
    fs::write(external_directory.join("spec.md"), nested_spec)?;
    std::os::unix::fs::symlink(
        &external_directory,
        symlinked.path().join("specs").join(ATOMIC_TEMP_DIRECTORY),
    )?;
    let root_before = snapshot(symlinked.path());
    let external_before = snapshot(external.path());
    issues_only(
        &call(
            &client,
            "list_capabilities",
            json!({"cwd": symlinked.path()}),
        )
        .await?,
    );
    assert_eq!(root_before, snapshot(symlinked.path()));
    assert_eq!(external_before, snapshot(external.path()));

    client.close().await?;
    Ok(())
}

#[cfg(unix)]
// Requirement: (SPEC-011) | specs/spec-mcp/spec.md#requirement-spec-011-safe-repository-filesystem-io
// Generated writes use exclusive random temporaries and never follow a temporary symlink.
// Scenario: (SPEC-011-b) | specs/spec-mcp/spec.md#scenario-generated-publications-use-exclusive-temporary-files
// A malicious legacy predictable temporary path cannot redirect setup output.
// Proves: production CLI setup does not follow a predictable temporary symlink when atomically publishing the activation marker.
// Flow: create a large AGENTS input and external sentinel, start spec-cli setup, place a symlink at the legacy pid-derived temporary name, assert successful marker publication and unchanged sentinel, then clean temporary repositories.
#[test]
fn setup_does_not_follow_predictable_temporary_symlink() -> TestResult {
    let root = TempDir::new()?;
    let external = TempDir::new()?;
    let agents = root.path().join("AGENTS.md");
    let sentinel = external.path().join("sentinel");
    fs::write(&agents, "x".repeat(14 * 1024 * 1024))?;
    fs::write(&sentinel, "external sentinel must remain unchanged")?;

    let child = Command::new(env!("CARGO_BIN_EXE_spec-cli"))
        .arg("setup")
        .arg("--cwd")
        .arg(root.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let legacy_temporary = root.path().join(format!(".AGENTS.md.tmp-{}", child.id()));
    std::os::unix::fs::symlink(&sentinel, &legacy_temporary)?;
    let output = child.wait_with_output()?;
    assert!(output.status.success(), "{output:?}");
    let response = parse_cli_output(&output)?;

    assert_eq!(response["changed"], true, "{response}");
    assert!(fs::read_to_string(&agents)?.starts_with(MARKER));
    assert_eq!(
        fs::read_to_string(sentinel)?,
        "external sentinel must remain unchanged"
    );
    assert!(
        fs::symlink_metadata(legacy_temporary)?
            .file_type()
            .is_symlink()
    );
    Ok(())
}

// Requirement: (SPEC-011) | specs/spec-mcp/spec.md#requirement-spec-011-safe-repository-filesystem-io
// Concurrent repairs use noncolliding exclusive temporaries and remain idempotent.
// Scenario: (SPEC-011-b) | specs/spec-mcp/spec.md#scenario-generated-publications-use-exclusive-temporary-files
// Parallel CLI repairs complete and leave stable generated output.
// Proves: concurrent production CLI validations can publish the same generated surfaces without temp-name collisions or residual temporary files.
// Flow: create one stale valid repository, start several spec-cli validate processes together, assert each structured result is valid, validate once more for repaired:false, inspect for temporary residue, and remove the fixture.
#[test]
fn concurrent_cli_repairs_are_exclusive_and_idempotent() -> TestResult {
    let root = TempDir::new()?;
    fixture(root.path())?;
    let mut children = Vec::new();
    for _ in 0..8 {
        children.push(
            Command::new(env!("CARGO_BIN_EXE_spec-cli"))
                .arg("validate")
                .arg("--cwd")
                .arg(root.path())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?,
        );
    }
    for child in children {
        let output = child.wait_with_output()?;
        assert!(output.status.success(), "{output:?}");
        let response = parse_cli_output(&output)?;
        assert_eq!(response["valid"], true, "{response}");
    }
    let output = cli_output(root.path(), "validate")?;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(parse_cli_output(&output)?["repaired"], false);

    fn assert_no_temporary_files(directory: &Path) {
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            let metadata = fs::symlink_metadata(&path).unwrap();
            if metadata.is_dir() {
                assert_no_temporary_files(&path);
            } else {
                let name = path.file_name().unwrap().to_string_lossy();
                assert!(
                    !name.contains(".spec-mcp-") && !name.ends_with(".tmp"),
                    "{path:?}"
                );
            }
        }
    }
    assert_no_temporary_files(root.path());
    Ok(())
}

// Requirement: (SPEC-011) | specs/spec-mcp/spec.md#requirement-spec-011-safe-repository-filesystem-io
// Repository reads and traversal fail closed when explicit work budgets are exceeded.
// Scenario: (SPEC-011-c) | specs/spec-mcp/spec.md#scenario-oversized-or-deep-repository-inputs-fail-closed
// Per-file, aggregate-byte, entry-count, and directory-depth limits stop validation without writes.
// Proves: production stdio validation reports oversized and deep source inputs while preserving every generated file.
// Flow: create isolated fixtures with a file over 16 MiB, aggregate sources over 64 MiB, nesting beyond 128 levels, and more than 100,000 directory entries, validate each request through stdio, compare generated snapshots, and close.
#[tokio::test]
async fn oversized_and_deep_inputs_fail_closed() -> TestResult {
    let server = TempDir::new()?;
    let mut client = spawn(server.path(), &[]).await?;

    let oversized = TempDir::new()?;
    fixture(oversized.path())?;
    fs::write(
        oversized.path().join("demo/tests/huge.rs"),
        vec![b'x'; 16 * 1024 * 1024 + 1],
    )?;
    let before = generated_snapshot(oversized.path())?;
    let result = call(&client, "validate", json!({"cwd": oversized.path()})).await?;
    assert_eq!(result["valid"], false, "{result}");
    assert_eq!(result["repaired"], false, "{result}");
    assert_eq!(before, generated_snapshot(oversized.path())?);

    let aggregate = TempDir::new()?;
    fixture(aggregate.path())?;
    let exact_file_limit = vec![b'x'; 16 * 1024 * 1024];
    for name in ["a.rs", "b.rs", "c.rs", "d.rs"] {
        fs::write(
            aggregate.path().join("demo/tests").join(name),
            &exact_file_limit,
        )?;
    }
    let before = generated_snapshot(aggregate.path())?;
    let result = call(&client, "validate", json!({"cwd": aggregate.path()})).await?;
    assert_eq!(result["valid"], false, "{result}");
    assert_eq!(result["repaired"], false, "{result}");
    assert_eq!(before, generated_snapshot(aggregate.path())?);

    let deep = TempDir::new()?;
    fixture(deep.path())?;
    let mut directory = deep.path().join("demo/src");
    for _ in 0..130 {
        directory.push("d");
    }
    fs::create_dir_all(&directory)?;
    let before = generated_snapshot(deep.path())?;
    let result = call(&client, "validate", json!({"cwd": deep.path()})).await?;
    assert_eq!(result["valid"], false, "{result}");
    assert_eq!(result["repaired"], false, "{result}");
    assert_eq!(before, generated_snapshot(deep.path())?);

    let entries = TempDir::new()?;
    fixture(entries.path())?;
    let source_directory = entries.path().join("demo/src");
    fs::create_dir(&source_directory)?;
    for index in 0..100_001 {
        fs::File::create(source_directory.join(format!("entry-{index:06}")))?;
    }
    let before = generated_snapshot(entries.path())?;
    let result = call(&client, "validate", json!({"cwd": entries.path()})).await?;
    assert_eq!(result["valid"], false, "{result}");
    assert_eq!(result["repaired"], false, "{result}");
    assert!(result.to_string().contains("100,000 entries"), "{result}");
    assert_eq!(before, generated_snapshot(entries.path())?);

    client.close().await?;
    Ok(())
}

// Requirement: (SPEC-011) | specs/spec-mcp/spec.md#requirement-spec-011-safe-repository-filesystem-io
// Git authorization removes inherited Git overrides, preserves unrelated execution environment, and redacts malformed origins.
// Scenario: (SPEC-011-d) | specs/spec-mcp/spec.md#scenario-git-authorization-isolates-inherited-repository-overrides
// Ambient Git overrides cannot authorize another checkout or expose credentials.
// Requirement: (SPEC-005) | specs/spec-mcp/spec.md#requirement-spec-005-mcp-listing-and-validation-tools
// Per-request origin authorization remains bound to the selected repository.
// Scenario: (SPEC-005-i) | specs/spec-mcp/spec.md#scenario-request-allow-repo-authorizes-the-selected-repository
// A disallowed or invalid request origin fails without fallback or credential disclosure.
// Requirement: (GITS-003) | specs/git-support/spec.md#requirement-gits-003-explicit-host-remote-or-origin-parsing
// Configured-origin authorization cannot use an `@` in the path to substitute an allow-listed host.
// Scenario: (GITS-003-d) | specs/git-support/spec.md#scenario-url-authority-boundaries-fail-closed
// A host-looking path suffix is rejected before setup and its configured URL is not disclosed.
// Proves: production stdio setup rejects the selected repository's disallowed, credential-bearing, or host-spoofing origin despite inherited Git overrides, preserves unrelated Git execution environment, omits URL material from diagnostics, and leaves each denied root unchanged.
// Flow: initialize allowed, denied, credential-bearing, and host-spoofed local origins, make setup output changes observable, start the server with Git overrides and unrelated HOME/XDG/custom environment, inspect the native Git preflight environment, request setup for denied roots, then start a second server with the synthetic host explicitly allowed and confirm its spoofed origin still fails; compare snapshots and assert redaction before closing both.
#[tokio::test]
async fn authorization_ignores_git_overrides_and_redacts_origins() -> TestResult {
    let server = TempDir::new()?;
    let home = server.path().join("home");
    fs::create_dir_all(&home)?;
    fs::write(home.join(".gitconfig"), "")?;

    let allowed = TempDir::new()?;
    git_repository(allowed.path(), "https://github.com/owner/repo.git")?;
    let denied = TempDir::new()?;
    git_repository(denied.path(), "https://github.com/other/repo.git")?;
    let credentialed = TempDir::new()?;
    let credential_url = "https://alice:very-secret@example.invalid/group/subgroup/repo.git";
    git_repository(credentialed.path(), credential_url)?;
    let spoofed = TempDir::new()?;
    fixture(spoofed.path())?;
    fs::write(spoofed.path().join("AGENTS.md"), "unmarked input\n")?;
    let spoofed_url = "https://unapproved.invalid/redirect@example.invalid/owner/repo.git";
    git_repository(spoofed.path(), spoofed_url)?;

    let mut client =
        spawn_with_git_overrides(server.path(), &allowed.path().join(".git"), &home).await?;

    let denied_before = snapshot(denied.path());
    let result = call(&client, "setup", json!({"cwd": denied.path()})).await?;
    issues_only(&result);
    assert!(result.to_string().contains("does not match"), "{result}");
    assert_eq!(denied_before, snapshot(denied.path()));

    let credentialed_before = snapshot(credentialed.path());
    let result = call(&client, "setup", json!({"cwd": credentialed.path()})).await?;
    issues_only(&result);
    let diagnostic = result.to_string();
    assert!(diagnostic.contains("not a valid Git identity"), "{result}");
    for secret in ["alice", "very-secret", "example.invalid", credential_url] {
        assert!(!diagnostic.contains(secret), "{result}");
    }
    assert_eq!(credentialed_before, snapshot(credentialed.path()));

    let mut spoofed_client = spawn(server.path(), &["example.invalid/owner/repo"]).await?;
    let spoofed_before = snapshot(spoofed.path());
    let result = call(&spoofed_client, "setup", json!({"cwd": spoofed.path()})).await?;
    issues_only(&result);
    let diagnostic = result.to_string();
    assert!(diagnostic.contains("not a valid Git identity"), "{result}");
    for forbidden in [
        spoofed_url,
        "unapproved.invalid",
        "example.invalid",
        "redirect",
    ] {
        assert!(!diagnostic.contains(forbidden), "{result}");
    }
    assert_eq!(spoofed_before, snapshot(spoofed.path()));

    #[cfg(unix)]
    {
        let git_environment = fs::read_to_string(home.join("git-environment.log"))?;
        for expected in [
            format!("HOME={}", home.display()),
            format!("XDG_CONFIG_HOME={}", home.display()),
            "SPEC_MCP_UNRELATED_ENV=preserve-this-native-env".to_owned(),
            "GIT_DIR=<unset>".to_owned(),
            "GIT_CONFIG_COUNT=<unset>".to_owned(),
            "GIT_CONFIG_KEY_0=<unset>".to_owned(),
            "GIT_CONFIG_VALUE_0=<unset>".to_owned(),
        ] {
            assert!(
                git_environment.lines().any(|line| line == expected),
                "expected {expected:?} in Git child environment log:\n{git_environment}"
            );
        }
    }
    client.close().await?;
    spoofed_client.close().await?;
    Ok(())
}

#[cfg(unix)]
// Requirement: (SPEC-011) | specs/spec-mcp/spec.md#requirement-spec-011-safe-repository-filesystem-io
// A cancelled validation before publication preserves prior generated outputs.
// Scenario: (SPEC-011-g) | specs/spec-mcp/spec.md#scenario-cancellation-before-publication-preserves-generated-files
// The pending CLI exits without publishing, and a later uncancelled repair succeeds and remains stable.
// Proves: cancellation of production stdio validation while native Git authorization is blocked stops the CLI child without changing generated files and leaves the same MCP server usable for a stable repair.
// Flow: create an authorized stale repository and ready-gated native Git preflight, cancel its active validation, wait for the cancellation marker and compare generated snapshots before releasing the gate, observe the CLI parent process exit, then repair and repeat validation through the same server and close the fixture.
#[tokio::test]
async fn cancellation_before_publication_preserves_outputs_and_allows_repair() -> TestResult {
    let server = TempDir::new()?;
    let root = TempDir::new()?;
    fixture(root.path())?;
    git_repository(root.path(), "https://github.com/owner/repo.git")?;
    let before = generated_snapshot(root.path())?;
    let all_before = snapshot(root.path());

    let gate = TempDir::new()?;
    let git_bin = gate.path().join("bin");
    let ready = gate.path().join("ready");
    let cancelled = gate.path().join("cancelled");
    let cli_exited = gate.path().join("cli-exited");
    let release = gate.path().join("release");
    let used = gate.path().join("used");
    let _release_gate_on_drop = ReleaseGitGateOnDrop(release.clone());
    let script = r#"#!/bin/sh
if [ "$1" = "remote" ] && [ "$2" = "get-url" ] && [ "$3" = "origin" ] && [ ! -e "$SPEC_MCP_GATE_USED" ]; then
  : > "$SPEC_MCP_GATE_USED"
  test -n "${RUST_MCP_CANCEL_FILE-}" || exit 93
  cli_pid="$PPID"
  case "$cli_pid" in ''|*[!0-9]*) exit 94;; esac
  : > "$SPEC_MCP_GATE_READY"
  while [ ! -s "$RUST_MCP_CANCEL_FILE" ]; do sleep 0.01; done
  : > "$SPEC_MCP_GATE_CANCELLED"
  (
    while kill -0 "$cli_pid" 2>/dev/null; do sleep 0.01; done
    : > "$SPEC_MCP_GATE_CLI_EXITED"
  ) </dev/null >/dev/null 2>&1 &
  while [ ! -e "$SPEC_MCP_GATE_RELEASE" ]; do sleep 0.01; done
fi
exec "$SPEC_MCP_REAL_GIT" "$@"
"#;
    write_git_wrapper(&git_bin, script)?;

    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_spec-mcp"));
    command
        .current_dir(server.path())
        .arg("--allow-repo")
        .arg("owner/repo")
        .env(
            "PATH",
            companion_path::path_with_companion(
                env!("CARGO_BIN_EXE_spec-cli"),
                Some(path_with_prefix(&git_bin)?),
            ),
        )
        .env("SPEC_MCP_REAL_GIT", real_git_executable()?)
        .env("SPEC_MCP_GATE_READY", &ready)
        .env("SPEC_MCP_GATE_CANCELLED", &cancelled)
        .env("SPEC_MCP_GATE_CLI_EXITED", &cli_exited)
        .env("SPEC_MCP_GATE_RELEASE", &release)
        .env("SPEC_MCP_GATE_USED", &used);
    let mut client = ().serve(TokioChildProcess::new(command)?).await?;

    let params = CallToolRequestParams::new("spec_command").with_arguments(
        structured_response::arguments("validate", json!({"cwd": root.path()}))
            .as_object()
            .unwrap()
            .clone(),
    );
    let request = client
        .peer()
        .send_cancellable_request(
            ClientRequest::CallToolRequest(CallToolRequest::new(params)),
            Default::default(),
        )
        .await?;
    wait_for_fixture_file(&ready).await?;
    tokio::time::timeout(
        Duration::from_secs(5),
        request.cancel(Some("cancel validation before publication".into())),
    )
    .await??;
    wait_for_fixture_file(&cancelled).await?;

    assert_eq!(before, generated_snapshot(root.path())?);
    assert_eq!(all_before, snapshot(root.path()));
    fs::write(&release, b"release")?;
    wait_for_fixture_file(&cli_exited).await?;
    assert_eq!(before, generated_snapshot(root.path())?);
    assert_eq!(all_before, snapshot(root.path()));

    let repaired = call(&client, "validate", json!({"cwd": root.path()})).await?;
    assert_eq!(repaired["valid"], true, "{repaired}");
    assert_eq!(repaired["repaired"], true, "{repaired}");
    assert!(repaired["failure"].is_null(), "{repaired}");
    assert_eq!(repaired["issues"], json!([]));
    let published = generated_snapshot(root.path())?;
    assert_ne!(before, published);

    let stable = call(&client, "validate", json!({"cwd": root.path()})).await?;
    assert_eq!(stable["valid"], true, "{stable}");
    assert_eq!(stable["repaired"], false, "{stable}");
    assert_eq!(stable["totals"], repaired["totals"]);
    assert_eq!(stable["issues"], json!([]));
    assert_eq!(published, generated_snapshot(root.path())?);
    client.close().await?;
    Ok(())
}

#[cfg(unix)]
// Requirement: (SPEC-011) | specs/spec-mcp/spec.md#requirement-spec-011-safe-repository-filesystem-io
// Validation reports a prior generated publication when a later write fails.
// Scenario: (SPEC-011-e) | specs/spec-mcp/spec.md#scenario-partial-publication-reports-prior-repairs
// A later unsafe output target does not hide an earlier successful repair.
// Proves: production CLI validation returns valid:false and repaired:true when an overview target becomes a symlink after the capability table has already been published.
// Flow: prepare a stale capability table and large stale roadmap, race a request-local README symlink into the later publication window, assert the partial response and prior output, and verify the external sentinel is unchanged.
#[test]
fn partial_publication_reports_prior_repair() -> TestResult {
    let root = TempDir::new()?;
    let external = TempDir::new()?;
    fixture(root.path())?;
    let description = "x".repeat(12 * 1024 * 1024);
    let roadmap = roadmap_with_description(&description);
    fs::write(root.path().join("specs/roadmap.md"), format!("{roadmap}\n"))?;
    let sentinel = external.path().join("overview-sentinel.md");
    fs::write(&sentinel, "external overview must remain unchanged")?;

    let spec_path = root.path().join("specs/demo/spec.md");
    let overview_path = root.path().join("specs/README.md");
    let mut child = Command::new(env!("CARGO_BIN_EXE_spec-cli"))
        .arg("validate")
        .arg("--cwd")
        .arg(root.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let mut overview_replaced = false;
    for _ in 0..10_000 {
        if fs::read_to_string(&spec_path)?.contains("| [DEMO-001 Readiness]") {
            fs::remove_file(&overview_path)?;
            std::os::unix::fs::symlink(&sentinel, &overview_path)?;
            overview_replaced = true;
            break;
        }
        if child.try_wait()?.is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert!(overview_replaced, "capability publication was not observed");

    let output = child.wait_with_output()?;
    assert!(!output.status.success(), "{output:?}");
    let response = parse_cli_output(&output)?;
    assert_eq!(response["valid"], false, "{response}");
    assert_eq!(response["repaired"], true, "{response}");
    assert_eq!(response["failure"]["path"], "specs/README.md", "{response}");
    assert!(fs::read_to_string(&spec_path)?.contains("| [DEMO-001 Readiness]"));
    assert_eq!(
        fs::read_to_string(sentinel)?,
        "external overview must remain unchanged"
    );
    Ok(())
}
