"""The record of reboots Ragon asked for: writer, reader and the shell line for a remote node."""

import json
import os
import subprocess
import sys
import time

import pytest

from dreamference.config.file_lock import FileLock
from dreamference.node import NodeRebootRecord


def test_a_record_is_written_and_read_back(tmp_path):
    path = NodeRebootRecord.record("reboot", tmp_path, now=1_800_000_000)
    assert path == tmp_path / ".local/share/dreamference/node/reboots.json"
    assert NodeRebootRecord.expected(tmp_path, now=1_800_000_100) == [
        {"at": 1_800_000_000, "reason": "reboot"}
    ]


def test_records_accumulate_and_old_ones_are_dropped(tmp_path):
    NodeRebootRecord.record("update", tmp_path, now=1_800_000_000)
    NodeRebootRecord.record("shutdown", tmp_path, now=1_800_000_000 + 8 * 86400)
    kept = NodeRebootRecord.expected(tmp_path, now=1_800_000_000 + 8 * 86400)
    assert [e["reason"] for e in kept] == ["shutdown"]


def test_only_twenty_records_are_kept(tmp_path):
    for i in range(25):
        NodeRebootRecord.record("reboot", tmp_path, now=1_800_000_000 + i)
    assert len(NodeRebootRecord.expected(tmp_path, now=1_800_000_100)) == 20


@pytest.mark.parametrize(
    "text", ["", "not json", "[1]", '{"expected": 3}', '{"expected": [1, {"at": "x"}]}']
)
def test_an_unreadable_record_has_no_entries(tmp_path, text):
    path = NodeRebootRecord.path(tmp_path)
    path.parent.mkdir(parents=True)
    path.write_text(text, encoding="utf-8")
    assert NodeRebootRecord.expected(tmp_path, now=1_800_000_000) == []


def test_an_unknown_reason_is_refused(tmp_path):
    with pytest.raises(ValueError):
        NodeRebootRecord.record("because", tmp_path)
    with pytest.raises(ValueError):
        NodeRebootRecord.remote_line("a; rm -rf /")


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="NodeRebootRecord.remote_line is a POSIX /bin/sh command for Linux SSH nodes",
)
def test_the_remote_line_writes_the_document_the_probe_reads(tmp_path):
    line = NodeRebootRecord.remote_line("update")
    subprocess.run(
        ["/bin/sh", "-c", line], env={"HOME": str(tmp_path), "PATH": "/usr/bin:/bin"}, check=True
    )
    document = json.loads(NodeRebootRecord.path(tmp_path).read_text(encoding="utf-8"))
    assert document["expected"][0]["reason"] == "update"
    assert isinstance(document["expected"][0]["at"], int)
    assert NodeRebootRecord.expected(tmp_path)  # read by the same reader


def _run_remote_line(home):
    return subprocess.run(
        ["/bin/sh", "-c", NodeRebootRecord.remote_line("update")],
        env={"HOME": str(home), "PATH": "/usr/bin:/bin"},
        capture_output=True,
        text=True,
        check=False,
    )


@pytest.mark.skipif(sys.platform == "win32", reason="remote_line is a POSIX /bin/sh command")
def test_the_remote_line_keeps_the_history_and_shows_no_half_written_document(tmp_path):
    """Bug #6840: the monitor reads without the lock, here through a file it opened before."""
    path = NodeRebootRecord.record("shutdown", tmp_path, now=time.time() - 60)
    before = path.read_text(encoding="utf-8")
    with path.open(encoding="utf-8") as monitor:
        assert _run_remote_line(tmp_path).returncode == 0
        assert monitor.read() == before
    assert [e["reason"] for e in NodeRebootRecord.expected(tmp_path)] == ["shutdown", "update"]
    assert sorted(p.name for p in path.parent.iterdir()) == ["reboots.json", "reboots.lock"]


@pytest.mark.skipif(sys.platform == "win32", reason="remote_line is a POSIX /bin/sh command")
@pytest.mark.parametrize("why", ["locked", "unreadable"])
def test_the_remote_line_writes_nothing_over_what_it_cannot_lock_or_read(
    tmp_path, monkeypatch, why
):
    """Bug #6840: another writer holds the lock for longer than the line waits, or the read fails."""
    if why == "unreadable" and os.geteuid() == 0:
        pytest.skip("root reads every file")
    monkeypatch.setattr(NodeRebootRecord, "REMOTE_WAIT_SECONDS", 1, raising=False)
    path = NodeRebootRecord.record("shutdown", tmp_path)
    before = path.read_text(encoding="utf-8")
    if why == "locked":
        with FileLock.holding(path.parent / "reboots.lock"):
            result = _run_remote_line(tmp_path)
    else:
        path.chmod(0)
        result = _run_remote_line(tmp_path)
        path.chmod(0o600)
    assert path.read_text(encoding="utf-8") == before
    assert result.returncode != 0


def test_a_damaged_record_does_not_stop_a_request(tmp_path):
    path = NodeRebootRecord.path(tmp_path)
    path.parent.mkdir(parents=True)
    path.write_text('{"expec', encoding="utf-8")
    NodeRebootRecord.discard("reboot", 1_800_000_000, tmp_path)
    NodeRebootRecord.record("reboot", tmp_path)
    assert [e["reason"] for e in NodeRebootRecord.expected(tmp_path)] == ["reboot"]
