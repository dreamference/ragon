"""Start the product listeners against kernel-owned conflicts in an isolated home."""

import errno
import ipaddress
import json
import os
import random
import re
import runpy
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, contextmanager
from functools import partial
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import pytest

from dreamference.config.ports import NODE_LINK_PORT_OFFSET
from dreamference.vllm_server.adapter_start import AdapterStart
from tests.port_claims import claim_port, mark_if_free

if __name__ != "__main__":
    from tests.test_advisor_real import box  # noqa: F401 - shared setup fixture

LOCAL = socket.gethostbyname("localhost")
BRIDGE = str(ipaddress.ip_address(LOCAL) + 1)
DEADLINE = 10
REMEDY = re.compile(
    r"\b(choose|select|stop|release|change|specify|retry|try|instead|ss|lsof)\b|\bfree (?:the|this|up)\b",
    re.I,
)


class StartupReportedError(AssertionError):
    """The startup caller proceeded despite the occupied port."""


class MissingAdviceError(AssertionError):
    """The service encountered the conflict but did not give an actionable error."""


class StillServingError(AssertionError):
    """The process did not unwind after reaching the occupied port."""


def module(name, *args):
    sys.argv = [name, *map(str, args)]
    runpy.run_module(name, run_name="__main__")


def run_child(service, port, front, span, windows_bind=0):
    """Record actual bind attempts separately from the service's own diagnostics."""
    root = Path.cwd()
    tls = Path.home() / ".local/share/dreamference/cluster-tls"

    def record(event, args):
        if event == "socket.bind" and isinstance(args[1], tuple):
            sock, (host, number, *_) = args
            if span and number == 0:
                # Linux IP_LOCAL_PORT_RANGE, confined to this socket (since 6.3).
                sock.setsockopt(socket.IPPROTO_IP, 51, struct.pack("=I", span))
            with (root / "binds").open("a") as out:
                print(host, number, file=out)

    if windows_bind:
        from dreamference.config import port_claim

        bind = socket.socket.bind

        def winsock_bind(sock, address):
            try:
                return bind(sock, address)
            except OSError as error:
                if address[1] != port or error.errno != errno.EADDRINUSE:
                    raise
                # WSAEACCES (10013) maps to PermissionError on Windows.
                raise PermissionError(errno.EACCES, "[WinError 10013] access denied") from error

        socket.socket.bind = winsock_bind
        port_claim.sys = SimpleNamespace(platform="win32")

    sys.addaudithook(record)
    if service.startswith(("advisor", "gate", "accounts")):
        run_front(service, port, front, root, tls)
    else:
        run_sidecar(service, port, front, root)


def run_front(service, port, front, root, tls):
    if service == "gate-bridge":
        from dreamference.vllm_server.model_gate_door import ModelGateDoor

        ModelGateDoor.docker_gateways = staticmethod(lambda: {BRIDGE: f"{BRIDGE}/32"})
    if service.startswith("advisor"):
        stage = [
            "stage",
            "--peer",
            f"localhost:{port}",
            "--link-key",
            "key",
            "--link-peers",
            "peers",
        ]
        module(
            "dreamference.advisor.http_server",
            "--stage-argv",
            json.dumps(stage),
            "--ckpt",
            root,
            "--root",
            root,
            "--port",
            front,
        )
    elif service.startswith("gate"):
        options = (
            ["--link", f"{LOCAL}:{port}", "--cluster-tls", tls] if service == "gate-link" else []
        )
        if service == "gate-bridge":
            options = ["--local-only"]
        if service == "gate-tls":
            options = ["--tls", Path.home() / "tls"]
        module(
            "dreamference.vllm_server.model_gate_service",
            "--listen",
            f"{LOCAL}:{front}",
            "--upstream",
            f"{LOCAL}:1",
            "--state",
            root,
            *options,
        )
    elif service.startswith("accounts"):
        extra = (
            ["--secondary", "--primary-url", "https://localhost"]
            if service == "accounts-secondary"
            else []
        )
        module(
            "dreamference.accounts.accounts_service",
            "--port",
            port,
            "--store",
            root / "accounts.db",
            *extra,
        )


def run_sidecar(service, port, front, root):
    if service == "diffusion":
        from dreamference.vllm_server import diffusion_openai_service as diffusion

        os.environ.update({diffusion.MODEL_ID_ENV: str(root), diffusion.PORT_ENV: str(port)})
        with patch.object(diffusion.DiffusionModelRunner, "load"):  # no weights or GPU
            diffusion.main()
    elif service == "speech":
        module("dreamference.chat.speech_native", "--port", port)
    elif service == "gmail":
        from dreamference.chat.gmail_search_service import GmailSearchService

        GmailSearchService.serve(port)
    elif service == "images":
        from dreamference.chat.image_search_service import serve

        serve(port)
    elif service == "embedding":
        from dreamference.chat.embedding import limits, onnx_embedder

        with patch.object(limits, "PORT", port), patch.object(onnx_embedder, "OnnxEmbedder"):
            module("dreamference.chat.embedding", root)
    elif service.startswith("siglip"):
        from dreamference.chat import siglip_onnx_server as siglip

        for names in siglip.MODEL_FILE_NAMES:
            (root / names[0]).touch()
        extra = ["--image-search-port", str(port)] if service == "siglip-images" else []
        with patch.object(siglip.OnnxSiglipBackend, "load"):
            raise SystemExit(siglip.main(["--model-dir", str(root), "--port", str(front), *extra]))
    else:
        raise ValueError(service)


@contextmanager
def claimed_pair(offset, *, wildcard_second=False):
    """Claim both numbers through handoff, even after a holder is closed."""
    with ExitStack() as trials:
        for _ in range(100):
            first = trials.enter_context(claim_port(derived=offset == NODE_LINK_PORT_OFFSET))
            if offset != NODE_LINK_PORT_OFFSET and not mark_if_free(
                first + offset, trials, derived=False
            ):
                continue
            with ExitStack() as sockets:
                yield [
                    sockets.enter_context(socket.create_server((host, port)))
                    for host, port in (
                        (LOCAL, first),
                        ("" if wildcard_second else LOCAL, first + offset),
                    )
                ]
                return
    pytest.fail("could not claim adjacent test ports")


