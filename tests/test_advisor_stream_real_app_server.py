"""The built `ragon app-server` sends an Advisor's words to a window while they arrive (tracker #225).

The launcher, its Stop hook and the app-server are the built product. The model and the pair are
stand-ins: the pair holds the rest of its answer until the window has shown the first words.

`ragon advise "<question>"` of the same product writes into a pipe that has no room for a while, for
good, or any more: each word arrives once, or the command reports the failure (tracker #1810).

Run with `RAGON_BIN` naming a built `ragon`; `RAGON_RELEASE_GATE=1` turns a missing binary into a
failure.
"""

import hashlib
import json
import os
import select
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from collections.abc import Iterator
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest

from tests.test_automation_run_one_real_app_server import StandIn, event
from tests.test_heartbeat_real_app_server import RAGON, AppServer

ADVICE = "Check the empty input first."
METADATA = {"verdict": "revise", "findings": [], "next_step": ""}
WAIT_S = 30

pytestmark = [
    pytest.mark.installed_binary,
    pytest.mark.skipif(sys.platform != "linux", reason="needs a ragon built on this machine"),
]


class Model(StandIn):
    """Says that the work is done, which is what the Stop hook asks the pair about."""

    def do_POST(self) -> None:  # noqa: N802
        """Answers every request with the same message."""
        body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        self.server.bodies.append(body.decode())  # type: ignore[attr-defined]
        text = {"type": "output_text", "text": "Done, the flag works.", "annotations": []}
        item = {"type": "message", "id": "msg-1", "role": "assistant", "content": [text]}
        usage = {"input_tokens": 10, "output_tokens": 5, "total_tokens": 15}
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        self.wfile.write(event("response.created", response={"id": "resp-1"}))
        self.wfile.write(event("response.output_item.done", output_index=0, item=item))
        self.wfile.write(event("response.completed", response={"id": "resp-1", "usage": usage}))


class Pair(BaseHTTPRequestHandler):
    """The Advisor's address on this box."""

    def log_message(self, *_args: object) -> None:
        """Keeps the test's output clean."""

    def _reply(self, body: dict) -> None:
        data = json.dumps(body).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self) -> None:
        """The probe before a question."""
        self._reply({"data": [{"id": "fixture", "state": "ready"}]})

    def _words(self, text: str) -> None:
        self.wfile.write(event("chunk", choices=[{"delta": {"content": text}}]))
        self.wfile.flush()

    def do_POST(self) -> None:
        """A whole answer, or the first words and the rest once the test allows it."""
        server = self.server
        asked = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        server.asked.append(asked["stream"])  # type: ignore[attr-defined]
        if not asked["stream"]:
            answer = json.dumps({**METADATA, "next_step": ADVICE})
            self._reply({"choices": [{"message": {"content": answer}}]})
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        self._words(ADVICE[:9])
        if server.hold:  # type: ignore[attr-defined]
            self.connection.settimeout(WAIT_S)
            try:
                stopped = self.connection.recv(1) == b""
            except ConnectionResetError:
                stopped = True
            except TimeoutError:
                stopped = False
            if stopped:
                server.stopped.set()  # type: ignore[attr-defined]
            return
        if server.shown.wait(WAIT_S):  # type: ignore[attr-defined]
            self._words(f"{ADVICE[9:]}\n{json.dumps(METADATA)}")
            self.wfile.write(b"data: [DONE]\n\n")


class SlowPair(Pair):
    """Sends the first words, more words and the end of its answer when the test says so."""

    def do_POST(self) -> None:
        """One streamed answer in three parts."""
        server = self.server
        self.rfile.read(int(self.headers["Content-Length"]))
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        self._words("first")
        if not server.release.wait(WAIT_S):  # type: ignore[attr-defined]
            return
        self._words(server.more)  # type: ignore[attr-defined]
        server.sent.set()  # type: ignore[attr-defined]
        if server.finish.wait(WAIT_S):  # type: ignore[attr-defined]
            try:
                self._words(f"\n{json.dumps(METADATA)}")
                self.wfile.write(b"data: [DONE]\n\n")
            except OSError:  # The command has already ended.
                return


@pytest.fixture
def base() -> Iterator[Path]:
    """A home that is not under /tmp, where the app-server refuses to create its helpers."""
    if not RAGON.is_file():
        message = f"no built ragon at {RAGON}"
        if os.environ.get("RAGON_RELEASE_GATE") == "1":
            pytest.fail(message)
        pytest.skip(message)
    import pwd  # POSIX only, so not at the top: the file is collected on Windows too.

    cache = Path(pwd.getpwuid(os.getuid()).pw_dir) / ".cache"
    cache.mkdir(exist_ok=True)
    folder = Path(tempfile.mkdtemp(prefix="advisor-stream-", dir=cache))
    yield folder
    shutil.rmtree(folder, ignore_errors=True)


