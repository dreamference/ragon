"""Whether the backup folder and the forge are on two disks, on Linux and on macOS (#4463).

The kernel's tables are a made-up tree in a scratch folder; no disk of this machine is read.
"""

import plistlib
import subprocess
import sys
from pathlib import Path

import pytest


@pytest.fixture
def linux(tmp_path, monkeypatch):
    """A machine whose mounts and disks the test states; returns `mount`, `disk` and `apart`."""
    from dreamference.forge import forge_disk

    windows = sys.platform == "win32"
    system, table = tmp_path / "sys", tmp_path / "mountinfo"
    lines: list[str] = []
    monkeypatch.setattr(forge_disk, "SYSTEM", system)
    monkeypatch.setattr(forge_disk, "MOUNTINFO", table)
    monkeypatch.setattr("sys.platform", "linux")

    class Machine:
        @staticmethod
        def disk(number: str, *parts: str, slaves: tuple[str, ...] = ()) -> Path:
            """A block device: `sda`, or `sda sda1` for a partition of it."""
            if windows:
                pytest.skip("Windows cannot create Linux block-device paths")
            folder = system / "devices" / Path(*parts)
            folder.mkdir(parents=True, exist_ok=True)
            if len(parts) > 1:
                (folder / "partition").write_text("1\n", encoding="utf-8")
            for slave in slaves:
                (folder / "slaves").mkdir(exist_ok=True)
                target = (system / "class" / "block" / slave).resolve()
                (folder / "slaves" / slave).symlink_to(target)
            for link in (system / "dev/block" / number, system / "class/block" / parts[-1]):
                link.parent.mkdir(parents=True, exist_ok=True)
                link.symlink_to(folder)
            return folder

        @staticmethod
        def mount(name: str, number: str, kind: str, source: str) -> Path:
            """Mount something at a folder of the scratch tree."""
            point = tmp_path / name
            point.mkdir(exist_ok=True)
            shown = str(point).replace(" ", "\\040")
            lines.append(f"{len(lines) + 30} 1 {number} / {shown} rw shared:1 - {kind} {source} rw")
            table.write_text("\n".join(lines) + "\n", encoding="utf-8")
            return point

        @staticmethod
        def apart(first: Path, second: Path) -> bool:
            return forge_disk.ForgeDisk.apart(first, second)

    return Machine


def test_linux_device_fixture_skips_on_windows(monkeypatch, request):
    monkeypatch.setattr("sys.platform", "win32")
    linux = request.getfixturevalue("linux")
    with pytest.raises(pytest.skip.Exception, match="Linux block-device paths"):
        linux.disk("8:1", "sda", "sda1")


def test_two_partitions_of_one_disk_are_one_disk(linux):
    linux.disk("8:0", "sda")
    linux.disk("8:1", "sda", "sda1")
    linux.disk("8:2", "sda", "sda2")
    linux.disk("8:16", "sdb")
    linux.disk("8:17", "sdb", "sdb1")
    main = linux.mount("main", "8:1", "ext4", "/dev/sda1")
    home = linux.mount("home", "8:2", "ext4", "/dev/sda2")
    usb = linux.mount("usb disk", "8:17", "ext4", "/dev/sdb1")
    assert linux.apart(main, home) is False
    assert linux.apart(main, usb) is True
    assert linux.apart(main, usb / "not" / "made" / "yet") is True


def test_two_subvolumes_of_one_btrfs_disk_are_one_disk(linux, tmp_path):
    linux.disk("8:0", "sda")
    linux.disk("8:1", "sda", "sda1")
    linux.disk("8:16", "sdb")
    linux.disk("8:32", "sdc")
    root = linux.mount("root", "0:30", "btrfs", "/dev/sda1")
    home = linux.mount("home", "0:31", "btrfs", "/dev/sda1")
    other = linux.mount("other", "0:32", "btrfs", "/dev/sdb")
    assert linux.apart(root, home) is False
    assert linux.apart(root, other) is True
    # One file system over sdb and sdc: a backup on sdc shares a disk with it.
    devices = tmp_path / "sys/fs/btrfs/1234/devices"
    devices.mkdir(parents=True)
    for name in ("sdb", "sdc"):
        (devices / name).symlink_to(tmp_path / "sys/devices" / name)
    third = linux.mount("third", "8:32", "ext4", "/dev/sdc")
    assert linux.apart(other, third) is False


def test_encrypted_volumes_raids_and_image_files_are_followed_to_their_disks(linux):
    linux.disk("259:0", "nvme0n1")
    linux.disk("259:1", "nvme0n1", "nvme0n1p1")
    linux.disk("259:2", "nvme0n1", "nvme0n1p2")
    linux.disk("259:3", "nvme0n2")
    linux.disk("259:9", "nvme1n1")
    linux.disk("253:0", "dm-0", slaves=("nvme0n1p1",))
    linux.disk("253:1", "dm-1", slaves=("dm-0",))
    linux.disk("9:0", "md0", slaves=("nvme0n1p2", "nvme1n1"))
    main = linux.mount("main", "253:1", "ext4", "/dev/mapper/main")
    assert linux.apart(main, linux.mount("two", "259:2", "ext4", "/dev/nvme0n1p2")) is False
    assert linux.apart(main, linux.mount("raid", "9:0", "ext4", "/dev/md0")) is False
    assert linux.apart(main, linux.mount("space", "259:3", "ext4", "/dev/nvme0n2")) is False
    assert linux.apart(main, linux.mount("real", "259:9", "ext4", "/dev/nvme1n1")) is True
    loop = linux.disk("7:0", "loop0")
    (loop / "loop").mkdir()
    (loop / "loop/backing_file").write_text(f"{main}/image\n", encoding="utf-8")
    assert linux.apart(main, linux.mount("image", "7:0", "ext4", "/dev/loop0")) is False


