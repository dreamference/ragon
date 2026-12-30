//! A test program never reaches the Windows account's own Root store.
#![cfg(windows)]

#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;

use ragon_launcher::auth::pin;

/// The text is no certificate: an import that is tried ends with a line about it before it opens
/// the store, so this test changes nothing on the account also where the import is not held back.
#[test]
#[ignore = "bug #4699"]
fn an_integration_test_imports_nothing_into_the_accounts_root_store() {
    pin::import_into_trust_store("no certificate", "n1");
    let case = std::path::PathBuf::from(std::env::var_os("RAGON_TEST_CASE_FILE").unwrap());
    let said = std::fs::read_to_string(case.with_file_name("case-stderr")).unwrap();
    assert!(!said.contains("trust store"), "the import was tried: {said}");
}
