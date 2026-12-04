#![forbid(unsafe_code)]
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]

mod common;
use common::*;
use serde_json::json;
use std::fs;

// Requirement: (LEARN-007) | specs/learning/spec.md#requirement-learn-007-learning-navigation
// Learning pages use actual validated record paths.
// Scenario: (LEARN-007-a) | specs/learning/spec.md#scenario-navigate-existing-learning-records
// Generated indexes expose existing curricula, progress and every child record.
// Scenario: (LEARN-007-c) | specs/learning/spec.md#scenario-refresh-stale-learning-navigation
// Renaming or deleting records makes generated navigation stale.
// Requirement: (LEARN-004) | specs/learning/spec.md#requirement-learn-004-generated-summaries
// Repair remains deterministic and preserves authored bytes.
// Scenario: (LEARN-004-a) | specs/learning/spec.md#scenario-repair-and-repeat
// Read-only checks and repeat repairs preserve records and wrappers.
// Proves: production repair emits reciprocal safe actual-path links, includes attempt-free records without copying contents, refreshes stale links and is idempotent.
// Flow: seed temporary nested/archived records and wrappers, call stdio check/repair, resolve all emitted links, rename/delete records, recheck/repair and compare source bytes, terminate and clean.
#[test]
fn navigate_and_refresh_existing_records() {
    let root = checkout();
    seed(root.path());
    fs::rename(
        root.path().join("subjects/cs/topics/search.md"),
        root.path().join("subjects/cs/topics/different-name.md"),
    )
    .unwrap();
    let mut plan = subject();
    let mut revision = plan["plans"][0].clone();
    revision["id"] = json!("cs-v2");
    revision["accepted_on"] = json!("2026-01-03");
    revision["topics"].as_array_mut().unwrap().pop();
    plan["plans"].as_array_mut().unwrap().push(revision);
    plan["active_plan"] = json!("cs-v2");
    write(root.path(), "subjects/cs/overview.md", &plan);
    let session_path = "subjects/cs/sessions/nested/planning.md";
    write(
        root.path(),
        session_path,
        &json!({"schema_version":1,"kind":"session","id":"cs-planning","subject":"cs","date":"2026-01-03","process":"plan","status":"paused","approved_scope":"Planning only","checkpoint":"PRIVATE-CHECKPOINT","attempts":[]}),
    );
    let session_bytes = fs::read(root.path().join(session_path)).unwrap();
    let paths = [
        "subjects/cs/overview.md",
        "subjects/cs/topics/different-name.md",
        "subjects/cs/assessments/one.md",
        session_path,
    ];
    let sources: Vec<_> = paths
        .iter()
        .map(|p| fs::read(root.path().join(p)).unwrap())
        .collect();
    let progress_path = root.path().join("subjects/cs/progress.md");
    fs::write(&progress_path, "User prefix\r\n<!-- LEARNING-MCP:PROGRESS:START -->\nstale\n<!-- LEARNING-MCP:PROGRESS:END -->\nUser suffix\r\n").unwrap();
    let mut client = Client::new(root.path());
    let check = client.call("validate", json!({"as_of":"2026-01-10"}));
    assert_eq!(check["valid"], false);
    assert!(
        check["issues"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["rule"] == "generated.stale")
    );
    assert!(!root.path().join("subjects/README.md").exists());
    let result = client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}));
    assert_eq!(result["valid"], true, "{result}");
    let index = fs::read_to_string(root.path().join("subjects/README.md")).unwrap();
    let progress = fs::read_to_string(&progress_path).unwrap();
    assert!(index.contains("[Computer science](cs/overview.md)"));
    assert!(index.contains("[Progress](cs/progress.md)"));
    for link in [
        "[← All subjects](../README.md) · [Subject curriculum](overview.md)",
        "[cs.search](topics/different-name.md)",
        "[cs-planning](sessions/nested/planning.md)",
        "[cs-assessment-one](assessments/one.md)",
        "[cs-attempt-one](assessments/one.md)",
    ] {
        assert!(progress.contains(link), "{link}");
    }
    for absent in [
        "topics/complexity.md",
        "PRIVATE-CHECKPOINT",
        "It permits eliminating",
    ] {
        assert!(!progress.contains(absent));
    }
    assert!(progress.starts_with("User prefix\r\n"));
    assert!(progress.ends_with("User suffix\r\n"));
    for (path, before) in paths.iter().zip(&sources) {
        assert_eq!(fs::read(root.path().join(path)).unwrap(), *before);
    }
    for path in ["subjects/README.md", "subjects/cs/progress.md"]
        .into_iter()
        .chain(paths)
    {
        let page = fs::read_to_string(root.path().join(path)).unwrap();
        for part in page.split("](").skip(1) {
            let target = part.split(')').next().unwrap().split('#').next().unwrap();
            let resolved = root
                .path()
                .join(path)
                .parent()
                .unwrap()
                .join(target)
                .canonicalize()
                .unwrap();
            assert!(resolved.starts_with(root.path().join("subjects").canonicalize().unwrap()));
            assert!(resolved.is_file());
        }
    }
    let repeated = client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}));
    assert_eq!(repeated["valid"], true);
    assert_eq!(repeated["changed_paths"], json!([]));
    assert_eq!(fs::read_to_string(&progress_path).unwrap(), progress);
    fs::rename(
        root.path().join(session_path),
        root.path().join("subjects/cs/sessions/nested/renamed.md"),
    )
    .unwrap();
    fs::remove_file(root.path().join("subjects/cs/topics/different-name.md")).unwrap();
    let stale = client.call("validate", json!({"as_of":"2026-01-10"}));
    assert_eq!(stale["valid"], false);
    assert!(
        stale["pending_paths"]
            .as_array()
            .unwrap()
            .contains(&json!("subjects/cs/progress.md"))
    );
    assert_eq!(fs::read_to_string(&progress_path).unwrap(), progress);
    let repaired = client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}));
    assert_eq!(repaired["valid"], true, "{repaired}");
    let updated = fs::read_to_string(&progress_path).unwrap();
    assert!(!updated.contains("different-name.md"));
    assert!(!updated.contains("nested/planning.md"));
    assert!(updated.contains("sessions/nested/renamed.md"));
    assert_eq!(
        fs::read(root.path().join("subjects/cs/sessions/nested/renamed.md")).unwrap(),
        session_bytes
    );
    assert_eq!(
        client.call("validate", json!({"as_of":"2026-01-10"}))["valid"],
        true
    );
}

