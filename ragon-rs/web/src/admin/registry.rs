//! Wire operations of the unstable Admin REST API. Generators read the same JSON as the
//! dispatcher. A catalogue operation's ID is its policy ID; its input kinds, conditions and
//! availability come from the installed policy. Resource adapters keep their own admission.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use serde::Deserialize;
use serde_json::Value;

use crate::policy::AdminCatalogue;

pub const PREFIX: &str = "/api/admin/v1";
pub const DESCRIPTION: &str = include_str!("../../admin-rest.json");

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Binding {
    Catalogue,
    Resource,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Read,
    Operate,
    Admin,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Representation {
    pub media: String,
    pub schema: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Operation {
    pub id: String,
    pub method: String,
    pub path: String,
    pub binding: Binding,
    pub authority: String,
    pub scope: Option<Scope>,
    pub success: BTreeMap<u16, Representation>,
    #[serde(default)]
    pub parameters: Vec<Value>,
    pub request_body: Option<Value>,
    /// A projected resource must also authorize its underlying catalogue read.
    pub source_action: Option<String>,
}

pub static OPERATIONS: LazyLock<Vec<Operation>> =
    LazyLock::new(|| serde_json::from_str(DESCRIPTION).expect("typed Admin REST registry"));

/// Check the register in both directions. Keep resource adapters out of catalogue dispatch,
/// even if an adapter's operation ID is accidentally reused for a command.
pub fn validate(operations: &[Operation], catalogue: &AdminCatalogue) -> Result<(), String> {
    let mut ids = BTreeSet::new();
    let mut routes = BTreeSet::new();
    let mut actions = BTreeSet::new();
    for op in operations {
        if !ids.insert(&op.id) || !routes.insert((&op.method, &op.path)) {
            return Err(format!("duplicate REST binding: {}", op.id));
        }
        if !matches!(
            op.method.as_str(),
            "GET" | "POST" | "PUT" | "PATCH" | "DELETE"
        ) || !op.path.starts_with('/')
            || op.success.is_empty()
            || op.authority.is_empty()
        {
            return Err(format!("incomplete REST binding: {}", op.id));
        }
        if op.binding == Binding::Resource {
            if catalogue.actions().contains_key(&op.id) || op.scope.is_some() {
                return Err(format!("resource adapter has a catalogue grant: {}", op.id));
            }
            if let Some(action) = &op.source_action {
                let read = catalogue.actions().get(action).is_some_and(|entry| {
                    entry["risk"] == "read" && entry["long"] == false && entry["cuts"] == false
                });
                if !read || op.method != "GET" {
                    return Err(format!("invalid projected resource: {}", op.id));
                }
            }
            continue;
        }
        let Some(entry) = catalogue.actions().get(&op.id) else {
            return Err(format!("unregistered policy action: {}", op.id));
        };
        let suffix = op.path.strip_prefix("/nodes/{nodeId}/").unwrap_or("");
        if suffix.is_empty()
            || suffix.contains(['{', '}'])
            || (entry["noKey"] == true) != op.scope.is_none()
        {
            return Err(format!("invalid catalogue binding: {}", op.id));
        }
        if op.method == "GET"
            && (entry["risk"] != "read"
                || entry["long"] == true
                || entry["cuts"] == true
                || entry.get("inherit").is_some()
                || entry["when"].as_array().into_iter().flatten().any(|rule| {
                    rule.get("risk").is_some() || rule["long"] == true || rule["cuts"] == true
                }))
        {
            return Err(format!(
                "GET may submit a changing or background command: {}",
                op.id
            ));
        }
        actions.insert(&op.id);
    }
    if actions != catalogue.actions().keys().collect() {
        return Err("REST bindings differ from installed Admin actions".into());
    }
    Ok(())
}

/// Resolve the target from the path and the command from a fixed method/template pair.
/// Resource adapters are routed separately because they have distinct authorities.
pub fn catalogue_route<'a>(method: &str, path: &'a str) -> Option<(&'static Operation, &'a str)> {
    let (node, suffix) = path.strip_prefix("/nodes/")?.split_once('/')?;
    if !crate::policy::admin_node_id(node) {
        return None;
    }
    OPERATIONS
        .iter()
        .find(|op| {
            op.binding == Binding::Catalogue
                && op.method == method
                && op.path.strip_prefix("/nodes/{nodeId}/") == Some(suffix)
        })
        .map(|op| (op, node))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::{POLICY_JSON, Policy};

    #[test]
    fn registry_is_bijective_and_every_catalogue_operation_resolves() {
        let policy = Policy::parse(POLICY_JSON).unwrap();
        validate(&OPERATIONS, &policy.admin_actions).unwrap();
        for op in OPERATIONS
            .iter()
            .filter(|op| op.binding == Binding::Catalogue)
        {
            let path = op
                .path
                .replace("{nodeId}", "00000000-0000-0000-0000-000000000001");
            let (matched, node) = catalogue_route(&op.method, &path).unwrap();
            assert_eq!(matched.id, op.id);
            assert_eq!(node, "00000000-0000-0000-0000-000000000001");
        }
        assert!(
            catalogue_route(
                "GET",
                "/nodes/00000000-0000-0000-0000-000000000001/server:stop"
            )
            .is_none()
        );
        assert!(catalogue_route("POST", "/nodes/../server:stop").is_none());
        assert!(
            catalogue_route(
                "POST",
                "/nodes/00000000-0000-0000-0000-000000000001/server%3astop"
            )
            .is_none()
        );
        assert!(catalogue_route("POST", "/assistant/reviews").is_none());
    }
}
