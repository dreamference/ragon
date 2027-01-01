"""Run by tests/test_accounts_service_unit.py in a namespace of its own: the accounts unit, started and stopped.

`systemd --user` is the machine's, with an empty home and a network of its own, so the unit has its shipped
name and port. Prints one JSON object with what each step left. Usage: accounts_unit_session.py <folder>
"""

import json
import os
import subprocess
import sys
import time
from contextlib import ExitStack
from itertools import count
from pathlib import Path

from tests.live_node import REPO, LiveNode
from tests.ragon_stand_in import StandInModel

UNIT = "ragon-accounts.service"
START = (
    "from dreamference.vllm_server.model_gate import ModelGate; print(ModelGate.start_accounts())"
)
STOP = "from dreamference.vllm_server.model_gate import ModelGate; print(ModelGate.stop_accounts())"


class UnitNode(LiveNode):
    unit_port = 18100


class Session:
    """The node, its service manager and the signed-in computer."""

    def __init__(self, stack, folder):
        ports = count(20000)
        model = stack.enter_context(StandInModel())
        self.node = UnitNode(stack, folder / "node", lambda: next(ports), model, ["alice"])
        runtime = folder / "run"
        runtime.mkdir(mode=0o700)
        self.node.env["XDG_RUNTIME_DIR"] = str(runtime)
        # The shipped unit names the interpreter that has the package; here the package is this checkout.
        beside = self.node.home / ".config" / "systemd" / "user" / f"{UNIT}.d"
        beside.mkdir(parents=True)
        (beside / "checkout.conf").write_text(f"[Service]\nEnvironment=PYTHONPATH={REPO}\n")
        with (folder / "systemd.log").open("wb") as log:
            manager = subprocess.Popen(
                ["/usr/lib/systemd/systemd", "--user"], env=self.node.env, stdout=log, stderr=log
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

    def after(self, code):
        """Runs what `server start` or `server stop` runs for the accounts service; what it left."""
        said = self.node.python("-c", code).strip().splitlines()[-1]
        up = self.until(self.node.accounts_listens) if said == "True" and code == START else False
        process = Path("/proc") / self.systemctl("show", "-p", "MainPID", "--value", UNIT)
        running = up and process.is_dir()
        return {
            "said": said,
            "unit": self.systemctl("is-active", UNIT),
            "listens": self.node.accounts_listens(),
            "command": (process / "cmdline").read_text().split("\0")[1:-1] if running else [],
        }


def main(folder):
    seen = {}
    with ExitStack() as stack:
        session = Session(stack, folder)
        node = session.node
        computer = node.computer()
        seen["started"] = session.after(START)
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
    print(json.dumps(seen))


if __name__ == "__main__":
    os.umask(0o077)
    main(Path(sys.argv[1]))
