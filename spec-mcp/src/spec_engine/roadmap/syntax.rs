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
) -> Result<(&'a str, &'a str), String> {
    if let Some(description) = bullets.first()
        && (description.is_empty() || description.starts_with("Implements:"))
    {
        return Err("roadmap task description must be nonblank".to_string());
    }
    if bullets.len() != 2 {
        return Err(
            "roadmap task item must be followed by exactly one description bullet and one `Implements:` bullet"
                .to_string(),
        );
    }
    let description = bullets[0];
    let implements = bullets[1]
        .strip_prefix("Implements:")
        .ok_or_else(|| {
            "roadmap task item must be followed by exactly one description bullet and one `Implements:` bullet"
                .to_string()
        })?
        .trim();
    parse_roadmap_implements_link(implements)?;
    Ok((description, implements))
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
