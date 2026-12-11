"""Public-page lifecycle on a signed-in macOS primary."""

import argparse
import json
import os
import stat
import sys
from typing import Final

from dreamference.config.airgapped_resolver import AirgappedResolver
from dreamference.node.node_settings import ROLE_PRIMARY, NodeSettings
from dreamference.remote.remote_launchd import (
    CLOSE_TUNNEL,
    LABEL,
    LISTENER_LABEL,
    MACOS,
    STATE_ABSENT,
    RemoteLaunchd,
)
from dreamference.remote.remote_public_route import (
    NODE_HTTP_PORT,
    RemotePublicRoute,
)
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_first_notice import PublicWebFirstNotice
from dreamference.remote.remote_public_web_settings import PublicWebSettings
from dreamference.remote.remote_public_web_tunnel import PublicWebTunnel
from dreamference.remote.remote_settings import RemoteSettings

ACTIVATE_TUNNEL: Final[str] = "activate-tunnel"
AIRGAP_OFF: Final[str] = "off"
ROUTE_FILE: Final[str] = "mac-public-route"
MAX_ROUTE_BYTES: Final[int] = 512
MAX_REMOTE_SETTINGS_BYTES: Final[int] = 64 * 1024


def _read_private_record(name: str, limit: int) -> bytes:
    """Read one bounded, owner-only regular file from the same descriptor we validate."""
    fd = os.open(RemoteSettings.path(name), os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    try:
        info = os.fstat(fd)
        if info.st_uid != os.getuid() or info.st_mode != (stat.S_IFREG | 0o600):
            raise ValueError("unsafe public route settings")
        with os.fdopen(fd, "rb", closefd=False) as stream:
            data = stream.read(limit + 1)
        if len(data) > limit:
            raise ValueError("public route settings too large")
        return data
    finally:
        os.close(fd)


class MacPublicWebTunnel(PublicWebTunnel):
    """The two launch agents managed by the public-page switch."""

    @classmethod
    def command(cls, args: argparse.Namespace) -> int:
        """Configures the relay through the existing setup command or closes the local route."""
        if sys.platform != MACOS:
            return 2
        try:
            if args.public_command == CLOSE_TUNNEL:
                RemoteLaunchd.remove_tunnel()
                return 0
            if args.public_command == ACTIVATE_TUNNEL:
                return cls._activate(args)
            return cls._setup(args)
        except (OSError, PublicRouteError) as error:
            sys.stderr.write(f"The public route could not be updated: {error}\n")
            return 1

    @staticmethod
    def _setup(args: argparse.Namespace) -> int:
        if NodeSettings.role() != ROLE_PRIMARY:
            sys.stderr.write("Only a primary node can configure the public page.\n")
            return 1
        record = RemoteSettings.read() or {}
        box = args.box_name or record.get("dns_name")
        if not box or (record and record.get("dns_name") != box):
            sys.stderr.write("Name the primary's relay box with --box.\n")
            return 1
        ssh = args.ssh_to or record.get("ssh")
        RemoteSettings.path(ROUTE_FILE).unlink(missing_ok=True)
        code = RemotePublicRoute.setup_command(
            box, args.public_name, ssh_to=ssh, box_log=not args.no_box_log, yes=args.yes
        )
        if code == 0:
            RemoteSettings.write_private(ROUTE_FILE, f"{box}\n{args.public_name}\n")
        return code

    @staticmethod
    def configured_route() -> tuple[str, str] | None:
        """Reads the primary's private public-route record, independently of remote access."""
        try:
            data = _read_private_record(ROUTE_FILE, MAX_ROUTE_BYTES)
            box, public = data.decode("ascii").splitlines()
            return RemotePublicRoute.names(box, public)
        except (OSError, ValueError):
            return None

    @classmethod
    def box_name(cls) -> str | None:
        """Return the public route's box only if any remote-access settings agree."""
        route = cls.configured_route()
        if route is None:
            return None
        box, _ = route
        try:
            record = json.loads(_read_private_record("remote.json", MAX_REMOTE_SETTINGS_BYTES))
        except FileNotFoundError:
            return box  # Public-only setup needs no remote-access settings (PW-11).
        except (OSError, ValueError, RecursionError):
            return None
        return box if isinstance(record, dict) and record.get("dns_name") == box else None

    @classmethod
    def _configured(cls, box: str) -> bool:
        current = PublicWebSettings().read()
        return current is not None and cls.configured_route() == (box, current[0])

    @classmethod
    def _activate(cls, args: argparse.Namespace) -> int:
        # launchd may restart this job after a reboot, sleep, or a configuration change.
        # The saved plist alone never authorizes forwarding to a currently unowned port.
        if (
            NodeSettings.role() != ROLE_PRIMARY
            or not cls._configured(args.box)
            or AirgappedResolver.level() != AIRGAP_OFF
            or not PublicWebFirstNotice().accepted()
            or RemoteLaunchd.key_problem()
            or not RemoteLaunchd.owns_listener(NODE_HTTP_PORT)
        ):
            return 1
        if not args.challenge_only and not RemoteLaunchd.ready():
            return 1
        command = RemoteLaunchd.arguments(args.box, challenge_only=args.challenge_only)
        return os.execv(command[0], command)

    @classmethod
    def install(cls, dns_name: str) -> bool:
        """Starts the pair for the validated setting written by enable."""
        current = PublicWebSettings().read()
        return (
            current is not None
            and cls._configured(dns_name)
            and RemoteLaunchd.install(dns_name, current[0], challenge_only=True)
        )

    @classmethod
    def open_tls_route(cls, dns_name: str) -> bool:
        """Adds the TLS forward after the switch verified the listener's issued certificate."""
        if not RemoteLaunchd.ready() or RemoteLaunchd.key_problem():
            return False
        return RemoteLaunchd._install_jobs(((LABEL, RemoteLaunchd.render_plist(dns_name)),))

    @classmethod
    def remove(cls) -> bool:
        """Removes the launch agents, preserving a plist when bootout fails."""
        RemoteLaunchd.remove()
        return True

    @classmethod
    def enabled(cls) -> bool:
        """An unknown job state still requires an attempt to close the route."""
        return any(RemoteLaunchd.state(label) != STATE_ABSENT for label in (LABEL, LISTENER_LABEL))

    @classmethod
    def state(cls) -> str:
        """Reports reachability from the power, launchd, and listener observations."""
        power = RemoteLaunchd._run(["pmset", "-g", "log"])
        lines = RemoteLaunchd.status_lines(
            RemoteLaunchd.state(),
            RemoteLaunchd.asleep(power.stdout or ""),
            listener_state=RemoteLaunchd.state(LISTENER_LABEL),
            ready=power.returncode == 0 and RemoteLaunchd.ready(),
        )
        return "\n".join(lines)

    @classmethod
    def restart_listener(cls) -> bool:
        """Restarts only the public listener after issuance."""
        return (
            RemoteLaunchd._run(
                ["launchctl", "kickstart", "-k", f"{RemoteLaunchd.domain()}/{LISTENER_LABEL}"]
            ).returncode
            == 0
        )
