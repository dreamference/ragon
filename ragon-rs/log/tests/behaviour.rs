//! Sampler, rotation, stalled sink and level-spec behaviour (LOGGING §4, §5.4, §6).

use ragon_log::{
    Decision, Env, Field, FileSink, Level, LogLevelSpec, Logger, Request, Rotation, Sampler, Sink, Synthetic,
};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn env() -> Env {
    Env::new("/home/u", "h.example.test", "u")
}

struct Collect(Arc<Mutex<Vec<String>>>);
impl Sink for Collect {
    fn write(&mut self, _l: Level, line: &str, _now: u64) -> bool {
        self.0.lock().unwrap().push(line.to_string());
        true
    }
}

struct Stalled;
impl Sink for Stalled {
    fn write(&mut self, _l: Level, _line: &str, _now: u64) -> bool {
        std::thread::sleep(Duration::from_millis(50));
        true
    }
}

#[test]
fn a_thousand_identical_lines_in_a_second_keep_ten() {
    let mut s = Sampler::new(Level::Info);
    let mut written = 0;
    let mut synth = Vec::new();
    for i in 0..1000u64 {
        let now = 1_000_000 + i / 2;
        synth.extend(s.tick(now));
        if s.admit(now, Level::Info, "same message", None) == Decision::Write {
            written += 1;
        }
    }
    assert_eq!(written, 10);
    synth.extend(s.tick(1_002_000));
    assert!(synth.contains(&Synthetic::Suppressed { site: "same message".into(), count: 990 }), "{synth:?}");
}

#[test]
fn another_messages_error_still_passes() {
    let mut s = Sampler::new(Level::Info);
    for _ in 0..100 {
        s.admit(5_000, Level::Info, "noisy", None);
    }
    assert_eq!(s.admit(5_000, Level::Error, "different failure", None), Decision::Write);
}

#[test]
fn request_closing_lines_have_their_own_budget_and_a_summary() {
    let mut s = Sampler::new(Level::Info);
    let mut written = 0;
    s.tick(9_000);
    for i in 0..300 {
        if s.admit(9_000, Level::Info, "request done", Some(Request { ms: i as f64, error: false })) == Decision::Write
        {
            written += 1;
        }
    }
    assert_eq!(written, 200);
    let synth = s.tick(19_500);
    assert!(synth.iter().any(|x| matches!(x, Synthetic::Summary { count: 100, .. })), "{synth:?}");
}

#[test]
fn level_spec_parses_defaults_overrides_and_warns() {
    let spec = LogLevelSpec::parse("debug,engine=trace,gate=off,web=loud");
    assert_eq!(spec.level_for("engine"), Some(Level::Trace));
    assert_eq!(spec.level_for("gate"), None);
    assert_eq!(spec.level_for("web"), Some(Level::Debug));
    assert_eq!(spec.warnings.len(), 1, "{:?}", spec.warnings);
}

#[test]
fn rotation_keeps_five_files_with_old_ones_compressed_and_loses_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let rot = Rotation { max_bytes: 2000, keep: 5, max_age: Duration::from_secs(14 * 86_400) };
    let mut a = FileSink::new(dir.path(), "engine", rot);
    let mut b = FileSink::new(dir.path(), "engine", rot);
    let total = 120;
    for i in 0..total {
        let line = format!("2026-11-08T14:03:12.481Z engine INFO line n={i:04} {}", "x".repeat(60));
        let sink = if i % 2 == 0 { &mut a } else { &mut b };
        assert!(sink.write(Level::Info, &line, 1_000 + i as u64 * 1_100), "line {i} dropped");
    }
    let names: Vec<String> =
        std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    assert!(names.contains(&"engine.log".to_string()), "{names:?}");
    assert!(names.contains(&"engine.1.log".to_string()), "{names:?}");
    assert!(names.iter().any(|n| n.ends_with(".2.log.gz")), "{names:?}");
    assert!(!names.iter().any(|n| n.ends_with(".1.log.gz")), "{names:?}");
    assert!(!names.iter().any(|n| n.contains(".5.")), "{names:?}");
    // No line twice, and the newest lines are all present.
    let mut seen = Vec::new();
    for n in names.iter().filter(|n| n.ends_with(".log") && n.starts_with("engine")) {
        for l in std::fs::read_to_string(dir.path().join(n)).unwrap().lines() {
            seen.push(l.to_string());
        }
    }
    let mut uniq = seen.clone();
    uniq.sort();
    uniq.dedup();
    assert_eq!(uniq.len(), seen.len(), "duplicated lines");
    assert!(seen.iter().any(|l| l.contains(&format!("n={:04}", total - 1))));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.path().join("engine.log")).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}

