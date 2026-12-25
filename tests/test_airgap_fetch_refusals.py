"""An air-gapped node downloads nothing and its containers do not ask the model hub.

Bugs #2337 (the fetch steps of server start, node enable, host setup, init and forge on),
#2340 (deep model inspection), #2353 (the model containers' start arguments) and #2354 (the
speech container). Each refusal has the matching case without the air gap: the node downloads
what is missing there.
"""

from types import SimpleNamespace

import pytest

from dreamference.forge import forge_container
from dreamference.forge.forge_container import ForgeContainer
from dreamference.hardware.model_downloader import ModelDownloader
from dreamference.hardware.model_matrix_registry import (
    DEFAULT_MODEL_ALIAS,
    ModelMatrixRegistry,
)
from dreamference.node.node_advertiser import NodeAdvertiser
from dreamference.node.node_job import NodeJob
from dreamference.vllm_server import host_safety_setup
from dreamference.vllm_server.host_safety_setup import HostSafetySetup
from dreamference.vllm_server.vllm_server_manager import VLLMServerManager


@pytest.fixture(params=["on", "off"], ids=["airgapped", "open"])
def level(request, monkeypatch):
    """The node's air-gap level, as the one reader answers it."""
    monkeypatch.setattr(NodeJob, "node_airgap_level", classmethod(lambda cls: request.param))
    return request.param


def _fail(*args, **kwargs):
    raise AssertionError("the network was asked")


# -- #2337: the fetch steps ------------------------------------------------------------


def test_the_weights_are_downloaded_only_without_the_air_gap(level, monkeypatch, capsys):
    monkeypatch.setattr(ModelMatrixRegistry, "resolve_hf_repo", classmethod(lambda c, k: "o/m"))
    monkeypatch.setattr(ModelMatrixRegistry, "get_release_source", classmethod(lambda c, k: None))
    monkeypatch.setattr(
        ModelDownloader, "is_model_downloaded", classmethod(lambda c, k, r=None: False)
    )
    asked = []
    import huggingface_hub

    monkeypatch.setattr(huggingface_hub, "snapshot_download", lambda **kw: asked.append(kw))
    monkeypatch.setattr(ModelDownloader, "_get_cache_size", classmethod(lambda c, k: "1 GB"))
    result = ModelDownloader.download_model("m")
    if level == "on":
        assert result is False and asked == []
        assert "air-gapped" in capsys.readouterr().out
    else:
        assert result is True and len(asked) == 1


def test_server_start_downloads_missing_weights_only_without_the_air_gap(level, monkeypatch):
    from tests.test_ragon_serve_engine import _stub_start

    manager = VLLMServerManager()
    _stub_start(monkeypatch, manager, {})
    monkeypatch.setattr(NodeJob, "node_airgap_level", classmethod(lambda cls: level))
    downloads = []
    monkeypatch.setattr(
        "dreamference.hardware.download_model", lambda *a, **k: downloads.append(a) or True
    )
    monkeypatch.setattr(
        ModelDownloader, "is_model_downloaded", classmethod(lambda c, k, r=None: False)
    )
    try:
        manager.start_server(model=DEFAULT_MODEL_ALIAS, background=True, engine="ragon")
    except (RuntimeError, TypeError) as exc:  # the launch is stubbed; what counts is the download
        assert (level == "on") is ("air-gapped" in str(exc))
    assert bool(downloads) is (level == "off")


def test_an_image_is_pulled_only_without_the_air_gap(level, monkeypatch):
    from dreamference.vllm_server import vllm_server_manager as module

    runs = []
    manager = VLLMServerManager()
    monkeypatch.setattr(manager, "is_image_present", lambda image: bool(runs))
    monkeypatch.setattr(module.subprocess, "run", lambda argv, **kw: runs.append(argv))
    assert manager.ensure_docker_image("ghcr.io/o/i:1") is (level == "off")
    assert bool(runs) is (level == "off")


def test_node_enable_installs_avahi_only_without_the_air_gap(level, monkeypatch, capsys):
    monkeypatch.setattr(NodeAdvertiser, "avahi_installed", classmethod(lambda cls: False))
    monkeypatch.setattr(NodeAdvertiser, "node_platform", classmethod(lambda cls: "gb10"))
    installs = []

    def privileged(cls, command, why, yes=False):
        installs.append(command)
        return False

    monkeypatch.setattr(NodeAdvertiser, "run_privileged", classmethod(privileged))
    assert NodeAdvertiser.enable(yes=True) is False
    assert bool(installs) is (level == "off")
    if level == "on":
        assert "air-gapped" in capsys.readouterr().out


def test_host_setup_leaves_a_package_install_to_the_owner_when_airgapped(level, monkeypatch):
    monkeypatch.setattr(host_safety_setup.shutil, "which", lambda name: None)
    step = {
        "name": "install sysstat",
        "why": "history",
        "commands": [["apt-get", "install", "-y", "sysstat"], ["systemctl", "enable", "sysstat"]],
    }
    handled = HostSafetySetup._without_downloads(step)
    if level == "on":
        assert "commands" not in handled
        assert "air-gapped" in handled["manual"] and "sysstat" in handled["manual"]
    else:
        assert handled is step


def test_the_forge_image_is_pulled_only_without_the_air_gap(level, monkeypatch, capsys):
    calls = []

    def run(argv, timeout=None, **_):
        calls.append(argv[1:3])
        code = 1 if argv[1:3] == ["image", "inspect"] else 0
        return SimpleNamespace(returncode=code, stdout="", stderr="")

    monkeypatch.setattr(forge_container.subprocess, "run", run)
    assert ForgeContainer.ensure_image() is (level == "off")
    assert (["pull"] in [c[:1] for c in calls]) is (level == "off")
