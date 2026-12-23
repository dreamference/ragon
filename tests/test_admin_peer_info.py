"""`peer.info`: the Admin action answers what the `info` verb answers, from the same function."""

import json

import pytest

from dreamference.admin.result_adapters import PEER_INFO_FIELDS, AdminResultAdapters
from dreamference.admin.runner import AdminRunner
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.node.node_serve import NodeServe

DESCRIPTION = {
    "node": "0b7c3a52-2a43-4f55-9f0c-6a1f6b1f2d10",
    "name": "node-a",
    "user": "someone",
    "version": "0.0.0",
    "linger": None,
    "model_port": 8000,
    "model_probe_leaf": "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n",
    "mem_available": None,
    "mem_total": None,
    "runner": None,
    "follows": None,
}


@pytest.fixture(autouse=True)
def _described(monkeypatch):
    monkeypatch.setattr(NodeServe, "info", classmethod(lambda cls: dict(DESCRIPTION)))


def test_the_runner_answers_with_the_info_verbs_fields():
    envelope = AdminRunner.run({"action": "peer.info", "inputs": {}}, platform="linux")

    assert envelope["ok"] is True
    assert envelope["fields"] == DESCRIPTION
    assert AdminResultAdapters.adapt("PeerInfo", envelope) == DESCRIPTION


def test_the_body_has_exactly_the_fields_info_returns(monkeypatch):
    monkeypatch.undo()
    monkeypatch.setattr(NodeServe, "linger", classmethod(lambda cls: None))

    assert tuple(NodeServe.info()) == PEER_INFO_FIELDS


def test_the_command_prints_the_same_description(capsys):
    args = DreamferenceCLIController.build_parser().parse_args(["peer", "info"])

    with pytest.raises(SystemExit) as stop:
        DreamferenceCLIController.run_cli(args=args)

    assert stop.value.code == 0
    assert json.loads(capsys.readouterr().out) == DESCRIPTION
