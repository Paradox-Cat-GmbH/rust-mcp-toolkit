use std::borrow::Cow;

#[derive(Debug, Clone, Copy)]
enum SourceStringState {
    Quoted { delimiter: u8, escaped: bool },
    RustRaw { hashes: usize },
    KotlinTriple,
}

#[derive(Debug, Default)]
pub(super) struct SourceLexicalState {
    block_comment_depth: usize,
    string: Option<SourceStringState>,
}

impl SourceLexicalState {
    pub(super) fn is_code(&self) -> bool {
        self.block_comment_depth == 0 && self.string.is_none()
    }
}

pub(super) fn is_source_line_comment(line: &str, state: &SourceLexicalState) -> bool {
    state.is_code() && line.trim_start().starts_with("//")
}

pub(super) fn mask_source_line<'a>(
    line: &'a str,
    extension: &str,
    state: &mut SourceLexicalState,
) -> Cow<'a, str> {
    let bytes = line.as_bytes();
    // Fast path: plain code line containing no string, char, or comment delimiter.
    if state.is_code() && !bytes.iter().any(|&b| matches!(b, b'"' | b'\'' | b'/')) {
        return Cow::Borrowed(line);
    }

    let mut masked = String::with_capacity(line.len());
    let mut index = 0;

    while index < bytes.len() {
        if let Some(string) = state.string {
            match string {
                SourceStringState::Quoted { delimiter, escaped } => {
                    if escaped {
                        state.string = Some(SourceStringState::Quoted {
                            delimiter,
                            escaped: false,
                        });
                        advance_masked_char(line, &mut index, &mut masked);
                    } else if bytes[index] == b'\\' {
                        state.string = Some(SourceStringState::Quoted {
                            delimiter,
                            escaped: true,
                        });
                        masked.push(' ');
                        index += 1;
                    } else if bytes[index] == delimiter {
                        state.string = None;
                        masked.push(' ');
                        index += 1;
                    } else {
                        advance_masked_char(line, &mut index, &mut masked);
                    }
                }
                SourceStringState::RustRaw { hashes } => {
                    if bytes[index] == b'"'
                        && count_following_bytes(bytes, index + 1, b'#') == hashes
                    {
                        for _ in 0..1 + hashes {
                            masked.push(' ');
                        }
                        index += 1 + hashes;
                        state.string = None;
                    } else {
                        advance_masked_char(line, &mut index, &mut masked);
                    }
                }
                SourceStringState::KotlinTriple => {
                    if bytes[index..].starts_with(b"\"\"\"") {
                        masked.push_str("   ");
                        index += 3;
                        state.string = None;
                    } else {
                        advance_masked_char(line, &mut index, &mut masked);
                    }
                }
            }
            continue;
        }

        if state.block_comment_depth > 0 {
            if bytes[index..].starts_with(b"/*") {
                state.block_comment_depth += 1;
                masked.push_str("  ");
                index += 2;
            } else if bytes[index..].starts_with(b"*/") {
                state.block_comment_depth -= 1;
                masked.push_str("  ");
                index += 2;
            } else {
                advance_masked_char(line, &mut index, &mut masked);
            }
            continue;
        }

        if bytes[index..].starts_with(b"//") {
            for _ in line[index..].chars() {
                masked.push(' ');
            }
            break;
        }
        if bytes[index..].starts_with(b"/*") {
            state.block_comment_depth = 1;
            masked.push_str("  ");
            index += 2;
            continue;
        }
        if extension == "rs"
            && let Some((quote_index, hashes)) = rust_raw_string_start(bytes, index)
        {
            for _ in index..=quote_index {
                masked.push(' ');
            }
            index = quote_index + 1;
            state.string = Some(SourceStringState::RustRaw { hashes });
            continue;
        }
        if matches!(extension, "kt" | "kts") && bytes[index..].starts_with(b"\"\"\"") {
            masked.push_str("   ");
            index += 3;
            state.string = Some(SourceStringState::KotlinTriple);
            continue;
        }
        if bytes[index] == b'"'
            || (bytes[index] == b'\'' && is_char_literal_start(line, index, extension))
        {
            state.string = Some(SourceStringState::Quoted {
                delimiter: bytes[index],
                escaped: false,
            });
            masked.push(' ');
            index += 1;
            continue;
        }

        if bytes[index] < 0x80 {
            masked.push(bytes[index] as char);
            index += 1;
        } else {
            let ch = line[index..].chars().next().unwrap();
            masked.push(ch);
            index += ch.len_utf8();
        }
    }

    Cow::Owned(masked)
}

fn advance_masked_char(line: &str, index: &mut usize, masked: &mut String) {
    let b = line.as_bytes()[*index];
    *index += if b < 0x80 {
        1
    } else {
        line[*index..].chars().next().unwrap().len_utf8()
    };
    masked.push(' ');
}

fn count_following_bytes(bytes: &[u8], mut index: usize, expected: u8) -> usize {
    let mut count = 0;
    while bytes.get(index) == Some(&expected) {
        count += 1;
        index += 1;
    }
    count
}

