"""Exercise the native node listeners on CPU using the release's binaries and shared service code."""

import base64
import hashlib
import json
import os
import re
import shutil
import signal
import socket
import ssl
import subprocess
import sys
import time
from contextlib import ExitStack, contextmanager
from http.server import ThreadingHTTPServer
from pathlib import Path
from queue import Queue
from threading import Thread

import pytest
import yaml

from tests.test_cluster_certificates import NODE, authority, nodes, primary  # noqa: F401 - fixtures
from tests.test_service_port_conflicts import (
    DEADLINE,
    LOCAL,
    REMEDY,
    MissingAdviceError,
    StillServingError,
    accepting,
    assert_session_gone,
    certificate,
    fixed_port,
    pair,
)


def executable(variable, built_example):
    path = os.environ.get(variable)
    if not path:
        pytest.skip(f"set {variable} to the binary built from the checkout")
    assert Path(path).is_file(), path
    return built_example(path)


def result(command, port, tmp_path, companion=None):
    """The holder stays in the pytest process; never count a fixture error as xfail."""
    env = dict(
        os.environ,
        HOME=str(tmp_path),
        CODEX_HOME=str(tmp_path / "profile"),
        XDG_CONFIG_HOME=str(tmp_path / "config"),
        XDG_DATA_HOME=str(tmp_path / "data"),
    )
    env.pop("RAGON_NODE_SERVICE", None)
    (tmp_path / "profile").mkdir(exist_ok=True)
    with ExitStack() as stack:
        if command[1:2] == ["chat"]:
            from tests.test_messenger_round_trip import endpoint

            gate, _ = stack.enter_context(endpoint(slow=False))
            env["DREAMFERENCE_VLLM_HOST"] = f"http://{LOCAL}:{gate.server_port}"
        return collect_exit(command, env, port, tmp_path, companion)


def collect_exit(command, env, port, tmp_path, companion):
    with subprocess.Popen(
        command,
        env=env,
        cwd=tmp_path,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        start_new_session=True,
    ) as child:
        try:
            output, _ = child.communicate(timeout=DEADLINE)
        except subprocess.TimeoutExpired:
            serving = companion is not None and accepting(companion)
            os.killpg(child.pid, signal.SIGKILL)
            output, _ = child.communicate(timeout=DEADLINE)
            assert str(port) in output and "in use" in output.lower(), output
            if companion is not None:
                assert serving, output
            raise StillServingError(
                f"port {port} refused, companion accepting={serving}: {output}"
            ) from None
    assert child.returncode > 0, (child.returncode, output)
    assert_session_gone(child.pid)
    assert re.search(
        r"in use|not free|taken|addrinuse|cannot bind loopback speech port", output, re.I
    ), output
    assert not list(tmp_path.rglob("*.pid")), output
    assert not list(tmp_path.rglob("*.sock")), output
    if companion is not None:
        with socket.socket() as probe:
            probe.bind((LOCAL, companion))
    return output


def advice(output, port):
    if not re.search(rf"\b{port}\b", output) or not REMEDY.search(output):
        raise MissingAdviceError(output)


@pytest.mark.xfail(
    strict=True, raises=MissingAdviceError, reason="bug #4867: bind error lacks recovery guidance"
)
@pytest.mark.parametrize("service", ["names", "search", "watch", "native-advisor"])
def test_native_listener_conflict(tmp_path, built_example, service):
    with socket.socket() as holder:
        holder.bind((LOCAL, 0))
        holder.listen()
        port = holder.getsockname()[1]
        address = f"{LOCAL}:{port}"
        if service == "names":
            command = [
                executable("RAGON_NAMES_SERVICE_BINARY", built_example),
                "--listen",
                address,
                "--zone",
                "names.test",
                "--data",
                str(tmp_path / "names"),
            ]
        elif service == "search":
            command = [
                executable("RAGON_SEARCH_SERVICE_BINARY", built_example),
                "--listen",
                address,
            ]
        elif service == "watch":
            command = [
                executable("RAGON_CLUSTER_NODE", built_example),
                str(tmp_path),
                "watch",
                address,
            ]
        else:
            binary = executable("RAGON_CLUSTER_NODE", built_example)
            for name in ("pair", "run", "link"):
                (tmp_path / name).mkdir()
            (tmp_path / "pair/state.json").write_text("")
            engine = tmp_path / "engine"
            engine.write_text("#!/bin/sh\ntouch engine-started\n")
            engine.chmod(0o700)
            stage = {
                "engine": str(engine),
                "build": hashlib.sha256(engine.read_bytes()).hexdigest(),
                "manifest": "m1",
                "split": "24",
                "node": "a" * 32,
            }
            (tmp_path / "link/stage.json").write_text(json.dumps(stage))
            command = [binary, str(tmp_path), "advisor", str(port)]
        output = result(command, port, tmp_path)
        if service == "native-advisor":
            assert not (tmp_path / "engine-started").exists()
            assert json.loads((tmp_path / "pair/state.json").read_text())["state"] == "stopped"
        advice(output, port)


