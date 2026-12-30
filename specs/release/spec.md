# release Specification

[← All specifications](../README.md)

## Purpose

The public release workflow validates release tags and packages the published
executables with their public documentation into operating-system-specific
release archives.

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->

## Capability overview

| Requirement | Scenarios |
| --- | ---: |
| [RELEASE-001 Safe release archive packaging](#requirement-release-001-safe-release-archive-packaging) | 3 |

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->

## Requirements

### Requirement: RELEASE-001 Safe release archive packaging

The release workflow SHALL accept a nonempty release tag only when every
character is an ASCII letter, digit, dot, underscore or hyphen, and SHALL treat
the tag value as data rather than shell input. It SHALL stage the named release
executables together with unchanged `README.md` and `LICENSE`, excluding other
workspace files. It SHALL package the staged public assets into an archive named
for the release tag and matrix operating system: `.tar.gz` for Linux/macOS and
`.zip` for Windows.

#### Scenario: (RELEASE-001-a) Release tags are validated without shell evaluation
- **WHEN** a release job receives a tag made only of ASCII letters, digits, dot, underscore and hyphen, or a tag containing a disallowed character or shell syntax
- **THEN** it accepts the allowed tag, rejects the other values before packaging, and never executes commands embedded in a tag
- **Implementation:** [Release workflow](../../.github/workflows/release.yml)
- **Tests:** [Release workflow E2E](../../cmd-mcp/tests/integration/release_workflow.rs)

#### Scenario: (RELEASE-001-b) Linux archives contain only staged public assets
- **WHEN** Linux release packaging runs with the named release executables, `README.md`, `LICENSE` and unrelated private workspace files present
- **THEN** the tag-and-matrix-named TAR.GZ contains every named executable and both documents with unchanged contents, and excludes private or unexpected files
- **Implementation:** [Release workflow](../../.github/workflows/release.yml)
- **Tests:** [Release workflow E2E](../../cmd-mcp/tests/integration/release_workflow.rs)

#### Scenario: (RELEASE-001-c) Windows archives contain only staged public assets
- **WHEN** Windows release packaging runs with the named `.exe` files, `README.md`, `LICENSE` and unrelated private workspace files present
- **THEN** the tag-and-matrix-named ZIP contains every named executable and both documents with unchanged contents, and excludes private or unexpected files
- **Implementation:** [Release workflow](../../.github/workflows/release.yml)
- **Tests:** [`windows_zip_archive_contains_only_staged_public_assets_when_pwsh_is_available`](../../cmd-mcp/tests/integration/release_workflow.rs) (conditional on `pwsh`; explicitly skips when unavailable, uses synthetic `.exe` fixture payloads with the workflow's external Bash/PowerShell processes, and does not qualify execution on an actual Windows or GitHub Actions runner)
