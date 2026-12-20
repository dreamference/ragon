"""The real advisor engine, Hugging Face source and ssh probe, driven through injected seams."""

import hashlib
import io
import json
import socket
import subprocess
import sys
import time
from pathlib import Path

import pytest

from dreamference.advisor import (
    AdvisorEnv,
    AdvisorService,
    AdvisorState,
    HuggingFaceSource,
    LinkReading,
    ProcessAdvisorEngine,
    SshLinkKeys,
    SshLinkProbe,
)


class Response(io.BytesIO):
    """A urllib-like response."""

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        return False


def blob(name: str) -> bytes:
    return f"data:{name}".encode()


def digest(stem: str) -> str:
    return hashlib.sha256(blob(stem)).hexdigest()


def fake_get(url: str) -> Response:
    if url.endswith("/tree/main?recursive=1"):
        files = [
            {"type": "file", "path": "a.safetensors", "lfs": {"oid": digest("a")}},
            {"type": "file", "path": "b.safetensors", "lfs": {"oid": digest("b")}},
            {"type": "file", "path": "mixed.safetensors", "lfs": {"oid": digest("mixed")}},
            {"type": "file", "path": "config.json", "lfs": None},
            {"type": "directory", "path": "sub"},
        ]
        return Response(json.dumps(files).encode())
    if url.endswith("model.safetensors.index.json"):
        weights = {
            "model.layers.3.w": "a.safetensors",
            "model.layers.30.w": "b.safetensors",
            "model.layers.5.w": "mixed.safetensors",
            "model.layers.40.w": "mixed.safetensors",
            "model.embed": "a.safetensors",
        }
        return Response(json.dumps({"weight_map": weights}).encode())
    name = url.rsplit("/resolve/main/", 1)[1]
    return Response(b"{}" if name == "config.json" else blob(name.split(".")[0]))


def test_hf_manifest_splits_the_halves_by_layer() -> None:
    entries = {e.name: e for e in HuggingFaceSource("r/m", fake_get).manifest()}
    assert entries["a.safetensors"].half == 0
    assert entries["b.safetensors"].half == 1
    assert entries["mixed.safetensors"].half is None
    assert entries["config.json"].half is None
    assert entries["config.json"].sha256 == hashlib.sha256(b"{}").hexdigest()


def test_hf_refuses_a_weight_file_without_a_hash() -> None:
    def get(url: str) -> Response:
        if "tree" in url:
            return Response(json.dumps([{"type": "file", "path": "x.safetensors"}]).encode())
        return Response(json.dumps({"weight_map": {}}).encode())

    with pytest.raises(RuntimeError, match="no published hash"):
        HuggingFaceSource("r/m", get).manifest()


def test_hf_open_streams_the_bytes() -> None:
    assert b"".join(HuggingFaceSource("r/m", fake_get).open("a.safetensors")) == blob("a")


class Spawner:
    """Starts a real sleeping process so pid handling is real."""

    def __init__(self) -> None:
        self.argvs: list[list[str]] = []
        self.procs: list[subprocess.Popen] = []

    def __call__(self, argv: list[str], log: Path) -> int:
        self.argvs.append(argv)
        proc = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
        self.procs.append(proc)
        return proc.pid

    def reap(self) -> None:
        for proc in self.procs:
            proc.kill()
            proc.wait()


@pytest.fixture
def root(tmp_path: Path) -> Path:
    (tmp_path / "link.key").write_text("k")
    (tmp_path / "link.peers").write_text("p")
    return tmp_path


class Keys:
    def __init__(self, tmp_path: Path) -> None:
        self.path = tmp_path / "pairing_key"
        self.path.write_text("PRIVATE")

    def private_key(self) -> Path:
        return self.path

    def peer_public(self, peer: str) -> str:
        return "ssh-ed25519 AAAApeer"