@pytest.mark.xfail(
    strict=True,
    raises=StillServingError,
    reason="bug #4866: service remains active after a bind conflict",
)
@pytest.mark.parametrize("held", ["model", "link"])
def test_native_doors_unwind_together(held, request, built_example, tmp_path):
    binary = executable("RAGON_CLUSTER_NODE", built_example)
    node = request.getfixturevalue("nodes")[NODE]
    assert node.certify() == ""
    (node.folder / "paired").touch()
    with pair(1) as (first, second):
        model, link = first.getsockname()[1], second.getsockname()[1]
        holder, companion = (first, second) if held == "model" else (second, first)
        port, free = holder.getsockname()[1], companion.getsockname()[1]
        companion.close()
        cmd = [
            binary,
            str(node.kept),
            "doors-once",
            str(model),
            str(link),
            "1",
            "fixture",
            "build",
            str(free),
        ]
        child = subprocess.run(cmd, cwd=tmp_path, capture_output=True, text=True, timeout=DEADLINE)
        assert child.returncode == 0, child.stderr
        assert str(port) in child.stdout and "in use" in child.stdout.lower(), child.stdout
        if "companion retained" in child.stdout:
            raise StillServingError(child.stdout)
        assert "companion released" in child.stdout
        advice(child.stdout, port)


def chat_command(service, binary, port, home):
    data = home / "chat"
    data.mkdir()
    if service == "telegram":
        return [binary, "chat", "telegram", "serve", "--port", port, "--data-dir", data]
    if service in {"matrix-bridge", "matrix-homeserver"}:
        kind = service.removeprefix("matrix-")
        args = [binary, "chat", "serve", "--matrix-node", kind, port, data, home / "state"]
        if kind == "homeserver":
            args.append(home / "unused-homeserver")
        return args
    assert service == "chat-hooks"
    remote = home / ".config/dreamference/remote"
    remote.mkdir(parents=True)
    certificate(home)
    (remote / "hooks.json").write_text(json.dumps({"enabled": True, "port": int(port)}))
    shutil.copyfile(home / "tls/server.pem", remote / "hooks_cert.pem")
    shutil.copyfile(home / "tls/server.key", remote / "hooks_key.pem")
    secret = remote / "hooks_secret"
    secret.write_text("a" * 43)
    secret.chmod(0o600)
    return [binary, "chat", "serve"]


@pytest.mark.xfail(
    strict=True, raises=MissingAdviceError, reason="bug #4867: bind error lacks recovery guidance"
)
@pytest.mark.parametrize(
    "service",
    [
        "web",
        "web-lan",
        "telegram",
        "matrix-bridge",
        "matrix-homeserver",
        "chat-hooks",
        "signal",
        "image-search",
        "voice",
    ],
)
def test_native_sidecar_conflict(service, tmp_path, built_example):
    standalone = {
        "signal": "RAGON_SIGNAL_BINARY",
        "image-search": "RAGON_IMAGE_SEARCH_BINARY",
        "voice": "RAGON_VOICE_BINARY",
    }
    binary = executable(standalone.get(service, "RAGON_TEST_BIN"), built_example)
    with socket.socket() as holder:
        holder.bind((LOCAL, 0))
        holder.listen()
        port = holder.getsockname()[1]
        number = str(port)
        if service.startswith("web"):
            command = [binary, "web", "serve", "--port", number]
            if service == "web-lan":
                config = tmp_path / ".config/dreamference/node-advertise.json"
                config.parent.mkdir(parents=True)
                config.write_text(json.dumps({"advertise": True, "web": True}))
                command.append("--lan")
        elif service == "signal":
            command = [binary, "sidecar", "--state", tmp_path, "--port", number]
        elif service == "image-search":
            command = [binary, "serve", "--port", number, "--home", tmp_path]
        elif service == "voice":
            command = [binary, "--port", number, "--data", tmp_path, "--device", "cpu"]
        else:
            command = chat_command(service, binary, number, tmp_path)
        advice(result(command, port, tmp_path), port)


