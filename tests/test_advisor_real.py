"""The real advisor engine, Hugging Face source and ssh probe, driven through injected seams."""

import contextlib
import hashlib
import http.client
import io
import json
import math
import os
import signal
import socket
import subprocess
import sys
import threading
import time
import uuid
import zlib
from dataclasses import replace
from pathlib import Path, PurePosixPath
from types import SimpleNamespace

import pytest
from advisor_stage_peer import StagePeer, write_key

from dreamference.advisor import (
    AdvisorEnv,
    AdvisorService,
    AdvisorState,
    HuggingFaceSource,
    LinkReading,
    ManifestEntry,
    ModelHashError,
    ModelStore,
    ProcessAdvisorEngine,
    SshLinkKeys,
    SshLinkProbe,
)
from dreamference.advisor.pair_refused_error import PairRefusedError
from dreamference.advisor.stage_log import TAIL_BYTES, StageLog
from dreamference.advisor.windows_service_manager import WindowsServiceManager
from dreamference.config.port_claim import PortClaim
from dreamference.node.node_serve import REFUSAL

# The engine finds its processes and their sockets in /proc; the Advisor's node is a DGX Spark.
needs_proc = pytest.mark.skipif(sys.platform != "linux", reason="needs /proc, which only Linux has")
needs_identity = pytest.mark.skipif(
    sys.platform == "win32",
    reason="Windows gives a process no start identity: its stage is a service, not a process",
)


class Response(io.BytesIO):
    """A urllib-like response."""

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        return False


@pytest.fixture
def engine_stage(monkeypatch: pytest.MonkeyPatch) -> None:
    """A box that runs its stage as the engine's process, with no service manager, on any system."""
    monkeypatch.setattr(WindowsServiceManager, "here", classmethod(lambda cls: False))


def blob(name: str) -> bytes:
    return f"data:{name}".encode()


def digest(stem: str) -> str:
    return hashlib.sha256(blob(stem)).hexdigest()


