"""NodeJob's OSError and edge paths: a log that cannot be read, a git that cannot start, a follow."""

import json
import os
import subprocess
import threading
import time
from datetime import datetime, timedelta
from pathlib import Path

import pytest

from dreamference.node import NodeJobSender, NodePairing, node_job
from dreamference.node.node_job import NodeJob


def test_a_command_that_cannot_start_exits_127_and_says_why(tmp_path):
    sink = (tmp_path / "out.log").open("wb")
    code = NodeJob._run(["/nonexistent/binary-for-test"], sink, tmp_path)
    sink.close()
    assert code == 127
    assert b"could not start" in (tmp_path / "out.log").read_bytes()


def test_git_with_a_git_dir_flag_and_with_a_tree_are_routed_apart(monkeypatch):
    calls: list[tuple] = []

    def fake_run(rest, *args, **kwargs):
        calls.append((rest, args, kwargs))
        return subprocess.CompletedProcess(rest, 0, "", "")

    monkeypatch.setattr(node_job.SafeGit, "run", staticmethod(fake_run))
    NodeJob._git([node_job.GIT_DIR_FLAG, "/repo", "status"])
    NodeJob._git(["-C", "/tree", "log"])
    assert calls[0] == (["status"], (), {"git_dir": "/repo"})
    assert calls[1] == (["log"], ("/tree",), {})


def test_a_worktree_without_a_readable_git_file_has_no_admin_dir(tmp_path):
    assert NodeJob._admin_dir(tmp_path, tmp_path) is None


def test_a_missing_log_does_not_show_a_missing_module(tmp_path):
    assert NodeJob.missing_module(tmp_path / "absent.log") is False


def test_the_user_bus_environment_falls_back_to_the_run_directory(monkeypatch):
    monkeypatch.delenv("XDG_RUNTIME_DIR", raising=False)
    monkeypatch.setattr(node_job.Path, "is_dir", lambda self: True)
    environment = NodeJob.user_bus_environment()
    assert environment["XDG_RUNTIME_DIR"].startswith("/run/user/")


def _commit_record() -> dict:
    return {"id": "j1", "author": {"name": "n", "email": "e@x"}, "command": ["echo", "hi"]}


@pytest.mark.parametrize("failing_step", ["add", "commit"])
def test_a_failed_commit_step_reports_the_git_error(monkeypatch, tmp_path, failing_step):
    def fake_git(cls, arguments):
        if "status" in arguments:
            return subprocess.CompletedProcess(arguments, 0, " M f\n", "")
        failed = failing_step in arguments
        return subprocess.CompletedProcess(
            arguments, 1 if failed else 0, "", "boom" if failed else ""
        )

    monkeypatch.setattr(NodeJob, "_git", classmethod(fake_git))
    record = _commit_record()
    with pytest.raises(RuntimeError, match=f"git {failing_step} failed: boom"):
        NodeJob._commit(record, tmp_path, tmp_path / "admin")


def test_follow_reads_the_log_and_reports_the_note_of_a_failed_job(monkeypatch, tmp_path, capsys):
    log = tmp_path / "output.log"
    log.write_bytes(b"hello\n")
    monkeypatch.setattr(NodeJob, "job_dir", classmethod(lambda cls, job_id: tmp_path))
    states = [{"status": "running"}, {"status": "failed", "note": "it broke", "exit_code": 3}]
    monkeypatch.setattr(
        NodeJob,
        "reconcile",
        classmethod(lambda cls, job_id: states.pop(0) if len(states) > 1 else states[0]),
    )
    monkeypatch.setattr(node_job.time, "sleep", lambda s: None)
    assert NodeJob.follow("j1", poll_s=0) != 0
    captured = capsys.readouterr()
    assert "it broke" in captured.err


def test_follow_survives_an_unreadable_log(monkeypatch, tmp_path):
    monkeypatch.setattr(NodeJob, "job_dir", classmethod(lambda cls, job_id: tmp_path))
    monkeypatch.setattr(NodeJob, "reconcile", classmethod(lambda cls, job_id: {"status": "done"}))
    assert NodeJob.follow("j1", poll_s=0) == 0


