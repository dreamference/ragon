"""The public page's own reverse tunnel, a user unit apart from the control plane's (PW-8, PW-55).

`ragon-public-tunnel.service` keeps one `ssh -N -R` that carries only the public route's two forwards
(`RemotePublicRoute.forwards`), so stopping it closes the route and leaves the control plane's tunnel
(`ragon-remote-tunnel.service`) as it was. It uses the same key and pinned host key as that tunnel.
On macOS it is a launch agent instead (`PublicWebLaunchd`).
The page's off state is `remove`: nothing here starts the unit except `install`. Every `systemctl`
call goes through `_run`, the seam the tests replace.
"""

import subprocess
from pathlib import Path
from typing import Final

from dreamference.config.unit_log_directives import UnitLogDirectives
from dreamference.remote.remote_public_route import RemotePublicRoute
from dreamference.remote.remote_public_web_launchd import (
    STATE_ABSENT,
    TUNNEL_LABEL,
    PublicWebLaunchd,
)
from dreamference.remote.remote_public_web_settings import replace_private_file
from dreamference.remote.remote_settings import BOX_TUNNEL_USER
from dreamference.remote.remote_tunnel import RemoteTunnel, unit_word

PUBLIC_TUNNEL_UNIT: Final[str] = "ragon-public-tunnel.service"
TIMEOUT_S: Final[int] = 60


class PublicWebTunnel:
    """The unit text and the systemd calls that start, stop and remove it."""

    @staticmethod
    def _run(argv: list[str]) -> subprocess.CompletedProcess[str]:
        try:
            return subprocess.run(
                argv, capture_output=True, text=True, timeout=TIMEOUT_S, check=False
            )
        except (OSError, subprocess.SubprocessError) as error:
            return subprocess.CompletedProcess(argv, 127, "", str(error))

    @staticmethod
    def unit_path() -> Path:
        """Where the user unit is written, computed at call time (tests move `HOME`)."""
        return Path.home() / ".config" / "systemd" / "user" / PUBLIC_TUNNEL_UNIT

    @classmethod
    def login_link(cls) -> Path:
        """The link `systemctl --user enable` makes: with it, the tunnel starts at every login."""
        return cls.unit_path().parent / "default.target.wants" / PUBLIC_TUNNEL_UNIT

    @staticmethod
    def name() -> str:
        """What this node's service manager calls the tunnel."""
        return TUNNEL_LABEL if PublicWebLaunchd.here() else PUBLIC_TUNNEL_UNIT

    @staticmethod
    def arguments(dns_name: str) -> list[str]:
        """The same ssh options as the control tunnel, the public forwards only."""
        words = [
            "ssh",
            "-N",
            "-i",
            str(RemoteTunnel.key()),
            "-F",
            "/dev/null",
            "-o",
            "BatchMode=yes",
            "-o",
            "IdentitiesOnly=yes",
            "-o",
            "ExitOnForwardFailure=yes",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=3",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            f"UserKnownHostsFile={RemoteTunnel.known_hosts()}",
        ]
        for forward in RemotePublicRoute.forwards():
            words += ["-R", forward]
        return [*words, f"{BOX_TUNNEL_USER}@{dns_name}"]

    @classmethod
    def render_unit(cls, dns_name: str) -> str:
        """The systemd unit that keeps the tunnel up."""
        command = " ".join(unit_word(word) for word in cls.arguments(dns_name))
        return "\n".join(
            [
                "# Written by `ragon-admin web public enable` (PUBLIC_WEB PW9); `disable` removes it.",
                "[Unit]",
                f"Description=Ragon public page: the route's reverse tunnel to {dns_name}",
                "After=network-online.target",
                "",
                "[Service]",
                *UnitLogDirectives.block("remote").splitlines(),
                f"ExecStart={command}",
                "Restart=always",
                "RestartSec=10",
                "",
                "[Install]",
                "WantedBy=default.target",
                "",
            ]
        )

    @classmethod
    def install(cls, dns_name: str) -> bool:
        """Writes, enables and starts the unit; True when systemd did all three."""
        if PublicWebLaunchd.here():
            job = {
                "ProgramArguments": ["/usr/bin/ssh", *cls.arguments(dns_name)[1:]],
                "RunAtLoad": True,
                "KeepAlive": True,
                "ThrottleInterval": 10,
            }
            return PublicWebLaunchd.install(TUNNEL_LABEL, job)
        path = cls.unit_path()
        path.parent.mkdir(parents=True, exist_ok=True)
        replace_private_file(path, cls.render_unit(dns_name))
        reloaded = cls._run(["systemctl", "--user", "daemon-reload"])
        enabled = cls._run(["systemctl", "--user", "enable", PUBLIC_TUNNEL_UNIT])
        started = cls._run(["systemctl", "--user", "restart", PUBLIC_TUNNEL_UNIT])
        return reloaded.returncode == 0 and enabled.returncode == 0 and started.returncode == 0

    @classmethod
    def stop(cls) -> bool:
        """Stops the unit now (the route is closed); True when systemd did, or there is no unit."""
        if not cls.unit_path().is_file():
            return True
        return cls._run(["systemctl", "--user", "stop", PUBLIC_TUNNEL_UNIT]).returncode == 0

    @classmethod
    def remove(cls) -> bool:
        """Stops, disables and deletes the unit; True when the route is certainly closed.

        A unit that could not be stopped keeps its file, so the next `disable`, the renewal timer and the
        egress audit still know of the tunnel. It does not come back at the next login.
        """
        if PublicWebLaunchd.here():
            return PublicWebLaunchd.remove(TUNNEL_LABEL)
        stopped = cls.stop()
        cls._run(["systemctl", "--user", "disable", PUBLIC_TUNNEL_UNIT])
        # Without a user bus `disable` fails as `stop` does: take the login link away here.
        cls.login_link().unlink(missing_ok=True)
        if stopped:
            cls.unit_path().unlink(missing_ok=True)
        cls._run(["systemctl", "--user", "daemon-reload"])
        return stopped

    @classmethod
    def state(cls) -> str:
        """`active`, `inactive`, … as systemd says; `absent` without a unit."""
        if PublicWebLaunchd.here():
            return PublicWebLaunchd.state(TUNNEL_LABEL)
        if not cls.unit_path().is_file():
            return STATE_ABSENT
        result = cls._run(["systemctl", "--user", "is-active", PUBLIC_TUNNEL_UNIT])
        return result.stdout.strip() or "unknown"

    @classmethod
    def enabled(cls) -> bool:
        """Whether the unit file is there: the route is open, or could not be stopped for certain."""
        if PublicWebLaunchd.here():
            # An agent launchd still has is a route too, even with its file gone.
            return PublicWebLaunchd.path(TUNNEL_LABEL).is_file() or cls.state() != STATE_ABSENT
        return cls.unit_path().is_file()