fn rust_raw_string_start(bytes: &[u8], index: usize) -> Option<(usize, usize)> {
    if bytes.get(index) != Some(&b'r') {
        return None;
    }
    let hashes = count_following_bytes(bytes, index + 1, b'#');
    let quote_index = index + 1 + hashes;
    (bytes.get(quote_index) == Some(&b'"')).then_some((quote_index, hashes))
}

fn is_char_literal_start(line: &str, index: usize, extension: &str) -> bool {
    let rest = &line[index + 1..];
    if extension == "rs" {
        if let Some(after_backslash) = rest.strip_prefix('\\') {
            for ch in after_backslash.chars() {
                if ch == '\'' {
                    return true;
                }
                if ch.is_whitespace() {
                    return false;
                }
            }
            return false;
        }
        let mut chars = rest.chars();
        return chars.next().is_some() && chars.next() == Some('\'');
    }
    if matches!(extension, "kt" | "kts") {
        let mut chars = rest.chars();
        return chars.next().is_some() && chars.next() == Some('\'');
    }
    false
}

fn is_identifier_character(character: char) -> bool {
    character == '_' || character.is_alphanumeric()
}

fn keyword_boundary(code: &str, start: usize, end: usize) -> bool {
    let before = code[..start].chars().next_back();
    let after = code[end..].chars().next();
    !before.is_some_and(is_identifier_character) && !after.is_some_and(is_identifier_character)
}

fn valid_function_name(name: &str, extension: &str) -> Option<String> {
    if name.is_empty() {
        return None;
    }
    if matches!(extension, "kt" | "kts") {
        let name = name
            .strip_prefix('`')
            .and_then(|name| name.strip_suffix('`'))
            .unwrap_or(name);
        return (!name.is_empty()).then(|| name.to_string());
    }
    let identifier = name.strip_prefix("r#").unwrap_or(name);
    (name == identifier || name.starts_with("r#"))
        .then(|| name.to_string())
        .filter(|_| {
            !identifier.is_empty()
                && identifier
                    .chars()
                    .all(|character| character == '_' || character.is_ascii_alphanumeric())
        })
}

fn valid_declaration_prefix(prefix: &str, extension: &str) -> bool {
    let prefix = prefix.trim();
    if prefix.is_empty() {
        return true;
    }
    prefix.split_whitespace().all(|token| match extension {
        "rs" => {
            matches!(
                token,
                "async" | "const" | "default" | "extern" | "pub" | "unsafe"
            ) || (token.starts_with("pub(") && token.ends_with(')'))
        }
        "kt" | "kts" => matches!(
            token,
            "abstract"
                | "actual"
                | "data"
                | "expect"
                | "external"
                | "final"
                | "infix"
                | "inline"
                | "internal"
                | "open"
                | "operator"
                | "override"
                | "private"
                | "protected"
                | "public"
                | "suspend"
                | "tailrec"
        ),
        _ => false,
    })
}

pub(super) fn function_symbol(line: &str, extension: &str) -> Option<String> {
    let keyword = match extension {
        "rs" => "fn",
        "kt" | "kts" => "fun",
        _ => return None,
    };
    let mut search_from = 0;
    while let Some(relative_start) = line[search_from..].find(keyword) {
        let start = search_from + relative_start;
        let end = start + keyword.len();
        if keyword_boundary(line, start, end) && valid_declaration_prefix(&line[..start], extension)
        {
            let rest = line[end..].trim_start();
            if let Some(open_paren) = rest.find('(') {
                let name = rest[..open_paren].trim();
                if let Some(name) = valid_function_name(name, extension) {
                    return Some(name);
                }
            }
        }
        search_from = end;
    }
    None
}

pub(super) fn is_test_boundary(relative: &str, extension: &str) -> bool {
    let components: Vec<_> = relative.split('/').collect();
    if components.contains(&"tests") {
        return true;
    }
    matches!(extension, "kt" | "kts")
        && components.windows(2).any(|window| {
            window[0] == "src"
                && matches!(
                    window[1],
                    "test" | "androidTest" | "commonTest" | "testFixtures"
                )
        })
}

pub(super) fn is_test_annotation(line: &str, extension: &str) -> bool {
    if extension == "rs" {
        let Some(attribute) = line
            .strip_prefix("#[")
            .and_then(|value| value.strip_suffix(']'))
        else {
            return false;
        };
        return ["test", "tokio::test"].into_iter().any(|name| {
            attribute == name
                || attribute
                    .strip_prefix(name)
                    .is_some_and(|arguments| arguments.starts_with('(') && arguments.ends_with(')'))
        });
    }
    if !matches!(extension, "kt" | "kts") {
        return false;
    }
    let Some(name) = line.strip_prefix('@') else {
        return false;
    };
    let name = name.split(['(', ' ', '\t']).next().unwrap_or_default();
    matches!(
        name.rsplit('.').next().unwrap_or(name),
        "Test" | "ParameterizedTest" | "RepeatedTest" | "TestFactory" | "TestTemplate"
    )
}

pub(super) fn is_annotation_line(line: &str, extension: &str) -> bool {
    match extension {
        "rs" => line.starts_with('#'),
        "kt" | "kts" => line.starts_with('@'),
        _ => false,
    }
}
