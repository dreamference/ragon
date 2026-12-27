//! Gaps in the 0.9.11 name client and store: how the client reads the service's answer, what a
//! failed call leaves in the state folder, damaged key and state files, and the store's rollback
//! when a write is refused.

#[path = "fixtures/public_targets.rs"]
mod public_targets;
use public_targets::TARGETS;
use ragon_names::client::{NodeNames, Transport};
use ragon_names::store::{Record, Store};
use std::cell::{Cell, RefCell};
use tempfile::TempDir;

const NOW: u64 = 1_800_000_000;
const A1: &str = TARGETS[0];
const A2: &str = TARGETS[1];
const DOC: &str = "192.0.2.1";

/// A temporary state folder; the guard removes it on drop, also when an assertion fails.
fn tmp() -> TempDir {
    tempfile::tempdir().unwrap()
}

/// Answers every call with the next canned reply; an empty queue is a transport error.
struct Canned(RefCell<Vec<Result<(u16, String), String>>>, Cell<usize>);
impl Transport for Canned {
    fn service(&self) -> Result<String, String> {
        Ok("https://names.test:443".into())
    }
    fn post(&self, _path: &str, _body: &str) -> Result<(u16, String), String> {
        self.1.set(self.1.get() + 1);
        let mut q = self.0.borrow_mut();
        if q.is_empty() { Err("connection refused".into()) } else { q.remove(0) }
    }
}
fn canned(v: Vec<Result<(u16, String), String>>) -> Canned { Canned(RefCell::new(v), Cell::new(0)) }
fn ok() -> Result<(u16, String), String> { Ok((200, "{\"ok\":true,\"fqdn\":\"box.example\"}".into())) }

/// A node that holds `box1` at A1 (claimed through a canned 200).
fn holding<'a>(dir: &TempDir, t: &'a Canned) -> NodeNames<'a> {
    let n = NodeNames { dir: dir.path().to_path_buf(), transport: t, airgapped_on: false };
    n.claim_with("box1", A1, NOW, |_| Ok(())).unwrap();
    n
}

#[test]
fn the_service_answer_is_read_strictly() {
    let big = format!("{{\"ok\":true,\"pad\":\"{}\"}}", "x".repeat(70 * 1024));
    let t = canned(vec![
        ok(),
        Ok((200, big)),
        Ok((200, "not json".into())),
        Ok((200, "{\"ok\":false,\"message\":\"nope\"}".into())),
        Ok((200, "{\"message\":\"no ok field\"}".into())),
        Ok((429, "{\"ok\":false,\"message\":\"slow down\"}".into())),
        Ok((500, "{\"ok\":false}".into())),
    ]);
    let d = tmp();
    let n = holding(&d, &t);
    assert!(n.update(A2, NOW + 1).unwrap_err().contains("too large"));
    assert!(n.update(A2, NOW + 2).unwrap_err().contains("answered 200 with no reason"));
    assert!(n.update(A2, NOW + 3).unwrap_err().contains("refused (200): nope"));
    assert!(n.update(A2, NOW + 4).unwrap_err().contains("refused (200): no ok field"));
    assert!(n.update(A2, NOW + 5).unwrap_err().contains("refused (429): slow down"));
    assert!(n.update(A2, NOW + 6).unwrap_err().contains("refused (500): no reason given"));
    assert_eq!(n.held().unwrap().address, A1, "no failed update changed the held address");
}

#[test]
fn a_failed_release_or_update_keeps_the_held_name() {
    let t = canned(vec![ok()]);
    let d = tmp();
    let n = holding(&d, &t);
    // The queue is empty now: every call is a transport error.
    assert!(n.update(A2, NOW + 1).unwrap_err().contains("connection refused"));
    assert!(n.release(NOW + 2).unwrap_err().contains("connection refused"));
    let held = n.held().unwrap();
    assert_eq!((held.name.as_str(), held.address.as_str()), ("box1", A1));
    t.0.borrow_mut().push(Ok((403, "{\"ok\":false,\"message\":\"not your name\"}".into())));
    assert!(n.release(NOW + 3).unwrap_err().contains("not your name"));
    assert!(n.held().is_some());
    t.0.borrow_mut().push(ok());
    assert!(n.release(NOW + 4).unwrap().contains("Released box1"));
    assert!(n.held().is_none());
}

#[test]
fn a_refused_first_claim_leaves_no_pending_file_so_another_name_can_be_tried() {
    let t = canned(vec![Ok((409, "{\"ok\":false,\"message\":\"taken\"}".into())), ok()]);
    let d = tmp();
    let n = NodeNames { dir: d.path().to_path_buf(), transport: &t, airgapped_on: false };
    assert!(n.claim_with("taken1", A1, NOW, |_| Ok(())).unwrap_err().contains("taken"));
    assert!(!n.dir.join("name.pending.json").exists());
    assert!(n.held().is_none());
    assert!(n.claim_with("free1", A1, NOW + 1, |_| Ok(())).unwrap().starts_with("Claimed"));
    assert_eq!(n.held().unwrap().name, "free1");
}

