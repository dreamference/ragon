r"""The public page's serving path on a Windows primary (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md PW-65, row PW15).

On Windows the reverse tunnel and the loopback listener run as one Windows service, started at boot,
under a dedicated account that nobody can sign in with: the virtual service account
`NT SERVICE\\ragon-public-web` (no password to keep, no interactive or network sign-in by
construction, its own SID for file rights). This module only *generates* and *checks*; it never runs
anything on this machine:

- `service_config`: the file the service host reads (the ssh argv with the forwards, the loopback
  listener's bind);
- `install_script`, `uninstall_script`: the PowerShell the administrator runs once (the account's
  directory is locked before the key is made, so the key is never readable by anyone else);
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
# Well-known SIDs: the local administrators group and the system account. icacls prints names; the
# script grants by SID so the group's localized name never matters.
ADMINS_SID: Final[str] = "*S-1-5-32-544"
# The rights bits a read-only grant may hold (ReadAndExecute): anything outside this mask is write.
READ_MASK: Final[int] = 1179817
_SID_WORDS: Final[int] = 5
STATE_DIR_DEFAULT: Final[str] = "C:\\ProgramData\\Ragon\\public-web"
SSH_DEFAULT: Final[str] = "C:\\Windows\\System32\\OpenSSH\\ssh.exe"
LOOPBACK: Final[str] = "127.0.0.1"
# The only rights the service account has on its key and directory: read and execute for the
# directory, read for the key. Administrators have full control.
FAILURE_ACTIONS: Final[str] = "restart/10000/restart/10000/restart/60000"

# What an administrator-run script may be given. Paths: a drive letter, backslashes, no quote, no
# shell metacharacter, no control character, no `..` step.
_PATH: Final[re.Pattern[str]] = re.compile(
    r"[A-Za-z]:\\(?:[A-Za-z0-9 _.\-()]+\\)*[A-Za-z0-9 _.\-()]+"
)
_NAME_LABEL: Final[str] = r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?"
_DNS: Final[re.Pattern[str]] = re.compile(rf"{_NAME_LABEL}(?:\.{_NAME_LABEL})+")
_USER: Final[re.Pattern[str]] = re.compile(r"[a-z_][a-z0-9_-]{0,31}")
_PORT_MAX: Final[int] = 0xFFFF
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


def service_sid(name: str = SERVICE_NAME) -> str:
    """The virtual service account's SID: S-1-5-80 plus the SHA-1 of the upper-cased name."""
    digest = hashlib.sha1(name.upper().encode("utf-16-le"), usedforsecurity=False).digest()
    words = [int.from_bytes(digest[i * 4 : i * 4 + 4], "little") for i in range(_SID_WORDS)]
    return "S-1-5-80-" + "-".join(str(word) for word in words)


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
        """The administrator's install script.

        Args:
            dns_name: The box's public DNS name.
            tunnel_user: The box's tunnel account.
            state_dir: The service's state directory.
            ssh: The OpenSSH client.
            ragon: The node's `ragon.exe`.

        Returns:
            str: PowerShell that locks the directory before the key exists, makes the key, writes the
            configuration, creates the service under the virtual account, checks the rights it set
            and starts it. Any failing step stops it (`$ErrorActionPreference = 'Stop'`).
        """
        cls.validate(dns_name, tunnel_user, state_dir, ssh, ragon)
        config = cls.service_config(dns_name, tunnel_user, state_dir, ssh)
        grant = f"{SERVICE_ACCOUNT}:(OI)(CI)(RX)"
        lines = [
            "# Written by `ragon web public setup` (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md PW-65).",
            "param([string]$ConfirmRevoked = '')",
            "$ErrorActionPreference = 'Stop'",
            "Set-StrictMode -Version 2",
            "$id = [Security.Principal.WindowsIdentity]::GetCurrent()",
            "if (-not (New-Object Security.Principal.WindowsPrincipal $id).IsInRole("
            "[Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'run as an administrator' }",
            f"$name = {_quote(SERVICE_NAME)}",
            f"$account = {_quote(SERVICE_ACCOUNT)}",
            f"$serviceSid = {_quote(service_sid())}",
            f"$readMask = {READ_MASK}",
            f"$dir = {_quote(state_dir)}",
            f"$ssh = {_quote(ssh)}",
            "if (-not (Test-Path -LiteralPath $ssh)) { throw 'the OpenSSH client is not installed' }",
            "$adminSid = New-Object Security.Principal.SecurityIdentifier('S-1-5-32-544')",
            "# One install at a time, taken before anything is read or changed.",
            "$mutex = New-Object System.Threading.Mutex($false, 'Global\\ragon-public-web-install')",
            "if (-not $mutex.WaitOne(0)) { throw 'another install of the service is running' }",
            "function Lock-Path($path, $isDir) {",
            "  if ($isDir) { $acl = New-Object Security.AccessControl.DirectorySecurity"
            "; $inherit = 'ContainerInherit,ObjectInherit' }",
            "  else { $acl = New-Object Security.AccessControl.FileSecurity; $inherit = 'None' }",
            "  $acl.SetOwner($adminSid)",
            "  $acl.SetAccessRuleProtection($true, $false)",
            "  $acl.AddAccessRule((New-Object Security.AccessControl.FileSystemAccessRule("
            "$adminSid, 'FullControl', $inherit, 'None', 'Allow')))",
            "  Set-Acl -LiteralPath $path -AclObject $acl",
            "}",
            "function Assert-Exact($path) {",
            "  $acl = Get-Acl -LiteralPath $path",
            "  if (-not $acl.AreAccessRulesProtected) { throw ('inherited rights on ' + $path) }",
            "  if ($acl.GetOwner([Security.Principal.SecurityIdentifier]).Value -ne $adminSid.Value)"
            " { throw ('unexpected owner on ' + $path) }",
            "  $rules = @($acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier]))",
            "  if ($rules.Count -ne 1) { throw ('unexpected entries on ' + $path) }",
            "  if ($rules[0].IdentityReference.Value -ne $adminSid.Value -or $rules[0].IsInherited"
            " -or $rules[0].AccessControlType -ne 'Allow'"
            " -or $rules[0].FileSystemRights -ne 'FullControl')"
            " { throw ('unexpected access on ' + $path) }",
            "}",
            "function Assert-Regular($path) {",
            "  if (-not (Test-Path -LiteralPath $path)) { return }",
            "  $item = Get-Item -LiteralPath $path -Force",
            "  if ($item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint))"
            " { throw ('not a regular file: ' + $path) }",
            "}",
            "function Test-Trusted($path) {",
            "  # Trusted only when protected, owned by the administrators, with explicit Allow entries",
            "  # for the administrators and, read-only, the exact service SID: nothing else.",
            "  $acl = Get-Acl -LiteralPath $path",
            "  if (-not $acl.AreAccessRulesProtected) { return $false }",
            "  if ($acl.GetOwner([Security.Principal.SecurityIdentifier]).Value -ne $adminSid.Value)"
            " { return $false }",
            "  foreach ($ace in $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {",
            "    if ($ace.IsInherited -or $ace.AccessControlType -ne 'Allow') { return $false }",
            "    $sid = $ace.IdentityReference.Value",
            "    if ($sid -eq $adminSid.Value) { continue }",
            "    if ($sid -ne $serviceSid) { return $false }",
            "    if (([int]$ace.FileSystemRights -band (-bnot $readMask)) -ne 0) { return $false }",
            "  }",
            "  return $true",
            "}",
            "function Test-NoForeignWrite($path) {",
            "  # A file that is not ours yet (known_hosts): administrator-owned, and no principal but",
            "  # the administrators and SYSTEM may write, change rights or take ownership.",
            "  $acl = Get-Acl -LiteralPath $path",
            "  if ($acl.GetOwner([Security.Principal.SecurityIdentifier]).Value -ne $adminSid.Value)"
            " { return $false }",
            "  foreach ($ace in $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {",
            "    if ($ace.AccessControlType -ne 'Allow') { continue }",
            "    $sid = $ace.IdentityReference.Value",
            "    if ($sid -eq $adminSid.Value -or $sid -eq 'S-1-5-18') { continue }",
            "    if (([int]$ace.FileSystemRights -band (-bnot $readMask)) -ne 0) { return $false }",
            "  }",
            "  return $true",
            "}",
            "function Get-PubBody($text) { return (($text -split '\\s+')[0..1] -join ' ') }",
            "$key = Join-Path $dir 'tunnel_ed25519'",
            "$pub = $key + '.pub'",
            "$hosts = Join-Path $dir 'known_hosts'",
            "$record = Join-Path $dir 'service.json'",
            "$madeKey = $false",
            "$created = $false",
            "$rollback = {",
            "  $left = @()",
            "  if ($created -and (Get-Service -Name $name -ErrorAction SilentlyContinue)) {",
            "    Stop-Service -Name $name -Force -ErrorAction SilentlyContinue",
            "    & sc.exe delete $name | Out-Null",
            "    if ($LASTEXITCODE -ne 0) { $left += 'the service' }",
            "  }",
            "  if ($madeKey) {",
            "    Remove-Item -LiteralPath $key, $pub -Force -ErrorAction SilentlyContinue",
            "    if (Test-Path -LiteralPath $key) { $left += 'the key' }",
            "  }",
            "  if ($left.Count) { Write-Warning ('rollback left ' + ($left -join ' and ')) }",
            "}",
            "try {",
            "  # Checked again under the mutex: a conflicting install that finished meanwhile is seen.",
            "  if (Get-Service -Name $name -ErrorAction SilentlyContinue) {"
            " throw 'the service exists; uninstall it first' }",
            "  # The directory is locked and read back (owner, protection, the one entry) before",
            "  # anything secret is put in it; explicit entries of an earlier directory are replaced.",
            "  New-Item -ItemType Directory -Force -Path $dir | Out-Null",
            "  if ((Get-Item -LiteralPath $dir -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)"
            " { throw 'the state directory is a link' }",
            "  Lock-Path $dir $true",
            "  Assert-Exact $dir",
            "  Assert-Regular $key",
            "  Assert-Regular $pub",
            "  Assert-Regular $hosts",
            "  Assert-Regular $record",
            "  $keygen = Join-Path (Split-Path -Parent $ssh) 'ssh-keygen.exe'",
            "  if ((Test-Path -LiteralPath $key) -and -not (Test-Trusted $key)) {",
            "    # Confidentiality is uncertain: the old key must be revoked at the relay first. It is",
            "    # deleted only when the operator confirms that, by its fingerprint; else nothing changes.",
            "    $old = (& $keygen -l -f $key)",
            "    if ($LASTEXITCODE -ne 0 -or -not $old)"
            " { throw 'cannot read the old key; revoke it, delete it by hand' }",
            "    $fingerprint = ($old -split '\\s+')[1]",
            "    if ($ConfirmRevoked -cne $fingerprint) {",
            "      throw ('the existing key is not trusted; revoke ' + $fingerprint + ' at the relay,"
            " then run again with -ConfirmRevoked ' + $fingerprint)",
            "    }",
            "    Remove-Item -LiteralPath $key -Force -ErrorAction Stop",
            "    if (Test-Path -LiteralPath $pub) { Remove-Item -LiteralPath $pub -Force -ErrorAction Stop }",
            "  }",
            "  if (-not (Test-Path -LiteralPath $key)) {",
            "    $madeKey = $true",
            "    & $keygen -q -t ed25519 -N '' -C ragon-public-web -f $key",
            "    if ($LASTEXITCODE -ne 0) { throw 'ssh-keygen failed' }",
            "  }",
            "  Lock-Path $key $false",
            "  Assert-Exact $key",
            "  # The public key must be this private key's: it is rewritten from the private key when it",
            "  # is missing, differs, or is not protected.",
            "  $derived = (& $keygen -y -f $key)",
            "  if ($LASTEXITCODE -ne 0 -or -not $derived) { throw 'ssh-keygen -y failed' }",
            "  $derivedBody = Get-PubBody ($derived -join ' ')",
            "  if (-not (Test-Path -LiteralPath $pub) -or (Get-PubBody (Get-Content -LiteralPath $pub -Raw))"
            " -cne $derivedBody -or -not (Test-Trusted $pub)) {",
            "    if (Test-Path -LiteralPath $pub) { Remove-Item -LiteralPath $pub -Force -ErrorAction Stop }",
            "    Set-Content -LiteralPath $pub -Value ($derivedBody + ' ragon-public-web') -Encoding ascii",
            "  }",
            "  Lock-Path $pub $false",
            "  Assert-Exact $pub",
            "  # known_hosts pins the relay: refused when anyone but the administrators can write it.",
            "  if (Test-Path -LiteralPath $hosts) {",
            "    if (-not (Test-NoForeignWrite $hosts))"
            " { throw 'known_hosts is writable by others or not owned by the administrators' }",
            "    Lock-Path $hosts $false",
            "    Assert-Exact $hosts",
            "  }",
            "  $config = @'",
            *config.rstrip("\n").split("\n"),
            "'@",
            "  if (Test-Path -LiteralPath $record) { Remove-Item -LiteralPath $record -Force"
            " -ErrorAction Stop }",
            "  Set-Content -LiteralPath $record -Value $config -Encoding ascii",
            "  Lock-Path $record $false",
            "  Assert-Exact $record",
            "  if (Get-Service -Name $name -ErrorAction SilentlyContinue) {"
            " throw 'the service appeared during the install' }",
            "  # The service: automatic start (boot), the virtual account, no extra privileges.",
            f"  $bin = {_quote(cls.command_line(ragon, state_dir))}",
            "  $empty = New-Object System.Security.SecureString",
            "  $credential = New-Object System.Management.Automation.PSCredential($account, $empty)",
            "  New-Service -Name $name -BinaryPathName $bin -DisplayName 'Ragon public web page' "
            "-StartupType Automatic -Credential $credential | Out-Null",
            "  $created = $true",
            "  & sc.exe sidtype $name unrestricted | Out-Null",
            "  if ($LASTEXITCODE -ne 0) { throw 'sc.exe sidtype failed' }",
            "  & sc.exe privs $name SeChangeNotifyPrivilege | Out-Null",
            "  if ($LASTEXITCODE -ne 0) { throw 'sc.exe privs failed' }",
            f"  & sc.exe failure $name reset= 86400 actions= {FAILURE_ACTIONS} | Out-Null",
            "  if ($LASTEXITCODE -ne 0) { throw 'sc.exe failure failed' }",
            "  # The virtual account exists once the service does: only then is it granted its rights.",
            f"  & icacls.exe $dir /grant:r {_quote(grant)}",
            "  if ($LASTEXITCODE -ne 0) { throw 'icacls failed granting the directory' }",
            f"  & icacls.exe $key /grant:r {_quote(SERVICE_ACCOUNT + ':(R)')}",
            "  if ($LASTEXITCODE -ne 0) { throw 'icacls failed granting the key' }",
            f"  & icacls.exe $record /grant:r {_quote(SERVICE_ACCOUNT + ':(R)')}",
            "  if ($LASTEXITCODE -ne 0) { throw 'icacls failed granting the record' }",
            "  if (Test-Path -LiteralPath $hosts) {",
            f"    & icacls.exe $hosts /grant:r {_quote(SERVICE_ACCOUNT + ':(R)')}",
            "    if ($LASTEXITCODE -ne 0) { throw 'icacls failed granting known_hosts' }",
            "  }",
            "  # Fail closed: read every protected path back (owner, protection, explicit entries, the",
            "  # administrators and the exact service SID read-only); a failure removes the service and",
            "  # a key made here. The service does not start before this passes.",
            "  $checked = @($dir, $key, $pub, $record)",
            "  if (Test-Path -LiteralPath $hosts) { $checked += $hosts }",
            "  foreach ($item in $checked) {",
            "    if (-not (Test-Trusted $item)) { throw ('unexpected access or owner on ' + $item) }",
            "  }",
            "  Start-Service -Name $name",
            "  if ((Get-Service -Name $name).Status -ne 'Running') { throw 'the service did not start' }",
            "} catch {",
            "  & $rollback",
            "  throw",
            "} finally {",
            "  $mutex.ReleaseMutex()",
            "}",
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
            purge_key: Whether the key and the directory are deleted too (the default keeps them).

        Returns:
            str: PowerShell that stops and deletes the service; the key stays unless purged.
        """
        _path(state_dir, "the state directory")
        lines = [
            "$ErrorActionPreference = 'Stop'",
            f"$name = {_quote(SERVICE_NAME)}",
            f"$dir = {_quote(state_dir)}",
            "# One install or uninstall at a time (the install's mutex).",
            "$mutex = New-Object System.Threading.Mutex($false, 'Global\\ragon-public-web-install')",
            "if (-not $mutex.WaitOne(0)) { throw 'an install or uninstall of the service is running' }",
            "try {",
            "if (Get-Service -Name $name -ErrorAction SilentlyContinue) {",
            "  Stop-Service -Name $name -Force -ErrorAction SilentlyContinue",
            "  & sc.exe delete $name | Out-Null",
            "  if ($LASTEXITCODE -ne 0) { throw 'sc.exe delete failed' }",
            "}",
        ]
        if purge_key:
            lines += [
                "# Only the files this service made are removed; anything else keeps the directory.",
                "if (Test-Path -LiteralPath $dir) {",
                "  if ((Get-Item -LiteralPath $dir -Force).Attributes -band"
                " [IO.FileAttributes]::ReparsePoint) { throw 'the state directory is a link' }",
                "  $adminSid = New-Object Security.Principal.SecurityIdentifier('S-1-5-32-544')",
                f"  $serviceSid = {_quote(service_sid())}",
                f"  $readMask = {READ_MASK}",
                "  function Assert-Acl($path) {",
                "    # Protected, administrator-owned, explicit Allow entries only: the administrators and",
                "    # the exact service SID, read-only. The install set exactly this; anything else is",
                "    # not what the install made, and nothing is trusted or removed.",
                "    $acl = Get-Acl -LiteralPath $path",
                "    if (-not $acl.AreAccessRulesProtected) { throw ('inherited rights on ' + $path) }",
                "    if ($acl.GetOwner([Security.Principal.SecurityIdentifier]).Value -ne $adminSid.Value)"
                " { throw ('not owned by the administrators: ' + $path) }",
                "    foreach ($ace in $acl.GetAccessRules($true, $true,"
                " [Security.Principal.SecurityIdentifier])) {",
                "      $who = $ace.IdentityReference.Value",
                "      if ($ace.IsInherited -or $ace.AccessControlType -ne 'Allow')"
                " { throw ('unexpected access on ' + $path + ': ' + $who) }",
                "      if ($who -eq $adminSid.Value) { continue }",
                "      if ($who -ne $serviceSid -or ([int]$ace.FileSystemRights -band (-bnot $readMask)) -ne 0)"
                " { throw ('unexpected access on ' + $path + ': ' + $who) }",
                "    }",
                "  }",
                "  function Assert-Ours($path) {",
                "    $item = Get-Item -LiteralPath $path -Force",
                "    if ($item.PSIsContainer -or ($item.Attributes -band"
                " [IO.FileAttributes]::ReparsePoint)) { throw ('not a regular file: ' + $path) }",
                "    Assert-Acl $path",
                "  }",
                "  # The directory itself must be the protected one the install made.",
                "  Assert-Acl $dir",
                "  # The record is trusted only when it is a protected, administrator-owned regular",
                "  # file whose JSON names this service and this directory's key and known_hosts.",
                "  $marker = Join-Path $dir 'service.json'",
                "  if (-not (Test-Path -LiteralPath $marker)) {",
                "    throw 'the directory is not this service state; nothing was removed'",
                "  }",
                "  Assert-Ours $marker",
                "  try { $record = Get-Content -LiteralPath $marker -Raw | ConvertFrom-Json }",
                "  catch { throw 'the directory is not this service state; nothing was removed' }",
                "  if ($record.service -ne $name -or @($record.tunnel) -notcontains"
                " (Join-Path $dir 'tunnel_ed25519') -or @($record.tunnel) -notcontains"
                " ('UserKnownHostsFile=' + (Join-Path $dir 'known_hosts'))) {",
                "    throw 'the directory is not this service state; nothing was removed'",
                "  }",
                "  $present = @()",
                "  foreach ($file in @('tunnel_ed25519', 'tunnel_ed25519.pub', 'known_hosts')) {",
                "    $path = Join-Path $dir $file",
                "    if (Test-Path -LiteralPath $path) { Assert-Ours $path; $present += $path }",
                "  }",
                "  $failed = @()",
                "  foreach ($path in $present) {",
                "    try { Remove-Item -LiteralPath $path -Force -ErrorAction Stop }",
                "    catch { $failed += (Split-Path -Leaf $path) }",
                "  }",
                "  # The record goes last and only when every other removal worked, so a retry",
                "  # still finds it.",
                "  if ($failed.Count) { throw ('could not remove: ' + ($failed -join ', ')) }",
                "  $others = @(Get-ChildItem -LiteralPath $dir -Force | Where-Object"
                " { $_.FullName -ne $marker })",
                "  if ($others.Count -gt 0) {",
                "    throw 'other files remain in the state directory; left in place'",
                "  }",
                "  try { Remove-Item -LiteralPath $marker -Force -ErrorAction Stop }",
                "  catch { throw 'could not remove: service.json' }",
                "  Remove-Item -LiteralPath $dir -Force -ErrorAction Stop",
                "}",
            ]
        lines += [
            "} finally { $mutex.ReleaseMutex() }",
            "Write-Output 'ragon-public-web-removed'",
            "",
        ]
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
            if not separator or not port_text.isdigit() or not fields[4].isdigit():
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
