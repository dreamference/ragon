"""`peer.night-status`: the Admin action answers what the `night-status` verb answers."""

import json

import pytest

from dreamference.admin.result_adapters import AdminAdapterError, AdminResultAdapters
from dreamference.admin.runner import AdminRunner
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.night_shift.night_shift_queue import NightShiftQueue
from dreamference.night_shift.night_shift_remote import NightShiftRemote

TASK = "20151001-0100-a01"
OWN_TASK = "20151001-0100-a02"
ANSWER = {
    "status": "done",
    "result": {"branch": f"night/{TASK}", "last_message": "done"},
    "attempts": 1,
}


@pytest.fixture(autouse=True)
def _queue():
    tasks = NightShiftQueue.night_dir() / "tasks"
    tasks.mkdir(parents=True, exist_ok=True)
    for task_id, remote in ((TASK, {"sender": "node-b"}), (OWN_TASK, None)):
        record = {"id": task_id, "remote": remote, "task": "private words", **ANSWER}
        (tasks / f"{task_id}.json").write_text(json.dumps(record), encoding="utf-8")


def ask(task_id):
    return AdminRunner.run(
        {"action": "peer.night-status", "inputs": {"id": task_id}}, platform="linux"
    )


def test_the_runner_and_the_verb_answer_the_same(capsys):
    assert NightShiftRemote.serve("night-status", [TASK]) == 0
    over_ssh = json.loads(capsys.readouterr().out)

    envelope = ask(TASK)

    assert envelope["ok"] is True
    assert envelope["fields"] == over_ssh == ANSWER
    assert AdminResultAdapters.adapt("PeerNightStatus", envelope) == ANSWER


@pytest.mark.parametrize("task_id", [OWN_TASK, "20151001-0100-fff"])
def test_only_a_task_from_another_node_is_told(task_id):
    envelope = ask(task_id)

    assert envelope["ok"] is False
    assert envelope["refused"] == "no_job"
    with pytest.raises(AdminAdapterError) as refused:
        AdminResultAdapters.adapt("PeerNightStatus", envelope)
    assert refused.value.status == 404


@pytest.mark.parametrize("task_id", ["../x", "a/b", "--help", "a b", "..", "", f"{TASK}\n"])
def test_anything_but_a_task_id_is_refused(task_id):
    envelope = ask(task_id)

    assert envelope["ok"] is False
    assert not envelope["fields"]
    assert NightShiftRemote.status(task_id) is None


def test_the_command_prints_the_verbs_answer(capsys):
    args = DreamferenceCLIController.build_parser().parse_args(["peer", "night-status", TASK])

    with pytest.raises(SystemExit) as stop:
        DreamferenceCLIController.run_cli(args=args)

    assert stop.value.code == 0
    assert json.loads(capsys.readouterr().out) == ANSWER
