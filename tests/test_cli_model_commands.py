"""Exercise the admin CLI for selecting, downloading, and inspecting models."""

import json
import subprocess
import sys
import tomllib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Thread
from types import ModuleType
from unittest.mock import Mock

import pytest
import requests

from dreamference.chat.image_search_sidecar import ImageSearchSidecar
from dreamference.cli import dreamference_cli_controller as controller
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.hardware.model_downloader import ModelDownloader
from dreamference.hardware.model_matrix_registry import (
    DEFAULT_DIFFUSION_MODEL_ALIAS,
    DEFAULT_MODEL_ALIAS,
    ModelMatrixRegistry,
)
from dreamference.node import NodeAdvertiser
from dreamference.vllm_server import DiffusionServerManager, VLLMServerManager

_NEW_MODEL_ALIAS = "qwen3.8-27b-minima-nvfp4-dflash2"
_SERVED_MODEL_ID = "fixture/served-model"


@pytest.fixture
def config_path(tmp_path, monkeypatch):
    for name in (
        "HF_TOKEN",
        "DREAMFERENCE_HF_TOKEN",
        "DREAMFERENCE_MODEL",
        "DREAMFERENCE_DRAFT_MODEL",
    ):
        monkeypatch.delenv(name, raising=False)
    monkeypatch.setattr(ImageSearchSidecar, "state", classmethod(lambda cls: "stopped"))
    return tmp_path / "dreamference.toml"


def _run(config_path, *argv):
    with pytest.raises(SystemExit) as exit_info:
        DreamferenceCLIController.run_cli(["--config", str(config_path), *argv])
    return exit_info.value.code


def test_main_model_set_saves_the_model_and_not_the_environment_token(
    config_path, monkeypatch, capsys
):
    monkeypatch.setenv("HF_TOKEN", "hf_from_the_environment")
    assert _run(config_path, "main-model", "set", DEFAULT_MODEL_ALIAS) == 0
    saved = tomllib.loads(config_path.read_text(encoding="utf-8"))
    assert saved == {"model": DEFAULT_MODEL_ALIAS}
    out = capsys.readouterr().out
    assert f"Main model set to '{DEFAULT_MODEL_ALIAS}'" in out
    assert "Image search runs with the previous model" not in out


def test_main_model_set_says_a_running_image_search_keeps_the_old_model(
    config_path, monkeypatch, capsys
):
    monkeypatch.setattr(ImageSearchSidecar, "state", classmethod(lambda cls: "running"))
    assert _run(config_path, "main-model", "set", DEFAULT_MODEL_ALIAS) == 0
    # Rich wraps the line to the terminal width.
    out = " ".join(capsys.readouterr().out.split())
    assert "`ragon-admin images start` once the new one is served" in out


def test_main_model_set_refuses_a_model_that_is_not_offered(config_path, capsys):
    # Diffusion is switched off, so its checkpoint is not offered under any command.
    assert _run(config_path, "main-model", "set", DEFAULT_DIFFUSION_MODEL_ALIAS) == 1
    assert "is not a model Ragon offers" in capsys.readouterr().out
    assert not config_path.exists()


def test_main_model_set_refuses_a_diffusion_model_even_when_it_is_offered(
    config_path, monkeypatch, capsys
):
    monkeypatch.setattr(ModelMatrixRegistry, "is_offered", classmethod(lambda cls, name: True))
    assert _run(config_path, "main-model", "set", DEFAULT_DIFFUSION_MODEL_ALIAS) == 1
    assert "is a diffusion model and cannot be served" in capsys.readouterr().out
    assert not config_path.exists()


@pytest.fixture
def downloads(monkeypatch):
    calls = []
    for name in ("download_model", "download_model_with_drafter", "download_all_models"):
        monkeypatch.setattr(
            controller,
            name,
            lambda *a, _name=name, **k: (
                calls.append((_name, a, k)) or ({} if _name == "download_all_models" else True)
            ),
        )
    return calls


def test_model_download_all_fetches_every_model_with_the_configured_token(config_path, downloads):
    assert _run(config_path, "--hf-token", "hf_named", "model", "download", "--all") == 0
    assert downloads == [
        ("download_all_models", (), {"hf_token": "hf_named", "auto_tensorize": False})
    ]


