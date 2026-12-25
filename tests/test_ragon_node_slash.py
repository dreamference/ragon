"""`/node` typed into the built `ragon` terminal UI reaches the real `ragon-admin node`.

The slash command is a codex patch (0025) that hands the terminal to `ragon-admin node`. This drives
the built binary on a pseudo-terminal against a stand-in model server on loopback, with a scratch
HOME holding one paired node. `ragon-admin` is the checkout's real CLI; only the LAN browse under it
is replaced, so no machine on the network is asked anything.

Runs with `RAGON_E2E_RAGON` (the release check suites) or `RAGON_BIN` naming a built binary, else
the installed one; with `RAGON_E2E_REQUIRE=1` a missing prerequisite fails instead of skipping.
"""

import json
import os
import subprocess
import sys
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder
from tests.built_ragon import built_here

try:
    import pexpect
    import pyte
except ImportError:
    pexpect = pyte = None

REPO = Path(__file__).resolve().parents[1]
RAGON = (
    os.environ.get("RAGON_E2E_RAGON")
    or os.environ.get("RAGON_BIN")
    or CodexBrandedBuilder.executable_path()
)
REQUIRE = os.environ.get("RAGON_E2E_REQUIRE") == "1"
MODEL = "stand-in-model"
NODE_NAME = "spare-box"
ROWS, COLS = 60, 220

pytestmark = [
    pytest.mark.installed_binary,
    built_here(RAGON),
    pytest.mark.skipif(os.name == "nt", reason="needs a POSIX pseudo-terminal"),
]


def _unavailable() -> str | None:
    if pexpect is None:
        return "pexpect and pyte are not installed"
    if not os.access(RAGON, os.X_OK):
        return f"no built ragon at {RAGON}"
    return None


class ModelServer(BaseHTTPRequestHandler):
    """The model list the launcher asks for; `/node` needs no model turn."""

    def log_message(self, *args: object) -> None:
        pass

    def do_GET(self) -> None:
        model = {"id": MODEL, "object": "model", "owned_by": "sglang", "max_model_len": 65536}
        body = json.dumps({"object": "list", "data": [model]}).encode()
        self.send_response(200 if self.path.startswith("/v1/models") else 404)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


class Terminal:
    """One `ragon` on a pseudo-terminal, rendered by pyte; what scrolled away is kept in `raw`."""

    def __init__(self, cwd: Path, env: dict[str, str]):
        self.screen = pyte.Screen(COLS, ROWS)
        self.stream = pyte.ByteStream(self.screen)
        self.raw = b""
        self.child = pexpect.spawn(RAGON, [], cwd=str(cwd), env=env, dimensions=(ROWS, COLS))

    def text(self) -> str:
        return "\n".join(line.rstrip() for line in self.screen.display)

    def pump(self, seconds: float) -> None:
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            try:
                data = self.child.read_nonblocking(65536, timeout=0.2)
            except pexpect.TIMEOUT:
                continue
            except pexpect.EOF:
                return
            self.raw += data
            self.stream.feed(data)

    def wait_for(self, *needles: str, timeout: float = 60) -> None:
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            self.pump(0.5)
            if all(needle in self.text() for needle in needles):
                return
        raise AssertionError(f"{needles} never appeared:\n{self.text()}")

    def command(self, line: str) -> None:
        self.child.send(line)
        self.pump(1.0)
        self.child.send("\r")
        self.pump(1.0)


def _paired_home(home: Path, port: int) -> None:
    """A HOME with one paired node and a `ragon-admin` that is the checkout's, minus the LAN."""
    node_id = str(uuid.uuid4())
    record = {"node": node_id, "name": NODE_NAME, "address": "127.0.0.1", "port": port}
    nodes = home / ".config" / "dreamference" / "nodes"
    nodes.mkdir(parents=True)
    (nodes / f"{node_id}.json").write_text(json.dumps(record))
    admin = home / ".local" / "bin" / "ragon-admin"
    admin.parent.mkdir(parents=True)
    admin.write_text(
        f"""#!{sys.executable}
import sys
sys.path.insert(0, {str(REPO)!r})
from dreamference.node.node_browser import NodeBrowser
NodeBrowser.browse = classmethod(lambda cls, *a, **k: [{record!r}])
NodeBrowser.browse_service = classmethod(lambda cls, *a, **k: [])
from dreamference.cli import main
main()
"""
    )
    admin.chmod(0o755)


@pytest.fixture
def terminal(tmp_path: Path):
    reason = _unavailable()
    if reason:
        (pytest.fail if REQUIRE else pytest.skip)(reason)
    server = ThreadingHTTPServer(("127.0.0.1", 0), ModelServer)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    home, work, codex_home = tmp_path / "home", tmp_path / "work", tmp_path / "codex-home"
    for directory in (home, work, codex_home):
        directory.mkdir()
    subprocess.run(["git", "init", "-q", str(work)], check=True)
    _paired_home(home, server.server_address[1])
    (codex_home / "auth.json").write_text(json.dumps({"OPENAI_API_KEY": "sk-test-seeded"}))
    (codex_home / "config.toml").write_text(
        f'model_provider = "openai-custom"\n\n[projects."{work}"]\ntrust_level = "trusted"\n'
    )
    env = {
        "PATH": "/usr/bin:/bin",
        "HOME": str(home),
        "CODEX_HOME": str(codex_home),
        "TERM": "xterm-256color",
        "DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{server.server_address[1]}",
        "DREAMFERENCE_CONFIG_PATH": str(tmp_path / "none.toml"),
        "DREAMFERENCE_RAGON_GMAIL": "false",
    }
    session = Terminal(work, env)
    try:
        session.wait_for(">_ Ragon", "\u203a", timeout=120)
        session.pump(3.0)  # feature flags load just after the composer appears
        yield session
    finally:
        session.child.terminate(force=True)
        server.shutdown()


