//! Reviewed execution selectors, independent of the bundled API documentation.
use serde::Deserialize;
use std::{collections::BTreeMap, sync::OnceLock};

const VERSION: &str = "10.3.26";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    version: String,
    routes: BTreeMap<String, Option<Vec<String>>>,
    blocked: BTreeMap<String, String>,
}

fn policy() -> &'static Policy {
    static POLICY: OnceLock<Policy> = OnceLock::new();
    POLICY.get_or_init(|| {
        let policy: Policy = serde_json::from_str(include_str!("../catalog/policy.json"))
            .expect("bundled Jira policy JSON");
        assert_eq!(policy.version, VERSION, "bundled Jira policy version");
        policy
    })
}

/// Report the reviewed callability and optional fixed block reason for docs.
pub(crate) fn endpoint_status(path: &str) -> (bool, Option<&'static str>) {
    let policy = policy();
    let blocked_reason = policy.blocked.get(path).map(String::as_str);
    let supported =
        policy.routes.get(path).is_some_and(Option::is_some) && blocked_reason.is_none();
    (supported, blocked_reason)
}

/// Only reviewed GET templates may be rendered in the runtime catalog.
pub(crate) fn catalogued_get(path: &str) -> bool {
    policy().routes.get(path).is_some_and(Option::is_some)
}

/// Documented query examples are descriptive only when the reviewed policy
/// also permits that exact parameter on the exact template.
pub(crate) fn query_allowed(path: &str, name: &str) -> bool {
    policy()
        .routes
        .get(path)
        .and_then(Option::as_ref)
        .is_some_and(|queries| queries.iter().any(|allowed| allowed == name))
}

/// Literal segments outrank placeholders, mirroring Jira's static route
/// precedence. The caller has already rejected encoded/empty/unsafe segments.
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

pub(crate) fn authorize_get(path: &str, query: &BTreeMap<String, String>) -> Result<(), String> {
    let policy = policy();
    let rank = policy
        .routes
        .keys()
        .filter_map(|template| route_rank(template, path))
        .max();
    // The policy map is path-sorted like the former catalog entries. Preserve
    // its first GET at the maximum rank rather than selecting an arbitrary tie.
    let (template, allowed_queries) = policy
        .routes
        .iter()
        .filter(|(_, queries)| queries.is_some())
        .find(|(template, _)| {
            rank.is_some_and(|rank| route_rank(template, path) == Some(rank))
        })
        .ok_or("Read-only policy allows only documented core GET routes; unknown and write-only routes are blocked")?;
    if let Some(reason) = policy.blocked.get(template) {
        return Err(reason.clone());
    }
    let allowed_queries = allowed_queries
        .as_ref()
        .expect("selected GET route has query names");
    if query
        .keys()
        .any(|key| !allowed_queries.iter().any(|name| name == key))
    {
        return Err("Read-only policy rejects undocumented query parameters; use the exact endpoint's catalogued query names".into());
    }
    Ok(())
}
