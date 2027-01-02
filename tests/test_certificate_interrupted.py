"""Restart the gate from disk after renewal is interrupted."""

import errno
import os
import shutil
import signal
import subprocess
import sys
from datetime import UTC, datetime, timedelta
from types import SimpleNamespace

import pytest

from dreamference.vllm_server import model_gate, model_gate_tls, model_gate_tls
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


@pytest.mark.skipif(os.name == "nt", reason="requires POSIX SIGKILL and symlink publication")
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
            timeout=60,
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
        assert [worker.wait(timeout=60) for worker in workers] == [0, 0]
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


POSIX_LAYOUT = pytest.mark.skipif(os.name == "nt", reason="exercises POSIX TLS links")


@POSIX_LAYOUT
def test_restored_host_and_gate_with_links_followed(tmp_path, monkeypatch):
    folder = ModelGateTls.ensure(tmp_path / "source", NAMES)
    gate = tmp_path / "gate"
    assert ModelGateTls.stage(folder, gate)
    host_copy = shutil.copytree(folder, tmp_path / "host-copy")
    gate_copy = shutil.copytree(gate, tmp_path / "gate-copy")
    original_key = (folder / "ca.key").read_bytes()
    assert (host_copy / "current").is_dir() and not (host_copy / "current").is_symlink()
    assert ModelGateTls.server_context(host_copy) is not None
    assert ModelGateTls.server_context(gate_copy / "tls") is not None
    monkeypatch.setattr(model_gate, "GATE_DIR", gate_copy)
    monkeypatch.setattr(ModelGate, "restart_plain_web", lambda: None)
    with monkeypatch.context() as patch:

        def full():
            raise OSError(errno.ENOSPC, "disk full")

        patch.setattr(ModelGateTls, "ensure", full)
        assert ModelGate.stage_tls()
    assert ModelGateTls.stage(host_copy, gate_copy)
    result = ModelGateTls.ensure(host_copy, [*NAMES, "restored.local"])
    assert ModelGateTls.stage(result, gate_copy)
    assert (host_copy / "ca.key").read_bytes() == original_key
    _https_works(host_copy, gate_copy)


@POSIX_LAYOUT
@pytest.mark.parametrize("dangling", [False, True])
def test_recovers_newest_whole_generation_when_links_are_lost(tmp_path, dangling):
    folder = ModelGateTls.ensure(tmp_path / "tls", NAMES)
    now = datetime.now(UTC)
    wanted = [*NAMES, "current.local"]
    ModelGateTls.ensure(folder, wanted, now=now + timedelta(seconds=2))
    original_key = (folder / "ca.key").read_bytes()
    newest_leaf = (folder / "server.pem").read_bytes()
    for path in folder.iterdir():
        if path.is_symlink():
            path.unlink()
    if dangling:
        (folder / "current").symlink_to("generations/" + "f" * 32)
    ModelGateTls.ensure(folder, wanted, now=now + timedelta(seconds=3))
    assert (folder / "ca.key").read_bytes() == original_key
    assert (folder / "server.pem").read_bytes() == newest_leaf


@POSIX_LAYOUT
def test_incomplete_authority_stops_with_folder(tmp_path):
    folder = tmp_path / "tls"
    generation = folder / "generations" / ("a" * 32)
    generation.mkdir(parents=True)
    (generation / "ca.key").write_bytes(b"damaged")
    with pytest.raises(ValueError, match=str(folder)):
        ModelGateTls.ensure(folder, NAMES)
    assert not (folder / "current").exists()
    assert (generation / "ca.key").read_bytes() == b"damaged"


@POSIX_LAYOUT
@pytest.mark.parametrize("record", ["", "damaged", "123 2"])
def test_damaged_current_and_last_look_fall_back(tmp_path, record):
    folder = ModelGateTls.ensure(tmp_path / "tls", NAMES)
    old = (folder / "current").resolve()
    old_leaf = (old / "server.pem").read_bytes()
    ModelGateTls.ensure(folder, ["localhost"])
    (folder / "current" / "ca.pem").write_bytes(b"")
    (folder / "last-look").write_text(record, encoding="ascii")
    ModelGateTls.ensure(folder, NAMES)
    assert (folder / "server.pem").read_bytes() == old_leaf
    assert (folder / "ca.key").read_bytes() == (old / "ca.key").read_bytes()
    assert ModelGateTls.server_context(folder) is not None


