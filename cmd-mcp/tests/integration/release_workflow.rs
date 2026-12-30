//! Exercise the release workflow's actual scripts across external process boundaries.

use serde::Deserialize;
use std::{
    collections::HashMap,
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::tempdir;

const RELEASE_WORKFLOW: &str = include_str!("../../../.github/workflows/release.yml");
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
    uses: Option<String>,
}

struct FixtureWorkspace {
    root: tempfile::TempDir,
    binaries: Vec<(String, Vec<u8>)>,
}

fn workflow() -> Workflow {
    serde_yaml_ng::from_str(RELEASE_WORKFLOW).expect("release workflow parses as YAML")
}

fn build_job(workflow: &Workflow) -> &BuildJob {
    workflow.jobs.get("build").expect("build job")
}

fn named_step<'a>(workflow: &'a Workflow, name: &str) -> &'a WorkflowStep {
    build_job(workflow)
        .steps
        .iter()
        .find(|s| s.name.as_deref() == Some(name))
        .expect(name)
}

fn configured_matrix_os<'a>(workflow: &'a Workflow, expected: &str) -> &'a str {
    build_job(workflow)
        .strategy
        .matrix
        .os
        .iter()
        .find(|os| os.as_str() == expected)
        .map(String::as_str)
        .expect(expected)
}

fn run_shell(program: &str, args: &[&str], cwd: &Path, env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(program);
    cmd.args(args).current_dir(cwd);
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.output().unwrap()
}

fn run_bash(script: &str, cwd: &Path, env: &[(&str, &str)]) -> Output {
    run_shell(
        "bash",
        &[
            "--noprofile",
            "--norc",
            "-e",
            "-o",
            "pipefail",
            "-c",
            script,
        ],
        cwd,
        env,
    )
}

fn run_pwsh(script: &str, cwd: &Path, env: &[(&str, &str)]) -> Output {
    run_shell(
        "pwsh",
        &[
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            script,
        ],
        cwd,
        env,
    )
}

fn assert_ok(output: &Output, label: &str) {
    assert!(
        output.status.success(),
        "{label} failed ({}):\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn fixture_workspace(runner_os: &str) -> FixtureWorkspace {
    let root = tempdir().unwrap();
    let target_release = root.path().join("target/release");
    fs::create_dir_all(&target_release).unwrap();
    fs::write(root.path().join("README.md"), README_CONTENT).unwrap();
    fs::write(root.path().join("LICENSE"), LICENSE_CONTENT).unwrap();
    fs::write(root.path().join("private-release-notes.txt"), b"private\n").unwrap();
    fs::write(target_release.join("unlisted-private-helper"), b"private\n").unwrap();

    let mut binaries = Vec::with_capacity(RELEASE_BINARIES.len());
    for binary in RELEASE_BINARIES {
        let filename = if runner_os == "Windows" {
            format!("{binary}.exe")
        } else {
            (*binary).to_owned()
        };
        let contents = format!("synthetic release executable: {binary}\n").into_bytes();
        let path = target_release.join(&filename);
        fs::write(&path, &contents).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        binaries.push((filename, contents));
    }
    FixtureWorkspace { root, binaries }
}

fn expected_asset_names(binaries: &[(String, Vec<u8>)]) -> Vec<String> {
    let mut names: Vec<_> = binaries.iter().map(|(n, _)| n.clone()).collect();
    names.extend(["README.md".to_owned(), "LICENSE".to_owned()]);
    names.sort();
    names
}

fn directory_entries(dir: &Path) -> Vec<String> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    entries.sort();
    entries
}

