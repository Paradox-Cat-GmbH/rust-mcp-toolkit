# Learning records version 1

This is the canonical shared record-format reference, embedded from `learning-mcp/docs/learning-format.md` and returned by `learning-cli guide --section record_format`. Through MCP invoke `learning_command` with the same literal args. Begin with `--help`, then `guide` for concise rules, repository context and focused process guides. Follow `next_offset` until null; smaller `--limit` values recover from truncation without external files or a local mirror. Rebuild/restart after guide changes. Documentation never substitutes for successful validation. The validator checks structure and declared evidence relationships, **not learner understanding or rubric validity**. Teaching, conversational approval and Git policy belong to the caller; no skill or dedicated agent is required.

## Files and authority

Every authored learning `.md` file starts with YAML frontmatter delimited by unindented `---` lines. UTF-8 is required. Unknown fields, unsupported versions, invalid enums, and invalid dates are errors. After frontmatter, the body begins with the required canonical navigation block; the remaining body is free-form prose. All authored bytes are preserved by server repair. Structured references are IDs, not paths. The navigation block is checked deterministically; arbitrary prose hyperlinks and external URLs outside it are not crawled or verified.

- `subjects/<slug>/overview.md`: kind `subject`; owns goals, scope, curriculum definitions, plan revisions, and explicit acceptance.
- `subjects/<slug>/topics/<name>.md`: kind `topic`; current judgments only, created lazily. Objectives are defined once in the curriculum.
- `subjects/<slug>/sessions/<name>.md`: kind `session`; approved planning, training, review, and pause/checkpoint records.
- `subjects/<slug>/assessments/<name>.md`: kind `assessment`; independent measurement, including initial diagnostics.
- `subjects/README.md` and `subjects/<slug>/progress.md`: generated sections only. Do not author YAML records at these reserved paths.

IDs start with a lowercase ASCII letter, contain only lowercase letters, digits, `.`, `_`, `-`, and are at most 128 bytes. Filenames/directories use lowercase ASCII letters, digits, `.`, `_`, `-` (the reserved `README.md` is an exception). Record IDs are unique across records; attempt IDs are unique across attempts. A topic ID starts with its subject ID plus `.` and has exactly one subject owner, even when subject namespaces overlap. Topic IDs persist across that subject's plan revisions. Do not change an objective under an existing ID: introduce a new ID for a changed objective. Titles, categories, and filenames may change with IDs preserved.

Dates are exact `YYYY-MM-DD`. Tool `as_of` defaults to the current UTC date and may be supplied explicitly for reproducible queries/tests. Session and acceptance dates cannot be later than that reference date. This does not verify when learning really occurred.

## Required learning navigation

Learning navigation is a contract, not an optional agent convention. Immediately after frontmatter (before headings or prose), put exactly one standalone marker pair outside code fences. For a subject overview at `subjects/<slug>/overview.md`:

```markdown
<!-- LEARNING-MCP:NAVIGATION:START -->
[← All subjects](../README.md) · [Progress](progress.md)
<!-- LEARNING-MCP:NAVIGATION:END -->
```

For a topic/session/assessment directly in its type directory (for example `subjects/<slug>/sessions/<name>.md`):

```markdown
<!-- LEARNING-MCP:NAVIGATION:START -->
[← Subject curriculum](../overview.md) · [Progress](../progress.md) · [All subjects](../../README.md)
<!-- LEARNING-MCP:NAVIGATION:END -->
```

The link line is canonical, with exactly these labels/order/separator and paths relative to the actual file. For deeper subdirectories add one `../` to each target per extra level. Do not guess a directory from its subject/topic ID: filenames may differ from IDs. CRLF line endings and blank lines around the link line are allowed; indentation, hidden/fenced blocks, duplicate markers, wrong subjects, dangling/absolute/external/escaping targets, or extra content in the block are not. `navigation.markers` / `navigation.links` diagnostics give the actual required line. Navigation is authored, so `repair: true` never inserts or fixes it. Correct it only within approved authored scope, preserving learner content, before generated repair.

