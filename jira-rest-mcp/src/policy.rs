//! Small safety denylist applied to OpenAPI-derived GET routes.
use std::collections::BTreeMap;

pub(crate) type Routes = BTreeMap<String, Option<Vec<String>>>;

pub(crate) fn safe_template(path: &str) -> bool {
    path.len() <= 2048
        && path.starts_with("/rest/")
        && path.split('/').skip(1).all(|part| {
            if let Some(name) = part.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
                return !name.is_empty() && !name.contains(['{', '}']);
            }
            !part.is_empty()
                && part != "."
                && part != ".."
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
}

pub(crate) fn endpoint_status(path: &str) -> (bool, Option<&'static str>) {
    let reason = match path {
        "/rest/api/2/email-templates" => {
            Some("This GET creates a ZIP file on the Jira server; blocked by the read-only policy.")
        }
        "/rest/api/2/screens" => Some(
            "Upstream GET description/responses describe adding a field; ambiguous remote mutation is blocked.",
        ),
        // This documented endpoint reports reindex status rather than starting one.
        "/rest/api/2/reindex" => None,
        _ => {
            let segment = path.rsplit('/').find(|s| !s.starts_with('{')).unwrap_or("");
            const ACTIONS: &[&str] = &[
                "apply", "revert", "approve", "cancel", "retry", "start", "stop", "offline",
                "delete", "create", "update", "set", "add", "remove", "reset", "reindex",
            ];
            ACTIONS
                .iter()
                .any(|action| {
                    segment.strip_prefix(action).is_some_and(|suffix| {
                        suffix.is_empty()
                            || suffix.starts_with(['-', '_'])
                            || suffix.as_bytes()[0].is_ascii_uppercase()
                    })
                })
                .then_some("Potential mutation action is blocked by the read-only policy.")
        }
    };
    (reason.is_none(), reason)
}

fn route_rank(template: &str, path: &str) -> Option<usize> {
    let template: Vec<_> = template.split('/').collect();
    let path: Vec<_> = path.split('/').collect();
    if template.len() != path.len() {
        return None;
    }
    let mut literals = 0;
    for (expected, actual) in template.into_iter().zip(path) {
        if expected.starts_with('{') && expected.ends_with('}') {
            continue;
        }
        if expected != actual {
            return None;
        }
        literals += 1;
    }
    Some(literals)
}

pub(crate) fn authorize_get(
    routes: &Routes,
    path: &str,
    query: &BTreeMap<String, String>,
) -> Result<(), String> {
    let rank = routes
        .keys()
        .filter_map(|template| route_rank(template, path))
        .max();
    let (template, allowed) = routes.iter().filter(|(_, queries)| queries.is_some()).find(|(template, _)| {
        rank.is_some_and(|rank| route_rank(template, path) == Some(rank))
    }).ok_or("Read-only policy allows only documented GET routes; unknown and write-only routes are blocked")?;
    if let Some(reason) = endpoint_status(template).1 {
        return Err(reason.into());
    }
    if let Some(reason) = endpoint_status(path).1 {
        return Err(reason.into());
    }
    if query
        .keys()
        .any(|key| !allowed.as_ref().expect("selected GET").contains(key))
    {
        return Err("Read-only policy rejects undocumented query parameters; use the exact endpoint's catalogued query names".into());
    }
    Ok(())
}
