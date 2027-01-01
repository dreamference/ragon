"""Sets the primary's door up on a machine, shows its state and closes the old model port.

Port 443 belongs to root, so the one administrator step of the installer (OP19) writes two system
units: `ragon-door.socket`, in which systemd itself listens on 443, and `ragon-door.service`, which
runs the door (`cluster_door.py`) as the node's user and gets the socket handed over. The same step
installs the root helper, which keeps the authority that signs the door's certificate.

`python -P -m dreamference.node.cluster_door_setup` is that step, run as root through sudo;
`ragon-admin node door --install` starts it and `sudo ragon-admin node prepare` includes it.
"""

import contextlib
import http.client
import json
import os
import signal
import socket
import ssl
import subprocess
import sys
import time
from collections.abc import Callable
from pathlib import Path
from typing import Final

from dreamference.config.ports import DEFAULT_MODEL_PORT, DOOR_PORT
from dreamference.config.unit_log_directives import UnitLogDirectives
from dreamference.node.avahi_bus import AvahiBus
from dreamference.node.cluster_door import ClusterDoor
from dreamference.node.cluster_name import DOMAIN, ClusterName
from dreamference.node.cluster_name_publisher import PUBLISHED, TAKEN, ClusterNamePublisher
from dreamference.node.cluster_tls import TRUST_FILE, ClusterTls, ClusterTlsError
from dreamference.node.kept_model_gate import KeptModelGate
from dreamference.node.node_settings import NodeSettings
from dreamference.vllm_server.model_gate import LOCAL_ONLY_SETTING, ModelGate
from dreamference.vllm_server.model_gate_service import CA_PATH, INFO_PATH
from dreamference.vllm_server.model_gate_tls import CA_CERT, ModelGateTls

try:  # POSIX only: the door is a Linux service, so on Windows its account lookups fail there, not at import
    import pwd
except ImportError:  # pragma: no cover
    pwd = None  # type: ignore[assignment]

SOCKET_UNIT: Final[str] = "ragon-door.socket"
SERVICE_UNIT: Final[str] = "ragon-door.service"
MODULE: Final[str] = "dreamference.node.cluster_door"
SETUP_MODULE: Final[str] = "dreamference.node.cluster_door_setup"
HEADER: Final[str] = (
    "# Written by `sudo ragon-admin node prepare` (specs/DREAMFERENCE_FRONTDOOR.md).\n"
)
NODE_SETTINGS: Final[str] = ".config/dreamference/node-advertise.json"
ROOT_USER: Final[str] = "root"
ACTIVE: Final[str] = "active"
HTTP_OK: Final[int] = 200
ANSWER_S: Final[float] = 10.0
SYSTEMCTL_S: Final[float] = 60.0
# The first certificate is made by the door itself, seconds after its first start.
FIRST_ANSWER_S: Final[float] = 90.0
# Once the door answers, its name is on the network within seconds or not at all.
NAME_S: Final[float] = 30.0
# What `install` returns when only another name helps; the installer then asks for one (OP20).
NAME_NEEDED: Final[int] = 3
LOOK_S: Final[float] = 1.0
FOLLOWS: Final[str] = "The door is on the primary; this machine follows another one."
FORBIDDEN_IN_UNIT: Final[tuple[str, ...]] = ("\n", '"', "\\", "%", "$")


