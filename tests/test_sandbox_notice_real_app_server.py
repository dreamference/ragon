"""The built `ragon app-server` tells its client that the command sandbox cannot start (tracker #2575).

A window has no terminal in which the launcher's lines could appear. The app-server is the built
product; only `bwrap` is left out of its PATH, or a stand-in that fails as a refused one does.

Run with `RAGON_BIN` naming a built `ragon`; `RAGON_RELEASE_GATE=1` turns a missing binary into a
failure.
"""

import json
import os
import re
import shutil
import sys
import threading
from collections.abc import Iterator
from contextlib import suppress
from http.server import ThreadingHTTPServer
from pathlib import Path

import pytest

from tests.built_ragon import scratch_folder
from tests.test_heartbeat_real_app_server import RAGON, AppServer, Model

pytestmark = [
    pytest.mark.installed_binary,
    pytest.mark.skipif(sys.platform != "linux", reason="bubblewrap is Linux's sandbox"),
]

REFUSAL = "bwrap: setting up uid map: Permission denied"


@pytest.fixture
def place() -> Iterator[Path]:
    if not RAGON.is_file():
        message = f"no built ragon at {RAGON}"
        if os.environ.get("RAGON_RELEASE_GATE") == "1":
            pytest.fail(message)
        pytest.skip(message)
    folder = scratch_folder("sandbox-notice-")
    for name in ("home", "ragon-home", "work", "bin"):
        (folder / name).mkdir()
    for name in ("sh", "git"):
        if found := shutil.which(name):
            (folder / "bin" / name).symlink_to(found)
    yield folder
    shutil.rmtree(folder, ignore_errors=True)


class Window(AppServer):
    """A client that keeps every message it was sent."""

    def __init__(self, work: Path, env: dict[str, str]) -> None:
        self.seen: list[dict] = []
        super().__init__(RAGON, work, env)

    def _read(self) -> None:
        for line in self.proc.stdout:
            with suppress(ValueError):
                message = json.loads(line)
                self.seen.append(message)
                self.lines.put(message)


def _notices(place: Path, model: str, config: str = "") -> list[str]:
    """What one connection hears about bubblewrap while two chats start in it."""
    home = place / "ragon-home"
    (home / "config.toml").write_text(config, encoding="utf-8")
    env = {
        "PATH": str(place / "bin"),
        "HOME": str(place / "home"),
        "CODEX_HOME": str(home),
        "DREAMFERENCE_CONFIG_PATH": str(place / "none.toml"),
        # The app-server waits for its model server before it answers.
        "DREAMFERENCE_VLLM_HOST": model,
        "DREAMFERENCE_RAGON_AIRGAPPED": "off",
        "DREAMFERENCE_RAGON_GMAIL": "false",
        "NO_COLOR": "1",
    }
    with Window(place / "work", env) as window:
        for _ in range(2):
            window.request("thread/start", {"cwd": str(place / "work")})
        # Messages arrive in order: what the chats made the server say came before this answer.
        window.request("config/read", {"includeLayers": False})
        return [
            message["params"]["summary"]
            for message in window.seen
            if message.get("method") == "configWarning"
            and re.search("bubblewrap|bwrap", json.dumps(message))
        ]


@pytest.fixture
def model() -> Iterator[str]:
    """The address of a model server that has started."""
    with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        yield f"http://127.0.0.1:{server.server_address[1]}"
        server.shutdown()
        thread.join()


def _refusing_bwrap(place: Path) -> None:
    program = place / "bin" / "bwrap"
    program.write_text(f"#!/bin/sh\necho '{REFUSAL}' >&2\nexit 1\n", encoding="utf-8")
    program.chmod(0o755)


def test_a_window_hears_once_that_bubblewrap_is_missing(place: Path, model: str) -> None:
    [notice] = _notices(place, model)
    assert "ragon's sandbox cannot start on this machine: bubblewrap is not installed" in notice
    assert "asks to run outside it" in notice
    assert "sudo apt install bubblewrap" in notice
    assert "Codex" not in notice and "bundled" not in notice


def test_a_window_hears_once_that_bubblewrap_is_refused(place: Path, model: str) -> None:
    _refusing_bwrap(place)
    [notice] = _notices(place, model)
    assert "ragon's sandbox cannot start on this machine" in notice
    assert REFUSAL in notice
    assert "Codex" not in notice


def test_a_window_with_full_access_hears_nothing_of_the_sandbox(place: Path, model: str) -> None:
    assert _notices(place, model, 'sandbox_mode = "danger-full-access"\n') == []


def test_a_window_hears_nothing_where_the_sandbox_works(place: Path, model: str) -> None:
    program = place / "bin" / "bwrap"
    program.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    program.chmod(0o755)
    assert _notices(place, model) == []