def test_prune_after_gives_no_time_for_a_record_without_one():
    assert NodeJob.prune_after({"status": "done"}) is None
    assert NodeJob.prune_after({"status": "done", "finished": "not a time"}) is None
    assert (
        NodeJob.prune_after({"status": "done", "finished": "2026-01-01T00:00:00+00:00"}) is not None
    )


def test_a_sandbox_probe_that_cannot_run_names_the_reason(monkeypatch):
    def refuse(*args, **kwargs):
        raise OSError("no bwrap")

    monkeypatch.setattr(node_job.subprocess, "run", refuse)
    monkeypatch.setattr(NodeJob, "user_bus_environment", classmethod(lambda cls: {}))
    monkeypatch.setattr(NodeJob, "USE_UNIT", True)
    assert "cannot sandbox a job: no bwrap" in NodeJob.sandbox_blocker()


def test_a_sandbox_probe_that_succeeds_has_no_blocker(monkeypatch):
    seen: list[list[str]] = []

    def fine(command, **kwargs):
        seen.append(command)
        return subprocess.CompletedProcess(command, 0, "", "")

    monkeypatch.setattr(node_job.subprocess, "run", fine)
    monkeypatch.setattr(NodeJob, "user_bus_environment", classmethod(lambda cls: {}))
    monkeypatch.setattr(NodeJob, "USE_UNIT", True)
    assert NodeJob.sandbox_blocker() is None
    assert seen[0][0] == "systemd-run"


def _stub_execute(monkeypatch, tmp_path, record, added, admin="unset"):
    records = {"j1": record}
    monkeypatch.setattr(NodeJob, "read", classmethod(lambda cls, job_id: records.get(job_id)))
    monkeypatch.setattr(NodeJob, "write", classmethod(lambda cls, rec: None))
    monkeypatch.setattr(NodeJob, "job_dir", classmethod(lambda cls, job_id: tmp_path))
    monkeypatch.setattr(NodeJob, "repo_path", classmethod(lambda cls, name: tmp_path / "repo"))
    monkeypatch.setattr(NodeJob, "_git", classmethod(lambda cls, arguments: added))
    monkeypatch.setattr(NodeJob, "_remove_tree", classmethod(lambda cls, repo, tree: None))
    if admin != "unset":
        monkeypatch.setattr(NodeJob, "_admin_dir", classmethod(lambda cls, tree, repo: admin))


def _queued() -> dict:
    return {
        "id": "j1",
        "status": node_job.STATUS_QUEUED,
        "repo": "r",
        "commit": "abc",
        "airgapped": "on",
    }


def test_a_worktree_that_cannot_be_added_fails_the_job_with_git_s_words(monkeypatch, tmp_path):
    record = _queued()
    _stub_execute(
        monkeypatch, tmp_path, record, subprocess.CompletedProcess([], 128, "", "fatal: bad")
    )
    assert NodeJob.execute("j1") == 1
    assert "git worktree add failed: fatal: bad" in record["note"]
    assert record["status"] == "failed"


def test_a_worktree_with_no_admin_folder_fails_the_job(monkeypatch, tmp_path):
    record = _queued()
    _stub_execute(
        monkeypatch, tmp_path, record, subprocess.CompletedProcess([], 0, "", ""), admin=None
    )
    assert NodeJob.execute("j1") == 1
    assert "no administrative folder" in record["note"]


def test_a_runner_bug_is_recorded_not_left_running(monkeypatch, tmp_path):
    record = _queued()
    _stub_execute(
        monkeypatch, tmp_path, record, subprocess.CompletedProcess([], 0, "", ""), admin=tmp_path
    )

    def broken(cls, *args, **kwargs):
        raise RuntimeError("kaboom")

    monkeypatch.setattr(NodeJob, "_environment", classmethod(broken))
    assert NodeJob.execute("j1") == 1
    assert record["note"] == "job runner error: kaboom"
    assert record["status"] == "failed"


def test_a_job_cancelled_while_it_ran_stays_cancelled(monkeypatch, tmp_path):
    record = _queued()
    _stub_execute(monkeypatch, tmp_path, record, subprocess.CompletedProcess([], 128, "", "x"))
    monkeypatch.setattr(
        NodeJob,
        "read",
        classmethod(
            lambda cls, job_id: (
                {**record, "status": node_job.STATUS_CANCELLED}
                if record["status"] != "queued"
                else record
            )
        ),
    )
    NodeJob.execute("j1")
    assert record["status"] == "cancelled"


