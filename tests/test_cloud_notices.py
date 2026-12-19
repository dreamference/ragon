"""Tests for primary gate cloud-task completion notices (`cloud-notices.json`, row 5)."""

import sys
import asyncio
import json
import os
import stat

from test_cloud_gate_routes import REPO

from dreamference.vllm_server import model_gate_cloud as mgc
from dreamference.vllm_server.model_gate_cloud import CloudTasks


def make_running_task(tmp_path, clock, prompt="fix the flaky login\nsecond line with detail"):
    (tmp_path / mgc.CLOUD_FILE).write_text('{"enabled": true}')
    tasks = CloudTasks(str(tmp_path), clock=clock)
    env_id = tasks.add_environment("acme", REPO)
    body = json.dumps(
        {
            "new_task": {"environment_id": env_id, "branch": "main", "qa_mode": False},
            "input_items": [
                {
                    "type": "message",
                    "role": "user",
                    "content": [{"content_type": "text", "text": prompt}],
                }
            ],
        }
    ).encode()
    task_id = tasks.answer("alice", "POST", "wham/tasks", {}, body)[1]["id"]
    captured = []

    async def place(_user):
        return "sec-1"

    async def launch(_node, job):
        captured.append(job)
        return True

    assert asyncio.run(tasks.dispatch("alice", task_id, place, launch))
    return tasks, task_id, captured[0]["report_secret"]


def test_final_report_writes_bounded_private_notice_without_diff_turns_or_secret(tmp_path):
    now = [1700000000.0]
    tasks, task_id, secret = make_running_task(tmp_path, lambda: now[0])
    report = {
        "status": "completed",
        "turns": [{"role": "assistant", "text": "private turn body"}],
        "diff": "diff --git a/secret.py b/secret.py\n+CONFIDENTIAL_DIFF\n",
        "error": None,
    }
    assert tasks.report("sec-1", task_id, secret, report)[0] == 200

    notice_path = tmp_path / mgc.NOTICES_FILE
    assert notice_path.exists()
    if sys.platform != "win32":  # Windows has no POSIX mode bits.
        assert stat.S_IMODE(notice_path.stat().st_mode) == 0o600
    raw = notice_path.read_text()
    assert "CONFIDENTIAL_DIFF" not in raw
    assert "private turn body" not in raw
    assert "second line with detail" not in raw
    assert secret not in raw

    doc = json.loads(raw)
    assert doc["seq"] == 1 and len(doc["items"]) == 1
    item = doc["items"][0]
    assert item == {
        "id": 1,
        "task_id": task_id,
        "node_id": "sec-1",
        "status": "completed",
        "environment_label": "acme",
        "title": "fix the flaky login",
        "at": 1700000000.0,
    }


def test_notices_bound_to_cap_and_refuse_planted_symlink(tmp_path):
    now = [1000.0]
    (tmp_path / mgc.CLOUD_FILE).write_text('{"enabled": true}')
    tasks = CloudTasks(str(tmp_path), clock=lambda: now[0])
    for index in range(mgc.NOTICES_MAX + 5):
        tasks.record_notice(
            {
                "id": f"task_{index}",
                "node_id": "sec-1",
                "status": "failed" if index % 2 else "completed",
                "environment_label": "acme",
                "title": f"title {index}",
            },
            now[0] + index,
        )
    doc = json.loads((tmp_path / mgc.NOTICES_FILE).read_text())
    assert doc["seq"] == mgc.NOTICES_MAX + 5
    assert len(doc["items"]) == mgc.NOTICES_MAX
    assert doc["items"][0]["id"] == 6
    assert doc["items"][-1]["id"] == mgc.NOTICES_MAX + 5

    if hasattr(os, "symlink"):
        target = tmp_path / "target.json"
        target.write_text("untouched")
        (tmp_path / mgc.NOTICES_FILE).unlink()
        (tmp_path / mgc.NOTICES_FILE).symlink_to(target)
        tasks.record_notice(
            {"id": "task_sym", "node_id": "sec-1", "status": "completed"},
            now[0],
        )
        assert target.read_text() == "untouched"
