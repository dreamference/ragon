//! The settings lock runs in a separate process from the test that changes TMPDIR.

#![cfg(unix)]

/// #6315: whoever changes the user's settings file waits for the one that is changing it.
#[test]
fn the_users_settings_file_is_held_by_one_at_a_time() {
    let home = std::env::temp_dir().join(format!("ragon-airgapped-hold-{}", std::process::id()));
    let file = home.join(".config/dreamference/config.toml");
    let held = ragon_airgapped::hold_user_config(&file).expect("the lock is free");
    let (sender, receiver) = std::sync::mpsc::channel();
    let second = file.clone();
    let waiting = std::thread::spawn(move || sender.send(ragon_airgapped::hold_user_config(&second).is_some()));
    assert!(receiver.recv_timeout(std::time::Duration::from_millis(300)).is_err());
    drop(held);
    assert_eq!(receiver.recv_timeout(std::time::Duration::from_secs(5)), Ok(true));
    waiting.join().unwrap().unwrap();
    // Any other file, a repository's for one, has no lock and gets none beside it.
    let other = home.join("work/config.toml");
    assert!(ragon_airgapped::hold_user_config(&other).is_none() && !home.join("work").exists());
    std::fs::remove_dir_all(&home).unwrap();
}
