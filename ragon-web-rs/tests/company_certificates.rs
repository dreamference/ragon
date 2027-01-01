//! The web commands behind a company's proxy that reads https (#5518).

use std::process::Command;
use std::process::Output;

use company::Company;
use company::SITE;

#[path = "../../ragon-rs/search-service/tests/company/mod.rs"]
mod company;

fn fetch(args: &[&str], proxy: &str, authorities: &std::path::Path) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ragon-fetch"));
    command.args(args);
    for name in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
        "http_proxy",
        "all_proxy",
        "no_proxy",
        "SSL_CERT_DIR",
        // The air-gap level of the session that runs the test.
        "DREAMFERENCE_RAGON_AIRGAPPED",
        "DREAMFERENCE_CONFIG_PATH",
        "CODEX_SANDBOX_NETWORK_DISABLED",
        "CODEX_THREAD_ID",
        "CODEX_SESSION_ID",
        "CODEX_HOME",
        "XDG_CACHE_HOME",
    ] {
        command.env_remove(name);
    }
    command
        .env("HOME", std::env::temp_dir().join("ragon-web-tests-no-home"))
        .env(ragon_web::cache::CACHE_DIR_ENV, "off")
        .env("https_proxy", proxy)
        .env("SSL_CERT_FILE", authorities)
        .output()
        .unwrap()
}

fn printed(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[test]
#[ignore = "bug #5518"]
fn a_page_is_read_through_a_proxy_whose_certificate_the_computer_trusts() {
    let (company, folder) = (Company::new("Company"), tempfile::tempdir().unwrap());
    let proxy = company.inspecting_proxy("text/html", b"<p>The company handbook</p>");
    let output = fetch(
        &[&format!("https://{SITE}/handbook")],
        &proxy,
        &company.list(&folder),
    );
    let printed = printed(&output);
    assert!(output.status.success(), "{printed}");
    assert!(printed.contains("The company handbook"), "{printed}");
}

#[test]
#[ignore = "bug #5518"]
fn a_pdf_is_downloaded_through_a_proxy_whose_certificate_the_computer_trusts() {
    let (company, folder) = (Company::new("Company"), tempfile::tempdir().unwrap());
    let proxy = company.inspecting_proxy("application/pdf", b"%PDF-1.4 handbook");
    let saved = folder.path().join("handbook.pdf");
    let output = fetch(
        &[
            &format!("https://{SITE}/handbook.pdf"),
            "--download",
            saved.to_str().unwrap(),
        ],
        &proxy,
        &company.list(&folder),
    );
    assert!(output.status.success(), "{}", printed(&output));
    assert_eq!(std::fs::read(saved).unwrap(), b"%PDF-1.4 handbook");
}

#[test]
fn a_proxy_whose_certificate_the_computer_does_not_trust_is_refused() {
    let (company, other) = (Company::new("Company"), Company::new("Another company"));
    let folder = tempfile::tempdir().unwrap();
    let proxy = company.inspecting_proxy("text/html", b"<p>The company handbook</p>");
    let output = fetch(
        &[&format!("https://{SITE}/handbook")],
        &proxy,
        &other.list(&folder),
    );
    let printed = printed(&output);
    assert!(!output.status.success(), "{printed}");
    assert!(printed.contains("UnknownIssuer"), "{printed}");
    assert!(!printed.contains("The company handbook"), "{printed}");
}