@contextmanager
def pair(offset):
    """Reserve both ports together, retrying collisions with parallel workers."""
    for _ in range(100):
        with ExitStack() as stack:
            first = stack.enter_context(socket.socket())
            # A large offset may never fit above the kernel's current ephemeral port.
            base = random.randrange(49152, 65536 - offset) if offset > 1 else 0
            if not bind_port(first, LOCAL, base):
                continue
            front = first.getsockname()[1]
            second = stack.enter_context(socket.socket())
            host = "" if offset == NODE_LINK_PORT_OFFSET else LOCAL
            if front + offset > 65535 or not bind_port(second, host, front + offset):
                continue
            first.listen()
            second.listen()
            yield first, second
            return
    pytest.fail("could not reserve a port pair for this worker")


def bind_port(sock, host, port):
    try:
        sock.bind((host, port))
    except OSError as error:
        if error.errno == errno.EADDRINUSE:
            return False
        raise
    return True


@contextmanager
def fixed_port(number):
    """Hold a port the product does not let a caller choose; suites on one machine take turns."""
    import fcntl

    turn = Path(tempfile.gettempdir()) / f"ragon-fixed-port-{number}.lock"
    with turn.open("a") as lock, socket.socket() as holder:
        fcntl.flock(lock, fcntl.LOCK_EX)
        holder.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        holder.bind((LOCAL, number))
        holder.listen()
        yield holder


def assert_session_gone(pid):
    """A child started with `start_new_session` leaves no process of its session behind."""
    if not Path("/proc/self/stat").exists():
        return
    assert not Path(f"/proc/{pid}").exists()
    for entry in Path("/proc").glob("[0-9]*/stat"):
        try:
            fields = entry.read_bytes().rsplit(b")", 1)[1].split()
        except (FileNotFoundError, ProcessLookupError, PermissionError):
            continue
        assert int(fields[3]) != pid, f"startup left a process in session {pid}"


def accepting(port):
    with socket.socket() as probe:
        probe.settimeout(1)
        return probe.connect_ex((LOCAL, port)) == 0


def certificate(home):
    from dreamference.vllm_server.model_gate_tls import ModelGateTls

    folder = ModelGateTls.ensure(home / "tls", ["localhost"])
    dest = home / ".local/share/dreamference/cluster-tls"
    dest.mkdir(parents=True)
    (dest / "node.pem").write_bytes(
        (folder / "server.key").read_bytes() + (folder / "server.pem").read_bytes()
    )
    (dest / "trust.pem").write_bytes((folder / "ca.pem").read_bytes())


def check_service(tmp_path, service, occupied, front, span=0, *, windows_bind=False):
    home = tmp_path / "home"
    home.mkdir()
    if service in {"advisor-link", "gate-link", "gate-tls"}:
        certificate(home)
    env = dict(
        os.environ,
        HOME=str(home),
        PYTHONPATH=str(Path(__file__).resolve().parents[1]),
        RAGON_DATA_DIR=str(home / "images"),
        HF_HUB_OFFLINE="1",
    )
    cmd = [
        sys.executable,
        "-m",
        "tests.test_service_port_conflicts",
        service,
        str(occupied),
        str(front),
        str(span),
        str(int(windows_bind)),
    ]
    with subprocess.Popen(
        cmd,
        cwd=tmp_path,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        start_new_session=True,
    ) as child:
        expired = False
        try:
            output, _ = child.communicate(timeout=DEADLINE)
        except subprocess.TimeoutExpired:
            expired = True
            serving = service in {"advisor-link", "gate-link", "gate-bridge"} and accepting(front)
            child.kill()
            output, _ = child.communicate(timeout=DEADLINE)

    target = 0 if span else occupied
    attempts = tmp_path / "binds"
    assert attempts.is_file(), output
    binds = [line.rsplit(" ", 1) for line in attempts.read_text().splitlines()]
    assert any(
        value == str(target) and (service != "gate-bridge" or host == BRIDGE)
        for host, value in binds
    ), (binds, output)
    if expired:
        assert serving, f"startup timed out without the companion accepting: {output}"
        raise StillServingError(
            f"{service} still running after {DEADLINE}s; first port accepting={serving}: {output}"
        )
    assert child.returncode > 0, (child.returncode, output)
    if front and front != occupied:
        with socket.socket() as reclaimed:
            reclaimed.bind((LOCAL, front))
    assert not list(tmp_path.rglob("*.pid")), output
    assert not list(tmp_path.rglob("*.sock")), output
    assert_session_gone(child.pid)
    output = "\n".join(line for line in output.splitlines() if not line.startswith(" "))
    conflict = re.search(
        r"in use|unavailable|cannot (bind|listen)|could not (bind|listen)|no .*port|no .*address",
        output,
        re.I,
    )
    if (
        not conflict
        or (span and not re.search(r"no free port|ephemeral ports?", output, re.I))
        or (not span and not re.search(rf"\b{occupied}\b", output))
        or not REMEDY.search(output)
    ):
        raise MissingAdviceError(
            f"{service} failed on port {target} without recovery instructions: {output}"
        )


@contextmanager
def occupied_service_port(service):
    """Match the address the selected product listener binds."""
    with socket.socket() as holder:
        host = "" if service in {"embedding", "gate-container", "gmail", "images"} else LOCAL
        holder.bind((host, 0))
        holder.listen()
        yield holder


def test_gmail_port_hold_matches_the_listener():
    from dreamference.chat.gmail_search_service import GmailSearchService
    from dreamference.chat.image_search_service import CONTAINER_BIND_HOST

    with occupied_service_port("gmail") as holder:
        host, port = holder.getsockname()
        assert host == CONTAINER_BIND_HOST
        with (
            pytest.raises(OSError) as conflict,
            GmailSearchService._http_server((host, port), None),
        ):
            pytest.fail("the server bound the occupied port")
        # Winsock can report WSAEACCES for a refused bind to this live listener.
        assert conflict.value.errno == errno.EADDRINUSE or (
            sys.platform == "win32" and getattr(conflict.value, "winerror", None) == 10013
        )


def test_advisor_ports_fit_together():
    from dreamference.advisor.advisor_link_server import BIND

    with pair(NODE_LINK_PORT_OFFSET) as (first, second):
        assert second.getsockname() == (BIND, first.getsockname()[1] + NODE_LINK_PORT_OFFSET)


@pytest.mark.parametrize(
    "service",
    [
        "advisor",
        "gate",
        "gate-tls",
        "accounts",
        "accounts-secondary",
        "diffusion",
        "gmail",
        "images",
        "embedding",
        "speech",
        "siglip",
    ],
)
def test_occupied_service_port(tmp_path, service):
    with occupied_service_port(service) as holder:
        port = holder.getsockname()[1]
        check_service(tmp_path, service, port, port)


