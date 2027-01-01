"""A real headless Firefox paired with a stand-in or with a freshly built Ragon launcher.

Needs `firefox` and `geckodriver`; without them the tests skip, or fail under RAGON_REQUIRE_FIREFOX=1.
"""

from __future__ import annotations

import base64
import contextlib
import hashlib
import hmac
import http.server
import importlib.util
import json
import os
import re
import secrets
import shutil
import socket
import stat
import struct
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from concurrent.futures import Future, ThreadPoolExecutor
from pathlib import Path
from queue import Queue

import pytest

from tests.port_claims import claim_port

REPO = Path(__file__).resolve().parent.parent
EXT = REPO / "browser-extension" / "firefox"
IDLE = 40  # Firefox ends an idle background page after 30 seconds
_spec = importlib.util.spec_from_file_location(
    "build_ff_idle", REPO / "scripts" / "build_firefox_extension.py"
)
build_ff = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(build_ff)

DRIVER_ATTEMPTS = 3
DRIVER_READY_SECONDS = 120.0
MISSING = [name for name in ("firefox", "geckodriver") if shutil.which(name) is None]


@pytest.fixture(autouse=True)
def _needs_firefox(request: pytest.FixtureRequest):
    # The driver test and the snap test bring their own stand-ins.
    if MISSING and request.node.originalname not in (
        "test_geckodriver_waits_for_status_and_retries_a_taken_port",
        "test_only_a_snap_launcher_that_cannot_start_skips",
    ):
        if os.environ.get("RAGON_REQUIRE_FIREFOX") == "1":
            pytest.fail(f"not installed: {', '.join(MISSING)}")
        pytest.skip(f"not installed: {', '.join(MISSING)}")
    if not MISSING and request.node.originalname in (
        "test_a_paired_firefox_stays_paired_while_no_command_comes",
        "test_a_background_page_ended_by_firefox_leaves_no_agent_window",
    ):
        refusal = _snap_refusal()
        if refusal:
            if os.environ.get("RAGON_REQUIRE_FIREFOX") == "1":
                pytest.fail(refusal)
            pytest.skip(refusal)


def _snap_refusal() -> str | None:
    """Why a snap's launcher cannot start here, or None: it starts, or something else is wrong.

    The build runner's scope takes away a right `snap-confine` needs, so even `--version` fails.
    """
    for name in ("firefox", "geckodriver"):
        run = subprocess.run(
            [name, "--version"], capture_output=True, text=True, errors="replace", timeout=120
        )
        said = run.stdout + run.stderr
        if run.returncode != 0 and "snap-confine" in said:
            return f"the snap launcher cannot start ({name}): {said.strip()[:200]}"
    return None


# Pastes the code into the extension's own popup and presses Connect once, as the user does.
# Firefox loads a popup in one <browser> and moves it to the panel's: on a slow machine the first one
# found is soon gone, so each round asks the one that is there now, until the popup shows that the
# background page took the code, or the status given after the code.
PAIR_JS = """
const [id, code] = arguments, done = arguments[arguments.length - 1];
const wanted = arguments.length > 3 ? arguments[2] : null;
let last = "no popup";
(async () => {
  const {ExtensionParent} = ChromeUtils.importESModule("resource://gre/modules/ExtensionParent.sys.mjs");
  const ext = WebExtensionPolicy.getByID(id).extension;
  const g = ExtensionParent.apiManager.global;
  const action = (g.browserActionFor || (e => ExtensionParent.apiManager.getAPI("action", e)))(ext);
  await action.openPopup(window);
  const inPopup = (b) => b.messageManager && b.currentURI?.spec.includes("/popup/popup.html");
  const look = `function () {
    const page = content.document, button = page.getElementById("connect");
    if (page.readyState !== "complete" || !button) return;
    if (!button.dataset.pressed) {
      button.dataset.pressed = "yes";
      page.getElementById("code").value = ${JSON.stringify(code)};
      button.click();
    }
    sendAsyncMessage("ragon-test:popup", page.getElementById("status").textContent);
  }`;
  const script = "data:,(" + encodeURIComponent(look) + ")()";
  const heard = new WeakSet();
  while (wanted ? last !== wanted : ["no popup", "not ready", "idle"].includes(last)) {
    const b = [...document.querySelectorAll("browser")].find(inPopup);
    if (b && !heard.has(b)) {
      heard.add(b);
      b.messageManager.addMessageListener("ragon-test:popup", (m) => { last = m.data; });
      if (last === "no popup") last = "not ready";
    }
    b?.messageManager.loadFrameScript(script, false);
    await new Promise(r => setTimeout(r, 200));
  }
  for (const p of document.querySelectorAll("panel")) p.hidePopup?.();
  done("ok");
})().catch(e => done("error " + e + ", popup: " + last));
setTimeout(() => done("the popup did not take the code: " + last), 80000);
"""
# What Firefox itself does when the page has been idle for too long.
SUSPEND_JS = """
const [id, done] = arguments;
WebExtensionPolicy.getByID(id).extension
  .terminateBackground({ignoreDevToolsAttached: true, disableResetIdleForTest: true})
  .then(() => done("ok"), (e) => done("error " + e));
"""


