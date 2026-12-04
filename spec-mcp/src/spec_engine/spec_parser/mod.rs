use crate::validation_contract::RuleId;

use self::roadmap_refs::resolve_roadmap_references;
use super::diagnostics::error_issue_with_snapshot;
use super::io::{RepositoryIo, slug};
use super::model::{
    CapabilityView, EvaluationTracker, EvidenceState, Issue, RequirementView, RoadmapView,
    ScenarioKey, ScenarioView,
};

mod roadmap_refs;

#[derive(Default)]
struct SpecParseState {
    requirements: Vec<RequirementView>,
    current_requirement: Option<RequirementView>,
    current_scenario: Option<ScenarioView>,
}

struct SpecParseContext<'a> {
    relative: &'a str,
    roadmap: Option<&'a RoadmapView>,
    tracker: &'a mut EvaluationTracker,
    issues: &'a mut Vec<Issue>,
}

pub(super) fn parse_spec_file(
    io: &RepositoryIo,
    path: &str,
    relative: &str,
    roadmap: Option<&RoadmapView>,
    tracker: &mut EvaluationTracker,
    issues: &mut Vec<Issue>,
) -> Option<CapabilityView> {
    let content = match io.read_text(path) {
        Ok(content) => content,
        Err(error) => {
            issues.push(error_issue_with_snapshot(
                RuleId::RepositoryReadError,
                relative,
                None,
                format!("read spec: {error}"),
                tracker.snapshot(),
            ));
            return None;
        }
    };
    let lines: Vec<&str> = content.lines().collect();
    let title = lines
        .iter()
        .find_map(|line| line.strip_prefix("# "))
        .map(|value| value.trim_end_matches(" Specification").trim().to_string());
    let Some(title) = title else {
        issues.push(error_issue_with_snapshot(
            RuleId::CapabilityHeading,
            relative,
            Some(1),
            "missing `# ... Specification` heading",
            tracker.snapshot(),
        ));
        return None;
    };
    let purpose_start = lines.iter().position(|line| line.trim() == "## Purpose");
    let purpose = purpose_start
        .map(|start| section_text(&lines, start + 1))
        .unwrap_or_default();
    if purpose.is_empty() {
        issues.push(error_issue_with_snapshot(
            RuleId::CapabilityPurpose,
            relative,
            purpose_start.map(|line| line + 1),
            "missing non-empty `## Purpose`",
            tracker.snapshot(),
        ));
    }
    let requirements_start = lines
        .iter()
        .position(|line| line.trim() == "## Requirements");
    let Some(requirements_start) = requirements_start else {
        issues.push(error_issue_with_snapshot(
            RuleId::CapabilityRequirementsSection,
            relative,
            None,
            "missing `## Requirements` section",
            tracker.snapshot(),
        ));
        return None;
    };

    let capability_path = path
        .strip_prefix("specs/")
        .and_then(|path| path.strip_suffix("/spec.md"))
        .unwrap_or_default()
        .to_owned();
    if capability_path.is_empty() {
        issues.push(error_issue_with_snapshot(
            RuleId::RepositoryReadError,
            relative,
            None,
            "capability spec must be below specs/<capability>/",
            tracker.snapshot(),
        ));
    }

    let requirements = parse_requirements_section(
        &lines,
        requirements_start,
        relative,
        roadmap,
        tracker,
        issues,
    );
    Some(CapabilityView {
        path: capability_path,
        title,
        purpose: purpose_summary(&purpose),
        requirements,
        requirement_count: 0,
        scenario_count: 0,
        covered_count: 0,
        uncovered_count: 0,
        coverage: 0,
    })
}

fn parse_requirements_section(
    lines: &[&str],
    requirements_start: usize,
    relative: &str,
    roadmap: Option<&RoadmapView>,
    tracker: &mut EvaluationTracker,
    issues: &mut Vec<Issue>,
) -> Vec<RequirementView> {
    let mut state = SpecParseState::default();
    let mut context = SpecParseContext {
        relative,
        roadmap,
        tracker,
        issues,
    };
    for (index, line) in lines.iter().enumerate().skip(requirements_start + 1) {
        parse_spec_line(line, index, &mut state, &mut context);
    }
    finish_scenario(
        &mut state.current_requirement,
        &mut state.current_scenario,
        context.relative,
        context.roadmap,
        context.tracker,
        context.issues,
    );
    finish_requirement(&mut state.requirements, &mut state.current_requirement);
    if state.requirements.is_empty() {
        context.issues.push(error_issue_with_snapshot(
            RuleId::RepositoryReadError,
            relative,
            Some(requirements_start + 1),
            "requirements section has no requirements",
            context.tracker.snapshot(),
        ));
    }
    state.requirements
}

