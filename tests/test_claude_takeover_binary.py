"""Exercise the native launcher with a disposable project and a loopback model stand-in."""

import hashlib
import json
import os
import shlex
import subprocess
import sys
from pathlib import Path
from typing import NamedTuple

import pytest
import test_ragon_slash_commands as slash
from test_automation_run_one_real_app_server import StandIn
from test_automation_run_one_real_app_server import server as server

pytestmark = [
    pytest.mark.installed_binary,
    # The fixture's hooks are `#!/bin/sh` scripts: Linux and macOS are POSIX, Windows is not.
    pytest.mark.skipif(
        sys.platform not in ("linux", "darwin"), reason="the fixture uses POSIX command hooks"
    ),
]

AGENTS = "fixture-native-instructions"
MEMORY = "fixture-project-memory"
RULE = "fixture-project-rule"
SKILL = "fixture-skill-description"
HOOK = "fixture-project-hook"
USER_HOOK = "fixture-user-hook"
PLUGIN = "fixture-plugin-skill"
PLUGIN_BODY = "fixture-plugin-body"
COMMAND_BODY = "fixture-command-body"
DECOY = "decoy-"


def write_claude_files(project: Path, home: Path, prefix: str = "") -> str:
    """Write a repository with every kind of Claude Code file; return its hook command."""
    project.mkdir()
    subprocess.run(
        ["git", "init", "-q", str(project)],
        env={"PATH": os.defpath, "HOME": str(home), "GIT_CONFIG_NOSYSTEM": "1"},
        check=True,
    )
    (project / "AGENTS.md").write_text(prefix + AGENTS + "\n")
    (project / "CLAUDE.md").write_text(prefix + MEMORY + "\n")
    rules = project / ".claude/rules/nested"
    rules.mkdir(parents=True)
    (rules / "project.md").write_text(prefix + RULE + "\n")
    skill = project / f".claude/skills/{prefix}takeover-fixture"
    skill.mkdir(parents=True)
    (skill / "SKILL.md").write_text(
        f"---\nname: {prefix}takeover-fixture\ndescription: {prefix}{SKILL}\n---\nUse it.\n"
    )
    output = {"hookEventName": "SessionStart", "additionalContext": prefix + HOOK}
    script = project / ".claude/session-start"
    script.write_text(
        "#!/bin/sh\nprintf %s " + shlex.quote(json.dumps({"hookSpecificOutput": output})) + "\n"
    )
    script.chmod(0o755)
    command = str(script)
    # The launcher and shlex quote a longer command differently, and the approval covers the text.
    assert shlex.quote(command) == command
    (project / ".claude/settings.json").write_text(
        json.dumps(
            {"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": command}]}]}}
        )
    )
    return command


def install_plugin(home: Path, enabled: bool) -> None:
    """Put a plugin on disk as Claude Code records it for the user."""
    plugins = home / ".claude/plugins"
    root = plugins / "cache/market/tools/1.0"
    (root / ".claude-plugin").mkdir(parents=True)
    (root / ".claude-plugin/plugin.json").write_text(json.dumps({"name": "tools"}))
    (root / "skills/plugin-fixture").mkdir(parents=True)
    (root / "skills/plugin-fixture/SKILL.md").write_text(
        f"---\nname: plugin-fixture\ndescription: {PLUGIN}\n---\n{PLUGIN_BODY}\n"
    )
    record = {"tools@market": [{"scope": "user", "installPath": str(root), "version": "1.0"}]}
    (plugins / "installed_plugins.json").write_text(json.dumps({"version": 2, "plugins": record}))
    if enabled:
        (home / ".claude/settings.json").write_text(
            json.dumps({"enabledPlugins": {"tools@market": True}})
        )


def write_user_hook(home: Path) -> None:
    """Give the user a hook of their own, beside what their settings say already."""
    settings = home / ".claude/settings.json"
    settings.parent.mkdir(exist_ok=True)
    found = json.loads(settings.read_text()) if settings.exists() else {}
    output = {"hookEventName": "SessionStart", "additionalContext": USER_HOOK}
    script = home / ".claude/user-session-start"
    script.write_text(
        "#!/bin/sh\nprintf %s " + shlex.quote(json.dumps({"hookSpecificOutput": output})) + "\n"
    )
    script.chmod(0o755)
    hook = {"type": "command", "command": str(script)}
    settings.write_text(json.dumps(found | {"hooks": {"SessionStart": [{"hooks": [hook]}]}}))


