"""Run a command on a terminal of its own and answer its last question.

    python3 runs/5416_terminal.py <answer> <command> [<argument>...]

The installer reads a person's answer from /dev/tty only. Prints what the command said; its exit status is this
one's. A question about a password gets an empty line, so an account without administrator rights is refused.
"""

from __future__ import annotations

import os
import pty
import sys
import time


def main() -> int:
    """Answer the consent once, passwords never."""
    answer, *command = sys.argv[1:]
    child, terminal = pty.fork()
    if child == 0:
        os.execvp(command[0], command)
    said = b""
    seen = 0
    until = time.monotonic() + 120
    while time.monotonic() < until:
        try:
            part = os.read(terminal, 4096)
        except OSError:
            break  # the other end is closed
        if not part:
            break
        said += part
        sys.stdout.buffer.write(part)
        sys.stdout.flush()
        if said.endswith(b"[y/N]\r\n") and seen < len(said):
            os.write(terminal, answer.encode() + b"\n")
        elif said.rstrip().endswith(b"assword:"):
            os.write(terminal, b"\n")
        seen = len(said)
    return os.waitstatus_to_exitcode(os.waitpid(child, 0)[1])


if __name__ == "__main__":
    sys.exit(main())
