"""`update.rollback` on a machine that keeps whole versions (tracker #218; spec UPDATE_ROLLBACK D1, D8, D9)."""

from __future__ import annotations

import json
import sys
from collections.abc import Iterator
from datetime import timedelta
from pathlib import Path
from subprocess import CompletedProcess
from types import SimpleNamespace
from typing import Any

import pytest

from dreamference.admin import update_generations
from dreamference.admin.jobs import AdminJobs
from dreamference.admin.runner import AdminRunner
from dreamference.admin.update_generations import UpdateGenerations
from dreamference.admin.update_power_actions import (
    UPDATE_PENDING_FILE,
    UPDATE_PREV_FILE,
    UPDATE_ROLL_FILE,
    AdminUpdatePowerActions,
)
from dreamference.node.node_admin_hop import NodeAdminHop
from dreamference.node.node_identity import NodeIdentity
from dreamference.vllm_server.host_root_helper import HostRootHelper
from dreamference.vllm_server.host_safety_setup import HostSafetySetup

OWN = "11111111-1111-4111-8111-111111111111"
PEER = "22222222-2222-4222-8222-222222222222"
NEW, OLD = "0.9.13-b", "0.9.12-a"
JOB = "0123456789abcdef"
CONFIRMED = {"nodes": [OWN], "installed": NEW, "previous": OLD}
STABLE = {
    "state": "stable",
    "enabled": True,
    "installed": {"id": NEW, "version": "0.9.13"},
    "previous": {"id": OLD, "version": "0.9.12"},
    "stops": ["ragon-web"],
    "model_loads": False,
    "needs_administrator": True,
}
ADOPTED = {
    "on": STABLE,
    "off": {**STABLE, "enabled": False},
    "alone": {**STABLE, "previous": None},
    "moved": {**STABLE, "installed": {"id": "0.9.14-c", "version": "0.9.14"}},
    "unfinished": {**STABLE, "state": "claimed"},
    "unreadable": {"state": "repair", "enabled": True},
    "older program": "usage: ragon-rescue --rollback",
}

pytestmark = pytest.mark.skipif(
    sys.platform == "win32", reason="the fake ragon-rescue is a shell script"
)


class Node:
    """A node with programs, the older backup of 0.9.12, and a fake `ragon-rescue`."""

    def __init__(self, root: Path) -> None:
        self.state = root / "ragon-update"
        self.rescue = root / "ragon-rescue"
        self.asked = root / "asked"
        self.answer = root / "answer"
        self.check = root / "check"
        self.ended = root / "ended"
        self.programs = root / "bin"
        self.programs.mkdir()
        self.ragon = self.programs / "ragon"
        self.ragon.write_text("#!/bin/sh\necho 'ragon 0.9.13'\n")
        self.ragon.chmod(0o755)
        self.rescue.write_text(
            f'#!/bin/sh\necho "$*" >> "{self.asked}"\n'
            f'case "$1" in --offer) cat "{self.answer}";; --answer=*) cat "{self.ended}";;'
            f' *) cat "{self.check}";; esac\n'
        )
        self.rescue.chmod(0o755)
        self.check.write_text('{"possible": true}')
        self.end(None)
        self.calls: list[tuple[str, list[str]]] = []
        self.jobs: list[str] = []

    def end(self, done: bool | None, line: str = "", changed: bool | None = None) -> None:
        """What `ragon-rescue --answer` says; `changed` is null where it is not known."""
        found: dict[str, object] = {"ended": False}
        if done is not None:
            found = {"ended": True, "done": done, "changed": done or changed, "line": line}
        self.ended.write_text(json.dumps(found))

    def adopt(self, offer: object) -> None:
        self.state.mkdir(exist_ok=True)
        (self.state / "record.json").write_text("{}")
        self.answer.write_text(offer if isinstance(offer, str) else json.dumps(offer))

    def keep_a_backup(self) -> None:
        backup = self.programs / ".ragon.rollback"
        backup.write_text("#!/bin/sh\necho 'ragon 0.9.12'\n")
        AdminUpdatePowerActions._write_state_json(
            UPDATE_PREV_FILE,
            {
                "previousVersion": "0.9.12",
                "binaryPath": str(self.ragon),
                "backupPath": str(backup),
                "siblings": {},
            },
        )

    def files(self) -> dict[str, str]:
        admin = AdminUpdatePowerActions._admin_state_dir()
        found = [*self.programs.iterdir(), *(admin.glob("*.json") if admin.is_dir() else [])]
        return {str(path): path.read_text() for path in found}


