"""Unit tests for dreamference.runner.openhands_runner (all I/O mocked)."""

import os
import subprocess
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import MagicMock, patch

import pytest
from test_model_gate_auth import Engine, enforce, live  # noqa: F401 - shared gate fixture

from dreamference.node.service_key import ServiceKey
from dreamference.runner import openhands_runner as mod
from dreamference.runner.openhands_runner import OpenHandsRunner

CONFIG = SimpleNamespace(vllm_host="http://node-a.example.invalid:8000", model="m")


@pytest.fixture
def env(monkeypatch, tmp_path):
    """Patches every collaborator; returns the mocks."""
    monkeypatch.chdir(tmp_path)
    mocks = SimpleNamespace(
        manager=MagicMock(),
        waiter=MagicMock(),
        installer=MagicMock(),
        sub=MagicMock(),
    )
    mocks.manager.return_value.check_health.return_value = True
    mocks.installer.is_docker_available.return_value = True
    mocks.waiter.served_model.return_value = "served-model"
    mocks.sub.call.return_value = 0
    monkeypatch.setattr(mod, "VLLMServerManager", mocks.manager)
    monkeypatch.setattr(mod, "VLLMReadinessWaiter", mocks.waiter)
    monkeypatch.setattr(mod, "OpenHandsInstaller", mocks.installer)
    monkeypatch.setattr(mod, "subprocess", mocks.sub)
    mocks.cwd = tmp_path
    return mocks


def test_init_uses_given_config_and_host(env):
    runner = OpenHandsRunner(CONFIG)
    assert runner.config is CONFIG
    env.manager.assert_called_once_with(host=CONFIG.vllm_host)


def test_init_defaults_config():
    with (
        patch.object(mod, "DreamferenceConfig") as cfg,
        patch.object(mod, "VLLMServerManager"),
    ):
        assert OpenHandsRunner().config is cfg.return_value


def test_refuse_prints_and_returns_one(capsys):
    assert OpenHandsRunner._refuse("bad", "fix") == 1
    out = capsys.readouterr().out
    assert "bad" in out and "fix" in out


def test_colon_in_cwd_is_refused(env, monkeypatch, capsys):
    monkeypatch.setattr(mod.Path, "cwd", classmethod(lambda cls: Path("/a:b")))
    assert OpenHandsRunner(CONFIG).run_session() == 1
    assert "':'" in capsys.readouterr().out
    env.sub.call.assert_not_called()


def test_vllm_never_ready_returns_one(env):
    env.manager.return_value.check_health.return_value = False
    env.waiter.return_value.wait_for_vllm.return_value = False
    assert OpenHandsRunner(CONFIG).run_session() == 1
    env.installer.is_docker_available.assert_not_called()


def test_vllm_becomes_ready_continues(env):
    env.manager.return_value.check_health.return_value = False
    env.waiter.return_value.wait_for_vllm.return_value = True
    with patch("dreamference.chat.docker_bridge.DockerBridge.container_vllm_url", return_value="u"):
        assert OpenHandsRunner(CONFIG).run_session() == 0


def test_docker_unavailable_is_refused(env, capsys):
    env.installer.is_docker_available.return_value = False
    assert OpenHandsRunner(CONFIG).run_session() == 1
    assert "Docker daemon" in capsys.readouterr().out
    env.installer.pull_image_if_missing.assert_not_called()


def test_launch_builds_command(env):
    url = "http://bridge.example.invalid:8000"
    with patch("dreamference.chat.docker_bridge.DockerBridge.container_vllm_url", return_value=url):
        assert OpenHandsRunner(CONFIG).run_session() == 0
    env.installer.pull_image_if_missing.assert_called_once()
    env.sub.run.assert_called_once()
    cmd = env.sub.call.call_args.args[0]
    assert cmd[:3] == ["docker", "run", "--rm"]
    assert "LLM_MODEL=openai/served-model" in cmd
    assert f"LLM_BASE_URL={url}" in cmd
    assert f"{env.cwd}:/opt/workspace_base" in cmd
    assert f"127.0.0.1:{mod.OPENHANDS_HOST_PORT}:3000" in cmd
    # After the image, the command that switches its statistics off (test_container_telemetry_opt_out).
    assert cmd[cmd.index(mod.OPENHANDS_IMAGE) + 1 :][:3] == ["sh", "-c", mod.START_SCRIPT]


