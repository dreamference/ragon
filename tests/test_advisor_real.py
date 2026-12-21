"""The real advisor engine, Hugging Face source and ssh probe, driven through injected seams."""

import hashlib
import io
import json
import socket
import subprocess
import sys
import time
import types
from pathlib import Path

import pytest

from dreamference.advisor import (
    AdvisorEnv,
    AdvisorService,
    AdvisorState,
    HuggingFaceSource,
    LinkReading,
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


def _digest(source) -> str:
    from dreamference.advisor.store import ModelStore

    return ModelStore.manifest_digest(source.manifest())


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
        AdvisorState(half=1).write(root)
        again = ProcessAdvisorEngine(root, lambda: "h")  # a later command: only the pid file
        again.serving = lambda h, p: True
        assert again.healthy()
        again.unload()
        assert not again.healthy()
        spawn.procs[0].wait(timeout=5)
        assert not (root / "engine.pid").exists()
    finally:
        spawn.reap()


def test_engine_never_signals_a_reused_pid(root: Path) -> None:
    """A pid file left by an earlier boot names whatever process holds that pid now."""
    bystander = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
    try:
        for saved in (f"{bystander.pid} 1", str(bystander.pid)):  # other start time; old bare pid
            (root / "engine.pid").write_text(saved, encoding="utf-8")
            engine = ProcessAdvisorEngine(root, lambda: "h")
            engine.unload()
            assert bystander.poll() is None
            assert not (root / "engine.pid").exists()
        assert not engine.healthy()
    finally:
        bystander.kill()
        bystander.wait(timeout=5)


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
    assert ran[0][-1].startswith("advisor-link-probe ") and "advisor-pair" not in ran[0]
    assert reading.rtt_ms == pytest.approx(1.0)
    assert reading.mbit_s == pytest.approx(16.0)


def test_ssh_link_keys_reads_the_peer_key_over_the_pair_link() -> None:
    class Pair:
        def link_argv(self, peer: str) -> list[str]:
            return ["ssh", "u@h", "advisor-pair"]

    def run(argv: list[str], **kw: object) -> subprocess.CompletedProcess[str]:
        assert argv[:2] == ["ssh", "u@h"] and argv[-1] == "advisor-link-key"
        return subprocess.CompletedProcess(argv, 0, stdout="ssh-ed25519 AAAAkey comment\n")

    keys = SshLinkKeys(Pair(), run)  # type: ignore[arg-type]
    assert keys.peer_public("p") == "ssh-ed25519 AAAAkey"
    bad = SshLinkKeys(
        Pair(),  # type: ignore[arg-type]
        lambda argv, **kw: subprocess.CompletedProcess(argv, 0, stdout="ssh-rsa AAAA x\n"),
    )
    with pytest.raises(RuntimeError, match="ed25519"):
        bad.peer_public("p")


def test_a_running_process_without_the_http_path_is_not_healthy(root: Path) -> None:
    """A live process that serves nothing on the endpoint (the old, process-only liveness) is not healthy."""
    spawn = Spawner()
    engine = ProcessAdvisorEngine(root, lambda: "h", spawn=spawn)
    engine.port = _free_port()
    try:
        engine.load(Path("/m"), 0)
        assert spawn.argvs[0][1:3] == ["-m", "dreamference.advisor.http_server"]
        assert not engine.healthy()
        assert engine.endpoint() == (f"http://127.0.0.1:{engine.port}", "")
    finally:
        engine.unload()
        spawn.reap()


def _free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


FAKE_STAGE = """#!{python}
import json, sys
a = sys.argv
prompts = json.loads(open(a[a.index("--prompts") + 1]).readline())
assert prompts["messages"][-1]["content"] == "hi", prompts
open(a[a.index("--out") + 1], "a").write(json.dumps({{"ids": [1, 2]}}) + "\\n")
"""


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


def test_combined_setup_serves_http_end_to_end(tmp_path: Path) -> None:
    """#1832 engine + #1857 link files + #1834 wiring + the HTTP front, on one fresh half-0 box.

    The spawned process is the real `dreamference.advisor.http_server` over a fake stage program;
    the peer is a listening socket. The assertions use the launcher client's own two calls.
    """
    root = tmp_path / "fresh"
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

    peer = socket.socket()
    peer.bind(("127.0.0.1", 0))
    peer.listen()
    engine = ProcessAdvisorEngine(root, lambda: "127.0.0.1", binary=str(stage), spawn=spawn)
    engine.port, engine.link_port = _free_port(), peer.getsockname()[1]
    service = AdvisorService(
        AdvisorEnv(
            root,
            engine,
            HuggingFaceSource("r/m", fake_get),
            Host(),
            Probe(),
            Keys(tmp_path),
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
    import threading

    from dreamference.advisor.advisor_http_server import AdvisorHttpServer
    from dreamference.advisor.stage_generator import StageGenerator

    ran = {}

    def run(argv, **kwargs):
        ran["argv"] = argv
        return subprocess.CompletedProcess(argv, 5, b"", b"")

    server = AdvisorHttpServer(
        StageGenerator(["stage"], tmp_path, run=run, decode=lambda c, i: ""), 0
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


def _dispatcher_run(monkeypatch, tmp_path, key_text: str | None):
    """A `run` that feeds the client's final ssh word to the node dispatcher, as sshd would."""
    from dreamference.node.node_pairing import KEY_NAME
    from dreamference.node.node_serve import NodeServe

    monkeypatch.setenv("HOME", str(tmp_path))
    if key_text is not None:
        (tmp_path / ".ssh").mkdir()
        (tmp_path / ".ssh" / f"{KEY_NAME}.pub").write_text(key_text)
    answers: list[int] = []

    def run(argv, **kw):
        out = io.BytesIO()
        monkeypatch.setattr(
            "sys.stdout",
            types.SimpleNamespace(buffer=out, write=lambda s: len(s), flush=lambda: None),
        )
        answers.append(NodeServe.serve(argv[-1]))
        if answers[-1] != 0:
            raise subprocess.CalledProcessError(answers[-1], argv)
        data = out.getvalue()
        return subprocess.CompletedProcess(
            argv, 0, data if kw.get("text") is None else data.decode(), b""
        )

    return run, answers


def test_the_probe_and_the_key_request_are_served_by_the_restricted_dispatcher(
    monkeypatch, tmp_path
) -> None:
    class Pair:
        def link_argv(self, peer: str) -> list[str]:
            return ["ssh", "u@127.0.0.1", "advisor-pair"]

    run, answers = _dispatcher_run(monkeypatch, tmp_path, "ssh-ed25519 AAAAkey comment\n")
    keys = SshLinkKeys(Pair(), run)  # type: ignore[arg-type]
    assert keys.peer_public("p") == "ssh-ed25519 AAAAkey"
    probe = SshLinkProbe(Pair(), run)  # type: ignore[arg-type]
    probe._connect_s = lambda address: 0.001  # type: ignore[method-assign]
    assert probe.measure("p").mbit_s > 0
    assert answers == [0, 0]


def test_the_dispatcher_refuses_other_probe_and_key_shapes(monkeypatch, tmp_path) -> None:
    from dreamference.node.node_serve import NodeServe

    _dispatcher_run(monkeypatch, tmp_path, None)
    for request in (
        "advisor-link-probe",
        "advisor-link-probe -1",
        "advisor-link-probe 999999999999",
        "advisor-link-key extra",
        "head -c 5 /dev/zero",
    ):
        assert NodeServe.serve(request) == 2
    assert NodeServe.serve("advisor-link-key") == 1


def test_the_pinned_digest_is_the_digest_of_the_recorded_release_manifest() -> None:
    """The fixture is the 44 entries the pinned commit lists (name, sha256, half)."""
    from dreamference.advisor.manifest_entry import ManifestEntry
    from dreamference.advisor.release_manifest import RELEASE_MANIFEST_DIGEST
    from dreamference.advisor.store import ModelStore

    rows = json.loads(
        (Path(__file__).parent / "fixtures" / "advisor" / "release_manifest.json").read_text()
    )
    entries = [ManifestEntry(name, sha, half) for name, sha, half in rows]
    assert len(entries) == 44
    assert ModelStore.manifest_digest(entries) == RELEASE_MANIFEST_DIGEST


@pytest.fixture
def streaming_pair(tmp_path):
    """The real HTTP front and token decoder over a stage controlled by the test socket."""
    from http.client import HTTPConnection
    from threading import Thread

    from dreamference.advisor.advisor_http_server import AdvisorHttpServer
    from dreamference.advisor.stage_generator import StageGenerator

    stage = tmp_path / "stage.py"
    stage.write_text(
        """import json, os, socket, sys
from pathlib import Path
if "--out" not in sys.argv and "legacy" in Path(sys.argv[sys.argv.index("--prompts") + 1]).read_text():
    print(json.dumps({"ids": [1, 2]}))
elif os.environ.get("RAGON_ADVISOR_STREAM_IDS") == "1":
    with socket.create_connection(("localhost", int(sys.argv[1])), timeout=5) as control:
        print(1, flush=True)
        if control.recv(1) != b"g":
            sys.exit(3)
        print(2, flush=True)
        print(json.dumps({"ids": [1, 2]}), flush=True)
else:
    Path(sys.argv[sys.argv.index("--out") + 1]).write_text(json.dumps({"ids": [1, 2]}))
""",
        encoding="utf-8",
    )
    _tokenizer_json(tmp_path / "tokenizer.json")
    with socket.socket() as control:
        control.bind(("localhost", 0))
        control.listen(1)
        control.settimeout(5)
        argv = [sys.executable, str(stage), str(control.getsockname()[1])]
        server = AdvisorHttpServer(StageGenerator(argv, tmp_path), 0)
        thread = Thread(target=server.serve_forever)
        thread.start()
        connection = HTTPConnection("localhost", server.port, timeout=5)

        def ask(stream, content="hi"):
            connection.request(
                "POST",
                "/v1/chat/completions",
                json.dumps({"messages": [{"role": "user", "content": content}], "stream": stream}),
                {"Content-Type": "application/json"},
            )
            response = connection.getresponse()
            assert response.status == 200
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
        assert peer.recv(1) == b""  # The blocked stage has exited without a release.
    assert busy.acquire(timeout=2)  # The request handler has also released its slot.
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
