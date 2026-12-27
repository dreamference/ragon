//! More of `FileWriter` than its contract tests in `files.rs`: what a long life and a bad disk do to the
//! files (tracker #4850).

use ragon_log::telemetry::otlp::encode_batch;
use ragon_log::telemetry::{COUNTERS_FILE, Limits, Operation, Outcome, Record, TraceContext};
use ragon_telemetry_store::{Batch, FileWriter};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

const DAY_MS: u64 = 86_400_000;
const T0: u64 = 1_800_000_000_000;

fn spans(n: usize) -> Batch {
    let span = |_| {
        let turn = Operation::registered("web", "web.turn").unwrap();
        let context = TraceContext::root().unwrap();
        Record::span(turn, &context, None, T0 * 1_000_000, 1_000, Outcome::Ok)
    };
    Batch {
        records: (0..n).map(span).collect(),
    }
}

fn line_bytes(batch: &Batch) -> u64 {
    encode_batch(&batch.records).0.unwrap().len() as u64 + 1
}

fn store_dir() -> (tempfile::TempDir, PathBuf) {
    let logs = tempfile::tempdir().unwrap();
    let dir = logs.path().join("telemetry");
    fs::create_dir(&dir).unwrap();
    (logs, dir)
}

fn names(dir: &Path) -> Vec<String> {
    let entries = fs::read_dir(dir.join("otlp")).unwrap();
    let mut names: Vec<String> = entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn dropped(dir: &Path) -> Value {
    let text = fs::read(dir.join(COUNTERS_FILE)).unwrap();
    serde_json::from_slice::<Value>(&text).unwrap()["dropped"].clone()
}

/// A reader that remembers a segment by its number would take the new one for the one it has read.
#[test]
fn a_number_is_not_used_again_when_every_segment_is_gone() {
    let (_logs, dir) = store_dir();
    let batch = spans(1);
    let one_line = Limits {
        trace_bytes: line_bytes(&batch),
        segment_bytes: line_bytes(&batch),
        ..Limits::default()
    };
    let mut writer = FileWriter::open(&dir, one_line, T0).unwrap();
    for number in 1..=3 {
        assert_eq!(writer.write(&batch, T0).len(), 1);
        assert_eq!(names(&dir), [format!("traces-{T0}-{number:06}.jsonl")]);
    }
}

/// A name without padding is one of ours too: its file goes, not only its place in the list.
#[test]
fn a_segment_without_padding_in_its_name_is_removed_from_the_disk() {
    let (_logs, dir) = store_dir();
    fs::create_dir(dir.join("otlp")).unwrap();
    let (line, _) = encode_batch(&spans(3).records);
    let old = dir.join("otlp/traces-5-7.jsonl");
    fs::write(&old, line.unwrap() + "\n").unwrap();
    let mut writer = FileWriter::open(&dir, Limits::default(), T0).unwrap();
    writer.expire(T0);
    assert!(!old.exists());
    writer.write(&spans(1), T0);
    assert_eq!(names(&dir), [format!("traces-{T0}-000008.jsonl")]);
    writer.close().unwrap();
    assert_eq!(dropped(&dir)["expired"], 3);
}

/// What has to go and cannot stops the writing, so nothing is kept past its time without a word. The next
/// batch after the repair is stored.
#[cfg(unix)]
#[test]
fn an_expired_segment_that_cannot_be_removed_stops_the_writing_until_it_can() {
    use std::os::unix::fs::PermissionsExt;
    let (_logs, dir) = store_dir();
    let mut writer = FileWriter::open(&dir, Limits::default(), T0).unwrap();
    writer.write(&spans(4), T0);
    let mode = |mode| {
        fs::set_permissions(dir.join("otlp"), fs::Permissions::from_mode(mode)).unwrap();
    };
    mode(0o500);
    let later = T0 + 14 * DAY_MS;
    assert!(writer.write(&spans(2), later).is_empty());
    writer.expire(later);
    assert_eq!(names(&dir), [format!("traces-{T0}-000001.jsonl")]);
    mode(0o700);
    assert_eq!(writer.write(&spans(1), later).len(), 1);
    assert_eq!(names(&dir), [format!("traces-{later}-000002.jsonl")]);
    writer.close().unwrap();
    assert_eq!(dropped(&dir)["storage_error"], 2);
    assert_eq!(dropped(&dir)["expired"], 4);
}

/// On a full disk a file can still be made, and nothing goes into it.
#[cfg(unix)]
#[test]
fn a_full_disk_does_not_fill_the_folder_with_empty_segments() {
    const DIR: &str = "RAGON_TEST_FULL_DISK_DIR";
    let name = "a_full_disk_does_not_fill_the_folder_with_empty_segments";
    let Some(dir) = std::env::var_os(DIR).map(PathBuf::from) else {
        // The limit holds for a whole process, so it is one of its own.
        let (_logs, dir) = store_dir();
        let run = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture"])
            .env(DIR, &dir)
            .output()
            .unwrap();
        let told = String::from_utf8_lossy(&run.stderr);
        assert!(run.status.success(), "{told}");
        assert_eq!(told.matches("telemetry-store: ").count(), 3, "{told}");
        assert_eq!(names(&dir), [format!("traces-{T0}-000004.jsonl")]);
        assert_eq!(dropped(&dir)["storage_error"], 6);
        return;
    };
    let mut writer = FileWriter::open(&dir, Limits::default(), T0).unwrap();
    let limit = |bytes| {
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: a live struct for both calls; without the signal a write over the limit is an error.
        unsafe {
            libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
            assert_eq!(libc::getrlimit(libc::RLIMIT_FSIZE, &mut limit), 0);
            limit.rlim_cur = limit.rlim_max.min(bytes);
            assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &limit), 0);
        }
    };
    limit(0);
    for _ in 0..3 {
        assert!(writer.write(&spans(2), T0).is_empty());
        assert!(names(&dir).is_empty());
    }
    limit(libc::RLIM_INFINITY);
    assert_eq!(writer.write(&spans(1), T0).len(), 1);
    writer.close().unwrap();
}
