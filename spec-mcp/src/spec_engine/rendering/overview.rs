use crate::validation_contract::RuleId;

use super::super::diagnostics::{error_issue_with_snapshot, mark_rule_if_ok};
use super::super::io::RepositoryIo;
use super::super::model::{EvaluationTracker, Issue, RepositoryView};
use super::super::{
    DASHBOARD_HEADING, GENERATED_END, GENERATED_START, LEGACY_RELATED_END, LEGACY_RELATED_HEADING,
    LEGACY_RELATED_START, LEGACY_ROADMAP_END, LEGACY_ROADMAP_HEADING, LEGACY_ROADMAP_START,
    OVERVIEW_DESCRIPTION, OVERVIEW_TITLE,
};

pub(crate) fn prepare_overview(
    io: &RepositoryIo,
    repository: Option<&RepositoryView>,
    tracker: &mut EvaluationTracker,
    issues: &mut Vec<Issue>,
) -> (String, Option<String>) {
    let Some(repo) = repository else {
        return (String::new(), None);
    };
    let old = match io.read_optional_text(&repo.overview) {
        Ok(Some(value)) => value,
        Ok(None) => String::new(),
        Err(error) => {
            issues.push(error_issue_with_snapshot(
                RuleId::OverviewDashboardGeneration,
                &repo.overview,
                None,
                format!("read overview: {error}"),
                tracker.snapshot(),
            ));
            String::new()
        }
    };
    let generated = match render_overview(repo, &old) {
        Ok(generated) => {
            mark_rule_if_ok(tracker, issues, RuleId::OverviewDashboardGeneration);
            mark_rule_if_ok(tracker, issues, RuleId::OverviewCapabilityOverviewMarkers);
            Some(generated)
        }
        Err(message) => {
            issues.push(error_issue_with_snapshot(
                RuleId::OverviewDashboardGeneration,
                &repo.overview,
                None,
                message,
                tracker.snapshot(),
            ));
            None
        }
    };
    (old, generated)
}

fn remove_legacy_roadmap_sections(content: &str) -> Result<String, String> {
    let start_count = content.matches(LEGACY_ROADMAP_START).count();
    let end_count = content.matches(LEGACY_ROADMAP_END).count();
    if start_count > 1 || end_count > 1 || start_count != end_count {
        return Err(
            "legacy inline roadmap markers are incomplete or duplicated; generated files were not written"
                .to_string(),
        );
    }

    let mut output = content.to_string();
    if let Some(start) = output.find(LEGACY_ROADMAP_START) {
        let end = output[start + LEGACY_ROADMAP_START.len()..]
            .find(LEGACY_ROADMAP_END)
            .map(|offset| start + LEGACY_ROADMAP_START.len() + offset);
        let Some(end) = end else {
            return Err(
                "legacy inline roadmap markers are incomplete or duplicated; generated files were not written"
                    .to_string(),
            );
        };
        output.replace_range(start..end + LEGACY_ROADMAP_END.len(), "");
    }
    while let Some((start, end)) = heading_section_range(&output, LEGACY_ROADMAP_HEADING) {
        output.replace_range(start..end, "");
    }
    Ok(output.replace(LEGACY_ROADMAP_END, ""))
}

fn replace_legacy_overview_description(content: &str) -> String {
    let prefix = format!("{OVERVIEW_TITLE}\n\n");
    let Some(remainder) = content.strip_prefix(&prefix) else {
        return content.to_string();
    };
    let Some(description_end) = remainder.find("\n\n") else {
        return content.to_string();
    };
    let description = &remainder[..description_end];
    if !description.starts_with(
        "The authoritative specification of every capability is linked from the dashboard below. Coverage is derived from explicit ",
    ) || !description.ends_with(" test evidence comments.")
    {
        return content.to_string();
    }
    format!(
        "{prefix}{OVERVIEW_DESCRIPTION}{}",
        &remainder[description_end..]
    )
}

fn render_overview(repository: &RepositoryView, old_overview: &str) -> Result<String, String> {
    let normalized_overview = remove_legacy_related_sections(&remove_legacy_roadmap_sections(
        &replace_legacy_overview_description(old_overview),
    )?);
    let dashboard = render_dashboard_block(repository);

    if old_overview.is_empty() {
        let mut output = String::new();
        output.push_str(OVERVIEW_TITLE);
        output.push_str("\n\n");
        output.push_str(OVERVIEW_DESCRIPTION);
        output.push_str("\n\n");
        output.push_str(&dashboard);
        output.push('\n');
        return Ok(output);
    }

    let mut output = if has_owned_overview_section(&normalized_overview) {
        normalized_overview.clone()
    } else {
        let mut output = String::new();
        output.push_str(OVERVIEW_TITLE);
        output.push_str("\n\n");
        output.push_str(OVERVIEW_DESCRIPTION);
        output.push_str("\n\n");
        output.push_str(&normalized_overview);
        output
    };
    output = replace_or_insert_owned_section(
        &output,
        GENERATED_START,
        GENERATED_END,
        DASHBOARD_HEADING,
        &dashboard,
    );
    Ok(normalize_final_owned_section(
        &output,
        GENERATED_START,
        GENERATED_END,
    ))
}

