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
import uuid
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


def _switch(home: Path, text: str) -> None:
    settings = home / ".config" / "dreamference" / "config.toml"
    settings.parent.mkdir(parents=True, exist_ok=True)
    settings.write_text(f"[features]\n{text}\n")


@pytest.fixture(autouse=True)
def home(tmp_path_factory, monkeypatch) -> Path:
    """A home of its own whose settings turn the service on."""
    path = tmp_path_factory.mktemp("home")
    monkeypatch.setenv("HOME", str(path))
    monkeypatch.setenv("USERPROFILE", str(path))
    _switch(path, "public_web = true")
    return path


@pytest.mark.parametrize(
    "text", ["", "public_web = false", 'public_web = "true"', "public_web = 1"]
)
def test_the_install_and_the_purge_are_refused_until_the_switch_is_on(home: Path, text) -> None:
    _switch(home, text)
    for script in (
        lambda: Service.install_script(BOX, "tunnel"),
        lambda: Service.uninstall_script(purge_key=True),
    ):
        with pytest.raises(WindowsServiceError, match="public_web = true"):
            script()
    # Without a settings file too; removing the service always works.
    (home / ".config" / "dreamference" / "config.toml").unlink()
    with pytest.raises(WindowsServiceError, match="public_web = true"):
        Service.install_script(BOX, "tunnel")
    _golden("uninstall.ps1", Service.uninstall_script())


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
    with pytest.raises(WindowsServiceError, match="plain"):
        Service.install_script(**kwargs)


def test_uninstall_keeps_the_key() -> None:
    assert "Remove-Item" not in Service.uninstall_script()
    for purge in (False, True):
        with pytest.raises(WindowsServiceError, match="plain absolute Windows path"):
            Service.uninstall_script("C:\\a'b", purge_key=purge)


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
    for script in (
        Service.install_script(BOX, "tunnel"),
        Service.uninstall_script(),
        Service.uninstall_script(purge_key=True),
    ):
        assert "\n" not in script.replace("\r\n", "")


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
    end = script.index("$mutex = ")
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


# The Windows tools and service commands, as functions that write down each call and keep the state in
# files: `service` is the registered service. $env:T_FAIL names the call that fails.
STANDIN_TOOLS = r"""
function Note([string]$call) {
  Add-Content -LiteralPath $env:T_LOG -Value $call
  return [bool]($env:T_FAIL -and $call.StartsWith($env:T_FAIL))
}
function Run-Tool([string]$call) {
  $global:LASTEXITCODE = 0
  if (Note $call) { $global:LASTEXITCODE = 5 }
}
function icacls.exe { Run-Tool "icacls $args" }
function sc.exe {
  Run-Tool "sc $args"
  if ($args[0] -eq 'delete' -and $LASTEXITCODE -eq 0) { Remove-Item -LiteralPath $env:T_REG }
}
function Get-Service { if (Test-Path -LiteralPath $env:T_REG) { 'service' } }
function Stop-Service { if (Note 'stop') { throw 'cannot stop' } }
function Start-Service { if (Note 'start') { throw 'cannot start' } }
function New-Service($Name, $BinaryPathName, $DisplayName, $StartupType, $Credential) {
  if (Note 'new') { throw 'cannot create' }
  # As Windows does for a virtual account: it takes no password, and an empty one is a password.
  if ($Credential) { throw 'the password is invalid for the account name specified' }
  Set-Content -LiteralPath $env:T_REG -Value 'x'
}
function Start-Process {
  Set-Content -LiteralPath (Join-Path $dir 'tunnel_ed25519') -Value 'made here'
  Set-Content -LiteralPath (Join-Path $dir 'tunnel_ed25519.pub') -Value 'public half'
  $code = if (Note 'keygen') { 1 } else { 0 }
  return [pscustomobject]@{ ExitCode = $code }
}
function Remove-Item([string]$LiteralPath, [switch]$Force, $ErrorAction) {
  if (Note "remove $(Split-Path -Leaf $LiteralPath)") { throw 'in use' }
  Microsoft.PowerShell.Management\Remove-Item -LiteralPath $LiteralPath -Force -ErrorAction Stop
}
"""
runs_scripts = pytest.mark.skipif(
    (POWERSHELL is None and not os.environ.get("RAGON_REQUIRE_PWSH")) or sys.platform == "win32",
    reason="needs PowerShell; on Windows the real scripts run in windows-qa.yml",
)


