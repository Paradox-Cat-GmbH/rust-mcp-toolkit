# spec-mcp Specification

[← All specifications](../README.md)

## Purpose

The `spec-mcp` capability provides a self-describing specification workflow
with server-owned authorities, read-only discovery/selection, marker setup and
overview-repairing validation commands through a native CLI and thin MCP adapter over the MCP
boundary. It derives scenario coverage from explicit requirement-and-scenario
test evidence comments without requiring OpenSpec.

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->

## Capability overview

| Requirement | Scenarios |
| --- | ---: |
| [SPEC-001 Normal specification repository](#requirement-spec-001-normal-specification-repository) | 3 |
| [SPEC-002 Test evidence comments](#requirement-spec-002-test-evidence-comments) | 4 |
| [SPEC-003 Deterministic coverage calculations](#requirement-spec-003-deterministic-coverage-calculations) | 3 |
| [SPEC-004 Overview consistency validation](#requirement-spec-004-overview-consistency-validation) | 6 |
| [SPEC-005 MCP listing and validation tools](#requirement-spec-005-mcp-listing-and-validation-tools) | 12 |
| [SPEC-006 Marker-aware reconciliation instruction](#requirement-spec-006-marker-aware-reconciliation-instruction) | 3 |
| [SPEC-007 Roadmap-backed implementation references](#requirement-spec-007-roadmap-backed-implementation-references) | 10 |
| [SPEC-008 Activation marker setup](#requirement-spec-008-activation-marker-setup) | 3 |
| [SPEC-009 Server-owned workflow authority](#requirement-spec-009-server-owned-workflow-authority) | 4 |
| [SPEC-010 CLI frontends](#requirement-spec-010-cli-frontends) | 3 |
| [SPEC-011 Safe repository filesystem IO](#requirement-spec-011-safe-repository-filesystem-io) | 8 |

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->

## Requirements

### Requirement: SPEC-001 Normal specification repository

The repository SHALL store authoritative capability specifications under a
top-level `specs/` directory, with `specs/README.md` as the single overview and
`specs/<capability>/spec.md` as each capability contract.

#### Scenario: (SPEC-001-a) List discovers normal capability specifications
- **WHEN** the validator scans a repository containing a valid `specs/README.md` and capability spec files
- **THEN** the list contains every capability exactly once with its normalized relative path and purpose
- **Implementation:** [`repository::build_repository`](../../spec-mcp/src/spec_engine/repository.rs)
- **Tests:** [`spec_mcp_lists_compact_capabilities`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-001-b) OpenSpec artifacts are not required
- **WHEN** the repository contains normal specs but no `openspec/` directory
- **THEN** the listing family and validation operate without reading or requiring OpenSpec configuration, schemas, or change artifacts
- **Implementation:** [`root`](../../spec-mcp/src/lib.rs), [`repository::build_repository`](../../spec-mcp/src/spec_engine/repository.rs)
- **Tests:** [`spec_mcp_lists_compact_capabilities`](../../spec-mcp/tests/e2e_stdio.rs), [`spec_mcp_repairs_stale_overview`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-001-c) Missing THEN bullet prevents writes
- **WHEN** a capability spec omits a required scenario THEN bullet
- **THEN** validation returns a structured error and leaves the capability spec and generated overview unchanged
- **Implementation:** [`parse_spec_file`](../../spec-mcp/src/spec_engine/spec_parser/mod.rs), [`finish_scenario`](../../spec-mcp/src/spec_engine/spec_parser/mod.rs)
- **Tests:** [`spec_mcp_rejects_malformed_spec_without_writing_overview`](../../spec-mcp/tests/e2e_stdio.rs)

### Requirement: SPEC-002 Test evidence comments

The framework SHALL recognize structured comments immediately above
production-boundary tests only as compact blocks: one `// Requirement: (REQUIREMENT-ID) | specs/<capability>/spec.md#requirement-<anchor>` record with
`// concise requirement/scenario behavior description` followed by one or more
`// Scenario: (REQUIREMENT-ID-a) | specs/<capability>/spec.md#scenario-<anchor>` records each with
`// concise requirement/scenario behavior description`. Requirement and Scenario records SHALL be consecutive `//` lines, not Markdown list items, and outside fenced code blocks and not inside block comments or string literals via lexical masking; leading indentation is allowed and authors should align each comment with its associated test declaration, but indentation is not validated. The first line combines code and link via exact ` | ` and the second raw comment line carries a consecutive nonempty concise description (no exact-title or ` — ` requirement, em dash is ordinary punctuation; reserved/missing/empty descriptions fail/no direct credit). Recognized test attributes may intervene only between the complete documentation set and the test. One Requirement 2-line record followed by 1+ Scenario 2-line records constitutes a group; repeat requirement groups when needed and all groups SHALL precede a single documentation set. Every credited test SHALL then carry exactly one consecutive ordered set describing the whole test, including tests with multiple Requirement/Scenario groups, after all groups: nonempty `// Proves:` without requirement/scenario IDs, nonempty `// Flow:` last, all groups first, consecutive/attached. Any noncanonical/missing/empty/misordered/interrupted (blank line, unrelated comment, title-shaped `// … — …` comment, or code `let x = 1;` between `// Flow:` and test attribute/function) line, ID-bearing `Proves`, or noncanonical label SHALL fail closed through generic conformance checks; blank/unrelated/title-shaped/code interruptions get no direct coverage, but a later independent valid block can still be credited while overall validation remains `valid:false` due to the earlier issue. Multi-scenario tests SHALL have all Requirement/Scenario groups precede the single `// Proves:`/`// Flow:` set, and that single set describes the whole test, including tests with multiple Requirement/Scenario groups. The parser SHALL classify Rust tests under `tests/` and Kotlin tests under `src/test`, `src/androidTest`, `src/commonTest`, `src/testFixtures` with lexical masking. The `Link` SHALL be repository-relative and resolve to an exact unique scenario via requirement ID (or scenario code) plus exact spec path and anchor; second-line descriptions are not part of identity and em dash is ordinary punctuation; reserved/missing/empty descriptions fail/no direct credit. Each valid Scenario record populates that one scenario's `direct_tests` array and `direct` state; scenarios without valid records remain `uncovered`. The legacy `// Spec: (REQUIREMENT-ID) specs/<capability>/spec.md#scenario-<anchor>` pair and the old labeled `// Requirement: (ID)` / `// - Link:` / `// - Desc:` 3-line blocks are unsupported and SHALL fail validation. Requirement-only, mismatched, fuzzy, legacy, missing, unknown, or ambiguous markers SHALL fail validation. Every `#### Scenario:` heading SHALL be `#### Scenario: (REQUIREMENT-ID-a) Title` with stable lowercase suffix `a`..`z`,`aa`.. by current order for the initial migration and never renumbered later; the Markdown anchor SHALL be derived from `Title` only, excluding the code prefix, and the parser SHALL validate code uniqueness, requirement prefix, syntax, and missing code.

#### Scenario: (SPEC-002-a) Scenario evidence is classified
- **WHEN** a production-boundary test carries a labeled Requirement record and one or more Scenario records with exact requirement ID, linked spec path/anchor, and scenario code/path/anchor plus consecutive nonempty concise second-line descriptions (leading indentation is allowed and should align with the test declaration, but is not validated; no exact-title or ` — ` requirement, em dash ordinary punctuation) and is immediately followed by the single consecutive ordered `// Proves:`/`// Flow:` set with correct content, consecutiveness, and placement before the test attribute/function
- **THEN** validation records the test in `direct_tests`, assigns the scenario the `direct` state, and includes it in the covered count
- **Implementation:** [`scan_test_annotations`](../../spec-mcp/src/spec_engine/evidence/scan.rs), [`scan_single_file`](../../spec-mcp/src/spec_engine/evidence/scan.rs)
- **Tests:** [`spec_mcp_lists_kotlin_android_test_evidence`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-002-b) Legacy evidence markers are rejected
- **WHEN** a production-boundary test uses an old `// Spec:` evidence-level or path/anchor marker instead of the labeled Requirement/Scenario block
- **THEN** validation returns a structured legacy-marker error, does not count the test, and leaves generated files unchanged
- **Implementation:** [`parse_requirement_record`](../../spec-mcp/src/spec_engine/evidence/records.rs), [`parse_scenario_record`](../../spec-mcp/src/spec_engine/evidence/records.rs), [`validate`](../../spec-mcp/src/spec_engine/repository.rs)
- **Tests:** [`spec_mcp_rejects_invalid_evidence_without_writing_overview`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-002-c) Invalid evidence fails validation
- **WHEN** a labeled block has a missing or malformed Requirement/Scenario record, an unknown or ambiguous requirement/scenario pair (identity is requirement ID or scenario code plus exact spec path and anchor; em dash ordinary punctuation), appears outside a recognized test boundary or with broken adjacency/list/fence/lexical placement, has missing/empty/reserved second-line descriptions or missing/empty/misordered/interrupted (blank, unrelated, title-shaped, or code `let x = 1;` between `// Flow:` and test attribute/function) or ID-bearing `Proves` docs, uses old noncanonical label, or has multi-scenario groups not all preceding the single `// Proves:`/`// Flow:` set
- **THEN** validation returns a structured error and does not count the invalid reference
- **Implementation:** [`scan_single_file`](../../spec-mcp/src/spec_engine/evidence/scan.rs), [`apply_annotation`](../../spec-mcp/src/spec_engine/evidence/apply.rs)
- **Tests:** [`spec_mcp_rejects_invalid_evidence_without_writing_overview`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-002-d) Kotlin Android test evidence is classified
- **WHEN** a Kotlin test under `src/test`, `src/androidTest`, `src/commonTest` or `src/testFixtures` carries a labeled Requirement/Scenario block above a recognized test function, including a class-scoped block whose comments are aligned with the declaration
- **THEN** listing and validation include the Kotlin test path and function symbol as direct evidence
- **Implementation:** [`collect_source_files`](../../spec-mcp/src/spec_engine/io.rs), [`is_test_boundary`](../../spec-mcp/src/spec_engine/evidence/source.rs), [`function_symbol`](../../spec-mcp/src/spec_engine/evidence/source.rs)
- **Tests:** [`spec_mcp_lists_kotlin_android_test_evidence`](../../spec-mcp/tests/e2e_stdio.rs)

### Requirement: SPEC-003 Deterministic coverage calculations

The framework SHALL calculate scenario evidence and coverage solely from parsed
capability specs and valid linked requirement-and-scenario test comments.
`Covered` SHALL count direct scenarios, `Tests:none` SHALL count scenarios without valid
evidence, and
`Coverage` SHALL be direct scenarios divided by total scenarios, with percentages
rounded to the nearest whole number. Each capability spec SHALL contain exactly one exact canonical physical H1 `# <capability> Specification` as a physical line (line ending excluded, no leading/trailing spaces) and exactly one exact standalone `[← All specifications](../README.md)` immediately after that H1 (`# <capability> Specification\n\n[← All specifications](../README.md)\n\n`) outside the marker-wrapped `## Capability overview` table; the generated `## Capability overview` marker block SHALL contain only the `## Capability overview` heading and the requirement table with exactly one linked row per requirement and no backlink. `validate` SHALL automatically restore/move missing, duplicate, misplaced, or stale inside-block exact standalone links to exactly one top link with deterministic spacing, preserve leading content before the H1 (backlink follows H1 seam, not prefix), preserve unrelated multi-blank curated content outside markers and indented or fenced backlink examples (exact line only, indented/fenced preserved), and leave second validation stable (`repaired:false`). Each requirement row SHALL link `<requirement ID> <title>` to the
requirement anchor and render only its scenario count. The generated top-level
capability dashboard SHALL render `Requirements` and `Scenarios` count columns
for every capability without a totals row. Generated files SHALL NOT render
covered counts, coverage percentages, evidence details, or implementation
percentages; calculated covered counts and coverage are returned only by
`validate` totals and the listing tools. `specs/README.md` SHALL contain no
generated Table of Contents.

#### Scenario: (SPEC-003-a) Generated overview counts are reproducible
- **WHEN** the same specs and test comments are validated more than once
- **THEN** the per-requirement capability tables, per-capability requirement and scenario counts, returned totals, and calculated hierarchy are byte-for-byte reproducible
- **Implementation:** [`finalize_metrics`](../../spec-mcp/src/spec_engine/repository.rs), [`render_capability_spec`](../../spec-mcp/src/spec_engine/rendering/capability.rs), [`render_overview`](../../spec-mcp/src/spec_engine/rendering/overview.rs)
- **Tests:** [`spec_mcp_repairs_stale_overview`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-003-b) Capability requirement overview is generated
- **WHEN** validation processes a valid capability spec with one or more requirements and scenarios, including a stale inside-block `[← All specifications](../README.md)` link, missing, duplicate, or misplaced exact standalone links, or leading content before the canonical H1
- **THEN** every capability spec contains exactly one exact canonical H1 and exactly one exact standalone `[← All specifications](../README.md)` immediately after that H1 outside the marker-wrapped requirement overview table, the generated table contains one row per requirement, links each row to its requirement anchor, reports only the requirement's scenario count without covered or coverage columns, contains no backlink, migrates any stale inside-block or misplaced links to exactly one top link with deterministic spacing (`H1\n\n[← All specifications](../README.md)\n\n`), preserves leading content before the H1, preserves unrelated multi-blank curated content outside markers and indented or fenced backlink examples, and refreshes the generated table without changing requirement prose; second validation is stable and overall README remains ToC-free
- **Implementation:** [`render_capability_spec`](../../spec-mcp/src/spec_engine/rendering/capability.rs), [`render_capability_overview`](../../spec-mcp/src/spec_engine/rendering/capability.rs), [`write_atomically`](../../spec-mcp/src/spec_engine/io.rs)
- **Tests:** [`spec_mcp_repairs_stale_overview`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-003-c) Implementation percentage is absent
- **WHEN** the overview is generated or validated
- **THEN** it contains no implementation-percentage column or implementation-percentage total
- **Implementation:** [`render_overview`](../../spec-mcp/src/spec_engine/rendering/overview.rs)
- **Tests:** [`spec_mcp_repairs_stale_overview`](../../spec-mcp/tests/e2e_stdio.rs)

### Requirement: SPEC-004 Overview consistency validation

The `validate` tool SHALL recompute and atomically update each capability spec's
generated requirement table and the overview's dashboard requirement and
scenario counts from the current specs, while preserving unrelated overview
content and all capability requirement prose. Per-capability requirement and
scenario counts SHALL be rendered in the dashboard; covered counts, coverage,
uncovered scenarios, linked scenario test evidence, and other detail remain
available through `validate` totals, `list_scenarios`, and the calculated
hierarchy exposed by the listing tools. Validation SHALL replace a legacy
overview description that mentions coverage with the coverage-free
description. The overview SHALL contain no generated Table of Contents
and does not render global gap or scenario-evidence sections. It SHALL not write
any other repository file beyond the generated capability overview sections in
`specs/<capability>/spec.md`, generated `specs/README.md` sections and, when
`specs/roadmap.md` exists, its marker-wrapped per-milestone roadmap block. Validation
SHALL remove the old owned inline roadmap block from `specs/README.md` without
parsing it as authoritative. The separate roadmap file's milestones and tasks
and all curated content SHALL be preserved. If the optional roadmap file is
absent, validation SHALL retain the no-roadmap behavior without fabricating a
roadmap file or inline tasks. Capability specs SHALL use the marker-wrapped
generated table representation, and validation SHALL refresh that section from
the calculated requirements. Each capability spec SHALL contain exactly one exact canonical physical H1 `# <capability> Specification` as a physical line (line ending excluded, no leading/trailing spaces); missing, noncanonical (trailing spaces/incomplete), or duplicate canonical H1 is invalid and prevents all generated writes. An incomplete or duplicated capability overview
marker is an error before any generated file is written. All other overview and
capability-spec headings, prose, tables, and rows SHALL be preserved outside
those generated sections.

#### Scenario: (SPEC-004-a) Stale dashboard counts are repaired
- **WHEN** a capability is added, removed, renamed, or its requirements or scenarios change without regenerating the dashboard, or the dashboard still contains legacy covered/coverage columns, a totals row, or the legacy coverage description
- **THEN** validation rewrites the generated dashboard to the requirement and scenario count columns without a totals row or coverage, replaces the legacy description, reports the repair, and returns the freshly validated result with calculated coverage totals
- **Implementation:** [`validate`](../../spec-mcp/src/spec_engine/repository.rs), [`write_atomically`](../../spec-mcp/src/spec_engine/io.rs)
- **Tests:** [`spec_mcp_repairs_stale_overview`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-004-b) Calculated evidence is not rendered in overview
- **WHEN** a scenario's test evidence annotations change and validation updates the overview
- **THEN** the calculated hierarchy contains the direct test evidence and counts while the overview renders only the `Requirements` and `Scenarios` count columns without covered counts, coverage, or scenario-evidence sections
- **Implementation:** [`validate`](../../spec-mcp/src/spec_engine/repository.rs), [`render_overview`](../../spec-mcp/src/spec_engine/rendering/overview.rs)
- **Tests:** [`spec_mcp_repairs_stale_overview`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-004-c) Related specifications block is removed
- **WHEN** validation processes an overview containing the legacy Related specifications block and unrelated custom content
- **THEN** validation removes the Related heading, markers, and block content, preserves unrelated custom content, and leaves the overview unchanged on repeated validation
- **Implementation:** [`remove_legacy_related_sections`](../../spec-mcp/src/spec_engine/rendering/overview.rs), [`render_overview`](../../spec-mcp/src/spec_engine/rendering/overview.rs)
- **Tests:** [`spec_mcp_repairs_roadmap_overview`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-004-d) Invalid input prevents generated writes
- **WHEN** a spec or test evidence comment is malformed or unresolved, a capability spec has a missing, noncanonical, or duplicate exact canonical H1, or a required repository input has a symlinked parent or leaf
- **THEN** validation returns structured errors and leaves every generated file unchanged
- **Implementation:** [`validate`](../../spec-mcp/src/spec_engine/repository.rs)
- **Tests:** [`spec_mcp_rejects_invalid_evidence_without_writing_overview`](../../spec-mcp/tests/e2e_stdio.rs), [`spec_mcp_rejects_malformed_spec_without_writing_overview`](../../spec-mcp/tests/e2e_stdio.rs), [`spec_mcp_accumulates_capability_preparation_failures`](../../spec-mcp/tests/e2e_stdio.rs), [`request_root_rejects_symlinked_repository_paths`](../../spec-mcp/tests/safe_io.rs), [`temporary_named_directories_are_traversed_and_symlinks_rejected`](../../spec-mcp/tests/safe_io.rs)

#### Scenario: (SPEC-004-e) Malformed legacy roadmap markers prevent writes
- **WHEN** `specs/README.md` contains an unmatched or duplicated owned legacy roadmap marker
- **THEN** validation returns a structured overview error and leaves both the generated overview and separate roadmap unchanged
- **Implementation:** [`remove_legacy_roadmap_sections`](../../spec-mcp/src/spec_engine/rendering/overview.rs), [`validate`](../../spec-mcp/src/spec_engine/repository.rs)
- **Tests:** [`spec_mcp_rejects_malformed_roadmap_without_writing`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-004-f) Capability gap state remains available
- **WHEN** a capability scenario has no valid evidence
- **THEN** the calculated hierarchy and listing tools retain its uncovered state, covered counts, and coverage while the overview renders only requirement and scenario counts without coverage or an uncovered-scenario list
- **Implementation:** [`finalize_metrics`](../../spec-mcp/src/spec_engine/repository.rs), [`render_overview`](../../spec-mcp/src/spec_engine/rendering/overview.rs)
- **Tests:** [`spec_mcp_lists_compact_capabilities`](../../spec-mcp/tests/e2e_stdio.rs), [`spec_mcp_repairs_stale_overview`](../../spec-mcp/tests/e2e_stdio.rs)

### Requirement: SPEC-005 MCP listing and validation tools

In direct mode the `spec-mcp` binary SHALL expose exactly one `spec_command` args-only MCP tool
over supported transports, executing the trusted `spec-cli` companion. Existing
operation names in the scenarios below denote CLI operations: underscored names
map to kebab-case command names and selector/cwd fields map to long flags.
Structured response and issues-only assertions refer to native YAML stdout,
inside real process status/stdout/stderr presentation, not the outer MCP envelope. Codemode is governed by CMD-017.
`list` SHALL remain an explicit CLI alias for `list-capabilities`; neither command
SHALL return the old nested `RepositoryView`.
Successful capability listing SHALL return only compact capability summaries
with a stable capability code and spec path, title, purpose,
requirement/scenario/covered/uncovered counts, and coverage, plus compact
aggregate totals. It SHALL not nest requirements, scenarios, direct tests, or
roadmap details. `list_requirements` SHALL require an exact `capability_code`
and return only that capability summary plus requirement summaries containing
the requirement id, title, scenario count, covered/uncovered counts, and
coverage. It SHALL not nest scenarios, direct tests, or roadmap details.
`list_scenarios` SHALL require an exact `requirement_code` and return that
requirement's capability context plus only its scenario records, including `code`, `name` (title), `anchor`, state, `direct_tests`, and `implementation_roadmap` fields where `code` is the stable `(REQUIREMENT-ID-a)` and `name` remains the title without code. Duplicate
requirement IDs SHALL be reported as ambiguous rather than resolved by choosing
one. Missing or unknown selectors, ambiguous requirement codes, invalid `cwd`,
or repositories that cannot be listed SHALL return an issues-only response with
no `valid`, `repaired`, `repository`, or `failure` fields. All listing tools
SHALL remain read-only, use the same request-root and `--allow-repo`
authorization behavior, and SHALL not enforce the validate-only root
`AGENTS.md` policy.

`validate` SHALL return structured validation issues with `valid`, `repaired`, complete `issues`, and `failure` (`failure: null` on success, non-null actionable `failure` mirroring the first deterministic error's `path`/`line`/`message`/`fix` on invalid), SHALL enforce the exact activation marker in root `AGENTS.md`, SHALL update only generated capability overview tables, generated overview sections, and the roadmap file's generated roadmap block, and SHALL not execute product tests or unrelated external commands. When repository calculation is available it SHALL return only overall aggregate totals `requirement_count`, `scenario_count`, `covered_count`, `uncovered_count`, `coverage` and SHALL NOT return the detailed repository/capability/requirement/scenario/direct-test/roadmap hierarchy; detailed data SHALL remain available through `list-capabilities`, `list-requirements`, and `list-scenarios`. For early invalid `cwd`/authorization with no repository calculation, `totals` MAY be absent or `null` rather than fabricated. Invalid request failures, including invalid `cwd`, SHALL use the same failure shape. CLI/authority guidance SHALL document this compact response contract.
The only exception is
the bounded `git remote get-url origin` lookup required to authorize the selected
repository when one or more `--allow-repo` values are configured. All listing
tools and `validate` SHALL accept an optional request `cwd`; when omitted, they SHALL use the
canonicalized MCP server process working directory, and when supplied, they SHALL use the
canonicalized request directory for that request only. The server SHALL accept
repeatable `--allow-repo OWNER/REPO|HOST/OWNER/REPO` startup values; when one or
more are supplied, each selected request directory SHALL resolve through its
`origin` remote to one of those identities before listing or validation. With
no `--allow-repo` values, the repository gate SHALL not run.

Workflow authority SHALL require successful validation through the CLI/MCP
command interface in acceptance criteria for repositories using spec-mcp.

Every specification CLI operation, including authorities, setup, discovery, task selection,
reconciliation and validation, SHALL present its complete structured stdout as
shared readable YAML text rather than a JSON document. In direct mode MCP SHALL report actual
process status and labeled stdout/stderr; codemode follows CMD-017. Multiline instructions
and examples SHALL use physical literal-block lines where representable. Field
names, types, scoped data, authorization and filesystem effects remain unchanged.

#### Scenario: (SPEC-005-l) Readable specification responses
- **WHEN** a client requests workflow authority and capability discovery
- **THEN** the complete structured response uses readable YAML fields and physical instruction lines without a JSON wrapper, preserving version and discovery values
- **Implementation:** [CLI serialization](../../spec-mcp/src/lib.rs), [`serialize_cli_structured`](../../cmd-mcp/src/output.rs)
- **Tests:** [`readable_authority_text`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-005-a) List capabilities returns compact summaries
- **WHEN** an MCP client calls `list` or `list_capabilities` against a repository with valid specs
- **THEN** the tool returns only capability summaries and compact aggregate counts, without nested requirements, scenarios, direct tests, roadmap details, or validation status fields
- **Implementation:** [CLI dispatch](../../spec-mcp/src/lib.rs), [`list_capabilities`](../../spec-mcp/src/spec_engine/queries.rs)
- **Tests:** [`spec_mcp_lists_compact_capabilities`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-005-b) Capability-scoped requirements are returned
- **WHEN** an MCP client calls `list_requirements` with an exact `capability_code`
- **THEN** the tool returns that capability summary and only its requirement summaries, without nested scenarios, direct tests, or roadmap details
- **Implementation:** [CLI dispatch](../../spec-mcp/src/lib.rs), [`list_requirements`](../../spec-mcp/src/spec_engine/queries.rs)
- **Tests:** [`spec_mcp_lists_compact_capabilities`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-005-c) Requirement-scoped scenarios preserve evidence
- **WHEN** an MCP client calls `list_scenarios` with an exact `requirement_code`
- **THEN** the tool returns that requirement's capability context and scenario records with their direct or uncovered state, direct tests, and implementation roadmap references
- **Implementation:** [CLI dispatch](../../spec-mcp/src/lib.rs), [`list_scenarios`](../../spec-mcp/src/spec_engine/queries.rs)
- **Tests:** [`spec_mcp_lists_compact_capabilities`](../../spec-mcp/tests/e2e_stdio.rs), [`spec_mcp_repairs_roadmap_overview`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-005-d) List selectors fail closed
- **WHEN** a listing request omits a required selector, names an unknown capability or requirement, or selects a duplicate requirement code
- **THEN** the tool returns an issues-only response without choosing a fuzzy match, falling back to the process cwd, or exposing a partial listing
- **Implementation:** [`list_requirements`](../../spec-mcp/src/spec_engine/queries.rs), [`list_scenarios`](../../spec-mcp/src/spec_engine/queries.rs)
- **Tests:** [`spec_mcp_lists_compact_capabilities`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-005-e) List capabilities omits roadmap details
- **WHEN** a repository has roadmap-backed implementation references and an MCP client calls `list_capabilities`
- **THEN** the capability summaries remain compact without roadmap fields while the selected scenario listing retains its implementation roadmap records
- **Implementation:** [`list_capabilities`](../../spec-mcp/src/spec_engine/queries.rs), [`list_scenarios`](../../spec-mcp/src/spec_engine/queries.rs)
- **Tests:** [`spec_mcp_repairs_roadmap_overview`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-005-f) Validate repairs the generated overview
- **WHEN** an MCP client calls `validate` against a repository with a stale overview
- **THEN** the tool repairs generated capability requirement tables and the generated overview, then returns compact overall totals and repair status with `valid`/`repaired`/`issues`/`failure` without serializing the detailed hierarchy
- **Implementation:** [CLI dispatch](../../spec-mcp/src/lib.rs), [`validate`](../../spec-mcp/src/spec_engine/repository.rs)
- **Tests:** [`spec_mcp_repairs_stale_overview`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-005-g) Validate failures expose the first issue and an actionable fix
- **WHEN** an MCP client calls `validate` and the repository or request is invalid
- **THEN** the response retains every structured issue and exposes a non-null `failure` mirroring the first deterministic error's path, line, and message with a specific non-empty fix and, when repository calculation exists, compact overall totals without serializing the detailed hierarchy; early invalid `cwd`/authorization with no repository calculation MAY have `totals` absent/null rather than fabricated, while a successful response exposes `failure: null` and compact totals
- **Implementation:** [`validation_response`](../../spec-mcp/src/spec_engine/diagnostics.rs), [`error_issue`](../../spec-mcp/src/spec_engine/diagnostics.rs)
- **Tests:** [`spec_mcp_rejects_invalid_evidence_without_writing_overview`](../../spec-mcp/tests/e2e_stdio.rs), [`spec_mcp_accumulates_capability_preparation_failures`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-005-h) Request cwd selects the spec repository
- **WHEN** an MCP client supplies `cwd` for a listing tool or `validate`, including a genuine linked worktree whose `.git` entry is a file and a selected repository with symlinked content paths
- **THEN** the tool reads and, for validation, repairs only that canonical request repository independently of the server startup directory; symlinked content paths are rejected rather than followed, an invalid cwd returns a structured error without fallback, and a list error contains `issues` without `valid`, `repaired`, `repository`, or `failure` fields
- **Implementation:** [CLI request scope](../../spec-mcp/src/lib.rs)
- **Tests:** [`spec_mcp_enforces_allow_repo_for_request_cwd`](../../spec-mcp/tests/e2e_stdio.rs), [`request_root_rejects_symlinked_repository_paths`](../../spec-mcp/tests/safe_io.rs)

#### Scenario: (SPEC-005-i) Request allow-repo authorizes the selected repository
- **WHEN** the server starts with `--allow-repo owner/repo` and an MCP client supplies a `cwd` whose effective Git origin is `https://github.com/owner/repo.git`, including a linked worktree-specific origin and inherited Git repository/config overrides
- **THEN** every listing tool and `validate` operates on that request repository, inherited `GIT_*` overrides cannot replace its origin, and a mismatched or invalid origin returns a structured error without raw URL or Git diagnostic disclosure, fallback, or overview writes
- **Implementation:** [CLI authorization](../../spec-mcp/src/lib.rs), [`normalize_allowed_repos`](../../git-support/src/lib.rs)
- **Tests:** [`spec_mcp_enforces_allow_repo_for_request_cwd`](../../spec-mcp/tests/e2e_stdio.rs), [`authorization_ignores_git_overrides_and_redacts_origins`](../../spec-mcp/tests/safe_io.rs)

#### Scenario: (SPEC-005-j) Validate rejects missing or inexact activation marker without writes
- **WHEN** root `AGENTS.md` lacks the exact strengthened activation paragraph, including missing, weaker, indented, quoted, fenced or HTML-commented examples
- **THEN** `validate` returns structured issues before writing any generated capability table, overview section, or separate roadmap block
- **Implementation:** [`validate_agents_policy`](../../spec-mcp/src/spec_engine/repository.rs), [`validate`](../../spec-mcp/src/spec_engine/repository.rs)
- **Tests:** [`exact_activation_gate`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-005-k) List remains usable when AGENTS validation policy is invalid
- **WHEN** the root `AGENTS.md` violates the validate-only activation-marker gate
- **THEN** the compact capability listing family still returns capability summaries read-only, while `validate` remains the operation that reports the policy issue
- **Implementation:** [`list_capabilities`](../../spec-mcp/src/spec_engine/queries.rs), [`validate_agents_policy`](../../spec-mcp/src/spec_engine/repository.rs)
- **Tests:** [`exact_activation_gate`](../../spec-mcp/tests/e2e_stdio.rs)

### Requirement: SPEC-006 Marker-aware reconciliation instruction

The direct `reconcile` command SHALL return the versioned canonical on-demand audit
procedure, run ONLY when explicitly requested by the user to reconcile implied spec
changes or test coverage linkages since the last reconciliation. During normal code
authoring agents SHALL update affected specs and test coverage linkages directly and
run `validate` without running `reconcile`. The procedure is for the agent to execute
with normal repository/Git/discovery/editing/validation tools; it
SHALL NOT claim to have executed an audit or mutate sources/markers. The procedure
SHALL read `specs/.reconcile-marker`, expecting that marker commits may be
squash-merged so the recorded full SHA may no longer exist in Git history: when
the recorded SHA exists in current Git history it SHALL use that commit, otherwise
it SHALL resolve the effective base from the commit that last added or updated
`specs/.reconcile-marker` in history and report that squash-resolved base. If the
marker is missing, malformed, or has no commit history yet, it SHALL resolve a
deterministic base from the default branch (`main` or `master`, whichever exists)
and report that initialization choice or report a blocker without silently
substituting an unrelated base. It SHALL audit that range through HEAD plus
staged, unstaged and untracked changes. It SHALL
require two complete interleaved audit/repair passes: **Spec→tests** first, then
**Tests→spec**. The first inspects each existing scenario against applicable
production-boundary E2E setup/calls/assertions/cleanup and immediately adds exact
missing canonical evidence without duplication when coverage is objective. The
second inspects each applicable production-boundary test's Flow/body and Proves,
immediately links existing covering scenarios or authors missing behavior using
`spec_auth` only when objectively demonstrated at a production/user-facing
boundary. Ambiguous mapping or wording SHALL be reported rather than guessed.
Each pass SHALL continue after every repair over the complete range plus working
tree, preserving unrelated edits, curated roadmap content, stable identities and
existing prose except objectively necessary definitions/corrections, never
casually broadening requirements. Objective navigation, evidence docs/links and
roadmap references SHALL be repaired as found; generated mechanics SHALL be
delegated to validate. The procedure SHALL require validation after both full
passes, rechecking affected conclusions after repair, and permit marker
advancement to audited HEAD only after complete successful audit/validation with
no unresolved judgment or blocker. It SHALL report prior marker, effective
range/HEAD, working-tree scope, both passes, repairs and validation result.

#### Scenario: (SPEC-006-a) Reconcile uses the last marker
- **WHEN** an agent calls reconcile
- **THEN** its instruction says to run the audit only when explicitly requested by the user to reconcile implied spec changes or test coverage linkages since the last reconciliation, not during normal authoring, and requires auditing from the recorded marker SHA when reachable or from the commit that last added/updated `specs/.reconcile-marker` after a squash merge, falling back to `main` or `master` merge-base when absent/malformed, through HEAD plus staged, unstaged and untracked changes rather than silently substituting an unrelated base
- **Implementation:** [`reconcile`](../../spec-mcp/src/authority.rs)
- **Tests:** [`workflow_authorities_and_inventory`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-006-b) Reconcile authors missing spec prose for objectively demonstrated behavior
- **WHEN** an agent calls reconcile for its audit procedure
- **THEN** the instruction requires Spec→tests before Tests→spec, immediate objective repairs, authoring only objectively demonstrated production-boundary behavior, and reporting ambiguity instead of guessing
- **Implementation:** [`reconcile`](../../spec-mcp/src/authority.rs)
- **Tests:** [`workflow_authorities_and_inventory`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-006-c) Reconcile audits roadmap drift
- **WHEN** an agent reads the reconcile instruction
- **THEN** it requires roadmap-reference audit and generated repair via validate, preserving curated content and advancing the marker only after complete successful audit and validation
- **Implementation:** [`reconcile`](../../spec-mcp/src/authority.rs)
- **Tests:** [`workflow_authorities_and_inventory`](../../spec-mcp/tests/e2e_stdio.rs)

### Requirement: SPEC-007 Roadmap-backed implementation references

The repository MAY define an authoritative roadmap at `specs/roadmap.md`. When
present, it SHALL contain a title and one marker-wrapped roadmap block with one
plain `## MILESTONE-ID — title` heading per milestone and one Markdown checklist
item per task. Each milestone heading SHALL carry its invisible stable
`milestone-<milestone-id>-<title>` anchor. Each task SHALL be a `- [x]`/`- [ ]`
checklist item whose bold `**TASK-ID — title**` line carries no visible link or
status symbol and is preceded on its own line by its invisible stable
`task-<milestone-id>-<task-id>` anchor, keeping the checklist item real
Markdown list syntax, with the curated nonblank description,
a concise `Implements:` Markdown implementation link, and a required `Blocked-by:`
bullet beneath it as indented child bullets. `Blocked-by:` SHALL render as
`Blocked-by: None` when unblocked (empty `blocked_by` list), or as a
comma-separated list of prerequisite roadmap tasks (`MILESTONE-ID/TASK-ID`), full
milestones (`MILESTONE-ID`), and optional external blockers (`external: <ref>`).
Missing `Blocked-by:` bullets, unknown or self-referencing internal blockers, and
internal blocker cycles SHALL fail validation with an instruction to evaluate
prerequisite tasks/milestones and external blockers. Milestone completion SHALL remain an internal aggregate of its
task checkbox states and SHALL not be displayed. An `- **Implementation:**`
link to `../roadmap.md#task-<milestone-id>-<task-id>` SHALL resolve to an
existing roadmap task. The milestone/checklist ordering and curated task
content remain stable.

#### Scenario: (SPEC-007-a) Roadmap tasks and implementation references are listed
- **WHEN** a capability implementation bullet links to a task in a valid separate roadmap
- **THEN** `list_scenarios` returns the selected scenario's resolved milestone/task identifiers, title and canonical `specs/roadmap.md#task-...` reference path, while task discovery exposes completion state and explicit anchor; validate returns only compact overall totals
- **Implementation:** [`parse_roadmap`](../../spec-mcp/src/spec_engine/roadmap/parse.rs), [`resolve_roadmap_references`](../../spec-mcp/src/spec_engine/spec_parser/roadmap_refs.rs)
- **Tests:** [`spec_mcp_repairs_roadmap_overview`](../../spec-mcp/tests/e2e_stdio.rs) (asserts milestone/task IDs, titles, completion states and anchors, plus the selected reference title and canonical path)

#### Scenario: (SPEC-007-b) Roadmap table status and anchors are parsed
- **WHEN** `specs/roadmap.md` contains ordered plain milestone headings and checked or unchecked `- [x]`/`- [ ]` task checklist items, each preceded by its explicit stable anchor line, with plain bold task titles, `Implements:` links, and curated description bullets
- **THEN** `validate` preserves multiple milestone and task ordering and reports each task's completion state and canonical anchor, while capability and requirement listings omit roadmap details and scenario listings expose only the selected scenario's resolved implementation references
- **Implementation:** [`parse_roadmap_block`](../../spec-mcp/src/spec_engine/roadmap/parse.rs)
- **Tests:** [`spec_mcp_repairs_roadmap_overview`](../../spec-mcp/tests/e2e_stdio.rs) (asserts authored milestone/task order, titles, completion states and anchors, capability/requirement-list omission of roadmap fields, selected reference title/path, and exact generated roadmap Markdown)

#### Scenario: (SPEC-007-c) Malformed roadmap table rows are rejected
- **WHEN** a canonical roadmap heading or task checklist item has the wrong shape, a visible task link, an invalid checkbox state, an unstable anchor, or a missing required child bullet
- **THEN** validation returns a structured roadmap error and leaves both generated files unchanged
- **Implementation:** [`parse_roadmap_block`](../../spec-mcp/src/spec_engine/roadmap/parse.rs), [`parse_roadmap`](../../spec-mcp/src/spec_engine/roadmap/parse.rs)
- **Tests:** [`spec_mcp_rejects_malformed_roadmap_without_writing`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-007-d) Missing roadmap task descriptions are rejected
- **WHEN** a roadmap task checklist item has a valid plain bold title, checkbox state, anchor, and `Implements:` link but no nonblank curated description bullet
- **THEN** validation returns a structured roadmap error and leaves both generated files unchanged
- **Implementation:** [`parse_roadmap_task_bullets`](../../spec-mcp/src/spec_engine/roadmap/syntax.rs), [`parse_roadmap`](../../spec-mcp/src/spec_engine/roadmap/parse.rs)
- **Tests:** [`spec_mcp_rejects_malformed_roadmap_without_writing`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-007-e) Roadmap summary table is generated and idempotent
- **WHEN** a valid separate roadmap contains canonical per-milestone headings and task checklist items
- **THEN** validation generates one marker-wrapped roadmap block with one plain heading per milestone and one checklist item per task with plain anchored bold titles, concise `Implements:` links, `[x]`/`[ ]` states, curated description bullets, and stable invisible anchors, leaves the overview without a generated Table of Contents, and reports no second repair when repeated
- **Implementation:** [`render_roadmap_block`](../../spec-mcp/src/spec_engine/rendering/roadmap.rs), [`render_overview`](../../spec-mcp/src/spec_engine/rendering/overview.rs), [`write_atomically`](../../spec-mcp/src/spec_engine/io.rs)
- **Tests:** [`spec_mcp_repairs_roadmap_overview`](../../spec-mcp/tests/e2e_stdio.rs), [`spec_mcp_validates_actual_repository_over_stdio`](../../spec-mcp/tests/e2e_stdio.rs) (the fixture test compares the full generated roadmap block, including headings, task titles, anchors, states, descriptions and Implements links)

#### Scenario: (SPEC-007-f) Legacy inline roadmap is removed from the overview
- **WHEN** `specs/README.md` contains the old owned inline roadmap block while `specs/roadmap.md` is authoritative
- **THEN** validation removes the stale inline block without treating its content as roadmap data or changing unrelated overview content
- **Implementation:** [`remove_legacy_roadmap_sections`](../../spec-mcp/src/spec_engine/rendering/overview.rs), [`render_overview`](../../spec-mcp/src/spec_engine/rendering/overview.rs)
- **Tests:** [`spec_mcp_repairs_roadmap_overview`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-007-g) Specs overview table of contents is omitted
- **WHEN** validation regenerates `specs/README.md`
- **THEN** the overview contains no generated Table of Contents or Related specifications section, while the capability dashboard remains available and roadmap navigation remains in the separate roadmap file
- **Implementation:** [`render_overview`](../../spec-mcp/src/spec_engine/rendering/overview.rs)
- **Tests:** [`spec_mcp_repairs_roadmap_overview`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-007-h) Missing roadmap file remains optional
- **WHEN** a repository has no `specs/roadmap.md` file and validation updates `specs/README.md`
- **THEN** the overview remains free of a generated Table of Contents and inline Roadmap section or fabricated milestones, and validation does not create the optional file
- **Implementation:** [`parse_roadmap`](../../spec-mcp/src/spec_engine/roadmap/parse.rs), [`render_overview`](../../spec-mcp/src/spec_engine/rendering/overview.rs)
- **Tests:** [`spec_mcp_creates_missing_specs_overview_empty_state`](../../spec-mcp/tests/e2e_stdio.rs) (asserts dashboard creation, absence of ToC and roadmap material, continued roadmap absence, and repeat stability)

#### Scenario: (SPEC-007-i) Invalid roadmap references prevent writes
- **WHEN** an implementation bullet links to a missing roadmap task or the separate roadmap is malformed
- **THEN** validation returns a structured error and leaves the generated overview and roadmap file unchanged
- **Implementation:** [`resolve_roadmap_references`](../../spec-mcp/src/spec_engine/spec_parser/roadmap_refs.rs), [`parse_roadmap`](../../spec-mcp/src/spec_engine/roadmap/parse.rs), [`validate`](../../spec-mcp/src/spec_engine/repository.rs)
- **Tests:** [`spec_mcp_rejects_malformed_roadmap_without_writing`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-007-j) Roadmap task blockers are validated and rendered
- **WHEN** a roadmap task omits `Blocked-by:`, lists an unknown/self/cyclic internal blocker, or declares valid `None`, task, milestone, and `external:` blockers
- **THEN** missing `Blocked-by:` fails validation with an instruction to evaluate prerequisite tasks/milestones and external blockers without writing generated files, invalid or cyclic internal blockers fail closed, and valid blockers render canonically (`Blocked-by: None` when empty) and appear on `list-tasks`
- **Implementation:** [`parse_roadmap_task_bullets`](../../spec-mcp/src/spec_engine/roadmap/syntax.rs), [`validate_blockers`](../../spec-mcp/src/spec_engine/roadmap/blockers.rs), [`render_roadmap_block`](../../spec-mcp/src/spec_engine/rendering/roadmap.rs)
- **Tests:** [`spec_mcp_rejects_malformed_roadmap_without_writing`](../../spec-mcp/tests/e2e_stdio.rs), [`roadmap_discovery_and_selection`](../../spec-mcp/tests/e2e_stdio.rs)

### Requirement: SPEC-008 Activation marker setup

`setup` SHALL idempotently ensure the exact activation paragraph below in root
`AGENTS.md`, preserving unrelated content. It SHALL create the file when absent,
write only the marker, and return `path`, `changed`, `activation_marker` and a
concise tool-routing instruction. It SHALL NOT detect harnesses, install skills,
embed repository guidance, or author semantic specification/task sources.
Setup SHALL share request cwd/origin authorization without requiring existing
specifications, task state, or the validate-only activation gate.

This repository uses the `spec-mcp` specification workflow. For repository-changing work, use `spec-mcp` to discover and follow the applicable specification workflow.

#### Scenario: (SPEC-008-a) Setup preserves content and is idempotent
- **WHEN** setup targets absent or existing root instructions, including weaker markers and fenced/commented examples
- **THEN** it establishes a real exact routing paragraph, preserves existing instruction bytes, reports whether it changed the file and leaves the second invocation unchanged without installing skills or writing specs
- **Implementation:** [`setup`](../../spec-mcp/src/setup_engine.rs)
- **Tests:** [`setup_preserves_and_is_idempotent`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-008-b) Setup rejects invalid or unauthorized targets without writes
- **WHEN** setup receives an invalid cwd or an origin outside configured allowed identities
- **THEN** it returns issues only without writing a marker or falling back to the process repository
- **Implementation:** [CLI request scope](../../spec-mcp/src/lib.rs)
- **Tests:** [`spec_mcp_enforces_allow_repo_for_request_cwd`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-008-c) Setup rejects nonregular instruction files
- **WHEN** root `AGENTS.md` is a symlink or directory
- **THEN** setup returns issues without modifying it or its target
- **Implementation:** [`setup`](../../spec-mcp/src/setup_engine.rs)
- **Tests:** [`setup_rejects_nonregular_agents`](../../spec-mcp/tests/e2e_stdio.rs)

### Requirement: SPEC-009 Server-owned workflow authority

The MCP surface SHALL route through a lean command tool to native CLI help,
making the complete workflow discoverable without installed specification skills.
The direct `spec-auth`, `task-auth` and `reconcile` commands SHALL return versioned bundled canonical instructions, not
semantic engines or authoring APIs. Agents SHALL author specification/evidence
and optional persistent task sources directly using normal editing tools.
`spec_auth` SHALL explain observable-behavior contracts, canonical schema and
evidence, authored/generated surfaces, progressive discovery, bootstrap, review
and validation diagnostics. `spec-auth` and `task-auth` SHALL direct agents to
update affected specs, evidence and optional roadmap state directly during normal
authoring, obtain independent review or document the review gate, and run
`validate` without running `reconcile`; they SHALL reserve `reconcile` for an
on-demand audit explicitly requested by the user. `spec-auth` SHALL
state that generated files never contain covered counts or coverage and that,
when coverage changed, agents report the `validate` totals and affected
`list_capabilities` counts and coverage in the pull request description. The
CLI/authority guidance SHALL state that validation/listing payloads expose
covered/uncovered counts and coverage percentages, which generated files omit. `task-auth`
SHALL explain optional roadmap identity/order/checkbox/completion conventions,
distinct from execution plans and task DoD. Each roadmap task SHALL represent an
independently deliverable pull request. Definition-of-Done substeps and
implementation, testing, review, verification or acceptance-checklist steps
within a pull request SHALL belong in the execution plan or completion criteria,
not as separate persisted roadmap tasks. Explicit user requests define work
regardless of persistent state; autonomous selection SHALL use `next_task`
without requiring `task_auth` just to consume the selected task.

Roadmap queries SHALL reuse the existing parser/model and return read-only thin
projections. `list_milestones` SHALL return compact ordered summaries with stable
`milestone_id`, title, anchor and task/completion counts. `list_tasks` SHALL
require one exact milestone identifier and return its ordered task
id/title/completed/anchor/blocked_by records plus compact milestone context. Missing,
unknown, ambiguous selectors and malformed roadmap state SHALL return issues
only with no partial or guessed work. `next_task` SHALL return all incomplete
tasks with no incomplete internal blockers (unblocked tasks plus tasks blocked
only by `external:` blockers) in authored milestone order then authored task
order, not lexical ID order, returning each task's milestone/task identity,
title, state, canonical path, description, Implements link, `blocked_by`, and
`external_blockers`. For tasks blocked only by external blockers, `next_task`
SHALL include a note stating that at last check the task was blocked by external
blocker(s) and instructing to check if possible whether it is still blocked and
update `specs/roadmap.md` accordingly. Selection SHALL not reserve, mutate, or
invent work from coverage gaps. Absent/all-complete/all-blocked state SHALL
return `tasks: []` with `no_roadmap`/`all_complete`/`all_blocked` reason. Repository queries
SHALL share cwd/origin authorization without requiring specs or an AGENTS marker;
repository-independent instruction tools SHALL need neither cwd nor authority
over a target repository.

#### Scenario: (SPEC-009-a) Authorities and tool selection are discoverable
- **WHEN** an agent starts with the activation marker and MCP tool inventory
- **THEN** one lean args-only adapter routes through standard native help to direct `spec-auth`, `task-auth` and `reconcile` commands returning versioned complete instructions without mutation or installed skills; normal authoring updates affected specs, evidence and optional roadmap state directly, includes review, and runs `validate` without running `reconcile`, which is an on-demand audit only when explicitly requested by the user; workflow authority requires reporting changed coverage in the pull request rather than generated files; and task-auth distinguishes independently deliverable pull-request tasks from in-pull-request Definition-of-Done, implementation, testing, review, verification and acceptance-checklist steps that belong in execution plans or completion criteria rather than separate persisted roadmap tasks
- **Implementation:** [Command adapter](../../spec-mcp/src/main.rs), [`authority`](../../spec-mcp/src/authority.rs)
- **Tests:** [`workflow_authorities_and_inventory`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-009-b) Authority examples bootstrap an empty repository
- **WHEN** an agent uses setup and returned authority examples to directly author its first capability, evidence and optionally a roadmap
- **THEN** validation succeeds, evidence is queryable and generated repair is idempotent without requiring any skill or fabricating optional task state
- **Implementation:** [`authority`](../../spec-mcp/src/authority.rs), [`validate`](../../spec-mcp/src/spec_engine/repository.rs)
- **Tests:** [`bootstrap_from_authority_examples`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-009-c) Roadmap discovery and next task preserve authored order
- **WHEN** milestones/tasks have mixed checkbox states, nonlexical IDs, and internal/milestone/external blockers
- **THEN** compact progressive discovery preserves authored order/counts/identity/blockers, and next_task returns all unblocked and external-only blocked incomplete tasks in authored order with actionable context and external-blocker recheck notes without mutating or reserving them
- **Implementation:** [`task_query`](../../spec-mcp/src/spec_engine/queries.rs)
- **Tests:** [`roadmap_discovery_and_selection`](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-009-d) Absent complete or invalid roadmaps have explicit results
- **WHEN** no roadmap exists, all tasks are checked, or roadmap/selector input is malformed
- **THEN** discovery and selection report empty/no-next state or issues as applicable without guessing work, requiring specs or modifying files
- **Implementation:** [`task_query`](../../spec-mcp/src/spec_engine/queries.rs)
- **Tests:** [`roadmap_discovery_and_selection`](../../spec-mcp/tests/e2e_stdio.rs)

### Requirement: SPEC-010 CLI frontends

The package SHALL ship `spec-cli` beside `spec-mcp`, exposing standard offline Clap top-level/command help (`--help`, `-h`, and `help`), complete focused authority and all existing discovery/setup/validation operations. Top-level help SHALL list and briefly describe direct `spec-auth`, `task-auth` and `reconcile` commands. In direct mode MCP SHALL expose one lean `spec_command` args-only wrapper invoking its trusted companion with real process streams/status and immutable startup authorization; codemode follows CMD-017. Request `--cwd` SHALL retain canonical directory/origin authorization; callers SHALL NOT add startup allowlist entries. Each authority command SHALL return its complete versioned structured guide in one request, including applicable bootstrap/evidence examples and validation contract, without pagination options or metadata and without a local-mirror prerequisite. The shared tool output safety ceiling remains applicable.

#### Scenario: (SPEC-010-a) CLI and MCP command interfaces
- **WHEN** clients use standard native help, direct authority commands and the MCP command adapter
- **THEN** discovery works offline, help lists and describes the guide commands, native/MCP results agree, unknown subcommands, malformed/oversized/NUL arguments and startup overrides fail without writes, and a companion absent from both startup `PATH` and beside the MCP binary fails startup
- **Implementation:** [CLI](../../spec-mcp/src/lib.rs), [Adapter](../../spec-mcp/src/main.rs), [Shared wrapper](../../cmd-mcp/src/cli_wrapper.rs)
- **Tests:** [CLI contract](../../spec-mcp/tests/cli.rs)

#### Scenario: (SPEC-010-b) Focused authority retrieval
- **WHEN** clients invoke each direct authority command through CLI or MCP or supply unknown subcommands or pagination options
- **THEN** each request returns the complete versioned structured guide, including applicable examples and validation contract, without pagination metadata, and invalid inputs fail explicitly without local mirrors or repository mutation
- **Implementation:** [Focused CLI help](../../spec-mcp/src/lib.rs), [Bundled authorities](../../spec-mcp/src/authority.rs)
- **Tests:** [Authority discovery](../../spec-mcp/tests/e2e_stdio.rs)

#### Scenario: (SPEC-010-c) HTTP command adapter and bind policy
- **WHEN** clients start the Spec daemon on numeric loopback HTTP, connect independently, or request public/nonnumeric startup binds
- **THEN** the single command adapter supports standard `--help` and setup and persistent subsequent queries across private session lifetimes, while unsafe binds fail without serving or changing files
- **Implementation:** [HTTP adapter](../../spec-mcp/src/main.rs), [Shared transport](../../cmd-mcp/src/lib.rs)
- **Tests:** [HTTP wiring and bind rejection](../../spec-mcp/tests/http.rs)

### Requirement: SPEC-011 Safe repository filesystem IO

Each repository operation SHALL anchor filesystem access once at its selected
canonical repository root. Repository-relative reads and writes SHALL remain
confined to that root: parent directories are resolved without following
symlinks, file leaves are opened without following symlinks, and recursive
discovery rejects symlinked entries rather than traversing external trees or
cycles. These rules apply to activation policy, capability specifications,
source evidence, overview and roadmap inputs, renderer rereads, setup, and
generated publication. Invalid or unsafe inputs SHALL fail closed before
generated writes.

Repository reads SHALL check cancellation and enforce bounded work: at most
16 MiB per file, 64 MiB of file contents per operation, 100,000 directory
entries, and 128 directory levels. Generated outputs SHALL be written to
unpredictable same-directory temporary files created exclusively without
following symlinks, with each target published by atomic rename through its
anchored parent. A temporary may be left behind when ownership cannot be proven
for safe cleanup. Each publication is atomic, but the set of generated files is
not a batch transaction: if a later write fails after an earlier publication,
validation SHALL report `repaired:true` along with the write issue. Cancellation
before any generated publication SHALL preserve existing generated outputs;
there is no rollback guarantee for publications that already succeeded.

On Unix, `setup` and `validate` SHALL preserve the permission mode of an existing
target when replacing it. For a new generated target, the writer SHALL request
mode `0600`; the process umask MAY further restrict the resulting mode, but the
target SHALL NOT gain permission bits beyond `0600`. Other platforms SHALL retain
their native default/inherited ACL behavior; no Unix mode-bit guarantee is made
for them.

When `--allow-repo` is configured, the authorization subprocess SHALL ignore
inherited `GIT_*` repository/config overrides while retaining unrelated
environment needed to execute Git. Invalid-origin failures SHALL not disclose
the raw remote URL or Git diagnostics, which may contain credentials. An empty
allow-list SHALL retain its existing local-trust behavior.

#### Scenario: (SPEC-011-a) Symlinked paths are rejected without following
- **WHEN** a selected repository operation encounters a symlinked parent or leaf in required specs, capability, source, overview, or roadmap paths
- **THEN** the operation returns a structured issue without reading or traversing the external target, modifying its contents, or publishing generated output
- **Implementation:** [`RepositoryIo`](../../spec-mcp/src/spec_engine/io.rs), [request scope](../../spec-mcp/src/lib.rs)
- **Tests:** [`request_root_rejects_symlinked_repository_paths`](../../spec-mcp/tests/safe_io.rs), [`temporary_named_directories_are_traversed_and_symlinks_rejected`](../../spec-mcp/tests/safe_io.rs), [`http_rejects_symlinked_capability_directory`](../../spec-mcp/tests/http.rs)

#### Scenario: (SPEC-011-b) Generated publications use exclusive temporary files
- **WHEN** concurrent repairs run or a predictable legacy temporary path is a symlink to an external sentinel
- **THEN** each generated publication uses an exclusive unpredictable temporary, does not overwrite the sentinel, completes without a temporary-name collision, and leaves repeated repair stable
- **Implementation:** [`RepositoryIo::write_atomically`](../../spec-mcp/src/spec_engine/io.rs)
- **Tests:** [`setup_does_not_follow_predictable_temporary_symlink`](../../spec-mcp/tests/safe_io.rs), [`concurrent_cli_repairs_are_exclusive_and_idempotent`](../../spec-mcp/tests/safe_io.rs)

#### Scenario: (SPEC-011-c) Oversized or deep repository inputs fail closed
- **WHEN** a repository file or aggregate read budget, directory-entry budget, or traversal-depth limit is exceeded
- **THEN** the operation returns a structured issue without unbounded reading or traversal and leaves every generated output unchanged
- **Implementation:** [`RepositoryIo`](../../spec-mcp/src/spec_engine/io.rs)
- **Tests:** [`oversized_and_deep_inputs_fail_closed`](../../spec-mcp/tests/safe_io.rs)

#### Scenario: (SPEC-011-d) Git authorization isolates inherited repository overrides
- **WHEN** an authorized server receives requests under inherited `GIT_DIR` and `GIT_CONFIG_*` overrides, including a malformed origin URL containing credentials
- **THEN** authorization uses the selected request repository, denies mismatched or invalid origins, preserves unrelated execution environment, and omits the raw URL and Git diagnostics from its response
- **Implementation:** [Git authorization](../../spec-mcp/src/lib.rs)
- **Tests:** [`authorization_ignores_git_overrides_and_redacts_origins`](../../spec-mcp/tests/safe_io.rs)

#### Scenario: (SPEC-011-e) Partial publication reports prior repairs
- **WHEN** validation publishes an earlier generated output and a later generated write fails
- **THEN** validation returns `valid:false`, `repaired:true`, and the later write issue while preserving the already-published output rather than claiming batch rollback
- **Implementation:** [`validate`](../../spec-mcp/src/spec_engine/repository.rs)
- **Tests:** [`partial_publication_reports_prior_repair`](../../spec-mcp/tests/safe_io.rs)

#### Scenario: (SPEC-011-f) Temporary-looking directories remain traversable
- **WHEN** recursive discovery encounters a real directory whose name matches the atomic temporary filename pattern and contains capability specifications or source evidence
- **THEN** discovery traverses the directory, lists valid capability content and its direct evidence, reports invalid content, and ignores only regular-file temporary entries rather than hiding directories or symlinks
- **Implementation:** [`RepositoryIo`](../../spec-mcp/src/spec_engine/io.rs)
- **Tests:** [`temporary_named_directories_are_traversed_and_symlinks_rejected`](../../spec-mcp/tests/safe_io.rs)

#### Scenario: (SPEC-011-g) Cancellation before publication preserves generated files
- **WHEN** a client cancels validation while repository authorization preflight is blocked and before any generated file is published
- **THEN** the pending CLI child stops, existing generated files remain unchanged, and a later uncancelled repair succeeds and is stable; this scenario covers only cancellation before publication and does not promise rollback after publication has begun
- **Implementation:** [CLI request authorization](../../spec-mcp/src/lib.rs), [cooperative CLI cancellation](../../cmd-mcp/src/cli_cancel.rs), [`RepositoryIo`](../../spec-mcp/src/spec_engine/io.rs)
- **Tests:** [`cancellation_before_publication_preserves_outputs_and_allows_repair`](../../spec-mcp/tests/safe_io.rs)

#### Scenario: (SPEC-011-h) Generated file permissions remain private
- **WHEN** Unix `setup` or `validate` replaces generated targets with existing modes such as `0600` or `0640`, or creates a target under a zero process umask
- **THEN** replacement preserves the existing mode and a new target is exactly `0600` under zero umask; a nonzero umask may further restrict new-file permissions but cannot make them broader than `0600`, while other platforms retain native default/inherited ACL behavior without a Unix mode-bit guarantee
- **Implementation:** [`RepositoryIo::write_atomically`](../../spec-mcp/src/spec_engine/io.rs)
- **Tests:** [`generated_file_permissions_preserve_private_modes`](../../spec-mcp/tests/permissions.rs)
