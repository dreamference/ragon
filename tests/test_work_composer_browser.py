"""The Work composer in a real browser: real `ragon web serve`, its own app-server, a local model.

Tracker #713 and #711. A signed-in user opens a thread of a project on the node and types. A `!`
command runs in their shell and shows its output, and is refused once `/airgapped` is on. Plan mode
reaches the model as Plan instructions and its plan is shown; turned off, the next turn carries the
ordinary instructions again. Only the model server is a stand-in: it answers as a planner exactly
when the last mode it was told is Plan. Gated like tests/test_accounts_page_browser.py.
"""

import json
import os
import re
import subprocess
import tempfile
from pathlib import Path

import pytest

from tests import test_stale_model_e2e as models
from tests.test_accounts_page_browser import (  # noqa: F401 - the gate and the shared helpers
    NODE,
    PASSWORD,
    PLAYWRIGHT_DIR,
    RAGON,
    pytestmark,
    stack,
)

DRIVER = Path(__file__).with_name("work_composer_driver.js")
MODEL = "stub-model"
MODE = re.compile(r"<collaboration_mode>(.*?)</collaboration_mode>", re.DOTALL)


def _mode(body: dict) -> str:
    """The mode the model was last told: "plan", "default", or "none"."""
    told = [
        found
        for item in body.get("input", [])
        if isinstance(item, dict) and item.get("role") == "developer"
        for part in item.get("content") or []
        for found in MODE.findall(part.get("text", ""))
    ]
    if not told:
        return "none"
    return "plan" if "# Plan Mode" in told[-1] else "default"


def _asked(body: dict) -> str:
    """The user's last message."""
    said = [
        part.get("text", "")
        for item in body.get("input", [])
        if isinstance(item, dict) and item.get("role") == "user"
        for part in item.get("content") or []
    ]
    return said[-1] if said else ""


def _reply(body: dict) -> str:
    if _mode(body) == "plan":
        return f"<proposed_plan>\n# Steps for {_asked(body)}\n\n1. Read it\n</proposed_plan>"
    return f"Done: {_asked(body)}"


@pytest.fixture
def model(monkeypatch):
    """The node's model server, up before the web server starts; what each turn was told."""
    turns: list[tuple[str, str]] = []

    def reply(body: dict) -> str:
        turns.append((_asked(body), _mode(body)))
        return _reply(body)

    server = models.ModelServer(MODEL, reply=reply)
    monkeypatch.setenv("DREAMFERENCE_VLLM_HOST", server.url)
    # The app-server's socket is in the runtime folder: this user's own would answer for the test.
    with tempfile.TemporaryDirectory(prefix="rg-") as runtime:
        monkeypatch.setenv("XDG_RUNTIME_DIR", runtime)
        yield {"url": server.url, "turns": turns}
    server.close()


@pytest.fixture
def project(model, stack, tmp_path, monkeypatch) -> Path:  # noqa: F811
    """A project folder on the node with one thread, made by an earlier session."""
    folder = tmp_path / "project"
    folder.mkdir()
    # Asked for the air-gap level, the page's server runs the installed `ragon`; none reads as on.
    installed = tmp_path / "home" / ".local" / "share" / "dreamference" / "ragon" / "bin" / "ragon"
    installed.parent.mkdir(parents=True)
    installed.symlink_to(RAGON)
    monkeypatch.setattr(models, "RAGON_BIN", RAGON)
    agent = models.AppServer(tmp_path / "home", folder, model["url"])
    try:
        thread = agent.request("thread/start", {"cwd": str(folder)})["thread"]["id"]
        assert agent.turn(thread)["status"] == "completed"
    finally:
        agent.close()
    model["turns"].clear()
    return folder


def _drive(stack, case: str) -> dict:  # noqa: F811
    env = dict(
        os.environ,
        BASE=stack["base"],
        USER="alice",
        PASSWORD=PASSWORD,
        CASE=case,
        NODE_PATH=str(Path(PLAYWRIGHT_DIR) / "node_modules"),
    )
    done = subprocess.run([NODE, str(DRIVER)], env=env, capture_output=True, text=True, timeout=240)
    assert done.returncode == 0, done.stderr[-1500:]
    seen = json.loads(done.stdout.strip().splitlines()[-1])
    assert "error" not in seen, json.dumps(seen, indent=1)
    return seen


def test_a_shell_command_runs_on_the_node_and_is_refused_when_airgapped(
    project,
    stack,  # noqa: F811
    tmp_path,
) -> None:
    (project / "fixture-713.txt").write_text("the words of fixture 713\n")
    assert "the words of fixture 713" in _drive(stack, "shell")["output"]
    # The user takes the network away on their node, as docs/index.md says.
    env = dict(os.environ, HOME=str(tmp_path / "home"))
    subprocess.run([RAGON, "airgapped", "default", "on"], env=env, check=True, timeout=60)
    seen = _drive(stack, "shell-airgapped")
    assert "airgapped is on" in seen["refusal"]
    # The refused command never ran, and the user keeps what they typed.
    assert seen["kept"] == "!touch ran-while-airgapped"
    assert not (project / "ran-while-airgapped").exists()


def test_plan_mode_reaches_the_model_and_ends_when_turned_off(project, model, stack) -> None:  # noqa: F811
    seen = _drive(stack, "plan")
    told = [turn for turn in model["turns"] if turn[0].startswith("task")]
    assert told == [("task one", "plan"), ("task two", "plan"), ("task three", "default")]
    assert "Steps for task one" in seen["plan"]
    assert "Steps for task two" in seen["planAfterReload"]
    assert seen["shownAfterReload"] == "true"
    assert "Done: task three" in seen["ordinary"]
    assert seen["plans"] == 2