class Link:
    """The server's end of the extension's socket."""

    def __init__(self, conn: socket.socket):
        self.conn = conn

    def send(self, obj) -> None:
        data = json.dumps(obj).encode()
        size = bytes([len(data)]) if len(data) < 126 else b"\x7e" + struct.pack(">H", len(data))
        self.conn.sendall(b"\x81" + size + data)

    def _exact(self, n: int) -> bytes:
        got = b""
        while len(got) < n:
            chunk = self.conn.recv(n - len(got))
            if not chunk:
                raise EOFError("the extension closed the link")
            got += chunk
        return got

    def receive(self):
        first, size = self._exact(2)
        size &= 127
        if size == 126:
            size = struct.unpack(">H", self._exact(2))[0]
        elif size == 127:
            size = struct.unpack(">Q", self._exact(8))[0]
        mask = self._exact(4)
        data = bytes(b ^ mask[i % 4] for i, b in enumerate(self._exact(size)))
        if first & 15 == 8:
            raise EOFError("the extension closed the link")
        return json.loads(data)

    def command(self, id_: int, cmd: str) -> dict:
        self.send({"id": id_, "thread": "thr-1", "cmd": cmd, "args": {}})
        while (answer := self.receive()).get("id") != id_:
            pass
        return answer

    def ended_within(self, seconds: float) -> bool:
        """Sends nothing; true when the extension's side goes away in that time."""
        deadline = time.monotonic() + seconds
        try:
            while (left := deadline - time.monotonic()) > 0:
                self.conn.settimeout(left)
                self.receive()
        except TimeoutError:
            return False
        except (EOFError, ConnectionError):
            return True
        finally:
            self.conn.settimeout(20)
        return False


class Firefox:
    def __init__(self, session: str, addon: str):
        self.session, self.addon = session, addon

    def script(self, js: str, *args) -> None:
        body = {"script": js, "args": [self.addon, *args]}
        answer = _call("POST", f"{self.session}/execute/async", body)
        assert answer == "ok", answer

    def windows(self) -> int:
        return len(_call("GET", f"{self.session}/window/handles"))


def _call(method: str, url: str, body=None, timeout: float = 120):
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(
        url, method=method, data=data, headers={"content-type": "application/json"}
    )
    try:
        with urllib.request.urlopen(request, timeout=timeout) as answer:
            return json.load(answer)["value"]
    except urllib.error.HTTPError as e:
        raise AssertionError(e.read().decode()[:600]) from None


def _wait_for_driver(
    driver: subprocess.Popen[bytes],
    url: str,
    deadline: float,
    poll_seconds: float = 0.1,
) -> bool:
    """True once `driver` answers `/status`; False if it exits or `deadline` passes."""
    while time.monotonic() < deadline:
        with contextlib.suppress(OSError):
            _call("GET", f"{url}/status", timeout=2)
            return True
        if driver.poll() is not None:
            return False
        time.sleep(poll_seconds)
    return False


