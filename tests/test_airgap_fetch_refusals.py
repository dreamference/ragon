"""An air-gapped node downloads nothing and its containers do not ask the model hub.

Bugs #2337 (the fetch steps of server start, node enable, host setup, init and forge on),
#2353 (the model containers' start arguments) and #2354 (the speech container). Each refusal has
the matching case without the air gap: the node downloads what is missing there. #2608 and #2609:
no fetch path goes round the refusal, and the command itself says what is missing. #2610: only a
whole checkpoint counts as cached. #2614: the speech container decides that at every boot. #2690:
SearXNG is not removed before what replaces it is known to be here.
"""

import argparse
import hashlib
import json
import os
import subprocess
import sys
from dataclasses import replace
from types import SimpleNamespace

import pytest
from conftest import (
    REAL_FORGE_SETUP,
    REAL_RELEASE_DOWNLOAD,
    REAL_SPEECH_FETCH,
    REAL_SPEECH_START,
)

from dreamference.admin.runner import AdminRunner
from dreamference.chat import searxng_sidecar, speech_sidecar
from dreamference.chat.searxng_sidecar import SearxngSidecar
from dreamference.chat.speech_sidecar import SpeechSidecar
from dreamference.forge import forge_container
from dreamference.forge.forge_container import ForgeContainer
from dreamference.forge.forge_service import ForgeService
from dreamference.forge.forge_settings import ForgeSettings
from dreamference.hardware.hardware_manager import HardwareManager
from dreamference.hardware.model_downloader import ModelDownloader
from dreamference.hardware.model_matrix_registry import (
    DEFAULT_DIFFUSION_MODEL_ALIAS,
    DEFAULT_MODEL_ALIAS,
    ModelMatrixRegistry,
)
from dreamference.hardware.release_asset_downloader import ReleaseAssetDownloader
from dreamference.node.node_advertiser import NodeAdvertiser
from dreamference.node.node_job import NodeJob
from dreamference.node.node_settings import NodeSettings
from dreamference.vllm_server import diffusion_server_manager as diffusion_module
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


@pytest.mark.parametrize("package", ["dreamference.hardware", "dreamference.config"])
def test_each_package_the_refusal_joins_loads_on_its_own(package):
    # `config` loads `hardware`: a refusal that loads `config` at the top of a file there is a cycle.
    done = subprocess.run(
        [sys.executable, "-c", f"import {package}"], capture_output=True, text=True, check=False
    )
    assert done.returncode == 0, done.stderr


def test_the_weights_are_downloaded_only_without_the_air_gap(level, monkeypatch):
    monkeypatch.setattr(ModelMatrixRegistry, "resolve_hf_repo", classmethod(lambda c, k: "o/m"))
    monkeypatch.setattr(ModelMatrixRegistry, "get_release_source", classmethod(lambda c, k: None))
    asked = []
    monkeypatch.setattr(
        ModelDownloader, "is_model_downloaded", classmethod(lambda c, k, r=None: bool(asked))
    )
    import huggingface_hub

    monkeypatch.setattr(huggingface_hub, "snapshot_download", lambda **kw: asked.append(kw))
    monkeypatch.setattr(ModelDownloader, "_get_cache_size", classmethod(lambda c, k: "1 GB"))
    if level == "on":
        with pytest.raises(
            RuntimeError, match="does not download what is missing, the weights of 'm'"
        ):
            ModelDownloader.download_model("m")
        assert asked == []
    else:
        assert ModelDownloader.download_model("m") is True and len(asked) == 1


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
        ModelDownloader,
        "is_model_complete",
        classmethod(lambda c, k, r=None, tokenizer=True: False),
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
    if level == "on":
        with pytest.raises(
            RuntimeError,
            match=r"does not download what is missing, the Docker image 'ghcr\.io/o/i:1'",
        ):
            manager.ensure_docker_image("ghcr.io/o/i:1")
        assert runs == []
    else:
        assert manager.ensure_docker_image("ghcr.io/o/i:1") is True
        assert runs == [["docker", "pull", "ghcr.io/o/i:1"]]


def test_the_default_image_is_built_only_without_the_air_gap(level, monkeypatch):
    from dreamference.vllm_server import vllm_server_manager as module

    runs = []

    def run(argv, **_):
        runs.append(argv)
        return SimpleNamespace(returncode=0, stdout="", stderr="")

    manager = VLLMServerManager()
    monkeypatch.setattr(manager, "is_image_present", lambda image: bool(runs))
    monkeypatch.setattr(module.subprocess, "run", run)
    monkeypatch.setattr(module.Path, "is_file", lambda self: True)
    if level == "on":
        with pytest.raises(RuntimeError, match="air-gapped"):
            manager.ensure_docker_image(module.DEFAULT_VLLM_IMAGE)
        assert runs == []
    else:
        assert manager.ensure_docker_image(module.DEFAULT_VLLM_IMAGE) is True
        assert [argv[:2] for argv in runs] == [["docker", "build"]]


def test_node_enable_installs_avahi_only_without_the_air_gap(level, monkeypatch):
    monkeypatch.setattr(NodeAdvertiser, "avahi_installed", classmethod(lambda cls: False))
    monkeypatch.setattr(NodeAdvertiser, "node_platform", classmethod(lambda cls: "gb10"))
    installs = []

    def privileged(cls, command, why, yes=False):
        installs.append(command)
        return False

    monkeypatch.setattr(NodeAdvertiser, "run_privileged", classmethod(privileged))
    if level == "on":
        with pytest.raises(RuntimeError, match="does not download what is missing, Avahi"):
            NodeAdvertiser.enable(yes=True)
        assert installs == []
    else:
        assert NodeAdvertiser.enable(yes=True) is False and installs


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


