#![forbid(unsafe_code)]
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]

mod common;
#[path = "../../cmd-mcp/tests/support/git_fixture.rs"]
mod git_fixture;
use common::*;
use serde_json::json;
use std::{fs, path::Path};

fn git_at(root: &Path, args: &[&str]) {
    let output = git_fixture::git_command(root).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

// Requirement: (LEARN-001) | specs/learning/spec.md#requirement-learn-001-authoring-and-discovery
// Authoring guidance and discovery are accessible at the public MCP boundary.
// Scenario: (LEARN-001-a) | specs/learning/spec.md#scenario-discover-an-empty-repository
// An empty checkout has no invented learner progress.
// Requirement: (LEARN-005) | specs/learning/spec.md#requirement-learn-005-repository-confinement
// Discovery rejects traversal parameters without modifying protected content.
// Scenario: (LEARN-005-a) | specs/learning/spec.md#scenario-refuse-unsafe-filesystem-targets
// An unsafe subject query fails without changing learning content or Git metadata.
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// The server serves MCP on standard streams by default.
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// A spawned learning server initializes and serves its CLI adapter over stdio.
// Requirement: (CMD-014) | specs/cmd/spec.md#requirement-cmd-014-readable-structured-responses
// Structured learning results use the shared readable YAML presentation.
// Scenario: (CMD-014-b) | specs/cmd/spec.md#scenario-structured-tools-return-readable-fields
// Complete guidance and inventories retain their values without embedded JSON.
// Proves: initialized clients receive succinct deployed help, canonical repository context, YAML responses and empty inventories, while traversal queries fail without writes.
// Flow: create a disposable checkout, launch the production binary, initialize/discover, reject traversal, compare protected bytes and absent learning content, terminate and clean fixtures.
#[test]
fn discover_empty_repository() {
    let root = checkout();
    let mut client = Client::new(root.path());
    let tools = client.request("tools/list", json!({}));
    let mut names: Vec<_> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["learning_command"]);
    let description = tools["result"]["tools"][0]["description"].as_str().unwrap();
    assert!(description.contains("--help") && description.contains("guide for focused guides"));
    for (args, expected) in [
        (json!(["--help"]), "Usage: learning-cli"),
        (json!(["help", "guide"]), "Usage: learning-cli guide"),
    ] {
        let response = client.request(
            "tools/call",
            json!({"name":"learning_command","arguments":{"args":args}}),
        );
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            text.contains("exit_code: 0") && text.contains(expected),
            "{text}"
        );
        assert!(text.contains("guide"), "{text}");
    }
    let guidance = client.call("guide", json!({}));
    assert_eq!(guidance["schema_version"], 1);
    assert_eq!(
        guidance["instructions"].as_str().unwrap(),
        include_str!("../docs/help.md")
    );
    assert!(guidance["instructions"].as_str().unwrap().chars().count() < 1500);
    assert_eq!(
        guidance["repository"],
        json!(root.path().canonicalize().unwrap())
    );
    assert_eq!(guidance["sections"].as_array().unwrap().len(), 5);
    assert_eq!(
        client.call("list_subjects", json!({}))["data"]["subjects"],
        json!([])
    );
    assert_eq!(
        client.call("due_reviews", json!({}))["data"]["reviews"],
        json!([])
    );
    assert!(!root.path().join("subjects").exists());
    assert_eq!(
        client.call("list_topics", json!({"subject_id":"../escape"}))["issues"][0]["rule"],
        "query.subject"
    );
    assert!(!root.path().join("subjects").exists());
    assert_eq!(
        fs::read_to_string(root.path().join(".git/config")).unwrap(),
        "protected Git metadata\n"
    );
}