def test_model_download_fetches_a_configured_draft_model_too(config_path, monkeypatch, downloads):
    monkeypatch.setenv("DREAMFERENCE_DRAFT_MODEL", "example/drafter")
    assert _run(config_path, "model", "download", "--model", DEFAULT_MODEL_ALIAS) == 0
    assert [(name, args) for name, args, _ in downloads] == [
        ("download_model_with_drafter", (DEFAULT_MODEL_ALIAS,)),
        ("download_model", ("example/drafter",)),
    ]


def test_model_download_refuses_a_model_that_is_not_offered(config_path, downloads, capsys):
    assert _run(config_path, "model", "download", "--model", DEFAULT_DIFFUSION_MODEL_ALIAS) == 1
    assert "is not a model Ragon offers" in capsys.readouterr().out
    assert downloads == []


def test_dreamference_cli_controller_handle_model_download_without_a_model_says_how(
    config_path, downloads, capsys
):
    config_path.write_text('model = ""\n', encoding="utf-8")
    assert _run(config_path, "model", "download") == 0
    assert "No model specified" in capsys.readouterr().out
    assert downloads == []


@pytest.fixture
def model_endpoint():
    requests_received = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def send_body(self, body, content_type):
            self.send_response(200)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            if self.path == "/v1/models":
                models = {"data": [{"id": _SERVED_MODEL_ID, "max_model_len": 3072}]}
                self.send_body(json.dumps(models).encode(), "application/json")
            elif self.path == "/metrics":
                self.send_body(b"", "text/plain")
            else:
                self.send_error(404)

        def do_POST(self):
            if self.path != "/v1/chat/completions":
                self.send_error(404)
                return
            payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            requests_received.append(payload)
            if payload.get("stream"):
                self.send_body(
                    b'data: {"choices":[{"delta":{"content":"fixture-reply"}}]}\n\n'
                    b'data: {"usage":{"completion_tokens":2}}\n\n'
                    b"data: [DONE]\n\n",
                    "text/event-stream",
                )
            else:
                result = {"choices": [{"message": {"content": "fixture reply"}}]}
                self.send_body(json.dumps(result).encode(), "application/json")

    with ThreadingHTTPServer(("localhost", 0), Handler) as server:
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            yield f"http://localhost:{server.server_port}", server.server_port, requests_received
        finally:
            server.shutdown()
            thread.join()


def test_main_model_inspect_runs_sample_prompts_and_reports_launch(
    config_path, model_endpoint, monkeypatch, capsys
):
    url, port, requests_received = model_endpoint
    monkeypatch.setenv("DREAMFERENCE_VLLM_HOST", url)
    monkeypatch.setenv("COLUMNS", "180")

    # Keep real HTTP for the model. The Hugging Face architecture lookup has no
    # fixture model to find, and no other endpoint should be contacted.
    from secrets import token_hex

    from dreamference.node.service_key import ServiceKey

    key = "sk-ragon-" + token_hex(24)
    ServiceKey.write(key)
    monkeypatch.setenv("no_proxy", "localhost")
    request = requests.Session.request

    def request_fixture(session, method, url_requested, **kwargs):
        if url_requested == f"https://huggingface.co/{_SERVED_MODEL_ID}/raw/main/config.json":
            response = requests.Response()
            response.status_code = 404
            return response
        assert url_requested.startswith(f"{url}/"), url_requested
        if method.upper() == "POST":
            assert kwargs["headers"].get("Authorization") == "Bearer " + key
            with monkeypatch.context() as net:
                net.setenv("http_proxy", "http://proxy.invalid")
                net.delenv("no_proxy", raising=False)
                net.delenv("NO_PROXY", raising=False)
                settings = session.merge_environment_settings(url_requested, {}, None, None, None)
                assert requests.utils.select_proxy(url_requested, settings["proxies"]) is None
                return request(session, method, url_requested, **kwargs)
        return request(session, method, url_requested, **kwargs)

    monkeypatch.setattr(requests.Session, "request", request_fixture)
    container = [
        {
            "Config": {
                "Image": "fixture/model-server:inspect",
                "Cmd": [
                    "serve",
                    _SERVED_MODEL_ID,
                    "--max-model-len",
                    "4096",
                    "--kv-cache-dtype",
                    "fp8",
                    "--no-enable-prefix-caching",
                ],
            }
        }
    ]

    def run_fixture(cmd, **kwargs):
        if cmd == ["docker", "inspect", f"dreamference-vllm-{port}"]:
            return subprocess.CompletedProcess(cmd, 0, json.dumps(container), "")
        return subprocess.CompletedProcess(cmd, 1, "", "")

    monkeypatch.setattr(subprocess, "run", run_fixture)

    assert _run(config_path, "main-model", "inspect") == 0
    samples = []
    for payload in requests_received:
        prompt = payload["messages"][-1]["content"]
        for topic in ("Wikipedia article", "red-black trees"):
            if topic in prompt:
                assert payload["model"] == _SERVED_MODEL_ID
                assert payload["stream"] is True
                samples.append((topic, payload["chat_template_kwargs"]["enable_thinking"]))
    assert sorted(samples) == [
        ("Wikipedia article", False),
        ("Wikipedia article", True),
        ("red-black trees", False),
        ("red-black trees", True),
    ]

    out = " ".join(capsys.readouterr().out.split())
    assert f"Model: {_SERVED_MODEL_ID}" in out
    assert "Context: 3072 tokens" in out
    assert "Engine Configuration" in out
    assert "Image: fixture/model-server:inspect" in out
    assert "Max Model Len: 4096" in out
    assert "KV Cache Dtype: fp8" in out
    assert "Prefix Caching: Off (recipe)" in out
    assert out.count("fixture-reply") == 4


