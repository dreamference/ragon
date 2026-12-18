"""Unit tests for `dreamference.cli.emergency_cmds` parser registration and CLI dispatch."""

import argparse
import io
import json
from pathlib import Path
from unittest.mock import MagicMock

import pytest

from dreamference.cli import emergency_cmds
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.cli.emergency_cmds import CODE_COMMAND, PAGE_COMMAND, EmergencyCommand
from dreamference.node.emergency import MESSAGES, VERBS


def _build_node_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="ragon-admin node")
    subparsers = parser.add_subparsers(dest="node_command", required=True)
    EmergencyCommand.add_parser(subparsers)
    return parser


def test_add_parser_registers_subcommands_and_verb_choices() -> None:
    parser = _build_node_parser()
    code_args = parser.parse_args([CODE_COMMAND])
    assert code_args.node_command == CODE_COMMAND

    for verb in VERBS:
        plain = parser.parse_args([PAGE_COMMAND, verb])
        assert plain.node_command == PAGE_COMMAND
        assert plain.emergency_verb == verb
        assert plain.json is False

        as_json = parser.parse_args([PAGE_COMMAND, verb, "--json"])
        assert as_json.emergency_verb == verb
        assert as_json.json is True

    for invalid_argv in ([PAGE_COMMAND], [PAGE_COMMAND, "unknown"], [CODE_COMMAND, "--json"]):
        with pytest.raises(SystemExit) as exc:
            parser.parse_args(invalid_argv)
        assert exc.value.code == 2


def test_handles_matches_only_emergency_subcommands() -> None:
    assert EmergencyCommand.handles(CODE_COMMAND) is True
    assert EmergencyCommand.handles(PAGE_COMMAND) is True
    assert EmergencyCommand.handles(None) is False
    assert EmergencyCommand.handles("status") is False


def test_run_emergency_code_mints_and_reports_permission_error(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    args = _build_node_parser().parse_args([CODE_COMMAND])
    backend = MagicMock()
    backend.mint.return_value = "12345678"
    monkeypatch.setattr(emergency_cmds, "Emergency", MagicMock(return_value=backend))

    assert EmergencyCommand.run(args) == 0
    out_lines = capsys.readouterr().out.strip().splitlines()
    assert out_lines == [MESSAGES["minted"], "12345678"]

    backend.mint.side_effect = PermissionError("root required")
    assert EmergencyCommand.run(args, backend) == 1
    assert capsys.readouterr().out.strip() == MESSAGES["needs_sudo"]


def test_run_status_skips_stdin_and_formats_json_or_summary(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    stdin_spy = MagicMock()
    monkeypatch.setattr(emergency_cmds.sys, "stdin", stdin_spy)
    backend = MagicMock()

    backend.answer.return_value = {"ok": True, "secondary": True}
    json_args = _build_node_parser().parse_args([PAGE_COMMAND, "status", "--json"])
    assert EmergencyCommand.run(json_args, backend) == 0
    assert json.loads(capsys.readouterr().out) == {"ok": True, "secondary": True}
    backend.answer.assert_called_once_with("status", "")
    stdin_spy.read.assert_not_called()

    backend.answer.return_value = {"ok": True, "summary": "Secondary node ready"}
    bare_args = argparse.Namespace(node_command=PAGE_COMMAND, emergency_verb="status")
    assert EmergencyCommand.run(bare_args, backend) == 0
    assert capsys.readouterr().out.strip() == "Secondary node ready"


def test_run_mutations_read_stdin_and_return_nonzero_on_errors(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    payload = json.dumps({"code": "12345678", "passphrase": "secret"})
    monkeypatch.setattr(emergency_cmds.sys, "stdin", io.StringIO(payload))
    backend = MagicMock()
    backend.answer.return_value = {"ok": False, "error": MESSAGES["bad_code"]}

    promote_args = _build_node_parser().parse_args([PAGE_COMMAND, "promote"])
    assert EmergencyCommand.run(promote_args, backend) == 1
    assert capsys.readouterr().out.strip() == MESSAGES["bad_code"]
    backend.answer.assert_called_once_with("promote", payload)

    monkeypatch.setattr(emergency_cmds.sys, "stdin", io.StringIO("{}"))
    backend.answer.return_value = {"ok": False, "detail": "unhandled"}
    restart_plain = _build_node_parser().parse_args([PAGE_COMMAND, "restart"])
    assert EmergencyCommand.run(restart_plain, backend) == 1
    assert json.loads(capsys.readouterr().out) == {"ok": False, "detail": "unhandled"}

    monkeypatch.setattr(emergency_cmds.sys, "stdin", io.StringIO("{}"))
    restart_json = _build_node_parser().parse_args([PAGE_COMMAND, "restart", "--json"])
    assert EmergencyCommand.run(restart_json, backend) == 1
    assert json.loads(capsys.readouterr().out) == {"ok": False, "detail": "unhandled"}


def test_cli_controller_dispatches_emergency_return_codes(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    backend = MagicMock()
    backend.mint.return_value = "87654321"
    backend.answer.return_value = {"ok": False, "error": "refused"}
    monkeypatch.setattr(emergency_cmds, "Emergency", MagicMock(return_value=backend))
    cfg = str(tmp_path / "config.toml")

    with pytest.raises(SystemExit) as ok_exit:
        DreamferenceCLIController.run_cli(["--config", cfg, "node", CODE_COMMAND])
    assert ok_exit.value.code == 0

    with pytest.raises(SystemExit) as err_exit:
        DreamferenceCLIController.run_cli(["--config", cfg, "node", PAGE_COMMAND, "status"])
    assert err_exit.value.code == 1
