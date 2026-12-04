use crate::validation_contract::RuleId;

use super::ScanLine;

#[derive(Debug)]
pub(super) struct RawAnnotation {
    pub(super) requirement_id: String,
    pub(super) requirement_target_path: String,
    pub(super) requirement_target_anchor: String,
    pub(super) scenario_code: String,
    pub(super) scenario_target_path: String,
    pub(super) scenario_target_anchor: String,
    pub(super) source_path: String,
    pub(super) line: usize,
    pub(super) symbol: String,
}

#[derive(Debug)]
pub(super) struct PendingAnnotation {
    pub(super) requirement_id: String,
    pub(super) requirement_target_path: String,
    pub(super) requirement_target_anchor: String,
    pub(super) line: usize,
}

pub(super) struct ScanProblem {
    pub(super) rule: RuleId,
    pub(super) line: Option<usize>,
    pub(super) message: String,
}

pub(super) fn contains_canonical_id(text: &str) -> bool {
    let mut index = 0;
    let bytes = text.as_bytes();
    while index < bytes.len() {
        if bytes[index] == b'('
            && let Some(end) = text[index + 1..].find(')')
        {
            let inner = &text[index + 1..index + 1 + end];
            if inner.contains('-') && inner.chars().any(|c| c.is_ascii_digit()) {
                return true;
            }
            index += end + 2;
            continue;
        }
        index += 1;
    }
    false
}

fn validate_record_description(line: &ScanLine<'_>, requirement: bool) -> Result<(), ScanProblem> {
    let (name, rule) = if requirement {
        ("Requirement", RuleId::EvidenceRequirementIdAndTarget)
    } else {
        ("Scenario", RuleId::EvidenceScenarioTitleExact)
    };
    let description = line
        .lines
        .get(line.index + 1)
        .copied()
        .unwrap_or("")
        .trim_start();
    let Some(description) = description.strip_prefix("// ") else {
        return Err(ScanProblem {
            rule,
            line: Some(line.index + 2),
            message: format!(
                "{name} second line must be `// concise description` with nonempty description"
            ),
        });
    };
    let description = description.trim();
    if description.is_empty() {
        return Err(ScanProblem {
            rule,
            line: Some(line.index + 2),
            message: format!("{name} second line description must be nonempty"),
        });
    }
    if description.starts_with("Requirement:")
        || description.starts_with("Scenario:")
        || description.starts_with("Proves:")
        || description.starts_with("Flow:")
        || description.starts_with("Spec:")
        || description.starts_with("- ")
        || description.starts_with('-')
    {
        return Err(ScanProblem {
            rule,
            line: Some(line.index + 2),
            message: format!(
                "{name} second line must be concise description, not a reserved marker/docs prefix"
            ),
        });
    }
    Ok(())
}