# -- #2608: the paths that went round the refusal ----------------------------------------


@pytest.fixture
def release_model(monkeypatch, tmp_path):
    """A model published as release assets, its cache folder and the fetches asked for."""
    content = b"weights"
    pin = {"sha256": hashlib.sha256(content).hexdigest(), "asset": "a", "size": len(content)}
    source = {"revision": "r1", "tag": "t", "repo": "o/r", "files": {"model.safetensors": pin}}
    folder = tmp_path / "models--o--m"
    fetched = []

    def fetch(cls, pin, blob):
        fetched.append(blob.name)
        blob.write_bytes(content)
        return True

    monkeypatch.setattr(ModelMatrixRegistry, "resolve_hf_repo", classmethod(lambda c, k: "o/m"))
    monkeypatch.setattr(ModelMatrixRegistry, "get_release_source", classmethod(lambda c, k: source))
    monkeypatch.setattr(ReleaseAssetDownloader, "folder", classmethod(lambda c, repo: folder))
    monkeypatch.setattr(ReleaseAssetDownloader, "download", REAL_RELEASE_DOWNLOAD)
    monkeypatch.setattr(ReleaseAssetDownloader, "_fetch", classmethod(fetch))
    return SimpleNamespace(folder=folder, fetched=fetched, blob=pin["sha256"], content=content)


def test_release_assets_are_fetched_only_without_the_air_gap(level, release_model):
    if level == "on":
        with pytest.raises(
            RuntimeError, match="does not download what is missing, the weights of 'm'"
        ):
            ReleaseAssetDownloader.download("m")
        assert release_model.fetched == [] and not release_model.folder.exists()
    else:
        assert ReleaseAssetDownloader.download("m") is True
        assert release_model.fetched == [release_model.blob]


def test_release_assets_already_here_are_linked_behind_the_air_gap(level, release_model):
    blob = release_model.folder / "blobs" / release_model.blob
    blob.parent.mkdir(parents=True)
    blob.write_bytes(release_model.content)
    assert ReleaseAssetDownloader.download("m") is True
    assert release_model.fetched == []
    assert (release_model.folder / "snapshots" / "r1" / "model.safetensors").exists()


# What Docker says of a diffusion sidecar whose service has its port.
SIDECAR_SAYS = {"inspect": "running 0\n", "logs": "[diffusion] serving m on :8001\n"}


@pytest.mark.parametrize("missing", ["image", "weights"])
def test_the_diffusion_sidecar_starts_nothing_that_would_fetch(level, missing, monkeypatch):
    runs = []

    def run(argv, **_):
        runs.append(argv)
        absent = missing == "image" and argv[1:3] == ["image", "inspect"]
        return SimpleNamespace(
            returncode=int(absent), stdout=SIDECAR_SAYS.get(argv[1], ""), stderr=""
        )

    monkeypatch.setattr(diffusion_module.subprocess, "run", run)
    monkeypatch.setattr(
        ModelDownloader,
        "is_model_complete",
        classmethod(lambda c, k, r=None, tokenizer=True: missing == "image"),
    )
    start = diffusion_module.DiffusionServerManager().start_server
    if level == "on":
        with pytest.raises(RuntimeError, match="air-gapped, so"):
            start(DEFAULT_DIFFUSION_MODEL_ALIAS, DEFAULT_MODEL_ALIAS)
        assert {argv[2] for argv in runs} == {"inspect"}  # it only looked
    else:
        # Only a missing image keeps it from starting here (it is fetched after the main model).
        assert start(DEFAULT_DIFFUSION_MODEL_ALIAS, DEFAULT_MODEL_ALIAS) is (missing != "image")
        ran = ["rm", "image"] if missing == "image" else ["rm", "image", "run"]
        assert [argv[1] for argv in runs if argv[1] not in SIDECAR_SAYS] == ran


@pytest.mark.parametrize("missing", ["image", "weights"])
@pytest.mark.parametrize(
    ("made_in", "goes"),
    [
        ("ghcr.io/dreamference/ragon-serve@sha256:" + "0" * 64, True),  # an older release's pin
        ("ghcr.io/dreamference/ragon-serve-hip@sha256:" + "0" * 64, True),
        ("lmsysorg/sglang@sha256:" + "0" * 64, False),  # an older pin that has torch
        (None, False),  # no sidecar there
    ],
)
def test_a_refused_diffusion_sidecar_leaves_no_old_one_that_can_never_load(
    missing, made_in, goes, monkeypatch
):
    monkeypatch.setattr(NodeJob, "node_airgap_level", classmethod(lambda cls: "on"))
    runs = []

    def run(argv, **_):
        runs.append(argv)
        absent = missing == "image" and argv[1:3] == ["image", "inspect"]
        there = made_in if argv[1:3] == ["container", "inspect"] else ""
        return SimpleNamespace(
            returncode=int(absent or there is None), stdout=f"{there or ''}\n", stderr=""
        )

    monkeypatch.setattr(diffusion_module.subprocess, "run", run)
    monkeypatch.setattr(
        ModelDownloader,
        "is_model_complete",
        classmethod(lambda c, k, r=None, tokenizer=True: missing == "image"),
    )
    manager = diffusion_module.DiffusionServerManager()
    named = "lmsysorg/sglang@sha256:" if missing == "image" else "the weights of"
    with pytest.raises(RuntimeError, match=named):
        manager.start_server(DEFAULT_DIFFUSION_MODEL_ALIAS, DEFAULT_MODEL_ALIAS, port=8011)
    changed = [argv for argv in runs if argv[2] != "inspect"]
    assert changed == ([["docker", "rm", "-f", "dreamference-diffusion-8011"]] if goes else [])