// Requirement: (LEARN-001) | specs/learning/spec.md#requirement-learn-001-authoring-and-discovery
// Focused deployed guides are retrievable without mirrors or external reads.
// Scenario: (LEARN-001-c) | specs/learning/spec.md#scenario-retrieve-focused-help
// Indexed sections reconstruct exactly through bounded Unicode-safe pages.
// Scenario: (LEARN-001-d) | specs/learning/spec.md#scenario-reject-invalid-help-selectors
// Invalid selectors, ranges and wire inputs fail without writes.
// Proves: the guide command returns a succinct index and exact focused guides, supports small-page recovery even with malformed learning records, and rejects invalid requests without repository writes.
// Flow: start a production stdio server in a disposable checkout with malformed records, enumerate guides, reconstruct all deployed sections at two page sizes, reject invalid inputs, compare protected/record bytes and absent generated files, stop and clean.
#[test]
fn focused_help_without_local_mirror() {
    let root = checkout();
    fs::create_dir(root.path().join("subjects")).unwrap();
    fs::write(root.path().join("subjects/broken.md"), "not frontmatter").unwrap();
    let mut client = Client::new(root.path());
    let index = client.call("guide", json!({}));
    assert_eq!(index["instructions"], include_str!("../docs/help.md"));
    assert!(index["instructions"].as_str().unwrap().chars().count() < 1500);
    let expected = [
        ("plan", include_str!("../docs/plan.md")),
        ("train", include_str!("../docs/train.md")),
        ("assess", include_str!("../docs/assess.md")),
        ("review", include_str!("../docs/review.md")),
        ("record_format", include_str!("../docs/learning-format.md")),
    ];
    assert_eq!(
        index["sections"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["section"].as_str().unwrap())
            .collect::<Vec<_>>(),
        expected.iter().map(|(name, _)| *name).collect::<Vec<_>>()
    );
    for (section, canonical) in expected {
        for limit in [None, Some(377)] {
            let mut text = String::new();
            let mut offset = 0;
            loop {
                let mut args = json!({"section":section,"offset":offset});
                if let Some(limit) = limit {
                    args["limit"] = json!(limit);
                }
                let page = client.call("guide", args);
                assert_eq!(page["issues"], json!([]));
                assert_eq!(page["repository"], index["repository"]);
                assert_eq!(page["section"], section);
                assert_eq!(page["offset"], offset);
                assert_eq!(page["total_chars"], canonical.chars().count());
                let chunk = page["instructions"].as_str().unwrap();
                assert!(!chunk.is_empty());
                assert!(chunk.chars().count() <= limit.unwrap_or(2000));
                text.push_str(chunk);
                if page["next_offset"].is_null() {
                    break;
                }
                let next = page["next_offset"].as_u64().unwrap();
                assert_eq!(next, offset + chunk.chars().count() as u64);
                offset = next;
            }
            assert_eq!(text, canonical);
        }
    }
    for args in [
        json!({"section":"unknown"}),
        json!({"section":"../plan"}),
        json!({"section":"PLAN"}),
        json!({"offset":0}),
        json!({"limit":10}),
        json!({"section":"train","limit":0}),
        json!({"section":"train","limit":2001}),
        json!({"section":"train","offset":include_str!("../docs/train.md").chars().count()}),
        json!({"section":"train","offset":u64::MAX}),
    ] {
        let error = client.call("guide", args);
        assert_eq!(error["issues"][0]["rule"], "help.query");
        assert!(!error["issues"][0]["message"].as_str().unwrap().is_empty());
        assert!(
            error["issues"][0]["fix"]
                .as_str()
                .unwrap()
                .contains("Run guide for sections")
        );
        assert!(error["instructions"].is_null());
        assert_eq!(error["repository"], index["repository"]);
    }
    for args in [
        json!({"process":"train"}),
        json!({"section":12}),
        json!({"section":"train","offset":-1}),
        json!({"section":"train","limit":"10"}),
        json!({"root":"/elsewhere"}),
        json!({"cwd":"/elsewhere"}),
    ] {
        let error = client.request(
            "tools/call",
            json!({"name":"learning_command","arguments":args}),
        );
        assert!(
            error.get("error").is_some() || error["result"]["isError"] == true,
            "{error}"
        );
        let diagnostic = error["error"]["message"]
            .as_str()
            .or_else(|| error["result"]["content"][0]["text"].as_str())
            .expect("wire rejection must have a diagnostic");
        assert!(
            diagnostic.contains("invalid") || diagnostic.contains("unknown field"),
            "{diagnostic}"
        );
    }
    let removed = client.request("tools/call", json!({"name":"learning_auth","arguments":{}}));
    assert!(removed.get("error").is_some() || removed["result"]["isError"] == true);
    assert_eq!(
        fs::read_to_string(root.path().join("subjects/broken.md")).unwrap(),
        "not frontmatter"
    );
    assert_eq!(
        fs::read_to_string(root.path().join(".git/config")).unwrap(),
        "protected Git metadata\n"
    );
    assert!(!root.path().join("subjects/README.md").exists());
    assert!(!root.path().join("docs/learning-format.md").exists());
}

// Requirement: (LEARN-001) | specs/learning/spec.md#requirement-learn-001-authoring-and-discovery
// Fresh processes rediscover authored curricula without chat memory.
// Scenario: (LEARN-001-b) | specs/learning/spec.md#scenario-rediscover-a-saved-curriculum
// Accepted revisions remain selected with a newer draft and paused checkpoint.
// Requirement: (LEARN-002) | specs/learning/spec.md#requirement-learn-002-structural-diagnostics
// Required session fields are checked before generated repair.
// Scenario: (LEARN-002-a) | specs/learning/spec.md#scenario-reject-invalid-records-without-repair
// An empty paused checkpoint fails without writes.
// Proves: discovery selects the saved accepted curriculum and validation preserves acceptance and useful checkpoint bytes across restarts.
// Flow: seed a temporary checkout, add a draft and paused session, reject an empty checkpoint, repair/recheck a useful one, restart and rediscover, compare source bytes, terminate and clean.
#[test]
fn rediscover_saved_curriculum_and_preserve_checkpoint() {
    let root = checkout();
    seed(root.path());
    let mut plan = subject();
    let mut draft = plan["plans"][0].clone();
    draft["id"] = json!("cs-v2");
    draft["status"] = json!("draft");
    draft.as_object_mut().unwrap().remove("accepted_on");
    draft["topics"].as_array_mut().unwrap().pop();
    plan["plans"].as_array_mut().unwrap().push(draft);
    write(root.path(), "subjects/cs/overview.md", &plan);
    let session_path = "subjects/cs/sessions/cs-paused.md";
    let mut session = json!({"schema_version":1,"kind":"session","id":"cs-paused","subject":"cs","date":"2026-01-09","process":"train","status":"paused","plan_revision":"cs-v1","approved_scope":"Explain ordered elimination; save, validate and commit locally on pause; no push","checkpoint":"", "attempts":[]});
    write(root.path(), session_path, &session);
    let invalid_source = fs::read(root.path().join(session_path)).unwrap();
    let mut client = Client::new(root.path());
    let invalid = client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}));
    assert_eq!(invalid["valid"], false);
    assert!(
        invalid["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["rule"] == "session.checkpoint")
    );
    assert_eq!(invalid["changed_paths"], json!([]));
    assert_eq!(
        fs::read(root.path().join(session_path)).unwrap(),
        invalid_source
    );
    assert!(!root.path().join("subjects/README.md").exists());
    session["checkpoint"] = json!(
        "Objective cs.search: discussed ordering; next propose explaining why the upper half can be eliminated. No learner response yet, no hints, understanding unassessed."
    );
    write(root.path(), session_path, &session);
    let saved_plan = fs::read(root.path().join("subjects/cs/overview.md")).unwrap();
    let saved_checkpoint = fs::read(root.path().join(session_path)).unwrap();
    let check = client.call("validate", json!({"as_of":"2026-01-10"}));
    assert_eq!(check["valid"], false);
    assert!(
        check["issues"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["rule"] == "generated.stale")
    );
    assert_eq!(
        client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}))["valid"],
        true
    );
    assert_eq!(
        client.call("validate", json!({"as_of":"2026-01-10"}))["valid"],
        true
    );
    drop(client);
    let mut resumed = Client::new(root.path());
    let discovered = resumed.call("list_subjects", json!({"as_of":"2026-01-10"}));
    assert_eq!(discovered["issues"], json!([]));
    let s = &discovered["data"]["subjects"][0];
    assert_eq!(s["active_plan"], "cs-v1");
    assert_eq!(s["selected_plan"], "cs-v1");
    assert_eq!(s["planned_topics"], 2);
    assert_eq!(s["overview"], "subjects/cs/overview.md");
    let topics = resumed.call(
        "list_topics",
        json!({"subject_id":"cs","as_of":"2026-01-10"}),
    );
    assert_eq!(topics["issues"], json!([]));
    assert_eq!(topics["data"]["topics"].as_array().unwrap().len(), 2);
    assert_eq!(
        resumed.call("validate", json!({"as_of":"2026-01-10"}))["valid"],
        true
    );
    assert_eq!(
        fs::read(root.path().join("subjects/cs/overview.md")).unwrap(),
        saved_plan
    );
    assert_eq!(
        fs::read(root.path().join(session_path)).unwrap(),
        saved_checkpoint
    );
}

