"""Diffusion is neither started, downloaded nor shown until Labs enables it."""

import pytest

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.config.labs_registry import DIFFUSION_SIDECAR, LabsRegistry
from dreamference.hardware.model_matrix_registry import (
    DEFAULT_DIFFUSION_MODEL_ALIAS,
    DEFAULT_MODEL_ALIAS,
    ModelMatrixRegistry,
)
from dreamference.vllm_server import DiffusionServerManager, VLLMServerManager


def test_diffusion_models_are_not_offered_while_switched_off():
    assert ModelMatrixRegistry.diffusion_enabled() is False
    assert ModelMatrixRegistry.is_offered(DEFAULT_DIFFUSION_MODEL_ALIAS) is False
    assert ModelMatrixRegistry.is_offered(DEFAULT_MODEL_ALIAS) is True
    assert ModelMatrixRegistry.is_offered("someone/raw-hf-repo") is True  # downloadable by name


def test_the_cli_names_no_diffusion_anywhere(capsys):
    for argv in (
        ["--help"],
        ["server", "start", "--help"],
        ["server", "stop", "--help"],
        ["server", "remove", "--help"],
    ):
        with pytest.raises(SystemExit):
            DreamferenceCLIController.run_cli(argv)
        assert "diffusion" not in capsys.readouterr().out.lower(), argv
    with pytest.raises(SystemExit):
        DreamferenceCLIController.run_cli(["diffusion-model", "set", DEFAULT_DIFFUSION_MODEL_ALIAS])
    assert "invalid choice: 'diffusion-model'" in capsys.readouterr().err


def test_model_list_leaves_out_the_diffusion_model(capsys):
    with pytest.raises(SystemExit):
        DreamferenceCLIController.run_cli(["model", "list"])
    out = capsys.readouterr().out
    assert DEFAULT_MODEL_ALIAS in out and "a2d" not in out


def test_the_diffusion_model_is_never_downloaded(monkeypatch, capsys):
    from dreamference.hardware.model_downloader import ModelDownloader

    fetched = []
    monkeypatch.setattr(
        ModelDownloader,
        "download_model",
        classmethod(lambda cls, key, **_: fetched.append(key) or True),
    )
    ModelDownloader.download_all_models()
    assert fetched and DEFAULT_DIFFUSION_MODEL_ALIAS not in fetched
    with pytest.raises(SystemExit) as exit_info:
        DreamferenceCLIController.run_cli(
            ["model", "download", "--model", DEFAULT_DIFFUSION_MODEL_ALIAS]
        )
    assert exit_info.value.code == 1 and fetched.count(DEFAULT_DIFFUSION_MODEL_ALIAS) == 0


def test_server_start_honours_the_labs_switch_and_removes_the_sidecar_on_rollback(
    monkeypatch, tmp_path, capsys
):
    from dreamference.cli import dreamference_cli_controller as controller

    path = tmp_path / "config.toml"
    monkeypatch.setattr(ConfigPathResolver, "user_path", classmethod(lambda cls: path))
    removed, started = [], []

    class Monitor:
        server_ready = False

        def start(self):
            pass

        def stop(self):
            pass

    def refused(self, **_):
        raise SystemExit(1)

    monkeypatch.setattr(controller, "create_model_loading_monitor", lambda *a, **k: Monitor())
    monkeypatch.setattr(VLLMServerManager, "start_server", refused)
    monkeypatch.setattr(
        DiffusionServerManager,
        "remove_leftover",
        classmethod(lambda cls, port=8001: removed.append(port)),
    )
    monkeypatch.setattr(
        DiffusionServerManager, "start_server", lambda self, **k: started.append(k) or True
    )
    with pytest.raises(SystemExit):
        DreamferenceCLIController.run_cli(["server", "start"])
    assert removed == [8001] and started == []
    assert "diffusion" not in capsys.readouterr().out.lower()

    LabsRegistry.set_switch(DIFFUSION_SIDECAR, True, path)
    with pytest.raises(SystemExit):
        DreamferenceCLIController.run_cli(["server", "start", "--diffusion-port", "8013"])
    assert removed == [8001]
    assert len(started) == 1 and started[0]["port"] == 8013

    LabsRegistry.set_switch(DIFFUSION_SIDECAR, False, path)
    with pytest.raises(SystemExit):
        DreamferenceCLIController.run_cli(["server", "start", "--diffusion-port", "8013"])
    assert removed == [8001, 8013] and len(started) == 1


def test_server_stop_says_nothing_about_diffusion(monkeypatch, capsys):
    removed = []
    monkeypatch.setattr(VLLMServerManager, "stop_server", lambda self, port=8000: None)
    monkeypatch.setattr(
        DiffusionServerManager,
        "remove_leftover",
        classmethod(lambda cls, port=8001: removed.append(port)),
    )
    DreamferenceCLIController.run_cli(["server", "stop"])
    assert removed == [8001]
    assert "diffusion" not in capsys.readouterr().out.lower()


def test_the_switch_brings_it_all_back(monkeypatch, tmp_path, capsys):
    path = tmp_path / "config.toml"
    monkeypatch.setattr(ConfigPathResolver, "user_path", classmethod(lambda cls: path))
    LabsRegistry.set_switch(DIFFUSION_SIDECAR, True, path)
    assert ModelMatrixRegistry.is_offered(DEFAULT_DIFFUSION_MODEL_ALIAS)
    with pytest.raises(SystemExit):
        DreamferenceCLIController.run_cli(["server", "start", "--help"])
    assert "--no-diffusion" in capsys.readouterr().out
    with pytest.raises(SystemExit) as exit_info:
        DreamferenceCLIController.run_cli(["diffusion-model"])
    assert (
        exit_info.value.code == 1
        and "usage: ragon-admin diffusion-model" in capsys.readouterr().out
    )
