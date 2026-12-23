//! `ragon update --rollback` (specs/DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md, tracker #216).
//!
//! This version refuses it in every case, each with one line. The rollback itself is in
//! `ragon-rs/update-rollback`; no installed version can use it before a machine can be set up for it
//! without a gap in which an old updater or service could start (R1 in §8 of the spec).

const OFF: &str = "Update rollback is off ([features] update_rollback), so no previous version is kept. Nothing was changed.";
const NOT_SET_UP: &str = "Update rollback is not set up on this machine, and this version cannot set it up yet. Nothing was changed.";

/// The line that refuses `ragon update <args>`, or `None` when it is not a rollback.
pub fn refusal(args: &[String]) -> Option<&'static str> {
    refusal_with(args, || {
        std::fs::read_to_string(ragon_airgapped::user_config_file()?).ok()
    })
}

/// Only the user's own configuration counts; missing, malformed or not `true` is off.
fn refusal_with(args: &[String], config: impl FnOnce() -> Option<String>) -> Option<&'static str> {
    if !args.iter().any(|arg| arg == "--rollback") {
        return None;
    }
    let on = config()
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|config| config.get("features")?.get("update_rollback")?.as_bool())
        .unwrap_or(false);
    Some(if on { NOT_SET_UP } else { OFF })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(args: &[&str], config: Option<&str>) -> Option<&'static str> {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        refusal_with(&args, || config.map(str::to_owned))
    }

    #[test]
    fn a_rollback_is_refused_with_the_switch_on_and_off() {
        for config in [
            None,
            Some(""),
            Some("[features]\nupdate_rollback = false\n"),
            Some("[features]\nupdate_rollback = \"true\"\n"),
            Some("features = 1\n"),
            Some("[features\nupdate_rollback = true\n"),
        ] {
            assert_eq!(asked(&["--rollback"], config), Some(OFF), "{config:?}");
        }
        let on = Some("[features]\nupdate_rollback = true\n");
        assert_eq!(asked(&["--rollback", "--yes"], on), Some(NOT_SET_UP));
        assert_eq!(asked(&["--check", "--rollback"], on), Some(NOT_SET_UP));
        assert!(
            [OFF, NOT_SET_UP]
                .iter()
                .all(|line| line.lines().count() == 1)
        );
    }

    #[test]
    fn a_plain_update_does_not_read_the_switch() {
        let args = ["--check".to_string()];
        assert_eq!(refusal_with(&[], || panic!("read the configuration")), None);
        assert_eq!(
            refusal_with(&args, || panic!("read the configuration")),
            None
        );
    }
}
