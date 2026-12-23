//! What `RAGON_REQUIRE_CHROME=1` asks of a live run on Windows: Chrome itself was attached, not only
//! Edge, which every Windows has. Kept beside `real_windows_attach.rs`, which uses it, so that the
//! decision is tested on every platform.

/// The tests that launch real browsers fail, instead of skipping, with this set to `1`.
pub const REQUIRE_SWITCH: &str = "RAGON_REQUIRE_CHROME";

/// Whether the switch's value asks for Chrome: exactly `1`, as for the live switch.
pub fn chrome_required(value: Option<std::ffi::OsString>) -> bool {
    value.is_some_and(|value| value == "1")
}

/// Whether `product`, a browser's own answer to `Browser.getVersion`, is Chrome's. Edge answers
/// `Edg/<version>`; its file could have any name, so the name is not asked.
fn is_chrome(product: &str) -> bool {
    let name = product.split('/').next().unwrap_or_default();
    matches!(name, "Chrome" | "HeadlessChrome")
}

/// `attached` holds the file and the product of each browser the run attached to. Fails when Chrome
/// is required and not among them.
pub fn check_required(required: bool, attached: &[(String, String)]) -> Result<(), String> {
    if !required || attached.iter().any(|(_, product)| is_chrome(product)) {
        return Ok(());
    }
    let used: Vec<String> = attached
        .iter()
        .map(|(file, product)| format!("{file} = {product}"))
        .collect();
    let used = if used.is_empty() {
        "no Edge or Chrome was found".to_owned()
    } else {
        format!("only used {}", used.join(", "))
    };
    Err(format!(
        "{REQUIRE_SWITCH}=1 needs a run with Google Chrome; this one: {used}"
    ))
}

fn run(browsers: &[(&str, &str)]) -> Vec<(String, String)> {
    browsers
        .iter()
        .map(|(file, product)| ((*file).to_owned(), (*product).to_owned()))
        .collect()
}

#[test]
fn an_edge_only_run_does_not_satisfy_the_chrome_requirement() {
    let edge = run(&[("msedge.exe", "Edg/143.0.1")]);
    let error = check_required(true, &edge).unwrap_err();
    assert!(
        error.contains("Google Chrome") && error.contains("msedge.exe = Edg/143.0.1"),
        "{error}"
    );
    // The name of the file proves nothing.
    assert!(check_required(true, &run(&[("chrome.exe", "HeadlessEdg/143.0.1")])).is_err());
    assert!(
        check_required(true, &[])
            .unwrap_err()
            .contains("no Edge or Chrome was found")
    );
    for chrome in ["Chrome/143.0.2", "HeadlessChrome/143.0.2"] {
        check_required(
            true,
            &run(&[("msedge.exe", "Edg/143.0.1"), ("chrome.exe", chrome)]),
        )
        .unwrap();
        check_required(true, &run(&[("chrome.exe", chrome)])).unwrap();
    }
}

#[test]
fn without_the_requirement_any_browser_or_none_will_do() {
    check_required(false, &run(&[("msedge.exe", "Edg/143.0.1")])).unwrap();
    check_required(false, &[]).unwrap();
    assert!(chrome_required(Some("1".into())));
    for off in [None, Some(""), Some("0"), Some("true")] {
        assert!(!chrome_required(off.map(Into::into)), "{off:?}");
    }
}
