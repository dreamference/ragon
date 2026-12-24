//! Whose SearXNG `ragon-search` asks on a machine whose node's service keeps the pin (tracker #1821). The
//! test sets this process's environment, so it has a program of its own.

use std::io::{Read, Write};
use std::path::Path;

use ragon_supervisor::followed_primary::{FACT_FILE, Places, service_primary_in};
use ragon_web::node_locator::{Node, follows, its_primary, set_service_primary};
use ragon_web::search::{DEFAULT_SEARXNG_URL, search, searxng_url, searxng_url_from};

/// Names the state folder of the installed service; without it none is installed.
const SERVICE_FOLDER: &str = "TEST_NODE_SERVICE";

fn installed_service() -> Option<Option<String>> {
    let places = std::env::var_os(SERVICE_FOLDER).map(|folder| Places::only(Path::new(&folder)));
    service_primary_in(Ok(places), &Places::only(Path::new("/nonexistent")))
}

fn set(name: &str, value: impl AsRef<std::ffi::OsStr>) {
    // SAFETY: the one test of this program, and nothing else in it reads the environment now.
    unsafe { std::env::set_var(name, value) };
}

fn unset(name: &str) {
    // SAFETY: as in `set`.
    unsafe { std::env::remove_var(name) };
}

/// A node that says `info` of itself, once.
fn says_of_itself(info: &'static str) -> Node {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let model_port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.read(&mut [0; 1024]);
        let _ = write!(stream, "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{info}");
    });
    Node {
        address: "127.0.0.1".to_string(),
        model_port,
        search_port: Some(8888),
        ..Node::default()
    }
}

#[test]
fn a_search_learns_the_primary_from_the_nodes_service() {
    let home = std::env::temp_dir().join(format!("ragon-search-service-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let (config, ragon, service) = (
        home.join(".config/dreamference"),
        home.join(".ragon"),
        home.join("service"),
    );
    for folder in [&config, &ragon, &service] {
        std::fs::create_dir_all(folder).unwrap();
    }
    for name in [
        "RAGON_NODE",
        "RAGON_SESSION_NODE",
        "DREAMFERENCE_SEARXNG_URL",
        SERVICE_FOLDER,
    ] {
        unset(name);
    }
    set("HOME", &home);
    set("CODEX_HOME", &ragon);
    set("ProgramData", &home);
    let id_file = ragon_web::node_locator::node_id_file().unwrap();
    std::fs::create_dir_all(id_file.parent().unwrap()).unwrap();
    std::fs::write(&id_file, "this-node\n").unwrap();
    std::fs::write(
        ragon.join("node.json"),
        r#"{"node": "primary-id", "address": "192.0.2.10", "model_port": 8000, "search_port": 8888}"#,
    )
    .unwrap();
    set_service_primary(installed_service);

    assert_eq!(searxng_url(), DEFAULT_SEARXNG_URL, "no service");
    set(SERVICE_FOLDER, &service);
    assert!(
        searxng_url().contains(".invalid:"),
        "a service that has not said it yet"
    );
    let says = |text: &str| std::fs::write(service.join(FACT_FILE), text).unwrap();
    says(r#"{"primary": null}"#);
    assert_eq!(
        searxng_url(),
        DEFAULT_SEARXNG_URL,
        "a single machine, and the primary itself"
    );
    says(r#"{"primary": "primary-id"}"#);
    assert_eq!(searxng_url(), "http://192.0.2.10:8888");
    // Tracker #2004: a second login of a Mac node. The id that marks the machine as a node is in the
    // home of the service, and this account remembers another machine from before.
    std::fs::rename(&id_file, service.join("node-id")).unwrap();
    assert_eq!(searxng_url(), "http://192.0.2.10:8888", "its primary");
    says(r#"{"primary": null}"#);
    assert_eq!(searxng_url(), DEFAULT_SEARXNG_URL, "it follows nobody");
    unset(SERVICE_FOLDER);
    assert_eq!(
        searxng_url(),
        "http://192.0.2.10:8888",
        "a client, without a service"
    );
    set(SERVICE_FOLDER, &service);
    // Tracker #1822: this account has not started `ragon` since, so nothing says where that is.
    says(r#"{"primary": "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"}"#);
    assert!(searxng_url().contains(".invalid:"), "{}", searxng_url());
    let refused = search(&searxng_url(), "a question", 3, ragon_web::Level::Off).unwrap_err();
    let hint = refused.hint.unwrap_or_default();
    assert!(
        hint.contains("primary node-7c1e0c7a") && hint.contains("start ragon once"),
        "{hint}"
    );
    set("DREAMFERENCE_SEARXNG_URL", "http://192.0.2.7:1234");
    assert_eq!(searxng_url(), "http://192.0.2.7:1234", "typed");
    unset("DREAMFERENCE_SEARXNG_URL");
    unset(SERVICE_FOLDER);
    // Tracker #1873: a named node older than `follows` says its primary in `primary_id` alone.
    let primary = Node {
        node: "primary-id".to_string(),
        address: "192.0.2.10".to_string(),
        search_port: Some(8888),
        ..Node::default()
    };
    let asked = |info| {
        let node = its_primary(says_of_itself(info), Some(primary.clone()), follows);
        searxng_url_from(None, Some(&node))
    };
    assert_eq!(
        asked(r#"{"node_id": "secondary-id", "primary_id": "primary-id"}"#),
        "http://192.0.2.10:8888",
        "an older node"
    );
    assert_eq!(
        asked(r#"{"node_id": "secondary-id", "primary_id": "primary-id", "follows": null}"#),
        "http://127.0.0.1:8888",
        "it follows nobody"
    );
    let _ = std::fs::remove_dir_all(&home);
}
