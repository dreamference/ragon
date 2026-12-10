"""The public page's Windows serving path (PUBLIC_WEB row PW15), against stand-ins only.

Nothing runs PowerShell, icacls or netstat: the generated scripts and configuration are pinned by golden
files under `tests/golden/windows_service/` (regenerate with `RAGON_UPDATE_GOLDEN=1`, read the diff), and
the checkers read fake tool output laid out as Windows prints it.
"""

import json
import os
import re
from pathlib import Path

import pytest

from dreamference.remote.remote_windows_service import (
    SERVICE_ACCOUNT,
    Socket,
    WindowsServiceError,
)
from dreamference.remote.remote_windows_service import (
    RemoteWindowsService as Service,
)

GOLDEN = Path(__file__).parent / "golden" / "windows_service"
BOX = "relay.example.org"
DIR = "C:\\ProgramData\\Ragon\\public-web"
KEY = DIR + "\\tunnel_ed25519"


def _golden(name: str, text: str) -> None:
    path = GOLDEN / name
    if os.environ.get("RAGON_UPDATE_GOLDEN"):
        path.write_bytes(text.encode())
    assert text == path.read_bytes().decode(), f"{name} differs from its golden file"


def test_goldens() -> None:
    _golden("install.ps1", Service.install_script(BOX, "tunnel"))
    _golden("uninstall.ps1", Service.uninstall_script())
    _golden("uninstall-purge.ps1", Service.uninstall_script(purge_key=True))
    _golden(
        "service.json",
        Service.service_config(BOX, "tunnel", DIR, "C:\\Windows\\System32\\OpenSSH\\ssh.exe"),
    )


def test_the_configuration_binds_loopback_and_forwards_only_the_public_ports() -> None:
    config = json.loads(Service.service_config(BOX, "tunnel", DIR, "C:\\ssh.exe"))
    assert config["listener"]["bind"] == "127.0.0.1"
    argv = config["tunnel"]
    forwards = [argv[i + 1] for i, word in enumerate(argv) if word == "-R"]
    assert forwards and all(
        f.startswith("127.0.0.1:") and f.split(":")[2] == "127.0.0.1" for f in forwards
    )
    assert "StrictHostKeyChecking=yes" in argv and "ExitOnForwardFailure=yes" in argv
    assert argv[argv.index("-F") + 1] == "NUL"
    assert argv[-1] == f"tunnel@{BOX}"


def test_the_install_script_orders_lock_before_key_and_fails_closed() -> None:
    script = Service.install_script(BOX, "tunnel")
    assert "$ErrorActionPreference = 'Stop'" in script
    assert script.index("Assert-Exact $dir") < script.index("ssh-keygen.exe")
    assert script.index("ssh-keygen.exe") < script.index("Assert-Exact $key")
    assert (
        script.index("Assert-Exact $key")
        < script.index("New-Service")
        < script.index("/grant:r 'NT SERVICE")
    )
    assert script.index("Get-Acl") < script.index("Start-Service")
    assert "-StartupType Automatic" in script and "NT SERVICE\\ragon-public-web" in script
    assert "sc.exe delete $name" in script  # a bad ACL read-back removes the service
    assert "Everyone" not in script and "Users" not in script


@pytest.mark.parametrize(
    "kwargs",
    [
        {"dns_name": "relay.example.org'; calc; '"},
        {"dns_name": "relay"},
        {"dns_name": BOX, "tunnel_user": "a b"},
        {"dns_name": BOX, "state_dir": "C:\\x\\..\\y"},
        {"dns_name": BOX, "state_dir": "C:\\x'y"},
        {"dns_name": BOX, "state_dir": "relative\\dir"},
        {"dns_name": BOX, "state_dir": "C:\\x\r\ny"},
        {"dns_name": BOX, "ssh": 'C:\\a" -x "b'},
        {"dns_name": BOX, "ragon": "C:\\a$(x)\\ragon.exe"},
    ],
)
def test_bad_inputs_generate_nothing(kwargs) -> None:
    kwargs = {"tunnel_user": "tunnel", **kwargs}
    with pytest.raises(WindowsServiceError):
        Service.install_script(**kwargs)


def test_uninstall_keeps_the_key_unless_purged() -> None:
    assert "Remove-Item" not in Service.uninstall_script()
    assert "Remove-Item" in Service.uninstall_script(purge_key=True)
    with pytest.raises(WindowsServiceError):
        Service.uninstall_script("C:\\a'b")


GOOD_KEY = f"""{KEY} {SERVICE_ACCOUNT}:(R)
         BUILTIN\\Administrators:(F)

Successfully processed 1 files; Failed processing 0 files
"""


