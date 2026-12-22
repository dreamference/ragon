"""Exercise the native launcher with a disposable project and a loopback model stand-in."""

import hashlib
import json
import os
import shlex
import subprocess
import sys
from pathlib import Path

import pytest
from test_automation_run_one_real_app_server import StandIn
from test_automation_run_one_real_app_server import server as server

pytestmark = [
    pytest.mark.installed_binary,
    pytest.mark.skipif(sys.platform != "linux", reason="the fixture uses POSIX command hooks"),
]

AGENTS = "fixture-native-instructions"
MEMORY = "fixture-project-memory"
RULE = "fixture-project-rule"
SKILL = "fixture-skill-description"
HOOK = "fixture-project-hook"
HOOK_COMMAND = "printf %s " + shlex.quote(
    json.dumps({"hookSpecificOutput": {"hookEventName": "SessionStart", "additionalContext": HOOK}})
)


def approve_hook(binary: Path, project: Path) -> str:
    """Seed the exact native hook approval that a user saves in /hooks."""
    command = (
        f"{shlex.quote(str(binary))} compat takeover-hook {os.fsencode(project).hex()} "
        f"-- {shlex.quote(HOOK_COMMAND)}"
    )
    identity = {
        "event_name": "session_start",
        "hooks": [{"async": False, "command": command, "timeout": 60, "type": "command"}],
    }
    digest = hashlib.sha256(json.dumps(identity, separators=(",", ":")).encode()).hexdigest()
    return f'[hooks.state."/<session-flags>/config.toml:session_start:1:0"]\ntrusted_hash = "sha256:{digest}"\n'


@pytest.mark.parametrize(
    ("mode", "trusted", "approved", "expected"),
    [
        ("on", True, True, (True, True, True, True)),
        ("off", True, True, (False, False, False, True)),
        ("absent", True, True, (False, False, False, True)),
        ("repository-only", True, True, (False, False, False, True)),
        ("explicit-off", True, True, (False, False, False, True)),
        ("on", False, True, (True, False, False, False)),
        ("on", True, False, (True, True, False, True)),
    ],
    ids=["on", "off", "default", "local-opt-in", "explicit-opt-out", "untrusted", "unapproved"],
)
def test_native_session_reads_claude_files_at_the_configured_scope(
    server, tmp_path, mode, trusted, approved, expected
):
    """Check the outbound prompt for instructions, rules, hook context and the skill catalogue."""
    binary = Path(os.environ["RAGON_BIN"]).resolve() if "RAGON_BIN" in os.environ else None
    if binary is None:
        pytest.skip("set RAGON_BIN to the launcher built from this checkout")
    assert binary.is_file(), binary

    home = tmp_path / "home"
    project = tmp_path / "project"
    config = home / ".config/dreamference/config.toml"
    config.parent.mkdir(parents=True)
    enabled = "[features]\nclaude_takeover = true\n"
    if mode in {"on", "explicit-off"}:
        config.write_text(enabled)
    elif mode == "off":
        config.write_text("[features]\nclaude_takeover = false\n")

    codex_home = home / ".ragon"
    codex_home.mkdir()
    trust_level = "trusted" if trusted else "untrusted"
    preferences = (
        f"[projects.{json.dumps(str(project))}]\ntrust_level = {json.dumps(trust_level)}\n"
    )
    if approved:
        preferences += approve_hook(binary, project)
    (codex_home / "config.toml").write_text(preferences)

    project.mkdir()
    subprocess.run(
        ["git", "init", "-q", str(project)],
        env={"PATH": os.defpath, "HOME": str(home), "GIT_CONFIG_NOSYSTEM": "1"},
        check=True,
    )
    if mode == "repository-only":
        (project / "dreamference.toml").write_text(enabled)
    (project / "AGENTS.md").write_text(AGENTS + "\n")
    (project / "CLAUDE.md").write_text(MEMORY + "\n")
    rules = project / ".claude/rules/nested"
    rules.mkdir(parents=True)
    (rules / "project.md").write_text(RULE + "\n")
    skill = project / ".claude/skills/takeover-fixture"
    skill.mkdir(parents=True)
    (skill / "SKILL.md").write_text(
        f"---\nname: takeover-fixture\ndescription: {SKILL}\n---\nUse the fixture.\n"
    )
    (project / ".claude/settings.json").write_text(
        json.dumps(
            {"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": HOOK_COMMAND}]}]}}
        )
    )

    args = ["--compat", "off"] if mode == "explicit-off" else []
    address, port = server.server_address
    result = subprocess.run(
        [str(binary), *args, "exec", "--sandbox", "read-only", "Reply pong."],
        cwd=project,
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
    assert AGENTS in request
    for marker, present in zip((MEMORY, RULE, HOOK, SKILL), expected, strict=True):
        assert (marker in request) == present, marker
