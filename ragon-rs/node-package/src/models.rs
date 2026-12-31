//! The sidecars' models in the node's model store (`ProgramData\Ragon\models`), kept for a rollback.
//!
//! [`crate::archive::stage`] unpacks new or changed models into `<store>/.incoming`. With the node's
//! service stopped (a running sidecar holds its model open), [`apply`] first writes the journal
//! `<store>/.rollback/journal.json` (which models it replaces and which it adds), then moves each
//! replaced model to `.rollback` and each incoming one into place: renames on one volume, never a
//! copy of gigabytes. When the new version is healthy, [`commit`] drops `.rollback`; when it is
//! not, or an update was cut short (the journal is still there), [`rollback`] puts every replaced
//! model back and removes the added ones. Every step can be repeated after a crash.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// New and changed models waiting for [`apply`].
pub const INCOMING: &str = ".incoming";
/// Replaced models, kept until [`commit`].
pub const ROLLBACK: &str = ".rollback";
/// The journal inside [`ROLLBACK`].
pub const JOURNAL: &str = "journal.json";
const STAGED_JOURNAL: &str = "journal.json.tmp";

fn join(root: &Path, rel: &str) -> PathBuf {
    rel.split('/').fold(root.to_path_buf(), |p, part| p.join(part))
}

fn journal(store: &Path) -> PathBuf {
    store.join(ROLLBACK).join(JOURNAL)
}

/// True when an update's models were applied and neither committed nor rolled back.
pub fn pending(store: &Path) -> bool {
    journal(store).is_file()
}

/// True when a pending journal has nothing to put back and nothing left to put in place: its [`apply`] only added
/// models, every one of them is a model file in the store, and [`ROLLBACK`] holds the journal alone. False for one
/// that cannot be read.
pub fn only_added(store: &Path) -> bool {
    let journal = std::fs::read(journal(store)).ok().and_then(|text| serde_json::from_slice::<Value>(&text).ok());
    // An `apply` cut short after its journal left the models it lists waiting in `.incoming`.
    let in_place = |rel: &Value| {
        rel.as_str().is_some_and(|rel| crate::manifest::kind_of(&format!("models/{rel}")).is_some() && join(store, rel).is_file())
    };
    journal.is_some_and(|v| {
        v["replaced"].as_array().is_some_and(Vec::is_empty) && v["added"].as_array().is_some_and(|added| added.iter().all(in_place))
    }) && std::fs::read_dir(store.join(ROLLBACK)).is_ok_and(|files| files.count() == 1)
}

fn rename(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("could not create {}: {e}", parent.display()))?;
    }
    std::fs::rename(from, to).map_err(|e| format!("could not move {} to {}: {e}", from.display(), to.display()))
}

fn publish_journal(store: &Path, text: &str) -> io::Result<()> {
    let rollback = store.join(ROLLBACK);
    let staged = rollback.join(STAGED_JOURNAL);
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&staged)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    #[cfg(unix)]
    {
        std::fs::rename(staged, rollback.join(JOURNAL))?;
        // Persist both the journal entry and the newly created rollback directory entry.
        std::fs::File::open(rollback)?.sync_all()?;
        std::fs::File::open(store)?.sync_all()
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};

        // Keep the verbatim path prefix for long Windows model-store paths.
        let rollback = std::fs::canonicalize(rollback)?;
        let from: Vec<u16> = rollback.join(STAGED_JOURNAL).as_os_str().encode_wide().chain([0]).collect();
        let to: Vec<u16> = rollback.join(JOURNAL).as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: both paths are NUL-terminated and live through the call.
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

/// The models waiting in `.incoming` (what [`crate::archive::stage`] unpacked), as store paths.
pub fn staged(store: &Path) -> Result<Vec<String>, String> {
    let incoming = store.join(INCOMING);
    if !incoming.exists() {
        return Ok(Vec::new());
    }
    Ok(crate::pack::walk(&incoming)?.into_iter().map(|(rel, _)| rel).collect())
}

