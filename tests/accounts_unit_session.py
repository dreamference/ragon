"""Run by tests/test_accounts_service_unit.py in a namespace of its own: the accounts unit, started and stopped.

`systemd --user` is the machine's, with an empty home and a network of its own, so the unit and the model
server have their shipped names and ports. `ragon-admin server start` and `server stop` are tests/server_command.py's.
Prints one JSON object with what each step left. Usage: accounts_unit_session.py <folder>
"""

import json
import os
import shutil
import subprocess
import sys
import time
from contextlib import ExitStack, suppress
from pathlib import Path

from tests.live_node import REPO, LiveNode
from tests.test_web_user_service import STOCK, TARGETS

UNIT = "ragon-accounts.service"
START = ("server", "start", "--no-diffusion")
STOP = ("server", "stop")


class UnitNode(LiveNode):
    """A node whose gate and accounts service only `ragon-admin` starts, at the shipped ports."""

    unit_port = 18100

    def start_gate(self, app_server=None):
        """`server start` starts it."""


class Session:
    """The node, its service manager and the signed-in computer."""

    def __init__(self, stack, folder):
        self.node = UnitNode(stack, folder / "node", lambda: 8000, None, ["alice"])
        runtime, stock, programs = (folder / name for name in ("run", "stock-units", "bin"))
        for each in (runtime, stock, programs):
            each.mkdir(mode=0o700)
        for name in TARGETS:
            shutil.copy(STOCK / name, stock / name)
        units = self.node.home / ".config" / "systemd" / "user"
        docker = programs / "docker"
        docker.write_text(f'#!/bin/sh\nexec {sys.executable} -m tests.server_command docker "$@"\n')
        docker.chmod(0o700)
        self.node.env.update(
            XDG_RUNTIME_DIR=str(runtime),
            # The units of this node and the targets of systemd itself: none that this machine has.
            SYSTEMD_UNIT_PATH=f"{units}:{stock}",
            PATH=f"{programs}:{os.defpath}",
            TMPDIR=str(runtime),
        )
        # The shipped unit names the interpreter that has the package; here the package is this checkout.
        beside = units / f"{UNIT}.d"
        beside.mkdir(parents=True)
        (beside / "checkout.conf").write_text(f"[Service]\nEnvironment=PYTHONPATH={REPO}\n")
        with (folder / "systemd.log").open("wb") as log:
            manager = subprocess.Popen(
                ["/usr/lib/systemd/systemd", "--user", "--unit=basic.target"],
                env=self.node.env,
                stdout=log,
                stderr=log,
            )
        stack.callback(manager.wait, 20)
        stack.callback(manager.terminate)
        self.until(lambda: self.systemctl("is-system-running") in ("running", "degraded"))

    def systemctl(self, *words):
        asked = ["systemctl", "--user", *words]
        done = subprocess.run(asked, env=self.node.env, capture_output=True, text=True, timeout=20)
        return done.stdout.strip()

    @staticmethod
    def until(condition):
        end = time.monotonic() + 20
        while not condition() and time.monotonic() < end:
            time.sleep(0.05)
        return condition()

    def after(self, command):
        """Runs `ragon-admin` with `command`; what it left of the accounts service."""
        ended = None  # the exit code; None when the command waited in vain
        with suppress(subprocess.TimeoutExpired):
            ended = subprocess.run(
                [sys.executable, "-m", "tests.server_command", "admin", *command],
                env=self.node.env,
                stdout=sys.stderr,
                timeout=100,
            ).returncode
        process = Path("/proc") / self.systemctl("show", "-p", "MainPID", "--value", UNIT)
        unit = self.systemctl("is-active", UNIT)
        listens = (
            self.until(self.node.accounts_listens)
            if unit == "active"
            else self.node.accounts_listens()
        )
        return {
            "exit": ended,
            "unit": unit,
            "listens": listens,
            "command": (process / "cmdline").read_text().split("\0")[1:-1] if listens else [],
        }


def main(folder):
    seen = {}
    with ExitStack() as stack:
        session = Session(stack, folder)
        node = session.node
        computer = node.computer()
        seen["started"] = session.after(START)
        if not seen["started"]["listens"]:
            print(json.dumps(seen))
            return
        computer.sign_in("alice")
        token = json.loads((node.home / ".ragon" / "auth.json").read_text())["tokens"][
            "access_token"
        ]
        seen["me"] = node.call("GET", "/ragon/v1/users/me", token)
        seen["stopped"] = session.after(STOP)
        seen["status while stopped"] = computer.run("login", "status").stdout
        seen["started again"] = session.after(START)
        seen["me again"] = node.call("GET", "/ragon/v1/users/me", token)
        seen["status again"] = computer.run("login", "status").stdout
        seen["answer"] = computer.ask("asked after the restart").stdout.strip()
        session.after(STOP)
        settings = node.home / ".config" / "dreamference" / "config.toml"
        settings.write_text("[accounts]\nenabled = false\n")
        seen["accounts off"] = session.after(START)
        seen["answer without accounts"] = computer.ask("asked without accounts").stdout.strip()
        session.after(STOP)
    print(json.dumps(seen))


if __name__ == "__main__":
    os.umask(0o077)
    main(Path(sys.argv[1]))