def test_a_diffusion_sidecar_with_everything_here_starts_and_never_pulls(level, monkeypatch):
    runs = []

    def run(argv, **_):
        runs.append(argv)
        return SimpleNamespace(returncode=0, stdout=SIDECAR_SAYS.get(argv[1], ""), stderr="")

    monkeypatch.setattr(diffusion_module.subprocess, "run", run)
    monkeypatch.setattr(
        ModelDownloader, "is_model_complete", classmethod(lambda c, k, r=None, tokenizer=True: True)
    )
    manager = diffusion_module.DiffusionServerManager()
    assert manager.start_server(DEFAULT_DIFFUSION_MODEL_ALIAS, DEFAULT_MODEL_ALIAS) is True
    (launch,) = [argv for argv in runs if argv[:2] == ["docker", "run"]]
    assert "--pull=never" in launch


# -- #2609: the command says what is missing ---------------------------------------------


def _refuse(*args, **kwargs):
    """What a fetch step does behind the air gap, through the one place that words it."""
    from dreamference.config import airgapped_resolver as gap

    refusal = gap.AirgappedResolver.refuse_fetch("the thing", "bring the thing.")
    raise getattr(gap, "AirgapRefusalError", RuntimeError)(refusal)


SENTENCE = (
    "This node is air-gapped, so it does not download what is missing, the thing: bring the thing."
)


def test_the_drafter_is_not_asked_for_after_the_weights_were_refused(level, monkeypatch):
    companions = []
    monkeypatch.setattr(
        ModelDownloader,
        "download_model",
        classmethod(lambda cls, *a, **k: _refuse() if level == "on" else True),
    )
    monkeypatch.setattr(
        ModelDownloader,
        "download_companions",
        classmethod(lambda cls, *a, **k: companions.append(a) or True),
    )
    if level == "on":
        with pytest.raises(RuntimeError, match="air-gapped"):
            ModelDownloader.download_with_drafter("m")
        assert companions == []
    else:
        assert ModelDownloader.download_with_drafter("m") is True and companions


def test_server_start_refused_by_the_air_gap_never_changes_the_engine(level, monkeypatch):
    from tests.test_cli_controller_server_start import C, _Monitor, _start

    handed = []
    monkeypatch.setattr(C, "_may_fall_back", classmethod(lambda cls, *a, **k: True))
    monkeypatch.setattr(
        C, "_fall_back_to_sglang", classmethod(lambda cls, *a, **k: handed.append(a))
    )

    def start_server(self, **kwargs):
        if level == "on":
            _refuse()
        raise RuntimeError("no docker")

    ended = []
    run_cli = C.run_cli

    def run(argv):
        try:
            run_cli(argv)
        except SystemExit as stop:
            ended.append(stop.code)
            raise

    monkeypatch.setattr(C, "run_cli", run)
    _start(monkeypatch, _Monitor(), start_server=start_server)
    if level == "on":
        assert ended == [SENTENCE] and handed == []
    else:
        assert len(handed) == 1


@pytest.mark.parametrize("everything", [False, True], ids=["one", "all"])
def test_model_download_ends_with_the_sentence(level, everything, monkeypatch):
    from dreamference.cli import dreamference_cli_controller as ctl

    step = _refuse if level == "on" else lambda *a, **k: True
    monkeypatch.setattr(ctl, "download_model_with_drafter", step)
    # It answers for each model, not with one word.
    every = _refuse if level == "on" else lambda *a, **k: {DEFAULT_MODEL_ALIAS: True}
    monkeypatch.setattr(ctl, "download_all_models", every)
    args = argparse.Namespace(model=DEFAULT_MODEL_ALIAS, all=everything, tensorize=False)
    config = SimpleNamespace(model=DEFAULT_MODEL_ALIAS, draft_model=None, hf_token=None)
    with pytest.raises(SystemExit) as ended:
        ctl.DreamferenceCLIController._handle_model_download(args, config)
    assert ended.value.code == (SENTENCE if level == "on" else 0)


@pytest.mark.parametrize("step", ["model_download", "server_start"])
def test_init_names_what_is_missing(level, step, monkeypatch, tmp_path):
    from dreamference.cli import first_run as module

    def run(argv, stdout=None, **_):
        stdout.write(f"❌ {SENTENCE}\n" if level == "on" else "connection reset\n")
        stdout.flush()
        return SimpleNamespace(returncode=1)

    monkeypatch.setattr(module.subprocess, "run", run)
    monkeypatch.setattr(module.FirstRun, "serves_here", classmethod(lambda cls, config: True))
    monkeypatch.setattr(
        "dreamference.hardware.AdapterVerifier.served_id", classmethod(lambda cls, host: None)
    )
    log = tmp_path / "log"
    log.write_text("This node is air-gapped, so it does not download an older run's file: x.\n")
    config = SimpleNamespace(vllm_host="http://localhost:8000", model="m", hf_token=None)
    done, text = getattr(module.FirstRun, step)(log, config, None, [])
    assert done is False
    if level == "on":
        assert text == SENTENCE
    else:
        assert text in ("the download failed", "the model server did not start")