// Requirement: (LEARN-002) | specs/learning/spec.md#requirement-learn-002-structural-diagnostics
// Invalid authored records prevent generated writes.
// Scenario: (LEARN-002-a) | specs/learning/spec.md#scenario-reject-invalid-records-without-repair
// Malformed, duplicate, cyclic and unresolved input fails closed.
// Proves: public validation returns actionable diagnostics without changing evidence or creating generated files.
// Flow: seed disposable checkouts, mutate each structural property, call production validation with repair, assert diagnostics and unchanged sources/absent outputs, terminate and clean.
#[test]
fn reject_invalid_records_without_writes() {
    for case in [
        "version",
        "unknown",
        "duplicate",
        "cycle",
        "self-cycle",
        "missing",
        "malformed",
        "acceptance",
        "future",
        "date",
        "namespace",
    ] {
        let root = checkout();
        seed(root.path());
        let mut plan = subject();
        match case {
            "version" => plan["schema_version"] = json!(2),
            "unknown" => plan["surprise"] = json!(true),
            "duplicate" => write(root.path(), "subjects/cs/topics/duplicate.md", &topic()),
            "cycle" => plan["plans"][0]["topics"][0]["prerequisites"] = json!(["cs.search"]),
            "self-cycle" => {
                plan["plans"][0]["topics"][0]["prerequisites"] = json!(["cs.complexity"])
            }
            "missing" => plan["plans"][0]["topics"][1]["prerequisites"] = json!(["cs.missing"]),
            "acceptance" => plan["plans"][0]["status"] = json!("draft"),
            "future" => plan["plans"][0]["accepted_on"] = json!("2099-01-01"),
            "date" => plan["plans"][0]["accepted_on"] = json!("2026-1-1"),
            "namespace" => plan["plans"][0]["topics"][0]["id"] = json!("other.topic"),
            _ => (),
        }
        write(root.path(), "subjects/cs/overview.md", &plan);
        if case == "malformed" {
            fs::write(
                root.path().join("subjects/cs/overview.md"),
                "---\nbroken: [\n---\n",
            )
            .unwrap();
        }
        let original = fs::read(root.path().join("subjects/cs/overview.md")).unwrap();
        let mut client = Client::new(root.path());
        let result = client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}));
        assert_eq!(result["valid"], false, "{case}: {result}");
        assert!(!result["issues"].as_array().unwrap().is_empty());
        assert!(result["issues"][0]["path"].is_string());
        assert!(result["issues"][0]["fix"].is_string());
        if case == "version" {
            let issue = result["issues"]
                .as_array()
                .unwrap()
                .iter()
                .find(|i| i["rule"] == "schema.version")
                .unwrap();
            let line = issue["line"].as_u64().unwrap() as usize;
            assert!(line > 1);
            assert!(
                String::from_utf8(original.clone())
                    .unwrap()
                    .lines()
                    .nth(line - 1)
                    .unwrap()
                    .starts_with("schema_version:")
            );
        }
        if case == "cycle" {
            assert!(
                result["issues"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|i| i["rule"] == "prerequisite.cycle")
                    .unwrap()["line"]
                    .is_null()
            );
        }
        assert_eq!(
            fs::read(root.path().join("subjects/cs/overview.md")).unwrap(),
            original
        );
        assert!(!root.path().join("subjects/README.md").exists());
        assert!(!root.path().join("subjects/cs/progress.md").exists());
    }
}

// Requirement: (LEARN-003) | specs/learning/spec.md#requirement-learn-003-evidence-consistency
// Evidence consistency is distinct from judging genuine understanding.
// Scenario: (LEARN-003-a) | specs/learning/spec.md#scenario-reject-unsupported-learning-judgments
// Assisted, uncertain, superseded and dimension-inappropriate claims are rejected.
// Proves: production validation diagnoses unsupported judgments without rewriting learner attempts.
// Flow: seed temporary records, mutate evidence assistance/grade/correction/dimension references, call stdio repair, assert expected failures and unchanged source/absent outputs, terminate and clean.
#[test]
fn reject_unsupported_judgments() {
    for case in [
        "assisted",
        "uncertain",
        "superseded",
        "immediate",
        "transfer",
        "wrong_dimension",
        "missing_evidence",
        "correction_cycle",
    ] {
        let root = checkout();
        seed(root.path());
        let mut record = assessment();
        let mut detail = topic();
        match case {
            "assisted" => {
                record["attempts"][0]["assistance"] = json!("hint");
                record["attempts"][0]["assistance_notes"] = json!("A hint was supplied");
            }
            "uncertain" => record["attempts"][0]["grading"] = json!("uncertain"),
            "superseded" => {
                let mut correction = record["attempts"][0].clone();
                correction["id"] = json!("cs-correction");
                correction["correction_of"] = json!("cs-attempt-one");
                record["attempts"].as_array_mut().unwrap().push(correction);
            }
            "immediate" => {
                let mut retention = record["attempts"][0].clone();
                retention["id"] = json!("cs-retention");
                retention["dimension"] = json!("retention");
                retention["prior_attempt"] = json!("cs-attempt-one");
                retention["intervening_exposure"] = json!("none");
                record["attempts"].as_array_mut().unwrap().push(retention);
                detail["retention"] = json!({"status":"demonstrated","criterion":"Recall after a gap","evidence":["cs-retention"]});
            }
            "transfer" => {
                let mut transfer = record["attempts"][0].clone();
                transfer["id"] = json!("cs-transfer");
                transfer["dimension"] = json!("transfer");
                record["attempts"].as_array_mut().unwrap().push(transfer);
                detail["transfer"] = json!({"status":"demonstrated","criterion":"Apply to a novel context","evidence":["cs-transfer"]});
            }
            "wrong_dimension" => record["attempts"][0]["dimension"] = json!("practice"),
            "missing_evidence" => record["attempts"][0]["id"] = json!("cs-other-attempt"),
            "correction_cycle" => record["attempts"][0]["correction_of"] = json!("cs-attempt-one"),
            _ => unreachable!(),
        }
        write(root.path(), "subjects/cs/assessments/one.md", &record);
        write(root.path(), "subjects/cs/topics/search.md", &detail);
        let original = fs::read(root.path().join("subjects/cs/assessments/one.md")).unwrap();
        let mut client = Client::new(root.path());
        let result = client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}));
        assert_eq!(result["valid"], false, "{case}: {result}");
        let expected = match case {
            "immediate" => "retention.delay",
            "transfer" => "transfer.context",
            "correction_cycle" => "correction.cycle",
            _ => "judgment.unsupported",
        };
        assert!(
            result["issues"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["rule"] == expected),
            "{case}: {result}"
        );
        if matches!(case, "immediate" | "transfer") {
            assert!(
                !result["issues"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|i| i["rule"] == "judgment.unsupported"),
                "must not be confounded: {result}"
            );
        }
        assert_eq!(
            fs::read(root.path().join("subjects/cs/assessments/one.md")).unwrap(),
            original
        );
        assert!(!root.path().join("subjects/README.md").exists());
    }
}

