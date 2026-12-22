"""The real advisor engine, Hugging Face source and ssh probe, driven through injected seams."""

import hashlib
import io
import json
import subprocess
import sys
from pathlib import Path

import pytest

from dreamference.advisor import (
    AdvisorEnv,
    AdvisorService,
    AdvisorState,
    HuggingFaceSource,
    LinkReading,
    ModelHashError,
    ModelStore,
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
    if url.endswith("?recursive=1"):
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
    name = url.rsplit("/resolve/", 1)[1].split("/", 1)[1]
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


PEER_HOST = "stage-peer.test"
PROBE_HOST = "probe-peer.test"


class Keys:
    def __init__(self, tmp_path: Path) -> None:
        self.path = tmp_path / "pairing_key"
        self.path.write_text("PRIVATE")

    def private_key(self) -> Path:
        return self.path

    def peer_public(self, peer: str) -> str:
        return "ssh-ed25519 AAAApeer"


@pytest.fixture
def root(tmp_path: Path) -> Path:
    (tmp_path / "link.key").write_text("k")
    (tmp_path / "link.peers").write_text("p")
    return tmp_path


def test_engine_builds_each_halfs_command(root: Path) -> None:
    engine = ProcessAdvisorEngine(root, lambda: PEER_HOST, binary="stage")
    first = engine.argv(Path("/m"), 1)
    assert first[:7] == ["stage", "--ckpt", "/m", "--stage", "1", "--layers", "24-44"]
    assert "--listen" in first
    second = engine.argv(Path("/m"), 0)
    assert second[second.index("--peer") + 1] == f"{PEER_HOST}:7611"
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
    lines: list[str] = []
    service = AdvisorService(
        AdvisorEnv(
            root,
            engine,
            source,
            Host(),
            Probe(),
            Keys(tmp_path),
            ModelStore.manifest_digest(source.manifest()),
        ),
        lines.append,
    )
    try:
        assert service.setup(1, "peer") == 0, lines
        assert service.status() == 0
        assert AdvisorState.read(root).peer == "peer"
        assert service.remove() == 0
        assert service.status() == 3
        assert not (root / "link.key").exists() and not (root / "link.peers").exists()
        assert (root / "model" / "b.safetensors").exists()
        lines.clear()
        assert service.setup(1, "peer") == 0, lines
        assert any("already here" in line for line in lines)
        assert service.status() == 0
    finally:
        engine.unload()
        spawn.reap()


def test_probe_measures_through_the_pair_link() -> None:
    class Pair:
        def link_argv(self, peer: str) -> list[str]:
            return ["ssh", f"u@{PROBE_HOST}", "advisor-pair"]

    ran: list[list[str]] = []

    def run(argv, **kw):
        ran.append(argv)
        return subprocess.CompletedProcess(argv, 0, b"\0" * 1_000_000, b"")

    ticks = iter(x * 0.5 for x in range(100))
    probe = SshLinkProbe(Pair(), run, lambda: next(ticks))  # type: ignore[arg-type]
    probe._connect_s = lambda address: 0.001  # type: ignore[method-assign]
    reading = probe.measure("peer")
    assert ran[0][-1] == "advisor-probe 67108864" and "advisor-pair" not in ran[0]
    assert reading.rtt_ms == pytest.approx(1.0)
    assert reading.mbit_s == pytest.approx(16.0)


def test_ssh_link_keys_asks_the_dispatcher_for_the_peer_key() -> None:
    class Pair:
        def link_argv(self, peer: str) -> list[str]:
            return ["ssh", f"u@{PROBE_HOST}", "advisor-pair"]

    def run(argv: list[str], **kw: object) -> subprocess.CompletedProcess[str]:
        assert argv[-1] == "advisor-key" and "advisor-pair" not in argv
        return subprocess.CompletedProcess(argv, 0, stdout="ssh-ed25519 AAAAkey comment\n")

    assert SshLinkKeys(Pair(), run).peer_public("p") == "ssh-ed25519 AAAAkey"  # type: ignore[arg-type]
    bad = SshLinkKeys(
        Pair(),  # type: ignore[arg-type]
        lambda argv, **kw: subprocess.CompletedProcess(argv, 0, stdout="ssh-rsa AAAA x\n"),
    )
    with pytest.raises(RuntimeError, match="ed25519"):
        bad.peer_public("p")


# ---- the dispatcher answers exactly the two bounded requests ----------------------------------


def serve(request: str, monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> tuple[int, bytes]:
    from dreamference.node.node_serve import NodeServe

    monkeypatch.setenv("HOME", str(tmp_path))
    out = io.BytesIO()

    class Stdout:
        buffer = out

    monkeypatch.setattr(sys, "stdout", Stdout())
    return NodeServe.serve(request), out.getvalue()


def test_the_dispatcher_streams_a_bounded_probe_and_refuses_a_shell_command(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    code, body = serve("advisor-probe 4096", monkeypatch, tmp_path)
    assert (code, body) == (0, bytes(4096))
    for bad in (
        "advisor-probe 67108865",
        "advisor-probe 0",
        "advisor-probe -1",
        "advisor-probe",
        "advisor-probe 5 6",
        "head -c 4096 /dev/zero",
        "advisor-key extra",
    ):
        assert serve(bad, monkeypatch, tmp_path)[0] == 2, bad


def test_the_dispatcher_prints_the_pairing_public_key(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    from dreamference.node.node_advisor_serve import NodeAdvisorServe

    monkeypatch.setenv("HOME", str(tmp_path))
    assert NodeAdvisorServe.public_key() == 1  # no key yet
    (tmp_path / ".ssh").mkdir()
    (tmp_path / ".ssh" / "ragon-node_ed25519.pub").write_text("ssh-ed25519 AAAAown me@box\n")
    assert NodeAdvisorServe.public_key() == 0
    assert capsys.readouterr().out == "ssh-ed25519 AAAAown\n"


# ---- the production environment -------------------------------------------------------------


def test_the_default_environment_carries_the_build_pin_and_rejects_other_manifests(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    from dreamference.advisor.hf_model_source import MANIFEST_SHA256
    from dreamference.cli import advisor_command

    monkeypatch.setenv("HOME", str(tmp_path))
    env = advisor_command.AdvisorCommand.default_env()
    assert env.manifest_sha256 == MANIFEST_SHA256 and len(MANIFEST_SHA256) == 64
    env.source = HuggingFaceSource("r/m", fake_get)  # fixture transport
    store = ModelStore(env.root, env.manifest_sha256)
    with pytest.raises(ModelHashError, match="pinned"):  # a manifest that is not the build's
        store.fetch(env.source, 1)
    monkeypatch.setattr(
        advisor_command, "MANIFEST_SHA256", ModelStore.manifest_digest(env.source.manifest())
    )
    pinned_env = advisor_command.AdvisorCommand.default_env()
    pinned_env.source = env.source
    assert ModelStore(pinned_env.root, pinned_env.manifest_sha256).fetch(env.source, 1)


def test_setup_from_a_normally_paired_state_supplies_the_engine_its_link_files(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    """Only a pairing key and a pairing answer exist: setup must make `link.key`/`link.peers`."""
    from dreamference.node.node_pairing import NodePairing

    monkeypatch.setenv("HOME", str(tmp_path))
    if NodePairing.ensure_key() is None:
        pytest.skip("ssh-keygen is not available")

    class Pair:
        def link_argv(self, peer: str) -> list[str]:
            return ["ssh", f"u@{PROBE_HOST}", "advisor-pair"]

    keys = SshLinkKeys(
        Pair(),  # type: ignore[arg-type]
        lambda argv, **kw: subprocess.CompletedProcess(argv, 0, stdout="ssh-ed25519 AAAApeer\n"),
    )

    class Probe:
        def measure(self, peer: str) -> LinkReading:
            return LinkReading(1.0, 9000.0)

    class Host:
        def default_target(self) -> str:
            return "multi-user.target"

        def set_default_target(self, target: str) -> None: ...

    root = tmp_path / "advisor"
    source = HuggingFaceSource("r/m", fake_get)
    spawn = Spawner()
    engine = ProcessAdvisorEngine(root, lambda: PEER_HOST, spawn=spawn)
    env = AdvisorEnv(
        root, engine, source, Host(), Probe(), keys, ModelStore.manifest_digest(source.manifest())
    )
    try:
        assert AdvisorService(env, lambda line: None).setup(0, "peer") == 0
        argv = spawn.argvs[0]
        assert argv[argv.index("--link-key") + 1] == str(root / "link.key")
        assert (root / "link.key").read_bytes() == NodePairing.key_path().read_bytes()
        assert (root / "link.peers").read_text() == "ssh-ed25519 AAAApeer\n"
        assert (root / "link.key").stat().st_mode & 0o777 == 0o600
    finally:
        engine.unload()
        spawn.reap()


# ---- the saved pid is only ever a process this engine started ---------------------------------


def test_a_stale_pid_is_neither_healthy_nor_signalled(
    root: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    signalled: list[int] = []
    monkeypatch.setattr("os.kill", lambda pid, sig: signalled.append(pid))
    identities = {4242: "100"}
    engine = ProcessAdvisorEngine(
        root, lambda: "h", alive=lambda pid: True, identity=identities.get
    )
    pidfile = root / "engine.pid"
    pidfile.write_text("4242 100")
    assert engine.healthy()
    identities[4242] = "999"  # the number now names another process
    assert not engine.healthy()
    engine.unload()
    assert signalled == [] and not pidfile.exists()
    pidfile.write_text("4242")  # an old-format file has no identity: stale as well
    assert not engine.healthy()
    engine.unload()
    assert signalled == []
    pidfile.write_text("4242 junk")
    identities.pop(4242)  # the process is gone
    assert not engine.healthy()


def test_the_real_start_identity_tells_a_live_process_from_a_reused_number() -> None:
    import os

    mine = ProcessAdvisorEngine._start_identity(os.getpid())
    assert mine and mine == ProcessAdvisorEngine._start_identity(os.getpid())
    assert ProcessAdvisorEngine._start_identity(2**22 + 12345) is None
