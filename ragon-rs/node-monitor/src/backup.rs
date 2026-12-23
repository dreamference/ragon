//! Backups (FLEET_MONITORING §5.1): the actual state of a backup destination, not the unit's exit
//! code. Sources: the forge's own backup folder, the backup folders of Admin mode (handed in by the
//! caller, `backup.status` is not built yet) and the `[[backup]]` folders of the additions file.
//! Each source runs the same checks in the same order and stops at the first red: the destination
//! exists; it is a mount when it should be (first, because an unmounted mount point is an empty
//! folder on the root disk); it is readable and not empty; the newest entry is young enough; it is
//! larger than zero; there is room for two more. The probe reads names, sizes and times without
//! opening backup data, touching keys or running a backup tool. A worker probes each destination
//! under a deadline so an uncertain path cannot block the monitor.

use crate::child_probe::{DEADLINE, MountProbes};
use crate::fleet_config::FleetConfig;
use crate::host::{BackupEntries, BackupTree, Host, PathStat};
use crate::{Item, State, Weight};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::io::{self, ErrorKind};
use std::path::{Component, Path};
use std::time::Duration;

const HOUR: u64 = 3600;
/// The forge backs up nightly (`ragon-forge-backup.timer`).
const FORGE_EVERY_SECS: u64 = 24 * HOUR;
/// Bounds on snapshot candidates and the nested walk. Freshness still uses every eligible name.
const MAX_ENTRIES: usize = 5000;
const MAX_DEPTH: usize = 32;

/// Where the monitor learned about a backup destination.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    Forge,
    Admin,
    File,
}

/// Where one backup lives and how often it should be new.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub origin: Origin,
    pub path: String,
    /// Whether the destination should be a mount point.
    pub mount: bool,
    /// None for mirror receipts, which have no per-node delivery schedule.
    pub every_secs: Option<u64>,
}

fn forge_enabled(host: &dyn Host, config_dir: &str) -> io::Result<bool> {
    if let Some(enabled) = host.env("DREAMFERENCE_FORGE") {
        let enabled = enabled.trim().to_ascii_lowercase();
        if !enabled.is_empty() {
            return Ok(!matches!(enabled.as_str(), "0" | "false" | "no" | "off"));
        }
    }

    let text = match host.read_file(&format!("{config_dir}/config.toml")) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(e),
    };
    if let Ok(config) = text.parse::<toml::Table>() {
        return Ok(config
            .get("forge")
            .and_then(toml::Value::as_table)
            .and_then(|forge| forge.get("enabled"))
            .and_then(toml::Value::as_bool)
            != Some(false));
    }

    // Like the forge, honor the switch its writer emits even if the rest of the TOML is broken.
    let mut in_forge = false;
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.starts_with('[') {
            in_forge = line.split_whitespace().collect::<String>() == "[forge]";
        } else if in_forge
            && line
                .split('=')
                .next()
                .is_some_and(|key| key.trim() == "enabled")
        {
            let value = line.split_once('=').map_or(line, |(_, value)| value);
            return Ok(!value.trim().eq_ignore_ascii_case("false"));
        }
    }
    Ok(true)
}

/// The record owns the nightly dump. A mirror only stores copies when selected by the record.
/// Read the configuration here and leave all destination I/O to the probe.
fn forge_source(host: &dyn Host) -> io::Result<Option<Source>> {
    let Some(home) = host.home() else {
        return Ok(None);
    };
    let config_dir = format!("{home}/.config/dreamference");
    if !forge_enabled(host, &config_dir)? {
        return Ok(None);
    }
    let state = match host.read_file(&format!("{config_dir}/forge/state.json")) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let state = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&state)?;
    let (folder, every_secs) = match state.get("role") {
        None => return Ok(None),
        Some(role) if role == "record" => ("dumps", Some(FORGE_EVERY_SECS)),
        Some(role) if role == "mirror" => ("backups", None),
        Some(_) => return Err(io::Error::new(ErrorKind::InvalidData, "invalid forge role")),
    };
    Ok(Some(Source {
        origin: Origin::Forge,
        path: format!("{home}/.local/share/dreamference/forge/{folder}"),
        mount: false,
        every_secs,
    }))
}

