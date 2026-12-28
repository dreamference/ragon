"""Commands of the built `ragon` that need no model, run as a person types them.

The binary is `RAGON_E2E_RAGON`. Without it, or off Linux, the tests skip; under
`RAGON_REQUIRE_BUILT=1`, which the release build sets, they fail instead. The release build's binary
lies in the install folder, where no unmarked test may start a program, so a copy of it is run. Every
run has its own home folder; nothing leaves loopback.
"""

from __future__ import annotations

import base64
import hashlib
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import threading
from pathlib import Path

import pytest

BINARY = os.environ.get("RAGON_E2E_RAGON", "")
REQUIRED = os.environ.get("RAGON_REQUIRE_BUILT") == "1"

pytestmark = [
    pytest.mark.skipif(
        sys.platform != "linux" and not REQUIRED, reason="the paths and terminals here are Linux's"
    ),
    pytest.mark.skipif(not BINARY and not REQUIRED, reason="set RAGON_E2E_RAGON to a built ragon"),
]


@pytest.fixture
def binary(built_example) -> str:
    """A copy of the built `ragon` outside the install folders (tests/conftest.py, built_example)."""
    if sys.platform != "linux":
        pytest.fail("RAGON_REQUIRE_BUILT=1: these commands are tested on Linux only")
    if not Path(BINARY).is_file():
        pytest.fail(f"RAGON_REQUIRE_BUILT=1: RAGON_E2E_RAGON names no built ragon: {BINARY!r}")
    return built_example(BINARY)


def environment(home: Path, **extra: str) -> dict[str, str]:
    (home / ".ragon").mkdir(parents=True, exist_ok=True)
    return {
        "HOME": str(home),
        "CODEX_HOME": str(home / ".ragon"),
        "PATH": "/usr/bin:/bin",
        "TERM": "xterm",
        "LANG": "C.UTF-8",
        **extra,
    }


def ragon(binary: str, home: Path, *args: str, **extra: str) -> str:
    ran = subprocess.run(
        [binary, *args],
        cwd=home,
        env=environment(home, **extra),
        capture_output=True,
        text=True,
        timeout=120,
    )
    assert ran.returncode == 0, f"ragon {' '.join(args)}: {ran.returncode}\n{ran.stderr}"
    return ran.stdout


@pytest.mark.parametrize(
    ("shell", "registration"),
    [("bash", "complete -F _ragon "), ("zsh", "#compdef ragon"), ("fish", "complete -c ragon ")],
)
def test_completion_writes_a_script_for_ragon(binary, tmp_path, shell, registration):
    script = ragon(binary, tmp_path, "completion", shell)
    assert registration in script, script[:400]
    # A command the script offers.
    assert "app-server" in script
    if shutil.which(shell):
        checked = subprocess.run([shell, "-n"], input=script, capture_output=True, text=True)
        assert checked.returncode == 0, checked.stderr


# Words of the launcher that Ragon runs on itself, and `claude`, a prompt until it is switched on.
NEVER_OFFERED = {"content-debug", "ide-bridge", "relay-forward", "admin-exec", "claude"}


def launcher_commands() -> set[str]:
    """Every command of the launcher: the list its own dispatch is held to (ragon-rs/src/lib.rs)."""
    source = (Path(__file__).parents[1] / "ragon-rs/src/lib.rs").read_text(encoding="utf-8")
    listed = source.split("pub const LAUNCHER_SUBCOMMANDS: &[&str] = &[", 1)[1].split("];", 1)[0]
    return set(re.findall(r'"([a-z-]+)"', listed))


def helped_commands(text: str) -> set[str]:
    """The names under "Commands:" of `ragon --help`."""
    listed = text.split("Commands:\n", 1)[1].split("\n\n", 1)[0]
    return set(re.findall(r"^  ([a-z][a-z-]*)(?:  |$)", listed, re.MULTILINE)) - {"help"}


def offered_commands(shell: str, script: str, folder: Path) -> set[str]:
    """The words the script completes after `ragon `; bash is asked, zsh and fish are read."""
    if shell == "bash":
        path = folder / "ragon.bash"
        path.write_text(script, encoding="utf-8")
        ask = (
            f'source "{path}"; COMP_WORDS=(ragon ""); COMP_CWORD=1; _ragon ragon "" ragon; '
            'printf "%s\\n" "${COMPREPLY[@]}"'
        )
        ran = subprocess.run(
            ["bash", "--norc", "-c", ask], capture_output=True, text=True, timeout=60
        )
        assert ran.returncode == 0, ran.stderr
        return {word for word in ran.stdout.split() if not word.startswith("-")}
    if shell == "zsh":
        body = script.split("\n_ragon_commands() {", 1)[1].split("\n}", 1)[0]
        return set(re.findall(r"^\s*'([a-z][a-z-]*):", body, re.MULTILINE))
    return set(re.findall(r'-n "__fish_ragon_needs_command".* -a "([a-z][a-z-]*)"', script))


@pytest.mark.xfail(
    strict=True, raises=AssertionError, reason="bug #3813: only Codex's commands are completed"
)
@pytest.mark.parametrize("shell", ["bash", "zsh", "fish"])
def test_completion_offers_ragons_own_commands(tmp_path, binary, shell):
    helped = helped_commands(ragon(binary, tmp_path, "--help"))
    if not {"exec", "resume"} <= helped:
        pytest.fail(f"the help names no commands: {helped}")
    offered = offered_commands(shell, ragon(binary, tmp_path, "completion", shell), tmp_path)
    if not helped <= offered:
        pytest.fail(f"{shell} misses commands of the help: {sorted(helped - offered)}")
    missing = (launcher_commands() - NEVER_OFFERED) - offered
    assert not missing, f"{shell} never completes {sorted(missing)}"
    assert not NEVER_OFFERED & offered


