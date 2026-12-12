//! Exercise the release workflow's actual scripts across external process boundaries.

use serde::Deserialize;
use std::{
    collections::HashMap,
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::tempdir;

const RELEASE_WORKFLOW: &str = include_str!("../../.github/workflows/release.yml");
const RELEASE_BINARIES: &[&str] = &[
    "gerrit-rest-mcp",
    "zuul-rest-mcp",
    "confluence-rest-mcp",
    "jira-rest-mcp",
    "sonarqube-rest-mcp",
    "git-mcp",
    "github-mcp",
    "cargo-mcp",
    "gradlew-mcp",
    "rm-mcp",
    "ffmpeg-mcp",
    "spec-mcp",
    "learning-mcp",
    "confluence-cli",
    "jira-cli",
    "gerrit-cli",
    "zuul-cli",
    "sonarqube-cli",
    "learning-cli",
    "spec-cli",
    "opencode-mcp",
    "herdr-mcp",
    "android-cli",
    "android-mcp",
    "blender-mcp",
];
const README_CONTENT: &[u8] = b"# Release fixture README\nPublic documentation fixture.\n";
const LICENSE_CONTENT: &[u8] = b"Synthetic release license fixture.\n";
const TAG_ERROR: &str =
    "Release tag must contain only ASCII letters, digits, dot, underscore, and hyphen.";

#[derive(Deserialize)]
struct Workflow {
    jobs: HashMap<String, BuildJob>,
}

#[derive(Deserialize)]
struct BuildJob {
    strategy: Strategy,
    steps: Vec<WorkflowStep>,
}

#[derive(Deserialize)]
struct Strategy {
    matrix: Matrix,
}

#[derive(Deserialize)]
struct Matrix {
    os: Vec<String>,
}

#[derive(Deserialize)]
struct WorkflowStep {
    name: Option<String>,
    run: Option<String>,
    shell: Option<String>,
    env: Option<HashMap<String, String>>,
    #[serde(rename = "uses")]
    uses: Option<String>,
}

struct FixtureWorkspace {
    root: tempfile::TempDir,
    binaries: Vec<(String, Vec<u8>)>,
}

fn workflow() -> Workflow {
    serde_yaml_ng::from_str(RELEASE_WORKFLOW)
        .expect("the production release workflow parses as YAML")
}

fn build_job(workflow: &Workflow) -> &BuildJob {
    workflow
        .jobs
        .get("build")
        .expect("release workflow has a build job")
}

fn named_step<'a>(workflow: &'a Workflow, name: &str) -> &'a WorkflowStep {
    build_job(workflow)
        .steps
        .iter()
        .find(|step| step.name.as_deref() == Some(name))
        .unwrap_or_else(|| panic!("release workflow has a {name:?} step"))
}

fn configured_matrix_os<'a>(workflow: &'a Workflow, expected: &str) -> &'a str {
    build_job(workflow)
        .strategy
        .matrix
        .os
        .iter()
        .find(|os| os.as_str() == expected)
        .map(String::as_str)
        .unwrap_or_else(|| panic!("release workflow matrix contains {expected:?}"))
}

fn assert_locked_build_and_action_references(workflow: &Workflow) {
    assert_eq!(
        named_step(workflow, "Build binaries").run.as_deref(),
        Some("cargo build --release --locked")
    );

    let action_references = build_job(workflow)
        .steps
        .iter()
        .filter_map(|step| step.uses.as_deref())
        .collect::<Vec<_>>();
    assert_eq!(
        action_references,
        [
            "actions/checkout@11d5960a326750d5838078e36cf38b85af677262",
            "softprops/action-gh-release@3bb12739c298aeb8a4eeaf626c5b8d85266b0e65",
        ]
    );
    eprintln!(
        "STATIC CONFIGURATION ONLY: inspected the locked Cargo build command and action commit pins; this E2E did not run cargo build or a native release build."
    );
}

fn run_bash(script: &str, cwd: &Path, env: &[(&str, &str)]) -> Output {
    let mut command = Command::new("bash");
    command
        .args([
            "--noprofile",
            "--norc",
            "-e",
            "-o",
            "pipefail",
            "-c",
            script,
        ])
        .current_dir(cwd);
    for (key, value) in env {
        command.env(key, value);
    }
    command
        .output()
        .unwrap_or_else(|error| panic!("failed to execute the workflow Bash script: {error}"))
}

