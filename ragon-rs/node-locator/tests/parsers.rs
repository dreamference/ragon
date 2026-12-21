//! The text readers of the node locator: the node file, NetBird's status, nmcli and iw output, a
//! node id's short form. Error paths and odd input; the round trip is in `fuzz.rs`.

use ragon_node_locator::*;
use std::ffi::OsString;
use std::time::Duration;

const ID: &str = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001";

#[test]
fn an_ipv6_address_goes_into_a_url_in_brackets_once() {
    assert_eq!(url_host("fd00::1"), "[fd00::1]");
    assert_eq!(url_host("[fd00::1]"), "[fd00::1]");
    assert_eq!(url_host("192.168.1.5"), "192.168.1.5");
    assert_eq!(url_host("node.local"), "node.local");
}

#[test]
fn the_node_file_needs_a_flat_object_with_an_address() {
    for text in [
        "",
        "[]",
        "{",
        "{\"address\":\"a\"",
        "{\"address\":\"a\"} x",
        "{\"address\":{\"x\":1}}",
        "{\"address\":[\"a\"]}",
        "{\"address\":\"  \"}",
        "{\"name\":\"n\"}",
        "{address:\"a\"}",
        "{\"address\" \"a\"}",
        "{\"address\":\"\\ud800\"}",
        "{\"address\":\"\\ud800\\u0041\"}",
        "{\"address\":\"\\u12g4\"}",
    ] {
        assert_eq!(Node::parse(text), None, "{text:?}");
    }
}

#[test]
fn ports_out_of_range_zero_or_not_numbers_fall_back() {
    let node = Node::parse(
        "{\"address\":\"a\",\"model_port\":70000,\"web_port\":0,\"search_port\":\"x\"}",
    )
    .unwrap();
    assert_eq!(node.model_port, DEFAULT_MODEL_PORT);
    assert_eq!(node.web_port, None);
    assert_eq!(node.search_port, None);
    let node = Node::parse("{\"address\":\"a\",\"model_port\":\"8123\",\"web_port\":-1}").unwrap();
    assert_eq!(node.model_port, 8123);
    assert_eq!(node.web_port, None);
    assert_eq!(node.web_url(), None);
}

#[test]
fn a_repeated_key_takes_the_last_value_and_null_is_empty() {
    let node = Node::parse("{\"address\":\"a\",\"address\":\"b\",\"name\":null,\"version\":\"1\"}")
        .unwrap();
    assert_eq!(node.address, "b");
    assert_eq!(node.name, "");
    assert_eq!(node.version, "1");
}

#[test]
fn escapes_in_the_node_file_are_read_including_surrogate_pairs() {
    let node = Node::parse(
        "{\"address\":\"a\",\"name\":\"q\\\"b\\\\s\\/t\\tn\\nr\\r\\u00e9\\ud83d\\ude00\"}",
    )
    .unwrap();
    assert_eq!(node.name, "q\"b\\s/t\tn\nr\r\u{e9}\u{1f600}");
    assert_eq!(Node::parse(&node.render()).unwrap().name, node.name);
}

#[test]
fn the_one_line_form_reads_back_even_with_a_line_break_in_a_value() {
    let node = Node {
        address: "10.0.0.2".into(),
        name: "a\nb  c".into(),
        ..Node::default()
    };
    let line = node.render_line();
    assert!(!line.contains('\n'));
    assert_eq!(Node::parse(&line).unwrap().name, "a\nb  c");
}

#[test]
fn urls_follow_the_ports_the_node_shares() {
    let node = Node {
        address: "fd00::7".into(),
        model_port: 8000,
        web_port: Some(3000),
        ..Node::default()
    };
    assert_eq!(node.model_url(), "http://[fd00::7]:8000");
    assert_eq!(node.web_url().unwrap(), "http://[fd00::7]:3000");
    assert_eq!(node.search_url(), None);
}

