"""Whether two folders are on two disks, so that one disk's failure leaves one of them.

A file system's device number does not say it: two partitions of one disk, and two btrfs or APFS
volumes, have different numbers. This follows a folder to the physical disks below its file
system. What cannot be followed counts as the same disk, so the operator sees the warning.
"""

import os
import plistlib
import re
import socket
import subprocess
import sys
from pathlib import Path
from typing import Any, Final

SYSTEM: Path = Path("/sys")
MOUNTINFO: Path = Path("/proc/self/mountinfo")
MACOS: Final[str] = "darwin"
NETWORK_TYPES: Final[frozenset[str]] = frozenset(
    {
        "nfs",
        "nfs4",
        "cifs",
        "smb3",
        "smbfs",
        "fuse.sshfs",
        "ceph",
        "glusterfs",
        "davfs",
        "fuse.rclone",
    }
)
BTRFS: Final[str] = "btrfs"
# btrfs and other file systems over several disks have a device number of no block device.
NO_DEVICE: Final[str] = "0:"
# Names of block devices that are memory.
MEMORY_DISKS: Final[tuple[str, ...]] = ("ram", "zram")
NVME: Final[re.Pattern] = re.compile(r"(nvme\d+)(?:c\d+)?n\d+")
OCTAL: Final[re.Pattern] = re.compile(r"\\([0-7]{3})")
APFS_SLICE: Final[re.Pattern] = re.compile(r"s\d+$")
# `<host>:<path>` and `<user>@<host>:<path>`, the host also as an IPv6 address in brackets.
REMOTE_PATH: Final[re.Pattern] = re.compile(r"(?:[^@/]*@)?(\[[^\]]+\]|[^:/\[\]]+):/?.*")
# `//<user>@<host>/<share>`, with or without a scheme.
REMOTE_SHARE: Final[re.Pattern] = re.compile(r"(?:\w+:)?//(?:[^@/]*@)?(\[[^\]]+\]|[^:/]+).*")
LOOPBACK: Final[re.Pattern] = re.compile(r"localhost|localhost\.localdomain|127\..*|::1|0\.0\.0\.0")
# How deep device mappers, RAID and loop files may lie on each other.
MAX_DEPTH: Final[int] = 12
COMMAND_TIMEOUT_S: Final[int] = 20
MOUNT_FIELDS: Final[int] = 5
SOURCE_FIELDS: Final[int] = 2


