use std::cell::Cell;
use std::fs;
use std::io;
use std::path::Path;
use std::time::{Duration, SystemTime};

use ragon_primary_store::{
    AdoptionOutcome, AdoptionProof, AdoptionRequest, Primary, adopt_sign_in_update,
    read_sign_in_update, snapshot_sign_in_update,
};
use serde_json::{Value, json};

const RELEASE: &str = "0.9.13";
const AUTH: &str = "auth.json";
const RECORD: &str = "primary.json";
const UPDATE: &str = "sign-in-update.json";
const ARCHIVE: &str = "auth-other-primaries.json";
const PIN: &str = "nodes/primary/ca.pem";

fn fixture(name: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    for file in fs::read_dir(source).unwrap() {
        let file = file.unwrap();
        fs::copy(file.path(), dir.path().join(file.file_name())).unwrap();
    }
    dir
}

fn read(home: &Path, file: &str) -> Vec<u8> {
    fs::read(home.join(file)).unwrap()
}

fn write_json(home: &Path, file: &str, value: &Value) {
    fs::write(home.join(file), serde_json::to_vec(value).unwrap()).unwrap();
}

fn binding() -> Primary {
    serde_json::from_slice(include_bytes!("fixtures/0.9.12-account/primary.json")).unwrap()
}

fn local(request: &AdoptionRequest) -> io::Result<AdoptionProof> {
    assert!(request.primary_id == "primary");
    Ok(AdoptionProof::Local(binding()))
}

fn adopt(
    home: &Path,
    proof: impl FnOnce(&AdoptionRequest) -> io::Result<AdoptionProof>,
) -> AdoptionOutcome {
    adopt_sign_in_update(home, RELEASE, None, proof).unwrap()
}

fn unexpected(_: &AdoptionRequest) -> io::Result<AdoptionProof> {
    panic!("proof was requested without eligible state");
}

#[test]
fn existing_0912_homes_keep_their_bytes() {
    for name in ["0.9.12-account", "0.9.12-key"] {
        let dir = fixture(name);
        let home = dir.path();
        let original = (read(home, AUTH), read(home, RECORD));
        assert_eq!(adopt(home, unexpected), AdoptionOutcome::AlreadyBound);
        assert!(ragon_primary_store::status(home).unwrap().is_some());
        assert!((read(home, AUTH), read(home, RECORD)) == original);
        assert!(!home.join(UPDATE).exists());
    }
}

#[test]
fn legacy_homes_make_the_same_bound_sign_in() {
    for name in ["0.9.11.1-single", "0.9.11.1-two", "0.9.11.1-key"] {
        let dir = fixture(name);
        let home = dir.path();
        assert_eq!(adopt(home, local), AdoptionOutcome::Adopted, "{name}");
        let status = ragon_primary_store::status(home).unwrap().unwrap();
        assert_eq!(status.primary.primary_id, "primary");
        let account = name != "0.9.11.1-key";
        assert_eq!(status.user.as_deref(), account.then_some("fixture-account"));
        let update = read_sign_in_update(home).unwrap().unwrap();
        assert_eq!(update.session, account.then_some(27));
        assert_eq!(update.result, Some(AdoptionOutcome::Adopted));
        assert_eq!(home.join(ARCHIVE).exists(), name == "0.9.11.1-two");
        if home.join(ARCHIVE).exists() {
            let archive: Value = serde_json::from_slice(&read(home, ARCHIVE)).unwrap();
            assert!(archive.get("primary").is_none());
            assert!(archive.get("other").is_some());
        }
        let bytes = read(home, UPDATE);
        assert_eq!(adopt(home, unexpected), AdoptionOutcome::AlreadyBound);
        assert!(read(home, UPDATE) == bytes);
    }
}

