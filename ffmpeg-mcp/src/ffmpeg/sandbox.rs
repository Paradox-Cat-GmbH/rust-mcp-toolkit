use std::fs;
use std::path::{Component, Path, PathBuf};

pub(crate) fn capture_sandbox_root() -> Result<PathBuf, String> {
    let cwd = std::env::current_dir()
        .map_err(|error| format!("failed to read the server startup directory: {error}"))?;
    cwd.canonicalize().map_err(|error| {
        format!(
            "failed to canonicalize the server startup directory {}: {error}",
            cwd.display()
        )
    })
}

fn validate_relative_path(path: &str, field: &str) -> Result<PathBuf, String> {
    if path.is_empty() {
        return Err(format!("{field} path must not be empty"));
    }
    if path.as_bytes().contains(&0) {
        return Err(format!("{field} path must not contain NUL bytes"));
    }

    let path = Path::new(path);
    let mut cleaned = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(name) => cleaned.push(name),
            Component::CurDir => {
                return Err(format!("{field} path may not contain '.' components"));
            }
            Component::ParentDir => {
                return Err(format!("{field} path may not contain '..' components"));
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "{field} path must be relative to the server startup directory"
                ));
            }
        }
    }

    let leaf = cleaned
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("{field} path must name a file"))?;
    if leaf.starts_with('-') {
        return Err(format!(
            "{field} filename must not begin with '-' because ffmpeg would treat it as an option"
        ));
    }

    Ok(cleaned)
}

fn ensure_below_sandbox(path: &Path, sandbox_root: &Path, description: &str) -> Result<(), String> {
    if path.starts_with(sandbox_root) {
        Ok(())
    } else {
        Err(format!(
            "{description} resolves outside the server startup directory: {}",
            path.display()
        ))
    }
}

pub(crate) fn resolve_input(sandbox_root: &Path, raw: &str) -> Result<String, String> {
    let relative = validate_relative_path(raw, "input")?;
    let extension = relative
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("");
    if !extension.eq_ignore_ascii_case("h264") && !extension.eq_ignore_ascii_case("264") {
        return Err(format!(
            "input must end in .h264 or .264 so the raw H.264 demuxer can be forced, got {raw:?}"
        ));
    }
    let candidate = sandbox_root.join(&relative);
    let canonical = fs::canonicalize(&candidate).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            format!("input file does not exist: {raw}")
        } else {
            format!("failed to resolve input file {raw}: {error}")
        }
    })?;
    ensure_below_sandbox(&canonical, sandbox_root, "input")?;
    let metadata = fs::symlink_metadata(&candidate)
        .map_err(|error| format!("failed to inspect input file {raw}: {error}"))?;
    if !metadata.is_file() {
        return Err(format!("input must be a regular file: {raw}"));
    }
    Ok(canonical.to_string_lossy().into_owned())
}

pub(crate) fn resolve_output(sandbox_root: &Path, raw: &str) -> Result<String, String> {
    let relative = validate_relative_path(raw, "output")?;
    if !relative
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("mp4"))
    {
        return Err(format!(
            "output must end in .mp4 because the server forces the MP4 muxer, got {raw:?}"
        ));
    }
    let relative_text = relative.to_string_lossy();
    if relative_text.contains('%')
        || relative_text.contains('*')
        || relative_text.contains('?')
        || relative_text.contains('[')
        || relative_text.contains(']')
    {
        return Err(format!(
            "output path must not contain sequence (%), glob, or multi-file pattern characters, got {raw:?}"
        ));
    }
    let candidate = sandbox_root.join(&relative);
    let parent_relative = relative.parent().unwrap_or_else(|| Path::new(""));
    let parent_candidate = sandbox_root.join(parent_relative);
    let parent = fs::canonicalize(&parent_candidate).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            format!("output parent directory does not exist: {raw}")
        } else {
            format!("failed to resolve output parent for {raw}: {error}")
        }
    })?;
    ensure_below_sandbox(&parent, sandbox_root, "output parent")?;
    let parent_metadata = fs::metadata(&parent)
        .map_err(|error| format!("failed to inspect output parent for {raw}: {error}"))?;
    if !parent_metadata.is_dir() {
        return Err(format!("output parent is not a directory: {raw}"));
    }
    match fs::symlink_metadata(&candidate) {
        Ok(_) => return Err(format!("output already exists: {raw}")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(format!("failed to inspect output path {raw}: {error}"));
        }
    }
    let output_leaf = relative
        .file_name()
        .ok_or_else(|| format!("output path must name a file: {raw}"))?;
    Ok(parent.join(output_leaf).to_string_lossy().into_owned())
}

/// Post-run consistency check: ffmpeg exited successfully, so verify that a
/// non-empty regular file exists at the validated output path inside the
/// sandbox. This confirms the reported result; it is not retroactive
/// containment and is subject to the same concurrent-modification assumption
/// as validation.
pub(crate) fn validate_created_output(output: &Path, sandbox_root: &Path) -> Result<(), String> {
    let canonical_output = fs::canonicalize(output).map_err(|error| {
        format!(
            "ffmpeg reported success but did not create the output {}: {error}",
            output.display()
        )
    })?;
    ensure_below_sandbox(&canonical_output, sandbox_root, "created output")
        .map_err(|error| format!("ffmpeg reported success but {error}"))?;

    let metadata = fs::metadata(&canonical_output).map_err(|error| {
        format!("ffmpeg reported success but the output could not be inspected: {error}")
    })?;
    if !metadata.is_file() {
        return Err("ffmpeg reported success but the output is not a regular file".to_string());
    }
    if metadata.len() == 0 {
        return Err("ffmpeg reported success but created an empty output file".to_string());
    }
    Ok(())
}
