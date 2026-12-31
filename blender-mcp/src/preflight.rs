use crate::path_check;
use crate::python_tokens::{
    Token, TokenKind, is_attr, is_yield_from, read_as, read_dotted, tokenize,
};
use std::collections::HashMap;
use std::path::Path;

const STANDALONE_BLENDER_FLAGS: &[&str] = &[
    "-b",
    "--background",
    "--factory-startup",
    "-y",
    "--enable-autoexec",
    "-Y",
    "--disable-autoexec",
    "-v",
    "--version",
    "-h",
    "--help",
    "-a",
    "--noaudio",
    "-noaudio",
    "--nojoystick",
    "-nojoystick",
    "--debug",
    "--debug-all",
];

const BLOCKED_MODULES: &[&str] = &[
    "subprocess",
    "_posixsubprocess",
    "pty",
    "popen2",
    "commands",
    "socket",
    "_socket",
    "socketserver",
    "ssl",
    "_ssl",
    "http",
    "urllib",
    "urllib2",
    "urllib3",
    "requests",
    "httpx",
    "aiohttp",
    "pycurl",
    "ftplib",
    "smtplib",
    "smtpd",
    "poplib",
    "imaplib",
    "telnetlib",
    "nntplib",
    "xmlrpc",
    "webbrowser",
    "paramiko",
    "fabric",
    "boto3",
    "botocore",
    "websockets",
    "grpc",
    "cffi",
];

const BLOCKED_OS_ATTRS: &[&str] = &[
    "system",
    "popen",
    "execl",
    "execle",
    "execlp",
    "execlpe",
    "execv",
    "execve",
    "execvp",
    "execvpe",
    "spawnl",
    "spawnle",
    "spawnlp",
    "spawnlpe",
    "spawnv",
    "spawnve",
    "spawnvp",
    "spawnvpe",
    "posix_spawn",
    "posix_spawnp",
    "startfile",
    "chroot",
    "setuid",
    "seteuid",
    "setreuid",
    "setresuid",
    "setgid",
    "setegid",
    "setregid",
    "setresgid",
];

const BLOCKED_OS_PATH_ATTRS: &[&str] = &["expanduser", "expandvars"];

const BLOCKED_CTYPES_ATTRS: &[&str] = &[
    "CDLL",
    "cdll",
    "WinDLL",
    "windll",
    "OleDLL",
    "oledll",
    "PyDLL",
    "pydll",
    "CFUNCTYPE",
    "WINFUNCTYPE",
    "LibraryLoader",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AliasTarget {
    Os,
    OsPath,
    Pathlib,
    PathType,
    Ctypes,
    Re,
    FsFunc,
    Bpy,
    BpyOps,
    BpyOpsWm,
    BpyOpsPreferences,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CallKind {
    Other,
    PythonFs,
    Regex,
}

pub(crate) fn validate_blender_args(args: &[String], effective_cwd: &Path) -> Result<(), String> {
    let mut saw_separator = false;
    let mut separator_suspicious = false;
    let mut separator_index: Option<usize> = None;
    let mut has_python = false;
    let mut i = 0;

    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" && !saw_separator {
            saw_separator = true;
            separator_index = Some(i);
            separator_suspicious = is_suspicious_separator(args, i, has_python);
            i += 1;
            continue;
        }
        if arg == "--python-console" {
            return Err(
                "Blocked Blender option --python-console: interactive Python console is not allowed"
                    .to_string(),
            );
        }
        if arg == "--python-expr" {
            let Some(expr) = args.get(i + 1) else {
                return Err("Missing Python expression after --python-expr".to_string());
            };
            has_python = true;
            validate_python_source(expr, "--python-expr", effective_cwd)?;
            i += 2;
            continue;
        }
        if let Some(expr) = arg.strip_prefix("--python-expr=") {
            has_python = true;
            validate_python_source(expr, "--python-expr", effective_cwd)?;
            i += 1;
            continue;
        }
        let check_short_p = !saw_separator || separator_suspicious;
        if arg == "--python" || (check_short_p && arg == "-P") {
            let Some(path) = args.get(i + 1) else {
                return Err(format!("Missing Python script path after {arg}"));
            };
            has_python = true;
            let (_, source) = path_check::validate_and_read_python_script(path, effective_cwd)?;
            validate_python_source(&source, path, effective_cwd)?;
            i += 2;
            continue;
        }
        if let Some(path) = arg
            .strip_prefix("--python=")
            .or_else(|| check_short_p.then(|| arg.strip_prefix("-P")).flatten())
            .filter(|p| !p.is_empty())
        {
            has_python = true;
            let (_, source) = path_check::validate_and_read_python_script(path, effective_cwd)?;
            validate_python_source(&source, path, effective_cwd)?;
            i += 1;
            continue;
        }
        i += 1;
    }

    if has_python && let Some(sep) = separator_index {
        for post_arg in &args[sep + 1..] {
            path_check::validate_post_separator_arg(post_arg, effective_cwd)?;
        }
    }
    Ok(())
}