fn process_output(output: &Output) -> String {
    format!(
        "status: {}\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn assert_process_succeeded(output: &Output, description: &str) {
    assert!(
        output.status.success(),
        "{description} failed:\n{}",
        process_output(output)
    );
}

fn fixture_workspace(runner_os: &str) -> FixtureWorkspace {
    let root = tempdir().expect("create disposable release workspace");
    let target_release = root.path().join("target/release");
    fs::create_dir_all(&target_release).expect("create synthetic target/release");
    fs::write(root.path().join("README.md"), README_CONTENT).expect("write README fixture");
    fs::write(root.path().join("LICENSE"), LICENSE_CONTENT).expect("write LICENSE fixture");
    fs::write(
        root.path().join("private-release-notes.txt"),
        b"must not be staged or archived\n",
    )
    .expect("write private workspace fixture");
    fs::write(
        target_release.join("unlisted-private-helper"),
        b"must not be staged or archived\n",
    )
    .expect("write unlisted binary fixture");

    let mut binaries = Vec::with_capacity(RELEASE_BINARIES.len());
    for binary in RELEASE_BINARIES {
        let filename = if runner_os == "Windows" {
            format!("{binary}.exe")
        } else {
            (*binary).to_owned()
        };
        let contents = format!("synthetic release executable: {binary}\n").into_bytes();
        let path = target_release.join(&filename);
        fs::write(&path, &contents).expect("write synthetic release executable");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
                .expect("make synthetic release executable executable");
        }
        binaries.push((filename, contents));
    }

    FixtureWorkspace { root, binaries }
}

fn expected_asset_names(binaries: &[(String, Vec<u8>)]) -> Vec<String> {
    let mut names = binaries
        .iter()
        .map(|(name, _)| name.clone())
        .collect::<Vec<_>>();
    names.extend(["README.md".to_owned(), "LICENSE".to_owned()]);
    names.sort();
    names
}

fn directory_entries(directory: &Path) -> Vec<String> {
    let mut entries = fs::read_dir(directory)
        .unwrap_or_else(|error| panic!("read directory {}: {error}", directory.display()))
        .map(|entry| {
            entry
                .expect("read directory entry")
                .file_name()
                .into_string()
                .expect("release asset names are UTF-8")
        })
        .collect::<Vec<_>>();
    entries.sort();
    entries
}

fn assert_public_assets(directory: &Path, binaries: &[(String, Vec<u8>)]) {
    let expected_names = expected_asset_names(binaries);
    assert_eq!(directory_entries(directory), expected_names);
    assert_eq!(
        fs::read(directory.join("README.md")).expect("read staged README"),
        README_CONTENT
    );
    assert_eq!(
        fs::read(directory.join("LICENSE")).expect("read staged LICENSE"),
        LICENSE_CONTENT
    );
    for (name, expected_contents) in binaries {
        assert_eq!(
            fs::read(directory.join(name)).unwrap_or_else(|error| {
                panic!(
                    "read staged executable {}: {error}",
                    directory.join(name).display()
                )
            }),
            *expected_contents,
            "staged executable {name} has its synthetic release contents"
        );
    }
}

fn run_pwsh(script: &str, cwd: &Path, env: &[(&str, &str)]) -> Output {
    let mut command = Command::new("pwsh");
    command
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            script,
        ])
        .current_dir(cwd);
    for (key, value) in env {
        command.env(key, value);
    }
    command
        .output()
        .unwrap_or_else(|error| panic!("failed to execute the workflow PowerShell script: {error}"))
}

fn pwsh_version() -> Option<String> {
    match Command::new("pwsh")
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$PSVersionTable.PSVersion.ToString()",
        ])
        .output()
    {
        Ok(output) if output.status.success() => {
            let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            assert!(
                !version.is_empty(),
                "pwsh version probe returned no version"
            );
            Some(version)
        }
        Ok(output) => panic!(
            "pwsh is installed but its version probe failed:\n{}",
            process_output(&output)
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => panic!("could not probe pwsh: {error}"),
    }
}

