"""The public page's Windows serving path (PUBLIC_WEB row PW15), against stand-ins only.

The generated scripts and configuration are pinned by golden files under `tests/golden/windows_service/`
(regenerate with `RAGON_UPDATE_GOLDEN=1`, read the diff), and the checkers read fake tool output laid out as
Windows prints it. Where PowerShell is installed, the install script's own checks run on real folders with
stand-in rights; on Windows, run by an administrator, the script runs up to the service with real ones.
"""

import json
import os
import re
import shutil
import subprocess
import sys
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
def test_bad_inputs_are_refused(kwargs) -> None:
    defaults = {"tunnel_user": "tunnel", "state_dir": DIR, "ssh": "C:\\ssh.exe"}
    kwargs = {**defaults, "ragon": "C:\\ragon.exe", **kwargs}
    with pytest.raises(WindowsServiceError):
        Service.validate(**kwargs)
    with pytest.raises(WindowsServiceError):
        Service.install_script(**kwargs)


def test_uninstall_keeps_the_key() -> None:
    assert "Remove-Item" not in Service.uninstall_script()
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


def test_script_line_endings_are_all_crlf() -> None:
    assert "\n" not in Service.uninstall_script().replace("\r\n", "")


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


def test_the_service_sid_is_the_one_windows_derives() -> None:
    # The SID Windows documents for its own TrustedInstaller service.
    documented = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"
    assert Service.service_sid("TrustedInstaller") == documented


def test_the_service_runs_the_operation_the_supervisor_has() -> None:
    source = (
        Path(__file__).parents[1] / "ragon-rs" / "supervisor" / "src" / "public_service.rs"
    ).read_text(encoding="utf-8")
    [operation] = re.findall(r'pub const COMMAND: &str = "([a-z-]+)";', source)
    [name] = re.findall(r'pub const SERVICE_NAME: &str = "([a-z-]+)";', source)
    line = Service.command_line("C:\\ragon.exe", DIR)
    assert line == f'"C:\\ragon.exe" server {operation} --config "{DIR}\\service.json"'
    assert f"NT SERVICE\\{name}" == SERVICE_ACCOUNT
    assert line in Service.install_script(BOX, "tunnel", ragon="C:\\ragon.exe")


def test_the_install_script_checks_the_directory_before_the_key_and_again_before_the_start() -> (
    None
):
    lines = Service.install_script(BOX, "tunnel").split("\r\n")
    steps = [
        "Assert-Parents",
        "if (-not (Test-Path -LiteralPath $dir)) { New-ClosedDirectory }",
        "Assert-Closed",
        "  $made = Start-Process",
        "Invoke-Icacls (Join-Path $dir '*') /reset /Q",
        "Invoke-Icacls $key /inheritance:r",
        "Assert-Closed",
        "New-Service ",
        "  Invoke-Icacls $key /grant:r",
        "  Assert-Closed",
        "  & sc.exe delete $name",
        "Start-Service ",
    ]
    at = -1
    for step in steps:
        at = next(i for i in range(at + 1, len(lines)) if lines[i].startswith(step))


POWERSHELL = shutil.which("pwsh") or shutil.which("powershell")
ADMINS, SYSTEM, USERS = "S-1-5-32-544", "S-1-5-18", "S-1-5-32-545"
# Rights of the stand-in: who owns an item and who has an entry on it, by the item's name.
STANDIN_ACL = r"""
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2
$admins = 'S-1-5-32-544'; $system = 'S-1-5-18'; $serviceSid = $env:T_SERVICE; $installer = 'S-1-5-80-1'
$dir = $env:T_DIR
$rights = $env:T_RIGHTS | ConvertFrom-Json
function Get-Acl([string]$LiteralPath) {
  $one = $rights.PSObject.Properties[(Split-Path -Leaf $LiteralPath)]
  $one = if ($one) { $one.Value } else { [pscustomobject]@{ owner = $admins; who = @($admins); protected = $true } }
  $acl = [pscustomobject]@{ AreAccessRulesProtected = $one.protected; One = $one }
  $acl | Add-Member ScriptMethod GetOwner { [pscustomobject]@{ Value = $this.One.owner } }
  $acl | Add-Member ScriptMethod GetAccessRules {
    foreach ($sid in $this.One.who) { [pscustomobject]@{ IdentityReference = [pscustomobject]@{ Value = $sid } } }
  }
  return $acl
}
"""


def _entry(owner: str = ADMINS, who: tuple[str, ...] = (ADMINS,), protected: bool = True) -> dict:
    return {"owner": owner, "who": list(who), "protected": protected}


