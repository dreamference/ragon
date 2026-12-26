"""Every `ragon` TUI slash command, driven through a real terminal, and the subcommands Ragon changes.

The terminal runs against the running model server.

The slash-command tests are live. They skip unless the model server answers at the configured vLLM
URL and `ragon` has been built (`ragon-admin codex build`), so the ordinary suite stays offline.
The subcommand tests need only the built binary, since the launcher answers them before it looks
for a server; those that check text the source defines skip a binary older than the source.
With the server up, run the file on its own; the tests that make the model work take
minutes:

    .venv/bin/python -m pytest tests/test_ragon_slash_commands.py -v

Each command runs in a fresh session: `ragon` on a pseudo-terminal, rendered by pyte, in a
throwaway git repository with a throwaway CODEX_HOME, so nothing touches the user's own sessions
or config. The list of commands is read from the pinned Codex source, and every one of them must
appear in CASES below. A command added by a submodule bump therefore fails here until someone
decides how to drive it.

Nothing here confirms an action with outside effects: pop-ups are closed with Esc, and neither
`ragon update` (which would replace the installed binaries) nor `ragon app` (which opens a
desktop window) is run.
"""

import contextlib
import functools
import json
import os
import re
import subprocess
import time
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path

import pytest
import requests

try:
    import pexpect
    import pyte
except ImportError:  # the subcommand tests do not need a terminal
    pexpect = pyte = None

from test_stale_model_e2e import ModelServer

from dreamference.config import DreamferenceConfig
from dreamference.runner.codex_branded_builder import (
    CODEX_SUBMODULE_DIR,
    CodexBrandedBuilder,
)
from tests.built_ragon import other_build

ROWS, COLS = 60, 200
SLASH_SOURCE = Path(CODEX_SUBMODULE_DIR) / "codex-rs" / "tui" / "src" / "slash_command.rs"
# RAGON_BIN points the tests at another build, e.g. one not yet installed.
RAGON = os.environ.get("RAGON_BIN") or CodexBrandedBuilder.executable_path()
VLLM_HOST = (os.environ.get("DREAMFERENCE_VLLM_HOST") or DreamferenceConfig().vllm_host).rstrip("/")

# Text that means something broke, whatever the command was.
FAILURE_MARKERS = (
    "panicked",
    "Unrecognized command",
    "stream disconnected",
    "Connection failed",
    "unexpected status",
    "Error loading configuration",
    # A command that refuses to run ("'/side' is unavailable until the current conversation has
    # started") did nothing, whatever else is on screen.
    "is unavailable until",
)
# Shown only while a turn is running.
BUSY_MARKER = "esc to interrupt"
# The prompt used wherever a command needs a conversation to act on.
PING = "Reply with exactly one word: pong"


def _gate_closed() -> bool:
    """Whether the model gate in front of the server is refusing requests (a benchmark owns the model.

    SWE_BENCH spec §18). The gate still answers `/v1/models`, so without this check the live tests start and
    then wait, five minutes per command, for turns the gate refuses.
    """
    try:
        response = requests.get(f"{VLLM_HOST}/ragon-gate", timeout=3)
        return response.ok and response.json().get("state") == "closed"
    except (requests.RequestException, ValueError, AttributeError):
        return False


def _served_model() -> str | None:
    try:
        response = requests.get(f"{VLLM_HOST}/v1/models", timeout=3)
        served = response.json()["data"][0]["id"] if response.ok else None
    except (requests.RequestException, ValueError, KeyError, IndexError):
        return None
    return None if served and _gate_closed() else served


_SERVED: list[str | None] = []


def served_model() -> str | None:
    """Probes the model service once, on first use, never at import or collection."""
    if not _SERVED:
        _SERVED.append(_served_model())
    return _SERVED[0]