#[test]
fn only_the_selected_primary_counts() {
    for change in ["mismatched-org", "bad-id", "single-key"] {
        let dir = fixture("0.9.11.1-two");
        let home = dir.path();
        let mut auth: Value = serde_json::from_slice(&read(home, AUTH)).unwrap();
        match change {
            "mismatched-org" => auth["entries"]["primary"] = auth["entries"]["other"].clone(),
            "bad-id" => {
                auth["active"] = json!("../other");
                auth["entries"]["../other"] = auth["entries"]["other"].clone();
            }
            _ => auth = json!({"OPENAI_API_KEY": "fixture-key"}),
        }
        write_json(home, AUTH, &auth);
        let before = read(home, AUTH);
        assert_eq!(adopt(home, unexpected), AdoptionOutcome::Refused);
        assert!(read(home, AUTH) == before);
        assert!(!home.join(RECORD).exists());
    }
}

#[test]
fn probe_runs_outside_the_lock_and_a_sign_out_wins() {
    let dir = fixture("0.9.11.1-two");
    let home = dir.path();
    assert_eq!(
        adopt(home, |request| {
            assert!(ragon_primary_store::sign_out_unbound(home)?);
            local(request)
        }),
        AdoptionOutcome::Superseded,
    );
    for file in [AUTH, RECORD, UPDATE, ARCHIVE] {
        assert!(!home.join(file).exists());
    }
}

#[test]
fn probe_runs_outside_the_lock_and_a_new_sign_in_wins() {
    let dir = fixture("0.9.11.1-two");
    let home = dir.path();
    let new_auth = json!({"OPENAI_API_KEY": "fixture-replacement"});
    assert_eq!(
        adopt(home, |request| {
            ragon_primary_store::replace(home, None, binding(), &new_auth, true)?;
            local(request)
        }),
        AdoptionOutcome::Superseded,
    );
    let current = ragon_primary_store::primary(home).unwrap().unwrap();
    let stored = ragon_primary_store::read_bound(home, &current)
        .unwrap()
        .unwrap();
    assert!(stored == new_auth);
    assert!(!home.join(ARCHIVE).exists());
    assert!(!home.join(UPDATE).exists());
}

#[test]
fn a_changed_credential_cancels_the_commit() {
    let dir = fixture("0.9.11.1-two");
    let home = dir.path();
    let before = read(home, AUTH);
    assert_eq!(
        adopt(home, |request| {
            let mut changed = before.clone();
            changed.push(b' ');
            fs::write(home.join(AUTH), changed)?;
            local(request)
        }),
        AdoptionOutcome::Superseded,
    );
    assert!(!home.join(RECORD).exists());
    assert!(read(home, AUTH).len() == before.len() + 1);
    assert!(read_sign_in_update(home).unwrap().unwrap().result.is_none());
}

#[test]
fn a_damaged_record_is_a_store_error() {
    let dir = fixture("0.9.11.1-two");
    let home = dir.path();
    fs::write(home.join(RECORD), b"{").unwrap();
    let result = adopt_sign_in_update(home, RELEASE, None, unexpected);
    assert!(
        result.is_err_and(
            |e| e.kind() == io::ErrorKind::InvalidData && e.to_string().contains(RECORD)
        )
    );
    assert!(!home.join(UPDATE).exists());
}

#[test]
fn a_primary_that_cannot_be_reached_can_be_tried_again() {
    let dir = fixture("0.9.11.1-two");
    let home = dir.path();
    assert_eq!(
        adopt(home, |_| Ok(AdoptionProof::NotReached)),
        AdoptionOutcome::NotReached
    );
    assert!(read_sign_in_update(home).unwrap().unwrap().result.is_none());
    assert_eq!(adopt(home, local), AdoptionOutcome::Adopted);
}

fn pin(home: &Path) {
    let path = home.join(PIN);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, b"fixture pin").unwrap();
}

