"""The built `ragon app-server` sends an Advisor's words to a window while they arrive (tracker #225).

The launcher, its Stop hook and the app-server are the built product. The model and the pair are
stand-ins: the pair holds the rest of its answer until the window has shown the first words.

`ragon advise "<question>"` of the same product writes into a pipe that has no room for a while, for
good, or any more: each word arrives once, or the command reports the failure (tracker #1810). What
fits is written, and the command ends with 0, although nobody has read it (tracker #1829). After a
skip no text is started; the one that the system already had may still appear (tracker #1859), and
the command still ends with 1 and the reason, also when that was its last text (tracker #1900).

Run with `RAGON_BIN` naming a built `ragon`; `RAGON_RELEASE_GATE=1` turns a missing binary into a
failure.
"""

import contextlib
import functools
import hashlib
import importlib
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
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from types import ModuleType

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
        self.server.probed = time.monotonic()  # type: ignore[attr-defined]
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
        """One streamed answer in three parts, or a whole one."""
        server = self.server
        if not json.loads(self.rfile.read(int(self.headers["Content-Length"])))["stream"]:
            answer = json.dumps({**METADATA, "next_step": f"first{server.more}"})  # type: ignore[attr-defined]
            self._reply({"choices": [{"message": {"content": answer}}]})
            server.sent.set()  # type: ignore[attr-defined]
            return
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
                self._words(f"{server.last}\n{json.dumps(METADATA)}")  # type: ignore[attr-defined]
                self.wfile.write(b"data: [DONE]\n\n")
            except OSError:  # The command has already ended.
                return


def terminal_module(name: str) -> ModuleType:
    """`pexpect` or `pyte`: a missing one skips, or fails under the release gate."""
    try:
        return importlib.import_module(name)
    except ImportError as error:
        if os.environ.get("RAGON_RELEASE_GATE") == "1":
            pytest.fail(f"{name} is missing: {error}")
        pytest.skip(f"{name} is missing: {error}")


