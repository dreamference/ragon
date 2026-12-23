//! `ragon-forge prepare` on a node whose `app.ini` is there but does not read: it refuses and
//! leaves the file's bytes, and with them the keys the database is sealed with, as they were.

use std::path::Path;
use std::process::Command;

fn prepare(root: &Path, found: &Path) -> (i32, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_ragon-forge"))
        .args(["prepare", "--root"])
        .arg(root)
        .args(["--host", "winnode", "--node-id", "winnode", "--found"])
        .arg(found)
        .output()
        .unwrap();
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stderr).into_owned())
}

#[test]
fn an_app_ini_that_does_not_read_keeps_its_sealing_keys() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("forge");
    let found = dir.path().join("found.json");
    std::fs::write(&found, "[]").unwrap();
    let ini = root.join("data/custom/conf/app.ini");
    let (code, err) = prepare(&root, &found);
    assert_eq!(code, 0, "{err}");
    let first = std::fs::read(&ini).unwrap();
    let (code, err) = prepare(&root, &found);
    assert_eq!(code, 0, "{err}");
    assert_eq!(std::fs::read(&ini).unwrap(), first, "a second start keeps the file");

    // One byte that is not UTF-8, in a comment: the key lines are intact but the file does not read.
    let mut bytes = first.clone();
    bytes.extend(b"; caf\xe9\n");
    std::fs::write(&ini, &bytes).unwrap();
    let (code, err) = prepare(&root, &found);
    assert_eq!(code, 3, "{err}");
    assert!(err.contains("does not read"), "{err}");
    assert_eq!(std::fs::read(&ini).unwrap(), bytes, "the original bytes stay");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(&ini, &first).unwrap();
        std::fs::set_permissions(&ini, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&ini).is_err() {
            let (code, err) = prepare(&root, &found);
            assert_eq!(code, 3, "{err}");
        }
        std::fs::set_permissions(&ini, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(std::fs::read(&ini).unwrap(), first, "an unreadable file is not written over");
    }
}
