r"""The public page's serving path on a Windows primary (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md PW-65, row PW15).

On Windows the reverse tunnel and the loopback listener run as one Windows service, started at boot,
under a dedicated account that nobody can sign in with: the virtual service account
`NT SERVICE\\ragon-public-web` (no password to keep, no interactive or network sign-in by
construction, its own SID for file rights). This module only *generates* and *checks*; it never runs
anything on this machine:

- `service_config`: the file the service host reads (the ssh argv with the forwards, the loopback
  listener's bind);
- `install_script`, `uninstall_script`: the PowerShell the administrator runs once. The state
  directory is created closed to everyone but the administrators, and one that exists already is used
  again only when nobody else has or had a way in: otherwise the script stops before it makes the key.
  The install script and the key purge are made only while `[features] public_web` is on;
- `key_acl_violations`: reads `icacls` output for the private key and the state directory and names
  every principal that is not the service account or the administrators;
- `listening_sockets`, `scan_violations`: read `netstat -ano` output, the Windows form of the PW-9
  socket scan.

Every input is validated before it reaches a script that runs as an administrator: a bad value raises
`WindowsServiceError` and nothing is generated (fail closed). Unreadable tool output is a violation,
never a pass.
"""

import hashlib
import ipaddress
import json
import re
import struct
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
# Well-known SIDs: the local administrators group and the system account. The scripts name accounts by
# SID, so a localized group name never matters.
ADMINS_SID: Final[str] = "S-1-5-32-544"
SYSTEM_SID: Final[str] = "S-1-5-18"
TRUSTED_INSTALLER: Final[str] = "TrustedInstaller"
FAILURE_ACTIONS: Final[str] = "restart/10000/restart/10000/restart/60000"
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


