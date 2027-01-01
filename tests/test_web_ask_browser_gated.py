"""The browser Ask paths on a real node (audit rows 63 and 64): gated, run by the release check.

Both need what this suite does not have: a node with a running app-server and a model. They run
when the release check sets the variables below; without them they skip.

* Row 63, RAGON_ASK_CHAT_URL / RAGON_ASK_CHAT_LOGIN / RAGON_ASK_CHAT_MODULES: the installed page's
  composer sends a message and shows the streamed answer, which survives a reload.
* Candidate Ask: RAGON_ASK_ENGINE_PORT, RAGON_E2E_RAGON and RAGON_E2E_PLAYWRIGHT_DIR
  start a fresh packaged web process with real accounts and the resident loopback engine.
* The same driver against a scripted model (RAGON_E2E_RAGON and RAGON_E2E_PLAYWRIGHT_DIR, no
  engine): a refusal and a failed turn that show the word are no answer.
* Row 64, RAGON_ASK_CONF_ARGS: the arguments of `scripts/ask_conformance_run.py` (the seeded
  node, its values, log and model proxy), run against the built release in a browser; the
  observations are then judged by `scripts/ask_conformance.py` and every `linux:browser` row
  must pass, including the trusted-action rows that end in a real receipt.
"""

from __future__ import annotations

import contextlib
import hashlib
import ipaddress
import json
import os
import re
import shlex
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlsplit

import pytest
from test_accounts_page_browser import PASSWORD
from test_accounts_page_browser import stack as accounts_stack  # noqa: F401

ROOT = Path(__file__).resolve().parents[1]


def _missing_candidate_fixture(message: str) -> None:
    if os.environ.get("RAGON_RELEASE_GATE") == "1":
        pytest.fail(message)
    pytest.skip(message)


def _node() -> str:
    return os.environ.get("RAGON_ASK_NODE", "node")


def _chat(
    url: str, login: str, modules: str, *extra: str, user: tuple[str, str] | None = None
) -> subprocess.CompletedProcess[str]:
    credentials = ["--password-stdin"] if user else ["--login", login]
    return subprocess.run(
        [
            _node(),
            str(ROOT / "scripts/qa/web_ask_chat_drive.mjs"),
            "--url",
            url,
            "--modules",
            modules,
            *credentials,
            *extra,
        ],
        input=json.dumps(user) if user else None,
        capture_output=True,
        text=True,
        timeout=900,
        cwd=ROOT,
    )


def _accounts_page(
    request: pytest.FixtureRequest, monkeypatch: pytest.MonkeyPatch, engine: str
) -> dict:
    """The packaged web server on `engine`, never on the app-server this machine already runs.

    That one's socket is in the caller's runtime folder. The other tests here keep that folder:
    the commands they are given may need it.
    """
    runtime = tempfile.TemporaryDirectory(prefix="rg-", ignore_cleanup_errors=True)
    request.addfinalizer(runtime.cleanup)
    monkeypatch.setenv("XDG_RUNTIME_DIR", runtime.name)
    monkeypatch.setenv("DREAMFERENCE_VLLM_HOST", engine)
    return request.getfixturevalue("accounts_stack")


@pytest.mark.installed_binary
def test_the_web_composer_sends_and_shows_an_ask_turn_that_survives_a_reload(
    request: pytest.FixtureRequest, monkeypatch: pytest.MonkeyPatch
) -> None:
    if os.environ.get("RAGON_RELEASE_GATE") == "1":
        port = os.environ.get("RAGON_ASK_ENGINE_PORT", "")
        if not (port.isascii() and port.isdecimal() and 0 < int(port) <= 65535):
            pytest.fail("set RAGON_ASK_ENGINE_PORT to the candidate node's loopback engine port")
        engine = f"http://127.0.0.1:{port}"
        with urllib.request.urlopen(f"{engine}/v1/models", timeout=10) as response:
            models = json.load(response)["data"]
        assert any(model.get("owned_by") == "ragon-engine" for model in models)
        stack = _accounts_page(request, monkeypatch, engine)
        run = _chat(
            stack["base"], "", os.environ["RAGON_E2E_PLAYWRIGHT_DIR"], user=("alice", PASSWORD)
        )
    else:
        url, login, modules = (
            os.environ.get(k)
            for k in ("RAGON_ASK_CHAT_URL", "RAGON_ASK_CHAT_LOGIN", "RAGON_ASK_CHAT_MODULES")
        )
        if not (url and login and modules):
            pytest.skip(
                "needs a node with a model: set RAGON_ASK_CHAT_URL, RAGON_ASK_CHAT_LOGIN, RAGON_ASK_CHAT_MODULES"
            )
        run = _chat(url, login, modules)
    assert run.returncode == 0, run.stdout[-600:] + run.stderr[-600:]
    assert "answer survives a reload" in run.stdout


