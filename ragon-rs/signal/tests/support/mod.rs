use std::path::{Path, PathBuf};

use serde_json::Value;

pub fn python() -> PathBuf {
    std::env::var_os("PYTHON")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            if cfg!(windows) {
                "python.exe".into()
            } else {
                "python3".into()
            }
        })
}

/// The fixture's arguments precede the regular signal-cli arguments.
pub fn fixture(log: Option<&Path>, messages: &[Value], edits: bool) -> Vec<String> {
    vec![
        "-X".into(),
        "utf8".into(),
        "-u".into(),
        "-c".into(),
        include_str!("signal_cli.py").into(),
        log.map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default(),
        serde_json::to_string(messages).unwrap(),
        edits.to_string(),
    ]
}