@pytest.fixture
def node(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Node:
    home = tmp_path / "home"
    home.mkdir()
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.delenv("RAGON_ADMIN_JOB_ID", raising=False)
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda _cls: OWN))
    made = Node(tmp_path)
    monkeypatch.setattr(UpdateGenerations, "STATE_DIR", made.state)
    monkeypatch.setattr(UpdateGenerations, "RESCUE", made.rescue)
    monkeypatch.setattr(
        AdminUpdatePowerActions, "_ragon_executable", staticmethod(lambda: str(made.ragon))
    )
    monkeypatch.setattr(AdminUpdatePowerActions, "REMOTE_NODE_CALL", None)
    monkeypatch.setattr(HostRootHelper, "status", classmethod(lambda _cls: {}))

    def call(
        _cls: type, verb: str, args: list[str], job: str, _node: str | None = None
    ) -> tuple[bool, str]:
        made.calls.append((verb, args))
        made.jobs.append(job)
        return True, ""

    monkeypatch.setattr(AdminUpdatePowerActions, "_call_helper", classmethod(call))
    return made


def _rollback(inputs: dict[str, Any]) -> dict[str, Any]:
    return AdminUpdatePowerActions.update_rollback(inputs)


def _start(inputs: dict[str, Any], step_up: object = True) -> dict[str, Any]:
    return AdminRunner.run(
        {
            "op": "job.start",
            "node": OWN,
            "action": "update.rollback",
            "inputs": inputs,
            "admin": {"id": "u1", "username": "ana"},
            "requestKey": "0" * 64,
            "stepUp": step_up,
        },
        platform="linux",
        airgapped=False,
        lists={"node.list": [OWN, PEER]},
    )


def test_d8_a_machine_that_was_never_set_up_restores_its_older_backup(
    node: Node, monkeypatch: pytest.MonkeyPatch
) -> None:
    missing = _rollback({"nodes": [OWN]})
    assert missing["ok"] is False and "No previous release backup" in missing["summary"]
    node.keep_a_backup()
    installed = node.ragon.read_bytes()
    unverified = _rollback({"nodes": [OWN]})
    assert unverified["ok"] is False and "does not match" in unverified["summary"]
    assert node.ragon.read_bytes() == installed

    def install_release(binary: str) -> tuple[bool, str]:
        Path(binary).write_bytes(installed)
        return True, "Updated."

    node.ragon.write_text("#!/bin/sh\necho 'ragon 0.9.12'\n")
    monkeypatch.setattr(AdminUpdatePowerActions, "UPDATE_RUNNER", install_release)
    assert AdminUpdatePowerActions.update_run({})["fields"]["changed"] is True
    assert _rollback({"nodes": [OWN]})["ok"] is True
    assert "0.9.12" in node.ragon.read_text()
    assert not node.asked.exists()


@pytest.mark.parametrize("inputs", [{}, {"nodes": [OWN]}, {"nodes": [PEER, OWN]}])
@pytest.mark.parametrize(
    ("offer", "code"),
    [
        ("on", "confirmation_required"),
        ("off", "rollback_disabled"),
        ("unfinished", "conflict"),
        ("unreadable", "unavailable"),
        ("older program", "unavailable"),
    ],
)
def test_d8_a_machine_that_was_set_up_never_restores_the_older_backup(
    node: Node, offer: str, code: str, inputs: dict[str, Any]
) -> None:
    node.adopt(ADOPTED[offer])
    node.keep_a_backup()
    before = node.files()
    # At the start of the job, where the request itself is refused, and in the job.
    for answer in (_start(inputs), _rollback(inputs)):
        assert (answer["ok"], answer["refused"]) == (False, code), answer
    assert (node.files(), node.calls) == (before, [])


