"""The reverse tunnel from the node to the box (specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md §2, §3).

The node has no public address and opens no port: it dials out. A user unit,
`ragon-remote-tunnel.service`, keeps one `ssh -N -R` to the box's tunnel account, which may do
nothing but listen on the box's loopback port that haproxy forwards the control plane's server name
to. The tunnel has a key of its own (`tunnel_ed25519`, made here, used for nothing else) and a
known-hosts file of its own, filled from the box's host key read over the user's own SSH connection
at setup, never by a first-use scan. systemd restarts it when it drops; `ExitOnForwardFailure` makes
a listener that could not be set up a failure, not a silent half-tunnel.

`systemctl` and `ssh-keygen` go through `_run`, the seam the tests replace.
"""

import re
import shutil
import subprocess
from pathlib import Path

from dreamference.config.unit_log_directives import UnitLogDirectives
from dreamference.remote.remote_settings import (
    BOX_HOOKS_TUNNEL_PORT,
    BOX_TUNNEL_PORT,
    BOX_TUNNEL_USER,
    CONTROL_PLANE_PORT,
    HOOKS_PORT,
    TUNNEL_UNIT,
    RemoteSettings,
)

KEY_COMMENT = "ragon-remote-tunnel"

# What an `ExecStart=` word may hold without quoting. systemd splits the line at spaces, expands
# `$` and reads `%` as a specifier, so a path with any of these has to be quoted and escaped.
UNIT_PLAIN = re.compile(r"[A-Za-z0-9_@+=:,./-]+")


def unit_word(word: str) -> str:
    r"""One argument of an `ExecStart=` line, written so that systemd reads it back as given.

    Args:
        word: The argument.

    Returns:
        str: The word, in double quotes with `\`, `"`, `$` and `%` escaped unless it is plain.
    """
    if UNIT_PLAIN.fullmatch(word):
        return word
    escaped = word.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n")
    escaped = escaped.replace("$", "$$").replace("%", "%%")
    return f'"{escaped}"'