def fake_get(url: str) -> Response:
    if url.endswith("?recursive=1"):
        files = [
            {"type": "file", "path": "a.safetensors", "size": 6, "lfs": {"oid": digest("a")}},
            {"type": "file", "path": "b.safetensors", "size": 6, "lfs": {"oid": digest("b")}},
            {
                "type": "file",
                "path": "mixed.safetensors",
                "size": 10,
                "lfs": {"oid": digest("mixed")},
            },
            {"type": "file", "path": "config.json", "size": 2, "lfs": None},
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
            return Response(
                json.dumps([{"type": "file", "path": "x.safetensors", "size": 1}]).encode()
            )
        return Response(json.dumps({"weight_map": {}}).encode())

    with pytest.raises(RuntimeError, match="no published hash"):
        HuggingFaceSource("r/m", get).manifest()


@pytest.mark.parametrize("size", [None, -1, "6"])
def test_hf_refuses_a_file_without_a_size(size: object) -> None:
    def get(url: str) -> Response:
        if "tree" in url:
            row = {"type": "file", "path": "x.safetensors", "size": size, "lfs": {"oid": "0"}}
            return Response(json.dumps([row]).encode())
        return Response(json.dumps({"weight_map": {}}).encode())

    with pytest.raises(RuntimeError, match="no published size"):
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


LISTEN = """
import socket, sys, time
endpoint = socket.create_server(("localhost", int(sys.argv[1])))
time.sleep(60)
"""


class Spawner:
    """Starts a real process so pid handling is real; it listens where the command says, or never."""

    def __init__(self, listens: bool = True) -> None:
        self.listens = listens
        self.argvs: list[list[str]] = []
        self.procs: list[subprocess.Popen] = []

    def __call__(self, argv: list[str], log: Path) -> int:
        self.argvs.append(argv)
        port = argv[argv.index("--port" if "--port" in argv else "--listen") + 1]
        code = LISTEN if self.listens else "import time; time.sleep(60)"
        proc = subprocess.Popen([sys.executable, "-c", code, port])
        self.procs.append(proc)
        return proc.pid

    def reap(self) -> None:
        for proc in self.procs:
            proc.kill()
            proc.wait()


PEER_HOST = "stage-peer.test"
PROBE_HOST = "probe-peer.test"


class Keys:
    """This box's real pairing key; the peer's public key is a word until a `StagePeer` has one."""

    def __init__(self, tmp_path: Path) -> None:
        self.path = tmp_path / "pairing_key"
        self.peer = "ssh-ed25519 AAAApeer"
        write_key(self.path)

    def private_key(self) -> Path:
        return self.path

    def peer_public(self, peer: str) -> str:
        return self.peer


@pytest.fixture
def root(tmp_path: Path) -> Path:
    (tmp_path / "link.key").write_text("k")
    (tmp_path / "link.peers").write_text("p")
    return tmp_path


def test_engine_builds_each_halfs_command(root: Path) -> None:
    engine = ProcessAdvisorEngine(root, lambda: PEER_HOST, binary="stage")
    first = engine.argv(Path("/m"), 1)
    assert first[:7] == ["stage", "--ckpt", str(Path("/m")), "--stage", "1", "--layers", "24-44"]
    assert "--listen" in first
    second = engine.argv(Path("/m"), 0)
    assert second[second.index("--peer") + 1] == f"{PEER_HOST}:7611"
    assert second[second.index("--layers") + 1] == "0-23"


def test_engine_refuses_without_link_files_or_peer(tmp_path: Path, root: Path) -> None:
    with pytest.raises(RuntimeError, match="link files"):
        ProcessAdvisorEngine(tmp_path / "none", lambda: "x").argv(Path("/m"), 1)
    with pytest.raises(RuntimeError, match="not on the network"):
        ProcessAdvisorEngine(root, lambda: None).argv(Path("/m"), 0)


@needs_proc
def test_engine_lifecycle_survives_a_new_object(root: Path, claim) -> None:
    spawn = Spawner()
    try:
        first = ProcessAdvisorEngine(root, lambda: "h", spawn=spawn)
        first.link_port = claim()
        first.load(Path("/m"), 1)
        again = ProcessAdvisorEngine(root, lambda: "h")  # a later command: only the pid file
        assert not again.healthy()
        again.unload()
        assert not again.healthy()
        spawn.procs[0].wait(timeout=5)
        assert not (root / "engine.pid").exists()
    finally:
        spawn.reap()


@needs_proc
def test_engine_reports_a_dead_start(root: Path) -> None:
    stage = _stage(
        root / "stage", "import sys\nsys.exit('ragon-glm53-pair: cannot open config.json')"
    )
    engine = ProcessAdvisorEngine(root, lambda: "h", binary=str(stage))
    (root / "engine.log").write_text("a line of an earlier start\n")
    with pytest.raises(RuntimeError, match="at start: check that the model files are present"):
        engine.load(Path("/m"), 1)
    assert not (root / "engine.pid").exists()


def _count_reads(path: Path, monkeypatch: pytest.MonkeyPatch) -> list[int]:
    """The sizes of all reads this process makes from `path`, whoever opens it."""
    sizes: list[int] = []
    real = io.open

    class Counted(io.FileIO):
        def readinto(self, buffer) -> int:
            sizes.append(super().readinto(buffer))
            return sizes[-1]

        def readall(self) -> bytes:
            data = super().readall()
            sizes.append(len(data))
            return data

    def opened(file, mode="r", *rest, **named):
        if str(file) != str(path) or "r" not in mode:
            return real(file, mode, *rest, **named)
        data = io.BufferedReader(Counted(file))
        return data if "b" in mode else io.TextIOWrapper(data)

    monkeypatch.setattr(io, "open", opened)
    monkeypatch.setattr("builtins.open", opened)
    return sizes


@needs_proc
def test_a_dead_start_reads_only_the_end_of_a_long_log(
    root: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    code = "import sys\nprint('x' * (32 << 20))\nsys.exit('ragon-glm53-pair: refused')"
    stage = _stage(root / "stage", code)
    engine = ProcessAdvisorEngine(root, lambda: "h", binary=str(stage))
    sizes = _count_reads(root / "engine.log", monkeypatch)
    with pytest.raises(RuntimeError, match="stopped at start: the reason is in the log"):
        engine.load(Path("/m"), 1)
    assert 0 < sum(sizes) <= TAIL_BYTES, f"{sum(sizes)} bytes to describe a stage refusal"


@needs_proc
def test_memory_of_another_part_of_the_process_is_no_read_of_the_log(
    root: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    held = []
    tail = StageLog.tail

    def beside(log: StageLog) -> bytes:
        held.append(bytearray(4 << 20))  # what another thread may hold at that moment
        return tail(log)

    monkeypatch.setattr(StageLog, "tail", beside)
    test_a_dead_start_reads_only_the_end_of_a_long_log(root, monkeypatch)
    assert held


def test_a_pack_listed_without_sizes_still_needs_its_space(tmp_path: Path) -> None:
    from dreamference.advisor.packed_advisor_source import FORMAT, PackedAdvisorSource

    (tmp_path / "stage-0.safetensors").write_bytes(b"w" * 1000)
    listed = [
        {"name": "stage-0.safetensors", "sha256": "0" * 64, "half": 0},
        {"name": "on-the-other-box.safetensors", "sha256": "1" * 64, "half": 1},
    ]
    (tmp_path / "manifest.json").write_text(json.dumps({"format": FORMAT, "files": listed}))
    sizes = {entry.name: entry.size for entry in PackedAdvisorSource(tmp_path).manifest()}
    assert sizes["stage-0.safetensors"] == 1000


@needs_proc
def test_fresh_pair_remove_and_setup_again_keeps_the_model(tmp_path: Path, claim) -> None:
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
    engine = ProcessAdvisorEngine(root, lambda: "h", binary=sys.executable, spawn=spawn)
    engine.link_port = claim()
    engine.peer_ready = lambda: True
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


class FixturePair:
    def link_argv(self, peer: str, wait_s: float | None = None) -> list[str]:
        return ["ssh", f"u@{PROBE_HOST}", "advisor-pair"]


def fixture_ssh(
    monkeypatch: pytest.MonkeyPatch,
    command: str,
    stdout: bytes,
    stderr: bytes = b"",
    *,
    exit_code: int = 0,
) -> None:
    real_popen = subprocess.Popen

    def popen(argv, *args, **kwargs):
        if argv[:1] != ["ssh"]:
            return real_popen(argv, *args, **kwargs)
        assert argv == ["ssh", f"u@{PROBE_HOST}", command]
        # Compressed: Windows takes a command line of 32767 characters at most.
        err, out = zlib.compress(stderr), zlib.compress(stdout)
        script = (
            "import sys, zlib; "
            f"sys.stderr.buffer.write(zlib.decompress({err!r})); "
            f"sys.stdout.buffer.write(zlib.decompress({out!r})); sys.exit({exit_code})"
        )
        return real_popen([sys.executable, "-c", script], *args, **kwargs)

    monkeypatch.setattr(subprocess, "Popen", popen)
    # A box whose own node answers the Advisor; a native Windows box refuses before it asks.
    monkeypatch.setattr(
        "dreamference.advisor.ssh_link_probe.NativeNode.here", staticmethod(lambda: False)
    )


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
    ("code", "stderr", "refused"),
    [
        pytest.param(1, REFUSAL.encode() + b"\n", True, id="powershell-refusal"),
        pytest.param(1, b"Probe failed.\n", False, id="unrelated-error"),
        pytest.param(1, b"", False, id="no-stderr"),
        pytest.param(2, REFUSAL.encode() + b"\n", True, id="exit-2"),
    ],
)
def test_probe_distinguishes_powershell_refusal_from_failure(monkeypatch, code, stderr, refused):
    monkeypatch.setattr("dreamference.advisor.ssh_link_probe.PROBE_BYTES", 8)
    fixture_ssh(monkeypatch, "advisor-probe 8", b"", stderr, exit_code=code)
    probe = SshLinkProbe(FixturePair())  # type: ignore[arg-type]
    monkeypatch.setattr(probe, "_connect_s", lambda address: 0.001)

    with pytest.raises(PairRefusedError if refused else RuntimeError) as raised:
        probe.measure("peer")
    if not refused:
        assert not isinstance(raised.value, PairRefusedError)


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


@pytest.mark.parametrize("platform", ["linux", "win32"])
def test_the_default_environment_carries_the_build_pin_and_rejects_other_manifests(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path, platform: str
) -> None:
    from dreamference.advisor.stage_layout import PAIR
    from dreamference.advisor.windows_pair_pins import WindowsPairPins
    from dreamference.cli import advisor_command

    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setattr(advisor_command, "sys", SimpleNamespace(platform=platform))
    env = advisor_command.AdvisorCommand.default_env()
    expected = WindowsPairPins.release().store_sha256 if platform == "win32" else PAIR.manifest
    assert env.manifest_sha256 == expected and len(expected) == 64
    env.source = HuggingFaceSource("r/m", fake_get)  # fixture transport
    store = ModelStore(env.root, env.manifest_sha256)
    with pytest.raises(ModelHashError, match="pinned"):  # a manifest that is not the build's
        store.fetch(env.source, 1)
    pin = ModelStore.manifest_digest(env.source.manifest())
    if platform == "win32":
        monkeypatch.setattr(WindowsPairPins, "store_sha256", pin)
    else:
        monkeypatch.setattr(advisor_command, "PAIR", replace(PAIR, manifest=pin))
    pinned_env = advisor_command.AdvisorCommand.default_env()
    pinned_env.source = env.source
    assert ModelStore(pinned_env.root, pinned_env.manifest_sha256).fetch(env.source, 1)


@needs_proc
def test_setup_from_a_normally_paired_state_supplies_the_engine_its_link_files(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path, claim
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
    engine = ProcessAdvisorEngine(root, lambda: PEER_HOST, binary=sys.executable, spawn=spawn)
    engine.port = claim()
    env = AdvisorEnv(
        root, engine, source, Host(), Probe(), keys, ModelStore.manifest_digest(source.manifest())
    )
    try:
        assert AdvisorService(env, lambda line: None).setup(0, "peer") == 0
        front = spawn.argvs[0]
        assert front[1:3] == ["-m", "dreamference.advisor.http_server"]
        argv = json.loads(front[front.index("--stage-argv") + 1])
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


def _own_process_engine(root: Path, half: int) -> ProcessAdvisorEngine:
    """An engine whose saved process is this test, so the test holds the sockets itself."""
    engine = ProcessAdvisorEngine(root, lambda: None, binary=sys.executable)
    (root / "model").mkdir()
    (root / "model" / "a.safetensors").write_bytes(b"weight")
    pid = os.getpid()
    (root / "engine.pid").write_text(f"{pid} {engine._start_identity(pid)}")
    build, split = engine.identity()
    files = {"a.safetensors": 6}
    AdvisorState(
        installed=True, half=half, files=files, build=build, manifest="m", split=split
    ).write(root)
    return engine


FAR_HALF_1 = """#!{python}
import json, sys
state = json.load(open({state!r}))
if sys.argv[-1] != "advisor-record":
    sys.exit(2)
print(json.dumps({{"half": 1, **{{name: state[name] for name in ("build", "manifest", "split")}}}}))
"""


def _far_half_1(folder: Path, root: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Pairs this box with "peer", whose half 1 belongs to whatever setup `root` records."""
    from dreamference.node.node_pairing import NodePairing

    path = NodePairing.record_path("a" * 32)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps({"node": "a" * 32, "name": "peer", "user": "u", "old_way": False}))
    NodePairing.known_hosts().parent.mkdir(parents=True, exist_ok=True)
    with NodePairing.known_hosts().open("a") as hosts:
        hosts.write(f"{NodePairing.host_alias('a' * 32)} ssh-ed25519 AAAAhost\n")
    ssh = folder / "far-bin" / "ssh"
    ssh.parent.mkdir()
    ssh.write_text(FAR_HALF_1.format(python=sys.executable, state=str(root / "state.json")))
    ssh.chmod(0o755)
    monkeypatch.setenv("PATH", f"{ssh.parent}{os.pathsep}{os.environ['PATH']}")


@needs_proc
def test_live_stage_status_requires_its_own_endpoint(root: Path) -> None:
    engine = _own_process_engine(root, 1)
    engine.peer_ready = lambda: True
    with socket.socket() as endpoint:
        endpoint.bind(("localhost", 0))
        engine.link_port = endpoint.getsockname()[1]
        assert not engine.healthy()
        endpoint.listen()
        assert engine.healthy()
        engine.peer_ready = lambda: False
        assert not engine.healthy()  # this half listens, the pair does not answer
    engine.peer_ready = lambda: True
    assert not engine.healthy()


SERVE_READY = """
import http.server, sys
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200); self.end_headers()
        self.wfile.write(b'{"data": [{"id": "x", "state": "ready"}]}')
    def log_message(self, *a): pass
s = http.server.HTTPServer(("127.0.0.1", 0), H)
print(s.server_address[1], flush=True)
s.serve_forever()
"""


@needs_proc
def test_another_process_on_the_port_does_not_make_the_front_healthy(root: Path) -> None:
    engine = _own_process_engine(root, 0)
    with subprocess.Popen([sys.executable, "-c", SERVE_READY], stdout=subprocess.PIPE) as other:
        try:
            assert other.stdout is not None
            engine.port = int(other.stdout.readline())
            assert engine._ready()  # the port does answer as a ready advisor
            assert not engine.healthy()  # but it is not the process setup started
            started = f"{other.pid} {engine._start_identity(other.pid)}"
            (root / "engine.pid").write_text(started)
            assert engine.healthy()
        finally:
            other.kill()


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


def _does_not_stop(engine: ProcessAdvisorEngine) -> None:
    raise RuntimeError("the stage does not stop")


def _unpair_with_retries(monkeypatch, root: Path, spawn: Spawner, record: Path, answer) -> None:
    """Unpair `peer`: a stage that does not stop, a node that does not confirm, then for real."""
    from dreamference.node.node_pairing import NodePairing

    def kept() -> bool:
        files = (record, root / "link.key", root / "link.peers")
        return all(path.is_file() for path in files) and AdvisorState.read(root).installed

    unload = ProcessAdvisorEngine.unload
    monkeypatch.setattr(ProcessAdvisorEngine, "unload", _does_not_stop)
    assert not NodePairing.remove("peer")
    assert kept() and spawn.procs[0].poll() is None
    monkeypatch.setattr(ProcessAdvisorEngine, "unload", unload)
    answer[0] = 255  # not confirmed: the stage has stopped, and its setup is kept
    assert not NodePairing.remove("peer")
    assert kept() and spawn.procs[0].wait(timeout=5) is not None
    answer[0] = 0
    stops = iter((unload, _does_not_stop))
    monkeypatch.setattr(ProcessAdvisorEngine, "unload", lambda engine: next(stops)(engine))
    assert not NodePairing.remove("peer")
    assert kept()
    monkeypatch.setattr(ProcessAdvisorEngine, "unload", unload)
    answer[0] = 255  # it confirmed before; the retry does not ask again
    assert NodePairing.remove("peer")


@needs_proc
@pytest.mark.parametrize("incoming", [False, True])
def test_unpair_after_setup_stops_only_the_stage_for_that_peer(
    monkeypatch, tmp_path, incoming, claim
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
    engine = ProcessAdvisorEngine(root, lambda: None, binary=sys.executable, spawn=spawn)
    engine.link_port = claim()
    env = AdvisorEnv(
        root,
        engine,
        source,
        AdvisorCommand.default_env().system,
        Probe(),
        Keys(tmp_path),
        ModelStore.manifest_digest(source.manifest()),
        peer_id=lambda peer: "a" * 32,
    )
    ids = ("a" * 32, "b" * 32)
    records = [
        {"name": name, "node": node} for name, node in zip(("peer", "other"), ids, strict=True)
    ]
    for record in records:
        path = NodePairing.record_path(record["node"])
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(record))
    answer = [0]  # the exit code of the other node's `unpair`
    monkeypatch.setattr(
        NodePairing, "run", lambda *args: subprocess.CompletedProcess(args, answer[0])
    )
    monkeypatch.setattr(
        subprocess,
        "run",
        lambda argv, **kwargs: subprocess.CompletedProcess(argv, 0, "", ""),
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
            _unpair_with_retries(monkeypatch, root, spawn, NodePairing.record_path(ids[0]), answer)
            assert other.exists() and not NodePairing.record_path(ids[0]).exists()
        assert not (root / "link.peers").exists()
        assert not (root / "link.key").exists() and not (root / "link.bind").exists()
        assert service.status() == 3
        assert (root / "model" / "b.safetensors").exists()
        spawn.procs[0].wait(timeout=5)
    finally:
        engine.unload()
        spawn.reap()


@pytest.mark.parametrize("request_line", ["unpair", "wipe"])
@pytest.mark.parametrize("failure", [None, OSError, RuntimeError])
def test_an_incoming_removal_whose_stage_does_not_stop_can_be_repeated(
    monkeypatch, engine_stage, failure, request_line
) -> None:
    from dreamference.advisor.link_authorization import STATE_REL
    from dreamference.node.node_pairing import NodePairing
    from dreamference.node.node_remove import NodeRemove
    from dreamference.node.node_serve import NodeServe

    root = Path.home() / STATE_REL
    root.mkdir(exist_ok=True, parents=True)
    paired_key = "ssh-ed25519 AAAAfixture"
    tag = NodeServe.key_tag(paired_key)
    auth = NodeServe.authorized_keys()
    auth.parent.mkdir(exist_ok=True, parents=True)
    auth.write_text(NodePairing.authorized_line(paired_key, f"node serve-job --key {tag}") + "\n")
    (root / "link.peers").write_text(paired_key + "\n")
    AdvisorState(installed=True, half=1, peer="stage-peer").write(root)
    token = NodeServe.issue_wipe_token(tag)
    wiped, observations = [], []
    monkeypatch.setattr(
        NodeRemove, "wipe_here", lambda keep=(): bool(keep and wiped.append(1)) or True
    )

    def stop(engine) -> None:
        observations.append("stop")
        if failure and len(observations) == 1:
            raise failure("fixture: temporary stop failure")

    def ask() -> int:
        monkeypatch.setattr(sys, "stdin", io.StringIO(token + "\n"))
        return NodeServe.serve(request_line, tag)

    monkeypatch.setattr(ProcessAdvisorEngine, "unload", stop)
    if failure:
        assert ask() == 1
        assert tag in auth.read_text() and (root / "link.peers").is_file() and not wiped
        assert AdvisorState.read(root).installed
    assert ask() == 0
    assert observations == ["stop"] * (2 if failure else 1)
    assert tag not in auth.read_text() and not AdvisorState.read(root).installed


@pytest.mark.parametrize("target_matches", [False, True])
def test_a_local_only_cleanup_stops_only_the_stage_of_that_node(
    monkeypatch, engine_stage, target_matches
) -> None:
    """Two paired nodes share a display name; the recorded node id tells whose stage runs here."""
    from dreamference.advisor.link_authorization import STATE_REL
    from dreamference.node.node_pairing import NodePairing
    from dreamference.node.node_remove import NodeRemove

    root = Path.home() / STATE_REL
    record = {"name": "same-display", "node": "a" * 32}
    other = {"name": "same-display", "node": "b" * 32}
    NodePairing._save(record)
    NodePairing._save(other)
    owner = record if target_matches else other
    AdvisorState(installed=True, half=1, peer=owner["name"], peer_node=owner["node"]).write(root)
    calls = []
    monkeypatch.setattr(ProcessAdvisorEngine, "unload", lambda self: calls.append(self.root))
    monkeypatch.setattr(NodePairing, "run", lambda *a, **k: pytest.fail("a remote operation"))
    NodeRemove.finish(record, record["name"], False, [], local_only=True)
    assert not NodePairing.record_path(record["node"]).exists()
    assert NodePairing.record_path(other["node"]).is_file()
    assert AdvisorState.read(root).installed == (not target_matches)
    assert set(calls) == ({root} if target_matches else set())


@needs_identity
@pytest.mark.parametrize("request_line", ["unpair", pytest.param("wipe", marks=needs_proc)])
def test_a_running_stage_without_its_peers_key_is_not_left_by_a_removal(
    monkeypatch, tmp_path, request_line, capsys
) -> None:
    """The rule of a Windows service holds for the engine's process: unproven keeps the pairing."""
    from dreamference.advisor.link_authorization import STATE_REL
    from dreamference.node.node_pairing import NodePairing
    from dreamference.node.node_remove import NodeRemove
    from dreamference.node.node_serve import NodeServe

    root = Path.home() / STATE_REL
    root.mkdir(exist_ok=True, parents=True)
    key = "ssh-ed25519 AAAAfixture"
    tag = NodeServe.key_tag(key)
    auth = NodeServe.authorized_keys()
    auth.parent.mkdir(exist_ok=True, parents=True)
    auth.write_text(NodePairing.authorized_line(key, f"node serve-job --key {tag}") + "\n")
    (root / "state.json").write_text('{"installed": true, "half": 1, "peer": "stage-peer"}')
    token = NodeServe.issue_wipe_token(tag)
    monkeypatch.setattr(sys, "stdin", io.StringIO(token + "\n"))
    monkeypatch.setattr(NodeRemove, "wipe_here", lambda keep=(): True)
    stage = subprocess.Popen(["sleep", "60"], start_new_session=True)
    try:
        started = ProcessAdvisorEngine._start_identity(stage.pid)
        (root / "engine.pid").write_text(f"{stage.pid} {started}")
        kept = request_line == "unpair"
        assert NodeServe.serve(request_line, tag) == (1 if kept else 0)
        assert (tag in auth.read_text()) == kept
        assert ("ragon-admin advisor remove" in capsys.readouterr().err) == kept
        assert (stage.poll() is None) == kept
    finally:
        stage.kill()
        stage.wait()


def test_revoking_the_link_clears_the_recorded_address(engine_stage, tmp_path: Path) -> None:
    from dreamference.advisor.link_authorization import LinkAuthorization

    AdvisorState(
        installed=True,
        half=0,
        peer="b",
        peer_node="b" * 32,
        url="http://127.0.0.1:8730",
        ca_file="/ca.pem",
    ).write(tmp_path)
    with LinkAuthorization.interval(
        tmp_path, "b" * 32, lambda stage: stage.state.nodes(), end=True
    ):
        pass
    state = AdvisorState.read(tmp_path)
    assert (state.installed, state.url, state.ca_file) == (False, "", "")


@needs_identity
def test_the_real_start_identity_tells_a_live_process_from_a_reused_number() -> None:
    mine = ProcessAdvisorEngine._start_identity(os.getpid())
    assert mine and mine == ProcessAdvisorEngine._start_identity(os.getpid())
    assert ProcessAdvisorEngine._start_identity(2**22 + 12345) is None


def test_a_mac_is_asked_for_the_start_of_a_process_whatever_the_path_holds(monkeypatch) -> None:
    """Bug #1855: a Mac has no /proc, and the setup of a session whose PATH has no `ps` was refused."""
    from dreamference.advisor import process_engine

    def run(argv, **kwargs):
        if not PurePosixPath(argv[0]).is_absolute():  # as with a PATH that does not hold it
            raise FileNotFoundError(argv[0])
        return subprocess.CompletedProcess(argv, 0, "Sat Dec 26 10:00:00 2026\n", "")

    monkeypatch.setattr(process_engine, "sys", SimpleNamespace(platform="darwin"))
    monkeypatch.setattr(process_engine.subprocess, "run", run)
    started = ProcessAdvisorEngine._start_identity(2**22 + 12345)  # no such number in /proc
    assert started == "Sat Dec 26 10:00:00 2026"


# ---- half 0's HTTP front ---------------------------------------------------------------------


@needs_proc
def test_a_running_process_without_the_http_path_is_not_healthy(claim, root: Path) -> None:
    """A live process that serves nothing on the endpoint is not healthy, and no start succeeds with it."""
    silent = _own_process_engine(root, 0)
    with socket.socket() as refused:
        refused.bind(("127.0.0.1", 0))
        silent.port = refused.getsockname()[1]
        assert not silent.healthy()
    (root / "engine.pid").unlink()  # it names this test
    spawn = Spawner(listens=False)
    engine = ProcessAdvisorEngine(root, lambda: "h", binary=sys.executable, spawn=spawn)
    engine.port = claim()
    engine.start_wait_s = 1.0
    try:
        with pytest.raises(RuntimeError, match=f"did not listen on port {engine.port}"):
            engine.load(Path("/m"), 0)
        assert spawn.argvs[0][1:3] == ["-m", "dreamference.advisor.http_server"]
        assert spawn.procs[0].wait(timeout=5) != 0  # stopped, not left behind
        assert not (root / "engine.pid").exists()
        assert not engine.healthy()
        assert engine.endpoint() == (f"http://127.0.0.1:{engine.port}", "")
    finally:
        engine.unload()
        spawn.reap()


FAKE_STAGE = """#!{python}
import json, sys
a = sys.argv
prompts = json.loads(open(a[a.index("--prompts") + 1]).readline())
assert prompts["messages"][-1]["content"] == "hi", prompts
open(a[a.index("--out") + 1], "a").write(json.dumps({{"ids": [1, 2]}}) + "\\n")
"""


def _stage(path: Path, code: str) -> Path:
    path.write_text(f"#!{sys.executable}\n{code}\n")
    path.chmod(0o755)
    return path


def _tokenizer_json(path: Path) -> None:
    from tokenizers import Tokenizer
    from tokenizers.models import WordLevel
    from tokenizers.pre_tokenizers import Whitespace

    tok = Tokenizer(WordLevel({"[UNK]": 0, "advice": 1, "given": 2}, unk_token="[UNK]"))
    tok.pre_tokenizer = Whitespace()
    tok.save(str(path))


def _chat(url: str, content: str = "hi") -> tuple[int, dict]:
    import urllib.error
    import urllib.request

    body = json.dumps({"model": "m", "messages": [{"role": "user", "content": content}]}).encode()
    request = urllib.request.Request(
        url + "/v1/chat/completions", body, {"Content-Type": "application/json"}
    )
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            return response.status, json.load(response)
    except urllib.error.HTTPError as error:
        return error.code, json.load(error)


@needs_proc
def test_combined_setup_serves_http_end_to_end(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, claim
) -> None:
    """Setup, link files, endpoint, one answer, a lost peer and remove, on one fresh half-0 box.

    The spawned process is the real `dreamference.advisor.http_server` over a fake stage program;
    the peer replies over the stage link. The assertions use the launcher client's own two calls.
    """
    root = tmp_path / "fresh"
    _far_half_1(tmp_path, root, monkeypatch)
    (root / "model").mkdir(parents=True)
    _tokenizer_json(root / "model" / "tokenizer.json")
    stage = tmp_path / "stage"
    stage.write_text(FAKE_STAGE.format(python=sys.executable))
    stage.chmod(0o755)
    procs: list[subprocess.Popen] = []

    def spawn(argv: list[str], log: Path) -> int:
        procs.append(subprocess.Popen(argv, cwd=Path(__file__).resolve().parent.parent))
        return procs[-1].pid

    class Probe:
        def measure(self, peer: str) -> LinkReading:
            return LinkReading(1.0, 9000.0)

    class Host:
        def default_target(self) -> str:
            return "multi-user.target"

        def set_default_target(self, target: str) -> None: ...

    keys = Keys(tmp_path)
    peer = StagePeer(keys)
    engine = ProcessAdvisorEngine(root, lambda: "localhost", binary=str(stage), spawn=spawn)
    engine.port, engine.link_port = claim(), peer.port
    service = AdvisorService(
        AdvisorEnv(
            root,
            engine,
            HuggingFaceSource("r/m", fake_get),
            Host(),
            Probe(),
            keys,
            ModelStore.manifest_digest(HuggingFaceSource("r/m", fake_get).manifest()),
        ),
        lambda line: None,
    )
    try:
        assert service.setup(0, "peer") == 0
        assert (root / "link.key").is_file() and (root / "link.peers").is_file()
        state = AdvisorState.read(root)
        assert state.installed and state.url == f"http://127.0.0.1:{engine.port}"
        deadline = time.monotonic() + 30
        while not engine.healthy() and time.monotonic() < deadline:
            time.sleep(0.2)
        assert service.status() == 0  # readiness came from GET /v1/models
        status, answer = _chat(
            state.url
        )  # the client's POST: one completion through the stage program
        assert status == 200
        assert answer["choices"][0]["message"]["content"] == "advice given"
        peer.close()  # the pair link is gone: the front is up but not ready
        assert service.status() == 1
        assert service.remove() == 0
        assert AdvisorState.read(root).url == ""
    finally:
        engine.unload()
        for proc in procs:
            proc.kill()
            proc.wait()
        peer.close()


def test_the_front_refuses_bad_requests_and_reports_stage_failures(tmp_path: Path) -> None:
    from dreamference.advisor.advisor_http_server import AdvisorHttpServer
    from dreamference.advisor.stage_generator import StageGenerator

    ran = {}

    def run(argv, **kwargs):
        ran["argv"] = argv
        return subprocess.CompletedProcess(argv, 5, b"", b"")

    server = AdvisorHttpServer(
        StageGenerator(["stage"], tmp_path, run=run, decode=lambda c, i: ""), lambda: False, 0
    )
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        url = f"http://127.0.0.1:{server.port}"
        status, body = _chat(url)
        assert status == 503 and "exited 5" in body["error"]
        import urllib.request

        bad = urllib.request.Request(
            url + "/v1/chat/completions", b"{", {"Content-Type": "application/json"}
        )
        with pytest.raises(Exception, match="400"):
            urllib.request.urlopen(bad, timeout=5)
    finally:
        server.httpd.shutdown()
        server.httpd.server_close()


def test_refusal_releases_the_slot_before_the_response(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from dreamference.advisor.advisor_http_handler import AdvisorHttpHandler
    from dreamference.advisor.advisor_http_server import AdvisorHttpServer
    from dreamference.advisor.stage_generator import StageGenerator

    response_sent = threading.Event()
    finish_response = threading.Event()
    real_send = AdvisorHttpHandler._send

    def send(handler: AdvisorHttpHandler, status: int, body: dict) -> None:
        real_send(handler, status, body)
        if status == 503 and not response_sent.is_set():
            response_sent.set()
            finish_response.wait(timeout=60)

    monkeypatch.setattr(AdvisorHttpHandler, "_send", send)
    server = AdvisorHttpServer(
        StageGenerator(["stage"], tmp_path),
        lambda: False,
        0,
        refusal=lambda: "pair is unavailable",
    )
    thread = threading.Thread(target=server.serve_forever)
    thread.start()
    try:
        url = f"http://127.0.0.1:{server.port}"
        refusal = (503, {"error": "pair is unavailable"})
        first = _chat(url)
        assert first == refusal
        assert response_sent.wait(timeout=5)
        assert _chat(url) == refusal
    finally:
        finish_response.set()
        server.httpd.shutdown()
        thread.join()
        server.httpd.server_close()


def _efforts_of(tmp_path: Path, request: dict) -> list[str]:
    """The efforts that the stage program is started with for one request to the front."""
    import urllib.error
    import urllib.request

    from dreamference.advisor.advisor_http_server import AdvisorHttpServer
    from dreamference.advisor.stage_generator import StageGenerator

    started: list[list[str]] = []

    def run(argv, **kwargs):
        started.append(argv)
        return subprocess.CompletedProcess(argv, 5, b"", b"")

    server = AdvisorHttpServer(StageGenerator(["stage"], tmp_path, run=run), lambda: True, 0)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        body = json.dumps({"messages": [{"role": "user", "content": "hi"}], **request}).encode()
        url = f"http://127.0.0.1:{server.port}/v1/chat/completions"
        with pytest.raises(urllib.error.HTTPError, match="503"):
            urllib.request.urlopen(urllib.request.Request(url, body), timeout=30)
    finally:
        server.httpd.shutdown()
        server.httpd.server_close()
    return [argv[argv.index("--efforts") + 1] for argv in started]


@pytest.mark.parametrize("request_effort", [{}, {"reasoning_effort": "low"}])
def test_a_question_that_asks_for_no_more_is_thought_through_at_low_effort(
    tmp_path: Path, request_effort: dict
) -> None:
    assert _efforts_of(tmp_path, request_effort) == ["low"]


# The launcher sends "high" with every ordinary question (ragon-rs/advise/src/gate.rs, reasoning_effort), so
# the repair changes the time and the answers of all of them. That is measured first (the rule of 0.9.14).
@pytest.mark.xfail(strict=True, reason="bug #355: the front drops the effort that a request names")
def test_advisor_effort_reaches_stage(tmp_path: Path) -> None:
    assert _efforts_of(tmp_path, {"reasoning_effort": "high"}) == ["high"]


# ---- setup and remove around the real front ---------------------------------------------------

ANSWERING = """
import os, pathlib, signal, sys, time
if {stubborn}:
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
started = pathlib.Path(sys.argv[0]).parent / "answering"
started.with_suffix(".tmp").write_text(str(os.getpid()))
started.with_suffix(".tmp").rename(started)
while True:
    signal.pause()
"""


class Desktop:
    """A box that boots into its desktop."""

    def __init__(self) -> None:
        self.target = "graphical.target"

    def default_target(self) -> str:
        return self.target

    def set_default_target(self, target: str) -> None:
        self.target = target


class GoodLink:
    def measure(self, peer: str) -> LinkReading:
        return LinkReading(1.0, 9000.0)


def _both_halves(url: str) -> Response:
    """`fake_get` with tensors of both halves in every weight file, as in the pinned release."""
    if not url.endswith("model.safetensors.index.json"):
        return fake_get(url)
    names = ("a", "b", "mixed")
    weights = {f"model.layers.{n}.{x}": f"{x}.safetensors" for n in (3, 30) for x in names}
    return Response(json.dumps({"weight_map": weights}).encode())


class Box:
    """One half-0 box: the real service, engine and front; the stage program and the peer are fixtures."""

    def __init__(self, folder: Path, stage: str, port: int) -> None:
        self.root = folder / "advisor"
        self.host, self.keys, self.lines = Desktop(), Keys(folder), []
        self.peer = StagePeer(self.keys)
        self.peer_address: str | None = "localhost"
        self.engine = ProcessAdvisorEngine(
            self.root, lambda: self.peer_address, binary=str(_stage(folder / "stage", stage))
        )
        self.engine.port, self.engine.link_port = port, self.peer.port
        source = HuggingFaceSource("r/m", _both_halves)
        pin = ModelStore.manifest_digest(source.manifest())
        env = AdvisorEnv(self.root, self.engine, source, self.host, GoodLink(), self.keys, pin)
        self.service = AdvisorService(env, self.lines.append)

    def files(self) -> dict[str, bytes]:
        """What a setup records: every file but the model, the log, the lock and the pid."""
        kept = {"engine.log", "link.lock", "engine.pid"}
        return {p.name: p.read_bytes() for p in self.root.glob("*.*") if p.name not in kept}


@pytest.fixture
def box(tmp_path: Path, monkeypatch: pytest.MonkeyPatch, claim):
    """Makes a `Box`; whatever it still runs at the end is killed."""
    # The front is started as `python -m`: it finds the package from the checkout.
    monkeypatch.setenv("PYTHONPATH", str(Path(__file__).resolve().parent.parent))
    (tmp_path / "scratch").mkdir()
    monkeypatch.setenv("TMPDIR", str(tmp_path / "scratch"))
    _far_half_1(tmp_path, tmp_path / "advisor", monkeypatch)
    made: list[Box] = []

    def make(stage: str = "") -> Box:
        made.append(Box(tmp_path, stage, claim(derived=True)))
        return made[-1]

    yield make
    for one in made:
        one.peer.close()
        one.engine.unload()
    for command in Path("/proc").glob("[0-9]*/cmdline"):
        with contextlib.suppress(OSError):
            if os.fsencode(tmp_path / "stage") in command.read_bytes().split(b"\0"):
                os.kill(int(command.parent.name), signal.SIGKILL)


def _start_an_answer(box: Box, folder: Path) -> int:
    """Asks the front a question; returns the pid of the stage program once it computes the answer."""
    deadline = time.monotonic() + 60
    while True:  # a front that listens late is another test's fault
        with contextlib.suppress(OSError):
            socket.create_connection(("127.0.0.1", box.engine.port), 1).close()
            break
        assert time.monotonic() < deadline, "the front does not listen"
        time.sleep(0.05)

    def ask() -> None:
        with contextlib.suppress(OSError, http.client.HTTPException, ValueError):
            _chat(f"http://127.0.0.1:{box.engine.port}")

    threading.Thread(target=ask, daemon=True).start()
    while not (folder / "answering").exists():
        assert time.monotonic() < deadline, "the stage program was not started"
        time.sleep(0.05)
    return int((folder / "answering").read_text())


@needs_proc
@pytest.mark.parametrize("stubborn", [False, True])
@pytest.mark.parametrize("way", ["remove", "unpair", "replace", "remove after the front died"])
def test_an_answer_being_computed_is_stopped_before_the_command_returns(
    box, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, way: str, stubborn: bool
) -> None:
    from dreamference.advisor import process_engine
    from dreamference.advisor.link_authorization import LinkAuthorization

    if stubborn:  # a stage program that ignores the polite stop
        monkeypatch.setattr(process_engine, "STOP_WAIT_S", 0.5, raising=False)
    one = box(ANSWERING.format(stubborn=stubborn))
    assert one.service.setup(0, "peer") == 0, one.lines
    stage = _start_an_answer(one, tmp_path)
    front = one.engine._pid()
    assert front and one.engine._pid_alive(stage)
    if way == "unpair":
        with LinkAuthorization.interval(
            one.root, "", lambda stage: stage.state.nodes(), end=True, wipe=True
        ):
            pass
    elif way == "replace":
        assert one.service.setup(0, "peer") == 0, one.lines
    else:
        if way != "remove":
            os.kill(front, signal.SIGKILL)
            os.waitpid(front, 0)
        assert one.service.remove() == 0
    assert not one.engine._pid_alive(stage), "the model is still in memory"
    assert not one.engine._pid_alive(front)
    assert one.service.status() == (0 if way == "replace" else 3)
    if way == "remove":
        assert not list((tmp_path / "scratch").iterdir())  # the question is not left on disk


def test_a_process_that_only_reuses_the_group_number_is_left_alone(root: Path) -> None:
    other = subprocess.Popen(
        ["sh", "-c", f"{sys.executable} -c 'import time; time.sleep(60)' & echo $!"],
        stdout=subprocess.PIPE,
        start_new_session=True,
    )
    assert other.stdout is not None
    member = int(other.stdout.readline())
    other.wait()
    try:
        (root / "engine.pid").write_text(f"{other.pid} 123")
        ProcessAdvisorEngine(root, lambda: None).unload()
        assert ProcessAdvisorEngine._pid_alive(member)
    finally:
        os.kill(member, signal.SIGKILL)


@needs_proc
def test_an_engine_that_cannot_be_stopped_is_reported_and_stays_recorded(
    box, monkeypatch: pytest.MonkeyPatch
) -> None:
    from dreamference.advisor import process_engine

    one = box()
    assert one.service.setup(0, "peer") == 0, one.lines
    monkeypatch.setattr(process_engine, "STOP_WAIT_S", 0.2, raising=False)
    monkeypatch.setattr(process_engine, "KILL_WAIT_S", 0.2, raising=False)
    with monkeypatch.context() as stuck:
        stuck.setattr(os, "kill", lambda pid, number: None)
        with pytest.raises(RuntimeError, match="does not stop"):
            one.service.remove()
        assert AdvisorState.read(one.root).installed and (one.root / "engine.pid").exists()
    monkeypatch.setattr(process_engine, "STOP_WAIT_S", 10.0)
    assert one.service.remove() == 0


@needs_proc
def test_setup_fails_when_its_front_cannot_listen(box) -> None:
    one = box()
    with socket.create_server(("127.0.0.1", 0)) as taken:
        one.engine.port = taken.getsockname()[1]
        one.engine.start_wait_s = 30  # a front that lives on elsewhere fails here, not in minutes
        assert one.service.setup(0, "peer") == 1
        assert any(PortClaim.advice(one.engine.port) in line for line in one.lines), one.lines
        assert not any("is set up" in line for line in one.lines)
        assert not AdvisorState.read(one.root).installed
        assert one.service.status() == 3
    assert one.engine._pid() is None


@needs_proc
def test_setup_needs_only_its_own_front_not_the_peers_half(box) -> None:
    one = box()
    one.peer.close()  # the other box is set up later
    assert one.service.setup(0, "peer") == 0, one.lines
    assert one.service.status() == 1  # at once: the front listens, the other half does not


@needs_proc
def test_a_failed_setup_on_a_fresh_box_puts_everything_back(box) -> None:
    one = box()
    one.peer_address = None  # the peer went away after the link was measured
    assert one.service.setup(0, "peer") == 1
    assert one.host.target == "graphical.target"
    assert one.files() == {}
    assert any("not on the network" in line for line in one.lines)
    assert one.service.status() == 3
    one.peer_address = "localhost"
    assert one.service.setup(0, "peer") == 0, one.lines
    assert one.host.target == "multi-user.target"


@needs_proc
def test_a_failed_second_setup_brings_the_first_one_back(box) -> None:
    one = box()
    assert one.service.setup(0, "peer") == 0, one.lines
    before, front = one.files(), one.engine._pid()
    assert set(before) == {"state.json", "link.key", "link.peers", "link.bind"}
    one.keys.peer_public = lambda peer: "ssh-ed25519 AAAAother"
    load, calls = one.engine.load, []

    def fail_once(model_dir: Path, half: int) -> None:
        calls.append(half)
        if len(calls) == 1:
            one.engine.unload()
            raise RuntimeError("refused")
        load(model_dir, half)

    one.engine.load = fail_once
    assert one.service.setup(1, "other") == 1
    assert calls == [1, 0]
    assert one.files() == before
    assert one.host.target == "multi-user.target"
    assert one.service.status() == 0, one.lines
    assert one.engine._pid() not in (None, front)


# ---- the engine's process belongs to the setup until a later command can find it ---------------


def _running(program: Path) -> list[int]:
    """Every process whose command names `program`: the front, the stage, or one still at its gate."""
    found = []
    for command in Path("/proc").glob("[0-9]*/cmdline"):
        with contextlib.suppress(OSError):
            if os.fsencode(program) in command.read_bytes():
                found.append(int(command.parent.name))
    return found


@pytest.mark.parametrize("fault", ["the disk is full", "interrupted", "no start time"])
def test_an_engine_that_could_not_be_recorded_does_not_stay_running(
    box, monkeypatch: pytest.MonkeyPatch, fault: str
) -> None:
    one = box()
    spawned: list[int] = []
    spawn, write, fired = one.engine._spawn, Path.write_text, []

    def track(*args: object) -> int:
        spawned.append(spawn(*args))
        return spawned[-1]

    def refuse(path: Path, *args: object, **kwargs: object) -> int:
        if path == one.root / "engine.pid":
            fired.append(path)
            raise KeyboardInterrupt if fault == "interrupted" else OSError(28, "No space left")
        return write(path, *args, **kwargs)

    monkeypatch.setattr(one.engine, "_spawn", track)
    with monkeypatch.context() as broken:
        if fault == "no start time":
            broken.setattr(one.engine, "_identity", lambda pid: fired.append(pid))
        else:
            broken.setattr(Path, "write_text", refuse)
        with contextlib.suppress(KeyboardInterrupt):
            one.service.setup(0, "peer")
    assert fired and len(spawned) == 1
    assert one.service.remove() == 0
    left = [pid for pid in (*spawned, *one.engine._group(spawned[0])) if one.engine._pid_alive(pid)]
    for pid in left:
        os.kill(pid, signal.SIGKILL)
    assert left == [], "remove succeeded and the engine still runs"
    assert not (one.root / "engine.pid").exists()
    assert one.service.status() == 3
    assert one.host.target == "graphical.target"


KILLED_SETUP = """
import os, signal, sys
from pathlib import Path
from dreamference.advisor import ProcessAdvisorEngine

root, stage = Path(sys.argv[1]), sys.argv[2]
write = Path.write_text

def die(path, *args, **kwargs):
    if path.name == "engine.pid":
        (root / "spawned").touch()
        os.kill(os.getpid(), signal.SIGKILL)
    return write(path, *args, **kwargs)

Path.write_text = die
ProcessAdvisorEngine(root, lambda: None, binary=stage).load(root, 1)
"""


@needs_proc
def test_a_setup_killed_before_the_record_leaves_no_engine(root: Path) -> None:
    # A name of its own: another run on this machine may use the same temporary path.
    stage = _stage(root / f"stage-{uuid.uuid4().hex}", "import time; time.sleep(60)")
    done = subprocess.run([sys.executable, "-c", KILLED_SETUP, str(root), str(stage)], timeout=60)
    assert done.returncode == -signal.SIGKILL and (root / "spawned").exists()
    deadline = time.monotonic() + 5
    while _running(stage) and time.monotonic() < deadline:
        time.sleep(0.05)
    left = _running(stage)
    for pid in left:
        os.kill(pid, signal.SIGKILL)
    assert left == [], "nothing recorded the engine, so nothing can stop it"


# ---- the model a setup starts with is the one it verified ---------------------------------------


@needs_proc
def test_a_purge_between_the_fetch_and_the_start_fails_the_setup(box) -> None:
    one = box()
    fetched, resume = threading.Event(), threading.Event()
    fetch, results = one.service.store.fetch, []

    def paused(*args: object) -> list[str]:
        names = fetch(*args)
        fetched.set()
        assert resume.wait(20)
        return names

    one.service.store.fetch = paused
    setup = threading.Thread(target=lambda: results.append(one.service.setup(0, "peer")))
    setup.start()
    try:
        assert fetched.wait(20) and one.service.store.present()
        assert one.service.remove(purge=True) == 0
    finally:
        resume.set()
        setup.join(30)
    assert not one.service.store.present()
    assert results == [1], one.lines
    assert any("deleted or changed" in line for line in one.lines)
    assert one.service.status() == 3
    assert one.engine._pid() is None and one.host.target == "graphical.target"
    one.service.store.fetch = fetch
    assert one.service.setup(0, "peer") == 0, one.lines


def _refuse_open_files(monkeypatch: pytest.MonkeyPatch) -> None:
    """Gives POSIX the rule of Windows: no file that is open is deleted, nor the folder it is in."""
    unlink, held = os.unlink, set()
    fdopen = os.fdopen

    def opened(fd: int, *args: object, **kwargs: object):
        handle = fdopen(fd, *args, **kwargs)
        held.add(handle)
        return handle

    def refused(path, *args: object, dir_fd: int | None = None, **kwargs: object) -> None:
        there = os.stat(path, dir_fd=dir_fd, follow_symlinks=False)
        if any(not one.closed and os.path.samestat(os.fstat(one.fileno()), there) for one in held):
            raise PermissionError(13, "the file is open", str(path))
        unlink(path, *args, dir_fd=dir_fd, **kwargs)

    monkeypatch.setattr(os, "fdopen", opened)
    monkeypatch.setattr(os, "unlink", refused)


@pytest.mark.parametrize("nth", [1, 2], ids=["first file", "later file"])
@pytest.mark.parametrize("system", ["this system", "open files stay"])
def test_a_purge_during_the_download_ends_it(
    box, engine_stage, monkeypatch, nth: int, system: str
) -> None:
    one = box()
    # The download ends before a stage would start, so no stage program has to run here.
    monkeypatch.setattr(one.engine, "unavailable", lambda: "")
    if stays := system == "open files stay" and sys.platform != "win32":
        _refuse_open_files(monkeypatch)
    source = one.service.env.source
    opened, served, removed, loads = source.open, [], [], []
    load = one.engine.load
    monkeypatch.setattr(one.engine, "load", lambda *args: loads.append(args) or load(*args))

    def purged_midway(name: str):
        served.append(name)
        if len(served) == nth:
            removed.append(one.service.remove(purge=True))
        return opened(name)

    source.open = purged_midway
    assert one.service.setup(0, "peer") == 1, one.lines
    # Windows deletes no open file: the one being written outlasts the purge, which says so (#3866).
    assert removed == [1 if stays or sys.platform == "win32" else 0], one.lines
    # The setup deletes what it held open: that one purge is enough.
    assert not one.service.store.dir.exists()
    assert any("deleted or changed" in line for line in one.lines), one.lines
    assert len(served) == nth  # no hours of download for a model that cannot be complete
    assert loads == [] and one.service.status() == 3 and one.engine._pid() is None
    assert one.service.remove(purge=True) == 0, one.lines
    assert not one.service.store.dir.exists()


@needs_proc
def test_a_pair_without_its_model_is_not_healthy(box) -> None:
    one = box()
    assert one.service.setup(0, "peer") == 0, one.lines
    assert one.service.status() == 0
    one.service.store.purge()
    assert one.service.status() == 1
    assert "model: missing (0 bytes)" in one.lines


@needs_proc
@pytest.mark.parametrize(
    "loss", ["a weight file", "a short weight file", "a small file", "one weight more", "the program",
             "another program"],
)  # fmt: skip
def test_a_half_that_is_not_whole_is_not_healthy_until_it_is_again(box, loss: str) -> None:
    one = box()
    assert one.service.setup(0, "peer") == 0, one.lines
    assert one.service.status() == 0, one.lines
    model, program = one.service.store.dir, Path(one.engine.binary)
    path = {
        "a weight file": model / "mixed.safetensors",
        "a short weight file": model / "mixed.safetensors",
        "a small file": model / "config.json",
        "one weight more": model / "extra.safetensors",
    }.get(loss, program)
    kept = path.read_bytes() if path.exists() else None
    if loss == "a short weight file":
        path.write_bytes(kept[:-1])
    elif loss in ("one weight more", "another program"):
        path.write_bytes((kept or b"") + b"\n# more\n")
    else:
        path.unlink()
    one.lines.clear()
    assert one.service.status() == 1
    assert not one.engine._ready()  # what the launcher asks
    assert any(line.startswith("engine: NOT answering") for line in one.lines)
    if path.parent == model:
        assert any(line.startswith("model: incomplete") for line in one.lines), one.lines
        advice = "Move what is not" if loss == "one weight more" else "Run the setup again"
        assert any(line.startswith(advice) for line in one.lines), one.lines
    if loss == "the program":
        assert any("is not installed" in line for line in one.lines), one.lines
    if kept is None:
        path.unlink()
    else:
        path.write_bytes(kept)
        path.chmod(0o755)
    assert one.service.status() == 0, one.lines


# ---- the pair answers only when the other half does ---------------------------------------------


@needs_proc
@pytest.mark.parametrize(
    "peer", ["an open port", "silent", "http", "short", "ack", "other error", "another key"]
)
def test_a_peer_that_is_no_advisor_stage_does_not_make_the_pair_healthy(box, peer: str) -> None:
    one = box()
    one.peer.close()
    if peer == "an open port":
        one.peer = socket.create_server(("localhost", 0))
        one.engine.link_port = one.peer.getsockname()[1]
    else:
        other = peer == "another key"
        one.peer = StagePeer(one.keys, reply="error" if other else peer, pinned=not other)
        one.engine.link_port = one.peer.port
    assert one.service.setup(0, "peer") == 0, one.lines  # setup needs only its own front
    assert one.service.status() == 1
    assert "engine: NOT answering" in one.lines
    if peer not in ("an open port", "another key"):
        assert one.peer.hellos  # it was asked


@needs_proc
def test_the_question_to_the_peer_is_the_links_hello_and_never_takes_its_link(box) -> None:
    one = box()
    assert one.service.setup(0, "peer") == 0, one.lines
    assert one.service.status() == 0 and one.service.status() == 0
    assert "engine: answering" in one.lines
    assert one.peer.adopted == 0
    head, body = one.peer.hellos[0][:40], one.peer.hellos[0][40:]
    golden = "474c4d530100010000000000000000000100000000000000" + "00" * 12
    assert head.hex() == golden + len(body).to_bytes(4, "little").hex()
    asked = json.loads(body)
    assert set(asked) == set(StagePeer.identity)
    assert asked["row_bytes"] == asked["fragment_bytes"] == 0  # no stage can accept it
    assert not list(one.root.glob(".hello-*"))  # the key's copy for ssl is gone


def test_offline_peer_question_ends_within_its_limit(monkeypatch, tmp_path):
    from dreamference.advisor.pair import AdvisorPair
    from dreamference.advisor.ssh_peer_status import SshPeerStatus
    from dreamference.node import node_pairing
    from dreamference.node.node_pairing import NodePairing

    _far_half_1(tmp_path, tmp_path, monkeypatch)
    elapsed = 0.0
    browsed = []

    def advance(seconds):
        nonlocal elapsed
        elapsed += seconds

    def browse(node_id, _within=None):
        browsed.append(node_id)

    # Advance only the resolver's clock. Its real retry loop runs without browsing the LAN.
    monkeypatch.setattr(
        node_pairing, "time", SimpleNamespace(monotonic=lambda: elapsed, sleep=advance)
    )
    monkeypatch.setattr(NodePairing, "_resolved", {})
    monkeypatch.setattr(NodePairing, "resolve_wait_s", 60.0)
    monkeypatch.setattr(NodePairing, "_advertised", staticmethod(browse))
    timeout = 0.25

    assert SshPeerStatus(AdvisorPair()).record("peer", timeout) is None
    assert browsed, "The question never tried to find the paired peer"
    assert elapsed <= timeout, f"Peer discovery used {elapsed:g}s of a {timeout:g}s question"


class SlowNetwork:
    """A paired "peer" on one simulated clock; each browse takes all the time it is allowed."""

    def __init__(self, monkeypatch: pytest.MonkeyPatch, folder: Path, found_at: float) -> None:
        from dreamference.advisor import pair, ssh_peer_status
        from dreamference.advisor.ssh_reply import SshReply
        from dreamference.node import node_pairing
        from dreamference.node.node_pairing import NodePairing

        _far_half_1(folder, folder, monkeypatch)
        self.now, self.found_at, self.limits = 0.0, found_at, []
        clock = SimpleNamespace(monotonic=lambda: self.now, sleep=self.sleep)
        for module in (node_pairing, pair, ssh_peer_status):
            monkeypatch.setattr(module, "time", clock, raising=False)
        monkeypatch.setattr(NodePairing, "_resolved", {})
        monkeypatch.setattr(NodePairing, "resolve_wait_s", 60.0)
        monkeypatch.setattr(node_pairing.NodeBrowser, "browse", self.browse)
        monkeypatch.setattr(SshReply, "read", self.silent)

    def sleep(self, seconds: float) -> None:
        self.now += seconds

    def browse(self, timeout: float = 6.0, **_) -> list[dict[str, str]]:
        self.now += timeout
        if self.now < self.found_at:
            return []
        return [{"node": "a" * 32, "address": PROBE_HOST, "name": "peer"}]

    def silent(self, argv: list[str], *, timeout: float, **_) -> None:
        self.limits.append(timeout)
        self.now += timeout
        raise subprocess.TimeoutExpired(argv[:1], timeout)


@pytest.mark.parametrize("found_at", [6.0, math.inf], ids=["found late, ssh silent", "never found"])
def test_finding_the_peer_and_its_reply_share_one_limit(monkeypatch, tmp_path, capsys, found_at):
    """#6170: a browse that hangs is cut at the limit too, and the line names the real limit."""
    from dreamference.advisor.pair import AdvisorPair
    from dreamference.advisor.ssh_peer_status import SshPeerStatus

    network = SlowNetwork(monkeypatch, tmp_path, found_at)
    assert SshPeerStatus(AdvisorPair()).record("peer", 10.0) is None
    assert network.now <= 10.0, f"One question of 10s took {network.now:g}s"
    assert network.limits == ([4.0] if found_at == 6.0 else [])
    assert ("for up to 10 s" in capsys.readouterr().out) is (found_at != 6.0)


def test_the_check_of_an_older_pairing_is_inside_the_limit(monkeypatch, tmp_path):
    """#6170: a pairing that an older release saved is checked first, which looks for the node too."""
    from dreamference.advisor.pair import AdvisorPair
    from dreamference.advisor.ssh_peer_status import SshPeerStatus
    from dreamference.node.node_pairing import NodePairing

    network = SlowNetwork(monkeypatch, tmp_path, math.inf)
    older = {"node": "a" * 32, "name": "peer", "user": "u", "ssh_port": 22}
    NodePairing.record_path("a" * 32).write_text(json.dumps(older))
    assert SshPeerStatus(AdvisorPair()).record("peer", 10.0) is None
    assert network.now <= 10.0, f"One question of 10s took {network.now:g}s"
    assert network.limits == []  # an unchecked pairing is asked nothing


def test_a_round_leaves_no_question_running_after_its_limit(monkeypatch, tmp_path):
    """#6170: the command waits at its exit for every thread that still looks for a machine."""
    from dreamference.advisor.pair import AdvisorPair
    from dreamference.advisor.ssh_peer_status import SshPeerStatus
    from dreamference.advisor.stage_answers import StageAnswers
    from dreamference.node.node_pairing import NodePairing

    _far_half_1(tmp_path, tmp_path, monkeypatch)
    monkeypatch.setattr(NodePairing, "_resolved", {})
    monkeypatch.setattr(NodePairing, "resolve_wait_s", 6.0)
    monkeypatch.setattr(NodePairing, "_advertised", staticmethod(lambda *_: None))
    before = set(threading.enumerate())
    assert StageAnswers.ask({1: "peer"}, SshPeerStatus(AdvisorPair()).record, 0.2) == {1: None}
    asking = set(threading.enumerate()) - before
    for thread in asking:
        thread.join(2.0)
    assert not any(thread.is_alive() for thread in asking), "A question runs on after its round"


def test_peer_question_ends_when_ssh_never_answers(monkeypatch, tmp_path):
    from dreamference.advisor.pair import AdvisorPair
    from dreamference.advisor.ssh_peer_status import SshPeerStatus
    from dreamference.node.node_pairing import NodePairing

    _far_half_1(tmp_path, tmp_path, monkeypatch)
    monkeypatch.setattr(NodePairing, "_resolved", {})
    monkeypatch.setattr(
        NodePairing, "_advertised", staticmethod(lambda *_: {"address": PROBE_HOST, "name": "peer"})
    )
    real_popen = subprocess.Popen
    asked = []

    def silent_ssh(argv, *args, **kwargs):
        assert argv[0] == "ssh" and argv[-1] == "advisor-record"
        child = real_popen([sys.executable, "-c", "import time; time.sleep(5)"], *args, **kwargs)
        asked.append(child)
        return child

    monkeypatch.setattr(subprocess, "Popen", silent_ssh)
    began = time.monotonic()
    assert SshPeerStatus(AdvisorPair()).record("peer", timeout=0.25) is None
    assert len(asked) == 1 and asked[0].poll() is not None
    assert time.monotonic() - began < 3, "The question waited for the silent SSH child to exit"


def test_half_1_asks_half_0_whether_the_pair_answers(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path, capfd
) -> None:
    from dreamference.advisor.ssh_peer_status import SshPeerStatus
    from dreamference.node.node_serve import NodeServe

    for body, ready in ((b"ready\n", True), (b"not ready\n", False), (b"", False)):
        with monkeypatch.context() as patched:
            fixture_ssh(patched, "advisor-status", body)
            assert SshPeerStatus(FixturePair()).ready("peer") is ready  # type: ignore[arg-type]

    root = tmp_path / ".local/share/dreamference/advisor"
    root.mkdir(parents=True)
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setattr(Path, "home", lambda: tmp_path)
    monkeypatch.setattr(ProcessAdvisorEngine, "healthy", lambda self: self.root == root)
    peer = "ssh-ed25519 AAAApeer"
    (root / "link.peers").write_text(peer + "\n")
    tag = NodeServe.key_tag(peer)
    for half, asker, said in (
        (0, tag, "ready\n"),
        (0, NodeServe.key_tag("ssh-ed25519 AAAAother"), "not ready\n"),  # its pair is another one
        (0, None, "not ready\n"),
        (1, tag, "not ready\n"),  # only half 0 has asked the other half
    ):
        AdvisorState(installed=True, half=half).write(root)
        assert NodeServe.serve("advisor-status", asker) == 0
        assert capfd.readouterr().out == said
    assert NodeServe.serve("advisor-status now", tag) == 2


# ---- the size of the download ---------------------------------------------------------------------


def _release() -> tuple[list[ManifestEntry], dict[str, int]]:
    """The 44 entries the pinned commit lists, and the size of each."""
    path = Path(__file__).parent / "fixtures" / "advisor" / "release_manifest.json"
    rows = json.loads(path.read_text())
    return [ManifestEntry(*row[:3]) for row in rows], {row[0]: row[3] for row in rows}


def test_the_page_states_what_each_box_downloads_from_the_pinned_release(tmp_path: Path) -> None:
    from dreamference.advisor.stage_layout import PAIR

    entries, sizes = _release()

    class Release:
        def manifest(self) -> list[ManifestEntry]:
            return entries

    page = (Path(__file__).parent.parent / "docs" / "dev" / "advisor.md").read_text("utf-8")
    for half in (0, 1):
        wanted = ModelStore(tmp_path, PAIR.manifest).wanted(Release(), half)
        size = sum(sizes[entry.name] for entry in wanted)
        assert size == 204_476_282_862  # the bytes the pinned commit lists
        assert f"about {size / 1e9:.0f} GB free on each box" in page
    assert "only this box's half" not in page


def _free(monkeypatch: pytest.MonkeyPatch, free: int) -> None:
    import shutil

    monkeypatch.setattr(shutil, "disk_usage", lambda path: shutil._ntuple_diskusage(99, 99, free))


@needs_proc
def test_a_disk_without_room_is_refused_before_anything_is_fetched(
    box, monkeypatch: pytest.MonkeyPatch
) -> None:
    one = box()
    source, opened = one.service.env.source, []
    fetch = source.open
    source.open = lambda name: opened.append(name) or fetch(name)
    _free(monkeypatch, 23)  # half 0 needs 6 + 6 + 10 + 2 bytes
    assert one.service.setup(0, "peer") == 1
    assert opened == [] and not one.service.store.present()
    assert any("still to download" in line and "free" in line for line in one.lines), one.lines
    assert one.host.target == "graphical.target" and one.files() == {}
    _free(monkeypatch, 24)
    assert one.service.setup(0, "peer") == 0, one.lines
    assert any("The model takes" in line for line in one.lines)
    assert one.service.remove() == 0
    (one.root / "model" / "config.json").unlink()
    _free(monkeypatch, 2)  # only the missing file counts
    assert one.service.setup(0, "peer") == 0, one.lines
    _free(monkeypatch, 0)
    assert one.service.setup(0, "peer") == 0, one.lines


def test_the_pinned_digest_is_the_digest_of_the_recorded_release_manifest() -> None:
    """The fixture is the 44 entries the pinned commit lists (name, sha256, half, size)."""
    from dreamference.advisor.stage_layout import PAIR

    entries, _ = _release()
    assert len(entries) == 44
    assert ModelStore.manifest_digest(entries) == PAIR.manifest


@pytest.fixture
def streaming_pair(tmp_path, request):
    """The real HTTP front and token decoder over a stage controlled by the test socket."""
    from http.client import HTTPConnection
    from threading import Thread

    from tokenizers import Tokenizer

    from dreamference.advisor.advisor_http_server import AdvisorHttpServer
    from dreamference.advisor.stage_generator import StageGenerator

    stage = tmp_path / "stage.py"
    stage.write_text(
        """import json, os, socket, sys
from pathlib import Path
first, ids = map(json.loads, sys.argv[2:4])
if "--out" not in sys.argv and "legacy" in Path(sys.argv[sys.argv.index("--prompts") + 1]).read_text():
    print(json.dumps({"ids": ids}))
elif os.environ.get("RAGON_ADVISOR_STREAM_IDS") == "1":
    with socket.create_connection(("localhost", int(sys.argv[1])), timeout=5) as control:
        for token in first:
            print(token, flush=True)
        if control.recv(1) != b"g":
            sys.exit(3)
        for token in ids[len(first):]:
            print(token, flush=True)
        print(json.dumps({"ids": ids}), flush=True)
else:
    if "hold-nonstreaming-stage" in Path(sys.argv[sys.argv.index("--prompts") + 1]).read_text():
        with socket.create_connection(("localhost", int(sys.argv[1])), timeout=8) as control:
            if control.recv(1) != b"g":
                sys.exit(3)
    Path(sys.argv[sys.argv.index("--out") + 1]).write_text(json.dumps({"ids": ids}))
""",
        encoding="utf-8",
    )
    tokenizer_path = tmp_path / "tokenizer.json"
    _tokenizer_json(tokenizer_path)
    tokenizer = Tokenizer.from_file(str(tokenizer_path))
    thinking, stop = getattr(request, "param", (False, None))
    first = [1]
    if thinking:
        prefix = ["\ninternal {scratch}\n", "</think>", "\n\nadvice"]
        tokenizer.add_tokens(["<think>", *prefix])
        first = [tokenizer.token_to_id(piece) for piece in prefix]
        if thinking == "unclosed":
            first = first[:1]
    ids = [*first, 2]
    if stop:
        tokenizer.add_special_tokens([stop])
        ids.append(tokenizer.token_to_id(stop))
    tokenizer.save(str(tokenizer_path))
    with socket.socket() as control:
        control.bind(("localhost", 0))
        control.listen(1)
        control.settimeout(5)
        argv = [
            sys.executable,
            str(stage),
            str(control.getsockname()[1]),
            json.dumps(first),
            json.dumps(ids),
        ]
        server = AdvisorHttpServer(StageGenerator(argv, tmp_path), lambda: True, 0)
        thread = Thread(target=server.serve_forever)
        thread.start()
        connection = HTTPConnection("localhost", server.port, timeout=5)

        def ask(stream, content="hi", status=200):
            waiting = (
                connection
                if status is not None
                else HTTPConnection("localhost", server.port, timeout=5)
            )
            waiting.request(
                "POST",
                "/v1/chat/completions",
                json.dumps({"messages": [{"role": "user", "content": content}], "stream": stream}),
                {"Content-Type": "application/json"},
            )
            if status is None:
                return waiting
            response = waiting.getresponse()
            assert response.status == status
            return response

        try:
            yield ask, control, server.httpd.busy
        finally:
            connection.close()
            server.httpd.shutdown()
            server.httpd.server_close()
            thread.join(5)


def _first_word(response):
    assert response.getheader("Content-Type") == "text/event-stream"
    data = response.readline()
    assert data.startswith(b"data: ")
    assert json.loads(data[6:])["choices"][0]["delta"]["content"] == "advice"
    assert response.readline() == b"\n"


def test_advisor_words_arrive_while_the_pair_is_still_decoding(streaming_pair):
    ask, control, _ = streaming_pair
    with ask(True) as response, control.accept()[0] as peer:
        _first_word(response)
        peer.sendall(b"g")
        event, done = response.read().decode().strip().split("\n\n")
        assert (
            json.loads(event.removeprefix("data: "))["choices"][0]["delta"]["content"] == " given"
        )
        assert done == "data: [DONE]"


def test_advisor_cancel_stops_the_silent_pair(streaming_pair):
    ask, control, busy = streaming_pair
    with ask(True) as response, control.accept()[0] as peer:
        peer.settimeout(2)
        _first_word(response)
        response.close()
        try:
            left = peer.recv(1)
        except ConnectionResetError:  # Windows says so for a socket closed with bytes unread
            left = b""
        assert left == b""  # The blocked stage has exited without a release.
    assert busy.acquire(timeout=2)  # The request handler has also released its slot.
    busy.release()
    with ask(False) as following:
        assert json.load(following)["choices"][0]["message"]["content"] == "advice given"


def test_advisor_cancel_stops_the_nonstreaming_pair(streaming_pair):
    ask, control, busy = streaming_pair
    with (
        contextlib.closing(ask(False, "hold-nonstreaming-stage", status=None)) as client,
        control.accept()[0] as peer,
    ):
        with ask(False, status=429):
            pass
        client.close()
        peer.settimeout(3)
        try:
            assert peer.recv(1) == b""
        except ConnectionResetError:
            pass  # Windows can reset the socket when the stage is killed.
        except TimeoutError:
            pytest.fail("the nonstreaming stage still computes after its client disconnected")
    assert busy.acquire(timeout=3)
    busy.release()
    with ask(False) as following:
        assert json.load(following)["choices"][0]["message"]["content"] == "advice given"


def test_advisor_broken_stage_never_announces_completion(streaming_pair):
    ask, control, _ = streaming_pair
    with ask(True) as response, control.accept()[0] as peer:
        _first_word(response)
        peer.sendall(b"x")
        assert response.read() == b""


def test_advisor_stream_off_keeps_whole_answer(streaming_pair):
    ask, _, _ = streaming_pair
    with ask(False) as response:
        assert response.getheader("Content-Type") == "application/json"
        assert json.load(response)["choices"][0]["message"]["content"] == "advice given"


def test_advisor_stream_accepts_the_existing_stage_final_record(streaming_pair):
    ask, _, _ = streaming_pair
    with ask(True, "legacy") as response:
        events = response.read().decode().strip().split("\n\n")
    assert events.pop() == "data: [DONE]"
    pieces = [
        json.loads(e.removeprefix("data: "))["choices"][0]["delta"]["content"] for e in events
    ]
    assert "".join(pieces) == "advice given"


@pytest.mark.parametrize(
    "streaming_pair",
    [
        (True, "<|user|>"),
        (True, "<|endoftext|>"),
        (True, "<|observation|>"),
        (False, "<|user|>"),
    ],
    indirect=True,
)
def test_advisor_token_stream_keeps_only_the_answer(streaming_pair):
    ask, control, _ = streaming_pair
    with ask(True) as response, control.accept()[0] as peer:
        event = response.readline()
        assert event.startswith(b"data: ")
        first = json.loads(event[6:])["choices"][0]["delta"]["content"]
        assert first.strip() == "advice"
        assert response.readline() == b"\n"
        peer.sendall(b"g")
        events = response.read().decode().strip().split("\n\n")
        assert events.pop() == "data: [DONE]"
        pieces = [
            json.loads(event.removeprefix("data: "))["choices"][0]["delta"]["content"]
            for event in events
        ]
        assert (first + "".join(pieces)).strip() == "advice given"

    with ask(False) as response:
        assert json.load(response)["choices"][0]["message"]["content"].strip() == "advice given"


@pytest.mark.parametrize("streaming_pair", [("unclosed", None)], indirect=True)
@pytest.mark.parametrize("stream", [False, True])
def test_finished_stage_with_unclosed_reasoning_reports_only_its_reason(streaming_pair, stream):
    ask, _, _ = streaming_pair
    expected = {"error": "incomplete advisor reasoning span", "reason": "incomplete_reasoning"}
    with ask(stream, "legacy", status=200 if stream else 503) as response:
        if stream:
            event = response.read().decode().strip()
            assert event.startswith("data: ")
            assert json.loads(event[6:]) == expected
        else:
            assert json.load(response) == expected