@pytest.mark.xfail(
    strict=True, raises=MissingAdviceError, reason="bug #4867: bind error lacks recovery guidance"
)
@pytest.mark.parametrize("held", ["public", "tunnel"])
def test_relay_unwinds_on_port_conflict(held, tmp_path, built_example):
    binary = executable("RAGON_KAKAO_RELAY_BINARY", built_example)
    certificate(tmp_path)
    with pair(1) as (public, tunnel):
        first, second = public.getsockname()[1], tunnel.getsockname()[1]
        holder, companion = (public, tunnel) if held == "public" else (tunnel, public)
        occupied, free = holder.getsockname()[1], companion.getsockname()[1]
        companion.close()
        settings = tmp_path / "relay.conf"
        settings.write_text(
            f'domain = "relay.example.test"\npublic_listen = "{LOCAL}:{first}"\n'
            f'tunnel_listen = "{LOCAL}:{second}"\ncert = "{tmp_path / "tls/server.pem"}"\n'
            f'key = "{tmp_path / "tls/server.key"}"\nstate = "{tmp_path / "registry"}"\n'
            "[features]\nmessenger_groups = true\n"
        )
        advice(result([binary, str(settings)], occupied, tmp_path, free), occupied)


@pytest.mark.xfail(
    strict=True, raises=MissingAdviceError, reason="bug #4867: bind error lacks recovery guidance"
)
@pytest.mark.own_lan_address
def test_matrix_sidecar_health_conflict(tmp_path, built_example, request):
    from dreamference.vllm_server.model_gate_tls import ModelGateTls
    from tests.conftest import own_lan_address, reach_own_lan_address
    from tests.test_messenger_round_trip import BOT, MessengerEndpoint

    binary = executable("RAGON_TEST_BIN", built_example)
    # This legacy CLI accepts only a unicast interface outside loopback. Its homeserver
    # stand-in must be on this machine so the fixture never sends its credential elsewhere.
    overlay = own_lan_address()
    if not overlay:
        pytest.skip("standalone Matrix sidecar needs a local non-loopback interface")
    name = "matrix.example.test"
    tls = ModelGateTls.ensure(tmp_path / "tls", [name])
    with (
        ThreadingHTTPServer((overlay, 0), MessengerEndpoint) as homeserver,
        socket.socket() as holder,
    ):
        homeserver.inbox = Queue()
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(tls / "server.pem", tls / "server.key")
        homeserver.socket = context.wrap_socket(homeserver.socket, server_side=True)
        client_port = homeserver.server_port
        (tmp_path / "matrix.json").write_text(
            json.dumps(
                {
                    "homeserver": f"https://{name}:{client_port}",
                    "server_name": name,
                    "ca_file": str(tls / "ca.pem"),
                    "user_id": BOT,
                    "access_token": "fixture",
                }
            )
        )
        holder.bind((LOCAL, 0))
        holder.listen()
        port = holder.getsockname()[1]
        server = Thread(target=homeserver.serve_forever)
        server.start()
        try:
            with reach_own_lan_address(request, client_port):
                command = [
                    binary,
                    "chat",
                    "serve",
                    "--matrix-sidecar",
                    str(port),
                    str(tmp_path),
                    f"{overlay}:{client_port}",
                ]
                advice(result(command, port, tmp_path), port)
        finally:
            homeserver.shutdown()
            server.join(timeout=DEADLINE)


@contextmanager
def free_port():
    with socket.socket() as holder:
        holder.bind((LOCAL, 0))
        holder.listen()
        yield holder


def shipped_listener_ports():
    folder = Path(__file__).resolve().parents[1] / "ragon-rs/supervisor/sidecars"
    for path in sorted(folder.glob("*.json")):
        descriptor = json.loads(path.read_text())
        for spec in descriptor.get("ports", []):
            yield pytest.param(path, spec["name"], id=f"{path.stem}-{spec['name']}")