class RemoteTunnel:
    """The tunnel's key, known-hosts file and user unit."""

    @classmethod
    def _run(cls, argv: list[str]) -> subprocess.CompletedProcess:
        try:
            return subprocess.run(argv, capture_output=True, text=True, timeout=60, check=False)
        except (FileNotFoundError, subprocess.TimeoutExpired) as error:
            return subprocess.CompletedProcess(argv, 127, "", str(error))

    @classmethod
    def key(cls) -> Path:
        """The tunnel's private key.

        Returns:
            Path: The tunnel's private key.
        """
        return RemoteSettings.path("tunnel_ed25519")

    @classmethod
    def known_hosts(cls) -> Path:
        """The tunnel's own known-hosts file.

        Returns:
            Path: The tunnel's own known-hosts file: the box's host key and nothing else.
        """
        return RemoteSettings.path("known_hosts")

    @classmethod
    def unit_path(cls) -> Path:
        """Where the tunnel's user unit is written.

        Returns:
            Path: Where the user unit is written.
        """
        return Path.home() / ".config" / "systemd" / "user" / TUNNEL_UNIT

    @classmethod
    def public_key(cls) -> str | None:
        """Makes the tunnel's key if there is none.

        Returns:
            Optional[str]: The public key's line, or None when ssh-keygen failed.
        """
        if not cls.key().is_file():
            cls.key().parent.mkdir(parents=True, exist_ok=True)
            made = cls._run(
                [
                    "ssh-keygen",
                    "-q",
                    "-t",
                    "ed25519",
                    "-N",
                    "",
                    "-C",
                    KEY_COMMENT,
                    "-f",
                    str(cls.key()),
                ]
            )
            if made.returncode != 0:
                return None
        try:
            return Path(str(cls.key()) + ".pub").read_text(encoding="utf-8").strip()
        except OSError:
            return None

    @classmethod
    def authorized_line(cls, public_key: str, hooks: bool = False) -> str:
        """The tunnel account's `authorized_keys` line.

        Args:
            public_key: The tunnel's public key.
            hooks: Also allow the hooks name's second listener (`remote hooks on`).

        Returns:
            str: The box's `authorized_keys` line: a remote listener on the box's loopback tunnel
            port and nothing else (no shell, no TTY, no other forwarding).
        """
        listens = f'permitlisten="127.0.0.1:{BOX_TUNNEL_PORT}"'
        if hooks:
            listens += f',permitlisten="127.0.0.1:{BOX_HOOKS_TUNNEL_PORT}"'
        return f'restrict,port-forwarding,{listens},command="/usr/sbin/nologin" {public_key}'

    @classmethod
    def write_known_host(cls, dns_name: str, host_key: str) -> None:
        """Pins the box's host key for the tunnel.

        Args:
        dns_name: The box's public DNS name.
        host_key: The box's host public key line (`ssh-ed25519 AAAA…`).
        """
        fields = host_key.split()
        RemoteSettings.write_private("known_hosts", f"{dns_name} {fields[0]} {fields[1]}\n")

    @classmethod
    def render_unit(cls, dns_name: str, hooks: bool = False) -> str:
        """The tunnel's user unit.

        Args:
            dns_name: The box's public DNS name.
            hooks: A second `-R` for the hooks listener (`remote hooks on`).

        Returns:
            str: The user unit's text.
        """
        ssh = shutil.which("ssh") or "/usr/bin/ssh"
        forwards = ["-R", f"127.0.0.1:{BOX_TUNNEL_PORT}:127.0.0.1:{CONTROL_PLANE_PORT}"]
        if hooks:
            forwards += ["-R", f"127.0.0.1:{BOX_HOOKS_TUNNEL_PORT}:127.0.0.1:{HOOKS_PORT}"]
        command = " ".join(
            unit_word(word)
            for word in [
                ssh,
                "-N",
                "-i",
                str(cls.key()),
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
                f"UserKnownHostsFile={cls.known_hosts()}",
                *forwards,
                f"{BOX_TUNNEL_USER}@{dns_name}",
            ]
        )
        return "\n".join(
            [
                "# Written by `ragon-admin remote setup` (specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md §2).",
                "[Unit]",
                f"Description=Ragon remote access: the reverse tunnel to {dns_name}",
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
    def install(cls, dns_name: str, hooks: bool = False) -> bool:
        """Writes, enables and (re)starts the unit.

        Args:
            dns_name: The box's public DNS name.
            hooks: With the hooks listener's second `-R`.

        Returns:
            bool: True when systemd started it.
        """
        path = cls.unit_path()
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(cls.render_unit(dns_name, hooks), encoding="utf-8")
        cls._run(["systemctl", "--user", "daemon-reload"])
        enabled = cls._run(["systemctl", "--user", "enable", TUNNEL_UNIT])
        started = cls._run(["systemctl", "--user", "restart", TUNNEL_UNIT])
        return enabled.returncode == 0 and started.returncode == 0

    @classmethod
    def stop(cls) -> bool:
        """Stops the unit and leaves it enabled; `install` starts it again.

        Returns:
            bool: True when systemd stopped it.
        """
        return cls._run(["systemctl", "--user", "stop", TUNNEL_UNIT]).returncode == 0

    @classmethod
    def remove(cls) -> None:
        """Stops, disables and deletes the unit; the key stays unless the folder is purged.

        A unit that systemd did not stop keeps its file, so `state` still says that it is there.
        """
        stopped = cls._run(["systemctl", "--user", "disable", "--now", TUNNEL_UNIT])
        if stopped.returncode != 0 and cls.unit_path().is_file():
            return
        cls.unit_path().unlink(missing_ok=True)
        cls._run(["systemctl", "--user", "daemon-reload"])

    @classmethod
    def state(cls) -> str:
        """The tunnel unit's state.

        Returns:
            str: `active`, `inactive`, `failed`, … as systemd says; `absent` without a unit.
        """
        if not cls.unit_path().is_file():
            return "absent"
        result = cls._run(["systemctl", "--user", "is-active", TUNNEL_UNIT])
        return result.stdout.strip() or "unknown"