def test_refine_status_says_the_setting_and_where_it_comes_from(tmp_path, binary):
    out = ragon(binary, tmp_path, "refine", "status")
    assert "refine: off (from the default)" in out, out
    config = tmp_path / ".config" / "dreamference" / "config.toml"
    config.parent.mkdir(parents=True)
    config.write_text("ragon_refine = true\n", encoding="utf-8")
    out = ragon(binary, tmp_path, "refine", "status")
    assert f"refine: on (from ragon_refine in {config})" in out, out
    out = ragon(binary, tmp_path, "refine", "status", DREAMFERENCE_RAGON_REFINE="off")
    assert "refine: off (from DREAMFERENCE_RAGON_REFINE" in out, out


def test_ide_install_dry_run_names_the_plan_and_runs_no_editor(tmp_path, binary):
    tools = tmp_path / "tools"
    tools.mkdir()
    calls = tmp_path / "editor-calls"
    editor = tools / "code"
    editor.write_text(f'#!/bin/sh\necho "$@" >> "{calls}"\n', encoding="utf-8")
    editor.chmod(0o755)
    vsix = tmp_path / "ragon.vsix"
    vsix.write_bytes(b"PK")
    out = ragon(
        binary, tmp_path, "ide", "install", "--dry-run", "--vsix", str(vsix), PATH=str(tools)
    )
    assert "Would install " in out and f"from {vsix} into:" in out, out
    assert f"  code ({editor})" in out, out
    assert not calls.exists(), calls.read_text(encoding="utf-8")


def test_ide_bridge_features_follow_the_users_opt_in(tmp_path, binary):
    assert json.loads(ragon(binary, tmp_path, "ide-bridge", "--features")) == {
        "jetbrains_plugin": False
    }
    config = tmp_path / ".ragon" / "config.toml"
    config.write_text("[features]\njetbrains_plugin = true\n", encoding="utf-8")
    assert json.loads(ragon(binary, tmp_path, "ide-bridge", "--features")) == {
        "jetbrains_plugin": True
    }


class ScriptedBrowser:
    """A Chromium's DevTools socket on loopback: the websocket handshake and `Browser.getVersion`."""

    def __init__(self) -> None:
        self.asked: list[str] = []
        self.listener = socket.create_server(("127.0.0.1", 0))
        self.port = self.listener.getsockname()[1]
        threading.Thread(target=self._serve, daemon=True).start()

    def _serve(self) -> None:
        while True:
            try:
                connection, _ = self.listener.accept()
            except OSError:
                return
            with connection, connection.makefile("rb") as reader:
                self._talk(connection, reader)

    def _talk(self, connection: socket.socket, reader) -> None:
        headers = {}
        self.asked.append(reader.readline().decode().strip())
        while (line := reader.readline().decode().strip()) != "":
            name, _, value = line.partition(":")
            headers[name.lower()] = value.strip()
        accept = base64.b64encode(
            hashlib.sha1(
                (headers["sec-websocket-key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()
            ).digest()
        ).decode()
        connection.sendall(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
            f"Sec-WebSocket-Accept: {accept}\r\n\r\n".encode()
        )
        # One masked client text frame, shorter than 64 KiB.
        length = reader.read(2)[1] & 0x7F
        if length == 126:
            length = int.from_bytes(reader.read(2), "big")
        mask = reader.read(4)
        payload = bytes(b ^ mask[i % 4] for i, b in enumerate(reader.read(length)))
        message = json.loads(payload)
        self.asked.append(message["method"])
        answer = json.dumps(
            {"id": message["id"], "result": {"product": "ScriptedChrome/150.0"}}
        ).encode()
        connection.sendall(bytes([0x81, len(answer)]) + answer)
        reader.read(1)  # until the command closes its end


def test_browser_status_test_attach_really_attaches(tmp_path, binary):
    browser = ScriptedBrowser()
    profile = tmp_path / ".config" / "google-chrome"
    profile.mkdir(parents=True, mode=0o700)
    (profile / "Local State").write_text(
        json.dumps({"devtools": {"remote_debugging": {"user-enabled": True}}}), encoding="utf-8"
    )
    (profile / "DevToolsActivePort").write_text(
        f"{browser.port}\n/devtools/browser/scripted-1\n", encoding="utf-8"
    )
    # The attach is only made for a person at a screen: a display, and a terminal to type at.
    leader, terminal = os.openpty()
    try:
        ran = subprocess.run(
            [binary, "browser", "status", "--json", "--test-attach"],
            cwd=tmp_path,
            env=environment(tmp_path, DISPLAY=":0"),
            stdin=terminal,
            stderr=terminal,
            stdout=subprocess.PIPE,
            text=True,
            timeout=120,
        )
    finally:
        os.close(leader)
        os.close(terminal)
        browser.listener.close()
    assert ran.returncode == 0, ran.stdout
    report = json.loads(ran.stdout)
    assert report["attach_test"] == {"attached": True, "product": "ScriptedChrome/150.0"}, report
    assert browser.asked == [
        "GET /devtools/browser/scripted-1 HTTP/1.1",
        "Browser.getVersion",
    ]