@POSIX_LAYOUT
def test_keeps_legacy_renewal_on_full_disk_then_adopts_it(tmp_path, monkeypatch):
    folder = ModelGateTls.ensure(tmp_path / "tls", NAMES)
    old = (folder / "current").resolve()
    legacy = tmp_path / "legacy"
    legacy.mkdir()
    for name in ("ca.pem", "ca.key"):
        shutil.copyfile(old / name, legacy / name)
    names = [*NAMES, "legacy.local"]
    ModelGateTls.create_server_certificate(legacy, names)
    # 0.9.12 renames the private key but writes the leaf through the compatibility link.
    (legacy / "server.key").replace(folder / "server.key")
    new_leaf = (legacy / "server.pem").read_bytes()
    (folder / "server.pem").write_bytes(new_leaf)
    with monkeypatch.context() as patch:

        def full(*args):
            raise OSError(errno.ENOSPC, "disk full")

        patch.setattr(ModelGateTls, "_new_generation", full)
        with pytest.raises(OSError, match="disk full"):
            ModelGateTls.ensure(folder, names)
        assert not (folder / "server.key").is_symlink()
        assert ModelGateTls.server_context(folder) is not None
    ModelGateTls.ensure(folder, names)
    assert (folder / "current").resolve() != old
    assert (folder / "server.pem").read_bytes() == new_leaf
    assert (folder / "server.key").is_symlink()


@POSIX_LAYOUT
def test_repairs_missing_aliases_after_publication(tmp_path):
    folder = ModelGateTls.ensure(tmp_path / "tls", NAMES)
    gate = tmp_path / "gate"
    assert ModelGateTls.stage(folder, gate)
    for root in (folder, gate / "tls"):
        (root / "server.key").unlink()
    ModelGateTls.ensure(folder, NAMES)
    assert ModelGateTls.stage(folder, gate)
    for root in (folder, gate / "tls"):
        assert (root / "server.key").readlink().as_posix() == "current/server.key"
        assert ModelGateTls.server_context(root) is not None


def test_replacement_retains_the_only_good_staged_flat_pair(tmp_path):
    folder = ModelGateTls.ensure(tmp_path / "tls", NAMES)
    gate = tmp_path / "gate"
    staged = gate / "tls"
    staged.mkdir(parents=True)
    for name in ("ca.pem", "server.pem", "server.key"):
        shutil.copyfile(folder / name, staged / name)
    original = (staged / "server.pem").read_bytes()
    ModelGateTls.ensure(folder, ["localhost"])
    assert ModelGateTls.stage(folder, gate)
    retained = list(ModelGateTls.snapshots(staged))[1:]
    assert any((snapshot / "server.pem").read_bytes() == original for snapshot in retained)
    assert all(not (snapshot / "ca.key").exists() for snapshot in retained)


def test_checks_the_authority_key_against_its_certificate(tmp_path):
    folder = ModelGateTls.ensure(tmp_path / "tls", NAMES)
    other = ModelGateTls.ensure(tmp_path / "other", NAMES)
    (folder / "ca.key").write_bytes((other / "ca.key").read_bytes())
    with pytest.raises(ValueError, match="ca.key.*does not match"):
        ModelGateTls._checked_pair(folder)


def test_writer_runs_without_fcntl_or_o_directory(tmp_path, monkeypatch):
    locks = []
    if os.name != "nt":
        def locking(fd, mode, size):
            locks.append((os.fstat(fd).st_size, mode, size))

        monkeypatch.setitem(sys.modules, "msvcrt", SimpleNamespace(locking=locking, LK_LOCK=1))
    monkeypatch.setitem(sys.modules, "fcntl", None)
    monkeypatch.delattr(model_gate_tls.os, "O_DIRECTORY", raising=False)
    folder = ModelGateTls.ensure(tmp_path / "tls", NAMES)
    assert ModelGateTls.stage(folder, tmp_path / "gate")
    assert ModelGateTls.server_context(folder) is not None
    if os.name != "nt":
        assert locks == [(0, 1, 1), (0, 1, 1)]