#[test]
fn a_restored_pin_with_a_new_file_time_cannot_count() {
    let dir = fixture("0.9.11.1-two");
    let home = dir.path();
    let arrival = SystemTime::now() - Duration::from_secs(5);
    pin(home);
    snapshot_sign_in_update(home, RELEASE, Some(arrival)).unwrap();
    let seen = Cell::new(false);
    let result = adopt_sign_in_update(home, RELEASE, Some(arrival), |request| {
        seen.set(true);
        assert!(request.pin.is_none());
        Ok(AdoptionProof::Remote(binding()))
    })
    .unwrap();
    assert!(seen.get());
    assert_eq!(result, AdoptionOutcome::Refused);
    assert!(!home.join(RECORD).exists());
}

#[cfg(unix)]
#[test]
fn another_user_could_write_a_pin_folder() {
    use std::os::unix::fs::PermissionsExt;
    let dir = fixture("0.9.11.1-two");
    let home = dir.path();
    pin(home);
    let folder = home.join("nodes");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o777)).unwrap();
    assert_eq!(adopt(home, unexpected), AdoptionOutcome::Refused);
    assert_eq!(
        fs::metadata(folder).unwrap().permissions().mode() & 0o777,
        0o777
    );
}

#[cfg(unix)]
#[test]
fn a_link_to_the_credential_is_refused() {
    let dir = fixture("0.9.11.1-two");
    let home = dir.path();
    fs::rename(home.join(AUTH), home.join("other-file")).unwrap();
    std::os::unix::fs::symlink("other-file", home.join(AUTH)).unwrap();
    assert_eq!(adopt(home, unexpected), AdoptionOutcome::Refused);
    assert!(fs::symlink_metadata(home.join(AUTH)).unwrap().is_symlink());
}

#[test]
fn a_late_versioned_write_from_the_same_session_keeps_the_record_and_archive() {
    let dir = fixture("0.9.11.1-two");
    let home = dir.path();
    let mut legacy: Value = serde_json::from_slice(&read(home, AUTH)).unwrap();
    assert_eq!(adopt(home, local), AdoptionOutcome::Adopted);
    let previous = [read(home, RECORD), read(home, ARCHIVE), read(home, UPDATE)];
    legacy["entries"]["primary"]["tokens"]["access_token"] = json!("fixture-successor");
    write_json(home, AUTH, &legacy);
    assert_eq!(adopt(home, local), AdoptionOutcome::Adopted);
    assert!([read(home, RECORD), read(home, ARCHIVE), read(home, UPDATE)] == previous);
    let saved: Value = serde_json::from_slice(&read(home, AUTH)).unwrap();
    assert!(saved == legacy["entries"]["primary"]);
}

#[test]
fn a_late_versioned_write_cannot_undo_a_new_sign_in() {
    let dir = fixture("0.9.11.1-two");
    let home = dir.path();
    let legacy = read(home, AUTH);
    assert_eq!(adopt(home, local), AdoptionOutcome::Adopted);
    let previous = ragon_primary_store::primary(home).unwrap().unwrap();
    let replacement = json!({"OPENAI_API_KEY": "fixture-replacement"});
    let current =
        ragon_primary_store::replace(home, Some(&previous), binding(), &replacement, true).unwrap();
    fs::write(home.join(AUTH), &legacy).unwrap();
    assert_eq!(adopt(home, unexpected), AdoptionOutcome::Superseded);
    assert!(
        ragon_primary_store::read_bound(home, &current)
            .unwrap()
            .is_none()
    );
    assert!(read(home, AUTH) == legacy);
    assert!(!home.join(UPDATE).exists());
}

#[test]
fn the_pre_update_pin_is_the_only_remote_proof_input() {
    let dir = fixture("0.9.11.1-two");
    let home = dir.path();
    pin(home);
    let at = fs::metadata(home.join(PIN)).unwrap().modified().unwrap();
    let arrival = at + Duration::from_secs(5);
    let result = adopt_sign_in_update(home, RELEASE, Some(arrival), |request| {
        assert!(request.pin == Some(b"fixture pin".as_slice()));
        Ok(AdoptionProof::Remote(binding()))
    })
    .unwrap();
    assert_eq!(result, AdoptionOutcome::Adopted);
}