#[test]
fn the_windows_state_folder_needs_a_non_empty_program_data() {
    assert_eq!(windows_state_dir(None), None);
    assert_eq!(windows_state_dir(Some(OsString::new())), None);
    let dir = windows_state_dir(Some(OsString::from("C:\\ProgramData"))).unwrap();
    assert!(dir.ends_with("Ragon"));
    assert!(dir.starts_with("C:\\ProgramData"));
}

#[test]
fn the_quickest_answer_wins_and_a_silent_node_never_does() {
    let ms = |n| Some(Duration::from_millis(n));
    assert_eq!(least_loaded(&[]), None);
    assert_eq!(least_loaded(&[("a", None), ("b", None)]), None);
    assert_eq!(least_loaded(&[("a", None), ("b", ms(90))]), Some(1));
    assert_eq!(least_loaded(&[("a", ms(30)), ("b", ms(20)), ("c", ms(40))]), Some(1));
    // a tie goes to the smaller key, whatever the order
    assert_eq!(least_loaded(&[("b", ms(5)), ("a", ms(5))]), Some(1));
    assert_eq!(least_loaded(&[("a", ms(5)), ("b", ms(5))]), Some(0));
}

fn status(peers: &str) -> String {
    format!(
        "{{\"fqdn\":\"ragon-{ID}.netbird.cloud\",\"management\":{{\"url\":\"x\",\"connected\":true}},\"peers\":{{\"total\":2,\"connected\":1,\"details\":{peers}}}}}"
    )
}

#[test]
fn peers_are_listed_once_in_order_and_this_machine_is_not_one() {
    let a = "ragon-aaaaaaaa-1111.netbird.cloud";
    let b = "RAGON-bbbbbbbb-2222.NetBird.Cloud.";
    let text = status(&format!(
        "[{{\"fqdn\":\"{a}\",\"status\":\"Connected\"}},{{\"fqdn\":\"laptop.netbird.cloud\"}},{{\"fqdn\":\"{b}\"}},{{\"fqdn\": \"{a}\"}}]"
    ));
    let peers = node_peers(&text);
    let names: Vec<&str> = peers.iter().map(|n| n.remote.as_str()).collect();
    assert_eq!(
        names,
        ["ragon-aaaaaaaa-1111.netbird.cloud", "ragon-bbbbbbbb-2222.netbird.cloud"]
    );
    assert!(peers.iter().all(|n| n.overlay_only()));
    assert!(peers.iter().all(|n| n.model_port == DEFAULT_MODEL_PORT));
}

#[test]
fn peer_lists_that_are_missing_cut_off_or_not_an_array_give_nothing() {
    for text in [
        "",
        "{}",
        "{\"peers\":{}}",
        "{\"peers\":null}",
        "{\"peers\":{\"details\":null}}",
        "{\"peers\":{\"details\":{\"fqdn\":\"ragon-aaaaaaaa.x\"}}}",
        "{\"peers\":{\"details\":[{\"fqdn\":\"ragon-aaaaaaaa.x\"}",
        "{\"peers\":{\"details\":[{\"fqdn\":123}]}}",
        "{\"peers\":{\"details\":[{\"fqdn\" \"ragon-aaaaaaaa.x\"}]}}",
    ] {
        assert!(node_peers(text).is_empty(), "{text:?}");
    }
}

#[test]
fn a_bracket_inside_a_peer_string_does_not_end_the_list() {
    let text = status(
        "[{\"note\":\"]}\\\"[\",\"fqdn\":\"ragon-aaaaaaaa-1111.netbird.cloud\"},{\"fqdn\":\"ragon-bbbbbbbb-2222.netbird.cloud\"}]",
    );
    assert_eq!(node_peers(&text).len(), 2);
}

