"""A cloud store that cannot be written answers 503; it never drops the request unanswered."""

import json

from dreamference.vllm_server.model_gate_cloud import CloudTasks

REPO = "https://example.com/acme/app.git"


def make_tasks(tmp_path):
    (tmp_path / "cloud.json").write_text(json.dumps({"enabled": True}))
    tasks = CloudTasks(str(tmp_path))
    environment = tasks.add_environment("acme", REPO)
    return tasks, environment


def refuse_writes(tasks, monkeypatch):
    def failing(_state):
        raise OSError(30, "Read-only file system")

    monkeypatch.setattr(tasks, "save", failing)


def create_body(environment):
    item = {"type": "message", "role": "user", "content": [{"text": "fix it"}]}
    return json.dumps({"new_task": {"environment_id": environment}, "input_items": [item]}).encode()


def test_create_answers_503_when_the_store_cannot_be_written(tmp_path, monkeypatch):
    tasks, environment = make_tasks(tmp_path)
    refuse_writes(tasks, monkeypatch)
    status, document = tasks.answer("alice", "POST", "wham/tasks", {}, create_body(environment))
    assert status == 503
    assert document["error"]["code"] == "unavailable"


def test_a_read_route_answers_when_an_expiry_cannot_be_saved(tmp_path, monkeypatch):
    tasks, environment = make_tasks(tmp_path)
    status, _document = tasks.answer("alice", "POST", "wham/tasks", {}, create_body(environment))
    assert status == 200
    tasks.clock = lambda: 1e12  # long past the node job limit: the next read expires the task
    refuse_writes(tasks, monkeypatch)
    status, document = tasks.answer("alice", "GET", "wham/tasks/list", {}, b"")
    assert status == 200
    assert document["items"][0]["task_status_display"]["latest_turn_status_display"]