def test_key_acl_accepts_the_intended_rights() -> None:
    assert Service.key_acl_violations(GOOD_KEY, KEY) == []


@pytest.mark.parametrize(
    "extra",
    [
        "         NT AUTHORITY\\SYSTEM:(F)",
        "         BUILTIN\\Users:(R)",
        "         Everyone:(R)",
        f"         {SERVICE_ACCOUNT}:(I)(R)",
        "         BUILTIN\\Administrators:(I)(F)",
    ],
)
def test_key_acl_refuses_extra_or_inherited_entries(extra: str) -> None:
    assert Service.key_acl_violations(GOOD_KEY.replace("\n\nSuccess", f"\n{extra}\n\nSuccess"), KEY)


@pytest.mark.parametrize(
    "rights",
    [
        "(R,W)",
        "(R,WD)",
        "(RX,WD,AD)",
        "(DE)",
        "(R,DC)",
        "(F)",
        "(M)",
        "(WDAC)",
        "(OI)(CI)(R,WEA)",
        "(DENY)(R)",
    ],
)
def test_key_acl_allow_lists_read_for_the_service_account(rights: str) -> None:
    text = f"{KEY} {SERVICE_ACCOUNT}:{rights}\n BUILTIN\\Administrators:(F)\n"
    assert Service.key_acl_violations(text, KEY)


@pytest.mark.parametrize("rights", ["(R)", "(RX)", "(R,RA)", "(OI)(CI)(RX)", "(RD,REA,RA,RC)"])
def test_key_acl_accepts_read_forms(rights: str) -> None:
    assert (
        Service.key_acl_violations(
            f"{KEY} {SERVICE_ACCOUNT}:{rights}\n BUILTIN\\Administrators:(F)\n", KEY
        )
        == []
    )


def test_script_line_endings_are_all_crlf_and_owner_is_checked() -> None:
    for text in (
        Service.install_script(BOX, "tunnel"),
        Service.uninstall_script(),
        Service.uninstall_script(purge_key=True),
    ):
        assert "\n" not in text.replace("\r\n", "")
    assert "GetOwner([Security.Principal.SecurityIdentifier]).Value -ne $adminSid.Value" in (
        Service.install_script(BOX, "tunnel")
    )


def _install() -> list[str]:
    return Service.install_script(BOX, "tunnel").split("\r\n")


def test_a_stale_directory_is_reset_and_read_back_before_the_key_exists() -> None:
    # Finding 1: explicit entries of other principals on a reused directory must not survive.
    lines = _install()
    text = "\r\n".join(lines)
    assert "/inheritance:r /grant:r" not in text  # the partial icacls form is gone
    lock = text.index("Lock-Path $dir $true")
    assert lock < text.index("Assert-Exact $dir") < text.index("& $keygen -q")
    body = text[text.index("function Lock-Path") : text.index("function Assert-Exact")]
    # a fresh security descriptor: owner set, inheritance cut, exactly one administrators entry
    assert "New-Object Security.AccessControl.DirectorySecurity" in body
    assert "SetOwner($adminSid)" in body and "SetAccessRuleProtection($true, $false)" in body
    assert body.count("AddAccessRule") == 1
    check = text[text.index("function Assert-Exact") : text.index("# The directory is locked")]
    for needle in ("AreAccessRulesProtected", "GetOwner(", "$rules.Count -ne 1", "IsInherited"):
        assert needle in check
    assert "the state directory is a link" in text


def test_a_failed_install_removes_the_service_and_a_key_made_here() -> None:
    text = "\r\n".join(_install())
    try_at, catch_at = text.index("\r\ntry {"), text.index("} catch {")
    assert try_at < text.index("& $keygen -q") < text.index("Assert-Exact $key") < catch_at
    assert text.index("unexpected access or owner on") < catch_at
    assert text[catch_at:].startswith("} catch {\r\n  & $rollback\r\n  throw\r\n}")
    rollback = text[text.index("$rollback = {") : try_at]
    assert "sc.exe delete $name" in rollback and "$LASTEXITCODE -ne 0" in rollback
    assert "if ($madeKey)" in rollback and "Remove-Item -LiteralPath $key" in rollback
    assert text.index("$madeKey = $true") < text.index("& $keygen -q")
    # the start is inside the guarded block too (a failed start rolls back)
    assert text.index("Start-Service") < catch_at


