"""Three stand-in nodes: a nightly backup on one of them, the first node lost, one restore (#4463).

`runs/4463.sh` runs this file. Each node has its own home folder; git, the backup set, the receiver
and the restore are real. systemd, docker and the network are stand-ins.
"""

import subprocess
from types import SimpleNamespace

import pytest
from test_forge_backup import _build_repositories, _fake_dump
from test_forge_restore import machine  # noqa: F401  (a fixture)

from dreamference.forge import ForgeBackup, ForgeContainer, ForgeSettings
from dreamference.forge.forge_command import ForgeCommand
from dreamference.forge.forge_move import ForgeMove
from dreamference.forge.forge_serve import ForgeServe
from dreamference.forge.forge_service import PRIMARY_ONLY, ForgeService
from dreamference.node.node_browser import NodeBrowser
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_primary_only import NodePrimaryOnly

PEERS = ("second", "third")


@pytest.fixture
def three(tmp_path, monkeypatch, machine):  # noqa: F811
    """The nodes `first`, `second` and `third`; `at` changes which one the code runs on."""
    ids = {}

    def at(name):
        monkeypatch.setenv("HOME", str(tmp_path / name))
        monkeypatch.setattr(
            NodePrimaryOnly,
            "primary",
            classmethod(lambda cls: None if name == "first" else ids["first"]),
        )

    for name in ("first", *PEERS):
        at(name)
        ids[name] = NodeIdentity.ensure()
    fleet = SimpleNamespace(at=at, ids=ids, up=True, seen=machine, root=tmp_path)
    peers = [{"node": name, "name": name} for name in PEERS]
    monkeypatch.setattr(NodePairing, "paired", classmethod(lambda cls: list(peers)))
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
        verb, name = operation.split()
        with monkeypatch.context() as remote:
            remote.setenv("HOME", str(tmp_path / target))
            remote.setattr("sys.stdin", SimpleNamespace(buffer=kwargs["stdin"]))
            code = ForgeServe.serve(verb, [name])
        return subprocess.CompletedProcess(command, code, "", "")

    def connect(address, timeout=None, **_):
        if fleet.up:
            return SimpleNamespace(close=int)
        raise TimeoutError("no route")

    monkeypatch.setattr(subprocess, "run", transport)
    monkeypatch.setattr("socket.create_connection", connect)
    announced = [{"node": ids["first"], "name": "first", "role": "record", "address": "192.0.2.7"}]
    monkeypatch.setattr(
        NodeBrowser, "browse_service", classmethod(lambda cls, kind, timeout=6: announced)
    )
    return fleet


def test_the_backup_of_the_first_node_is_restored_on_the_node_that_holds_it(
    three, monkeypatch, capsys
):
    three.at("first")
    ForgeSettings.update_state(role="record")
    repositories, sha = _build_repositories(three.root)
    monkeypatch.setattr(ForgeContainer, "forgejo", _fake_dump(repositories, True))
    assert ForgeBackup.run() == 0, capsys.readouterr().out
    assert ForgeBackup.status()["sent_to"] == ["second"], "one other node holds the backup"

    three.at("third")
    assert ForgeBackup.latest() is None, "no second copy"
    three.at("second")
    assert ForgeMove.promote(None, yes=True) == 1, "the first node still answers"
    assert "still answers" in capsys.readouterr().out and ForgeSettings.role() is None

    three.up = False
    for name in PEERS:
        three.at(name)
        assert ForgeService.tick() == 0
        assert ForgeSettings.role() is None, "nothing takes over by itself"
    assert three.seen["advertised"] == []
    assert ForgeMove.promote(None, yes=True) == 1, "the third node holds nothing to restore"

    three.at("second")
    assert ForgeMove.promote(None, yes=True) == 0, capsys.readouterr().out
    heads = ForgeBackup.repository_refs(ForgeSettings.data_dir() / "git" / "repositories")
    assert heads is not None and heads["owner/demo"]["refs/heads/main"] == sha
    assert ForgeSettings.role() == "record" and three.seen["advertised"] == ["record"]
    assert ForgeService.primary_refusal() is None, "it starts again after a reboot"
    three.at("first")
    assert (ForgeSettings.data_dir() / "git" / "repositories").is_dir(), "nothing was deleted"


# Copies from the other machine's home, as `scp -rp HOST.local:PATTERN FOLDER/` does.
SCP = """#!/bin/bash
[[ "$1" == -rp && "$2" == second.local:* ]] || exit 2
cp -rp "$FLEET"/second/${2#second.local:} "$3"
"""
# The only thing asked of the other machine is that it goes off.
SSH = """#!/bin/bash
[[ "$*" == "-t second.local sudo shutdown -h now" ]] && touch "$FLEET/second-is-off"
"""


