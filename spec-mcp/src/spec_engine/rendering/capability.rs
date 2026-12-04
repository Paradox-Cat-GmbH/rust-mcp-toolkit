use crate::validation_contract::RuleId;

use super::super::diagnostics::error_issue_with_snapshot;
use super::super::io::RepositoryIo;
use super::super::model::{CapabilityView, EvaluationTracker, Issue, RepositoryView};

pub(crate) struct GeneratedCapabilitySpec {
    pub(crate) relative: String,
    pub(crate) old: String,
    pub(crate) generated: String,
}

pub(crate) fn prepare_capability_specs(
    io: &RepositoryIo,
    repository: &RepositoryView,
    tracker: &mut EvaluationTracker,
    issues: &mut Vec<Issue>,
) -> Vec<GeneratedCapabilitySpec> {
    let mut generated_specs = Vec::with_capacity(repository.capabilities.len());
    for capability in &repository.capabilities {
        let relative = format!("specs/{}/spec.md", capability.path);
        let old = match io.read_text(&relative) {
            Ok(old) => old,
            Err(error) => {
                issues.push(error_issue_with_snapshot(
                    RuleId::RepositoryReadError,
                    relative,
                    None,
                    format!("read capability spec: {error}"),
                    tracker.snapshot(),
                ));
                continue;
            }
        };
        let generated = match render_capability_spec(capability, &old) {
            Ok(generated) => generated,
            Err(message) => {
                issues.push(error_issue_with_snapshot(
                    RuleId::OverviewCapabilityOverviewMarkers,
                    relative,
                    None,
                    message,
                    tracker.snapshot(),
                ));
                continue;
            }
        };
        generated_specs.push(GeneratedCapabilitySpec {
            relative,
            old,
            generated,
        });
    }
    generated_specs
}

fn render_capability_spec(capability: &CapabilityView, old_spec: &str) -> Result<String, String> {
    let replacement = render_capability_overview(capability);
    let mut output = old_spec.to_string();
    let (start, end) = capability_overview_marker_range(&output)?;
    // Require exactly one exact canonical H1 as a physical line before any writes (fail-before-write)
    let expected_h1 = format!("# {} Specification", capability.title);
    let h1_count = output
        .split_inclusive('\n')
        .filter(|line| {
            let without_nl = line.strip_suffix('\n').unwrap_or(*line);
            let stripped = without_nl.strip_suffix('\r').unwrap_or(without_nl);
            stripped == expected_h1
        })
        .count();
    if h1_count != 1 {
        return Err(format!(
            "capability spec must contain exactly one exact canonical H1 `{}` as a physical line (line ending excluded, no leading/trailing spaces); found {} occurrences; generated files were not written",
            expected_h1, h1_count
        ));
    }
    let prefix_raw = &output[..start];
    let suffix_raw = &output[end..];
    let prefix_stripped = strip_outer_backlink(prefix_raw);
    let suffix_stripped = strip_outer_backlink(suffix_raw);
    let canonical_prefix = canonicalize_top_backlink(&prefix_stripped, capability)?;
    let mut replaced = String::with_capacity(
        canonical_prefix.len() + replacement.len() + suffix_stripped.len() + 4,
    );
    replaced.push_str(&canonical_prefix);
    replaced.push_str(&replacement);
    super::overview::append_section_separator(&mut replaced, &suffix_stripped);
    replaced.push_str(&suffix_stripped);
    output = replaced;

    Ok(output)
}

fn strip_outer_backlink(text: &str) -> String {
    const BACKLINK: &str = "[← All specifications](../README.md)";
    let mut result = String::with_capacity(text.len());
    let mut prev_skipped = false;
    let mut fence: Option<(char, usize)> = None;
    for line in text.split_inclusive('\n') {
        let without_nl = line.strip_suffix('\n').unwrap_or(line);
        let stripped = without_nl.strip_suffix('\r').unwrap_or(without_nl);
        let trimmed = stripped.trim_start();
        let ch = trimmed.chars().next().unwrap_or(' ');
        let count = trimmed.chars().take_while(|c| *c == ch).count();
        let was_fenced = fence.is_some();
        if let Some((open, length)) = fence {
            if ch == open && count >= length && trimmed[count..].trim().is_empty() {
                fence = None;
            }
        } else if matches!(ch, '`' | '~') && count >= 3 {
            fence = Some((ch, count));
        }
        if !was_fenced && fence.is_none() && stripped == BACKLINK {
            prev_skipped = true;
            continue;
        }
        let is_blank = stripped.is_empty();
        if prev_skipped && is_blank && result.ends_with("\n\n") {
            // Deletion seam would create \n\n\n from \n\n (before) + \n (after); keep only \n\n
            prev_skipped = false;
            continue;
        }
        prev_skipped = false;
        result.push_str(line);
    }
    result
}

