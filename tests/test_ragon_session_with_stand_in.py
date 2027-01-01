"""The built `ragon` against a scripted loopback model: what a session really does.

Set RAGON_STAND_IN_BIN to a built `ragon` to run these; they need no model server, GPU or network.
"""

from __future__ import annotations

import contextlib
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from collections.abc import Callable, Iterator
from pathlib import Path

import pytest
from ragon_stand_in import JS, RUN, StandInModel, ragon_home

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


def test_a_start_through_a_link_uses_the_helper_beside_the_real_program(ragon, model, tmp_path):
    installed, links = (tmp_path / "installed").resolve(), tmp_path / "links"
    installed.mkdir()
    links.mkdir()
    shutil.copy2(ragon, installed / "ragon")
    (links / "ragon").symlink_to(installed / "ragon")
    # The helper notes the path it was started by, then does its work.
    helper, started = installed / "codex-code-mode-host", tmp_path / "started"
    real = Path(ragon).with_name(helper.name)
    assert real.is_file(), f"no helper beside {ragon}"
    helper.write_text(
        f'#!/bin/sh\necho "$0" >> "{started}"\nexec "{real}" "$@"\n', encoding="utf-8"
    )
    helper.chmod(0o755)
    project, _, env = ragon_home(tmp_path, CONFIG + "[features]\ncode_mode_host = true\n")
    env.update(DREAMFERENCE_VLLM_HOST=model.url)
    done = subprocess.run(
        [str(links / "ragon"), "exec", "--skip-git-repo-check", f"{JS} text(6 * 7 + ' from it')"],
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
    assert "42 from it" in given, given[:2000]
    assert set(started.read_text(encoding="utf-8").splitlines()) == {str(helper)}


class Terminal:
    """The built `ragon` on a pseudo terminal, its screen drawn by pyte, typed into as its user does."""

    def __init__(self, ragon: str, folder: Path, env: dict[str, str], *args: str) -> None:
        pyte = pytest.importorskip("pyte")
        self._screen = pyte.Screen(200, 60)
        self._stream = pyte.ByteStream(self._screen)
        self.child, self.timeout_error, self.eof_error = self._spawn(ragon, folder, env, args)

    @staticmethod
    def _spawn(ragon, folder, env, args):
        pexpect = pytest.importorskip("pexpect")
        child = pexpect.spawn(ragon, list(args), cwd=str(folder), env=env, dimensions=(60, 200))
        return child, pexpect.TIMEOUT, pexpect.EOF

    def text(self) -> str:
        return "\n".join(line.rstrip() for line in self._screen.display)

    def wait_for(self, predicate: Callable[[], bool], what: str, timeout: float = 90) -> None:
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            try:
                self._stream.feed(self.child.read_nonblocking(65536, timeout=0.2))
            except self.timeout_error:
                pass
            except self.eof_error:
                pytest.fail(f"ragon ended before {what}:\n{self.text()}")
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


class Session(Terminal):
    """The built terminal session with a scripted model."""

    def __init__(
        self, ragon: str, model: StandInModel, root: Path, *args: str, config: str = CONFIG
    ) -> None:
        project, _, env = ragon_home(root, config)
        # The home and the seals are where no sandboxed command can write, so `off` is trusted.
        for folder in ("tmp", "run"):
            (root / folder).mkdir(mode=0o700, exist_ok=True)
        env.update(
            DREAMFERENCE_VLLM_HOST=model.url,
            TMPDIR=str(root / "tmp"),
            XDG_RUNTIME_DIR=str(root / "run"),
        )
        self.model = model
        self.user_config = root / "home" / ".config" / "dreamference" / "config.toml"
        super().__init__(ragon, project, env, *args)

    def command(self, name: str) -> str:
        """Has the agent run one command that asks the stand-in for `/probe/<name>`."""
        count = len(self.model.tool_outputs())
        script = f'urllib.request.urlopen("{self.model.url}/probe/{name}", timeout=5)'
        self.submit(f"{RUN} python3 -c 'import urllib.request; {script}'")
        self.wait_for(lambda: len(self.model.tool_outputs()) == count + 1, f"result of {name}")
        self.pause(3)
        return self.model.tool_outputs()[-1]


@contextlib.contextmanager
def started_session(
    ragon: str,
    model: StandInModel,
    *args: str,
    root: Path | None = None,
    config: str = CONFIG,
) -> Iterator[Session]:
    # Not under /tmp, which a sandboxed command can write.
    with contextlib.ExitStack() as stack:
        if root is None:
            root = Path(
                stack.enter_context(
                    tempfile.TemporaryDirectory(prefix="ragon-session-", dir="/var/tmp")
                )
            )
        started = Session(ragon, model, root, *args, config=config)
        stack.callback(started.child.terminate, force=True)
        started.wait_for(
            lambda: ">_ Ragon" in started.text() and "\u203a" in started.text(), "composer", 120
        )
        started.pause(3)
        # The trust question shows both marks too, and would take what a test types.
        assert "Trust this folder?" not in started.text(), started.text()
        yield started


@pytest.fixture
def session(ragon, model) -> Iterator[Session]:
    with started_session(ragon, model) as started:
        yield started


def startup_warnings(session: Session) -> str:
    if "warning" in session.text().lower():
        session.child.send("\x1bOQ")  # F2 opens the startup warnings.
        session.pause(1)
    return session.text()


def test_plain_interactive_start_has_no_cli_override_warning(session):
    warnings = startup_warnings(session)
    assert "command-line configuration overrides" not in warnings, warnings


REMOTE_SESSIONS = CONFIG + "\n[features]\nremote_sessions = true\ndaemon_auto_start = true\n"


@pytest.mark.parametrize(
    ("args", "config", "warns"),
    [
        pytest.param(("resume", "--last"), CONFIG, False, id="resume"),
        pytest.param(("fork", "--last"), CONFIG, False, id="fork"),
        pytest.param(
            ("resume", "--last", "-c", "model_reasoning_effort=low"),
            REMOTE_SESSIONS,
            True,
            id="resume-with-user-config",
        ),
    ],
)
def test_reopening_a_saved_session_reports_only_user_cli_overrides(
    ragon, model, args, config, warns
):
    with tempfile.TemporaryDirectory(prefix="ragon-session-", dir="/var/tmp") as raw:
        root = Path(raw)
        with started_session(ragon, model, root=root) as started:
            started.submit("Save this thread")
            started.shows("done")
        with started_session(ragon, model, *args, root=root, config=config) as reopened:
            warnings = startup_warnings(reopened)
            assert ("command-line configuration overrides" in warnings) == warns, warnings


@pytest.mark.parametrize("user_override", [False, True], ids=["compat", "compat-with-user-config"])
def test_remote_sessions_reports_only_user_cli_overrides_in_compat_mode(
    ragon, model, user_override
):
    args = ("-c", "model_reasoning_effort=low") if user_override else ()
    with tempfile.TemporaryDirectory(prefix="ragon-session-", dir="/var/tmp") as raw:
        root = Path(raw)
        saved = root / "home" / ".config" / "dreamference" / "config.toml"
        saved.parent.mkdir(parents=True)
        saved.write_text('ragon_compat = "claude"\n', encoding="utf-8")
        with started_session(ragon, model, *args, root=root, config=REMOTE_SESSIONS) as started:
            warnings = startup_warnings(started)
            assert ("command-line configuration overrides" in warnings) == user_override, warnings


def test_remote_sessions_does_not_blame_cli_overrides_when_the_daemon_environment_differs(
    ragon, model
):
    with (
        tempfile.TemporaryDirectory(prefix="ragon-", dir="/var/tmp") as raw,
        socket.socket(socket.AF_UNIX) as control,
    ):
        root = Path(raw).resolve()
        socket_path = root / "home" / ".ragon" / "app-server-control" / "app-server-control.sock"
        socket_path.parent.mkdir(parents=True)
        # A listening control socket with no matching environment record.
        control.bind(str(socket_path))
        control.listen()
        with started_session(ragon, model, root=root, config=REMOTE_SESSIONS) as started:
            warnings = startup_warnings(started)
            assert "command-line configuration overrides" not in warnings, warnings


def test_the_help_of_the_compat_mode_names_the_commands_it_answers(ragon, model):
    names = [
        "memory",
        "config",
        "doctor",
        "help",
        "rewind",
        "checkpoint",
        "undo",
        "add-dir",
        "effort",
        "reload-skills",
    ]
    with started_session(ragon, model, "--compat", "claude") as started:
        started.submit("/help")
        started.shows("lists what the mode reads and what differs")
        # Without its spaces: the terminal wraps the line within a name.
        shown = "".join(started.text().split())
        missing = [name for name in names if f"/{name}" not in shown]
        assert not missing, f"{missing} not in:\n{started.text()}"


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


def test_a_worktree_sessions_edit_reaches_the_checkout_only_with_apply(ragon, model):
    """`/worktree on`, a new session, one edit there, then `/worktree apply`."""

    def git(*args: str) -> str:
        who = ("-c", "user.name=t", "-c", "user.email=t@example.com")
        return subprocess.run(
            ["git", *who, *args], cwd=project, check=True, capture_output=True, text=True
        ).stdout

    with tempfile.TemporaryDirectory(prefix="ragon-worktree-", dir="/var/tmp") as made:
        root = Path(made).resolve()
        project, codex_home, _ = ragon_home(root)
        notes = project / "notes.txt"
        notes.write_text("first\n", encoding="utf-8")
        git("init", "-q", "-b", "main")
        git("add", "-A")
        git("commit", "-qm", "start")
        with started_session(ragon, model, root=root) as session:
            session.submit("/worktree on")
            session.shows("Worktree mode on")
        # The next session starts from the settings this one saved; the helper adds the trust again.
        saved = (codex_home / "config.toml").read_text(encoding="utf-8")
        trust = f'\n[projects."{project}"]\ntrust_level = "trusted"\n'
        assert trust in saved, saved
        with started_session(
            ragon, model, root=root, config=saved.replace(trust, "\n")
        ) as session:
            session.submit(f"{RUN} pwd; echo second >> notes.txt")
            session.wait_for(lambda: len(model.tool_outputs()) == 1, "result of the edit")
            session.pause(3)
            [told] = model.tool_outputs()
            assert str(codex_home) in told, told  # the folder the command ran in
            assert notes.read_text(encoding="utf-8") == "first\n"
            assert git("status", "--porcelain") == ""
            session.submit("/worktree apply")
            session.shows("as uncommitted changes")
            assert notes.read_text(encoding="utf-8") == "first\nsecond\n"
            assert git("status", "--porcelain") == " M notes.txt\n"
