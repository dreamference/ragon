"""The fleet log is named by node id with only program names, and the gate stamps UTC with Z."""

import datetime
import re
import subprocess
from pathlib import Path

from dreamference.node.fleet_session import FleetSession
from dreamference.vllm_server.model_gate_service import ModelGateService


def test_fleet_log_path_uses_node_id_and_keeps_output_in_an_artefact(tmp_path: Path) -> None:
    session = FleetSession(
        "secret-host", "owner", tmp_path / "run", log_path=tmp_path / "x-pending.log"
    )
    result = subprocess.CompletedProcess(
        ["/usr/bin/ssh", "secret-host", "ls"], 0, "OUTPUT-TEXT", ""
    )
    result.elapsed_s = 1.25  # type: ignore[attr-defined]
    session._log(["/usr/bin/ssh", "secret-host", "ls"], result)
    session.name_log(f"{datetime.date.today().isoformat()}-node-abc")
    log = tmp_path / f"{datetime.date.today().isoformat()}-node-abc.log"
    assert session.log_path == log
    assert "secret-host" not in log.name
    text = log.read_text(encoding="utf-8")
    assert text == "ssh -> exit 0 in 1.2s\n" or text == "ssh -> exit 0 in 1.3s\n"
    assert "OUTPUT-TEXT" not in text and "secret-host" not in text
    assert "OUTPUT-TEXT" in log.with_suffix(".out").read_text(encoding="utf-8")
    assert not (tmp_path / "x-pending.log").exists()


def test_fleet_session_name_log_leaves_a_missing_or_unchanged_log_alone(tmp_path: Path) -> None:
    unlogged = FleetSession("secret-host", "owner", tmp_path / "run")
    unlogged.name_log("2026-01-01-node-abc")
    assert unlogged.log_path is None
    log = tmp_path / "same.log"
    log.write_text("kept\n", encoding="utf-8")
    session = FleetSession("secret-host", "owner", tmp_path / "run", log_path=log)
    session.name_log("same")
    assert session.log_path == log
    assert log.read_text(encoding="utf-8") == "kept\n"
    assert sorted(p.name for p in tmp_path.iterdir()) == ["same.log"]


def test_gate_log_timestamp_is_utc_with_z(capsys) -> None:
    ModelGateService.log("hello")
    line = capsys.readouterr().err
    assert re.match(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ model gate: hello\n", line)