@pytest.fixture
def base() -> Iterator[Path]:
    """A home that is not under /tmp, where the app-server refuses to create its helpers."""
    if sys.platform == "win32":
        pytest.skip("POSIX only: the scratch home, the PATH and the sockets of these tests")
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
    # None of the account's settings, hooks or GIT_* variables (tracker #4007).
    env = {name: value for name, value in os.environ.items() if not name.startswith("GIT_")}
    env |= {"GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}
    run = functools.partial(subprocess.run, check=True, env=env)
    run([*git, "init", "-q"])
    (work / "a.txt").write_text("before\n")
    run([*git, "add", "."])
    run([*git, "commit", "-qm", "init"])
    (work / "a.txt").write_text("after\n")


def test_the_scratch_repository_ignores_the_account_git_configuration(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    hooks, ran = tmp_path / "hooks", tmp_path / "account-hook-ran"
    hooks.mkdir()
    (hooks / "pre-commit").write_text(f'#!/bin/sh\ntouch "{ran}"\nexit 1\n')
    (hooks / "pre-commit").chmod(0o755)
    config = tmp_path / "account.gitconfig"
    config.write_text(
        f"[commit]\n\tgpgsign = true\n[gpg]\n\tprogram = /bin/false\n[core]\n\thooksPath = {hooks}\n"
    )
    monkeypatch.setenv("GIT_CONFIG_GLOBAL", str(config))
    monkeypatch.setenv("GIT_DIR", str(tmp_path / "account.git"))

    changed_repository(tmp_path / "work")

    assert (tmp_path / "work" / ".git").is_dir() and not ran.exists()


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


def test_the_run_on_three_macs_reads_that_a_session_goes_on_without_advice(base: Path) -> None:
    """runs/92.sh fails without this sentence and its node, so its reader must get both from the real program."""
    model = serve(Model, bodies=[])
    home, work, setup = base / "home", base / "work", base / "setup"
    home.mkdir()
    changed_repository(work)
    set_up(setup, "http://127.0.0.1:9")  # nobody listens there
    state = json.loads((setup / "state.json").read_text())
    state["machines"] = [{"name": name, "node": name, "key": ""} for name in ("a", "peer", "c")]
    (setup / "state.json").write_text(json.dumps(state))
    config = base / "dreamference.toml"
    config.write_text("[features]\nadvisor_mac_chain = true\n")
    fourth = {"node": "4" * 32, "name": "fourth", "address": "127.0.0.1"}
    fourth["model_port"] = str(model.server_address[1])
    (home / "node.json").write_text(json.dumps(fourth))
    env = {
        "PATH": "/usr/bin:/bin",
        "HOME": str(home),
        "CODEX_HOME": str(home),
        "RAGON_ADVISOR_STATE_DIR": str(setup),
        "RAGON_ADVISOR_LEVEL": "auto",
        "DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{model.server_address[1]}",
        "DREAMFERENCE_CONFIG_PATH": str(config),
        "DREAMFERENCE_RAGON_GMAIL": "false",
    }
    reader = Path(__file__).resolve().parents[1] / "runs/92.py"

    def read(*words: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [sys.executable, str(reader), str(RAGON), str(work), *words],
            env=env,
            capture_output=True,
            text=True,
            timeout=4 * WAIT_S,
            check=False,
        )

    done = read("fourth", "a peer c", "Add the flag.")
    lost = "hook stop: The advisor did not answer, so this session goes on without advice."
    assert lost in done.stdout.splitlines(), done.stdout + done.stderr
    assert done.returncode == 0 and "agent: Done, the flag works." in done.stdout
    assert done.stdout.startswith(f"node: fourth ({fourth['node']})\n")
    assert "and not fifth" in read("fifth", "a peer c").stderr
    assert "holds a stage" in read("fourth", "a fourth c").stderr
    (home / "node.json").unlink()  # now the address is only a configured one
    assert "which is no node that ragon found" in read("fourth", "a peer c").stderr


class ByHand:
    """`ragon advise "<question>"` as typed, with a pipe as its terminal."""

    stderr = subprocess.PIPE

    def __init__(
        self,
        base: Path,
        more: str,
        waits: bool,
        wait_ms: int,
        stream: bool = True,
        held: int = 0,
    ) -> None:
        """The pipe is one page and holds `held` bytes before the command starts."""
        import fcntl  # POSIX only, so not at the top: the file is collected on Windows too.

        events = {name: threading.Event() for name in ("release", "sent", "finish")}
        self.pair = serve(SlowPair, more=more, last="", **events)
        set_up(base / "setup", f"http://127.0.0.1:{self.pair.server_address[1]}")
        config = base / "dreamference.toml"
        switch = f"advisor_stream = {str(stream).lower()}\n"
        config.write_text(f"[features]\n{switch}advisor_time_limit = true\n")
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
        self.size = fcntl.fcntl(self.write, fcntl.F_SETPIPE_SZ, 4096)
        assert os.write(self.write, b"X" * held) == held
        os.set_blocking(self.write, waits)
        self.started = time.monotonic()
        command = [str(RAGON), "advise", "Name one risk."]
        self.process = subprocess.Popen(
            command, cwd=base, env=env, stdout=self.write, stderr=self.stderr
        )

    def __enter__(self) -> "ByHand":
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
        """Leaves no room in the pipe after the first words, then lets the pair send more words."""
        assert self.take(5) == b"first"
        assert os.write(self.write, b"X" * self.size) == self.size
        self.pair.release.set()  # type: ignore[attr-defined]
        assert self.pair.sent.wait(WAIT_S)  # type: ignore[attr-defined]

    def fill_before_the_line_end(self) -> None:
        """Leaves no room in the pipe when every word is shown, then lets the pair end its answer."""
        self.pair.release.set()  # type: ignore[attr-defined]
        assert self.take(12) == b"first second"
        assert os.write(self.write, b"X" * self.size) == self.size
        self.pair.finish.set()  # type: ignore[attr-defined]

    def end(self) -> tuple[int, str]:
        """The exit status and what the command said about it."""
        said = self.process.communicate(timeout=WAIT_S)[1].decode()
        return self.process.returncode, said

    def skip_taken(self) -> None:
        """Skips the question and returns as soon as the command has taken the skip."""
        self.skip.write_text("")
        end = time.monotonic() + WAIT_S
        while self.skip.exists():
            assert time.monotonic() < end, "the command did not take the skip"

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
        assert asked.take(5) == b"first"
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


@pytest.mark.parametrize("waits", [False, True], ids=["nonblocking", "blocking"])
@pytest.mark.parametrize("stuck", ["whole", "half", "too-long"])
def test_no_text_is_started_after_a_skip(base: Path, stuck: str, waits: bool) -> None:
    # The reader makes room as soon as the skip is taken, while the command may still be ending.
    # An answer that is too long is a failed one, and the skip still counts.
    more = {"whole": " second", "half": "\u00e9" * 2600, "too-long": "\u00e9" * 3600}[stuck]
    with ByHand(base, more, waits, 60_000) as asked:
        asked.pair.last = " third"  # type: ignore[attr-defined]
        if stuck == "whole":
            asked.fill()
            before = b"X" * asked.size
        else:
            assert asked.take(5) == b"first"
            asked.pair.release.set()  # type: ignore[attr-defined]
            assert asked.pair.sent.wait(WAIT_S)  # type: ignore[attr-defined]
            before = more.encode()[: asked.size]
        asked.pair.finish.set()  # type: ignore[attr-defined]
        time.sleep(0.2)
        asked.skip_taken()
        assert asked.take(asked.size) == before
        assert asked.end() == (1, "ragon advise: no advice: skipped by the user\n")
        late = asked.rest()
        if waits:
            # The text that already lay in the system's write call, whole or cut off.
            started = 0 if stuck == "whole" else asked.size
            assert more.encode()[started:].startswith(late)
        else:
            assert late == b""


@pytest.mark.parametrize("waits", [False, True], ids=["nonblocking", "blocking"])
def test_a_skip_between_two_texts_ends_the_line(base: Path, waits: bool) -> None:
    with ByHand(base, " second", waits, 60_000) as asked:
        assert asked.take(5) == b"first"
        asked.skip_taken()
        assert asked.end() == (1, "ragon advise: no advice: skipped by the user\n")
        assert asked.rest() == b"\n"


@pytest.mark.parametrize("waits", [False, True], ids=["nonblocking", "blocking"])
def test_a_full_stderr_does_not_hold_up_a_skip(
    base: Path, waits: bool, monkeypatch: pytest.MonkeyPatch
) -> None:
    unread, full = os.pipe()
    try:
        os.set_blocking(full, False)
        with pytest.raises(BlockingIOError):
            while True:
                os.write(full, b"E" * 4096)
        os.set_blocking(full, True)
        monkeypatch.setattr(ByHand, "stderr", full)
        with ByHand(base, " second", waits, 60_000) as asked:
            asked.fill()
            time.sleep(0.2)
            asked.skip_taken()
            taken = time.monotonic()
            assert asked.process.wait(WAIT_S) == 1
            assert time.monotonic() - taken < 3
            assert asked.rest() == b"X" * asked.size
    finally:
        os.close(unread)
        os.close(full)


def test_a_closed_terminal_is_reported(base: Path) -> None:
    with ByHand(base, " second", False, 60_000) as asked:
        assert asked.take(5) == b"first"
        os.close(asked.read)
        asked.read = None
        asked.pair.release.set()  # type: ignore[attr-defined]
        code, said = asked.end()
        assert code == 1
        assert "Broken pipe" in said


@pytest.mark.parametrize("waits", [False, True], ids=["nonblocking", "blocking"])
@pytest.mark.parametrize("stream", [True, False], ids=["words", "whole"])
@pytest.mark.parametrize("unread", ["line-end", "answer", "answer-and-one-byte"])
def test_an_answer_that_fits_ends_the_command_although_nobody_reads_it(
    base: Path, unread: str, stream: bool, waits: bool
) -> None:
    text = b"first second\n" if stream else b"Next step: first second\n"
    held = 1 if unread == "answer-and-one-byte" else 0
    with ByHand(base, " second", waits, 10_000, stream, held) as asked:
        asked.pair.release.set()  # type: ignore[attr-defined]
        got = b""
        if unread == "line-end":
            got = asked.take(len(text) - 1)
        asked.pair.finish.set()  # type: ignore[attr-defined]
        assert asked.end() == (0, "")
        assert got + asked.rest() == b"X" * held + text


@pytest.mark.parametrize("waits", [False, True], ids=["nonblocking", "blocking"])
@pytest.mark.parametrize("then", ["empties", "stays", "skipped", "closed"])
def test_a_whole_answer_for_a_full_terminal(base: Path, then: str, waits: bool) -> None:
    wait_ms = 3_000 if then == "stays" else 60_000
    with ByHand(base, " second", waits, wait_ms, stream=False, held=4096) as asked:
        assert asked.pair.sent.wait(WAIT_S)  # type: ignore[attr-defined]
        time.sleep(0.2)
        assert asked.process.poll() is None
        if then == "empties":
            assert asked.take(4096) == b"X" * 4096
            assert asked.end() == (0, "")
            assert asked.rest() == b"Next step: first second\n"
            return
        if then == "skipped":
            asked.skip.write_text("")
        if then == "closed":
            os.close(asked.read)
            asked.read = None
        reason = {
            "stays": "the terminal did not take the text in time",
            "skipped": "skipped by the user",
            "closed": "Broken pipe (os error 32)",
        }[then]
        assert asked.end() == (1, f"ragon advise: no advice: {reason}\n")
        if then != "closed":
            assert asked.rest() == b"X" * 4096


@pytest.mark.parametrize("waits", [False, True], ids=["nonblocking", "blocking"])
def test_a_full_terminal_that_is_closed_is_reported(base: Path, waits: bool) -> None:
    with ByHand(base, " second", waits, 60_000) as asked:
        asked.fill()
        time.sleep(0.2)
        os.close(asked.read)
        asked.read = None
        code, said = asked.end()
        assert (code, said) == (1, "ragon advise: no advice: Broken pipe (os error 32)\n")


SKIPPED = (1, "ragon advise: no advice: skipped by the user\n")


@pytest.mark.parametrize("waits", [False, True], ids=["nonblocking", "blocking"])
@pytest.mark.parametrize("stream", [True, False], ids=["line-end", "whole"])
def test_a_skip_during_the_last_write_counts_although_the_terminal_empties_at_once(
    base: Path, stream: bool, waits: bool
) -> None:
    held = 0 if stream else 4096
    with ByHand(base, " second", waits, 60_000, stream, held) as asked:
        if stream:
            asked.fill_before_the_line_end()
        assert asked.pair.sent.wait(WAIT_S)  # type: ignore[attr-defined]
        time.sleep(0.2)
        assert asked.process.poll() is None
        asked.skip.write_text("")
        assert asked.take(asked.size) == b"X" * asked.size
        assert asked.end() == SKIPPED
        # The write that the system already had, whole or cut off.
        assert (b"\n" if stream else b"Next step: first second\n").startswith(asked.rest())


@pytest.mark.parametrize("stream", [True, False], ids=["line-end", "whole"])
def test_a_last_write_that_ends_after_the_time_limit_is_reported(base: Path, stream: bool) -> None:
    # The terminal empties 2 ms after the limit, before the command's next look at the clock, which
    # comes every 25 ms. When that look is due is not known here, so several commands are tried.
    limit = 2.0

    def ended(attempt: int) -> tuple[int, str]:
        folder = base / str(attempt)
        folder.mkdir()
        held = 0 if stream else 4096
        with ByHand(folder, " second", True, int(limit * 1000), stream, held) as asked:
            if stream:
                asked.fill_before_the_line_end()
            assert asked.pair.sent.wait(WAIT_S)  # type: ignore[attr-defined]
            # The command's clock started before its first question to the pair.
            over = asked.pair.probed + limit + 0.002  # type: ignore[attr-defined]
            time.sleep(max(0, over - time.monotonic()))
            assert asked.take(asked.size) == b"X" * asked.size
            return asked.end()

    reason = "ragon advise: no advice: the terminal did not take the text in time\n"
    with ThreadPoolExecutor(6) as pool:
        assert list(pool.map(ended, range(6))) == [(1, reason)] * 6


@pytest.mark.parametrize("over", ["skip", "limit"])
@pytest.mark.parametrize("stream", [True, False], ids=["line-end", "whole"])
def test_an_answer_written_before_the_skip_or_the_time_limit_counts(
    base: Path, stream: bool, over: str
) -> None:
    held = 0 if stream else 4096
    wait_ms = 60_000 if over == "skip" else 3_000
    with ByHand(base, " second", True, wait_ms, stream, held) as asked:
        if stream:
            asked.fill_before_the_line_end()
        assert asked.pair.sent.wait(WAIT_S)  # type: ignore[attr-defined]
        time.sleep(0.2)
        assert asked.process.poll() is None
        assert asked.take(asked.size) == b"X" * asked.size
        end = b"\n" if stream else b"Next step: first second\n"
        assert asked.take(len(end)) == end
        assert asked.end() == (0, "")
        asked.skip.write_text("")
        assert asked.rest() == b""


def test_the_terminal_session_shows_the_arriving_advice_in_its_status_line(base: Path) -> None:
    pexpect, pyte = terminal_module("pexpect"), terminal_module("pyte")
    model = serve(Model, bodies=[])
    shown = threading.Event()
    pair = serve(Pair, asked=[], shown=shown, stopped=threading.Event(), hold=False)
    home, work, config = base / "home", base / "work", base / "dreamference.toml"
    home.mkdir()
    changed_repository(work)
    set_up(base / "setup", f"http://127.0.0.1:{pair.server_address[1]}")
    config.write_text("[features]\nadvisor_stream = true\n")
    (home / "auth.json").write_text(json.dumps({"OPENAI_API_KEY": "sk-test-seeded"}))
    (home / "config.toml").write_text(
        f'model_provider = "openai-custom"\n\n[projects."{work}"]\ntrust_level = "trusted"\n'
    )
    env = {
        "PATH": "/usr/bin:/bin",
        "HOME": str(home),
        "CODEX_HOME": str(home),
        "TERM": "xterm-256color",
        "RAGON_ADVISOR_STATE_DIR": str(base / "setup"),
        "DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{model.server_address[1]}",
        "DREAMFERENCE_CONFIG_PATH": str(config),
        "DREAMFERENCE_RAGON_GMAIL": "false",
    }
    screen = pyte.Screen(220, 60)
    terminal = pyte.ByteStream(screen)
    child = pexpect.spawn(str(RAGON), [], cwd=str(work), env=env, dimensions=(60, 220))

    def text() -> str:
        return "\n".join(line.rstrip() for line in screen.display)

    def wait_for(needle: str, seconds: float) -> bool:
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            with contextlib.suppress(pexpect.TIMEOUT):
                terminal.feed(child.read_nonblocking(65536, timeout=0.2))
            if needle in text():
                return True
        return False

    try:
        assert wait_for("\u203a", 120), text()
        wait_for("never shown", 3)  # feature flags load just after the composer appears
        child.send("Add the flag.")
        wait_for("never shown", 1)
        child.send("\r")
        # The pair holds the rest of its answer until `shown`, so only the first words can be on screen.
        assert wait_for(ADVICE[:9], WAIT_S - 10), text()
        assert ADVICE not in text(), text()
    finally:
        shown.set()
        child.terminate(force=True)
        model.shutdown()
        pair.shutdown()
