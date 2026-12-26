"""The gate a step replaces, kept whole until the new one answers.

`ModelGate.start` removes the container it replaces, also when the new one then fails. A step that
promises to undo itself therefore sets the old container aside first: its image, its arguments and
the code it ran come back as they were.
"""

import socket
import subprocess
import time
from typing import Final, Self

from dreamference.node.avahi_bus import AvahiBus
from dreamference.vllm_server import model_gate
from dreamference.vllm_server.model_gate import ModelGate

SUFFIX: Final[str] = "-kept"
CONNECT_S: Final[float] = 2.0
LOOK_S: Final[float] = 0.25


class KeptModelGate:
    """One gate, stopped and set aside."""

    def __init__(self, port: int, image: str, adapters: bool | None = None) -> None:
        """Remembers a gate; `take` is the way to one.

        Args:
            port: The model server's public port.
            image: The image the gate ran in.
            adapters: What its replacement is told about adapters: False when it read no list, True
                when it read its own, None when it is from before the lists had ports.
        """
        self.port = port
        self.image = image
        self.adapters = adapters
        self.name = ModelGate.container_name(port)
        self.aside = self.name + SUFFIX
        self.code = {path: path.read_bytes() for path in model_gate.GATE_DIR.glob("*.py")}

    @staticmethod
    def docker(*words: str) -> str | None:
        """Runs one Docker command; returns what it printed, None when it failed."""
        try:
            done = subprocess.run(["docker", *words], capture_output=True, text=True, check=False)
        except OSError:
            return None
        return (done.stdout or "").strip() if done.returncode == 0 else None

    @staticmethod
    def adapters_of(arguments: str) -> bool | None:
        """What a gate's replacement is told about adapters, from the gate's own arguments."""
        reads_own = True if model_gate.ADAPTER_LIST_FLAG in arguments else None
        return False if model_gate.BASE_ONLY_FLAG in arguments else reads_own

    @classmethod
    def take(cls, port: int) -> Self | None:
        """Stops the gate of a port and sets it aside.

        Returns:
            Self | None: The kept gate; None when there is none or Docker refused, and then the
            gate runs as before.
        """
        shape = "{{.Config.Image}} {{json .Args}}"
        found = cls.docker("inspect", "-f", shape, ModelGate.container_name(port))
        if not found:
            return None
        image, _, arguments = found.partition(" ")
        kept = cls(port, image, cls.adapters_of(arguments))
        cls.docker("rm", "-f", kept.aside)
        # Stopped before it is renamed: cut off in between, `server start` still finds it.
        if (
            cls.docker("stop", kept.name) is None
            or cls.docker("rename", kept.name, kept.aside) is None
        ):
            cls.docker("start", kept.name)
            return None
        return kept

    def drop(self) -> None:
        """Removes the kept gate, once the new one answers."""
        self.docker("rm", "-f", self.aside)

    def put_back(self) -> bool:
        """Puts the kept gate back in place of whatever replaced it.

        Returns:
            bool: Whether the port answers again, on this machine and to the network.
        """
        self.docker("rm", "-f", self.name)
        for path, code in self.code.items():
            path.write_bytes(code)
        self.docker("rename", self.aside, self.name)
        self.docker("start", self.name)
        until = time.monotonic() + model_gate.START_WAIT_S
        while not self.answers():
            if time.monotonic() >= until:
                return False
            time.sleep(LOOK_S)
        return True

    def answers(self) -> bool:
        """Tells whether the gate answers here and takes connections at the machine's addresses."""
        if ModelGate.probe(f"http://127.0.0.1:{self.port}", timeout=CONNECT_S) is None:
            return False
        return all(self.open_at(address) for address in AvahiBus.own_addresses())

    def open_at(self, address: str) -> bool:
        """Tells whether the port takes a connection at an address."""
        try:
            with socket.create_connection((address, self.port), CONNECT_S):
                return True
        except OSError:
            return False


__all__ = ["KeptModelGate"]
