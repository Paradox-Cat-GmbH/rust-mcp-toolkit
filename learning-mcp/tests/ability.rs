#![forbid(unsafe_code)]
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]

mod common;
use common::*;
use serde_json::json;
use std::{fs, path::Path, process::Command};

fn review() -> serde_json::Value {
    json!({"plan_revision":"cs-v1","evaluated_on":"2026-01-03","level":"foundational",
        "criteria":"Explain the ordering precondition and ordered elimination unaided.",
        "evidence":["cs-attempt-one"],"rationale":"The recorded assessment explains the elimination argument.",
        "uncertainty":"Only search was assessed; this is an AI judgment of cited evidence, not all-topic ability or delayed retention."})
}

fn cli_subjects(root: &Path) -> serde_json::Value {
    let output = Command::new(env!("CARGO_BIN_EXE_learning-cli"))
        .current_dir(root)
        .args(["list-subjects", "--as-of", "2026-01-10"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "learning-cli list-subjects failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_yaml_ng::from_str(std::str::from_utf8(&output.stdout).unwrap()).unwrap()
}

fn assert_ability_fields(
    actual: &serde_json::Value,
    expected: &serde_json::Value,
    assessed_topics: usize,
    planned_topics: usize,
) {
    for field in [
        "level",
        "evaluated_on",
        "plan_revision",
        "criteria",
        "rationale",
        "uncertainty",
        "evidence",
    ] {
        assert_eq!(actual[field], expected[field], "{field}");
    }
    assert_eq!(actual["assessed_topics"], assessed_topics);
    assert_eq!(actual["planned_topics"], planned_topics);
}

// Requirement: (LEARN-008) | specs/learning/spec.md#requirement-learn-008-rubric-based-subject-ability
// Ability is an authored AI rubric judgment separate from completion and coverage.
// Scenario: (LEARN-008-a) | specs/learning/spec.md#scenario-display-evidence-backed-rubric-ability
// Valid ratings expose criteria, evidence, date, limitations and coverage.
// Scenario: (LEARN-008-c) | specs/learning/spec.md#scenario-preserve-ability-history-across-revisions
// New curricula remain unrated and corrected evidence needs an appended review.
// Requirement: (LEARN-004) | specs/learning/spec.md#requirement-learn-004-generated-summaries
// Ability summaries remain derived views, not evaluation rewrites.
// Scenario: (LEARN-004-a) | specs/learning/spec.md#scenario-repair-and-repeat
// Repair preserves authored reviews and repeat repair does not write.
// Proves: production CLI and MCP discovery never derive ability from completion, expose every active review field and measured coverage, while generated progress names the reviewed plan and preserves history across evidence correction.
// Flow: seed temporary records, query unrated state, author/repair and inspect CLI/MCP discovery plus generated progress, select a new plan, append reviews and corrected evidence, assert rejection/recovery and preserved history, terminate and clean.
#[test]
fn display_scoped_ability_and_preserve_review_history() {
    let root = checkout();
    seed(root.path());
    let mut client = Client::new(root.path());
    let initial = client.call("list_subjects", json!({"as_of":"2026-01-10"}));
    assert!(initial["data"]["subjects"][0]["ability"].is_null());
    assert_eq!(
        initial["data"]["subjects"][0]["independently_demonstrated"],
        1
    );
    let mut plan = subject();
    plan["ability_reviews"] = json!([review()]);
    write(root.path(), "subjects/cs/overview.md", &plan);
    let authored = fs::read(root.path().join("subjects/cs/overview.md")).unwrap();
    let result = client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}));
    assert_eq!(result["valid"], true, "{result}");
    let cli_found = cli_subjects(root.path());
    assert_eq!(cli_found["issues"], json!([]));
    assert_ability_fields(
        &cli_found["data"]["subjects"][0]["ability"],
        &review(),
        1,
        2,
    );
    let progress = fs::read_to_string(root.path().join("subjects/cs/progress.md")).unwrap();
    for text in [
        "## Measured ability",
        "**foundational**",
        "**1/2 topics assessed**",
        "evaluated 2026-01-03",
        "[cs-attempt-one](assessments/one.md)",
        review()["uncertainty"].as_str().unwrap(),
        review()["criteria"].as_str().unwrap(),
        review()["rationale"].as_str().unwrap(),
    ] {
        assert!(progress.contains(text), "{text}");
    }
    assert!(progress.contains(
        "**foundational** — evaluated 2026-01-03 for `cs-v1`; **1/2 topics assessed** by the cited evidence."
    ));
    assert_eq!(
        fs::read(root.path().join("subjects/cs/overview.md")).unwrap(),
        authored
    );
    assert_eq!(
        client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}))["changed_paths"],
        json!([])
    );
    drop(client);
    let mut client = Client::new(root.path());
    let found = client.call("list_subjects", json!({"as_of":"2026-01-10"}));
    let ability = &found["data"]["subjects"][0]["ability"];
    assert_ability_fields(ability, &review(), 1, 2);
    assert_eq!(ability["level"], "foundational");
    assert_eq!(ability["assessed_topics"], 1);
    assert_eq!(ability["planned_topics"], 2);
    let mut revision = plan["plans"][0].clone();
    revision["id"] = json!("cs-v2");
    revision["accepted_on"] = json!("2026-01-04");
    plan["plans"].as_array_mut().unwrap().push(revision);
    plan["active_plan"] = json!("cs-v2");
    write(root.path(), "subjects/cs/overview.md", &plan);
    assert!(client.call("list_subjects", json!({"as_of":"2026-01-10"}))["data"]["subjects"][0]["ability"].is_null());
    assert_eq!(
        client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}))["valid"],
        true
    );
    assert!(
        fs::read_to_string(root.path().join("subjects/cs/progress.md"))
            .unwrap()
            .contains("**Unassessed**")
    );
    let mut latest = review();
    latest["plan_revision"] = json!("cs-v2");
    latest["evaluated_on"] = json!("2026-01-05");
    plan["ability_reviews"]
        .as_array_mut()
        .unwrap()
        .push(latest.clone());
    write(root.path(), "subjects/cs/overview.md", &plan);
    assert_eq!(
        client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}))["valid"],
        true
    );
    let mut assessment = assessment();
    let mut corrected = assessment["attempts"][0].clone();
    corrected["id"] = json!("cs-correction");
    corrected["correction_of"] = json!("cs-attempt-one");
    assessment["attempts"]
        .as_array_mut()
        .unwrap()
        .push(corrected);
    write(root.path(), "subjects/cs/assessments/one.md", &assessment);
    let mut detail = topic();
    detail["independent"]["evidence"] = json!(["cs-correction"]);
    write(root.path(), "subjects/cs/topics/search.md", &detail);
    let invalid = client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}));
    assert_eq!(invalid["valid"], false);
    assert!(
        invalid["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["rule"] == "ability.evidence")
    );
    assert_eq!(invalid["changed_paths"], json!([]));
    latest["evidence"] = json!(["cs-correction"]);
    latest["rationale"] =
        json!("Reevaluation cites the corrected assessment; old reviews remain historical.");
    plan["ability_reviews"].as_array_mut().unwrap().push(latest);
    write(root.path(), "subjects/cs/overview.md", &plan);
    let valid = client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}));
    assert_eq!(valid["valid"], true, "{valid}");
    let found = client.call("list_subjects", json!({"as_of":"2026-01-10"}));
    assert_eq!(
        found["data"]["subjects"][0]["ability"]["evidence"],
        json!(["cs-correction"])
    );
    let bytes = fs::read_to_string(root.path().join("subjects/cs/overview.md")).unwrap();
    let yaml = bytes.split("---").nth(1).unwrap();
    let saved: serde_json::Value = serde_yaml_ng::from_str(yaml).unwrap();
    assert_eq!(saved["ability_reviews"].as_array().unwrap().len(), 3);
    assert_eq!(saved["ability_reviews"][0], review());
}

