use crate::validation_contract::RuleId;

use super::super::diagnostics::{error_issue_with_snapshot, mark_rule_if_ok};
use super::super::io::RepositoryIo;
use super::super::model::{EvaluationTracker, Issue, RepositoryView, RoadmapView};

pub(crate) fn prepare_roadmap(
    io: &RepositoryIo,
    repository: Option<&RepositoryView>,
    tracker: &mut EvaluationTracker,
    issues: &mut Vec<Issue>,
) -> (Option<String>, Option<String>) {
    let mut old_roadmap = None;
    let mut generated_roadmap = None;
    if let Some(repo) = repository
        && let Some(roadmap) = repo.roadmap.as_ref()
    {
        match io.read_text(super::super::ROADMAP_PATH) {
            Ok(value) => {
                old_roadmap = Some(value);
                generated_roadmap = Some(render_roadmap_block(roadmap));
                mark_rule_if_ok(tracker, issues, RuleId::RoadmapTitleAndBlock);
                // Roadmap milestone/task checks are inside build_repository.
                mark_rule_if_ok(tracker, issues, RuleId::RoadmapAnchorStability);
                mark_rule_if_ok(tracker, issues, RuleId::RoadmapMilestoneHeading);
                mark_rule_if_ok(tracker, issues, RuleId::RoadmapTaskItem);
                mark_rule_if_ok(tracker, issues, RuleId::RoadmapTaskBullets);
                mark_rule_if_ok(tracker, issues, RuleId::RoadmapTaskBlockedBy);
            }
            Err(error) => issues.push(error_issue_with_snapshot(
                RuleId::RoadmapTitleAndBlock,
                super::super::ROADMAP_PATH,
                None,
                format!("read roadmap: {error}"),
                tracker.snapshot(),
            )),
        }
    }
    (old_roadmap, generated_roadmap)
}

fn render_roadmap_block(roadmap: &RoadmapView) -> String {
    let mut output = String::new();
    output.push_str(super::super::ROADMAP_TITLE);
    output.push_str("\n\n");
    output.push_str(super::super::ROADMAP_TABLE_START);
    output.push_str("\n\n");
    for milestone in &roadmap.milestones {
        output.push_str(&format!(
            "<a id=\"{}\"></a>\n## {} — {}\n\n",
            milestone.anchor, milestone.id, milestone.title
        ));
        for task in &milestone.tasks {
            let task_state = if task.completed { "x" } else { " " };
            output.push_str(&format!(
                "<a id=\"{task_anchor}\"></a>\n- [{task_state}] **{task_id} — {task_title}**\n  - {description}\n  - Implements: {implements}\n  - Blocked-by: {blocked_by}\n\n",
                task_anchor = task.anchor,
                task_state = task_state,
                task_id = task.id,
                task_title = task.title,
                description = task.description,
                implements = task.implements,
                blocked_by = if task.blocked_by.is_empty() { "None".to_string() } else { task.blocked_by.join(", ") },
            ));
        }
    }
    output.push('\n');
    output.push_str(super::super::ROADMAP_TABLE_END);
    output.push('\n');
    output
}
