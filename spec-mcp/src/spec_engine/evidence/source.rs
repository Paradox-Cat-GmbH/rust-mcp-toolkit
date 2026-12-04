#[derive(Debug, Clone, Copy)]
enum SourceStringState {
    Quoted { delimiter: char, escaped: bool },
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

pub(super) fn mask_source_line(
    line: &str,
    extension: &str,
    state: &mut SourceLexicalState,
) -> String {
    let characters: Vec<char> = line.chars().collect();
    let mut masked = vec![' '; characters.len()];
    let mut index = 0;

    while index < characters.len() {
        if let Some(string) = state.string {
            match string {
                SourceStringState::Quoted { delimiter, escaped } => {
                    if escaped {
                        state.string = Some(SourceStringState::Quoted {
                            delimiter,
                            escaped: false,
                        });
                        index += 1;
                    } else if characters[index] == '\\' {
                        state.string = Some(SourceStringState::Quoted {
                            delimiter,
                            escaped: true,
                        });
                        index += 1;
                    } else if characters[index] == delimiter {
                        state.string = None;
                        index += 1;
                    } else {
                        index += 1;
                    }
                }
                SourceStringState::RustRaw { hashes } => {
                    if characters[index] == '"'
                        && count_following(&characters, index + 1, '#') == hashes
                    {
                        index += 1 + hashes;
                        state.string = None;
                    } else {
                        index += 1;
                    }
                }
                SourceStringState::KotlinTriple => {
                    if starts_with(&characters, index, &['"', '"', '"']) {
                        index += 3;
                        state.string = None;
                    } else {
                        index += 1;
                    }
                }
            }
            continue;
        }

        if state.block_comment_depth > 0 {
            if starts_with(&characters, index, &['/', '*']) {
                state.block_comment_depth += 1;
                index += 2;
            } else if starts_with(&characters, index, &['*', '/']) {
                state.block_comment_depth -= 1;
                index += 2;
            } else {
                index += 1;
            }
            continue;
        }

        if starts_with(&characters, index, &['/', '/']) {
            break;
        }
        if starts_with(&characters, index, &['/', '*']) {
            state.block_comment_depth = 1;
            index += 2;
            continue;
        }
        if extension == "rs"
            && let Some((quote_index, hashes)) = rust_raw_string_start(&characters, index)
        {
            index = quote_index + 1;
            state.string = Some(SourceStringState::RustRaw { hashes });
            continue;
        }
        if matches!(extension, "kt" | "kts") && starts_with(&characters, index, &['"', '"', '"']) {
            index += 3;
            state.string = Some(SourceStringState::KotlinTriple);
            continue;
        }
        if characters[index] == '"'
            || (characters[index] == '\'' && is_char_literal_start(&characters, index, extension))
        {
            state.string = Some(SourceStringState::Quoted {
                delimiter: characters[index],
                escaped: false,
            });
            index += 1;
            continue;
        }

        masked[index] = characters[index];
        index += 1;
    }

    masked.into_iter().collect()
}

fn starts_with(characters: &[char], index: usize, pattern: &[char]) -> bool {
    characters
        .get(index..index.saturating_add(pattern.len()))
        .is_some_and(|window| window == pattern)
}

fn count_following(characters: &[char], mut index: usize, expected: char) -> usize {
    let mut count = 0;
    while characters.get(index) == Some(&expected) {
        count += 1;
        index += 1;
    }
    count
}

fn rust_raw_string_start(characters: &[char], index: usize) -> Option<(usize, usize)> {
    if characters.get(index) != Some(&'r') {
        return None;
    }
    let mut quote_index = index + 1;
    let hashes = count_following(characters, quote_index, '#');
    quote_index += hashes;
    (characters.get(quote_index) == Some(&'"')).then_some((quote_index, hashes))
}

fn is_char_literal_start(characters: &[char], index: usize, extension: &str) -> bool {
    if extension == "rs" {
        if characters.get(index + 1) == Some(&'\\') {
            let mut cursor = index + 2;
            while cursor < characters.len() && characters[cursor] != '\'' {
                if characters[cursor].is_whitespace() {
                    return false;
                }
                cursor += 1;
            }
            return characters.get(cursor) == Some(&'\'');
        }
        return characters.get(index + 2) == Some(&'\'');
    }
    matches!(extension, "kt" | "kts") && characters.get(index + 2) == Some(&'\'')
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