/// Every source of this node, with any error discovering its forge source.
pub fn sources(
    host: &dyn Host,
    node: &str,
    admin: &[Source],
    config: &FleetConfig,
) -> (Vec<Source>, Option<Item>) {
    let (mut out, discovery_error) = match forge_source(host) {
        Ok(source) => (source.into_iter().collect::<Vec<_>>(), None),
        Err(e) => (
            Vec::new(),
            Some(Item::new(
                "backup:forge",
                State::Unknown,
                Weight::Item,
                format!("forge backup configuration unreadable: {}", e.kind()),
            )),
        ),
    };
    out.extend(admin.iter().cloned());
    out.extend(
        config
            .backups
            .iter()
            .filter(|b| b.node == node)
            .map(|b| Source {
                origin: Origin::File,
                path: b.path.clone(),
                mount: b.mount,
                every_secs: Some(b.every_secs),
            }),
    );
    (out, discovery_error)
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
        "nfs" | "nfs4" | "cifs" | "smb3" | "smbfs" | "ceph" | "glusterfs" | "9p" | "autofs"
    ) || fstype.starts_with("fuse.sshfs")
        || fstype.starts_with("fuse.rclone")
}

/// The mount a path sits on: the longest mount point that is the path or its parent.
pub fn mount_of<'a>(table: &'a [MountEntry], path: &str) -> Option<&'a MountEntry> {
    let path = Path::new(path);
    table
        .iter()
        .filter(|m| path.starts_with(&m.point))
        .max_by_key(|m| (m.point.len(), is_network_fs(&m.fstype)))
}

fn read_mount_table(host: &dyn Host) -> io::Result<Vec<MountEntry>> {
    let table = parse_mountinfo(&host.read_file("/proc/self/mountinfo")?);
    if table.iter().any(|entry| entry.point == "/") {
        Ok(table)
    } else {
        Err(io::ErrorKind::InvalidData.into())
    }
}

/// A mount key decided without filesystem I/O. Use the first network mount on the path,
/// since reaching a mount nested below it may also need that share to answer.
fn probe_mount<'a>(table: &'a [MountEntry], source: &Source) -> Option<&'a str> {
    let path = Path::new(&source.path);
    if !(path.is_absolute() || source.path.starts_with('/'))
        || path.components().any(|part| part == Component::ParentDir)
    {
        return None;
    }
    table
        .iter()
        .filter(|m| is_network_fs(&m.fstype) && path.starts_with(&m.point))
        .min_by_key(|m| m.point.len())
        .or_else(|| mount_of(table, &source.path))
        .map(|m| m.point.as_str())
}

fn unknown(source: &Source, detail: &str) -> Item {
    Item::new(&item_name(source), State::Unknown, Weight::Item, detail)
        .with_values(json!({"origin": source.origin, "path": source.path}))
}

pub(crate) fn probe_group(host: &dyn Host, mount: &str, sources: &[Source]) -> Vec<Item> {
    let table = read_mount_table(host);
    sources
        .iter()
        .map(|source| match table.as_deref() {
            Ok(table) if probe_mount(table, source) == Some(mount) => {
                probe_source(host, source, table)
            }
            Ok(_) => unknown(source, "the destination mount changed before the probe"),
            Err(_) => unknown(source, "the mount table cannot be read"),
        })
        .collect()
}

fn red(source: &Source, why: impl Into<String>) -> Item {
    Item::new(&item_name(source), State::Down, Weight::Item, why)
        .with_values(json!({"origin": source.origin, "path": source.path}))
}

pub(crate) fn item_name(source: &Source) -> String {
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

struct BackupWalk<'a> {
    tree: &'a dyn BackupTree,
    nested_mounts: Vec<&'a Path>,
}

impl BackupWalk<'_> {
    fn contains(&self, path: &str) -> bool {
        let path = Path::new(path);
        !self
            .nested_mounts
            .iter()
            .any(|mount| path.starts_with(mount))
    }

    fn stat(&self, path: &str) -> io::Result<Option<PathStat>> {
        if self.contains(path) {
            self.tree.stat(path)
        } else {
            Ok(None)
        }
    }
}

/// Size of the regular files in a snapshot. Running out of budget or losing access leaves the
/// size unknown, since reporting a partial sum could make the capacity check pass falsely.
fn snapshot_size(
    walk: &BackupWalk<'_>,
    path: &str,
    depth: usize,
    remaining: &mut usize,
) -> io::Result<u64> {
    if depth == 0 {
        return Err(io::Error::other(
            "snapshot exceeds the directory depth limit",
        ));
    }
    let names = walk
        .tree
        .entries(path)?
        .take(*remaining + 1)
        .collect::<io::Result<Vec<_>>>()?;
    *remaining = remaining
        .checked_sub(names.len())
        .ok_or_else(|| io::Error::other("snapshot exceeds the entry limit"))?;
    names.into_iter().try_fold(0_u64, |total, name| {
        let child = format!("{path}/{name}");
        let bytes = match walk.stat(&child)? {
            Some(st) if st.is_dir => snapshot_size(walk, &child, depth - 1, remaining)?,
            Some(st) => st.size,
            None => 0,
        };
        total
            .checked_add(bytes)
            .ok_or_else(|| io::Error::other("snapshot size overflow"))
    })
}

