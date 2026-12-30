use crate::model::{Dataset, Issue, Record};

/// Paths come from the validated, confined record inventory, never from Markdown links.
pub(crate) fn relative(from: &str, to: &str) -> String {
    let from: Vec<_> = from.split('/').collect();
    let parent = &from[..from.len() - 1];
    let to: Vec<_> = to.split('/').collect();
    let shared = parent.iter().zip(&to).take_while(|(a, b)| a == b).count();
    std::iter::repeat_n("..", parent.len() - shared)
        .chain(to[shared..].iter().copied())
        .collect::<Vec<_>>()
        .join("/")
}
fn authored_links(path: &str, subject_path: &str) -> String {
    let folder = subject_path.strip_suffix("/overview.md").unwrap();
    let index = relative(path, "subjects/README.md");
    let progress = relative(path, &format!("{folder}/progress.md"));
    if path == subject_path {
        format!("[← All subjects]({index}) · [Progress]({progress})")
    } else {
        let subject = relative(path, subject_path);
        format!(
            "[← Subject curriculum]({subject}) · [Progress]({progress}) · [All subjects]({index})"
        )
    }
}
fn raw_html(line: &str) -> bool {
    let trimmed = line.trim();
    // A complete standalone comment is safe; an open/multiline comment is not.
    if let Some(inner) = trimmed
        .strip_prefix("<!--")
        .and_then(|s| s.strip_suffix("-->"))
    {
        return inner.contains("<!--") || inner.contains("-->");
    }
    line.match_indices('<').any(|(index, _)| {
        let rest = &line[index + 1..];
        rest.starts_with('!')
            || rest.starts_with('?')
            || rest
                .trim_start_matches('/')
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic())
    })
}
/// Unique standalone markers outside fences, with an unambiguous Markdown prefix.
/// Fail closed on raw HTML before the end marker rather than guess its container state.
pub(crate) fn bounds(source: &str, marker: &str) -> Option<(usize, usize)> {
    let start = format!("<!-- LEARNING-MCP:{marker}:START -->");
    let end = format!("<!-- LEARNING-MCP:{marker}:END -->");
    if source.matches(&start).count() != 1 || source.matches(&end).count() != 1 {
        return None;
    }
    let a = source.find(&start)?;
    let b = source.find(&end)?;
    let standalone = |offset: usize, marker: &str| {
        (offset == 0 || source.as_bytes()[offset - 1] == b'\n')
            && (offset + marker.len() == source.len()
                || source[offset + marker.len()..].starts_with('\n')
                || source[offset + marker.len()..].starts_with("\r\n"))
    };
    if a >= b || !standalone(a, &start) || !standalone(b, &end) {
        return None;
    }
    let mut fence: Option<(char, usize)> = None;
    let mut offset = 0;
    for line in source.split_inclusive('\n') {
        let line_bytes = line.len();
        if fence.is_none() && offset <= b && raw_html(line) {
            return None;
        }
        let line = line.trim_end_matches(['\r', '\n']);
        // CommonMark fences allow at most three leading spaces, not arbitrary indentation/tabs.
        let indentation = line.bytes().take_while(|b| *b == b' ').count();
        let trimmed = &line[indentation..];
        if let Some(ch) = trimmed
            .chars()
            .next()
            .filter(|ch| indentation <= 3 && (*ch == '`' || *ch == '~'))
        {
            let length = trimmed.chars().take_while(|c| *c == ch).count();
            if length >= 3 {
                if let Some((open, n)) = fence {
                    if ch == open
                        && length >= n
                        && trimmed[length..].bytes().all(|b| b == b' ' || b == b'\t')
                    {
                        fence = None;
                    }
                } else if ch != '`' || !trimmed[length..].contains('`') {
                    fence = Some((ch, length));
                }
            }
        }
        if (offset == a || offset == b) && fence.is_some() {
            return None;
        }
        offset += line_bytes;
    }
    Some((a, b))
}
pub(crate) fn validate(data: &Dataset) -> Vec<Issue> {
    let subject_paths: std::collections::HashMap<&str, &str> = data
        .records
        .iter()
        .filter_map(|record| match &record.record {
            Record::Subject(subject) => Some((subject.id.as_str(), record.path.as_str())),
            _ => None,
        })
        .collect();
    let mut issues = Vec::new();
    for record in &data.records {
        let subject_path = match &record.record {
            Record::Subject(_) => record.path.as_str(),
            Record::Topic(t) => subject_paths[t.subject.as_str()],
            Record::Session(s) | Record::Assessment(s) => subject_paths[s.subject.as_str()],
        };
        let source = std::str::from_utf8(&data.sources[&record.path]).unwrap();
        // Parse already validated frontmatter boundaries before inspecting the body.
        let mut offset = 0;
        let mut delimiters = 0;
        for line in source.split_inclusive('\n') {
            offset += line.len();
            if line.trim_end_matches(['\r', '\n']) == "---" {
                delimiters += 1;
                if delimiters == 2 {
                    break;
                }
            }
        }
        let body = &source[offset..];
        let expected = authored_links(&record.path, subject_path);
        let fix = format!(
            "Within approved authored scope, add one standalone NAVIGATION marker pair after frontmatter containing exactly: {expected}. Generated repair never changes authored navigation."
        );
        let Some((a, b)) = bounds(body, "NAVIGATION") else {
            issues.push(Issue::new(
                &record.path,
                "navigation.markers",
                "expected one standalone NAVIGATION block outside code fences in the Markdown body",
                &fix,
            ));
            continue;
        };
        let start = "<!-- LEARNING-MCP:NAVIGATION:START -->";
        let links = body[a + start.len()..b].replace("\r\n", "\n");
        if !body[..a].trim().is_empty() || links.trim_matches('\n') != expected {
            let mut issue = Issue::new(
                &record.path,
                "navigation.links",
                "navigation does not match the subject's canonical parent/index/progress links",
                &fix,
            );
            issue.line = Some(source[..offset + a].bytes().filter(|b| *b == b'\n').count() + 1);
            issues.push(issue);
        }
    }
    issues
}