def test_a_job_the_other_node_has_pruned_is_no_longer_offered(monkeypatch):
    monkeypatch.setattr(NodePairing, "paired", classmethod(lambda cls: [{"node": "n1"}]))

    def sent_at(age: timedelta) -> str:
        job_id = f"{datetime.now() - age:%Y%m%d-%H%M}-abc"
        NodeJobSender._remember(job_id, {"node": "n1"}, "/repo", "repo")
        then = (datetime.now() - age).timestamp()
        os.utime(NodeJobSender.sent_dir() / f"{job_id}.json", (then, then))
        return job_id

    expired = sent_at(node_job.KEEP_UNFETCHED + timedelta(seconds=node_job.MAX_TIME_S + 3600))
    # A job sent 14 days ago may have run for hours, so the node still keeps it.
    kept = sent_at(node_job.KEEP_UNFETCHED + timedelta(hours=1))
    fetched = sent_at(timedelta(days=3))
    just_fetched = sent_at(timedelta(days=2))

    held = [kept, fetched, just_fetched]

    def answer(cls, record, request, **kwargs):
        job_id = request.split()[-1] if request.startswith("job-fetched") else None
        rows = "".join(
            json.dumps({"id": one, "status": "done", "out_files": 0}) + "\n" for one in held
        )
        return subprocess.CompletedProcess(request, 0, "" if job_id else rows, "")

    monkeypatch.setattr(NodePairing, "run", classmethod(answer))
    for job_id in (fetched, just_fetched):
        assert NodeJobSender._receive({"node": "n1"}, job_id, check_out=False)
    # The first of the two was fetched two days ago: the node has removed it since.
    held.remove(fetched)

    offered = NodeJobSender.sent_ids()

    assert kept in offered and just_fetched in offered
    assert expired not in offered and fetched not in offered
    assert (NodeJobSender.sent_dir() / f"{expired}.json").exists()  # only the list leaves it out


def _node_lists(monkeypatch, rows: list[dict], code: int = 0) -> None:
    monkeypatch.setattr(
        NodePairing, "paired", classmethod(lambda cls: [{"node": "n1", "name": "box"}])
    )
    said = "".join(json.dumps(row) + "\n" for row in rows)
    monkeypatch.setattr(
        NodePairing,
        "run",
        classmethod(
            lambda cls, record, request, **kwargs: subprocess.CompletedProcess(
                request, code, said, ""
            )
        ),
    )


def _sent_job(age: timedelta, tail: str = "abc") -> str:
    job_id = f"{datetime.now() - age:%Y%m%d-%H%M}-{tail}"
    NodeJobSender._remember(job_id, {"node": "n1"}, "/repo", "repo")
    then = (datetime.now() - age).timestamp()
    os.utime(NodeJobSender.sent_dir() / f"{job_id}.json", (then, then))
    return job_id


def _row(job_id: str, prune_after: timedelta | None) -> dict:
    when = None if prune_after is None else (datetime.now().astimezone() + prune_after).isoformat()
    status = "running" if prune_after is None else "done"
    return {"id": job_id, "status": status, "command": ["true"], "prune_after": when}


def test_what_the_node_lists_is_offered_whatever_this_machines_clock_says(monkeypatch):
    short = _sent_job(timedelta(hours=2), "aaa")
    # By its id this one looks long expired; the node, which holds it, says otherwise.
    old_but_kept = _sent_job(timedelta(days=40), "bbb")
    running = _sent_job(timedelta(days=41), "ccc")
    _node_lists(
        monkeypatch,
        [
            _row(short, timedelta(minutes=-1)),
            _row(old_but_kept, timedelta(days=1)),
            _row(running, None),
        ],
    )

    assert NodeJobSender.jobs() == 0

    # `short`'s stamp is past by this clock, which may run ahead of the node's: the node holds it.
    assert sorted(NodeJobSender.sent_ids()) == sorted([short, old_but_kept, running])


def test_a_job_never_heard_of_is_not_dropped_by_this_machines_clock(monkeypatch):
    old = _sent_job(timedelta(days=40))
    _node_lists(monkeypatch, [], code=255)  # the node does not answer

    NodeJobSender.jobs()

    assert NodeJobSender.sent_ids() == [old]


