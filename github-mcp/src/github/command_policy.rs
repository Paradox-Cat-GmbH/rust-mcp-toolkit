/// Native CLI arguments are parsed against an explicit action-specific grammar.
/// Unknown flags fail closed: adding a new gh flag cannot silently expand access.
pub(super) fn check_gh_safety(command: &str, args: &[String]) -> Result<(bool, bool), String> {
    let action = args.first().map(String::as_str).unwrap_or("");
    let policy = gh_action_policy(command, action)?;
    let parsed = parse_gh_arguments(args, &policy)?;
    validate_gh_request(command, action, &policy, &parsed)?;
    Ok((policy.write, parsed.body))
}

struct GhActionPolicy {
    write: bool,
    value_flags: &'static [&'static str],
    bool_flags: &'static [&'static str],
    numeric_selector_required: bool,
    release_tag_selector: bool,
}

#[derive(Default)]
struct GhArgumentState {
    number: bool,
    title: bool,
    body: bool,
    explicit_head: bool,
    mutation: bool,
    release_tag: bool,
}

fn gh_action_policy(command: &str, action: &str) -> Result<GhActionPolicy, String> {
    let write = match (command, action) {
        ("issue" | "pr", "list" | "view")
        | ("pr", "diff" | "checks" | "status" | "review-comments") => false,
        ("release", "list" | "view") => false,
        ("issue" | "pr", "create" | "edit") => true,
        _ => return Err("Blocked gh command; supported: issue list/view/create/edit, pr list/view/diff/checks/status/review-comments/create/edit, release list/view (read-only)".into()),
    };
    let numeric_selector_required = matches!(
        (command, action),
        ("issue" | "pr", "view" | "edit") | ("pr", "diff" | "checks" | "review-comments")
    );
    Ok(GhActionPolicy {
        write,
        value_flags: gh_value_flags(command, action),
        bool_flags: gh_bool_flags(command, action),
        numeric_selector_required,
        release_tag_selector: command == "release" && action == "view",
    })
}

fn gh_value_flags(command: &str, action: &str) -> &'static [&'static str] {
    match (command, action) {
        ("issue", "list") => &[
            "--assignee",
            "--author",
            "--label",
            "--limit",
            "--mention",
            "--milestone",
            "--search",
            "--state",
            "--json",
            "--jq",
        ],
        ("pr", "list") => &[
            "--assignee",
            "--author",
            "--base",
            "--head",
            "--label",
            "--limit",
            "--search",
            "--state",
            "--json",
            "--jq",
        ],
        ("release", "list") => &["--limit", "--order", "--json", "--jq"],
        ("issue" | "pr", "view") | ("pr", "status") => &["--json", "--jq"],
        ("release", "view") => &["--json", "--jq"],
        ("pr", "checks") => &["--json", "--jq"],
        ("pr", "review-comments") => &["--jq"],
        ("pr", "diff") => &["--color"],
        ("issue", "create") => &[
            "--title",
            "--body",
            "--assignee",
            "--label",
            "--milestone",
            "--project",
        ],
        ("pr", "create") => &[
            "--title",
            "--body",
            "--base",
            "--head",
            "--assignee",
            "--label",
            "--milestone",
            "--project",
            "--reviewer",
        ],
        ("issue", "edit") => &[
            "--title",
            "--body",
            "--add-assignee",
            "--remove-assignee",
            "--add-label",
            "--remove-label",
            "--milestone",
            "--add-project",
            "--remove-project",
        ],
        ("pr", "edit") => &[
            "--title",
            "--body",
            "--base",
            "--add-assignee",
            "--remove-assignee",
            "--add-label",
            "--remove-label",
            "--milestone",
            "--add-project",
            "--remove-project",
            "--add-reviewer",
            "--remove-reviewer",
        ],
        _ => &[],
    }
}

fn gh_bool_flags(command: &str, action: &str) -> &'static [&'static str] {
    match (command, action) {
        ("issue" | "pr", "view") => &["--comments"],
        ("pr", "list" | "create") => &["--draft"],
        ("release", "list") => &["--exclude-drafts", "--exclude-pre-releases"],
        ("pr", "diff") => &["--name-only", "--patch"],
        ("pr", "checks") => &["--required"],
        ("pr", "status") => &["--conflict-status"],
        _ => &[],
    }
}

fn parse_gh_arguments(args: &[String], policy: &GhActionPolicy) -> Result<GhArgumentState, String> {
    let mut state = GhArgumentState::default();
    let mut index = 1;
    while index < args.len() {
        let arg = &args[index];
        if policy.value_flags.contains(&arg.as_str()) {
            let value = args
                .get(index + 1)
                .ok_or_else(|| format!("Missing value for {arg}"))?;
            if value.contains('\0') {
                return Err("NUL bytes are not allowed".into());
            }
            state.title |= arg == "--title";
            state.body |= arg == "--body";
            if arg == "--head" {
                // gh uses the last value for repeated string flags. An empty
                // final --head re-enables implicit Git pushing/forking.
                state.explicit_head = !value.trim().is_empty();
            }
            state.mutation = true;
            index += 2;
        } else if policy.bool_flags.contains(&arg.as_str()) {
            index += 1;
        } else if is_numeric_selector(arg, &state, policy) {
            state.number = true;
            index += 1;
        } else if policy.release_tag_selector && !state.release_tag {
            validate_release_tag(arg)?;
            state.release_tag = true;
            index += 1;
        } else {
            return Err(format!(
                "Blocked gh argument: {arg}. Use full allowlisted flags as separate arguments, numeric issue/PR selectors, literal release tags, repo for targeting, and attachments only for supported writes."
            ));
        }
    }
    Ok(state)
}

fn is_numeric_selector(arg: &str, state: &GhArgumentState, policy: &GhActionPolicy) -> bool {
    policy.numeric_selector_required
        && !state.number
        && !arg.is_empty()
        && arg.bytes().all(|byte| byte.is_ascii_digit())
        && arg.parse::<u64>().is_ok_and(|number| number > 0)
}

fn validate_gh_request(
    command: &str,
    action: &str,
    policy: &GhActionPolicy,
    parsed: &GhArgumentState,
) -> Result<(), String> {
    if policy.numeric_selector_required && !parsed.number {
        return Err("A positive numeric issue/PR selector is required (URLs and branch selectors are blocked)".into());
    }
    if action == "create" && !(parsed.title && parsed.body) {
        return Err("create requires explicit --title and --body to avoid interactive or implicit local-file input".into());
    }
    if action == "edit" && !parsed.mutation {
        return Err("edit requires an explicit change flag".into());
    }
    if command == "pr" && action == "create" && !parsed.explicit_head {
        return Err("pr create requires a nonempty explicit --head to disable implicit Git pushing/forking; push separately through an authorized Git tool".into());
    }
    Ok(())
}

fn validate_release_tag(tag: &str) -> Result<(), String> {
    if tag.is_empty() {
        return Err("A release tag selector must be nonempty".into());
    }
    if tag.starts_with('-') {
        return Err("Release tag selectors must not begin with '-'".into());
    }
    if tag.contains('\0') {
        return Err("NUL bytes are not allowed".into());
    }
    if tag.starts_with("//")
        || tag
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("www."))
    {
        return Err("release view accepts a literal tag, not a URL selector".into());
    }
    if let Some((scheme, _)) = tag.split_once(':')
        && !scheme.is_empty()
        && scheme.as_bytes()[0].is_ascii_alphabetic()
        && scheme
            .bytes()
            .skip(1)
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'.' | b'-'))
    {
        return Err("release view accepts a literal tag, not a URL selector".into());
    }
    Ok(())
}
