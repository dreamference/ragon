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
    assert script.index("icacls.exe $dir /inheritance:r") < script.index("ssh-keygen.exe")
    assert script.index("ssh-keygen.exe") < script.index("icacls.exe $key")
    assert (
        script.index("icacls.exe $key")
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
    assert ").Owner -ne 'BUILTIN" in Service.install_script(BOX, "tunnel")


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


@pytest.mark.parametrize("digits", ["\u00b2", "\u0663\u0661\u0030\u0030", "\uff14\uff14\uff13"])
def test_a_port_or_pid_of_non_ascii_digits_is_unreadable_not_a_crash(digits: str) -> None:
    for line in (
        f"  TCP    127.0.0.1:{digits}   0.0.0.0:0   LISTENING   4120",
        f"  TCP    127.0.0.1:3100   0.0.0.0:0   LISTENING   {digits}",
    ):
        with pytest.raises(WindowsServiceError, match="unreadable netstat line"):
            Service.listening_sockets(line)


def test_a_port_or_pid_of_thousands_of_ascii_digits_is_unreadable_not_a_crash() -> None:
    digits = "9" * 5000
    for line in (
        f"  TCP    127.0.0.1:{digits}   0.0.0.0:0   LISTENING   4120",
        f"  TCP    127.0.0.1:3100   0.0.0.0:0   LISTENING   {digits}",
    ):
        with pytest.raises(WindowsServiceError, match="unreadable netstat line"):
            Service.listening_sockets(line)


def test_the_command_line_names_an_operation_the_supervisor_has() -> None:
    """The row-17 fault: the install script named a `ragon web` subcommand that does not exist.

    The word after `server` must be the one `ragon-supervisor` dispatches (its `COMMAND`), so a
    rename on either side (or `bogus-subcommand`) goes red here; windows-qa.yml runs the real exe.
    """
    source = (Path(__file__).parent.parent / "ragon-rs/supervisor/src/public_service.rs").read_text()
    match = re.search(r'pub const COMMAND: &str = "([a-z-]+)";', source)
    assert match, "public_service.rs defines no COMMAND"
    command = Service.command_line("C:\\Program Files\\Ragon\\ragon.exe", DIR)
    assert command == f'"C:\\Program Files\\Ragon\\ragon.exe" server {match.group(1)} --config "{DIR}\\service.json"'
    assert " web " not in command
