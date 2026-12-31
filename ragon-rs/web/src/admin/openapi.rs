//! Offline OpenAPI description generated from the same register and input catalogue as dispatch.
use super::registry::{Binding, OPERATIONS, Operation, PREFIX};
use crate::policy::AdminCatalogue;
use serde_json::{Map, Value, json};

fn schema_ref(name: &str) -> Value {
    json!({"$ref":format!("#/components/schemas/{name}")})
}

fn schema(kind: &str) -> Value {
    if let Some(inner) = kind.strip_prefix("list:") {
        return json!({"type":"array","minItems":1,"maxItems":64,"uniqueItems":true,"items":schema(inner)});
    }
    if let Some(values) = kind.strip_prefix("one:") {
        return json!({"type":"string","enum":values.split('|').collect::<Vec<_>>()});
    }
    if let Some((min, max)) = kind.strip_prefix("int:").and_then(|s| s.split_once("..")) {
        return json!({"type":"integer","minimum":min.parse::<i64>().expect("validated bound"),"maximum":max.parse::<i64>().expect("validated bound")});
    }
    if let Some((media, limit)) = kind.strip_prefix("upload:").and_then(|s| s.split_once(':')) {
        return json!({"type":"object","additionalProperties":false,"required":["name","size","type","data"],
            "properties":{"name":{"type":"string"},"size":{"type":"integer","minimum":0,"maximum":limit.parse::<usize>().expect("validated size")},
                "type":{"const":media},"data":{"type":"string","contentEncoding":"base64","writeOnly":true}}});
    }
    match kind {
        "bool" => json!({"type":"boolean","default":false}),
        "port" => json!({"type":"integer","minimum":1024,"maximum":65535}),
        "secret" => json!({"type":"string","writeOnly":true}),
        "settings" | "inputs" => json!({"type":"object","x-ragon-kind":kind}),
        _ => json!({"type":"string","x-ragon-kind":kind}),
    }
}

fn parameter(name: &str, location: &str, required: bool, schema: Value) -> Value {
    json!({"name":name,"in":location,"required":required,"schema":schema})
}

fn operation(op: &Operation, catalogue: &AdminCatalogue) -> Value {
    let mut parameters = Vec::new();
    for segment in op.path.split('{').skip(1) {
        let (name, _) = segment.split_once('}').expect("registry path parameter");
        let shape = if name == "nodeId" {
            json!({"type":"string","format":"uuid"})
        } else {
            json!({"type":"string"})
        };
        parameters.push(parameter(name, "path", true, shape));
    }
    parameters.extend(op.parameters.iter().cloned());
    let mut responses = json!({"default":{"$ref":"#/components/responses/Failure"},
        "404":{"$ref":"#/components/responses/Hidden"}, "429":{"$ref":"#/components/responses/Limited"}});
    for (status, representation) in &op.success {
        responses[status.to_string()] = json!({"description":"Success","content":{
            representation.media.as_str():{"schema":schema_ref(&representation.schema)}
        }});
    }
    let mut item = json!({"operationId":op.id,"summary":op.id,"responses":responses,
        "x-ragon-guard":op.authority,"security":op.security.clone().unwrap_or_else(||vec![json!({"adminBearer":[]}),json!({"ownerCookie":[]})])});
    if let Some(action) = &op.source_action {
        item["x-ragon-source-action"] = json!(action);
    }
    if op.binding == Binding::Catalogue {
        let entry = &catalogue.actions()[&op.id];
        item["x-ragon-action"] = json!(op.id);
        item["x-ragon-root"] = entry["root"].clone();
        item["x-ragon-cuts"] = entry["cuts"].clone();
        item["x-ragon-network"] = entry["network"].clone();
        item["x-ragon-key-scope"] = json!(op.scope);
        let mut properties = Map::new();
        let mut required = Vec::new();
        for (name, spec) in entry["inputs"].as_object().expect("catalogue inputs") {
            let (field, mandatory) = match spec.as_str() {
                Some(raw) => (
                    schema(raw.trim_end_matches('?')),
                    !raw.ends_with('?') && raw != "bool",
                ),
                None => (json!({"type":"string","enum":spec}), true),
            };
            // A saved group's or person's limits are cleared with null and a group's members with an empty list.
            let mut field = field;
            if crate::policy::clears_field(&op.id, name, &Value::Null) {
                field["type"] = json!([field["type"], "null"]);
            } else if crate::policy::clears_field(&op.id, name, &json!([])) {
                field["minItems"] = json!(0);
            }
            let mandatory = mandatory || (op.id == "admin.key.mint" && name == "scope");
            if op.method == "GET" {
                parameters.push(parameter(name, "query", mandatory, field));
            } else {
                properties.insert(name.clone(), field);
                if mandatory {
                    required.push(name.as_str());
                }
            }
        }
        if op.method == "GET" {
            parameters.push(parameter("Admin-Review", "header", false, json!({"type":"string","writeOnly":true})));
        } else {
            parameters.push(parameter(
                "Idempotency-Key",
                "header",
                true,
                json!({"type":"string","format":"uuid"}),
            ));
            for header in ["Admin-Step-Up", "Admin-Review"] {
                parameters.push(parameter(
                    header,
                    "header",
                    false,
                    json!({"type":"string","writeOnly":true}),
                ));
            }
            let mut confirmation = schema_ref("Confirmation");
            confirmation["description"] = json!(match (&*op.id, op.target_field.as_deref()) {
                ("fleet.run", _) => "Destructive fleet execution requires a target snapshot and is currently unavailable.".to_owned(),
                (_, Some(field)) => format!("Set action to the operation ID, nodeId to the path node ID, and target to the non-empty string input `{field}`. When that input is absent, use the path node ID. A collection cannot be confirmed as a single target."),
                _ => "Set action to the operation ID and both nodeId and target to the path node ID.".to_owned(),
            });
            properties.insert("confirm".into(), confirmation);
            properties.insert("confirmPhrase".into(), json!({"type":"string","writeOnly":true,"description":"Typed phrase for a server-issued review."}));
            if entry["risk"] == "danger" || op.destructive {
                required.push("confirm");
            }
            let mut input =
                json!({"type":"object","properties":properties,"additionalProperties":false});
            if !required.is_empty() {
                input["required"] = json!(required);
            }
            item["requestBody"] =
                json!({"required":true,"content":{"application/json":{"schema":input}}});
        }
    } else if let Some(body) = &op.request_body {
        item["requestBody"] = body.clone();
    }
    if !parameters.is_empty() {
        item["parameters"] = json!(parameters);
    }
    item
}