#[cfg(windows)]
#[test]
fn windows_rotation_reopens_peer_handle() {
    use std::fs;

    let dir = tempfile::tempdir().unwrap();
    let mut peer = FileSink::new(dir.path(), "engine", Rotation::default());
    let mut rotating = FileSink::new(dir.path(), "engine", Rotation { max_bytes: 32, ..Rotation::default() });
    assert!(peer.write(Level::Info, "before rotation", 1_000));
    assert!(rotating.write(Level::Info, &"x".repeat(32), 1_000));
    assert!(rotating.write(Level::Info, "new current", 2_000));
    assert!(peer.write(Level::Info, "peer after rotation", 2_000));
    let live = fs::read_to_string(dir.path().join("engine.log")).unwrap();
    let previous = fs::read_to_string(dir.path().join("engine.1.log")).unwrap();
    assert_eq!(live, "new current\npeer after rotation\n");
    assert!(!previous.contains("peer after rotation"));
}

#[cfg(windows)]
#[test]
fn windows_rotation_blocked_rename_keeps_writing() {
    use std::{fs, os::windows::fs::OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

    let dir = tempfile::tempdir().unwrap();
    let current = dir.path().join("engine.log");
    let previous = dir.path().join("engine.1.log");
    let mut sink = FileSink::new(dir.path(), "engine", Rotation { max_bytes: 8, ..Rotation::default() });
    assert!(sink.write(Level::Info, "over the limit", 1_000));
    let reader = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(&current)
        .unwrap();
    assert!(fs::rename(&current, &previous).is_err(), "reader must prevent rename");
    assert!(sink.write(Level::Info, "first while blocked", 2_000));
    assert!(sink.write(Level::Info, "second while blocked", 2_001));

    drop(reader);
    assert!(sink.write(Level::Info, "after release", 3_000));
    assert_eq!(
        fs::read_to_string(previous).unwrap(),
        "over the limit\nfirst while blocked\nsecond while blocked\n"
    );
    assert_eq!(fs::read_to_string(current).unwrap(), "after release\n");
    assert!(sink.pending_drop(3_100).is_none());
}

/// While another program keeps the live log from being renamed, the previous log is left alone and the
/// rotation is tried once a second, not at every line (tracker #6601).
#[cfg(windows)]
#[test]
fn windows_rotation_blocked_rename_does_not_recompress_previous_log() {
    use std::{fs, os::windows::fs::OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

    let dir = tempfile::tempdir().unwrap();
    let current = dir.path().join("engine.log");
    let previous = dir.path().join("engine.1.log");
    let mut sink = FileSink::new(dir.path(), "engine", Rotation { max_bytes: 8, ..Rotation::default() });
    assert!(sink.write(Level::Info, "over the limit", 1_000));
    fs::write(&previous, "previous log\n").unwrap();
    // Compressing the previous log writes this file first: with a folder there, it fails and drops the line.
    let staged = dir.path().join("engine.rotation.tmp");
    fs::create_dir(&staged).unwrap();
    let reader = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(&current)
        .unwrap();
    assert!(sink.write(Level::Info, "first while blocked", 2_000), "the previous log was compressed");

    drop(reader);
    fs::remove_dir(&staged).unwrap();
    assert!(sink.write(Level::Info, "in the same second", 2_999));
    assert_eq!(fs::read_to_string(&previous).unwrap(), "previous log\n", "tried again within a second");
    assert!(sink.write(Level::Info, "after release", 3_000));
    assert_eq!(
        fs::read_to_string(&previous).unwrap(),
        "over the limit\nfirst while blocked\nin the same second\n"
    );
    assert_eq!(fs::read_to_string(&current).unwrap(), "after release\n");
    assert!(dir.path().join("engine.2.log.gz").exists());
    assert!(sink.pending_drop(4_100).is_none());
}

/// A program that opens the live log while the previous one is being compressed cannot stop the rotation
/// any more, so the compression is not done for nothing (tracker #6601).
#[cfg(windows)]
#[test]
fn windows_rotation_keeps_out_a_reader_that_comes_during_compression() {
    use std::{fs, os::windows::fs::OpenOptionsExt, time::Instant};
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

    let dir = tempfile::tempdir().unwrap();
    let current = dir.path().join("engine.log");
    let previous = dir.path().join("engine.1.log");
    let staged = dir.path().join("engine.rotation.tmp");
    let mut sink = FileSink::new(dir.path(), "engine", Rotation { max_bytes: 8, ..Rotation::default() });
    assert!(sink.write(Level::Info, "over the limit", 1_000));
    // Large enough, and hard enough to compress, that the reader comes while it is being compressed.
    let mut state = 1u32;
    let noise: Vec<u8> = std::iter::repeat_with(|| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as u8
    })
    .take(48 << 20)
    .collect();
    fs::write(&previous, noise).unwrap();

    let live = current.clone();
    let reader = std::thread::spawn(move || {
        let end = Instant::now() + Duration::from_secs(60);
        while !staged.exists() {
            assert!(Instant::now() < end, "the previous log was never compressed");
            std::thread::yield_now();
        }
        let opened = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(live);
        let during = staged.exists();
        // Kept until the rotation is over.
        std::thread::sleep(Duration::from_secs(10));
        (opened.is_ok(), during)
    });
    assert!(sink.write(Level::Info, "after rotation", 2_000));
    let previous_now = fs::metadata(&previous).unwrap().len();
    assert_eq!(reader.join().unwrap(), (false, true), "(the reader got in, it came during compression)");
    assert_eq!(previous_now, "over the limit\n".len() as u64, "the live log was not rotated");
    assert_eq!(fs::read_to_string(&current).unwrap(), "after rotation\n");
    assert!(dir.path().join("engine.2.log.gz").exists());
}

#[cfg(unix)]
#[test]
fn rotation_write_failure_preserves_retained_archives() {
    use std::{env, fs, process::Command};

    // Isolate the file-size limit from other tests in this executable.
    const CHILD: &str = "RAGON_TEST_ROTATION_FILE_LIMIT";
    if env::var_os(CHILD).is_none() {
        let output = Command::new(env::current_exe().unwrap())
            .args(["--exact", "rotation_write_failure_preserves_retained_archives", "--include-ignored"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let originals: [(&str, &[u8]); 5] = [
        ("engine.log", b"current\n"),
        ("engine.1.log", b"previous\n"),
        ("engine.2.log.gz", b"second"),
        ("engine.3.log.gz", b"third"),
        ("engine.4.log.gz", b"fourth"),
    ];
    for (name, bytes) in originals {
        fs::write(dir.path().join(name), bytes).unwrap();
    }
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: this test is alone in the child process, and limit is a valid rlimit buffer.
    unsafe {
        assert_eq!(libc::getrlimit(libc::RLIMIT_FSIZE, &mut limit), 0);
        limit.rlim_cur = 1;
        assert_ne!(libc::signal(libc::SIGXFSZ, libc::SIG_IGN), libc::SIG_ERR);
        assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &limit), 0);
    }
    let mut sink = FileSink::new(dir.path(), "engine", Rotation { max_bytes: 1, ..Rotation::default() });
    for now in [1_000, 3_000] {
        assert!(!sink.write(Level::Info, "overflow", now), "compression should fail");
        let archive_count = fs::read_dir(dir.path())
            .unwrap()
            .filter(|entry| entry.as_ref().unwrap().file_name() != "engine.lock")
            .count();
        let actual: Vec<_> = originals
            .iter()
            .map(|(name, _)| fs::read(dir.path().join(name)).ok())
            .collect();
        let expected: Vec<_> = originals.iter().map(|(_, bytes)| Some(bytes.to_vec())).collect();
        assert_eq!(actual, expected, "the current and retained logs must survive failed compression");
        assert_eq!(archive_count, originals.len(), "no incomplete archive remains");
    }
}

#[test]
fn rotation_archive_rename_failure_keeps_previous_log() {
    use std::{fs, io::{Read, Write}};

    let dir = tempfile::tempdir().unwrap();
    let current = dir.path().join("engine.log");
    let previous = dir.path().join("engine.1.log");
    let archive = |number| dir.path().join(format!("engine.{number}.log.gz"));
    fs::write(&current, b"current\n").unwrap();
    fs::write(&previous, b"previous\n").unwrap();
    for number in 2..=4 {
        fs::create_dir(archive(number)).unwrap();
        fs::write(archive(number).join("keep"), b"obstacle").unwrap();
    }

    let mut sink = FileSink::new(dir.path(), "engine", Rotation { max_bytes: 8, ..Rotation::default() });
    // A blocked archive delays the rotation; no line is lost.
    assert!(sink.write(Level::Info, "during failure", 1_000));
    // Retry once with the obstacle still present, then remove it.
    assert!(sink.write(Level::Info, "during retry", 2_000));
    assert_eq!(fs::read(&previous).unwrap(), b"current\n");
    assert!(dir.path().join("engine.rotation.pending").exists());
    for number in 2..=4 {
        fs::remove_dir_all(archive(number)).unwrap();
    }
    // A peer writer can refill the current file while the archives are blocked.
    fs::OpenOptions::new().create(true).append(true).open(&current).unwrap()
        .write_all(b"peer line\n").unwrap();
    assert!(sink.write(Level::Info, "after recovery", 3_000));
    let mut bytes = Vec::new();
    flate2::read::GzDecoder::new(fs::File::open(archive(2)).expect("previous log must be recoverable"))
        .read_to_end(&mut bytes)
        .unwrap();
    assert_eq!(bytes, b"previous\n");
    assert!(!dir.path().join("engine.rotation.pending").exists());
    assert_eq!(
        fs::read_to_string(&current).unwrap(),
        "during failure\nduring retry\npeer line\nafter recovery\n"
    );
}

/// Rotates `live` in `dir`, which has an `engine.1.log`, while no archive can be moved: the live log gets
/// its new name and the archive of the previous one stays pending.
fn stage_and_interrupt(dir: &std::path::Path, live: &[u8]) {
    use std::fs;

    let archive = |number| dir.join(format!("engine.{number}.log.gz"));
    for number in 2..=4 {
        fs::create_dir(archive(number)).unwrap();
        fs::write(archive(number).join("keep"), b"obstacle").unwrap();
    }
    fs::write(dir.join("engine.log"), live).unwrap();
    let mut sink = FileSink::new(dir, "engine", Rotation { max_bytes: 8, ..Rotation::default() });
    assert!(sink.write(Level::Info, "next", 1_000));
    assert_eq!(fs::read(dir.join("engine.1.log")).unwrap(), live);
    assert!(dir.join("engine.rotation.pending").exists());
    for number in 2..=4 {
        fs::remove_dir_all(archive(number)).unwrap();
    }
}

/// The live log was renamed and the archive of the one before was not put in place yet: that archive is the
/// only copy of its generation, also when the next one begins with the same bytes (tracker #6601).
#[test]
fn a_pending_generation_is_kept_when_the_next_one_begins_with_its_bytes() {
    use std::{fs, io::{Read, Write}};

    let previous = b"same line\n";
    for live in [&b"same line\nmore\n"[..], previous] {
        // An archive that names no source, as an older version writes it, is a generation too.
        for named in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let pending = dir.path().join("engine.rotation.pending");
            fs::write(dir.path().join("engine.1.log"), previous).unwrap();
            stage_and_interrupt(dir.path(), live);
            if !named {
                let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
                out.write_all(previous).unwrap();
                fs::write(&pending, out.finish().unwrap()).unwrap();
            }
            let mut peer = FileSink::new(dir.path(), "engine", Rotation { max_bytes: 1_000, ..Rotation::default() });
            assert!(peer.write(Level::Info, "peer", 2_000));
            let mut kept = Vec::new();
            flate2::read::GzDecoder::new(fs::File::open(dir.path().join("engine.2.log.gz")).expect("the generation is kept"))
                .read_to_end(&mut kept)
                .unwrap();
            assert_eq!(kept, previous);
            assert_eq!(fs::read(dir.path().join("engine.1.log")).unwrap(), live);
            assert!(!pending.exists());
        }
    }
}

/// The archive names the file it was made of in the gzip header, as the Python writer does (tracker #6601).
#[cfg(unix)]
#[test]
fn a_pending_archive_names_its_source() {
    use std::{fs, os::unix::fs::MetadataExt};

    let dir = tempfile::tempdir().unwrap();
    let previous = dir.path().join("engine.1.log");
    fs::write(&previous, b"previous\n").unwrap();
    let source = fs::metadata(&previous).unwrap().ino();
    stage_and_interrupt(dir.path(), b"over the limit\n");
    let head = fs::read(dir.path().join("engine.rotation.pending")).unwrap();
    assert_eq!(head[3], 8, "only the name is in the header");
    assert!(head[10..].starts_with(format!("source-{source}\0").as_bytes()));
}

/// Tracker #6601: a crash can leave a pending file without a whole header.
#[test]
fn a_pending_archive_that_was_never_finished_does_not_evict_a_generation() {
    use std::{fs, io::Write as _};

    let gzip = |bytes: &[u8]| {
        let mut archive = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        archive.write_all(bytes).unwrap();
        archive.finish().unwrap()
    };
    let mut cut_trailer = gzip(b"different\n");
    cut_trailer.pop();
    for left in [&b""[..], &b"\x1f\x8b\x08"[..], &cut_trailer] {
        let dir = tempfile::tempdir().unwrap();
        let previous = dir.path().join("engine.1.log");
        let pending = dir.path().join("engine.rotation.pending");
        fs::write(&previous, b"previous\n").unwrap();
        fs::write(&pending, left).unwrap();
        let archives = (2..=4).map(|n| (dir.path().join(format!("engine.{n}.log.gz")), gzip(&[n])));
        let archives: Vec<_> = archives.collect();
        for (path, data) in &archives {
            fs::write(path, data).unwrap();
        }
        fs::write(dir.path().join("engine.log"), b"under the limit\n").unwrap();
        let mut sink = FileSink::new(dir.path(), "engine", Rotation::default());
        assert!(sink.write(Level::Info, "next", 1_000));
        assert!(!pending.exists());
        assert_eq!(fs::read(&previous).unwrap(), b"previous\n");
        for (path, data) in archives {
            assert_eq!(fs::read(&path).unwrap(), data, "retained archive {}", path.display());
        }
    }
}

/// A staged copy that cannot be removed is a quiet delay only where Windows refuses it; any other error is
/// counted (tracker #6601).
#[cfg(unix)]
#[test]
fn a_pending_copy_that_cannot_be_removed_is_an_error() {
    use std::{fs, os::unix::fs::PermissionsExt};

    // SAFETY: geteuid has no arguments and cannot fail.
    if unsafe { libc::geteuid() } == 0 {
        return; // root may remove it
    }
    let dir = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let previous = dir.path().join("engine.1.log");
    let pending = dir.path().join("engine.rotation.pending");
    let mut sink = FileSink::new(dir.path(), "engine", Rotation::default());
    assert!(sink.write(Level::Info, "first", 1_000));
    fs::write(&previous, b"previous\n").unwrap();
    fs::hard_link(&previous, other.path().join("engine.1.log")).unwrap();
    stage_and_interrupt(other.path(), b"over the limit\n");
    fs::rename(other.path().join("engine.rotation.pending"), &pending).unwrap();
    fs::write(dir.path().join("engine.lock"), b"").unwrap();

    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o500)).unwrap();
    let written = sink.write(Level::Info, "second", 2_000);
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!written);
    assert!(pending.exists());
    assert_eq!(fs::read(&previous).unwrap(), b"previous\n");
}

