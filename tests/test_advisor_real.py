"""The real advisor engine, Hugging Face source and ssh probe, driven through injected seams."""

import hashlib
import io
import json
import os
import socket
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


def test_hf_accepts_an_index_of_the_pinned_checkpoint_size() -> None:
    tensors, size = 147_661, 16_291_474  # the pinned revision's index
    weights = {
        f"model.layers.{n % 48}.t{n}": ("a" if n % 48 < 24 else "b") + ".safetensors"
        for n in range(tensors)
    }
    index = json.dumps({"weight_map": weights}).encode().ljust(size)
    assert len(index) == size

    def get(url: str) -> Response:
        return Response(index) if url.endswith(".index.json") else fake_get(url)

    entries = {e.name: e for e in HuggingFaceSource("r/m", get).manifest()}
    assert (entries["a.safetensors"].half, entries["b.safetensors"].half) == (0, 1)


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
        assert not again.healthy()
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
        assert service.status() == 1
        assert AdvisorState.read(root).peer == "peer"
        assert service.remove() == 0
        assert service.status() == 3
        assert not (root / "link.key").exists() and not (root / "link.peers").exists()
        assert (root / "model" / "b.safetensors").exists()
        lines.clear()
        assert service.setup(1, "peer") == 0, lines
        assert any("already here" in line for line in lines)
        assert service.status() == 1
    finally:
        engine.unload()
        spawn.reap()


class FixturePair:
    def link_argv(self, peer: str) -> list[str]:
        return ["ssh", f"u@{PROBE_HOST}", "advisor-pair"]


def fixture_ssh(
    monkeypatch: pytest.MonkeyPatch, command: str, stdout: bytes, stderr: bytes = b""
) -> None:
    real_popen = subprocess.Popen

    def popen(argv, *args, **kwargs):
        if argv[:1] != ["ssh"]:
            return real_popen(argv, *args, **kwargs)
        assert argv == ["ssh", f"u@{PROBE_HOST}", command]
        script = (
            f"import sys; sys.stderr.buffer.write({stderr!r}); sys.stdout.buffer.write({stdout!r})"
        )
        return real_popen([sys.executable, "-c", script], *args, **kwargs)

    monkeypatch.setattr(subprocess, "Popen", popen)