fn parse_spec_line(
    line: &str,
    index: usize,
    state: &mut SpecParseState,
    context: &mut SpecParseContext<'_>,
) {
    if let Some(rest) = line.strip_prefix("### Requirement:") {
        parse_requirement_heading(rest, index, state, context);
    } else if let Some(rest) = line.strip_prefix("#### Scenario:") {
        parse_scenario_heading(rest, index, state, context);
    } else if let Some(scenario) = state.current_scenario.as_mut() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("- **WHEN**") {
            scenario.when_count += 1;
        } else if trimmed.starts_with("- **THEN**") {
            scenario.then_count += 1;
        }
        if trimmed.starts_with("- **Implementation:**") {
            scenario.implementation_count += 1;
            scenario.implementation_lines.push(
                trimmed
                    .trim_start_matches("- **Implementation:**")
                    .trim()
                    .to_string(),
            );
        } else if trimmed.starts_with("- **Tests:**") {
            scenario.tests_count += 1;
        }
    }
}

fn parse_requirement_heading(
    heading: &str,
    index: usize,
    state: &mut SpecParseState,
    context: &mut SpecParseContext<'_>,
) {
    finish_scenario(
        &mut state.current_requirement,
        &mut state.current_scenario,
        context.relative,
        context.roadmap,
        context.tracker,
        context.issues,
    );
    finish_requirement(&mut state.requirements, &mut state.current_requirement);
    let rest = heading.trim();
    let mut parts = rest.splitn(2, char::is_whitespace);
    let Some(id) = parts.next().filter(|value| !value.is_empty()) else {
        context.issues.push(error_issue_with_snapshot(
            RuleId::RequirementIdentifierTitle,
            context.relative,
            Some(index + 1),
            "requirement is missing an identifier",
            context.tracker.snapshot(),
        ));
        return;
    };
    let Some(title) = parts
        .next()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        context.issues.push(error_issue_with_snapshot(
            RuleId::RequirementIdentifierTitle,
            context.relative,
            Some(index + 1),
            "requirement is missing a title",
            context.tracker.snapshot(),
        ));
        return;
    };
    state.current_requirement = Some(RequirementView {
        id: id.to_string(),
        title: title.to_string(),
        anchor: slug(&format!("requirement-{rest}")),
        scenarios: Vec::new(),
    });
}

fn parse_scenario_heading(
    heading: &str,
    index: usize,
    state: &mut SpecParseState,
    context: &mut SpecParseContext<'_>,
) {
    finish_scenario(
        &mut state.current_requirement,
        &mut state.current_scenario,
        context.relative,
        context.roadmap,
        context.tracker,
        context.issues,
    );
    let rest = heading.trim();
    if rest.is_empty() {
        context.issues.push(error_issue_with_snapshot(
            RuleId::ScenarioHeading,
            context.relative,
            Some(index + 1),
            "scenario is missing a stable code `(REQUIREMENT-ID-a)` and title",
            context.tracker.snapshot(),
        ));
        return;
    }
    let Some(requirement) = state.current_requirement.as_ref() else {
        context.issues.push(error_issue_with_snapshot(
            RuleId::ScenarioHeading,
            context.relative,
            Some(index + 1),
            "scenario is outside a requirement",
            context.tracker.snapshot(),
        ));
        return;
    };
    let Some((code, title)) = parse_coded_scenario_heading(
        rest,
        &requirement.id,
        context.relative,
        index + 1,
        context.tracker,
        context.issues,
    ) else {
        return;
    };
    let anchor = slug(&format!("scenario-{title}"));
    state.current_scenario = Some(ScenarioView {
        code,
        name: title,
        anchor: anchor.clone(),
        state: EvidenceState::Uncovered,
        direct_tests: Vec::new(),
        implementation_roadmap: Vec::new(),
        key: ScenarioKey {
            path: context.relative.to_string(),
            anchor,
        },
        when_count: 0,
        then_count: 0,
        implementation_count: 0,
        tests_count: 0,
        implementation_lines: Vec::new(),
    });
    if requirement.id.is_empty() {
        context.issues.push(error_issue_with_snapshot(
            RuleId::ScenarioHeading,
            context.relative,
            Some(index + 1),
            "scenario requirement is empty",
            context.tracker.snapshot(),
        ));
    }
}