_SERVICE_STEP: Final[str] = "# The service: automatic start (boot), the virtual account."
_SWITCH_OFF: Final[str] = (
    "the Windows public web service is off: set `public_web = true` under `[features]` in "
    "~/.config/dreamference/config.toml first"
)
_ONLY_ONE: Final[str] = r"""
$mutex = New-Object Threading.Mutex($false, 'Global\ragon-public-web-install')
if (-not $mutex.WaitOne(0)) { throw 'an install or a purge of the service is running' }
""".strip()
# Undoes this run and nothing older: what it says it made is what it made.
_ROLLBACK: Final[str] = r"""
$createdDir = $false; $madeKey = $false; $created = $false; $wrote = $false; $before = $null
function Undo-Install {
  $left = @()
  if ($created) {
    Stop-Service -Name $name -Force -ErrorAction SilentlyContinue
    & sc.exe delete $name | Out-Null
    if ($LASTEXITCODE -ne 0) { $left += "the service $name" }
  }
  $mine = @()
  if ($madeKey) { $mine += @($key, "$key.pub") }
  if ($wrote -and $null -eq $before) { $mine += $record }
  foreach ($path in $mine) {
    if (Test-Path -LiteralPath $path) {
      try { Remove-Item -LiteralPath $path -Force -ErrorAction Stop } catch { $left += $path }
    }
  }
  if ($wrote -and $null -ne $before) {
    try { [IO.File]::WriteAllBytes($record, $before) } catch { $left += "the new $record" }
  }
  if ($createdDir -and @(Get-ChildItem -Force -LiteralPath $dir).Count -eq 0) {
    try { Remove-Item -LiteralPath $dir -Force -ErrorAction Stop } catch { $left += $dir }
  }
  if ($left.Count -gt 0) { Write-Warning ('could not undo: ' + ($left -join '; ')) }
}
""".strip()
# Everything is checked before the first change, so a refused purge leaves the service running.
_PURGE: Final[str] = r"""
$files = @('tunnel_ed25519', 'tunnel_ed25519.pub', 'known_hosts')
$record = Join-Path $dir 'service.json'
function Assert-Record {
  if (@(Get-ChildItem -Force -LiteralPath $dir).Count -eq 0) { return }
  $ours = $false
  try {
    $read = Get-Content -Raw -LiteralPath $record | ConvertFrom-Json
    $words = @($read.tunnel)
    $ours = $read.service -eq $name -and $words -contains (Join-Path $dir $files[0]) -and
      $words -contains ('UserKnownHostsFile=' + (Join-Path $dir $files[2]))
  } catch { $ours = $false }
  if (-not $ours) { throw "$dir is not this service's state directory; nothing was removed" }
}
try {
  $there = Test-Path -LiteralPath $dir
  if ($there) {
    Assert-Parents
    Assert-Closed
    Assert-Record
  }
  if (Get-Service -Name $name -ErrorAction SilentlyContinue) {
    Stop-Service -Name $name -Force
    & sc.exe delete $name | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'sc.exe delete failed' }
  }
  if ($there) {
    $left = @()
    foreach ($file in $files) {
      $path = Join-Path $dir $file
      if (Test-Path -LiteralPath $path) {
        try { Remove-Item -LiteralPath $path -Force -ErrorAction Stop } catch { $left += $path }
      }
    }
    if ($left.Count -gt 0) { throw ('could not remove: ' + ($left -join '; ')) }
    # The configuration goes last: while it is there, the purge can be run again.
    $others = @(Get-ChildItem -Force -LiteralPath $dir | Where-Object { $_.Name -ne 'service.json' })
    if ($others.Count -gt 0) {
      throw ('the key is gone; files the service did not make stay: ' + ($others.Name -join '; '))
    }
    if (Test-Path -LiteralPath $record) { Remove-Item -LiteralPath $record -Force }
    Remove-Item -LiteralPath $dir -Force
  }
} finally { $mutex.ReleaseMutex() }
""".strip()
# The checks of the install script. A folder or file somebody else owns or can open is refused, never
# taken over: whoever made it may still hold a handle to it, and a key they could read is not secret.
_CHECKS: Final[str] = r"""
function Get-Problems([string]$path) {
  $sid = [Security.Principal.SecurityIdentifier]
  $item = Get-Item -Force -LiteralPath $path
  if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { return "$path is a link" }
  $acl = Get-Acl -LiteralPath $path
  $owner = $acl.GetOwner($sid).Value
  if (@($admins, $system) -notcontains $owner) { "$path is owned by $owner" }
  foreach ($ace in $acl.GetAccessRules($true, $true, $sid)) {
    $who = $ace.IdentityReference.Value
    if (@($admins, $serviceSid) -notcontains $who) { "$who has access to $path" }
  }
}
function Assert-Closed {
  $found = @(Get-Problems $dir)
  if ($found.Count -eq 0) {
    if (-not (Get-Acl -LiteralPath $dir).AreAccessRulesProtected) {
      $found += "$dir takes access from the folder above it"
    }
    foreach ($child in @(Get-ChildItem -Force -LiteralPath $dir)) {
      if ($child.PSIsContainer) { $found += "$($child.FullName) is a folder" }
      else { $found += @(Get-Problems $child.FullName) }
    }
  }
  if ($found.Count -gt 0) {
    throw ('others could reach the state directory: ' + ($found -join '; ') +
      '. Remove or move it away (do not take it over), then run this again')
  }
}
function Assert-Parents {
  for ($up = Split-Path -Parent $dir; $up; $up = Split-Path -Parent $up) {
    if (-not (Test-Path -LiteralPath $up)) { throw "$up does not exist" }
    $item = Get-Item -Force -LiteralPath $up
    if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "$up is a link" }
    $owner = (Get-Acl -LiteralPath $up).GetOwner([Security.Principal.SecurityIdentifier]).Value
    if (@($admins, $system, $installer) -notcontains $owner) {
      throw "$up is owned by $owner, who could swap the state directory"
    }
  }
}
function New-ClosedDirectory {
  $security = New-Object Security.AccessControl.DirectorySecurity
  $security.SetAccessRuleProtection($true, $false)
  $who = New-Object Security.Principal.SecurityIdentifier $admins
  $security.SetOwner($who)
  $full = @($who, 'FullControl', 'ContainerInherit, ObjectInherit', 'None', 'Allow')
  $security.AddAccessRule((New-Object Security.AccessControl.FileSystemAccessRule $full))
  # The first is Windows PowerShell 5.1, the second PowerShell 7; both create it with these rights.
  $takes = [type[]]@([string], [Security.AccessControl.DirectorySecurity])
  if ([IO.Directory].GetMethod('CreateDirectory', $takes)) {
    [IO.Directory]::CreateDirectory($dir, $security) | Out-Null
  } else {
    [IO.FileSystemAclExtensions]::CreateDirectory($security, $dir) | Out-Null
  }
}
function Invoke-Tool([string]$tool) {
  & $tool @args | Out-Null
  if ($LASTEXITCODE -ne 0) { throw "$tool failed: $args" }
}
""".strip()


