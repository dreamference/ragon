"""Restart the gate from disk after renewal is interrupted."""

import errno
import signal
import subprocess
import sys
from datetime import UTC, datetime

import pytest

from dreamference.vllm_server import model_gate
from dreamference.vllm_server.model_gate import ModelGate
from dreamference.vllm_server.model_gate_tls import ModelGateTls
from tests.test_model_gate_tls import NAMES, ask, client_context, run_gate, stop_gate

WRITER = """
import errno, os, signal, sys
from datetime import UTC, datetime
from pathlib import Path
from dreamference.vllm_server.model_gate_tls import ModelGateTls

folder, gate, boundary, mode, epoch = sys.argv[1:]
index = 0

def intercept(original):
    def call(*args, **kwargs):
        global index
        index += 1
        if index == int(boundary) and mode == "full":
            raise OSError(errno.ENOSPC, "disk full")
        result = original(*args, **kwargs)
        if index == int(boundary) and mode == "stop":
            os.kill(os.getpid(), signal.SIGKILL)
        return result
    return call

for operation in ("write", "fsync", "replace", "symlink", "mkdir"):
    setattr(os, operation, intercept(getattr(os, operation)))
try:
    clock = {"now": datetime.fromtimestamp(int(epoch), UTC)} if epoch else {}
    result = ModelGateTls.ensure(Path(folder), ["localhost", "new.local"], **clock)
    assert ModelGateTls.stage(result, Path(gate))
except OSError as exc:
    if exc.errno != errno.ENOSPC:
        raise
    sys.exit(72)
"""


def _https_works(folder, gate):
    running = run_gate(gate, gate / "tls")
    try:
        context = client_context({"folder": folder})
        assert ask(running["port"], "/v1/models", context=context)[0] == 200
    finally:
        stop_gate(running)


@pytest.mark.parametrize("mode", ["stop", "full"])
def test_restart_after_each_write_flush_and_switch(tmp_path, mode):
    for boundary in range(1, 150):
        root = tmp_path / str(boundary)
        folder = ModelGateTls.ensure(root / "tls", NAMES)
        gate = root / "gate"
        assert ModelGateTls.stage(folder, gate)
        old_leaf = (gate / "tls" / "server.pem").read_bytes()
        # Force the same number of last-look writes regardless of how long the
        # child takes to start. The legacy writer has no record or clock input.
        record = folder / "last-look"
        epoch = (
            str(int(record.read_text(encoding="ascii").split()[0]) + 1) if record.exists() else ""
        )
        clock = {"now": datetime.fromtimestamp(int(epoch), UTC)} if epoch else {}
        exit_code = subprocess.run(
            [sys.executable, "-c", WRITER, str(folder), str(gate), str(boundary), mode, epoch],
            check=False,
            timeout=10,
        ).returncode
        if exit_code == 0:
            assert boundary > 10, "the trace must reach writes, flushes and both publications"
            break
        assert exit_code == (-signal.SIGKILL if mode == "stop" else 72)
        if mode == "full":
            assert (gate / "tls" / "server.pem").read_bytes() == old_leaf
        _https_works(folder, gate)
        assert ModelGateTls.stage(ModelGateTls.ensure(folder, [*NAMES, "new.local"], **clock), gate)
        assert (gate / "tls" / "server.pem").read_bytes() != old_leaf
        _https_works(folder, gate)
    else:
        pytest.fail("the writer never reached an uninterrupted publication")


def test_two_processes_make_one_generation_and_adopt_the_legacy_pair(tmp_path):
    folder = tmp_path / "tls"
    folder.mkdir()
    ModelGateTls.create_ca(folder)
    ModelGateTls.create_server_certificate(folder, NAMES)
    original = (folder / "server.pem").read_bytes()
    ModelGateTls.ensure(folder, NAMES)
    assert (folder / "server.pem").read_bytes() == original
    before = len(list((folder / "generations").iterdir()))

    code = (
        "import sys; from pathlib import Path; "
        "from dreamference.vllm_server.model_gate_tls import ModelGateTls; "
        "ModelGateTls.ensure(Path(sys.argv[1]), ['localhost', 'new.local'])"
    )
    workers = [subprocess.Popen([sys.executable, "-c", code, str(folder)]) for _ in range(2)]
    try:
        assert [worker.wait(timeout=10) for worker in workers] == [0, 0]
    finally:
        for worker in workers:
            if worker.poll() is None:
                worker.kill()
                worker.wait()
    assert len(list((folder / "generations").iterdir())) == before + 1


def test_gate_keeps_https_and_reports_renewal_failure(tmp_path, monkeypatch, capsys):
    folder = ModelGateTls.ensure(tmp_path / "tls", NAMES)
    gate = tmp_path / "gate"
    assert ModelGateTls.stage(folder, gate)
    monkeypatch.setattr(model_gate, "GATE_DIR", gate)
    monkeypatch.setattr(ModelGate, "restart_plain_web", lambda: None)

    def full(*args):
        raise OSError(errno.ENOSPC, "disk full")

    with monkeypatch.context() as patch:
        patch.setattr(ModelGateTls, "ensure", full)
        assert ModelGate.stage_tls()
    assert "disk full" in capsys.readouterr().out
    _https_works(folder, gate)


def test_node_replaces_a_mismatched_legacy_leaf(tmp_path):
    folder = tmp_path / "legacy"
    folder.mkdir()
    ModelGateTls.create_ca(folder)
    ModelGateTls.create_server_certificate(folder, NAMES)
    other = ModelGateTls.ensure(tmp_path / "other", NAMES)
    (folder / "server.key").write_bytes((other / "server.key").read_bytes())
    gate = tmp_path / "gate"
    assert ModelGateTls.stage(ModelGateTls.ensure(folder, NAMES), gate)
    _https_works(folder, gate)
