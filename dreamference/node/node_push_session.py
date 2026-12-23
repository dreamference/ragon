"""A single SSH login for installing a secondary, before the locked key takes over."""

import ipaddress
import re
import shlex
import shutil
import sys
from pathlib import Path
from typing import Final

from dreamference.node.fleet_session import CONNECT_TIMEOUT, REMOTE_ADMIN, FleetSession

HOSTNAME: Final = re.compile(r"[A-Za-z0-9][A-Za-z0-9.-]{0,252}")
SSH_USER: Final = re.compile(r"[A-Za-z0-9_][A-Za-z0-9_.-]{0,63}")
SSH_PORT_MAX: Final = 65535
DEFAULT_SSH_PORT: Final = 22
LINUX: Final = "Linux"
INSTALL_TIMEOUT: Final = 3600
INSTALL: Final = rf"""set -eu
umask 077
state="${{XDG_STATE_HOME:-$HOME/.local/state}}/dreamference"
mkdir -p "$state"
exec 9>"$state/node-push.lock"
flock -n 9
if test -f "$state/node-push-installed" && test -x "{REMOTE_ADMIN}" &&
    test -s "$HOME/.config/dreamference/node-id"; then
    exit 0
fi
rm -f -- "$state/node-push-installed"
installer=$(mktemp)
trap 'rm -f -- "$installer"' EXIT
curl --proto '=https' --proto-redir '=https' -fsSL -o "$installer" \
    https://github.com/dreamference/ragon/releases/latest/download/install.sh
RAGON_JOINS_CLUSTER=1 bash "$installer" --role node --no-advertise --no-app --no-model </dev/null
{REMOTE_ADMIN} node id >/dev/null
touch "$state/node-push-installed"
"""


def _say(line: str) -> None:
    sys.stdout.write(line + "\n")


class NodePushSession(FleetSession):
    """Uses the explicitly trusted host and a single OpenSSH authentication attempt."""

    @staticmethod
    def valid_target(host: str, user: str, port: int) -> bool:
        """Return whether the endpoint and account are safe literal SSH arguments."""
        address, separator, scope = host.partition("%")
        try:
            ip = ipaddress.ip_address(address)
        except ValueError:
            valid_host = HOSTNAME.fullmatch(host) is not None
        else:
            valid_host = not separator or (
                isinstance(ip, ipaddress.IPv6Address) and HOSTNAME.fullmatch(scope) is not None
            )
        return valid_host and SSH_USER.fullmatch(user) is not None and 1 <= port <= SSH_PORT_MAX

    def options(self, first_contact: bool = False) -> list[str]:
        """Restrict the bootstrap to one explicit key or one native password prompt."""
        auth = "publickey" if self.identity is not None else "keyboard-interactive,password"
        options = [
            "-F",
            "none",
            "-p",
            str(self.ssh_port),
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            "GlobalKnownHostsFile=none",
            "-o",
            "UpdateHostKeys=no",
            "-o",
            f'UserKnownHostsFile="{self.known_hosts}"',
            "-o",
            f"HostKeyAlias={self._known_host_name()}",
            "-o",
            f'ControlPath="{self.control_path}"',
            "-o",
            f"ControlMaster={'yes' if first_contact else 'no'}",
            "-o",
            "ControlPersist=30s",
            "-o",
            f"ConnectTimeout={CONNECT_TIMEOUT}",
            "-o",
            "ClearAllForwardings=yes",
            "-o",
            "ForwardAgent=no",
            "-o",
            "IdentitiesOnly=yes",
            "-o",
            f"PreferredAuthentications={auth}",
            "-o",
            "NumberOfPasswordPrompts=1",
        ]
        if self.identity is not None:
            options.extend(["-i", str(self.identity), "-o", "BatchMode=yes"])
        if not first_contact:
            # OpenSSH uses the master first. If it has gone, never fall back to another login.
            options.extend(["-o", "ProxyCommand=false", "-o", "BatchMode=yes"])
        return options

    def _known_host_name(self) -> str:
        # Match the operator's OpenSSH known_hosts entry for a non-default port.
        return self.host if self.ssh_port == DEFAULT_SSH_PORT else f"[{self.host}]:{self.ssh_port}"

    def open(self) -> bool:
        """Open against the operator's enrolled host key without an askpass fallback."""
        self.control_path = self.run_dir / "cm"
        known = Path.home() / ".ssh" / "known_hosts"
        if not known.is_file():
            return False
        shutil.copyfile(known, self.known_hosts)
        # Native OpenSSH reads the password with echo disabled from the controlling terminal.
        # With no controlling terminal it fails. No password crosses the Python boundary.
        self.askpass_env = {"SSH_ASKPASS_REQUIRE": "never"}
        return super().open()

    def close(self) -> None:
        """Close the master without consulting the local SSH configuration."""
        command = ["ssh", *self.options(), "-O", "exit", self.target()]
        self._spawn(command, capture=True)

    def deploy(self, primary_id: str) -> bool:
        """Install the Linux node through the existing release installer and record completion."""
        platform = self.run("uname -s")
        if platform.returncode or platform.stdout.strip() != LINUX:
            _say("❌ Node push deployment currently requires a Linux secondary.")
            return False
        existing = self.run(
            "if test -f ~/.config/dreamference/node-id; then cat ~/.config/dreamference/node-id; fi"
        )
        if existing.returncode or existing.stdout.strip() == primary_id:
            _say("❌ Could not confirm a separate secondary node.")
            return False
        passwordless = self.run('test "$(id -u)" = 0 || sudo -n true').returncode == 0
        if passwordless:
            installed = self.run("sh -s", input_text=INSTALL, timeout=INSTALL_TIMEOUT)
        elif sys.stdin.isatty():
            # The installer uses the remote tty to ask for elevation separately. OpenSSH's
            # master is already authenticated and never asks for the bootstrap password again.
            installed = self.run(
                f"sh -c {shlex.quote(INSTALL)}", terminal=True, timeout=INSTALL_TIMEOUT
            )
        else:
            _say("❌ Node installation needs a terminal for the secondary's sudo prompt.")
            return False
        if installed.returncode:
            _say(
                "❌ Node installation failed or is still running. See the secondary's install log."
            )
            return False
        return True
