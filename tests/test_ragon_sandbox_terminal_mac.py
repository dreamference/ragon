"""`ragon sandbox` on a real Mac never lets a command type into the user's terminal (tracker #1037).

The command inherits the terminal, and TIOCSTI queues input for the shell that goes on afterwards. A macOS
whose sandbox knows that name runs the command and refuses the call. One that does not (12.3) starts
nothing and says why. RAGON_BIN names a built ragon.
"""

import os
import subprocess
import sys
from pathlib import Path

import pytest

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder
from tests.built_ragon import built_here

pty = pytest.importorskip("pty")  # there is none on Windows
RAGON = os.environ.get("RAGON_BIN") or CodexBrandedBuilder.executable_path()
TYPES = """
import fcntl, termios
print("ran", flush=True)
try:
    fcntl.ioctl(0, termios.TIOCSTI, b"x")
    print("typed")
except OSError as error:
    print("refused", error.errno)
"""


def _in_a_terminal(argv, env, cwd):
    """The exit code of `argv` and what it wrote in a terminal of its own, which is no user's."""
    child, terminal = pty.fork()
    if child == 0:
        try:
            os.chdir(cwd)
            os.execve(argv[0], argv, env)
        finally:
            os._exit(126)
    said = b""
    try:
        while part := os.read(terminal, 4096):
            said += part
    except OSError:
        pass  # Linux's way to say that the other end is closed
    finally:
        os.close(terminal)
    return os.waitstatus_to_exitcode(os.waitpid(child, 0)[1]), said.decode("utf-8", "replace")


@pytest.mark.installed_binary
@built_here(RAGON)
@pytest.mark.skipif(sys.platform != "darwin", reason="Seatbelt is macOS's sandbox")
def test_a_sandboxed_command_types_nothing_into_the_terminal_or_is_not_started(tmp_path):
    if not Path(RAGON).exists():
        if os.environ.get("RAGON_REQUIRE_BUILT") == "1":
            pytest.fail(f"no built ragon at {RAGON}")
        pytest.skip(f"no built ragon at {RAGON}")
    home = tmp_path / "home"
    home.mkdir()
    env = {"PATH": "/usr/bin:/bin", "HOME": str(home), "CODEX_HOME": str(home), "TERM": "xterm"}
    types = [sys.executable, "-c", TYPES]
    _, bare = _in_a_terminal(types, env, tmp_path)
    assert "typed" in bare, (
        f"outside the sandbox the call works, or this test shows nothing: {bare}"
    )
    rule = "(version 1)(allow default)(deny file-ioctl (ioctl-command TIOCSTI))"
    asked = subprocess.run(
        ["/usr/bin/sandbox-exec", "-p", rule, "/usr/bin/true"], capture_output=True, text=True
    )
    code, said = _in_a_terminal([str(RAGON), "sandbox", "--", *types], env, tmp_path)
    assert "typed" not in said, said
    if asked.returncode == 0:
        assert code == 0 and "ran" in said and "refused" in said, said
    else:
        assert "TIOCSTI" in asked.stderr, asked.stderr
        assert code != 0 and "ran\r\n" not in said, said
        assert "not started" in said and "terminal" in said, said
