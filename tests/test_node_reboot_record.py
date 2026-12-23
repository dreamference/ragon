"""The record of reboots Ragon asked for: writer, reader and the shell line for a remote node."""

import json
import subprocess
import sys

import pytest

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