fn canonicalize_top_backlink(
    prefix_without_backlink: &str,
    capability: &CapabilityView,
) -> Result<String, String> {
    const BACKLINK: &str = "[← All specifications](../README.md)";
    let expected_h1 = format!("# {} Specification", capability.title);
    // Locate the actual parsed/canonical H1 line, preserving any accepted leading content
    let mut h1_start: Option<usize> = None;
    let mut h1_end: Option<usize> = None;
    let mut offset = 0usize;
    for line in prefix_without_backlink.split_inclusive('\n') {
        let without_nl = line.strip_suffix('\n').unwrap_or(line);
        let stripped = without_nl.strip_suffix('\r').unwrap_or(without_nl);
        if stripped == expected_h1 {
            h1_start = Some(offset);
            h1_end = Some(offset + line.len());
            break;
        }
        offset += line.len();
    }
    let (start, end) = match (h1_start, h1_end) {
        (Some(s), Some(e)) => (s, e),
        _ => {
            return Err(format!(
                "capability spec must contain exactly one exact canonical H1 `{}` as a physical line (line ending excluded, no leading/trailing spaces); generated files were not written",
                expected_h1
            ));
        }
    };
    let before = &prefix_without_backlink[..start];
    let after = &prefix_without_backlink[end..];
    let trimmed_after = after.trim_start_matches(['\n', '\r']);
    let mut out = String::with_capacity(
        before.len() + expected_h1.len() + BACKLINK.len() + trimmed_after.len() + 6,
    );
    out.push_str(before);
    out.push_str(&expected_h1);
    out.push_str("\n\n");
    out.push_str(BACKLINK);
    out.push_str("\n\n");
    out.push_str(trimmed_after);
    Ok(out)
}

fn render_capability_overview(capability: &CapabilityView) -> String {
    let mut output = String::new();
    output.push_str(super::super::CAPABILITY_OVERVIEW_START);
    output.push_str("\n\n");
    output.push_str(super::super::CAPABILITY_OVERVIEW_HEADING);
    output.push_str("\n\n");
    output.push_str("| Requirement | Scenarios |\n");
    output.push_str("| --- | ---: |\n");
    for requirement in &capability.requirements {
        output.push_str(&format!(
            "| [{} {}](#{}) | {} |\n",
            requirement.id,
            requirement.title,
            requirement.anchor,
            requirement.scenarios.len(),
        ));
    }
    output.push('\n');
    output.push_str(super::super::CAPABILITY_OVERVIEW_END);
    output
}

fn capability_overview_marker_range(content: &str) -> Result<(usize, usize), String> {
    let start_count = content
        .matches(super::super::CAPABILITY_OVERVIEW_START)
        .count();
    let end_count = content
        .matches(super::super::CAPABILITY_OVERVIEW_END)
        .count();
    if start_count > 1 || end_count > 1 || start_count != end_count {
        return Err(
            "capability overview markers are incomplete or duplicated; generated files were not written"
                .to_string(),
        );
    }
    if start_count == 0 {
        return Err(
            "capability spec is missing its marker-wrapped `## Capability overview` section"
                .to_string(),
        );
    }
    let start = content
        .find(super::super::CAPABILITY_OVERVIEW_START)
        .expect("capability overview start marker exists");
    let Some(end_offset) = content[start + super::super::CAPABILITY_OVERVIEW_START.len()..]
        .find(super::super::CAPABILITY_OVERVIEW_END)
    else {
        return Err(
            "capability overview markers are incomplete or duplicated; generated files were not written"
                .to_string(),
        );
    };
    let end = start + super::super::CAPABILITY_OVERVIEW_START.len() + end_offset;
    let block = &content[start..end + super::super::CAPABILITY_OVERVIEW_END.len()];
    if !block
        .lines()
        .any(|line| line.trim() == super::super::CAPABILITY_OVERVIEW_HEADING)
    {
        return Err(
            "capability overview is missing its `## Capability overview` heading; generated files were not written"
                .to_string(),
        );
    }
    Ok((start, end + super::super::CAPABILITY_OVERVIEW_END.len()))
}
