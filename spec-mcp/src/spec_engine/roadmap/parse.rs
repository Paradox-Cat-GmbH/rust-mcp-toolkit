use std::collections::BTreeMap;

use crate::validation_contract::RuleId;

use super::super::ROADMAP_PATH;
use super::super::diagnostics::error_issue_with_snapshot;
use super::super::io::{RepositoryIo, slug};
use super::super::model::{EvaluationTracker, Issue, RoadmapMilestone, RoadmapTask, RoadmapView};
use super::blockers::validate_blockers;
use super::syntax::{
    is_milestone_section_start, parse_roadmap_anchor_line, parse_roadmap_milestone_heading,
    parse_roadmap_task_bullets, parse_roadmap_task_item,
};

#[derive(Debug)]
struct ParsedRoadmapRow {
    milestone_id: String,
    milestone_title: String,
    milestone_anchor: String,
    task_id: String,
    task_title: String,
    task_anchor: String,
    task_completed: bool,
    description: String,
    implements: String,
    blocked_by: Vec<String>,
    line: usize,
}

struct RoadmapSection {
    id: String,
    title: String,
    anchor: String,
}

pub(crate) fn parse_roadmap(
    io: &RepositoryIo,
    tracker: &mut EvaluationTracker,
    issues: &mut Vec<Issue>,
) -> Option<RoadmapView> {
    let content = match io.read_optional_text(ROADMAP_PATH) {
        Ok(Some(content)) => content,
        Ok(None) => return None,
        Err(error) => {
            issues.push(error_issue_with_snapshot(
                RuleId::RepositoryReadError,
                ROADMAP_PATH,
                None,
                format!("read roadmap: {error}"),
                tracker.snapshot(),
            ));
            return None;
        }
    };
    let rows = parse_roadmap_block(&content, tracker, issues)?;
    assemble_roadmap(rows, tracker, issues)
}

fn assemble_roadmap(
    rows: Vec<ParsedRoadmapRow>,
    tracker: &mut EvaluationTracker,
    issues: &mut Vec<Issue>,
) -> Option<RoadmapView> {
    let mut milestones: Vec<RoadmapMilestone> = Vec::new();
    let mut milestone_positions = BTreeMap::new();
    let mut task_anchors = BTreeMap::new();
    let mut task_lines = BTreeMap::new();

    for row in rows {
        let expected_milestone_anchor =
            slug(&format!("{}-{}", row.milestone_id, row.milestone_title));
        if row.milestone_anchor != expected_milestone_anchor {
            issues.push(error_issue_with_snapshot(
                RuleId::RoadmapAnchorStability,
                ROADMAP_PATH,
                Some(row.line),
                format!(
                    "roadmap milestone anchor `{}` must be `{expected_milestone_anchor}`",
                    row.milestone_anchor
                ),
                tracker.snapshot(),
            ));
        }
        let expected_task_anchor = slug(&format!("task-{}-{}", row.milestone_id, row.task_id));
        if row.task_anchor != expected_task_anchor {
            issues.push(error_issue_with_snapshot(
                RuleId::RoadmapAnchorStability,
                ROADMAP_PATH,
                Some(row.line),
                format!(
                    "roadmap task anchor `{}` must be `{expected_task_anchor}`",
                    row.task_anchor
                ),
                tracker.snapshot(),
            ));
        }

        let milestone_position = if let Some(&position) = milestone_positions.get(&row.milestone_id)
        {
            let milestone: &RoadmapMilestone = &milestones[position];
            if milestone.title != row.milestone_title || milestone.anchor != row.milestone_anchor {
                issues.push(error_issue_with_snapshot(
                    RuleId::RoadmapTitleAndBlock,
                    ROADMAP_PATH,
                    Some(row.line),
                    format!(
                        "roadmap milestone `{}` has inconsistent title or anchor",
                        row.milestone_id
                    ),
                    tracker.snapshot(),
                ));
            }
            position
        } else {
            let position = milestones.len();
            milestone_positions.insert(row.milestone_id.clone(), position);
            milestones.push(RoadmapMilestone {
                id: row.milestone_id.clone(),
                title: row.milestone_title.clone(),
                anchor: row.milestone_anchor.clone(),
                tasks: Vec::new(),
            });
            position
        };

        if task_anchors
            .insert(row.task_anchor.clone(), row.line)
            .is_some()
        {
            issues.push(error_issue_with_snapshot(
                RuleId::RoadmapAnchorStability,
                ROADMAP_PATH,
                Some(row.line),
                format!("duplicate roadmap task anchor `{}`", row.task_anchor),
                tracker.snapshot(),
            ));
        }
        task_lines.insert((row.milestone_id.clone(), row.task_id.clone()), row.line);
        milestones[milestone_position].tasks.push(RoadmapTask {
            id: row.task_id,
            title: row.task_title,
            completed: row.task_completed,
            anchor: row.task_anchor,
            description: row.description,
            implements: row.implements,
            blocked_by: row.blocked_by,
        });
    }

    validate_blockers(&milestones, &task_lines, tracker, issues);
    complete_roadmap(milestones, tracker, issues)
}