def _stop_driver(driver: subprocess.Popen[bytes] | None) -> None:
    if driver is None or driver.poll() is not None:
        return
    driver.terminate()
    try:
        driver.wait(20)
    except subprocess.TimeoutExpired:
        driver.kill()
        driver.wait(5)


@contextlib.contextmanager
def _geckodriver(log: Path):
    """The driver's address; what it and Firefox print goes to `log`, and is shown on a failure."""
    driver: subprocess.Popen[bytes] | None = None
    url = ""
    ready = False
    deadline = time.monotonic() + DRIVER_READY_SECONDS
    # Newer Firefox versions read this variable in place of the option geckodriver passes.
    env = {**os.environ, "MOZ_REMOTE_ALLOW_SYSTEM_ACCESS": "1"}
    log.write_bytes(b"")
    ports = contextlib.ExitStack()
    try:
        for _ in range(DRIVER_ATTEMPTS):
            if time.monotonic() >= deadline:
                break
            port = ports.enter_context(claim_port())
            url = f"http://127.0.0.1:{port}"
            cmd = [
                "geckodriver",
                "--port",
                str(port),
                "--websocket-port",
                "0",
                "--allow-system-access",
            ]
            with log.open("ab") as out:
                driver = subprocess.Popen(cmd, stdout=out, stderr=out, env=env)
            if _wait_for_driver(driver, url, deadline):
                ready = True
                break
            _stop_driver(driver)
        if not ready:
            tail = log.read_text(errors="replace")[-1000:] if log.exists() else ""
            raise AssertionError(f"geckodriver did not become ready: {tail}")
        yield url
    except BaseException:
        if log.exists():
            print(f"{log.name}:\n{log.read_text(errors='replace')[-4000:]}")
        raise
    finally:
        _stop_driver(driver)
        ports.close()


@contextlib.contextmanager
def _firefox(package: Path):
    """A headless Firefox with this package installed."""
    options = {"moz:firefoxOptions": {"args": ["-headless"]}}
    with _geckodriver(package.with_suffix(".log")) as url:
        answer = _call("POST", f"{url}/session", {"capabilities": {"alwaysMatch": options}})
        session = f"{url}/session/{answer['sessionId']}"
        try:
            addon = base64.b64encode(package.read_bytes()).decode()
            body = {"addon": addon, "temporary": True}
            addon_id = _call("POST", f"{session}/moz/addon/install", body)
            _call("POST", f"{session}/moz/context", {"context": "chrome"})
            _call("POST", f"{session}/timeouts", {"script": 90000})
            yield Firefox(session, addon_id)
        finally:
            with contextlib.suppress(Exception):
                _call("DELETE", session)


@contextlib.contextmanager
def paired(package: Path):
    """A Firefox with this package, paired: its driver and the server's end of the link."""
    with _firefox(package) as firefox, socket.create_server(("127.0.0.1", 0)) as server:
        server.settimeout(1)
        key = secrets.token_hex(32)
        code = f"rgx1.{server.getsockname()[1]}.{key}"
        with ThreadPoolExecutor(1) as pool:
            popup = pool.submit(firefox.script, PAIR_JS, code)
            conn = _accept(server, popup)
            with conn:
                link = _handshake(conn, key)
                popup.result()
                yield firefox, link


def _accept(server: socket.socket, popup: Future) -> socket.socket:
    """The extension's connection; what went wrong in the popup, when that is why there is none."""
    after = 20  # seconds, once the popup has shown that the background page took the code
    while True:
        try:
            return server.accept()[0]
        except TimeoutError:
            if popup.done():
                popup.result()
                after -= 1
                assert after, "the extension took the code and never connected"