/// Puts the incoming models in place (the node's service stopped). Refuses while an earlier
/// update's journal is pending: [`rollback`] it first.
pub fn apply(store: &Path, incoming: &[String]) -> Result<(), String> {
    if pending(store) {
        return Err(format!(
            "an earlier update's models were never committed or rolled back ({}); roll back first",
            journal(store).display()
        ));
    }
    for rel in incoming {
        if crate::manifest::kind_of(&format!("models/{rel}")).is_none() {
            return Err(format!("{rel} is not a path inside the model store"));
        }
        if !join(&store.join(INCOMING), rel).is_file() {
            return Err(format!("{rel} is not staged in {}", store.join(INCOMING).display()));
        }
    }
    let (replaced, added): (Vec<&String>, Vec<&String>) = incoming.iter().partition(|rel| join(store, rel).exists());
    let rollback = store.join(ROLLBACK);
    let _ = std::fs::remove_dir_all(&rollback);
    std::fs::create_dir_all(&rollback).map_err(|e| format!("could not create {}: {e}", rollback.display()))?;
    let text = serde_json::to_string_pretty(&json!({"replaced": replaced, "added": added})).expect("serializes");
    publish_journal(store, &text).map_err(|e| format!("could not publish the model journal: {e}"))?;
    for rel in &replaced {
        rename(&join(store, rel), &join(&rollback, rel))?;
    }
    for rel in incoming {
        rename(&join(&store.join(INCOMING), rel), &join(store, rel))?;
    }
    let _ = std::fs::remove_dir_all(store.join(INCOMING));
    Ok(())
}

/// The new version is healthy: the replaced models are no longer needed.
pub fn commit(store: &Path) -> Result<(), String> {
    let _ = std::fs::remove_dir_all(store.join(INCOMING));
    match std::fs::remove_dir_all(store.join(ROLLBACK)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("could not remove {}: {e}", store.join(ROLLBACK).display())),
    }
}

