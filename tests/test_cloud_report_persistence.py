"""Held cloud-task reports: caps, bad input, retention across a failed delivery, malformed files."""

import json
import sys

import pytest

from dreamference.remote import cloud_job_consumer as cjc
from dreamference.remote.cloud_job_consumer import (
    REPORTS_DIR,
    CloudJobConsumer,
    persist_report,
    save_and_send_report,
)

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="POSIX directory modes")
SECRET = "s" * 32
REPORT = {"status": "completed"}


def _files(state_dir):
    return sorted(p.name for p in (state_dir / REPORTS_DIR).glob("*.json"))


def test_persist_refuses_a_bad_id_and_an_oversized_report(tmp_path):
    assert not persist_report(tmp_path, "../escape", SECRET, REPORT, now=1.0)
    big = {"diff": "x" * (cjc.REPORT_BODY_LIMIT + 1)}
    assert not persist_report(tmp_path, "task_big", SECRET, big, now=1.0)
    assert _files(tmp_path) == []


def test_persist_stops_at_the_cap_but_still_replaces_an_existing_report(tmp_path):
    for index in range(cjc.REPORTS_MAX):
        assert persist_report(tmp_path, f"task_{index}", SECRET, REPORT, now=1.0)
    assert not persist_report(tmp_path, "task_extra", SECRET, REPORT, now=1.0)
    assert persist_report(tmp_path, "task_0", SECRET, {"status": "failed"}, now=2.0)
    held = json.loads((tmp_path / REPORTS_DIR / "task_0.json").read_text())
    assert held["report"] == {"status": "failed"} and held["created_at"] == 2.0
    assert len(_files(tmp_path)) == cjc.REPORTS_MAX


def test_persist_refuses_a_group_readable_report_folder(tmp_path):
    folder = tmp_path / REPORTS_DIR
    folder.mkdir()
    folder.chmod(0o750)
    assert not persist_report(tmp_path, "task_a", SECRET, REPORT, now=1.0)


def test_report_file_is_private(tmp_path):
    assert persist_report(tmp_path, "task_a", SECRET, REPORT, now=1.0)
    assert (tmp_path / REPORTS_DIR / "task_a.json").stat().st_mode & 0o777 == 0o600


@pytest.mark.parametrize(("status", "kept"), [(200, False), (409, False), (503, True), (0, True)])
def test_a_delivery_keeps_the_held_copy_unless_the_outcome_is_final(tmp_path, status, kept):
    result = save_and_send_report(
        tmp_path, "task_a", SECRET, REPORT, sender=lambda _s, _e: status, now=5.0
    )
    assert result is (status == 200)
    assert (_files(tmp_path) == ["task_a.json"]) is kept


def test_the_sender_receives_the_whole_envelope(tmp_path):
    seen = []
    save_and_send_report(
        tmp_path, "task_a", SECRET, REPORT, sender=lambda _s, env: seen.append(env) or 200, now=5.0
    )
    assert seen == [
        {"task_id": "task_a", "secret": SECRET, "report": REPORT, "created_at": 5.0}
    ]


def test_flush_drops_malformed_files_and_keeps_a_report_the_primary_could_not_take(tmp_path):
    assert persist_report(tmp_path, "task_a", SECRET, REPORT, now=100.0)
    folder = tmp_path / REPORTS_DIR
    (folder / "bad.json").write_text("{not json")
    (folder / "short.json").write_text(json.dumps({"task_id": "task_b"}))
    (folder / "bool_time.json").write_text(
        json.dumps({"task_id": "task_c", "secret": SECRET, "report": {}, "created_at": True})
    )
    consumer = CloudJobConsumer(
        tmp_path, admin_bin="/bin/true", sender=lambda _s, _e: 503, clock=lambda: 200.0
    )
    assert consumer.flush_reports() == 0
    assert _files(tmp_path) == ["task_a.json"]
    consumer.sender = lambda _s, _e: 200
    assert consumer.flush_reports() == 1
    assert _files(tmp_path) == []
