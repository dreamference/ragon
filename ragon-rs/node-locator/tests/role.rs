//! T1 (`specs/DREAMFERENCE_RAGON_BRIDGES_ON_PRIMARY.md` §8): the Rust and Python role readers run
//! on the same `role_cases.json` files (`tests/test_node.py` runs the Python side).

use ragon_node_locator::NodeRole;
use ragon_node_locator::{node_role, parse_node_role};

const CASES_JSON: &str = include_str!("../role_cases.json");

struct Case {
    name: &'static str,
    content: Option<&'static str>,
    expected: NodeRole,
}

#[test]
fn rust_role_reader_matches_shared_cases() {
    let cases = [
        Case {
            name: "missing",
            content: None,
            expected: NodeRole::Single,
        },
        Case {
            name: "advertise_only",
            content: Some("{\n  \"advertise\": true,\n  \"web\": true\n}\n"),
            expected: NodeRole::Single,
        },
        Case {
            name: "auth_primary",
            content: Some("{\n  \"advertise\": true,\n  \"auth\": \"primary\"\n}\n"),
            expected: NodeRole::Primary,
        },
        Case {
            name: "pinned_secondary",
            content: Some(
                "{\n  \"advertise\": true,\n  \"primary\": \"7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001\"\n}\n",
            ),
            expected: NodeRole::Secondary {
                primary_id: "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001".to_string(),
            },
        },
        Case {
            name: "malformed",
            content: Some("{\"auth\": \"primary\""),
            expected: NodeRole::Single,
        },
        Case {
            name: "both_keys_pin_wins",
            content: Some(
                "{\n  \"auth\": \"primary\",\n  \"primary\": \"0f6c2a9e-1b3d-4c5e-8f70-9a1b2c3d4e5f\"\n}\n",
            ),
            expected: NodeRole::Secondary {
                primary_id: "0f6c2a9e-1b3d-4c5e-8f70-9a1b2c3d4e5f".to_string(),
            },
        },
        Case {
            name: "non_string_and_nested",
            content: Some(
                "{\n  \"extra\": [1, {\"auth\": \"primary\"}],\n  \"primary\": null,\n  \"auth\": true\n}\n",
            ),
            expected: NodeRole::Single,
        },
        Case {
            name: "unpaired_surrogate",
            content: Some(
                "{\n  \"extra\": \"\\ud800\",\n  \"primary\": \"7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001\"\n}\n",
            ),
            expected: NodeRole::Single,
        },
        Case {
            name: "overwritten_value_too_deep",
            content: Some(concat!(
                "{\"auth\":\"primary\",\"extra\":{\"x\":",
                "[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[0]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]",
                ",\"x\":1}}",
            )),
            expected: NodeRole::Single,
        },
    ];
    for case in &cases {
        assert!(
            CASES_JSON.contains(&format!("\"name\": \"{}\"", case.name)),
            "case {} missing from role_cases.json",
            case.name
        );
        let home = std::env::temp_dir()
            .join(format!("ragon-role-case-{}-{}", std::process::id(), case.name));
        let _ = std::fs::remove_dir_all(&home);
        if let Some(content) = case.content {
            let escaped: String = content
                .chars()
                .flat_map(|c| match c {
                    '\\' => vec!['\\', '\\'],
                    '"' => vec!['\\', '"'],
                    '\n' => vec!['\\', 'n'],
                    other => vec![other],
                })
                .collect();
            assert!(
                CASES_JSON.contains(&format!("\"content\": \"{escaped}\"")),
                "content mismatch in role_cases.json for {}",
                case.name
            );
            let file = home.join(".config/dreamference/node-advertise.json");
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, content).unwrap();
            if case.name == "overwritten_value_too_deep" {
                assert_eq!(parse_node_role(content), None, "{}", case.name);
            }
        }
        assert_eq!(node_role(&home), case.expected, "{}", case.name);
        let _ = std::fs::remove_dir_all(&home);
    }
}

#[test]
fn rust_role_reader_rejects_shared_invalid_utf8() {
    let encoded = CASES_JSON.split_once("\"content_hex\": \"").unwrap().1;
    let encoded = encoded.split_once('"').unwrap().0;
    let bytes: Vec<u8> = (0..encoded.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&encoded[index..index + 2], 16).unwrap())
        .collect();
    let home = std::env::temp_dir().join(format!(
        "ragon-role-case-{}-invalid-utf8",
        std::process::id()
    ));
    let file = home.join(".config/dreamference/node-advertise.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, bytes).unwrap();
    assert_eq!(node_role(&home), NodeRole::Single);
    std::fs::remove_dir_all(&home).unwrap();
}