# Every test here runs the built `ragon` (and the live ones its model server): the one module that
# opts out of the suite's offline rule (tests/conftest.py, `installed_binary`).
pytestmark = pytest.mark.installed_binary
needs_source = pytest.mark.skipif(
    not SLASH_SOURCE.is_file(), reason="codex submodule not checked out"
)
ANOTHER_BUILD = other_build(RAGON)
needs_ragon = pytest.mark.skipif(
    ANOTHER_BUILD is not None or not os.access(RAGON, os.X_OK),
    reason=ANOTHER_BUILD or f"{RAGON} is not built; run `ragon-admin codex build`",
)
def needs_server(test: Callable) -> Callable:
    """Skips the test at run time unless a model server answers (no request at collection)."""

    @functools.wraps(test)
    def run(*args: object, **kwargs: object) -> object:
        if served_model() is None:
            pytest.skip(
                f"no model server answering at {VLLM_HOST}/v1/models, or the model gate is closed for a benchmark"
            )
        return test(*args, **kwargs)

    return run


needs_terminal = pytest.mark.skipif(pexpect is None, reason="pexpect and pyte are not installed")


def live(test: Callable) -> Callable:
    """Marks a test that drives `ragon` on a terminal against the running model server."""
    for mark in (needs_source, needs_ragon, needs_server, needs_terminal):
        test = mark(test)
    return test


def slash_commands() -> dict[str, str]:
    """Reads the slash commands from the pinned source, as the TUI names them.

    Returns:
        Dict[str, str]: Command name -> enum variant, in the order the popup lists them.
    """
    if not SLASH_SOURCE.is_file():
        return {}
    body = (
        SLASH_SOURCE.read_text(encoding="utf-8")
        .split("pub enum SlashCommand {", 1)[1]
        .split("\n}", 1)[0]
    )
    commands: dict[str, str] = {}
    pending: str | None = None
    for line in body.splitlines():
        line = line.strip()
        attr = re.match(
            r'#\[strum\((?:to_string = "([^"]+)")?(?:, )?(?:serialize = "([^"]+)")?\)\]', line
        )
        if attr:
            pending = attr.group(1) or attr.group(2)
            continue
        variant = re.match(r"([A-Z]\w*),$", line)
        if variant:
            name = pending or re.sub(r"(?<!^)(?=[A-Z])", "-", variant.group(1)).lower()
            commands[name] = variant.group(1)
            pending = None
    return commands


@dataclass(frozen=True)
class Case:
    """How to drive one command and what it must produce.

    Attributes:
        mode: "popup" (opens a view, dismissed with Esc), "inline" (prints into the transcript),
            "turn" (makes the model work), "exit" (ends the session), "absent" (hidden by a Ragon
            patch or not offered on this platform/build, so the TUI must say it is unrecognised)
            or "skip".
        args: Inline arguments typed after the command.
        expect: Text the screen must show afterwards; SERVED_MODEL and WORKSPACE are substituted.
        history: Hold one exchange with the model first, for commands that act on a conversation.
        keys: Keystrokes sent after the command, e.g. to choose an entry in the popup it opens.
        check: A further assertion on (session, workspace) once the command has finished.
        reason: Why a command is skipped or absent.
    """

    mode: str
    args: str = ""
    expect: tuple[str, ...] = ()
    history: bool = False
    keys: str = ""
    check: Callable[["Session", Path], None] | None = None
    reason: str = ""


def _agents_md_written(session: "Session", workspace: Path) -> None:
    # The local model sometimes ends /init's turn on "I'll create a concise AGENTS.md..." without
    # the tool call (seen twice in the TUI; 6 of 6 `ragon exec` runs of the same
    # prompt wrote it, with or without an extra "act, don't announce" instruction). A user would say
    # "go ahead", so the test does too, once; it fails only if the file still does not appear.
    if not (workspace / "AGENTS.md").is_file():
        session.command("Go ahead and write AGENTS.md now.")
        session.wait_idle(timeout=300)
    assert (workspace / "AGENTS.md").is_file(), (
        f"/init finished without writing AGENTS.md:\n{session.text()}"
    )


def _cd_moved(session: "Session", workspace: Path) -> None:
    session.command("/pwd")
    assert str(workspace / "sub") in session.text()


