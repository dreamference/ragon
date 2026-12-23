//! The `X-Ragon-Class` header: requests that nobody waits for go after those of people.
//!
//! The primary orders the requests that wait for a node by class (specs/DREAMFERENCE_FRONTDOOR.md
//! §2.4). Unattended callers (the automations runner, a benchmark run) set
//! [`CLASS_ENV`] to `background`; every request of the process then carries the header, compactions
//! and sub-agents too. It rides on the provider's `http_headers` as the share scope does
//! (share_scope.rs). Anything else in the variable sends nothing, and the primary takes a request
//! without the header as interactive. It never reaches a node.

use std::ffi::OsString;

/// The variable an unattended caller sets.
pub const CLASS_ENV: &str = "DREAMFERENCE_RAGON_CLASS";
/// The header the primary reads (dreamference/node/group_endpoint/door_request.py).
pub const HEADER: &str = "X-Ragon-Class";
/// The one class that is ever named.
pub const BACKGROUND: &str = "background";

/// `args` with the header when `class` says background.
pub fn with_class(args: Vec<OsString>, class: Option<&str>) -> Vec<OsString> {
    if class.map(str::trim) != Some(BACKGROUND) {
        return args;
    }
    let key = format!("model_providers.{}.http_headers.{HEADER}", crate::PROVIDER);
    crate::compaction::with_assignment(args, &key, toml::Value::String(BACKGROUND.to_string()))
}

/// For this launch, from [`CLASS_ENV`].
pub fn prepare(args: Vec<OsString>) -> Vec<OsString> {
    with_class(args, std::env::var(CLASS_ENV).ok().as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_background_adds_the_header() {
        let args: Vec<OsString> = ["ragon", "exec", "hi"].map(OsString::from).to_vec();
        for class in [None, Some(""), Some("interactive"), Some("urgent")] {
            assert_eq!(with_class(args.clone(), class), args, "{class:?}");
        }
        let marked = with_class(args, Some(" background "));
        let wanted = format!("model_providers.{}.http_headers.X-Ragon-Class=\"background\"", crate::PROVIDER);
        assert_eq!(marked.iter().filter(|arg| arg.to_string_lossy() == wanted).count(), 1, "{marked:?}");
        assert!(marked.iter().any(|arg| arg == "exec") && marked.iter().any(|arg| arg == "hi"));
    }
}