class ForgeDisk:
    """Compares the physical disks below two folders."""

    @classmethod
    def apart(cls, first: Path, second: Path) -> bool:
        """Tell whether two folders share no physical disk.

        Args:
            first: A folder.
            second: Another folder.

        Returns:
            bool: True only when the disks of both are known and none is in both.
        """
        one, other = cls.disks(first), cls.disks(second)
        return bool(one) and bool(other) and not (one or set()) & (other or set())

    @classmethod
    def disks(cls, path: Path, depth: int = 0) -> set[str] | None:
        """Name the physical disks, or the server, that hold a folder.

        Args:
            path: The folder; its nearest existing parent counts when it is missing.
            depth: How many image files were followed to get here.

        Returns:
            set[str] | None: The disks, or None when they cannot be told.
        """
        if depth > MAX_DEPTH:
            return None
        try:
            path = path.resolve()
            while not path.exists():
                path = path.parent
            if sys.platform == MACOS:
                return cls._macos(path)
            return cls._linux(path, depth)
        except (OSError, ValueError, RuntimeError, subprocess.SubprocessError):
            return None

    @classmethod
    def _linux(cls, path: Path, depth: int) -> set[str] | None:
        """Follow a folder on Linux from its mount to the disks below it.

        Args:
            path: An existing folder.
            depth: How many image files were followed to get here.

        Returns:
            set[str] | None: The disks, or None when they cannot be told.
        """
        mount = cls._mount(path)
        if mount is None:
            return None
        device, kind, source = mount
        if kind in NETWORK_TYPES:
            return cls._server(source)
        if kind == BTRFS or (device.startswith(NO_DEVICE) and source.startswith("/dev/")):
            name = os.path.realpath(source).rsplit("/", 1)[-1]
            names = {name}
            for members in (SYSTEM / "fs" / "btrfs").glob("*/devices"):
                found = {member.name for member in members.iterdir()}
                if name in found:
                    names |= found
            blocks = [SYSTEM / "class" / "block" / member for member in sorted(names)]
        elif device.startswith(NO_DEVICE):
            return None
        else:
            blocks = [SYSTEM / "dev" / "block" / device]
        return cls._together([cls._block(block, depth) for block in blocks])

    @classmethod
    def _mount(cls, path: Path) -> tuple[str, str, str] | None:
        """Find the mount a folder is on.

        Args:
            path: An existing folder.

        Returns:
            tuple[str, str, str] | None: Its device number, file system type and source, or None.
        """
        best: tuple[int, tuple[str, str, str]] | None = None
        for line in MOUNTINFO.read_text(encoding="utf-8", errors="surrogateescape").splitlines():
            before, _, after = line.partition(" - ")
            fields, source = before.split(), after.split()
            if len(fields) < MOUNT_FIELDS or len(source) < SOURCE_FIELDS:
                continue
            point = Path(cls._unescape(fields[4]))
            # The later of two mounts on one folder is the one in use.
            if path.is_relative_to(point) and (best is None or len(point.parts) >= best[0]):
                best = len(point.parts), (fields[2], source[0], cls._unescape(source[1]))
        return best[1] if best else None

    @staticmethod
    def _unescape(text: str) -> str:
        """Undo the octal escapes the kernel writes for spaces and the like.

        Args:
            text: A field of the mount table.

        Returns:
            str: The field as it is.
        """
        return OCTAL.sub(lambda match: chr(int(match[1], 8)), text)

    @classmethod
    def _block(cls, block: Path, depth: int) -> set[str] | None:
        """Follow a block device to the physical disks below it.

        Args:
            block: The device's folder in the system tree.
            depth: How many layers were followed to get here.

        Returns:
            set[str] | None: The disks, or None when they cannot be told.
        """
        if depth > MAX_DEPTH or not block.exists():
            return None
        block = block.resolve()
        if (block / "partition").exists():
            block = block.parent
        below = sorted((block / "slaves").iterdir()) if (block / "slaves").is_dir() else []
        if below:
            return cls._together([cls._block(layer, depth + 1) for layer in below])
        image = block / "loop" / "backing_file"
        if image.is_file():
            return cls.disks(Path(image.read_text().strip()), depth + 1)
        if block.name.startswith(("loop", "dm-", "md", *MEMORY_DISKS)):
            return None
        controller = NVME.fullmatch(block.name)
        return {controller[1] if controller else block.name}

    @staticmethod
    def _together(parts: list[set[str] | None]) -> set[str] | None:
        """Join the disks of several devices.

        Args:
            parts: The disks of each device.

        Returns:
            set[str] | None: All of them, or None when one device's are not known.
        """
        disks: set[str] = set()
        for part in parts:
            if part is None:
                return None
            disks |= part
        return disks or None

    @classmethod
    def _server(cls, source: str) -> set[str] | None:
        """Name the machine that holds a network share.

        Args:
            source: The mount's source.

        Returns:
            set[str] | None: The server, or None when it is this machine or not named.
        """
        match = REMOTE_SHARE.fullmatch(source) or REMOTE_PATH.fullmatch(source)
        if match is None:
            return None
        host = match[1].strip("[]").lower().rstrip(".")
        mine = socket.gethostname().lower().split(".")[0]
        if LOOPBACK.fullmatch(host) or host in {mine, f"{mine}.local"}:
            return None
        return {f"server {host}"}

    @classmethod
    def _macos(cls, path: Path) -> set[str] | None:
        """Follow a folder on macOS from its volume to the disks below it.

        Args:
            path: An existing folder.

        Returns:
            set[str] | None: The disks, or None when they cannot be told.
        """
        table = cls._output(["df", "-P", str(path)]).decode("utf-8", "replace").splitlines()
        volume = table[-1].split()[0] if len(table) > 1 else ""
        if not volume.startswith("/dev/"):
            return cls._server(volume)
        said: Any = plistlib.loads(cls._output(["diskutil", "info", "-plist", volume]))
        stores = {
            APFS_SLICE.sub("", str(store["APFSPhysicalStore"]))
            for store in said.get("APFSPhysicalStores") or []
            if store.get("APFSPhysicalStore")
        }
        if stores:
            return stores
        whole = said.get("ParentWholeDisk")
        return {str(whole)} if whole else None

    @staticmethod
    def _output(command: list[str]) -> bytes:
        """Run a command and return what it prints.

        Args:
            command: The command.

        Returns:
            bytes: Its standard output.

        Raises:
            subprocess.SubprocessError: It failed.
        """
        return subprocess.run(
            command, capture_output=True, timeout=COMMAND_TIMEOUT_S, check=True
        ).stdout
