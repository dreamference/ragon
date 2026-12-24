"""The Firefox extension in a real headless Firefox, paired with a stand-in for `ragon browser pair`.

Needs `firefox` and `geckodriver`; without them the tests skip, or fail under RAGON_REQUIRE_FIREFOX=1.
"""

from __future__ import annotations

import base64
import contextlib
import hashlib
import hmac
import importlib.util
import json
import os
import secrets
import shutil
import socket
import struct
import subprocess
import time
import urllib.error
import urllib.request
from concurrent.futures import Future, ThreadPoolExecutor
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parent.parent
EXT = REPO / "browser-extension" / "firefox"
IDLE = 40  # Firefox ends an idle background page after 30 seconds
_spec = importlib.util.spec_from_file_location(
    "build_ff_idle", REPO / "scripts" / "build_firefox_extension.py"
)
build_ff = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(build_ff)

MISSING = [name for name in ("firefox", "geckodriver") if shutil.which(name) is None]


@pytest.fixture(autouse=True)
def _needs_firefox():
    if MISSING:
        if os.environ.get("RAGON_REQUIRE_FIREFOX") == "1":
            pytest.fail(f"not installed: {', '.join(MISSING)}")
        pytest.skip(f"not installed: {', '.join(MISSING)}")


# Pastes the code into the extension's own popup and presses Connect once, as the user does.
# Firefox loads a popup in one <browser> and moves it to the panel's: on a slow machine the first one
# found is soon gone, so each round asks the one that is there now, until the popup shows that the
# background page took the code.
PAIR_JS = """
const [id, code, done] = arguments;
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
  while (["no popup", "not ready", "idle"].includes(last)) {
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


def _free_port() -> int:
    with socket.create_server(("127.0.0.1", 0)) as s:
        return s.getsockname()[1]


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


def _call(method: str, url: str, body=None):
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(
        url, method=method, data=data, headers={"content-type": "application/json"}
    )
    try:
        with urllib.request.urlopen(request, timeout=120) as answer:
            return json.load(answer)["value"]
    except urllib.error.HTTPError as e:
        raise AssertionError(e.read().decode()[:600]) from None


@contextlib.contextmanager
def _geckodriver(log: Path):
    """The driver's address; what it and Firefox print goes to `log`, and is shown on a failure."""
    url = f"http://127.0.0.1:{(port := _free_port())}"
    ports = ["--port", str(port), "--marionette-port", str(_free_port())]
    with log.open("wb") as out:
        driver = subprocess.Popen(
            ["geckodriver", *ports, "--allow-system-access"], stdout=out, stderr=out
        )
    try:
        for _ in range(60):
            with contextlib.suppress(OSError):
                _call("GET", f"{url}/status")
                break
            time.sleep(0.5)
        yield url
    except BaseException:
        print(f"{log.name}:\n{log.read_text(errors='replace')[-4000:]}")
        raise
    finally:
        driver.terminate()
        driver.wait(20)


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