Generated `subjects/README.md` links to each curriculum and progress page. Each generated progress page links back to all subjects and its curriculum; it lists every existing topic/session/assessment, including records without attempts and archived topics, with links to actual validated paths. Curriculum/progress/review rows link lazy topic detail records only if they exist. Generated indexes show record metadata, not copied responses or checkpoint text. Missing generated targets or stale/incorrect generated links produce `generated.stale`; explicit repair rebuilds them deterministically, then final read-only validation must pass. No placeholder topics or fake learner records are needed.

Existing version-1 records without this navigation must be explicitly migrated: read-only validation → inspect authored diagnostics → approve scoped link-only corrections → validate again → inspect pending generated paths → approve repair → repair → final read-only validation. This does not change the YAML schema version or any learner evidence. Missing live validation blocks learning-record commits; do not hand-edit generated sections or treat implementation tests as validation of actual learner files.

## Subject example

Illustrative schema only—not learner evidence:

```yaml
---
schema_version: 1
kind: subject
id: cs
title: Computer science
active_plan: null
plans:
  - id: cs-v1
    status: draft
    goal: Understand backend foundations
    scope: Foundational concepts; excludes advanced specializations
    topics:
      - id: cs.complexity
        title: Complexity
        category: [Algorithms, Foundations]
        objective: Compare linear and logarithmic growth on concrete inputs
        prerequisites: []
        importance: core
---
```

Plan array order is learning-plan history. Topic array order is recommended learning order; category arrays encode category/subcategory paths. `importance` is `core`, `optional`, or `goal_specific`. Prerequisites must exist in the same revision and be acyclic. A topic definition may recur across revisions, but its objective must stay identical.

To accept a draft after explicit learner acceptance: set its `status: accepted`, add `accepted_on: YYYY-MM-DD`, and select its ID in `active_plan`. Drafts must not contain `accepted_on`. Preserve old revisions in `plans`. Add a new draft revision without replacing the selected accepted revision; change `active_plan` only when the learner accepts the new one. With no accepted plan, the last draft is displayed, explicitly marked draft.

Write acceptance into the subject overview within approved scope and verify the saved file; mentioning acceptance only in chat does not persist it. Curriculum objectives should describe concepts the learner can explain, predict, distinguish, and apply—not project deliverables. Exercises support those objectives; completion alone is not understanding.

## Rubric-based subject ability

Curriculum progress and AI-evaluated measured ability are separate. Subject overviews may include optional `ability_reviews`; omit it or use `[]` when no justified rating exists. Unassessed is not zero, and no ability level is calculated from completed topics, confidence, attendance or pass counts. The tutor proposes rating scope and concrete level criteria during an approved assessment/review, evaluates actual evidence, exposes limitations, and allows disputes. Generic level meanings are **developing** (observed gaps), **foundational** (core explanations), **proficient** (reasoned application), and **advanced** (nuanced reasoning/novel cases). Criteria must be made specific to the subject and measured tasks; levels are not calibrated scores or rankings across subjects. A positive level requires some passing evidence as a structural minimum, not a formula that turns a pass into a particular level.

An illustrative optional field in subject frontmatter (not learner evidence):

```yaml
ability_reviews:
  - plan_revision: cs-v1
    evaluated_on: 2026-01-03
    level: foundational
    criteria: Explain the ordering precondition and elimination argument unaided
    evidence: [cs-attempt-one]
    rationale: The cited assessment explains why half the search space can be eliminated
    uncertainty: Only search was assessed; other topics and delayed retention remain unassessed
```

Reviews are append-only history in nondecreasing `evaluated_on` order; array order disambiguates same-day reevaluations. Each has an accepted `plan_revision`, actual date on/after acceptance and cited evidence and not after `as_of`, one allowed level, nonblank `criteria`, `rationale`, `uncertainty`, and a nonempty unique list of attempt IDs. Every cited attempt must resolve to the same subject and a topic in the reviewed plan, come from an assessment rather than coached practice, and be unassisted, clearly graded and non-inconclusive. Unknown, assisted, practice, uncertain, cross-subject, out-of-plan or future evidence is rejected. Historical reviews remain preserved; the latest review for the active accepted plan must also cite unsuperseded evidence. After a correction append a new current review citing corrected evidence rather than deleting prior evaluations. A newly accepted plan is unassessed until it has its own review; old ratings are never silently carried over.

