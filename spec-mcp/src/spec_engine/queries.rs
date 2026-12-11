use crate::validation_contract::RuleId;

use super::diagnostics::{error_issue, has_errors, sort_issues};
use super::io::RepositoryIo;
use super::model::{
    CapabilityList, CapabilityListResponse, CapabilitySummary, CapabilityView, EvaluationTracker,
    ListError, RequirementList, RequirementListResponse, RequirementSummary, RequirementView,
    RoadmapMilestone, ScenarioList, ScenarioListResponse,
};
use super::repository::{build_repository, percentage};
use super::roadmap::parse_roadmap;

pub(crate) fn task_query(io: &RepositoryIo, query: TaskQuery<'_>) -> serde_json::Value {
    use serde_json::json;
    let mut issues = Vec::new();
    let roadmap = parse_roadmap(io, &mut EvaluationTracker::new(), &mut issues);
    if has_errors(&issues) {
        sort_issues(&mut issues);
        return json!(ListError { issues });
    }
    let milestones = roadmap
        .as_ref()
        .map(|r| r.milestones.as_slice())
        .unwrap_or(&[]);
    match query {
        TaskQuery::Milestones => json!({
            "path": super::ROADMAP_PATH,
            "milestones": milestones.iter().map(milestone_summary).collect::<Vec<_>>()
        }),
        TaskQuery::Tasks(id) => {
            let matches: Vec<_> = milestones.iter().filter(|m| m.id == id).collect();
            if id.is_empty() || matches.len() != 1 {
                return json!(ListError {
                    issues: vec![error_issue(
                        RuleId::SelectorsMilestoneId,
                        "milestone_id",
                        None,
                        format!(
                            "missing, unknown, or ambiguous milestone_id `{id}`; use list-milestones"
                        ),
                    )]
                });
            }
            json!({"path": super::ROADMAP_PATH, "milestone": milestone_summary(matches[0]), "tasks": matches[0].tasks})
        }
        TaskQuery::Next => {
            let mut eligible_tasks = Vec::new();
            for milestone in milestones {
                for task in milestone.tasks.iter().filter(|task| !task.completed) {
                    let internally_blocked = task.blocked_by.iter().any(|blocker| {
                        if blocker.starts_with("external: ") {
                            return false;
                        }
                        let (milestone_id, task_id) = match blocker.split_once('/') {
                            Some((m, t)) => (m, Some(t)),
                            None => (blocker.as_str(), None),
                        };
                        let Some(dependency) = milestones.iter().find(|m| m.id == milestone_id)
                        else {
                            return true;
                        };
                        match task_id {
                            Some(id) => !dependency.tasks.iter().any(|t| t.id == id && t.completed),
                            None => dependency.tasks.iter().any(|t| !t.completed),
                        }
                    });
                    if internally_blocked {
                        continue;
                    }
                    let external_blockers: Vec<_> = task
                        .blocked_by
                        .iter()
                        .filter_map(|blocker| blocker.strip_prefix("external: "))
                        .collect();
                    let mut entry = json!({
                        "milestone_id": milestone.id, "task_id": task.id,
                        "title": task.title, "completed": task.completed,
                        "path": format!("{}#{}", super::ROADMAP_PATH, task.anchor),
                        "description": task.description, "implements": task.implements,
                        "blocked_by": task.blocked_by, "external_blockers": external_blockers,
                    });
                    if !external_blockers.is_empty() {
                        entry["note"] = json!(
                            "At last check this task was blocked by external blocker(s). Check if possible whether it is still blocked and update specs/roadmap.md accordingly."
                        );
                    }
                    eligible_tasks.push(entry);
                }
            }
            if !eligible_tasks.is_empty() {
                json!({"tasks": eligible_tasks, "instruction": "Explicit user requests take precedence. These are all unblocked (and external-only blocked) incomplete tasks in authored milestone/task order; selection does not reserve or complete them. For tasks with external blockers, check if possible whether they are still blocked and update specs/roadmap.md accordingly. Read the linked specification, update affected specs/tasks/evidence directly while authoring, implement/test/review, and run validate before recording verified completion (run reconcile only when explicitly requested by the user). Repository task state is distinct from your execution plan and DoD."})
            } else {
                let all_tasks_completed = milestones
                    .iter()
                    .flat_map(|m| &m.tasks)
                    .all(|t| t.completed);
                json!({"tasks": [], "reason": if roadmap.is_none() { "no_roadmap" } else if all_tasks_completed { "all_complete" } else { "all_blocked" }, "instruction": "No repository-defined next task is available. Explicit user requests still define work; no roadmap or persistent task state is required."})
            }
        }
    }
}

pub(crate) enum TaskQuery<'a> {
    Milestones,
    Tasks(&'a str),
    Next,
}

fn milestone_summary(m: &RoadmapMilestone) -> serde_json::Value {
    serde_json::json!({"milestone_id": m.id, "title": m.title, "anchor": m.anchor,
        "task_count": m.tasks.len(), "completed_task_count": m.tasks.iter().filter(|t| t.completed).count()})
}