@pytest.mark.parametrize(
    "service",
    [
        "advisor-link",
        "gate-link",
        "siglip-images",
    ],
)
def test_occupied_second_port(tmp_path, service):
    offset = NODE_LINK_PORT_OFFSET if service == "advisor-link" else 1
    wildcard_second = service in {"advisor-link", "siglip-images"}
    with claimed_pair(offset, wildcard_second=wildcard_second) as (first, holder):
        front, occupied = first.getsockname()[1], holder.getsockname()[1]
        first.close()
        check_service(tmp_path, service, occupied, front)


@pytest.mark.xfail(strict=True, raises=MissingAdviceError, reason="bug #7065: no Winsock advice")
@pytest.mark.parametrize("service", ["diffusion", "gmail", "images", "embedding", "siglip-images"])
def test_winsock_exclusive_port_reports_recovery_advice(tmp_path, service):
    if service == "siglip-images":
        with claimed_pair(1, wildcard_second=True) as (first, holder):
            front, occupied = first.getsockname()[1], holder.getsockname()[1]
            first.close()
            check_service(tmp_path, service, occupied, front, windows_bind=True)
    else:
        with occupied_service_port(service) as holder:
            port = holder.getsockname()[1]
            check_service(tmp_path, service, port, port, windows_bind=True)


@pytest.mark.parametrize("service", ["advisor", "gate"])
def test_auto_port_exhaustion(tmp_path, service):
    if not sys.platform.startswith("linux"):
        pytest.skip("requires Linux per-socket ephemeral port ranges")
    with pair(1) as (low, high):
        lower, upper = low.getsockname()[1], high.getsockname()[1]
        span = lower | (upper << 16)
        verify_exhaustion(span)
        check_service(tmp_path, service, lower, 0, span)


def verify_exhaustion(span):
    with socket.socket() as probe:
        try:
            probe.setsockopt(socket.IPPROTO_IP, 51, struct.pack("=I", span))
        except OSError as error:
            if error.errno == errno.ENOPROTOOPT:
                pytest.skip("kernel predates per-socket ephemeral port ranges")
            raise
        with pytest.raises(OSError) as exhausted:
            probe.bind((LOCAL, 0))
        assert exhausted.value.errno == errno.EADDRINUSE


@pytest.mark.skipif(sys.platform != "linux", reason="the Windows simulation runs on Linux")
def test_cluster_door_fixture_is_skipped_in_windows_simulation():
    result = subprocess.run(
        [
            sys.executable,
            "-m",
            "pytest",
            "-q",
            "-rs",
            "tests/test_service_port_conflicts.py::test_cluster_door_socket_activation",
        ],
        cwd=Path(__file__).resolve().parents[1],
        env={
            **os.environ,
            "PYTEST_ADDOPTS": "",
            "PYTEST_DISABLE_PLUGIN_AUTOLOAD": "1",
            "RAGON_TEST_SIMULATE_WINDOWS": "1",
        },
        capture_output=True,
        text=True,
        timeout=60,
    )
    output = result.stdout + result.stderr
    assert result.returncode == pytest.ExitCode.OK, output
    assert "SKIPPED [1]" in output and "do not exist on Windows" in output, output


def test_cluster_door_socket_activation(tmp_path, monkeypatch, capsys):
    """Use systemd's real socket activator for the unit, with no system manager changes."""
    from dreamference.cli.host_root_helper_cmds import HostRootHelperCommand
    from dreamference.node import cluster_door_setup as door

    activate = shutil.which("systemd-socket-activate")
    if activate is None:
        pytest.skip("systemd socket activation requires systemd")
    calls = []
    units = tmp_path / "units"
    units.mkdir()
    with socket.socket() as holder:
        holder.bind((LOCAL, 0))
        holder.listen()
        port = holder.getsockname()[1]
        monkeypatch.setattr(door, "DOOR_PORT", port)
        monkeypatch.setattr(door.ClusterDoorSetup, "unit_dir", units)
        monkeypatch.setattr(HostRootHelperCommand, "install", staticmethod(lambda: 0))
        monkeypatch.setenv("SUDO_USER", "fixture")
        monkeypatch.setattr(os, "geteuid", lambda: 0)
        # The dotted target lets the Windows collection guard recognize this POSIX-only fixture.
        monkeypatch.setattr("pwd.getpwnam", lambda _: SimpleNamespace(pw_dir=os.environ["HOME"]))

        def systemctl(*words):
            calls.append(words)
            if words == ("start", door.SOCKET_UNIT):
                unit = (units / door.SOCKET_UNIT).read_text()
                listen = re.search(r"^ListenStream=(.+)$", unit, re.M)[1]
                return subprocess.run(
                    [
                        activate,
                        "--listen",
                        listen,
                        sys.executable,
                        "-m",
                        "dreamference.node.cluster_door",
                    ],
                    timeout=DEADLINE,
                    capture_output=True,
                    text=True,
                )
            return subprocess.CompletedProcess(words, 0, "inactive", "")

        monkeypatch.setattr(door.ClusterDoorSetup, "systemctl", staticmethod(systemctl))
        assert door.ClusterDoorSetup.install_as_root() == 1
        output = capsys.readouterr().out
        assert str(port) in output and "shows what holds" in output
        assert ("start", door.SOCKET_UNIT) in calls
        assert all(words[0] not in {"enable", "restart"} for words in calls)
        assert not list(units.iterdir())


@pytest.mark.xfail(strict=True, reason="bug #7065: the stage fixture is not a Windows executable")
def test_advisor_setup_with_occupied_cluster_link(box, monkeypatch):
    from dreamference.advisor.state import AdvisorState

    one = box()
    which = shutil.which
    # Even on POSIX, the extensionless stage script is unavailable in this Windows fixture.
    monkeypatch.setattr(
        shutil, "which", lambda program: None if Path(program).name == "stage" else which(program)
    )
    certificate(Path.home())
    with claimed_pair(NODE_LINK_PORT_OFFSET, wildcard_second=True) as (first, link):
        front = first.getsockname()[1]
        first.close()
        one.engine.port = front
        one.engine.start_wait_s = DEADLINE
        status = one.service.setup(0, "peer")
        if status == 0:
            raise StartupReportedError(
                f"setup returned success while port {link.getsockname()[1]} was occupied"
            )
        assert not AdvisorState.read(one.root).installed
        assert one.engine._pid() is None
        assert str(link.getsockname()[1]) in "\n".join(one.lines)
        with socket.socket() as reclaimed:
            reclaimed.bind((LOCAL, front))


