"""Which version a typed `ragon-admin` starts on a machine that keeps two (tracker #216).

Where update rollback is set up, the old path keeps the version of the set-up, closed to writers
(specs/DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md, §3 and §7). A service starts through its guard; a person types
the old path. So the first thing `ragon-admin` does there is to ask `ragon-rescue`, which reads the update
record, and to become the program it names.
"""

import json
import os
import subprocess
import sys
from pathlib import Path

STATE = Path("/var/lib/ragon-update")
RESCUE = Path("/usr/local/lib/ragon-generations/ragon-rescue")
PROGRAM = "ragon-admin"
LINUX = "linux"
ANSWER_LIMIT_S = 30


class InstalledVersion:
    """Asks `ragon-rescue` which program to start in place of this one."""

    def __init__(self, state: Path | None = None, rescue: Path | None = None) -> None:
        """Takes the folders of the set-up.

        Args:
            state (Path | None): The folder of the update record; the product's when None.
            rescue (Path | None): `ragon-rescue`, beside the kept versions; the product's when None.
        """
        self.state = state or STATE
        self.rescue = rescue or RESCUE

    def hand_over(self) -> None:
        """Starts the installed version in place of this program; returns when this one is it.

        Raises:
            SystemExit: With 1 and one line, when no version may start now.
        """
        typed = Path(sys.argv[0])
        if (
            sys.platform != LINUX
            or typed.name != PROGRAM
            or not self._keeps_two()
        ):
            return
        # The current folder can be gone, so it is read only for a relative path (tracker #1650).
        # Links are left to ragon-rescue.
        own = typed if typed.is_absolute() else Path.cwd() / typed
        if own.resolve().is_relative_to(self.rescue.parent.resolve()):
            return
        try:
            line = self._ask(own)
            if line != [str(own)]:
                sys.stdout.flush()
                os.execv(line[0], [*line, *sys.argv[1:]])
        except (OSError, ValueError, subprocess.SubprocessError) as error:
            print(
                f"❌ ragon-admin was not started: {error}. `{self.rescue} --status` says more.",
                file=sys.stderr,
            )
            sys.exit(1)

    def _keeps_two(self) -> bool:
        return (self.state / "record.json").exists()

    def program(self, old: Path) -> Path:
        """The installed version's program for the one at the old path `old`, which need not exist.

        Args:
            old (Path): Where the installer puts the program.

        Returns:
            Path: `old` itself where update rollback was never set up.

        Raises:
            ValueError: If the version in use does not have it, or no version may start now.
            OSError: If `ragon-rescue` cannot be run.
        """
        if sys.platform != LINUX or not self._keeps_two():
            return old
        return Path(self._ask(old)[-1])  # an interpreter may stand before it

    def _ask(self, own: Path) -> list[str]:
        """Asks for the command line that starts the installed version of `own`.

        Args:
            own (Path): The path this program was started by.

        Returns:
            list[str]: The program and its first arguments.

        Raises:
            ValueError: If nothing may start, with the reason, or the answer is no command line.
        """
        done = subprocess.run(
            [str(self.rescue), "--which", "--", str(own)],
            capture_output=True,
            text=True,
            check=False,
            timeout=ANSWER_LIMIT_S,
        )
        said = (done.stdout.strip() or done.stderr.strip()).removesuffix(".")
        if done.returncode != 0:
            raise ValueError(said or f"ragon-rescue ended with {done.returncode}")
        line = json.loads(said)
        if (
            not isinstance(line, list)
            or not line
            or not all(isinstance(word, str) for word in line)
        ):
            raise ValueError(f"ragon-rescue answered {said}")
        return line