#[test]
fn only_a_well_formed_overlay_name_is_a_peer() {
    for name in [
        "",
        "ragon-.netbird.cloud",
        "ragon-abc.netbird.cloud",       // fewer than eight characters
        "ragon-zzzzzzzzzz.netbird.cloud", // not hex
        "ragon-aaaaaaaa",                 // no domain
        "ragon-aaaaaaaa.",                // empty domain
        "other-aaaaaaaa.netbird.cloud",
        "ragon-aaaaaaaa.net_bird.cloud", // a character a name cannot hold
    ] {
        assert!(node_peer(name).is_none(), "{name:?}");
    }
    let legacy = node_peer("mightling-aaaaaaaa-1.netbird.cloud").unwrap();
    assert_eq!(legacy.node, "aaaaaaaa-1");
    assert_eq!(legacy.search_port, Some(8888));
    assert!(node_peer("  RAGON-AAAAAAAA.NB  ").is_some());
}

#[test]
fn management_is_connected_only_inside_its_own_object() {
    assert!(management_connected("{\"management\": { \"connected\" : true }}"));
    assert!(!management_connected("{\"management\":{\"connected\":false}}"));
    assert!(!management_connected("{\"management\":{\"url\":\"x\"}}"));
    assert!(!management_connected("{\"management\":{\"connected\":true"));
    assert!(!management_connected("{}"));
    assert!(!management_connected(""));
    // a peers `connected` after a null management is not management's
    assert!(!management_connected(
        "{\"management\":null,\"signal\":{\"connected\":true}}"
    ));
    // a string value is not a boolean
    assert!(!management_connected("{\"management\":{\"connected\":\"true\"}}"));
    // a key text inside a string value is not the key
    assert!(!management_connected(
        "{\"x\":\"\\\"management\\\": {\\\"connected\\\": true}\",\"management\":{\"connected\":false}}"
    ));
}

#[test]
fn only_connected_wifi_devices_are_listed_from_nmcli() {
    let listing = "wlan0:wifi:connected\neth0:ethernet:connected\nwlan1:wifi:disconnected\n\
                   wlan2:wifi:connecting (getting IP configuration)\nwlan3:wifi:connected (externally)\n\
                   :wifi:connected\nlo:loopback:unmanaged\nbroken\nwlan4:wifi\r\nwlan5:wifi:connected\r\n";
    assert_eq!(connected_wifi_devices(listing), ["wlan0", "wlan3", "wlan5"]);
    assert!(connected_wifi_devices("").is_empty());
}

#[test]
fn the_radio_reading_needs_the_word_on_or_off_at_the_end() {
    assert_eq!(radio_power_save("Power save: on\n"), Some(true));
    assert_eq!(radio_power_save("  POWER SAVE: OFF  "), Some(false));
    assert_eq!(radio_power_save("Power save: unknown"), None);
    assert_eq!(radio_power_save("command failed: Operation not supported (-95)"), None);
    assert_eq!(radio_power_save(""), None);
}

fn reader(argv: &[&str]) -> Option<String> {
    let answer = match argv {
        ["nmcli", "-t", ..] => "wlan0:wifi:connected\nwlan1:wifi:connected\nwlan2:wifi:connected\nwlan3:wifi:connected\n",
        ["nmcli", "-g", "GENERAL.CONNECTION", "device", "show", "wlan0"] => "Home net\n",
        ["nmcli", "-g", "GENERAL.CONNECTION", "device", "show", "wlan1"] => "",
        ["nmcli", "-g", "GENERAL.CONNECTION", "device", "show", "wlan2"] => return None,
        ["nmcli", "-g", "GENERAL.CONNECTION", "device", "show", "wlan3"] => "Cafe\n",
        ["nmcli", "-g", "802-11-wireless.powersave", "connection", "show", "Home net"] => "default\n",
        ["nmcli", "-g", "802-11-wireless.powersave", "connection", "show", "Cafe"] => "",
        ["iw", "dev", "wlan0", "get", "power_save"] => "Power save: on\n",
        _ => return None,
    };
    Some(answer.to_string())
}