pub(super) fn parse_requirement_record(
    rest: &str,
    line: &ScanLine<'_>,
) -> Result<PendingAnnotation, ScanProblem> {
    let rest = rest.trim();
    if !rest.contains(" | ") {
        let (rule, message) = if rest.starts_with('(') && rest.ends_with(')') {
            (
                RuleId::EvidenceLegacyMarkersRejected,
                "legacy `// Requirement:` 3-line block without ` | ` is unsupported; use `// Requirement: (ID) | specs/...#requirement-...`",
            )
        } else {
            (
                RuleId::EvidenceRequirementIdAndTarget,
                "Requirement must be `// Requirement: (ID) | specs/<capability>/spec.md#requirement-<anchor>`",
            )
        };
        return Err(ScanProblem {
            rule,
            line: Some(line.index + 1),
            message: message.into(),
        });
    }
    let Some((code, link)) = rest.split_once(" | ") else {
        return Err(ScanProblem {
            rule: RuleId::EvidenceRequirementIdAndTarget,
            line: Some(line.index + 1),
            message:
                "Requirement first line must be `// Requirement: (ID) | link` with exact ` | `"
                    .into(),
        });
    };
    let requirement_id = code
        .trim()
        .strip_prefix('(')
        .and_then(|value| value.strip_suffix(')'))
        .unwrap_or("")
        .to_string();
    if requirement_id.is_empty() || requirement_id.contains(' ') || requirement_id.contains('\t') {
        return Err(ScanProblem {
            rule: RuleId::EvidenceRequirementIdAndTarget,
            line: Some(line.index + 1),
            message: "Requirement ID must be parenthesised without whitespace: `(ID)`".into(),
        });
    }
    let link = link.trim();
    if !link.starts_with("specs/") || !link.contains("#requirement-") {
        return Err(ScanProblem {
            rule: RuleId::EvidenceRequirementIdAndTarget,
            line: Some(line.index + 1),
            message: "Requirement Link must be `specs/<capability>/spec.md#requirement-<anchor>`"
                .into(),
        });
    }
    validate_record_description(line, true)?;
    let (requirement_target_path, requirement_target_anchor) = link
        .split_once('#')
        .map(|(path, anchor)| (path.to_string(), anchor.to_string()))
        .unwrap_or((link.to_string(), String::new()));
    Ok(PendingAnnotation {
        requirement_id,
        requirement_target_path,
        requirement_target_anchor,
        line: line.index + 1,
    })
}

pub(super) fn parse_scenario_record(
    rest: &str,
    line: &ScanLine<'_>,
    requirement: &PendingAnnotation,
    source_path: &str,
) -> Result<RawAnnotation, ScanProblem> {
    let rest = rest.trim();
    if !rest.contains(" | ") {
        return Err(ScanProblem {
            rule: RuleId::EvidenceLegacyMarkersRejected,
            line: Some(line.index + 1),
            message: "legacy `// Scenario:` 3-line block without ` | ` is unsupported; use `// Scenario: (CODE) | specs/...#scenario-...`"
                .into(),
        });
    }
    let Some((code, link)) = rest.split_once(" | ") else {
        return Err(ScanProblem {
            rule: RuleId::EvidenceRequirementIdAndTarget,
            line: Some(line.index + 1),
            message: "Scenario first line must be `// Scenario: (CODE) | link` with exact ` | `"
                .into(),
        });
    };
    let code = code
        .trim()
        .strip_prefix('(')
        .and_then(|value| value.strip_suffix(')'))
        .unwrap_or("");
    if code.is_empty() {
        return Err(ScanProblem {
            rule: RuleId::ScenarioHeading,
            line: Some(line.index + 1),
            message: "Scenario is missing a stable code `(REQUIREMENT-ID-a)`".into(),
        });
    }
    let link = link.trim();
    let Some((target_path, target_anchor)) = link.split_once('#') else {
        return Err(ScanProblem {
            rule: RuleId::EvidenceRequirementIdAndTarget,
            line: Some(line.index + 1),
            message: "Scenario Link must be `specs/<capability>/spec.md#scenario-<anchor>`".into(),
        });
    };
    if !target_path.starts_with("specs/")
        || !target_path.ends_with("/spec.md")
        || !target_anchor.starts_with("scenario-")
    {
        return Err(ScanProblem {
            rule: RuleId::EvidenceRequirementIdAndTarget,
            line: Some(line.index + 1),
            message: "Scenario Link must be `specs/<capability>/spec.md#scenario-<anchor>`".into(),
        });
    }
    validate_record_description(line, false)?;
    Ok(RawAnnotation {
        requirement_id: requirement.requirement_id.clone(),
        requirement_target_path: requirement.requirement_target_path.clone(),
        requirement_target_anchor: requirement.requirement_target_anchor.clone(),
        scenario_code: format!("({code})"),
        scenario_target_path: target_path.to_string(),
        scenario_target_anchor: target_anchor.to_string(),
        source_path: source_path.to_string(),
        line: line.index + 1,
        symbol: String::new(),
    })
}