CASES: dict[str, Case] = {
    "model": Case("popup", expect=("SERVED_MODEL",)),
    "ide": Case("inline"),
    "permissions": Case("popup"),
    "keymap": Case("popup"),
    "vim": Case("inline"),
    "setup-default-sandbox": Case(
        "absent", reason="sets up the elevated sandbox, a Windows feature"
    ),
    "experimental": Case("popup"),
    # SlashCommand::AutoReview: retries an approval review, which defaults to OpenAI's
    # codex-auto-review model.
    "approve": Case(
        "absent", reason="hidden by patch 0012: auto-review defaults to an OpenAI model"
    ),
    "memories": Case("popup"),
    "skills": Case("popup"),
    "import": Case(
        "absent",
        reason="hidden by patch 0012: its plugin step can add a marketplace hosted on GitHub",
    ),
    "hooks": Case("popup"),
    # Opens a picker of what to review; the first entry is the uncommitted changes in a.txt.
    "review": Case("turn", keys="\r"),
    "rename": Case("inline", args="slash-command test", history=True),
    "new": Case("inline", history=True),
    "archive": Case("popup", history=True),
    "delete": Case("popup", history=True),
    "resume": Case("popup", history=True),
    "fork": Case("inline", history=True),
    "worktree": Case("popup"),
    "app": Case("absent", reason="opens the desktop app, compiled only for macOS and Windows"),
    "init": Case("turn", check=_agents_md_written),
    "compact": Case("turn", history=True),
    "recap": Case("turn", history=True),
    "plan": Case("inline", expect=("Plan",)),
    "voice": Case("absent", reason="hidden by patch 0010: voice uses OpenAI's realtime API"),
    "goal": Case("inline", args="Keep every answer to one word"),
    "agents": Case("popup"),
    "side": Case(
        "turn", args="What is two plus two? Answer with digits only.", expect=("4",), history=True
    ),
    # An alias of /side, which is unavailable until the conversation has started.
    "btw": Case(
        "turn",
        args="What is three plus three? Answer with digits only.",
        expect=("6",),
        history=True,
    ),
    "copy": Case("inline", history=True),
    "export": Case("inline", history=True),
    "raw": Case("inline"),
    "tui": Case("popup"),
    "diff": Case("inline", expect=("a.txt",)),
    "mention": Case("popup"),
    "status": Case("inline", expect=("Ragon", "SERVED_MODEL", "openai-custom")),
    "daemon": Case("popup"),
    "warnings": Case("popup"),
    "cd": Case("inline", args="sub", check=_cd_moved),
    "pwd": Case("inline", expect=("WORKSPACE",)),
    # Patch 0011: token statistics for the session instead of ChatGPT plan limits.
    "usage": Case("inline", history=True, expect=("Token usage this session", "Total")),
    "debug-config": Case("inline"),
    "title": Case("popup"),
    "statusline": Case("popup"),
    "theme": Case("popup"),
    "pets": Case("absent", reason="hidden by patch 0010: pet art is downloaded from OpenAI's CDN"),
    "mcp": Case("inline", expect=("MCP",)),
    # Listed in the popup on a node with Ragon's apps; the test's throwaway HOME is no node.
    "apps": Case(
        "absent",
        reason="Ragon offers apps only on a node (APPS §3), and the test's HOME is none",
    ),
    "plugins": Case("popup"),
    "logout": Case("exit"),
    "quit": Case("exit"),
    "exit": Case("exit"),
    "feedback": Case("absent", reason="removed by patch 0009: it uploads session logs to OpenAI"),
    "rollout": Case("absent", reason="debug builds only"),
    "ps": Case("inline"),
    "stop": Case("inline"),
    "clear": Case("inline", history=True),
    "test-approval": Case("absent", reason="debug builds only"),
    "subagents": Case("popup"),
    "debug-m-drop": Case(
        "skip", reason='described upstream as "DO NOT USE": drops the memory store'
    ),
    "debug-m-update": Case("skip", reason='described upstream as "DO NOT USE"'),
}