def serve(handler: type[BaseHTTPRequestHandler], **state: object) -> ThreadingHTTPServer:
    """A stand-in on a free loopback port, with `state` for its handler."""
    server = ThreadingHTTPServer(("127.0.0.1", 0), handler)
    for name, value in state.items():
        setattr(server, name, value)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


def set_up(folder: Path, url: str) -> None:
    """What `ragon-admin advisor setup` leaves on this box, for the pair at `url`."""
    folder.mkdir()
    key, peers = b"fixture local key", b"ssh-ed25519 fixture peer key"
    (folder / "link.key").write_bytes(key)
    (folder / "link.peers").write_bytes(peers)
    digest = hashlib.sha256()
    for part in (b"ragon-advisor-link-binding-v1", b"peer", url.encode(), b"", b"", key, peers):
        digest.update(len(part).to_bytes(8, "big") + part)
    (folder / "link.bind").write_text(digest.hexdigest())
    state = {"installed": True, "half": 0, "peer": "peer", "url": url, "ca_file": ""}
    (folder / "state.json").write_text(json.dumps(state))


def changed_repository(work: Path) -> None:
    """A repository with a change that is not committed: the Stop hook asks about nothing else."""
    git = ["git", "-C", str(work), "-c", "user.name=t", "-c", "user.email=t@t.t"]
    work.mkdir()
    subprocess.run([*git, "init", "-q"], check=True)
    (work / "a.txt").write_text("before\n")
    subprocess.run([*git, "add", "."], check=True)
    subprocess.run([*git, "commit", "-qm", "init"], check=True)
    (work / "a.txt").write_text("after\n")


@pytest.mark.parametrize("case", ["on", "stopped", "off"])
def test_a_window_gets_the_words_of_the_running_consult(base: Path, case: str) -> None:
    model = serve(Model, bodies=[])
    shown, stopped = threading.Event(), threading.Event()
    pair = serve(Pair, asked=[], shown=shown, stopped=stopped, hold=case == "stopped")
    home, work, config = base / "home", base / "work", base / "dreamference.toml"
    home.mkdir()
    changed_repository(work)
    set_up(base / "setup", f"http://127.0.0.1:{pair.server_address[1]}")
    config.write_text("[features]\nadvisor_stream = true\n" if case != "off" else "")
    env = {
        "PATH": "/usr/bin:/bin",
        "HOME": str(home),
        "CODEX_HOME": str(home),
        "RAGON_ADVISOR_STATE_DIR": str(base / "setup"),
        "DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{model.server_address[1]}",
        "DREAMFERENCE_CONFIG_PATH": str(config),
        "DREAMFERENCE_RAGON_GMAIL": "false",
        "NO_COLOR": "1",
    }
    seen: list[dict] = []

    def is_seen(*methods: str):
        def wanted(message: dict) -> bool:
            seen.append(message)
            return message.get("method") in methods

        return wanted

    with AppServer(RAGON, work, env) as server:
        thread = server.request("thread/start", {"cwd": str(work)})["thread"]["id"]
        text = [{"type": "text", "text": "Add the flag."}]
        turn = server.request("turn/start", {"threadId": thread, "input": text})["turn"]["id"]
        if case != "off":
            first = server.until("the first words", is_seen("advisor/progress", "turn/completed"))
            assert first["method"] == "advisor/progress", seen
            sent = first["params"]
            assert (sent["threadId"], sent["turnId"]) == (thread, turn)
            assert sent["text"] == ADVICE[:9]
            assert "hook/completed" not in [message.get("method") for message in seen]
        if case == "stopped":
            server.request("turn/interrupt", {"threadId": thread, "turnId": turn})
            assert stopped.wait(WAIT_S), "the pair was not told to stop"
            return
        shown.set()
        server.until("the end of the turn", is_seen("turn/completed"))
    progress = [m for m in seen if m.get("method") == "advisor/progress"]
    assert bool(progress) == (case == "on")
    assert pair.asked == [case == "on"]  # type: ignore[attr-defined]
    # The revise answer went back to the model as a whole.
    assert ADVICE in model.bodies[-1]  # type: ignore[attr-defined]


