"""Exercise the `ragon-admin` sidecar and remote certificate handlers."""

import argparse
import io
import json
import os
import shlex
import subprocess
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread
from unittest.mock import Mock

import pytest

from dreamference.chat import image_search_mcp, image_search_sidecar, speech_sidecar
from dreamference.chat.gmail_client import GmailClient
from dreamference.chat.google_service import GoogleService
from dreamference.chat.image_search_sidecar import ImageSearchSidecar
from dreamference.chat.speech_model_fetch import SpeechModelFetch
from dreamference.chat.speech_sidecar import SpeechSidecar
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController as Cli
from dreamference.remote.remote_access import RemoteAccess


class _Config:
    vllm_host = "http://127.0.0.1:1"
    model = "m"


def _images(command, no_siglip=False):
    return argparse.Namespace(images_command=command, no_siglip=no_siglip)


_SIDECAR_NETWORK = "dreamference-sidecars"
_INSPECT_NETWORK = ["docker", "network", "inspect", _SIDECAR_NETWORK, "--format", "{{.Name}}"]


_OPT_OUT = ["-e", "VLLM_NO_USAGE_STATS=1", "-e", "DO_NOT_TRACK=1"]


def _inspect(container, field):
    return ["docker", "inspect", container, "--format", field]


def _docker_run(component, container):
    return [
        *shlex.split(
            "docker run -d --log-driver json-file --log-opt max-size=10m --log-opt max-file=3 "
            "--log-opt compress=true --ulimit core=0"
        ),
        "--label",
        f"ragon.component={component}",
        "--name",
        container,
        "--restart",
        "unless-stopped",
        "--network",
        _SIDECAR_NETWORK,
    ]


def _docker_script(monkeypatch, script):
    run = Mock(
        side_effect=[
            subprocess.CompletedProcess(argv, code, output, "") for argv, code, output in script
        ]
    )
    monkeypatch.setattr(subprocess, "run", run)
    return run


def test_voice_cli_lifecycle(monkeypatch, capsys):
    from conftest import REAL_SPEECH_START

    # Restore the implementation that the suite normally disables for server-start tests.
    monkeypatch.setattr(sys, "platform", "linux")
    monkeypatch.setattr(SpeechSidecar, "start", REAL_SPEECH_START)
    # Not air-gapped, and no probe of the speech volume: the Docker calls are scripted below.
    from dreamference.node.node_job import NodeJob

    monkeypatch.setattr(NodeJob, "node_airgap_level", classmethod(lambda cls: "off"))
    monkeypatch.setattr(SpeechSidecar, "weights_in_volume", classmethod(lambda cls: False))
    container = "dreamference-stt"
    image = speech_sidecar.STT_IMAGE
    state = _inspect(container, "{{.State.Status}}")
    network = _inspect(container, "{{.HostConfig.NetworkMode}}")
    script = [
        (
            ["docker", "image", "inspect", image, "--format", "{{json .Config}}"],
            0,
            '{"Entrypoint": null, "Cmd": ["uvicorn", "speaches"]}',
        ),
        (state, 1, ""),
        (network, 1, ""),
        (_INSPECT_NETWORK, 0, _SIDECAR_NETWORK),
        (
            [
                *_docker_run("speech", container),
                "-p",
                "127.0.0.1:8100:8000",
                "-v",
                f"{container}-cache:/home/ubuntu/.cache/huggingface",
                *_OPT_OUT,
                *("--entrypoint", "python", image),
                *("-c", speech_sidecar.STT_BOOT_SCRIPT, "uvicorn", "speaches"),
            ],
            0,
            "",
        ),
        # The server's models are asked for until it listens; only a missing one is fetched.
        (
            [
                *("docker", "exec", container, "curl", "-sSf"),
                *("--retry", "120", "--retry-delay", "1", "--retry-max-time", "120"),
                *("--retry-all-errors", "--max-time", "10"),
                "http://127.0.0.1:8000/v1/models",
            ],
            0,
            '{"data": []}',
        ),
        (
            [
                *("docker", "exec", container),
                *SpeechModelFetch.command("Systran/faster-whisper-small", 900),
            ],
            0,
            "",
        ),
        (state, 0, "running"),
        (network, 0, _SIDECAR_NETWORK),
        (["docker", "rm", "-f", container], 0, ""),
        (state, 1, ""),
        (state, 1, ""),
    ]
    run = _docker_script(monkeypatch, script)

    assert Cli._run_voice("start") == 0
    assert "Speech-to-text is running on http://127.0.0.1:8100" in capsys.readouterr().out
    assert Cli._run_voice("status") == 0
    assert f"Speech-to-text ({container}): running on {_SIDECAR_NETWORK}" in capsys.readouterr().out
    assert Cli._run_voice("stop") == 0
    assert Cli._run_voice("status") == 0
    assert f"Speech-to-text ({container}): absent" in capsys.readouterr().out
    assert [entry.args[0] for entry in run.call_args_list] == [argv for argv, _, _ in script]