#[test]
fn a_new_pin_during_proof_leaves_the_original_snapshot() {
    let dir = fixture("0.9.11.1-two");
    let home = dir.path();
    pin(home);
    let at = fs::metadata(home.join(PIN)).unwrap().modified().unwrap();
    let arrival = at + Duration::from_secs(5);
    let observed = snapshot_sign_in_update(home, RELEASE, Some(arrival));
    assert!(observed.is_ok());
    let before = read(home, UPDATE);
    let result = adopt_sign_in_update(home, RELEASE, Some(arrival), |request| {
        assert!(request.pin == Some(b"fixture pin".as_slice()));
        fs::write(home.join(PIN), b"other fixture pin")?;
        Ok(AdoptionProof::Remote(binding()))
    })
    .unwrap();
    assert_eq!(result, AdoptionOutcome::Superseded);
    assert!(!home.join(RECORD).exists());
    assert!(read(home, UPDATE) == before);
}

#[test]
fn a_late_versioned_write_from_a_different_session_cannot_be_used() {
    let dir = fixture("0.9.11.1-two");
    let home = dir.path();
    let mut legacy: Value = serde_json::from_slice(&read(home, AUTH)).unwrap();
    assert_eq!(adopt(home, local), AdoptionOutcome::Adopted);
    let previous = [read(home, RECORD), read(home, ARCHIVE), read(home, UPDATE)];
    let payload = base64::Engine::encode(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
        br#"{"sub":"fixture-account","https://ragon.dev/auth":{"org":"primary","sid":28}}"#,
    );
    legacy["entries"]["primary"]["tokens"]["id_token"] =
        json!(format!("fixture.{payload}.unsigned"));
    write_json(home, AUTH, &legacy);
    assert_eq!(adopt(home, unexpected), AdoptionOutcome::Superseded);
    assert!(ragon_primary_store::status(home).unwrap().is_none());
    assert!([read(home, RECORD), read(home, ARCHIVE), read(home, UPDATE)] == previous);
}

#[test]
fn interrupted_writes_recover_the_old_state_and_can_adopt_again() {
    for completed_writes in 0..=4 {
        let dir = fixture("0.9.11.1-two");
        let home = dir.path();
        snapshot_sign_in_update(home, RELEASE, None).unwrap();
        let original = read(home, AUTH);
        let snap = read(home, UPDATE);
        let record = include_bytes!("fixtures/0.9.12-account/primary.json").as_slice();
        let legacy: Value = serde_json::from_slice(&original).unwrap();
        let pending = home.join(".sign-in-pending");
        fs::create_dir(&pending).unwrap();
        write_json(
            home,
            ".sign-in-pending/before.json",
            &json!({
                "next": record, "record": null, "credential": original, "history": null,
                "migration": { "update": snap, "archive": null }
            }),
        );
        let mut completed: Value = serde_json::from_slice(&snap).unwrap();
        completed["result"] = json!("adopted");
        for (file, bytes) in [
            (RECORD, record.to_vec()),
            (
                AUTH,
                serde_json::to_vec(&legacy["entries"]["primary"]).unwrap(),
            ),
            (
                ARCHIVE,
                serde_json::to_vec(&json!({"other": legacy["entries"]["other"]})).unwrap(),
            ),
            (UPDATE, serde_json::to_vec(&completed).unwrap()),
        ]
        .into_iter()
        .take(completed_writes)
        {
            fs::write(home.join(file), bytes).unwrap();
        }
        assert!(read_sign_in_update(home).unwrap().unwrap().result.is_none());
        assert_eq!(
            adopt(home, |request| {
                assert!(read(home, AUTH) == original);
                assert!(read(home, UPDATE) == snap);
                assert!(!home.join(RECORD).exists());
                assert!(!home.join(ARCHIVE).exists());
                local(request)
            }),
            AdoptionOutcome::Adopted
        );
        assert!(home.join(ARCHIVE).exists());
        assert_eq!(
            read_sign_in_update(home).unwrap().unwrap().result,
            Some(AdoptionOutcome::Adopted)
        );
    }
}

