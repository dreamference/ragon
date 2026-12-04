//! Backups (FLEET_MONITORING §5.1): the actual state of a backup destination, not the unit's exit
//! code. Sources: the forge's own backup folder, the backup folders of Admin mode (handed in by the
//! caller, `backup.status` is not built yet) and the `[[backup]]` folders of the additions file.
//! Each source runs the same checks in the same order and stops at the first red: the destination
//! exists; it is a mount when it should be (first, because an unmounted mount point is an empty
//! folder on the root disk); it is readable and not empty; the newest entry is young enough; it is
//! larger than zero; there is room for two more. Only names, sizes and times are read: nothing is
//! opened, no key or passphrase is touched and no backup tool runs. A destination on a network
//! mount is read through a child process with a deadline by a later row (FM-08b); `network_mount`
//! tells that row which sources need it.

use crate::fleet_config::FleetConfig;
use crate::host::Host;
use crate::{Item, State, Weight};
use serde_json::json;

const HOUR: u64 = 3600;
/// The forge backs up nightly (`ragon-forge-backup.timer`).
const FORGE_EVERY_SECS: u64 = 24 * HOUR;
/// Entries summed inside one snapshot folder: a bound on the work. The newest entry itself is
/// chosen from every name, so a long listing cannot hide it.
const MAX_ENTRIES: usize = 5000;

/// Where one backup lives and how often it should be new.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    /// `forge`, `admin` or `file` (the additions file).
    pub origin: &'static str,
    pub path: String,
    /// Whether the destination should be a mount point.
    pub mount: bool,
    pub every_secs: u64,
}

/// The forge's backup folders, when this node has them: the node's own nightly set in `dumps`
/// (`ForgeBackup.local_dir`) and, if any peer sent one, `backups` (`ForgeBackup.received_dir`).
pub fn forge_sources(host: &dyn Host) -> Vec<Source> {
    let Some(home) = host.home() else {
        return Vec::new();
    };
    let base = format!("{home}/.local/share/dreamference/forge");
    let mut out = Vec::new();
    for (folder, only_if_filled) in [("dumps", false), ("backups", true)] {
        let path = format!("{base}/{folder}");
        if host.stat_path(&path).is_err() {
            continue;
        }
        if only_if_filled && host.list_dir(&path).map(|n| n.is_empty()).unwrap_or(true) {
            continue;
        }
        out.push(Source {
            origin: "forge",
            path,
            mount: false,
            every_secs: FORGE_EVERY_SECS,
        });
    }
    out
}

/// Every source of `node`: the forge's, the ones Admin mode reports, then the additions file's.
pub fn sources(host: &dyn Host, node: &str, admin: &[Source], config: &FleetConfig) -> Vec<Source> {
    let mut out: Vec<Source> = forge_sources(host);
    out.extend(admin.iter().cloned());
    out.extend(
        config
            .backups
            .iter()
            .filter(|b| b.node == node)
            .map(|b| Source {
                origin: "file",
                path: b.path.clone(),
                mount: b.mount,
                every_secs: b.every_secs,
            }),
    );
    out
}

/// One mount-table line: where it is mounted and what kind of file system it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MountEntry {
    pub point: String,
    pub fstype: String,
}

/// The mount table from `/proc/self/mountinfo` text.
pub fn parse_mountinfo(text: &str) -> Vec<MountEntry> {
    text.lines()
        .filter_map(|line| {
            let (before, after) = line.split_once(" - ")?;
            let point = unescape(before.split(' ').nth(4)?);
            let fstype = after.split(' ').next()?.to_string();
            Some(MountEntry { point, fstype })
        })
        .collect()
}