# Commands the patch series adds. The pinned source does not list them, so until recently no
# live test typed them: each was checked once by hand in tmux when it was built. All of them answer
# from the launcher without a model turn; `/night` reads the throwaway CODEX_HOME's empty queue,
# `/adapter` alone reads the catalog, and `/node` alone prints its help (with a subcommand it
# suspends the TUI, which pyte cannot follow).
RAGON_CASES: dict[str, Case] = {
    "night": Case("inline", expect=("No Night Shift tasks for this repository",)),
    "airgapped": Case("inline", expect=("Airgapped:", "← in force")),
    "node": Case("inline", expect=("/node: manage Ragon nodes", "/node provision")),
    # Alone it lists the base and the installed adapters from the catalog the launcher wrote.
    "adapter": Case("inline", expect=("Base model:",)),
    # The account commands (patch 0039) act on a signed-in session on the primary; ragon-rs/tests/auth_slash.rs
    # covers their dispatch, the launcher's own tests their answers.
    **{
        name: Case("skip", reason="needs a signed-in account on the node's primary")
        for name in ("whoami", "password", "apikey", "sessions", "users", "delete-account")
    },
}
CASES.update(RAGON_CASES)


def patched_slash_commands() -> dict[str, str]:
    """Reads the slash commands the patch series adds to the `SlashCommand` enum.

    Returns:
        Dict[str, str]: Command name -> the patch that adds its variant.
    """
    from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

    added: dict[str, str] = {}
    for patch in CodexBrandedBuilder.patches():
        in_enum_file = False
        for line in Path(patch).read_text(encoding="utf-8").splitlines():
            if line.startswith("diff --git"):
                in_enum_file = line.endswith("tui/src/slash_command.rs")
            variant = re.match(r"\+    ([A-Z]\w*),$", line)
            if in_enum_file and variant:
                added[re.sub(r"(?<!^)(?=[A-Z])", "-", variant.group(1)).lower()] = Path(patch).name
    return added


class Session:
    """One `ragon` process on a pseudo-terminal, with its screen rendered by pyte."""

    def __init__(self, workspace: Path, codex_home: Path, args: list[str]):
        self.screen = pyte.Screen(COLS, ROWS)
        self.stream = pyte.ByteStream(self.screen)
        env = dict(
            os.environ,
            CODEX_HOME=str(codex_home),
            TERM="xterm-256color",
            DREAMFERENCE_VLLM_HOST=VLLM_HOST,
        )
        self.child = pexpect.spawn(
            RAGON, args, cwd=str(workspace), env=env, dimensions=(ROWS, COLS)
        )

    def pump(self, seconds: float) -> bool:
        """Renders output for `seconds`; False once the process has exited."""
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            try:
                self.stream.feed(self.child.read_nonblocking(65536, timeout=0.2))
            except pexpect.TIMEOUT:
                continue
            except pexpect.EOF:
                return False
        return True

    def text(self) -> str:
        return "\n".join(line.rstrip() for line in self.screen.display)

    def wait_for(self, predicate: Callable[[str], bool], timeout: float) -> bool:
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            alive = self.pump(0.5)
            if predicate(self.text()):
                return True
            if not alive:
                return False
        return False

    def wait_ready(self) -> None:
        # The launcher may first wait for the server, and a cold compile of the prompt takes time.
        ready = self.wait_for(lambda text: ">_ Ragon" in text and "\u203a" in text, timeout=120)
        assert ready, f"ragon never reached its composer:\n{self.text()}"
        assert "Sign in with ChatGPT" not in self.text()
        # Which commands are offered depends on feature flags that load just after the composer
        # appears; typing sooner races them.
        self.pump(3.0)

    def command(self, line: str) -> None:
        """Types a line, lets the command popup settle, and submits it."""
        self.child.send(line)
        self.pump(1.0)
        self.child.send("\r")
        self.pump(2.0)

    def wait_idle(
        self, timeout: float, settle: float = 3.0, started: Callable[[str], bool] | None = None
    ) -> None:
        """Waits until a model turn has started and finished.

        The busy marker also disappears for a moment between one tool call and the next, so a
        single check that it is gone ended /init's turn early; the test then found no AGENTS.md
        and its Ctrl-C cleanup interrupted the model. The turn counts as finished only once the
        marker has stayed away for `settle` seconds.

        `started` also accepts a turn whose result is already on screen: a fast model can finish
        a short turn between two screen reads, the marker is never seen, and waiting 30 s for it
        added about six minutes to the suite on Qwen3.8.
        """
        # The marker is drawn by the client when the turn begins, not when the model answers, so
        # not seeing it within a few seconds means the turn already ended, not that it is late.
        self.wait_for(
            lambda text: BUSY_MARKER in text or (started is not None and started(text)), timeout=8
        )
        end = time.monotonic() + timeout
        quiet_since: float | None = None
        while time.monotonic() < end:
            alive = self.pump(0.5)
            if BUSY_MARKER in self.text():
                quiet_since = None
            elif quiet_since is None:
                quiet_since = time.monotonic()
            elif time.monotonic() - quiet_since >= settle:
                return
            if not alive:
                return
        raise AssertionError(f"the turn did not finish within {timeout}s:\n{self.text()}")

    def converse(self) -> None:
        """Holds one exchange with the model, so conversation-level commands have something to act on."""
        self.command(PING)
        # The prompt itself, echoed on screen, contains "pong" once; the answer is a second one.
        answered = lambda text: text.lower().count("pong") >= 2  # noqa: E731
        self.wait_idle(timeout=300, started=answered)
        assert answered(self.text()), f"the model did not answer:\n{self.text()}"

    def close(self) -> None:
        if self.child.isalive():
            # macOS: a child that has just exited still reports alive and its terminal refuses the
            # write (EIO); there is nothing left to interrupt.
            with contextlib.suppress(OSError):
                self.child.sendcontrol("c")
                self.pump(0.5)
                self.child.sendcontrol("c")
                self.pump(1.0)
        self.child.terminate(force=True)


