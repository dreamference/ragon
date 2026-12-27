"""The live sidecar gate's ragon-serve allowance check, run here without its containers."""

import types
from pathlib import Path

import sidecar_conformance_live as gate

from dreamference.config.airgapped_resolver import AirgappedResolver


def test_the_ragon_serve_allowance_check_runs_on_an_air_gapped_node(tmp_path, monkeypatch):
    """An air-gapped node, as a fresh one is: the check needs its own stand-in weights, not a download."""

    def no_symlink(*_args, **_kwargs):
        raise PermissionError("this runner cannot create symbolic links")

    monkeypatch.setattr(Path, "symlink_to", no_symlink)
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("XDG_CONFIG_HOME", str(tmp_path / ".config"))
    monkeypatch.setenv("DREAMFERENCE_RAGON_AIRGAPPED", "on")
    assert AirgappedResolver.node_is_airgapped()
    node = types.SimpleNamespace(home=tmp_path, forge_name="ragon-test-no-such-forge")
    gate.check_ragon_serve_allowance(node, forge_running=False)