fn parse_coded_scenario_heading(
    rest: &str,
    requirement_id: &str,
    relative: &str,
    line: usize,
    tracker: &mut EvaluationTracker,
    issues: &mut Vec<Issue>,
) -> Option<(String, String)> {
    if !rest.starts_with('(') {
        issues.push(error_issue_with_snapshot(
            RuleId::ScenarioHeading,
            relative,
            Some(line),
            "scenario is missing a stable code `(REQUIREMENT-ID-a)`",
            tracker.snapshot(),
        ));
        return None;
    }
    let Some(close) = rest.find(')') else {
        issues.push(error_issue_with_snapshot(
            RuleId::ScenarioHeading,
            relative,
            Some(line),
            "scenario is missing a stable code `(REQUIREMENT-ID-a)`",
            tracker.snapshot(),
        ));
        return None;
    };
    let code_inner = &rest[1..close];
    let title = rest[close + 1..].trim();
    if title.is_empty() {
        issues.push(error_issue_with_snapshot(
            RuleId::ScenarioHeading,
            relative,
            Some(line),
            "scenario is missing a title after code",
            tracker.snapshot(),
        ));
        return None;
    }
    if code_inner.is_empty() {
        issues.push(error_issue_with_snapshot(
            RuleId::ScenarioHeading,
            relative,
            Some(line),
            "scenario is missing a stable code `(REQUIREMENT-ID-a)`",
            tracker.snapshot(),
        ));
        return None;
    }
    // code must be requirement_id + "-" + suffix, suffix lowercase a-z, aa, etc.
    let expected_prefix = format!("{requirement_id}-");
    if code_inner == requirement_id {
        issues.push(error_issue_with_snapshot(
            RuleId::ScenarioHeading,
            relative,
            Some(line),
            format!("scenario code `({code_inner})` is missing lowercase suffix `-a`",),
            tracker.snapshot(),
        ));
        return None;
    }
    if !code_inner.starts_with(&expected_prefix) {
        // Check if it has a dash and prefix is wrong, or missing dash
        if code_inner.contains('-') {
            // If prefix != requirement_id, wrong prefix
            issues.push(error_issue_with_snapshot(
                RuleId::ScenarioHeading,
                relative,
                Some(line),
                format!("scenario code `({code_inner})` prefix must be `({requirement_id}-a)`",),
                tracker.snapshot(),
            ));
        } else {
            issues.push(error_issue_with_snapshot(
                RuleId::ScenarioHeading,
                relative,
                Some(line),
                format!("scenario code `({code_inner})` must be `({requirement_id}-a)`",),
                tracker.snapshot(),
            ));
        }
        return None;
    }
    let suffix = &code_inner[expected_prefix.len()..];
    if suffix.is_empty()
        || !suffix.chars().all(|c| c.is_ascii_lowercase())
        || suffix.chars().any(|c| !c.is_ascii_lowercase())
    {
        issues.push(error_issue_with_snapshot(
            RuleId::ScenarioHeading,
            relative,
            Some(line),
            format!("scenario code `({code_inner})` suffix must be lowercase `a`..`z`, `aa`..",),
            tracker.snapshot(),
        ));
        return None;
    }
    // also ensure suffix is not empty and is lowercase
    if suffix.chars().any(|c| !c.is_ascii_lowercase()) {
        issues.push(error_issue_with_snapshot(
            RuleId::ScenarioHeading,
            relative,
            Some(line),
            format!("scenario code `({code_inner})` suffix must be lowercase",),
            tracker.snapshot(),
        ));
        return None;
    }
    let code = format!("({code_inner})");
    Some((code, title.to_string()))
}

fn finish_scenario(
    requirement: &mut Option<RequirementView>,
    scenario: &mut Option<ScenarioView>,
    relative: &str,
    roadmap: Option<&RoadmapView>,
    tracker: &mut EvaluationTracker,
    issues: &mut Vec<Issue>,
) {
    let Some(mut value) = scenario.take() else {
        return;
    };
    if value.when_count == 0 {
        issues.push(error_issue_with_snapshot(
            RuleId::ScenarioBulletsWhenThen,
            relative,
            None,
            format!("scenario `{}` has no WHEN bullet", value.name),
            tracker.snapshot(),
        ));
    }
    if value.then_count == 0 {
        issues.push(error_issue_with_snapshot(
            RuleId::ScenarioBulletsWhenThen,
            relative,
            None,
            format!("scenario `{}` has no THEN bullet", value.name),
            tracker.snapshot(),
        ));
    }
    if value.implementation_count != 1 {
        issues.push(error_issue_with_snapshot(
            RuleId::ScenarioBulletsImplementationTests,
            relative,
            None,
            format!(
                "scenario `{}` must have exactly one Implementation bullet",
                value.name
            ),
            tracker.snapshot(),
        ));
    }
    if value.tests_count != 1 {
        issues.push(error_issue_with_snapshot(
            RuleId::ScenarioBulletsImplementationTests,
            relative,
            None,
            format!(
                "scenario `{}` must have exactly one Tests bullet",
                value.name
            ),
            tracker.snapshot(),
        ));
    }
    value.implementation_roadmap = resolve_roadmap_references(
        &value.implementation_lines,
        relative,
        roadmap,
        tracker,
        issues,
    );
    if let Some(requirement) = requirement.as_mut() {
        requirement.scenarios.push(value);
    } else {
        issues.push(error_issue_with_snapshot(
            RuleId::RepositoryReadError,
            relative,
            None,
            "scenario is not attached to a requirement",
            tracker.snapshot(),
        ));
    }
}

fn finish_requirement(
    requirements: &mut Vec<RequirementView>,
    requirement: &mut Option<RequirementView>,
) {
    if let Some(value) = requirement.take() {
        requirements.push(value);
    }
}

fn section_text(lines: &[&str], start: usize) -> String {
    lines[start..]
        .iter()
        .take_while(|line| !line.starts_with("## "))
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn purpose_summary(purpose: &str) -> String {
    let purpose = purpose.trim();
    if let Some(index) = purpose.find(". ") {
        purpose[..=index].to_string()
    } else {
        purpose.to_string()
    }
}