@pytest.fixture
def moved(three, monkeypatch):
    """An updated fleet whose forge 0.9.12 had moved from `first` to `second`; both are on.

    Returns:
        tuple: The fleet, and the commit in the backup that `second` took last.
    """
    monkeypatch.setattr(ForgeService, "host_name", classmethod(lambda cls: "second"))
    here = {"node": three.ids["second"], "name": "second", "address": "192.0.2.8"}
    first = {"node": three.ids["first"], "name": "first", "address": "192.0.2.7"}
    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, timeout=6: [first, here]))
    monkeypatch.setattr(NodeBrowser, "browse_service", classmethod(lambda cls, kind, timeout=6: []))
    monkeypatch.setattr(NodePairing, "paired", classmethod(lambda cls: [here]))
    three.at("second")
    repositories, sha = _build_repositories(three.root)
    monkeypatch.setattr(ForgeContainer, "forgejo", _fake_dump(repositories, True))
    assert ForgeBackup.take() is not None
    ForgeSettings.update_state(
        role="record", became_record_at=1, previous_record=three.ids["first"]
    )
    three.at("first")
    ForgeSettings.update_state(role="mirror", record_node=three.ids["second"], record_name="second")
    for name, script in (("scp", SCP), ("ssh", SSH)):
        program = three.root / "programs" / name
        program.parent.mkdir(exist_ok=True)
        program.write_text(script, encoding="utf-8")
        program.chmod(0o755)
    monkeypatch.setenv("PATH", str(three.root / "programs"), prepend=":")
    monkeypatch.setenv("FLEET", str(three.root))
    return three, sha


def commands_in(said):
    """The commands a message names, each on an indented line of its own."""
    return [line.strip() for line in said.splitlines() if line.startswith("   ")]


def test_a_forge_that_0_9_12_moved_is_handed_over_by_the_commands_every_refusal_names(
    moved, capsys
):
    fleet, sha = moved
    said = {}
    fleet.at("second")
    ForgeService.rebind()
    said["the update on the node it was moved to"] = capsys.readouterr().out
    assert ForgeMove.promote(None, yes=True) == 1
    said["promote there"] = capsys.readouterr().out
    said["status there"] = "\n".join(ForgeCommand.header_lines({}, "record", False))
    fleet.at("first")
    assert ForgeService.on(show_password=False) == 1
    said["on, on the primary"] = capsys.readouterr().out
    assert ForgeMove.promote(None, yes=True) == 1
    said["promote on the primary"] = capsys.readouterr().out
    said["status on the primary"] = "\n".join(ForgeCommand.header_lines({}, "mirror", False))
    assert ForgeSettings.role() == "mirror", "both machines answer, so nothing was restored"

    named = {where: commands_in(text) for where, text in said.items()}
    commands = named["promote on the primary"]
    assert commands and named == dict.fromkeys(said, commands)
    for command in commands[:-1]:
        subprocess.run(["bash", "-c", command], check=True)
    fleet.up = not (fleet.root / "second-is-off").exists()
    assert commands[-1] == "ragon-admin forge promote"
    assert ForgeMove.promote(None, yes=True) == 0, capsys.readouterr().out
    assert ForgeSettings.role() == "record" and ForgeService.primary_refusal() is None
    heads = ForgeBackup.repository_refs(ForgeSettings.data_dir() / "git" / "repositories")
    assert heads is not None and heads["owner/demo"]["refs/heads/main"] == sha

    fleet.at("second")
    assert ForgeService.primary_refusal(), "it is no second forge when it is on again"
    assert ForgeBackup.latest() is not None, "nothing was deleted there"


def test_no_other_paired_machine_is_told_to_hand_its_forge_over(moved, capsys):
    fleet, _ = moved
    fleet.at("third")
    ForgeSettings.update_state(role="record")  # the forge of its own, from before it was paired
    ForgeService.rebind()
    assert "stopped" in capsys.readouterr().out
    assert ForgeCommand.header_lines({}, "record", False)[1:] == [f"💡 {PRIMARY_ONLY}"]
    # A former secondary has no word on the machine that it copied from.
    fleet.at("first")
    ForgeSettings.update_state(record_node=fleet.ids["third"])
    assert ForgeMove.promote(None, yes=True) == 1
    assert "holds no backup set" in capsys.readouterr().out
    assert ForgeCommand.header_lines({}, "mirror", False)[1:] == [f"💡 {PRIMARY_ONLY}"]
