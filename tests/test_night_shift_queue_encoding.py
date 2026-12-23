"""A task record with non-ASCII text survives a round trip under a cp1252 locale (Windows)."""

import json
from pathlib import Path

from dreamference.night_shift import NightShiftQueue

TASK = "Prüfe die Übersetzung: 日本語 — naïve café"


def _force_cp1252(monkeypatch):
    real_read, real_write, real_open = Path.read_text, Path.write_text, Path.open

    def read_text(self, encoding=None, errors=None):
        return real_read(self, encoding or "cp1252", errors)

    def write_text(self, data, encoding=None, errors=None, newline=None):
        return real_write(self, data, encoding or "cp1252", errors, newline)

    def open_(self, mode="r", buffering=-1, encoding=None, errors=None, newline=None):
        if "b" not in mode:
            encoding = encoding or "cp1252"
        return real_open(self, mode, buffering, encoding, errors, newline)

    monkeypatch.setattr(Path, "read_text", read_text)
    monkeypatch.setattr(Path, "write_text", write_text)
    monkeypatch.setattr(Path, "open", open_)


def test_a_non_ascii_task_round_trips_under_a_cp1252_locale(tmp_path, monkeypatch):
    _force_cp1252(monkeypatch)
    tasks = tmp_path / "tasks"
    tasks.mkdir()
    # Handed over by another node: written as UTF-8.
    (tasks / "t1.json").write_bytes(json.dumps({"task": TASK}, ensure_ascii=False).encode("utf-8"))

    assert NightShiftQueue.read(tmp_path, "t1") == {"task": TASK}
    NightShiftQueue.update(tmp_path, "t1", lambda record: record.update(state="done"))
    assert NightShiftQueue.read(tmp_path, "t1") == {"task": TASK, "state": "done"}
    assert json.loads((tasks / "t1.json").read_bytes().decode("utf-8"))["task"] == TASK


def test_a_non_ascii_lock_holder_round_trips_under_a_cp1252_locale(tmp_path, monkeypatch):
    _force_cp1252(monkeypatch)
    with NightShiftQueue.runner_lock(tmp_path, "Nacht-Lauf 日本") as held:
        assert held
        assert NightShiftQueue.runner_holder(tmp_path) is not None