def test_node_enable_exits_with_the_sentence(level, monkeypatch):
    from dreamference.cli import dreamference_cli_controller as ctl

    enable = _refuse if level == "on" else lambda **k: False
    monkeypatch.setattr(NodeAdvertiser, "enable", enable)
    with pytest.raises(SystemExit) as ended:
        ctl.DreamferenceCLIController.run_cli(["node", "enable", "--yes"])
    assert ended.value.code == (SENTENCE if level == "on" else 1)


APT_STEP = {
    "name": "install sysstat",
    "why": "history",
    "commands": [["apt-get", "install", "-y", "sysstat"], ["systemctl", "enable", "sysstat"]],
}


def test_the_admin_host_checks_offer_no_package_install_when_airgapped(level, monkeypatch):
    monkeypatch.setattr(host_safety_setup.shutil, "which", lambda name: None)
    item = HostSafetySetup._format_check(("sysstat", "Sysstat", "warning", APT_STEP, "ok"), {})
    fix = item["fix"]
    assert bool(fix["commands"]) is (level == "off")
    assert ("does not download what is missing, the package sysstat" in fix["manual"]) is (
        level == "on"
    )


def test_the_host_setup_summary_names_what_is_missing(level, monkeypatch):
    monkeypatch.setattr(host_safety_setup.shutil, "which", lambda name: None)
    step = HostSafetySetup._without_downloads(APT_STEP)
    outcome = {"ok": False, "steps": [HostSafetySetup._apply_admin_step(step, {}, "helper")]}
    monkeypatch.setattr(HostSafetySetup, "setup_admin", classmethod(lambda cls: outcome))
    from dreamference.admin.runner import AdminRunner

    summary = AdminRunner.host_setup({})["summary"]
    assert ("does not download what is missing, the package sysstat" in summary) is (level == "on")


def test_forge_on_refused_by_the_air_gap_is_not_switched_on(level, monkeypatch):
    calls, switched = [], []

    def run(argv, timeout=None, **_):
        calls.append(argv[1])
        return SimpleNamespace(returncode=1, stdout="", stderr="no route")

    monkeypatch.setattr(forge_container.subprocess, "run", run)
    monkeypatch.setattr(ForgeSettings, "set_enabled", classmethod(lambda c, v: switched.append(v)))
    monkeypatch.setattr(ForgeSettings, "enabled", classmethod(lambda c: True))
    monkeypatch.setattr(ForgeService, "setup", classmethod(REAL_FORGE_SETUP.__func__))
    assert ForgeService.on() == 1
    if level == "on":
        assert switched == [] and "pull" not in calls
        assert "does not download what is missing, the forge's image" in ForgeService.last_failure
        # Admin's `forge.on` says the same sentence, not only that Forge did not start.
        answer = AdminRunner.forge_on({})
        assert answer["ok"] is False and "does not download what is missing" in answer["summary"]
    else:
        assert switched == [True] and "pull" in calls
        assert "air-gapped" not in ForgeService.last_failure


# -- #2610: only a whole checkpoint counts as cached ----------------------------------

VLLM_MODEL = "qwen3.8-flash-next-nvfp4-mtp"
WHOLE = {"config.json": "{}", "tokenizer.json": "{}", "model.safetensors": "w"}


def _cached(hub, repo, files, revision="r1", ref=True):
    """Lays a checkpoint in a Hugging Face cache; a file given as None is a link to nothing."""
    folder = hub / f"models--{repo.replace('/', '--')}"
    snapshot = folder / "snapshots" / revision
    snapshot.mkdir(parents=True, exist_ok=True)
    (folder / "blobs").mkdir(exist_ok=True)
    for name, text in files.items():
        if text is None:
            (snapshot / name).symlink_to(folder / "blobs" / "gone")
        else:
            (snapshot / name).write_text(text, encoding="utf-8")
    if ref:
        (folder / "refs").mkdir(exist_ok=True)
        (folder / "refs" / "main").write_text(revision, encoding="utf-8")
    return folder


def _without(*names, **changed):
    kept = {name: text for name, text in WHOLE.items() if name not in names}
    return kept | changed.get("files", {})


BROKEN = {
    "no config": _without("config.json"),
    "no tokenizer": _without("tokenizer.json"),
    "no weights": _without("model.safetensors"),
    "empty weights": _without(files={"model.safetensors": ""}),
    "a link to nothing": _without(files={"model.safetensors": None}),
    "a part missing": _without(
        "model.safetensors", files={"model-00001-of-00002.safetensors": "w"}
    ),
    "a part of the index missing": _without(
        files={"model.safetensors.index.json": '{"weight_map": {"a": "b.safetensors"}}'}
    ),
    "no code of its own": _without(
        files={"config.json": '{"auto_map": {"AutoModel": "modeling_x.Model"}}'}
    ),
}


@pytest.fixture
def hub(tmp_path_factory, monkeypatch):
    cache = tmp_path_factory.mktemp("hub")
    monkeypatch.setenv("HF_HUB_CACHE", str(cache))
    return cache


def _vllm_command(monkeypatch, speculative=None):
    manager = VLLMServerManager()
    monkeypatch.setattr(manager, "is_docker_available", lambda: True)
    monkeypatch.setattr(manager, "image_has_tensorizer", lambda image: False)
    monkeypatch.setattr(manager, "detect_image_vllm_version", lambda image: (0, 12))
    monkeypatch.setattr(manager, "_docker_run_prefix", lambda *a, **k: ["docker", "run"])
    if speculative:
        monkeypatch.setattr(manager, "resolve_speculative_config", lambda *a, **k: speculative)
    return manager.build_launch_command(model=VLLM_MODEL, engine="vllm", gate=False)