// Requirement: (LEARN-008) | specs/learning/spec.md#requirement-learn-008-rubric-based-subject-ability
// Ability claims require structurally eligible evidence and a dated rubric.
// Scenario: (LEARN-008-b) | specs/learning/spec.md#scenario-reject-unsupported-ability-ratings
// Invalid criteria, dates, levels, plans and evidence cannot be repaired into a grade.
// Proves: production validation fails closed for unsupported ratings without changing evidence or generated pages.
// Flow: seed and repair a disposable baseline per invalid case, mutate a review/evidence, call stdio repair, assert diagnostics/no writes and unchanged snapshots, terminate and clean.
#[test]
fn reject_unsupported_ability_ratings() {
    for case in [
        "empty",
        "missing",
        "duplicate",
        "assisted",
        "uncertain",
        "practice",
        "inconclusive",
        "before-evidence",
        "before-acceptance",
        "future",
        "order",
        "criteria",
        "rationale",
        "uncertainty",
        "unknown-level",
        "missing-plan",
        "draft-plan",
        "off-plan",
        "foreign",
        "no-pass",
    ] {
        let root = checkout();
        seed(root.path());
        let mut client = Client::new(root.path());
        assert_eq!(
            client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}))["valid"],
            true
        );
        let mut plan = subject();
        let mut rating = review();
        let mut assessment = assessment();
        let mut detail = topic();
        detail["independent"] = json!({"status":"unassessed","evidence":[]});
        match case {
            "empty" => rating["evidence"] = json!([]),
            "missing" => rating["evidence"] = json!(["unknown-attempt"]),
            "duplicate" => rating["evidence"] = json!(["cs-attempt-one", "cs-attempt-one"]),
            "assisted" => {
                assessment["attempts"][0]["assistance"] = json!("hint");
                assessment["attempts"][0]["assistance_notes"] = json!("Hint given");
            }
            "uncertain" => assessment["attempts"][0]["grading"] = json!("uncertain"),
            "practice" => assessment["attempts"][0]["dimension"] = json!("practice"),
            "inconclusive" => assessment["attempts"][0]["outcome"] = json!("inconclusive"),
            "before-evidence" => rating["evaluated_on"] = json!("2026-01-01"),
            "before-acceptance" => plan["plans"][0]["accepted_on"] = json!("2026-01-04"),
            "future" => rating["evaluated_on"] = json!("2099-01-01"),
            "criteria" => rating["criteria"] = json!(" "),
            "rationale" => rating["rationale"] = json!(""),
            "uncertainty" => rating["uncertainty"] = json!(""),
            "unknown-level" => rating["level"] = json!("100-percent"),
            "missing-plan" => rating["plan_revision"] = json!("missing-plan"),
            "draft-plan" => {
                let mut draft = plan["plans"][0].clone();
                draft["id"] = json!("cs-draft");
                draft["status"] = json!("draft");
                draft.as_object_mut().unwrap().remove("accepted_on");
                plan["plans"].as_array_mut().unwrap().push(draft);
                rating["plan_revision"] = json!("cs-draft");
            }
            "off-plan" => {
                let mut p = plan["plans"][0].clone();
                p["id"] = json!("cs-other");
                p["topics"].as_array_mut().unwrap().pop();
                plan["plans"].as_array_mut().unwrap().push(p);
                rating["plan_revision"] = json!("cs-other");
            }
            "foreign" => {
                let mut p = subject();
                p["id"] = json!("other");
                p["plans"][0]["topics"][0]["id"] = json!("other.complexity");
                p["plans"][0]["topics"][1]["id"] = json!("other.search");
                p["plans"][0]["topics"][1]["prerequisites"] = json!(["other.complexity"]);
                write(root.path(), "subjects/other/overview.md", &p);
                let mut a = assessment.clone();
                a["subject"] = json!("other");
                a["id"] = json!("other-assessment");
                a["attempts"][0]["id"] = json!("other-attempt");
                a["attempts"][0]["topic"] = json!("other.search");
                write(root.path(), "subjects/other/assessments/one.md", &a);
                rating["evidence"] = json!(["other-attempt"]);
            }
            "no-pass" => assessment["attempts"][0]["outcome"] = json!("needs_practice"),
            "order" => {}
            _ => unreachable!(),
        }
        plan["ability_reviews"] = json!([rating]);
        if case == "order" {
            let mut earlier = review();
            earlier["evaluated_on"] = json!("2026-01-02");
            plan["ability_reviews"]
                .as_array_mut()
                .unwrap()
                .push(earlier);
        }
        write(root.path(), "subjects/cs/overview.md", &plan);
        write(root.path(), "subjects/cs/assessments/one.md", &assessment);
        write(root.path(), "subjects/cs/topics/search.md", &detail);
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
        let invalid = client.call("validate", json!({"repair":true,"as_of":"2026-01-10"}));
        assert_eq!(invalid["valid"], false, "{case}: {invalid}");
        assert_eq!(invalid["changed_paths"], json!([]));
        assert!(
            invalid["issues"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["rule"].as_str().unwrap().starts_with("ability.")
                    || ["field.empty", "format.schema"].contains(&i["rule"].as_str().unwrap())),
            "{case}: {invalid}"
        );
        for (path, bytes) in snapshots {
            assert_eq!(fs::read(path).unwrap(), bytes);
        }
    }
}
