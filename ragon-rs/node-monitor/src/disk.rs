//! Disk (§3.6): `statvfs` on each filesystem holding `/`, Docker's data root, the model cache,
//! `~/.local/share/dreamference` and `~/.ragon`, each filesystem counted once. "Free" is `f_bavail`.
//! Not in Phase 1: growth, NVMe health, the model files' headers.

use crate::host::Host;
use crate::{Item, State, Weight};
use serde_json::json;

const GIB: u64 = 1 << 30;

/// A watched path and whether its filesystem may make the node `down` (the model cache and `~`).
fn watched(home: &str) -> Vec<(String, bool)> {
    vec![
        ("/".into(), false),
        ("/var/lib/docker".into(), false),
        (format!("{home}/.cache/huggingface"), true),
        (format!("{home}/.local/share/dreamference"), true),
        (format!("{home}/.ragon"), false),
        (home.to_string(), true),
    ]
}

struct Volume {
    fs_id: u64,
    paths: Vec<String>,
    total: u64,
    avail: u64,
    holds_node: bool,
}

pub fn probe(host: &dyn Host) -> Vec<Item> {
    let Some(home) = host.home() else {
        return vec![Item::new(
            "disk",
            State::Unknown,
            Weight::Node,
            "no home directory",
        )];
    };
    let mut volumes: Vec<Volume> = Vec::new();
    let mut items = Vec::new();
    for (path, holds_node) in watched(&home) {
        match host.statvfs(&path) {
            Ok(stat) => match volumes.iter_mut().find(|v| v.fs_id == stat.fs_id) {
                Some(v) => {
                    v.paths.push(path);
                    v.holds_node |= holds_node;
                }
                None => volumes.push(Volume {
                    fs_id: stat.fs_id,
                    paths: vec![path],
                    total: stat.total,
                    avail: stat.avail,
                    holds_node,
                }),
            },
            // A path that is not there (no Docker, no model cache yet) has nothing to watch.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => items.push(Item::new(
                &format!("disk:{path}"),
                State::Unknown,
                if holds_node {
                    Weight::Node
                } else {
                    Weight::Item
                },
                format!("statvfs: {}", e.kind()),
            )),
        }
    }
    items.extend(volumes.into_iter().map(volume_item));
    items
}

fn volume_item(v: Volume) -> Item {
    let percent = if v.total == 0 {
        0.0
    } else {
        v.avail as f64 * 100.0 / v.total as f64
    };
    let state = if v.avail < 15 * GIB {
        State::Down
    } else if v.avail < 50 * GIB || percent < 10.0 {
        State::Degraded
    } else {
        State::Ok
    };
    let free_gib = v.avail / GIB;
    let detail = format!(
        "{free_gib} GiB free ({percent:.0}%) under {}",
        v.paths.join(", ")
    );
    Item::new(
        &format!("disk:{}", v.paths[0]),
        state,
        if v.holds_node {
            Weight::Node
        } else {
            Weight::Item
        },
        detail,
    )
    .with_values(json!({ "avail_bytes": v.avail, "total_bytes": v.total, "paths": v.paths }))
}

// ---- Fleet mounts (FLEET_MONITORING §5.2) ----

/// A mount the product depends on, with its floor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpectedMount {
    pub path: String,
    /// `None` is the default floor, the larger of 5 % and 20 GiB.
    pub min_free_bytes: Option<u64>,
    /// Whether a read-only mount is red (a backup destination must be writable).
    pub must_be_writable: bool,
}

/// One line of `/proc/self/mountinfo`: where it is mounted and whether it is read-only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MountEntry {
    pub point: String,
    pub read_only: bool,
}

/// The mount floor: the larger of 5 % of the filesystem and 20 GiB.
pub fn default_floor(total: u64) -> u64 {
    (total / 20).max(20 * GIB)
}