def test_remote_server_gets_a_nonsecret_client_key(env, monkeypatch):
    from dreamference.node.service_key import ServiceKey

    monkeypatch.setenv("LLM_API_KEY", "fixture-ambient")
    ServiceKey.write("sk-ragon-fixture-local")
    assert OpenHandsRunner(CONFIG).run_session() == 0
    launch = env.sub.call.call_args
    args = launch.args[0]
    assert "LLM_API_KEY" in args
    value = launch.kwargs["env"]["LLM_API_KEY"]
    assert value and value not in ("fixture-ambient", ServiceKey.read())


def test_keyless_loopback_launches_with_the_plain_bridge(env, monkeypatch, capsys):
    config = SimpleNamespace(vllm_host="http://localhost:8123", model="m")
    monkeypatch.setenv("LLM_API_KEY", "fixture-ambient")
    monkeypatch.setattr(
        "dreamference.chat.docker_bridge.DockerBridge.gateway", lambda: "bridge.test"
    )
    assert OpenHandsRunner(config).run_session() == 0
    launch = env.sub.call.call_args
    args = launch.args[0]
    assert "LLM_BASE_URL=http://bridge.test:8123/v1" in args
    assert "LLM_API_KEY" in args and launch.kwargs["env"]["LLM_API_KEY"] == "unused"
    assert not any("ragon-model-ca.pem" in arg for arg in args[: args.index(mod.OPENHANDS_IMAGE)])
    message = capsys.readouterr().out.lower()
    assert "gated" in message and "service key" in message


def test_local_key_without_its_ca_refuses_launch(env, capsys):
    from dreamference.node.service_key import ServiceKey

    ServiceKey.write("sk-ragon-fixture-local")
    config = SimpleNamespace(vllm_host="http://localhost:8000", model="m")
    assert OpenHandsRunner(config).run_session() == 1
    assert "ca certificate" in capsys.readouterr().out.lower()
    env.sub.run.assert_not_called()
    env.sub.call.assert_not_called()


def test_oserror_on_launch_returns_one(env, capsys):
    env.sub.call.side_effect = OSError("no docker")
    with patch("dreamference.chat.docker_bridge.DockerBridge.container_vllm_url", return_value="u"):
        assert OpenHandsRunner(CONFIG).run_session() == 1
    assert "no docker" in capsys.readouterr().out


def test_exit_code_is_propagated(env):
    env.sub.call.return_value = 7
    with patch("dreamference.chat.docker_bridge.DockerBridge.container_vllm_url", return_value="u"):
        assert OpenHandsRunner(CONFIG).run_session() == 7


def test_the_container_gets_the_service_key_of_the_node_not_a_placeholder(env, monkeypatch):
    """#3994: the model gate refuses a fixed placeholder as an invalid credential."""
    from dreamference.vllm_server.model_gate_tls import ModelGateTls

    monkeypatch.setattr(ServiceKey, "read", classmethod(lambda cls: "sk-ragon-node-key"))
    ModelGateTls.ensure()
    config = SimpleNamespace(vllm_host="http://localhost:8000", model="m")
    assert OpenHandsRunner(config).run_session() == 0
    call = env.sub.call.call_args
    cmd = call.args[0]
    assert not any("gb10-local-token" in word for word in cmd)
    assert not any("sk-ragon-node-key" in word for word in cmd)  # never on the command line
    assert cmd[cmd.index("LLM_API_KEY") - 1] == "-e"  # passed by name, read from the environment
    assert call.kwargs["env"]["LLM_API_KEY"] == "sk-ragon-node-key"