def test_server_start_with_occupied_gate(tmp_path, monkeypatch, capsys):
    """Run the actual gate entry point in place of its container, with weights offline."""
    from dreamference.vllm_server import model_gate
    from dreamference.vllm_server.model_gate import ModelGate
    from dreamference.vllm_server.vllm_server_manager import VLLMServerManager
    from tests.test_model_gate import _quiet_start

    run = subprocess.run
    start, remove = ModelGate.__dict__["start"], ModelGate.__dict__["remove"]
    from dreamference.hardware.model_downloader import ModelDownloader

    monkeypatch.setattr(
        ModelDownloader, "is_model_complete", staticmethod(lambda *args, **kw: True)
    )
    manager = VLLMServerManager()
    _quiet_start(monkeypatch, manager, gate_starts=False)
    monkeypatch.setattr(ModelGate, "start", start)
    monkeypatch.setattr(ModelGate, "remove", remove)
    monkeypatch.setattr(ModelGate, "stage_tls", classmethod(lambda cls: None))
    monkeypatch.setattr(ModelGate, "app_server_launcher", classmethod(lambda cls: None))
    monkeypatch.setattr(model_gate, "START_WAIT_S", 0.1)
    containers = set()
    log = ""
    engine_started = False

    def docker(command, **_):
        nonlocal log, engine_started
        if command[:2] == ["docker", "run"] and "--listen" in command:
            name = command[command.index("--name") + 1]
            containers.add(name)
            listen = command[command.index("--listen") + 1]
            child = run(
                [
                    sys.executable,
                    "-m",
                    "dreamference.vllm_server.model_gate_service",
                    "--listen",
                    listen,
                    "--upstream",
                    f"{LOCAL}:1",
                    "--state",
                    str(tmp_path),
                ],
                capture_output=True,
                text=True,
                timeout=DEADLINE,
            )
            assert child.returncode != 0 and "in use" in child.stderr.lower(), child.stderr
            log = child.stderr
        elif command[:2] == ["docker", "run"]:
            engine_started = True
        elif command[:3] == ["docker", "rm", "-f"]:
            containers.discard(command[3])
        return subprocess.CompletedProcess(
            command, 0, log if command[:2] == ["docker", "logs"] else "", ""
        )

    monkeypatch.setattr(subprocess, "run", docker)
    with occupied_service_port("gate-container") as holder:
        port = holder.getsockname()[1]
        try:
            manager.start_server(model="qwen3.8-27b-nvfp4-dflash2", port=port, background=False)
        except SystemExit as error:
            assert error.code != 0
        if engine_started:
            assert log, "fixture did not exercise the real gate bind"
            raise StartupReportedError(
                "server start launched an engine after the gate lost its port"
            )
        assert not containers
        assert str(port) in capsys.readouterr().out


class LateGateBindScopeError(AssertionError):
    """The late holder does not bind where the gate probes."""


def _bind_late_gate_holder(holder, port):
    from dreamference.vllm_server.model_gate import ModelGate

    gate_address = ModelGate.public_address()
    holder.bind((gate_address, port))
    holder.listen()
    bound_address = holder.getsockname()[0]
    if bound_address != gate_address:
        raise LateGateBindScopeError(
            f"late holder binds {bound_address}, gate probes {gate_address}"
        )


def _run_with_gate_start_failure(port, late_holder, containers, enabled, active, command, **_):
    status, stdout, stderr = 0, "", ""
    if command[:3] == ["docker", "rm", "-f"]:
        containers.discard(command[3])
        if late_holder is not None and command[3] == f"dreamference-vllm-{port}":
            _bind_late_gate_holder(late_holder, port)
    elif command[:2] == ["docker", "run"] and "--listen" in command:
        status, stderr = 1, "gate start failed"
    elif command[:2] == ["docker", "run"]:
        if late_holder is not None:
            pytest.fail("the engine tried to take the port after the gate lost it")
        raise subprocess.CalledProcessError(1, command)
    elif command[:2] == ["docker", "inspect"]:
        status = 1
    elif command[:2] == ["docker", "ps"]:
        stdout = "\n".join(sorted(containers))
    elif command[:2] == ["docker", "stop"]:
        containers.discard(command[2])
    elif command[:4] == ["systemctl", "--user", "disable", "--now"]:
        enabled.discard(command[-1])
        active.discard(command[-1])
    return subprocess.CompletedProcess(command, status, stdout, stderr)


def _late_gate_port_candidate():
    with socket.socket() as candidate:
        candidate.bind((LOCAL, 0))
        return candidate.getsockname()[1]


def _late_gate_test_port():
    from dreamference.config.port_claim import PortClaim
    from dreamference.vllm_server.model_gate import ENGINE_BIND_ADDRESS, ModelGate

    for _ in range(32):
        port = _late_gate_port_candidate()
        if not PortClaim.taken(ENGINE_BIND_ADDRESS, ModelGate.engine_port(port)):
            return port
    raise OSError(errno.EADDRINUSE, "no free gate and engine test port pair")


def test_late_gate_fixture_rejects_an_occupied_engine_port(claim, monkeypatch):
    from dreamference.vllm_server.model_gate import ENGINE_BIND_ADDRESS, ModelGate

    occupied, available = claim(derived=True), claim(derived=True)
    candidates = iter((occupied, available))
    monkeypatch.setattr(sys.modules[__name__], "_late_gate_port_candidate", candidates.__next__)
    with socket.socket() as listener:
        listener.bind((ENGINE_BIND_ADDRESS, ModelGate.engine_port(occupied)))
        listener.listen()
        assert _late_gate_test_port() == available