#[test]
fn a_damaged_key_or_state_file_is_an_error_not_a_fresh_start() {
    let t = canned(vec![ok()]);
    let d = tmp();
    let n = holding(&d, &t);
    let calls = t.1.get();
    let key = n.dir.join("name-key");
    let good = std::fs::read(&key).unwrap();
    // Wrong content (empty, not hex, too short, 33 bytes: the longest fixture is 66 bytes).
    for bad in ["", "zz", "abcd", &"ab".repeat(33)] {
        std::fs::write(&key, bad).unwrap();
        assert!(n.update(A2, NOW + 1).unwrap_err().contains("the name key file is damaged"), "key text {bad:?}");
        assert!(n.release(NOW + 1).unwrap_err().contains("the name key file is damaged"), "key text {bad:?}");
    }
    // A key file over the 128-byte cap is refused before it is parsed.
    std::fs::write(&key, "ab".repeat(100)).unwrap();
    assert!(n.update(A2, NOW + 1).unwrap_err().contains("file is too large"));
    assert!(n.release(NOW + 1).unwrap_err().contains("file is too large"));
    std::fs::write(&key, &good).unwrap();
    // A state file that does not parse is an error; a claim does not overwrite it.
    std::fs::write(n.dir.join("name.json"), "{\"name\":").unwrap();
    assert!(n.held().is_none());
    assert!(n.claim_with("other1", A1, NOW + 2, |_| Ok(())).unwrap_err().contains("EOF while parsing"));
    assert_eq!(std::fs::read_to_string(n.dir.join("name.json")).unwrap(), "{\"name\":");
    // A complete state record padded past the 4096-byte limit is refused too.
    let padded = format!("{{\"name\":\"box1\",\"address\":\"{A1}\"}}{}", " ".repeat(5000));
    std::fs::write(n.dir.join("name.json"), padded).unwrap();
    assert!(n.update(A2, NOW + 3).unwrap_err().contains("file is too large"));
    assert!(n.release(NOW + 3).unwrap_err().contains("file is too large"));
    assert_eq!(t.1.get(), calls, "no damaged file reached the service");
}

#[test]
fn a_key_that_is_a_directory_is_refused_and_not_replaced() {
    let t = canned(vec![ok()]);
    let d = tmp();
    let n = NodeNames { dir: d.path().to_path_buf(), transport: &t, airgapped_on: false };
    std::fs::create_dir_all(n.dir.join("name-key")).unwrap();
    assert!(n.claim_with("box1", A1, NOW, |_| Ok(())).is_err());
    assert!(n.dir.join("name-key").is_dir());
    assert!(n.held().is_none());
}

#[test]
fn a_refused_store_write_rolls_the_table_back() {
    let d = tmp();
    let path = d.path().join("names.json");
    let rec = |name: &str, address: &str| Record { name: name.into(), address: address.into(), public_key: "ab".into(), updated: 1 };
    let mut s = Store::open(path.clone()).unwrap();
    s.put(rec("alpha", "192.0.2.1")).unwrap();
    let before = std::fs::read_to_string(&path).unwrap();
    // 9 MiB of address text pushes the file past the 8 MiB store limit.
    let huge = "9".repeat(9 * 1024 * 1024);
    assert!(s.put(rec("bravo", &huge)).unwrap_err().contains("full"));
    assert!(s.get("bravo").is_none(), "a new name that did not persist is gone");
    assert_eq!(s.len(), 1);
    assert!(s.put(rec("alpha", &huge)).is_err());
    assert_eq!(s.get("alpha").unwrap().address, "192.0.2.1", "a replaced record is restored");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before, "the file was not touched");
    assert_eq!(Store::open(path).unwrap().len(), 1);
}

#[test]
fn a_store_write_that_cannot_publish_rolls_a_removal_back() {
    let d = tmp();
    let path = d.path().join("names.json");
    let rec = Record { name: "alpha".into(), address: DOC.into(), public_key: "ab".into(), updated: 1 };
    let mut s = Store::open(path.clone()).unwrap();
    s.put(rec).unwrap();
    // A directory in place of the file makes publishing fail whatever the process's privileges.
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert!(s.remove("alpha").is_err());
    assert_eq!(s.get("alpha").unwrap().address, DOC, "the record is back after the failed removal");
    assert_eq!(s.len(), 1);
}
