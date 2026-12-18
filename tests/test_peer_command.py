"""`peer` group: parser shape and every branch of PeerCommand.run."""

import argparse
import json
import sys
from types import ModuleType

import pytest

from dreamference.cli.peer_command import (
    INFO,
    JOB_LIST,
    NIGHT_STATUS,
    PEER_COMMAND,
    USAGE_EXIT,
    PeerCommand,
)


def _parser() -> argparse.ArgumentParser:
    top = argparse.ArgumentParser(prog="ragon-admin")
    subparsers = top.add_subparsers(dest="command")
    PeerCommand.add_parser(subparsers)
    return top


def test_parser_shares_the_group_name():
    assert PEER_COMMAND == "peer"
    args = _parser().parse_args(["peer", "info"])
    assert args.peer_command == INFO


def test_parser_requires_an_id_for_night_status():
    with pytest.raises(SystemExit):
        _parser().parse_args(["peer", "night-status"])
    args = _parser().parse_args(["peer", "night-status", "job-7"])
    assert args.peer_command == NIGHT_STATUS
    assert args.id == "job-7"


def test_parser_accepts_job_list_without_arguments():
    args = _parser().parse_args(["peer", "job-list"])
    assert args.peer_command == JOB_LIST


def test_night_status_delegates_to_the_remote_serve(monkeypatch, capsys):
    seen: list = []

    class NightShiftRemote:
        @classmethod
        def serve(cls, operation, arguments):
            seen.append((operation, arguments))
            return 3

    fake = ModuleType("dreamference.night_shift.night_shift_remote")
    fake.NightShiftRemote = NightShiftRemote
    monkeypatch.setitem(sys.modules, "dreamference.night_shift.night_shift_remote", fake)
    args = _parser().parse_args(["peer", "night-status", "job-7"])
    assert PeerCommand.run(args) == 3
    assert seen == [(NIGHT_STATUS, ["job-7"])]


def test_job_list_prints_one_json_line_per_row(monkeypatch, capsys):
    rows = [
        {"id": "job-1", "status": "done"},
        {"id": "job-2", "status": "running"},
    ]

    class NodeServe:
        @classmethod
        def job_rows(cls):
            return rows

    fake = ModuleType("dreamference.node.node_serve")
    fake.NodeServe = NodeServe
    monkeypatch.setitem(sys.modules, "dreamference.node.node_serve", fake)
    args = _parser().parse_args(["peer", "job-list"])
    assert PeerCommand.run(args) == 0
    out = capsys.readouterr().out.splitlines()
    assert out == [json.dumps(row) for row in rows]


def test_job_list_with_no_jobs_prints_nothing(monkeypatch, capsys):
    class NodeServe:
        @classmethod
        def job_rows(cls):
            return []

    fake = ModuleType("dreamference.node.node_serve")
    fake.NodeServe = NodeServe
    monkeypatch.setitem(sys.modules, "dreamference.node.node_serve", fake)
    args = _parser().parse_args(["peer", "job-list"])
    assert PeerCommand.run(args) == 0
    assert capsys.readouterr().out == ""


def test_unknown_subcommand_prints_usage(monkeypatch, capsys):
    args = argparse.Namespace(peer_command="frobnicate")
    assert PeerCommand.run(args) == USAGE_EXIT
    out = capsys.readouterr().out
    assert "usage: ragon-admin peer" in out


def test_missing_subcommand_prints_usage():
    # The parser sets peer_command to None when `peer` has no subcommand,
    # and run() falls through to the usage line.
    args = argparse.Namespace(peer_command=None)
    assert PeerCommand.run(args) == USAGE_EXIT


def test_info_prints_the_node_description(monkeypatch, capsys):
    info = {"node": "node-1", "name": "node-1", "model_port": 8000}

    class NodeServe:
        @classmethod
        def info(cls):
            return info

    fake = ModuleType("dreamference.node.node_serve")
    fake.NodeServe = NodeServe
    monkeypatch.setitem(sys.modules, "dreamference.node.node_serve", fake)
    args = _parser().parse_args(["peer", "info"])
    assert PeerCommand.run(args) == 0
    out = capsys.readouterr().out.splitlines()
    assert len(out) == 1
    assert json.loads(out[0]) == info