/// The kernel writes a space, tab, newline and backslash in a mount point as `\040` and so on.
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() && b[i + 1..=i + 3].iter().all(u8::is_ascii_digit) {
            let v = u32::from(b[i + 1] - b'0') * 64
                + u32::from(b[i + 2] - b'0') * 8
                + u32::from(b[i + 3] - b'0');
            out.push(v as u8);
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Whether a file system type is read over a network (FM-08b reads these in a child).
pub fn is_network_fs(fstype: &str) -> bool {
    matches!(
        fstype,
        "nfs" | "nfs4" | "cifs" | "smb3" | "smbfs" | "ceph" | "glusterfs" | "9p"
    ) || fstype.starts_with("fuse.sshfs")
        || fstype.starts_with("fuse.rclone")
}

/// The mount a path sits on: the longest mount point that is the path or its parent.
pub fn mount_of<'a>(table: &'a [MountEntry], path: &str) -> Option<&'a MountEntry> {
    let path = path.trim_end_matches('/');
    table
        .iter()
        .filter(|m| {
            let p = m.point.trim_end_matches('/');
            p.is_empty() || path == p || path.starts_with(&format!("{p}/"))
        })
        .max_by_key(|m| m.point.len())
}

/// Whether a source is read over the network (decided from the mount table, never by touching it).
pub fn network_mount(host: &dyn Host, source: &Source) -> bool {
    let table = host
        .read_file("/proc/self/mountinfo")
        .map(|t| parse_mountinfo(&t));
    table
        .ok()
        .and_then(|t| mount_of(&t, &source.path).map(|m| is_network_fs(&m.fstype)))
        .unwrap_or(false)
}

fn red(source: &Source, why: impl Into<String>) -> Item {
    Item::new(&item_name(source), State::Down, Weight::Item, why)
        .with_values(json!({"origin": source.origin, "path": source.path}))
}

fn item_name(source: &Source) -> String {
    format!("backup:{}", source.path)
}

fn human(secs: u64) -> String {
    if secs >= 48 * HOUR {
        format!("{} days", secs / (24 * HOUR))
    } else if secs >= 2 * HOUR {
        format!("{} h", secs / HOUR)
    } else {
        format!("{} min", secs / 60)
    }
}

/// How young the newest backup must be: 1.1 × its period + 2 h.
pub fn allowed_age(every_secs: u64) -> u64 {
    every_secs + every_secs / 10 + 2 * HOUR
}

/// What the newest entry of a destination says.
struct Newest {
    mtime: u64,
    size: u64,
}

/// The newest entry's time and size. A snapshot folder counts its files one level down.
fn newest(host: &dyn Host, dir: &str, names: &[String]) -> Option<Newest> {
    let mut best: Option<(String, crate::host::PathStat)> = None;
    for name in names {
        let path = format!("{}/{name}", dir.trim_end_matches('/'));
        let Ok(st) = host.stat_path(&path) else {
            continue;
        };
        if best.as_ref().is_none_or(|(_, b)| st.mtime > b.mtime) {
            best = Some((path, st));
        }
    }
    let (path, st) = best?;
    let size = if st.is_dir {
        host.list_dir(&path)
            .map(|inner| {
                inner
                    .iter()
                    .take(MAX_ENTRIES)
                    .filter_map(|n| host.stat_path(&format!("{path}/{n}")).ok())
                    .map(|s| s.size)
                    .sum()
            })
            .unwrap_or(0)
    } else {
        st.size
    };
    Some(Newest {
        mtime: st.mtime,
        size,
    })
}