class Machine:
    """A state directory, a registered service or none, and the generated scripts run against them."""

    def __init__(self, root: Path) -> None:
        self.state = root / "above" / "state"
        self.state.parent.mkdir()
        self.service = root / "service"
        self.log = root / "log"
        self.program = root / "run.ps1"
        # The lock is the machine's; a name of its own lets the tests run side by side.
        self.lock = f"Global\\ragon-test-{uuid.uuid4().hex}"

    def run(self, script: str, fail: str = "", rights: dict | None = None) -> tuple[int, str]:
        """Runs a whole generated script; only the path, the account check and the ACL calls differ."""
        self.log.write_text("")
        admin = script.index("$id = [Security")
        script = script[:admin] + script[script.index("$name = ") :]
        assert script.count("'Global\\ragon-public-web-install'") == 1
        script = script.replace("Global\\ragon-public-web-install", self.lock)
        script = script.replace(f"$dir = '{DIR}'", f"$dir = '{self.state}'")
        script = script.replace(DIR.replace("\\", "\\\\") + "\\\\", f"{self.state}/")
        script = script.replace("Test-Path -LiteralPath $ssh", "$true")
        script = script.replace(
            "$ssh = 'C:\\Windows\\System32\\OpenSSH\\ssh.exe'", "$ssh = '/x/ssh'"
        )
        script = script.replace(
            "{ New-ClosedDirectory;", "{ New-Item -ItemType Directory $dir | Out-Null;"
        )
        self.program.write_text(STANDIN_ACL + STANDIN_TOOLS + script)
        assert POWERSHELL, "RAGON_REQUIRE_PWSH is set but PowerShell is not on PATH"
        done = subprocess.run(
            [POWERSHELL, "-NoProfile", "-NonInteractive", "-File", str(self.program)],
            env={
                **os.environ,
                "NO_COLOR": "1",
                "T_DIR": str(self.state),
                "T_SERVICE": Service.service_sid("ragon-public-web"),
                "T_RIGHTS": json.dumps(rights or {}),
                "T_REG": str(self.service),
                "T_LOG": str(self.log),
                "T_FAIL": fail,
            },
            capture_output=True,
            text=True,
            check=False,
            timeout=60,
        )
        said = re.sub(r"\x1b\[[0-9;]*m|\n\s*\|", " ", done.stdout + done.stderr)
        return done.returncode, " ".join(said.split())

    def install(self, **how) -> tuple[int, str]:
        return self.run(Service.install_script(BOX, "tunnel"), **how)

    def purge(self, **how) -> tuple[int, str]:
        return self.run(Service.uninstall_script(purge_key=True), **how)

    def reached(self, step: str) -> bool:
        return any(line.startswith(step) for line in self.log.read_text().splitlines())

    def files(self) -> list[str] | None:
        return sorted(p.name for p in self.state.iterdir()) if self.state.exists() else None


@pytest.fixture
def machine(tmp_path: Path) -> Machine:
    return Machine(tmp_path)


MADE = ["service.json", "tunnel_ed25519", "tunnel_ed25519.pub"]


@runs_scripts
def test_an_install_then_a_purge_leaves_nothing(machine: Machine) -> None:
    code, said = machine.install()
    assert (code, machine.files()) == (0, MADE), said
    assert said == "ragon-public-web-ready public half" and machine.service.exists()
    calls = machine.log.read_text().splitlines()
    # The service has its own account before it starts for the first time.
    account = calls.index(r"sc config ragon-public-web obj= NT SERVICE\ragon-public-web")
    assert calls.index("keygen") < calls.index("new") < account
    assert account < calls.index("start") == len(calls) - 1
    (machine.state / "known_hosts").write_text("box")
    code, said = machine.purge()
    assert (code, said) == (0, "ragon-public-web-purged")
    assert machine.files() is None and not machine.service.exists()
    # Again, with nothing there: the same answer.
    assert machine.purge() == (0, "ragon-public-web-purged")


FAILURES = ["keygen", "icacls", "new", "sc config", "sc sidtype", "sc privs", "sc failure", "start"]


@runs_scripts
@pytest.mark.parametrize("step", FAILURES)
def test_a_failed_new_install_leaves_nothing(machine: Machine, step: str) -> None:
    code, said = machine.install(fail=step)
    assert code != 0 and machine.reached(step) and "ragon-public-web-ready" not in said, said
    assert machine.files() is None and not machine.service.exists(), said


@runs_scripts
@pytest.mark.parametrize("step", FAILURES[1:])
def test_a_failed_install_keeps_what_was_there_before(machine: Machine, step: str) -> None:
    machine.state.mkdir()
    before = {"tunnel_ed25519": "old key", "service.json": "old record", "known_hosts": "box"}
    for name, text in before.items():
        (machine.state / name).write_text(text)
    code, said = machine.install(fail=step)
    assert code != 0 and machine.reached(step) and not machine.service.exists(), said
    assert {p.name: p.read_text() for p in machine.state.iterdir()} == before


@runs_scripts
def test_an_install_beside_an_existing_service_does_not_touch_it(machine: Machine) -> None:
    machine.service.write_text("x")
    code, said = machine.install()
    assert code != 0 and "uninstall it first" in said
    assert machine.service.exists() and machine.files() is None
    assert machine.log.read_text() == ""


