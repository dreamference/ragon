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
    (codex_home / "config.toml").write_text(
        f'model_provider = "openai-custom"\n\n[projects."{work}"]\ntrust_level = "trusted"\n'
    )
    env = {
        "PATH": "/usr/bin:/bin",
        "HOME": str(home),
        "CODEX_HOME": str(codex_home),
        "RAGON_API_KEY": "sk-ragon-test-seeded",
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


def test_node_use_is_refused_and_names_the_way_to_another_cluster(tmp_path):
    missing = None if os.access(RAGON, os.X_OK) else f"no built ragon at {RAGON}"
    if missing:
        if REQUIRE:
            pytest.fail(missing)
        pytest.skip(missing)
    env = {
        "PATH": "/usr/sbin:/usr/bin:/sbin:/bin",
        "HOME": str(tmp_path),
        "CODEX_HOME": str(tmp_path / "ragon"),
    }
    done = subprocess.run(
        [RAGON, "node", "use", "spark-2"],
        env=env, cwd=tmp_path, capture_output=True, text=True, timeout=120,
    )  # fmt: skip
    assert done.returncode == 1, done.stderr
    assert "ragon node use is gone" in done.stderr, done.stderr
    assert "ragon login --primary <name>" in done.stderr, done.stderr
    # The word is refused whole: no home of the client is bound to the node it named.
    kept = [path for path in (tmp_path / "ragon").rglob("*") if path.is_file()]
    assert not [path for path in kept if "spark-2" in path.read_text(errors="replace")], kept