/// Probes one source: the six checks in order, stopping at the first red.
pub fn probe_source(host: &dyn Host, source: &Source) -> Item {
    let dest = &source.path;
    // 1. The destination exists.
    match host.stat_path(dest) {
        Ok(st) if st.is_dir => {}
        Ok(_) => return red(source, format!("{dest} is not a folder")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return red(source, format!("destination {dest} is missing"));
        }
        Err(e) => {
            return red(
                source,
                format!("destination {dest} unreadable: {}", e.kind()),
            );
        }
    }
    // 2. A mount point is one. This comes before reading anything: an unmounted mount point is an
    // empty folder on the root disk.
    if source.mount {
        let table = match host.read_file("/proc/self/mountinfo") {
            Ok(t) => parse_mountinfo(&t),
            Err(_) => {
                return Item::new(
                    &item_name(source),
                    State::Unknown,
                    Weight::Item,
                    "the mount table cannot be read",
                );
            }
        };
        let want = dest.trim_end_matches('/');
        if !table.iter().any(|m| m.point.trim_end_matches('/') == want) {
            return red(source, format!("{dest} is not mounted"));
        }
    }
    // 3. Readable and not empty.
    let names = match host.list_dir(dest) {
        Ok(n) => n,
        Err(e) => return red(source, format!("{dest} unreadable: {}", e.kind())),
    };
    if names.is_empty() {
        return red(source, format!("{dest} is empty"));
    }
    // 4. The newest entry is young enough.
    let Some(newest) = newest(host, dest, &names) else {
        return red(source, format!("{dest} has no entry that can be read"));
    };
    let age = host.now_unix().saturating_sub(newest.mtime);
    let limit = allowed_age(source.every_secs);
    if age > limit {
        return red(
            source,
            format!("newest backup is {} old, over {}", human(age), human(limit)),
        );
    }
    // 5. Larger than zero.
    if newest.size == 0 {
        return red(source, "newest backup is empty (0 bytes)");
    }
    // 6. Room for two more.
    let values = json!({
        "origin": source.origin,
        "path": dest,
        "age_secs": age,
        "newest_bytes": newest.size,
    });
    match host.statvfs(dest) {
        Ok(fs) if fs.avail < newest.size.saturating_mul(2) => {
            return Item::new(
                &item_name(source),
                State::Degraded,
                Weight::Item,
                format!(
                    "room for fewer than two more backups ({} bytes free)",
                    fs.avail
                ),
            )
            .with_values(values);
        }
        Ok(_) => {}
        Err(e) => {
            return Item::new(
                &item_name(source),
                State::Unknown,
                Weight::Item,
                format!("free space of {dest} cannot be read: {}", e.kind()),
            )
            .with_values(values);
        }
    }
    Item::new(
        &item_name(source),
        State::Ok,
        Weight::Item,
        format!("newest backup {} old", human(age)),
    )
    .with_values(values)
}