/// Build the installed contract without reading node state or contacting a service.
pub fn document(catalogue: &AdminCatalogue) -> Value {
    let components: Value = serde_json::from_str(include_str!("../../admin-rest-types.json"))
        .expect("REST schema components");
    let mut paths = json!({});
    for op in OPERATIONS.iter() {
        paths[&op.path][op.method.to_ascii_lowercase()] = operation(op, catalogue);
    }
    json!({"openapi":"3.1.0","info":{"title":"Ragon Admin REST API","version":"0.9.11",
        "description":"Unstable until after 1.0. Availability and authorization are checked on the target node."},
        "servers":[{"url":PREFIX}],"paths":paths,"components":components})
}

/// Shared bytes for the HTTP route and offline reference generator.
pub fn description() -> &'static str {
    static DESCRIPTION: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        let doc = document(&crate::policy::Policy::embedded().admin_actions);
        format!("{doc}\n")
    });
    &DESCRIPTION
}

#[cfg(test)]
mod schema_tests {
    use super::*;

    #[test]
    fn scalar_kinds_map_to_json_schema() {
        assert_eq!(schema("bool"), json!({"type":"boolean","default":false}));
        assert_eq!(schema("port"), json!({"type":"integer","minimum":1024,"maximum":65535}));
        assert_eq!(schema("secret"), json!({"type":"string","writeOnly":true}));
        assert_eq!(schema("settings")["x-ragon-kind"], "settings");
        assert_eq!(schema("inputs")["type"], "object");
        // An unknown kind stays a string and keeps its name for readers.
        assert_eq!(schema("node-name"), json!({"type":"string","x-ragon-kind":"node-name"}));
    }

    #[test]
    fn composite_kinds_nest() {
        assert_eq!(schema("one:a|b|c"), json!({"type":"string","enum":["a","b","c"]}));
        assert_eq!(schema("int:1..9"), json!({"type":"integer","minimum":1,"maximum":9}));
        assert_eq!(schema("int:-5..5")["minimum"], -5);
        let list = schema("list:one:x|y");
        assert_eq!(list["type"], "array");
        assert_eq!(list["maxItems"], 64);
        assert_eq!(list["uniqueItems"], true);
        assert_eq!(list["items"]["enum"], json!(["x", "y"]));
        let upload = schema("upload:image/png:1024");
        assert_eq!(upload["properties"]["size"]["maximum"], 1024);
        assert_eq!(upload["properties"]["type"]["const"], "image/png");
        assert_eq!(upload["properties"]["data"]["writeOnly"], true);
        assert_eq!(upload["additionalProperties"], false);
    }

    #[test]
    fn group_and_person_limits_take_the_values_that_clear() {
        let doc = document(&crate::policy::Policy::embedded().admin_actions);
        let fields = |path: &str| doc["paths"][path]["post"]["requestBody"]["content"]["application/json"]["schema"]["properties"].clone();
        let group = fields("/nodes/{nodeId}/account-groups:set");
        assert_eq!(group["members"]["minItems"], 0);
        assert_eq!(group["sessions"]["type"], json!(["integer", "null"]));
        assert_eq!(group["tokensPerDay"]["type"], json!(["integer", "null"]));
        assert_eq!(group["group"]["type"], "string");
        let person = fields("/nodes/{nodeId}/accounts:limits");
        assert_eq!(person["sessions"]["type"], json!(["integer", "null"]));
        assert_eq!(person["tokensPerDay"]["type"], json!(["integer", "null"]));
        assert_eq!(person["name"]["type"], "string");
    }

    #[test]
    fn a_malformed_range_is_not_an_integer_schema() {
        // No `..`: falls through to the string default instead of panicking.
        assert_eq!(schema("int:7")["type"], "string");
    }
}