/// Puts the store back as it was before [`apply`]: replaced models back, added ones removed.
/// Without a journal there is nothing to undo. Returns how many models were put back.
pub fn rollback(store: &Path) -> Result<usize, String> {
    let _ = std::fs::remove_dir_all(store.join(INCOMING));
    let staged = store.join(ROLLBACK).join(STAGED_JOURNAL);
    if let Err(e) = std::fs::remove_file(&staged)
        && e.kind() != io::ErrorKind::NotFound
    {
        return Err(format!("could not remove {}: {e}", staged.display()));
    }
    let bytes = match std::fs::read(journal(store)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(format!("could not read {}: {e}", journal(store).display())),
    };
    let v: Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        // The journal is written whole before any model moves, so a torn one (power cut while it
        // was being written) beside nothing else in `.rollback` means no model was touched:
        // drop it, or `pending` stays true and no later update can ever apply.
        Err(_) if std::fs::read_dir(store.join(ROLLBACK)).is_ok_and(|d| d.count() == 1) => {
            std::fs::remove_dir_all(store.join(ROLLBACK)).map_err(|e| format!("could not remove {}: {e}", store.join(ROLLBACK).display()))?;
            return Ok(0);
        }
        Err(e) => return Err(format!("the model journal is not JSON: {e}")),
    };
    let list = |key: &str| -> Vec<String> {
        v.get(key)
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default()
    };
    let safe = |rel: &String| crate::manifest::kind_of(&format!("models/{rel}")).is_some();
    let rollback = store.join(ROLLBACK);
    for rel in list("added").iter().filter(|r| safe(r)) {
        let live = join(store, rel);
        if live.exists() {
            std::fs::remove_file(&live).map_err(|e| format!("could not remove {}: {e}", live.display()))?;
        }
    }
    let mut restored = 0;
    for rel in list("replaced").iter().filter(|r| safe(r)) {
        let (kept, live) = (join(&rollback, rel), join(store, rel));
        // Not moved aside yet (cut short before): the live file is still the old one.
        if !kept.exists() {
            continue;
        }
        if live.exists() {
            std::fs::remove_file(&live).map_err(|e| format!("could not remove {}: {e}", live.display()))?;
        }
        rename(&kept, &live)?;
        restored += 1;
    }
    std::fs::remove_dir_all(&rollback).map_err(|e| format!("could not remove {}: {e}", rollback.display()))?;
    Ok(restored)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> PathBuf {
        let nanos = crate::unique_suffix();
        let dir = std::env::temp_dir().join(format!("ragon-models-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(dir.join("whisper")).unwrap();
        std::fs::write(dir.join("whisper/small.bin"), b"old").unwrap();
        std::fs::create_dir_all(dir.join(".incoming/whisper")).unwrap();
        std::fs::create_dir_all(dir.join(".incoming/clip")).unwrap();
        std::fs::write(dir.join(".incoming/whisper/small.bin"), b"new").unwrap();
        std::fs::write(dir.join(".incoming/clip/vit.onnx"), b"onnx").unwrap();
        dir
    }

    fn incoming() -> Vec<String> {
        vec!["whisper/small.bin".into(), "clip/vit.onnx".into()]
    }

    #[test]
    fn apply_then_commit_keeps_the_new_models_only() {
        let s = store();
        assert_eq!(staged(&s).unwrap(), vec!["clip/vit.onnx".to_string(), "whisper/small.bin".to_string()]);
        apply(&s, &incoming()).unwrap();
        assert!(pending(&s));
        assert_eq!(std::fs::read(s.join("whisper/small.bin")).unwrap(), b"new");
        assert_eq!(std::fs::read(s.join(".rollback/whisper/small.bin")).unwrap(), b"old");
        commit(&s).unwrap();
        assert!(!pending(&s) && !s.join(ROLLBACK).exists() && !s.join(INCOMING).exists());
        assert_eq!(std::fs::read(s.join("clip/vit.onnx")).unwrap(), b"onnx");
        std::fs::remove_dir_all(s).unwrap();
    }

    #[test]
    fn rollback_puts_the_old_models_back_and_removes_the_added_ones() {
        let s = store();
        apply(&s, &incoming()).unwrap();
        assert_eq!(rollback(&s).unwrap(), 1);
        assert_eq!(std::fs::read(s.join("whisper/small.bin")).unwrap(), b"old");
        assert!(!s.join("clip/vit.onnx").exists());
        assert!(!pending(&s));
        // Nothing left to undo: a second rollback is harmless.
        assert_eq!(rollback(&s).unwrap(), 0);
        std::fs::remove_dir_all(s).unwrap();
    }

    #[test]
    fn an_update_cut_short_after_the_journal_rolls_back_cleanly() {
        let s = store();
        // The journal was written and the old model moved aside; the new one never arrived.
        std::fs::create_dir_all(s.join(".rollback/whisper")).unwrap();
        std::fs::write(s.join(".rollback/journal.json"), r#"{"replaced":["whisper/small.bin"],"added":["clip/vit.onnx"]}"#).unwrap();
        std::fs::rename(s.join("whisper/small.bin"), s.join(".rollback/whisper/small.bin")).unwrap();
        assert!(apply(&s, &incoming()).unwrap_err().contains("roll back first"));
        assert_eq!(rollback(&s).unwrap(), 1);
        assert_eq!(std::fs::read(s.join("whisper/small.bin")).unwrap(), b"old");
        assert!(!s.join(INCOMING).exists());
        std::fs::remove_dir_all(s).unwrap();
    }

    #[test]
    fn rollback_before_the_first_model_move_keeps_the_live_model() {
        let s = store();
        std::fs::create_dir_all(s.join(ROLLBACK)).unwrap();
        std::fs::write(
            journal(&s),
            r#"{"replaced":["whisper/small.bin"],"added":["clip/vit.onnx"]}"#,
        )
        .unwrap();

        assert_eq!(rollback(&s).unwrap(), 0);
        assert_eq!(std::fs::read(s.join("whisper/small.bin")).unwrap(), b"old");
        assert!(!s.join("clip/vit.onnx").exists());
        assert!(!s.join(INCOMING).exists());
        assert!(!pending(&s));
        std::fs::remove_dir_all(s).unwrap();
    }

    #[test]
    fn apply_records_replaced_and_added_models_in_the_on_disk_journal() {
        let s = store();
        apply(&s, &incoming()).unwrap();

        let text = std::fs::read_to_string(journal(&s)).unwrap();
        let saved: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(saved["replaced"], json!(["whisper/small.bin"]));
        assert_eq!(saved["added"], json!(["clip/vit.onnx"]));
        std::fs::remove_dir_all(s).unwrap();
    }

    #[test]
    fn only_a_journal_with_nothing_to_put_back_counts_as_only_added() {
        let s = store();
        assert!(!only_added(&s), "no journal");
        apply(&s, &["clip/vit.onnx".into()]).unwrap();
        assert!(only_added(&s));
        std::fs::write(s.join(".rollback/kept.bin"), b"old").unwrap();
        assert!(!only_added(&s), "a file is kept");
        std::fs::remove_file(s.join(".rollback/kept.bin")).unwrap();
        for text in [r#"{"replaced":["whisper/small.bin"],"added":[]}"#, r#"{"replaced":[]}"#, r#"{"added":[]}"#, r#"{"replaced":[]"#] {
            std::fs::write(journal(&s), text).unwrap();
            assert!(!only_added(&s), "{text}");
        }
        std::fs::remove_dir_all(s).unwrap();
    }

    #[test]
    fn a_journal_whose_added_models_are_not_all_valid_and_in_the_store_does_not_count_as_only_added() {
        let s = store();
        apply(&s, &["clip/vit.onnx".into()]).unwrap();
        let outside = s.with_extension("outside");
        std::fs::write(&outside, b"not a model").unwrap();
        let escape = format!("../{}", outside.file_name().unwrap().to_str().unwrap());
        for added in [
            // Cut short before the model moved in, and between two models.
            json!(["clip/missing.onnx"]),
            json!(["clip/vit.onnx", "clip/missing.onnx"]),
            json!(["clip"]),
            json!([escape]),
            json!([1]),
        ] {
            std::fs::write(journal(&s), json!({"replaced": [], "added": added}).to_string()).unwrap();
            assert!(!only_added(&s), "{added}");
        }
        std::fs::write(journal(&s), json!({"replaced": [], "added": ["clip/vit.onnx"]}).to_string()).unwrap();
        assert!(only_added(&s));
        std::fs::remove_file(outside).unwrap();
        std::fs::remove_dir_all(s).unwrap();
    }

    #[test]
    fn a_torn_journal_with_nothing_moved_does_not_block_every_later_update() {
        let s = store();
        std::fs::create_dir_all(s.join(ROLLBACK)).unwrap();
        std::fs::write(s.join(".rollback/journal.json"), r#"{"replaced":["whisper/sm"#).unwrap();
        assert!(pending(&s));
        assert_eq!(rollback(&s).unwrap(), 0);
        assert!(!pending(&s));
        assert_eq!(std::fs::read(s.join("whisper/small.bin")).unwrap(), b"old");
        std::fs::remove_dir_all(s).unwrap();
    }

    #[test]
    fn a_journal_that_cannot_be_read_is_an_error_and_keeps_the_rollback_copies() {
        let s = store();
        let saved = s.join(ROLLBACK);
        std::fs::create_dir_all(&saved).unwrap();
        std::fs::write(saved.join("keep.bin"), b"older").unwrap();
        // Not UTF-8: the journal is there but cannot be read as text.
        std::fs::write(journal(&s), [0xff, 0xfe]).unwrap();

        let result = rollback(&s);
        assert!(result.is_err(), "{result:?}");
        assert!(saved.join("keep.bin").exists());
        assert!(pending(&s));

        // Nor can a folder be read in its place.
        std::fs::remove_file(journal(&s)).unwrap();
        std::fs::create_dir(journal(&s)).unwrap();
        let result = rollback(&s);
        assert!(result.is_err(), "{result:?}");
        assert!(saved.join("keep.bin").exists());
        std::fs::remove_dir_all(s).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_journal_is_published_whole_and_never_rewritten_in_place() {
        let s = store();
        std::fs::create_dir_all(s.join(ROLLBACK)).unwrap();
        std::fs::write(journal(&s), "old").unwrap();
        // A second name for the old file: a write in place would change what it reads.
        std::fs::hard_link(journal(&s), s.join("seen")).unwrap();

        publish_journal(&s, "new").unwrap();

        let seen = std::fs::read_to_string(s.join("seen")).unwrap();
        let live = std::fs::read_to_string(journal(&s)).unwrap();
        let staged = s.join(ROLLBACK).join(STAGED_JOURNAL).exists();
        std::fs::remove_dir_all(s).unwrap();
        assert_eq!((seen.as_str(), live.as_str(), staged), ("old", "new", false));
    }

    #[test]
    fn a_leftover_staging_journal_does_not_block_rollback() {
        let s = store();
        let saved = s.join(ROLLBACK);
        std::fs::create_dir_all(&saved).unwrap();
        std::fs::write(saved.join(STAGED_JOURNAL), b"staged").unwrap();
        assert!(!pending(&s));
        std::fs::write(saved.join(JOURNAL), b"{").unwrap();

        let result = rollback(&s);
        let pending_after = pending(&s);
        let live = std::fs::read(s.join("whisper/small.bin")).unwrap();
        std::fs::remove_dir_all(s).unwrap();

        assert_eq!(result, Ok(0));
        assert!(!pending_after);
        assert_eq!(live, b"old");
    }

    #[test]
    fn apply_refuses_a_path_outside_the_store_or_not_staged() {
        let s = store();
        assert!(apply(&s, &["../evil".into()]).unwrap_err().contains("not a path"));
        assert!(apply(&s, &["whisper/missing.bin".into()]).unwrap_err().contains("not staged"));
        assert!(!pending(&s));
        std::fs::remove_dir_all(s).unwrap();
    }

    #[test]
    fn a_journal_naming_paths_outside_the_store_is_not_followed() {
        let s = store();
        let outside = s.parent().unwrap().join(format!("outside-{}", crate::unique_suffix()));
        std::fs::write(&outside, b"keep").unwrap();
        let name = outside.file_name().unwrap().to_str().unwrap();
        std::fs::create_dir_all(s.join(".rollback")).unwrap();
        let journal = format!(r#"{{"replaced":["../{name}"],"added":["../{name}","whisper/../../{name}"]}}"#);
        std::fs::write(s.join(".rollback/journal.json"), journal).unwrap();
        assert_eq!(rollback(&s).unwrap(), 0);
        assert_eq!(std::fs::read(&outside).unwrap(), b"keep");
        assert!(!pending(&s));
        std::fs::remove_file(outside).unwrap();
        std::fs::remove_dir_all(s).unwrap();
    }

    #[test]
    fn commit_and_staged_with_nothing_to_do_are_harmless() {
        let s = store();
        std::fs::remove_dir_all(s.join(".incoming")).unwrap();
        assert_eq!(staged(&s).unwrap(), Vec::<String>::new());
        commit(&s).unwrap();
        commit(&s).unwrap();
        assert!(!pending(&s));
        std::fs::remove_dir_all(s).unwrap();
    }

    #[test]
    fn rollback_without_a_journal_undoes_nothing_and_clears_the_staging_dir() {
        let store = store();
        assert_eq!(rollback(&store).unwrap(), 0);
        assert!(!store.join(INCOMING).exists());
        assert_eq!(std::fs::read(store.join("whisper/small.bin")).unwrap(), b"old");
        assert!(commit(&store).is_ok(), "commit with no rollback dir is fine");
    }

    #[test]
    fn a_journal_that_is_not_json_fails_the_rollback_and_keeps_the_kept_models() {
        let store = store();
        std::fs::create_dir_all(store.join(ROLLBACK)).unwrap();
        std::fs::write(store.join(ROLLBACK).join(JOURNAL), b"{not json").unwrap();
        std::fs::create_dir_all(store.join(ROLLBACK).join("whisper")).unwrap();
        std::fs::write(store.join(ROLLBACK).join("whisper/small.bin"), b"older").unwrap();
        let err = rollback(&store).unwrap_err();
        assert!(err.contains("not JSON"), "{err}");
        // The journal is kept, so the next start sees the update as still pending.
        assert!(pending(&store));
        assert_eq!(std::fs::read(store.join(ROLLBACK).join("whisper/small.bin")).unwrap(), b"older");
    }

    #[test]
    fn rollback_ignores_journal_entries_that_are_not_model_paths() {
        let store = store();
        let outside = store.parent().unwrap().join(format!("outside-{}", crate::unique_suffix()));
        std::fs::write(&outside, b"keep").unwrap();
        let rel = format!("../{}", outside.file_name().unwrap().to_string_lossy());
        std::fs::create_dir_all(store.join(ROLLBACK)).unwrap();
        let journal = serde_json::json!({"added": [rel], "replaced": []});
        std::fs::write(store.join(ROLLBACK).join(JOURNAL), journal.to_string()).unwrap();
        assert_eq!(rollback(&store).unwrap(), 0);
        assert_eq!(std::fs::read(&outside).unwrap(), b"keep");
        let _ = std::fs::remove_file(&outside);
    }

    #[test]
    fn rollback_never_touches_a_journal_path_outside_the_store() {
        let s = store();
        let outside = s.parent().unwrap().join(format!("outside-{}", crate::unique_suffix()));
        std::fs::write(&outside, b"keep").unwrap();
        let name = outside.file_name().unwrap().to_string_lossy().to_string();
        std::fs::create_dir_all(s.join(ROLLBACK)).unwrap();
        let journal_text = format!(r#"{{"replaced":["../{name}"],"added":["../{name}","whisper/../../{name}"]}}"#);
        std::fs::write(journal(&s), journal_text).unwrap();
        assert_eq!(rollback(&s).unwrap(), 0);
        assert_eq!(std::fs::read(&outside).unwrap(), b"keep");
        assert!(!pending(&s));
        std::fs::remove_file(outside).unwrap();
        std::fs::remove_dir_all(s).unwrap();
    }

    #[test]
    fn a_rollback_cut_short_after_restoring_is_finished_by_the_next_one() {
        let s = store();
        apply(&s, &incoming()).unwrap();
        // The first rollback put the old model back and removed the added one, then died before
        // dropping `.rollback`: the journal is still there.
        std::fs::remove_file(s.join("clip/vit.onnx")).unwrap();
        std::fs::remove_file(s.join("whisper/small.bin")).unwrap();
        std::fs::rename(s.join(".rollback/whisper/small.bin"), s.join("whisper/small.bin")).unwrap();
        assert!(pending(&s));
        assert_eq!(rollback(&s).unwrap(), 0);
        assert_eq!(std::fs::read(s.join("whisper/small.bin")).unwrap(), b"old");
        assert!(!pending(&s) && !s.join(ROLLBACK).exists());
        std::fs::remove_dir_all(s).unwrap();
    }

    #[test]
    fn an_apply_cut_short_between_two_moves_rolls_back_to_the_old_store() {
        let s = store();
        apply(&s, &incoming()).unwrap();
        // Undo the last move by hand: the added model is back in `.incoming`, never in place.
        std::fs::create_dir_all(s.join(".incoming/clip")).unwrap();
        std::fs::rename(s.join("clip/vit.onnx"), s.join(".incoming/clip/vit.onnx")).unwrap();
        assert!(pending(&s));
        assert_eq!(rollback(&s).unwrap(), 1);
        assert_eq!(std::fs::read(s.join("whisper/small.bin")).unwrap(), b"old");
        assert!(!s.join("clip/vit.onnx").exists() && !s.join(INCOMING).exists());
        std::fs::remove_dir_all(s).unwrap();
    }

    #[test]
    fn commit_and_staged_are_harmless_on_a_store_with_nothing_to_do() {
        let s = store();
        std::fs::remove_dir_all(s.join(INCOMING)).unwrap();
        assert!(staged(&s).unwrap().is_empty());
        commit(&s).unwrap();
        commit(&s).unwrap();
        assert!(!pending(&s));
        assert_eq!(rollback(&s).unwrap(), 0);
        assert_eq!(std::fs::read(s.join("whisper/small.bin")).unwrap(), b"old");
        std::fs::remove_dir_all(s).unwrap();
    }

    #[test]
    fn a_failed_apply_leaves_the_live_models_alone() {
        let s = store();
        let mixed = vec!["whisper/small.bin".to_string(), "whisper/missing.bin".to_string()];
        assert!(apply(&s, &mixed).unwrap_err().contains("not staged"));
        assert_eq!(std::fs::read(s.join("whisper/small.bin")).unwrap(), b"old");
        assert!(!pending(&s) && !s.join(ROLLBACK).exists());
        assert!(s.join(".incoming/whisper/small.bin").is_file());
        std::fs::remove_dir_all(s).unwrap();
    }

    #[test]
    fn a_stale_rollback_folder_without_a_journal_is_replaced_by_the_next_apply() {
        let s = store();
        std::fs::create_dir_all(s.join(".rollback")).unwrap();
        std::fs::write(s.join(".rollback/leftover"), b"x").unwrap();
        assert!(!pending(&s));
        apply(&s, &incoming()).unwrap();
        assert!(!s.join(".rollback/leftover").exists());
        assert!(pending(&s));
        assert_eq!(rollback(&s).unwrap(), 1);
        std::fs::remove_dir_all(s).unwrap();
    }
}

#[cfg(test)]
mod gap_tests {
    use super::*;

    fn dir() -> PathBuf {
        let d = std::env::temp_dir().join(format!("ragon-models-gap-{}-{}", std::process::id(), crate::unique_suffix()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn nothing_staged_nothing_pending_and_rollback_or_commit_do_nothing() {
        let s = dir();
        assert!(staged(&s).unwrap().is_empty());
        assert!(!pending(&s));
        assert_eq!(rollback(&s).unwrap(), 0, "no journal: nothing to undo");
        commit(&s).unwrap();
        commit(&s).unwrap(); // a second commit is not an error
        std::fs::remove_dir_all(s).unwrap();
    }

    #[test]
    fn rollback_without_a_journal_still_clears_what_was_staged() {
        let s = dir();
        std::fs::create_dir_all(s.join(INCOMING).join("clip")).unwrap();
        std::fs::write(s.join(INCOMING).join("clip/vit.onnx"), b"x").unwrap();
        assert_eq!(rollback(&s).unwrap(), 0);
        assert!(!s.join(INCOMING).exists());
        std::fs::remove_dir_all(s).unwrap();
    }

    #[test]
    fn a_journal_that_is_not_json_is_an_error_and_keeps_the_rollback_copies() {
        let s = dir();
        std::fs::create_dir_all(s.join(ROLLBACK)).unwrap();
        std::fs::write(s.join(ROLLBACK).join(JOURNAL), b"{not json").unwrap();
        std::fs::write(s.join(ROLLBACK).join("keep.bin"), b"old").unwrap();
        assert!(pending(&s));
        let err = rollback(&s).unwrap_err();
        assert!(err.contains("not JSON"), "{err}");
        assert!(s.join(ROLLBACK).join("keep.bin").exists(), "the saved models are not thrown away");
        std::fs::remove_dir_all(s).unwrap();
    }

    #[test]
    fn rollback_ignores_journal_paths_outside_the_store_and_never_deletes_them() {
        let s = dir();
        let outside = s.join("outside.txt");
        std::fs::write(&outside, b"precious").unwrap();
        std::fs::create_dir_all(s.join(ROLLBACK)).unwrap();
        let journal_text = r#"{"added":["../outside.txt","/etc/passwd"],"replaced":["../outside.txt"]}"#;
        std::fs::write(s.join(ROLLBACK).join(JOURNAL), journal_text).unwrap();
        assert_eq!(rollback(&s).unwrap(), 0);
        assert_eq!(std::fs::read(&outside).unwrap(), b"precious");
        assert!(!pending(&s), "the journal is cleared once handled");
        std::fs::remove_dir_all(s).unwrap();
    }

    #[test]
    fn a_journal_missing_its_lists_rolls_back_as_empty() {
        let s = dir();
        std::fs::create_dir_all(s.join(ROLLBACK)).unwrap();
        std::fs::write(s.join(ROLLBACK).join(JOURNAL), "{}").unwrap();
        assert_eq!(rollback(&s).unwrap(), 0);
        assert!(!s.join(ROLLBACK).exists());
        std::fs::remove_dir_all(s).unwrap();
    }

    #[test]
    fn commit_after_apply_makes_a_second_apply_possible() {
        let s = dir();
        std::fs::create_dir_all(s.join(INCOMING).join("whisper")).unwrap();
        std::fs::write(s.join(INCOMING).join("whisper/small.bin"), b"v1").unwrap();
        apply(&s, &["whisper/small.bin".to_string()]).unwrap();
        assert!(apply(&s, &["whisper/small.bin".to_string()]).is_err(), "pending journal blocks it");
        commit(&s).unwrap();
        std::fs::create_dir_all(s.join(INCOMING).join("whisper")).unwrap();
        std::fs::write(s.join(INCOMING).join("whisper/small.bin"), b"v2").unwrap();
        apply(&s, &["whisper/small.bin".to_string()]).unwrap();
        assert_eq!(std::fs::read(s.join("whisper/small.bin")).unwrap(), b"v2");
        assert_eq!(rollback(&s).unwrap(), 1);
        assert_eq!(std::fs::read(s.join("whisper/small.bin")).unwrap(), b"v1");
        std::fs::remove_dir_all(s).unwrap();
    }
}
