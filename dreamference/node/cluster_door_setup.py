"""Sets the primary's door up on a machine, shows its state and closes the old model port.

Port 443 belongs to root, so the one administrator step of the installer (OP19) writes two system
units: `ragon-door.socket`, in which systemd itself listens on 443, and `ragon-door.service`, which
runs the door (`cluster_door.py`) as the node's user and gets the socket handed over. The same step
installs the root helper, which keeps the authority that signs the door's certificate.

`python -P -m dreamference.node.cluster_door_setup` is that step, run as root through sudo;
`ragon-admin node door --install` starts it and `sudo ragon-admin node prepare` includes it.
"""

import http.client
import json
import os
import pwd
import signal
import socket
import ssl
import subprocess
import sys
import time
from pathlib import Path
from typing import Final

from dreamference.config.unit_log_directives import UnitLogDirectives
from dreamference.node.cluster_door import ClusterDoor
from dreamference.node.cluster_name import ClusterName
from dreamference.node.cluster_name_publisher import PUBLISHED, TAKEN, ClusterNamePublisher
from dreamference.node.cluster_tls import TRUST_FILE, ClusterTls, ClusterTlsError
from dreamference.node.node_settings import NodeSettings
from dreamference.vllm_server.model_gate import LOCAL_ONLY_SETTING, ModelGate
from dreamference.vllm_server.model_gate_service import CA_PATH, INFO_PATH

