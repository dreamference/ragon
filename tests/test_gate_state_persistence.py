"""The Docker gate's state folder is read-only: what must survive a restart goes to a writable mount.

The pause registry (`paused.json`) and the last-attach table (`placement-last.json`) were written
into the `:ro` state folder, so inside the container every save failed and a restart lost them.
"""

import asyncio
import os

from dreamference.vllm_server import model_gate as mg
from dreamference.vllm_server import model_gate_cloud as mgc
from dreamference.vllm_server import model_gate_placement as mgp
from dreamference.vllm_server.model_gate_service import ModelGateService


def read_only_state(tmp_path):
    """A state folder that cannot be written, with the writable sub-mount the gate is given."""
    state = tmp_path / "state"
    (state / mgc.STORE_DIR).mkdir(parents=True)
    state.chmod(0o555)
    return state


def test_run_command_mounts_the_writable_store_even_with_cloud_off(tmp_path, monkeypatch):
    monkeypatch.setattr(mg, "GATE_DIR", tmp_path)
    command = mg.ModelGate.run_command(8000, "image")
    mount = f"{tmp_path / mgc.STORE_DIR}:{mg.CONTAINER_STATE_DIR}/{mgc.STORE_DIR}:rw"
    assert mount in command
    assert not any(mgc.SPOOL_DIR in part for part in command)


def test_last_attach_table_survives_a_restart_on_a_read_only_state_folder(tmp_path):
    state = read_only_state(tmp_path)
    try:
        mgp.GatePlacement(str(state)).remember_last("alice", "n2")
        assert mgp.GatePlacement(str(state)).last_table() == {"alice": "n2"}
    finally:
        state.chmod(0o755)


def test_pause_registry_is_saved_beside_the_cloud_store(tmp_path):
    state = read_only_state(tmp_path)
    try:
        service = ModelGateService(("127.0.0.1", 0), ("127.0.0.1", 1), str(state))
        from dreamference.vllm_server import model_gate_pause as pause

        registry = service.open_pause_registry(pause)
        registry.nodes["n2"] = {"since": 1.0, "reason": "x"}
        registry.save()
        assert registry.problem is None
        assert os.path.exists(state / mgc.STORE_DIR / pause.FILE_NAME)
        assert service.open_pause_registry(pause).nodes == registry.nodes
    finally:
        state.chmod(0o755)
        asyncio.set_event_loop(None)
