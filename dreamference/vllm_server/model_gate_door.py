"""The gate behind the primary's door, and the gate on this machine only (FRONTDOOR R9, R12, R14).

The door (`dreamference/node/cluster_door.py`) ends TLS on port 443 and passes a connection on
through a Unix socket only this user can open. Its first line says who the client is; the gate
then treats the connection as if that client had connected to it over HTTPS. Loopback TCP would not
do: there the gate takes the caller for a program on this machine.

With `--local-only` the model port listens on loopback and on the gateways of Docker's own
networks, from where this machine's containers call it, and no longer on the network. There it
speaks plain HTTP; the forge's own network gets HTTPS too, because the forge asks the sign-in's
issuer, an https URL (tracker #2813).

The first part needs Unix sockets: a gate on Windows has no door.

Runs inside the gate's container beside `model_gate_service.py`: standard library only.
"""

import asyncio
import contextlib
import importlib
import ipaddress
import re
import socket
import struct
import sys
from collections.abc import Awaitable, Callable
from pathlib import Path
from typing import Any, Final

try:
    port_claim = importlib.import_module("dreamference.config.port_claim")
except ImportError:
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    port_claim = importlib.import_module("port_claim")

# The first line of a connection from the door. `ragon-rs/web/src/door.rs` reads the same line.
GREETING: Final[str] = "RAGON-DOOR/1"
GREETING_LIMIT: Final[int] = 256
GREETING_TIMEOUT_S: Final[float] = 10.0
FINGERPRINT: Final[re.Pattern[str]] = re.compile(r"[0-9a-f]{64}")
# Below the folder of the gate's state its container may write to.
SOCKET_FOLDER: Final[str] = "runtime"
SOCKET_MODE: Final[int] = 0o600
# What `get_extra_info` answers for a connection from the door, beside its addresses.
DOOR_FINGERPRINT: Final[str] = "ragon_door_ca"
DOCKER_INTERFACE: Final[re.Pattern[str]] = re.compile(r"docker\d+|br-[0-9a-f]{12}")
SIOCGIFADDR: Final[int] = 0x8915
SIOCGIFNETMASK: Final[int] = 0x891B
LOOK_S: Final[float] = 5.0
# In the gate's state: which of Docker's gateways the forge asks the sign-in at.
FORGE_FILE: Final[str] = "forge.json"
FORGE_GATEWAY: Final[str] = "gateway"

Handler = Callable[[asyncio.StreamReader, asyncio.StreamWriter], Awaitable[None]]
# Serves an address and port for the callers of one network.
Opener = Callable[[tuple[str, int], str, Handler], Awaitable[asyncio.AbstractServer]]