def _vllm_checkpoint():
    recipe = ModelMatrixRegistry.get_launch_overrides(VLLM_MODEL, "vllm")
    return ModelMatrixRegistry.resolve_hf_repo(VLLM_MODEL), recipe["revision"]


def test_a_whole_checkpoint_makes_the_vllm_container_offline(level, hub, monkeypatch):
    # A download by commit writes no refs/main; the container is told the same commit.
    repo, revision = _vllm_checkpoint()
    _cached(hub, repo, WHOLE, revision, ref=False)
    assert "HF_HUB_OFFLINE=1" in _vllm_command(monkeypatch)


@pytest.mark.parametrize("files", BROKEN.values(), ids=BROKEN)
def test_a_broken_checkpoint_leaves_the_vllm_container_online(level, files, hub, monkeypatch):
    repo, revision = _vllm_checkpoint()
    _cached(hub, repo, files, revision)
    assert "HF_HUB_OFFLINE=1" not in _vllm_command(monkeypatch)


def test_complete_pinned_snapshot_ignores_unrelated_partial_blob(hub, monkeypatch):
    repo, revision = _vllm_checkpoint()
    first = "model-00001-of-00002.safetensors"
    second = "model-00002-of-00002.safetensors"
    files = _without("model.safetensors", files={first: "w", second: "w"})
    folder = _cached(hub, repo, files, revision, ref=False)
    (folder / "blobs" / "other-revision.incomplete").write_text("partial", encoding="utf-8")
    assert "HF_HUB_OFFLINE=1" in _vllm_command(monkeypatch)
    assert ModelDownloader.is_model_downloaded(VLLM_MODEL, revision)

    (folder / "snapshots" / revision / second).unlink()
    assert "HF_HUB_OFFLINE=1" not in _vllm_command(monkeypatch)
    assert not ModelDownloader.is_model_downloaded(VLLM_MODEL, revision)


def test_another_commit_or_a_half_blob_leaves_the_vllm_container_online(hub, monkeypatch):
    repo, revision = _vllm_checkpoint()
    folder = _cached(hub, repo, WHOLE, "another")
    assert "HF_HUB_OFFLINE=1" not in _vllm_command(monkeypatch)
    _cached(hub, repo, _without("model.safetensors"), revision)
    (folder / "snapshots" / revision / "model.safetensors").symlink_to(folder / "blobs" / "abc")
    (folder / "blobs" / "abc.1f.incomplete").write_text("w", encoding="utf-8")
    assert "HF_HUB_OFFLINE=1" not in _vllm_command(monkeypatch)
    (folder / "blobs" / "abc").write_text("w", encoding="utf-8")
    assert "HF_HUB_OFFLINE=1" in _vllm_command(monkeypatch)


def test_the_drafter_must_be_whole_at_the_commit_it_is_launched_at(hub, monkeypatch):
    repo, revision = _vllm_checkpoint()
    _cached(hub, repo, WHOLE, revision)
    drafter = {
        "method": "dflash",
        "model": "o/draft",
        "revision": "d1",
        "num_speculative_tokens": 2,
    }
    assert "HF_HUB_OFFLINE=1" not in _vllm_command(monkeypatch, drafter)
    # Drafters carry no tokenizer: the target's is used.
    files = {"config.json": "{}", "model.safetensors": "w"}
    _cached(hub, "o/draft", files, "d0")
    assert "HF_HUB_OFFLINE=1" not in _vllm_command(monkeypatch, drafter)
    _cached(hub, "o/draft", files, "d1", ref=False)
    assert "HF_HUB_OFFLINE=1" in _vllm_command(monkeypatch, drafter)
    # Without a commit it is launched at the branch, which is what `refs/main` names.
    unpinned = drafter | {"revision": None}
    assert "HF_HUB_OFFLINE=1" in _vllm_command(monkeypatch, unpinned)
    _cached(hub, "o/draft", {"config.json": "{}"}, "d2")
    assert "HF_HUB_OFFLINE=1" not in _vllm_command(monkeypatch, unpinned)


def _diffusion_command():
    return diffusion_module.DiffusionServerManager().build_launch_command(
        DEFAULT_DIFFUSION_MODEL_ALIAS, DEFAULT_MODEL_ALIAS, port=8001
    )


def test_the_diffusion_container_is_offline_only_with_a_whole_checkpoint(hub):
    # The container names no commit, so the library resolves refs/main.
    repo = ModelMatrixRegistry.resolve_hf_repo(DEFAULT_DIFFUSION_MODEL_ALIAS)
    _cached(hub, repo, WHOLE, ref=False)
    assert "HF_HUB_OFFLINE=1" not in _diffusion_command()
    folder = _cached(hub, repo, WHOLE)
    assert "HF_HUB_OFFLINE=1" in _diffusion_command()
    (folder / "refs" / "main").write_text("r2", encoding="utf-8")
    assert "HF_HUB_OFFLINE=1" not in _diffusion_command()


