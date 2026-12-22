"""0.9.11 Night Shift and hardware changes still uncovered: cutover journal, lock holder, subcommands."""

from __future__ import annotations

import os
from pathlib import Path

import pytest

from dreamference.hardware.support_bundle import SupportBundle
from dreamference.night_shift import NightShiftHost
from dreamference.night_shift import night_shift_queue as queue_module
from dreamference.night_shift.night_shift_migrate import NightShiftMigrate
from dreamference.night_shift.night_shift_queue import NightShiftQueue


@pytest.mark.parametrize("name", ["relay-forward", "advise", "ide-bridge", "sidecars"])
def test_new_background_subcommands_are_not_interactive_sessions(name: str) -> None:
    assert NightShiftHost.is_interactive([name]) is False
    assert NightShiftHost.is_interactive(["-C", "docs", name, "--x"]) is False
    assert NightShiftHost.is_interactive(["fix the build"]) is True


@pytest.mark.skipif(os.name == "nt", reason="The Windows runner lock prevents reads of byte zero")
def test_runner_lock_names_the_holder_at_byte_zero_off_windows(tmp_path: Path) -> None:
    with NightShiftQueue.runner_lock(tmp_path, "a SWE-bench run") as held:
        assert held is True
        assert (tmp_path / "runner.lock").read_bytes() == b"a SWE-bench run\n"


def test_runner_lock_leaves_the_first_byte_free_on_windows(tmp_path: Path, monkeypatch) -> None:
    # The byte-range lock covers byte 0 on Windows, so the holder name starts after it.
    monkeypatch.setattr(queue_module, "NT", os.name)  # this host plays the Windows branch
    with NightShiftQueue.runner_lock(tmp_path, "a run") as held:
        assert held is True
    assert (tmp_path / "runner.lock").read_bytes().replace(b"\r\n", b"\n") == b"\na run\n"
    assert NightShiftQueue._read_windows_locked_holder(tmp_path / "runner.lock") == "a run"


def test_a_queue_record_is_read_and_written_as_utf_8(tmp_path: Path, monkeypatch) -> None:
    seen: list[str | None] = []
    real_write, real_read = Path.write_text, Path.read_text

    def write_text(self, data, encoding=None, **kw):
        seen.append(encoding)
        return real_write(self, data, encoding=encoding, **kw)

    def read_text(self, encoding=None, **kw):
        seen.append(encoding)
        return real_read(self, encoding=encoding, **kw)

    monkeypatch.setattr(Path, "write_text", write_text)
    monkeypatch.setattr(Path, "read_text", read_text)
    path = tmp_path / "task.json"
    NightShiftQueue._write_atomically(path, {"title": "Überprüfung ✓"})
    assert NightShiftQueue._read(path) == {"title": "Überprüfung ✓"}
    assert seen == ["utf-8", "utf-8"]
    assert "Überprüfung ✓".encode() in path.read_bytes()


def test_the_runner_holder_is_read_as_utf_8(tmp_path: Path, monkeypatch) -> None:
    (tmp_path / "runner.lock").write_text("Lauf ✓\n", encoding="utf-8")
    monkeypatch.setattr(NightShiftQueue, "runner_active", classmethod(lambda cls, d=None: True))
    assert NightShiftQueue.runner_holder(tmp_path) == "Lauf ✓"
    monkeypatch.setattr(NightShiftQueue, "runner_active", classmethod(lambda cls, d=None: False))
    assert NightShiftQueue.runner_holder(tmp_path) is None


@pytest.mark.parametrize("has_dir_flag", [True, False])
def test_cutover_journal_is_written_with_or_without_a_directory_fsync(
    tmp_path: Path, monkeypatch, has_dir_flag: bool
) -> None:
    if has_dir_flag and not hasattr(os, "O_DIRECTORY"):
        pytest.skip("The cutover journal fsyncs its directory only when os.O_DIRECTORY exists")
    unit_dir = tmp_path / "units"
    unit_dir.mkdir()
    timer = unit_dir / "ragon-night.timer"
    timer.write_text("[Timer]\n", encoding="utf-8")
    (unit_dir / "ragon-night.service").write_text("[Service]\n")
    monkeypatch.setattr(NightShiftMigrate, "_timer_state", classmethod(lambda cls: "enabled"))
    monkeypatch.setattr(NightShiftMigrate, "_timer_window", classmethod(lambda cls, d: "02:00"))
    if not has_dir_flag:
        monkeypatch.delattr(os, "O_DIRECTORY", raising=False)
    opened: list[int] = []
    real_open = os.open
    monkeypatch.setattr(
        os,
        "open",
        lambda p, flags, *a, **k: (opened.append(flags), real_open(p, flags, *a, **k))[1],
    )
    journal = tmp_path / "cutover.json"
    recovery = NightShiftMigrate._save_cutover(journal, unit_dir)
    assert recovery["window"] == "02:00" and recovery["timer_state"] == "enabled"
    assert bytes.fromhex(recovery["units"]["ragon-night.timer"]["bytes"]) == timer.read_bytes()
    assert NightShiftMigrate._read_cutover(journal) == recovery
    dir_opens = [f for f in opened if has_dir_flag and f & os.O_DIRECTORY]
    assert bool(dir_opens) is has_dir_flag


def test_support_bundle_reads_open_files_in_binary_mode(tmp_path: Path, monkeypatch) -> None:
    synthetic_flag = 1 << 30  # Used only on hosts without O_BINARY.
    flag = getattr(os, "O_BINARY", synthetic_flag)
    monkeypatch.setattr(os, "O_BINARY", flag, raising=False)
    flags_seen: list[int] = []
    real_open = os.open

    def spy(path, flags, *a, **k):
        flags_seen.append(flags)
        return real_open(path, flags & ~synthetic_flag, *a, **k)

    monkeypatch.setattr(os, "open", spy)
    log = tmp_path / "x.log"
    log.write_bytes(b"line1\r\nline2\r\n")
    assert SupportBundle._read_regular_bytes(log, 100) == b"line1\r\nline2\r\n"
    assert SupportBundle._read_tail_bytes(log, 100) == (b"line1\r\nline2\r\n", False)
    assert len(flags_seen) == 2 and all(f & flag for f in flags_seen)