class ClusterDoorSetup:
    """The door's units, its state and the closing of the old model port."""

    unit_dir: Path = Path("/etc/systemd/system")

    # -- the administrator's step ----------------------------------------------------------------

    @classmethod
    def units(cls, user: str) -> dict[str, str]:
        """Returns the text of both units.

        Args:
            user: The account the node runs as.

        Raises:
            ValueError: When a path or name cannot stand in a unit file.
        """
        for word in (user, sys.executable):
            if any(sign in word for sign in FORBIDDEN_IN_UNIT):
                raise ValueError(f"cannot stand in a unit file: {word!r}")
        # Units an uninstall could not remove: the socket does not take the port at a boot, and the
        # service ends. `ConditionPathExists` would not end it: a service that systemd is restarting
        # is only tried again later, while a failed `ExecCondition` stops `Restart=always`.
        return {
            SOCKET_UNIT: HEADER
            + "[Unit]\nDescription=Ragon: the cluster's door, port 443\n"
            + f"ConditionPathExists={sys.executable}\n\n"
            + f"[Socket]\nListenStream={DOOR_PORT}\nBindIPv6Only=both\nNoDelay=true\n"
            + "KeepAlive=true\nKeepAliveTimeSec=60\n"
            + "Backlog=1024\n\n[Install]\nWantedBy=sockets.target\n",
            SERVICE_UNIT: HEADER
            + "[Unit]\nDescription=Ragon: the cluster's door\n"
            + f"Requires={SOCKET_UNIT}\nAfter={SOCKET_UNIT} network.target\n"
            + "StartLimitIntervalSec=0\n\n"
            + f"[Service]\n{UnitLogDirectives.block('fleet', system=True)}User={user}\n"
            + f'ExecCondition=/usr/bin/test -x "{sys.executable}"\n'
            # Never without -P: the service must not import what lies in its working folder.
            + f'ExecStart="{sys.executable}" -P -m {MODULE}\n'
            + "Environment=PYTHONUNBUFFERED=1\nRestart=always\nRestartSec=2\nUMask=0077\n"
            + "MemoryMax=512M\nLimitNOFILE=65536\nTimeoutStopSec=15\n\n[Install]\nWantedBy=multi-user.target\n",
        }

    @classmethod
    def installed(cls, user: str) -> bool:
        """Tells whether both units are as this release writes them and the socket listens."""
        try:
            same = all(
                (cls.unit_dir / name).read_text() == text for name, text in cls.units(user).items()
            )
        except (OSError, ValueError):
            return False
        return same and all(cls.state(unit) == ACTIVE for unit in (SOCKET_UNIT, SERVICE_UNIT))

    @classmethod
    def missing(cls, user: str) -> bool:
        """Tells root whether `user`'s machine is to have a door and lacks it or a current helper."""
        settings = Path(pwd.getpwnam(user).pw_dir, NODE_SETTINGS)
        try:
            follows = json.loads(settings.read_text()).get("primary")
        except (OSError, ValueError, AttributeError):
            follows = None
        return not follows and (not cls.installed(user) or cls.helper_outdated())

    @classmethod
    def command(cls) -> list[str]:
        """Returns the administrator's step, to be run as root for the user who runs sudo."""
        return [sys.executable, "-P", "-m", SETUP_MODULE]

    @classmethod
    def install_as_root(cls) -> int:
        """Writes and starts the units and installs the root helper, for `SUDO_USER`.

        The units are enabled last. A door that could not start leaves none behind: at the next boot
        its socket would come first and take the port from the program that holds it now.

        Returns:
            int: 0 when the door listens.
        """
        from dreamference.cli.host_root_helper_cmds import HostRootHelperCommand

        user = os.environ.get("SUDO_USER", "")
        if os.geteuid() != 0 or not user or user == ROOT_USER:
            cls._say("❌ The door is set up with sudo from the node's own account.")
            return 1
        # The node's settings are the user's, not root's; so is everything this step reads.
        os.environ["HOME"] = pwd.getpwnam(user).pw_dir
        if not ClusterDoor.open_here():
            cls._say(FOLLOWS)
            return 0
        if HostRootHelperCommand.install() != 0:
            return 1
        # A door that runs already stays when its refresh fails; only a new one is taken down.
        was_open = cls.state(SOCKET_UNIT) == ACTIVE
        try:
            for name, text in cls.units(user).items():
                path = cls.unit_dir / name
                staging = path.with_name(f".{name}.tmp")
                staging.write_text(text)
                staging.chmod(0o644)
                staging.replace(path)
        except (OSError, ValueError) as error:
            cls._say(f"❌ The door's units could not be written: {error}")
            cls._give_up(was_open)
            return 1
        for words in (
            ("daemon-reload",),
            ("start", SOCKET_UNIT),
            ("restart", SERVICE_UNIT),
            ("enable", SOCKET_UNIT, SERVICE_UNIT),
        ):
            done = cls.systemctl(*words)
            if done.returncode != 0:
                cls._say(f"❌ systemctl {' '.join(words)}: {(done.stderr or '').strip()}")
                if words == ("start", SOCKET_UNIT):
                    cls._say(
                        f"   `sudo ss -ltnp 'sport = :{DOOR_PORT}'` shows what holds the port."
                    )
                cls._give_up(was_open)
                return 1
        cls._say(f"✅ The door listens on port {DOOR_PORT}.")
        return 0

    @classmethod
    def _give_up(cls, was_open: bool) -> None:
        """Takes down a door that never ran; says that one which did is still there."""
        if was_open:
            cls._say("   The door that was running stays in place.")
        else:
            cls._take_down()

    @classmethod
    def _take_down(cls) -> None:
        """Stops, disables and deletes both units, as root."""
        cls.systemctl("disable", "--now", SOCKET_UNIT, SERVICE_UNIT)
        for name in (SOCKET_UNIT, SERVICE_UNIT):
            with contextlib.suppress(OSError):
                (cls.unit_dir / name).unlink(missing_ok=True)
        cls.systemctl("daemon-reload")
        cls.systemctl("reset-failed", SOCKET_UNIT, SERVICE_UNIT)

    @classmethod
    def removal(cls) -> list[list[str]]:
        """Returns root's commands that remove the door. They need nothing of Ragon's."""
        return [
            ["systemctl", "disable", "--now", SOCKET_UNIT, SERVICE_UNIT],
            ["rm", "-f", *(str(cls.unit_dir / name) for name in (SOCKET_UNIT, SERVICE_UNIT))],
            ["systemctl", "daemon-reload"],
        ]

    @classmethod
    def remove(cls, *, yes: bool = False) -> int:
        """Stops the door and removes its units, through sudo unless this is root.

        Args:
            yes: Never wait for a password.

        Returns:
            int: 0 when no door is left.
        """
        from dreamference.node.node_advertiser import NodeAdvertiser

        if not any((cls.unit_dir / name).exists() for name in (SOCKET_UNIT, SERVICE_UNIT)):
            return 0
        for command in cls.removal():
            if not NodeAdvertiser.run_privileged(command, "close the door", yes=yes):
                by_hand = " && ".join("sudo " + " ".join(words) for words in cls.removal())
                cls._say(
                    f"❌ The door still holds port {DOOR_PORT}. This removes it:\n   {by_hand}"
                )
                return 1
        if ModelGate.local_only():
            NodeSettings.write_value(LOCAL_ONLY_SETTING, None)
            cls._say("The model port opens to the network again at the next `server start`.")
        cls._say(f"The door is gone; port {DOOR_PORT} is free.")
        return 0

    # -- the user's commands ---------------------------------------------------------------------

    @classmethod
    def install(cls, *, yes: bool = False, name: str | None = None) -> int:
        """Sets the door up, or restarts it with the code of now when its units are in place.

        Args:
            yes: Never wait for a password.
            name: The cluster's new name; the one it has unless given.

        Returns:
            int: 0 when the door answers and the network leads to it by the cluster's name, or when
            this machine is not to have one; `NAME_NEEDED` when another name has to be chosen.
        """
        from dreamference.node.node_advertiser import NodeAdvertiser

        if os.geteuid() == 0 and (user := os.environ.get("SUDO_USER")):
            # The node's settings are the user's, not root's.
            os.environ["HOME"] = pwd.getpwnam(user).pw_dir
        if not ClusterDoor.open_here():
            cls._say(FOLLOWS)
            return 0
        if name is not None:
            try:
                ClusterName.set(name)
                cls._tell_nodes()
            except ValueError as error:
                cls._say(f"❌ {error}")
                return NAME_NEEDED
        if not NodeAdvertiser.avahi_installed() and not NodeAdvertiser.run_privileged(
            ["apt-get", "install", "-y", "avahi-daemon"],
            "install Avahi, which puts the cluster's name on the network",
            yes=yes,
        ):
            cls._say("❌ Without Avahi no machine finds the door by its name; it was not opened.")
            return 1
        running = os.geteuid() != 0 and cls.installed(pwd.getpwuid(os.getuid()).pw_name)
        if running:
            cls.restart()
        # Running door units say nothing about the root helper, so it is looked at on its own.
        purpose = "refresh the root helper" if running else "open the cluster's door"
        if (not running or cls.helper_outdated()) and not NodeAdvertiser.run_privileged(
            cls.command(), purpose, yes=yes
        ):
            return 1
        return cls.opened()

    @staticmethod
    def helper_outdated() -> bool:
        """Whether the root helper has to be installed: absent, old, or sudo does not run it."""
        from dreamference.vllm_server.host_root_helper import HostRootHelper

        status = HostRootHelper.status()
        # Root runs any helper, so there the missing drop-in shows only as `sudoers` False.
        return status["current"] is not True or status["sudoers"] is False or not status["works"]

    @staticmethod
    def _tell_nodes() -> None:
        """Puts the new name where a machine that joins reads it (`/ragon/v1/info`)."""
        from dreamference.vllm_server.model_gate import GATE_DIR, ModelGate

        if GATE_DIR.is_dir():
            ModelGate.write_node_info()

    @classmethod
    def opened(cls) -> int:
        """Waits for the door and its name; returns what `install` does."""
        # The door's own route: the first install has no gate to answer yet.
        problem = cls._wait(lambda: cls.problem(path=CA_PATH), FIRST_ANSWER_S)
        if problem is not None:
            cls._say(f"❌ The door does not answer: {problem}")
            return 1
        problem = cls._wait(lambda: None if cls.taken() else cls.name_problem(), NAME_S)
        if cls.taken():
            cls._say(f"❌ {cls.taken()}")
            return NAME_NEEDED
        if problem is not None:
            cls._say(f"❌ The door is open, but not by its name: {problem}")
            return 1
        cls._say(f"✅ The door is open: https://{ClusterName.host()}")
        return 0

    @staticmethod
    def _wait(look: Callable[[], str | None], seconds: float) -> str | None:
        """Looks until nothing is wrong or the time is over; returns what still is."""
        until = time.monotonic() + seconds
        while (problem := look()) is not None and time.monotonic() < until:
            time.sleep(LOOK_S)
        return problem

    @classmethod
    def name_problem(cls) -> str | None:
        """Tells why the network does not lead to this machine by the cluster's name.

        `problem` alone cannot tell: it asks the door of this machine, wherever the name leads.

        Returns:
            str | None: What is wrong; None when the door holds the name and the network says so.
        """
        host = ClusterName.host()
        try:
            address = ClusterName.address(ClusterName.label())
        except OSError as error:
            return f"Avahi could not be asked for {host}: {error}"
        if address is not None and address not in AvahiBus.own_addresses():
            return f"{host} leads to another machine ({address})"
        said = ClusterNamePublisher.read_state()
        if address is not None and (said.get("name"), said.get("state")) == (host, PUBLISHED):
            return None
        detail = said.get("detail") if said.get("name") == host else None
        return f"{host} is not on the network{f' ({detail})' if detail else ''}"

    @classmethod
    def taken(cls) -> str | None:
        """Says that another machine or program has the name, and what to do; None when none has."""
        said = ClusterNamePublisher.read_state()
        host = ClusterName.host()
        if (said.get("name"), said.get("state")) != (host, TAKEN):
            return None
        own = ClusterName.names()[1:2]
        return (
            f"The name {host} is taken: {said.get('detail', '')}.\n"
            "   Choose another one: `ragon-admin node door --install --name <name>`"
            + (f"\n   This machine still answers at https://{own[0]}" if own else "")
        )

    @classmethod
    def restart(cls) -> None:
        """Ends the running door, which is this user's own process; systemd starts it again.

        A door that is still there after `ANSWER_S` is killed: a certificate it is just getting can
        hold it for a minute, and the unit's time limit counts only when systemd stops the door.
        """
        found = cls.systemctl("show", "-p", "MainPID", "--value", SERVICE_UNIT)
        pid = (found.stdout or "").strip()
        if pid.isdecimal() and int(pid) > 1:
            try:
                os.kill(int(pid), signal.SIGTERM)
            except OSError as error:
                cls._say(f"⚠️  The door was not restarted: {error}")
                return
            # What it still says of the name on its way out is not the new one's.
            if cls._wait(lambda: pid if Path("/proc", pid).exists() else None, ANSWER_S):
                with contextlib.suppress(OSError):
                    os.kill(int(pid), signal.SIGKILL)
                cls._wait(lambda: pid if Path("/proc", pid).exists() else None, ANSWER_S)

    @classmethod
    def problem(cls, path: str = INFO_PATH) -> str | None:
        """Asks the door as a client would: by the cluster's name, trusting only its authority.

        Args:
            path: The gate's own route, or one the door answers itself.

        Returns:
            str | None: What is wrong; None when it answers.
        """
        trust = ClusterTls.directory() / TRUST_FILE
        if not trust.is_file():
            return "this cluster has no certificates yet"
        try:
            context = ssl.create_default_context(cafile=str(trust))
            # The trust file holds revocations too, which only the links between nodes check.
            with (
                socket.create_connection(("127.0.0.1", DOOR_PORT), ANSWER_S) as raw,
                context.wrap_socket(raw, server_hostname=ClusterName.host()) as secured,
            ):
                asked = f"GET {path} HTTP/1.1\r\nHost: {ClusterName.host()}\r\n\r\n"
                secured.sendall(asked.encode("ascii"))
                answer = http.client.HTTPResponse(secured)
                answer.begin()
                if answer.status == HTTP_OK:
                    return None
                return f"it answered {answer.status} {answer.reason}"
        except (OSError, http.client.HTTPException) as error:
            return str(error) or type(error).__name__

    @classmethod
    def close_model_port(cls) -> int:
        """Closes the model port to the network for good: THE step after which clients need the door.

        #1109 and #1126 call it once every client goes through the door. It does nothing while the
        door does not answer or the network does not lead to it by the cluster's name. When the new
        gate does not answer, the one from before comes back with its image and arguments. The gate
        restarts, so answers it is giving end; the model stays loaded. This machine and its
        containers still reach the port.

        Returns:
            int: 0 when the port is closed.
        """
        if not ClusterDoor.open_here():
            cls._say("❌ This machine follows another primary; its model port is not the door's.")
            return 1
        problem = cls.problem() or cls.name_problem()
        if problem is not None:
            cls._say(
                f"❌ The model port stays open, because clients do not reach the door: {problem}"
            )
            return 1
        if ModelGate.local_only():
            cls._say("The model port is closed to the network already.")
            code = 0
        else:
            with ModelGate.changing():  # Set aside, the gate still needs the units all share.
                code = cls._replace_gate()
        if code == 0:
            from dreamference.forge.forge_service import ForgeService

            # This machine's forge asks the sign-in at an address fixed at its start.
            ForgeService.rebind()
        return code

    @classmethod
    def _replace_gate(cls) -> int:
        """Starts the gate with its port closed, or puts the one from before back."""
        from dreamference.node.node_advertiser import NodeAdvertiser

        port = NodeAdvertiser.model_port()
        kept = KeptModelGate.take(port)
        if kept is None:
            cls._say(f"❌ The model port stays as it is: no gate on port {port} could be replaced.")
            return 1
        closed = False
        try:
            NodeSettings.write_value(LOCAL_ONLY_SETTING, True)
            closed = ModelGate.start(port, kept.image, kept.adapters) and (
                cls._wait(cls.problem, ANSWER_S) is None
            )
        finally:
            if closed:
                kept.drop()
            else:
                NodeSettings.write_value(LOCAL_ONLY_SETTING, None)
                cls._say("❌ The gate did not start with its port closed.")
                cls._say(
                    f"   The gate from before answers on port {port} again."
                    if kept.put_back()
                    else f"   The gate from before did not come back either: port {port} does not "
                    "answer. `ragon-admin server start` starts the model server again."
                )
        if not closed:
            return 1
        cls._say(f"✅ Port {port} now answers this machine only; clients use the door.")
        return 0

    @classmethod
    def status(cls) -> int:
        """Prints the door's state; changes nothing.

        Returns:
            int: 0 when the door answers under the cluster's name, or this machine has none.
        """
        if not ClusterDoor.open_here():
            follows = NodeSettings.pinned_primary() or NodeSettings.primary_name()
            cls._say(f"No door here: this machine follows {follows}.")
            return 0
        problem = cls.problem()
        cls._say(f"Door:       {'open' if problem is None else f'closed ({problem})'}")
        cls._say(f"Port {DOOR_PORT}:   {cls.state(SOCKET_UNIT) or 'unknown'} ({SOCKET_UNIT})")
        try:
            ClusterTls.authority_pem()
            cls._say("Authority:  this cluster's own")
        except ClusterTlsError as error:
            cls._say(f"Authority:  {error}")
        name = ClusterNamePublisher.read_state()
        current = name if name.get("name") == ClusterName.host() else {}
        detail = f" ({current['detail']})" if current.get("detail") else ""
        cls._say(
            f"Name:       {ClusterName.host()} {current.get('state', 'not published')}{detail}"
        )
        lost = cls.taken() or cls.name_problem()
        if lost is not None:
            cls._say(f"❌ {lost}")
        cls._say(
            "Model port: "
            + ("this machine only" if ModelGate.local_only() else "open to the network, as before")
        )
        return 0 if problem is None and lost is None else 1

    # -- readings --------------------------------------------------------------------------------

    @staticmethod
    def systemctl(*words: str) -> subprocess.CompletedProcess[str]:
        """Runs `systemctl` for the system's own units, a seam for the tests."""
        try:
            return subprocess.run(
                ["systemctl", *words],
                capture_output=True,
                text=True,
                timeout=SYSTEMCTL_S,
                check=False,
                stdin=subprocess.DEVNULL,
            )
        except (OSError, subprocess.SubprocessError) as error:
            return subprocess.CompletedProcess(["systemctl", *words], 1, "", str(error))

    @classmethod
    def state(cls, unit: str) -> str:
        """Returns `active`, `failed`, `inactive` or what else systemd says of a unit."""
        return (cls.systemctl("is-active", unit).stdout or "").strip()

    @classmethod
    def client_address(cls) -> tuple[str | None, str | None]:
        """Tells where other computers reach this machine's API, without `/v1` (R14).

        That is the cluster's name while the door listens. A machine without a door, such as a Mac
        or one not prepared yet, still serves clients on its model port.

        Returns:
            tuple[str | None, str | None]: The address and None; or None and the reason, while it
                is not confirmed that the name leads to this machine: whoever followed it could
                trust another machine and send it their key.
        """
        if ClusterDoor.open_here() and cls.state(SOCKET_UNIT) == ACTIVE:
            lost = cls.taken() or cls.name_problem()
            return (None, lost) if lost else (f"https://{ClusterName.host()}", None)
        return f"https://{socket.gethostname()}{DOMAIN}:{DEFAULT_MODEL_PORT}", None

    @classmethod
    def client_authority(cls, address: str) -> bytes | None:
        """Returns the authority other computers trust at `client_address`, as `CA_PATH` serves it.

        It is read from this machine's own files, so a client can tell it from the authority of
        another machine that answers at the same name. None when this machine has none.
        """
        try:
            if address == f"https://{ClusterName.host()}":
                return ClusterTls.authority_pem().encode()
            return (ModelGateTls.directory() / CA_CERT).read_bytes()
        except (ClusterTlsError, OSError):
            return None

    @staticmethod
    def _say(text: str) -> None:
        sys.stdout.write(text + "\n")
        sys.stdout.flush()


__all__ = ["DOOR_PORT", "SERVICE_UNIT", "SOCKET_UNIT", "ClusterDoorSetup"]

if __name__ == "__main__":
    sys.exit(ClusterDoorSetup.install_as_root())