@pytest.mark.skipif(POWERSHELL is None, reason="PowerShell is not installed")
@pytest.mark.parametrize(
    ("rights", "extra", "refusal"),
    [
        ({}, "", None),
        ({"state": _entry(SYSTEM), "service.json": _entry(protected=False)}, "", None),
        ({"state": _entry(who=(ADMINS, "service"))}, "", None),
        ({"state": _entry(who=(ADMINS, USERS))}, "", f"{USERS} has access to"),
        ({"tunnel_ed25519": _entry(who=(ADMINS, USERS))}, "", f"{USERS} has access to"),
        ({"state": _entry("S-1-5-21-1")}, "", "is owned by S-1-5-21-1"),
        ({"service.json": _entry("S-1-5-21-1")}, "", "is owned by S-1-5-21-1"),
        ({"state": _entry(protected=False)}, "", "takes access from the folder above it"),
        ({"above": _entry("S-1-5-21-1")}, "", "could swap the state directory"),
        ({}, "folder", "is a folder"),
        ({}, "link", "is a link"),
    ],
)
def test_the_install_script_refuses_a_directory_others_could_reach(
    tmp_path: Path, rights: dict, extra: str, refusal: str | None
) -> None:
    script = Service.install_script(BOX, "tunnel")
    end = script.index("if (-not (Test-Path -LiteralPath $ssh))")
    checks = script[script.index("function Get-Problems") : end]
    state = tmp_path / "above" / "state"
    state.mkdir(parents=True)
    for name in ("tunnel_ed25519", "service.json"):
        (state / name).write_text("x")
    if extra == "folder":
        (state / "more").mkdir()
    elif extra == "link":
        try:
            (state / "more").symlink_to(tmp_path / "elsewhere")
        except OSError:
            pytest.skip("this account may not make links")
    sid = Service.service_sid("ragon-public-web")
    program = tmp_path / "checks.ps1"
    program.write_text(
        STANDIN_ACL + checks + "\r\nAssert-Parents\r\nAssert-Closed\r\nWrite-Output 'closed'\r\n"
    )
    done = subprocess.run(
        [str(POWERSHELL), "-NoProfile", "-NonInteractive", "-File", str(program)],
        env={
            **os.environ,
            "NO_COLOR": "1",
            "T_DIR": str(state),
            "T_SERVICE": sid,
            "T_RIGHTS": json.dumps(rights).replace('"service"', f'"{sid}"'),
        },
        capture_output=True,
        text=True,
        check=False,
        timeout=60,
    )
    said = " ".join(re.sub(r"\x1b\[[0-9;]*m|\n\s*\|", " ", done.stdout + done.stderr).split())
    if refusal is None:
        assert (done.returncode, done.stdout.strip()) == (0, "closed"), said
    else:
        assert done.returncode != 0 and "closed" not in done.stdout.split(), said
        assert refusal in said


def _is_windows_admin() -> bool:
    if sys.platform != "win32":
        return False
    import ctypes

    return bool(ctypes.windll.shell32.IsUserAnAdmin())


@pytest.mark.skipif(not _is_windows_admin(), reason="needs Windows and an administrator")
@pytest.mark.parametrize("found", ["nothing", "closed", "open"])
def test_the_install_script_makes_a_key_only_in_a_closed_directory(
    tmp_path: Path, found: str
) -> None:
    """The real script up to the service, with the rights Windows keeps."""
    state = Path(os.path.realpath(tmp_path)) / "state"
    script = Service.install_script(BOX, "tunnel", state_dir=str(state))
    program = tmp_path / "install.ps1"
    program.write_bytes(script[: script.index("# The service: automatic start")].encode())
    run = ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(program)]
    if found != "nothing":
        first = subprocess.run(run, capture_output=True, text=True, check=False, timeout=120)
        assert first.returncode == 0, first.stdout + first.stderr
    if found == "open":
        (state / "tunnel_ed25519").unlink()
        subprocess.run(["icacls", str(state), "/grant", f"*{USERS}:(OI)(CI)(RX)"], check=True)
    done = subprocess.run(run, capture_output=True, text=True, check=False, timeout=120)
    key = state / "tunnel_ed25519"
    if found == "open":
        assert done.returncode != 0 and not key.exists(), done.stdout + done.stderr
        return
    assert done.returncode == 0, done.stdout + done.stderr
    for path in (state, key):
        shown = subprocess.run(["icacls", str(path)], capture_output=True, text=True, check=True)
        assert Service.key_acl_violations(shown.stdout, str(path)) == []
    opened = ["ssh-keygen", "-y", "-P", "", "-f", str(key)]
    public = subprocess.run(opened, capture_output=True, text=True, check=True).stdout
    assert public.startswith("ssh-ed25519 ")
