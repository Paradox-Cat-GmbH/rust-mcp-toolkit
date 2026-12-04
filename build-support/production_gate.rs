use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

const MAX_LINES: usize = 600;
const SHARED_GATE_PATH: &str = "../build-support/production_gate.rs";

pub(super) struct Exception {
    pub(super) package: &'static str,
    pub(super) path: &'static str,
    pub(super) reason: &'static str,
}

struct RustFile {
    path: String,
    absolute_path: PathBuf,
}

struct FileIssue {
    path: String,
    line_count: Option<usize>,
    message: String,
}

struct ModuleIssue {
    path: String,
    line: usize,
    declaration: String,
}

struct RustToken {
    text: String,
    line: usize,
    is_identifier: bool,
}

pub(super) fn check(
    package: &str,
    manifest_dir: &str,
    checked_dirs: &[&str],
    exceptions: &[Exception],
) -> Result<(), String> {
    let package_root = Path::new(manifest_dir);
    emit_rerun_directives(checked_dirs)?;
    let files = collect_checked_files(package_root, checked_dirs)?;
    let exceptions = exception_map(package, exceptions)?;
    let mut seen_exceptions = BTreeSet::new();
    let mut file_issues = Vec::new();
    let mut module_issues = Vec::new();

    for file in files {
        let text = fs::read_to_string(&file.absolute_path)
            .map_err(|error| format!("failed to read {}: {error}", file.path))?;
        let line_count = text.lines().count();
        inspect_file_size(
            &file.path,
            line_count,
            &exceptions,
            &mut seen_exceptions,
            &mut file_issues,
        );
        for (line, declaration) in visible_mod_declarations(&text) {
            module_issues.push(ModuleIssue {
                path: file.path.clone(),
                line,
                declaration,
            });
        }
    }

    append_missing_exceptions(&exceptions, &seen_exceptions, &mut file_issues);
    render_issues(file_issues, module_issues)
}

fn emit_rerun_directives(checked_dirs: &[&str]) -> Result<(), String> {
    let stdout = io::stdout();
    let mut directives = stdout.lock();
    emit_rerun(&mut directives, "build.rs")?;
    emit_rerun(&mut directives, SHARED_GATE_PATH)?;
    for directory in checked_dirs {
        emit_rerun(&mut directives, directory)?;
    }
    Ok(())
}

fn emit_rerun(output: &mut impl Write, path: &str) -> Result<(), String> {
    writeln!(output, "cargo:rerun-if-changed={path}")
        .map_err(|error| format!("failed to emit Cargo rerun directive for {path}: {error}"))
}

fn collect_checked_files(
    package_root: &Path,
    checked_dirs: &[&str],
) -> Result<Vec<RustFile>, String> {
    if !checked_dirs.contains(&"src") {
        return Err("production gate configuration must include the required src directory".into());
    }
    require_existing_examples_to_be_checked(package_root, checked_dirs)?;
    let mut files = Vec::new();
    for directory in checked_dirs {
        if !matches!(*directory, "src" | "examples") {
            return Err(format!(
                "production gate may scan only src and examples, not {directory}"
            ));
        }
        let root = package_root.join(directory);
        let metadata = fs::metadata(&root)
            .map_err(|error| format!("failed to inspect checked directory {directory}: {error}"))?;
        if !metadata.is_dir() {
            return Err(format!(
                "checked production directory {directory} is not a directory"
            ));
        }
        collect_rust_files(package_root, &root, &mut files)?;
    }
    files.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(files)
}

fn require_existing_examples_to_be_checked(
    package_root: &Path,
    checked_dirs: &[&str],
) -> Result<(), String> {
    if checked_dirs.contains(&"examples") {
        return Ok(());
    }
    match fs::metadata(package_root.join("examples")) {
        Ok(metadata) if metadata.is_dir() => {
            Err("an existing examples directory must be listed in CHECKED_DIRS".into())
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "failed to inspect optional examples directory: {error}"
        )),
    }
}