fn unescape(field: &str) -> String {
    let b = field.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let octal = b[i] == b'\\'
            && i + 3 < b.len()
            && b[i + 1..=i + 3].iter().all(|c| (b'0'..=b'7').contains(c));
        if octal {
            let v = u32::from(b[i + 1] - b'0') * 64
                + u32::from(b[i + 2] - b'0') * 8
                + u32::from(b[i + 3] - b'0');
            out.push((v & 0xff) as u8);
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parses `/proc/self/mountinfo`; a line that does not parse is skipped. The mount point is the
/// fifth field and the per-mount options the sixth; the super options come after the ` - `
/// separator (fstype, source, super options). A mount is read-only when either set says `ro`:
/// a read-only disk with a read-write bind mount shows `rw` per mount but `ro` in the superblock.
pub fn parse_mountinfo(text: &str) -> Vec<MountEntry> {
    text.lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split(' ').collect();
            let point = unescape(f.get(4)?);
            let opts = f.get(5)?;
            let sep = f.iter().skip(6).position(|x| *x == "-").map(|i| i + 6);
            let super_ro = sep
                .and_then(|i| f.get(i + 3))
                .is_some_and(|o| o.split(',').any(|o| o == "ro"));
            Some(MountEntry {
                point,
                read_only: super_ro || opts.split(',').any(|o| o == "ro"),
            })
        })
        .collect()
}

/// The last entry for a path: a later mount hides an earlier one.
fn find_mount<'a>(entries: &'a [MountEntry], path: &str) -> Option<&'a MountEntry> {
    let want = path.trim_end_matches('/');
    let want = if want.is_empty() { "/" } else { want };
    entries.iter().rev().find(|e| e.point == want)
}

/// Wiring: nothing calls this yet. Row FM-08b (`child_probe.rs`) wraps the `statvfs` below in a
/// child process with a deadline, one child per mount, so a hung network mount cannot stall the
/// sampler, and wires `probe_mounts` and `expected_for_node` into the collection.
///
/// One item per expected mount: red when it is not in mountinfo, read-only where it must be
/// writable, or under its floor. `statvfs` needs no root.
pub fn probe_mounts(host: &dyn Host, expected: &[ExpectedMount]) -> Vec<Item> {
    let entries = match host.read_file("/proc/self/mountinfo") {
        Ok(t) => parse_mountinfo(&t),
        Err(e) => {
            return vec![Item::new(
                "mount",
                State::Unknown,
                Weight::Item,
                format!("mountinfo: {}", e.kind()),
            )];
        }
    };
    expected
        .iter()
        .map(|m| mount_item(host, &entries, m))
        .collect()
}

fn mount_item(host: &dyn Host, entries: &[MountEntry], m: &ExpectedMount) -> Item {
    let name = format!("mount:{}", m.path);
    let Some(entry) = find_mount(entries, &m.path) else {
        return Item::new(
            &name,
            State::Down,
            Weight::Item,
            "not mounted (the path must be a mount point of its own, not a folder inside another mount)",
        )
        .with_values(json!({ "mounted": false }));
    };
    if entry.read_only && m.must_be_writable {
        return Item::new(&name, State::Down, Weight::Item, "mounted read-only")
            .with_values(json!({ "mounted": true, "read_only": true }));
    }
    let stat = match host.statvfs(&m.path) {
        Ok(s) => s,
        Err(e) => {
            return Item::new(
                &name,
                State::Unknown,
                Weight::Item,
                format!("statvfs: {}", e.kind()),
            );
        }
    };
    let floor = m
        .min_free_bytes
        .unwrap_or_else(|| default_floor(stat.total));
    let state = if stat.avail < floor {
        State::Down
    } else {
        State::Ok
    };
    let detail = if state == State::Down {
        format!(
            "{} GiB free, under its floor of {} GiB",
            stat.avail / GIB,
            floor.div_ceil(GIB)
        )
    } else {
        format!("{} GiB free", stat.avail / GIB)
    };
    Item::new(&name, state, Weight::Item, detail).with_values(json!({
        "mounted": true,
        "read_only": entry.read_only,
        "avail_bytes": stat.avail,
        "total_bytes": stat.total,
        "floor_bytes": floor,
    }))
}

/// Paths the node itself knows and the additions file does not: the forge's data folder and the
/// model cache when it lives on another disk than `/` (the caller decides that).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NodeMountSources {
    pub forge_data: Option<String>,
    pub model_cache: Option<String>,
}