@pytest.mark.parametrize("late_bind", [True, False], ids=["late-bind", "engine-fallback"])
def test_late_gate_bind_failure_leaves_existing_shared_units_enabled(
    tmp_path, monkeypatch, capsys, late_bind
):
    """A refused bind or failed engine fallback leaves the running gate's shared units alone."""
    from dreamference.accounts import accounts_service
    from dreamference.node import gate_web_service
    from dreamference.vllm_server.model_gate import ModelGate
    from dreamference.vllm_server.vllm_server_manager import VLLMServerManager
    from tests.test_model_gate import _quiet_start

    manager = VLLMServerManager()
    start, remove = ModelGate.start, ModelGate.remove
    _quiet_start(monkeypatch, manager, gate_starts=False)
    monkeypatch.setattr(ModelGate, "start", start)
    monkeypatch.setattr(ModelGate, "remove", remove)
    monkeypatch.setattr(ModelGate, "stage_tls", classmethod(lambda cls: None))
    monkeypatch.setattr(ModelGate, "app_server_launcher", classmethod(lambda cls: None))

    units = {accounts_service.UNIT, gate_web_service.UNIT}
    enabled, active = units.copy(), units.copy()
    for service, unit in (
        (accounts_service.AccountsService, accounts_service.UNIT),
        (gate_web_service.GateWebService, gate_web_service.UNIT),
    ):
        monkeypatch.setattr(service, "unit_dir", classmethod(lambda cls: tmp_path))
        (tmp_path / unit).touch()

    with socket.socket() as existing, socket.socket() as late_holder:
        existing.bind((LOCAL, 0))
        existing.listen()
        existing_port = existing.getsockname()[1]
        port = _late_gate_test_port()
        live = {ModelGate.container_name(existing_port), f"dreamference-vllm-{existing_port}"}
        containers = live.copy()

        monkeypatch.setattr(
            subprocess,
            "run",
            partial(
                _run_with_gate_start_failure,
                port,
                late_holder if late_bind else None,
                containers,
                enabled,
                active,
            ),
        )
        ModelGate.require_ports(port)
        failure = SystemExit if late_bind else subprocess.CalledProcessError
        with pytest.raises(failure) as error:
            manager._launch(
                ["docker", "run", "image"],
                {
                    "port": port,
                    "hf_token": None,
                    "model": "qwen3.8-27b-nvfp4-dflash2",
                    "docker_image": "image",
                },
                revision=None,
                gate=True,
                background=False,
                prepared=AdapterStart(),
            )
        if late_bind:
            assert error.value.code == 1
        assert str(port) in capsys.readouterr().out
        assert containers == live
        if enabled != units or active != units:
            raise StartupReportedError(f"the running gate lost shared units: {units - active}")


@pytest.mark.parametrize(
    ("status", "names", "stopped"),
    [
        (0, "", True),
        (0, "dreamference-vllm-8000", True),
        # Its own gate, which docker did not stop.
        (0, "dreamference-gate-18001 dreamference-vllm-8000", False),
        (0, "dreamference-gate-8000", False),
        (1, "", False),
    ],
)
def test_a_failed_start_stops_shared_units_only_as_the_last_gate(
    monkeypatch, status, names, stopped
):
    """The last gate that fails takes accounts and web with it; an unsure answer keeps them."""
    from dreamference.vllm_server.model_gate import ModelGate
    from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

    events = []
    manager = VLLMServerManager()
    manager.watchdog = None
    monkeypatch.setattr(manager, "_disarm", lambda name: None)
    for name in ("stop_accounts", "stop_web"):
        monkeypatch.setattr(
            ModelGate, name, classmethod(lambda cls, what=name: events.append(what))
        )
    monkeypatch.setattr(
        subprocess,
        "run",
        lambda command, **_: subprocess.CompletedProcess(command, status, names, ""),
    )

    manager._abandon_launch(18001)

    assert events == (["stop_accounts", "stop_web"] if stopped else [])


class SharedUnitsStoppedError(AssertionError):
    """Ending a gate took down services that should still be available."""


class UnexpectedServiceQuery(AssertionError):
    """The scenario tried to use the service manager outside its fixture."""


@pytest.fixture
def windows_advisor_queries(monkeypatch, tmp_path):
    """Exercise Windows service discovery without contacting the host's service manager."""
    from dreamference.advisor import serve_only, windows_service_manager

    def unexpected(command, **_):
        raise UnexpectedServiceQuery(f"unexpected service manager command: {Path(command[0]).name}")

    monkeypatch.setenv("SYSTEMROOT", str(tmp_path / "windows"))
    monkeypatch.setattr(serve_only, "sys", SimpleNamespace(platform="win32"))
    monkeypatch.setattr(
        windows_service_manager,
        "subprocess",
        SimpleNamespace(**(vars(subprocess) | {"run": unexpected})),
    )


@pytest.mark.xfail(
    strict=True, raises=UnexpectedServiceQuery, reason="bug #7065: unexpected SCM query"
)
@pytest.mark.parametrize("operation", ["stop", "remove"])
@pytest.mark.parametrize(
    "docker_state",
    ["another-gate", "unknown", "last-gate"],
)
def test_explicit_gate_teardown_preserves_shared_units(
    monkeypatch, operation, docker_state, windows_advisor_queries
):
    """Stop or remove the requested gate and keep shared services while another may be running."""
    from dreamference.accounts.accounts_service import AccountsService
    from dreamference.node.gate_web_service import GateWebService
    from dreamference.vllm_server.model_gate import ModelGate
    from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

    port = 18001
    engine = f"dreamference-vllm-{port}"
    gate = ModelGate.container_name(port)
    other_gate = ModelGate.container_name(8000)
    other_containers = {other_gate} if docker_state == "another-gate" else set()
    containers = {engine, gate} | other_containers
    stopped = []
    manager = VLLMServerManager()
    monkeypatch.setattr(manager, "_disarm", lambda name: None)

    for service in (AccountsService, GateWebService):
        monkeypatch.setattr(service, "stop", classmethod(lambda cls: stopped.append(cls) or True))

    def docker(command, **_):
        if command[:2] == ["docker", "stop"] or command[:3] == ["docker", "rm", "-f"]:
            containers.remove(command[-1])
            return subprocess.CompletedProcess(command, 0, "", "")
        assert command == ["docker", "ps", "--format", "{{.Names}}"]
        if docker_state == "unknown":
            return subprocess.CompletedProcess(command, 1, "", "daemon unavailable")
        return subprocess.CompletedProcess(command, 0, "\n".join(sorted(containers)), "")

    monkeypatch.setattr(subprocess, "run", docker)
    if operation == "stop":
        assert manager.stop_server(port) is True
    else:
        manager.remove_server(port)

    assert containers == other_containers
    if docker_state == "last-gate":
        assert stopped == [AccountsService, GateWebService]
    elif stopped:
        raise SharedUnitsStoppedError(
            f"{docker_state}: stopped {[service.__name__ for service in stopped]}"
        )