// Requirement: (LEARN-004) | specs/learning/spec.md#requirement-learn-004-generated-summaries
// Explicit repair updates only designated generated sections.
// Scenario: (LEARN-004-a) | specs/learning/spec.md#scenario-repair-and-repeat
// Repeat repair is idempotent and preserves authored wrappers.
// Proves: production repair emits evidence-linked summaries and review queues without changing authored records or Git metadata.
// Flow: seed temporary records with authored wrappers, call read-only then repair twice via stdio, compare bytes and changed paths, query topics/reviews, terminate and clean.
#[test]
fn repair_preserves_and_is_idempotent() {
    let root = checkout();
    seed(root.path());
    let target = root.path().join("subjects/cs/progress.md");
    fs::write(&target, "Authored prefix\r\n\n<!-- LEARNING-MCP:PROGRESS:START -->\nstale\n<!-- LEARNING-MCP:PROGRESS:END -->\nAuthored suffix\r\n").unwrap();
    let sources: Vec<_> = source_paths(root.path())
        .iter()
        .map(fs::read)
        .collect::<Result<_, _>>()
        .unwrap();
    let mut client = Client::new(root.path());
    let check = client.call("validate", json!({"as_of":"2026-01-10"}));
    assert_eq!(check["valid"], false);
    assert!(!root.path().join("subjects/README.md").exists());
    let repaired = client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}));
    assert_eq!(repaired["valid"], true, "{repaired}");
    assert_eq!(repaired["changed_paths"].as_array().unwrap().len(), 2);
    let bytes = fs::read(&target).unwrap();
    let text = String::from_utf8(bytes.clone()).unwrap();
    assert!(text.starts_with("Authored prefix\r\n"));
    assert!(text.ends_with("Authored suffix\r\n"));
    assert!(text.contains("[cs-attempt-one](assessments/one.md)"));
    assert!(text.contains("unrecorded | unassessed"));
    let repeated = client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}));
    assert_eq!(repeated["valid"], true);
    assert_eq!(repeated["repaired"], false);
    assert_eq!(repeated["changed_paths"], json!([]));
    assert_eq!(fs::read(&target).unwrap(), bytes);
    assert_eq!(
        client.call("validate", json!({"as_of":"2026-01-10"}))["valid"],
        true
    );
    assert_eq!(
        client.call("due_reviews", json!({"as_of":"2026-01-10"}))["data"]["reviews"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        client.call(
            "list_topics",
            json!({"subject_id":"cs","as_of":"2026-01-10"})
        )["data"]["topics"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    for (path, original) in source_paths(root.path()).iter().zip(sources) {
        assert_eq!(fs::read(path).unwrap(), original);
    }
    assert_eq!(
        fs::read_to_string(root.path().join(".git/config")).unwrap(),
        "protected Git metadata\n"
    );
}

// Requirement: (LEARN-005) | specs/learning/spec.md#requirement-learn-005-repository-confinement
// Unsafe generated boundaries and unexpected request fields fail closed.
// Scenario: (LEARN-005-a) | specs/learning/spec.md#scenario-refuse-unsafe-filesystem-targets
// Malformed generated-section boundaries leave the existing target unchanged.
// Scenario: (LEARN-005-b) | specs/learning/spec.md#scenario-reject-invalid-queries
// An unexpected request `cwd` is rejected rather than redirecting the configured root.
// Proves: malformed and fenced generated markers never authorize overwrites, and an unexpected request `cwd` is rejected.
// Flow: seed temporary checkouts with malformed generated targets, invoke production validation, assert each target is unchanged and no overview is written, then send a request with an unexpected `cwd` and assert the error response.
#[test]
fn refuse_ambiguous_targets_and_root_override() {
    for content in [
        "Authored file with no markers\n",
        "<!-- LEARNING-MCP:PROGRESS:END -->\n<!-- LEARNING-MCP:PROGRESS:START -->\n",
        "```text\n<!-- LEARNING-MCP:PROGRESS:START -->\n<!-- LEARNING-MCP:PROGRESS:END -->\n```\n",
        "<!-- LEARNING-MCP:PROGRESS:START -->\n<!-- LEARNING-MCP:PROGRESS:START -->\n<!-- LEARNING-MCP:PROGRESS:END -->\n",
        "<!-- LEARNING-MCP:PROGRESS:START -->\nAuthored text <!-- LEARNING-MCP:PROGRESS:END -->",
        "<!-- LEARNING-MCP:PROGRESS:START -->\rAuthored text\n<!-- LEARNING-MCP:PROGRESS:END -->\n",
        "<!-- LEARNING-MCP:PROGRESS:START -->\nstale\n<!-- LEARNING-MCP:PROGRESS:END -->\rAuthored suffix\n",
    ] {
        let root = checkout();
        seed(root.path());
        let target = root.path().join("subjects/cs/progress.md");
        fs::write(&target, content).unwrap();
        let mut client = Client::new(root.path());
        let result = client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}));
        assert_eq!(result["valid"], false);
        assert_eq!(fs::read_to_string(&target).unwrap(), content);
        assert!(
            result["issues"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["rule"] == "generated.markers")
        );
        assert!(!root.path().join("subjects/README.md").exists());
        let response = client.request("tools/call", json!({"name":"learning_command","arguments":{"args":["validate","--repair","--as-of","2026-01-10"],"cwd":"../../"}}));
        assert!(response.get("error").is_some() || response["result"]["isError"] == true);
    }
}