@pytest.fixture
def image_http(monkeypatch):
    requests = []
    searches = []

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            requests.append(self.path)
            if self.path not in ("/v1/models", "/health"):
                self.send_error(404)
                return
            self.send_response(200)
            self.end_headers()
            if self.path == "/v1/models":
                self.wfile.write(b'{"data":[{"id":"fixture/vision"}]}')

        def do_POST(self):
            if self.path != "/search":
                self.send_error(404)
                return
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            searches.append((self.headers[image_search_mcp.AUTH_HEADER], body))
            self.send_response(200)
            self.end_headers()
            self.wfile.write(b'{"response":"No image matched."}')

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        port = server.server_port
        # Point the real health check at our listener and keep both HTTP requests on loopback.
        monkeypatch.setattr(image_search_sidecar, "IMAGE_SEARCH_HOST_PORT", port)
        monkeypatch.setenv("no_proxy", "127.0.0.1")
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            yield port, requests, searches
        finally:
            server.shutdown()
            thread.join()


@pytest.mark.parametrize("with_siglip", [True, False])
def test_images_cli_lifecycle(monkeypatch, capsys, image_http, with_siglip):
    from conftest import REAL_IMAGE_SEARCH_START

    monkeypatch.setattr(sys, "platform", "linux")
    # The script below answers every subprocess, the air-gap reader's too.
    monkeypatch.setattr(Cli, "_is_airgapped", lambda: False)
    monkeypatch.setattr(ImageSearchSidecar, "start", REAL_IMAGE_SEARCH_START)
    port, requests, _ = image_http
    config = argparse.Namespace(vllm_host=f"http://127.0.0.1:{port}", model="configured")
    data_dir = Path.home() / ".config" / "dreamference" / "image-search"
    container = "dreamference-image-search"
    siglip = "dreamference-siglip"
    state = _inspect(container, "{{.State.Status}}")
    siglip_state = _inspect(siglip, "{{.State.Status}}")
    remove = ["docker", "rm", "-f", container]
    siglip_network = _inspect(siglip, "{{.HostConfig.NetworkMode}}")
    siglip_command = [
        *_docker_run("image-search", siglip),
        "-v",
        f"{siglip}-cache:/app/.cache",
        "-p",
        "127.0.0.1:9100:9100",
        *_OPT_OUT,
        "--entrypoint",
        "python",
        image_search_sidecar.SIGLIP_IMAGE,
        "-c",
        image_search_sidecar.SIGLIP_BOOT_SCRIPT,
        "v2",
        "--engine",
        "torch",
        "--model-id",
        image_search_sidecar.SIGLIP_MODEL_ID,
        "--port",
        "9100",
    ]
    siglip_start = [(siglip_state, 1, ""), (siglip_command, 0, "")]
    siglip_status = (
        [(siglip_state, 0, "running"), (siglip_network, 0, _SIDECAR_NETWORK)]
        if with_siglip
        else [(siglip_state, 1, "")]
    )
    getuid, getgid = getattr(os, "getuid", None), getattr(os, "getgid", None)
    user = ["--user", f"{getuid()}:{getgid()}"] if getuid and getgid else []
    script = [
        (_INSPECT_NETWORK, 0, _SIDECAR_NETWORK),
        *(siglip_start if with_siglip else []),
        (remove, 1, ""),
        (
            [
                "docker",
                "network",
                "inspect",
                "bridge",
                "--format",
                "{{(index .IPAM.Config 0).Gateway}}",
            ],
            0,
            "bridge-gateway",
        ),
        (
            [
                *_docker_run("image-search", container),
                *user,
                "-v",
                f"{data_dir}:/config",
                "-p",
                f"127.0.0.1:{port}:8768",
                "-e",
                "RAGON_IMAGE_SECRET",
                "-e",
                "RAGON_SEARXNG_URL=http://dreamference-searxng:8080",
                "-e",
                "RAGON_SIGLIP_URL=" + ("http://dreamference-siglip:9100" if with_siglip else ""),
                "-e",
                f"RAGON_VISION_URL=http://bridge-gateway:{port}/v1",
                "-e",
                "RAGON_VISION_MODEL=fixture/vision",
                "-e",
                "RAGON_VISION_KEY",
                "-e",
                "RAGON_DATA_DIR=/config/data",
                image_search_sidecar.IMAGE_SEARCH_SERVICE_IMAGE,
                "sh",
                "-c",
                image_search_sidecar.BOOT_SCRIPT,
            ],
            0,
            "",
        ),
        (state, 0, "running"),
        (_inspect(container, "{{.HostConfig.NetworkMode}}"), 0, _SIDECAR_NETWORK),
        *siglip_status,
        (remove, 0, ""),
        (["docker", "rm", "-f", siglip], 1, ""),
        (state, 1, ""),
        (siglip_state, 1, ""),
        (state, 1, ""),
        (siglip_state, 1, ""),
    ]
    run = _docker_script(monkeypatch, script)

    assert Cli._run_images(_images("start", no_siglip=not with_siglip), config) == 0
    assert f"Image search is running on http://127.0.0.1:{port}" in capsys.readouterr().out
    assert Cli._run_images(_images("status"), config) == 0
    status = capsys.readouterr().out
    assert f"Image search ({container}): running on {_SIDECAR_NETWORK}" in status
    siglip_status_line = f"running on {_SIDECAR_NETWORK}" if with_siglip else "absent"
    assert f"SigLIP pre-filter ({siglip}): {siglip_status_line}" in status
    assert Cli._run_images(_images("stop"), config) == 0
    assert Cli._run_images(_images("status"), config) == 0
    assert f"Image search ({container}): absent" in capsys.readouterr().out
    assert requests == ["/v1/models", "/health"]
    assert [entry.args[0] for entry in run.call_args_list] == [argv for argv, _, _ in script]