/// A rotation that got as far as the compressed copy leaves a pending archive and the previous log beside
/// it. The next writer does not count that copy as a generation (tracker #6601).
#[test]
fn a_pending_copy_of_the_previous_log_is_not_a_generation() {
    use std::{fs, io::{Read, Write}};

    for live in ["short\n", "a current log over the limit\n"] {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(format!("engine.{name}"));
        let gz = |text: &[u8]| {
            let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            out.write_all(text).unwrap();
            out.finish().unwrap()
        };
        let text = |name: &str| {
            let mut text = String::new();
            flate2::read::GzDecoder::new(fs::File::open(path(name)).unwrap()).read_to_string(&mut text).unwrap();
            text
        };
        fs::write(path("log"), live).unwrap();
        fs::write(path("1.log"), "previous\n").unwrap();
        // Staged by a real rotation of the same file in another folder, so that it names its source.
        let other = tempfile::tempdir_in(dir.path()).unwrap();
        fs::hard_link(path("1.log"), other.path().join("engine.1.log")).unwrap();
        stage_and_interrupt(other.path(), b"another log over the limit\n");
        fs::rename(other.path().join("engine.rotation.pending"), path("rotation.pending")).unwrap();
        for (number, old) in [(2, "second\n"), (3, "third\n"), (4, "fourth\n")] {
            fs::write(path(&format!("{number}.log.gz")), gz(old.as_bytes())).unwrap();
        }
        let mut sink = FileSink::new(dir.path(), "engine", Rotation { max_bytes: 16, ..Rotation::default() });
        assert!(sink.write(Level::Info, "next", 1_000));
        assert!(!path("rotation.pending").exists());
        if live.len() < 16 {
            assert_eq!(fs::read_to_string(path("log")).unwrap(), format!("{live}next\n"));
            assert_eq!(fs::read_to_string(path("1.log")).unwrap(), "previous\n");
            assert_eq!([text("2.log.gz"), text("3.log.gz"), text("4.log.gz")], ["second\n", "third\n", "fourth\n"]);
        } else {
            assert_eq!(fs::read_to_string(path("log")).unwrap(), "next\n");
            assert_eq!(fs::read_to_string(path("1.log")).unwrap(), live);
            assert_eq!([text("2.log.gz"), text("3.log.gz"), text("4.log.gz")], ["previous\n", "second\n", "third\n"]);
        }
    }
}

