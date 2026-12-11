use std::collections::HashSet;

use crate::validation_contract::RuleId;

pub(super) fn is_milestone_section_start(lines: &[&str], position: usize, end: usize) -> bool {
    let mut cursor = position + 1;
    while cursor < end && lines[cursor].trim().is_empty() {
        cursor += 1;
    }
    cursor < end && lines[cursor].trim().starts_with("## ")
}

pub(super) fn parse_roadmap_anchor_line(line: &str, subject: &str) -> Result<String, String> {
    let (anchor, remainder) = parse_roadmap_anchor_prefix(line.trim(), subject)?;
    if !remainder.is_empty() {
        return Err(format!(
            "roadmap {subject} anchor must be alone on its anchor line"
        ));
    }
    Ok(anchor)
}

fn parse_roadmap_anchor_prefix<'a>(
    value: &'a str,
    subject: &str,
) -> Result<(String, &'a str), String> {
    let Some(rest) = value.strip_prefix("<a id=\"") else {
        return Err(format!(
            "roadmap {subject} must be preceded by its explicit anchor"
        ));
    };
    let Some(end) = rest.find("\"></a>") else {
        return Err(format!("roadmap {subject} anchor is malformed"));
    };
    let anchor = rest[..end].to_string();
    if anchor.is_empty() {
        return Err(format!("roadmap {subject} anchor must be nonblank"));
    }
    Ok((anchor, &rest[end + "\"></a>".len()..]))
}

pub(super) fn parse_roadmap_milestone_heading(line: &str) -> Result<(String, String), String> {
    let Some(value) = line.trim().strip_prefix("## ") else {
        return Err("roadmap milestone must use a `## MILESTONE-ID — title` heading".to_string());
    };
    let Some((id, title)) = value.split_once('—') else {
        return Err("roadmap milestone heading must contain an identifier and title".to_string());
    };
    let id = id.trim();
    let title = title.trim();
    if id.is_empty() || id.chars().any(char::is_whitespace) || title.is_empty() {
        return Err("roadmap milestone heading has an invalid identifier or title".to_string());
    }
    if value.contains('✅') || value.contains('⬜') || value.contains('☑') || value.contains('☐')
    {
        return Err("roadmap milestone heading must not contain a status symbol".to_string());
    }
    Ok((id.to_string(), title.to_string()))
}

pub(super) fn parse_roadmap_task_item(line: &str) -> Result<(String, String, bool), String> {
    const CHECKBOX_MESSAGE: &str = "roadmap task checklist state must be exactly `[x]` or `[ ]`";
    let rest = line.trim().strip_prefix("- [").ok_or_else(|| {
        "roadmap task item must be a `- [x]` or `- [ ]` checklist item".to_string()
    })?;
    let completed = match rest.as_bytes().first() {
        Some(b'x') => true,
        Some(b' ') => false,
        _ => return Err(CHECKBOX_MESSAGE.to_string()),
    };
    let rest = &rest[1..];
    let Some(rest) = rest.strip_prefix(']') else {
        return Err(CHECKBOX_MESSAGE.to_string());
    };
    let bold_title = rest.strip_prefix(' ').ok_or_else(|| {
        "roadmap task item must render a bold `**TASK-ID — title**` title".to_string()
    })?;
    let Some(stripped) = bold_title
        .strip_prefix("**")
        .and_then(|value| value.strip_suffix("**"))
    else {
        return Err("roadmap task item must render a bold `**TASK-ID — title**` title".to_string());
    };
    if stripped.is_empty()
        || stripped.contains("](")
        || stripped
            .chars()
            .any(|character| matches!(character, '✅' | '⬜' | '☑' | '☐'))
    {
        return Err(
            "roadmap task item title must be a plain identifier and title without links or status symbols"
                .to_string(),
        );
    }
    let Some((id, title)) = stripped.split_once('—') else {
        return Err("roadmap task item must contain an identifier and title".to_string());
    };
    let id = id.trim();
    let title = title.trim();
    if id.is_empty()
        || id.chars().any(char::is_whitespace)
        || id.contains('[')
        || id.contains(']')
        || title.is_empty()
    {
        return Err(
            "roadmap task item title must be a plain identifier and title without links or status symbols"
                .to_string(),
        );
    }
    Ok((id.to_string(), title.to_string(), completed))
}

pub(super) fn parse_roadmap_task_bullets<'a>(
    bullets: &[&'a str],
) -> Result<(&'a str, &'a str, Vec<String>), (RuleId, String)> {
    let bullet_error = |message: &str| (RuleId::RoadmapTaskBullets, message.to_string());
    let description = bullets.first().copied().filter(|description| {
        !description.is_empty()
            && !description.starts_with("Implements:")
            && !description.starts_with("Blocked-by:")
    }).ok_or_else(|| bullet_error("roadmap task description must be nonblank and precede the Implements and Blocked-by bullets"))?;
    let implements = bullets
        .get(1)
        .copied()
        .unwrap_or_default()
        .strip_prefix("Implements:")
        .ok_or_else(|| {
            bullet_error("roadmap task description must be followed by an `Implements:` bullet")
        })?
        .trim();
    parse_roadmap_implements_link(implements)
        .map_err(|message| (RuleId::RoadmapTaskBullets, message))?;
    let value = bullets.get(2).and_then(|bullet| bullet.strip_prefix("Blocked-by:"))
        .ok_or_else(|| (RuleId::RoadmapTaskBlockedBy, "Evaluate which earlier tasks or milestones and external blockers must be completed before this task; add `- Blocked-by: ...` or `- Blocked-by: None`.".to_string()))?
        .trim();
    if bullets.len() > 3 {
        return Err(bullet_error(
            "roadmap task must have exactly a description, Implements, and Blocked-by bullet",
        ));
    }
    let blocked_by =
        parse_blockers(value).map_err(|message| (RuleId::RoadmapTaskBlockedBy, message))?;
    Ok((description, implements, blocked_by))
}

fn parse_blockers(value: &str) -> Result<Vec<String>, String> {
    if value == "None" {
        return Ok(Vec::new());
    }
    let mut blockers = Vec::new();
    let mut seen = HashSet::new();
    for token in value.split(',').map(str::trim) {
        let blocker = if let Some(detail) = token.strip_prefix("external:") {
            let detail = detail.trim();
            if detail.is_empty() {
                return Err("external blocker must include a reference".into());
            }
            format!("external: {detail}")
        } else {
            if token.is_empty()
                || token == "None"
                || token.chars().any(char::is_whitespace)
                || token.split('/').count() > 2
                || token.split('/').any(str::is_empty)
            {
                return Err(format!("invalid Blocked-by entry `{token}`"));
            }
            token.to_string()
        };
        if !seen.insert(blocker.clone()) {
            return Err(format!("duplicate Blocked-by entry `{blocker}`"));
        }
        blockers.push(blocker);
    }
    Ok(blockers)
}

fn parse_roadmap_implements_link(link: &str) -> Result<(), String> {
    let Some(value) = link.strip_prefix('[') else {
        return Err("roadmap Implements bullet must contain a Markdown link".to_string());
    };
    let Some((label, target)) = value.split_once("](") else {
        return Err("roadmap Implements bullet must contain a Markdown link".to_string());
    };
    let Some(target) = target.strip_suffix(')') else {
        return Err("roadmap Implements bullet contains a malformed Markdown link".to_string());
    };
    if label.trim().is_empty()
        || target.trim().is_empty()
        || target.contains('(')
        || target.contains(')')
        || target.contains('[')
    {
        return Err("roadmap Implements bullet contains a malformed Markdown link".to_string());
    }
    Ok(())
}