@pytest.mark.parametrize(("descriptor", "port_name"), shipped_listener_ports())
def test_supervisor_refuses_occupied_sidecar_port(descriptor, port_name, tmp_path, built_example):
    binary = executable("RAGON_CLUSTER_NODE", built_example)
    service = json.loads(descriptor.read_text())
    target = next(port for port in service["ports"] if port["name"] == port_name)
    state = tmp_path / "state"
    state.mkdir()
    folder = tmp_path / "descriptors"
    folder.mkdir()
    shutil.copyfile(descriptor.parent / "policy.json", folder / "policy.json")
    shutil.copyfile(descriptor, folder / descriptor.name)
    fixed = target.get("advertise") == "forge-ssh"
    with fixed_port(target["port"]) if fixed else free_port() as holder:
        port = holder.getsockname()[1]
        settings = {service["id"]: {"enabled": True, "ports": {port_name: port}}}
        (tmp_path / "sidecars.json").write_text(json.dumps(settings))
        output = result([binary, str(tmp_path), "sidecar-start", service["id"]], port, tmp_path)
        assert str(port) in output
        assert ("free it" if fixed else f'"{port_name}" to another port') in output, output
        cards = json.loads((state / "sidecars-state.json").read_text())
        [card] = cards
        assert card["id"] == service["id"] and not card["running"], card
        assert card["state"] == "stopped" and card["pid"] is None, card
        assert str(port) in card["reason"] and "refused" in card["reason"], card


def configure_public_web(home, name):
    from dreamference.vllm_server.model_gate_tls import ModelGateTls

    config = home / ".config/dreamference"
    credential = config / "remote/public/route-secret"
    credential.parent.mkdir(parents=True)
    credential.write_bytes(os.urandom(32).hex().encode())
    credential.chmod(0o600)
    settings = config / "web-public.toml"
    settings.write_text(f'enabled = true\nname = "{name}"\nstaging = true\n')
    permit = settings.with_suffix(".resume")
    permit.write_text("1")
    for path in (settings, permit):
        path.chmod(0o600)
    tls = ModelGateTls.ensure(home / "tls", [name])
    serving = config / "web-public/staging" / name / "serving.pem"
    serving.parent.mkdir(parents=True)
    serving.write_bytes((tls / "server.key").read_bytes() + (tls / "server.pem").read_bytes())
    serving.chmod(0o600)


@pytest.mark.xfail(
    strict=True, raises=MissingAdviceError, reason="bug #4867: bind error lacks recovery guidance"
)
@pytest.mark.parametrize("held", ["tls", "http"])
def test_public_web_port_conflict(held, tmp_path, built_example):
    binary = executable("RAGON_WEB_SIDECAR_EXAMPLE", built_example)
    configure_public_web(tmp_path, "page.example.test")
    with pair(1) as (tls, http):
        first, second = tls.getsockname()[1], http.getsockname()[1]
        holder, companion = (tls, http) if held == "tls" else (http, tls)
        occupied, free = holder.getsockname()[1], companion.getsockname()[1]
        companion.close()
        cmd = [binary, "public-ports", f"{LOCAL}:{first}", f"{LOCAL}:{second}"]
        advice(result(cmd, occupied, tmp_path, free), occupied)


@pytest.mark.xfail(
    strict=True, raises=MissingAdviceError, reason="bug #4867: bind error lacks recovery guidance"
)
def test_native_accounts_forwarder_port_conflict(tmp_path, built_example):
    binary = executable("RAGON_WEB_SIDECAR_EXAMPLE", built_example)
    certificate(tmp_path)
    config = tmp_path / ".config/dreamference"
    config.mkdir(parents=True)
    (config / "node-advertise.json").write_text(
        json.dumps(
            {
                "advertise": True,
                "web": True,
                "primary": "node-p1",
                "primary_url": "https://primary.example.test:8000",
            }
        )
    )
    pin = tmp_path / "profile/nodes/node-p1"
    pin.mkdir(parents=True)
    shutil.copyfile(tmp_path / "tls/ca.pem", pin / "ca.pem")
    with socket.socket() as holder:
        holder.bind((LOCAL, 0))
        holder.listen()
        port = holder.getsockname()[1]
        advice(result([binary, "accounts-forward", f"{LOCAL}:{port}"], port, tmp_path), port)


@pytest.mark.xfail(
    strict=True,
    raises=StillServingError,
    reason="bug #4866: service remains active after a bind conflict",
)
def test_web_startup_with_occupied_public_http(tmp_path, built_example):
    """The CLI owns both the main listener and the optional public page."""
    binary = executable("RAGON_TEST_BIN", built_example)
    configure_public_web(tmp_path, "page.example.test")
    # public_wiring::start uses the enrolled tunnel's fixed HTTP port.
    with fixed_port(3480), socket.socket() as local:
        local.bind((LOCAL, 0))
        front = local.getsockname()[1]
        local.close()
        output = result([binary, "web", "serve", "--port", str(front)], 3480, tmp_path, front)
        advice(output, 3480)