fn collect_rust_files(
    package_root: &Path,
    directory: &Path,
    files: &mut Vec<RustFile>,
) -> Result<(), String> {
    let entries = fs::read_dir(directory).map_err(|error| {
        format!(
            "failed to read checked directory {}: {error}",
            directory.display()
        )
    })?;
    let mut entries = entries.collect::<Result<Vec<_>, _>>().map_err(|error| {
        format!(
            "failed to inspect directory {}: {error}",
            directory.display()
        )
    })?;
    entries.sort_by_key(|entry| entry.file_name());

    for entry in entries {
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|error| format!("failed to inspect {}: {error}", path.display()))?;
        if file_type.is_dir() {
            collect_rust_files(package_root, &path, files)?;
        } else if path.extension() == Some(OsStr::new("rs"))
            && (file_type.is_file() || (file_type.is_symlink() && path.is_file()))
        {
            files.push(RustFile {
                path: package_relative(package_root, &path),
                absolute_path: path,
            });
        }
    }
    Ok(())
}

fn package_relative(package_root: &Path, path: &Path) -> String {
    path.strip_prefix(package_root)
        .unwrap_or(path)
        .components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn exception_map<'a>(
    package: &str,
    exceptions: &'a [Exception],
) -> Result<BTreeMap<&'a str, &'a Exception>, String> {
    let mut entries = BTreeMap::new();
    for exception in exceptions {
        let path = Path::new(exception.path);
        let normalized = !exception.path.contains('\\')
            && !exception.path.starts_with('/')
            && !exception.path.ends_with('/')
            && !exception.path.contains("//")
            && path
                .components()
                .all(|component| matches!(component, Component::Normal(_)));
        if exception.package != package || !normalized || exception.reason.trim().is_empty() {
            return Err(format!(
                "file-size gate failed:\n  - invalid exception for {}:{} (package, normalized path, and task reason are required)",
                exception.package, exception.path
            ));
        }
        if entries.insert(exception.path, exception).is_some() {
            return Err(format!(
                "file-size gate failed:\n  - duplicate exception for {}",
                exception.path
            ));
        }
    }
    Ok(entries)
}

fn inspect_file_size(
    path: &str,
    line_count: usize,
    exceptions: &BTreeMap<&str, &Exception>,
    seen_exceptions: &mut BTreeSet<String>,
    issues: &mut Vec<FileIssue>,
) {
    if let Some(exception) = exceptions.get(path) {
        seen_exceptions.insert(path.to_owned());
        if line_count <= MAX_LINES {
            issues.push(FileIssue {
                path: path.to_owned(),
                line_count: Some(line_count),
                message: format!(
                    "stale exception for {}: remove it because the file is at or below {MAX_LINES} lines",
                    exception.reason
                ),
            });
        }
    } else if line_count > MAX_LINES {
        issues.push(FileIssue {
            path: path.to_owned(),
            line_count: Some(line_count),
            message: format!(
                "exceeds the {MAX_LINES}-line maximum; split by responsibility (only the reviewed H01-H08 baseline exceptions are permitted)"
            ),
        });
    }
}

fn append_missing_exceptions(
    exceptions: &BTreeMap<&str, &Exception>,
    seen_exceptions: &BTreeSet<String>,
    issues: &mut Vec<FileIssue>,
) {
    for (path, exception) in exceptions {
        if !seen_exceptions.contains(*path) {
            issues.push(FileIssue {
                path: (*path).to_owned(),
                line_count: None,
                message: format!(
                    "stale exception for {}: file is deleted, moved, or outside CHECKED_DIRS; remove it",
                    exception.reason
                ),
            });
        }
    }
}

fn visible_mod_declarations(source: &str) -> Vec<(usize, String)> {
    let tokens = rust_tokens(source);
    let mut declarations = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if token.text != "pub" {
            continue;
        }
        let Some(declaration) = visible_mod_declaration(&tokens, index) else {
            continue;
        };
        declarations.push((token.line, declaration));
    }
    declarations
}