def test_a_job_the_node_no_longer_lists_is_dropped_until_it_lists_it_again(monkeypatch):
    gone = _sent_job(timedelta(days=3), "aaa")
    sending = _sent_job(timedelta(0), "bbb")  # pushed, the request not arrived yet
    _node_lists(monkeypatch, [])
    NodeJobSender.jobs()
    assert NodeJobSender.sent_ids() == [sending]

    _node_lists(monkeypatch, [_row(gone, None)])
    NodeJobSender.jobs()
    assert sorted(NodeJobSender.sent_ids()) == sorted([gone, sending])


def test_an_interrupted_note_leaves_the_sent_record_readable(monkeypatch):
    job_id = _sent_job(timedelta(hours=1))
    before = NodeJobSender._sent(job_id)
    whole_write = Path.write_text

    def cut_off(path, text, *args, **kwargs):
        whole_write(path, text[: len(text) // 2], *args, **kwargs)
        raise OSError("no space left")

    def no_replace(*args, **kwargs):
        raise OSError("no space left")

    monkeypatch.setattr(Path, "write_text", cut_off)
    monkeypatch.setattr(os, "replace", no_replace)
    _node_lists(monkeypatch, [{**_row(job_id, timedelta(days=1)), "out_files": 0}])

    assert NodeJobSender._receive({"node": "n1", "name": "box"}, job_id, check_out=False)

    assert NodeJobSender._sent(job_id) == before
    assert [one.name for one in NodeJobSender.sent_dir().iterdir()] == [f"{job_id}.json"]


def test_the_picker_drops_a_job_another_sender_pruned_without_a_list_first(monkeypatch):
    # A record from before the upgrade carries no word of the node, and nothing else asked yet.
    old = _sent_job(timedelta(days=3))
    _node_lists(monkeypatch, [])

    assert old not in NodeJobSender.sent_ids()


def test_the_picker_keeps_the_jobs_of_a_node_that_does_not_answer(monkeypatch):
    old = _sent_job(timedelta(days=3))
    asked = []

    def silent(cls, record, request, **kwargs):
        asked.append((request, kwargs.get("timeout")))
        return subprocess.CompletedProcess(request, 255, "", "timed out")

    monkeypatch.setattr(NodePairing, "paired", classmethod(lambda cls: [{"node": "n1"}]))
    monkeypatch.setattr(NodePairing, "run", classmethod(silent))

    assert NodeJobSender.sent_ids() == [old]
    assert [request for request, _ in asked] == ["job-list"]
    assert 0 < asked[0][1] <= 10  # a picker does not wait for a node that is off


def test_the_only_job_of_a_node_is_asked_for_again_after_its_stamp(monkeypatch):
    job_id = _sent_job(timedelta(days=3))
    _node_lists(monkeypatch, [_row(job_id, timedelta(days=-1))])

    assert NodeJobSender.sent_ids() == [job_id]
    assert NodeJobSender.sent_ids() == [job_id]


def test_a_record_that_goes_away_while_the_picker_reads_does_not_end_it(monkeypatch):
    job_id = _sent_job(timedelta(days=3))
    _node_lists(monkeypatch, [], code=255)
    read = NodeJobSender._sent.__func__

    def read_then_gone(cls, one):
        sent = read(cls, one)
        (cls.sent_dir() / f"{one}.json").unlink(missing_ok=True)
        return sent

    monkeypatch.setattr(NodeJobSender, "_sent", classmethod(read_then_gone))

    assert NodeJobSender.sent_ids() in ([], [job_id])


def test_many_silent_nodes_are_asked_at_the_same_time(monkeypatch):
    peers = [{"node": f"n{number}"} for number in range(6)]
    for number, peer in enumerate(peers):
        NodeJobSender._remember(f"20261201-1200-{number:03}", peer, "/repo", "repo")

    def silent(cls, record, request, **kwargs):
        time.sleep(0.5)
        return subprocess.CompletedProcess(request, 255, "", "timed out")

    monkeypatch.setattr(NodePairing, "paired", classmethod(lambda cls: peers))
    monkeypatch.setattr(NodePairing, "run", classmethod(silent))
    started = time.monotonic()

    assert len(NodeJobSender.sent_ids()) == len(peers)
    assert time.monotonic() - started < 2  # six waits in turn take 3 s


def test_the_picker_bounds_the_search_for_a_node_too(monkeypatch):
    job_id = _sent_job(timedelta(days=3))
    searched = []

    def absent(cls, record, *, store=True, wait_s=None):
        searched.append(wait_s)

    monkeypatch.setattr(NodePairing, "paired", classmethod(lambda cls: [{"node": "n1"}]))
    monkeypatch.setattr(NodePairing, "resolve", classmethod(absent))

    assert NodeJobSender.sent_ids() == [job_id]
    assert len(searched) == 1 and searched[0] is not None and 0 < searched[0] <= 10


def _answer(rows: list[dict]) -> subprocess.CompletedProcess:
    return subprocess.CompletedProcess(
        "job-list", 0, "".join(json.dumps(row) + "\n" for row in rows), ""
    )


def _two_lists(monkeypatch, older: list[dict], newer: list[dict]) -> None:
    """A list that is sampled first and answers last: the newer one is taken in between."""
    calls = []
    _node_lists(monkeypatch, [])

    def run(cls, record, request, **kwargs):
        calls.append(request)
        if len(calls) == 1:
            time.sleep(0.05)  # past the coarsest clock step
            NodeJobSender.jobs()
            return _answer(older)
        return _answer(newer)

    monkeypatch.setattr(NodePairing, "run", classmethod(run))


def test_an_older_list_does_not_bring_back_a_job_a_newer_one_missed(monkeypatch):
    job_id = _sent_job(timedelta(days=3))
    _two_lists(monkeypatch, older=[_row(job_id, timedelta(days=9))], newer=[])

    NodeJobSender.jobs()

    assert NodeJobSender._sent(job_id).get("gone") is True


def test_an_older_list_does_not_extend_a_newer_keep_time(monkeypatch):
    job_id = _sent_job(timedelta(days=3))
    newer = _row(job_id, timedelta(hours=1))
    _two_lists(monkeypatch, older=[_row(job_id, timedelta(days=9))], newer=[newer])

    NodeJobSender.jobs()

    assert NodeJobSender._sent(job_id)["prune_after"] == newer["prune_after"]


def test_a_list_written_while_another_is_noted_is_not_overwritten(monkeypatch):
    job_id = _sent_job(timedelta(days=3))
    rows = [_row(job_id, timedelta(days=9))]
    write = NodeJobSender._write_sent.__func__
    others = []

    def interleaved(cls, *args, **kwargs):
        if not others:
            time.sleep(0.05)
            newer = time.time()
            others.append(
                threading.Thread(target=NodeJobSender._note_listed, args=("n1", [], newer))
            )
            others[0].start()
            others[0].join(1)  # it has to wait for this write, or it finishes in between
        write(cls, *args, **kwargs)

    sampled = time.time()
    monkeypatch.setattr(NodeJobSender, "_write_sent", classmethod(interleaved))
    NodeJobSender._note_listed("n1", rows, sampled)
    others[0].join(10)

    assert NodeJobSender._sent(job_id).get("gone") is True


def test_the_fetch_keeps_the_keep_time_the_node_stamped(monkeypatch):
    job_id = _sent_job(timedelta(days=3))
    # The node's clock is not this machine's: its stamp is what it prunes by.
    stamped = _row(job_id, timedelta(days=4))
    unfetched = _row(job_id, timedelta(days=11))
    confirmed = []
    _node_lists(monkeypatch, [])

    def run(cls, record, request, **kwargs):
        if request.startswith("job-fetched"):
            confirmed.append(request)
            return subprocess.CompletedProcess(request, 0, "", "")
        return _answer([{**(stamped if confirmed else unfetched), "out_files": 0}])

    monkeypatch.setattr(NodePairing, "run", classmethod(run))

    assert NodeJobSender._receive({"node": "n1"}, job_id, check_out=False)
    # Nothing is worked out here from this machine's clock: the node's stamp comes with its list.
    assert NodeJobSender._sent(job_id)["prune_after"] == unfetched["prune_after"]
    assert NodeJobSender.sent_ids() == [job_id]

    assert NodeJobSender._sent(job_id)["prune_after"] == stamped["prune_after"]
