r"""The public page's serving path on a Windows primary (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md PW-65, row PW15).

On Windows the reverse tunnel and the loopback listener run as one Windows service, started at boot,
under a dedicated account that nobody can sign in with: the virtual service account
`NT SERVICE\\ragon-public-web` (no password to keep, no interactive or network sign-in by
construction, its own SID for file rights). This module only *generates* and *checks*; it never runs
anything on this machine:

- `service_config`: the file the service host reads (the ssh argv with the forwards, the loopback
  listener's bind);
- `install_script`: refused in this release (it could not keep other users off the private key);
- `uninstall_script`: the PowerShell the administrator runs to remove the service;
- `key_acl_violations`: reads `icacls` output for the private key and the state directory and names
  every principal that is not the service account or the administrators;
- `listening_sockets`, `scan_violations`: read `netstat -ano` output, the Windows form of the PW-9
  socket scan.

Every input is validated before it reaches a script that runs as an administrator: a bad value raises
`WindowsServiceError` and nothing is generated (fail closed). Unreadable tool output is a violation,
never a pass.
"""

import ipaddress
import json
import re
from typing import Final

from dreamference.remote.remote_public_route import (
    NODE_HTTP_PORT,
    NODE_PUBLIC_PORT,
    RemotePublicRoute,
)
from dreamference.remote.remote_windows_service_error import WindowsServiceError
from dreamference.remote.remote_windows_socket import Socket

SERVICE_NAME: Final[str] = "ragon-public-web"
SERVICE_ACCOUNT: Final[str] = f"NT SERVICE\\{SERVICE_NAME}"
STATE_DIR_DEFAULT: Final[str] = "C:\\ProgramData\\Ragon\\public-web"
SSH_DEFAULT: Final[str] = "C:\\Windows\\System32\\OpenSSH\\ssh.exe"
LOOPBACK: Final[str] = "127.0.0.1"
# The only rights the service account has on its key and directory: read and execute for the
# directory, read for the key. Administrators have full control.

# What an administrator-run script may be given. Paths: a drive letter, backslashes, no quote, no
# shell metacharacter, no control character, no `..` step.
_PATH: Final[re.Pattern[str]] = re.compile(
    r"[A-Za-z]:\\(?:[A-Za-z0-9 _.\-()]+\\)*[A-Za-z0-9 _.\-()]+"
)
_NAME_LABEL: Final[str] = r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?"
_DNS: Final[re.Pattern[str]] = re.compile(rf"{_NAME_LABEL}(?:\.{_NAME_LABEL})+")
_USER: Final[re.Pattern[str]] = re.compile(r"[a-z_][a-z0-9_-]{0,31}")
_PORT_MAX: Final[int] = 0xFFFF
# A longer port or pid is no netstat line, and thousands of digits would overrun int()'s limit.
_PORT_DIGITS_MAX: Final[int] = 5
_PID_DIGITS_MAX: Final[int] = 10
_PATH_MAX: Final[int] = 200
_DNS_MAX: Final[int] = 253
_ASCII_PRINTABLE_MIN: Final[int] = 32
_ASCII_DEL: Final[int] = 127
_PARENT: Final[str] = ".."
_INHERITED: Final[str] = "(I)"
_TCP: Final[str] = "TCP"
_LISTENING: Final[str] = "LISTENING"
_NETSTAT_FIELDS: Final[int] = 5
_ZONE: Final[str] = "%"
_DENY: Final[str] = "DENY"
# What icacls prints for the service account that is acceptable (allow-list: anything else is more
# than read) and the inheritance flags that carry no right.
_READ_TOKENS: Final[frozenset[str]] = frozenset({"R", "RX", "RD", "REA", "RA", "X", "S", "RC"})
_FLAG_TOKENS: Final[frozenset[str]] = frozenset({"OI", "CI", "IO", "NP"})


def _path(value: str, what: str) -> str:
    if not _PATH.fullmatch(value) or _PARENT in value.split("\\") or len(value) > _PATH_MAX:
        raise WindowsServiceError(f"{what} is not a plain absolute Windows path")
    return value


def _quote(value: str) -> str:
    """A PowerShell single-quoted literal (no expansion; the only escape is a doubled quote)."""
    if any(ord(char) < _ASCII_PRINTABLE_MIN or ord(char) == _ASCII_DEL for char in value):
        raise WindowsServiceError("a control character in a script value")
    return "'" + value.replace("'", "''") + "'"