@pytest.fixture
def workspace(tmp_path: Path) -> Path:
    """A git repository with one uncommitted change, so /diff and /review have something to show."""
    repo = tmp_path / "ws"
    (repo / "sub").mkdir(parents=True)
    (repo / "a.txt").write_text("a\n", encoding="utf-8")
    (repo / "sub" / "b.txt").write_text("b\n", encoding="utf-8")
    git = ["git", "-c", "user.name=ragon-test", "-c", "user.email=ragon@test"]
    subprocess.run([*git, "init", "-q"], cwd=repo, check=True)
    subprocess.run([*git, "add", "."], cwd=repo, check=True)
    subprocess.run([*git, "commit", "-qm", "init"], cwd=repo, check=True)
    (repo / "a.txt").write_text("a\nchanged\n", encoding="utf-8")
    return repo


@pytest.fixture
def codex_home(tmp_path: Path, workspace: Path) -> Path:
    """A CODEX_HOME that already trusts the workspace and names the local provider.

    Both are pre-seeded so every test reaches the composer. A seeded `auth.json` (an API key entry,
    never sent anywhere by these tests) is the account: without it a node that keeps accounts shows
    its sign-in screen (patch 0038) instead of the composer, so the result would depend on the
    machine running the suite. test_a_fresh_home_opens_on_the_composer checks the launcher's own
    handling of a home with nothing seeded.
    """
    home = tmp_path / "codex-home"
    home.mkdir()
    # A node that enforces keys answers a model turn only for a real one: RAGON_API_KEY (or
    # OPENAI_API_KEY) from the environment is seeded when set, else a placeholder that reaches the
    # composer but not an authenticated model.
    key = (
        os.environ.get("RAGON_API_KEY")
        or os.environ.get("OPENAI_API_KEY")
        or "sk-test-seeded-account"
    )
    (home / "auth.json").write_text(json.dumps({"OPENAI_API_KEY": key}) + "\n")
    (home / "config.toml").write_text(
        f'model_provider = "openai-custom"\n\n[projects."{workspace}"]\ntrust_level = "trusted"\n',
        encoding="utf-8",
    )
    return home


