"""Start the product listeners against kernel-owned conflicts in an isolated home."""

import errno
import json
import os
import re
import runpy
import socket
import struct
import subprocess
import sys
from contextlib import ExitStack, contextmanager
from pathlib import Path
from unittest.mock import patch

import pytest

from dreamference.config.ports import NODE_LINK_PORT_OFFSET

LOCAL = socket.gethostbyname("localhost")
DEADLINE = 10
REMEDY = re.compile(r"\b(choose|select|free|stop|release|change|specify|retry|try|instead|ss|lsof)\b", re.I)


class MissingAdvice(AssertionError):
    """The service encountered the conflict but did not give an actionable error."""


class StillServing(AssertionError):
    """The process did not unwind after reaching the occupied port."""


def module(name, *args):
    sys.argv = [name, *map(str, args)]
    runpy.run_module(name, run_name="__main__")


def run_child(service, port, front, span):
    """Record actual bind attempts separately from the service's own diagnostics."""
    root = Path.cwd()
    tls = Path.home() / ".local/share/dreamference/cluster-tls"

    def record(event, args):
        if event == "socket.bind" and isinstance(args[1], tuple):
            sock, (_, number, *_) = args
            if span and number == 0:
                # Linux IP_LOCAL_PORT_RANGE, confined to this socket (since 6.3).
                sock.setsockopt(socket.IPPROTO_IP, 51, struct.pack("=I", span))
            with (root / "binds").open("a") as out:
                print(number, file=out)

    sys.addaudithook(record)
    if service.startswith("advisor"):
        stage = ["stage", "--peer", f"localhost:{port}", "--link-key", "key", "--link-peers", "peers"]
        module("dreamference.advisor.http_server", "--stage-argv", json.dumps(stage),
               "--ckpt", root, "--root", root, "--port", front)
    elif service.startswith("gate"):
        options = ["--link", f"{LOCAL}:{port}", "--cluster-tls", tls] if service == "gate-link" else []
        module("dreamference.vllm_server.model_gate_service", "--listen", f"{LOCAL}:{front}",
               "--upstream", f"{LOCAL}:1", "--state", root, *options)
    elif service.startswith("accounts"):
        extra = ["--secondary", "--primary-url", "https://localhost"] if service == "accounts-secondary" else []
        module("dreamference.accounts.accounts_service", "--port", port, "--store", root / "accounts.db", *extra)
    elif service == "diffusion":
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
def pair(offset):
    """Reserve both ports together, retrying collisions with parallel workers."""
    for _ in range(100):
        with ExitStack() as stack:
            first = stack.enter_context(socket.socket())
            first.bind((LOCAL, 0))
            front = first.getsockname()[1]
            second = stack.enter_context(socket.socket())
            if front + offset > 65535:
                continue
            try:
                second.bind((LOCAL, front + offset))
            except OSError as error:
                if error.errno == errno.EADDRINUSE:
                    continue
                raise
            first.listen()
            second.listen()
            yield first, second
            return
    pytest.fail("could not reserve a port pair for this worker")


def certificate(home):
    from dreamference.vllm_server.model_gate_tls import ModelGateTls

    folder = ModelGateTls.ensure(home / "tls", ["localhost"])
    dest = home / ".local/share/dreamference/cluster-tls"
    dest.mkdir(parents=True)
    (dest / "node.pem").write_bytes((folder / "server.key").read_bytes() + (folder / "server.pem").read_bytes())
    (dest / "trust.pem").write_bytes((folder / "ca.pem").read_bytes())


def check_service(tmp_path, service, occupied, front, span=0):
    home = tmp_path / "home"
    home.mkdir()
    if service in {"advisor-link", "gate-link"}:
        certificate(home)
    env = dict(os.environ, HOME=str(home), PYTHONPATH=str(Path(__file__).resolve().parents[1]),
               RAGON_DATA_DIR=str(home / "images"), HF_HUB_OFFLINE="1")
    cmd = [sys.executable, "-m", "tests.test_service_port_conflicts", service, str(occupied), str(front), str(span)]
    with subprocess.Popen(cmd, cwd=tmp_path, env=env, stdout=subprocess.PIPE,
                          stderr=subprocess.STDOUT, text=True, start_new_session=True) as child:
        expired = False
        try:
            output, _ = child.communicate(timeout=DEADLINE)
        except subprocess.TimeoutExpired:
            expired = True
            child.kill()
            output, _ = child.communicate(timeout=DEADLINE)

    target = 0 if span else occupied
    attempts = tmp_path / "binds"
    assert attempts.exists() and str(target) in attempts.read_text().splitlines(), output
    if expired:
        raise StillServing(f"{service} still running after {DEADLINE}s: {output}")
    assert child.returncode > 0, (child.returncode, output)
    if front and front != occupied:
        with socket.socket() as reclaimed:
            reclaimed.bind((LOCAL, front))
    assert not list(tmp_path.rglob("*.pid")), output
    assert not list(tmp_path.rglob("*.sock")), output
    if Path("/proc/self/stat").exists():
        assert not Path(f"/proc/{child.pid}").exists()
        # A detached serving child in this process group would survive its parent.
        with pytest.raises(ProcessLookupError):
            os.killpg(child.pid, 0)
    conflict = re.search(r"in use|unavailable|cannot (bind|listen)|could not (bind|listen)|no .*port|no .*address", output, re.I)
    if not conflict or (not span and not re.search(rf"\b{occupied}\b", output)) or not REMEDY.search(output):
        raise MissingAdvice(f"{service} failed on port {target} without recovery instructions: {output}")


@pytest.mark.parametrize("service", [
    "advisor", "gate", "accounts", "accounts-secondary", "diffusion", "gmail",
    "images", "embedding", "speech", "siglip",
])
def test_occupied_service_port(tmp_path, service):
    with socket.socket() as holder:
        holder.bind((LOCAL, 0))
        holder.listen()
        port = holder.getsockname()[1]
        check_service(tmp_path, service, port, port)


@pytest.mark.parametrize("service", ["advisor-link", "gate-link", "siglip-images"])
def test_occupied_second_port(tmp_path, service):
    offset = NODE_LINK_PORT_OFFSET if service == "advisor-link" else 1
    with pair(offset) as (first, holder):
        front, occupied = first.getsockname()[1], holder.getsockname()[1]
        first.close()
        check_service(tmp_path, service, occupied, front)


@pytest.mark.parametrize("service", ["advisor", "gate"])
def test_auto_port_exhaustion(tmp_path, service):
    if not sys.platform.startswith("linux"):
        pytest.skip("requires Linux per-socket ephemeral port ranges")
    with pair(1) as (low, high):
        lower, upper = low.getsockname()[1], high.getsockname()[1]
        span = lower | (upper << 16)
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
        check_service(tmp_path, service, lower, 0, span)


if __name__ == "__main__":
    run_child(sys.argv[1], *map(int, sys.argv[2:]))