def _run_bundle_step(args, ca, workspace):
    """Run the image command with its filesystem paths mapped into the fixture."""
    from dreamference.vllm_server.model_gate_tls import CA_CERT, ModelGateTls

    system_roots = ModelGateTls.ensure(workspace / "system", names=["system.test"]) / CA_CERT
    # uvicorn is the next process in the real image. Only the shell startup is under test here.
    server = workspace / "uvicorn"
    server.write_text("#!/bin/sh\nexit 0\n")
    server.chmod(0o755)
    command = args[args.index(mod.OPENHANDS_IMAGE) + 1 :]
    command[2] = command[2].replace("/etc/ssl/certs/ca-certificates.crt", "system/" + CA_CERT)
    command[2] = command[2].replace("/app/", "./")
    bundle = workspace / "ragon-model-roots.pem"
    subprocess.run(
        command,
        cwd=workspace,
        env={
            "PATH": os.pathsep.join((str(workspace), os.defpath)),
            "RAGON_MODEL_CA": str(ca),
            "SSL_CERT_FILE": str(bundle),
        },
        check=True,
        timeout=10,
    )
    assert bundle.read_bytes() == system_roots.read_bytes() + ca.read_bytes()
    return bundle


@pytest.mark.parametrize("live", ["tls"], indirect=True)
def test_local_container_authenticates_over_verified_tls(env, live, monkeypatch):  # noqa: F811
    import http.client
    import socket
    import ssl
    from secrets import token_hex
    from urllib.parse import urlsplit

    from dreamference.node.service_key import ServiceKey
    from dreamference.vllm_server.model_gate_tls import CA_CERT, ModelGateTls

    enforce(live, True)
    store = live["store"]
    store.create_user("fixture", token_hex(24))
    ServiceKey.write(store.mint_key("fixture"))
    config = SimpleNamespace(vllm_host=f"http://localhost:{live['port']}", model="m")
    assert OpenHandsRunner(config).run_session() == 0
    args = env.sub.call.call_args.args[0]
    settings = env.sub.call.call_args.kwargs.get("env", {})
    endpoint = urlsplit(
        next(arg.split("=", 1)[1] for arg in args if arg.startswith("LLM_BASE_URL="))
    )
    assert endpoint.scheme == "https"
    assert f"{endpoint.hostname}:host-gateway" in args
    ca = ModelGateTls.directory() / CA_CERT
    assert f"{ca}:/run/ragon-model-ca.pem:ro" in args
    assert "RAGON_MODEL_CA=/run/ragon-model-ca.pem" in args
    assert "SSL_CERT_FILE=/tmp/ragon-model-roots.pem" in args
    assert "REQUESTS_CA_BUNDLE=/tmp/ragon-model-roots.pem" in args
    assert "LLM_API_KEY" in args
    assert all(settings["LLM_API_KEY"] not in arg for arg in args)
    # Resolve Docker's added host inside this fixture while retaining its real TLS name.
    resolve = socket.getaddrinfo

    def resolve_gateway(host, *args, **kwargs):
        return resolve("127.0.0.1" if host == endpoint.hostname else host, *args, **kwargs)

    monkeypatch.setattr(socket, "getaddrinfo", resolve_gateway)
    # The Linux image runs sh. Native Windows still exercises the verified gate exchange.
    roots = _run_bundle_step(args, ca, env.cwd) if os.name == "posix" else ca
    context = ssl.create_default_context(cafile=str(roots))
    client = http.client.HTTPSConnection(
        endpoint.hostname, endpoint.port, context=context, timeout=5
    )
    Engine.release.set()
    try:
        client.request(
            "POST",
            endpoint.path + "/chat/completions",
            body=b"{}",
            headers={"Authorization": "Bearer " + settings["LLM_API_KEY"]},
        )
        response = client.getresponse()
        assert response.status == 200 and b"data: one" in response.read()
        assert any("request user=fixture" in line for line in live["lines"])
    finally:
        client.close()
