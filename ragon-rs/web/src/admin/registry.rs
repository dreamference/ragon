//! Wire operations of the unstable Admin REST API. Generators read the same JSON as the
//! dispatcher. A catalogue operation's ID is its policy ID; its input kinds, conditions and
//! availability come from the installed policy. Resource adapters keep their own admission.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};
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

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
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
    pub security: Option<Vec<Value>>,
    /// A projected resource must also authorize its underlying catalogue read.
    pub source_action: Option<String>,
    /// Stable resource selector used in the explicit confirmation. Absent for a node-wide action.
    pub target_field: Option<String>,
    /// Destructive even when the catalogue classifies the action below danger.
    #[serde(default)]
    pub destructive: bool,
}

pub static OPERATIONS: LazyLock<Vec<Operation>> = LazyLock::new(|| {
    let ops: Vec<Operation> = serde_json::from_str(DESCRIPTION).expect("typed Admin REST registry");
    validate(&ops, &crate::policy::Policy::embedded().admin_actions).expect("complete Admin REST bindings");
    ops
});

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
            || (entry["noKey"] == true && op.scope.is_some())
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
        if op
            .target_field
            .as_ref()
            .is_some_and(|field| entry["inputs"].get(field).is_none())
        {
            return Err(format!(
                "confirmation target is not a policy input: {}",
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

/// Captures in fixed resource adapters. Node IDs use the same grammar as the policy.
#[derive(Default)]
pub struct Parameters<'a> {
    pub node: Option<&'a str>,
    pub id: Option<&'a str>,
    pub list: Option<&'a str>,
}

pub fn resource_route<'a>(
    method: &str,
    path: &'a str,
) -> Option<(&'static Operation, Parameters<'a>)> {
    OPERATIONS
        .iter()
        .filter(|op| op.binding == Binding::Resource && op.method == method)
        .find_map(|op| {
            let mut captured = Parameters::default();
            let mut given = path.split('/');
            for part in op.path.split('/') {
                let raw = given.next()?;
                if !part.starts_with('{') {
                    if part != raw {
                        return None;
                    }
                    continue;
                }
                let (field, suffix) = part.strip_prefix('{')?.split_once('}')?;
                let value = raw.strip_suffix(suffix)?;
                if value.is_empty()
                    || value.len() > 256
                    || matches!(value, "." | "..")
                    // `~1` and `~2` stand for the key names `.` and `..`, which a browser folds out of a path.
                    || !((field == "id" && matches!(value, "~1" | "~2"))
                        || value
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.')))
                {
                    return None;
                }
                match field {
                    "nodeId" if crate::policy::admin_node_id(value) => captured.node = Some(value),
                    "id" => captured.id = Some(value),
                    "list" => captured.list = Some(value),
                    _ => return None,
                }
            }
            given.next().is_none().then_some((op, captured))
        })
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

    const NODE: &str = "00000000-0000-0000-0000-000000000001";

    fn mini() -> AdminCatalogue {
        AdminCatalogue::parse(Some(&serde_json::json!({
            "actions": {
                "look": {"risk": "read", "long": false, "cuts": false, "root": "none", "inputs": {"what": "text:20"}},
                "go": {"risk": "change", "root": "none", "inputs": {"what": "text:20"}}
            },
            "pickLists": {}, "messages": {}, "noPage": {}
        })))
        .unwrap()
    }

    fn op(id: &str, method: &str, path: &str, binding: &str) -> Value {
        serde_json::json!({
            "id": id, "method": method, "path": path, "binding": binding,
            "authority": "admin",
            "success": {"200": {"media": "application/json", "schema": "S"}}
        })
    }

    fn check(ops: Vec<Value>) -> Result<(), String> {
        let ops: Vec<Operation> = ops.into_iter().map(|o| serde_json::from_value(o).unwrap()).collect();
        validate(&ops, &mini())
    }

    fn good() -> Vec<Value> {
        vec![
            op("look", "GET", "/nodes/{nodeId}/look", "catalogue"),
            op("go", "POST", "/nodes/{nodeId}/go", "catalogue"),
        ]
    }

    fn with(mut ops: Vec<Value>, index: usize, key: &str, value: Value) -> Vec<Value> {
        ops[index][key] = value;
        ops
    }

    #[test]
    fn validate_accepts_a_complete_register_and_names_what_is_missing() {
        check(good()).unwrap();
        let err = check(vec![good().remove(0)]).unwrap_err();
        assert!(err.contains("differ from installed Admin actions"), "{err}");
        let err = check(vec![op("nope", "POST", "/nodes/{nodeId}/nope", "catalogue")]).unwrap_err();
        assert!(err.contains("unregistered policy action: nope"), "{err}");
    }

    #[test]
    fn validate_refuses_duplicates_and_incomplete_bindings() {
        let mut dup_id = good();
        dup_id.push(op("go", "POST", "/nodes/{nodeId}/other", "catalogue"));
        assert!(check(dup_id).unwrap_err().contains("duplicate REST binding: go"));
        let mut dup_route = good();
        dup_route.push(op("extra", "POST", "/nodes/{nodeId}/go", "resource"));
        assert!(check(dup_route).unwrap_err().contains("duplicate REST binding: extra"));
        for (key, value) in [
            ("method", serde_json::json!("TRACE")),
            ("path", serde_json::json!("nodes/{nodeId}/go")),
            ("success", serde_json::json!({})),
            ("authority", serde_json::json!("")),
        ] {
            let err = check(with(good(), 1, key, value.clone())).unwrap_err();
            assert!(err.contains("incomplete REST binding: go"), "{key}: {err}");
        }
    }

    #[test]
    fn validate_refuses_bad_catalogue_bindings() {
        for path in ["/nodes/{nodeId}/", "/elsewhere/go", "/nodes/{nodeId}/{x}/go"] {
            let err = check(with(good(), 1, "path", serde_json::json!(path))).unwrap_err();
            assert!(err.contains("invalid catalogue binding: go"), "{path}: {err}");
        }
        // A GET may only carry a plain read; a changing action must not be reachable by GET.
        let err = check(with(good(), 1, "method", serde_json::json!("GET"))).unwrap_err();
        assert!(err.contains("GET may submit a changing or background command: go"), "{err}");
        // The confirmation target must be one of the action's policy inputs.
        let ok = with(good(), 1, "targetField", serde_json::json!("what"));
        check(ok).unwrap();
        let err = check(with(good(), 1, "targetField", serde_json::json!("ghost"))).unwrap_err();
        assert!(err.contains("confirmation target is not a policy input: go"), "{err}");
    }

    #[test]
    fn validate_keeps_resource_adapters_out_of_the_catalogue() {
        let mut ops = good();
        ops.push(op("things", "GET", "/things", "resource"));
        check(ops.clone()).unwrap();
        // A resource must not reuse a catalogue action's ID, nor carry a scope.
        let mut shadow = good();
        shadow[0]["binding"] = serde_json::json!("resource");
        shadow[0]["path"] = serde_json::json!("/look");
        assert!(check(shadow).unwrap_err().contains("resource adapter has a catalogue grant: look"));
        let mut scoped = ops.clone();
        scoped[2]["scope"] = serde_json::json!("read");
        assert!(check(scoped).unwrap_err().contains("resource adapter has a catalogue grant: things"));
        // A projected resource needs a plain read source and GET.
        let mut projected = ops.clone();
        projected[2]["sourceAction"] = serde_json::json!("look");
        check(projected.clone()).unwrap();
        projected[2]["method"] = serde_json::json!("PUT");
        assert!(check(projected).unwrap_err().contains("invalid projected resource: things"));
        for source in ["go", "missing"] {
            let mut bad = ops.clone();
            bad[2]["sourceAction"] = serde_json::json!(source);
            assert!(check(bad).unwrap_err().contains("invalid projected resource: things"), "{source}");
        }
    }

    #[test]
    fn resource_route_captures_ids_and_refuses_hostile_segments() {
        let path = format!("/nodes/{NODE}/choices/models");
        let (found, got) = resource_route("GET", &path).unwrap();
        assert_eq!(found.id, "choices");
        assert_eq!((got.node, got.list), (Some(NODE), Some("models")));
        assert!(resource_route("GET", "/nodes").is_some());
        // Wrong verb, a missing, extra or hostile segment, a node that is no UUID.
        assert!(resource_route("DELETE", "/nodes").is_none());
        for path in [
            format!("/nodes/{NODE}/choices/"),
            format!("/nodes/{NODE}/choices/.."),
            format!("/nodes/{NODE}/choices/."),
            format!("/nodes/{NODE}/choices/a%2Fb"),
            format!("/nodes/{NODE}/choices/a b"),
            format!("/nodes/{NODE}/choices/{}", "x".repeat(257)),
            format!("/nodes/{NODE}/choices/models/extra"),
            format!("/nodes/{NODE}/choices"),
            "/nodes/not-a-uuid/choices/models".to_string(),
            "/choices/models".to_string(),
        ] {
            assert!(resource_route("GET", &path).is_none(), "{path}");
        }
        // A key of only one or two dots travels as `~1` / `~2` on an id; no other field takes the escape.
        assert_eq!(resource_route("DELETE", "/account/keys/~1").unwrap().1.id, Some("~1"));
        assert_eq!(resource_route("DELETE", "/account/keys/~2").unwrap().1.id, Some("~2"));
        assert!(resource_route("DELETE", "/account/keys/~3").is_none());
        assert!(resource_route("GET", &format!("/nodes/{NODE}/choices/~1")).is_none());
        let longest = format!("/nodes/{NODE}/choices/{}", "x".repeat(256));
        assert!(resource_route("GET", &longest).is_some());
    }
}