@runs_scripts
@pytest.mark.parametrize("what", ["install", "purge"])
def test_only_one_install_or_purge_runs_at_a_time(machine: Machine, what: str) -> None:
    assert machine.install()[0] == 0
    holder = subprocess.Popen(
        [
            str(POWERSHELL),
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            f"$m = New-Object Threading.Mutex($false, '{machine.lock}'); "
            "$m.WaitOne(0); [Console]::In.ReadLine(); $m.ReleaseMutex()",
        ],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    )
    try:
        assert holder.stdout is not None and holder.stdout.readline().strip() == "True"
        code, said = getattr(machine, what)()
        assert code != 0 and "an install or a purge of the service is running" in said, said
        assert machine.files() == MADE and machine.service.exists()
    finally:
        holder.communicate("\n", timeout=60)
    assert machine.purge() == (0, "ragon-public-web-purged")


@runs_scripts
def test_an_undo_that_fails_names_what_is_left(machine: Machine) -> None:
    script = Service.install_script(BOX, "tunnel").replace(
        "  Start-Service -Name $name", "  $env:T_FAIL = 'sc delete'; throw 'cannot start'"
    )
    code, said = machine.run(script)
    assert code != 0 and "could not undo: the service ragon-public-web" in said, said


@runs_scripts
@pytest.mark.parametrize(
    ("record", "rights", "refusal"),
    [
        (None, {}, "is not this service's state directory"),
        ("not json", {}, "is not this service's state directory"),
        ('{"service": "ragon-public-web"}', {}, "is not this service's state directory"),
        ('{"service": "ragon-public-web", "tunnel": ["x"]}', {}, "is not this service's state"),
        ("other service", {}, "is not this service's state directory"),
        ("ours", {"service.json": _entry(who=(ADMINS, USERS))}, f"{USERS} has access to"),
        ("ours", {"state": _entry("S-1-5-21-1")}, "is owned by S-1-5-21-1"),
        ("ours", {"above": _entry("S-1-5-21-1")}, "could swap the state directory"),
    ],
)
def test_a_purge_that_is_refused_changes_nothing(
    machine: Machine, record: str | None, rights: dict, refusal: str
) -> None:
    assert machine.install()[0] == 0
    path = machine.state / "service.json"
    if record is None:
        path.unlink()
    elif record == "other service":
        path.write_text(path.read_text().replace('"service": "ragon-', '"service": "other-'))
    elif record != "ours":
        path.write_text(record)
    files = machine.files()
    code, said = machine.purge(rights=rights)
    assert code != 0 and refusal in said, said
    assert machine.files() == files and machine.service.exists()
    assert machine.log.read_text() == ""


@runs_scripts
@pytest.mark.parametrize("step", ["stop", "sc delete", "remove tunnel_ed25519"])
def test_an_interrupted_purge_can_be_run_again(machine: Machine, step: str) -> None:
    assert machine.install()[0] == 0
    code, said = machine.purge(fail=step)
    assert code != 0 and machine.reached(step) and "ragon-public-web-purged" not in said, said
    if step.startswith("remove"):
        assert "could not remove: " in said and "the key is gone" not in said, said
    assert "service.json" in (machine.files() or []) and "tunnel_ed25519" in machine.files()
    assert machine.purge() == (0, "ragon-public-web-purged")
    assert machine.files() is None and not machine.service.exists()


@runs_scripts
def test_a_purge_keeps_files_the_service_did_not_make(machine: Machine) -> None:
    assert machine.install()[0] == 0
    (machine.state / "notes.txt").write_text("mine")
    code, said = machine.purge()
    assert code != 0 and "files the service did not make stay: notes.txt" in said, said
    assert machine.files() == ["notes.txt", "service.json"] and not machine.service.exists()


def _is_windows_admin() -> bool:
    if sys.platform != "win32":
        return False
    import ctypes

    return bool(ctypes.windll.shell32.IsUserAnAdmin())


@pytest.mark.skipif(not _is_windows_admin(), reason="needs Windows and an administrator")
@pytest.mark.parametrize("found", ["nothing", "closed", "open"])
def test_the_install_script_makes_a_key_only_in_a_closed_directory(
    tmp_path: Path, found: str, request: pytest.FixtureRequest
) -> None:
    """The real script up to the service, with the rights Windows keeps."""
    # Not under the temp folder: that is the user's own, which the script refuses as a parent.
    parent = Path(os.environ["PROGRAMDATA"]) / f"ragon-test-{uuid.uuid4().hex}"
    parent.mkdir()
    request.addfinalizer(lambda: shutil.rmtree(parent, ignore_errors=True))
    administrators = "*S-1-5-32-544"
    subprocess.run(["icacls", str(parent), "/setowner", administrators], check=True)
    state = parent / "state"
    script = Service.install_script(BOX, "tunnel", state_dir=str(state))
    program = tmp_path / "install.ps1"
    cut = script[: script.index("# The service: automatic start")]
    program.write_bytes((cut + "\r\n} finally { $mutex.ReleaseMutex() }\r\n").encode())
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