// Requirement: (LEARN-005) | specs/learning/spec.md#requirement-learn-005-repository-confinement
// Every generated target must be a regular file before repair begins.
// Scenario: (LEARN-005-a) | specs/learning/spec.md#scenario-refuse-unsafe-filesystem-targets
// Directories at reserved targets are invalid input, not a mid-repair failure.
// Proves: reserved-path directories block all generated writes and leave sources unchanged.
// Flow: seed disposable records, create each conflicting directory, call production stdio repair, assert diagnostic/no writes/unchanged sources/no lock, terminate and clean.
#[test]
fn refuse_generated_target_directories_before_any_write() {
    for reserved in ["subjects/README.md", "subjects/cs/progress.md"] {
        let root = checkout();
        seed(root.path());
        fs::create_dir(root.path().join(reserved)).unwrap();
        let sources: Vec<_> = source_paths(root.path())
            .iter()
            .map(fs::read)
            .collect::<Result<_, _>>()
            .unwrap();
        let mut client = Client::new(root.path());
        let result = client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}));
        assert_eq!(result["valid"], false);
        assert_eq!(result["changed_paths"], json!([]));
        assert!(
            result["issues"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["rule"] == "generated.type")
        );
        for target in ["subjects/README.md", "subjects/cs/progress.md"] {
            if target == reserved {
                assert!(root.path().join(target).is_dir());
            } else {
                assert!(!root.path().join(target).exists());
            }
        }
        for (path, original) in source_paths(root.path()).iter().zip(sources) {
            assert_eq!(fs::read(path).unwrap(), original);
        }
        assert!(!root.path().join("subjects/.learning-mcp.lock").exists());
    }
}

// Requirement: (LEARN-003) | specs/learning/spec.md#requirement-learn-003-evidence-consistency
// Judgments remain dimension-specific with the accepted curriculum selected.
// Scenario: (LEARN-003-b) | specs/learning/spec.md#scenario-preserve-distinct-valid-evidence
// Independent, delayed and novel-context evidence retain distinct judgments.
// Proves: production responses keep learning dimensions separate and do not select an unaccepted revision.
// Flow: seed accepted/draft revisions and distinct evidence in a temporary checkout, launch stdio, repair/query, assert statuses and accepted plan, terminate and clean.
#[test]
fn accepted_plan_stays_active_and_delayed_evidence_is_separate() {
    let root = checkout();
    seed(root.path());
    let mut plan = subject();
    let mut draft = plan["plans"][0].clone();
    draft["id"] = json!("cs-v2");
    draft["status"] = json!("draft");
    draft.as_object_mut().unwrap().remove("accepted_on");
    draft["topics"].as_array_mut().unwrap().pop();
    plan["plans"].as_array_mut().unwrap().push(draft);
    write(root.path(), "subjects/cs/overview.md", &plan);
    let mut later = assessment();
    later["id"] = json!("cs-assessment-two");
    later["date"] = json!("2026-01-09");
    later["attempts"][0]["id"] = json!("cs-retention");
    later["attempts"][0]["dimension"] = json!("retention");
    later["attempts"][0]["prior_attempt"] = json!("cs-attempt-one");
    later["attempts"][0]["intervening_exposure"] = json!("unknown");
    let mut transfer = later["attempts"][0].clone();
    transfer["id"] = json!("cs-transfer");
    transfer["dimension"] = json!("transfer");
    transfer["novel_context"] = json!("Apply ordered elimination to a new diagnostic problem");
    later["attempts"].as_array_mut().unwrap().push(transfer);
    write(root.path(), "subjects/cs/assessments/two.md", &later);
    let mut detail = topic();
    detail["retention"] = json!({"status":"demonstrated","criterion":"Explain unaided after the stated gap","evidence":["cs-retention"]});
    detail["transfer"] = json!({"status":"provisional","criterion":"Reason about the novel application","evidence":["cs-transfer"]});
    write(root.path(), "subjects/cs/topics/search.md", &detail);
    let mut client = Client::new(root.path());
    let result = client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}));
    assert_eq!(result["valid"], true, "{result}");
    assert_eq!(result["summary"]["subjects"][0]["planned_topics"], 2);
    assert_eq!(result["summary"]["subjects"][0]["active_plan"], "cs-v1");
    let topics = client.call(
        "list_topics",
        json!({"subject_id":"cs","as_of":"2026-01-10"}),
    );
    let search = topics["data"]["topics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == "cs.search")
        .unwrap();
    assert_eq!(search["independent"], "demonstrated");
    assert_eq!(search["retention"], "demonstrated");
    assert_eq!(search["transfer"], "provisional");
}