fn is_suspicious_separator(args: &[String], sep_index: usize, has_python: bool) -> bool {
    if !has_python {
        return true;
    }
    if sep_index > 0
        && args[sep_index - 1].starts_with('-')
        && !STANDALONE_BLENDER_FLAGS.contains(&args[sep_index - 1].as_str())
    {
        return true;
    }
    let window_4 = &args[sep_index.saturating_sub(4)..sep_index];
    if window_4
        .iter()
        .any(|flag| matches!(flag.as_str(), "-p" | "--window-geometry"))
    {
        return true;
    }
    let window_2 = &args[sep_index.saturating_sub(2)..sep_index];
    window_2
        .iter()
        .any(|flag| matches!(flag.as_str(), "-g" | "-c" | "--command"))
}

fn validate_python_source(source: &str, label: &str, effective_cwd: &Path) -> Result<(), String> {
    let tokens =
        tokenize(source).map_err(|err| format!("Blocked Python code in {label} ({err})"))?;
    let mut aliases = default_aliases();
    collect_imports_and_aliases(&tokens, label, &mut aliases)?;
    inspect_tokens(&tokens, label, &aliases, effective_cwd)
}

fn default_aliases() -> HashMap<String, AliasTarget> {
    HashMap::from([
        ("os".to_string(), AliasTarget::Os),
        ("pathlib".to_string(), AliasTarget::Pathlib),
        ("ctypes".to_string(), AliasTarget::Ctypes),
        ("re".to_string(), AliasTarget::Re),
        ("open".to_string(), AliasTarget::FsFunc),
        ("bpy".to_string(), AliasTarget::Bpy),
    ])
}

fn target_for_module_path(path: &[String]) -> Option<AliasTarget> {
    let refs: Vec<&str> = path.iter().map(String::as_str).collect();
    match refs.as_slice() {
        ["os"] => Some(AliasTarget::Os),
        ["os", "path"] => Some(AliasTarget::OsPath),
        ["pathlib"] => Some(AliasTarget::Pathlib),
        ["ctypes"] => Some(AliasTarget::Ctypes),
        ["re"] => Some(AliasTarget::Re),
        ["shutil"] | ["io"] => Some(AliasTarget::FsFunc),
        ["bpy"] => Some(AliasTarget::Bpy),
        ["bpy", "ops"] => Some(AliasTarget::BpyOps),
        ["bpy", "ops", "wm"] => Some(AliasTarget::BpyOpsWm),
        ["bpy", "ops", "preferences"] => Some(AliasTarget::BpyOpsPreferences),
        _ => None,
    }
}

fn resolve_attr(target: AliasTarget, attr: &str) -> Option<AliasTarget> {
    match (target, attr) {
        (AliasTarget::Os, "path") => Some(AliasTarget::OsPath),
        (AliasTarget::Pathlib, "Path" | "PurePath" | "PosixPath" | "WindowsPath") => {
            Some(AliasTarget::PathType)
        }
        (AliasTarget::Os | AliasTarget::OsPath | AliasTarget::FsFunc, _) => {
            Some(AliasTarget::FsFunc)
        }
        (AliasTarget::Re, _) => Some(AliasTarget::Re),
        (AliasTarget::Bpy, "ops") => Some(AliasTarget::BpyOps),
        (AliasTarget::BpyOps, "wm") => Some(AliasTarget::BpyOpsWm),
        (AliasTarget::BpyOps, "preferences") => Some(AliasTarget::BpyOpsPreferences),
        _ => None,
    }
}

fn check_blocked_attr(target: AliasTarget, attr: &str) -> Result<(), String> {
    match target {
        AliasTarget::Os if BLOCKED_OS_ATTRS.contains(&attr) => Err(format!(
            "Blocked Python call/attribute 'os.{attr}': external shell/process execution is disallowed"
        )),
        AliasTarget::OsPath if BLOCKED_OS_PATH_ATTRS.contains(&attr) => Err(format!(
            "Blocked Python call/attribute 'os.path.{attr}': personal/home path expansion is disallowed"
        )),
        AliasTarget::PathType if attr == "home" => Err(
            "Blocked Python call 'Path.home': personal home directory access is disallowed"
                .to_string(),
        ),
        AliasTarget::Ctypes if BLOCKED_CTYPES_ATTRS.contains(&attr) => Err(format!(
            "Blocked Python native library loader 'ctypes.{attr}': loading arbitrary native libraries is disallowed"
        )),
        AliasTarget::BpyOpsWm if attr == "url_open" => Err(
            "Blocked Blender API 'bpy.ops.wm.url_open': opening external URLs is disallowed"
                .to_string(),
        ),
        AliasTarget::BpyOpsPreferences if attr == "addon_install" => Err(
            "Blocked Blender API 'bpy.ops.preferences.addon_install': installing addons is disallowed"
                .to_string(),
        ),
        _ => Ok(()),
    }
}

