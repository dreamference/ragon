//! Row 148: the markup `ragon web` renders for `/pair` and `/devices` holds every element the
//! page scripts (`static/pair.js`, `static/devices.js`) look up, and every form they submit.
//!
//! The scripts' own unit tests (desktop/ui) run them against hand-written DOM objects, so an id
//! renamed in the Rust renderer stays green there. Here the ids and selectors are read out of the
//! shipped script text and looked for in the shipped renderer's output.

use ragon_web_server::assets;
use ragon_web_server::auth::{Device, DeviceKind, Scope};
use ragon_web_server::devices;

const PAIR_JS: &str = assets::PAIR_JS;
const DEVICES_JS: &str = assets::DEVICES_JS;

/// Ids the script reads with `$("id")`, apart from the translation block the shell adds.
fn ids(script: &str) -> Vec<String> {
    let mut found = Vec::new();
    for part in script.split("$(\"").skip(1) {
        if let Some(end) = part.find('"') {
            found.push(part[..end].to_string());
        }
    }
    found.sort();
    found.dedup();
    found
}

fn device() -> Device {
    Device {
        id: "d1".into(),
        name: "phone".into(),
        token_sha256: "x".repeat(64),
        created: 1,
        last_used: 1,
        kind: DeviceKind::Browser,
        scope: Scope::Control,
    }
}

#[test]
fn the_pair_page_has_every_element_pair_js_looks_up() {
    let ids = ids(PAIR_JS);
    assert!(ids.contains(&"message".to_string()) && ids.contains(&"code".to_string()), "{ids:?}");
    for page in [assets::pair_html(None), assets::pair_html(Some("Wrong code"))] {
        for id in &ids {
            assert!(page.contains(&format!("id=\"{id}\"")), "pair page lacks id {id}");
        }
        assert!(page.contains("action=\"/pair\""), "pair.js submits form[action=\"/pair\"]");
        assert!(page.contains("<h1"));
        assert!(page.contains("type=\"submit\""));
        assert!(page.contains("/pair.js"), "the page loads its script");
    }
}

#[test]
fn the_devices_page_has_every_element_devices_js_looks_up() {
    let ids = ids(DEVICES_JS);
    assert!(ids.contains(&"devices-message".to_string()), "{ids:?}");
    let devs = [device()];
    for notice in [None, Some("Revoked")] {
        let page = devices::owner_page(&devs, &[], None, notice, 100);
        for id in &ids {
            assert!(page.contains(&format!("id=\"{id}\"")), "devices page lacks id {id}");
        }
        assert!(page.contains("<main"), "devices.js swaps the <main> element");
        assert!(page.contains("action=\"/devices/revoke\""));
        assert!(page.contains("name=\"device\""), "devices.js reads input[name]");
        assert!(page.contains("/devices.js"), "the page loads its script");
    }
}