@pytest.mark.parametrize(
    "host, provisioned",
    [
        ("http://node.example:8000", True),
        ("http://localhost.example:8000", True),
        ("http://localhost@node.example:8000", True),
        ("http://user@localhost:8000", True),
        ("http://localhost:8000", False),
    ],
)
def test_main_model_inspect_sends_no_credential_without_a_local_key(
    config_path, model_endpoint, monkeypatch, host, provisioned
):
    from dreamference.node.service_key import ServiceKey

    url, _, requests_received = model_endpoint
    if provisioned:
        ServiceKey.write("sk-ragon-fixture-inspect")
    monkeypatch.setenv("DREAMFERENCE_VLLM_HOST", host)
    monkeypatch.setenv("no_proxy", "localhost")
    request = requests.Session.request
    credentials = []

    def request_fixture(session, method, url_requested, **kwargs):
        if url_requested.startswith("https://huggingface.co/"):
            response = requests.Response()
            response.status_code = 404
            return response
        # The named host is answered by the fixture server; the headers are inspect's own.
        assert url_requested.startswith(f"{host}/"), url_requested
        credentials.append((kwargs.get("headers") or {}).get("Authorization"))
        return request(session, method, url_requested.replace(host, url, 1), **kwargs)

    monkeypatch.setattr(requests.Session, "request", request_fixture)
    monkeypatch.setattr(
        subprocess, "run", lambda cmd, **kwargs: subprocess.CompletedProcess(cmd, 1, "", "")
    )

    assert _run(config_path, "main-model", "inspect") == 0
    assert requests_received
    assert set(credentials) == {None}


def test_server_start_uses_the_alias_saved_by_main_model_set(config_path, monkeypatch):
    config_path.write_text(f'model = "{DEFAULT_MODEL_ALIAS}"\n', encoding="utf-8")
    launch = Mock()
    monkeypatch.setattr(VLLMServerManager, "start_server", launch)
    monkeypatch.setattr(DiffusionServerManager, "remove_leftover", Mock())
    monkeypatch.setattr(NodeAdvertiser, "on_server_starting", Mock())
    monkeypatch.setattr(DreamferenceCLIController, "_ensure_node_sidecars", Mock())
    monkeypatch.setattr(DreamferenceCLIController, "_after_server_ready", Mock())
    monitor = Mock(server_ready=True)
    monkeypatch.setattr(controller, "create_model_loading_monitor", Mock(return_value=monitor))

    assert _run(config_path, "main-model", "set", _NEW_MODEL_ALIAS) == 0
    DreamferenceCLIController.run_cli(
        ["--config", str(config_path), "server", "start", "--no-diffusion", "--engine", "sglang"]
    )
    launch.assert_called_once()
    assert launch.call_args.kwargs["model"] == _NEW_MODEL_ALIAS


