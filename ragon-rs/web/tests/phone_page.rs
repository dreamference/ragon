//! The phone page's script run for real (node, fake DOM, scripted relay): a refused or lost answer
//! keeps the approval card, and events and approvals stay under their own thread.
use std::process::Command;

#[test]
fn the_page_keeps_unanswered_approvals_and_separates_threads() {
    let dir = env!("CARGO_MANIFEST_DIR");
    let out = Command::new("node")
        .args([format!("{dir}/tests/phone_page.mjs"), format!("{dir}/static/phone.js")])
        .output()
        .expect("node is required to run the phone page test");
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}