@pytest.mark.parametrize("files", BROKEN.values(), ids=BROKEN)
def test_a_broken_diffusion_checkpoint_is_refused_only_behind_the_air_gap(
    level, files, hub, monkeypatch
):
    runs = []

    def run(argv, **_):
        runs.append(argv[1])
        return SimpleNamespace(returncode=0, stdout=SIDECAR_SAYS.get(argv[1], ""), stderr="")

    monkeypatch.setattr(diffusion_module.subprocess, "run", run)
    _cached(hub, ModelMatrixRegistry.resolve_hf_repo(DEFAULT_DIFFUSION_MODEL_ALIAS), files)
    start = diffusion_module.DiffusionServerManager().start_server
    if level == "on":
        with pytest.raises(RuntimeError, match="air-gapped, so"):
            start(DEFAULT_DIFFUSION_MODEL_ALIAS, DEFAULT_MODEL_ALIAS)
        assert "run" not in runs
        assert "rm" not in runs
    else:
        assert start(DEFAULT_DIFFUSION_MODEL_ALIAS, DEFAULT_MODEL_ALIAS) is True
        assert runs.count("run") == 1


@pytest.mark.parametrize("case", ["whole", "broken", "no drafter"])
def test_server_start_refuses_a_broken_checkpoint_only_behind_the_air_gap(
    level, case, hub, monkeypatch
):
    from tests.test_ragon_serve_engine import _stub_start

    manager = VLLMServerManager()
    _stub_start(monkeypatch, manager, {})
    # The stand-in machine has too little free memory for this model.
    machine = replace(HardwareManager.detect_gb10_hardware(), available_memory_gb=120.0)
    monkeypatch.setattr(HardwareManager, "detect_gb10_hardware", classmethod(lambda cls: machine))
    monkeypatch.setattr(NodeJob, "node_airgap_level", classmethod(lambda cls: level))
    downloads = []
    monkeypatch.setattr(
        "dreamference.hardware.download_model", lambda *a, **k: downloads.append(a) or True
    )
    repo, revision = _vllm_checkpoint()
    _cached(hub, repo, BROKEN["no config"] if case == "broken" else WHOLE, revision)
    if case != "no drafter":
        _cached(hub, "o/draft", {"config.json": "{}", "model.safetensors": "w"})
    refused = level == "on" and case != "whole"
    try:
        manager.start_server(
            model=VLLM_MODEL, background=True, engine="vllm", draft_model="o/draft"
        )
    except (RuntimeError, TypeError) as exc:  # the launch itself is stubbed
        assert ("air-gapped, so" in str(exc)) is refused
        if refused:
            assert ("o/draft" in str(exc)) is (case == "no drafter")
    assert bool(downloads) is not refused


# -- #2614: the speech container decides at every boot, and starts nothing it cannot run ----

SPEECH_IMAGE_COMMAND = ["uvicorn", "--factory", "speaches.main:create_app"]
SPEECH_FILES = {
    "README.md": "---\nlicense: mit\n---\n",
    "config.json": "{}",
    "tokenizer.json": "{}",
    "vocabulary.txt": "a\n",
    "model.bin": "weights",
}
SPEECH_BROKEN = {
    "no weights": {k: v for k, v in SPEECH_FILES.items() if k != "model.bin"},
    "empty weights": {**SPEECH_FILES, "model.bin": ""},
    "a link to nothing": {**SPEECH_FILES, "model.bin": None},
    "no tokenizer": {k: v for k, v in SPEECH_FILES.items() if k != "tokenizer.json"},
    "half a tokenizer": {**SPEECH_FILES, "tokenizer.json": "{"},
    "no vocabulary": {k: v for k, v in SPEECH_FILES.items() if k != "vocabulary.txt"},
    "no model card, so the server does not list it": {
        k: v for k, v in SPEECH_FILES.items() if k != "README.md"
    },
}


def _speech_boot(tmp_path, *command, **env):
    """Runs the container's entry point against a cache folder, as the container does."""
    return subprocess.run(
        [sys.executable, "-c", speech_sidecar.STT_BOOT_SCRIPT, *command],
        env={"PATH": os.environ["PATH"], "HF_HOME": str(tmp_path), **env},
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )


def _speech_offline(tmp_path, **env):
    server = "import os, sys; print(os.environ.get('HF_HUB_OFFLINE'), *sys.argv[1:])"
    done = _speech_boot(tmp_path, sys.executable, "-c", server, "--factory", **env)
    offline, *arguments = done.stdout.split()
    assert arguments == ["--factory"], done.stderr
    return offline == "1"


# The speech server boots in a Linux container: `docker run` starts its image with the script above
# as the command, and the three tests below run that script on the host the way the container does.
# It ends in os.execvp, which on Linux and macOS replaces the process, so what the server it starts
# prints comes back. On Windows the output is not handed back, so there the boot is not rehearsed on
# the host.
boots_in_a_linux_container = pytest.mark.skipif(
    sys.platform == "win32",
    reason="the speech server boots in a Linux container only; its entry point ends in os.execvp, "
    "which on Windows hands no output back",
)


@boots_in_a_linux_container
def test_the_speech_server_boots_offline_with_a_whole_model(tmp_path):
    _cached(tmp_path / "hub", speech_sidecar.STT_MODEL, SPEECH_FILES)
    assert _speech_offline(tmp_path)
    assert _speech_boot(tmp_path).returncode == 0
    assert _speech_offline(tmp_path / "other", HF_HUB_CACHE=str(tmp_path / "hub"))


@boots_in_a_linux_container
@pytest.mark.parametrize("files", SPEECH_BROKEN.values(), ids=SPEECH_BROKEN)
def test_the_speech_server_boots_online_with_a_broken_model(files, tmp_path):
    _cached(tmp_path / "hub", speech_sidecar.STT_MODEL, files)
    assert not _speech_offline(tmp_path)
    assert _speech_boot(tmp_path).returncode == 1


