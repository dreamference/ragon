"""The built `ragon` against a scripted loopback model: what a session really does.

Set RAGON_STAND_IN_BIN to a built `ragon` to run these; they need no model server, GPU or network.
"""

from __future__ import annotations

import contextlib
import os
import subprocess
import sys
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


@pytest.mark.skipif(
    sys.platform == "darwin",
    reason="on macOS the sandbox's network is fixed at start: /airgapped cannot change a session",
)
def test_airgapped_on_cuts_the_network_of_the_next_command(ragon, model, tmp_path):
    pexpect = pytest.importorskip("pexpect")
    pyte = pytest.importorskip("pyte")
    project, _, env = ragon_home(tmp_path, CONFIG)
    env["DREAMFERENCE_VLLM_HOST"] = model.url
    screen = pyte.Screen(200, 60)
    stream = pyte.ByteStream(screen)
    child = pexpect.spawn(ragon, [], cwd=str(project), env=env, dimensions=(60, 200))

    def wait_for(predicate: Callable[[], bool], what: str, timeout: float = 90) -> None:
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            with contextlib.suppress(pexpect.TIMEOUT):
                stream.feed(child.read_nonblocking(65536, timeout=0.2))
            if predicate():
                return
        pytest.fail(f"no {what}:\n" + "\n".join(line.rstrip() for line in screen.display))

    def text() -> str:
        return "\n".join(screen.display)

    def pause(seconds: float) -> None:
        end = time.monotonic() + seconds
        wait_for(lambda: time.monotonic() >= end, "pause", seconds + 5)

    def submit(line: str) -> None:
        child.send(line)
        pause(1)
        child.send("\r")

    def probe(name: str) -> str:
        script = f'urllib.request.urlopen("{model.url}/probe/{name}", timeout=5)'
        return f"{RUN} python3 -c 'import urllib.request; {script}'"

    try:
        wait_for(lambda: ">_ Ragon" in text() and "\u203a" in text(), "composer", 120)
        pause(3)
        # The control: with the level off, the same command reaches the server.
        submit(probe("before"))
        wait_for(lambda: len(model.tool_outputs()) == 1, "first command result")
        assert model.probes == ["/probe/before"], model.tool_outputs()
        pause(3)
        submit("/airgapped on")
        wait_for(lambda: "Airgapped: on for this session" in text(), "the new level")
        pause(1)
        submit(probe("after"))
        wait_for(lambda: len(model.tool_outputs()) == 2, "second command result")
        assert model.probes == ["/probe/before"], model.tool_outputs()
        assert "urlopen error" in model.tool_outputs()[1], model.tool_outputs()[1]
    finally:
        child.terminate(force=True)
