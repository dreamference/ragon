"""The routing log's file (R52): its rights, its rotation, and that it never costs a request."""

import json
import os
import stat

import pytest

from dreamference.node.group_endpoint.door_request import DoorRequest, anonymous
from dreamference.node.group_endpoint.forward_result import FINISHED, ForwardResult
from dreamference.node.group_endpoint.routing_log import FILE_NAME, RUNTIME_DIR, RoutingLog


def asked(user="u1"):
    return DoorRequest(forward=None, user=user, session="s", group=None, shortest=1, length=1)


def written(log, *users, tap=None):
    for user in users:
        log.add(asked(user), ForwardResult("n", FINISHED, 200), 0.5, tap)
    log.close()
    return [json.loads(line) for line in log.path.read_text(encoding="utf-8").splitlines()]


def test_a_line_is_private_and_takes_only_numbers_from_the_usage(tmp_path):
    (tmp_path / RUNTIME_DIR).mkdir()
    tap = {"usage": {"prompt_tokens": 7, "completion_tokens": "a secret"}}
    (row,) = written(RoutingLog(tmp_path), anonymous("192.0.2.7"), tap=tap)
    assert row["user"] is None, "what stands for an address is not written"
    assert (row["tokens_in"], row["tokens_out"]) == (7, None)
    assert (row["node"], row["outcome"], row["duration_s"]) == ("n", FINISHED, 0.5)
    if os.name == "posix":
        mode = (tmp_path / RUNTIME_DIR / FILE_NAME).stat().st_mode
        assert stat.S_IMODE(mode) == 0o600


def test_the_file_is_rotated_at_its_limit(tmp_path):
    (tmp_path / RUNTIME_DIR).mkdir()
    log = RoutingLog(tmp_path, limit=600)
    rows = written(log, *(f"u{number}" for number in range(20)))
    assert log.path.stat().st_size <= 600
    older = log.path.with_name(FILE_NAME + ".1")
    assert older.stat().st_size <= 600 and rows[-1]["user"] == "u19"
    assert sorted(each.name for each in log.path.parent.iterdir()) == [FILE_NAME, older.name]


def test_a_missing_folder_and_a_full_disk_lose_the_line_only(tmp_path, monkeypatch):
    log = RoutingLog(tmp_path / "missing")
    log.add(asked(), ForwardResult("n", FINISHED, 200), 0.1)
    log.close()
    assert not log.path.parent.exists()

    (tmp_path / RUNTIME_DIR).mkdir()
    log = RoutingLog(tmp_path)
    real = os.write

    def full(descriptor, data):
        if b'"user":"lost"' in data:
            raise OSError(28, "No space left on device")
        return real(descriptor, data[:9] if b'"user":"cut"' in data else data)

    monkeypatch.setattr(os, "write", full)
    assert [row["user"] for row in written(log, "lost", "cut", "kept")] == ["kept"]


def test_the_tokens_of_a_period_are_read_from_both_files(tmp_path):
    (tmp_path / RUNTIME_DIR).mkdir()
    path = RoutingLog(tmp_path).path
    assert not RoutingLog.tokens(tmp_path, "2026-12-01", "2026-12-31"), "no file yet"

    def line(day, user, tokens_in, tokens_out):
        row = {"time": f"{day}T10:00:00Z", "user": user}
        return json.dumps({**row, "tokens_in": tokens_in, "tokens_out": tokens_out}) + "\n"

    older = [line("2026-11-30", "u1", 100, 1), line("2026-12-01", "u1", 5, 2)]
    path.with_name(FILE_NAME + ".1").write_text("".join(older))
    bad = ["not json\n", "[]\n", "\n", line("2026-12-02", None, 9, 9), '{"user": "u1"}\n']
    good = [line("2026-12-01", "u1", 1, None), line("2026-12-31", "u2", None, None)]
    later = [line("2027-01-01", "u2", 100, 1), '{"time": "2026-12-0']
    path.write_text("".join([*bad, *good, *later]))
    assert RoutingLog.tokens(tmp_path, "2026-12-01", "2026-12-31") == {
        ("2026-12-01", "u1"): 8,
        ("2026-12-31", "u2"): 0,
    }
    assert RoutingLog.since(tmp_path) == "2026-11-30T10:00:00Z"
    path.with_name(FILE_NAME + ".1").unlink()
    assert RoutingLog.since(tmp_path) is None, "a log that was never rotated is whole"
    path.unlink()
    path.mkdir()
    with pytest.raises(OSError):
        RoutingLog.tokens(tmp_path, "2026-12-01", "2026-12-31")