def _handshake(conn: socket.socket, key: str) -> Link:
    conn.settimeout(20)
    head = b""
    while b"\r\n\r\n" not in head:
        head += conn.recv(4096)
    lines = [line.split(": ", 1) for line in head.decode().split("\r\n")[1:] if ": " in line]
    headers = {name.lower(): value for name, value in lines}
    guid = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
    digest = hashlib.sha1((headers["sec-websocket-key"] + guid).encode()).digest()
    conn.sendall(
        b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
        b"Sec-WebSocket-Accept: " + base64.b64encode(digest) + b"\r\n\r\n"
    )

    def mac(text: str) -> str:
        return hmac.new(key.encode(), text.encode(), "sha256").hexdigest()

    link, nonce = Link(conn), secrets.token_hex(16)
    link.send({"type": "challenge", "v": 1, "nonce": nonce})
    hello = link.receive()
    assert hello["mac"] == mac(f"ext|{nonce}|{hello['cnonce']}")
    link.send({"type": "welcome", "mac": mac(f"srv|{nonce}|{hello['cnonce']}")})
    return link


def _without(tmp_path: Path, name: str) -> Path:
    """The package with every line of the background page that names `name` taken out."""
    root = tmp_path / f"without-{name}"
    shutil.copytree(EXT, root)
    page = root / "src" / "background.mjs"
    lines = page.read_text().splitlines(keepends=True)
    kept = [line for line in lines if name not in line]
    assert len(kept) == len(lines) - 1
    page.write_text("".join(kept))
    return build_ff.build(tmp_path / f"zip-{name}", root)[0]


@pytest.mark.skipif(sys.platform == "win32", reason="snap launchers are Linux programs")
@pytest.mark.parametrize(
    ("launcher", "outcome"),
    [
        (
            "echo 'snap-confine is packaged without necessary permissions and cannot continue'; "
            "exit 1",
            "1 skipped",
        ),
        ('[ "$1" = --version ] && exit 0; echo broken; exit 1', "1 failed"),
    ],
    ids=["snap-cannot-start", "starts-then-fails"],
)
def test_only_a_snap_launcher_that_cannot_start_skips(tmp_path, launcher, outcome):
    """Under the build runner a snap's launcher is refused; any other failure stays one."""
    for name in ("firefox", "geckodriver"):
        stand_in = tmp_path / name
        stand_in.write_text(f"#!/bin/sh\n{launcher}\n", encoding="utf-8")
        stand_in.chmod(0o755)
    test = f"{__file__}::test_a_paired_firefox_stays_paired_while_no_command_comes"
    env = {**os.environ, "PATH": f"{tmp_path}{os.pathsep}{os.environ['PATH']}"}
    env.pop("RAGON_REQUIRE_FIREFOX", None)
    run = subprocess.run(
        [sys.executable, "-m", "pytest", test, "-q", "-rs", "-p", "no:cacheprovider"],
        cwd=REPO,
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=300,
    )
    assert outcome in run.stdout, run.stdout[-2000:]
    if outcome == "1 skipped":
        assert "snap launcher cannot start" in run.stdout, run.stdout[-2000:]


def test_a_paired_firefox_stays_paired_while_no_command_comes(tmp_path):
    def idle(package: Path, seconds: float) -> tuple[bool, dict | None]:
        with paired(package) as (_, link):
            assert link.command(1, "open_scope")["ok"]
            ended = link.ended_within(seconds)
            return ended, None if ended else link.command(2, "tabs")

    # Side by side: the shipped package, and the control that shows Firefox does end an idle page.
    with ThreadPoolExecutor(2) as pool:
        shipped = pool.submit(idle, build_ff.build(tmp_path / "zip")[0], IDLE)
        control = pool.submit(idle, _without(tmp_path, "setInterval"), 2 * IDLE)
        assert control.result() == (True, None)
        ended, answer = shipped.result()
    assert not ended
    assert answer["ok"] and len(answer["result"]["tabs"]) == 1


