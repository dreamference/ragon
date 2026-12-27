"""One command restores the forge on any node that holds its nightly backup.

A role an earlier version stored, a lost primary and another machine's advertisement do not block a
restore the operator asked for. Nothing takes over by itself, and an old first node that still
answers stops the restore. systemd, docker and the network are stand-ins; the backup set, its
restore and the stored state are real.
"""

import json
import subprocess
import sys
from types import SimpleNamespace

import pytest
from test_forge import make_set, repositories  # noqa: F401  (a fixture)
from test_forge_service import finished_setup  # noqa: F401  (a fixture)

from dreamference.forge import ForgeBackup, ForgeContainer, ForgeRepositories, ForgeSettings
from dreamference.forge.forge_move import ForgeMove
from dreamference.forge.forge_service import ForgeService
from dreamference.node.node_browser import NodeBrowser
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_primary_only import NodePrimaryOnly

NAME = "forge-20151027-063000"
OLD = "old-first-node"


@pytest.fixture
def machine(monkeypatch):
    """A node whose systemd and container obey, with nobody else on the network."""
    seen = {"systemctl": [], "advertised": []}
    NodeIdentity.ensure()

    def systemctl(cls, *arguments):
        seen["systemctl"].append(arguments)
        return subprocess.CompletedProcess(arguments, 0, "", "")

    def nobody(address, timeout=None, **_):
        raise TimeoutError("no route")

    monkeypatch.setattr(ForgeService, "systemctl", classmethod(systemctl))
    monkeypatch.setattr(ForgeService, "install_units", classmethod(lambda cls: None))
    monkeypatch.setattr(
        ForgeService, "advertise", classmethod(lambda cls, role: seen["advertised"].append(role))
    )
    monkeypatch.setattr(ForgeContainer, "wait_until_answering", classmethod(lambda cls, s=0: True))
    monkeypatch.setattr(
        ForgeContainer,
        "forgejo",
        classmethod(lambda cls, argv, timeout=300: subprocess.CompletedProcess(argv, 0, "", "")),
    )
    monkeypatch.setattr(ForgeRepositories, "install_hooks", classmethod(lambda cls, **k: None))
    monkeypatch.setattr("socket.create_connection", nobody)
    return seen


@pytest.fixture
def person(monkeypatch, capsys):
    """Somebody at a terminal who answers yes; the questions are kept."""
    asked = []
    monkeypatch.setattr(sys, "stdin", SimpleNamespace(isatty=lambda: True))
    monkeypatch.setattr(sys.stdout, "isatty", lambda: True, raising=False)
    monkeypatch.setattr("builtins.input", lambda prompt="": asked.append(prompt) or "y")
    return asked


def hold_a_set(repositories, node=OLD):  # noqa: F811
    folder = ForgeBackup.received_dir() / NAME
    manifest = make_set(folder, repositories)
    (folder / "manifest.json").write_text(json.dumps({**manifest, "node": node}), encoding="utf-8")


def paired_with(monkeypatch, primary):
    monkeypatch.setattr(NodePrimaryOnly, "primary", classmethod(lambda cls: primary))


def test_a_former_mirror_restores_and_starts_again_on_request(
    machine,
    person,
    repositories,  # noqa: F811
    capsys,
):
    hold_a_set(repositories)
    ForgeSettings.update_state(role="mirror", record_node=OLD)
    assert ForgeMove.promote(None) == 0, capsys.readouterr().out
    assert ForgeSettings.role() == "record" and "record_node" not in ForgeSettings.state()
    assert machine["advertised"] == ["record"]
    assert ForgeService.primary_refusal() is None


def test_turning_the_forge_on_by_hand_starts_a_former_mirror(finished_setup, monkeypatch, capsys):  # noqa: F811
    monkeypatch.setattr(ForgeContainer, "fetch_refusal", classmethod(lambda cls: None))
    ForgeSettings.update_state(role="mirror", record_node=OLD, record_name="first")
    ForgeService.start_units()
    assert ForgeSettings.role() == "mirror" and finished_setup["hooks"] == [], "never by itself"
    assert ForgeService.on(show_password=False) == 0, capsys.readouterr().out
    assert ForgeSettings.role() == "record" and "record_node" not in ForgeSettings.state()
    assert finished_setup["advertised"][-1] == "record"


def test_turning_the_forge_on_is_refused_while_the_old_first_node_answers(
    finished_setup,  # noqa: F811
    monkeypatch,
    capsys,
):
    monkeypatch.setattr(ForgeContainer, "fetch_refusal", classmethod(lambda cls: None))
    monkeypatch.setattr(
        NodeBrowser,
        "browse_service",
        classmethod(
            lambda cls, kind, timeout=6: [{"node": OLD, "role": "record", "address": "192.0.2.7"}]
        ),
    )
    monkeypatch.setattr("socket.create_connection", lambda *a, **k: SimpleNamespace(close=int))
    ForgeSettings.update_state(role="mirror", record_node=OLD, record_name="first")
    assert ForgeService.on(show_password=False) == 1
    assert "first" in capsys.readouterr().out and ForgeSettings.role() == "mirror"
    assert finished_setup["hooks"] == []