def test_server_start_no_diffusion_skips_the_sidecar(config_path, monkeypatch):
    """`server start --no-diffusion` never starts the diffusion sidecar, even when it is enabled."""
    launch = Mock()
    diffusion_start = Mock()
    monkeypatch.setattr(VLLMServerManager, "start_server", launch)
    monkeypatch.setattr(ModelMatrixRegistry, "diffusion_enabled", classmethod(lambda cls: True))
    monkeypatch.setattr(DiffusionServerManager, "start_server", diffusion_start)
    monkeypatch.setattr(DiffusionServerManager, "remove_leftover", Mock())
    monkeypatch.setattr(NodeAdvertiser, "on_server_starting", Mock())
    monkeypatch.setattr(NodeAdvertiser, "on_server_stopped", Mock())
    monkeypatch.setattr(DreamferenceCLIController, "_ensure_node_sidecars", Mock())
    monkeypatch.setattr(DreamferenceCLIController, "_after_server_ready", Mock())
    monitor = Mock(server_ready=True)
    monkeypatch.setattr(controller, "create_model_loading_monitor", Mock(return_value=monitor))

    DreamferenceCLIController.run_cli(
        [
            "--config",
            str(config_path),
            "server",
            "start",
            "--model",
            DEFAULT_MODEL_ALIAS,
            "--no-diffusion",
            "--engine",
            "sglang",
        ]
    )
    launch.assert_called_once()
    diffusion_start.assert_not_called()


def test_model_download_populates_the_configured_model_and_drafter_cache(
    config_path,
    tmp_path,
    monkeypatch,
):
    cache = tmp_path / "hub"
    monkeypatch.setenv("HF_HUB_CACHE", str(cache))
    config_path.write_text(f'model = "{_NEW_MODEL_ALIAS}"\n', encoding="utf-8")

    def snapshot_download(*, repo_id, token, revision):
        assert token is None
        snapshot = cache / f"models--{repo_id.replace('/', '--')}" / "snapshots" / revision
        snapshot.mkdir(parents=True)
        (snapshot / "config.json").write_text("{}", encoding="utf-8")
        (snapshot / "model.safetensors").write_bytes(b"weights")
        return str(snapshot)

    # Replace the Hub SDK at the network boundary, leaving cache and recipe
    # selection to the production downloader.
    hub = ModuleType("huggingface_hub")
    hub.snapshot_download = snapshot_download
    monkeypatch.setitem(sys.modules, "huggingface_hub", hub)

    # Use a Hub-hosted fixture drafter so the test stays at one download boundary
    # even when the registered recipe uses release assets for its companion.
    drafter = {"model": "fixture/drafter", "revision": "fixture-revision"}
    spec = ModelMatrixRegistry.MATRIX[_NEW_MODEL_ALIAS]
    monkeypatch.setitem(spec.launch_overrides, "speculative_config", drafter)
    assert not ModelDownloader.is_model_downloaded(_NEW_MODEL_ALIAS)
    assert not ModelDownloader.is_model_downloaded(drafter["model"], drafter["revision"])
    assert _run(config_path, "model", "download") == 0
    assert ModelDownloader.is_model_downloaded(_NEW_MODEL_ALIAS)
    assert ModelDownloader.is_model_downloaded(drafter["model"], drafter["revision"])


@pytest.mark.parametrize("argv", [["--model", _NEW_MODEL_ALIAS], ["--all"]])
def test_model_download_that_fails_online_exits_nonzero(config_path, tmp_path, monkeypatch, argv):
    # #2679: the Hub unreachable and no `huggingface-cli`; only those two edges are stood in.
    monkeypatch.setenv("HF_HUB_CACHE", str(tmp_path / "hub"))

    def unreachable(**_kwargs):
        raise OSError("the Hub cannot be reached")

    hub = ModuleType("huggingface_hub")
    hub.snapshot_download = unreachable
    monkeypatch.setitem(sys.modules, "huggingface_hub", hub)
    monkeypatch.setattr("shutil.which", lambda *_args, **_kwargs: None)
    monkeypatch.setattr(
        "dreamference.hardware.release_asset_downloader.ReleaseAssetDownloader.ensure",
        Mock(return_value=False),
    )

    assert _run(config_path, "model", "download", *argv) == 1