@boots_in_a_linux_container
def test_the_speech_server_boots_online_until_its_first_download_is_done(tmp_path):
    assert not _speech_offline(tmp_path)
    _cached(tmp_path / "hub", speech_sidecar.STT_MODEL, SPEECH_FILES, ref=False)
    assert not _speech_offline(tmp_path)
    folder = tmp_path / "hub" / ("models--" + speech_sidecar.STT_MODEL.replace("/", "--"))
    (folder / "refs").mkdir(exist_ok=True)
    (folder / "refs" / "main").write_text("r1")
    (folder / "blobs").mkdir(exist_ok=True)
    half = folder / "blobs" / "b1.0a.incomplete"
    half.write_text("half")
    assert not _speech_offline(tmp_path)
    half.unlink()
    assert _speech_offline(tmp_path)


class SpeechDocker:
    """A Docker with one image, one volume and at most one speech container."""

    def __init__(self, image=True, volume=True, whole=True, state="", listed=True, offline=True):
        self.image, self.volume, self.whole = image, volume, whole
        self.state, self.listed, self.offline = state, listed, offline
        self.command = None  # what the existing container runs; None: this version's
        self.commands = []

    def __call__(self, argv, **kwargs):
        self.commands.append(list(argv))
        code, output = self._answer(list(argv))
        return subprocess.CompletedProcess(argv, code, output, "")

    def _answer(self, argv):
        code, output = 0, ""
        if argv[:3] == ["docker", "image", "inspect"]:
            config = {"Entrypoint": None, "Cmd": SPEECH_IMAGE_COMMAND}
            code, output = (0, json.dumps(config)) if self.image else (1, "")
        elif argv[:3] == ["docker", "volume", "inspect"]:
            code = 0 if self.volume else 1
        elif argv[:2] == ["docker", "pull"]:
            self.image = True
        elif argv[:2] == ["docker", "inspect"]:
            code, output = self._container(argv[-1])
        elif argv[:2] == ["docker", "run"] and "--rm" in argv:
            code = 0 if self.whole else 1
        elif argv[:2] == ["docker", "run"]:
            self.state = "running"
        elif argv[:2] == ["docker", "exec"] and "/proc/1/environ" in " ".join(argv):
            code = 0 if self.offline else 1
        elif argv[:2] == ["docker", "exec"] and "curl" in argv:
            models = [{"id": speech_sidecar.STT_MODEL}] if self.listed else []
            output = json.dumps({"data": models})
        return code, output

    def _container(self, wanted):
        if not self.state:
            return 1, ""
        if "Config.Cmd" in wanted:
            ours = ["-c", speech_sidecar.STT_BOOT_SCRIPT, *SPEECH_IMAGE_COMMAND]
            return 0, json.dumps(ours if self.command is None else self.command)
        return 0, self.state if "State" in wanted else speech_sidecar.SIDECAR_NETWORK

    def did(self, *verbs):
        """The commands that change something, or those of the verbs asked for."""
        verbs = verbs or ("pull", "run", "rm", "start", "restart", "network")
        return [c for c in self.commands if c[1] in verbs and "--rm" not in c]


def _speech_start(monkeypatch, docker, **arguments):
    monkeypatch.setattr(speech_sidecar.subprocess, "run", docker)

    def network(cls):
        docker.commands.append(["docker", "network", "create"])
        return True

    monkeypatch.setattr(speech_sidecar.SidecarNetwork, "ensure", classmethod(network))
    monkeypatch.setattr(sys, "platform", "linux")
    monkeypatch.setattr(SpeechSidecar, "start", REAL_SPEECH_START)
    monkeypatch.setattr(SpeechSidecar, "_fetch_model_in_background", REAL_SPEECH_FETCH)
    monkeypatch.setattr(SpeechSidecar, "problem", "")
    return SpeechSidecar.start(**arguments)


@pytest.mark.parametrize("missing", ["image", "volume", "whole"])
def test_the_speech_start_names_what_is_missing_and_starts_nothing(level, missing, monkeypatch):
    docker = SpeechDocker(**{missing: False})
    started = _speech_start(monkeypatch, docker)
    assert started is (level == "off")
    assert bool(docker.did()) is (level == "off")
    if level == "on":
        name = speech_sidecar.STT_IMAGE if missing == "image" else speech_sidecar.STT_MODEL
        assert "air-gapped" in SpeechSidecar.problem
        assert name in SpeechSidecar.problem
        # Looking makes nothing either: `docker run -v` would create the volume it looks into.
        looks = [c for c in docker.commands if "--rm" in c]
        assert len(looks) == (1 if missing == "whole" else 0)
        assert all("--pull=never" in c and c[c.index("--network") + 1] == "none" for c in looks)
    else:
        assert bool(docker.did("pull")) is (missing == "image")


def test_the_speech_container_runs_the_images_command_behind_the_boot_script(level, monkeypatch):
    docker = SpeechDocker()
    assert _speech_start(monkeypatch, docker)
    (run,) = docker.did("run")
    script = speech_sidecar.STT_BOOT_SCRIPT
    assert run[run.index(speech_sidecar.STT_IMAGE) :] == [
        speech_sidecar.STT_IMAGE, "-c", script, *SPEECH_IMAGE_COMMAND,
    ]  # fmt: skip
    assert run[run.index("--entrypoint") + 1] == "python"
    assert ("--pull=never" in run) is (level == "on")
    assert "HF_HUB_OFFLINE=1" not in run  # the boot script's word, at every start