class GateNode:
    """A node with two gates: docker's containers, whether each runs, and the units they share."""

    OWN = 18001
    SIBLING = 8000

    def __init__(self, monkeypatch):
        from dreamference.accounts.accounts_service import AccountsService
        from dreamference.node.gate_web_service import GateWebService
        from dreamference.vllm_server.model_gate import ModelGate
        from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

        self.own, self.sibling = map(ModelGate.container_name, (self.OWN, self.SIBLING))
        ports = (self.OWN, self.SIBLING)
        self.running = dict.fromkeys(
            [self.own, self.sibling, *(f"dreamference-vllm-{port}" for port in ports)], True
        )
        self.stopped = []
        # What happens inside one docker command, before docker does it.
        self.meanwhile = {}
        self.refused = set()
        monkeypatch.setattr(subprocess, "run", self.docker)
        monkeypatch.setattr(VLLMServerManager, "_disarm", lambda self, name: None)
        for service in (AccountsService, GateWebService):
            monkeypatch.setattr(
                service, "stop", classmethod(lambda cls: self.stopped.append(cls.__name__) or True)
            )

    def docker(self, command, **_):
        """Keep the containers as docker does; every other program fails."""
        verb = command[1] if command[0] == "docker" else ""
        status, stdout = 0, ""
        if verb == "ps":
            stdout = "\n".join(name for name, runs in self.running.items() if runs)
        name = command[command.index("--name") + 1] if "--name" in command else command[-1]
        if act := self.meanwhile.pop((verb, name), None):
            act()
        if (verb, name) in self.refused:
            status = 1
        elif verb == "inspect" and name in self.running:
            stdout = "image []"
        elif verb == "run":
            self.running[name] = True
        elif verb == "rename" and command[2] in self.running:
            self.running[name] = self.running.pop(command[2])
        elif verb in {"stop", "start"} and name in self.running:
            self.running[name] = verb == "start"
        elif verb == "rm":
            self.running.pop(name, None)
        elif verb != "ps":
            status = 1
        return subprocess.CompletedProcess(command, status, stdout, "")

    @classmethod
    def end_own(cls, operation):
        """End the gate of `OWN` the way `operation` names."""
        from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

        manager = VLLMServerManager()
        if operation == "stop":
            assert manager.stop_server(cls.OWN) is True
        elif operation == "remove":
            manager.remove_server(cls.OWN)
        elif operation == "failed-launch":
            manager._abandon_launch(cls.OWN)
        else:
            launch = {"port": cls.OWN, "api_key": None}
            assert manager._take_public_port(["run"], launch, None, gate=False) == ["run"]

    @staticmethod
    def elsewhere(act):
        """Run `act` to its end as another command would: a thread shares no lock with this one."""
        with ThreadPoolExecutor(1) as other:
            other.submit(act).result(timeout=DEADLINE)


@pytest.mark.parametrize("operation", ["stop", "remove", "failed-launch", "ungated-launch"])
@pytest.mark.parametrize("replacement", ["door-sets-aside", "door-rolls-back", "update-restarts"])
def test_ending_a_gate_keeps_the_units_of_one_being_replaced(monkeypatch, operation, replacement):
    """The sibling gate is set aside or removed while the other one ends; it needs the units after."""
    from dreamference.config import file_lock
    from dreamference.node.avahi_bus import AvahiBus
    from dreamference.node.cluster_door import ClusterDoor
    from dreamference.node.cluster_door_setup import ClusterDoorSetup
    from dreamference.node.node_advertiser import NodeAdvertiser
    from dreamference.vllm_server import vllm_server_manager
    from dreamference.vllm_server.model_gate import ModelGate

    node = GateNode(monkeypatch)
    monkeypatch.setattr(vllm_server_manager, "UNITS_WAIT_S", 0.2, raising=False)
    waits = []
    clock = SimpleNamespace(monotonic=time.monotonic, sleep=waits.append)
    monkeypatch.setattr(file_lock, "time", clock, raising=False)
    monkeypatch.setattr(ModelGate, "probe", classmethod(lambda cls, host, timeout=2.0: {}))
    seen = []

    def end_own():
        seen.append(node.running.get(node.sibling))
        node.elsewhere(lambda: node.end_own(operation))

    # The door restarts the kept gate once the new one failed; the two others are inside its start.
    moment = "start" if replacement == "door-rolls-back" else "run"
    node.meanwhile[moment, node.sibling] = end_own
    if replacement != "update-restarts":
        node.refused.add(("run", node.sibling))
        monkeypatch.setattr(ClusterDoor, "open_here", classmethod(lambda cls: True))
        monkeypatch.setattr(ClusterDoorSetup, "problem", classmethod(lambda cls: None))
        monkeypatch.setattr(ClusterDoorSetup, "name_problem", classmethod(lambda cls: None))
        monkeypatch.setattr(NodeAdvertiser, "model_port", staticmethod(lambda: node.SIBLING))
        monkeypatch.setattr(AvahiBus, "own_addresses", staticmethod(list))
        assert ClusterDoorSetup.close_model_port() == 1
    else:
        assert ModelGate.replace(node.SIBLING, "image")[0]

    assert len(seen) == 1 and not seen[0], "the sibling was not away while the other gate ended"
    assert node.running[node.sibling] and not node.running.get(node.own)
    if node.stopped:
        raise SharedUnitsStoppedError(f"{replacement}, {operation}: stopped {node.stopped}")
    # A launch holds the lock of an advisor setup, for which another gate's end waits a second.
    assert bool(waits) is (operation in {"stop", "remove"}), "who waits for the replacement"

    # Nothing is kept for good: the sibling is the last gate now.
    from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

    assert VLLMServerManager().stop_server(node.SIBLING) is True
    assert node.stopped == ["AccountsService", "GateWebService"]