#[cfg(unix)]
fn mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(unix)]
#[test]
fn a_bound_home_is_not_judged_by_the_rules_of_an_adoption() {
    for (loose, to) in [("", 0o777), (AUTH, 0o666), (RECORD, 0o666)] {
        let dir = fixture("0.9.12-account");
        mode(&dir.path().join(loose), to);
        snapshot_sign_in_update(dir.path(), RELEASE, None).unwrap();
        let result = adopt_sign_in_update(dir.path(), RELEASE, None, unexpected);
        assert!(
            matches!(result, Ok(AdoptionOutcome::AlreadyBound)),
            "{loose}: {result:?}"
        );
        assert!(!dir.path().join(UPDATE).exists());
    }
}

#[cfg(unix)]
#[test]
fn a_home_without_a_credential_has_no_sign_in_whoever_can_write_it() {
    let dir = tempfile::tempdir().unwrap();
    mode(dir.path(), 0o777);
    assert_eq!(adopt(dir.path(), unexpected), AdoptionOutcome::NoSignIn);
    assert!(!dir.path().join(UPDATE).exists());
}

#[test]
fn a_home_with_no_active_entry_has_no_sign_in() {
    let others = json!({"other": {"OPENAI_API_KEY": "fixture-key"}});
    for auth in [
        json!({"version": 2, "active": "primary", "entries": {}}),
        json!({"version": 2, "active": null, "entries": {}}),
        // What the sign-out of 0.9.11.1 leaves while another primary's entry stays.
        json!({"version": 2, "active": null, "entries": others}),
        json!({"version": 2, "entries": others}),
        json!({"version": 2, "active": "primary", "entries": others}),
        json!({"version": 2, "active": "primary", "entries": {"primary": null}}),
        json!({"version": 2, "active": "primary"}),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        write_json(home, AUTH, &auth);
        let before = read(home, AUTH);
        snapshot_sign_in_update(home, RELEASE, None).unwrap();
        assert!(!home.join(UPDATE).exists(), "{auth}");
        assert_eq!(adopt(home, unexpected), AdoptionOutcome::NoSignIn, "{auth}");
        assert!(!home.join(UPDATE).exists() && !home.join(RECORD).exists());
        assert!(read(home, AUTH) == before);
    }
}

#[cfg(unix)]
#[test]
fn a_home_that_others_can_write_is_refused_for_good() {
    let dir = fixture("0.9.11.1-two");
    let home = dir.path();
    let before = read(home, AUTH);
    mode(home, 0o777);
    // A pin writer that runs next must find the evidence taken before it.
    snapshot_sign_in_update(home, RELEASE, None).unwrap();
    assert!(home.join(UPDATE).exists());
    assert_eq!(adopt(home, unexpected), AdoptionOutcome::Refused);
    // Somebody else may have written the file while that was possible.
    mode(home, 0o700);
    assert_eq!(adopt(home, unexpected), AdoptionOutcome::Refused);
    assert!(read(home, AUTH) == before && !home.join(RECORD).exists());
}

#[cfg(unix)]
#[test]
fn a_home_opened_to_others_during_the_proof_is_not_adopted() {
    let dir = fixture("0.9.11.1-two");
    let home = dir.path();
    assert_eq!(
        adopt(home, |request| {
            mode(home, 0o777);
            local(request)
        }),
        AdoptionOutcome::Superseded
    );
    assert!(!home.join(RECORD).exists());
}

