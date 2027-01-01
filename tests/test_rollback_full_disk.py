"""A change that fails on a full disk leaves the earlier files in place (tracker #6831)."""

import errno
import tempfile
from pathlib import Path

import pytest

from dreamference.admin.backup_error import BackupError
from dreamference.admin.backups import SERVICE_UNIT, TIMER_UNIT, AdminBackups
from dreamference.admin.cluster_index_actions import AdminClusterIndexActions
from dreamference.admin.fleet_file import APPLY_ORDER, FleetFile
from dreamference.node.move_primary import MovePrimary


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
