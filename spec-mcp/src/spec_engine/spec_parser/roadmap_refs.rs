use crate::validation_contract::RuleId;

use super::super::ROADMAP_PATH;
use super::super::diagnostics::error_issue_with_snapshot;
use super::super::model::{EvaluationTracker, Issue, RoadmapTaskReference, RoadmapView};

pub(super) fn resolve_roadmap_references(
    implementation_lines: &[String],
    spec_path: &str,
    roadmap: Option<&RoadmapView>,
    tracker: &mut EvaluationTracker,
    issues: &mut Vec<Issue>,
) -> Vec<RoadmapTaskReference> {
    let mut references = Vec::new();
    for implementation in implementation_lines {
        let mut offset = 0;
        while let Some(relative_start) = implementation[offset..].find("](") {
            let close = offset + relative_start;
            if implementation[..close].rfind('[').is_none() {
                offset = close + 2;
                continue;
            }
            let target_start = close + 2;
            let Some(target_end_offset) = implementation[target_start..].find(')') else {
                issues.push(error_issue_with_snapshot(
                    RuleId::ImplementationRoadmapReference,
                    spec_path,
                    None,
                    "roadmap implementation link is missing a closing parenthesis",
                    tracker.snapshot(),
                ));
                break;
            };
            let target_end = target_start + target_end_offset;
            let target = &implementation[target_start..target_end];
            let (target_path, target_anchor) = target.split_once('#').unwrap_or((target, ""));
            let resolved_path = resolve_repository_path(spec_path, target_path);
            let legacy_roadmap_link = target_anchor.starts_with("task-")
                && matches!(
                    resolved_path.as_deref(),
                    Some("README.md" | "specs/README.md")
                );
            if legacy_roadmap_link {
                issues.push(error_issue_with_snapshot(
                    RuleId::ImplementationRoadmapReference,
                    spec_path,
                    None,
                    "roadmap implementation links must target `../roadmap.md#task-...`",
                    tracker.snapshot(),
                ));
                offset = target_end + 1;
                continue;
            }
            if resolved_path.as_deref() == Some(ROADMAP_PATH) {
                if target_anchor.is_empty() {
                    issues.push(error_issue_with_snapshot(
                        RuleId::ImplementationRoadmapReference,
                        spec_path,
                        None,
                        "roadmap implementation link is missing a task anchor",
                        tracker.snapshot(),
                    ));
                    offset = target_end + 1;
                    continue;
                }
                let Some(roadmap) = roadmap else {
                    issues.push(error_issue_with_snapshot(
                        RuleId::ImplementationRoadmapReference,
                        spec_path,
                        None,
                        "implementation references a roadmap task but specs/roadmap.md is absent",
                        tracker.snapshot(),
                    ));
                    offset = target_end + 1;
                    continue;
                };
                let Some(reference) = roadmap_task_reference(roadmap, target_anchor) else {
                    issues.push(error_issue_with_snapshot(
                        RuleId::ImplementationRoadmapReference,
                        spec_path,
                        None,
                        format!("unknown roadmap task anchor `{target_anchor}`"),
                        tracker.snapshot(),
                    ));
                    offset = target_end + 1;
                    continue;
                };
                if !references.contains(&reference) {
                    references.push(reference);
                }
            }
            offset = target_end + 1;
        }
    }
    references.sort();
    references
}

fn roadmap_task_reference(roadmap: &RoadmapView, anchor: &str) -> Option<RoadmapTaskReference> {
    roadmap.milestones.iter().find_map(|milestone| {
        milestone.tasks.iter().find_map(|task| {
            (task.anchor == anchor).then(|| RoadmapTaskReference {
                milestone_id: milestone.id.clone(),
                task_id: task.id.clone(),
                title: task.title.clone(),
                path: format!("{ROADMAP_PATH}#{anchor}"),
            })
        })
    })
}

fn resolve_repository_path(source_path: &str, target_path: &str) -> Option<String> {
    if target_path.starts_with('/') || target_path.contains("://") {
        return None;
    }
    let mut components: Vec<String> = source_path
        .split('/')
        .take(source_path.split('/').count().saturating_sub(1))
        .map(str::to_string)
        .collect();
    for component in target_path.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                components.pop()?;
            }
            value => components.push(value.to_string()),
        }
    }
    Some(components.join("/"))
}
