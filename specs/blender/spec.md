# blender Specification

[← All specifications](../README.md)

## Purpose

The `blender` capability exposes the installed Blender CLI through an MCP server.
Blender and its Python scripts run with host privileges.

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->

## Capability overview

| Requirement | Scenarios |
| --- | ---: |
| [BLENDER-001 Blender CLI execution](#requirement-blender-001-blender-cli-execution) | 5 |

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->

## Requirements

### Requirement: BLENDER-001 Blender CLI execution

The server SHALL expose the installed Blender CLI through `blender_command`,
passing caller arguments literally and returning the process result. It SHALL
support Blender's unrestricted Python execution with host privileges.

#### Scenario: (BLENDER-001-a) Literal CLI arguments
- **WHEN** a caller supplies Blender arguments, including empty strings, spaces, shell metacharacters or Python options
- **THEN** the installed `blender` receives those arguments in order without added flags or shell interpretation
- **Implementation:** [`blender_command`](../../blender-mcp/src/main.rs)
- **Tests:** [`literal_arguments_cwd_and_results_over_stdio`](../../blender-mcp/tests/e2e_stdio.rs)

#### Scenario: (BLENDER-001-b) Request working directory
- **WHEN** a caller omits `cwd`, supplies an existing directory, or supplies an invalid directory
- **THEN** Blender runs in the server's working directory or the supplied directory respectively, and an invalid directory returns an `Invalid cwd` error
- **Implementation:** [`blender_command`](../../blender-mcp/src/main.rs)
- **Tests:** [`literal_arguments_cwd_and_results_over_stdio`](../../blender-mcp/tests/e2e_stdio.rs)

#### Scenario: (BLENDER-001-c) Process output and exit status
- **WHEN** Blender exits successfully or unsuccessfully after writing to stdout and stderr
- **THEN** the caller receives its output streams and exit status
- **Implementation:** [`blender_command`](../../blender-mcp/src/main.rs)
- **Tests:** [`literal_arguments_cwd_and_results_over_stdio`](../../blender-mcp/tests/e2e_stdio.rs)

#### Scenario: (BLENDER-001-d) Headless Python
- **WHEN** a caller invokes installed Blender in background mode with a Python expression
- **THEN** Blender executes the expression and its output and successful exit status reach the caller
- **Implementation:** [`blender_command`](../../blender-mcp/src/main.rs)
- **Tests:** [`real_blender_headless_python_when_installed`](../../blender-mcp/tests/e2e_stdio.rs) (conditional on Blender being installed on PATH)

#### Scenario: (BLENDER-001-e) Tool discovery
- **WHEN** an MCP client lists the server's tools
- **THEN** discovery exposes `blender_command` with required string-array `args` and an optional `cwd`
- **Implementation:** [`BlenderServer`](../../blender-mcp/src/main.rs)
- **Tests:** [`literal_arguments_cwd_and_results_over_stdio`](../../blender-mcp/tests/e2e_stdio.rs)