def test_images_mcp_cli_lists_and_calls_search(monkeypatch, capsys, image_http, tmp_path):
    port, _, searches = image_http
    secret_file = tmp_path / "image-secret"
    secret_file.write_text("test-image-secret", encoding="utf-8")
    monkeypatch.setattr(image_search_mcp, "IMAGE_SEARCH_SECRET_FILE", secret_file)
    monkeypatch.setattr(image_search_mcp, "SEARCH_URL", f"http://127.0.0.1:{port}/search")
    monkeypatch.setattr(image_search_mcp.ImageSearchMcp, "live_air_gapped", lambda self: False)
    messages = [
        {"jsonrpc": "2.0", "id": 1, "method": "tools/list"},
        {
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {"name": "image_search", "arguments": {"queries": ["petrels"], "count": 2}},
        },
    ]
    monkeypatch.setattr(sys, "stdin", io.StringIO("".join(json.dumps(m) + "\n" for m in messages)))

    with pytest.raises(SystemExit) as exited:
        Cli.run_cli(["images", "mcp"])

    assert exited.value.code == 0
    tools, reply = [json.loads(line)["result"] for line in capsys.readouterr().out.splitlines()]
    assert [tool["name"] for tool in tools["tools"]] == ["image_search"]
    assert reply == {"isError": False, "content": [{"type": "text", "text": "No image matched."}]}
    assert searches == [("test-image-secret", {"queries": ["petrels"], "count": 2})]