// Requirement: (LEARN-005) | specs/learning/spec.md#requirement-learn-005-repository-confinement
// Symlinks cannot escape the repository learning directory.
// Scenario: (LEARN-005-a) | specs/learning/spec.md#scenario-refuse-unsafe-filesystem-targets
// Unsafe filesystem layouts are rejected before repair.
// Proves: stdio validation refuses symlinked roots, directories, sources and targets without altering external content.
// Flow: create disposable checkouts and external sentinels, install each symlink layout, invoke production repair, assert refusal and untouched sentinel, terminate and clean.
#[cfg(unix)]
#[test]
fn refuse_symlink_layouts() {
    use std::os::unix::fs::symlink;
    for case in ["root", "directory", "source", "target"] {
        let root = checkout();
        let external = tempfile::tempdir().unwrap();
        let sentinel = external.path().join("sentinel.md");
        fs::write(&sentinel, "External authored content\n").unwrap();
        if case == "root" {
            symlink(external.path(), root.path().join("subjects")).unwrap();
        } else {
            seed(root.path());
            match case {
                "directory" => {
                    symlink(external.path(), root.path().join("subjects/cs/external")).unwrap()
                }
                "source" => {
                    let source = root.path().join("subjects/cs/overview.md");
                    fs::remove_file(&source).unwrap();
                    symlink(&sentinel, &source).unwrap();
                }
                "target" => {
                    symlink(&sentinel, root.path().join("subjects/cs/progress.md")).unwrap()
                }
                _ => unreachable!(),
            }
        }
        let mut client = Client::new(root.path());
        let result = client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}));
        assert_eq!(result["valid"], false, "{case}: {result}");
        assert_eq!(
            fs::read_to_string(&sentinel).unwrap(),
            "External authored content\n"
        );
        assert!(!external.path().join("README.md").exists());
    }
}

// Requirement: (LEARN-005) | specs/learning/spec.md#requirement-learn-005-repository-confinement
// Invalid requests fail closed without selecting paths or dates implicitly.
// Scenario: (LEARN-005-b) | specs/learning/spec.md#scenario-reject-invalid-queries
// Strict parameters, IDs and ISO dates are enforced at the wire boundary.
// Requirement: (LEARN-002) | specs/learning/spec.md#requirement-learn-002-structural-diagnostics
// Acyclic shared prerequisites must not be mistaken for cycles.
// Scenario: (LEARN-002-b) | specs/learning/spec.md#scenario-accept-shared-prerequisites
// A diamond prerequisite graph validates successfully.
// Proves: malformed queries do not write data, valid IDs distinguish unknown from invalid, and shared prerequisites validate through the public tool.
// Flow: launch a disposable checkout, call malformed requests and dates, assert refusal/no writes, seed a diamond curriculum, repair and assert validity, terminate and clean.
#[test]
fn strict_queries_and_shared_prerequisites() {
    let root = checkout();
    let mut client = Client::new(root.path());
    for input in ["2026-1-10", "2026-02-30", "../escape", ""] {
        for tool in ["validate", "list_subjects", "due_reviews"] {
            assert_eq!(
                client.call(tool, json!({"as_of":input}))["issues"][0]["rule"],
                "query.date"
            );
        }
    }
    for id in [
        "",
        "../escape",
        "/absolute",
        "C:\\escape",
        "Upper",
        "two words",
        "é",
        &"a".repeat(129),
    ] {
        assert_eq!(
            client.call("list_topics", json!({"subject_id":id}))["issues"][0]["message"],
            "invalid subject ID"
        );
    }
    for id in ["cs", "cs.search", "cs-session-1"] {
        assert_eq!(
            client.call("list_topics", json!({"subject_id":id}))["issues"][0]["message"],
            "unknown subject ID"
        );
    }
    for (name, args) in [
        ("validate", json!({"repair":true,"root":"/"})),
        ("list_subjects", json!({"cwd":"/"})),
        ("list_topics", json!({})),
        ("validate", json!({"repair":"true"})),
    ] {
        let response = client.call(name, args);
        assert!(response["error"].is_string(), "{response}");
    }
    assert!(!root.path().join("subjects").exists());
    let mut plan = subject();
    let mut branch = plan["plans"][0]["topics"][1].clone();
    branch["id"] = json!("cs.other");
    plan["plans"][0]["topics"]
        .as_array_mut()
        .unwrap()
        .push(branch.clone());
    branch["id"] = json!("cs.join");
    branch["prerequisites"] = json!(["cs.search", "cs.other"]);
    plan["plans"][0]["topics"]
        .as_array_mut()
        .unwrap()
        .push(branch);
    write(root.path(), "subjects/cs/overview.md", &plan);
    assert_eq!(
        client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}))["valid"],
        true
    );
}

