//! The store keeps what it takes on this machine: no crate that it links can send over a network.

use std::process::Command;

/// By their beginning, so a new part of one of them is found too.
const SENDERS: [&str; 12] = [
    "aws-",
    "curl",
    "h2",
    "http",
    "hyper",
    "native-tls",
    "openssl",
    "opentelemetry",
    "quinn",
    "reqwest",
    "rustls",
    "tonic",
];

#[test]
fn no_crate_that_sends_is_linked() {
    let tree = Command::new(env!("CARGO"))
        .args([
            "tree",
            "--offline",
            "-e",
            "normal",
            "--prefix",
            "none",
            "-p",
            "ragon-telemetry-store",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&tree.stderr);
    assert!(tree.status.success(), "{said}");
    let tree = String::from_utf8(tree.stdout).unwrap();
    let crates: Vec<&str> = tree
        .lines()
        .filter_map(|line| line.split(' ').next())
        .collect();
    assert!(
        crates.contains(&"tokio") && crates.contains(&"ragon-log"),
        "{tree}"
    );
    let senders: Vec<&&str> = crates
        .iter()
        .filter(|name| SENDERS.iter().any(|sender| name.starts_with(sender)))
        .collect();
    assert!(senders.is_empty(), "{senders:?}");
}