fn render_dashboard_block(repository: &RepositoryView) -> String {
    let mut output = String::new();
    output.push_str(GENERATED_START);
    output.push_str("\n\n## Capability dashboard\n\n");
    output.push_str("| Capability | Purpose summary | Requirements | Scenarios |\n");
    output.push_str("| --- | --- | ---: | ---: |\n");
    for capability in &repository.capabilities {
        output.push_str(&format!(
            "| [{}]({}/spec.md) | {} | {} | {} |\n",
            capability.path,
            capability.path,
            escape_table(&capability.purpose),
            capability.requirement_count,
            capability.scenario_count,
        ));
    }
    output.push('\n');
    output.push_str(GENERATED_END);
    output
}

fn remove_legacy_related_sections(content: &str) -> String {
    let mut output = content.to_string();
    loop {
        let next_start = output.find(LEGACY_RELATED_START);
        let next_end = output.find(LEGACY_RELATED_END);
        match (next_start, next_end) {
            (Some(start), Some(end)) if start <= end => {
                output.replace_range(start..end + LEGACY_RELATED_END.len(), "");
            }
            (Some(start), _) => {
                output.replace_range(start..start + LEGACY_RELATED_START.len(), "");
            }
            (None, Some(end)) => {
                output.replace_range(end..end + LEGACY_RELATED_END.len(), "");
            }
            (None, None) => break,
        }
    }
    while let Some((start, end)) = heading_section_range(&output, LEGACY_RELATED_HEADING) {
        output.replace_range(start..end, "");
    }
    output
}

fn replace_or_insert_owned_section(
    content: &str,
    marker_start: &str,
    marker_end: &str,
    heading: &str,
    replacement: &str,
) -> String {
    if let Some((start, end)) = owned_section_range(content, marker_start, marker_end, heading) {
        let mut output = String::with_capacity(content.len() + replacement.len());
        output.push_str(&content[..start]);
        output.push_str(replacement);
        append_section_separator(&mut output, &content[end..]);
        output.push_str(&content[end..]);
        return output;
    }

    insert_section(content, content.len(), replacement)
}

fn owned_section_range(
    content: &str,
    marker_start: &str,
    marker_end: &str,
    heading: &str,
) -> Option<(usize, usize)> {
    marked_section_range(content, marker_start, marker_end)
        .or_else(|| heading_section_range(content, heading))
}

fn has_owned_overview_section(content: &str) -> bool {
    owned_section_range(content, GENERATED_START, GENERATED_END, DASHBOARD_HEADING).is_some()
}

fn marked_section_range(
    content: &str,
    marker_start: &str,
    marker_end: &str,
) -> Option<(usize, usize)> {
    let start = content.find(marker_start)?;
    let end = content[start + marker_start.len()..].find(marker_end)? + start + marker_start.len();
    Some((start, end + marker_end.len()))
}

fn heading_section_range(content: &str, heading: &str) -> Option<(usize, usize)> {
    let mut line_start = 0;
    for line in content.split_inclusive('\n') {
        if line.trim_end_matches(['\r', '\n']) == heading {
            let content_start = line_start + line.len();
            let next_heading = next_heading_start(content, content_start);
            let next_marker = content[content_start..]
                .find("<!-- SPEC-MCP:")
                .map(|offset| content_start + offset)
                .unwrap_or(content.len());
            return Some((
                line_start,
                section_end_preserving_separator(content, next_heading.min(next_marker)),
            ));
        }
        line_start += line.len();
    }
    None
}

fn next_heading_start(content: &str, mut offset: usize) -> usize {
    while offset < content.len() {
        let line = content[offset..]
            .split_inclusive('\n')
            .next()
            .unwrap_or_default();
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.starts_with("# ") || trimmed.starts_with("## ") {
            return offset;
        }
        offset += line.len();
    }
    content.len()
}

fn section_end_preserving_separator(content: &str, mut end: usize) -> usize {
    while end > 0 && content.as_bytes()[end - 1] == b'\n' {
        end -= 1;
        if end > 0 && content.as_bytes()[end - 1] == b'\r' {
            end -= 1;
        }
    }
    end
}

pub(super) fn append_section_separator(output: &mut String, suffix: &str) {
    if suffix.is_empty()
        || suffix
            .chars()
            .all(|character| matches!(character, '\n' | '\r'))
        || output.ends_with("\n\n")
        || suffix.starts_with("\n\n")
    {
        return;
    }
    if output.ends_with('\n') && suffix.starts_with('\n') {
        return;
    }
    if output.ends_with('\n') || suffix.starts_with('\n') {
        output.push('\n');
    } else {
        output.push_str("\n\n");
    }
}

fn normalize_final_owned_section(content: &str, marker_start: &str, marker_end: &str) -> String {
    let Some((_, end)) = marked_section_range(content, marker_start, marker_end) else {
        return content.to_string();
    };
    let suffix = &content[end..];
    if !suffix.is_empty()
        && !suffix
            .chars()
            .all(|character| matches!(character, '\n' | '\r'))
    {
        return content.to_string();
    }
    let mut output = String::with_capacity(end + 1);
    output.push_str(&content[..end]);
    output.push('\n');
    output
}

fn insert_section(content: &str, insertion: usize, section: &str) -> String {
    let mut output = String::with_capacity(content.len() + section.len() + 2);
    output.push_str(&content[..insertion]);
    if !output.is_empty() && !output.ends_with('\n') {
        output.push('\n');
    }
    if !output.is_empty() && !output.ends_with("\n\n") {
        output.push('\n');
    }
    output.push_str(section);
    if !output.ends_with('\n') {
        output.push('\n');
    }
    if insertion < content.len() && !output.ends_with("\n\n") {
        output.push('\n');
    }
    output.push_str(&content[insertion..]);
    output
}

fn escape_table(value: &str) -> String {
    value.replace('|', "\\|")
}