#[derive(Default)]
struct Newest {
    mtime: u64,
    largest_file: u64,
    snapshots: Vec<String>,
    too_many_snapshots: bool,
}

impl Newest {
    /// When timestamps match, use the larger backup.
    fn size(self, walk: &BackupWalk<'_>) -> io::Result<u64> {
        if self.too_many_snapshots {
            return Err(io::Error::other("newest snapshots exceed the entry limit"));
        }
        let mut remaining = MAX_ENTRIES;
        self.snapshots
            .into_iter()
            .try_fold(self.largest_file, |largest, name| {
                let bytes = snapshot_size(walk, &name, MAX_DEPTH, &mut remaining)?;
                Ok(largest.max(bytes))
            })
    }
}

/// Find the newest timestamp before inspecting the contents of any snapshot.
fn newest(
    walk: &BackupWalk<'_>,
    source: &Source,
    names: BackupEntries<'_>,
) -> io::Result<(bool, Option<Newest>)> {
    let mut has_entries = false;
    let mut newest: Option<Newest> = None;
    for name in names {
        let name = name?;
        if (source.origin == Origin::Forge && name.starts_with(".receiving-"))
            || !walk.contains(&name)
        {
            continue;
        }
        has_entries = true;
        let Some(st) = walk.tree.stat(&name)? else {
            continue;
        };
        let latest = newest.get_or_insert_with(Newest::default);
        if st.mtime < latest.mtime {
            continue;
        }
        if st.mtime > latest.mtime {
            latest.mtime = st.mtime;
            latest.largest_file = 0;
            latest.snapshots.clear();
            latest.too_many_snapshots = false;
        }
        if !st.is_dir {
            latest.largest_file = latest.largest_file.max(st.size);
        } else if latest.snapshots.len() < MAX_ENTRIES {
            latest.snapshots.push(name);
        } else {
            latest.too_many_snapshots = true;
        }
    }
    Ok((has_entries, newest))
}

fn no_receipts(source: &Source) -> Item {
    Item::new(
        &item_name(source),
        State::Off,
        Weight::Item,
        "this mirror has no published backup copies",
    )
}