class _AskPeer(BaseHTTPRequestHandler):
    """A model that answers the chat driver's question as `server.outcome` says."""

    def log_message(self, *_args: object) -> None:
        pass

    def _send(self, kind: str, body: str) -> None:
        self.send_response(200)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body.encode())))
        self.end_headers()
        self.wfile.write(body.encode())

    def do_GET(self) -> None:
        model = {
            "id": "stub-ask-model",
            "object": "model",
            "owned_by": "ci",
            "max_model_len": 32768,
        }
        self._send("application/json", json.dumps({"object": "list", "data": [model]}))

    def do_POST(self) -> None:
        sent = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        users = [item for item in sent.get("input", []) if item.get("role") == "user"]
        asked = re.search(r"the single word (\w+) and nothing else", json.dumps(users[-1:]))
        word = asked[1] if asked else "none"
        outcome = self.server.outcome
        text = f"I cannot answer with {word}" if outcome == "refusal" else word
        message = {"type": "message", "role": "assistant", "id": "msg-1"}
        done = {"type": "output_text", "text": text}
        events = [
            {"type": "response.created", "response": {"id": "resp-1"}},
            {
                "type": "response.output_item.added",
                "item": {**message, "content": [{"type": "output_text", "text": ""}]},
            },
            {"type": "response.output_text.delta", "delta": text},
        ]
        if outcome == "error":
            # `invalid_prompt` ends the turn at once; other codes are retried.
            error = {"code": "invalid_prompt", "message": "the model failed after its text"}
            events.append({"type": "response.failed", "response": {"id": "resp-1", "error": error}})
        else:
            usage = {"input_tokens": 12, "output_tokens": 6, "total_tokens": 18}
            events += [
                {"type": "response.output_item.done", "item": {**message, "content": [done]}},
                {"type": "response.completed", "response": {"id": "resp-1", "usage": usage}},
            ]
        self._send(
            "text/event-stream",
            "".join(f"event: {event['type']}\ndata: {json.dumps(event)}\n\n" for event in events),
        )
        if asked:
            self.server.answered.append(text)