// Requirement: (LEARN-007) | specs/learning/spec.md#requirement-learn-007-learning-navigation
// Authored navigation is required and never silently rewritten.
// Scenario: (LEARN-007-b) | specs/learning/spec.md#scenario-reject-invalid-authored-navigation
// Missing, hidden, malformed, incorrect and unsafe navigation fails closed.
// Proves: validation deterministically diagnoses invalid backlinks and refuses repair without changing any source or generated file.
// Flow: seed and repair a disposable baseline per case, corrupt each record kind/block/target, check twice including repair and discovery, compare diagnostics and all bytes, terminate and clean.
#[test]
fn reject_invalid_authored_navigation_without_writes() {
    for case in [
        "missing",
        "wrong-parent",
        "dangling",
        "escape",
        "external",
        "duplicate",
        "fenced",
        "tilde",
        "indent",
        "comment",
        "unclosed",
        "subject",
        "assessment",
    ] {
        let root = checkout();
        seed(root.path());
        let mut client = Client::new(root.path());
        assert_eq!(
            client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}))["valid"],
            true
        );
        let path = match case {
            "subject" => "subjects/cs/overview.md",
            "assessment" => "subjects/cs/assessments/one.md",
            _ => "subjects/cs/topics/search.md",
        };
        let target = root.path().join(path);
        let original = fs::read_to_string(&target).unwrap();
        let start = "<!-- LEARNING-MCP:NAVIGATION:START -->";
        let end = "<!-- LEARNING-MCP:NAVIGATION:END -->";
        let a = original.find(start).unwrap();
        let b = original.find(end).unwrap() + end.len();
        let block = &original[a..b];
        let bad = match case {
            "missing" => original.replace(block, ""),
            "wrong-parent" => original.replace("../overview.md", "../../other/overview.md"),
            "dangling" => original.replace("../progress.md", "../missing.md"),
            "escape" => original.replace("../overview.md", "../../../../.git/config"),
            "external" => original.replace("../overview.md", "https://example.invalid/overview.md"),
            "duplicate" => original.replace(block, &format!("{block}\n{block}")),
            "fenced" => original.replace(block, &format!("```md\n{block}\n```")),
            "tilde" => original.replace(block, &format!("~~~md\n{block}\n~~~")),
            "indent" => original.replace("[← Subject curriculum]", "    [← Subject curriculum]"),
            "comment" => original.replace(block, &format!("<!-- hidden\n{block}\n-->")),
            "unclosed" => original.replace(end, ""),
            "subject" => original.replace("../README.md", "../missing.md"),
            "assessment" => original.replace("../overview.md", "../missing.md"),
            _ => unreachable!(),
        };
        fs::write(&target, bad.as_bytes()).unwrap();
        let snapshots: Vec<_> = source_paths(root.path())
            .into_iter()
            .chain([
                root.path().join("subjects/README.md"),
                root.path().join("subjects/cs/progress.md"),
            ])
            .map(|p| {
                let b = fs::read(&p).unwrap();
                (p, b)
            })
            .collect();
        let invalid = client.call("validate", json!({"as_of":"2026-01-10"}));
        let repair = client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}));
        assert_eq!(invalid["valid"], false, "{case}: {invalid}");
        assert_eq!(invalid["issues"], repair["issues"]);
        assert_eq!(repair["changed_paths"], json!([]));
        let issue = &invalid["issues"][0];
        assert_eq!(issue["path"], path);
        assert!(issue["rule"].as_str().unwrap().starts_with("navigation."));
        assert!(issue["fix"].as_str().unwrap().contains("[Progress]"));
        assert!(
            !client.call("list_subjects", json!({"as_of":"2026-01-10"}))["issues"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        for (path, bytes) in snapshots {
            assert_eq!(fs::read(path).unwrap(), bytes);
        }
    }
}