def _run(name: str, case: Case, workspace: Path, codex_home: Path) -> None:
    # `-a never`: an approval prompt in the middle of a model turn would stall the test.
    session = Session(workspace, codex_home, ["-a", "never", "-s", "workspace-write"])
    try:
        session.wait_ready()
        if case.history:
            session.converse()
        if case.mode == "absent":
            # With a trailing space the completion popup closes and the name is sent as typed;
            # otherwise Enter picks the closest command offered (`/app` would run `/approve`).
            session.command(f"/{name} ")
        else:
            session.command(f"/{name} {case.args}".rstrip())
        if case.keys:
            session.child.send(case.keys)
            session.pump(2.0)

        if case.mode == "exit":
            ended = session.wait_for(lambda text: False, timeout=10) or not session.child.isalive()
            assert ended, f"/{name} did not end the session:\n{session.text()}"
            return
        if case.mode == "absent":
            assert "Unrecognized command" in session.text(), (
                f"/{name} is offered, but should not be here ({case.reason})"
            )
            return
        if case.mode == "turn":
            session.wait_idle(timeout=600)

        screen = session.text()
        assert session.child.isalive(), f"ragon exited after /{name}:\n{screen}"
        for marker in FAILURE_MARKERS:
            assert marker not in screen, f"/{name} produced {marker!r}:\n{screen}"
        for wanted in case.expect:
            wanted = wanted.replace("SERVED_MODEL", served_model() or "").replace(
                "WORKSPACE", str(workspace)
            )
            assert wanted in screen, f"/{name} did not show {wanted!r}:\n{screen}"
        if case.mode == "popup":
            session.child.send("\x1b")
            assert session.pump(1.0), f"ragon exited when /{name} was dismissed"
        if case.check:
            case.check(session, workspace)
    finally:
        session.close()


@needs_source
def test_every_slash_command_has_a_case():
    commands = slash_commands()
    assert commands, "could not read any slash commands from the Codex source"
    missing = sorted(set(commands) - set(CASES))
    stale = sorted(set(CASES) - set(commands) - set(RAGON_CASES))
    assert not missing, f"new slash commands with no test case: {missing}"
    assert not stale, f"test cases for commands that no longer exist: {stale}"


def test_every_command_a_patch_adds_has_a_case():
    # The other half of the check above: a command added by a patch is invisible to the pinned
    # source, which is how /night and /airgapped went without a live test.
    added = patched_slash_commands()
    assert added, "no patch adds a slash command any more; RAGON_CASES should be empty then"
    missing = {name: patch for name, patch in added.items() if name not in RAGON_CASES}
    stale = sorted(set(RAGON_CASES) - set(added))
    assert not missing, f"slash commands added by a patch with no live test case: {missing}"
    assert not stale, f"live test cases for commands no patch adds: {stale}"


@live
@pytest.mark.parametrize("name", list(CASES))
def test_slash_command(name: str, workspace: Path, codex_home: Path):
    case = CASES[name]
    if case.mode == "skip":
        pytest.skip(case.reason)
    _run(name, case, workspace, codex_home)


@live
def test_a_fresh_home_opens_on_the_composer(tmp_path: Path, workspace: Path):
    # No pre-seeded provider: whatever the launcher writes must be enough to skip the ChatGPT
    # sign-in screen, which is what a new user of `ragon` would otherwise land on.
    home = tmp_path / "fresh-home"
    home.mkdir()
    (home / "config.toml").write_text(
        f'[projects."{workspace}"]\ntrust_level = "trusted"\n', encoding="utf-8"
    )
    session = Session(workspace, home, [])
    try:
        reached = session.wait_for(
            lambda text: (
                ("\u203a" in text and ">_ Ragon" in text) or "Sign in with ChatGPT" in text
            ),
            120,
        )
        assert reached, f"ragon showed neither its composer nor a sign-in screen:\n{session.text()}"
        # The first screen to match is not the answer: onboarding can replace the composer a moment
        # later, and a check at that instant passed while a new user still landed on the sign-in.
        session.pump(5.0)
        screen = session.text()
        assert "Sign in with ChatGPT" not in screen, (
            f"a fresh CODEX_HOME lands on the ChatGPT sign-in screen:\n{screen}"
        )
        assert ">_ Ragon" in screen and "\u203a" in screen, (
            f"ragon is not on its composer:\n{screen}"
        )
    finally:
        session.close()


# Command-line subcommands. The launcher answers these before it looks for a model server, so they
# need only the built binary.

# `ragon cloud` is shown and answered by the primary (spec 7.5, patch 0006 removed); the launcher
# refuses no subcommand now (REMOVED_COMMANDS is empty).
SHOWN_SUBCOMMANDS = ("cloud", "remote-control")  # remote-control: spec 7.4, patch 0007 re-pointed