fn visible_mod_declaration(tokens: &[RustToken], visibility: usize) -> Option<String> {
    let mut module = visibility + 1;
    if tokens.get(module).is_some_and(|token| token.text == "(") {
        module = matching_parenthesis(tokens, module)? + 1;
    }
    if tokens.get(module)?.text != "mod" {
        return None;
    }
    let name = module + 1;
    // Rust validates identifier syntax; this scanner only needs the declaration boundary.
    let end = tokens
        .iter()
        .enumerate()
        .skip(name)
        .find_map(|(index, token)| matches!(token.text.as_str(), "{" | ";").then_some(index))?;
    if end == name {
        return None;
    }
    Some(format_declaration(
        &tokens[visibility..=module],
        &tokens[name..end],
    ))
}

fn matching_parenthesis(tokens: &[RustToken], open: usize) -> Option<usize> {
    let mut depth = 0;
    for (index, token) in tokens.iter().enumerate().skip(open) {
        match token.text.as_str() {
            "(" => depth += 1,
            ")" => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

fn format_declaration(prefix: &[RustToken], name: &[RustToken]) -> String {
    let mut declaration = String::new();
    let mut previous_identifier = false;
    let mut previous_close = false;
    for token in prefix {
        if token.is_identifier && (previous_identifier || previous_close) {
            declaration.push(' ');
        }
        declaration.push_str(&token.text);
        previous_identifier = token.is_identifier;
        previous_close = token.text == ")";
    }
    declaration.push(' ');
    for token in name {
        declaration.push_str(&token.text);
    }
    declaration
}

// Tokenize just enough Rust to skip comments and literals; this is not a parser.
fn rust_tokens(source: &str) -> Vec<RustToken> {
    let chars = source.chars().collect::<Vec<_>>();
    let mut tokens = Vec::new();
    let mut position = 0;
    let mut line = 1;
    while position < chars.len() {
        let character = chars[position];
        if character.is_whitespace() {
            if character == '\n' {
                line += 1;
            }
            position += 1;
            continue;
        }
        if character == '/' && chars.get(position + 1) == Some(&'/') {
            position = skip_line_comment(&chars, position);
            continue;
        }
        if character == '/' && chars.get(position + 1) == Some(&'*') {
            position = skip_block_comment(&chars, position, &mut line);
            continue;
        }
        if let Some(end) = char_literal_end(&chars, position) {
            position = end;
            continue;
        }
        if let Some((quote, hashes)) = raw_string_start(&chars, position) {
            position = skip_raw_string(&chars, quote, hashes, &mut line);
            continue;
        }
        if character == '"' {
            position = skip_quoted_string(&chars, position, &mut line);
            continue;
        }
        if is_identifier_start(character) {
            let start = position;
            if character == 'r'
                && chars.get(position + 1) == Some(&'#')
                && chars
                    .get(position + 2)
                    .is_some_and(|next| is_identifier_start(*next))
            {
                position += 2;
            }
            while chars
                .get(position)
                .is_some_and(|next| is_identifier_continue(*next))
            {
                position += 1;
            }
            tokens.push(RustToken {
                text: chars[start..position].iter().collect(),
                line,
                is_identifier: true,
            });
            continue;
        }
        let (text, width) = if character == ':' && chars.get(position + 1) == Some(&':') {
            ("::".to_owned(), 2)
        } else {
            (character.to_string(), 1)
        };
        tokens.push(RustToken {
            text,
            line,
            is_identifier: false,
        });
        position += width;
    }
    tokens
}

fn is_identifier_start(character: char) -> bool {
    character == '_' || character.is_alphabetic()
}

fn is_identifier_continue(character: char) -> bool {
    is_identifier_start(character) || character.is_numeric()
}

// Require the closing apostrophe immediately, so lifetimes like `'a` stay tokens.
fn char_literal_end(chars: &[char], start: usize) -> Option<usize> {
    let quote = match chars.get(start) {
        Some('\'') => start,
        Some('b') if chars.get(start + 1) == Some(&'\'') => start + 1,
        _ => return None,
    };
    let first = *chars.get(quote + 1)?;
    let end = if first == '\\' {
        match *chars.get(quote + 2)? {
            'x' => quote + 5,
            'u' if chars.get(quote + 3) == Some(&'{') => unicode_escape_end(chars, quote + 3)?,
            _ => quote + 3,
        }
    } else if matches!(first, '\'' | '\n') {
        return None;
    } else {
        quote + 2
    };
    chars
        .get(end)
        .is_some_and(|character| *character == '\'')
        .then_some(end + 1)
}

fn unicode_escape_end(chars: &[char], open_brace: usize) -> Option<usize> {
    let mut position = open_brace + 1;
    while let Some(character) = chars.get(position) {
        if *character == '}' {
            return Some(position + 1);
        }
        if matches!(*character, '\'' | '\n') {
            return None;
        }
        position += 1;
    }
    None
}

fn skip_line_comment(chars: &[char], start: usize) -> usize {
    let mut position = start + 2;
    while chars
        .get(position)
        .is_some_and(|character| *character != '\n')
    {
        position += 1;
    }
    position
}

fn skip_block_comment(chars: &[char], start: usize, line: &mut usize) -> usize {
    let mut position = start + 2;
    let mut depth = 1;
    while position < chars.len() {
        if chars[position] == '/' && chars.get(position + 1) == Some(&'*') {
            depth += 1;
            position += 2;
        } else if chars[position] == '*' && chars.get(position + 1) == Some(&'/') {
            depth -= 1;
            position += 2;
            if depth == 0 {
                return position;
            }
        } else {
            if chars[position] == '\n' {
                *line += 1;
            }
            position += 1;
        }
    }
    position
}

fn raw_string_start(chars: &[char], start: usize) -> Option<(usize, usize)> {
    let mut quote = match chars.get(start) {
        Some('r') => start + 1,
        Some('b') if chars.get(start + 1) == Some(&'r') => start + 2,
        Some('c') if chars.get(start + 1) == Some(&'r') => start + 2,
        _ => return None,
    };
    let mut hashes = 0;
    while chars.get(quote) == Some(&'#') {
        hashes += 1;
        quote += 1;
    }
    chars
        .get(quote)
        .is_some_and(|character| *character == '"')
        .then_some((quote, hashes))
}

fn skip_raw_string(chars: &[char], quote: usize, hashes: usize, line: &mut usize) -> usize {
    let mut position = quote + 1;
    while position < chars.len() {
        if chars[position] == '"'
            && (0..hashes).all(|offset| chars.get(position + 1 + offset) == Some(&'#'))
        {
            return position + 1 + hashes;
        }
        if chars[position] == '\n' {
            *line += 1;
        }
        position += 1;
    }
    position
}

fn skip_quoted_string(chars: &[char], start: usize, line: &mut usize) -> usize {
    let mut position = start + 1;
    while position < chars.len() {
        match chars[position] {
            '\\' => {
                position += 1;
                if chars.get(position) == Some(&'\n') {
                    *line += 1;
                }
                if position < chars.len() {
                    position += 1;
                }
            }
            '"' => return position + 1,
            '\n' => {
                *line += 1;
                position += 1;
            }
            _ => position += 1,
        }
    }
    position
}

fn render_issues(
    mut file_issues: Vec<FileIssue>,
    mut module_issues: Vec<ModuleIssue>,
) -> Result<(), String> {
    file_issues.sort_by(|left, right| left.path.cmp(&right.path));
    module_issues.sort_by(|left, right| {
        (&left.path, left.line, &left.declaration).cmp(&(
            &right.path,
            right.line,
            &right.declaration,
        ))
    });
    let mut diagnostics = String::new();
    if !file_issues.is_empty() {
        diagnostics.push_str("file-size gate failed:\n");
        for issue in file_issues {
            let count = issue
                .line_count
                .map(|lines| format!("{lines} lines; "))
                .unwrap_or_default();
            diagnostics.push_str(&format!("  - {}: {count}{}\n", issue.path, issue.message));
        }
    }
    if !module_issues.is_empty() {
        diagnostics.push_str("module-visibility gate failed:\n");
        for issue in module_issues {
            diagnostics.push_str(&format!(
                "  - {}:{}: `{}`; make modules private and re-export only intentional crate API from lib.rs\n",
                issue.path, issue.line, issue.declaration
            ));
        }
    }
    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(diagnostics)
    }
}