/// Gives a user that is not this one `perm` on `path`; false where the file system has no such lists.
#[cfg(target_os = "linux")]
fn give_another_user(path: &Path, perm: u16) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let mut list = 2u32.to_le_bytes().to_vec();
    // The owner, a named user, the owning group, the mask and everybody else.
    for (tag, perm, id) in [
        (0x01u16, 7u16, u32::MAX),
        (0x02, perm, 4_000_000),
        (0x04, 5, u32::MAX),
        (0x10, 7, u32::MAX),
        (0x20, 0, u32::MAX),
    ] {
        list.extend(tag.to_le_bytes());
        list.extend(perm.to_le_bytes());
        list.extend(id.to_le_bytes());
    }
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: two NUL-terminated names and a buffer of the length stated.
    let set = unsafe {
        libc::setxattr(
            path.as_ptr(),
            c"system.posix_acl_access".as_ptr(),
            list.as_ptr().cast(),
            list.len(),
            0,
        )
    };
    let error = io::Error::last_os_error();
    assert!(
        set == 0 || error.raw_os_error() == Some(libc::ENOTSUP),
        "{error}"
    );
    set == 0
}

#[cfg(target_os = "linux")]
#[test]
fn another_user_may_read_the_home_but_not_write_it() {
    for (perm, expected) in [(5, AdoptionOutcome::Adopted), (7, AdoptionOutcome::Refused)] {
        let dir = fixture("0.9.11.1-two");
        if !give_another_user(dir.path(), perm) {
            return;
        }
        assert_eq!(adopt(dir.path(), local), expected, "{perm}");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn another_group_may_read_the_home_but_not_write_it() {
    let inherit = "file_inherit,directory_inherit";
    for (rights, expected) in [
        (
            "list,search,readattr,readextattr,readsecurity",
            AdoptionOutcome::Adopted,
        ),
        ("add_file", AdoptionOutcome::Refused),
        ("add_subdirectory", AdoptionOutcome::Refused),
        ("delete", AdoptionOutcome::Refused),
        ("delete_child", AdoptionOutcome::Refused),
        ("writeattr", AdoptionOutcome::Refused),
        ("writeextattr", AdoptionOutcome::Refused),
        ("writesecurity", AdoptionOutcome::Refused),
        ("chown", AdoptionOutcome::Refused),
    ] {
        let dir = fixture("0.9.11.1-two");
        let entry = format!("group:staff allow {rights},{inherit}");
        let set = std::process::Command::new("/bin/chmod")
            .args(["+a", &entry])
            .arg(dir.path())
            .status()
            .unwrap();
        assert!(set.success());
        assert_eq!(adopt(dir.path(), local), expected, "{rights}");
    }
}

/// A snapshot takes over the inherited entries of a home that others can write.
#[cfg(unix)]
#[test]
fn a_snapshot_that_others_can_write_refuses_and_stays() {
    use std::os::unix::fs::PermissionsExt;
    let dir = fixture("0.9.11.1-two");
    let home = dir.path();
    snapshot_sign_in_update(home, RELEASE, None).unwrap();
    fs::set_permissions(home.join(UPDATE), fs::Permissions::from_mode(0o666)).unwrap();
    let before = (read(home, AUTH), read(home, UPDATE));
    snapshot_sign_in_update(home, RELEASE, None).unwrap();
    assert_eq!(adopt(home, unexpected), AdoptionOutcome::Refused);
    assert!((read(home, AUTH), read(home, UPDATE)) == before);
    assert!(!home.join(RECORD).exists());
}

/// The installer's sandbox gives its group an inherited read entry on the whole home.
#[cfg(windows)]
#[test]
fn another_group_may_read_the_home_but_not_write_it() {
    for (rights, expected) in [
        ("RX", AdoptionOutcome::Adopted),
        ("M", AdoptionOutcome::Refused),
        ("WD", AdoptionOutcome::Refused),
        ("AD", AdoptionOutcome::Refused),
        ("DE", AdoptionOutcome::Refused),
        ("DC", AdoptionOutcome::Refused),
        ("WDAC", AdoptionOutcome::Refused),
        ("WO", AdoptionOutcome::Refused),
    ] {
        let dir = fixture("0.9.11.1-two");
        pin(dir.path());
        // S-1-5-32-546 is the guests' group; the entry reaches the files that are there already.
        let set = std::process::Command::new("icacls")
            .arg(dir.path())
            .args(["/grant", &format!("*S-1-5-32-546:(OI)(CI)({rights})")])
            .output()
            .unwrap();
        assert!(set.status.success());
        assert_eq!(adopt(dir.path(), local), expected, "{rights}");
    }
}

#[test]
fn a_sign_out_deletes_the_archive_and_the_result() {
    let dir = fixture("0.9.11.1-two");
    let home = dir.path();
    assert_eq!(adopt(home, local), AdoptionOutcome::Adopted);
    let stored = ragon_primary_store::primary(home).unwrap().unwrap();
    assert!(ragon_primary_store::sign_out(home, &stored).unwrap());
    for file in [AUTH, RECORD, UPDATE, ARCHIVE] {
        assert!(!home.join(file).exists(), "{file}");
    }
}

/// A stop between the two would leave a credential that nothing binds, which an adoption takes up.
#[cfg(target_os = "linux")]
#[test]
fn a_sign_out_removes_the_credential_before_its_record() {
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    let dir = fixture("0.9.12-account");
    let home = dir.path();
    let stored = ragon_primary_store::primary(home).unwrap().unwrap();
    let path = std::ffi::CString::new(home.as_os_str().as_bytes()).unwrap();
    // SAFETY: a new descriptor that the file owns from here on, and a NUL-terminated name.
    let mut watch = unsafe {
        let watch = libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC);
        assert!(watch >= 0);
        let watch = fs::File::from_raw_fd(watch);
        assert!(libc::inotify_add_watch(watch.as_raw_fd(), path.as_ptr(), libc::IN_DELETE) >= 0);
        watch
    };
    assert!(ragon_primary_store::sign_out(home, &stored).unwrap());
    let mut events = [0u8; 4096];
    let len = io::Read::read(&mut watch, &mut events).unwrap();
    let at = |name: &str| {
        events[..len]
            .windows(name.len())
            .position(|w| w == name.as_bytes())
    };
    assert!(at(AUTH).unwrap() < at(RECORD).unwrap());
}

#[test]
fn a_record_without_its_credential_is_no_sign_in() {
    let dir = fixture("0.9.12-account");
    fs::remove_file(dir.path().join(AUTH)).unwrap();
    assert_eq!(adopt(dir.path(), unexpected), AdoptionOutcome::NoSignIn);
}

#[test]
fn a_late_versioned_write_keeps_the_links_that_wait() {
    let dir = fixture("0.9.11.1-two");
    let home = dir.path();
    let legacy = read(home, AUTH);
    assert_eq!(adopt(home, local), AdoptionOutcome::Adopted);
    let waiting = home.join(".sign-in-kept/sync/device.toml");
    fs::create_dir_all(waiting.parent().unwrap()).unwrap();
    fs::write(&waiting, "device = \"fixture\"\nsecret = \"fixture\"\n").unwrap();
    fs::copy(home.join(RECORD), home.join(".sign-in-kept/primary.json")).unwrap();
    fs::write(home.join(AUTH), legacy).unwrap();
    assert_eq!(adopt(home, local), AdoptionOutcome::Adopted);
    assert!(waiting.exists());
}

#[test]
fn the_old_programs_lock_holds_the_commit_back() {
    let dir = fixture("0.9.11.1-two");
    let home = dir.path();
    let before = read(home, AUTH);
    fs::write(home.join("auth.json.lock"), b"").unwrap();
    let result = adopt_sign_in_update(home, RELEASE, None, local);
    assert!(result.is_err_and(|e| e.kind() == io::ErrorKind::TimedOut));
    assert!(read(home, AUTH) == before && !home.join(RECORD).exists());
}