def _ragon(tmp_path: Path, *args: str) -> subprocess.CompletedProcess:
    home = tmp_path / "codex-home"
    home.mkdir(exist_ok=True)
    env = dict(os.environ, CODEX_HOME=str(home), DREAMFERENCE_VLLM_HOST="http://127.0.0.1:9")
    return subprocess.run(
        [RAGON, *args],
        cwd=tmp_path,
        env=env,
        capture_output=True,
        text=True,
        timeout=30,
        stdin=subprocess.DEVNULL,
    )


# What the `ragon` binary's own text is made from.
BINARY_INPUTS = ("ragon-rs", "codex-patches", "codex")
REPO = Path(__file__).resolve().parents[1]


def _older_than_source(version: str, repo: Path = REPO) -> bool:
    """Whether a binary reporting `version` predates the source in `repo`.

    The source between two releases carries no version number of its own, so the binary's release
    tag stands for its version: it is older when that tag is behind HEAD and BINARY_INPUTS changed
    since. A version with no tag, or one that matches the source, is not older.
    """

    def git(*args: str) -> int:
        return subprocess.run(["git", "-C", str(repo), *args], capture_output=True).returncode

    tag = f"refs/tags/v{version}"
    if git("merge-base", "--is-ancestor", tag, "HEAD") != 0:
        return False
    return git("diff", "--quiet", tag, "--", *BINARY_INPUTS) == 1


@pytest.fixture
def binary_of_this_source(tmp_path: Path) -> None:
    """Skips a test of the source's text when the installed `ragon` predates that source.

    RAGON_BIN names a build of this source, and a current build stamp proves the installed one is.
    """
    if os.environ.get("RAGON_BIN") or CodexBrandedBuilder.is_current():
        return
    version = _ragon(tmp_path, "--version").stdout.removeprefix("ragon ").strip()
    if _older_than_source(version):
        pytest.skip(
            f"{RAGON} is {version}, older than this source; set RAGON_BIN to a build of this source"
        )


@needs_ragon
def test_version_names_ragon(tmp_path: Path):
    result = _ragon(tmp_path, "--version")
    assert result.returncode == 0 and result.stdout.startswith("ragon "), (
        result.stdout + result.stderr
    )


@needs_ragon
@pytest.mark.usefixtures("binary_of_this_source")
def test_help_lists_only_what_ragon_offers(tmp_path: Path):
    result = _ragon(tmp_path, "--help")
    assert result.returncode == 0, result.stderr
    listed = {
        line.split()[0]
        for line in result.stdout.splitlines()
        if line.startswith("  ") and line.split()
    }
    assert {"exec", "resume", "update"} <= listed
    assert set(SHOWN_SUBCOMMANDS) <= listed, (
        f"{SHOWN_SUBCOMMANDS} missing from the help: {sorted(listed)}"
    )


@needs_ragon
@pytest.mark.usefixtures("binary_of_this_source")
@pytest.mark.parametrize("name", ["cloud", "cloud-tasks"])
def test_cloud_is_not_refused_by_the_launcher(tmp_path: Path, name: str):
    # Spec 7.5: `ragon cloud` passes through to Codex (backed by the primary), also behind options.
    for args in ((name, "--help"), ("-c", "x=1", name, "--help")):
        result = _ragon(tmp_path, *args)
        assert "is not available" not in result.stderr, result.stdout + result.stderr
        assert result.returncode == 0, result.stdout + result.stderr


@needs_ragon
def test_offline_subcommands_do_not_wait_for_the_model_after_options(tmp_path: Path):
    # With the server unreachable, a command that needs no model must answer at once rather than
    # wait (up to ten minutes) for one; _ragon's 30 s timeout turns a wait into a failure.
    result = _ragon(tmp_path, "-m", "any-model", "completion", "bash")
    assert result.returncode == 0, result.stderr
    assert "ragon" in result.stdout and "Waiting for local vLLM" not in result.stderr


@needs_ragon
@pytest.mark.parametrize("subcommand", ["exec", "plugin", "mcp"])
def test_subcommand_usage_names_ragon(tmp_path: Path, subcommand: str):
    result = _ragon(tmp_path, subcommand, "--help")
    usage = next((line for line in result.stdout.splitlines() if line.startswith("Usage:")), "")
    assert usage.startswith(f"Usage: ragon {subcommand}"), result.stdout + result.stderr