def test_a_background_page_ended_by_firefox_leaves_no_agent_window(tmp_path):
    def suspend(package: Path, seconds: float) -> int:
        with paired(package) as (firefox, link):
            before = firefox.windows()
            assert link.command(1, "open_scope")["ok"]
            assert firefox.windows() == before + 1
            firefox.script(SUSPEND_JS)
            assert link.ended_within(20)
            deadline = time.monotonic() + seconds
            while (left := firefox.windows() - before) and time.monotonic() < deadline:
                time.sleep(0.2)
            return left

    with ThreadPoolExecutor(2) as pool:
        shipped = pool.submit(suspend, build_ff.build(tmp_path / "zip")[0], 30)
        control = pool.submit(suspend, _without(tmp_path, "onSuspend"), 5)
        assert (shipped.result(), control.result()) == (0, 1)


@contextlib.contextmanager
def _browser_command(binary: str, action: str, env: dict[str, str]):
    with subprocess.Popen(
        [binary, "browser", action],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
        env=env,
        cwd=env["HOME"],
    ) as process:
        stdout = process.stdout
        assert stdout is not None
        lines: Queue[str | None] = Queue()

        def read_output():
            try:
                for line in stdout:
                    lines.put(line)
            finally:
                lines.put(None)

        reader = threading.Thread(target=read_output)
        reader.start()
        try:
            yield process, lines
        finally:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=10)
            reader.join(timeout=10)


def _line_matching(lines: Queue[str | None], pattern: str) -> re.Match[str]:
    deadline = time.monotonic() + 90
    while (remaining := deadline - time.monotonic()) > 0:
        line = lines.get(timeout=remaining)
        assert line is not None, "browser command exited before reporting its status"
        if match := re.search(pattern, line):
            return match
    pytest.fail("browser command did not report its status")


class BrowserMcp:
    def __init__(self, process, lines, turn):
        self.input = process.stdin
        self.lines = lines
        self.turn = turn
        self.request_id = 0
        self.approvals = []

    def send(self, **message):
        self.input.write(json.dumps({"jsonrpc": "2.0", **message}) + "\n")
        self.input.flush()

    def request(self, method, params, *, approve=False):
        self.request_id += 1
        self.send(id=self.request_id, method=method, params=params)
        while True:
            line = self.lines.get(timeout=45)
            assert line is not None, f"browser serve exited during {method}"
            reply = json.loads(line)
            if reply.get("method") == "elicitation/create":
                assert approve, f"unexpected approval during {method}"
                self.approvals.append(reply["params"]["message"])
                self.send(
                    id=reply["id"], result={"action": "accept", "content": {"decision": "once"}}
                )
                continue
            assert reply.get("id") == self.request_id and "error" not in reply, reply
            return reply["result"]

    def call(self, name, arguments, *, approve=False):
        params = {
            "name": name,
            "arguments": arguments,
            "_meta": {
                "threadId": "test",
                "x-codex-turn-metadata": {"thread_id": "test", "turn_id": self.turn},
            },
        }
        result = self.request("tools/call", params, approve=approve)
        return result["isError"], result["content"][0]["text"]


@contextlib.contextmanager
def _local_page():
    hits: list[str] = []
    page = (
        b"<!doctype html><h1>Firefox fixture loaded</h1>"
        b"<button onclick=\"this.after('Fixture click complete'); this.disabled = true\">"
        b"Update fixture</button>"
    )

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path == "/start":
                hits.append(self.headers.get("User-Agent", ""))
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(page)))
            self.end_headers()
            self.wfile.write(page)

        def log_message(self, *_):
            pass

    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        running = threading.Thread(target=server.serve_forever)
        running.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}/start", hits
        finally:
            server.shutdown()
            running.join()


