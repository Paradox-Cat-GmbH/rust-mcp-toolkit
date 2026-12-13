# learning Specification

[← All specifications](../README.md)

## Purpose

Validate versioned Markdown learning records and generate inspectable evidence-linked overviews through a repository-bound Rust MCP server. Structural consistency is not proof of learning or assessment validity. Teaching, conversational approval and Git orchestration remain client-agent responsibilities, not server tools.

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->

## Capability overview

| Requirement | Scenarios |
| --- | ---: |
| [LEARN-001 Authoring and discovery](#requirement-learn-001-authoring-and-discovery) | 4 |
| [LEARN-002 Structural diagnostics](#requirement-learn-002-structural-diagnostics) | 2 |
| [LEARN-003 Evidence consistency](#requirement-learn-003-evidence-consistency) | 3 |
| [LEARN-004 Generated summaries](#requirement-learn-004-generated-summaries) | 1 |
| [LEARN-005 Repository confinement](#requirement-learn-005-repository-confinement) | 3 |
| [LEARN-007 Learning navigation](#requirement-learn-007-learning-navigation) | 3 |
| [LEARN-008 Rubric-based subject ability](#requirement-learn-008-rubric-based-subject-ability) | 3 |
| [LEARN-009 Startup and transports](#requirement-learn-009-startup-and-transports) | 4 |
| [LEARN-010 CLI frontends](#requirement-learn-010-cli-frontends) | 2 |

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->

## Requirements

### Requirement: LEARN-001 Authoring and discovery

The server SHALL expose authoring guidance and compact subject, topic, and due-review discovery through its trusted native CLI without shell commands or Git access beyond the startup checkout marker. The `guide` CLI command SHALL return a succinct common-rules and section index without a selector, and only the selected deployed guide for `plan`, `train`, `assess`, `review`, or `record_format`. Guidance SHALL match the canonical embedded Markdown files in `learning-mcp/docs/`; shared schemas and navigation SHALL reside in `learning-format.md`. Selected guides SHALL be retrievable completely through Unicode-character pages of at most 2000 characters with explicit offsets, total character counts and a nullable next offset, including smaller pages for client-truncation recovery. No local mirror, skill or dedicated agent SHALL be required. Unknown sections, invalid ranges, paging without a section and malformed wire/CLI inputs SHALL fail with actionable diagnostics rather than selecting another guide. Guides SHALL remain available when learning records are absent or malformed. A fresh server SHALL rediscover the saved accepted curriculum while preserving authored acceptance, revisions, and session checkpoints during validation/repair.

#### Scenario: (LEARN-001-a) Discover an empty repository
- **WHEN** an initialized client requests authoring guidance and subject discovery from a repository without learning records
- **THEN** `guide` provides the succinct canonical common rules and section index with the bound repository path, and subject discovery returns an empty inventory rather than fabricated progress
- **Implementation:** [MCP server](../../learning-mcp/src/server.rs), [Authoring guide](../../learning-mcp/docs/learning-format.md)
- **Tests:** [Stdio discovery](../../learning-mcp/tests/stdio.rs)

#### Scenario: (LEARN-001-b) Rediscover a saved curriculum
- **WHEN** a fresh stdio server discovers a saved accepted curriculum with a newer draft and a paused session checkpoint after validation/repair
- **THEN** discovery selects the accepted revision rather than the draft, while the saved acceptance fields, plan revisions, and useful authored checkpoint remain byte-for-byte unchanged
- **Implementation:** [MCP discovery](../../learning-mcp/src/server.rs), [Summary selection](../../learning-mcp/src/overview.rs), [Confined storage](../../learning-mcp/src/storage.rs)
- **Tests:** [Restart and checkpoint preservation](../../learning-mcp/tests/stdio.rs)

#### Scenario: (LEARN-001-c) Retrieve focused help
- **WHEN** clients select indexed process or record-format guides with default or smaller page sizes, including when authored learning records are malformed and no local mirror exists
- **THEN** `guide` returns only the selected deployed guide in bounded Unicode-safe pages whose offsets, total count and next offset allow exact complete reconstruction without external documentation access
- **Implementation:** [Help guides](../../learning-mcp/src/help.rs), [MCP server](../../learning-mcp/src/server.rs), [Shared format](../../learning-mcp/docs/learning-format.md)
- **Tests:** [Focused help over stdio](../../learning-mcp/tests/stdio.rs), [Help over HTTP](../../learning-mcp/tests/transport.rs)

#### Scenario: (LEARN-001-d) Reject invalid help selectors
- **WHEN** clients supply unknown or path-shaped sections, paging without a section, invalid ranges, unexpected fields or invalid parameter types
- **THEN** `guide` rejects the request with actionable diagnostics without guide substitution, learning writes or Git changes
- **Implementation:** [Help queries](../../learning-mcp/src/help.rs), [Strict MCP parameters](../../learning-mcp/src/server.rs)
- **Tests:** [Invalid help over stdio](../../learning-mcp/tests/stdio.rs)

### Requirement: LEARN-002 Structural diagnostics

The server SHALL validate supported record versions, required fields, enums, dates, identities, curriculum revisions, prerequisites, and structured references, returning actionable path/line/rule diagnostics. Invalid authored records SHALL prevent all generated writes for that validation request.

#### Scenario: (LEARN-002-a) Reject invalid records without repair
- **WHEN** validation with repair requested encounters malformed records, duplicate identities, missing references, or prerequisite cycles
- **THEN** it returns diagnostics and does not change authored or generated files
- **Implementation:** [Typed model](../../learning-mcp/src/model.rs), [Validation](../../learning-mcp/src/validation/mod.rs), [Storage](../../learning-mcp/src/storage.rs)
- **Tests:** [Invalid records over stdio](../../learning-mcp/tests/stdio.rs)

#### Scenario: (LEARN-002-b) Accept shared prerequisites
- **WHEN** a valid curriculum contains a diamond-shaped acyclic prerequisite graph
- **THEN** validation accepts the shared prerequisites rather than reporting a cycle
- **Implementation:** [Validation](../../learning-mcp/src/validation/records.rs)
- **Tests:** [Shared prerequisites over stdio](../../learning-mcp/tests/stdio.rs)

### Requirement: LEARN-003 Evidence consistency

The server SHALL keep completion, independent performance, delayed retention, transfer, confidence, and grading uncertainty distinct. It SHALL reject positive judgments supported only by assisted, uncertain, superseded, or dimension-inappropriate evidence, without claiming to judge the truth of a learner's understanding.

Curriculum topic IDs SHALL have one subject owner even when subject namespaces overlap. Judgment, retention and correction evidence references SHALL stay within that subject.

#### Scenario: (LEARN-003-a) Reject unsupported learning judgments
- **WHEN** a current judgment cites assisted or uncertain evidence as unaided success, immediate evidence as delayed retention, or evidence without a stated novel context as transfer
- **THEN** validation reports the structural inconsistency without rewriting the evidence or inventing a replacement judgment
- **Implementation:** [Attempt history and evidence references](../../learning-mcp/src/validation/references.rs), [Topic judgments](../../learning-mcp/src/validation/judgments.rs)
- **Tests:** [Unsupported evidence over stdio](../../learning-mcp/tests/stdio.rs)

#### Scenario: (LEARN-003-b) Preserve distinct valid evidence
- **WHEN** a client validates separate passing independent, later-date retention, and stated-transfer attempts with matching current judgments
- **THEN** the server retains the distinct judgments and preserves selection of the accepted curriculum while a new draft exists
- **Implementation:** [Attempt history and evidence references](../../learning-mcp/src/validation/references.rs), [Topic judgments](../../learning-mcp/src/validation/judgments.rs), [Summary generation](../../learning-mcp/src/overview.rs)
- **Tests:** [Distinct evidence over stdio](../../learning-mcp/tests/stdio.rs)

#### Scenario: (LEARN-003-c) Reject cross-subject evidence
- **WHEN** overlapping valid subject namespaces define the same topic ID or a judgment, retention prior attempt, or correction cites evidence from another subject
- **THEN** validation reports ambiguous ownership and invalid evidence relationships without writing authored or generated files
- **Implementation:** [Topic ownership](../../learning-mcp/src/validation/records.rs), [Attempt references](../../learning-mcp/src/validation/references.rs), [Judgments](../../learning-mcp/src/validation/judgments.rs), [Subject-scoped views](../../learning-mcp/src/overview.rs)
- **Tests:** [Cross-subject evidence over stdio](../../learning-mcp/tests/stdio.rs)

### Requirement: LEARN-004 Generated summaries

The server SHALL derive curriculum navigation, evidence-linked progress summaries, and due-review queues from valid authored records. Checking SHALL be read-only by default. Explicit repair SHALL change only designated generated sections, preserve surrounding authored bytes, and be deterministic and idempotent for unchanged records and the same reference date.

#### Scenario: (LEARN-004-a) Repair and repeat
- **WHEN** a client explicitly repairs valid records and repeats repair for the same reference date
- **THEN** summaries reflect the source evidence, surrounding authored content is preserved, and the second request performs no writes
- **Implementation:** [Generated sections](../../learning-mcp/src/overview.rs), [Repair storage](../../learning-mcp/src/storage.rs)
- **Tests:** [Repair and repeat over stdio](../../learning-mcp/tests/stdio.rs), [Navigation repair](../../learning-mcp/tests/navigation.rs), [Ability repair](../../learning-mcp/tests/ability.rs)

### Requirement: LEARN-005 Repository confinement

The server SHALL bind filesystem access to its configured repository and learning directory, reject symlinks and unsafe or ambiguous generated targets, and never modify Git metadata, configuration, or authored evidence. Only the trusted companion CLI SHALL execute, never a shell or arbitrary command. Invalid requests and unsafe filesystem layouts SHALL fail closed. Requests SHALL reject unknown fields/options, malformed IDs and noncanonical reference dates; no request may select another root.

On Unix, repair SHALL preserve an existing generated target's permission mode.
New generated files and repair temporaries SHALL be created with at most owner
read/write access (`0600`); the process umask may restrict this further. Other
platforms retain their native directory ACL behavior.

#### Scenario: (LEARN-005-a) Refuse unsafe filesystem targets
- **WHEN** a request encounters traversal parameters, symlinked learning content, or malformed generated-section boundaries
- **THEN** the server returns an error without modifying protected or authored content
- **Implementation:** [Confined storage](../../learning-mcp/src/storage.rs), [Generated boundaries](../../learning-mcp/src/overview.rs), [Strict parameters](../../learning-mcp/src/server.rs)
- **Tests:** [Unsafe layouts and requests](../../learning-mcp/tests/stdio.rs), [Hidden boundaries](../../learning-mcp/tests/navigation.rs)

#### Scenario: (LEARN-005-b) Reject invalid queries
- **WHEN** a client supplies unknown fields, a missing required subject ID, invalid parameter types, path-shaped or malformed IDs, or a noncanonical/impossible reference date
- **THEN** the server rejects the request or returns actionable query diagnostics without writing data or silently choosing another root/date
- **Implementation:** [MCP parameters](../../learning-mcp/src/server.rs), [Date parsing](../../learning-mcp/src/lib.rs), [Identity validation](../../learning-mcp/src/validation/mod.rs)
- **Tests:** [Strict queries over stdio](../../learning-mcp/tests/stdio.rs)

#### Scenario: (LEARN-005-c) Preserve generated-file permissions
- **WHEN** a Unix CLI or MCP repair replaces generated targets with private or group-readable modes, or creates a new generated overview
- **THEN** existing modes and authored wrappers are preserved, new files are owner-only, the generated content is correct, and repeat repair performs no writes
- **Implementation:** [Confined repair storage](../../learning-mcp/src/storage.rs)
- **Tests:** [`repair_permissions_are_private_and_preserved`](../../learning-mcp/tests/permissions.rs)

### Requirement: LEARN-007 Learning navigation

Learning Markdown SHALL form a navigable subject hierarchy: the generated subject index SHALL link curricula and progress; progress SHALL link its subject/index, all existing topic/session/assessment records and evidence, including archived topics and records without attempts. Links SHALL use actual validated record paths rather than IDs or guessed filenames; absent lazy detail records SHALL remain unlinked. Generated indexes SHALL expose record metadata rather than copy learner responses or checkpoints.

Every authored record SHALL begin its Markdown body with one canonical standalone NAVIGATION block linking its correct subject curriculum/progress and subjects index (subject overviews link progress/index). The validator SHALL deterministically reject missing, malformed, hidden/fenced, duplicate, noncanonical or incorrect authored navigation with path/rule/fix diagnostics and SHALL block all generated writes on failure. Canonical links SHALL remain within the known learning hierarchy; arbitrary prose links outside the block SHALL NOT be crawled or credited as required navigation. Repair SHALL NOT change authored navigation. Missing or stale generated navigation SHALL fail read-only validation and be repairable only through explicit generated repair, with repeat repair idempotent and authored bytes preserved. The same contract SHALL apply to existing records, requiring explicit approved authored migration rather than silent repair.

#### Scenario: (LEARN-007-a) Navigate existing learning records
- **WHEN** a client explicitly repairs navigation for valid records containing actual topic details, sessions, assessments and evidence
- **THEN** generated pages link the correct existing curricula, progress and records in both directions through canonical authored backlinks, include records without attempts and archived topics, and omit nonexistent lazy-detail links and copied learner responses/checkpoints
- **Implementation:** [Navigation](../../learning-mcp/src/navigation.rs), [Generated pages](../../learning-mcp/src/overview.rs), [Authoring guide](../../learning-mcp/docs/learning-format.md)
- **Tests:** [Learning hierarchy over stdio](../../learning-mcp/tests/navigation.rs)

#### Scenario: (LEARN-007-b) Reject invalid authored navigation
- **WHEN** validation or repair encounters missing, hidden/fenced, malformed, duplicated or noncanonical authored navigation or incorrect/unsafe targets
- **THEN** it returns deterministic actionable path/rule/fix diagnostics and changes neither authored records nor generated pages; generated repair does not insert or rewrite authored backlinks
- **Implementation:** [Navigation](../../learning-mcp/src/navigation.rs), [Validation boundary](../../learning-mcp/src/lib.rs)
- **Tests:** [Invalid navigation over stdio](../../learning-mcp/tests/navigation.rs)

#### Scenario: (LEARN-007-c) Refresh stale learning navigation
- **WHEN** actual record paths change or records are deleted after navigation was generated
- **THEN** read-only validation reports stale generated pages without writing them, and explicit repair rebuilds links to the current existing records while preserving authored content
- **Implementation:** [Generated pages](../../learning-mcp/src/overview.rs), [Validation boundary](../../learning-mcp/src/lib.rs)
- **Tests:** [Navigation refresh over stdio](../../learning-mcp/tests/navigation.rs)

### Requirement: LEARN-008 Rubric-based subject ability

Subject records MAY contain append-only AI-evaluated ability reviews, separate from curriculum completion, topic judgments, learner confidence, retention and transfer. Each review SHALL declare an accepted curriculum revision, date, developing/foundational/proficient/advanced level, explicit criteria, assessment attempt references, rationale and uncertainty. Reviews SHALL be ordered by date, with array order breaking same-day ties. Evidence SHALL be nonempty, unique, from the same subject and topics in the reviewed curriculum, clearly graded, unassisted, non-practice and non-inconclusive, and no later than the review. Dates SHALL follow acceptance and not exceed the reference date. Positive levels SHALL have passing evidence as a structural minimum, not an automatic level-selection formula. The current applicable review SHALL NOT cite superseded attempts; historical reviews SHALL remain preserved when a corrected evaluation is appended.

Discovery and generated progress SHALL show the latest review for the active accepted plan with date, scope, criteria, rationale, uncertainty, evidence links and distinct cited-topic/active-plan-topic coverage. No applicable review SHALL mean unassessed, not zero. A new plan SHALL NOT inherit an old plan's level without its own review. The server SHALL validate structure and declared evidence relationships, not judge the correctness of the AI evaluation, infer ratings from completion, create ratings, present calibrated percentage ability scores, or rank different subjects.

#### Scenario: (LEARN-008-a) Display evidence-backed rubric ability
- **WHEN** valid subject records contain an applicable AI rubric review backed by actual assessment evidence
- **THEN** discovery and generated progress show its level, date, plan, criteria, rationale, uncertainty, evidence and measured topic coverage separately from curriculum progress, without inferring a rating for unassessed records
- **Implementation:** [Ability schema](../../learning-mcp/src/model.rs), [Validation](../../learning-mcp/src/validation/ability.rs), [Views](../../learning-mcp/src/overview.rs)
- **Tests:** [Rubric ability over stdio](../../learning-mcp/tests/ability.rs)

#### Scenario: (LEARN-008-b) Reject unsupported ability ratings
- **WHEN** validation encounters an ability review with invalid/missing level criteria, rationale, uncertainty, date, accepted plan or eligible evidence
- **THEN** it returns actionable diagnostics and refuses generated repair without rewriting authored evidence, evaluations or generated pages into a successful grade
- **Implementation:** [Ability schema](../../learning-mcp/src/model.rs), [Validation](../../learning-mcp/src/validation/ability.rs)
- **Tests:** [Invalid rubric ratings over stdio](../../learning-mcp/tests/ability.rs)

#### Scenario: (LEARN-008-c) Preserve ability history across revisions
- **WHEN** a subject selects a newly accepted plan or the current review's assessment evidence is corrected
- **THEN** old reviews remain historical, the new plan is unassessed until reviewed, and a superseded current rating fails validation until a valid corrected review is appended rather than deleting history
- **Implementation:** [Review selection](../../learning-mcp/src/model.rs), [Validation](../../learning-mcp/src/validation/ability.rs), [Views](../../learning-mcp/src/overview.rs)
- **Tests:** [Ability history over stdio](../../learning-mcp/tests/ability.rs)

### Requirement: LEARN-009 Startup and transports

The server SHALL use only its canonical startup working directory as the learning repository, require an existing Git checkout with an exactly representable UTF-8 canonical path, refuse directory-selection arguments (`--root`, `--cwd` and positional paths) and unknown arguments before serving, and default to stdio with no arguments. Non-UTF-8 canonical paths SHALL be rejected with actionable startup diagnostics before serving or writes, never converted lossily. No root/cwd tool parameters SHALL be accepted. The repository capability SHALL stay pinned across actual CLI subprocesses; changing projects requires a new server instance. Guide and dated learning results SHALL expose the canonical repository path, including through directory aliases. **Client integration guidance:** the guide SHALL recommend comparing the reported path with the client's canonical workspace, requiring no learner/operator confirmation for a match, and blocking the client's own local record access/saving on a mismatch rather than retargeting. This is guidance only: the server SHALL not inspect the external client's workspace or claim to enforce client-side access/save policy. With `--bind` the server SHALL use shared Streamable HTTP `/mcp` with independent sessions bound to the same repository; only numeric loopback binds SHALL be accepted. In direct mode both transports SHALL expose exactly `learning_command`, forwarding literal args to `guide`, `list-subjects`, `list-topics`, `due-reviews`, `validate` and `check-config` CLI commands. `check-config` is a startup configuration check that does not scan or write learning records. Native structured stdout SHALL contain readable YAML; in direct mode MCP SHALL present real process status and labeled stdout/stderr, not JSON embedded in text or typed structured content. Codemode is governed by CMD-017.

#### Scenario: (LEARN-009-a) Reject unsafe startup
- **WHEN** the server starts outside a Git checkout, with directory-selection or unknown arguments, or with a nonnumeric/non-loopback HTTP bind
- **THEN** startup fails with a diagnostic before serving or modifying learning content or Git metadata
- **Implementation:** [Startup](../../learning-mcp/src/main.rs)
- **Tests:** [Startup rejections](../../learning-mcp/tests/transport.rs)

#### Scenario: (LEARN-009-b) HTTP learning tools and private sessions
- **WHEN** two clients initialize against a loopback learning server's `/mcp` endpoint
- **THEN** both receive the same command adapter, canonical repository identity and client-integration guidance for the startup repository; request-root overrides fail, and closing one session does not close the other or discard generated files
- **Implementation:** [Startup](../../learning-mcp/src/main.rs), [Server](../../learning-mcp/src/server.rs), [Shared transport](../../cmd-mcp/src/lib.rs)
- **Tests:** [HTTP sessions](../../learning-mcp/tests/transport.rs)

#### Scenario: (LEARN-009-c) Startup working directory isolation
- **WHEN** clients start the server without directory arguments in a primary checkout and a genuine linked worktree whose `.git` entry is a file, and submit root/cwd overrides to its tools
- **THEN** each server reports its canonical startup path, discovers and repairs only that checkout's learning directory rather than the primary or sibling worktree, every tool rejects directory overrides, and the first instance stays bound after the second starts
- **Implementation:** [Startup](../../learning-mcp/src/main.rs), [Strict requests](../../learning-mcp/src/server.rs), [Pinned storage](../../learning-mcp/src/storage.rs)
- **Tests:** [Directory isolation over stdio](../../learning-mcp/tests/stdio.rs)

#### Scenario: (LEARN-009-d) Reject non-UTF-8 repository paths
- **WHEN** stdio or loopback HTTP startup uses an existing Git checkout beneath a non-UTF-8 canonical path on a filesystem permitting byte paths
- **THEN** startup fails with an actionable UTF-8 path diagnostic before protocol output, learning writes or Git changes
- **Implementation:** [Repository startup](../../learning-mcp/src/storage.rs), [Startup](../../learning-mcp/src/main.rs)
- **Tests:** [Byte-path startup rejection](../../learning-mcp/tests/transport.rs)

### Requirement: LEARN-010 CLI frontends

The package SHALL ship `learning-cli` beside `learning-mcp`, exposing standard offline top-level/command help (`--help`, `-h`, and `help`), focused guides through `guide` and `guide --section`, and existing discovery/validation operations. In direct mode MCP SHALL expose one lean `learning_command` args-only wrapper invoking its trusted companion with real process streams/status and immutable repository capability; codemode follows CMD-017. Cancellation SHALL stop generated repair cooperatively between bounded writes/publication, clean owned lock/temp state and preserve authored bytes and known replacements. Forced termination or crashes MAY still require inspecting residual state; they SHALL not be described as successful cleanup.

#### Scenario: (LEARN-010-a) CLI and MCP command interfaces
- **WHEN** clients use native help and the MCP command adapter
- **THEN** discovery works without credentials/network, native/MCP results agree, malformed/oversized/NUL arguments and startup overrides fail without writes, and a companion absent from both startup `PATH` and beside the MCP binary fails startup
- **Implementation:** [CLI](../../learning-mcp/src/cli.rs), [Adapter](../../learning-mcp/src/server.rs), [Shared wrapper](../../cmd-mcp/src/cli_wrapper.rs)
- **Tests:** [CLI contract](../../learning-mcp/tests/cli.rs)

#### Scenario: (LEARN-010-b) Cancel writer CLI safely
- **WHEN** a client cancels an actual MCP request while generated repair holds its lock
- **THEN** repair interrupts before completing all targets, removes owned lock/temp state, preserves authored bytes and allows subsequent repair and validation through the same server
- **Implementation:** [Cooperative lifecycle](../../cmd-mcp/src/cli_cancel.rs), [Repair cleanup](../../learning-mcp/src/storage.rs)
- **Tests:** none