@pytest.mark.parametrize("operation", ["stop", "remove"])
def test_a_slow_gate_listing_does_not_keep_another_gate_from_ending(monkeypatch, capsys, operation):
    """Two gates end at once while docker is slow to list: both go, and the units with the last."""
    from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

    node = GateNode(monkeypatch)
    sibling_settled = threading.Event()

    def end_sibling():
        try:
            return VLLMServerManager().stop_server(node.SIBLING)
        finally:
            sibling_settled.set()

    with ThreadPoolExecutor(1) as other:
        ends = []

        def list_slowly():
            node.meanwhile["stop", node.sibling] = sibling_settled.set
            ends.append(other.submit(end_sibling))
            assert sibling_settled.wait(DEADLINE)

        node.meanwhile["ps", "{{.Names}}"] = list_slowly
        node.end_own(operation)
        assert ends[0].result(timeout=DEADLINE) is True

    assert not node.running[node.sibling], capsys.readouterr().out
    assert not node.running.get(node.own)
    assert node.stopped == ["AccountsService", "GateWebService"]


@pytest.mark.parametrize("operation", ["stop", "remove"])
def test_a_start_that_waits_for_the_gates_does_not_keep_another_gate_from_ending(
    monkeypatch, capsys, airgap_off, operation
):
    """One stop lists the gates, a gated start waits for it, and a third port ends meanwhile."""
    from dreamference.vllm_server.model_gate import ModelGate
    from dreamference.vllm_server.vllm_server_manager import VLLMServerManager
    from tests.test_model_gate import _quiet_start

    starting = 18002
    node = GateNode(monkeypatch)
    starter = VLLMServerManager()
    start, remove = ModelGate.start, ModelGate.remove
    _quiet_start(monkeypatch, starter, gate_starts=True)
    monkeypatch.setattr(subprocess, "run", node.docker)
    monkeypatch.setattr(ModelGate, "start", start)
    monkeypatch.setattr(ModelGate, "remove", remove)
    monkeypatch.setattr(subprocess, "Popen", lambda *args, **_: SimpleNamespace(stdout=iter(())))
    for name in ("start_accounts", "start_web", "follow_nodes", "stage_tls"):
        monkeypatch.setattr(ModelGate, name, classmethod(lambda cls: None))
    monkeypatch.setattr(ModelGate, "start_app_server", classmethod(lambda cls, port: None))
    monkeypatch.setattr(ModelGate, "probe", classmethod(lambda cls, host, timeout=2.0: {}))
    changing, waiting, settled = ModelGate.changing, threading.Event(), threading.Event()

    def watched(cls, wait_s=None):
        if wait_s is None:
            waiting.set()
        return changing(wait_s)

    monkeypatch.setattr(ModelGate, "changing", classmethod(watched))

    def end_sibling():
        try:
            if operation == "stop":
                VLLMServerManager().stop_server(node.SIBLING)
            else:
                VLLMServerManager().remove_server(node.SIBLING)
        finally:
            settled.set()

    with ThreadPoolExecutor(2) as others:
        jobs = []

        def list_slowly():
            jobs.append(
                others.submit(
                    starter.start_server, model="qwen3.8-27b-nvfp4-dflash2", port=starting
                )
            )
            assert waiting.wait(DEADLINE), jobs[0]
            node.meanwhile["stop" if operation == "stop" else "rm", node.sibling] = settled.set
            jobs.append(others.submit(end_sibling))
            assert settled.wait(DEADLINE)

        node.meanwhile["ps", "{{.Names}}"] = list_slowly
        node.end_own("stop")
        for job in jobs:
            job.result(timeout=DEADLINE)
        assert len(jobs) == 2, "the gates were never listed"

    assert not node.running.get(node.sibling), capsys.readouterr().out
    assert node.running[ModelGate.container_name(starting)]
    assert node.stopped in ([], ["AccountsService", "GateWebService"])


@pytest.mark.parametrize(
    ("operation", "verb"),
    [("stop", "stop"), ("remove", "rm"), ("failed-launch", "stop"), ("ungated-launch", "rm")],
)
def test_a_gate_that_docker_did_not_end_keeps_the_shared_units(monkeypatch, operation, verb):
    """The requested gate is the only one and still runs, so its services do too."""
    node = GateNode(monkeypatch)
    del node.running[node.sibling]
    node.refused.add((verb, node.own))

    node.end_own(operation)

    assert node.running[node.own]
    if node.stopped:
        raise SharedUnitsStoppedError(f"{operation} refused: stopped {node.stopped}")


@pytest.mark.skipif(sys.platform != "linux" or not socket.has_ipv6, reason="Linux IPv6 listeners")
def test_gate_restart_allows_disjoint_v6only_listener():
    """Only the gate owns a listener that overlaps its IPv4 bind."""
    from dreamference.config.port_claim import PortClaim

    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as gate:
        gate.bind((LOCAL, 0))
        gate.listen()
        port = gate.getsockname()[1]
        owned = PortClaim.inodes(str(Path(f"/proc/self/fd/{gate.fileno()}").readlink()))
        assert owned
        assert PortClaim.held_only_by(owned, LOCAL, port)

        with socket.socket(socket.AF_INET6, socket.SOCK_STREAM) as other:
            other.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
            other.bind(("::", port))
            other.listen()
            assert PortClaim.held_only_by(owned, LOCAL, port)


@pytest.mark.skipif(sys.platform != "linux" or not socket.has_ipv6, reason="Linux IPv6 listeners")
def test_a_dual_stack_listener_still_takes_the_ipv4_port():
    """An IPv6 listener that answers IPv4 too is another program's hold on the port."""
    from dreamference.config.port_claim import PortClaim

    with socket.socket(socket.AF_INET6, socket.SOCK_STREAM) as other:
        other.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 0)
        other.bind(("::", 0))
        other.listen()
        port = other.getsockname()[1]
        owned = PortClaim.inodes(str(Path(f"/proc/self/fd/{other.fileno()}").readlink()))
        assert PortClaim.held_only_by(owned, LOCAL, port)
        assert not PortClaim.held_only_by({"0"}, LOCAL, port)


@pytest.mark.skipif(sys.platform != "linux" or not socket.has_ipv6, reason="Linux IPv6 listeners")
@pytest.mark.parametrize("address", ["::", "::1"])
def test_an_ipv6_listener_and_an_ipv4_wildcard(monkeypatch, address):
    """`::1` never takes IPv4; an IPv6-only `::` without an answer from `ss` still counts."""
    from dreamference.config.port_claim import PortClaim

    with socket.socket() as gate, socket.socket(socket.AF_INET6, socket.SOCK_STREAM) as other:
        gate.bind(("0.0.0.0", 0))
        gate.listen()
        port = gate.getsockname()[1]
        owned = PortClaim.inodes(str(Path(f"/proc/self/fd/{gate.fileno()}").readlink()))
        other.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
        other.bind((address, port))
        other.listen()
        assert PortClaim.held_only_by(owned, "0.0.0.0", port)

        def no_ss(command, **_):
            raise FileNotFoundError(command[0])

        monkeypatch.setattr(subprocess, "run", no_ss)
        assert PortClaim.held_only_by(owned, "0.0.0.0", port) == (address == "::1")