/// A previous log that cannot be read is an error, which is counted, and not a quiet delay (tracker #6601).
#[test]
fn a_pending_archive_beside_an_unreadable_previous_log_stays() {
    use std::{fs, io::Write};

    let dir = tempfile::tempdir().unwrap();
    let mut archive = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    archive.write_all(b"previous\n").unwrap();
    let archive = archive.finish().unwrap();
    let pending = dir.path().join("engine.rotation.pending");
    fs::write(&pending, &archive).unwrap();
    fs::write(dir.path().join("engine.2.log.gz"), b"second").unwrap();
    fs::create_dir(dir.path().join("engine.1.log")).unwrap();
    let mut sink = FileSink::new(dir.path(), "engine", Rotation::default());
    assert!(!sink.write(Level::Info, "next", 1_000));
    assert_eq!(fs::read(&pending).unwrap(), archive);
    assert_eq!(fs::read(dir.path().join("engine.2.log.gz")).unwrap(), b"second");
}

#[test]
fn an_unwritable_directory_drops_counts_and_never_raises() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("not-a-dir");
    std::fs::write(&file, b"x").unwrap();
    let mut s = FileSink::new(&file, "engine", Rotation::default());
    assert!(!s.write(Level::Info, "line", 1_000));
    assert!(!s.write(Level::Info, "line", 1_100));
    // Within the second after a failure the sink does not try again, and the count is pending later.
    assert!(s.pending_drop(1_200).is_none() || s.pending_drop(1_200).unwrap().0 >= 1);
    let p = s.pending_drop(5_000).expect("a drop report is pending");
    assert!(p.0 >= 2, "{p:?}");
}

#[test]
fn a_stalled_sink_never_blocks_the_caller() {
    let log = Logger::with_sink("engine", Some(Level::Info), env(), b"salt".to_vec(), Box::new(Stalled));
    let start = std::time::Instant::now();
    for i in 0..100_000i64 {
        log.error("tick failed", &[Field::count("n", i)]);
    }
    assert!(start.elapsed() < Duration::from_secs(5), "callers waited {:?}", start.elapsed());
    assert!(log.dropped() > 0, "a full queue must drop and count");
}

#[test]
fn a_logger_writes_formatted_lines_and_flushes() {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let log = Logger::with_sink("engine", Some(Level::Info), env(), b"salt".to_vec(), Box::new(Collect(lines.clone())));
    log.info("engine ready", &[Field::ms("ms", 12)]);
    log.debug("hidden", &[]);
    assert!(log.flush(Duration::from_secs(2)));
    let got = lines.lock().unwrap().clone();
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(got[0].ends_with(" engine INFO engine ready ms=12"), "{}", got[0]);
}
