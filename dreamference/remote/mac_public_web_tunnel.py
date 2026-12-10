"""Public-page lifecycle on a signed-in macOS primary."""

import argparse
import hashlib
import json
import os
import stat
import sys
import time
from pathlib import Path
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
    NODE_PUBLIC_PORT,
    RemotePublicRoute,
)
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_first_notice import PublicWebFirstNotice
from dreamference.remote.remote_public_web_settings import PublicWebSettings
from dreamference.remote.remote_public_web_tunnel import PublicWebTunnel
from dreamference.remote.remote_settings import RemoteSettings

ACTIVATE_TUNNEL: Final[str] = "activate-tunnel"
AIRGAP_OFF: Final[str] = "off"
MAX_RECEIPT: Final[int] = 1024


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
        if record.get("public_route_ready"):
            RemoteSettings.write({**record, "public_route_ready": False})
        code = RemotePublicRoute.setup_command(
            box, args.public_name, ssh_to=ssh, box_log=not args.no_box_log, yes=args.yes
        )
        if code == 0:
            RemoteSettings.write(
                {
                    **record,
                    "dns_name": box,
                    "public_route_ready": True,
                    "public_route_name": args.public_name,
                }
            )
        return code

    @staticmethod
    def _configured(box: str) -> bool:
        current = PublicWebSettings().read()
        saved = RemoteSettings.read() or {}
        return (
            current is not None
            and saved.get("public_route_ready") is True
            and saved.get("public_route_name") == current[0]
            and saved.get("dns_name") == box
        )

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

    @staticmethod
    def receipt_path() -> Path:
        """The launch agent's private observation of the certificate it bound."""
        return Path.home() / ".config/dreamference/web-public/launchd-ready.json"

    @classmethod
    def restart_listener(cls) -> bool:
        """Restarts only the public listener after issuance and invalidates its old receipt."""
        cls.receipt_path().unlink(missing_ok=True)
        return (
            RemoteLaunchd._run(
                ["launchctl", "kickstart", "-k", f"{RemoteLaunchd.domain()}/{LISTENER_LABEL}"]
            ).returncode
            == 0
        )

    @classmethod
    def _reported_leaf(cls, name: str, digest: str) -> bool:
        pid = RemoteLaunchd.listener_pid()
        if not pid or not RemoteLaunchd.owns_listener(NODE_PUBLIC_PORT):
            return False
        try:
            fd = os.open(cls.receipt_path(), os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
            with os.fdopen(fd, "rb") as stream:
                info = os.fstat(fd)
                if info.st_uid != os.getuid() or info.st_mode != stat.S_IFREG | 0o600:
                    return False
                text = stream.read(MAX_RECEIPT + 1)
            if len(text) > MAX_RECEIPT:
                return False
            record = json.loads(text)
        except (OSError, ValueError):
            return False
        return (
            record == {"name": name, "pid": int(pid), "leaf": digest}
            and RemoteLaunchd.listener_pid() == pid
        )

    @classmethod
    def serves(cls, name: str, leaf: bytes) -> bool:
        """Checks the bound certificate via the listener's receipt without sending a route credential."""
        digest = hashlib.sha256(leaf).hexdigest()
        deadline = time.monotonic() + 10
        while not cls._reported_leaf(name, digest):
            if time.monotonic() >= deadline:
                return False
            time.sleep(0.2)
        return True