/// Probes every source of this node.
pub fn probe(host: &dyn Host, node: &str, admin: &[Source], config: &FleetConfig) -> Vec<Item> {
    sources(host, node, admin, config)
        .iter()
        .map(|s| probe_source(host, s))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeHost;
    use crate::fleet_config::Backup;

    const NOW: u64 = 1_800_000_000;
    const GIB: u64 = 1 << 30;

    fn src(mount: bool, every: u64) -> Source {
        Source {
            origin: "file",
            path: "/mnt/bk".into(),
            mount,
            every_secs: every,
        }
    }
    fn mounted() -> String {
        "36 1 8:1 / / rw - ext4 /dev/sda1 rw\n40 36 0:50 / /mnt/bk rw - nfs4 srv:/x rw\n".into()
    }
    /// A destination holding one file `n.tar` of `size` bytes, `age` seconds old.
    fn tree(size: u64, age: u64) -> FakeHost {
        let mut h = FakeHost::default()
            .stat("/mnt/bk", true, 0, NOW)
            .dir("/mnt/bk", &["n.tar"])
            .stat("/mnt/bk/n.tar", false, size, NOW - age)
            .volume("/mnt/bk", 9, 1000, 500)
            .file("/proc/self/mountinfo", &mounted());
        h.now = NOW;
        h
    }

    #[test]
    fn a_young_backup_with_room_is_ok() {
        let item = probe_source(&tree(GIB, 3600), &src(true, 86400));
        assert_eq!(item.state, State::Ok, "{}", item.detail);
    }

    #[test]
    fn the_destination_must_exist() {
        let item = probe_source(&FakeHost::default(), &src(true, 86400));
        assert_eq!(item.state, State::Down);
        assert!(item.detail.contains("missing"));
    }

    #[test]
    fn an_unmounted_mount_point_is_red_before_its_contents_are_read() {
        let mut h = tree(GIB, 60);
        h.files.insert(
            "/proc/self/mountinfo".into(),
            "36 1 8:1 / / rw - ext4 /dev/sda1 rw\n".into(),
        );
        let item = probe_source(&h, &src(true, 86400));
        assert_eq!(item.state, State::Down);
        assert!(item.detail.contains("not mounted"), "{}", item.detail);
        // The folder holds a fresh file, as the incident's root-disk copy would: still red.
    }

    #[test]
    fn a_folder_that_need_not_be_a_mount_skips_the_mount_check() {
        let mut h = tree(GIB, 60);
        h.files.clear();
        assert_eq!(probe_source(&h, &src(false, 86400)).state, State::Ok);
    }

    #[test]
    fn an_unreadable_mount_table_is_unknown_not_red() {
        let mut h = tree(GIB, 60);
        h.files.clear();
        assert_eq!(probe_source(&h, &src(true, 86400)).state, State::Unknown);
    }

    #[test]
    fn an_empty_destination_is_red() {
        let h = FakeHost {
            now: NOW,
            ..FakeHost::default()
        }
        .stat("/mnt/bk", true, 0, NOW)
        .dir("/mnt/bk", &[]);
        let item = probe_source(&h, &src(false, 86400));
        assert_eq!(item.state, State::Down);
        assert!(item.detail.contains("empty"));
    }

    #[test]
    fn an_unreadable_destination_is_red() {
        // The folder is there but listing it fails: the fake has no `dir` entry for it.
        let h = FakeHost {
            now: NOW,
            ..FakeHost::default()
        }
        .stat("/mnt/bk", true, 0, NOW);
        let item = probe_source(&h, &src(false, 86400));
        assert_eq!(item.state, State::Down);
        assert!(item.detail.contains("unreadable"));
    }

    #[test]
    fn age_limit_is_one_point_one_periods_plus_two_hours() {
        assert_eq!(allowed_age(86400), 86400 + 8640 + 7200);
        let limit = allowed_age(86400);
        assert_eq!(
            probe_source(&tree(GIB, limit), &src(false, 86400)).state,
            State::Ok
        );
        let old = probe_source(&tree(GIB, limit + 1), &src(false, 86400));
        assert_eq!(old.state, State::Down);
        assert!(old.detail.contains("old"));
    }

    #[test]
    fn a_zero_byte_newest_backup_is_red() {
        let item = probe_source(&tree(0, 60), &src(false, 86400));
        assert_eq!(item.state, State::Down);
        assert!(item.detail.contains("0 bytes"));
    }

    #[test]
    fn the_newest_entry_decides_not_the_first() {
        let mut h = tree(GIB, 40 * 86400);
        h.dirs
            .insert("/mnt/bk".into(), vec!["a.tar".into(), "n.tar".into()]);
        h.stats.insert(
            "/mnt/bk/a.tar".into(),
            crate::host::PathStat {
                is_dir: false,
                size: GIB,
                mtime: NOW - 60,
            },
        );
        assert_eq!(probe_source(&h, &src(false, 86400)).state, State::Ok);
    }

    #[test]
    fn the_newest_entry_is_found_past_a_long_listing() {
        let mut h = tree(GIB, 40 * 86400);
        let mut names: Vec<String> = (0..6000).map(|i| format!("old{i}.tar")).collect();
        for n in &names {
            h.stats.insert(
                format!("/mnt/bk/{n}"),
                crate::host::PathStat {
                    is_dir: false,
                    size: GIB,
                    mtime: NOW - 40 * 86400,
                },
            );
        }
        names.push("last.tar".into());
        h.stats.insert(
            "/mnt/bk/last.tar".into(),
            crate::host::PathStat {
                is_dir: false,
                size: GIB,
                mtime: NOW - 60,
            },
        );
        h.dirs.insert("/mnt/bk".into(), names);
        assert_eq!(probe_source(&h, &src(false, 86400)).state, State::Ok);
    }

    #[test]
    fn an_unreadable_free_space_is_unknown_not_ok() {
        let mut h = tree(GIB, 60);
        h.fs.clear();
        assert_eq!(probe_source(&h, &src(false, 3600)).state, State::Unknown);
    }

    #[test]
    fn the_forge_sources_follow_the_real_forge_backup_layout() {
        // ForgeBackup.local_dir is forge/dumps, received_dir is forge/backups.
        let base = "/h/.local/share/dreamference/forge";
        let mut h = FakeHost::default()
            .stat(&format!("{base}/dumps"), true, 0, NOW)
            .dir(&format!("{base}/dumps"), &["a.tar.gz"]);
        h.home = Some("/h".into());
        let got = forge_sources(&h);
        assert_eq!(got.len(), 1);
        assert!(got[0].path.ends_with("/forge/dumps"));
        // An empty received folder adds nothing; a filled one adds a source.
        h = h
            .stat(&format!("{base}/backups"), true, 0, NOW)
            .dir(&format!("{base}/backups"), &[]);
        assert_eq!(forge_sources(&h).len(), 1);
        h = h.dir(&format!("{base}/backups"), &["peer"]);
        assert_eq!(forge_sources(&h).len(), 2);
    }

    #[test]
    fn a_snapshot_folder_counts_its_files() {
        let mut h = FakeHost::default()
            .stat("/mnt/bk", true, 0, NOW)
            .dir("/mnt/bk", &["snap1"])
            .stat("/mnt/bk/snap1", true, 4096, NOW - 60)
            .dir("/mnt/bk/snap1", &["data"])
            .stat("/mnt/bk/snap1/data", false, GIB, NOW - 60)
            .volume("/mnt/bk", 9, 1000, 500);
        h.now = NOW;
        assert_eq!(probe_source(&h, &src(false, 86400)).state, State::Ok);
        // A snapshot folder with nothing inside is zero bytes.
        h.dirs.insert("/mnt/bk/snap1".into(), vec![]);
        assert_eq!(probe_source(&h, &src(false, 86400)).state, State::Down);
    }

    #[test]
    fn room_for_two_more_is_a_warning() {
        // 600 GiB backup, 500 GiB free.
        let item = probe_source(&tree(600 * GIB, 60), &src(false, 86400));
        assert_eq!(item.state, State::Degraded);
        // Exactly twice fits.
        assert_eq!(
            probe_source(&tree(250 * GIB, 60), &src(false, 86400)).state,
            State::Ok
        );
    }

    #[test]
    fn mountinfo_octal_escapes_are_undone() {
        let t = parse_mountinfo("1 0 8:1 / /mnt/my\\040disk rw - ext4 /dev/x rw\n");
        assert_eq!(t[0].point, "/mnt/my disk");
        assert_eq!(t[0].fstype, "ext4");
    }

    #[test]
    fn network_mounts_are_named_for_the_child_probe() {
        let h = tree(GIB, 60);
        assert!(network_mount(&h, &src(true, 86400)));
        let mut local = tree(GIB, 60);
        local.files.insert(
            "/proc/self/mountinfo".into(),
            "36 1 8:1 / / rw - ext4 /dev/sda1 rw\n".into(),
        );
        assert!(!network_mount(&local, &src(true, 86400)));
    }

    #[test]
    fn sources_are_the_forge_folder_admin_folders_and_this_nodes_file_entries() {
        let mut h =
            FakeHost::default().stat("/h/.local/share/dreamference/forge/dumps", true, 0, NOW);
        h.home = Some("/h".into());
        let cfg = FleetConfig {
            backups: vec![
                Backup {
                    node: "n1".into(),
                    path: "/mnt/mine".into(),
                    mount: true,
                    every_secs: 3600,
                },
                Backup {
                    node: "n2".into(),
                    path: "/mnt/other".into(),
                    mount: false,
                    every_secs: 3600,
                },
            ],
            ..FleetConfig::default()
        };
        let admin = [Source {
            origin: "admin",
            path: "/srv/b".into(),
            mount: false,
            every_secs: 604800,
        }];
        let got = sources(&h, "n1", &admin, &cfg);
        let paths: Vec<&str> = got.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "/h/.local/share/dreamference/forge/dumps",
                "/srv/b",
                "/mnt/mine"
            ]
        );
        assert!(got[2].mount && got[2].every_secs == 3600);
        // No forge folder: no forge source.
        h.stats.clear();
        assert_eq!(sources(&h, "n1", &[], &FleetConfig::default()).len(), 0);
    }

    #[test]
    fn a_real_folder_tree_is_probed_with_the_real_host() {
        use crate::host::RealHost;
        let base = std::env::temp_dir().join(format!("fm08a-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let path = base.to_string_lossy().to_string();
        let source = Source {
            origin: "file",
            path: path.clone(),
            mount: false,
            every_secs: 3600,
        };
        let host = RealHost { root: "/".into() };
        assert!(probe_source(&host, &source).detail.contains("empty"));
        std::fs::write(base.join("b.tar"), b"x").unwrap();
        assert_eq!(probe_source(&host, &source).state, State::Ok);
        std::fs::write(base.join("b.tar"), b"").unwrap();
        assert_eq!(probe_source(&host, &source).state, State::Down);
        let _ = std::fs::remove_dir_all(&base);
    }
}