class ByHand:
    """`ragon advise "<question>"` as typed, with a pipe as its terminal."""

    def __init__(self, base: Path, more: str, waits: bool, wait_ms: int, size: int = 4096) -> None:
        import fcntl  # POSIX only, so not at the top: the file is collected on Windows too.

        events = {name: threading.Event() for name in ("release", "sent", "finish")}
        self.pair = serve(SlowPair, more=more, **events)
        set_up(base / "setup", f"http://127.0.0.1:{self.pair.server_address[1]}")
        config = base / "dreamference.toml"
        config.write_text("[features]\nadvisor_stream = true\nadvisor_time_limit = true\n")
        self.skip = base / "skip"
        env = {
            "PATH": "/usr/bin:/bin",
            "HOME": str(base),
            "CODEX_HOME": str(base),
            "RAGON_ADVISOR_STATE_DIR": str(base / "setup"),
            "RAGON_ADVISOR_SKIP_FILE": str(self.skip),
            "RAGON_ADVISOR_WAIT_MS": str(wait_ms),
            "DREAMFERENCE_CONFIG_PATH": str(config),
        }
        self.read, self.write = os.pipe()
        self.size = fcntl.fcntl(self.write, fcntl.F_SETPIPE_SZ, size)
        os.set_blocking(self.write, waits)
        self.started = time.monotonic()
        command = [str(RAGON), "advise", "Name one risk."]
        self.process = subprocess.Popen(
            command, cwd=base, env=env, stdout=self.write, stderr=subprocess.PIPE
        )

    def __enter__(self) -> "ByHand":
        """The first words are on the terminal."""
        try:
            assert self.take(5) == b"first"
        except BaseException:
            self.__exit__()
            raise
        return self

    def __exit__(self, *_error: object) -> None:
        if self.process.poll() is None:
            self.process.kill()
        self.process.communicate()
        for name in ("release", "finish"):
            getattr(self.pair, name).set()
        self.pair.shutdown()
        self.pair.server_close()
        for end in (self.read, self.write):
            if end is not None:
                os.close(end)

    def take(self, count: int) -> bytes:
        """Exactly `count` bytes from the terminal."""
        got = b""
        while len(got) < count:
            assert select.select([self.read], [], [], WAIT_S)[0], f"only {got!r} arrived"
            got += os.read(self.read, count - len(got))
        return got

    def fill(self) -> None:
        """Leaves no room in the pipe, then lets the pair send more words."""
        assert os.write(self.write, b"X" * self.size) == self.size
        self.pair.release.set()  # type: ignore[attr-defined]
        assert self.pair.sent.wait(WAIT_S)  # type: ignore[attr-defined]

    def end(self) -> tuple[int, str]:
        """The exit status and what the command said about it."""
        said = self.process.communicate(timeout=WAIT_S)[1].decode()
        return self.process.returncode, said

    def rest(self) -> bytes:
        """Everything the terminal still gets, once the command has ended."""
        os.close(self.write)
        self.write = None
        got = b""
        while part := os.read(self.read, 65536):
            got += part
        return got


@pytest.mark.parametrize("waits", [False, True], ids=["nonblocking", "blocking"])
def test_a_terminal_without_room_for_200_ms_gets_every_word_once(base: Path, waits: bool) -> None:
    with ByHand(base, " second", waits, 60_000) as asked:
        asked.fill()
        time.sleep(0.2)
        assert asked.take(asked.size) == b"X" * asked.size
        assert asked.take(7) == b" second"
        asked.pair.finish.set()  # type: ignore[attr-defined]
        assert asked.end() == (0, "")
        assert asked.rest() == b"\n"


def test_a_terminal_that_cuts_a_character_gets_the_rest_of_it(base: Path) -> None:
    # The pipe takes 4096 bytes, which is in the middle of a character.
    more = "a" + "\u00e9" * 2600
    with ByHand(base, more, False, 60_000) as asked:
        asked.pair.release.set()  # type: ignore[attr-defined]
        assert asked.pair.sent.wait(WAIT_S)  # type: ignore[attr-defined]
        time.sleep(0.2)
        assert asked.take(len(more.encode())).decode() == more
        asked.pair.finish.set()  # type: ignore[attr-defined]
        assert asked.end() == (0, "")
        assert asked.rest() == b"\n"


@pytest.mark.parametrize("waits", [False, True], ids=["nonblocking", "blocking"])
def test_a_terminal_that_stays_full_ends_the_command_at_its_limit(base: Path, waits: bool) -> None:
    with ByHand(base, " second", waits, 5_000) as asked:
        asked.fill()
        asked.pair.finish.set()  # type: ignore[attr-defined]
        code, said = asked.end()
        took = time.monotonic() - asked.started
        assert (code, said) == (
            1,
            "ragon advise: no advice: the terminal did not take the text in time\n",
        )
        assert 4 < took < 15
        assert asked.rest() == b"X" * asked.size


@pytest.mark.parametrize("waits", [False, True], ids=["nonblocking", "blocking"])
def test_a_skip_ends_the_command_while_its_terminal_is_full(base: Path, waits: bool) -> None:
    with ByHand(base, " second", waits, 60_000) as asked:
        asked.fill()
        time.sleep(0.2)
        asked.skip.write_text("")
        assert asked.end() == (1, "ragon advise: no advice: skipped by the user\n")
        assert asked.rest() == b"X" * asked.size


def test_a_closed_terminal_is_reported(base: Path) -> None:
    with ByHand(base, " second", False, 60_000) as asked:
        os.close(asked.read)
        asked.read = None
        asked.pair.release.set()  # type: ignore[attr-defined]
        code, said = asked.end()
        assert code == 1
        assert "Broken pipe" in said