// Requirement: (LEARN-003) | specs/learning/spec.md#requirement-learn-003-evidence-consistency
// Topic ownership and supporting attempts remain within the same subject.
// Scenario: (LEARN-003-c) | specs/learning/spec.md#scenario-reject-cross-subject-evidence
// Overlapping valid namespaces cannot share topics or borrow judgments, retention or corrections.
// Proves: the real MCP diagnoses ownership collisions and each foreign evidence relationship, refuses discovery credit and performs no repair writes; distinct topics remain valid under overlapping namespaces.
// Flow: seed temporary records with overlapping subjects, first validate unique ownership then introduce a shared topic and foreign evidence per case, snapshot all sources/generated pages, check and repair over stdio, assert deterministic rules/no writes/unchanged bytes, terminate and clean.
#[test]
fn reject_cross_subject_evidence_without_writes() {
    for case in ["judgment", "retention", "correction"] {
        let root = checkout();
        seed(root.path());
        let mut own = subject();
        let mut foreign = subject();
        foreign["id"] = json!("cs.branch");
        foreign["title"] = json!("Separate subject");
        foreign["active_plan"] = json!("branch-v1");
        foreign["plans"][0]["id"] = json!("branch-v1");
        let mut shared = own["plans"][0]["topics"][1].clone();
        shared["id"] = json!("cs.branch.shared");
        shared["prerequisites"] = json!([]);
        foreign["plans"][0]["topics"] = json!([shared.clone()]);
        write(root.path(), "subjects/branch/overview.md", &foreign);
        let mut foreign_assessment = assessment();
        foreign_assessment["subject"] = json!("cs.branch");
        foreign_assessment["id"] = json!("branch-assessment");
        foreign_assessment["plan_revision"] = json!("branch-v1");
        foreign_assessment["attempts"][0]["id"] = json!("branch-attempt");
        foreign_assessment["attempts"][0]["topic"] = json!("cs.branch.shared");
        write(
            root.path(),
            "subjects/branch/assessments/one.md",
            &foreign_assessment,
        );
        let mut client = Client::new(root.path());
        // Prefix-overlapping subject IDs alone remain legal when topics are uniquely owned.
        let baseline = client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}));
        assert_eq!(baseline["valid"], true, "{baseline}");
        own["plans"][0]["topics"]
            .as_array_mut()
            .unwrap()
            .push(shared);
        write(root.path(), "subjects/cs/overview.md", &own);
        let mut detail = topic();
        detail["id"] = json!("cs.branch.shared");
        detail["independent"]["evidence"] = json!(["branch-attempt"]);
        let expected = match case {
            "judgment" => "judgment.unsupported",
            _ => {
                let mut local = assessment();
                local["id"] = json!("local-assessment");
                local["date"] = json!("2026-01-09");
                local["attempts"][0]["id"] = json!("local-attempt");
                local["attempts"][0]["topic"] = json!("cs.branch.shared");
                detail["independent"]["evidence"] = json!(["local-attempt"]);
                if case == "retention" {
                    local["attempts"][0]["dimension"] = json!("retention");
                    local["attempts"][0]["prior_attempt"] = json!("branch-attempt");
                    local["attempts"][0]["intervening_exposure"] = json!("unknown");
                    detail["independent"] = json!({"status":"unassessed","evidence":[]});
                    detail["retention"] = json!({"status":"demonstrated","criterion":"Recall after the gap","evidence":["local-attempt"]});
                } else {
                    local["attempts"][0]["correction_of"] = json!("branch-attempt");
                }
                write(root.path(), "subjects/cs/assessments/local.md", &local);
                if case == "retention" {
                    "retention.delay"
                } else {
                    "correction.reference"
                }
            }
        };
        write(root.path(), "subjects/cs/topics/shared.md", &detail);
        let mut paths = source_paths(root.path());
        paths.extend(
            [
                "subjects/branch/overview.md",
                "subjects/branch/assessments/one.md",
                "subjects/cs/topics/shared.md",
                "subjects/README.md",
                "subjects/cs/progress.md",
                "subjects/branch/progress.md",
            ]
            .map(|p| root.path().join(p)),
        );
        if case != "judgment" {
            paths.push(root.path().join("subjects/cs/assessments/local.md"));
        }
        let snapshots: Vec<_> = paths
            .into_iter()
            .map(|p| {
                let b = fs::read(&p).unwrap();
                (p, b)
            })
            .collect();
        let check = client.call("validate", json!({"as_of":"2026-01-10"}));
        let repair = client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}));
        assert_eq!(check["valid"], false, "{case}: {check}");
        assert_eq!(check["issues"], repair["issues"]);
        assert_eq!(repair["changed_paths"], json!([]));
        assert!(
            check["issues"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["rule"] == "topic.ownership"),
            "{check}"
        );
        assert!(
            check["issues"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["rule"] == expected),
            "{case}: {check}"
        );
        let discovery = client.call("list_subjects", json!({"as_of":"2026-01-10"}));
        assert!(discovery.get("data").is_none());
        assert!(!discovery["issues"].as_array().unwrap().is_empty());
        for (path, bytes) in snapshots {
            assert_eq!(fs::read(path).unwrap(), bytes);
        }
        assert!(!root.path().join("subjects/.learning-mcp.lock").exists());
        assert_eq!(
            fs::read_to_string(root.path().join(".git/config")).unwrap(),
            "protected Git metadata\n"
        );
    }
}

