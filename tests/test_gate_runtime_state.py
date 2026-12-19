"""The gate's own state files must land where the container can write (the gate root is `:ro`)."""

import json
import os
import sys

import pytest

from dreamference.vllm_server import model_gate
from dreamference.vllm_server import model_gate_placement as mgp
from dreamference.vllm_server.model_gate import ModelGate
from dreamference.vllm_server.model_gate_pause import PauseRegistry

posix = pytest.mark.skipif(sys.platform == "win32", reason="POSIX modes")


@posix
def test_run_command_mounts_a_writable_runtime_folder_without_cloud(tmp_path, monkeypatch):
    gate_dir = tmp_path / "model-gate"
    monkeypatch.setattr(model_gate, "GATE_DIR", gate_dir)
    cmd = ModelGate.run_command(8000, "lmsysorg/sglang@sha256:abc")
    assert f"{gate_dir}:/ragon-gate:ro" in cmd
    assert f"{gate_dir / 'runtime'}:/ragon-gate/runtime:rw" in cmd
    assert (os.stat(gate_dir / "runtime").st_mode & 0o777) == 0o700


def test_placement_last_table_is_written_in_the_runtime_folder(tmp_path):
    (tmp_path / "runtime").mkdir()
    placement = mgp.GatePlacement(str(tmp_path))
    placement.remember_last("alice", "P")
    written = tmp_path / "runtime" / mgp.LAST_FILE
    assert json.loads(written.read_text()) == {"alice": "P"}
    assert not (tmp_path / mgp.LAST_FILE).exists()
    assert mgp.GatePlacement(str(tmp_path)).last_table() == {"alice": "P"}


def test_pause_registry_is_kept_in_the_runtime_folder(tmp_path):
    (tmp_path / "runtime").mkdir()
    registry = PauseRegistry(str(tmp_path))
    assert registry.path == tmp_path / "runtime" / "paused.json"


def test_without_a_runtime_folder_the_state_folder_is_used(tmp_path):
    assert PauseRegistry(str(tmp_path)).path == tmp_path / "paused.json"
    placement = mgp.GatePlacement(str(tmp_path))
    placement.remember_last("alice", "P")
    assert (tmp_path / mgp.LAST_FILE).is_file()