class RemoteWindowsService:
    """Generators and checkers for the Windows serving path."""

    @staticmethod
    def validate(dns_name: str, tunnel_user: str, state_dir: str, ssh: str, ragon: str) -> None:
        """Refuses a value that would be unsafe in a script run as an administrator.

        Args:
            dns_name: The box's public DNS name.
            tunnel_user: The box's tunnel account.
            state_dir: The service's state directory.
            ssh: The OpenSSH client.
            ragon: The node's `ragon.exe`.

        Raises:
            WindowsServiceError: When a value is not plain.
        """
        if not _DNS.fullmatch(dns_name) or len(dns_name) > _DNS_MAX:
            raise WindowsServiceError("the box's name is not a plain DNS name")
        if not _USER.fullmatch(tunnel_user):
            raise WindowsServiceError("the tunnel account's name is not plain")
        _path(state_dir, "the state directory")
        _path(ssh, "the ssh client")
        _path(ragon, "ragon.exe")

    @classmethod
    def ssh_argv(cls, dns_name: str, tunnel_user: str, state_dir: str, ssh: str) -> list[str]:
        """The tunnel's command, the Windows form of the user unit's `ExecStart`.

        Args:
            dns_name: The box's public DNS name.
            tunnel_user: The box's tunnel account.
            state_dir: The service's state directory.
            ssh: The OpenSSH client.

        Returns:
            list[str]: The argv: `ssh -N` with the key and known-hosts file of the state directory,
            host keys checked strictly, no configuration file, and the route's `-R` forwards.
        """
        cls.validate(dns_name, tunnel_user, state_dir, ssh, "C:\\ragon.exe")
        argv = [
            ssh,
            "-N",
            "-i",
            f"{state_dir}\\tunnel_ed25519",
            "-F",
            "NUL",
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
            f"UserKnownHostsFile={state_dir}\\known_hosts",
        ]
        for forward in RemotePublicRoute.forwards():
            argv += ["-R", forward]
        return [*argv, f"{tunnel_user}@{dns_name}"]

    @classmethod
    def service_config(cls, dns_name: str, tunnel_user: str, state_dir: str, ssh: str) -> str:
        """The file the service host reads.

        Args:
            dns_name: The box's public DNS name.
            tunnel_user: The box's tunnel account.
            state_dir: The service's state directory.
            ssh: The OpenSSH client.

        Returns:
            str: JSON text: the tunnel's argv and the listener's bind, loopback only.
        """
        document = {
            "service": SERVICE_NAME,
            "tunnel": cls.ssh_argv(dns_name, tunnel_user, state_dir, ssh),
            "listener": {
                "bind": LOOPBACK,
                "https_port": NODE_PUBLIC_PORT,
                "http_port": NODE_HTTP_PORT,
            },
            "restart_seconds": 10,
        }
        return json.dumps(document, indent=2) + "\n"

    @staticmethod
    def command_line(ragon: str, state_dir: str) -> str:
        """The service's binary path with its arguments.

        Args:
            ragon: The node's `ragon.exe`.
            state_dir: The service's state directory.

        Returns:
            str: The quoted command line the service manager starts.
        """
        _path(ragon, "ragon.exe")
        _path(state_dir, "the state directory")
        return f'"{ragon}" web public-service --config "{state_dir}\\service.json"'

    @classmethod
    def install_script(
        cls,
        dns_name: str,
        tunnel_user: str,
        state_dir: str = STATE_DIR_DEFAULT,
        ssh: str = SSH_DEFAULT,
        ragon: str = "C:\\Program Files\\Ragon\\ragon.exe",
    ) -> str:
        """The administrator's install script: refused in this release.

        `icacls /grant:r` replaces only the named principal's entries, so a state directory that is
        used again could keep other users' access while it holds the private key.

        Args:
            dns_name: The box's public DNS name.
            tunnel_user: The box's tunnel account.
            state_dir: The service's state directory.
            ssh: The OpenSSH client.
            ragon: The node's `ragon.exe`.

        Raises:
            WindowsServiceError: Always; nothing is generated.
        """
        raise WindowsServiceError("the Windows public web service is not available in this release")

    @classmethod
    def uninstall_script(cls, state_dir: str = STATE_DIR_DEFAULT, purge_key: bool = False) -> str:
        """The administrator's uninstall script.

        Args:
            state_dir: The service's state directory.
            purge_key: Refused in this release: the key and the directory stay.

        Returns:
            str: PowerShell that stops and deletes the service; the key stays.

        Raises:
            WindowsServiceError: When a purge is asked for, or the directory is not plain.
        """
        if purge_key:
            raise WindowsServiceError("deleting the key is not available in this release")
        _path(state_dir, "the state directory")
        lines = [
            "$ErrorActionPreference = 'Stop'",
            f"$name = {_quote(SERVICE_NAME)}",
            f"$dir = {_quote(state_dir)}",
            "if (Get-Service -Name $name -ErrorAction SilentlyContinue) {",
            "  Stop-Service -Name $name -Force -ErrorAction SilentlyContinue",
            "  & sc.exe delete $name | Out-Null",
            "  if ($LASTEXITCODE -ne 0) { throw 'sc.exe delete failed' }",
            "}",
        ]
        lines += ["Write-Output 'ragon-public-web-removed'", ""]
        return "\r\n".join(lines)

    @staticmethod
    def _entry_problems(who: str, rights: str) -> list[str]:
        """What is wrong with one `icacls` entry (an allow-list: unknown means wrong)."""
        problems: list[str] = []
        if who.lower() not in {SERVICE_ACCOUNT.lower(), "builtin\\administrators"}:
            problems.append(f"{who} has access")
        if _INHERITED in rights:
            problems.append(f"{who} holds an inherited entry")
        tokens = {
            token for group in re.findall(r"\(([A-Z,]+)\)", rights) for token in group.split(",")
        }
        if _DENY in tokens:
            problems.append(f"{who} holds a deny entry")
        if who.lower() == SERVICE_ACCOUNT.lower():
            extra = sorted(tokens - _FLAG_TOKENS - _READ_TOKENS)
            if extra:
                problems.append(f"{who} holds more than read: {','.join(extra)}")
        return problems

    @staticmethod
    def key_acl_violations(icacls_output: str, path: str) -> list[str]:
        """Reads `icacls <path>` output and names what must not be there.

        Args:
            icacls_output: What `icacls` printed for the key or the directory.
            path: The path that was asked about.

        Returns:
            list[str]: One line per problem: a principal other than the service account and the
            administrators, an inherited entry, a write right for the service account on the key, or
            output that could not be read as a rights list. Empty only when the rights are exactly
            as intended.
        """
        problems: list[str] = []
        entries = 0
        for raw in icacls_output.splitlines():
            line = raw.strip()
            if (
                not line
                or line.startswith("Successfully processed")
                or line.lower().startswith("failed")
            ):
                if line.lower().startswith("failed"):
                    problems.append(f"icacls failed: {line}")
                continue
            if line.startswith(path):
                line = line[len(path) :].strip()
            match = re.fullmatch(r"(?P<who>.+?):(?P<rights>(?:\((?:[A-Z,]+)\))+)", line)
            if not match:
                problems.append(f"unreadable rights line: {line[:80]}")
                continue
            entries += 1
            problems += RemoteWindowsService._entry_problems(
                match.group("who"), match.group("rights")
            )
        if entries == 0:
            problems.append("no rights were read")
        return problems

    @staticmethod
    def listening_sockets(netstat_output: str) -> list[Socket]:
        """Reads `netstat -ano -p tcp` (and `tcpv6`) output.

        Args:
            netstat_output: The tool's text.

        Returns:
            list[Socket]: The sockets in the LISTENING state.

        Raises:
            WindowsServiceError: When a TCP line cannot be read (the scan must not pass on text it
                does not understand).
        """
        found: list[Socket] = []
        for raw in netstat_output.splitlines():
            fields = raw.split()
            if not fields or fields[0].upper() != _TCP:
                continue
            if len(fields) < _NETSTAT_FIELDS:
                raise WindowsServiceError(f"unreadable netstat line: {raw.strip()[:80]}")
            if fields[3].upper() != _LISTENING:
                continue
            local = fields[1]
            host, separator, port_text = local.rpartition(":")
            host = host.strip("[]")
            if (
                not separator
                or not all(t.isascii() and t.isdigit() for t in (port_text, fields[4]))
                or len(port_text) > _PORT_DIGITS_MAX
                or len(fields[4]) > _PID_DIGITS_MAX
            ):
                raise WindowsServiceError(f"unreadable netstat line: {raw.strip()[:80]}")
            port = int(port_text)
            if port > _PORT_MAX:
                raise WindowsServiceError(f"unreadable netstat line: {raw.strip()[:80]}")
            found.append(Socket(host, port, int(fields[4])))
        return found

    @staticmethod
    def is_loopback(address: str) -> bool:
        """Whether a listening address is loopback only.

        Args:
            address: The address `netstat` printed (a zone suffix is kept).

        Returns:
            bool: True for 127.0.0.0/8 and `::1`; False for anything else, including an address that
            does not parse.
        """
        if _ZONE in address:
            return False
        try:
            parsed = ipaddress.ip_address(address)
        except ValueError:
            return False
        if isinstance(parsed, ipaddress.IPv6Address) and parsed.ipv4_mapped is not None:
            return parsed.ipv4_mapped.is_loopback
        return parsed.is_loopback

    @classmethod
    def scan_violations(cls, before: list[Socket], after: list[Socket]) -> list[str]:
        """The PW-9 socket scan on Windows.

        Args:
            before: The listening sockets before the public listener was started.
            after: The listening sockets with the service running.

        Returns:
            list[str]: Every socket in `after` that is new and not on loopback, every socket on a
            public listener port that is not on loopback (new or not), and a note when no
            loopback listener is found on the public port. Empty means the scan passed.
        """
        problems: list[str] = []
        known = {(item.address, item.port) for item in before}
        public_ports = {NODE_PUBLIC_PORT, NODE_HTTP_PORT}
        for item in after:
            if item.port in public_ports and not cls.is_loopback(item.address):
                problems.append(f"public listener port {item.port} listens on {item.address}")
            elif (item.address, item.port) not in known and not cls.is_loopback(item.address):
                problems.append(f"new socket on {item.address}:{item.port} (pid {item.pid})")
        if not any(
            item.port == NODE_PUBLIC_PORT and cls.is_loopback(item.address) for item in after
        ):
            problems.append(f"no loopback listener on {NODE_PUBLIC_PORT}")
        return problems
