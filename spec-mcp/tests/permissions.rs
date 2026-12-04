#[cfg(unix)]
use std::{error::Error, fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

#[cfg(unix)]
use serde_json::Value;
#[cfg(unix)]
use tempfile::TempDir;

#[cfg(unix)]
type TestResult = Result<(), Box<dyn Error>>;

#[cfg(unix)]
const MARKER: &str = "This repository uses the `spec-mcp` specification workflow. For repository-changing work, use `spec-mcp` to discover and follow the applicable specification workflow.";

#[cfg(unix)]
const SPEC: &str = r#"# demo Specification

[← All specifications](../README.md)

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

#[cfg(unix)]
fn fixture(root: &Path, agents: &str, overview: Option<&str>) -> std::io::Result<()> {
    fs::create_dir_all(root.join("specs/demo"))?;
    fs::write(root.join("AGENTS.md"), agents)?;
    fs::write(root.join("specs/demo/spec.md"), SPEC)?;
    if let Some(overview) = overview {
        fs::write(root.join("specs/README.md"), overview)?;
    }
    Ok(())
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(unix)]
fn mode(path: &Path) -> std::io::Result<u32> {
    Ok(fs::metadata(path)?.permissions().mode() & 0o7777)
}

#[cfg(unix)]
fn run_spec_cli(root: &Path, operation: &str) -> Result<Value, Box<dyn Error>> {
    let output = Command::new("sh")
        .arg("-c")
        .arg("umask 0; exec \"$@\"")
        .arg("spec-cli-umask-fixture")
        .arg(env!("CARGO_BIN_EXE_spec-cli"))
        .arg(operation)
        .arg("--cwd")
        .arg(root)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "spec-cli {operation} failed with {}: stdout={:?}; stderr={:?}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(serde_yaml_ng::from_slice(&output.stdout)?)
}

#[cfg(unix)]
fn assert_setup(root: &Path, expected_changed: bool) -> Result<String, Box<dyn Error>> {
    let result = run_spec_cli(root, "setup")?;
    assert_eq!(result["changed"], expected_changed, "{result}");
    assert_eq!(result["activation_marker"], MARKER, "{result}");
    let agents = fs::read_to_string(root.join("AGENTS.md"))?;
    assert!(agents.starts_with(MARKER), "{agents}");
    assert_eq!(agents.matches(MARKER).count(), 1, "{agents}");
    Ok(agents)
}

#[cfg(unix)]
fn assert_validate(root: &Path, expected_repaired: bool) -> Result<(), Box<dyn Error>> {
    let result = run_spec_cli(root, "validate")?;
    assert_eq!(result["valid"], true, "{result}");
    assert_eq!(result["repaired"], expected_repaired, "{result}");
    Ok(())
}

#[cfg(unix)]
fn existing_targets_preserve_modes(
    root: &Path,
    capability_mode: u32,
    dashboard_mode: u32,
    agents_mode: u32,
) -> TestResult {
    fixture(
        root,
        "User guidance remains here.\n",
        Some(
            "# Curated overview\n\n<!-- SPEC-MCP:GENERATED:START -->\n\nStale generated content.\n\n<!-- SPEC-MCP:GENERATED:END -->\n",
        ),
    )?;
    let agents_path = root.join("AGENTS.md");
    let capability_path = root.join("specs/demo/spec.md");
    let dashboard_path = root.join("specs/README.md");
    set_mode(&agents_path, agents_mode)?;
    set_mode(&capability_path, capability_mode)?;
    set_mode(&dashboard_path, dashboard_mode)?;

    let agents = assert_setup(root, true)?;
    assert!(agents.contains("User guidance remains here."), "{agents}");
    assert_eq!(mode(&agents_path)?, agents_mode);
    let agents_after_setup = assert_setup(root, false)?;
    assert_eq!(agents_after_setup, agents);
    assert_eq!(mode(&agents_path)?, agents_mode);

    assert_validate(root, true)?;
    let capability = fs::read(&capability_path)?;
    let dashboard = fs::read(&dashboard_path)?;
    let capability_text = String::from_utf8_lossy(&capability);
    let dashboard_text = String::from_utf8_lossy(&dashboard);
    assert!(
        capability_text.contains("| [DEMO-001 Readiness]"),
        "{capability_text}"
    );
    assert!(dashboard_text.contains("Requirements"), "{dashboard_text}");
    assert!(dashboard_text.contains("Scenarios"), "{dashboard_text}");
    assert!(
        !dashboard_text.contains("Stale generated content"),
        "{dashboard_text}"
    );
    assert_eq!(mode(&capability_path)?, capability_mode);
    assert_eq!(mode(&dashboard_path)?, dashboard_mode);

    assert_validate(root, false)?;
    assert_eq!(fs::read(&capability_path)?, capability);
    assert_eq!(fs::read(&dashboard_path)?, dashboard);
    assert_eq!(mode(&capability_path)?, capability_mode);
    assert_eq!(mode(&dashboard_path)?, dashboard_mode);
    assert_eq!(mode(&agents_path)?, agents_mode);
    Ok(())
}

#[cfg(unix)]
fn new_outputs_are_private(dashboard_root: &Path, agents_root: &Path) -> TestResult {
    fixture(dashboard_root, &format!("{MARKER}\n"), None)?;
    let capability_path = dashboard_root.join("specs/demo/spec.md");
    set_mode(&capability_path, 0o640)?;
    assert_validate(dashboard_root, true)?;

    let dashboard_path = dashboard_root.join("specs/README.md");
    let capability = fs::read(&capability_path)?;
    let dashboard = fs::read(&dashboard_path)?;
    let dashboard_text = String::from_utf8_lossy(&dashboard);
    assert!(
        dashboard_text.contains("[demo](demo/spec.md)"),
        "{dashboard_text}"
    );
    assert!(dashboard_text.contains("Requirements"), "{dashboard_text}");
    assert!(dashboard_text.contains("Scenarios"), "{dashboard_text}");
    assert_eq!(mode(&dashboard_path)?, 0o600);
    assert_eq!(mode(&capability_path)?, 0o640);

    assert_validate(dashboard_root, false)?;
    assert_eq!(fs::read(&capability_path)?, capability);
    assert_eq!(fs::read(&dashboard_path)?, dashboard);
    assert_eq!(mode(&dashboard_path)?, 0o600);
    assert_eq!(mode(&capability_path)?, 0o640);

    let agents = assert_setup(agents_root, true)?;
    assert_eq!(agents.matches(MARKER).count(), 1);
    assert_eq!(mode(&agents_root.join("AGENTS.md"))?, 0o600);
    let agents_after_setup = assert_setup(agents_root, false)?;
    assert_eq!(agents_after_setup, agents);
    assert_eq!(mode(&agents_root.join("AGENTS.md"))?, 0o600);
    Ok(())
}

#[cfg(unix)]
// Requirement: (SPEC-011) | specs/spec-mcp/spec.md#requirement-spec-011-safe-repository-filesystem-io
// Generated-file publication retains private permissions for new files and existing target modes.
// Scenario: (SPEC-011-h) | specs/spec-mcp/spec.md#scenario-generated-file-permissions-remain-private
// New generated files remain private while replacement preserves the existing Unix mode.
// Proves: the production spec-cli keeps existing 0600 and 0640 modes and creates new generated files as 0600 under umask zero.
// Flow: create isolated stale and missing-output repositories, run setup and validate through a shell that sets umask zero, assert repaired contents and modes, repeat both operations, and compare stable contents and permissions.
#[test]
fn generated_file_permissions_preserve_private_modes() -> TestResult {
    let existing_private = TempDir::new()?;
    existing_targets_preserve_modes(existing_private.path(), 0o600, 0o640, 0o600)?;

    let existing_mixed = TempDir::new()?;
    existing_targets_preserve_modes(existing_mixed.path(), 0o640, 0o600, 0o640)?;

    let new_dashboard = TempDir::new()?;
    let new_agents = TempDir::new()?;
    new_outputs_are_private(new_dashboard.path(), new_agents.path())?;
    Ok(())
}