The server deterministically validates the structure and declared evidence relationships, **not whether the AI's criteria/rating are pedagogically correct**. It does not create or upgrade ratings. Generated progress and subject discovery show the latest applicable review with date, plan, criteria, rationale, uncertainty, evidence and **distinct cited topics / total active-plan topics**. This is measured coverage, not a percentage ability score or a claim that all topics were assessed. Retention, transfer, topic judgments and learner confidence remain separate. Narrow evidence must be described as narrow; no rating is inferred for untouched subjects.

## Topic example

```yaml
---
schema_version: 1
kind: topic
id: cs.complexity
subject: cs
completion: not_started
independent: {status: unassessed, evidence: []}
retention: {status: unassessed, evidence: []}
transfer: {status: unassessed, evidence: []}
---
```

`completion` is `not_started`, `in_progress`, or `completed`; completion never implies independent performance. A missing lazy detail record yields null completion in discovery and `unrecorded` in generated tables, not an invented claim that learning has not started. Each judgment's `status` is `unassessed`, `needs_practice`, `provisional`, or `demonstrated`. Assessed judgments require a nonblank `criterion` and nonempty `evidence` attempt-ID list. Unassessed judgments have no evidence. The tool verifies relationships, not the adequacy of the criterion or a universal mastery threshold.

Optional `next_review: YYYY-MM-DD` requires a nonblank `review_policy` describing the agreed heuristic/retention goal. Due dates are candidates, not authorization to begin a session. Archived topics retain their evidence and can still appear in review queries, marked off the selected plan.

## Session and assessment format

```yaml
---
schema_version: 1
kind: session
id: cs-session-example
subject: cs
date: 2026-01-01
process: train
status: paused
plan_revision: cs-v1
approved_scope: Illustrative approved training scope and save policy
checkpoint: Next conversation should propose finishing the comparison exercise
attempts:
  - id: cs-attempt-example
    topic: cs.complexity
    dimension: practice
    task: Compare the number of steps for two supplied algorithms
    response: A faithful summary or actual learner response belongs here
    response_kind: summary
    assistance: hint
    assistance_notes: A growth-rate hint was supplied
    criteria: Identify the relationship between input size and work
    outcome: inconclusive
    grading: uncertain
    rationale: Illustrative placeholder, not an assessment of a real learner
---
```

Replace all illustrative values with actual information. Never fabricate responses, approval, dates, or achievements. An `approved_scope` declaration is not independent proof that approval occurred: the chat approval gate remains required.

- `status`: `active`, `paused`, `finished`. Paused records require a nonblank `checkpoint`. Make it useful for a fresh conversation: objectives, actual work so far, unfinished task, assistance, uncertainty, and next proposed step. Do not include unseen assessment solutions. Finished record bodies may retain next-step recommendations. These contents are tutor obligations, not semantic judgments performed by the validator.
- Session `process`: `plan`, `train`, `review`. Planning/progress-review records have `attempts: []`.
- Assessments use `kind: assessment`, `process: assess`, and the assessments directory. Their other fields use the same schema. `plan_revision` may be omitted for explicitly agreed initial diagnostics or bounded standalone sessions. When supplied, it must resolve in the subject and attempts must belong to that revision.
- Attempts are appended, never silently overwritten. Create them only after a response exists; do not save solution-bearing assessment content before the response.
- `dimension`: `practice`, `independent`, `retention`, `transfer`. Training attempts must be `practice`. Independent judgments use assessment attempts, not training success.
- `response_kind`: `verbatim` or `summary`; preserve the distinction. `task`, `response`, `criteria`, and `rationale` must be nonblank.
- `assistance`: `none`, `hint`, `worked_example`, `other`; assisted attempts require `assistance_notes`.
- `outcome`: `pass`, `needs_practice`, `inconclusive`. `grading`: `clear` or `uncertain`.
- Optional `confidence`: integer 0–100, collected before feedback. Never inferred from correctness.
- Retention requires `prior_attempt` for the same subject and topic on an earlier date and nonblank `intervening_exposure` (use `unknown` when unknown). A later calendar date is a structural minimum, not proof of an adequate scientific delay.
- Transfer requires a nonblank `novel_context`; the tool cannot determine whether it is genuinely novel.
- Corrections append a new attempt with `correction_of` referring to the same subject/topic/dimension on the same or an earlier date. Correction cycles are invalid. Current judgments must stop citing superseded attempts; the original evidence stays in the record.