def test_engine_builds_each_halfs_command(root: Path) -> None:
    engine = ProcessAdvisorEngine(root, lambda: "10.0.0.2", binary="stage")
    first = engine.argv(Path("/m"), 1)
    assert first[:7] == ["stage", "--ckpt", "/m", "--stage", "1", "--layers", "24-44"]
    assert "--listen" in first
    second = engine.argv(Path("/m"), 0)
    assert second[second.index("--peer") + 1] == "10.0.0.2:7611"
    assert second[second.index("--layers") + 1] == "0-23"


def test_engine_refuses_without_link_files_or_peer(tmp_path: Path, root: Path) -> None:
    with pytest.raises(RuntimeError, match="link files"):
        ProcessAdvisorEngine(tmp_path / "none", lambda: "x").argv(Path("/m"), 1)
    with pytest.raises(RuntimeError, match="not on the network"):
        ProcessAdvisorEngine(root, lambda: None).argv(Path("/m"), 0)


def test_engine_lifecycle_survives_a_new_object(root: Path) -> None:
    spawn = Spawner()
    try:
        ProcessAdvisorEngine(root, lambda: "h", spawn=spawn).load(Path("/m"), 1)
        again = ProcessAdvisorEngine(root, lambda: "h")  # a later command: only the pid file
        again.serving = lambda h, p: True
        assert again.healthy()
        again.unload()
        assert not again.healthy()
        spawn.procs[0].wait(timeout=5)
        assert not (root / "engine.pid").exists()
    finally:
        spawn.reap()


def test_engine_reports_a_dead_start(root: Path) -> None:
    engine = ProcessAdvisorEngine(root, lambda: "h", spawn=lambda a, p: 1, alive=lambda pid: False)
    with pytest.raises(RuntimeError, match="stopped at start"):
        engine.load(Path("/m"), 1)


def test_fresh_pair_remove_and_setup_again_keeps_the_model(tmp_path: Path) -> None:
    root = tmp_path / "fresh"  # no link files: setup must create them

    class Probe:
        def measure(self, peer: str) -> LinkReading:
            return LinkReading(1.0, 9000.0)

    class Host:
        def default_target(self) -> str:
            return "multi-user.target"

        def set_default_target(self, target: str) -> None: ...

    source = HuggingFaceSource("r/m", fake_get)
    spawn = Spawner()
    engine = ProcessAdvisorEngine(root, lambda: "h", spawn=spawn)
    engine.serving = lambda h, p: True
    lines: list[str] = []
    service = AdvisorService(
        AdvisorEnv(root, engine, source, Host(), Probe(), Keys(tmp_path)), lines.append
    )
    try:
        assert service.setup(1, "peer") == 0
        assert (root / "link.key").read_text() == "PRIVATE"
        assert (root / "link.peers").read_text() == "ssh-ed25519 AAAApeer\n"
        assert service.status() == 0
        assert AdvisorState.read(root).peer == "peer"
        assert service.remove() == 0
        assert service.status() == 3
        assert not (root / "link.key").exists() and not (root / "link.peers").exists()
        assert (root / "model" / "b.safetensors").exists()
        lines.clear()
        assert service.setup(1, "peer") == 0
        assert any("already here" in line for line in lines)
        assert service.status() == 0
    finally:
        engine.unload()
        spawn.reap()


def test_probe_measures_through_the_pair_link() -> None:
    class Pair:
        def link_argv(self, peer: str) -> list[str]:
            return ["ssh", "u@127.0.0.1", "advisor-pair"]

    ran: list[list[str]] = []

    def run(argv, **kw):
        ran.append(argv)
        return subprocess.CompletedProcess(argv, 0, b"\0" * 1_000_000, b"")

    ticks = iter(x * 0.5 for x in range(100))
    probe = SshLinkProbe(Pair(), run, lambda: next(ticks))  # type: ignore[arg-type]
    probe._connect_s = lambda address: 0.001  # type: ignore[method-assign]
    reading = probe.measure("peer")
    assert ran[0][-1].startswith("head -c") and "advisor-pair" not in ran[0]
    assert reading.rtt_ms == pytest.approx(1.0)
    assert reading.mbit_s == pytest.approx(16.0)