@pytest.mark.parametrize(
    ("step", "message"),
    [
        ("sc.exe sidtype", "sc.exe sidtype failed"),
        ("sc.exe privs", "sc.exe privs failed"),
        ("sc.exe failure", "sc.exe failure failed"),
        ("icacls.exe $dir /grant:r", "icacls failed granting the directory"),
        ("icacls.exe $key /grant:r", "icacls failed granting the key"),
        ("& $keygen -q", "ssh-keygen failed"),
    ],
)
def test_every_native_step_is_checked_inside_the_rollback_block(step: str, message: str) -> None:
    # Finding 3: the exit status of each native tool is read on the very next line, and the throw
    # lands in the catch block that removes the partial service.
    lines = _install()
    at = next(i for i, line in enumerate(lines) if step in line)
    assert lines[at + 1].strip() == f"if ($LASTEXITCODE -ne 0) {{ throw '{message}' }}"
    assert lines.index("try {") < at < lines.index("} catch {")


def test_purge_removes_only_files_the_service_made_and_reports_failures() -> None:
    # Finding 2: no recursive removal of an arbitrary directory.
    text = Service.uninstall_script(purge_key=True)
    assert (
        "-Recurse" not in text
        and "SilentlyContinue" not in text.split("$dir =")[1].split("# Only")[1]
    )
    assert "the directory is not this service state; nothing was removed" in text
    assert text.index("not this service state") < text.index("Remove-Item")
    for name in ("tunnel_ed25519", "tunnel_ed25519.pub", "known_hosts", "service.json"):
        assert f"'{name}'" in text
    assert "could not remove: " in text and "-ErrorAction Stop" in text
    # an unrelated file keeps the directory (a non-recursive remove of what is left)
    assert text.index("other files remain") < text.rindex("Remove-Item -LiteralPath $dir")
    assert "ragon-public-web" in text and "-notmatch" not in text
    # the default keeps everything
    assert "Remove-Item" not in Service.uninstall_script()


def test_key_acl_refuses_write_for_the_service_and_unreadable_output() -> None:
    assert Service.key_acl_violations(
        f"{KEY} {SERVICE_ACCOUNT}:(F)\n BUILTIN\\Administrators:(F)\n", KEY
    )
    assert Service.key_acl_violations("", KEY)
    assert Service.key_acl_violations(f"{KEY} garbage without rights\n", KEY)
    assert Service.key_acl_violations("Failed processing 1 files\n", KEY)


NETSTAT = """
Active Connections

  Proto  Local Address          Foreign Address        State           PID
  TCP    0.0.0.0:135            0.0.0.0:0              LISTENING       1032
  TCP    127.0.0.1:3100         0.0.0.0:0              LISTENING       4120
  TCP    [::]:445               [::]:0                 LISTENING       4
  TCP    192.168.1.5:50122      203.0.113.9:443        ESTABLISHED     7788
"""
PUBLIC = """  TCP    127.0.0.1:3443         0.0.0.0:0              LISTENING       5000
  TCP    127.0.0.1:3480         0.0.0.0:0              LISTENING       5000
  TCP    [::1]:3443             [::]:0                 LISTENING       5000
"""


def test_the_socket_scan_passes_with_loopback_only_additions() -> None:
    before = Service.listening_sockets(NETSTAT)
    after = Service.listening_sockets(NETSTAT + PUBLIC)
    assert Socket("::", 445, 4) in before and len(before) == 3
    assert Service.scan_violations(before, after) == []


@pytest.mark.parametrize(
    "line",
    [
        "  TCP    0.0.0.0:3443           0.0.0.0:0              LISTENING       5000",
        "  TCP    [::]:3480              [::]:0                 LISTENING       5000",
        "  TCP    192.168.1.5:9999       0.0.0.0:0              LISTENING       5000",
        "  TCP    [fe80::1%12]:9999      [::]:0                 LISTENING       5000",
    ],
)
def test_the_socket_scan_refuses_a_new_non_loopback_socket(line: str) -> None:
    before = Service.listening_sockets(NETSTAT)
    after = Service.listening_sockets(NETSTAT + PUBLIC + line + "\n")
    assert Service.scan_violations(before, after)


def test_the_socket_scan_refuses_a_missing_listener_and_unreadable_lines() -> None:
    before = Service.listening_sockets(NETSTAT)
    assert Service.scan_violations(before, before)
    with pytest.raises(WindowsServiceError):
        Service.listening_sockets("  TCP    127.0.0.1:x   0.0.0.0:0   LISTENING   1\n")
    with pytest.raises(WindowsServiceError):
        Service.listening_sockets("  TCP    127.0.0.1:80\n")