// Requirement: (LEARN-007) | specs/learning/spec.md#requirement-learn-007-learning-navigation
// Generated and authored navigation must remain visible Markdown.
// Scenario: (LEARN-007-b) | specs/learning/spec.md#scenario-reject-invalid-authored-navigation
// Hidden authored navigation is invalid even with correct links.
// Requirement: (LEARN-005) | specs/learning/spec.md#requirement-learn-005-repository-confinement
// Ambiguous generated boundaries cannot authorize writes.
// Scenario: (LEARN-005-a) | specs/learning/spec.md#scenario-refuse-unsafe-filesystem-targets
// Raw HTML, comments and code containers fail closed.
// Proves: public validation refuses hidden or literal navigation deterministically without changing source or target bytes.
// Flow: seed and repair disposable records, wrap each generated/authored block in HTML/comment/code contexts, check and repair, compare diagnostics and snapshots, terminate and clean.
#[test]
fn refuse_hidden_or_literal_navigation_boundaries() {
    for (open, close) in [
        ("<pre>", "</pre>"),
        ("<div hidden>", "</div>"),
        ("prefix <div hidden>", "</div>"),
        ("<script type=\"text/plain\">", "</script>"),
        ("<!-- hidden", "-->"),
        ("<details>", "</details>"),
        ("```html", "```"),
        ("<div\nhidden>", "</div>"),
        ("    ```\n\n```", "```"),
        ("\t```\n\n```", "```"),
        ("```bad`info\n\n```", "```"),
        ("```md\n```\u{a0}", "```"),
    ] {
        for path in [
            "subjects/README.md",
            "subjects/cs/progress.md",
            "subjects/cs/topics/search.md",
        ] {
            let root = checkout();
            seed(root.path());
            let mut client = Client::new(root.path());
            assert_eq!(
                client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}))["valid"],
                true
            );
            let target = root.path().join(path);
            let original = fs::read_to_string(&target).unwrap();
            let start = original.find("<!-- LEARNING-MCP:").unwrap();
            let mut modified = original.clone();
            modified.insert_str(start, &format!("{open}\n"));
            modified.push_str(&format!("\n{close}\n"));
            fs::write(&target, modified).unwrap();
            let snapshots: Vec<_> = source_paths(root.path())
                .into_iter()
                .chain([
                    root.path().join("subjects/README.md"),
                    root.path().join("subjects/cs/progress.md"),
                ])
                .map(|p| {
                    let b = fs::read(&p).unwrap();
                    (p, b)
                })
                .collect();
            let check = client.call("validate", json!({"as_of":"2026-01-10"}));
            let repair = client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}));
            assert_eq!(check["valid"], false, "{path} {open}: {check}");
            assert_eq!(check["issues"], repair["issues"]);
            assert_eq!(repair["changed_paths"], json!([]));
            assert!(
                check["issues"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|i| i["rule"] == "navigation.markers" || i["rule"] == "generated.markers")
            );
            for (p, bytes) in snapshots {
                assert_eq!(fs::read(p).unwrap(), bytes);
            }
        }
    }
}