@pytest.mark.parametrize("wait", [True, False])
def test_an_unlisted_speech_model_is_fetched_only_without_the_air_gap(level, wait, monkeypatch):
    docker = SpeechDocker(listed=False)
    assert _speech_start(monkeypatch, docker, wait_for_model=wait) is (level == "off" or not wait)
    asked = [c for c in docker.commands if c[1] == "exec" and "snapshot_download" in " ".join(c)]
    assert bool(asked) is (level == "off")
    if level == "on" and wait:
        assert "air-gapped" in SpeechSidecar.problem
        assert speech_sidecar.STT_MODEL in SpeechSidecar.problem


@pytest.mark.parametrize("state", ["running", "exited"])
@pytest.mark.parametrize("old", [True, False])
def test_an_older_speech_container_is_replaced(level, old, state, monkeypatch):
    docker = SpeechDocker(state=state)
    docker.command = SPEECH_IMAGE_COMMAND if old else None
    assert _speech_start(monkeypatch, docker)
    assert bool(docker.did("rm")) is old
    assert len(docker.did("run")) == (1 if old else 0)
    assert len(docker.did("start")) == (1 if state == "exited" and not old else 0)


def test_a_refused_speech_start_leaves_the_old_container_alone(level, monkeypatch):
    docker = SpeechDocker(state="running", whole=False)
    docker.command = SPEECH_IMAGE_COMMAND
    assert _speech_start(monkeypatch, docker) is (level == "off")
    assert bool(docker.did("rm")) is (level == "off")


def test_a_running_speech_container_stays_when_its_image_lost_its_name(level, monkeypatch):
    docker = SpeechDocker(state="running", image=False)
    assert _speech_start(monkeypatch, docker)
    assert not docker.did("pull", "run", "rm", "start", "restart")


@pytest.mark.parametrize("offline", [True, False])
def test_a_speech_server_that_booted_online_restarts_behind_the_air_gap(
    level, offline, monkeypatch
):
    docker = SpeechDocker(state="running", offline=offline)
    assert _speech_start(monkeypatch, docker)
    assert bool(docker.did("restart")) is (level == "on" and not offline)


# -- #2690: SearXNG is recreated from what is here -------------------------------------

OLD_IMAGE = "sha256:the-containers-own"


def _searxng_docker(monkeypatch, named, container, own_image=True):
    """A Docker that has the SearXNG image under its name, and a container of it, or does not."""
    calls = []

    def run(argv, **_):
        calls.append(list(argv))
        code, out = 0, ""
        if argv[1:3] == ["image", "inspect"]:
            code = 0 if (named if argv[3] == searxng_sidecar.SEARXNG_IMAGE else own_image) else 1
        elif argv[1] == "inspect":
            code = 0 if container else 1
            out = OLD_IMAGE if argv[-1] == "{{.Image}}" else "127.0.0.1"
        return SimpleNamespace(returncode=code, stdout=out if not code else "", stderr="")

    monkeypatch.setattr(searxng_sidecar.subprocess, "run", run)
    monkeypatch.setattr(searxng_sidecar.HostMountSources, "ensure", lambda argv: argv)
    return calls


def _runs(calls):
    return [argv for argv in calls if argv[1] == "run"]


@pytest.mark.parametrize(
    "named, container, own_image",
    [(True, True, True), (False, True, True), (False, True, False), (False, False, False)],
    ids=["named", "name-lost", "image-gone", "nothing-here"],
)
def test_searxng_is_never_removed_for_an_image_that_is_not_here(
    level, named, container, own_image, monkeypatch, capsys
):
    calls = _searxng_docker(monkeypatch, named, container, own_image)
    mode = "sidecars" if container else ""
    network = searxng_sidecar.SidecarNetwork
    monkeypatch.setattr(network, "network_mode", lambda name: mode)
    monkeypatch.setattr(network, "created_on_default_bridge", lambda name: False)
    monkeypatch.setattr(network, "ensure", lambda: True)
    monkeypatch.setattr(SearxngSidecar, "apply_settings", classmethod(lambda c, say=None: ""))
    # `node enable` moved the address, so a container that is here has to be created again.
    monkeypatch.setattr(NodeSettings, "search_bind_address", classmethod(lambda c: "0.0.0.0"))

    started = SearxngSidecar.start()

    if level == "on" and not named and not own_image:
        assert started is False and _runs(calls) == []
        assert not [argv for argv in calls if argv[1] == "rm"]
        assert "does not download what is missing, the SearXNG image" in capsys.readouterr().out
        return
    assert started is True
    (argv,) = _runs(calls)
    assert ("--pull=never" in argv) == (level == "on")
    image = OLD_IMAGE if level == "on" and not named else searxng_sidecar.SEARXNG_IMAGE
    assert argv[-1] == image


@pytest.mark.parametrize(
    "named, container, own_image",
    [(True, True, True), (False, True, True), (False, True, False), (False, False, False)],
    ids=["named", "name-lost", "image-gone", "nothing-here"],
)
def test_searxng_settings_are_written_without_a_pull_when_airgapped(
    level, named, container, own_image, monkeypatch
):
    calls = _searxng_docker(monkeypatch, named, container, own_image)

    written = SearxngSidecar.write_settings_as_owner("/config", "text")

    if level == "on" and not named and not own_image:
        assert written is False and _runs(calls) == []
        return
    assert written is True
    (argv,) = _runs(calls)
    assert ("--pull=never" in argv) == (level == "on")
    image = OLD_IMAGE if level == "on" and not named else searxng_sidecar.SEARXNG_IMAGE
    assert image in argv