/// The mounts to watch on `node`: the additions file's `[[mount]]` rules, its backup
/// destinations with `mount = true`, and the forge data folder and model cache in `extra`, each
/// path once (an explicit `[[mount]]` floor wins).
pub fn expected_for_node(
    cfg: &crate::fleet_config::FleetConfig,
    node: &str,
    extra: &NodeMountSources,
) -> Vec<ExpectedMount> {
    let mut out: Vec<ExpectedMount> = cfg
        .mounts
        .iter()
        .filter(|r| r.node == node)
        .map(|r| ExpectedMount {
            path: r.path.clone(),
            min_free_bytes: Some(r.min_free_bytes),
            must_be_writable: false,
        })
        .collect();
    for b in cfg.backups.iter().filter(|b| b.node == node && b.mount) {
        match out.iter_mut().find(|m| m.path == b.path) {
            Some(m) => m.must_be_writable = true,
            None => out.push(ExpectedMount {
                path: b.path.clone(),
                min_free_bytes: None,
                must_be_writable: true,
            }),
        }
    }
    for p in extra.forge_data.iter().chain(&extra.model_cache) {
        if !out.iter().any(|m| &m.path == p) {
            out.push(ExpectedMount {
                path: p.clone(),
                min_free_bytes: None,
                must_be_writable: false,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeHost;

    fn host() -> FakeHost {
        FakeHost {
            home: Some("/h".into()),
            ..Default::default()
        }
    }

    #[test]
    fn paths_on_one_filesystem_are_counted_once() {
        let h = host()
            .volume("/", 1, 900, 400)
            .volume("/h", 1, 900, 400)
            .volume("/h/.ragon", 1, 900, 400);
        let items = probe(&h);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "disk:/");
        assert_eq!(items[0].state, State::Ok);
        assert_eq!(items[0].weight, Weight::Node, "`~` is on it");
    }

    #[test]
    fn thresholds_are_50_gib_or_10_percent_and_15_gib() {
        let state = |total, avail| probe(&host().volume("/", 1, total, avail))[0].state;
        assert_eq!(state(400, 60), State::Ok);
        assert_eq!(state(900, 60), State::Degraded, "under 10 % free");
        assert_eq!(state(900, 49), State::Degraded);
        assert_eq!(state(100, 60), State::Ok);
        assert_eq!(state(1000, 90), State::Degraded, "under 10 % free");
        assert_eq!(state(900, 15), State::Degraded);
        assert_eq!(state(900, 14), State::Down);
    }

    #[test]
    fn a_missing_path_is_skipped() {
        assert!(probe(&host()).is_empty());
        let mut h = host().volume("/", 1, 900, 400);
        h.fs.clear();
        assert!(probe(&h).is_empty());
    }

    #[test]
    fn a_filesystem_without_the_model_cache_or_home_cannot_make_the_node_down() {
        let h = host().volume("/", 1, 900, 5).volume("/h", 2, 900, 800);
        let items = probe(&h);
        let root = items.iter().find(|i| i.name == "disk:/").unwrap();
        assert_eq!((root.state, root.weight), (State::Down, Weight::Item));
        assert_eq!(crate::node_state(&items), State::Degraded);
    }

    #[test]
    fn no_home_is_unknown() {
        let h = FakeHost::default();
        assert_eq!(probe(&h)[0].state, State::Unknown);
    }

    fn mi(points: &[(&str, &str)]) -> FakeHost {
        let text: String = points
            .iter()
            .enumerate()
            .map(|(i, (p, o))| format!("{i} 1 8:1 / {p} {o} shared:1 - ext4 /dev/sda1 rw\n"))
            .collect();
        let mut h = host();
        h.files.insert("/proc/self/mountinfo".into(), text);
        h
    }

    fn want(path: &str, min: Option<u64>, w: bool) -> ExpectedMount {
        ExpectedMount {
            path: path.into(),
            min_free_bytes: min,
            must_be_writable: w,
        }
    }

    #[test]
    fn an_unmounted_mount_point_is_red_even_with_free_space() {
        let h = mi(&[("/", "rw")]).volume("/mnt/b", 1, 900, 800);
        let i = &probe_mounts(&h, &[want("/mnt/b", None, true)])[0];
        assert_eq!(i.state, State::Down);
        assert!(i.detail.starts_with("not mounted"));
    }

    #[test]
    fn a_read_only_backup_mount_is_red_but_a_plain_mount_is_not() {
        let h = mi(&[("/mnt/b", "ro,relatime")]).volume("/mnt/b", 1, 900, 800);
        assert_eq!(
            probe_mounts(&h, &[want("/mnt/b", None, true)])[0].state,
            State::Down
        );
        assert_eq!(
            probe_mounts(&h, &[want("/mnt/b", None, false)])[0].state,
            State::Ok
        );
    }

    #[test]
    fn the_default_floor_is_the_larger_of_5_percent_and_20_gib() {
        let state = |total, avail| {
            let h = mi(&[("/m", "rw")]).volume("/m", 1, total, avail);
            probe_mounts(&h, &[want("/m", None, false)])[0].state
        };
        assert_eq!(
            state(100, 20),
            State::Ok,
            "20 GiB is the floor of a small disk"
        );
        assert_eq!(state(100, 19), State::Down);
        assert_eq!(state(1000, 50), State::Ok, "5 % of 1000 is 50");
        assert_eq!(state(1000, 49), State::Down);
    }

    #[test]
    fn an_explicit_floor_replaces_the_default() {
        let h = mi(&[("/m", "rw")]).volume("/m", 1, 1000, 60);
        assert_eq!(
            probe_mounts(&h, &[want("/m", Some(50 * GIB), false)])[0].state,
            State::Ok
        );
        assert_eq!(
            probe_mounts(&h, &[want("/m", Some(70 * GIB), false)])[0].state,
            State::Down
        );
        assert_eq!(
            probe_mounts(&h, &[want("/m", Some(0), false)])[0].state,
            State::Ok
        );
    }

    #[test]
    fn mountinfo_escapes_and_later_mounts_win() {
        let h = mi(&[("/mnt/my\\040disk", "rw"), ("/mnt/my\\040disk", "ro")]).volume(
            "/mnt/my disk",
            1,
            900,
            800,
        );
        let i = &probe_mounts(&h, &[want("/mnt/my disk/", None, true)])[0];
        assert_eq!(
            i.state,
            State::Down,
            "the later, read-only mount hides the first"
        );
        assert_eq!(i.detail, "mounted read-only");
    }

    #[test]
    fn no_mountinfo_is_unknown_and_never_red() {
        let h = host();
        assert_eq!(
            probe_mounts(&h, &[want("/m", None, false)])[0].state,
            State::Unknown
        );
        assert!(probe_mounts(&mi(&[]), &[]).is_empty());
    }

    #[test]
    fn expected_mounts_come_from_the_additions_file_for_one_node() {
        use crate::fleet_config::{Backup, FleetConfig, MountRule};
        let cfg = FleetConfig {
            mounts: vec![
                MountRule {
                    node: "a".into(),
                    path: "/mnt/x".into(),
                    min_free_bytes: 7,
                },
                MountRule {
                    node: "b".into(),
                    path: "/mnt/y".into(),
                    min_free_bytes: 8,
                },
            ],
            backups: vec![
                Backup {
                    node: "a".into(),
                    path: "/mnt/x".into(),
                    mount: true,
                    every_secs: 3600,
                },
                Backup {
                    node: "a".into(),
                    path: "/mnt/z".into(),
                    mount: true,
                    every_secs: 3600,
                },
                Backup {
                    node: "a".into(),
                    path: "/mnt/w".into(),
                    mount: false,
                    every_secs: 3600,
                },
            ],
            ..Default::default()
        };
        assert_eq!(
            expected_for_node(&cfg, "a", &NodeMountSources::default()),
            vec![want("/mnt/x", Some(7), true), want("/mnt/z", None, true)]
        );
        let extra = NodeMountSources {
            forge_data: Some("/srv/forge".into()),
            model_cache: Some("/mnt/x".into()),
        };
        assert_eq!(
            expected_for_node(&cfg, "a", &extra),
            vec![
                want("/mnt/x", Some(7), true),
                want("/mnt/z", None, true),
                want("/srv/forge", None, false)
            ],
            "the forge folder is added, a path already listed is not doubled"
        );
    }

    #[test]
    fn a_read_only_superblock_under_a_read_write_bind_is_read_only() {
        let text = "1 0 8:1 / /mnt/b rw,relatime shared:1 - ext4 /dev/sda1 ro,errors=remount-ro\n";
        assert!(parse_mountinfo(text)[0].read_only);
        let text = "1 0 8:1 / /mnt/b rw,relatime - ext4 /dev/sda1 rw\n";
        assert!(!parse_mountinfo(text)[0].read_only);
        let text = "1 0 8:1 / /mnt/b rw - ext4 /dev/sda1\n";
        assert!(
            !parse_mountinfo(text)[0].read_only,
            "no super options is not ro"
        );
    }

    #[test]
    fn a_subdirectory_of_a_mount_says_it_must_be_a_mount_point() {
        let h = mi(&[("/mnt", "rw")]).volume("/mnt/b", 1, 900, 800);
        let i = &probe_mounts(&h, &[want("/mnt/b", None, false)])[0];
        assert_eq!(i.state, State::Down);
        assert!(i.detail.contains("must be a mount point"));
    }
}