@pytest.mark.xfail(
    strict=True, raises=UnexpectedServiceQuery, reason="bug #7065: unexpected SCM query"
)
def test_diffusion_manager_with_occupied_port(
    tmp_path, monkeypatch, capsys, windows_advisor_queries
):
    """Detached container launch succeeds before its application tries to listen."""
    from dreamference.hardware.model_matrix_registry import (
        DEFAULT_DIFFUSION_MODEL_ALIAS,
        DEFAULT_MODEL_ALIAS,
    )
    from dreamference.vllm_server import DiffusionServerManager

    run = subprocess.run
    containers = set()
    log = ""
    with socket.socket() as holder:
        holder.bind((LOCAL, 0))
        holder.listen()
        port = holder.getsockname()[1]

        def docker(command, **_):
            nonlocal log
            if command[:2] == ["docker", "run"]:
                containers.add(command[command.index("--name") + 1])
                assert f"DREAMFERENCE_DIFFUSION_PORT={port}" in command
                child = run(
                    [
                        sys.executable,
                        "-m",
                        "tests.test_service_port_conflicts",
                        "diffusion",
                        str(port),
                        str(port),
                        "0",
                    ],
                    cwd=tmp_path,
                    env=dict(os.environ, PYTHONPATH=str(Path(__file__).resolve().parents[1])),
                    capture_output=True,
                    text=True,
                    timeout=DEADLINE,
                )
                assert child.returncode != 0 and "in use" in child.stderr.lower(), child.stderr
                log = child.stderr
            elif command[:3] == ["docker", "rm", "-f"]:
                containers.discard(command[3])
            return subprocess.CompletedProcess(
                command, 0, log if command[:2] == ["docker", "logs"] else "", ""
            )

        monkeypatch.setattr(subprocess, "run", docker)
        manager = DiffusionServerManager(host=f"http://localhost:{port}")
        monkeypatch.setattr(manager, "require_everything_here", lambda *args: None)
        monkeypatch.setattr(manager, "image_is_here", lambda *_: True)
        ok = manager.start_server(DEFAULT_DIFFUSION_MODEL_ALIAS, DEFAULT_MODEL_ALIAS, port=port)
        if ok or containers:
            assert log, "fixture did not exercise the real diffusion bind"
            raise StartupReportedError("manager reported startup or left the container behind")
        assert str(port) in capsys.readouterr().out


@pytest.mark.xfail(
    strict=True, raises=UnexpectedServiceQuery, reason="bug #7065: unexpected SCM query"
)
def test_failed_inspect_does_not_remove_running_sidecar(
    monkeypatch, capsys, windows_advisor_queries
):
    """Docker reports a brief inspection error for a sidecar that has its port."""
    from dreamference.hardware.model_matrix_registry import (
        DEFAULT_DIFFUSION_MODEL_ALIAS,
        DEFAULT_MODEL_ALIAS,
    )
    from dreamference.vllm_server import diffusion_server_manager
    from dreamference.vllm_server.diffusion_openai_service import SERVING

    container = "a" * 64
    inspections = iter([(1, "", "daemon temporarily unavailable"), (0, "running 0", "")])
    removed = []

    def docker(command, **_):
        assert command[0] == "docker"
        if command[1] == "run":
            return subprocess.CompletedProcess(command, 0, container + "\n", "")
        if command[1] == "logs":
            return subprocess.CompletedProcess(command, 0, f"[INFO] {SERVING} on port", "")
        if command[1] == "inspect":
            assert command[-1] == container
            code, out, err = next(inspections)
            return subprocess.CompletedProcess(command, code, out, err)
        assert command[1:3] == ["rm", "-f"]
        removed.append(command[-1])
        return subprocess.CompletedProcess(command, 0, "", "")

    with socket.socket() as vacant:
        vacant.bind((LOCAL, 0))
        port = vacant.getsockname()[1]
    manager = diffusion_server_manager.DiffusionServerManager(host=f"http://localhost:{port}")
    monkeypatch.setattr(subprocess, "run", docker)
    monkeypatch.setattr(diffusion_server_manager, "START_POLL_S", 0)
    monkeypatch.setattr(manager, "require_everything_here", lambda *args: None)
    monkeypatch.setattr(manager, "image_is_here", lambda *_: True)

    started = manager.start_server(DEFAULT_DIFFUSION_MODEL_ALIAS, DEFAULT_MODEL_ALIAS, port=port)

    assert container not in removed, capsys.readouterr().out
    assert started


@pytest.mark.parametrize(
    ("error", "ended"),
    [
        ("Error: No such object: abc", True),
        ("daemon temporarily unavailable", False),
        ("dial unix /var/run/docker.sock: connect: no such file or directory", False),
    ],
)
def test_a_sidecar_is_ended_only_when_docker_says_so(monkeypatch, error, ended):
    """A container that is gone is reported; a daemon that never answers leaves it starting."""
    from dreamference.vllm_server import diffusion_server_manager

    def docker(command, **_):
        if command[1] == "logs":
            return subprocess.CompletedProcess(command, 0, "loading", "")
        return subprocess.CompletedProcess(command, 1, "", error)

    monkeypatch.setattr(subprocess, "run", docker)
    monkeypatch.setattr(diffusion_server_manager, "START_POLL_S", 0)
    monkeypatch.setattr(diffusion_server_manager, "START_WAIT_S", 0.05)

    found = diffusion_server_manager.DiffusionServerManager._has_its_port("abc")

    assert found == ((False, "loading") if ended else (False, ""))


def test_gate_bridge_port(tmp_path):
    """The host-network gate has a free loopback listener but an occupied gateway."""
    with socket.socket() as holder:
        try:
            holder.bind((BRIDGE, 0))
        except OSError as error:
            if error.errno == errno.EADDRNOTAVAIL:
                pytest.skip("requires a bindable loopback alias for the synthetic bridge")
            raise
        holder.listen()
        port = holder.getsockname()[1]
        check_service(tmp_path, "gate-bridge", port, port)


if __name__ == "__main__":
    run_child(sys.argv[1], *map(int, sys.argv[2:]))