@pytest.mark.skipif(sys.platform != "linux", reason="uses systemd's private state directory")
@pytest.mark.xfail(
    strict=True,
    raises=StillServingError,
    reason="bug #4866: service remains active after a bind conflict",
)
def test_watchdog_with_occupied_status_port(tmp_path, built_example):
    """Releasing the held port distinguishes an actual retry from an unrelated startup delay."""
    binary = executable("RAGON_PRIMARY_WATCHDOG_BINARY", built_example)
    if os.geteuid() == 0:
        pytest.skip("watchdog drills run as an ordinary account with repairs unavailable")
    state = tmp_path / "state"
    state.mkdir(mode=0o700)
    install = state / "install.json"
    install.write_text(json.dumps({"home": str(tmp_path)}))
    install.chmod(0o600)
    config = tmp_path / ".config/dreamference/config.toml"
    config.parent.mkdir(parents=True)
    config.write_text("[features]\nprimary_watchdog = true\n")
    env = dict(os.environ, HOME=str(tmp_path), STATE_DIRECTORY=str(state))
    with fixed_port(3197) as holder:
        with subprocess.Popen(
            [binary, "run"],
            cwd=tmp_path,
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        ) as child:
            output = watchdog_exit(child, holder)
        assert child.returncode > 0 and "in use" in output.lower(), output
        assert not list(tmp_path.rglob("*.pid")) and not list(tmp_path.rglob("*.sock"))
        advice(output, 3197)


def watchdog_exit(child, holder):
    try:
        output, _ = child.communicate(timeout=DEADLINE)
        return output
    except subprocess.TimeoutExpired:
        holder.close()
    try:
        limit = time.monotonic() + DEADLINE
        while time.monotonic() < limit and child.poll() is None:
            if accepting(3197):
                raise StillServingError("watchdog retried status port 3197 after the holder left")
            time.sleep(0.1)
        pytest.fail("watchdog stayed alive but did not serve its status port after release")
    finally:
        if child.poll() is None:
            child.kill()
        child.communicate(timeout=DEADLINE)


def netbird_config(tmp_path, ports):
    from dreamference.remote.remote_control_plane import RemoteControlPlane

    certificate(tmp_path)
    data = tmp_path / "data"
    data.mkdir()
    key = base64.b64encode(os.urandom(32)).decode("ascii")
    config = yaml.safe_load(RemoteControlPlane.render_config("localhost", "fixture", key))
    server = config["server"]
    server["listenAddress"] = f"{LOCAL}:{ports['control']}"
    server["healthcheckAddress"] = f"{LOCAL}:{ports['health']}"
    server["metricsPort"] = ports["metrics"]
    server["dataDir"] = str(data)
    server["tls"] = {
        "certFile": str(tmp_path / "tls/server.pem"),
        "keyFile": str(tmp_path / "tls/server.key"),
    }
    path = tmp_path / "config.yaml"
    path.write_text(yaml.safe_dump(config))
    return path


@pytest.mark.xfail(
    strict=True, raises=MissingAdviceError, reason="bug #4867: bind error lacks recovery guidance"
)
@pytest.mark.parametrize("held", ["control", "health", "metrics"])
def test_netbird_control_plane_conflict(held, tmp_path, built_example, monkeypatch):
    binary = executable("RAGON_NETBIRD_SERVER_BINARY", built_example)
    monkeypatch.setenv("NB_DISABLE_GEOLOCATION", "true")
    with ExitStack() as stack:
        sockets = {}
        ports = {}
        for role in ("control", "health", "metrics"):
            sock = stack.enter_context(socket.socket())
            sock.bind((LOCAL, 0))
            sock.listen()
            sockets[role] = sock
            ports[role] = sock.getsockname()[1]
        path = netbird_config(tmp_path, ports)
        for role, sock in sockets.items():
            if role != held:
                sock.close()
        companion = ports["health" if held == "control" else "control"]
        output = result([binary, "--config", str(path)], ports[held], tmp_path, companion)
    for port in ports.values():
        with socket.socket() as probe:
            probe.bind((LOCAL, port))
    advice(output, ports[held])