class ModelGateDoor(asyncio.StreamWriter):
    """The writer of a connection from the door: it names the client, not the door."""

    def __init__(
        self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter, known: dict[str, Any]
    ) -> None:
        """Wraps `writer`; `known` replaces what it says about the connection."""
        super().__init__(
            writer.transport, writer.transport.get_protocol(), reader, asyncio.get_running_loop()
        )
        # Kept: a stream writer that is collected closes its transport.
        self.original = writer
        self.known = known

    def get_extra_info(self, name: str, default: Any = None) -> Any:  # noqa: ANN401 - as the base
        """Answers for the client's own connection to the door."""
        return self.known[name] if name in self.known else super().get_extra_info(name, default)

    @staticmethod
    def socket_path(state_dir: str | Path, port: int) -> Path:
        """Returns the socket the gate of `port` listens on for the door."""
        return Path(state_dir) / SOCKET_FOLDER / f"door-{port}.sock"

    @staticmethod
    def greeting(peer: tuple[str, int], own: tuple[str, int], fingerprint: str) -> bytes:
        """Returns the line the door starts a connection with.

        Args:
            peer: The client's address and port.
            own: The address and port it connected to.
            fingerprint: The SHA-256 of the authority's certificate the door serves.
        """
        return f"{GREETING} {peer[0]} {peer[1]} {own[0]} {own[1]} {fingerprint}\r\n".encode("ascii")

    @staticmethod
    def parse(line: bytes) -> dict[str, Any] | None:
        """Reads the door's line; None when it is not one."""
        try:
            word, peer, peer_port, own, own_port, fingerprint = (
                line.decode("ascii").removesuffix("\r\n").split(" ")
            )
            known = {
                "peername": (str(ipaddress.ip_address(peer)), int(peer_port)),
                "sockname": (str(ipaddress.ip_address(own)), int(own_port)),
                # The client's own hop is HTTPS: the door serves nothing else.
                "ssl_object": GREETING,
                # As `ModelGateTls.fingerprint` writes it, for the same field of the node's info.
                DOOR_FINGERPRINT: ":".join(
                    fingerprint[at : at + 2].upper() for at in range(0, len(fingerprint), 2)
                ),
            }
        except ValueError:
            return None
        if word != GREETING or not FINGERPRINT.fullmatch(fingerprint):
            return None
        return known

    @classmethod
    async def serve(cls, path: Path, handler: Handler, limit: int) -> asyncio.AbstractServer:
        """Listens for the door and hands each connection to the gate's own handler.

        Raises:
            OSError: When the socket cannot be made.
        """

        async def connected(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
            try:
                line = await asyncio.wait_for(reader.readuntil(b"\r\n"), GREETING_TIMEOUT_S)
            except (TimeoutError, OSError, asyncio.IncompleteReadError, asyncio.LimitOverrunError):
                line = b""
            known = cls.parse(line) if len(line) <= GREETING_LIMIT else None
            if known is None:
                writer.close()
                return
            await handler(reader, cls(reader, writer, known))

        server = await asyncio.start_unix_server(connected, path=str(path), limit=limit)
        path.chmod(SOCKET_MODE)
        return server

    # -- the model port on this machine only ---------------------------------------------------

    @staticmethod
    def docker_gateways() -> dict[str, str]:
        """Returns this machine's address on each of Docker's own networks, with that network."""
        import fcntl  # not on Windows, where the gate runs too and this is never asked

        found: dict[str, str] = {}
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
            for _, name in socket.if_nameindex():
                if not DOCKER_INTERFACE.fullmatch(name):
                    continue
                request = struct.pack("256s", name.encode())
                # A network without an address yet is looked at again in a moment.
                with contextlib.suppress(OSError):
                    address, mask = (
                        socket.inet_ntoa(fcntl.ioctl(probe.fileno(), code, request)[20:24])
                        for code in (SIOCGIFADDR, SIOCGIFNETMASK)
                    )
                    found[address] = f"{address}/{mask}"
        return found

    @classmethod
    async def follow_docker(
        cls,
        servers: dict[str, asyncio.AbstractServer],
        port: int,
        handler: Handler,
        opener: Opener,
        log: Callable[[str], None],
    ) -> None:
        """Serves the port on Docker's gateways as networks come and go, until cancelled.

        Only that network's own containers are served: a machine that routes to the gateway through
        this one is closed at once. `servers` has those that `follow` opened at the start.
        """
        told = ""
        try:
            while True:
                await asyncio.sleep(LOOK_S)
                why = await cls._taken(cls.follow(servers, port, handler, opener, log))
                if why and why != told:  # a gate that serves goes on
                    log(f"a network of Docker's does not reach this gate: {why}")
                told = why
        finally:
            for server in servers.values():
                server.close()

    @staticmethod
    async def _taken(following: Awaitable[None]) -> str:
        """Why this gate does not serve all of Docker's networks now, or "".

        Another program holds the port at one, or the look at the networks failed: what is served
        stays, and the next look tries again.
        """
        try:
            await following
        except OSError as error:  # also a `PortTakenError`
            return str(error)
        return ""

    @classmethod
    async def follow(
        cls,
        servers: dict[str, asyncio.AbstractServer],
        port: int,
        handler: Handler,
        opener: Opener,
        log: Callable[[str], None],
    ) -> None:
        """Brings `servers` in line with the gateways there are now.

        Raises:
            PortTakenError: Another program holds the port at one of them; the others are served.
        """
        taken: OSError | None = None
        now = cls.docker_gateways()
        for address in [held for held in servers if held not in now]:
            servers.pop(address).close()
        for address in [found for found in now if found not in servers]:
            served = cls.only_from(now[address], handler)
            try:
                with port_claim.PortClaim.named(port):
                    servers[address] = await opener((address, port), now[address], served)
            except port_claim.PortTakenError as error:
                taken = error
            except OSError:
                continue  # An address that is not there yet is tried again in a moment.
            else:
                log(f"also on {address}:{port} for this machine's containers")
        if taken is not None:
            raise taken

    @staticmethod
    def inside(network: str, peer: str) -> bool:
        """Whether a caller's address is in a network."""
        return ipaddress.ip_address(peer) in ipaddress.ip_network(network, strict=False)

    @classmethod
    def only_from(cls, network: str, handler: Handler) -> Handler:
        """Returns `handler` for the callers of one network; any other caller is closed."""

        async def checked(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
            peer = writer.get_extra_info("peername")
            if peer and cls.inside(network, peer[0]):
                await handler(reader, writer)
            else:
                writer.close()

        return checked
