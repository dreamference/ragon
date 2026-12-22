"""A launcher that cannot answer the model-sync probe is no native sync, never a crash."""

import subprocess

import pytest

from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry
from dreamference.node.node_model_sync import NodeModelSync
from dreamference.runner.codex_installer import CodexInstaller

KEY = next(iter(ModelMatrixRegistry.MATRIX))


@pytest.mark.parametrize("failure", [subprocess.TimeoutExpired("probe", 15), FileNotFoundError()])
def test_a_launcher_that_cannot_run_is_not_a_native_receiver(monkeypatch, failure):
    def broken(*_args, **_kwargs):
        raise failure

    monkeypatch.setattr(subprocess, "run", broken)
    assert NodeModelSync._supports_native("/launcher", KEY) is False


@pytest.mark.parametrize("failure", [subprocess.TimeoutExpired("probe", 15), FileNotFoundError()])
def test_the_receiver_refuses_so_the_sender_takes_the_old_transfer(monkeypatch, failure):
    def broken(*_args, **_kwargs):
        raise failure

    monkeypatch.setattr(
        CodexInstaller, "get_codex_executable", classmethod(lambda cls: "/launcher")
    )
    monkeypatch.setattr(subprocess, "run", broken)
    assert NodeModelSync.native_receive(KEY, True) == 2
