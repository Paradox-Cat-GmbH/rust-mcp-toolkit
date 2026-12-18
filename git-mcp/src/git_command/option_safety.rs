// Canonical long-option names are stored without `--` so accepted prefixes and
// attached values share one guard.
const ALWAYS_BLOCKED_LONG_OPTIONS: &[&str] = &[
    "force",
    "force-with-lease",
    "force-if-includes",
    "discard-changes",
    "delete",
    "mirror",
    "prune",
    "amend",
    "hard",
    "soft",
    "orphan",
    "branch",
    "ext-diff",
    "external-diff",
    "textconv",
    "filters",
    "open-files-in-pager",
    "output",
    "config",
    "config-env",
];

const HELP_BLOCKED_LONG_OPTIONS: &[&str] = &["web", "html", "info"];
const COMMIT_BLOCKED_LONG_OPTIONS: &[&str] = &["verify"];
const COMMIT_LONG_OPTIONS_WITH_ARGUMENTS: &[&str] = &[
    "author",
    "cleanup",
    "date",
    "file",
    "fixup",
    "message",
    "pathspec-from-file",
    "reedit-message",
    "reuse-message",
    "squash",
    "template",
    "trailer",
];
const ALWAYS_BLOCKED_SHORT_OPTIONS: &[&str] = &["-D", "-d", "-f", "-B", "-c"];
const ALWAYS_BLOCKED_SHORT_OPTION_LETTERS: &[u8] = b"DdfBc";
const GREP_SHORT_OPTIONS_WITH_ARGUMENTS: &[u8] = b"efABCm";

#[derive(Default)]
struct CommitShortOptionScan {
    blocked: bool,
    consumes_next_argument: bool,
}

fn parse_long_option(arg: &str) -> Option<(&str, bool, bool)> {
    let option = arg.strip_prefix("--")?;
    let (name, value) = option
        .split_once('=')
        .map_or((option, false), |(name, _)| (name, true));
    let mut name = name;
    let mut negated = false;
    while let Some(positive_name) = name.strip_prefix("no-") {
        name = positive_name;
        negated = !negated;
    }
    (!name.is_empty()).then_some((name, value, negated))
}

fn command_blocked_long_options(command: &str) -> &'static [&'static str] {
    match command {
        "help" => HELP_BLOCKED_LONG_OPTIONS,
        "commit" => COMMIT_BLOCKED_LONG_OPTIONS,
        _ => &[],
    }
}

fn is_blocked_long_option(command: &str, arg: &str, leased_push: bool) -> bool {
    let Some((name, has_value, negated)) = parse_long_option(arg) else {
        return false;
    };

    // Keep exact status reporting and the distinct safe grep flag available.
    if negated
        || (command == "status" && arg == "--branch")
        || (command == "grep" && name == "text" && !has_value)
    {
        return false;
    }

    let matches_blocked_option = ALWAYS_BLOCKED_LONG_OPTIONS
        .iter()
        .chain(command_blocked_long_options(command))
        .any(|blocked| blocked.starts_with(name));
    if !matches_blocked_option {
        return false;
    }

    // Only the exact lease grammar parsed earlier may use this exception.
    if command == "push" && leased_push && name == "force-with-lease" && has_value {
        return false;
    }

    true
}

fn is_blocked_help_viewer_short_argument(arg: &str) -> bool {
    arg.strip_prefix('-')
        .filter(|short_options| !short_options.starts_with('-'))
        .is_some_and(|short_options| {
            short_options
                .bytes()
                .any(|option| matches!(option, b'w' | b'i'))
        })
}

fn is_blocked_output_or_pager_short_argument(arg: &str) -> bool {
    matches!(arg, "-o" | "-O")
        || (arg.starts_with("-o") && arg.len() > 2)
        || (arg.starts_with("-O") && arg.len() > 2)
}

fn short_option_letters(arg: &str) -> Option<&[u8]> {
    let options = arg.strip_prefix('-')?;
    if options.is_empty() || options.starts_with('-') {
        return None;
    }
    Some(options.as_bytes())
}

fn is_blocked_short_option_letter(option: u8) -> bool {
    ALWAYS_BLOCKED_SHORT_OPTION_LETTERS.contains(&option)
}

