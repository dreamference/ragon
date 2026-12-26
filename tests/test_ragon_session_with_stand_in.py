"""The built `ragon` against a scripted loopback model: what a session really does.

Set RAGON_STAND_IN_BIN to a built `ragon` to run these; they need no model server, GPU or network.
"""

from __future__ import annotations

import contextlib
import os
import subprocess
import sys
import tempfile
import time
from collections.abc import Callable, Iterator
from pathlib import Path

import pytest
from ragon_stand_in import RUN, StandInModel, ragon_home

pytestmark = pytest.mark.installed_binary

CONFIG = """sandbox_mode = "workspace-write"
approval_policy = "never"
[sandbox_workspace_write]
network_access = true
"""


@pytest.fixture
def ragon() -> str:
    raw = os.environ.get("RAGON_STAND_IN_BIN")
    if raw is None:
        pytest.skip("set RAGON_STAND_IN_BIN to a built ragon to run these")
    assert os.access(raw, os.X_OK), raw
    return str(Path(raw).resolve())


@pytest.fixture
def model() -> Iterator[StandInModel]:
    with StandInModel() as server:
        yield server


def big_output_turn(ragon: str, model: StandInModel, root: Path, digest: str) -> str:
    """Runs one `ragon exec` turn printing 3000 lines and returns what the model was given."""
    project, _, env = ragon_home(root, CONFIG)
    env.update(DREAMFERENCE_VLLM_HOST=model.url, DREAMFERENCE_DIGEST_INSIDE=digest)
    command = "for i in $(seq 1 3000); do echo line $i; done; echo FAILED marker"
    done = subprocess.run(
        [ragon, "exec", "--skip-git-repo-check", f"{RUN} {command}"],
        cwd=project,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    assert done.returncode == 0, done.stderr
    [given] = model.tool_outputs()
    return given


def test_an_oversized_output_reaches_the_model_as_a_digest(ragon, model, tmp_path):
    given = big_output_turn(ragon, model, tmp_path, "on")
    assert "[digest] 3001 lines, exit code 0" in given, given[:2000]
    assert "FAILED marker" in given
    assert "line 1500\n" not in given
    # The full text stays readable where the digest says it is.
    path = Path(given.split("the full output is in ", 1)[1].split(" (read lines with", 1)[0])
    assert path.is_relative_to(tmp_path)
    kept = path.read_text(encoding="utf-8").splitlines()
    assert kept == [f"line {i}" for i in range(1, 3001)] + ["FAILED marker"]


def test_with_the_digest_off_the_model_gets_the_output_itself(ragon, model, tmp_path):
    given = big_output_turn(ragon, model, tmp_path, "off")
    assert "[digest]" not in given
    assert not (tmp_path / "home" / ".ragon" / "digest").exists()


class Session:
    """The built terminal session on a pseudo terminal, typed into as its user does."""

    def __init__(self, ragon: str, model: StandInModel, root: Path) -> None:
        pexpect = pytest.importorskip("pexpect")
        pyte = pytest.importorskip("pyte")
        project, _, env = ragon_home(root, CONFIG)
        # The home and the seals are where no sandboxed command can write, so `off` is trusted.
        for folder in ("tmp", "run"):
            (root / folder).mkdir(mode=0o700)
        env.update(
            DREAMFERENCE_VLLM_HOST=model.url,
            TMPDIR=str(root / "tmp"),
            XDG_RUNTIME_DIR=str(root / "run"),
        )
        self.model = model
        self.user_config = root / "home" / ".config" / "dreamference" / "config.toml"
        self._pexpect = pexpect
        self._screen = pyte.Screen(200, 60)
        self._stream = pyte.ByteStream(self._screen)
        self.child = pexpect.spawn(ragon, [], cwd=str(project), env=env, dimensions=(60, 200))

    def text(self) -> str:
        return "\n".join(line.rstrip() for line in self._screen.display)

    def wait_for(self, predicate: Callable[[], bool], what: str, timeout: float = 90) -> None:
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            with contextlib.suppress(self._pexpect.TIMEOUT):
                self._stream.feed(self.child.read_nonblocking(65536, timeout=0.2))
            if predicate():
                return
        pytest.fail(f"no {what}:\n{self.text()}")

    def shows(self, expected: str) -> None:
        self.wait_for(lambda: expected in self.text(), repr(expected))

    def pause(self, seconds: float) -> None:
        end = time.monotonic() + seconds
        self.wait_for(lambda: time.monotonic() >= end, "pause", seconds + 5)

    def submit(self, line: str) -> None:
        self.child.send(line)
        self.pause(1)
        self.child.send("\r")

    def command(self, name: str) -> str:
        """Has the agent run one command that asks the stand-in for `/probe/<name>`."""
        count = len(self.model.tool_outputs())
        script = f'urllib.request.urlopen("{self.model.url}/probe/{name}", timeout=5)'
        self.submit(f"{RUN} python3 -c 'import urllib.request; {script}'")
        self.wait_for(lambda: len(self.model.tool_outputs()) == count + 1, f"result of {name}")
        self.pause(3)
        return self.model.tool_outputs()[-1]


@pytest.fixture
def session(ragon, model) -> Iterator[Session]:
    # Not under /tmp, which a sandboxed command can write.
    with tempfile.TemporaryDirectory(prefix="ragon-session-", dir="/var/tmp") as raw:
        started = Session(ragon, model, Path(raw))
        try:
            started.wait_for(
                lambda: ">_ Ragon" in started.text() and "\u203a" in started.text(), "composer", 120
            )
            started.pause(3)
            # The trust question shows both marks too, and would take what a test types.
            assert "Trust this folder?" not in started.text(), started.text()
            yield started
        finally:
            started.child.terminate(force=True)


FIXED_AT_START = pytest.mark.skipif(
    sys.platform == "darwin",
    reason="on macOS the sandbox's network is fixed at start: /airgapped cannot change a session",
)


@FIXED_AT_START
def test_airgapped_on_cuts_the_network_of_the_next_command_and_off_gives_it_back(session, model):
    # The control: with the level off, the same command reaches the server.
    session.command("before")
    assert model.probes == ["/probe/before"], model.tool_outputs()
    session.submit("/airgapped on")
    session.shows("Airgapped: on for this session")
    session.pause(1)
    given = session.command("on")
    assert model.probes == ["/probe/before"], given
    assert "urlopen error" in given, given
    session.submit("/airgapped off")
    session.shows("Airgapped: off for this session")
    session.pause(1)
    given = session.command("off")
    assert model.probes == ["/probe/before", "/probe/off"], given


def test_airgapped_alone_shows_the_level_in_force(session):
    session.submit("/airgapped")
    session.shows("Airgapped: off (default)")
    if sys.platform == "darwin":
        session.shows("Change: ragon airgapped default <level>, then restart ragon (on macOS")
    else:
        session.shows(
            "Change: /airgapped on (this session) or /airgapped default on (new sessions)."
        )
        session.submit("/airgapped on")
        session.shows("Airgapped: on for this session")
        session.submit("/airgapped")
        session.shows("Airgapped: on (this session")
        session.shows("NOT ENFORCED for: Full Access")


def test_airgapped_default_on_and_off_save_the_level_new_sessions_start_at(session, model):
    assert not session.user_config.exists()
    session.submit("/airgapped default on")
    session.shows("Airgapped: on for new sessions")
    assert 'ragon_airgapped = "on"' in session.user_config.read_text(encoding="utf-8")
    session.submit("/airgapped default off")
    session.shows("Airgapped: off for new sessions")
    saved = session.user_config.read_text(encoding="utf-8")
    assert 'ragon_airgapped = "off"' in saved, saved
    assert 'ragon_airgapped = "on"' not in saved, saved
    if sys.platform != "darwin":
        session.pause(1)
        given = session.command("default-off")
        assert model.probes == ["/probe/default-off"], given