class RemoteWindowsService:
    """Generators and checkers for the Windows serving path."""

    @staticmethod
    def service_sid(name: str) -> str:
        """The SID Windows derives from a service's name; it is the same before the service exists.

        Args:
            name: The service's name.

        Returns:
            str: `S-1-5-80-` and the five words of the SHA-1 of the name in upper-case UTF-16.
        """
        digest = hashlib.sha1(name.upper().encode("utf-16-le"), usedforsecurity=False).digest()
        return "S-1-5-80-" + "-".join(str(word) for word in struct.unpack("<5I", digest))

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
        return f'"{ragon}" server public-service --config "{state_dir}\\service.json"'

    @staticmethod
    def _require_switch() -> None:
        """Refuses while `[features] public_web` is off (the default)."""
        from dreamference.node.node_settings import NodeSettings

        if not NodeSettings.public_web():
            raise WindowsServiceError(_SWITCH_OFF)

    @classmethod
    def _preamble(cls, state_dir: str) -> list[str]:
        """The start of the install and the purge: administrator, names, checks, one at a time."""
        return [
            "$ErrorActionPreference = 'Stop'",
            "Set-StrictMode -Version 2",
            "$id = [Security.Principal.WindowsIdentity]::GetCurrent()",
            "if (-not (New-Object Security.Principal.WindowsPrincipal $id).IsInRole("
            "[Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'run as an administrator' }",
            f"$name = {_quote(SERVICE_NAME)}",
            f"$account = {_quote(SERVICE_ACCOUNT)}",
            f"$admins = {_quote(ADMINS_SID)}",
            f"$system = {_quote(SYSTEM_SID)}",
            f"$installer = {_quote(cls.service_sid(TRUSTED_INSTALLER))}",
            f"$serviceSid = {_quote(cls.service_sid(SERVICE_NAME))}",
            f"$dir = {_quote(state_dir)}",
            *_CHECKS.split("\n"),
            *_ONLY_ONE.split("\n"),
        ]

    @classmethod
    def install_script(
        cls,
        dns_name: str,
        tunnel_user: str,
        state_dir: str = STATE_DIR_DEFAULT,
        ssh: str = SSH_DEFAULT,
        ragon: str = "C:\\Program Files\\Ragon\\ragon.exe",
    ) -> str:
        """The administrator's install script.

        Args:
            dns_name: The box's public DNS name.
            tunnel_user: The box's tunnel account.
            state_dir: The service's state directory.
            ssh: The OpenSSH client.
            ragon: The node's `ragon.exe`.

        Returns:
            str: PowerShell that creates the state directory closed, or checks that the one there is
            closed, and only then makes the key, writes the configuration, creates the service under
            the virtual account, reads every right back and starts it. A step that fails stops it
            and undoes what this run made; a key, a file or a service from before stays.

        Raises:
            WindowsServiceError: When `[features] public_web` is off, or a value is not plain.
        """
        cls.validate(dns_name, tunnel_user, state_dir, ssh, ragon)
        cls._require_switch()
        config = cls.service_config(dns_name, tunnel_user, state_dir, ssh)
        lines = [
            "# Written by `ragon web public setup` (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md PW-65).",
            *cls._preamble(state_dir),
            f"$ssh = {_quote(ssh)}",
            *_ROLLBACK.split("\n"),
            "if (-not (Test-Path -LiteralPath $ssh)) { throw 'the OpenSSH client is not installed' }",
            "$key = Join-Path $dir 'tunnel_ed25519'",
            "$record = Join-Path $dir 'service.json'",
            "try {",
            "  if (Get-Service -Name $name -ErrorAction SilentlyContinue) {"
            " throw 'the service exists; uninstall it first' }",
            "  # Nothing secret is written before the directory is known to be closed.",
            "  Assert-Parents",
            "  if (-not (Test-Path -LiteralPath $dir)) { New-ClosedDirectory; $createdDir = $true }",
            "  Assert-Closed",
            "  if (-not (Test-Path -LiteralPath $key)) {",
            "    # One string: Windows PowerShell drops an empty argument, and the passphrase is empty.",
            "    $words = '-q -t ed25519 -N \"\" -C ragon-public-web -f \"' + $key + '\"'",
            "    $keygen = Join-Path (Split-Path -Parent $ssh) 'ssh-keygen.exe'",
            "    $madeKey = $true",
            "    $made = Start-Process -FilePath $keygen -ArgumentList $words -NoNewWindow -Wait -PassThru",
            "    if ($made.ExitCode -ne 0) { throw 'ssh-keygen failed' }",
            "  }",
            "  if (Test-Path -LiteralPath $record) { $before = [IO.File]::ReadAllBytes($record) }",
            "  $wrote = $true",
            "  $config = @'",
            *config.rstrip("\n").split("\n"),
            "'@",
            "  Set-Content -LiteralPath $record -Value $config -Encoding ascii",
            "  # ssh-keygen gives its files entries of their own, for the person running this too: drop them.",
            "  Invoke-Tool icacls.exe (Join-Path $dir '*') /setowner ('*' + $admins) /Q",
            "  Invoke-Tool icacls.exe (Join-Path $dir '*') /reset /Q",
            "  Invoke-Tool icacls.exe $key /inheritance:r /grant:r ('*' + $admins + ':(F)') /Q",
            "  Assert-Closed",
            f"  {_SERVICE_STEP}",
            f"  $bin = {_quote(cls.command_line(ragon, state_dir))}",
            "  New-Service -Name $name -BinaryPathName $bin -DisplayName 'Ragon public web page' "
            "-StartupType Automatic | Out-Null",
            "  $created = $true",
            "  # The account by sc.exe, before the first start: New-Service sends an empty password with it,",
            "  # and Windows takes a virtual account with no password only.",
            "  Invoke-Tool sc.exe config $name obj= $account",
            "  Invoke-Tool sc.exe sidtype $name unrestricted",
            "  Invoke-Tool sc.exe privs $name SeChangeNotifyPrivilege",
            f"  Invoke-Tool sc.exe failure $name reset= 86400 actions= {FAILURE_ACTIONS}",
            "  Invoke-Tool icacls.exe $dir /grant:r ('*' + $serviceSid + ':(OI)(CI)(RX)') /Q",
            "  Invoke-Tool icacls.exe $key /grant:r ('*' + $serviceSid + ':(R)') /Q",
            "  # Fail closed: read every right back before the service may start.",
            "  Assert-Closed",
            "  Start-Service -Name $name",
            "} catch {",
            "  Undo-Install",
            "  throw",
            "} finally { $mutex.ReleaseMutex() }",
            "Write-Output 'ragon-public-web-ready'",
            "Write-Output (Get-Content -LiteralPath ($key + '.pub'))",
            "",
        ]
        return "\r\n".join(lines)

    @classmethod
    def uninstall_script(cls, state_dir: str = STATE_DIR_DEFAULT, purge_key: bool = False) -> str:
        """The administrator's uninstall script.

        Args:
            state_dir: The service's state directory.
            purge_key: Also delete the key, the configuration and the directory.

        Returns:
            str: PowerShell that stops and deletes the service; the key stays. With `purge_key` it
            then deletes the files the service has, by name, in a directory that is closed and whose
            configuration is this service's; otherwise it refuses before it changes anything.

        Raises:
            WindowsServiceError: When the directory is not plain, or a purge is asked for while
                `[features] public_web` is off.
        """
        _path(state_dir, "the state directory")
        if purge_key:
            cls._require_switch()
            done = ["Write-Output 'ragon-public-web-purged'", ""]
            return "\r\n".join([*cls._preamble(state_dir), *_PURGE.split("\n"), *done])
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