def test_google_start_success_and_failure(monkeypatch, capsys):
    monkeypatch.setattr(GoogleService, "start", staticmethod(lambda: True))
    assert Cli._google_start() == 0
    assert "Google service is running" in capsys.readouterr().out
    monkeypatch.setattr(GoogleService, "start", staticmethod(lambda: False))
    monkeypatch.setattr(GoogleService, "problem", "boom", raising=False)
    assert Cli._google_start() == 1
    assert "boom" in capsys.readouterr().out


@pytest.mark.parametrize(("stopped", "code"), [(True, 0), (False, 1)])
def test_google_stop_exit_code(monkeypatch, stopped, code):
    monkeypatch.setattr(GoogleService, "stop", staticmethod(lambda: stopped))
    assert Cli._google_stop() == code


def test_google_status_lists_accounts_with_short_scope_names(monkeypatch, capsys):
    monkeypatch.setattr(GoogleService, "state", staticmethod(lambda: "running"))
    answer = {
        "accounts": [
            {"email": "a@x", "scopes": ["https://www.googleapis.com/auth/drive/", "mail"]}
        ],
        "error": "late",
    }
    monkeypatch.setattr(GmailClient, "status", staticmethod(lambda: answer))
    assert Cli._google_status() == 0
    out = capsys.readouterr().out
    assert "Container: running" in out
    assert "a@x: drive, mail" in out
    assert "late" in out


def test_google_status_old_service_names_accounts_in_email_only(monkeypatch, capsys):
    monkeypatch.setattr(GoogleService, "state", staticmethod(lambda: None))
    monkeypatch.setattr(GmailClient, "status", staticmethod(lambda: {"email": "a@x, b@x"}))
    assert Cli._google_status() == 0
    out = capsys.readouterr().out
    assert "Container: absent" in out
    assert "a@x: mail.google.com" in out
    assert "b@x: mail.google.com" in out
    assert "predates Drive and Calendar" in out


def test_run_google_unknown_command_exits_2_and_known_exits_with_its_code(monkeypatch, capsys):
    with pytest.raises(SystemExit) as info:
        Cli._run_google(None)
    assert info.value.code == 2
    assert "usage: ragon-admin google" in capsys.readouterr().out
    monkeypatch.setattr(GoogleService, "stop", staticmethod(lambda: True))
    with pytest.raises(SystemExit) as info:
        Cli._run_google("stop")
    assert info.value.code == 0


def test_remote_certificate_dispatch(monkeypatch, capsys):
    monkeypatch.setattr(RemoteAccess, "certificate_renew", staticmethod(lambda: 7))
    monkeypatch.setattr(
        RemoteAccess, "certificate_issue", staticmethod(lambda staging: 10 if staging else 11)
    )
    monkeypatch.setattr(
        RemoteAccess, "certificate_relay", staticmethod(lambda staging, name: (staging, name))
    )
    ns = argparse.Namespace(certificate_command="renew", staging=False, name=None)
    assert Cli._remote_certificate(ns) == 7
    ns.certificate_command, ns.staging = "issue", True
    assert Cli._remote_certificate(ns) == 10
    ns.certificate_command, ns.name = "relay", "n"
    assert Cli._remote_certificate(ns) == (True, "n")
    ns.certificate_command = None
    assert Cli._remote_certificate(ns) == 2
    assert "usage: ragon-admin remote certificate" in capsys.readouterr().out


def test_image_search_sidecar_served_model_names_the_first_id_or_the_fallback(monkeypatch):
    import io

    seen = {}

    def answer(url, timeout):
        seen["url"] = url
        return io.BytesIO(b'{"data": [{"id": "served-one"}, {"id": "other"}]}')

    monkeypatch.setattr("urllib.request.urlopen", answer)
    assert ImageSearchSidecar.served_model("http://host:8000/", "fb") == "served-one"
    assert seen["url"] == "http://host:8000/v1/models"

    def refuse(url, timeout):
        raise OSError("down")

    monkeypatch.setattr("urllib.request.urlopen", refuse)
    assert ImageSearchSidecar.served_model("http://host:8000", "fb") == "fb"