def test_ssh_link_keys_reads_the_peer_key_over_the_pair_link() -> None:
    class Pair:
        def link_argv(self, peer: str) -> list[str]:
            return ["ssh", "u@h", "advisor-pair"]

    def run(argv: list[str], **kw: object) -> subprocess.CompletedProcess[str]:
        assert argv[:2] == ["ssh", "u@h"] and "ragon-node_ed25519.pub" in argv[-1]
        return subprocess.CompletedProcess(argv, 0, stdout="ssh-ed25519 AAAAkey comment\n")

    keys = SshLinkKeys(Pair(), run)  # type: ignore[arg-type]
    assert keys.peer_public("p") == "ssh-ed25519 AAAAkey"
    bad = SshLinkKeys(
        Pair(),  # type: ignore[arg-type]
        lambda argv, **kw: subprocess.CompletedProcess(argv, 0, stdout="ssh-rsa AAAA x\n"),
    )
    with pytest.raises(RuntimeError, match="ed25519"):
        bad.peer_public("p")


def test_a_running_process_without_a_serving_endpoint_is_not_healthy(root: Path) -> None:
    spawn = Spawner()
    try:
        engine = ProcessAdvisorEngine(root, lambda: "h", spawn=spawn)
        engine.serving = lambda h, p: False
        engine.load(Path("/m"), 1)
        assert not engine.healthy()
        assert engine.endpoint() == ("http://127.0.0.1:8730", "")
    finally:
        engine.unload()
        spawn.reap()


FAKE_SERVER = (
    "import socket, sys, time\n"
    "s = socket.socket(); s.bind(('127.0.0.1', int(sys.argv[1]))); s.listen()\n"
    "time.sleep(60)\n"
)


def test_combined_setup_runs_end_to_end_with_a_fake_engine_process(tmp_path: Path) -> None:
    """#1832 engine + #1857 link files + #1834 endpoint wiring, one fresh box, a real listening process."""
    with socket.socket() as probe_socket:
        probe_socket.bind(("127.0.0.1", 0))
        port = probe_socket.getsockname()[1]
    root = tmp_path / "fresh"
    procs: list[subprocess.Popen] = []

    def spawn(argv: list[str], log: Path) -> int:
        procs.append(subprocess.Popen([sys.executable, "-c", FAKE_SERVER, str(port)]))
        spawn.argv = argv  # type: ignore[attr-defined]
        return procs[-1].pid

    class Probe:
        def measure(self, peer: str) -> LinkReading:
            return LinkReading(1.0, 9000.0)

    class Host:
        def default_target(self) -> str:
            return "multi-user.target"

        def set_default_target(self, target: str) -> None: ...

    engine = ProcessAdvisorEngine(root, lambda: "h", spawn=spawn)
    engine.port = port
    lines: list[str] = []
    service = AdvisorService(
        AdvisorEnv(
            root, engine, HuggingFaceSource("r/m", fake_get), Host(), Probe(), Keys(tmp_path)
        ),
        lines.append,
    )
    try:
        assert service.setup(1, "peer") == 0
        # the engine got the link files that setup itself wrote
        assert spawn.argv[spawn.argv.index("--link-key") + 1] == str(root / "link.key")  # type: ignore[attr-defined]
        assert (root / "link.key").is_file() and (root / "link.peers").is_file()
        # the state records the endpoint the launcher exports
        state = AdvisorState.read(root)
        assert state.installed and state.url == f"http://127.0.0.1:{port}" and state.ca_file == ""
        # the fake process listens (poll until it has bound), so status is healthy
        deadline = time.monotonic() + 10
        while not engine.healthy() and time.monotonic() < deadline:
            time.sleep(0.1)
        assert service.status() == 0
        # a live process whose endpoint is gone is NOT reported healthy
        procs[0].kill()
        procs[0].wait()
        assert service.status() == 1
        assert service.remove() == 0
        assert AdvisorState.read(root).url == ""
    finally:
        engine.unload()
        for proc in procs:
            proc.kill()
            proc.wait()