pub(crate) fn list_capabilities(io: &RepositoryIo) -> CapabilityListResponse {
    let mut tracker = EvaluationTracker::new();
    let (repository, issues) = build_repository(io, &mut tracker);
    match (repository, has_errors(&issues)) {
        (Some(repository), false) => CapabilityListResponse::Success(CapabilityList {
            capabilities: repository
                .capabilities
                .iter()
                .map(capability_summary)
                .collect(),
            totals: repository.totals,
        }),
        (_, true) | (None, false) => CapabilityListResponse::Error(ListError { issues }),
    }
}

pub(crate) fn list_requirements(
    io: &RepositoryIo,
    capability_code: &str,
) -> RequirementListResponse {
    if capability_code.trim().is_empty() {
        return RequirementListResponse::Error(ListError {
            issues: vec![error_issue(
                RuleId::SelectorsCapabilityCode,
                "capability_code",
                None,
                "missing required capability code",
            )],
        });
    }
    let mut tracker = EvaluationTracker::new();
    let (repository, issues) = build_repository(io, &mut tracker);
    if has_errors(&issues) {
        return RequirementListResponse::Error(ListError { issues });
    }
    let Some(repository) = repository else {
        return RequirementListResponse::Error(ListError { issues });
    };
    let Some(capability) = repository
        .capabilities
        .iter()
        .find(|capability| capability.path == capability_code)
    else {
        return RequirementListResponse::Error(ListError {
            issues: vec![error_issue(
                RuleId::SelectorsCapabilityCode,
                "capability_code",
                None,
                format!("unknown capability code `{capability_code}`"),
            )],
        });
    };
    RequirementListResponse::Success(RequirementList {
        capability: capability_summary(capability),
        requirements: capability
            .requirements
            .iter()
            .map(requirement_summary)
            .collect(),
    })
}

pub(crate) fn list_scenarios(io: &RepositoryIo, requirement_code: &str) -> ScenarioListResponse {
    if requirement_code.trim().is_empty() {
        return ScenarioListResponse::Error(ListError {
            issues: vec![error_issue(
                RuleId::SelectorsRequirementCode,
                "requirement_code",
                None,
                "missing required requirement code",
            )],
        });
    }
    let mut tracker = EvaluationTracker::new();
    let (repository, issues) = build_repository(io, &mut tracker);
    if has_errors(&issues) {
        return ScenarioListResponse::Error(ListError { issues });
    }
    let Some(repository) = repository else {
        return ScenarioListResponse::Error(ListError { issues });
    };
    let matches: Vec<_> = repository
        .capabilities
        .iter()
        .flat_map(|capability| {
            capability
                .requirements
                .iter()
                .map(move |requirement| (capability, requirement))
        })
        .filter(|(_, requirement)| requirement.id == requirement_code)
        .collect();
    let Some((capability, requirement)) = matches.first().copied() else {
        return ScenarioListResponse::Error(ListError {
            issues: vec![error_issue(
                RuleId::SelectorsRequirementCode,
                "requirement_code",
                None,
                format!("unknown requirement code `{requirement_code}`"),
            )],
        });
    };
    if matches.len() > 1 {
        return ScenarioListResponse::Error(ListError {
            issues: vec![error_issue(
                RuleId::SelectorsRequirementCode,
                "requirement_code",
                None,
                format!(
                    "ambiguous requirement code `{requirement_code}`; it matches {} requirements",
                    matches.len()
                ),
            )],
        });
    }
    ScenarioListResponse::Success(Box::new(ScenarioList {
        capability: capability_summary(capability),
        requirement: requirement_summary(requirement),
        scenarios: requirement.scenarios.clone(),
    }))
}

fn capability_summary(capability: &CapabilityView) -> CapabilitySummary {
    CapabilitySummary {
        code: capability.path.clone(),
        path: format!("specs/{}/spec.md", capability.path),
        title: capability.title.clone(),
        purpose: capability.purpose.clone(),
        requirement_count: capability.requirement_count,
        scenario_count: capability.scenario_count,
        covered_count: capability.covered_count,
        uncovered_count: capability.uncovered_count,
        coverage: capability.coverage,
    }
}

fn requirement_summary(requirement: &RequirementView) -> RequirementSummary {
    let (scenario_count, covered_count, coverage) = requirement_metrics(requirement);
    RequirementSummary {
        id: requirement.id.clone(),
        title: requirement.title.clone(),
        scenario_count,
        covered_count,
        uncovered_count: scenario_count - covered_count,
        coverage,
    }
}

fn requirement_metrics(requirement: &RequirementView) -> (usize, usize, u32) {
    let scenario_count = requirement.scenarios.len();
    let covered_count = requirement
        .scenarios
        .iter()
        .filter(|scenario| !scenario.direct_tests.is_empty())
        .count();
    (
        scenario_count,
        covered_count,
        percentage(covered_count, scenario_count),
    )
}
