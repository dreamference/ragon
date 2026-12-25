//! Marks `cfg(has_openssl)` when OpenSSL (not macOS's LibreSSL) is available for the CA
//! interoperability tests (`ca_tests.rs`), so `cargo test` reports them as `ignored` rather than
//! `ok` on machines without OpenSSL.

use std::path::Path;
use std::process::Command;

const CANDIDATES: [&str; 3] = [
    "openssl",
    "/opt/homebrew/opt/openssl@3/bin/openssl",
    "/usr/local/opt/openssl@3/bin/openssl",
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=PATH");
    for candidate in &CANDIDATES[1..] {
        if Path::new(candidate).exists() {
            println!("cargo:rerun-if-changed={candidate}");
        }
    }
    println!("cargo:rustc-check-cfg=cfg(has_openssl)");
    let found = CANDIDATES.into_iter().any(|candidate| {
        Command::new(candidate)
            .arg("version")
            .output()
            .is_ok_and(|o| o.status.success() && o.stdout.starts_with(b"OpenSSL "))
    });
    if found {
        println!("cargo:rustc-cfg=has_openssl");
    }
}