@pytest.mark.parametrize("offer", ["on", "off"])
def test_d8_an_update_no_longer_copies_the_programs(
    node: Node, offer: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    node.adopt(ADOPTED[offer])
    monkeypatch.setattr(AdminUpdatePowerActions, "UPDATE_RUNNER", lambda _binary: (True, "done"))
    assert AdminUpdatePowerActions.update_run({})["ok"] is True
    assert [path.name for path in node.programs.iterdir()] == ["ragon"]
    assert not (AdminUpdatePowerActions._admin_state_dir() / UPDATE_PREV_FILE).exists()


def test_an_update_cut_off_before_the_set_up_is_not_undone_after_it(node: Node) -> None:
    node.keep_a_backup()
    AdminUpdatePowerActions._write_state_json(
        UPDATE_PENDING_FILE, {"version": "0.9.12", "installing": True, "stashed": True}
    )
    node.adopt(ADOPTED["on"])
    before = node.files()
    assert AdminUpdatePowerActions.undo_cut_off_update() is None
    assert node.files() == before


def test_d8_a_node_reached_through_a_peer_passes_its_refusal_on(
    node: Node, monkeypatch: pytest.MonkeyPatch
) -> None:
    del node
    reply = {"ok": False, "summary": "no", "refused": "confirmation_required"}
    monkeypatch.setattr(AdminUpdatePowerActions, "REMOTE_NODE_CALL", lambda *_args: reply)
    AdminUpdatePowerActions._write_state_json(UPDATE_ROLL_FILE, {"nodes": [OWN, PEER]})
    answer = _rollback({})
    assert (answer["refused"], answer["fields"]["stoppedOn"]) == ("confirmation_required", PEER)


@pytest.mark.parametrize(
    ("offer", "change", "code"),
    [
        ("on", {"previous": "0.9.11-z"}, "stale_confirmation"),
        ("on", {"installed": "0.9.12-a"}, "stale_confirmation"),
        ("on", {"nodes": [PEER]}, "stale_confirmation"),
        ("on", {"nodes": [OWN, PEER]}, "stale_confirmation"),
        ("moved", {}, "stale_confirmation"),
        ("alone", {}, "stale_confirmation"),
        ("off", {}, "rollback_disabled"),
        (None, {}, "stale_confirmation"),
    ],
)
def test_d9_a_confirmation_counts_only_for_its_node_and_both_versions(
    node: Node, offer: str | None, change: dict[str, Any], code: str
) -> None:
    if offer is not None:
        node.adopt(ADOPTED[offer])
    node.keep_a_backup()
    before = node.files()
    for answer in (_start({**CONFIRMED, **change}), _rollback({**CONFIRMED, **change})):
        assert (answer["ok"], answer["refused"]) == (False, code), answer
    assert (node.files(), node.calls) == (before, [])


@pytest.fixture
def asking(node: Node, monkeypatch: pytest.MonkeyPatch) -> Iterator[Node]:
    """An adopted node whose root helper does it, inside the Admin job `JOB`."""
    node.adopt(ADOPTED["on"])
    monkeypatch.setattr(UpdateGenerations, "helper_can", classmethod(lambda _cls, _helper: True))
    token = AdminRunner._job_id.set(JOB)
    yield node
    AdminRunner._job_id.reset(token)


@pytest.fixture
def clock(monkeypatch: pytest.MonkeyPatch) -> list[float]:
    """Every sleep of the wait; the time passes only there."""
    slept: list[float] = []
    fake = SimpleNamespace(monotonic=lambda: sum(slept), sleep=slept.append)
    monkeypatch.setattr(update_generations, "time", fake, raising=False)
    return slept


def test_1837_a_named_version_starts_no_job_without_the_password(node: Node) -> None:
    node.adopt(ADOPTED["on"])
    for step_up in (False, None, "yes"):
        answer = _start(CONFIRMED, step_up)
        assert (answer["ok"], answer["refused"]) == (False, "step_up"), answer
    assert AdminJobs.records() == [] and node.calls == []


def test_1835_only_a_job_that_waits_for_a_kept_version_cannot_be_cancelled(
    node: Node, monkeypatch: pytest.MonkeyPatch
) -> None:
    asked: list[dict[str, Any]] = []

    def start(
        _cls: type, request: dict[str, Any], *_rest: object, **_more: object
    ) -> dict[str, Any]:
        asked.append(request)
        return {"ok": True}

    monkeypatch.setattr(AdminRunner, "_start_bound", classmethod(start))
    _start({"nodes": [OWN]}, step_up=False)
    node.adopt(ADOPTED["on"])
    _start(CONFIRMED)
    assert [request["cancellable"] for request in asked] == [True, False]
    # The same on a member, which the primary asks.
    monkeypatch.setattr(AdminJobs, "start", classmethod(start))
    monkeypatch.setattr(NodeAdminHop, "hop_start_vet", classmethod(lambda _cls, _action: None))
    monkeypatch.setattr(AdminJobs, "present", staticmethod(lambda record: record))
    for inputs in ({"nodes": [OWN]}, CONFIRMED):
        NodeAdminHop.hop_job_start({"action": "update.rollback", "inputs": inputs})
    assert [request["cancellable"] for request in asked[2:]] == [True, False]


def test_1835_the_job_waits_for_the_answer_that_is_its_own(
    asking: Node, clock: list[float], monkeypatch: pytest.MonkeyPatch
) -> None:
    def sleep(seconds: float) -> None:
        clock.append(seconds)
        if len(clock) == 3:
            asking.end(True, "Done: version 0.9.12 is installed.")

    monkeypatch.setattr(update_generations.time, "sleep", sleep)
    answer = _rollback(CONFIRMED)
    assert (answer["ok"], answer["summary"]) == (True, "Done: version 0.9.12 is installed.")
    assert len(clock) == 3
    assert asking.jobs == [JOB]
    assert asking.asked.read_text().split().count(f"--answer={JOB}") == 4


def test_1835_a_refusal_after_the_start_fails_the_job_in_its_own_words(
    asking: Node, clock: list[float]
) -> None:
    line = "The version to go back to is no longer the confirmed one. Nothing was changed."
    asking.end(False, line, changed=False)
    answer = _rollback(CONFIRMED)
    assert asking.calls == [("update-rollback", [OLD])]
    assert (answer["ok"], answer["summary"], answer["fields"]) == (False, line, {"changed": False})
    assert "Rolled back" not in json.dumps(answer)


def test_1835_without_an_answer_the_job_ends_as_no_answer(asking: Node, clock: list[float]) -> None:
    answer = _rollback(CONFIRMED)
    assert (answer["ok"], answer["refused"]) == (False, "no_answer")
    assert "no answer" in answer["summary"] and "--status" in answer["summary"]
    assert "changed" not in answer["fields"], "nobody knows"
    assert sum(clock) == update_generations.ANSWER_LIMIT_S
    # A program that says nothing readable is no success either.
    asking.ended.write_text("usage: ragon-rescue")
    clock.clear()
    assert _rollback(CONFIRMED)["refused"] == "no_answer"


def _open_job(
    monkeypatch: pytest.MonkeyPatch, inputs: dict[str, Any], state: str = "running"
) -> str:
    monkeypatch.setattr(
        AdminJobs, "systemctl", classmethod(lambda _cls, args: CompletedProcess(args, 3, "", ""))
    )
    stamp = AdminJobs.stamp()
    AdminJobs.write(
        {
            "id": JOB,
            "node": OWN,
            "action": "update.rollback",
            "inputs": inputs,
            "state": state,
            "created": stamp,
            "started": stamp if state == "running" else None,
            "ended": None,
            "admin": {"id": "u1", "username": "ana"},
            "cancellable": False,
        }
    )
    monkeypatch.setattr(
        AdminJobs, "is_stale", classmethod(lambda _cls, found: found["state"] == state)
    )
    return JOB


def _pass(monkeypatch: pytest.MonkeyPatch, seconds: int) -> None:
    later = AdminJobs.now() + timedelta(seconds=seconds)
    monkeypatch.setattr(AdminJobs, "now", classmethod(lambda _cls: later))


@pytest.mark.parametrize(
    ("done", "line", "state"),
    [
        (True, "Done: version 0.9.12 is installed.", "done"),
        (False, "The kept version changed. Version 0.9.13 stays installed.", "failed"),
    ],
)
def test_1835_admin_that_restarted_shows_how_the_rollback_ended(
    node: Node, monkeypatch: pytest.MonkeyPatch, done: bool, line: str, state: str
) -> None:
    node.adopt(ADOPTED["on"])
    job = _open_job(monkeypatch, CONFIRMED)
    assert AdminJobs.status(job)["state"] == "running", "still pending"
    node.end(done, line)
    ended = AdminJobs.status(job)
    assert (ended["state"], ended["result"]["summary"]) == (state, line)
    assert ended["result"]["ok"] is done and ended["ended"]


UNHEALTHY = "The previous version is installed, but version 0.9.12 failed its health check."
REFUSED = "The version to go back to is no longer the confirmed one. Nothing was changed."
REPAIR = "the installation needs repair, and nothing was started: a file could not be restored"
ENDS = [
    (False, UNHEALTHY, True, {"changed": True}),
    (False, REFUSED, False, {"changed": False}),
    (False, REPAIR, None, {}),
    (True, "Done: the previous version is installed.", True, {"changed": True}),
]


@pytest.mark.parametrize(("done", "line", "changed", "fields"), ENDS)
def test_1913_a_job_says_that_the_version_changed_apart_from_its_health(
    asking: Node,
    clock: list[float],
    done: bool,
    line: str,
    changed: bool | None,
    fields: dict[str, bool],
) -> None:
    asking.end(done, line, changed)
    answer = _rollback(CONFIRMED)
    assert (answer["ok"], answer["summary"], answer["fields"]) == (done, line, fields)


@pytest.mark.parametrize(("done", "line", "changed", "fields"), ENDS)
def test_1913_admin_that_restarted_says_it_too(
    node: Node,
    monkeypatch: pytest.MonkeyPatch,
    done: bool,
    line: str,
    changed: bool | None,
    fields: dict[str, bool],
) -> None:
    node.adopt(ADOPTED["on"])
    job = _open_job(monkeypatch, CONFIRMED)
    node.end(done, line, changed)
    ended = AdminJobs.present(AdminJobs.status(job))
    assert ended["state"] == ("done" if done else "failed")
    assert (ended["result"]["summary"], ended["result"]["fields"]) == (line, fields)


@pytest.mark.parametrize("case", ["stale", "off", "no helper", "check", "no job", "helper"])
def test_1913_a_refusal_before_the_start_says_that_nothing_changed(
    node: Node, monkeypatch: pytest.MonkeyPatch, case: str
) -> None:
    node.adopt(ADOPTED["off" if case == "off" else "on"])
    if case != "no helper":
        monkeypatch.setattr(
            UpdateGenerations, "helper_can", classmethod(lambda _cls, _helper: True)
        )
    if case == "check":
        node.check.write_text('{"possible": false, "reason": "Night Shift runs."}')
    if case == "helper":
        monkeypatch.setattr(AdminRunner, "current_job", classmethod(lambda _cls: JOB))
        monkeypatch.setattr(
            AdminUpdatePowerActions, "_call_helper", classmethod(lambda *_args: (False, "no"))
        )
    answer = _rollback({**CONFIRMED, **({"previous": "0.9.11-z"} if case == "stale" else {})})
    assert (answer["ok"], answer["fields"]) == (False, {"changed": False}), answer
    assert node.calls == []


def test_1835_admin_that_restarted_ends_a_silent_rollback_as_no_answer(
    node: Node, monkeypatch: pytest.MonkeyPatch
) -> None:
    node.adopt(ADOPTED["on"])
    job = _open_job(monkeypatch, CONFIRMED)
    _pass(monkeypatch, update_generations.ANSWER_LIMIT_S - 60)
    assert AdminJobs.interrupt(job)["state"] == "running"
    _pass(monkeypatch, 120)
    ended = AdminJobs.interrupt(job)
    assert (ended["state"], ended["result"]["refused"]) == ("failed", "no_answer")


@pytest.mark.parametrize(
    ("inputs", "state"), [({"nodes": [OWN]}, "running"), (CONFIRMED, "queued")]
)
def test_a_job_that_asked_nobody_is_interrupted_as_before(
    node: Node, monkeypatch: pytest.MonkeyPatch, inputs: dict[str, Any], state: str
) -> None:
    node.adopt(ADOPTED["on"])
    job = _open_job(monkeypatch, inputs, state)
    assert AdminJobs.interrupt(job)["state"] == "interrupted"
    assert not node.asked.exists()


def test_1835_the_wait_imports_nothing_from_the_version_that_goes_away(
    asking: Node, monkeypatch: pytest.MonkeyPatch
) -> None:
    known: list[set[str]] = []

    def call(_cls: type, *_args: object) -> tuple[bool, str]:
        known.append(set(sys.modules))
        asking.end(True, "Done.")
        return True, ""

    monkeypatch.setattr(AdminUpdatePowerActions, "_call_helper", classmethod(call))
    assert _rollback(CONFIRMED)["ok"] is True
    assert set(sys.modules) == known[0]


def test_d2_a_confirmed_request_starts_the_rollback_through_the_root_helper(
    node: Node, monkeypatch: pytest.MonkeyPatch
) -> None:
    node.adopt(ADOPTED["on"])
    shown = _rollback(CONFIRMED)
    assert shown["refused"] == "manual"
    assert f"sudo {node.rescue} --rollback" in shown["summary"]
    monkeypatch.setattr(UpdateGenerations, "helper_can", classmethod(lambda _cls, _helper: True))
    node.check.write_text('{"possible": false, "reason": "Night Shift runs."}')
    busy = _rollback(CONFIRMED)
    assert (busy["refused"], node.calls) == ("unavailable", [])
    assert "Night Shift runs." in busy["summary"]
    node.check.write_text('{"possible": true}')
    outside = _rollback(CONFIRMED)
    assert (outside["refused"], node.calls) == ("not_long", [])
    node.end(True, "Done.")
    monkeypatch.setattr(AdminRunner, "current_job", classmethod(lambda _cls: JOB))
    started = _rollback(CONFIRMED)
    assert started["ok"] is True, started
    assert node.calls == [("update-rollback", [OLD])]


def test_d1_host_check_says_what_the_page_may_offer(
    node: Node, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from dreamference.node.move_primary import MovePrimary

    helper = {"works": True, "verbs": ["probe", "update-rollback"]}
    monkeypatch.setattr(
        HostSafetySetup,
        "checks",
        classmethod(lambda _cls: {"ok": True, "checks": [], "rootHelper": helper}),
    )
    key = tmp_path / "ticket-key"
    monkeypatch.setattr(MovePrimary, "paths", classmethod(lambda _cls: {"ticketKey": key}))
    assert "rollback" not in AdminRunner.host_check({})["fields"]
    node.adopt(ADOPTED["on"])
    command = f"sudo {node.rescue} --rollback"
    without_key = AdminRunner.host_check({})["fields"]["rollback"]
    assert without_key == {**STABLE, "button": False, "command": command}
    key.write_text("key")
    assert AdminRunner.host_check({})["fields"]["rollback"]["button"] is True
    helper["verbs"] = ["probe"]
    assert AdminRunner.host_check({})["fields"]["rollback"]["button"] is False
    # Only the record is read here; the full check reads every file of the kept version.
    assert set(node.asked.read_text().split()) == {"--offer"}


def test_a_client_installed_for_one_user_is_named_to_the_rescue_program(node: Node) -> None:
    import os

    node.adopt(ADOPTED["on"])
    (node.state / "record.json").unlink()
    assert UpdateGenerations.offer() is None
    own = node.state / str(os.getuid())
    own.mkdir()
    (own / "record.json").write_text("{}")
    assert UpdateGenerations.offer() == STABLE
    assert node.asked.read_text() == f"--offer --user={os.getuid()}\n"


def test_an_installation_of_one_user_gets_the_command_and_no_button(
    node: Node, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    import os

    from dreamference.node.move_primary import MovePrimary

    key = tmp_path / "ticket-key"
    key.write_text("key")
    monkeypatch.setattr(MovePrimary, "paths", classmethod(lambda _cls: {"ticketKey": key}))
    helper = {"works": True, "verbs": ["update-rollback"]}
    node.adopt(ADOPTED["on"])
    assert UpdateGenerations.for_page(helper)["button"] is True
    (node.state / "record.json").rename(node.state / "kept")
    own = node.state / str(os.getuid())
    own.mkdir()
    (node.state / "kept").rename(own / "record.json")
    shown = UpdateGenerations.for_page(helper)
    # The root helper's verb names no user, so it would look at another installation.
    assert shown["button"] is False
    assert shown["command"] == f"sudo {node.rescue} --rollback --user={os.getuid()}"
