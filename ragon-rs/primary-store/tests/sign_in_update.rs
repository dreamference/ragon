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
            "bad-id" => auth["active"] = json!("../other"),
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