// Requirement: (LEARN-009) | specs/learning/spec.md#requirement-learn-009-startup-and-transports
// No-argument servers use only their startup working directory, including linked worktrees.
// Scenario: (LEARN-009-c) | specs/learning/spec.md#scenario-startup-working-directory-isolation
// A .git-file linked worktree reads and repairs its own learning records, not the primary checkout; directory selectors remain rejected.
// Requirement: (LEARN-005) | specs/learning/spec.md#requirement-learn-005-repository-confinement
// Strict requests never select another data root.
// Scenario: (LEARN-005-b) | specs/learning/spec.md#scenario-reject-invalid-queries
// Root/cwd fields are rejected by the single args-only command adapter.
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// Stdio is usable without any CLI arguments.
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// The production binary initializes and serves learning tools with an empty argument list.
// Proves: no-argument production servers isolate a primary checkout and two genuine linked worktrees, discover and repair only their startup roots, reject directory selectors, and leave the empty sibling without learning records or generated files.
// Flow: create a primary Git checkout and two registered .git-file linked worktrees, seed only the first linked worktree, launch stdio binaries in the primary, seeded worktree, then empty sibling, compare canonical roots/data, reject root/cwd fields, repair the primary and seeded worktree while checking the sibling stays empty, and verify authored records and Git bytes.
#[test]
fn startup_directory_is_only_learning_repository() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let third = tempfile::tempdir().unwrap();
    git_at(first.path(), &["init"]);
    fs::write(first.path().join("tracked.txt"), "learning fixture\n").unwrap();
    git_at(first.path(), &["add", "tracked.txt"]);
    git_at(
        first.path(),
        &[
            "-c",
            "user.name=Learning E2E",
            "-c",
            "user.email=learning-e2e@example.invalid",
            "commit",
            "-m",
            "primary fixture",
        ],
    );
    let linked_root = second.path().join("linked");
    git_at(
        first.path(),
        &[
            "worktree",
            "add",
            "--detach",
            linked_root.to_str().unwrap(),
            "HEAD",
        ],
    );
    let sibling_root = third.path().join("sibling");
    git_at(
        first.path(),
        &[
            "worktree",
            "add",
            "--detach",
            sibling_root.to_str().unwrap(),
            "HEAD",
        ],
    );
    assert!(linked_root.join(".git").is_file());
    assert!(sibling_root.join(".git").is_file());
    seed(&linked_root);
    assert!(!sibling_root.join("subjects").exists());
    let originals: Vec<_> = source_paths(&linked_root)
        .iter()
        .map(fs::read)
        .collect::<Result<_, _>>()
        .unwrap();
    let primary_git_config = fs::read(first.path().join(".git/config")).unwrap();
    let linked_git_file = fs::read(linked_root.join(".git")).unwrap();
    let sibling_git_file = fs::read(sibling_root.join(".git")).unwrap();
    let assert_sibling_untouched = || {
        assert!(
            !sibling_root.join("subjects").exists(),
            "sibling worktree must remain free of learning records and generated files"
        );
        assert!(!sibling_root.join("subjects/README.md").exists());
        assert!(!sibling_root.join("subjects/.learning-mcp.lock").exists());
        assert_eq!(
            fs::read(sibling_root.join(".git")).unwrap(),
            sibling_git_file
        );
    };
    // Starting through an alias must report the real canonical checkout identity.
    #[cfg(unix)]
    let alias_parent = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let alias = alias_parent.path().join("checkout-alias");
    #[cfg(unix)]
    std::os::unix::fs::symlink(first.path(), &alias).unwrap();
    #[cfg(unix)]
    let launch_path = alias.as_path();
    #[cfg(not(unix))]
    let launch_path = first.path();
    let mut a = Client::new(launch_path);
    let mut b = Client::new(&linked_root);
    let mut c = Client::new(&sibling_root);
    for (client, root) in [
        (&mut a, first.path()),
        (&mut b, linked_root.as_path()),
        (&mut c, sibling_root.as_path()),
    ] {
        let expected = json!(root.canonicalize().unwrap());
        assert_eq!(client.call("guide", json!({}))["repository"], expected);
        assert_eq!(
            client.call("list_subjects", json!({"as_of":"2026-01-10"}))["repository"],
            expected
        );
    }
    for client in [&mut a, &mut b, &mut c] {
        let tools = client.request("tools/list", json!({}));
        for tool in tools["result"]["tools"].as_array().unwrap() {
            let name = tool["name"].as_str().unwrap();
            let schema = &tool["inputSchema"];
            assert_eq!(schema["additionalProperties"], false, "{name}: {schema}");
            for field in ["root", "cwd"] {
                assert!(
                    schema["properties"].get(field).is_none(),
                    "{name}: {schema}"
                );
                let mut args = json!({"args":["guide"]});
                args[field] = json!(linked_root.to_str().unwrap());
                let result = client.request("tools/call", json!({"name":name,"arguments":args}));
                assert!(
                    result.get("error").is_some() || result["result"]["isError"] == true,
                    "{name} {field}: {result}"
                );
            }
        }
    }
    let primary_subjects = a.call("list_subjects", json!({"as_of":"2026-01-10"}));
    assert_eq!(primary_subjects["data"]["subjects"], json!([]));
    let linked_subjects = b.call("list_subjects", json!({"as_of":"2026-01-10"}));
    assert_eq!(
        linked_subjects["data"]["subjects"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(linked_subjects["data"]["subjects"][0]["id"], "cs");
    assert_eq!(
        linked_subjects["data"]["subjects"][0]["title"],
        "Computer science"
    );
    assert_eq!(
        c.call("list_subjects", json!({"as_of":"2026-01-10"}))["data"]["subjects"],
        json!([])
    );
    assert_sibling_untouched();
    assert!(!first.path().join("subjects").exists());
    assert!(!linked_root.join("subjects/README.md").exists());
    let repaired_a = a.call("validate", json!({"repair":true,"as_of":"2026-01-10"}));
    assert_eq!(
        repaired_a["repository"],
        json!(first.path().canonicalize().unwrap())
    );
    assert_eq!(repaired_a["valid"], true, "{repaired_a}");
    assert_eq!(repaired_a["changed_paths"], json!(["subjects/README.md"]));
    assert!(!first.path().join("subjects/cs").exists());
    assert!(!linked_root.join("subjects/README.md").exists());
    assert_sibling_untouched();
    assert_eq!(
        c.call("list_subjects", json!({"as_of":"2026-01-10"}))["data"]["subjects"],
        json!([])
    );
    let repaired_b = b.call("validate", json!({"repair":true,"as_of":"2026-01-10"}));
    assert_eq!(repaired_b["valid"], true, "{repaired_b}");
    assert_eq!(
        repaired_b["changed_paths"],
        json!(["subjects/README.md", "subjects/cs/progress.md"])
    );
    assert!(linked_root.join("subjects/cs/progress.md").exists());
    assert_sibling_untouched();
    assert_eq!(
        c.call("list_subjects", json!({"as_of":"2026-01-10"}))["data"]["subjects"],
        json!([])
    );
    let empty_index = fs::read_to_string(first.path().join("subjects/README.md")).unwrap();
    assert!(!empty_index.contains("Computer science"));
    assert!(
        fs::read_to_string(linked_root.join("subjects/README.md"))
            .unwrap()
            .contains("Computer science")
    );
    assert_eq!(
        a.call("list_subjects", json!({"as_of":"2026-01-10"}))["data"]["subjects"],
        json!([])
    );
    let linked_subjects = b.call("list_subjects", json!({"as_of":"2026-01-10"}));
    assert_eq!(
        linked_subjects["data"]["subjects"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(linked_subjects["data"]["subjects"][0]["id"], "cs");
    assert_eq!(
        c.call("list_subjects", json!({"as_of":"2026-01-10"}))["data"]["subjects"],
        json!([])
    );
    assert_sibling_untouched();
    for client in [&mut a, &mut b] {
        assert_eq!(
            client.call("validate", json!({"as_of":"2026-01-10"}))["valid"],
            true
        );
        assert_eq!(
            client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}))["changed_paths"],
            json!([])
        );
    }
    for (path, bytes) in source_paths(&linked_root).iter().zip(originals) {
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
    assert_eq!(
        fs::read(first.path().join(".git/config")).unwrap(),
        primary_git_config
    );
    assert_eq!(fs::read(linked_root.join(".git")).unwrap(), linked_git_file);
    assert_eq!(
        fs::read(sibling_root.join(".git")).unwrap(),
        sibling_git_file
    );
    for root in [first.path(), linked_root.as_path()] {
        assert!(!root.join("subjects/.learning-mcp.lock").exists());
    }
    assert_sibling_untouched();
}