def test_real_pair_and_serve_drive_firefox_after_idle(tmp_path, built_example):
    # The Rust browser_serve integration runner supplies a live managed turn socket.
    channel = os.environ.get("RAGON_FIREFOX_TEST_CHANNEL")
    if channel is None:
        pytest.skip("run browser_serve_drives_headless_firefox with a built launcher")
    binary = built_example(os.environ["RAGON_BIN"])
    package = build_ff.build(tmp_path / "zip")[0]
    home = tmp_path / "home"
    home.mkdir(mode=0o700)
    env = {
        "HOME": str(home),
        "CODEX_HOME": str(home),
        "PATH": os.environ["PATH"],
        # The real Firefox is headless. Supply the interactive-session marker for browser serve.
        "DISPLAY": ":99",
        "RAGON_BROWSER_TURN_CHANNEL": channel,
    }
    config = home / "config.toml"
    config.write_text("[features]\nbrowser_firefox = true\n")
    with (
        _local_page() as (url, hits),
        _browser_command(binary, "pair", env) as (pair, pair_lines),
        _browser_command(binary, "serve", env) as (serve, serve_lines),
    ):
        code = _line_matching(pair_lines, r"^Pairing code: (rgx1\.\d+\.[0-9a-f]{64})$")[1]
        mcp = BrowserMcp(serve, serve_lines, os.environ["RAGON_FIREFOX_TEST_TURN"])
        init = mcp.request(
            "initialize",
            {
                "protocolVersion": "2025-06-18",
                "capabilities": {"elicitation": {}},
                "clientInfo": {"name": "firefox-fixture", "version": "1"},
            },
        )
        assert "tools" in init["capabilities"]
        mcp.send(method="notifications/initialized")

        error, message = mcp.call("browser_open", {"url": url})
        assert error and "Paste the pairing code" in message, message
        assert not hits

        with _firefox(package) as firefox:
            before = firefox.windows()
            firefox.script(PAIR_JS, code)
            _line_matching(pair_lines, r"^Paired\.")
            time.sleep(IDLE)
            # A mistyped code is refused in the popup, and the link goes on.
            firefox.script(PAIR_JS, "rgx1.80.nope", "refused: bad pairing code")

            error, message = mcp.call("browser_open", {"url": url})
            assert not error, message
            assert any("Firefox/" in agent for agent in hits), hits
            assert firefox.windows() == before + 1

            error, snapshot = mcp.call("browser_snapshot", {})
            assert not error and "Firefox fixture loaded" in snapshot, snapshot
            assert "Fixture click complete" not in snapshot
            button = re.search(r'\[(e\d+)\] button "Update fixture"', snapshot)
            assert button is not None, snapshot
            error, clicked = mcp.call(
                "browser_click", {"ref": button[1], "element": "Update fixture"}, approve=True
            )
            assert not error, clicked
            assert len(mcp.approvals) == 1
            error, snapshot = mcp.call("browser_snapshot", {})
            assert not error and "Fixture click complete" in snapshot, snapshot

            config.write_text("[features]\nbrowser_firefox = false\n")
            error, message = mcp.call("browser_snapshot", {})
            assert error and "switched off" in message, message
            pair.wait(timeout=20)
            deadline = time.monotonic() + 20
            while firefox.windows() != before and time.monotonic() < deadline:
                time.sleep(0.2)
            assert firefox.windows() == before