#[test]
fn an_interface_without_a_connection_or_a_reading_is_skipped_or_unknown() {
    let found = wifi_interfaces_with(&reader);
    assert_eq!(
        found,
        [
            WifiInterface {
                device: "wlan0".into(),
                connection: "Home net".into(),
                setting: "default".into(),
                radio: Some(true),
            },
            WifiInterface {
                device: "wlan3".into(),
                connection: "Cafe".into(),
                setting: "unknown".into(),
                radio: None,
            },
        ]
    );
    assert!(wifi_interfaces_with(&|_: &[&str]| None).is_empty());
}

#[test]
fn power_saving_is_off_only_when_the_setting_says_disable_or_2() {
    let with = |setting: &str, radio| WifiInterface {
        device: "w".into(),
        connection: "c".into(),
        setting: setting.into(),
        radio,
    };
    assert!(!with("disable", Some(false)).saves_power());
    assert!(!with("2 (disable)", None).saves_power());
    assert!(!with("Disable", None).saves_power());
    assert!(with("default", None).saves_power());
    assert!(with("0 (default)", None).saves_power());
    assert!(with("unknown", None).saves_power());
    assert!(with("disable", Some(true)).saves_power());
    assert_eq!(with("disable", Some(false)).fix_commands().len(), 0);
    assert_eq!(with("disable", Some(true)).fix_commands().len(), 1);
    assert_eq!(with("enable", Some(true)).fix_commands().len(), 2);
}

#[test]
fn the_hint_names_each_saving_interface_and_quotes_the_commands() {
    let off = WifiInterface {
        device: "wlan9".into(),
        connection: "fine".into(),
        setting: "disable".into(),
        radio: Some(false),
    };
    assert_eq!(wifi_hint_from(&[]), None);
    assert_eq!(wifi_hint_from(&[off.clone()]), None);
    let saving = WifiInterface {
        device: "wlan0".into(),
        connection: "Bob's net; rm".into(),
        setting: "default".into(),
        radio: Some(true),
    };
    let hint = wifi_hint_from(&[off, saving]).unwrap();
    assert!(hint.starts_with("Hint: Wi-Fi power saving is on for wlan0 (Bob's net; rm), "));
    assert!(!hint.contains("wlan9"));
    assert!(hint.contains(
        "sudo nmcli connection modify 'Bob'\\''s net; rm' 802-11-wireless.powersave 2 && sudo iw dev wlan0 set power_save off"
    ));
}

#[test]
fn a_node_id_shows_as_eight_lowercase_hex_digits_and_never_anything_else() {
    assert_eq!(short_node_id(ID), "node-7c1e0c7a");
    assert_eq!(short_node_id(&format!("  {}  ", ID.to_uppercase())), "node-7c1e0c7a");
    assert_eq!(short_node_id("node-7C1E0C7A"), "node-7c1e0c7a");
    for odd in [
        "",
        "node-",
        "node-7c1e0c7",
        "node-7c1e0c7a0",
        "node-zzzzzzzz",
        "NODE-7c1e0c7a",
        "gx10-1a2b",
        "192.168.50.105",
        "7c1e0c7a-58a4-4b0c-9a7e",
        "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001-extra",
        "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b00z",
        "7c1e0c7a58a44b0c9a7e0d7a54f6b001",
    ] {
        assert_eq!(short_node_id(odd), "node-unknown", "{odd:?}");
    }
}

#[test]
fn a_display_name_is_ascii_letters_digits_space_dash_underscore_only() {
    assert_eq!(clean_display_node_name("  Lab node-1_a  ").as_deref(), Some("Lab node-1_a"));
    for bad in ["", "   ", "a.b", "a/b", "caf\u{e9}", "a\tb", "a\nb", "\t", "a:b"] {
        assert_eq!(clean_display_node_name(bad), None, "{bad:?}");
    }
}
