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
from dreamference.forge.forge_move import ForgeMove
from dreamference.forge.forge_serve import ForgeServe
from dreamference.forge.forge_service import ForgeService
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