Positive current judgments require clear, unassisted, unsuperseded passing assessment attempts of the matching subject, dimension and topic. `needs_practice` requires corresponding clear unaided negative evidence. Every cited attempt must qualify. Provisional versus demonstrated remains an explicit local criterion, not a server-invented cutoff. Confidence never changes these rules.

## Generated sections and validation

`subjects/README.md` uses `<!-- LEARNING-MCP:OVERVIEW:START -->` and matching `:END -->`. Each subject's `progress.md` uses `<!-- LEARNING-MCP:PROGRESS:START -->` and matching `:END -->`. Markers must occur once, be ordered, be unindented on their own lines, and not be inside a fenced code block or raw HTML context. To fail closed without guessing HTML container state, raw HTML/angle-bracket markup outside code fences before the end marker is rejected, even when tags appear closed; use ordinary Markdown, escaped text, or fenced examples instead. Complete standalone single-line comments are allowed; open/multiline comments are not. The server creates missing targets; existing targets without valid markers require human repair. Authored content outside the markers is preserved exactly.

`validate` defaults to `repair: false`: no writes, with `generated.stale` diagnostics for missing/outdated generated sections. `repair: true` updates only generated sections, after all sources and all generated boundaries validate. Repeating it with the same inputs and reference date performs no writes. It never repairs authored evidence or acceptance automatically.

Diagnostics include path, rule, message, and suggested fix. `line` is an actual YAML parser location or an unambiguously located top-level semantic field; it is null for missing fields, complex/nested semantic references without a reliable location map, filesystem errors, and generated drift. A null location is not replaced by a fabricated line number.

The server binds to the canonical startup working directory, an existing Git checkout with an exactly representable UTF-8 path, and reports it as `repository` in guide and learning results. Non-UTF-8 canonical paths fail at startup before serving or repair. Compare the path with the canonical workspace automatically; matching paths need no learner/operator confirmation. A real mismatch blocks local record access/saving; never guess or retarget. There are no `--root`, `--cwd`, positional directory arguments or root/cwd tool parameters. The directory stays pinned for the process lifetime; changing projects requires a new server instance. Only its `subjects/` is scanned/repaired. Symlinks/special files, unsafe layouts and reserved Git/configuration entries are rejected. Limits: 1 MiB per Markdown file, 32 MiB total Markdown, 8192 filesystem entries, 16 directory levels. Non-Markdown regular attachments are ignored but count toward entry limits.

Repair uses a create-new lock for cooperating server processes, checks source/target snapshots, and writes each generated file via a same-directory temporary file and rename. It is **not a multi-file transaction or a sandbox against hostile concurrent filesystem renames**. Invalid authored input causes no generated writes; an I/O/concurrency failure during repair may leave some already-reported generated files updated. Review reported paths and retry, rather than assuming rollback. A stale `.learning-mcp.lock` after a crash requires operator inspection/removal; the tutor must not enable shell to bypass it.

The initial session proposal discloses default scoped save, validation/approved generated repair, and local commit when the learner finishes or pauses. Session approval authorizes that closeout, not push. On errors, preserve any saved authored records and report diagnostics without rewriting history. Report Saved, Validated, Committed, and Pushed separately based on actual results; never claim blocked acceptance/checkpoints are persisted. Push requires separate explicit authorization through Git MCP. Missing remote/upstream blocks push, not otherwise authorized local commits.

In a fresh conversation, discover subjects with MCP, read the relevant overview's `active_plan` and revisions, and use repository glob/read on that subject's sessions and assessments to find recent relevant checkpoints. Resolve ambiguity using record dates/IDs/content and learner clarification. No additional MCP tool or persisted chat memory is required; read-only discovery does not authorize resuming the process.