fn check_module_path(path: &[String]) -> Result<(), String> {
    let Some(top) = path.first().map(String::as_str) else {
        return Ok(());
    };
    if BLOCKED_MODULES.contains(&top) {
        return Err(format!(
            "Blocked Python import '{top}': module is disallowed for Blender asset workflows"
        ));
    }
    if path.len() >= 4
        && path[0] == "bpy"
        && path[1] == "ops"
        && ((path[2] == "wm" && path[3] == "url_open")
            || (path[2] == "preferences" && path[3] == "addon_install"))
    {
        return Err(format!(
            "Blocked Blender Python API '{}': operation is disallowed",
            path.join(".")
        ));
    }
    Ok(())
}

fn collect_imports_and_aliases(
    tokens: &[Token],
    label: &str,
    aliases: &mut HashMap<String, AliasTarget>,
) -> Result<(), String> {
    let mut i = 0;
    while i < tokens.len() {
        let line = tokens[i].line;
        match &tokens[i].kind {
            TokenKind::Ident(word) if word == "import" && !is_attr(tokens, i) => {
                i = parse_import(tokens, i + 1, line, label, aliases)?;
            }
            TokenKind::Ident(word)
                if word == "from" && !is_attr(tokens, i) && !is_yield_from(tokens, i) =>
            {
                i = parse_from_import(tokens, i + 1, line, label, aliases)?;
            }
            TokenKind::Ident(var)
                if !is_attr(tokens, i)
                    && matches!(tokens.get(i + 1).map(|t| &t.kind), Some(TokenKind::Eq)) =>
            {
                let (parts, end) = read_dotted(tokens, i + 2);
                if !parts.is_empty()
                    && !matches!(tokens.get(end).map(|t| &t.kind), Some(TokenKind::LParen))
                    && let Some(target) = resolve_chain(&parts, aliases)
                {
                    aliases.insert(var.clone(), target);
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    Ok(())
}

fn parse_import(
    tokens: &[Token],
    mut i: usize,
    line: usize,
    label: &str,
    aliases: &mut HashMap<String, AliasTarget>,
) -> Result<usize, String> {
    loop {
        let (path, next_i) = read_dotted(tokens, i);
        if path.is_empty() {
            return Ok(next_i);
        }
        i = next_i;
        check_module_path(&path).map_err(|e| fmt_err(label, line, &e))?;
        let (alias, after) = read_as(tokens, i);
        i = after;
        if let Some(a) = alias {
            if let Some(t) = target_for_module_path(&path) {
                aliases.insert(a, t);
            }
        } else if let Some(t) = target_for_module_path(&path[..1]) {
            aliases.insert(path[0].clone(), t);
        }
        if matches!(tokens.get(i).map(|t| &t.kind), Some(TokenKind::Comma)) {
            i += 1;
            continue;
        }
        return Ok(i);
    }
}

fn parse_from_import(
    tokens: &[Token],
    mut i: usize,
    line: usize,
    label: &str,
    aliases: &mut HashMap<String, AliasTarget>,
) -> Result<usize, String> {
    let mut dots = 0usize;
    while matches!(tokens.get(i).map(|t| &t.kind), Some(TokenKind::Dot)) {
        dots += 1;
        i += 1;
    }
    let module_path = if matches!(tokens.get(i).map(|t| &t.kind), Some(TokenKind::Ident(w)) if w == "import")
    {
        Vec::new()
    } else {
        let (path, next_i) = read_dotted(tokens, i);
        i = next_i;
        path
    };
    if !matches!(tokens.get(i).map(|t| &t.kind), Some(TokenKind::Ident(w)) if w == "import") {
        return Ok(i);
    }
    if dots == 0 && !module_path.is_empty() {
        check_module_path(&module_path).map_err(|e| fmt_err(label, line, &e))?;
    }
    i += 1;
    let paren = matches!(tokens.get(i).map(|t| &t.kind), Some(TokenKind::LParen));
    if paren {
        i += 1;
    }
    let base = (dots == 0)
        .then(|| target_for_module_path(&module_path))
        .flatten();
    loop {
        if paren {
            while matches!(tokens.get(i).map(|t| &t.kind), Some(TokenKind::Newline)) {
                i += 1;
            }
            if matches!(tokens.get(i).map(|t| &t.kind), Some(TokenKind::RParen)) {
                return Ok(i + 1);
            }
        }
        match tokens.get(i).map(|t| &t.kind) {
            Some(TokenKind::Star) => {
                if matches!(
                    base,
                    Some(
                        AliasTarget::Os
                            | AliasTarget::OsPath
                            | AliasTarget::Ctypes
                            | AliasTarget::BpyOpsWm
                            | AliasTarget::BpyOpsPreferences
                    )
                ) {
                    return Err(fmt_err(
                        label,
                        line,
                        &format!(
                            "Blocked Python import: wildcard import from '{}' is disallowed",
                            module_path.join(".")
                        ),
                    ));
                }
                return Ok(i + 1);
            }
            Some(TokenKind::Ident(item)) => {
                let item_name = item.clone();
                let item_line = tokens[i].line;
                i += 1;
                if let Some(target) = base {
                    check_blocked_attr(target, &item_name)
                        .map_err(|e| fmt_err(label, item_line, &e))?;
                }
                if paren {
                    while matches!(tokens.get(i).map(|t| &t.kind), Some(TokenKind::Newline)) {
                        i += 1;
                    }
                }
                let (alias, after) = read_as(tokens, i);
                i = after;
                let bound = alias.unwrap_or_else(|| item_name.clone());
                if let Some(t) = base.and_then(|b| resolve_attr(b, &item_name)) {
                    aliases.insert(bound, t);
                }
                if paren {
                    while matches!(tokens.get(i).map(|t| &t.kind), Some(TokenKind::Newline)) {
                        i += 1;
                    }
                }
                if matches!(tokens.get(i).map(|t| &t.kind), Some(TokenKind::Comma)) {
                    i += 1;
                    continue;
                }
                if paren && matches!(tokens.get(i).map(|t| &t.kind), Some(TokenKind::RParen)) {
                    return Ok(i + 1);
                }
                return Ok(i);
            }
            _ => return Ok(i),
        }
    }
}

fn inspect_tokens(
    tokens: &[Token],
    label: &str,
    aliases: &HashMap<String, AliasTarget>,
    effective_cwd: &Path,
) -> Result<(), String> {
    let mut call_stack: Vec<CallKind> = Vec::new();
    for (i, tok) in tokens.iter().enumerate() {
        let line = tok.line;
        match &tok.kind {
            TokenKind::LParen => {
                call_stack.push(call_kind_before(tokens, i, aliases));
            }
            TokenKind::RParen => {
                call_stack.pop();
            }
            TokenKind::StringLit { value, is_start } => {
                let in_fs = call_stack.contains(&CallKind::PythonFs);
                let in_re = !in_fs && call_stack.last() == Some(&CallKind::Regex);
                path_check::validate_string_path(value, effective_cwd, *is_start, in_fs, in_re)
                    .map_err(|e| fmt_err(label, line, &e))?;
            }
            TokenKind::Ident(name) if is_attr(tokens, i) => {
                if name == "expanduser" {
                    return Err(fmt_err(
                        label,
                        line,
                        "Blocked Python method '.expanduser': personal home directory expansion is disallowed",
                    ));
                }
            }
            TokenKind::Ident(_) if !is_attr(tokens, i) => {
                let (parts, _) = read_dotted(tokens, i);
                if parts.len() >= 2 {
                    let mut current = aliases.get(&parts[0]).copied();
                    for attr in &parts[1..] {
                        if let Some(target) = current {
                            check_blocked_attr(target, attr)
                                .map_err(|e| fmt_err(label, line, &e))?;
                            current = resolve_attr(target, attr);
                        } else {
                            break;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn call_kind_before(
    tokens: &[Token],
    lparen: usize,
    aliases: &HashMap<String, AliasTarget>,
) -> CallKind {
    if lparen == 0 {
        return CallKind::Other;
    }
    let mut start = lparen;
    while start > 0 && matches!(tokens[start - 1].kind, TokenKind::Ident(_)) {
        start -= 1;
        if start > 0 && matches!(tokens[start - 1].kind, TokenKind::Dot) {
            start -= 1;
            continue;
        }
        break;
    }
    let (parts, end) = read_dotted(tokens, start);
    if end != lparen || parts.is_empty() {
        return CallKind::Other;
    }
    match resolve_chain(&parts, aliases) {
        Some(AliasTarget::Re) => CallKind::Regex,
        Some(
            AliasTarget::Os
            | AliasTarget::OsPath
            | AliasTarget::Pathlib
            | AliasTarget::PathType
            | AliasTarget::FsFunc,
        ) => CallKind::PythonFs,
        _ => CallKind::Other,
    }
}

fn resolve_chain(parts: &[String], aliases: &HashMap<String, AliasTarget>) -> Option<AliasTarget> {
    let mut cur = aliases.get(parts.first()?).copied()?;
    for attr in &parts[1..] {
        cur = resolve_attr(cur, attr)?;
    }
    Some(cur)
}

fn fmt_err(label: &str, line: usize, msg: &str) -> String {
    format!("Blocked Python code in {label}:{line}: {msg}")
}