@pytest.mark.installed_binary
@pytest.mark.parametrize("outcome", ["exact", "refusal", "error"])
def test_the_chat_driver_accepts_only_a_completed_exact_answer(
    outcome: str, request: pytest.FixtureRequest, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The row 63 driver against the packaged web server and a scripted model.

    The word in a refusal, or in a turn that failed, is on the page and is no answer.
    """
    modules = os.environ.get("RAGON_E2E_PLAYWRIGHT_DIR", "")
    if not (os.environ.get("RAGON_E2E_RAGON") and modules):
        if os.environ.get("RAGON_E2E_REQUIRE") == "1":
            pytest.fail("RAGON_E2E_REQUIRE=1 needs RAGON_E2E_RAGON and RAGON_E2E_PLAYWRIGHT_DIR")
        pytest.skip("needs RAGON_E2E_RAGON and RAGON_E2E_PLAYWRIGHT_DIR")
    peer = ThreadingHTTPServer(("127.0.0.1", 0), _AskPeer)
    peer.outcome, peer.answered = outcome, []
    threading.Thread(target=peer.serve_forever, daemon=True).start()
    try:
        engine = f"http://127.0.0.1:{peer.server_address[1]}"
        stack = _accounts_page(request, monkeypatch, engine)
        limit = () if outcome == "exact" else ("--answer-timeout", "20")
        run = _chat(stack["base"], "", modules, *limit, user=("alice", PASSWORD))
    finally:
        peer.shutdown()
        peer.server_close()
    said = run.stdout[-600:] + run.stderr[-600:]
    assert peer.answered, f"the model was never asked the driver's question: {said}"
    if outcome == "exact":
        assert run.returncode == 0, said
        assert "answer survives a reload" in run.stdout
    else:
        assert run.returncode == 1, said
        assert "did not complete with the exact answer" in run.stdout, said


class _AdminNode:
    """Who listens at the Admin node's address while the browser is on it (Linux).

    Read from the processes, not asked of the node: its version comes from the `ragon-admin` it was
    given. The run's own --reset starts the node and may start it again between two rows, so the
    address is free before the run and is looked at all through it: whatever listens there, in this
    test's own network namespace, must be a process that runs exactly `binary`.
    """

    def __init__(self, binary: Path, url: str) -> None:
        self.url, parts = url, urlsplit(url)
        self.port = parts.port or 80
        hosts = {item[4][0] for item in socket.getaddrinfo(parts.hostname, self.port)}
        self.hosts = {ipaddress.ip_address(host) for host in hosts}
        self.wanted = hashlib.sha256(binary.read_bytes()).digest()
        self.known: dict[tuple[int, int, int, int], bool] = {}
        self.foreign = self.watched = False
        self.ended = threading.Event()
        self.watch = threading.Thread(target=self._watch, daemon=True)

    def _sockets(self) -> set[str]:
        """The sockets that listen at the node's address."""
        found = set()
        for table in ("tcp", "tcp6"):
            for line in Path("/proc/self/net", table).read_text().splitlines()[1:]:
                # column 1 is address:port in hexadecimal, 3 the state (0A: listening), 9 the socket
                row = line.split()
                packed, _, port = row[1].rpartition(":")
                if row[3] != "0A" or int(port, 16) != self.port:
                    continue
                words = (int(packed[at : at + 8], 16) for at in range(0, len(packed), 8))
                address = ipaddress.ip_address(b"".join(struct.pack("=I", w) for w in words))
                address = getattr(address, "ipv4_mapped", None) or address
                if address.is_unspecified or address in self.hosts:
                    found.add(f"socket:[{row[9]}]")
        return found

    def _is_candidate(self, program: Path) -> bool:
        file = program.stat()
        key = (file.st_dev, file.st_ino, file.st_size, file.st_mtime_ns)
        if key not in self.known:
            self.known[key] = hashlib.sha256(program.read_bytes()).digest() == self.wanted
        return self.known[key]

    def look(self) -> bool:
        """Whether the candidate listens there now; anything else that does is remembered."""
        listening = self._sockets()
        ours = set()
        for process in Path("/proc").glob("[0-9]*") if listening else ():
            try:
                held = listening & {str(handle.readlink()) for handle in (process / "fd").iterdir()}
                if held and self._is_candidate(process / "exe"):
                    ours |= held
            except OSError:  # it ended, or belongs to another account
                continue
        # one that closed while it was looked for is nobody's
        if listening - ours and (listening - ours) & self._sockets():
            self.foreign = True
        return bool(ours)

    def _watch(self) -> None:
        while not self.ended.wait(0.2):
            self.look()
        self.watched = True  # to the end: a look that broke off proves nothing

    def __enter__(self) -> _AdminNode:
        if self._sockets():
            pytest.fail(f"the Admin node at {self.url} was already served before the run: stop it")
        self.watch.start()
        return self

    def __exit__(self, *_error: object) -> None:
        self.ended.set()
        self.watch.join()

    def require_candidate(self) -> None:
        if not self.look() or self.foreign or not self.watched:
            pytest.fail(
                f"the Admin node at {self.url} is not served by the candidate RAGON_E2E_RAGON"
            )


@pytest.mark.installed_binary
def test_ask_ragon_in_admin_runs_review_and_confirm_on_the_real_node(tmp_path: Path) -> None:
    given = os.environ.get("RAGON_ASK_CONF_ARGS")
    if not given:
        _missing_candidate_fixture(
            "needs a seeded node with a model: set RAGON_ASK_CONF_ARGS (see scripts/ask_conformance_run.py)"
        )
    assert given
    out = tmp_path / "browser.jsonl"
    words = shlex.split(given)
    cut = words.index("--") if "--" in words else len(words)
    node = None
    if os.environ.get("RAGON_RELEASE_GATE") == "1":
        url = words[words.index("--url") + 1]
        node = _AdminNode(Path(os.environ["RAGON_E2E_RAGON"]), url)
    with node or contextlib.nullcontext():
        run = subprocess.run(
            [
                sys.executable,
                str(ROOT / "scripts/ask_conformance_run.py"),
                *words[:cut],
                "--platform",
                "linux",
                "--surface",
                "browser",
                "--out",
                str(out),
                *words[cut:],
            ],
            capture_output=True,
            text=True,
            timeout=7200,
            cwd=ROOT,
        )
    assert out.is_file(), run.stdout[-600:] + run.stderr[-600:]
    assert run.returncode == 0, run.stderr[-600:]
    judged = subprocess.run(
        [
            sys.executable,
            str(ROOT / "scripts/ask_conformance.py"),
            str(out),
            "--require",
            "linux:browser",
        ],
        capture_output=True,
        text=True,
        timeout=600,
        cwd=ROOT,
    )
    assert judged.returncode == 0, judged.stdout[-1500:] + judged.stderr[-500:]
    if node:
        node.require_candidate()


@pytest.mark.installed_binary
def test_the_chat_driver_fails_when_no_node_answers() -> None:
    """The row 63 driver can fail: against a port nothing listens on it exits non-zero."""
    modules = os.environ.get("RAGON_BROWSER_E2E_MODULES")
    if not modules:
        pytest.skip("needs playwright: set RAGON_BROWSER_E2E_MODULES")
    # Reserve the port without listening, so Chromium sees a refusal and no other server can race us.
    with socket.socket() as reserved:
        reserved.bind(("127.0.0.1", 0))
        url = f"http://127.0.0.1:{reserved.getsockname()[1]}"
        run = _chat(url, f"echo {url}/login?code=none", modules)
    assert run.returncode == 1, run.stdout + run.stderr
    assert "net::ERR_CONNECTION_REFUSED" in run.stdout, run.stdout + run.stderr


@pytest.mark.installed_binary
def test_the_chat_driver_never_prints_the_sign_in_link_of_a_failed_navigation(
    tmp_path: Path,
) -> None:
    """A navigation error names its URL; the driver reports the stage, never the link."""
    package = tmp_path / "node_modules" / "playwright"
    package.mkdir(parents=True)
    (tmp_path / "package.json").write_text("{}")
    (package / "index.js").write_text(
        "const page = { setDefaultTimeout() {}, goto: async url => {"
        " throw new Error('net::ERR at ' + url); } };\n"
        "const context = { newPage: async () => page };\n"
        "exports.chromium = { launch: async () => ({"
        " newContext: async () => context, close: async () => {} }) };\n"
    )
    secret = "http://127.0.0.1:9/login?code=SECRET-ONE-TIME"
    run = _chat("http://127.0.0.1:9", f"echo {secret}", str(tmp_path))
    assert run.returncode == 1, run.stdout + run.stderr
    assert "SECRET-ONE-TIME" not in run.stdout + run.stderr
    assert "failed at the step" in run.stdout


def _quote(*words: str) -> str:
    """One command line for the driver's shell: cmd.exe rules on Windows, POSIX quoting elsewhere."""
    return subprocess.list2cmdline(list(words)) if sys.platform == "win32" else shlex.join(words)


@pytest.mark.installed_binary
def test_the_chat_driver_does_not_forward_the_login_commands_stderr(tmp_path: Path) -> None:
    """A login helper that prints the link on stderr, even on success, never reaches either stream.

    Independent markers show the helper ran and its link reached the navigation, so a login that
    fails for any other reason cannot satisfy the redaction asserts.
    """
    package = tmp_path / "node_modules" / "playwright"
    package.mkdir(parents=True)
    (tmp_path / "package.json").write_text("{}")
    visited = tmp_path / "visited.txt"
    ran = tmp_path / "helper-ran.txt"
    (package / "index.js").write_text(
        "const fs = require('fs');\n"
        "const page = { setDefaultTimeout() {}, goto: async url => {"
        f" fs.writeFileSync({str(visited)!r}, url); throw new Error('stop'); }} }};\n"
        "const context = { newPage: async () => page };\n"
        "exports.chromium = { launch: async () => ({"
        " newContext: async () => context, close: async () => {} }) };\n"
    )
    script = tmp_path / "login.js"
    script.write_text(
        f"require('fs').writeFileSync({str(ran)!r}, 'ran');\n"
        "console.error('diagnostic: http://127.0.0.1:9/login?code=SECRET-STDERR');\n"
        "console.log('http://127.0.0.1:9/login');\n"
    )
    run = _chat("http://127.0.0.1:9", _quote(_node(), str(script)), str(tmp_path))
    assert run.returncode == 1, run.stdout + run.stderr
    assert ran.read_text() == "ran", "the login helper never ran"
    assert visited.read_text() == "http://127.0.0.1:9/login", (
        "the helper's link did not reach the navigation"
    )
    assert "SECRET-STDERR" not in run.stdout + run.stderr


@pytest.mark.installed_binary
def test_the_chat_driver_keeps_the_network_error_code_but_not_the_link(tmp_path: Path) -> None:
    """A refused connection reports its code (ECONNREFUSED, net::ERR_*), still without the URL."""
    package = tmp_path / "node_modules" / "playwright"
    package.mkdir(parents=True)
    (tmp_path / "package.json").write_text("{}")
    (package / "index.js").write_text(
        "const page = { setDefaultTimeout() {}, goto: async url => {"
        " const e = new Error('page.goto: net::ERR_CONNECTION_REFUSED at ' + url); throw e; } };\n"
        "const context = { newPage: async () => page };\n"
        "exports.chromium = { launch: async () => ({"
        " newContext: async () => context, close: async () => {} }) };\n"
    )
    run = _chat(
        "http://127.0.0.1:9", "echo http://127.0.0.1:9/login?code=SECRET-CODE", str(tmp_path)
    )
    assert run.returncode == 1, run.stdout + run.stderr
    assert "ERR_CONNECTION_REFUSED" in run.stdout
    assert "SECRET-CODE" not in run.stdout + run.stderr


# Who serves the Admin node, and whether its passing rows are then a proof of the candidate (#6895).
ADMIN_NODES = {
    "candidate": None,
    "candidate restarted by a reset": None,
    "another build": "not served by the candidate",
    "another build, then the candidate": "not served by the candidate",
    "another build, the candidate at another address": "not served by the candidate",
    "another build, the candidate in another namespace": "not served by the candidate",
    "nothing": "not served by the candidate",
    "candidate from before the run": "already served before the run",
}


class _AdminNodes:
    """The servers of one case, all on one port."""

    alone = ("unshare", "--user", "--map-root-user", "--net", "sh", "-c")
    code = (
        "import socket, sys, time; s = socket.create_server((sys.argv[1], int(sys.argv[2])));"
        " print('up', flush=True); time.sleep(600)"
    )

    def __init__(self, candidate: Path, other: Path) -> None:
        self.candidate, self.other = candidate, other
        self.servers: list[subprocess.Popen[str]] = []
        with socket.create_server(("127.0.0.1", 0)) as free:
            self.port = free.getsockname()[1]

    def start(self, program: Path, host: str = "127.0.0.1", *under: str) -> subprocess.Popen[str]:
        server = subprocess.Popen(
            [*under, str(program), "-c", self.code, host, str(self.port)],
            env={**os.environ, "PYTHONHOME": sys.base_prefix},
            stdout=subprocess.PIPE,
            text=True,
        )
        self.servers.append(server)
        assert server.stdout
        assert server.stdout.readline() == "up\n", "the node did not start"
        return server

    def stop(self, server: subprocess.Popen[str]) -> None:
        server.kill()
        server.wait()

    def journeys(self, served_by: str) -> None:
        """What the run's own --reset and its rows do to the node."""
        if served_by in ("nothing", "candidate from before the run"):
            return
        if served_by.endswith("another address"):
            self.start(self.candidate, "127.0.0.2")
        if served_by.endswith("another namespace"):
            self.start(
                self.candidate, "127.0.0.1", *self.alone, 'ip link set lo up; exec "$@"', "sh"
            )
        node = self.start(self.candidate if served_by.startswith("candidate") else self.other)
        time.sleep(1)
        if served_by in ("candidate restarted by a reset", "another build, then the candidate"):
            self.stop(node)
            time.sleep(0.5)
            self.start(self.candidate)


@pytest.mark.skipif(sys.platform != "linux", reason="the release check's machine is Linux")
@pytest.mark.parametrize("served_by", ADMIN_NODES)
def test_the_admin_receipt_counts_only_when_the_candidate_served_the_node(
    served_by: str, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Passing Admin rows of a node that runs another build are no proof of this candidate (#6895)."""
    if served_by.endswith("another namespace"):
        probe = [*_AdminNodes.alone, "ip link set lo up"]
        if subprocess.run(probe, capture_output=True, check=False).returncode:
            pytest.skip("this account may not make a network namespace")
    interpreter = Path(sys.executable).resolve()
    candidate, other = tmp_path / "ragon", tmp_path / "older"
    for path, mark in ((candidate, b"candidate"), (other, b"other")):
        path.write_bytes(interpreter.read_bytes() + mark)
        path.chmod(0o755)
    nodes = _AdminNodes(candidate, other)
    real_run = subprocess.run

    def passing(command: list[str], **options: object) -> subprocess.CompletedProcess[str]:
        """Every Admin row passes: only who served them differs."""
        if "--out" in command:
            nodes.journeys(served_by)
            Path(command[command.index("--out") + 1]).write_text("{}\n")
        elif "--require" not in command:
            return real_run(command, **options)
        return subprocess.CompletedProcess(command, 0, "", "")

    try:
        if served_by == "candidate from before the run":
            nodes.start(candidate)
        monkeypatch.setattr(subprocess, "run", passing)
        monkeypatch.setenv("RAGON_RELEASE_GATE", "1")
        monkeypatch.setenv("RAGON_E2E_RAGON", str(candidate))
        monkeypatch.setenv("RAGON_ASK_CONF_ARGS", f"--url http://127.0.0.1:{nodes.port} --reset x")
        refusal = ADMIN_NODES[served_by]
        if refusal is None:
            test_ask_ragon_in_admin_runs_review_and_confirm_on_the_real_node(tmp_path)
        else:
            with pytest.raises(pytest.fail.Exception, match=refusal):
                test_ask_ragon_in_admin_runs_review_and_confirm_on_the_real_node(tmp_path)
    finally:
        for server in nodes.servers:
            nodes.stop(server)


def test_an_unarmed_web_candidate_fails_instead_of_skipping(tmp_path: Path) -> None:
    """An omitted real-node fixture must make a candidate run fail."""
    receipt = tmp_path / "receipt.xml"
    env = {k: v for k, v in os.environ.items() if not k.startswith("RAGON_ASK_")}
    env["RAGON_RELEASE_GATE"] = "1"
    result = subprocess.run(
        [
            sys.executable,
            "-m",
            "pytest",
            "-q",
            "tests/test_web_ask_browser_gated.py::"
            "test_the_web_composer_sends_and_shows_an_ask_turn_that_survives_a_reload",
            "tests/test_web_ask_browser_gated.py::"
            "test_ask_ragon_in_admin_runs_review_and_confirm_on_the_real_node",
            f"--junitxml={receipt}",
        ],
        env=env,
        cwd=ROOT,
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    assert receipt.is_file(), result.stdout
    assert result.returncode == 1, result.stdout
    assert "2 failed" in result.stdout, result.stdout