def test_probe_measures_through_the_pair_link(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr("dreamference.advisor.ssh_link_probe.PROBE_BYTES", 8)
    fixture_ssh(monkeypatch, "advisor-probe 8", bytes(8))

    ticks = iter(x * 0.5 for x in range(100))
    probe = SshLinkProbe(FixturePair(), clock=lambda: next(ticks))  # type: ignore[arg-type]
    monkeypatch.setattr(probe, "_connect_s", lambda address: 0.001)
    reading = probe.measure("peer")
    assert reading.rtt_ms == pytest.approx(1.0)
    assert reading.mbit_s == pytest.approx(0.000128)


@pytest.mark.parametrize(
    ("stdout", "stderr", "message"),
    [
        (bytes(7), b"", "expected 8 probe bytes"),
        (bytes(9), b"", "stdout exceeds"),
        (bytes(8), bytes(16385), "stderr exceeds"),
    ],
)
def test_probe_enforces_reply_sizes(monkeypatch, stdout, stderr, message) -> None:
    monkeypatch.setattr("dreamference.advisor.ssh_link_probe.PROBE_BYTES", 8)
    fixture_ssh(monkeypatch, "advisor-probe 8", stdout, stderr)
    probe = SshLinkProbe(FixturePair())  # type: ignore[arg-type]
    monkeypatch.setattr(probe, "_connect_s", lambda address: 0.001)
    with pytest.raises(RuntimeError, match=message):
        probe.measure("peer")


@pytest.mark.parametrize(
    ("stdout", "stderr", "message"),
    [
        (b"ssh-ed25519 AAAAkey comment\n", b"", None),
        (b"ssh-rsa AAAA x\n", b"", "ed25519"),
        (b"ssh-ed25519 AAAAkey " + b"x" * 4096, b"", "stdout exceeds"),
        (b"ssh-ed25519 AAAAkey\n", bytes(16385), "stderr exceeds"),
    ],
)
def test_ssh_link_keys_bounds_the_dispatcher_reply(monkeypatch, stdout, stderr, message) -> None:
    fixture_ssh(monkeypatch, "advisor-key", stdout, stderr)
    keys = SshLinkKeys(FixturePair())  # type: ignore[arg-type]
    if message:
        with pytest.raises(RuntimeError, match=message):
            keys.peer_public("p")
    else:
        assert keys.peer_public("p") == "ssh-ed25519 AAAAkey"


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

    fixture_ssh(monkeypatch, "advisor-key", b"ssh-ed25519 AAAApeer\n")
    keys = SshLinkKeys(FixturePair())  # type: ignore[arg-type]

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
    assert engine._pid() == 4242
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


def test_live_stage_status_requires_its_own_endpoint(root, monkeypatch) -> None:
    engine = ProcessAdvisorEngine(root, lambda: None)
    pid = os.getpid()
    (root / "engine.pid").write_text(f"{pid} {engine._start_identity(pid)}")
    AdvisorState(installed=True, half=1).write(root)
    with socket.socket() as endpoint:
        endpoint.bind(("localhost", 0))
        port = endpoint.getsockname()[1]
        monkeypatch.setattr("dreamference.advisor.process_engine.LINK_PORT", port)
        assert not engine.healthy()
        endpoint.listen()
        assert engine.healthy()
        with endpoint.accept()[0]:
            pass
    assert not engine.healthy()


def test_driver_health_requires_its_established_link(root, monkeypatch) -> None:
    engine = ProcessAdvisorEngine(root, lambda: None)
    pid = os.getpid()
    (root / "engine.pid").write_text(f"{pid} {engine._start_identity(pid)}")
    AdvisorState(installed=True, half=0).write(root)
    with socket.socket() as endpoint:
        endpoint.bind(("localhost", 0))
        endpoint.listen()
        port = endpoint.getsockname()[1]
        monkeypatch.setattr("dreamference.advisor.process_engine.LINK_PORT", port)
        assert not engine.healthy()
        with socket.create_connection(endpoint.getsockname()):
            assert engine.healthy()
        assert not engine.healthy()


@pytest.mark.parametrize("kind", ["index", "tree", "config"])
def test_hf_refuses_over_limit_metadata_before_parsing_or_accepting_it(monkeypatch, kind) -> None:
    monkeypatch.setattr(
        "dreamference.advisor.hf_model_source.METADATA_FILE_LIMIT", 1024, raising=False
    )

    def get(url: str) -> Response:
        response = fake_get(url)
        matches = (
            (kind == "tree" and url.endswith("?recursive=1"))
            or (kind == "index" and url.endswith(".index.json"))
            or (kind == "config" and url.endswith("/config.json"))
        )
        return Response(response.getvalue() + b" " * 1024) if matches else response

    with pytest.raises(RuntimeError, match="metadata exceeds"):
        HuggingFaceSource("r/m", get).manifest()


def test_hf_refuses_metadata_over_the_manifest_budget(monkeypatch) -> None:
    sizes = [
        len(fake_get(url).getvalue())
        for url in ("model.safetensors.index.json", "?recursive=1", "/resolve/r/config.json")
    ]
    monkeypatch.setattr(
        "dreamference.advisor.hf_model_source.METADATA_TOTAL_LIMIT", sum(sizes) - 1, raising=False
    )
    with pytest.raises(RuntimeError, match="metadata exceeds"):
        HuggingFaceSource("r/m", fake_get).manifest()


@pytest.mark.parametrize("incoming", [False, True])
def test_unpair_after_setup_stops_only_the_stage_for_that_peer(
    monkeypatch, tmp_path, incoming
) -> None:
    from dreamference.cli.advisor_command import AdvisorCommand
    from dreamference.node.node_pairing import NodePairing
    from dreamference.node.node_serve import NodeServe

    class Probe:
        def measure(self, peer: str) -> LinkReading:
            return LinkReading(1.0, 9000.0)

    root = AdvisorCommand.default_env().root
    source = HuggingFaceSource("r/m", fake_get)
    spawn = Spawner()
    engine = ProcessAdvisorEngine(root, lambda: None, spawn=spawn)
    env = AdvisorEnv(
        root,
        engine,
        source,
        AdvisorCommand.default_env().system,
        Probe(),
        Keys(tmp_path),
        ModelStore.manifest_digest(source.manifest()),
    )
    ids = ("a" * 32, "b" * 32)
    records = [
        {"name": name, "node": node} for name, node in zip(("peer", "other"), ids, strict=True)
    ]
    for record in records:
        path = NodePairing.record_path(record["node"])
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(record))
    monkeypatch.setattr(NodePairing, "run", lambda *args: subprocess.CompletedProcess(args, 255))
    monkeypatch.setattr(
        subprocess,
        "run",
        lambda argv, **kwargs: subprocess.CompletedProcess(argv, 0),  # ssh-keygen -R
    )
    auth = NodeServe.authorized_keys()
    auth.parent.mkdir(parents=True, exist_ok=True)
    tag = NodeServe.key_tag("ssh-ed25519 AAAApeer")
    other_tag = NodeServe.key_tag("ssh-ed25519 AAAAother")
    auth.write_text(
        "\n".join(
            NodePairing.authorized_line(key, f"node serve-job --key {key_tag}")
            for key, key_tag in (
                ("ssh-ed25519 AAAApeer", tag),
                ("ssh-ed25519 AAAAother", other_tag),
            )
        )
        + "\n"
    )
    service = AdvisorService(env, lambda line: None)
    try:
        assert service.setup(1, "peer", keep_desktop=True) == 0
        if incoming:
            assert NodeServe.serve("unpair", other_tag) == 0
        else:
            assert NodePairing.remove("other")
        assert spawn.procs[0].poll() is None
        assert (root / "link.peers").is_file()
        # Restore the unrelated pairing to check it survives removal of the advisor peer.
        if incoming:
            auth.write_text(
                auth.read_text()
                + NodePairing.authorized_line(
                    "ssh-ed25519 AAAAother", f"node serve-job --key {other_tag}"
                )
                + "\n"
            )
            assert NodeServe.serve("unpair", tag) == 0
            assert other_tag in auth.read_text()
        else:
            other = NodePairing.record_path(ids[1])
            other.write_text(json.dumps(records[1]))
            assert NodePairing.remove("peer")
            assert other.exists()
        assert not (root / "link.peers").exists()
        assert not (root / "link.key").exists()
        assert service.status() == 3
        assert (root / "model" / "b.safetensors").exists()
        spawn.procs[0].wait(timeout=5)
    finally:
        engine.unload()
        spawn.reap()


def test_the_real_start_identity_tells_a_live_process_from_a_reused_number() -> None:
    mine = ProcessAdvisorEngine._start_identity(os.getpid())
    assert mine and mine == ProcessAdvisorEngine._start_identity(os.getpid())
    assert ProcessAdvisorEngine._start_identity(2**22 + 12345) is None