fn scan_commit_short_options(arg: &str) -> CommitShortOptionScan {
    let Some(options) = short_option_letters(arg) else {
        return CommitShortOptionScan::default();
    };

    for (position, option) in options.iter().copied().enumerate() {
        if is_blocked_short_option_letter(option) {
            return CommitShortOptionScan {
                blocked: true,
                consumes_next_argument: false,
            };
        }

        match option {
            b'm' | b'F' | b'C' | b'c' | b't' => {
                return CommitShortOptionScan {
                    blocked: false,
                    consumes_next_argument: position + 1 == options.len(),
                };
            }
            // `-S` has an optional attached key ID. Once encountered, any
            // remaining cluster characters belong to that value, not flags.
            b'S' => return CommitShortOptionScan::default(),
            _ => {}
        }
    }

    CommitShortOptionScan::default()
}

fn noncanonical_commit_value_option(arg: &str) -> Option<&'static str> {
    let option = arg.strip_prefix("--")?;
    let name = option.split_once('=').map_or(option, |(name, _)| name);
    if name.is_empty() {
        return None;
    }

    COMMIT_LONG_OPTIONS_WITH_ARGUMENTS
        .iter()
        .find(|canonical| name != **canonical && canonical.starts_with(name))
        .copied()
}

fn commit_long_option_consumes_next_argument(arg: &str) -> bool {
    let Some(option) = arg.strip_prefix("--") else {
        return false;
    };
    let (name, has_value) = option
        .split_once('=')
        .map_or((option, false), |(name, _)| (name, true));
    !has_value && COMMIT_LONG_OPTIONS_WITH_ARGUMENTS.contains(&name)
}

fn commit_option_consumes_next_argument(arg: &str) -> bool {
    scan_commit_short_options(arg).consumes_next_argument
        || commit_long_option_consumes_next_argument(arg)
}

fn is_blocked_short_option(command: &str, arg: &str, branch_delete: bool) -> bool {
    // The branch grammar validates the single `switch -c` creation flag and
    // the exact `branch -d <local-branch>` write-mode form before this global
    // gate.
    if (command == "switch" && arg == "-c") || (command == "branch" && branch_delete && arg == "-d")
    {
        return false;
    }
    if ALWAYS_BLOCKED_SHORT_OPTIONS.contains(&arg) {
        return true;
    }

    match command {
        "add" => short_option_letters(arg)
            .is_some_and(|options| options.iter().copied().any(is_blocked_short_option_letter)),
        "commit" => scan_commit_short_options(arg).blocked,
        _ => false,
    }
}

fn grep_pager_argument(args: &[String]) -> Option<&str> {
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if arg == "--" {
            break;
        }

        let Some(options) = arg.strip_prefix('-') else {
            index += 1;
            continue;
        };
        if options.is_empty() || options.starts_with('-') {
            index += 1;
            continue;
        }

        let mut consumes_next_argument = false;
        for (position, option) in options.bytes().enumerate() {
            if option == b'O' {
                return Some(arg);
            }
            if GREP_SHORT_OPTIONS_WITH_ARGUMENTS.contains(&option) {
                consumes_next_argument = position + 1 == options.len();
                break;
            }
        }
        index += if consumes_next_argument { 2 } else { 1 };
    }
    None
}

pub(super) fn validate_global_git_args(
    command: &str,
    args: &[String],
    leased_push: bool,
    branch_delete: bool,
) -> Result<(), String> {
    let mut index = 0;
    let mut options_ended = false;
    while let Some(arg) = args.get(index) {
        if arg == "--" {
            options_ended = true;
            index += 1;
            continue;
        }

        if !options_ended
            && command == "commit"
            && let Some(canonical) = noncanonical_commit_value_option(arg)
        {
            return Err(format!(
                "Blocked noncanonical commit value-taking option: {arg}; use canonical --{canonical}"
            ));
        }

        let blocked_short_option = if options_ended {
            ALWAYS_BLOCKED_SHORT_OPTIONS.contains(&arg.as_str())
        } else {
            is_blocked_short_option(command, arg, branch_delete)
        };
        if blocked_short_option
            || is_blocked_output_or_pager_short_argument(arg)
            || is_blocked_long_option(command, arg, leased_push)
            || (command == "help" && is_blocked_help_viewer_short_argument(arg))
        {
            return Err(format!("Blocked dangerous git argument: {}", arg));
        }

        index +=
            if !options_ended && command == "commit" && commit_option_consumes_next_argument(arg) {
                2
            } else {
                1
            };
    }

    if command == "grep"
        && let Some(arg) = grep_pager_argument(args)
    {
        return Err(format!("Blocked dangerous git argument: {}", arg));
    }
    Ok(())
}