DOOR_PORT: Final[int] = 443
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
REMOVE: Final[str] = "--remove"
ANSWER_S: Final[float] = 10.0
SYSTEMCTL_S: Final[float] = 60.0
# The first certificate is made by the door itself, seconds after its first start.
FIRST_ANSWER_S: Final[float] = 90.0
LOOK_S: Final[float] = 1.0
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
        return {
            SOCKET_UNIT: HEADER
            + "[Unit]\nDescription=Ragon: the cluster's door, port 443\n\n"
            + f"[Socket]\nListenStream={DOOR_PORT}\nBindIPv6Only=both\nNoDelay=true\n"
            + "Backlog=1024\n\n[Install]\nWantedBy=sockets.target\n",
            SERVICE_UNIT: HEADER
            + "[Unit]\nDescription=Ragon: the cluster's door\n"
            + f"Requires={SOCKET_UNIT}\nAfter={SOCKET_UNIT} network.target\n"
            + "StartLimitIntervalSec=0\n\n"
            + f"[Service]\n{UnitLogDirectives.block('fleet', system=True)}User={user}\n"
            # Never without -P: the service must not import what lies in its working folder.
            + f'ExecStart="{sys.executable}" -P -m {MODULE}\n'
            + "Environment=PYTHONUNBUFFERED=1\nRestart=always\nRestartSec=2\nUMask=0077\n"
            + "MemoryMax=512M\nTimeoutStopSec=15\n\n[Install]\nWantedBy=multi-user.target\n",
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
        """Tells root whether `user`'s machine is to have a door and has none yet."""
        settings = Path(pwd.getpwnam(user).pw_dir, NODE_SETTINGS)
        try:
            follows = json.loads(settings.read_text()).get("primary")
        except (OSError, ValueError, AttributeError):
            follows = None
        return not follows and not cls.installed(user)

    @classmethod
    def command(cls) -> list[str]:
        """Returns the administrator's step, to be run as root for the user who runs sudo."""
        return [sys.executable, "-P", "-m", SETUP_MODULE]

    @classmethod
    def install_as_root(cls) -> int:
        """Writes and starts the units and installs the root helper, for `SUDO_USER`.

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
            cls._say("The door is on the primary; this machine follows another one.")
            return 0
        if HostRootHelperCommand.install() != 0:
            return 1
        try:
            for name, text in cls.units(user).items():
                path = cls.unit_dir / name
                staging = path.with_name(f".{name}.tmp")
                staging.write_text(text)
                staging.chmod(0o644)
                staging.replace(path)
        except (OSError, ValueError) as error:
            cls._say(f"❌ The door's units could not be written: {error}")
            return 1
        for words in (
            ("daemon-reload",),
            ("enable", SOCKET_UNIT, SERVICE_UNIT),
            ("start", SOCKET_UNIT),
            ("restart", SERVICE_UNIT),
        ):
            done = cls.systemctl(*words)
            if done.returncode != 0:
                cls._say(f"❌ systemctl {' '.join(words)}: {(done.stderr or '').strip()}")
                if SOCKET_UNIT in words:
                    cls._say(
                        f"   `sudo ss -ltnp 'sport = :{DOOR_PORT}'` shows what holds the port."
                    )
                return 1
        cls._say(f"✅ The door listens on port {DOOR_PORT}.")
        return 0

    @classmethod
    def remove(cls, *, yes: bool = False) -> int:
        """Stops the door and removes its units, through sudo unless this is root.

        Args:
            yes: Never wait for a password.

        Returns:
            int: 0 when no door is left.
        """
        if not any((cls.unit_dir / name).exists() for name in (SOCKET_UNIT, SERVICE_UNIT)):
            return 0
        if os.geteuid() != 0:
            from dreamference.node.node_advertiser import NodeAdvertiser

            command = [*cls.command(), REMOVE]
            return 0 if NodeAdvertiser.run_privileged(command, "close the door", yes=yes) else 1
        cls.systemctl("disable", "--now", SOCKET_UNIT, SERVICE_UNIT)
        try:
            for name in (SOCKET_UNIT, SERVICE_UNIT):
                (cls.unit_dir / name).unlink(missing_ok=True)
        except OSError as error:
            cls._say(f"❌ {error}")
            return 1
        cls.systemctl("daemon-reload")
        cls._say(f"The door is gone; port {DOOR_PORT} is free.")
        return 0

    # -- the user's commands ---------------------------------------------------------------------

    @classmethod
    def install(cls, *, yes: bool = False) -> int:
        """Sets the door up, or restarts it with the code of now when its units are in place.

        Args:
            yes: Never wait for a password.

        Returns:
            int: 0 when the door answers, or when this machine is not to have one.
        """
        from dreamference.node.node_advertiser import NodeAdvertiser

        if not ClusterDoor.open_here():
            cls._say("The door is on the primary; this machine follows another one.")
            return 0
        if os.geteuid() == 0:
            return cls.install_as_root()
        if cls.installed(pwd.getpwuid(os.getuid()).pw_name):
            cls.restart()
        elif not NodeAdvertiser.run_privileged(cls.command(), "open the cluster's door", yes=yes):
            return 1
        until = time.monotonic() + FIRST_ANSWER_S
        # The door's own route: the first install has no gate to answer yet.
        while (problem := cls.problem(path=CA_PATH)) is not None:
            if time.monotonic() >= until:
                cls._say(f"❌ The door does not answer: {problem}")
                return 1
            time.sleep(LOOK_S)
        cls._say(f"✅ The door is open: https://{ClusterName.host()}")
        return 0

    @classmethod
    def restart(cls) -> None:
        """Ends the running door, which is this user's own process; systemd starts it again."""
        found = cls.systemctl("show", "-p", "MainPID", "--value", SERVICE_UNIT)
        pid = (found.stdout or "").strip()
        if pid.isdecimal() and int(pid) > 1:
            try:
                os.kill(int(pid), signal.SIGTERM)
            except OSError as error:
                cls._say(f"⚠️  The door was not restarted: {error}")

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
        door does not answer, and takes itself back when the gate does not come up again. The
        gate restarts, so answers it is giving end; the model stays loaded. This machine and its
        containers still reach the port.

        Returns:
            int: 0 when the port is closed.
        """
        from dreamference.node.node_advertiser import NodeAdvertiser

        if not ClusterDoor.open_here():
            cls._say("❌ This machine follows another primary; its model port is not the door's.")
            return 1
        problem = cls.problem()
        if problem is not None:
            cls._say(f"❌ The model port stays open, because the door does not answer: {problem}")
            return 1
        if ModelGate.local_only():
            cls._say("The model port is closed to the network already.")
            return 0
        port = NodeAdvertiser.model_port()
        NodeSettings.write_value(LOCAL_ONLY_SETTING, True)
        if ModelGate.restart(port) is False or cls._answers_late() is not None:
            NodeSettings.write_value(LOCAL_ONLY_SETTING, None)
            ModelGate.restart(port)
            cls._say("❌ The gate did not start with its port closed; the port is open again.")
            return 1
        cls._say(f"✅ Port {port} now answers this machine only; clients use the door.")
        return 0

    @classmethod
    def _answers_late(cls) -> str | None:
        until = time.monotonic() + ANSWER_S
        while (problem := cls.problem()) is not None and time.monotonic() < until:
            time.sleep(LOOK_S)
        return problem

    @classmethod
    def status(cls) -> int:
        """Prints the door's state; changes nothing.

        Returns:
            int: 0 when the door answers under the cluster's name, or this machine has none.
        """
        if not ClusterDoor.open_here():
            cls._say(f"No door here: this machine follows {NodeSettings.pinned_primary()}.")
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
        own = ClusterName.names()[1:2]
        if current.get("state") == TAKEN and own:
            cls._say(f"            this machine still answers at {own[0]}")
        cls._say(
            "Model port: "
            + ("this machine only" if ModelGate.local_only() else "open to the network, as before")
        )
        return 0 if problem is None and current.get("state") == PUBLISHED else 1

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

    @staticmethod
    def _say(text: str) -> None:
        sys.stdout.write(text + "\n")
        sys.stdout.flush()


__all__ = ["DOOR_PORT", "SERVICE_UNIT", "SOCKET_UNIT", "ClusterDoorSetup"]

if __name__ == "__main__":
    sys.exit(
        ClusterDoorSetup.remove()
        if sys.argv[1:] == [REMOVE]
        else ClusterDoorSetup.install_as_root()
    )