def approve_hook(binary: Path, project: Path, hook: str) -> str:
    """Seed the exact native hook approval that a user saves in /hooks."""
    command = (
        f"{shlex.quote(str(binary))} compat takeover-hook {os.fsencode(project).hex()} -- {hook}"
    )
    identity = {
        "event_name": "session_start",
        "hooks": [{"async": False, "command": command, "timeout": 60, "type": "command"}],
    }
    digest = hashlib.sha256(json.dumps(identity, separators=(",", ":")).encode()).hexdigest()
    return f'[hooks.state."/<session-flags>/config.toml:session_start:2:0"]\ntrusted_hash = "sha256:{digest}"\n'


def built_launcher() -> Path:
    """The launcher under test; without one the test is skipped, and fails in a release gate."""
    if "RAGON_BIN" not in os.environ:
        message = "set RAGON_BIN to the launcher built from this checkout"
        (pytest.fail if os.environ.get("RAGON_RELEASE_GATE") == "1" else pytest.skip)(message)
    binary = Path(os.environ["RAGON_BIN"]).resolve()
    assert binary.is_file(), binary
    return binary


class Case(NamedTuple):
    """One launch: the switch, what is approved, and which markers the model must be sent."""

    mode: str
    agents: bool = True
    memory: bool = False
    rule: bool = False
    hook: bool = False
    user_hook: bool = False
    skill: bool = True
    plugin: bool = False
    trusted: bool = True
    approved: bool = True
    plugin_enabled: bool = True
    elsewhere: bool = False


ON = Case("on", memory=True, rule=True, hook=True, user_hook=True, plugin=True)


@pytest.mark.parametrize(
    "case",
    [
        pytest.param(ON, id="on"),
        pytest.param(Case("off"), id="off"),
        pytest.param(Case("absent"), id="default"),
        pytest.param(Case("repository-only"), id="local-opt-in"),
        pytest.param(Case("explicit-off"), id="explicit-opt-out"),
        pytest.param(
            # Codex reads no AGENTS.md of a project marked untrusted; the takeover adds nothing to that.
            # The user's own hook is no part of the project, so it runs there too.
            Case("on", agents=False, skill=False, user_hook=True, plugin=True, trusted=False),
            id="untrusted",
        ),
        pytest.param(ON._replace(approved=False, hook=False), id="unapproved"),
        pytest.param(ON._replace(plugin_enabled=False, plugin=False), id="plugin-not-enabled"),
        pytest.param(ON._replace(elsewhere=True), id="other-directory"),
    ],
)
def test_native_session_reads_claude_files_at_the_configured_scope(server, tmp_path, case):
    """Check the outbound prompt for instructions, rules, hook context and the skill catalogue."""
    binary = built_launcher()
    home = tmp_path / "home"
    project = tmp_path / "project"
    decoy = tmp_path / "decoy"
    config = home / ".config/dreamference/config.toml"
    config.parent.mkdir(parents=True)
    enabled = "[features]\nclaude_takeover = true\n"
    if case.mode in {"on", "explicit-off"}:
        config.write_text(enabled)
    elif case.mode == "off":
        config.write_text("[features]\nclaude_takeover = false\n")

    hook = write_claude_files(project, home)
    write_claude_files(decoy, home, DECOY)
    install_plugin(home, enabled=case.plugin_enabled)
    write_user_hook(home)
    if case.mode == "repository-only":
        (project / "dreamference.toml").write_text(enabled)

    codex_home = home / ".ragon"
    codex_home.mkdir()
    trust_level = "trusted" if case.trusted else "untrusted"
    preferences = "".join(
        f"[projects.{json.dumps(str(path))}]\ntrust_level = {json.dumps(level)}\n"
        for path, level in ((project, trust_level), (decoy, "trusted"))
    )
    if case.approved:
        preferences += approve_hook(binary, project, hook)
    (codex_home / "config.toml").write_text(preferences)

    args = ["--compat", "off"] if case.mode == "explicit-off" else []
    directory = ["-C", str(project)] if case.elsewhere else []
    address, port = server.server_address
    result = subprocess.run(
        [str(binary), *args, "exec", *directory, "--sandbox", "read-only", "Reply pong."],
        cwd=decoy if case.elsewhere else project,
        env={
            "PATH": os.defpath,
            "HOME": str(home),
            "CODEX_HOME": str(codex_home),
            "DREAMFERENCE_VLLM_HOST": f"http://{address}:{port}",
            "DREAMFERENCE_RAGON_AIRGAPPED": "off",
            "DREAMFERENCE_RAGON_CODE_TOOLS": "false",
            "DREAMFERENCE_RAGON_DOCS": "false",
            "DREAMFERENCE_RAGON_GMAIL": "false",
        },
        capture_output=True,
        text=True,
        stdin=subprocess.DEVNULL,
        timeout=60,
    )
    assert result.returncode == 0, result.stderr[-4000:]
    assert StandIn.bodies, "launcher never submitted a model request"
    request = json.dumps(StandIn.bodies[-1])
    # What the launcher said and saved, shown by pytest when a marker is wrong.
    print(result.stderr[-3000:])
    print((codex_home / "config.toml").read_text()[-3000:])
    assert DECOY not in request
    wanted = {
        AGENTS: case.agents,
        MEMORY: case.memory,
        RULE: case.rule,
        HOOK: case.hook,
        USER_HOOK: case.user_hook,
        SKILL: case.skill,
        PLUGIN: case.plugin,
    }
    for marker, present in wanted.items():
        assert (marker in request) == present, marker