fn complete_roadmap(
    milestones: Vec<RoadmapMilestone>,
    tracker: &EvaluationTracker,
    issues: &mut Vec<Issue>,
) -> Option<RoadmapView> {
    if milestones.is_empty() {
        issues.push(error_issue_with_snapshot(
            RuleId::RoadmapTitleAndBlock,
            ROADMAP_PATH,
            None,
            "roadmap block has no task items",
            tracker.snapshot(),
        ));
    }
    if has_roadmap_errors(issues) {
        return None;
    }

    let task_count = milestones
        .iter()
        .map(|milestone| milestone.tasks.len())
        .sum();
    let completed_task_count = milestones
        .iter()
        .flat_map(|milestone| &milestone.tasks)
        .filter(|task| task.completed)
        .count();
    Some(RoadmapView {
        path: ROADMAP_PATH.to_string(),
        milestone_count: milestones.len(),
        task_count,
        completed_task_count,
        milestones,
    })
}

fn parse_roadmap_block(
    content: &str,
    tracker: &mut EvaluationTracker,
    issues: &mut Vec<Issue>,
) -> Option<Vec<ParsedRoadmapRow>> {
    let lines: Vec<_> = content.lines().collect();
    let (start, end) = roadmap_block_bounds(&lines, tracker, issues)?;
    parse_roadmap_rows(&lines, start, end, tracker, issues)
}

fn roadmap_block_bounds(
    lines: &[&str],
    tracker: &EvaluationTracker,
    issues: &mut Vec<Issue>,
) -> Option<(usize, usize)> {
    let start_lines: Vec<_> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.trim() == super::super::ROADMAP_TABLE_START)
        .map(|(index, _)| index)
        .collect();
    let end_lines: Vec<_> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.trim() == super::super::ROADMAP_TABLE_END)
        .map(|(index, _)| index)
        .collect();
    if start_lines.len() != 1 || end_lines.len() != 1 {
        issues.push(error_issue_with_snapshot(
            RuleId::RoadmapTitleAndBlock,
            ROADMAP_PATH,
            None,
            "roadmap block must contain exactly one start and end marker",
            tracker.snapshot(),
        ));
        return None;
    }
    let start = start_lines[0];
    let end = end_lines[0];
    if start >= end {
        issues.push(error_issue_with_snapshot(
            RuleId::RoadmapTitleAndBlock,
            ROADMAP_PATH,
            None,
            "roadmap block markers are out of order",
            tracker.snapshot(),
        ));
        return None;
    }
    let before: Vec<_> = lines[..start]
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .collect();
    if before != [super::super::ROADMAP_TITLE] {
        issues.push(error_issue_with_snapshot(
            RuleId::RoadmapTitleAndBlock,
            ROADMAP_PATH,
            None,
            "roadmap must contain the `# Roadmap` title before its generated block",
            tracker.snapshot(),
        ));
        return None;
    }
    if lines[end + 1..].iter().any(|line| !line.trim().is_empty()) {
        issues.push(error_issue_with_snapshot(
            RuleId::RoadmapTitleAndBlock,
            ROADMAP_PATH,
            Some(end + 2),
            "roadmap must contain only its title and generated block",
            tracker.snapshot(),
        ));
        return None;
    }
    Some((start, end))
}

fn parse_roadmap_rows(
    lines: &[&str],
    start: usize,
    end: usize,
    tracker: &mut EvaluationTracker,
    issues: &mut Vec<Issue>,
) -> Option<Vec<ParsedRoadmapRow>> {
    let mut rows = Vec::new();
    let mut seen_milestones = BTreeMap::new();
    let mut position = start + 1;
    while position < end {
        while position < end && lines[position].trim().is_empty() {
            position += 1;
        }
        if position >= end {
            break;
        }
        let (section_rows, next_position) =
            parse_milestone_section(lines, position, end, &mut seen_milestones, tracker, issues)?;
        rows.extend(section_rows);
        position = next_position;
    }
    if rows.is_empty() {
        issues.push(error_issue_with_snapshot(
            RuleId::RoadmapTitleAndBlock,
            ROADMAP_PATH,
            None,
            "roadmap has no task items",
            tracker.snapshot(),
        ));
        None
    } else {
        Some(rows)
    }
}