/// Probes one source: the six checks in order, stopping at the first red. A bare automount is
/// checked before stat so the probe can report it without triggering the mount.
fn probe_source(host: &dyn Host, source: &Source, table: &[MountEntry]) -> Item {
    let dest = &source.path;
    let mount = mount_of(table, dest);
    let anchor = mount.map_or("/", |m| m.point.as_str());
    let mounted = table
        .iter()
        .any(|m| Path::new(&m.point) == Path::new(dest) && m.fstype != "autofs");
    if source.mount && !mounted && mount.is_some_and(|m| m.fstype == "autofs") {
        return red(source, format!("{dest} is not mounted"));
    }
    // 1. The destination exists. Opening pins the directory for all subsequent reads.
    let tree = match host.open_backup_tree(anchor, dest) {
        Ok(tree) => tree,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            if source.every_secs.is_none() {
                return no_receipts(source);
            }
            return red(source, format!("destination {dest} is missing"));
        }
        Err(e) if e.raw_os_error() == Some(libc::ENOTDIR) => {
            return red(source, format!("{dest} is not a folder"));
        }
        Err(e) if e.raw_os_error() == Some(libc::ELOOP) => {
            return unknown(source, "the destination path contains a symbolic link");
        }
        Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
            return unknown(
                source,
                "the destination mount changed before it could be opened",
            );
        }
        Err(e) => {
            return red(
                source,
                format!("destination {dest} unreadable: {}", e.kind()),
            );
        }
    };
    // 2. A mount point is one. Check before reading any directory contents.
    if source.mount && !mounted {
        return red(source, format!("{dest} is not mounted"));
    }
    // 3. Readable and not empty. A receive in progress is never a published copy.
    let walk = BackupWalk {
        tree: tree.as_ref(),
        nested_mounts: table
            .iter()
            .filter_map(|entry| Path::new(&entry.point).strip_prefix(dest).ok())
            .filter(|relative| !relative.as_os_str().is_empty())
            .collect(),
    };
    let names = match tree.entries(".") {
        Ok(names) => names,
        Err(e) => return red(source, format!("{dest} unreadable: {}", e.kind())),
    };
    let (has_entries, newest) = match newest(&walk, source, names) {
        Ok(found) => found,
        Err(e) => {
            return red(
                source,
                format!("{dest} has an unreadable entry: {}", e.kind()),
            );
        }
    };
    if !has_entries {
        if source.every_secs.is_none() {
            return no_receipts(source);
        }
        return red(source, format!("{dest} is empty"));
    }
    let Some(newest) = newest else {
        return red(source, format!("{dest} has no regular files or snapshots"));
    };
    // 4. The newest entry is young enough, for sources with a delivery schedule.
    let age = host.now_unix().saturating_sub(newest.mtime);
    if let Some(limit) = source.every_secs.map(allowed_age)
        && age > limit
    {
        return red(
            source,
            format!("newest backup is {} old, over {}", human(age), human(limit)),
        );
    }
    // 5. Larger than zero.
    let size = match newest.size(&walk) {
        Ok(size) => size,
        Err(e) => {
            return Item::new(
                &item_name(source),
                State::Unknown,
                Weight::Item,
                format!("newest backup size cannot be determined: {e}"),
            );
        }
    };
    if size == 0 {
        return red(source, "newest backup is empty (0 bytes)");
    }
    // 6. Room for two more.
    let values = json!({
        "origin": source.origin,
        "path": dest,
        "age_secs": age,
        "newest_bytes": size,
    });
    match tree.available() {
        Ok(avail) if size > avail / 2 => {
            return Item::new(
                &item_name(source),
                State::Degraded,
                Weight::Item,
                format!(
                    "room for fewer than two more backups ({} bytes free)",
                    avail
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

/// Probes every source of this node. Keep `mounts` across rounds.
pub fn probe(
    host: &dyn Host,
    node: &str,
    admin: &[Source],
    config: &FleetConfig,
    mounts: &mut MountProbes,
) -> Vec<Item> {
    probe_with_budget(host, node, admin, config, mounts, DEADLINE)
}

fn probe_with_budget(
    host: &dyn Host,
    node: &str,
    admin: &[Source],
    config: &FleetConfig,
    mounts: &mut MountProbes,
    budget: Duration,
) -> Vec<Item> {
    let (sources, discovery_error) = sources(host, node, admin, config);
    let table = read_mount_table(host);
    if let Ok(table) = &table {
        mounts.retain_mounted(table);
    }
    let mut groups = BTreeMap::<String, Vec<_>>::new();
    let mut items = vec![None; sources.len()];
    for (index, source) in sources.into_iter().enumerate() {
        match table.as_deref() {
            Ok(table) => match probe_mount(table, &source) {
                Some(mount) => groups
                    .entry(mount.into())
                    .or_default()
                    .push((index, source)),
                None => {
                    items[index] = Some(unknown(
                        &source,
                        "the destination mount cannot be classified",
                    ))
                }
            },
            Err(_) => items[index] = Some(unknown(&source, "the mount table cannot be read")),
        }
    }
    mounts.round(host, groups, &mut items, budget);
    discovery_error
        .into_iter()
        .chain(
            items
                .into_iter()
                .map(|item| item.expect("every source was probed or marked unknown")),
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeHost;
    use crate::fleet_config::Backup;

    const NOW: u64 = 1_800_000_000;
    const GIB: u64 = 1 << 30;

    fn probe_source(host: &dyn Host, source: &Source) -> Item {
        let table = host.read_file("/proc/self/mountinfo").unwrap_or_default();
        super::probe_source(host, source, &parse_mountinfo(&table))
    }

    fn src(mount: bool, every: u64) -> Source {
        Source {
            origin: Origin::File,
            path: "/mnt/bk".into(),
            mount,
            every_secs: Some(every),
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
    fn an_autofs_stub_is_isolated_and_requires_a_real_mount() {
        let source = src(true, 86400);
        let stub = "41 36 0:52 / /mnt/bk rw - autofs systemd-1 rw\n";
        // No destination metadata is available: the probe can reject the stub without it.
        let h = FakeHost::default().file("/proc/self/mountinfo", stub);
        assert_eq!(
            probe_mount(&parse_mountinfo(stub), &source),
            Some("/mnt/bk")
        );
        assert!(probe_source(&h, &source).detail.contains("not mounted"));

        for table in [
            format!("{stub}{}", mounted()),
            format!("{}{stub}", mounted()),
        ] {
            let h = tree(GIB, 60).file("/proc/self/mountinfo", &table);
            assert_eq!(
                probe_mount(&parse_mountinfo(&table), &source),
                Some("/mnt/bk")
            );
            assert_eq!(probe_source(&h, &source).state, State::Ok);
        }
    }

    #[test]
    fn an_unreadable_mount_table_is_unknown_not_red() {
        let mut h = tree(GIB, 60);
        h.files.clear();
        let items = probe(
            &h,
            "n1",
            &[src(true, 86400)],
            &FleetConfig::default(),
            &mut MountProbes::default(),
        );
        assert_eq!(items[0].state, State::Unknown);
        assert!(h.backup_starts.borrow().is_empty());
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
    fn large_file_tie_uses_the_largest_file() {
        let mut h = tree(2 * GIB, 60);
        let mut names = Vec::new();
        for index in 0..(2 * MAX_ENTRIES) {
            let name = format!("tied-{index}.tar");
            h = h.stat(&format!("/mnt/bk/{name}"), false, GIB, NOW - 60);
            names.push(name);
        }
        names.push("n.tar".into());
        h.dirs.insert("/mnt/bk".into(), names);
        let item = probe_source(&h, &src(false, 86400));
        assert_eq!(item.state, State::Ok, "{}", item.detail);
        assert_eq!(item.values["newest_bytes"], 2 * GIB);
    }

    #[test]
    fn an_oversized_snapshot_tie_only_limits_the_newest_timestamp() {
        let mut h = tree(GIB, 60);
        let mut names = Vec::new();
        for index in 0..=MAX_ENTRIES {
            let name = format!("snapshot-{index}");
            h = h.stat(&format!("/mnt/bk/{name}"), true, 0, NOW - 120);
            names.push(name);
        }
        let source = src(false, 86400);
        h.dirs.insert("/mnt/bk".into(), names);
        let item = probe_source(&h, &source);
        assert_eq!(item.state, State::Unknown);
        assert!(
            item.detail
                .contains("newest snapshots exceed the entry limit")
        );

        h.dirs.get_mut("/mnt/bk").unwrap().push("n.tar".into());
        let item = probe_source(&h, &source);
        assert_eq!(item.state, State::Ok, "{}", item.detail);
        assert_eq!(item.values["newest_bytes"], GIB);
    }

    #[test]
    fn an_unreadable_free_space_is_unknown_not_ok() {
        let mut h = tree(GIB, 60);
        h.fs.clear();
        assert_eq!(probe_source(&h, &src(false, 3600)).state, State::Unknown);
    }

    const FORGE_STATE: &str = "/h/.config/dreamference/forge/state.json";
    const FORGE_CONFIG: &str = "/h/.config/dreamference/config.toml";
    const DUMPS: &str = "/h/.local/share/dreamference/forge/dumps";
    const RECEIPTS: &str = "/h/.local/share/dreamference/forge/backups";

    fn forge(role: &str) -> FakeHost {
        FakeHost {
            home: Some("/h".into()),
            now: NOW,
            ..FakeHost::default()
        }
        .file(FORGE_STATE, &json!({"role": role}).to_string())
        .file("/proc/self/mountinfo", &mounted())
    }

    fn forge_items(host: &FakeHost) -> Vec<Item> {
        probe(
            host,
            "n1",
            &[],
            &FleetConfig::default(),
            &mut MountProbes::default(),
        )
    }

    #[test]
    fn record_reports_missing_and_unreadable_dumps() {
        let mut h = forge("record");
        let items = forge_items(&h);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].state, State::Down);
        assert!(items[0].detail.contains("missing"));

        h.stat_errors
            .insert(DUMPS.into(), ErrorKind::PermissionDenied);
        let items = forge_items(&h);
        assert_eq!(items[0].state, State::Down);
        assert!(items[0].detail.contains("unreadable"));

        h.stat_errors.clear();
        let h = h.stat(DUMPS, true, 0, NOW);
        let items = forge_items(&h);
        assert_eq!(items[0].state, State::Down);
        assert!(items[0].detail.contains("unreadable"));
    }

    #[test]
    fn forge_role_changes_drop_retired_destinations_and_disabled_forge_is_ignored() {
        let old = NOW - 10 * FORGE_EVERY_SECS;
        let h = forge("mirror")
            .stat(DUMPS, true, 0, NOW)
            .dir(DUMPS, &["retired.tar"])
            .stat(&format!("{DUMPS}/retired.tar"), false, GIB, old)
            .stat(RECEIPTS, true, 0, NOW)
            .dir(RECEIPTS, &["spillover.tar"])
            .stat(&format!("{RECEIPTS}/spillover.tar"), false, GIB, old)
            .volume(RECEIPTS, 9, 1000, 500);
        let items = forge_items(&h);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, format!("backup:{RECEIPTS}"));
        assert_eq!(items[0].state, State::Ok, "{}", items[0].detail);

        let promoted = h.file(FORGE_STATE, r#"{"role":"record"}"#);
        let items = forge_items(&promoted);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, format!("backup:{DUMPS}"));
        assert_eq!(items[0].state, State::Down);
        assert!(items[0].detail.contains("old"));
        assert!(
            forge_items(&promoted.file(
                FORGE_CONFIG,
                "[forge]
enabled = false
"
            ))
            .is_empty()
        );
    }

    #[test]
    fn forge_enablement_matches_toml_and_keeps_the_malformed_file_fallback() {
        for config in [
            "[forge]\nenabled = false\n",
            "forge.enabled = false\n",
            "\"forge\". 'enabled' = false\n",
            "forge = { enabled = false }\n",
            "invalid = [\n[forge]\nenabled = FALSE # switched off\n",
        ] {
            let h = forge("record").file(FORGE_CONFIG, config);
            assert!(forge_items(&h).is_empty(), "{config:?}");
        }
        for config in [
            "[forge]\nenabled = \"false\"\n",
            "[[forge]]\nenabled = false\n",
            "[forge]\nenabled = true\n",
        ] {
            let h = forge("record").file(FORGE_CONFIG, config);
            assert_eq!(forge_items(&h).len(), 1, "{config:?}");
        }
    }

    #[test]
    fn optional_receipts_distinguish_absence_and_staging_from_access_errors() {
        let mut h = forge("mirror");
        assert_eq!(forge_items(&h)[0].state, State::Off);
        h.stat_errors
            .insert(RECEIPTS.into(), ErrorKind::PermissionDenied);
        let items = forge_items(&h);
        assert_eq!(items[0].state, State::Down);
        assert!(items[0].detail.contains("unreadable"));

        h.stat_errors.clear();
        let h = h.stat(RECEIPTS, true, 0, NOW);
        let items = forge_items(&h);
        assert_eq!(items[0].state, State::Down);
        assert!(items[0].detail.contains("unreadable"));
        let h = h.dir(RECEIPTS, &[".receiving-incomplete"]);
        assert_eq!(forge_items(&h)[0].state, State::Off);
    }

    #[test]
    fn unreadable_forge_state_does_not_hide_other_backup_sources() {
        let h = forge("record").file(FORGE_STATE, "{");
        let items = probe(
            &h,
            "n1",
            &[src(false, 86400)],
            &FleetConfig::default(),
            &mut MountProbes::default(),
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].state, State::Unknown);
        assert_eq!(items[1].state, State::Down);
    }

    #[test]
    fn a_snapshot_counts_nested_files_for_the_capacity_check() {
        let h = tree(GIB, 60)
            .dir("/mnt/bk", &["snap1"])
            .stat("/mnt/bk/snap1", true, 4096, NOW - 60)
            .dir("/mnt/bk/snap1", &["bundles"])
            .stat("/mnt/bk/snap1/bundles", true, 4096, NOW - 60)
            .dir("/mnt/bk/snap1/bundles", &["repo.bundle"])
            .stat("/mnt/bk/snap1/bundles/repo.bundle", false, 300 * GIB, NOW);
        let item = probe_source(&h, &src(false, 86400));
        assert_eq!(item.state, State::Degraded);
        assert_eq!(item.values["newest_bytes"], 300 * GIB);
    }

    #[test]
    fn unreadable_or_oversized_snapshot_walk_has_unknown_capacity() {
        let mut h =
            tree(GIB, 60)
                .dir("/mnt/bk", &["snap1"])
                .stat("/mnt/bk/snap1", true, 4096, NOW - 60);
        let source = src(false, 86400);
        assert_eq!(probe_source(&h, &source).state, State::Unknown);
        h.dirs
            .insert("/mnt/bk/snap1".into(), vec!["data".into(); MAX_ENTRIES + 1]);
        let item = probe_source(&h, &source);
        assert_eq!(item.state, State::Unknown);
        assert!(item.detail.contains("entry limit"));
    }

    #[test]
    fn forge_receive_staging_does_not_hide_a_published_backup() {
        let h = tree(GIB, 60)
            .dir("/mnt/bk", &[".receiving-new", "n.done", "n.tar"])
            .stat("/mnt/bk/.receiving-new", true, 4096, NOW)
            .stat("/mnt/bk/n.done", false, 0, NOW - 60);
        let source = Source {
            origin: Origin::Forge,
            ..src(false, 86400)
        };
        let item = probe_source(&h, &source);
        assert_eq!(item.state, State::Ok, "{}", item.detail);
        assert_eq!(item.values["newest_bytes"], GIB);
    }

    #[test]
    fn a_hidden_backup_is_eligible_when_it_is_the_only_entry() {
        let h = tree(GIB, 60)
            .dir("/mnt/bk", &[".backup"])
            .stat("/mnt/bk/.backup", false, GIB, NOW);
        assert_eq!(probe_source(&h, &src(false, 86400)).state, State::Ok);
    }

    #[test]
    fn the_newest_dotfile_in_a_parsed_additions_folder_is_used() {
        let h = tree(GIB, 40 * 86400)
            .dir("/mnt/bk", &["n.tar", ".fresh.tar"])
            .stat("/mnt/bk/.fresh.tar", false, 2 * GIB, NOW - 60);
        let config = crate::fleet_config::parse(
            "[[backup]]\nnode = \"n1\"\npath = \"/mnt/bk\"\nevery = \"1h\"\n",
            crate::fleet_config::Context::default(),
        )
        .unwrap();
        let items = probe(&h, "n1", &[], &config, &mut MountProbes::default());
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].state, State::Ok, "{}", items[0].detail);
        assert_eq!(items[0].values["newest_bytes"], 2 * GIB);
    }

    #[test]
    fn an_unreadable_entry_prevents_a_healthy_verdict() {
        let mut h = tree(GIB, 60).dir("/mnt/bk", &["n.tar", "unreadable.tar"]);
        h.stat_errors
            .insert("/mnt/bk/unreadable.tar".into(), ErrorKind::PermissionDenied);
        let item = probe_source(&h, &src(false, 86400));
        assert_eq!(item.state, State::Down);
        assert!(item.detail.contains("unreadable entry"));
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
    fn local_and_network_mounts_are_named_for_the_child_probe() {
        let table = parse_mountinfo(&mounted());
        assert_eq!(probe_mount(&table, &src(true, 86400)), Some("/mnt/bk"));
        assert_eq!(probe_mount(&table[..1], &src(true, 86400)), Some("/"));
        let nested = Source {
            path: "/mnt//./bk/nested".into(),
            ..src(false, 86400)
        };
        assert_eq!(probe_mount(&table, &nested), Some("/mnt/bk"));
    }

    #[test]
    fn a_hung_mount_keeps_its_child_and_turns_red_after_three_rounds() {
        use std::time::Instant;

        assert_eq!(DEADLINE, Duration::from_secs(20));
        let mut host = tree(GIB, 60).file(
            "/proc/self/mountinfo",
            &format!("{}41 36 0:51 / /mnt/other rw - nfs4 srv:/y rw\n", mounted()),
        );
        host.hung_backups = vec!["/mnt/bk".into()];
        let sources = [
            src(true, 86400),
            Source {
                path: "/mnt/bk/nested".into(),
                ..src(false, 86400)
            },
            Source {
                path: "/mnt/other".into(),
                ..src(false, 86400)
            },
        ];
        let mut mounts = MountProbes::default();
        let round = |host: &FakeHost, mounts: &mut MountProbes| {
            let start = Instant::now();
            let items = probe_with_budget(
                host,
                "n1",
                &sources,
                &FleetConfig::default(),
                mounts,
                Duration::from_millis(100),
            );
            assert!(start.elapsed() < Duration::from_secs(2));
            items
        };
        for expected in [State::Unknown, State::Unknown, State::Down] {
            let items = round(&host, &mut mounts);
            assert_eq!(items[0].state, expected);
            assert_eq!(items[1].state, expected);
            assert_eq!(items[2].state, State::Down);
            assert!(items[2].detail.contains("missing"));
            if expected == State::Down {
                assert_eq!(items[0].detail, "the share does not answer");
            }
        }
        let attempts = host.backup_starts.borrow().clone();
        assert_eq!(
            attempts
                .iter()
                .filter(|paths| paths[0] == "/mnt/bk")
                .count(),
            1
        );
        assert_eq!(attempts[0], ["/mnt/bk", "/mnt/bk/nested"]);
        assert_eq!(host.backup_kills.get(), 1);

        host.reap_backup.set(true);
        host.hung_backups.clear();
        assert_eq!(round(&host, &mut mounts)[0].state, State::Ok);
        host.reap_backup.set(false);
        host.hung_backups = vec!["/mnt/bk".into()];
        assert_eq!(round(&host, &mut mounts)[0].state, State::Unknown);
    }

    #[test]
    fn mount_table_failure_never_starts_an_unclassified_worker() {
        let mut host = tree(GIB, 60);
        host.hung_backups.push("/mnt/bk".into());
        let mut mounts = MountProbes::default();
        let round = |host: &FakeHost, mounts: &mut MountProbes| {
            probe_with_budget(
                host,
                "n1",
                &[src(true, 86400)],
                &FleetConfig::default(),
                mounts,
                Duration::from_millis(30),
            )
            .remove(0)
        };

        host.files.remove("/proc/self/mountinfo");
        assert!(round(&host, &mut mounts).detail.contains("mount table"));
        assert!(host.backup_starts.borrow().is_empty());
        assert!(host.backup_stats.borrow().is_empty());
        host = host.file("/proc/self/mountinfo", &mounted());
        assert!(round(&host, &mut mounts).detail.contains("timed out"));

        host = host.file("/proc/self/mountinfo", "invalid");
        assert!(round(&host, &mut mounts).detail.contains("mount table"));
        host = host.file("/proc/self/mountinfo", &mounted());
        assert!(round(&host, &mut mounts).detail.contains("timed out"));
        assert_eq!(*host.backup_starts.borrow(), [vec!["/mnt/bk"]]);
        assert_eq!(round(&host, &mut mounts).state, State::Down);

        host.reap_backup.set(true);
        host = host.file(
            "/proc/self/mountinfo",
            "36 1 8:1 / / rw - ext4 /dev/sda1 rw",
        );
        assert_eq!(round(&host, &mut mounts).state, State::Unknown);
        host = host.file("/proc/self/mountinfo", &mounted());
        assert_eq!(round(&host, &mut mounts).state, State::Unknown);
    }

    #[test]
    fn mounted_entries_and_nested_mounts_are_skipped_before_metadata() {
        let table = concat!(
            "36 1 8:1 / / rw - ext4 /dev/sda1 rw\n",
            "40 36 0:50 / /mnt/bk/share rw - nfs4 srv:/x rw\n",
            "41 36 0:51 / /mnt/bk/snap/share rw - nfs4 srv:/y rw\n",
        );
        let mut host = tree(GIB, 60)
            .file("/proc/self/mountinfo", table)
            .dir("/mnt/bk", &["share", "snap"])
            .stat("/mnt/bk/snap", true, 0, NOW - 60)
            .dir("/mnt/bk/snap", &["copy", "share"])
            .stat("/mnt/bk/snap/copy", false, GIB, NOW - 60);
        for path in ["/mnt/bk/share", "/mnt/bk/snap/share"] {
            host.stat_errors
                .insert(path.into(), ErrorKind::PermissionDenied);
        }
        let items = probe(
            &host,
            "n1",
            &[src(false, 86400)],
            &FleetConfig::default(),
            &mut MountProbes::default(),
        );
        assert_eq!(items[0].state, State::Ok, "{}", items[0].detail);
        assert_eq!(items[0].values["newest_bytes"], GIB);
        assert_eq!(
            *host.backup_stats.borrow(),
            ["/mnt/bk", "/mnt/bk/snap", "/mnt/bk/snap/copy"]
        );
    }

    #[test]
    fn sources_are_the_forge_folder_admin_folders_and_this_nodes_file_entries() {
        let mut h = forge("record");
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
            origin: Origin::Admin,
            path: "/srv/b".into(),
            mount: false,
            every_secs: Some(604800),
        }];
        let (got, error) = sources(&h, "n1", &admin, &cfg);
        assert!(error.is_none());
        let paths: Vec<&str> = got.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "/h/.local/share/dreamference/forge/dumps",
                "/srv/b",
                "/mnt/mine"
            ]
        );
        assert!(got[2].mount && got[2].every_secs == Some(3600));
        h.files.remove(FORGE_STATE);
        assert!(sources(&h, "n1", &[], &FleetConfig::default()).0.is_empty());
    }

    #[test]
    fn a_real_folder_tree_is_probed_with_the_real_host() {
        use crate::host::RealHost;
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap().join("backup");
        std::fs::create_dir(&base).unwrap();
        let path = base.to_string_lossy().to_string();
        let source = Source {
            origin: Origin::File,
            path: path.clone(),
            mount: false,
            every_secs: Some(3600),
        };
        let host = RealHost::new("/".into());
        assert!(probe_source(&host, &source).detail.contains("empty"));
        std::fs::write(base.join("b.tar"), b"x").unwrap();
        assert_eq!(probe_source(&host, &source).state, State::Ok);
        std::fs::remove_file(base.join("b.tar")).unwrap();
        let bundles = base.join("forge-20261204/bundles");
        std::fs::create_dir_all(&bundles).unwrap();
        assert!(probe_source(&host, &source).detail.contains("0 bytes"));
        // Even a symlink to a valid, nonempty file is never counted.
        #[cfg(unix)]
        {
            let target = temp.path().join("outside.bundle");
            std::fs::write(&target, b"outside the backup").unwrap();
            std::os::unix::fs::symlink(target, bundles.join("linked.bundle")).unwrap();
            assert!(probe_source(&host, &source).detail.contains("0 bytes"));
        }
        std::fs::write(bundles.join("repo.bundle"), b"bundle").unwrap();
        let item = probe_source(&host, &source);
        assert_eq!(item.state, State::Ok);
        assert_eq!(item.values["newest_bytes"], 6);
    }

    #[test]
    fn a_relative_or_dotdot_source_path_names_no_mount() {
        let table = parse_mountinfo(&mounted());
        for path in ["mnt/bk", "./mnt/bk", "/mnt/bk/../other", "../mnt/bk"] {
            let source = Source { path: path.into(), ..src(true, 86400) };
            assert_eq!(probe_mount(&table, &source), None, "{path}");
        }
    }
}