@pytest.mark.skipif(os.name == "nt", reason="Unix symlink layout")
def test_restored_directories_stage_and_serve(tmp_path):
    folder = ModelGateTls.ensure(tmp_path / "host", NAMES)
    gate = tmp_path / "gate"
    assert ModelGateTls.stage(folder, gate)
    restored = shutil.copytree(folder, tmp_path / "restored")
    staged = shutil.copytree(gate, tmp_path / "restored-gate")
    leaf = (folder / "server.pem").read_bytes()
    assert ModelGateTls.server_context(staged / "tls") is not None
    assert ModelGateTls.stage(ModelGateTls.ensure(restored, NAMES), staged)
    assert (staged / "tls" / "server.pem").read_bytes() == leaf
    _https_works(restored, staged)


@pytest.mark.skipif(os.name == "nt", reason="Unix symlink layout")
@pytest.mark.parametrize("restore", ["omit-links", "dangling-current", "damaged-current"])
def test_recovers_authority_from_disk(tmp_path, restore):
    folder = ModelGateTls.ensure(tmp_path / "host", NAMES)
    first = next(ModelGateTls.snapshots(folder))
    original_key = (first / "ca.key").read_bytes()
    ModelGateTls.ensure(folder, [*NAMES, "new.local"])
    newest = next(ModelGateTls.snapshots(folder))
    if restore == "damaged-current":
        (newest / "ca.pem").write_bytes(b"")
    else:
        for path in folder.iterdir():
            if path.is_symlink():
                path.unlink()
        if restore == "dangling-current":
            (folder / "current").symlink_to("generations/" + "0" * 32, target_is_directory=True)
    (folder / "last-look").write_text("", encoding="ascii")
    ModelGateTls.ensure(folder, NAMES)
    assert (folder / "ca.key").read_bytes() == original_key
    assert ModelGateTls.server_context(folder) is not None


@pytest.mark.skipif(os.name == "nt", reason="Unix symlink layout")
def test_downgrade_leaf_write_keeps_generation_and_survives_full_disk(tmp_path, monkeypatch):
    folder = ModelGateTls.ensure(tmp_path / "host", NAMES)
    generation = next(ModelGateTls.snapshots(folder))
    original_leaf = (generation / "server.pem").read_bytes()
    legacy = tmp_path / "legacy"
    legacy.mkdir()
    for name in ("ca.pem", "ca.key"):
        shutil.copyfile(generation / name, legacy / name)
    wanted = [*NAMES, "new.local"]
    ModelGateTls.create_server_certificate(legacy, wanted)
    legacy_leaf = (legacy / "server.pem").read_bytes()

    # 0.9.12 replaces server.key and writes server.pem in place.
    (legacy / "server.key").replace(folder / "server.key")
    (folder / "server.pem").write_bytes(legacy_leaf)

    def full(*args):
        raise OSError(errno.ENOSPC, "disk full")

    with monkeypatch.context() as patch:
        patch.setattr(ModelGateTls, "_new_generation", full)
        with pytest.raises(OSError, match="disk full"):
            ModelGateTls.ensure(folder, wanted)
    assert (generation / "server.pem").read_bytes() == original_leaf
    assert (folder / "server.pem").read_bytes() == legacy_leaf
    ModelGateTls._checked_pair(folder)
    ModelGateTls.ensure(folder, wanted)
    assert (next(ModelGateTls.snapshots(folder)) / "server.pem").read_bytes() == legacy_leaf


@pytest.mark.skipif(os.name == "nt", reason="simulates Windows primitives on Unix")
def test_windows_publishes_without_symlinks_or_flock(tmp_path, monkeypatch):
    from types import SimpleNamespace

    locks = []
    msvcrt = SimpleNamespace(
        LK_LOCK=1, LK_UNLCK=0, locking=lambda fd, operation, length: locks.append(operation)
    )
    monkeypatch.setitem(sys.modules, "msvcrt", msvcrt)
    monkeypatch.setitem(sys.modules, "fcntl", None)
    monkeypatch.setattr(model_gate_tls, "_WINDOWS", True, raising=False)

    def unsupported(*args, **kwargs):
        pytest.fail("publishing Windows TLS attempted to create a symlink")

    monkeypatch.setattr(os, "symlink", unsupported)
    folder = ModelGateTls.ensure(tmp_path / "host", NAMES)
    gate = tmp_path / "gate"
    assert ModelGateTls.stage(folder, gate)
    assert ModelGateTls.staged_leaf_path(gate).is_file()
    assert ModelGateTls.server_context(gate / "tls") is not None
    assert locks == [1, 0, 1, 0]
