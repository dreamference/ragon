"""A change that fails on a full disk leaves the earlier files in place (tracker #6831)."""

import errno
import shutil
import tempfile
from collections.abc import Callable
from pathlib import Path
from typing import Any

import pytest

from dreamference.admin.backup_error import BackupError
from dreamference.admin.backups import SERVICE_UNIT, TIMER_UNIT, AdminBackups
from dreamference.admin.cluster_index_actions import AdminClusterIndexActions
from dreamference.admin.fleet_file import APPLY_ORDER, FleetFile
from dreamference.config.kept_copy import KeptCopy
from dreamference.node.move_primary import MovePrimary
from dreamference.node.node_leave import NodeLeave


def fill_the_disk(monkeypatch: pytest.MonkeyPatch) -> None:
    """From now on no new content can be written; renames, links and removals still work."""

    def full(*_args: object, **_kwargs: object) -> None:
        raise OSError(errno.ENOSPC, "No space left on device")

    def cut_short(path: Path, *_args: object, **_kwargs: object) -> None:
        path.open("wb").close()  # as a real write does: truncated first, then no room
        full()

    monkeypatch.setattr(tempfile, "mkstemp", full)
    monkeypatch.setattr(Path, "write_text", cut_short)
    monkeypatch.setattr(Path, "write_bytes", cut_short)


def names(folder: Path) -> list[str]:
    return sorted(path.name for path in folder.iterdir())