def test_loopback_forms() -> None:
    assert (
        Service.is_loopback("127.0.0.1")
        and Service.is_loopback("::1")
        and Service.is_loopback("::ffff:127.0.0.1")
    )
    assert not any(
        Service.is_loopback(a) for a in ("0.0.0.0", "::", "10.0.0.1", "garbage", "::1%1")
    )


def _between(text: str, start: str, end: str) -> str:
    return text[text.index(start) : text.index(end)]


def test_an_existing_key_is_reused_only_when_its_acl_and_type_are_trusted() -> None:
    # Round 2 finding 1: an admin-owned key that others could read is revoked and replaced.
    text = "\r\n".join(_install())
    trusted = _between(text, "function Test-Trusted", "function Test-NoForeignWrite")
    for needle in ("AreAccessRulesProtected", "GetOwner(", "IsInherited", "'Allow'", "$serviceSid"):
        assert needle in trusted
    assert "S-1-5-80-*" not in text and "-notlike" not in text
    assert trusted.count("return $false") == 5 and "return $true" in trusted
    reuse = _between(text, "  Assert-Regular $key\r", "& $keygen -q")
    assert "-not (Test-Trusted $key)" in reuse
    assert "Remove-Item -LiteralPath $key, $pub" not in reuse
    # the optional .pub is checked on its own, so a missing one cannot abort after the key is gone
    key_rm = "Remove-Item -LiteralPath $key -Force -ErrorAction Stop"
    pub_rm = "if (Test-Path -LiteralPath $pub) { Remove-Item -LiteralPath $pub -Force -ErrorAction Stop }"
    assert key_rm in reuse and pub_rm in reuse and reuse.index(key_rm) < reuse.index(pub_rm)
    assert reuse.index("Test-Trusted") < reuse.index("Test-Path -LiteralPath $key)) {")
    # type check: a directory or a link is refused for the key, its .pub, known_hosts, service.json
    regular = _between(text, "function Assert-Regular", "function Test-Trusted")
    assert "PSIsContainer" in regular and "ReparsePoint" in regular and "throw" in regular
    for target in (
        "Assert-Regular $key\r",
        "Assert-Regular $pub",
        "Assert-Regular $hosts",
        "Assert-Regular $record",
    ):
        assert target in text
    assert text.index("Assert-Regular $record") < text.index("Set-Content -LiteralPath $record")
    assert "Remove-Item -LiteralPath $record -Force -ErrorAction Stop" in text


def test_rollback_is_scoped_to_this_install_and_covers_start() -> None:
    # Round 2 finding 3: only a service this run created is removed; Start-Service is guarded.
    text = "\r\n".join(_install())
    rollback = _between(text, "$rollback = {", "\r\ntry {")
    assert "$created -and (Get-Service" in rollback
    assert text.index("$created = $false") < text.index("$rollback = {")
    assert text.index("New-Service") < text.index("$created = $true") < text.index("Start-Service")
    assert text.index("Start-Service") < text.index("} catch {")
    assert "the service did not start" in text
    # conflicting installs: one at a time, the mutex is always released
    assert "another install of the service is running" in text
    assert text.index("WaitOne(0)") < text.index("Lock-Path $dir $true")
    assert text.index("$mutex.ReleaseMutex()") > text.index("} finally {")
    assert text.index("} finally {") < text.index("ReleaseMutex()")
    assert (
        text.index("} catch {") < text.index("} finally {") < text.index("ragon-public-web-ready")
    )


def test_purge_trusts_a_validated_record_and_keeps_it_until_the_rest_is_gone() -> None:
    # Round 2 finding 2: a text match is no proof; the marker is removed last, after success.
    text = Service.uninstall_script(purge_key=True)
    ours = _between(text, "function Assert-Acl", "$marker = Join-Path")
    for needle in ("PSIsContainer", "ReparsePoint", "GetOwner(", "'Allow'", "unexpected access"):
        assert needle in ours
    assert "-notmatch" not in text
    record = _between(text, "$marker = Join-Path", "$present = @()")
    assert "Assert-Ours $marker" in record and "ConvertFrom-Json" in record
    assert "$record.service -ne $name" in record
    assert "tunnel_ed25519'" in record and "UserKnownHostsFile=" in record
    assert text.index("$present = @()") < text.index("Assert-Ours $path")
    assert text.index("Assert-Ours $path") < text.index("Remove-Item")
    # the other files go first, a failure throws before the record is touched
    assert "'service.json'" not in _between(text, "$present = @()", "$failed.Count")
    assert text.index("could not remove: ' + ($failed") < text.index(
        "Remove-Item -LiteralPath $marker"
    )
    assert text.index("Remove-Item -LiteralPath $marker") < text.rindex(
        "Remove-Item -LiteralPath $dir"
    )
    assert "catch { throw 'could not remove: service.json' }" in text


