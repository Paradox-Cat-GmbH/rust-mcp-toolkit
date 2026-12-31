use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

const MAX_PYTHON_SCRIPT_BYTES: u64 = 1024 * 1024;

pub(crate) fn validate_and_read_python_script(
    raw: &str,
    effective_cwd: &Path,
) -> Result<(PathBuf, String), String> {
    if raw.is_empty() {
        return Err("Blocked Python script: script path must not be empty".to_string());
    }
    if raw.as_bytes().contains(&0) {
        return Err("Blocked Python script: script path must not contain NUL bytes".to_string());
    }
    if is_home_path(raw, true) {
        return Err(format!(
            "Blocked Python script path outside working directory (home reference): {raw}"
        ));
    }
    if contains_parent_traversal(raw) {
        return Err(format!(
            "Blocked Python script path outside working directory (parent traversal): {raw}"
        ));
    }
    if raw.to_ascii_lowercase().starts_with("file://")
        || raw.starts_with("\\\\")
        || is_windows_external_path(raw, effective_cwd)
    {
        return Err(format!(
            "Blocked Python script path outside working directory: {raw}"
        ));
    }

    let candidate = if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        effective_cwd.join(raw)
    };
    read_checked_python_file(&candidate, effective_cwd, raw)
}

fn read_checked_python_file(
    candidate: &Path,
    effective_cwd: &Path,
    display: &str,
) -> Result<(PathBuf, String), String> {
    let canonical = fs::canonicalize(candidate).map_err(|error| {
        format!(
            "Blocked Python script {display}: unable to resolve regular script inside working directory ({error})"
        )
    })?;
    if !canonical.starts_with(effective_cwd) {
        return Err(format!(
            "Blocked Python script path outside working directory: {display}"
        ));
    }
    let metadata = fs::metadata(&canonical).map_err(|error| {
        format!("Blocked Python script {display}: unable to inspect file ({error})")
    })?;
    if !metadata.is_file() {
        return Err(format!(
            "Blocked Python script {display}: path must reference a regular file"
        ));
    }
    if metadata.len() > MAX_PYTHON_SCRIPT_BYTES {
        return Err(format!(
            "Blocked Python script {display}: file exceeds {MAX_PYTHON_SCRIPT_BYTES}-byte inspection limit"
        ));
    }

    let file = File::open(&canonical)
        .map_err(|error| format!("Blocked Python script {display}: failed to open ({error})"))?;
    let mut bytes = Vec::new();
    file.take(MAX_PYTHON_SCRIPT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Blocked Python script {display}: failed to read ({error})"))?;
    if bytes.len() as u64 > MAX_PYTHON_SCRIPT_BYTES {
        return Err(format!(
            "Blocked Python script {display}: file exceeds {MAX_PYTHON_SCRIPT_BYTES}-byte inspection limit"
        ));
    }
    let source = String::from_utf8(bytes).map_err(|_| {
        format!("Blocked Python script {display}: file must be valid UTF-8 for preflight check")
    })?;
    Ok((canonical, source))
}

pub(crate) fn validate_post_separator_arg(arg: &str, effective_cwd: &Path) -> Result<(), String> {
    validate_string_path(arg, effective_cwd, true, true, false)?;
    if let Some((_, value)) = arg.split_once('=')
        && !value.is_empty()
    {
        validate_string_path(value, effective_cwd, true, true, false)?;
    }
    Ok(())
}

pub(crate) fn validate_string_path(
    value: &str,
    effective_cwd: &Path,
    is_start: bool,
    in_fs_call: bool,
    in_regex_call: bool,
) -> Result<(), String> {
    if value.is_empty() || (in_regex_call && !in_fs_call) {
        return Ok(());
    }
    if !in_fs_call && is_markdown_link(value) {
        return Ok(());
    }
    if contains_parent_traversal(value) {
        return Err(format!(
            "Blocked Python path with parent-directory traversal ('..'): {value}"
        ));
    }
    if !is_start {
        return Ok(());
    }
    if is_home_path(value, in_fs_call) {
        return Err(format!(
            "Blocked Python path referencing home directory: {value}"
        ));
    }
    if let Some(uri_path) = strip_file_uri(value) {
        return validate_absolute_path(uri_path, effective_cwd);
    }
    if value.starts_with("\\\\") || is_windows_external_path(value, effective_cwd) {
        return Err(format!(
            "Blocked Python path outside working directory: {value}"
        ));
    }
    if value == "/" {
        if in_fs_call {
            return Err("Blocked Python path referencing filesystem root '/'".to_string());
        }
        return Ok(());
    }
    if value.starts_with("///") {
        return validate_absolute_path(value, effective_cwd);
    }
    if value.starts_with("//") {
        return validate_blender_double_slash(value, effective_cwd, in_fs_call);
    }
    if value.starts_with('/') {
        return validate_absolute_path(value, effective_cwd);
    }
    validate_relative_symlink_containment(value, effective_cwd)
}

fn is_markdown_link(text: &str) -> bool {
    let Some(open) = text.find('[') else {
        return false;
    };
    let rest = &text[open + 1..];
    let Some(mid) = rest.find("](") else {
        return false;
    };
    rest[mid + 2..].contains(')')
}

fn contains_parent_traversal(text: &str) -> bool {
    text.split(['/', '\\']).any(|segment| segment == "..")
}

fn is_home_path(text: &str, in_fs_call: bool) -> bool {
    if text == "~" {
        return in_fs_call;
    }
    let Some(rest) = text.strip_prefix('~') else {
        return false;
    };
    if rest.starts_with('/') || rest.starts_with('\\') {
        return true;
    }
    if let Some(sep_idx) = rest.find(['/', '\\']) {
        let user = &rest[..sep_idx];
        return !user.is_empty()
            && user
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
    }
    false
}

fn strip_file_uri(text: &str) -> Option<&str> {
    let prefix = text.get(..7)?;
    if !prefix.eq_ignore_ascii_case("file://") {
        return None;
    }
    let rest = &text[7..];
    if rest
        .get(..10)
        .is_some_and(|host| host.eq_ignore_ascii_case("localhost/"))
    {
        Some(&rest[9..])
    } else {
        Some(rest)
    }
}

fn is_windows_external_path(text: &str, effective_cwd: &Path) -> bool {
    let bytes = text.as_bytes();
    let has_drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\');
    if !has_drive {
        return false;
    }
    if cfg!(windows) {
        validate_absolute_path(text, effective_cwd).is_err()
    } else {
        true
    }
}

fn validate_blender_double_slash(
    raw: &str,
    effective_cwd: &Path,
    in_fs_call: bool,
) -> Result<(), String> {
    if in_fs_call {
        return validate_absolute_path(raw, effective_cwd);
    }
    let as_single_root = &raw[1..];
    if validate_absolute_path(as_single_root, effective_cwd).is_ok() {
        return Ok(());
    }
    let rest = &raw[2..];
    if let Some(first_seg) = rest.split('/').find(|seg| !seg.is_empty()) {
        let host_root = Path::new("/").join(first_seg);
        if fs::symlink_metadata(&host_root).is_ok() && !host_root.starts_with(effective_cwd) {
            return Err(format!(
                "Blocked Python path outside working directory: {raw}"
            ));
        }
    }
    Ok(())
}

fn validate_absolute_path(raw: &str, effective_cwd: &Path) -> Result<(), String> {
    if raw.as_bytes().contains(&0) {
        return Err("Blocked Python path containing NUL byte".to_string());
    }
    let normalized = normalize_lexical(Path::new(raw));
    if !normalized.is_absolute() {
        return Err(format!(
            "Blocked Python path outside working directory: {raw}"
        ));
    }
    let resolved = resolve_with_canonical_ancestor(&normalized)?;
    let Ok(relative) = resolved.strip_prefix(effective_cwd) else {
        return Err(format!(
            "Blocked Python path outside working directory: {raw}"
        ));
    };
    if symlink_escapes_below(effective_cwd, relative, 0)? {
        return Err(format!(
            "Blocked Python path escaping working directory via symlink: {raw}"
        ));
    }
    Ok(())
}

fn validate_relative_symlink_containment(raw: &str, effective_cwd: &Path) -> Result<(), String> {
    if raw.as_bytes().contains(&0) || raw.contains(['\n', '\r']) {
        return Ok(());
    }
    let rel = normalize_lexical(Path::new(raw));
    let Some(first) = rel.components().find_map(|c| match c {
        Component::Normal(name) => Some(name),
        _ => None,
    }) else {
        return Ok(());
    };
    if fs::symlink_metadata(effective_cwd.join(first)).is_err() {
        return Ok(());
    }
    if symlink_escapes_below(effective_cwd, &rel, 0)? {
        return Err(format!(
            "Blocked Python path escaping working directory via symlink: {raw}"
        ));
    }
    let resolved = resolve_with_canonical_ancestor(&effective_cwd.join(&rel))?;
    if !resolved.starts_with(effective_cwd) {
        return Err(format!(
            "Blocked Python path escaping working directory via symlink: {raw}"
        ));
    }
    Ok(())
}

fn symlink_escapes_below(
    effective_cwd: &Path,
    relative: &Path,
    depth: usize,
) -> Result<bool, String> {
    if depth >= 8 {
        return Ok(true);
    }
    let mut current = effective_cwd.to_path_buf();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            continue;
        };
        current.push(part);
        let Ok(meta) = fs::symlink_metadata(&current) else {
            break;
        };
        if !meta.file_type().is_symlink() {
            continue;
        }
        match fs::canonicalize(&current) {
            Ok(target) => {
                if !target.starts_with(effective_cwd) {
                    return Ok(true);
                }
            }
            Err(_) => {
                if dangling_symlink_escapes(&current, effective_cwd, depth + 1)? {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

fn dangling_symlink_escapes(
    link_path: &Path,
    effective_cwd: &Path,
    depth: usize,
) -> Result<bool, String> {
    if depth >= 8 {
        return Ok(true);
    }
    let target = fs::read_link(link_path).map_err(|error| {
        format!(
            "Blocked Python path with unreadable symlink {}: {error}",
            link_path.display()
        )
    })?;
    let target_full = if target.is_absolute() {
        target
    } else {
        let parent = link_path.parent().unwrap_or(effective_cwd);
        let canonical_parent = fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf());
        canonical_parent.join(target)
    };
    let normalized = normalize_with_parents(&target_full);
    let resolved = resolve_with_canonical_ancestor(&normalized)?;
    let Ok(rel) = resolved.strip_prefix(effective_cwd) else {
        return Ok(true);
    };
    symlink_escapes_below(effective_cwd, rel, depth + 1)
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        if !matches!(component, Component::CurDir) {
            out.push(component);
        }
    }
    out
}

fn normalize_with_parents(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

fn resolve_with_canonical_ancestor(path: &Path) -> Result<PathBuf, String> {
    let mut tail = Vec::new();
    let mut cursor = path.to_path_buf();
    loop {
        match fs::canonicalize(&cursor) {
            Ok(mut canonical) => {
                for segment in tail.into_iter().rev() {
                    canonical.push(segment);
                }
                return Ok(canonical);
            }
            Err(_) => {
                let Some(name) = cursor.file_name() else {
                    return Err(format!(
                        "Blocked Python path that cannot be resolved safely: {}",
                        path.display()
                    ));
                };
                tail.push(name.to_os_string());
                if !cursor.pop() {
                    return Err(format!(
                        "Blocked Python path that cannot be resolved safely: {}",
                        path.display()
                    ));
                }
            }
        }
    }
}