def test_node_alone_shows_its_help(terminal: Terminal) -> None:
    terminal.command("/node")
    terminal.wait_for("/node: manage Ragon nodes", "/node list")
    assert "Unrecognized command" not in terminal.text()


def test_node_list_runs_ragon_admin_and_reports_the_paired_node(terminal: Terminal) -> None:
    terminal.command("/node list")
    terminal.wait_for("Press Enter to return to ragon", timeout=90)
    output = terminal.raw.decode("utf-8", "replace")
    line = next((row for row in output.splitlines() if NODE_NAME in row), "")
    assert MODEL in line and "paired" in line and "not paired" not in line, output[-2000:]
    terminal.child.send("\r")
    terminal.wait_for("node list: done (exit 0)")


# A LAN of this test's own: a network namespace with one dummy link, and on it an mDNS announcement
# of one node, repeated until the command ends. Nothing leaves the namespace.
ADVERTISED_LAN = r"""
import socket, struct, subprocess, sys, threading

for step in (
    "link add lan0 type dummy",
    "addr add 10.9.9.1/24 dev lan0",
    "link set lan0 up multicast on",
    "link set lo up",
    "route add 224.0.0.0/4 dev lan0",
):
    subprocess.run(["ip", *step.split()], check=True)


def name(text):
    return b"".join(bytes([len(part)]) + part.encode() for part in text.rstrip(".").split(".")) + b"\0"


def record(owner, kind, data, flush=True):
    return name(owner) + struct.pack(">HHIH", kind, 0x8001 if flush else 1, 120, len(data)) + data


advisor = sys.argv[1]
service = "_ragon-node._tcp.local."
instance, host = "spark-2." + service, "spark-2.local."
txt = ["node=0d7a54f6-advisor-fixture", "proto=1", "main=0", "advisor=" + advisor]
packet = struct.pack(">6H", 0, 0x8400, 0, 4, 0, 0) + b"".join((
    record(service, 12, name(instance), flush=False),
    record(instance, 33, struct.pack(">3H", 0, 0, 1) + name(host)),
    record(instance, 16, b"".join(bytes([len(t)]) + t.encode() for t in txt)),
    record(host, 1, socket.inet_aton("10.9.9.1")),
))
sender = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
sender.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
sender.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEPORT, 1)
sender.bind(("0.0.0.0", 5353))
sender.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_IF, socket.inet_aton("10.9.9.1"))
sender.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_LOOP, 1)
stop = threading.Event()


def announce():
    while not stop.wait(0.1):
        sender.sendto(packet, ("224.0.0.251", 5353))


threading.Thread(target=announce, daemon=True).start()
done = subprocess.run(sys.argv[2:], stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=90)
stop.set()
sys.stdout.write(done.stdout)
sys.stderr.write(done.stderr)
"""


@pytest.mark.skipif(not sys.platform.startswith("linux"), reason="needs a Linux network namespace")
@pytest.mark.parametrize("advisor", ["1", "0"])
def test_node_use_warns_before_a_session_on_the_advisor_node(tmp_path, advisor):
    missing = f"no built ragon at {RAGON}" if not os.access(RAGON, os.X_OK) else None
    unshare = ["unshare", "--user", "--map-root-user", "--net"]
    if (
        not missing
        and subprocess.run(
            [*unshare, "ip", "link", "add", "lan0", "type", "dummy"], capture_output=True
        ).returncode
    ):
        unshare = ["bwrap", "--unshare-user", "--uid", "0", "--gid", "0", "--unshare-net",
                   "--cap-add", "ALL", "--bind", "/", "/", "--dev", "/dev"]  # fmt: skip
        if subprocess.run(
            [*unshare, "ip", "link", "add", "lan0", "type", "dummy"], capture_output=True
        ).returncode:
            missing = "this account may not make a network namespace with a link"
    if missing:
        if REQUIRE:
            pytest.fail(missing)
        pytest.skip(missing)
    lan = tmp_path / "lan.py"
    lan.write_text(ADVERTISED_LAN)
    env = {
        "PATH": "/usr/sbin:/usr/bin:/sbin:/bin",
        "HOME": str(tmp_path),
        "CODEX_HOME": str(tmp_path / "ragon"),
    }
    done = subprocess.run(
        [*unshare, sys.executable, str(lan), advisor, RAGON, "node", "use", "spark-2"],
        env=env, cwd=tmp_path, capture_output=True, text=True, timeout=120,
    )  # fmt: skip
    # Codex's own note about a throwaway CODEX_HOME comes from before the launcher.
    said = "".join(
        line for line in done.stderr.splitlines(True) if not line.startswith("WARNING: proceeding")
    )
    assert "not a node name" not in said, said  # the advertised node was found
    warning = "Warning: spark-2 is the advisor node. A coding session there"
    if advisor == "1":
        assert said.startswith(warning), said
    else:
        assert "advisor node" not in said, said