@pytest.mark.skipif(sys.platform == "win32", reason="the stand-in geckodriver is a #! script")
def test_geckodriver_waits_for_status_and_retries_a_taken_port(tmp_path, monkeypatch):
    real_sleep = time.sleep
    monkeypatch.setattr(time, "sleep", lambda seconds: real_sleep(min(seconds, 0.001)))
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    attempts = tmp_path / "attempts.jsonl"
    fake = bin_dir / "geckodriver"
    fake.write_text(
        f"#!{sys.executable}\n"
        "import http.server, json, os, pathlib, sys, time\n"
        "assert os.environ.get('MOZ_REMOTE_ALLOW_SYSTEM_ACCESS') == '1'\n"
        f"records = pathlib.Path({str(attempts)!r})\n"
        "existing = records.read_text(encoding='utf-8').splitlines() if records.exists() else []\n"
        "run = len(existing) + 1\n"
        "with records.open('a', encoding='utf-8') as out:\n"
        "    out.write(json.dumps(sys.argv[1:]) + '\\n')\n"
        "if os.environ.get('FAKE_GECKODRIVER_ALWAYS_FAIL') == '1' or ("
        "os.environ.get('FAKE_GECKODRIVER_NO_PORT_FAIL') != '1' and run == 1):\n"
        "    sys.stderr.write('Address already in use\\n')\n"
        "    raise SystemExit(64)\n"
        "port = int(sys.argv[sys.argv.index('--port') + 1])\n"
        "time.sleep(0.25)\n"
        "class Handler(http.server.BaseHTTPRequestHandler):\n"
        "    def do_GET(self):\n"
        '        body = b\'{"value":{"ready":true}}\'\n'
        "        self.send_response(200)\n"
        "        self.send_header('Content-Type', 'application/json')\n"
        "        self.send_header('Content-Length', str(len(body)))\n"
        "        self.end_headers()\n"
        "        self.wfile.write(body)\n"
        "    def do_POST(self):\n"
        '        body = b\'{"value":{"sessionId":"s-1"}}\'\n'
        "        self.send_response(200)\n"
        "        self.send_header('Content-Type', 'application/json')\n"
        "        self.send_header('Content-Length', str(len(body)))\n"
        "        self.end_headers()\n"
        "        self.wfile.write(body)\n"
        "    def log_message(self, *_):\n"
        "        pass\n"
        "http.server.HTTPServer(('127.0.0.1', port), Handler).serve_forever()\n",
        encoding="utf-8",
    )
    fake.chmod(stat.S_IRWXU)
    monkeypatch.setenv("PATH", f"{bin_dir}:{os.environ.get('PATH', '')}")
    with _geckodriver(tmp_path / "driver.log") as url:
        assert _call("POST", f"{url}/session", {}) == {"sessionId": "s-1"}
    logged = [json.loads(line) for line in attempts.read_text(encoding="utf-8").splitlines()]
    assert len(logged) == 2
    assert "--websocket-port" in logged[1] and "--marionette-port" not in logged[1]
    monkeypatch.setenv("FAKE_GECKODRIVER_ALWAYS_FAIL", "1")
    with (
        pytest.raises(AssertionError, match="Address already in use"),
        _geckodriver(tmp_path / "fail.log"),
    ):
        pass


@pytest.mark.skipif(
    sys.platform == "darwin", reason="ragon browser pair is not available on macOS yet"
)
def test_the_pair_command_pairs_with_a_real_firefox(tmp_path, built_example):
    # `ragon browser pair` and nothing else of a session: it needs no turn channel.
    built = os.environ.get("RAGON_BIN")
    if not built:
        if os.environ.get("RAGON_REQUIRE_BUILT") == "1":
            pytest.fail("RAGON_REQUIRE_BUILT=1: set RAGON_BIN to a built ragon")
        pytest.skip("set RAGON_BIN to a built ragon")
    binary = built_example(built)
    # Native release receipts can use a deeply nested pytest directory.
    fixture_root = tmp_path / ("native-" * 16)
    package = build_ff.build(fixture_root / "zip")[0]
    # The broker binds a Unix socket under CODEX_HOME, even with a long TMPDIR.
    socket_root = "/tmp" if os.name == "posix" else None
    with tempfile.TemporaryDirectory(prefix="ragon-ff-", dir=socket_root) as home:
        env = {"HOME": home, "CODEX_HOME": home, "PATH": os.environ["PATH"]}
        (Path(home) / "config.toml").write_text("[features]\nbrowser_firefox = true\n")
        with _browser_command(binary, "pair", env) as (_pair, lines):
            code = _line_matching(lines, r"^Pairing code: (rgx1\.\d+\.[0-9a-f]{64})$")[1]
            with _firefox(package) as firefox:
                firefox.script(PAIR_JS, code)
                _line_matching(lines, r"^Paired\.")
