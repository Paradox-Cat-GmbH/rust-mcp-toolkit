use std::collections::BTreeMap;

use crate::validation_contract::RuleId;

use super::super::ROADMAP_PATH;
use super::super::diagnostics::error_issue_with_snapshot;
use super::super::model::{EvaluationTracker, Issue, RoadmapMilestone};

pub(super) fn validate_blockers(
    milestones: &[RoadmapMilestone],
    task_lines: &BTreeMap<(String, String), usize>,
    tracker: &EvaluationTracker,
    issues: &mut Vec<Issue>,
) {
    let tasks: Vec<_> = milestones
        .iter()
        .flat_map(|m| m.tasks.iter().map(move |t| (m, t)))
        .collect();
    let task_indices: BTreeMap<_, _> = tasks
        .iter()
        .enumerate()
        .map(|(index, (m, t))| ((m.id.as_str(), t.id.as_str()), index))
        .collect();
    let mut edges = vec![Vec::new(); tasks.len()];
    for (index, (milestone, task)) in tasks.iter().enumerate() {
        let line = task_lines
            .get(&(milestone.id.clone(), task.id.clone()))
            .copied();
        for blocker in &task.blocked_by {
            if blocker.starts_with("external: ") {
                continue;
            }
            let error = if let Some((dep_m, dep_t)) = blocker.split_once('/') {
                if dep_m == milestone.id && dep_t == task.id {
                    Some(format!(
                        "task `{}/{}` cannot block itself",
                        milestone.id, task.id
                    ))
                } else if let Some(&dependency) = task_indices.get(&(dep_m, dep_t)) {
                    edges[index].push(dependency);
                    None
                } else {
                    Some(format!("unknown task blocker `{blocker}`"))
                }
            } else if blocker == &milestone.id {
                Some(format!(
                    "task `{}/{}` cannot be blocked by its own milestone",
                    milestone.id, task.id
                ))
            } else if milestones.iter().any(|m| m.id == *blocker) {
                edges[index].extend(
                    tasks
                        .iter()
                        .enumerate()
                        .filter_map(|(i, (m, _))| (m.id == *blocker).then_some(i)),
                );
                None
            } else {
                Some(format!("unknown milestone blocker `{blocker}`"))
            };
            if let Some(message) = error {
                issues.push(error_issue_with_snapshot(
                    RuleId::RoadmapTaskBlockedBy,
                    ROADMAP_PATH,
                    line,
                    message,
                    tracker.snapshot(),
                ));
            }
        }
    }
    let mut colors = vec![0; tasks.len()];
    let mut stack = Vec::new();
    for index in 0..tasks.len() {
        if colors[index] == 0
            && let Some(cycle) = blocker_cycle(index, &edges, &mut colors, &mut stack)
        {
            let names: Vec<_> = cycle
                .iter()
                .map(|&i| format!("{}/{}", tasks[i].0.id, tasks[i].1.id))
                .collect();
            let (milestone, task) = tasks[cycle[0]];
            let line = task_lines
                .get(&(milestone.id.clone(), task.id.clone()))
                .copied();
            issues.push(error_issue_with_snapshot(
                RuleId::RoadmapTaskBlockedBy,
                ROADMAP_PATH,
                line,
                format!("roadmap blocker cycle: {}", names.join(" -> ")),
                tracker.snapshot(),
            ));
            break;
        }
    }
}

fn blocker_cycle(
    index: usize,
    edges: &[Vec<usize>],
    colors: &mut [u8],
    stack: &mut Vec<usize>,
) -> Option<Vec<usize>> {
    colors[index] = 1;
    stack.push(index);
    for &dependency in &edges[index] {
        if colors[dependency] == 1 {
            let start = stack
                .iter()
                .position(|&i| i == dependency)
                .expect("active dependency is on DFS stack");
            let mut cycle = stack[start..].to_vec();
            cycle.push(dependency);
            return Some(cycle);
        }
        if colors[dependency] == 0
            && let Some(cycle) = blocker_cycle(dependency, edges, colors, stack)
        {
            return Some(cycle);
        }
    }
    stack.pop();
    colors[index] = 2;
    None
}
