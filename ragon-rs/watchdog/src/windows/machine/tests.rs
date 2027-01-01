use super::*;
use std::fs::TryLockError;

#[test]
fn an_updates_lock_is_seen_and_not_taken() {
    let folder = tempfile::tempdir().unwrap();
    let files = ["one", "two"].map(|name| folder.path().join(name));
    assert_eq!(is_locked(&files), Some(false));
    let held = File::create(&files[1]).unwrap();
    assert_eq!(is_locked(&files), Some(false));
    held.lock().unwrap();
    assert_eq!(is_locked(&files), Some(true));
    held.unlock().unwrap();
    assert_eq!(is_locked(&files), Some(false));
    let update = File::open(&files[1]).unwrap();
    assert!(!matches!(update.try_lock(), Err(TryLockError::WouldBlock)));
    // A folder in the place of the file proves nothing.
    fs::create_dir(&files[0]).unwrap();
    assert_eq!(is_locked(&files), None);
}

#[test]
fn pressure_is_low_while_a_tenth_or_eight_gibibytes_are_free() {
    assert!(low_pressure(64 * GIB, 7 * GIB));
    assert!(!low_pressure(64 * GIB, 6 * GIB));
    assert!(low_pressure(512 * GIB, 8 * GIB));
    assert!(!low_pressure(512 * GIB, 8 * GIB - 1));
}

#[test]
fn windows_answers_every_question_of_this_file() {
    let home = tempfile::tempdir().unwrap();
    let mut machine = Windows::new(home.path().into()).unwrap();
    assert!(machine.has(Control::LockedMemory));
    assert!(machine.has(Control::MemoryPressure));
    assert!(!machine.has(Control::HardwareReset));
    assert_ne!(machine.boot(), 0);
    // An ordinary account and an administrator read nothing and restart nothing.
    machine.is_system = false;
    assert_eq!(machine.disk(), Readiness::Unknown);
    assert_eq!(machine.model(), Readiness::Unknown);
    assert!(!machine.has(Control::ServiceManager));
    for service in crate::SERVICES {
        assert_eq!(machine.unit(service), Unit::Unknown);
        assert_eq!(machine.restart(service, Unit::Dead), RequestResult::Refused);
    }
    machine.is_system = true;
    assert_ne!(machine.disk(), Readiness::Unknown);
    // Without the switch, still nothing.
    assert_eq!(machine.role(), Role::Unknown);
    assert_eq!(
        machine.restart(Service::Web, Unit::Dead),
        RequestResult::Refused
    );
}
