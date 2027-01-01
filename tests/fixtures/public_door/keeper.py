"""Creates one rig's network and containers, and removes them when the test run ends or is killed.

keeper.py keep RECORD     read lists of `["network" or "container", [docker's words]]` from standard
                          input, one list a line, and answer each with a list of `{"id"}` or
                          `{"error"}`; remove all of it at the end of the input
keeper.py remove RECORD   remove what an earlier keeper could not

It runs in its own session: a signal to the test run does not reach it, and the end of a killed run
ends its input. It touches only what its own successful creates returned, on the local Docker; the
record holds those ids until they are gone.
"""

import contextlib
import json
import re
import signal
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

DOCKER = ("docker", "--host=unix:///var/run/docker.sock")
FULL_ID = re.compile(r"[0-9a-f]{64}")
TRIES = 60
PAUSE_S = 0.5


def docker(*words: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run([*DOCKER, *words], capture_output=True, text=True, check=False)


class Keeper:
    """What one rig created, in memory and in its record."""

    def __init__(self, record: Path) -> None:
        self.record = record
        self.made = [line.split() for line in record.read_text().splitlines()]

    def create(self, kind: str, words: list[str]) -> dict[str, str]:
        """One `docker KIND create`; only a full id that it returned is ever ours."""
        done = docker(kind, "create", *words)
        made = done.stdout.strip()
        if done.returncode != 0 or FULL_ID.fullmatch(made) is None:
            return {"error": (done.stderr or done.stdout).strip()[-1500:]}
        self.made.append([kind, made])
        with self.record.open("a") as record:
            record.write(f"{kind} {made}\n")
        return {"id": made}

    def remove(self) -> bool:
        """Remove everything, containers first; False when something is still there at the end."""
        for _ in range(TRIES):
            for kind, *how in (("container", "rm", "--force", "--volumes"), ("network", "rm")):
                mine = [one for its_kind, one in self.made if its_kind == kind]
                if mine:
                    docker(kind, *how, *mine)
            self.made = [one for one in self.made if self._is_there(*one)]
            if not self.made:
                self.record.unlink()
                return True
            time.sleep(PAUSE_S)
        return False

    @staticmethod
    def _is_there(kind: str, one: str) -> bool:
        listing = ["ls", "--quiet", "--no-trunc", *(["--all"] if kind == "container" else [])]
        found = docker(kind, *listing)
        return found.returncode != 0 or one in found.stdout.split()


def main(command: str, path: str) -> int:
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))
    keeper = Keeper(Path(path))
    try:
        for line in sys.stdin if command == "keep" else ():
            with ThreadPoolExecutor() as pool:
                answers = list(pool.map(lambda one: keeper.create(*one), json.loads(line)))
            sys.stdout.write(json.dumps(answers) + "\n")
            sys.stdout.flush()
    finally:
        gone = keeper.remove()
        if not gone:
            with contextlib.suppress(OSError):
                sys.stderr.write(f"still there: {keeper.made}\n")
    return 0 if gone else 1


if __name__ == "__main__":
    sys.exit(main(*sys.argv[1:]))