def _purge() -> str:
    return Service.uninstall_script(purge_key=True)


def test_service_sid_is_derived_from_the_name() -> None:
    # Round 3 finding 1: the exact virtual-account SID, never any service SID.
    from dreamference.remote.remote_windows_service import service_sid

    sid = service_sid()
    assert re.fullmatch(r"S-1-5-80(-\d{1,10}){5}", sid)
    assert service_sid("Other") != sid and service_sid("RAGON-PUBLIC-WEB") == sid
    for text in ("\r\n".join(_install()), _purge()):
        assert f"$serviceSid = '{sid}'" in text
        assert "S-1-5-80-*" not in text and "-notlike" not in text


def test_the_service_sid_may_hold_read_rights_only() -> None:
    # Round 3 findings 1 and 3: write bits are tested against a read mask on the trust check
    # and again in the purge check.
    install, purge = "\r\n".join(_install()), _purge()
    assert "$readMask = 1179817" in install and "$readMask = 1179817" in purge
    trusted = _between(install, "function Test-Trusted", "function Test-NoForeignWrite")
    assert "-bnot $readMask" in trusted
    assert "-bnot $readMask" in _between(purge, "function Assert-Acl", "function Assert-Ours")


def test_a_replaced_key_needs_the_old_one_confirmed_revoked_first() -> None:
    # Round 3 finding 1: local deletion alone leaves the relay's authorization active.
    text = "\r\n".join(_install())
    assert text.startswith("# Written by") and "\r\nparam([string]$ConfirmRevoked = '')" in text
    block = _between(
        text, "    $old = (& $keygen -l -f $key)", "  if (-not (Test-Path -LiteralPath $key)) {"
    )
    assert "$ConfirmRevoked -cne $fingerprint" in block and "-ne $fingerprint" not in block.replace("-cne", "") and "revoke ' + $fingerprint" in block
    assert block.index("throw ('the existing key is not trusted") < block.index("Remove-Item")
    assert "cannot read the old key" in block


def test_the_public_key_and_known_hosts_are_validated_before_use() -> None:
    # Round 3 finding 2: ownership, write access and key/pub agreement.
    text = "\r\n".join(_install())
    assert "$derived = (& $keygen -y -f $key)" in text and "-cne $derivedBody" in text
    assert " -ne $derivedBody" not in text  # base64 key bytes are case-sensitive
    assert (
        text.index("Assert-Exact $key")
        < text.index("& $keygen -y")
        < text.index("Assert-Exact $pub")
    )
    foreign = _between(text, "function Test-NoForeignWrite", "function Get-PubBody")
    assert "GetOwner(" in foreign and "-bnot $readMask" in foreign and "S-1-5-18" in foreign
    assert "known_hosts is writable by others" in text
    assert text.index("Test-NoForeignWrite $hosts") < text.index("Lock-Path $hosts $false")
    # the service reads the record and known_hosts through explicit read grants
    assert "icacls.exe $record /grant:r" in text and "icacls.exe $hosts /grant:r" in text


def test_the_record_is_protected_at_install_and_the_purge_verifies_every_acl() -> None:
    # Round 3 finding 3: directory, record and each target are checked before anything is deleted.
    install, purge = "\r\n".join(_install()), _purge()
    assert install.index("Set-Content -LiteralPath $record") < install.index(
        "Lock-Path $record $false"
    )
    assert "$checked = @($dir, $key, $pub, $record)" in install
    assert purge.index("Assert-Acl $dir") < purge.index("Assert-Ours $marker")
    assert purge.index("Assert-Ours $marker") < purge.index("Remove-Item")
    acl = _between(purge, "function Assert-Acl", "function Assert-Ours")
    for needle in ("AreAccessRulesProtected", "IsInherited", "$serviceSid", "GetOwner("):
        assert needle in acl


def test_the_mutex_is_held_before_the_service_check_and_both_scripts_take_it() -> None:
    # Round 3 finding 4: check-then-act under one lock, rechecked before the service is created.
    text = "\r\n".join(_install())
    first = text.index("the service exists; uninstall it first")
    assert text.index("WaitOne(0)") < first < text.index("New-Item -ItemType Directory")
    assert text.index("the service appeared during the install") < text.index("New-Service")
    assert first > text.index("\r\ntry {") and text.index("New-Service") < text.index("} finally {")
    for script in (_purge(), Service.uninstall_script()):
        assert script.index("WaitOne(0)") < script.index("Get-Service -Name $name")
        assert script.index("ReleaseMutex()") > script.index("} finally")