fn assert_public_assets(dir: &Path, binaries: &[(String, Vec<u8>)]) {
    assert_eq!(directory_entries(dir), expected_asset_names(binaries));
    assert_eq!(fs::read(dir.join("README.md")).unwrap(), README_CONTENT);
    assert_eq!(fs::read(dir.join("LICENSE")).unwrap(), LICENSE_CONTENT);
    for (name, expected) in binaries {
        assert_eq!(fs::read(dir.join(name)).unwrap(), *expected, "{name}");
    }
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
        Ok(out) if out.status.success() => {
            let v = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            assert!(!v.is_empty());
            Some(v)
        }
        Ok(out) => panic!("pwsh probe failed: {out:?}"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => panic!("pwsh probe error: {e}"),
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
    let wf = workflow();
    assert_eq!(
        named_step(&wf, "Build binaries").run.as_deref(),
        Some("cargo build --release --locked")
    );
    let uses: Vec<_> = build_job(&wf)
        .steps
        .iter()
        .filter_map(|s| s.uses.as_deref())
        .collect();
    assert_eq!(
        uses,
        [
            "actions/checkout@11d5960a326750d5838078e36cf38b85af677262",
            "softprops/action-gh-release@3bb12739c298aeb8a4eeaf626c5b8d85266b0e65",
        ]
    );
    let step = named_step(&wf, "Validate release tag");
    assert_eq!(step.shell.as_deref(), Some("bash"));
    let script = step.run.as_deref().unwrap();
    let env = step.env.as_ref().unwrap();
    assert_eq!(
        env.get("RELEASE_TAG").map(String::as_str),
        Some("${{ github.event.release.tag_name }}")
    );
    assert_eq!(env.get("LC_ALL").map(String::as_str), Some("C"));
    let ws = tempdir().unwrap();

    for tag in ["v2.4.0", "release_2026-12.0-rc.1", "snapshot"] {
        assert_ok(
            &run_bash(script, ws.path(), &[("RELEASE_TAG", tag), ("LC_ALL", "C")]),
            tag,
        );
    }
    for tag in ["", "v1/2", "v1.2.3\nsecond-line"] {
        let out = run_bash(script, ws.path(), &[("RELEASE_TAG", tag), ("LC_ALL", "C")]);
        assert_eq!(out.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&out.stderr).contains(TAG_ERROR));
    }
    let sentinel = ws.path().join("tag-command-was-evaluated");
    let out = run_bash(
        script,
        ws.path(),
        &[
            ("RELEASE_TAG", ":; touch \"$RELEASE_TEST_SENTINEL\""),
            ("LC_ALL", "C"),
            ("RELEASE_TEST_SENTINEL", sentinel.to_str().unwrap()),
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains(TAG_ERROR));
    assert!(!sentinel.exists());
}

// Requirement: (RELEASE-001) | specs/release/spec.md#requirement-release-001-safe-release-archive-packaging
// Linux release assets contain the named executables and public documentation only.
// Scenario: (RELEASE-001-b) | specs/release/spec.md#scenario-linux-archives-contain-only-staged-public-assets
// The Linux TAR.GZ includes every staged executable, README and LICENSE with no private extras.
// Proves: the actual staging and TAR scripts produce a tag-and-matrix-named archive with exact public fixture bytes and no unrelated workspace files.
// Flow: parse both YAML scripts, populate a disposable workspace with synthetic release executables and private distractors, run both Bash steps, list and extract the archive with tar, then compare names and contents.
#[test]
fn linux_tar_archive_contains_only_staged_public_assets() {
    let wf = workflow();
    let stage = named_step(&wf, "Rename binaries");
    let tar = named_step(&wf, "Create TAR.GZ archive (Linux/macOS)");
    assert_eq!(stage.shell.as_deref(), Some("bash"));
    assert_eq!(tar.shell.as_deref(), Some("bash"));
    let matrix_os = configured_matrix_os(&wf, "ubuntu-22.04");
    let release_tag = "v4.5.6-rc_2";
    let fixture = fixture_workspace("Linux");
    let ws = fixture.root.path();

    assert_ok(
        &run_bash(stage.run.as_deref().unwrap(), ws, &[("RUNNER_OS", "Linux")]),
        "stage",
    );
    let expected = expected_asset_names(&fixture.binaries);
    assert_public_assets(&ws.join("dist"), &fixture.binaries);

    assert_ok(
        &run_bash(
            tar.run.as_deref().unwrap(),
            ws,
            &[("RELEASE_TAG", release_tag), ("MATRIX_OS", matrix_os)],
        ),
        "tar",
    );
    let archive = ws
        .join("dist")
        .join(format!("rust-mcp-toolkit-{release_tag}-{matrix_os}.tar.gz"));
    assert!(archive.is_file());

    let listing = Command::new("tar")
        .arg("-tzf")
        .arg(&archive)
        .output()
        .unwrap();
    assert_ok(&listing, "tar list");
    let mut entries: Vec<_> = String::from_utf8(listing.stdout)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    entries.sort();
    assert_eq!(entries, expected);

    let extracted = ws.join("archive-contents");
    fs::create_dir(&extracted).unwrap();
    assert_ok(
        &Command::new("tar")
            .arg("-xzf")
            .arg(&archive)
            .arg("-C")
            .arg(&extracted)
            .output()
            .unwrap(),
        "tar extract",
    );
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
    if pwsh_version().is_none() {
        return;
    }
    let wf = workflow();
    let stage = named_step(&wf, "Rename binaries");
    let zip = named_step(&wf, "Create ZIP archive (Windows)");
    assert_eq!(stage.shell.as_deref(), Some("bash"));
    assert_eq!(zip.shell.as_deref(), Some("pwsh"));
    let env = zip.env.as_ref().unwrap();
    assert_eq!(
        env.get("RELEASE_TAG").map(String::as_str),
        Some("${{ github.event.release.tag_name }}")
    );
    assert_eq!(
        env.get("MATRIX_OS").map(String::as_str),
        Some("${{ matrix.os }}")
    );
    let matrix_os = configured_matrix_os(&wf, "windows-latest");
    let release_tag = "v4.5.6-rc_2";
    let fixture = fixture_workspace("Windows");
    let ws = fixture.root.path();

    assert_ok(
        &run_bash(
            stage.run.as_deref().unwrap(),
            ws,
            &[("RUNNER_OS", "Windows")],
        ),
        "stage",
    );
    assert_public_assets(&ws.join("dist"), &fixture.binaries);

    assert_ok(
        &run_pwsh(
            zip.run.as_deref().unwrap(),
            ws,
            &[("RELEASE_TAG", release_tag), ("MATRIX_OS", matrix_os)],
        ),
        "zip",
    );
    let archive = ws
        .join("dist")
        .join(format!("rust-mcp-toolkit-{release_tag}-{matrix_os}.zip"));
    assert!(archive.is_file());

    let extracted = ws.join("archive-contents");
    assert_ok(
        &run_pwsh(
            "$ErrorActionPreference = 'Stop'; Expand-Archive -LiteralPath $env:RELEASE_TEST_ARCHIVE -DestinationPath $env:RELEASE_TEST_EXTRACTED -Force",
            ws,
            &[
                ("RELEASE_TEST_ARCHIVE", archive.to_str().unwrap()),
                ("RELEASE_TEST_EXTRACTED", extracted.to_str().unwrap()),
            ],
        ),
        "unzip",
    );
    assert_public_assets(&extracted, &fixture.binaries);
}
