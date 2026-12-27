"""Keeps the cluster's name on the network, at the addresses this machine has now (FRONTDOOR R9, R10).

A changed address is published within seconds, so a client that follows the name needs no change.
A name another machine holds is not fought over: it is reported (OP20), the machine's own
`<host>.local` still leads to the door, and the name is tried again every minute.

The name is the primary's. It goes when this machine follows another primary and comes back when it
follows none, in the same process, so nothing has to restart the door at a change of role.
"""

import contextlib
import json
import sys
import threading
import time
from pathlib import Path
from typing import Final

from dreamference.node.avahi_bus import COLLISION, ESTABLISHED, FAILURE, AvahiBus
from dreamference.node.cluster_name import ClusterName
from dreamference.node.node_primary_only import NodePrimaryOnly
from dreamference.node.node_settings import NodeSettings

STATE_FILE: Final[str] = "~/.local/state/dreamference/door/name.json"
PUBLISHED: Final[str] = "published"
TAKEN: Final[str] = "taken"
WAITING: Final[str] = "waiting"
CHECK_S: Final[float] = 5.0
RETRY_S: Final[float] = 60.0


class ClusterNamePublisher:
    """Publishes the name from a thread of the door until the door ends."""

    def __init__(self) -> None:
        """Sets up the publisher; `run` starts it."""
        self.stopped = threading.Event()
        self.bus: AvahiBus | None = None
        self.group = ""
        self.wanted: tuple[str, dict[str, int]] | None = None
        self.said: tuple[str, str, str] | None = None

    @staticmethod
    def state_file() -> Path:
        """Returns where the name's state is kept for `ragon-admin node door`."""
        return Path(STATE_FILE).expanduser()

    @classmethod
    def read_state(cls) -> dict[str, str]:
        """Returns the last state: `name`, `state` and `detail`; empty when none was written."""
        try:
            found = json.loads(cls.state_file().read_text())
        except (OSError, ValueError):
            return {}
        return (
            {str(key): str(value) for key, value in found.items()}
            if isinstance(found, dict)
            else {}
        )

    def report(self, name: str, state: str, detail: str = "") -> None:
        """Writes the state, and logs it when it changed."""
        if self.said == (name, state, detail):
            return
        self.said = (name, state, detail)
        sys.stderr.write(f"door: {name} {state}{': ' + detail if detail else ''}\n")
        path = self.state_file()
        try:
            path.parent.mkdir(parents=True, exist_ok=True)
            staging = path.with_name(f".{path.name}.tmp")
            staging.write_text(json.dumps({"name": name, "state": state, "detail": detail}) + "\n")
            staging.replace(path)
        except OSError as error:
            sys.stderr.write(f"door: could not write {path.name}: {error}\n")

    def drop(self) -> None:
        """Takes the name back."""
        if self.bus is not None:
            self.bus.close()
        self.bus, self.group, self.wanted = None, "", None

    def step(self) -> float:
        """Brings the network in line with the name and the addresses of now.

        Returns:
            float: The seconds until the next look.
        """
        name = ClusterName.host()
        if NodeSettings.pinned_primary() is not None or NodePrimaryOnly.on():
            self.drop()
            self.report(name, WAITING, "this machine follows another primary")
            return CHECK_S
        addresses = AvahiBus.own_addresses()
        try:
            if self.bus is None or self.wanted != (name, addresses):
                self.drop()
                if not addresses:
                    self.report(name, WAITING, "this machine is on no network")
                    return CHECK_S
                self.bus = AvahiBus()
                self.group = self.bus.publish(name, addresses)
                self.wanted = (name, addresses)
            state = self.bus.state(self.group)
        except FileExistsError:
            state = COLLISION
        except OSError as error:
            self.drop()
            self.report(name, WAITING, str(error))
            return CHECK_S
        if state == ESTABLISHED:
            self.report(name, PUBLISHED)
        elif state in (COLLISION, FAILURE):
            self.drop()
            if state == COLLISION and self.leads_here(name):
                self.report(name, PUBLISHED, "it is this machine's own name")
            else:
                self.report(name, TAKEN if state == COLLISION else WAITING, self.other(name))
            return RETRY_S
        else:
            return 1.0
        return CHECK_S

    @staticmethod
    def leads_here(name: str) -> bool:
        """Tells whether the network gives this machine's address for a name the door could not take."""
        with contextlib.suppress(OSError):
            return ClusterName.address(name.split(".", 1)[0]) in AvahiBus.own_addresses()
        return False

    @staticmethod
    def other(name: str) -> str:
        """Says who holds the name, as far as the network tells."""
        with contextlib.suppress(OSError):
            address = ClusterName.holder(name.split(".", 1)[0])
            if address:
                return f"another machine answers to it ({address})"
        return "another machine or program answers to it"

    def run(self) -> None:
        """Publishes until `stop`."""
        # What an earlier door left in the file says nothing about this one.
        self.report(ClusterName.host(), WAITING, "the door is starting")
        while not self.stopped.is_set():
            wait = RETRY_S
            try:
                wait = self.step()
            except Exception as error:  # noqa: BLE001 - the door serves on without its name
                self.drop()
                sys.stderr.write(f"door: the name could not be published: {error!r}\n")
            until = time.monotonic() + wait
            # A name set meanwhile is not left waiting for a taken one's minute.
            while time.monotonic() < until and not self.stopped.wait(min(wait, CHECK_S)):
                if self.said is not None and self.said[0] != ClusterName.host():
                    break
        self.drop()
        self.report(ClusterName.host(), WAITING, "the door is not running")

    def stop(self) -> None:
        """Ends `run`, which takes the name back."""
        self.stopped.set()


__all__ = ["PUBLISHED", "TAKEN", "WAITING", "ClusterNamePublisher"]