@pytest.fixture
def terminal(server, tmp_path, monkeypatch):
    """Start the built launcher in a real terminal, with the takeover on and the project trusted."""
    binary = built_launcher()
    if slash.pexpect is None:
        gate = os.environ.get("RAGON_RELEASE_GATE") == "1"
        (pytest.fail if gate else pytest.skip)("pexpect and pyte are not installed")
    home, project = tmp_path / "home", tmp_path / "project"
    config = home / ".config/dreamference/config.toml"
    config.parent.mkdir(parents=True)
    config.write_text("[features]\nclaude_takeover = true\n")
    hook = write_claude_files(project, home)
    command = project / ".claude/commands/fixture-hello.md"
    command.parent.mkdir()
    command.write_text(COMMAND_BODY + "\n")
    install_plugin(home, enabled=True)
    write_user_hook(home)
    codex_home = home / ".ragon"
    codex_home.mkdir()
    (codex_home / "auth.json").write_text(json.dumps({"OPENAI_API_KEY": "sk-test-seeded"}))
    (codex_home / "config.toml").write_text(
        f'[projects.{json.dumps(str(project))}]\ntrust_level = "trusted"\n'
        # A hook that waits for its approval opens the hooks page over the composer.
        + approve_hook(binary, project, hook)
    )
    address, port = server.server_address
    monkeypatch.setattr(slash, "RAGON", str(binary))
    monkeypatch.setattr(slash, "VLLM_HOST", f"http://{address}:{port}")
    monkeypatch.setenv("HOME", str(home))
    for name in ("CODE_TOOLS", "DOCS", "GMAIL"):
        monkeypatch.setenv(f"DREAMFERENCE_RAGON_{name}", "false")
    sessions = []

    def start(level: str):
        monkeypatch.setenv("DREAMFERENCE_RAGON_AIRGAPPED", level)
        sessions.append(slash.Session(project, codex_home, []))
        return sessions[-1]

    yield start
    for session in sessions:
        session.close()


def test_a_session_at_airgapped_on_says_at_its_start_that_the_hooks_are_left_out(
    terminal, tmp_path
):
    """The hooks do not run there, so the start says so; `ragon doctor` alone is not enough."""
    session = terminal("on")
    line = "2 hook(s) of your Claude Code settings are left out"
    # The composer shows it once the session's first turn ran the notice; the launcher at once.
    notices = tmp_path / "home/.ragon/notice"
    session.wait_for(lambda _: any(notices.glob("*.txt")), timeout=60)
    said = "\n".join(path.read_text() for path in notices.glob("*.txt"))
    assert "Claude project files are enabled" in said, session.text()
    assert line in said


@pytest.mark.parametrize(
    ("typed", "sent"),
    [
        pytest.param("/fixture-hello", COMMAND_BODY, id="command"),
        pytest.param("/tools:plugin-fixture", PLUGIN_BODY, id="plugin-skill"),
    ],
)
def test_a_claude_command_typed_in_the_terminal_reaches_the_model(terminal, typed, sent):
    """A command of the project and a skill of a plugin, typed by name in a real session."""
    session = terminal("off")
    session.wait_ready()
    assert not [body for body in StandIn.bodies if sent in json.dumps(body)]
    session.command(typed)
    reached = session.wait_for(
        lambda _: any(sent in json.dumps(body) for body in StandIn.bodies), timeout=60
    )
    assert reached, f"{typed} never reached the model:\n{session.text()}"