def test_only_a_binary_older_than_the_source_is_skipped(tmp_path: Path):
    def git(*args: str) -> None:
        identity = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"]
        subprocess.run(["git", "-C", str(tmp_path), *identity, *args], check=True)

    launcher = tmp_path / "ragon-rs" / "main.rs"
    launcher.parent.mkdir()
    launcher.write_text("released")
    git("init", "-q")
    git("add", ".")
    git("commit", "-q", "-m", "release")
    git("tag", "v1.2.3")
    assert not _older_than_source("1.2.3", tmp_path)  # equal version: the live tests run
    assert not _older_than_source("1.2.4", tmp_path)  # no such release: nothing to compare
    launcher.write_text("changed")
    git("commit", "-q", "-a", "-m", "next")
    assert _older_than_source("1.2.3", tmp_path)


def test_usage_shows_the_tokens_the_model_server_counted(
    workspace: Path, codex_home: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """`/usage` after two turns against a stand-in server with known counts (tracker #726).

    No model and no network beyond loopback: it needs the built `ragon` only, and fails instead of
    skipping under the release gate. The session's figures are twice one request's, so the two
    blocks `/usage` prints cannot be taken for each other.
    """
    if ANOTHER_BUILD:
        pytest.skip(ANOTHER_BUILD)
    if not os.access(RAGON, os.X_OK) or pexpect is None:
        reason = f"needs a built ragon at {RAGON}, with pexpect and pyte installed"
        if os.environ.get("RAGON_RELEASE_GATE") == "1":
            pytest.fail(reason)
        pytest.skip(reason)
    usage = {
        "input_tokens": 2345,
        "input_tokens_details": {"cached_tokens": 1000},
        "output_tokens": 678,
        "output_tokens_details": {"reasoning_tokens": 111},
        "total_tokens": 3023,
    }
    server = ModelServer("stand-in/model", usage)
    home = tmp_path / "home"
    home.mkdir()
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setitem(globals(), "VLLM_HOST", server.url)
    session = None
    try:
        session = Session(workspace, codex_home, [])
        session.wait_ready()
        session.command("/usage")
        assert "No tokens used yet in this session." in session.text(), session.text()
        for turn in (1, 2):
            session.command(f"say hello, turn {turn}")
            answered = lambda text, turn=turn: text.count("hello from stand-in") >= turn  # noqa: E731
            assert session.wait_for(answered, timeout=60), session.text()
            session.wait_idle(timeout=60, started=answered)
        session.command("/usage")
        shown = [" ".join(line.split()) for line in session.text().splitlines()]
        start = shown.index("Token usage this session")
        assert shown[start : start + 8] == [
            "Token usage this session",
            "Input 4,690",
            "cached 2,000 43% of input",
            "new 2,690",
            "Output 1,356",
            "reasoning 222",
            "Total 6,046",
            "",
        ], session.text()
        assert shown[start + 8 : start + 11] == ["Last request", "Input 2,345", "Output 678"], (
            session.text()
        )
    finally:
        if session:
            session.close()
        server.close()


def test_importing_this_module_makes_no_request_to_the_model_service(tmp_path: Path) -> None:
    """Collecting the live slash tests must not probe a model service (bug #4118)."""
    import http.server
    import sys
    import threading

    seen: list[str] = []

    class Recorder(http.server.BaseHTTPRequestHandler):
        def do_GET(self) -> None:  # noqa: N802
            seen.append(self.path)
            self.send_response(404)
            self.end_headers()

        def log_message(self, *args: object) -> None:
            pass

    httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Recorder)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    try:
        repo = Path(__file__).resolve().parent.parent
        env = dict(
            os.environ,
            DREAMFERENCE_VLLM_HOST=f"http://127.0.0.1:{httpd.server_port}",
            PYTHONPATH=os.pathsep.join([str(repo), str(repo / "tests")]),
        )
        done = subprocess.run(
            [sys.executable, "-c", "import tests.test_ragon_slash_commands"],
            cwd=tmp_path,
            env=env,
            capture_output=True,
            text=True,
            timeout=120,
        )
    finally:
        httpd.shutdown()
    assert done.returncode == 0, done.stderr[-800:]
    assert seen == []