// Requirement: (RELEASE-001) | specs/release/spec.md#requirement-release-001-safe-release-archive-packaging
// Release tags are accepted only as literal values in the workflow validation step.
// Scenario: (RELEASE-001-a) | specs/release/spec.md#scenario-release-tags-are-validated-without-shell-evaluation
// Valid tags pass, invalid tags fail, and a shell payload in a tag does not create its sentinel.
// Proves: the exact YAML-sourced Bash validation script rejects unsafe release-tag values without evaluating them.
// Flow: parse the workflow, inspect locked build/action references without running a native build, execute its tag script with valid, malformed and command-bearing RELEASE_TAG values in Bash, then inspect status, diagnostics and the sentinel path.
#[test]
fn release_tags_are_validated_as_literals() {
    let workflow = workflow();
    assert_locked_build_and_action_references(&workflow);
    let step = named_step(&workflow, "Validate release tag");
    assert_eq!(step.shell.as_deref(), Some("bash"));
    let script = step.run.as_deref().expect("tag step has a run script");
    let env = step
        .env
        .as_ref()
        .expect("tag step declares its environment");
    assert_eq!(
        env.get("RELEASE_TAG").map(String::as_str),
        Some("${{ github.event.release.tag_name }}")
    );
    let locale = env
        .get("LC_ALL")
        .expect("tag step pins locale for ASCII validation");
    assert_eq!(locale, "C");
    let workspace = tempdir().expect("create disposable tag-validation workspace");

    for tag in ["v2.4.0", "release_2026-12.0-rc.1", "snapshot"] {
        let output = run_bash(
            script,
            workspace.path(),
            &[("RELEASE_TAG", tag), ("LC_ALL", locale)],
        );
        assert_process_succeeded(&output, &format!("valid tag {tag:?}"));
    }

    for tag in ["", "v1/2", "v1.2.3\nsecond-line"] {
        let output = run_bash(
            script,
            workspace.path(),
            &[("RELEASE_TAG", tag), ("LC_ALL", locale)],
        );
        assert_eq!(
            output.status.code(),
            Some(1),
            "tag {tag:?}: {}",
            process_output(&output)
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(TAG_ERROR),
            "tag {tag:?} must report the workflow validation diagnostic: {}",
            process_output(&output)
        );
    }

    let sentinel = workspace.path().join("tag-command-was-evaluated");
    let sentinel_path = sentinel.to_str().expect("temporary path is UTF-8");
    let malicious_tag = ":; touch \"$RELEASE_TEST_SENTINEL\"";
    let output = run_bash(
        script,
        workspace.path(),
        &[
            ("RELEASE_TAG", malicious_tag),
            ("LC_ALL", locale),
            ("RELEASE_TEST_SENTINEL", sentinel_path),
        ],
    );
    assert_eq!(
        output.status.code(),
        Some(1),
        "malicious tag: {}",
        process_output(&output)
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(TAG_ERROR),
        "malicious tag must report the workflow validation diagnostic: {}",
        process_output(&output)
    );
    assert!(
        !sentinel.exists(),
        "a command embedded in RELEASE_TAG was executed: {}",
        process_output(&output)
    );
}

// Requirement: (RELEASE-001) | specs/release/spec.md#requirement-release-001-safe-release-archive-packaging
// Linux release assets contain the named executables and public documentation only.
// Scenario: (RELEASE-001-b) | specs/release/spec.md#scenario-linux-archives-contain-only-staged-public-assets
// The Linux TAR.GZ includes every staged executable, README and LICENSE with no private extras.
// Proves: the actual staging and TAR scripts produce a tag-and-matrix-named archive with exact public fixture bytes and no unrelated workspace files.
// Flow: parse both YAML scripts, populate a disposable workspace with synthetic release executables and private distractors, run both Bash steps, list and extract the archive with tar, then compare names and contents.
#[test]
fn linux_tar_archive_contains_only_staged_public_assets() {
    let workflow = workflow();
    let stage = named_step(&workflow, "Rename binaries");
    let tar = named_step(&workflow, "Create TAR.GZ archive (Linux/macOS)");
    assert_eq!(stage.shell.as_deref(), Some("bash"));
    assert_eq!(tar.shell.as_deref(), Some("bash"));
    let stage_script = stage.run.as_deref().expect("staging step has a run script");
    let tar_script = tar.run.as_deref().expect("TAR step has a run script");
    let matrix_os = configured_matrix_os(&workflow, "ubuntu-22.04");
    let release_tag = "v4.5.6-rc_2";
    let fixture = fixture_workspace("Linux");
    let workspace = fixture.root.path();

    let staged = run_bash(stage_script, workspace, &[("RUNNER_OS", "Linux")]);
    assert_process_succeeded(&staged, "Linux release staging step");
    let expected_assets = expected_asset_names(&fixture.binaries);
    assert_eq!(directory_entries(&workspace.join("dist")), expected_assets);
    assert_public_assets(&workspace.join("dist"), &fixture.binaries);

    let archived = run_bash(
        tar_script,
        workspace,
        &[("RELEASE_TAG", release_tag), ("MATRIX_OS", matrix_os)],
    );
    assert_process_succeeded(&archived, "Linux release TAR step");
    let archive_name = format!("rust-mcp-toolkit-{release_tag}-{matrix_os}.tar.gz");
    let archive_path = workspace.join("dist").join(&archive_name);
    assert!(
        archive_path.is_file(),
        "workflow creates {}",
        archive_path.display()
    );

    let listing = Command::new("tar")
        .arg("-tzf")
        .arg(&archive_path)
        .output()
        .expect("tar is available to inspect the workflow archive");
    assert_process_succeeded(&listing, "list Linux release archive");
    let mut archive_entries = String::from_utf8(listing.stdout)
        .expect("archive entry names are UTF-8")
        .lines()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    archive_entries.sort();
    assert_eq!(archive_entries, expected_assets);

    let extracted = workspace.join("archive-contents");
    fs::create_dir(&extracted).expect("create archive inspection directory");
    let extraction = Command::new("tar")
        .args(["-xzf"])
        .arg(&archive_path)
        .arg("-C")
        .arg(&extracted)
        .output()
        .expect("tar is available to extract the workflow archive");
    assert_process_succeeded(&extraction, "extract Linux release archive");
    assert_public_assets(&extracted, &fixture.binaries);
}

