"""`peer.job-list`: the `job-list` verb's rows, read without deleting or writing anything."""

import json

import pytest

from dreamference.admin.result_adapters import PEER_JOB_FIELDS, AdminResultAdapters
from dreamference.admin.runner import AdminRunner
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.node.node_job import NodeJob
from dreamference.node.node_serve import NodeServe

STOPPED = "20151002-1200-abc"
EXPIRED = "20151002-1200-abd"
NOW = "2015-10-20T12:00:00+00:00"


@pytest.fixture(autouse=True)
def _jobs(tmp_path, monkeypatch):
    """A job whose unit is gone while it says running, and one past its keep."""
    monkeypatch.setenv("CODEX_HOME", str(tmp_path / "codex-home"))
    monkeypatch.setattr(NodeJob, "USE_UNIT", True)
    monkeypatch.setattr(NodeJob, "unit_active", classmethod(lambda cls, job_id: False))
    monkeypatch.setattr(NodeJob, "now", classmethod(lambda cls: NOW))
    common = {
        "repo": "calc-0123456789",
        "command": ["python3", "train.py"],
        "time": "1h",
        "memory": "4G",
        "submitted": "2015-10-01T01:00:00+00:00",
    }
    NodeJob.write({**common, "id": STOPPED, "status": "running"})
    NodeJob.write(
        {**common, "id": EXPIRED, "status": "done", "finished": "2015-10-01T02:00:00+00:00"}
    )


def snapshot():
    return {
        str(path.relative_to(NodeJob.jobs_dir())): path.read_bytes() if path.is_file() else None
        for path in sorted(NodeJob.jobs_dir().rglob("*"))
    }


def ask():
    return AdminRunner.run({"action": "peer.job-list", "inputs": {}}, platform="linux")


def test_the_read_tells_a_stopped_job_as_failed_and_leaves_the_folders_as_they_were():
    before = snapshot()

    envelope = ask()

    assert envelope["ok"] is True
    body = AdminResultAdapters.adapt("PeerJobs", envelope)
    assert body["nextPageToken"] is None
    stopped, expired = body["items"]
    assert (stopped["id"], stopped["status"], stopped["finished"]) == (STOPPED, "failed", NOW)
    assert "without a result" in stopped["note"]
    assert stopped["command"] == ["python3 train.py"]
    assert (expired["id"], expired["status"]) == (EXPIRED, "done")
    assert tuple(stopped) == PEER_JOB_FIELDS
    assert snapshot() == before


def test_the_verb_tells_the_same_rows_and_still_prunes_and_settles(capsys):
    read = {row["id"]: row for row in ask()["fields"]["items"]}

    assert NodeServe.serve("job-list") == 0

    told = [json.loads(line) for line in capsys.readouterr().out.splitlines()]
    assert told == [{**read[STOPPED], "command": ["python3", "train.py"]}]
    assert NodeJob.read(STOPPED)["status"] == "failed"
    assert not NodeJob.job_dir(EXPIRED).exists()


def test_a_node_with_no_jobs_answers_an_empty_list_and_makes_no_folder(tmp_path, monkeypatch):
    monkeypatch.setenv("CODEX_HOME", str(tmp_path / "empty-home"))

    envelope = ask()

    assert AdminResultAdapters.adapt("PeerJobs", envelope) == {"items": [], "nextPageToken": None}
    assert not (tmp_path / "empty-home").exists()


def test_the_command_prints_one_line_for_each_job_and_writes_nothing(capsys):
    before = snapshot()
    args = DreamferenceCLIController.build_parser().parse_args(["peer", "job-list"])

    with pytest.raises(SystemExit) as stop:
        DreamferenceCLIController.run_cli(args=args)

    assert stop.value.code == 0
    lines = [json.loads(line) for line in capsys.readouterr().out.splitlines()]
    assert [(line["id"], line["status"]) for line in lines] == [
        (STOPPED, "failed"),
        (EXPIRED, "done"),
    ]
    assert snapshot() == before


def test_the_read_shows_no_more_of_a_command_than_node_jobs_prints(monkeypatch):
    row = {"id": "sample", "command": ["python3", "train.py", "--option", "x" * 100]}
    monkeypatch.setattr(NodeServe, "job_rows", classmethod(lambda cls: [dict(row)]))
    (shown,) = AdminRunner.peer_job_list({})["fields"]["items"]
    assert shown["command"] == [" ".join(row["command"])[:60]]
