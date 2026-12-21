"""A cloud store that cannot be written never drops a node report or a clock sync unanswered."""

import json

from dreamference.vllm_server.model_gate_cloud import CloudTasks, digest

REPO = "https://example.com/acme/app.git"
SECRET = "s3cret"


def running_task(tmp_path):
    (tmp_path / "cloud.json").write_text(json.dumps({"enabled": True}))
    tasks = CloudTasks(str(tmp_path))
    environment = tasks.add_environment("acme", REPO)
    state = tasks.load()
    state["tasks"]["task_1"] = {
        "id": "task_1",
        "user": "alice",
        "environment_id": environment,
        "environment_label": "acme",
        "branch": "main",
        "prompt": "fix it",
        "title": "fix it",
        "status": "in_progress",
        "node_id": "node-a",
        "report_digest": digest(SECRET),
        "created_at": 1000.0,
        "updated_at": 1000.0,
        "last_up_at": 1000.0,
        "paused_at": None,
        "paused_s": 0.0,
        "turns": [],
        "diff": "",
        "error": None,
        "secret": None,
    }
    tasks.save(state)
    return tasks


def refuse_writes(tasks, monkeypatch):
    def failing(_state):
        raise OSError(30, "Read-only file system")

    monkeypatch.setattr(tasks, "save", failing)


def test_sync_away_survives_a_store_that_cannot_be_written(tmp_path, monkeypatch):
    tasks = running_task(tmp_path)
    tasks.clock = lambda: 1000.0 + 600.0
    refuse_writes(tasks, monkeypatch)
    tasks.sync_away({"node-a"})  # must not raise


def test_a_report_answers_503_when_the_store_cannot_be_written(tmp_path, monkeypatch):
    tasks = running_task(tmp_path)
    tasks.clock = lambda: 1100.0
    refuse_writes(tasks, monkeypatch)
    body = json.dumps(
        {"task_id": "task_1", "secret": SECRET, "report": {"status": "completed", "turns": []}}
    ).encode()
    status, document = tasks.report_call("node-a", body)
    assert status == 503
    assert document["error"]["code"] == "unavailable"
