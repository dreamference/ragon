"""Where the nightly backup goes, and what the operator is told about it (#4463).

Each stand-in node has its own home folder; the transport hands the stream to the real receiver.
"""

import json
import sqlite3
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest

from dreamference.admin.runner import AdminRunner
from dreamference.advisor.serve_only import AdvisorServeOnly
from dreamference.forge import ForgeBackup, ForgeContainer, ForgeSettings
from dreamference.forge.forge_service import ForgeService
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_primary_only import NodePrimaryOnly

NAME = "forge-20151027-063000"


@pytest.fixture
def fleet(tmp_path, monkeypatch):
    """The first node with paired stand-ins; `state` says which are down or advisor machines."""
    from dreamference.forge.forge_serve import ForgeServe

    state = SimpleNamespace(nodes=[], down=set(), advisors=set(), attempts=[], homes=tmp_path)
    monkeypatch.setenv("HOME", str(tmp_path / "first"))
    NodeIdentity.ensure()
    ForgeSettings.update_state(role="record")
    folder = tmp_path / "sets" / NAME
    folder.mkdir(parents=True)
    (folder / "manifest.json").write_text(json.dumps({"set": NAME, "refs": {}}), encoding="utf-8")
    monkeypatch.setattr(ForgeBackup, "take", classmethod(lambda cls: folder))
    monkeypatch.setattr(NodePairing, "paired", classmethod(lambda cls: list(state.nodes)))
    monkeypatch.setattr(
        NodePairing,
        "ssh_command",
        classmethod(lambda cls, record, operation: ["test-transport", record["node"], operation]),
    )
    actual_run = subprocess.run

    def transport(command, *args, **kwargs):
        if command[0] != "test-transport":
            return actual_run(command, *args, **kwargs)
        _, target, operation = command
        state.attempts.append(target)
        if target in state.down:
            kwargs["stdin"].read()
            return subprocess.CompletedProcess(command, 255, "", "ssh: connect: no route to host")
        verb, name = operation.split()
        errors: list[str] = []
        with monkeypatch.context() as remote:
            remote.setenv("HOME", str(tmp_path / target))
            remote.setattr("sys.stdin", SimpleNamespace(buffer=kwargs["stdin"]))
            remote.setattr("sys.stderr", SimpleNamespace(write=errors.append, flush=int))
            remote.setattr(
                AdvisorServeOnly,
                "on",
                classmethod(lambda cls, root=None: target in state.advisors),
            )
            code = ForgeServe.serve(verb, [name])
        kwargs["stdin"].read()
        return subprocess.CompletedProcess(command, code, "", "".join(errors))

    monkeypatch.setattr(subprocess, "run", transport)
    return state


def nodes(*names: str) -> list[dict[str, str]]:
    return [{"node": name, "name": name} for name in names]


def test_an_advisor_machine_is_never_the_backup_node(fleet):
    fleet.nodes = nodes("a-advisor", "b-plain", "c-plain")
    fleet.advisors = {"a-advisor"}
    assert ForgeBackup.run() == 0
    assert ForgeBackup.status()["sent_to"] == ["b-plain"]
    assert not (fleet.homes / "c-plain").exists(), "one destination only"
    fleet.attempts.clear()
    assert ForgeBackup.run() == 0
    assert fleet.attempts == ["b-plain"], "it stays the same while it works"


def test_a_node_that_is_down_is_not_chosen_first_but_a_chosen_one_is_kept(fleet):
    fleet.nodes = nodes("a-down", "b-plain")
    fleet.down = {"a-down"}
    assert ForgeBackup.run() == 0
    assert ForgeBackup.status()["sent_to"] == ["b-plain"]
    fleet.down = {"b-plain"}
    fleet.attempts.clear()
    assert ForgeBackup.run() == 1
    assert fleet.attempts == ["b-plain"], "a chosen node that is down for a night stays chosen"


def test_a_chosen_node_that_became_an_advisor_machine_is_replaced(fleet, capsys):
    fleet.nodes = nodes("a-first", "b-plain")
    assert ForgeBackup.run() == 0
    fleet.advisors = {"a-first"}
    assert ForgeBackup.run() == 0
    assert ForgeBackup.status()["sent_to"] == ["b-plain"]
    assert "a-first" in capsys.readouterr().out
    assert ForgeBackup.configured_destination() == ("node", "b-plain")


def test_only_advisor_machines_leave_the_backup_here_and_nothing_is_chosen(fleet):
    fleet.nodes = nodes("a-advisor")
    fleet.advisors = {"a-advisor"}
    assert ForgeBackup.run() == 1
    assert ForgeBackup.status()["ok"] is False
    assert ForgeBackup.configured_destination() == ("", "")
