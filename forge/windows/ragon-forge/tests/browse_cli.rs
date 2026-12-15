//! `ragon-forge prepare` with no browse, a malformed browse and an empty one: only the empty list
//! (the browse found no forge) lets a fresh node become the forge of record.

use std::path::Path;
use std::process::Command;

fn prepare(root: &Path, found: Option<&Path>) -> (i32, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ragon-forge"));
    cmd.args(["prepare", "--root"]).arg(root).args(["--host", "winnode", "--node-id", "winnode"]);
    if let Some(found) = found {
        cmd.arg("--found").arg(found);
    }
    let out = cmd.output().unwrap();
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stderr).into_owned())
}

#[test]
fn a_fresh_node_elects_itself_only_on_a_real_empty_browse() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("forge");
    let state = root.join("state.json");
    let (code, err) = prepare(&root, None);
    assert_eq!(code, 3, "{err}");
    assert!(err.contains("browse") && !state.exists(), "{err}");
    let missing = dir.path().join("no-such.json");
    assert_eq!(prepare(&root, Some(&missing)).0, 3);
    let bad = [
        "{}",
        "null",
        r#"[{"node": "a"}]"#,
        "not json",
        r#"[{"node": "other", "name": "O", "role": "recrod"}]"#,
        r#"[{"node": "other", "name": "O", "role": "record "}]"#,
        r#"[{"node": "other", "name": "O", "role": "RECORD"}]"#,
    ];
    for (i, bad) in bad.iter().enumerate() {
        let file = dir.path().join(format!("bad{i}.json"));
        std::fs::write(&file, bad).unwrap();
        let (code, err) = prepare(&root, Some(&file));
        assert_eq!(code, 3, "{bad}: {err}");
        assert!(!state.exists(), "{bad} must not elect the node");
    }
    // The control: another node's record makes this one a mirror, which does not start (yet).
    let other = dir.path().join("other.json");
    std::fs::write(&other, r#"[{"node": "other", "name": "O", "role": "record"}]"#).unwrap();
    let (code, err) = prepare(&root, Some(&other));
    assert_eq!(code, 3, "{err}");
    assert!(std::fs::read_to_string(&state).unwrap().contains("mirror"));
    std::fs::remove_file(&state).unwrap();
    let empty = dir.path().join("empty.json");
    std::fs::write(&empty, "[]").unwrap();
    let (code, err) = prepare(&root, Some(&empty));
    assert_eq!(code, 0, "{err}");
    assert!(std::fs::read_to_string(&state).unwrap().contains("record"));
}
