use super::*;

#[test]
fn only_the_kernels_normal_level_is_low_pressure() {
    assert_eq!(low_pressure("1"), Some(true));
    assert_eq!(low_pressure("2"), Some(false));
    assert_eq!(low_pressure("4"), Some(false));
    for unknown in ["", "0", "3", "-1", "x"] {
        assert_eq!(low_pressure(unknown), None, "{unknown}");
    }
}

#[test]
fn this_computer_says_its_pressure_and_which_boot_it_is() {
    let mut computer = Mac::new("/".into());
    assert!(computer.pressure().is_some());
    let boot = computer.boot();
    assert_ne!(boot, 0);
    assert_eq!(computer.boot(), boot);
    assert_eq!(
        boot_number("D8C2026C-C52C-4DE5-A0C2-84BC1C1A9AA1"),
        Some(0xD8C2_026C_C52C_4DE5)
    );
    assert_eq!(boot_number("D8C2"), None);
}

#[test]
fn what_macos_cannot_do_is_unavailable() {
    let mut computer = Mac::new("/".into());
    for control in [
        Control::LockedMemory,
        Control::MemoryPriority,
        Control::StartCheck,
        Control::LoadGuard,
        Control::HardwareReset,
        // The home is the system account's.
        Control::ServiceManager,
    ] {
        assert!(!computer.has(control), "{control:?}");
    }
    assert!(computer.has(Control::MemoryPressure));
    assert_eq!(computer.start_model(), RequestResult::Refused);
    assert_eq!(
        computer.escalate(Action::SoftwareReboot),
        RequestResult::Refused
    );
    assert_eq!(computer.unit(Service::Web), Unit::Unknown);
}

#[test]
fn a_look_does_not_disturb_the_update_and_sees_its_lock() {
    let folder = tempfile::tempdir().unwrap();
    let files = [folder.path().join("none"), folder.path().join("lock")];
    assert_eq!(is_locked(&files), Some(false));
    let lock = fs::File::create(&files[1]).unwrap();
    assert_eq!(is_locked(&files), Some(false));
    lock.try_lock().unwrap();
    assert_eq!(is_locked(&files), Some(true));
    // Another look took nothing: the update can still give it back and take it.
    lock.unlock().unwrap();
    assert_eq!(is_locked(&files), Some(false));
    lock.try_lock().unwrap();
    drop(lock);
    // A link in its place could lead anywhere.
    std::os::unix::fs::symlink(&files[1], &files[0]).unwrap();
    assert_eq!(is_locked(&files), None);
}