@pytest.mark.parametrize(
    ("kind", "source", "apart"),
    [
        ("nfs4", "nas:/export/backup", True),
        ("cifs", "//nas/backup", True),
        ("fuse.sshfs", "someone@nas:/backup", True),
        ("nfs4", "localhost:/export", False),
        ("nfs4", "127.0.0.1:/export", False),
        ("cifs", "//localhost/share", False),
        ("tmpfs", "tmpfs", False),
        ("overlay", "overlay", False),
        ("zfs", "pool/data", False),
        ("9p", "D:\\", False),
    ],
)
def test_a_network_share_is_apart_and_what_cannot_be_told_is_not(linux, kind, source, apart):
    linux.disk("8:0", "sda")
    main = linux.mount("main", "8:0", "ext4", "/dev/sda")
    assert linux.apart(main, linux.mount("target", "0:50", kind, source)) is apart


def test_without_the_kernels_tables_the_warning_shows(linux, tmp_path):
    assert linux.apart(tmp_path / "a", tmp_path / "b") is False


@pytest.fixture
def mac(tmp_path, monkeypatch):
    """A Mac: `df` names each folder's volume and `diskutil` the disk under it."""
    from dreamference.forge import forge_disk

    volumes: dict[str, str] = {}
    parents = {
        "/dev/disk3s5": {"ParentWholeDisk": "disk3", "APFSPhysicalStores": [{"APFSPhysicalStore": "disk0s2"}]},
        "/dev/disk3s6": {"ParentWholeDisk": "disk3", "APFSPhysicalStores": [{"APFSPhysicalStore": "disk0s2"}]},
        "/dev/disk0s4": {"ParentWholeDisk": "disk0"},
        "/dev/disk5s1": {"ParentWholeDisk": "disk5", "APFSPhysicalStores": [{"APFSPhysicalStore": "disk4s2"}]},
    }  # fmt: skip

    def run(command, **_):
        if command[0] == "df":
            text = f"Filesystem 512-blocks Used\n{volumes[command[-1]]} 9 9 9 9% /x y\n"
            return subprocess.CompletedProcess(command, 0, text.encode(), b"")
        found = parents.get(command[-1])
        output = plistlib.dumps(found) if found else b""
        return subprocess.CompletedProcess(command, 0 if found else 1, output, b"")

    monkeypatch.setattr("sys.platform", "darwin")
    monkeypatch.setattr(subprocess, "run", run)

    def apart(first: str, second: str) -> bool:
        for name, volume in (("a", first), ("b", second)):
            (tmp_path / name).mkdir(exist_ok=True)
            volumes[str((tmp_path / name).resolve())] = volume
        return forge_disk.ForgeDisk.apart(tmp_path / "a", tmp_path / "b")

    return apart


@pytest.mark.parametrize(
    ("first", "second", "apart"),
    [
        ("/dev/disk3s5", "/dev/disk3s5", False),
        ("/dev/disk3s5", "/dev/disk3s6", False),
        ("/dev/disk3s5", "/dev/disk0s4", False),
        ("/dev/disk3s5", "/dev/disk5s1", True),
        ("/dev/disk3s5", "//someone@nas/backup", True),
        ("/dev/disk3s5", "nas:/backup", True),
        ("/dev/disk3s5", "localhost:/backup", False),
        ("/dev/disk3s5", "/dev/disk9s1", False),
        ("/dev/disk3s5", "map", False),
    ],
)
def test_volumes_of_one_mac_disk_are_one_disk(mac, first, second, apart):
    assert mac(first, second) is apart


def test_the_backup_warning_follows_the_disk(linux, tmp_path, monkeypatch):
    from dreamference.forge import ForgeBackup, ForgeSettings

    linux.disk("8:0", "sda")
    linux.disk("8:1", "sda", "sda1")
    linux.disk("8:2", "sda", "sda2")
    linux.disk("8:16", "sdb")
    monkeypatch.setenv("HOME", str(linux.mount("home", "8:1", "ext4", "/dev/sda1")))
    ForgeSettings.data_dir().mkdir(parents=True)
    ForgeBackup.configure(folder=linux.mount("partition", "8:2", "ext4", "/dev/sda2"))
    assert ForgeBackup.destination_warning()[0] == "same_disk"
    ForgeBackup.configure(folder=linux.mount("usb", "8:16", "ext4", "/dev/sdb"))
    assert ForgeBackup.destination_warning() == (None, "")