def test_a_fleet_import_that_fills_the_disk_puts_its_files_back(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    saved = tmp_path / "config.toml"
    saved.write_bytes(b"before")

    def apply(_payload: object) -> None:
        saved.write_bytes(b"imported")
        fill_the_disk(monkeypatch)
        raise OSError(errno.ENOSPC, "No space left on device")

    section = APPLY_ORDER[0]
    with pytest.raises(OSError, match="No space"):
        FleetFile._apply(
            {section: None},
            {section: apply},
            {section: lambda: AdminClusterIndexActions._save_files([saved])},
        )
    monkeypatch.undo()
    assert saved.read_bytes() == b"before"
    assert names(tmp_path) == ["config.toml"]


@pytest.mark.parametrize("units_on_disk", [True, False], ids=["kept", "from-state"])
def test_a_schedule_change_that_fills_the_disk_keeps_the_earlier_schedule(
    units_on_disk: bool, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    broken = []

    def systemctl(arguments: list[str]) -> int:
        if broken and arguments[0] == "daemon-reload":
            broken.clear()
            fill_the_disk(monkeypatch)
            return 1
        return 0

    backups = AdminBackups(tmp_path / "home", systemctl=systemctl)
    backups.set_schedule("day", "02:30")
    state = backups.state_dir
    files = [backups.unit_dir / TIMER_UNIT, backups.unit_dir / SERVICE_UNIT, backups._state_path]
    before = [path.read_bytes() for path in files]
    listed = [names(backups.unit_dir), names(state)]
    modes = [path.stat().st_mode for path in files]
    if not units_on_disk:
        for path in files[:2]:
            path.unlink()

    broken.append(True)
    with pytest.raises(BackupError):
        backups.set_schedule("day", "04:45")
    monkeypatch.undo()
    assert [path.read_bytes() for path in files] == before
    assert [path.stat().st_mode for path in files] == modes
    assert [names(backups.unit_dir), names(state)] == listed


def test_a_fleet_import_that_succeeds_leaves_no_copy_behind(tmp_path: Path) -> None:
    saved = tmp_path / "config.toml"
    saved.write_bytes(b"before")
    section = APPLY_ORDER[0]

    applied = FleetFile._apply(
        {section: None},
        {section: lambda _payload: saved.write_bytes(b"imported")},
        {section: lambda: AdminClusterIndexActions._save_files([saved])},
    )
    assert applied == [section]
    assert names(tmp_path) == ["config.toml"]


@pytest.mark.parametrize("fails", [False, True], ids=["succeeds", "fails"])
def test_a_schedule_change_leaves_no_copy_behind(fails: bool, tmp_path: Path) -> None:
    codes = [0]
    backups = AdminBackups(tmp_path / "home", systemctl=lambda _arguments: codes[0])
    backups.set_schedule("day", "02:30")
    listed = [names(backups.unit_dir), names(backups.state_dir)]
    codes[0] = int(fails)
    if fails:
        with pytest.raises(BackupError):
            backups.set_schedule("day", "04:45")
    else:
        backups.set_schedule("day", "04:45")
    assert [names(backups.unit_dir), names(backups.state_dir)] == listed


def test_a_node_restore_on_a_full_disk_puts_the_files_back(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    live = tmp_path / "live"
    live.mkdir()
    paths = {"advertise": live / "node.toml", "primaryKey": live / "primary.key"}
    monkeypatch.setattr(MovePrimary, "paths", classmethod(lambda _cls: paths))
    for name, path in paths.items():
        path.write_bytes(f"earlier {name}".encode())
        path.chmod(0o600)
    inputs = {"move": "0123456789abcdef", "files": list(paths)}
    assert MovePrimary.node_snapshot(inputs)["ok"]
    for path in paths.values():
        path.write_bytes(b"moved")

    with monkeypatch.context() as full:
        fill_the_disk(full)
        assert MovePrimary.node_restore(inputs)["ok"]
    assert [path.read_bytes() for path in paths.values()] == [
        b"earlier advertise",
        b"earlier primaryKey",
    ]
    assert MovePrimary.node_forget(inputs)["ok"]
    assert names(live) == ["node.toml", "primary.key"]


@pytest.mark.xfail(strict=True, reason="bug #6831: an atomic update can split the snapshot copies")
def test_a_node_snapshot_keeps_one_revision_for_full_disk_restore(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    live = tmp_path / "live"
    live.mkdir()
    advertise = live / "node.toml"
    advertise.write_bytes(b"before the snapshot")
    advertise.chmod(0o600)
    pending = live / "pending"
    pending.write_bytes(b"concurrent update")
    pending.chmod(0o600)
    monkeypatch.setattr(MovePrimary, "paths", classmethod(lambda _cls: {"advertise": advertise}))
    inputs = {"move": "0123456789abcdef", "files": ["advertise"]}
    snapshot = MovePrimary.copy_dir(inputs) / "advertise"
    replace = Path.replace

    def replace_and_update(path, target):
        result = replace(path, target)
        if target == snapshot:
            replace(pending, advertise)
        return result

    with monkeypatch.context() as updating:
        updating.setattr(Path, "replace", replace_and_update)
        assert MovePrimary.node_snapshot(inputs)["ok"]
    assert advertise.read_bytes() == b"concurrent update"
    advertise.write_bytes(b"changed by the move")

    with monkeypatch.context() as full:
        fill_the_disk(full)
        assert MovePrimary.node_restore(inputs)["ok"]
    assert advertise.read_bytes() == b"before the snapshot"
    assert advertise.stat().st_mode & 0o777 == 0o600


def test_a_sealed_move_leaves_no_copy_behind(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    live = tmp_path / "live"
    live.mkdir()
    paths = {"signingKey": live / "jwt.key", "primaryKey": live / "primary.key"}
    monkeypatch.setattr(Path, "home", lambda: tmp_path)
    monkeypatch.setattr(MovePrimary, "paths", classmethod(lambda _cls: paths))
    monkeypatch.setattr(MovePrimary, "switch_role", staticmethod(lambda: "a service waits"))
    monkeypatch.setattr(NodeLeave, "end_for_primary", lambda pin: pin.unlink())
    for path in paths.values():
        path.write_bytes(b"private")
        path.chmod(0o600)
    inputs = {"move": "0123456789abcdef", "files": list(paths)}
    assert MovePrimary.node_snapshot(inputs)["ok"]
    folder = MovePrimary.copy_dir(inputs)
    assert folder.is_dir()
    assert [kept_bytes(path) for path in paths.values()] == [[b"private"], [b"private"]]

    assert MovePrimary.node_seal(inputs) == {"ok": True, "pending": "a service waits"}
    assert not folder.exists()
    assert names(live) == ["jwt.key"]


def deny(monkeypatch: pytest.MonkeyPatch, *operations: str) -> None:
    """From now on these `Path` operations on a kept copy fail, as with a file held open."""
    for operation in operations:
        real = getattr(Path, operation)

        def denied(path: Path, *args: object, _real: Any = real, **kwargs: object) -> object:
            if path.suffix == ".kept":
                raise PermissionError(errno.EACCES, "held by another process", str(path))
            return _real(path, *args, **kwargs)

        monkeypatch.setattr(Path, operation, denied)


def kept_bytes(path: Path) -> list[bytes]:
    """What the copies kept beside `path` hold."""
    return [copy.read_bytes() for copy in path.parent.glob(f".{path.name}.*.kept")]


@pytest.mark.parametrize("denied", ["replace", "read_bytes"])
def test_a_fleet_import_whose_put_back_fails_keeps_the_earlier_content(
    denied: str, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    saved, other = tmp_path / "config.toml", tmp_path / "gate.toml"
    saved.write_bytes(b"before")
    other.write_bytes(b"before too")
    real_read = Path.read_bytes

    def unreadable(path: Path) -> bytes:
        if path == saved:
            raise PermissionError(errno.EACCES, "held by another process", str(path))
        return real_read(path)

    def apply(_payload: object) -> None:
        saved.write_bytes(b"imported")
        other.write_bytes(b"imported too")
        raise OSError(errno.ENOSPC, "No space left on device")

    def put_back_starts() -> None:
        if denied == "replace":
            deny(monkeypatch, "replace")
        else:
            monkeypatch.setattr(Path, "read_bytes", unreadable)

    real_put_back = FleetFile._put_back

    def put_back(saver: Callable[[], None]) -> None:
        put_back_starts()
        real_put_back(saver)

    monkeypatch.setattr(FleetFile, "_put_back", staticmethod(put_back))
    section = APPLY_ORDER[0]
    with pytest.raises(OSError, match="No space"):
        FleetFile._apply(
            {section: None},
            {section: apply},
            {section: lambda: AdminClusterIndexActions._save_files([saved, other])},
        )
    monkeypatch.undo()
    assert saved.read_bytes() == b"imported"
    assert kept_bytes(saved) == [b"before"]
    assert kept_bytes(other) == [b"before too"]


@pytest.mark.parametrize("units_on_disk", [True, False], ids=["kept", "from-state"])
def test_a_schedule_change_whose_put_back_fails_keeps_the_earlier_content(
    units_on_disk: bool, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    broken = []

    def systemctl(arguments: list[str]) -> int:
        if broken and arguments[0] == "daemon-reload":
            broken.clear()
            deny(monkeypatch, "replace")
            return 1
        return 0

    backups = AdminBackups(tmp_path / "home", systemctl=systemctl)
    backups.set_schedule("day", "02:30")
    files = [backups.unit_dir / TIMER_UNIT, backups.unit_dir / SERVICE_UNIT, backups._state_path]
    before = [path.read_bytes() for path in files]
    if not units_on_disk:
        for path in files[:2]:
            path.unlink()

    broken.append(True)
    with pytest.raises(BackupError):
        backups.set_schedule("day", "04:45")
    monkeypatch.undo()
    assert [kept_bytes(path) for path in files] == [[data] for data in before]


@pytest.mark.parametrize("fails", [False, True], ids=["succeeds", "fails"])
def test_a_copy_that_cannot_be_removed_does_not_change_the_schedules_answer(
    fails: bool, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    codes = [0]
    backups = AdminBackups(tmp_path / "home", systemctl=lambda _arguments: codes[0])
    backups.set_schedule("day", "02:30")
    codes[0] = int(fails)
    deny(monkeypatch, "replace", "unlink")
    if fails:
        with pytest.raises(BackupError):
            backups.set_schedule("day", "04:45")
    else:
        assert backups.set_schedule("day", "04:45")["fields"]["at"] == "04:45"


def test_a_half_made_copy_that_cannot_be_removed_keeps_the_first_error(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    saved = tmp_path / "config.toml"
    saved.write_bytes(b"before")

    def full(*_args: object) -> None:
        raise OSError(errno.ENOSPC, "No space left on device")

    monkeypatch.setattr(shutil, "copymode", full)
    deny(monkeypatch, "unlink")
    with pytest.raises(OSError, match="No space"):
        KeptCopy(saved)
    assert saved.read_bytes() == b"before"