fn parse_milestone_section(
    lines: &[&str],
    mut position: usize,
    end: usize,
    seen_milestones: &mut BTreeMap<String, usize>,
    tracker: &mut EvaluationTracker,
    issues: &mut Vec<Issue>,
) -> Option<(Vec<ParsedRoadmapRow>, usize)> {
    let milestone_anchor = match parse_roadmap_anchor_line(lines[position], "milestone heading") {
        Ok(anchor) => anchor,
        Err(message) => {
            issues.push(error_issue_with_snapshot(
                RuleId::RoadmapMilestoneHeading,
                ROADMAP_PATH,
                Some(position + 1),
                message,
                tracker.snapshot(),
            ));
            return None;
        }
    };
    position += 1;
    while position < end && lines[position].trim().is_empty() {
        position += 1;
    }
    if position >= end {
        issues.push(error_issue_with_snapshot(
            RuleId::RoadmapMilestoneHeading,
            ROADMAP_PATH,
            Some(end + 1),
            "roadmap milestone anchor must be followed by a milestone heading",
            tracker.snapshot(),
        ));
        return None;
    }
    let heading_line = position + 1;
    let (milestone_id, milestone_title) = match parse_roadmap_milestone_heading(lines[position]) {
        Ok(value) => value,
        Err(message) => {
            issues.push(error_issue_with_snapshot(
                RuleId::RoadmapMilestoneHeading,
                ROADMAP_PATH,
                Some(heading_line),
                message,
                tracker.snapshot(),
            ));
            return None;
        }
    };
    position += 1;
    if seen_milestones
        .insert(milestone_id.clone(), heading_line)
        .is_some()
    {
        issues.push(error_issue_with_snapshot(
            RuleId::RoadmapMilestoneHeading,
            ROADMAP_PATH,
            Some(heading_line),
            format!(
                "roadmap milestone `{milestone_id}` must have exactly one heading and task list"
            ),
            tracker.snapshot(),
        ));
    }

    let section = RoadmapSection {
        id: milestone_id.clone(),
        title: milestone_title,
        anchor: milestone_anchor,
    };
    let mut rows = Vec::new();
    while position < end {
        while position < end && lines[position].trim().is_empty() {
            position += 1;
        }
        if position >= end || !lines[position].trim().starts_with("<a id=\"") {
            break;
        }
        if is_milestone_section_start(lines, position, end) {
            break;
        }
        let (row, next_position) =
            parse_roadmap_task(lines, position, end, &section, tracker, issues)?;
        rows.push(row);
        position = next_position;
    }
    if rows.is_empty() {
        issues.push(error_issue_with_snapshot(
            RuleId::RoadmapTaskItem,
            ROADMAP_PATH,
            Some(position + 1),
            format!("roadmap milestone `{milestone_id}` has no task items"),
            tracker.snapshot(),
        ));
    }
    Some((rows, position))
}

fn parse_roadmap_task(
    lines: &[&str],
    mut position: usize,
    end: usize,
    section: &RoadmapSection,
    tracker: &EvaluationTracker,
    issues: &mut Vec<Issue>,
) -> Option<(ParsedRoadmapRow, usize)> {
    let line_number = position + 1;
    let task_anchor = match parse_roadmap_anchor_line(lines[position], "task item") {
        Ok(anchor) => anchor,
        Err(message) => {
            issues.push(error_issue_with_snapshot(
                RuleId::RoadmapTaskItem,
                ROADMAP_PATH,
                Some(line_number),
                message,
                tracker.snapshot(),
            ));
            return None;
        }
    };
    position += 1;
    if position >= end || !lines[position].trim_start().starts_with("- [") {
        issues.push(error_issue_with_snapshot(
            RuleId::RoadmapTitleAndBlock,
            ROADMAP_PATH,
            Some(position + 1),
            "roadmap task item must be a `- [x]` or `- [ ]` checklist item directly after its explicit task anchor",
            tracker.snapshot(),
        ));
        return None;
    }
    let (task_id, task_title, task_completed) = match parse_roadmap_task_item(lines[position]) {
        Ok(value) => value,
        Err(message) => {
            issues.push(error_issue_with_snapshot(
                RuleId::RoadmapTaskItem,
                ROADMAP_PATH,
                Some(position + 1),
                message,
                tracker.snapshot(),
            ));
            return None;
        }
    };
    position += 1;
    let mut bullets = Vec::new();
    while position < end {
        let candidate = lines[position];
        let trimmed = candidate.trim_start();
        if trimmed.len() == candidate.len() || !trimmed.starts_with("- ") {
            break;
        }
        bullets.push(trimmed[2..].trim());
        position += 1;
    }
    let (description, implements, blocked_by) = match parse_roadmap_task_bullets(&bullets) {
        Ok(value) => value,
        Err((rule, message)) => {
            issues.push(error_issue_with_snapshot(
                rule,
                ROADMAP_PATH,
                Some(line_number),
                message,
                tracker.snapshot(),
            ));
            return None;
        }
    };
    Some((
        ParsedRoadmapRow {
            milestone_id: section.id.clone(),
            milestone_title: section.title.clone(),
            milestone_anchor: section.anchor.clone(),
            task_id,
            task_title,
            task_anchor,
            task_completed,
            description: description.to_string(),
            implements: implements.to_string(),
            blocked_by,
            line: line_number,
        },
        position,
    ))
}

fn has_roadmap_errors(issues: &[Issue]) -> bool {
    issues
        .iter()
        .any(|issue| issue.path == ROADMAP_PATH && issue.level == "error")
}