// Requirement: (RELEASE-001) | specs/release/spec.md#requirement-release-001-safe-release-archive-packaging
// Release packaging publishes only the staged public assets in the OS-specific archive.
// Scenario: (RELEASE-001-c) | specs/release/spec.md#scenario-windows-archives-contain-only-staged-public-assets
// With `pwsh` available, the ZIP workflow preserves synthetic `.exe` fixture bytes and excludes private distractors.
// Proves: conditionally, actual Bash staging and PowerShell ZIP/extraction processes package the expected synthetic `.exe` payloads and public documentation; this does not qualify execution on an actual Windows or GitHub Actions runner.
// Flow: return with an explicit skip if `pwsh` is unavailable; otherwise populate a temporary workspace with synthetic release executables and private distractors, run the workflow's Bash staging and PowerShell ZIP/extraction commands, then compare archive names and bytes without claiming Windows/Actions runner execution.
#[test]
fn windows_zip_archive_contains_only_staged_public_assets_when_pwsh_is_available() {
    let Some(version) = pwsh_version() else {
        eprintln!(
            "SKIPPED: pwsh is not installed; the Windows ZIP workflow fragment was not executed and Windows archive behavior is not verified."
        );
        return;
    };
    eprintln!("EXECUTING: Windows ZIP workflow fragment with pwsh {version}.");

    let workflow = workflow();
    let stage = named_step(&workflow, "Rename binaries");
    let zip = named_step(&workflow, "Create ZIP archive (Windows)");
    assert_eq!(stage.shell.as_deref(), Some("bash"));
    assert_eq!(zip.shell.as_deref(), Some("pwsh"));
    let stage_script = stage.run.as_deref().expect("staging step has a run script");
    let zip_script = zip.run.as_deref().expect("ZIP step has a run script");
    let env = zip.env.as_ref().expect("ZIP step declares its environment");
    assert_eq!(
        env.get("RELEASE_TAG").map(String::as_str),
        Some("${{ github.event.release.tag_name }}")
    );
    assert_eq!(
        env.get("MATRIX_OS").map(String::as_str),
        Some("${{ matrix.os }}")
    );
    let matrix_os = configured_matrix_os(&workflow, "windows-latest");
    let release_tag = "v4.5.6-rc_2";
    let fixture = fixture_workspace("Windows");
    let workspace = fixture.root.path();

    let staged = run_bash(stage_script, workspace, &[("RUNNER_OS", "Windows")]);
    assert_process_succeeded(&staged, "Windows release staging step");
    let expected_assets = expected_asset_names(&fixture.binaries);
    assert_eq!(directory_entries(&workspace.join("dist")), expected_assets);
    assert_public_assets(&workspace.join("dist"), &fixture.binaries);

    let archived = run_pwsh(
        zip_script,
        workspace,
        &[("RELEASE_TAG", release_tag), ("MATRIX_OS", matrix_os)],
    );
    assert_process_succeeded(&archived, "Windows release ZIP step");
    let archive_name = format!("rust-mcp-toolkit-{release_tag}-{matrix_os}.zip");
    let archive_path = workspace.join("dist").join(&archive_name);
    assert!(
        archive_path.is_file(),
        "workflow creates {}",
        archive_path.display()
    );

    let extracted = workspace.join("archive-contents");
    let archive_path_arg = archive_path
        .to_str()
        .expect("temporary archive path is UTF-8");
    let extracted_path_arg = extracted
        .to_str()
        .expect("temporary extraction path is UTF-8");
    let extraction = run_pwsh(
        "$ErrorActionPreference = 'Stop'; Expand-Archive -LiteralPath $env:RELEASE_TEST_ARCHIVE -DestinationPath $env:RELEASE_TEST_EXTRACTED -Force",
        workspace,
        &[
            ("RELEASE_TEST_ARCHIVE", archive_path_arg),
            ("RELEASE_TEST_EXTRACTED", extracted_path_arg),
        ],
    );
    assert_process_succeeded(&extraction, "extract Windows release ZIP");
    assert_public_assets(&extracted, &fixture.binaries);
    eprintln!(
        "EXECUTED: Windows ZIP workflow fragment with pwsh {version}; archive names and contents verified."
    );
}
