"""install.ps1's elevated step: the mDNS rules, the audit's user, a session with no desktop.

specs/DREAMFERENCE_RAGON_WINDOWS_ARM.md section 16.4, bugs W6, W7 and W10 of section 23.4:
one mDNS firewall rule per program path, named after the path, removed only when its program is
in this install's folders; the egress audit run with the user's CODEX_HOME, home folder and
variables rather than the administrator's; a session with no desktop said as such, and a sandbox
set up by an earlier install recognised.

No PowerShell runs here: the script is read as text, as tests/test_windows_installer.py reads it,
and windows.yml runs it under Windows PowerShell 5.1 as an administrator.
"""

import ast
import hashlib
import json
import re
import shutil
import socket
import subprocess
import sys
import threading
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
INSTALL_PS1 = ROOT / "install.ps1"
WINDOWS_YML = ROOT / ".github" / "workflows" / "windows.yml"
INSTALLER_NSI = ROOT / "desktop" / "electron" / "windows" / "installer.nsi"
CODEX_SETUP_RS = ROOT / "codex" / "codex-rs" / "windows-sandbox-rs" / "src" / "setup.rs"
CODEX_PATCHES = ROOT / "codex-patches"

# One path with a non-ASCII letter (a profile such as C:\Users\Émile) and one plain, with the names
# the scheme gives them. ragon-rs/src/uninstall.rs's tests carry the same pairs.
VECTORS = [
    (
        "C:\\Users\\Émile Test\\AppData\\Local\\Programs\\Ragon\\bin\\ragon.exe",
        "Ragon-mDNS-e3dfdf36",
    ),
    (
        "C:\\Users\\Jane\\AppData\\Local\\Programs\\Ragon\\App\\Ragon.exe",
        "Ragon-mDNS-f3f04289",
    ),
]


def rule_name(program: str) -> str:
    """The scheme of section 16.4: the first 8 hex digits of the SHA-256 of the lowercased path."""
    return "Ragon-mDNS-" + hashlib.sha256(program.lower().encode("utf-8")).hexdigest()[:8]


def script() -> str:
    return INSTALL_PS1.read_text(encoding="utf-8")


def elevated() -> str:
    """The text install.ps1 hands to its raised step: the here-string between @' and '@."""
    text = script()
    return text[text.index("@'\n") + 3 : text.index("\n'@")]


@pytest.mark.parametrize(("program", "name"), VECTORS)
def test_the_vectors_follow_the_scheme(program, name):
    assert rule_name(program) == name
    assert rule_name(program.upper()) == name


def test_install_ps1_stays_ascii():
    """Windows PowerShell 5.1 reads a file without a byte-order mark in the system's code page."""
    script().encode("ascii")


def test_the_elevated_script_names_each_rule_by_the_scheme():
    text = elevated()
    assert "[Security.Cryptography.SHA256]::Create()" in text
    assert "[Text.Encoding]::UTF8.GetBytes($Program.ToLowerInvariant())" in text
    assert '"Ragon-mDNS-" + (($Hash[0..3] | ForEach-Object { $_.ToString("x2") }) -join "")' in text
    assert "New-NetFirewallRule -Name (RuleName $Program)" in text


def test_no_rule_is_removed_or_made_by_a_fixed_name():
    """Removing and recreating Ragon-mDNS-ragon by name would take another user's rule away."""
    text = elevated()
    assert '"Ragon-mDNS-$Name"' not in text
    assert "-Name $Rule" not in text
    assert '"ragon-app"' not in text and "ragon-app.exe" not in script()
    # Removal is by program, in this install's folders only; a failure is reported, not swallowed.
    assert "$Program.StartsWith($Dir, [StringComparison]::OrdinalIgnoreCase)" in text
    assert "$_ | Remove-NetFirewallRule -ErrorAction Stop" in text
    assert "@($Values.InstallDir, $Values.AppDir)" in text


def test_the_apps_programs_get_rules_when_the_app_is_installed():
    text = script()
    key = re.search(
        r'!define UNINSTALL_KEY "([^"]+)"', INSTALLER_NSI.read_text(encoding="utf-8")
    ).group(1)
    assert f'"HKCU:\\{key}"' in text
    assert 'Join-Path $env:LOCALAPPDATA "Programs\\Ragon\\App"' in text
    assert 'if (Test-Path (Join-Path $AppDir "Ragon.exe")) {' in text
    assert '$Programs += Join-Path $AppDir "Ragon.exe"' in text
    assert '$Programs += Join-Path $AppDir "resources\\ragon.exe"' in text
    # In the same run as the app's install: this script installs it before the elevated step.
    assert text.index(
        'Start-Process -FilePath $AppSetup -ArgumentList "/S /D=$AppDir"'
    ) < text.index("$Programs = @($Ragon)")
    # The app's installer runs without administrator rights, so it adds no rule itself.
    assert "RequestExecutionLevel user" in INSTALLER_NSI.read_text(encoding="utf-8")
    assert "firewall" not in INSTALLER_NSI.read_text(encoding="utf-8").lower()


def test_the_audit_runs_with_the_users_home_and_variables():
    text = elevated()
    audit = text.index("& $Ragon audit egress")
    for line in (
        "$env:CODEX_HOME = $Values.CodexHome",
        "if ($Values.UserHome) { $env:HOME = $Values.UserHome }",
        '@("DREAMFERENCE_VLLM_HOST", $Values.VllmHost)',
        '@("DREAMFERENCE_CONFIG_PATH", $Values.ConfigPath)',
    ):
        assert 0 <= text.index(line) < audit, line
    # The values are the user's, read before the elevation.
    outer = script()
    assert "$UserHome = if ($env:HOME) { $env:HOME } else { $env:USERPROFILE }" in outer
    assert (
        "VllmHost = $env:DREAMFERENCE_VLLM_HOST; ConfigPath = $env:DREAMFERENCE_CONFIG_PATH"
        in outer
    )
    assert "RAGON_NODE)" not in outer and "$Values.Node)" not in outer


def step_code() -> str:
    """The raised step's text without its comment lines."""
    return "\n".join(line for line in elevated().splitlines() if not line.lstrip().startswith("#"))


def test_every_value_the_raised_step_reads_is_handed_to_it():
    outer = script()
    handed = re.search(r"\$Values = \[ordered\]@\{(.*?)\n    \}", outer, re.S).group(1)
    keys = set(re.findall(r"(\w+) = ", handed))
    assert keys == set(re.findall(r"\$Values\.(\w+)", step_code()))


def test_a_typographic_quote_in_a_value_is_never_read_as_powershell():
    """A path may hold U+2018/U+2019/U+201C/U+201D, which the PowerShell parser reads as quotes.

    The raised step's text is a constant; the values enter it only as JSON in base64, whose alphabet
    has no quote, in one place, and come out as strings. A construct that parses text as code would
    read the curly quotes as quotes, so none may appear outside the usage comment.
    """
    outer = script()
    body = outer.split("#>", 1)[1]
    code = "\n".join(line for line in body.splitlines() if not line.lstrip().startswith("#"))
    for parses_text in ("Invoke-Expression", "[scriptblock]::Create", " -Command ", "| iex"):
        assert parses_text not in code, parses_text
    # The one encoded command is the constant text with the base64 of the values in its one place.
    assert code.count("-EncodedCommand") == 1
    function = ps_function("Get-RaisedStep")
    assert "ConvertTo-Json -Compress" in function
    assert "[Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($Json))" in function
    assert '.Replace("@VALUES@", $Packed)' in function
    text = step_code()
    assert text.count("@VALUES@") == 1
    assert "FromBase64String('@VALUES@')" in text


def test_the_raised_step_takes_its_text_from_the_call_and_no_file():
    """#4136: what an administrator agreed to is what runs."""
    code = "\n".join(code_lines())
    assert "elevated.ps1" not in code and "ragon-elevated-" not in code
    assert not re.search(r"-File\b", code[code.index("$RaisedStep = @'") :])
    raised = [line for line in code_lines() if "Start-Process" in line and "$Arguments" in line]
    raised = [line for line in raised if "$Keygen" not in line]
    assert len(raised) == 1 and "-Verb RunAs" in raised[0]
    # The system's own PowerShell by its full path, never one that a search path names; started in
    # one place, with or without the prompt.
    assert "Start-Process -FilePath $Shell -ArgumentList $Arguments" in raised[0]
    assert code.count("New-Object Diagnostics.ProcessStartInfo($Shell, $Arguments)") == 1
    assert code.count("Invoke-RaisedStep $Shell $Arguments") == 2
    assert (
        '$Shell = Join-Path ([Environment]::SystemDirectory) "WindowsPowerShell\\v1.0\\powershell.exe"'
        in code
    )


def test_the_raised_steps_text_fits_a_command_line():
    """Windows ends a command line at 32767 characters; long paths and every program are counted in."""
    names = re.findall(
        r'"([a-z0-9-]+)"', " ".join(re.findall(r"\$(?:Required|Optional) = @\((.*?)\)", script()))
    )
    assert "codex-command-runner" in names
    values = {f"value{n}": "C:\\" + "x" * 257 for n in range(12)}
    values["Programs"] = {f"{name}.exe": "0" * 64 for name in names}
    packed = len(json.dumps(values)) * 4 // 3 + 4
    # Get-RaisedStep leaves the comment lines out.
    assert '$_ -notmatch "^\\s*#"' in ps_function("Get-RaisedStep")
    length = (len(step_code()) + packed) * 2 * 4 // 3 + 200
    assert length < 32767, length


def test_the_raised_step_runs_only_its_own_copies_of_the_releases_programs():
    """#4136: copied where only an administrator writes, compared there, and only then run."""
    text = step_code()
    closed = text.index("[IO.Directory]::CreateDirectory($Folder, $Acl)")
    copied = text.index("Copy-Item -LiteralPath (Join-Path $Values.InstallDir $Name)")
    compared = text.index("Get-FileHash -Algorithm SHA256 -LiteralPath $Copy")
    refused = text.index('Note "changed=$Name"')
    run = text.index("& $Ragon sandbox setup --elevated")
    assert closed < copied < compared < refused < run < text.index("& $Ragon audit egress")
    assert '$Ragon = Join-Path $Bin "ragon.exe"' in text
    assert "$Bin = Join-Path $Folder" in text
    assert "$Acl.SetAccessRuleProtection($true, $false)" in text
    assert '[Environment]::GetFolderPath("ProgramFiles")' in text
    # The log is in the same folder; no path of it comes from the call.
    assert '$Log = Join-Path $Folder "step.log"' in text
    assert "Log = " not in re.search(
        r"\$Values = \[ordered\]@\{(.*?)\n    \}", script(), re.S
    ).group(1)
    # Both runs are behind the comparison.
    guard = text.index("if ($Same) {")
    assert refused < guard < run
    # And so is every change of the firewall.
    assert guard < text.index("Get-NetFirewallRule") < text.index("New-NetFirewallRule")
    assert text.index("New-NetFirewallRule") < text.index("& $Ragon audit egress")


def test_the_folder_of_the_steps_is_judged_before_it_is_listed_or_cleaned():
    """#4136: only a folder that nobody but SYSTEM and Administrators can change is used."""
    text = step_code()
    made = text.index("[IO.Directory]::CreateDirectory($Parent, $Acl)")
    judged = text.index("if (-not (Closed $Parent)) { exit 5 }")
    assert made < judged < text.index("Get-ChildItem -LiteralPath $Parent")
    assert "if ($Exit -eq 5) {" in script()


def test_the_raised_step_looks_in_the_systems_folders_first():
    """Modules, programs and temporary files: none from a folder that the user can change."""
    text = step_code()
    first = text.index("$env:PSModulePath = ")
    assert first < text.index("ConvertFrom-Json") and first < text.index("New-Object")
    assert '[Environment]::GetEnvironmentVariable("Path", "Machine")' in text
    assert text.index("$env:TEMP = $env:TMP = ") < text.index("& $Ragon sandbox setup")


def test_the_sums_of_the_programs_come_from_the_checked_download():
    """The archive is held, compared, unpacked and summed as one read; the sums' files are held too."""
    function = ps_function("Expand-Checked")
    held = function.index(
        "[IO.File]::Open($From, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)"
    )
    assert held < function.index("-ne $Wanted") < function.index("GZipStream")
    text = script()
    assert (
        '$NodeExpect.Binaries["$Name.exe"] = Expand-Checked $Archive $Sums[$Asset] $Binary' in text
    )
    hold = text.index("Lock-File $SignedSums")
    assert (
        hold
        < text.index('Test-Signature $Keygen $Signers "ragon-release" $Signature')
        < text.index("$Signed = Read-Sums $SignedSums")
    )
    assert text.index("Lock-File $SumsFile") < text.index("$Sums = Read-Sums $SumsFile")


def test_a_program_that_changed_is_said_with_what_to_do():
    text = script()
    assert '$Lines -match "^changed="' in text
    assert "is not the release's any more" in text and "Run install.ps1 again" in text


def test_a_session_without_a_desktop_is_said_as_such_and_only_for_the_prompt():
    """Over SSH (session 0) the prompt cannot appear; an administrator there needs none (row 4)."""
    text = script()
    admin = text.index(
        "if ($Principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {"
    )
    no_desktop = text.index("} elseif (-not [Environment]::UserInteractive) {")
    prompt = text.index("$Exit = Invoke-RaisedStep $Shell $Arguments -Prompt")
    assert admin < no_desktop < prompt
    sandbox = text.index("if ($NoSandbox) {")
    assert "UserInteractive" not in text[sandbox:admin]
    assert "The sandbox setup needs a desktop session." in text
    # The command an administrator runs for this user: Codex's setup only runs elevated.
    assert 'sandbox setup --elevated --user `"$User`" --codex-home `"$CodexHome`"' in text


def test_a_sandbox_set_up_earlier_is_not_reported_missing():
    text = script()
    found = text.index("} elseif (Test-SandboxSetUp $CodexHome) {")
    assert (
        text.index('if ($Lines -contains "sandbox-setup-exit=0") {')
        < found
        < text.index("Windows sandbox: NOT set up.")
    )
    assert '".sandbox\\setup_marker.json", ".sandbox-secrets\\sandbox_users.json"' in text


def test_install_echoes_sandbox_share_warnings_when_setup_exits_zero(tmp_path: Path) -> None:
    pwsh = shutil.which("pwsh") or shutil.which("powershell")
    if pwsh is None:
        pytest.skip("PowerShell is required to exercise the sandbox summary")

    warning = "⚠️  Could not give the sandbox accounts' new passwords to a profile; retry setup."
    notice = "The sandbox accounts' new passwords were given to 1 other user(s) of this PC."
    step_log = tmp_path / "step.log"
    step_log.write_text(
        f"{warning}\n{notice}\ninternal diagnostic\nsandbox-setup-exit=0\nfirewall=ok\n"
        f"{warning} after setup\n",
        encoding="utf-8",
    )
    harness = tmp_path / "sandbox-summary.ps1"
    harness.write_text(
        r"""
param([string]$Installer, [string]$Log)
$ErrorActionPreference = 'Stop'
# Start from a legacy page, so that the next line is needed on every system.
[Console]::OutputEncoding = [Text.Encoding]::GetEncoding(28591)
# Match the encoding used by subprocess.run to decode the piped output.
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$Tokens = $null; $Errors = $null
$Tree = [Management.Automation.Language.Parser]::ParseFile($Installer, [ref]$Tokens, [ref]$Errors)
if ($Errors.Count) { throw $Errors[0] }
$Summary = $Tree.Find({
    param($Node)
    $Node -is [Management.Automation.Language.IfStatementAst] -and
        $Node.Clauses[0].Item1.Extent.Text -eq '$Lines -contains "sandbox-setup-exit=0"'
}, $true)
if ($null -eq $Summary) { throw 'Sandbox summary was not found' }
function Say([string]$Text) { Write-Output $Text }
$User = 'fixture-user'
$Lines = @(Get-Content -LiteralPath $Log -Encoding UTF8)
& ([scriptblock]::Create($Summary.Extent.Text))
""",
        encoding="utf-8",
    )
    result = subprocess.run(
        [
            pwsh,
            "-NoProfile",
            "-NonInteractive",
            "-File",
            str(harness),
            str(INSTALL_PS1),
            str(step_log),
        ],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
        timeout=30,
    )
    assert result.returncode == 0, result.stderr
    assert "Windows sandbox: set up for fixture-user." in result.stdout
    assert warning in result.stdout.splitlines()
    assert notice in result.stdout.splitlines()
    assert "internal diagnostic" not in result.stdout
    assert "after setup" not in result.stdout


def test_the_sandbox_warning_survives_the_code_page_of_the_administrator_step(
    tmp_path: Path,
) -> None:
    """Windows PowerShell reads a program's output in the console's code page, never as UTF-8 by itself.

    The step's own lines run here with such a page set, then the installer's summary reads their log.
    """
    pwsh = shutil.which("pwsh") or shutil.which("powershell")
    if pwsh is None:
        pytest.skip("PowerShell is required to exercise the sandbox step")
    warning = "⚠️  Could not give the sandbox accounts' new passwords to profile-\u00e9; that user runs setup again."
    if sys.platform == "win32":
        emitter = tmp_path / "emit_utf8.py"
        emitter.write_text(
            f"import sys\nsys.stderr.buffer.write({warning.encode('utf-8')!r} + b'\\r\\n')\n",
            encoding="utf-8",
        )
        ragon = tmp_path / "ragon.cmd"
        ragon.write_text(f'@echo off\n"{sys.executable}" "{emitter}"\n', encoding="utf-8")
    else:
        ragon = tmp_path / "ragon"
        ragon.write_text(f'#!/bin/sh\necho "{warning}" >&2\n', encoding="utf-8")
        ragon.chmod(0o755)
    harness = tmp_path / "step.ps1"
    harness.write_text(
        r"""
param([string]$Installer, [string]$Log, [string]$Ragon, [string]$Fixed)
$ErrorActionPreference = 'Stop'
$Tokens = $null; $Errors = $null
$Tree = [Management.Automation.Language.Parser]::ParseFile($Installer, [ref]$Tokens, [ref]$Errors)
if ($Errors.Count) { throw $Errors[0] }
$Step = $Tree.Find({ param($Node)
    $Node -is [Management.Automation.Language.AssignmentStatementAst] -and
        $Node.Left.Extent.Text -eq '$RaisedStep' }, $true)
$Text = $Step.Right.Expression.Value
$StepTree = [Management.Automation.Language.Parser]::ParseInput($Text, [ref]$Tokens, [ref]$Errors)
if ($Errors.Count) { throw $Errors[0] }
function Taken([string]$Pattern) {
    @($StepTree.FindAll({ param($Node)
        $Node -is [Management.Automation.Language.StatementAst] -and
            $Node -isnot [Management.Automation.Language.CommandBaseAst] -and
            $Node.Extent.Text -match $Pattern }, $true) |
        Sort-Object { $_.Extent.Text.Length } | Select-Object -First 1 | ForEach-Object { $_.Extent.Text })
}
[Console]::OutputEncoding = [Text.Encoding]::GetEncoding(28591)
$ErrorActionPreference = 'Continue'
$Values = [pscustomobject]@{ User = 'fixture-user'; CodexHome = 'fixture-home' }
. ([scriptblock]::Create((Taken '^function Note\(')))
if ($Fixed -eq 'yes') { . ([scriptblock]::Create((Taken '^try \{ \[Console\]::OutputEncoding = '))) }
. ([scriptblock]::Create((Taken '^& \$Ragon sandbox setup --elevated ')))
Note 'sandbox-setup-exit=0'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$Summary = $Tree.Find({ param($Node)
    $Node -is [Management.Automation.Language.IfStatementAst] -and
        $Node.Clauses[0].Item1.Extent.Text -eq '$Lines -contains "sandbox-setup-exit=0"' }, $true)
function Say([string]$Text) { Write-Output $Text }
$User = 'fixture-user'
$Lines = @(Get-Content -LiteralPath $Log -Encoding UTF8)
. ([scriptblock]::Create($Summary.Extent.Text))
""",
        encoding="utf-8",
    )

    def said(fixed: str) -> list[str]:
        log = tmp_path / f"step-{fixed}.log"
        result = subprocess.run(
            [
                pwsh,
                "-NoProfile",
                "-NonInteractive",
                "-File",
                harness,
                INSTALL_PS1,
                log,
                ragon,
                fixed,
            ],
            capture_output=True,
            text=True,
            encoding="utf-8",
            check=False,
            timeout=60,
        )
        assert result.returncode == 0, result.stderr
        lines = result.stdout.splitlines()
        assert "Windows sandbox: set up for fixture-user." in lines
        return lines

    # A console whose page cannot be set (the step goes on then) still shows the warning's own words.
    lost = [
        line
        for line in said("no")
        if "Could not give the sandbox accounts' new passwords to " in line
    ]
    assert len(lost) == 1 and lost != [warning]
    assert warning in said("yes")


def test_the_setup_version_is_the_patched_codexs():
    """install.ps1 reads the setup marker as the built Codex does (tracker #2789).

    Patch 0071 raises the version, so that a setup without the loopback filters is made again.
    """
    patch = next(CODEX_PATCHES.glob("0071-*.patch")).read_text(encoding="utf-8")
    old, new = re.findall(r"^[-+]pub const SETUP_VERSION: u32 = (\d+);$", patch, re.M)
    assert int(new) == int(old) + 1000
    assert f"$SandboxSetupVersion = {new}\n" in script()


def test_the_setup_files_are_codexs():
    """A Codex bump that moves the version or the files must move patch 0071 and install.ps1 too."""
    if not CODEX_SETUP_RS.is_file():
        pytest.skip("the codex submodule is not checked out")
    codex = CODEX_SETUP_RS.read_text(encoding="utf-8")
    version = re.search(r"pub const SETUP_VERSION: u32 = (\d+);", codex).group(1)
    assert f"$SandboxSetupVersion = {int(version) + 1000}\n" in script()
    assert 'codex_home.join(".sandbox")' in codex and 'codex_home.join(".sandbox-secrets")' in codex
    assert 'join("setup_marker.json")' in codex and 'join("sandbox_users.json")' in codex


@pytest.mark.parametrize(("program", "name"), VECTORS)
def test_ci_computes_the_same_names(program, name):
    """windows.yml checks the rule install.ps1 made against a name Python computes on the runner."""
    line = next(
        line
        for line in WINDOWS_YML.read_text(encoding="utf-8").splitlines()
        if "$expected = python -c" in line
    )
    code = re.search(r'python -c "(.*)" \$program', line).group(1)
    result = subprocess.run(
        [sys.executable, "-c", code, program], capture_output=True, text=True, check=True
    )
    assert result.stdout.strip() == name


@pytest.mark.parametrize(("program", "name"), VECTORS)
def test_ragon_uninstall_names_the_rules_the_same_way(program, name):
    """`ragon uninstall` (ragon-rs/src/uninstall.rs) removes what install.ps1 made: its tests hold these pairs."""
    source = (ROOT / "ragon-rs" / "src" / "uninstall.rs").read_text(encoding="utf-8")
    assert f'rule_name(r"{program}"), "{name}"' in source


def test_ragon_uninstall_removes_rules_by_program_as_install_ps1_does():
    source = (ROOT / "ragon-rs" / "src" / "uninstall.rs").read_text(encoding="utf-8")
    assert "$_.Name -like '{RULE_PREFIX}*'" in source
    assert "$Program.StartsWith($_, 'OrdinalIgnoreCase')" in source
    assert 'pub const RULE_PREFIX: &str = "Ragon-mDNS-";' in source


def test_ragon_uninstall_removes_the_folders_that_the_raised_step_makes():
    source = (ROOT / "ragon-rs" / "src" / "uninstall.rs").read_text(encoding="utf-8")
    text = step_code()
    for quote, held in (('"', text), ("'", source)):
        place = "Join-Path ([Environment]::GetFolderPath(@ProgramFiles@)) @Ragon Setup@"
        assert place.replace("@", quote) in held
        assert "$_.Name -match @^[0-9a-f]{32}$@".replace("@", quote) in held


# -- the release's signature (specs/DREAMFERENCE_RELEASE_SIGNING.md) --------------------------------

RELEASE_KEYS_PS1 = re.compile(r"^\$ReleaseKeys = @\((.*)\)$", re.MULTILINE)


def signature_block() -> str:
    text = script()
    return text[text.index('if ($Assets.ContainsKey("SHA256SUMS.sig"))') :]


def test_install_ps1_trusts_the_keys_ragon_update_compiles_in():
    keys = [
        line
        for line in (ROOT / "ragon-rs" / "release-signing.pub")
        .read_text(encoding="utf-8")
        .splitlines()
        if line.strip() and not line.startswith("#")
    ]
    embedded = re.findall(r"'([^']*)'", RELEASE_KEYS_PS1.search(script()).group(1))
    assert keys and embedded == keys


def test_install_ps1_requires_signatures_from_the_same_release_as_install_sh():
    since = re.search(
        r'^SIGNED_SINCE="([^"]+)"$', (ROOT / "install.sh").read_text(encoding="utf-8"), re.MULTILINE
    )
    assert f'$SignedSince = "{since.group(1)}"' in script()


def test_the_token_goes_only_to_asset_urls_under_the_api_root():
    # As in install.sh (security review, finding 1): the release JSON names each asset's
    # URL, and a token that followed it to another host would reach whoever controls that host.
    text = script()
    download = re.search(r"^function Get-Asset\(.*?^}$", text, re.MULTILINE | re.DOTALL).group(0)
    assert (
        'if ($Token -and $Assets[$Name].StartsWith("$Api/", [StringComparison]::Ordinal)) {'
        in download
    )
    assert "-Headers $Sent " in download
    # The release itself is read from the API root; nothing else ever carries the token.
    setters = [line.strip() for line in text.splitlines() if '["Authorization"]' in line]
    assert sorted(setters) == [
        '$Sent["Authorization"] = "Bearer $Token"',
        'if ($Token) { $Headers["Authorization"] = "Bearer $Token" }',
    ]
    assert "$ReleaseUrl = " in text and '"$Api/repos/' in text


def test_install_ps1_checks_sha256sums_against_the_release_key():
    block = signature_block()
    assert "-Y verify" in script()
    assert 'Test-Signature $Keygen $Signers "ragon-release" $Signature $SignedSums' in block
    assert 'Test-Signature $Keygen $Signers "ragon-release-key"' in block
    assert "failed its signature check" in block


def test_an_unsigned_release_since_signing_began_installs_nothing():
    block = signature_block()
    unsigned = block.index("} elseif (Test-SigningRequired $Tag) {")
    assert block[unsigned:].split("\n", 2)[1].strip().startswith('Fail "release $Tag is not signed')


def test_an_unsigned_latest_release_installs_nothing_whatever_its_tag():
    # As install.sh: the tag of the latest release is only a name, so an unsigned one is refused
    # before the pre-signing branch can read it; only a release named with -Version may predate it.
    block = signature_block()
    latest = block.index("} elseif (-not $Version) {")
    assert latest < block.index("} elseif (Test-SigningRequired $Tag) {")
    assert (
        'Fail "the latest release ($Tag) is not signed'
        in block[latest:].split("} elseif (Test-SigningRequired", 1)[0]
    )


def test_the_per_target_checksums_are_tied_to_the_signed_sha256sums():
    block = signature_block()
    assert "$Signed[$SumsName]" in block
    assert 'Fail "$SumsName does not match its checksum in SHA256SUMS' in block


def test_nothing_is_unpacked_or_run_before_the_signature_is_checked():
    text = script()
    checked = text.index('if ($Assets.ContainsKey("SHA256SUMS.sig"))')
    for step in (
        "Expand-Checked $Archive",
        "Unblock-File -LiteralPath $AppSetup",
        "Start-Process -FilePath $AppSetup",
    ):
        assert checked < text.index(step), step


def test_the_desktop_app_is_checked_against_the_signed_sha256sums():
    # The real run is tests/windows/install-setup-checksum.tests.ps1; this is its quick half.
    text = script()
    app = text[text.index("$AppSetup = $null") : text.index("$PluginMirror = $null")]
    assert "$AllSums = $Signed" in app
    refusal = app.index(
        'if ($Actual -ne $AllSums[$SetupName]) { Fail "$SetupName does not match its checksum;'
    )
    assert app.index("Get-FileHash -Algorithm SHA256 -LiteralPath $AppSetup") < refusal
    assert refusal < app.index("Unblock-File -LiteralPath $AppSetup")


@pytest.mark.parametrize("test", ["install-setup-checksum.tests.ps1", "install-refusals.tests.ps1"])
def test_windows_ci_runs_the_signed_stand_in_tests_under_powershell_5_1(test):
    jobs = yaml.safe_load(WINDOWS_YML.read_text(encoding="utf-8"))["jobs"]
    steps = [s for s in jobs["fit-check"]["steps"] if test in s.get("run", "")]
    assert [s["shell"] for s in steps] == ["powershell"]
    # Only a manual engine proof, which checks nothing but the node engine, leaves this job out.
    assert jobs["fit-check"]["if"] == "${{ !inputs.engine_proof }}"
    assert "continue-on-error" not in jobs["fit-check"]
    assert not any("if" in s or "continue-on-error" in s for s in steps)
    for name in (test, "signed-release.ps1"):
        (ROOT / "tests" / "windows" / name).read_text(encoding="utf-8").encode("ascii")


def ps_function(name: str) -> str:
    """The body of install.ps1's function `name`, up to its closing brace at the start of a line."""
    text = script()
    start = text.index(f"function {name}(")
    return text[start : text.index("\n}\n", start)]


def test_reads_release_checksums_under_a_literal_bracketed_temp_path(tmp_path: Path) -> None:
    pwsh = shutil.which("pwsh") or shutil.which("powershell")
    if pwsh is None:
        pytest.skip("PowerShell is required to exercise the installer's checksum reader")

    work = tmp_path / "Temp[QA]"
    work.mkdir()
    sums = work / "SHA256SUMS"
    expected = hashlib.sha256(b"release asset").hexdigest()
    sums.write_text(f"{expected}  ragon.zip\n", encoding="ascii")
    harness = tmp_path / "read-sums.ps1"
    harness.write_text(
        "param([string]$Sums)\n"
        '$ErrorActionPreference = "Stop"\n'
        + ps_function("Read-Sums")
        + '\n}\n(Read-Sums $Sums)["ragon.zip"]\n',
        encoding="utf-8",
    )
    result = subprocess.run(
        [pwsh, "-NoProfile", "-NonInteractive", "-File", str(harness), str(sums)],
        capture_output=True,
        text=True,
        check=False,
        timeout=30,
    )
    assert result.returncode == 0, result.stderr
    assert result.stdout.strip() == expected


def test_no_file_under_temp_is_taken_as_a_wildcard():
    # TEMP may hold square brackets, which -Path reads as a wildcard: Get-FileHash then answers
    # nothing, Copy-Item and Move-Item move nothing. The two left are fixed paths outside TEMP.
    by_path = [
        line.strip()
        for line in script().splitlines()
        if re.search(
            r"\b(Get-Content|Set-Content|Add-Content|Get-FileHash|Copy-Item|Move-Item|Remove-Item|Unblock-File)\b"
            r"[^;|}\n]* -Path\b",
            line,
        )
        and "$Paths.NodeId" not in line
        and "$CodexDir" not in line
        and '"Env:' not in line
    ]
    assert not by_path, "\n".join(by_path)


def test_signing_is_required_from_the_cut_over_on_and_for_a_tag_that_is_not_a_version():
    # install.sh's signing_required: a name that is no version needs a signature, and so does
    # the cut-over release itself; only a release older than it may come unsigned.
    body = ps_function("Test-SigningRequired")
    returns = re.findall(r"(?:if \((.*)\) \{ )?return \$(true|false)", body)
    assert returns == [
        ('$Name.TrimStart("v") -notmatch "^(\\d+)\\.(\\d+)\\.(\\d+)"', "true"),
        ("$Have[$I] -gt $Since[$I]", "true"),
        ("$Have[$I] -lt $Since[$I]", "false"),
        ("", "true"),
    ]


def test_each_binary_is_unpacked_only_after_its_own_checksum_matches():
    text = script()
    loop = text[text.index("foreach ($Name in $Wanted) {") :]
    unpacked = loop.index("Expand-Checked $Archive $Sums[$Asset] $Binary")
    listed = 'if (-not $Sums.ContainsKey($Asset)) { Fail "$SumsName has no checksum for $Asset'
    assert loop.index(listed) < unpacked
    # Expand-Checked compares before it unpacks, and gives nothing back for another checksum.
    refused = (
        'if (-not $NodeExpect.Binaries["$Name.exe"]) { Fail "$Asset does not match its checksum'
    )
    assert unpacked < loop.index(refused) < loop.index("$Ready += ")
    function = ps_function("Expand-Checked")
    assert function.index("-ne $Wanted) { return }") < function.index("[IO.File]::Create($To)")


def test_the_signed_sha256sums_must_list_the_per_target_sums():
    block = signature_block()
    assert 'if (-not $Signed.ContainsKey($SumsName)) { Fail "SHA256SUMS has no checksum' in block


def test_a_new_key_is_trusted_only_when_endorsed_and_beside_the_current_keys():
    block = signature_block()
    transition = block[block.index('if ($Assets.ContainsKey("release-key-transition.pub"))') :]
    missing = transition.index('if (-not $Assets.ContainsKey("release-key-transition.pub.sig")) {')
    refused = transition[missing:].split("\n", 2)[1].strip()
    assert refused.startswith('Fail "release $Tag names a new release key')
    endorsed = transition.index('$Signers "ragon-release-key" $NewKeySig $NewKey')
    added = transition.index("$Lines += Get-Signers (Get-Content -LiteralPath $NewKey)")
    assert missing < endorsed < added
    assert "$Lines = Get-Signers (Get-Content" not in block


def test_the_release_transition_key_is_held_during_verification_and_read() -> None:
    text = script()
    verification = text.index('Test-Signature $Keygen $Signers "ragon-release-key"')
    acquisition = text.rindex("$NewKey = Get-Asset ", 0, verification)
    read = text.index("$Lines += Get-Signers ", verification)
    held = re.search(r"(?m)^\s*Lock-File \$NewKey\s*$", text[acquisition:read])
    assert held is not None, "Hold the transition key file while checking and reading it"
    assert acquisition + held.start() < verification


def test_the_installer_holds_the_transition_key_when_calling_the_verifier(tmp_path: Path) -> None:
    pwsh = shutil.which("pwsh") or shutil.which("powershell")
    if pwsh is None:
        pytest.skip("PowerShell is required to exercise release key rotation")

    text = script()
    begin = text.index('            if ($Assets.ContainsKey("release-key-transition.pub"))')
    end = text.index("            # LF and no byte-order mark", begin)
    harness = tmp_path / "key-rotation.ps1"
    harness.write_text(
        """param([string]$Work)
$ErrorActionPreference = 'Stop'
$Held = New-Object System.Collections.ArrayList
$Assets = @{ 'release-key-transition.pub' = 1; 'release-key-transition.pub.sig' = 1 }
$Signers = Join-Path $Work 'signers'
$Key = Join-Path $Work 'release-key-transition.pub'
$Lines = @()
Set-Content -LiteralPath $Key -Value 'ssh-ed25519 fixture'
function Get-Asset($Name, [switch]$Quiet) { Join-Path $Work $Name }
function Test-Signature($Keygen, $Signers, $Namespace, $Signature, $Message) {
    if ($Held.Count -ne 1 -or $Held[0].Name -ne $Message -or -not $Held[0].CanRead) {
        throw 'The verified release key must have an open read handle'
    }
    return $true
}
"""
        + ps_function("Get-Signers")
        + "\n}\n"
        + ps_function("Lock-File")
        + "\n}\ntry {\n"
        + text[begin:end]
        + """    if ($Lines.Count -ne 1 -or $Lines[0] -ne 'ragon-release ssh-ed25519 fixture') {
        throw 'Endorsed key was not added'
    }
} finally { foreach ($Handle in $Held) { $Handle.Dispose() } }
""",
        encoding="utf-8",
    )
    result = subprocess.run(
        [pwsh, "-NoProfile", "-NonInteractive", "-File", str(harness), str(tmp_path)],
        capture_output=True,
        text=True,
        check=False,
        timeout=30,
    )
    assert result.returncode == 0, result.stderr


def test_a_signature_counts_only_when_ssh_keygen_accepts_it():
    body = ps_function("Test-Signature")
    assert re.findall(r"return .*", body) == [
        "return $false",
        "return $false",
        "return ($Process.ExitCode -eq 0)",
    ]


def test_keys_and_sums_are_read_as_install_sh_reads_them():
    # Comment lines are no keys; a sum line may mark a binary file with `*` and give upper case.
    assert 'Where-Object { $_ -and -not $_.StartsWith("#") }' in ps_function("Get-Signers")
    assert '$Table[$Parts[1].TrimStart("*")] = $Parts[0].ToLower()' in ps_function("Read-Sums")


def code_lines() -> list:
    """install.ps1's lines without comments, the elevated script's included."""
    lines = []
    for line in script().splitlines():
        code = line.split(" #", 1)[0].rstrip()
        if code.strip() and not code.lstrip().startswith("#"):
            lines.append(code)
    return lines


def test_install_ps1_uses_only_what_windows_powershell_5_1_has():
    """Section 6: a standard Windows 11 machine has only 5.1, and windows.yml runs it on Windows only.

    No null-coalescing (`??`), null-conditional (`?.`), ternary, pipeline chain (`&&`, `||`) or
    `ForEach-Object -Parallel`, all PowerShell 7; and every web call with `-UseBasicParsing`, without
    which 5.1 needs Internet Explorer's engine (gone on Windows 11) to parse the page.
    """
    lines = code_lines()
    for line in lines:
        assert "??" not in line and "?." not in line, line
        assert "&&" not in line and "||" not in line, line
        assert "-Parallel" not in line, line
        # `<condition> ? <a> : <b>`; `| ? { … }` (Where-Object's alias) is 5.1 as well.
        assert not re.search(r"[^|\s]\s+\?\s+\S.*\s:\s", line), line
    calls = [
        line
        for line in lines
        if re.search(r"Invoke-(WebRequest|RestMethod)\b", line, re.IGNORECASE)
    ]
    assert calls
    for call in calls:
        assert "-UseBasicParsing" in call, call


def test_every_windows_release_step_carries_the_same_sandbox_helpers():
    """Section 16.2: what the builder builds, the release packages, install.ps1 and `ragon update` fetch."""
    from dreamference.runner.codex_branded_builder import WINDOWS_SANDBOX_HELPERS

    package = (ROOT / ".github" / "scripts" / "package_ragon.py").read_text(encoding="utf-8")
    packaged = ast.literal_eval(re.search(r"^WINDOWS_ONLY = (\(.*\))$", package, re.M).group(1))
    update_rs = (ROOT / "ragon-rs" / "src" / "update.rs").read_text(encoding="utf-8")
    helpers = re.search(r"pub const WINDOWS_SANDBOX_HELPERS: [^=]+= \[(.*)\];", update_rs).group(1)
    updated = re.findall(r'"([^"]+)"', helpers)
    fetched = re.findall(
        r'"([^"]+)"', re.search(r"^ *\$Optional = @\((.*)\)$", script(), re.M).group(1)
    )
    assert set(WINDOWS_SANDBOX_HELPERS) <= set(fetched)
    assert tuple(packaged) == tuple(updated) == tuple(WINDOWS_SANDBOX_HELPERS)


def test_install_ps1_verifies_the_plugin_mirror_against_sha256sums_before_install() -> None:
    """S26, V18: plugins-mirror.tar.zst is verified against SHA256SUMS before anything is placed."""
    text = script()
    install_boundary = text.index("# -- install --")
    check_pos = text.index('$MirrorName = "plugins-mirror.tar.zst"')
    assert check_pos < install_boundary
    assert (
        "$null -ne $Signed -and $Signed.ContainsKey($MirrorName) "
        "-and -not $Assets.ContainsKey($MirrorName)"
    ) in text
    assert (
        'if (-not $AllSums.ContainsKey($MirrorName)) { Fail "SHA256SUMS has no checksum '
        'for $MirrorName; nothing was installed." }'
    ) in text
    assert (
        'if ($Actual -ne $AllSums[$MirrorName]) { Fail "$MirrorName does not match its '
        'checksum in SHA256SUMS; nothing was installed." }'
    ) in text
    assert '$MirrorStage = Join-Path $MirrorParent ".$MirrorName.new"' in text
    assert '$NodeMirrorDest = Join-Path $Paths.Root "plugins-mirror.tar.zst"' in text


def test_anonymous_install_prefers_browser_download_url_and_keeps_api_url_for_tokens() -> None:
    """Bug #2057: install.ps1 prefers browser_download_url when no token is sent."""
    text = script()
    assert (
        "if (-not $Token -and $Asset.browser_download_url) "
        "{ $Asset.browser_download_url } else { $Asset.url }"
    ) in text


def test_the_uninstall_knows_every_service_of_the_node() -> None:
    """The real process list marks each service the node installs, so the uninstall does not refuse over one.

    A process of the node's folder that is no known service stops the uninstall before anything is
    removed. ragon-node-night was missing, and no Windows node with it could be removed.
    """
    text = INSTALL_PS1.read_text(encoding="utf-8")
    made = set(re.findall(r'"\$NodeServiceName(-[a-z]+)"', text))
    assert {"-jobs", "-night"} <= made
    hook = text[text.index("            Processes = {") :]
    names = re.search(r"\$Names = @\(([^)]*)\)", hook)
    assert names is not None
    assert "$NodeServiceName," in names.group(1)
    known = set(re.findall(r'"\$NodeServiceName(-[a-z]+)"', names.group(1)))
    assert made == known, f"unknown to the uninstall: {sorted(made - known)}"
    assert '"RagonAdvisor"' in names.group(1)


def test_a_release_asset_that_stops_arriving_times_out(tmp_path: Path) -> None:
    pwsh = shutil.which("pwsh")
    if pwsh is None:
        pytest.skip("PowerShell 7 is required to exercise the installer's asset download")

    with socket.create_server(("127.0.0.1", 0)) as server:
        release = threading.Event()

        def stall() -> None:
            connection, _ = server.accept()
            with connection:
                connection.recv(4096)
                connection.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npartial")
                release.wait(150)

        threading.Thread(target=stall, daemon=True).start()
        text = script()
        legacy = (
            ps_function("Read-LegacyRelease") + "\n}\n"
            if "function Read-LegacyRelease(" in text
            else ""
        )
        harness = tmp_path / "stalled-asset.ps1"
        harness.write_text(
            "param([string]$Url, [string]$Work)\n"
            '$ErrorActionPreference = "Stop"\n'
            '$Source = ""; $Token = ""; $Api = "https://api.invalid"\n'
            '$Assets = @{ "asset" = $Url }\n'
            '$DownloadHeaders = @{ "Accept" = "application/octet-stream"; "User-Agent" = "ragon-install" }\n'
            + legacy
            + ps_function("Get-Asset")
            + '\n}\nGet-Asset "asset" -Quiet\n',
            encoding="utf-8",
        )
        try:
            result = subprocess.run(
                [
                    pwsh,
                    "-NoProfile",
                    "-NonInteractive",
                    "-File",
                    str(harness),
                    f"http://127.0.0.1:{server.getsockname()[1]}/asset",
                    str(tmp_path),
                ],
                capture_output=True,
                text=True,
                check=False,
                timeout=100,
            )
        finally:
            release.set()
    assert result.returncode != 0, result.stdout


def installer_ending(tmp_path: Path, role: str, app_result: str) -> subprocess.CompletedProcess:
    """Run install.ps1's own last statements, from the line after the node's installation to the end.

    Say and Fail are the installer's own; `app_result` is what the desktop app's step left behind.
    """
    pwsh = shutil.which("pwsh") or shutil.which("powershell")
    if pwsh is None:
        pytest.skip("PowerShell is required to exercise the installer's ending")
    text = script()
    said = text.rindex('if ($AppResult -eq "ok") {')
    start = text.rindex("\n}\n\n", 0, said) + len("\n}\n")
    helpers = [
        line for line in text.splitlines() if line.startswith(("function Say(", "function Fail("))
    ]
    harness = tmp_path / "ending.ps1"
    harness.write_text(
        '$ErrorActionPreference = "Stop"\n'
        + "\n".join(helpers)
        + f'\n$Tag = "v9.9.9"\n$InstallDir = "bin"\n$Role = "{role}"\n$AppResult = "{app_result}"\n'
        # The node's last step: it asks the machine about itself, and may restart it.
        + "$NodeHooks = @{ SshControl = @{ CanAsk = { $false } } }\n$HostSetup = $false\n$NodeTools = @{}\n"
        + 'function Invoke-NodeSetup { Write-Host "node setup ran"; return 0 }\n'
        + text[start:],
        encoding="utf-8",
    )
    return subprocess.run(
        [pwsh, "-NoProfile", "-NonInteractive", "-File", str(harness)],
        capture_output=True,
        text=True,
        check=False,
        timeout=60,
    )


@pytest.mark.parametrize("role", ["client", "node"])
def test_a_desktop_app_that_was_not_installed_fails_the_install(tmp_path: Path, role: str) -> None:
    result = installer_ending(tmp_path, role, "the installer exited with 1")

    assert result.returncode != 0, result.stdout + result.stderr
    # Only after everything else was said and done.
    assert "The desktop app was NOT installed (the installer exited with 1)." in result.stdout
    assert "ragon node list" in result.stdout
    assert ("node setup ran" in result.stdout) == (role == "node")
    assert "Done." not in result.stdout


@pytest.mark.parametrize("app_result", ["", "ok", "deferred"])
def test_a_desktop_app_that_is_installed_deferred_or_absent_is_no_failure(
    tmp_path: Path, app_result: str
) -> None:
    result = installer_ending(tmp_path, "client", app_result)

    assert result.returncode == 0, result.stdout + result.stderr
    assert "Done. Ragon v9.9.9 is in bin." in result.stdout


def test_windows_client_install_names_the_web_restart_commands(tmp_path: Path) -> None:
    result = installer_ending(tmp_path, "client", "")

    assert result.returncode == 0, result.stdout + result.stderr
    assert "ragon web stop" in result.stdout
    assert "ragon web start" in result.stdout


def app_setup_check(tmp_path: Path, log: str = "") -> subprocess.CompletedProcess[str]:
    """Assert-SetupRan of tests/windows/signed-release.ps1 after install.ps1's own lines that start the app's Setup.

    The Setup is a shell script that writes the line the Windows stand-in writes. `log` is PowerShell
    that changes that log before it is checked.
    """
    pwsh = shutil.which("pwsh")
    if pwsh is None or sys.platform == "win32":
        pytest.skip("needs PowerShell and a shell script as the Setup; Windows runs the real tests")

    setup = tmp_path / "Ragon-Setup-9.9.9-x64.exe"
    setup.write_text(
        '#!/bin/sh\nprintf \'%s %s\\n\' "${0##*/}" "$*" >> "$RAGON_TEST_SETUP_RAN"\n',
        encoding="ascii",
    )
    setup.chmod(0o755)
    helpers = (ROOT / "tests" / "windows" / "signed-release.ps1").read_text(encoding="utf-8")
    functions = ""
    for name in ("Assert-True", "Assert-SetupRan"):
        start = helpers.index(f"function {name}")
        functions += helpers[start : helpers.index("\n}\n", start) + 3]
    text = script()
    start = text.index("$Process = Start-Process -FilePath $AppSetup")
    end = "\n                }\n"
    started = text[
        start : text.index(end, text.index('if ($AppResult -eq "ok")', start)) + len(end)
    ]
    harness = tmp_path / "check.ps1"
    harness.write_text(
        '$ErrorActionPreference = "Stop"\n'
        f"$Prefix = '{tmp_path / 'prefix'}'\n"
        f"$Ran = '{tmp_path / 'setup-ran.txt'}'\n"
        f"$AppSetup = '{setup}'\n"
        f"$SetupName = '{setup.name}'\n"
        "$env:RAGON_TEST_SETUP_RAN = $Ran\n"
        '$Record = Join-Path $Prefix "desktop-app"\n'
        "$AppDir = Join-Path $Prefix 'Ragon App'\n"
        '$Tag = "v9.9.9"\n'
        "New-Item -ItemType Directory -Path $Prefix | Out-Null\n"
        + functions
        + started
        + log
        + "Assert-SetupRan\n",
        encoding="utf-8",
    )
    return subprocess.run(
        [pwsh, "-NoProfile", "-NonInteractive", "-File", str(harness)],
        capture_output=True,
        text=True,
        check=False,
        timeout=60,
    )


def test_the_windows_tests_accept_the_setup_started_as_install_ps1_starts_it(
    tmp_path: Path,
) -> None:
    result = app_setup_check(tmp_path)
    assert result.returncode == 0, result.stdout + result.stderr


@pytest.mark.parametrize(
    "log",
    [
        pytest.param(
            "Add-Content -LiteralPath $Ran -Value (Get-Content -LiteralPath $Ran)\n", id="twice"
        ),
        pytest.param(
            '(Get-Content -Raw $Ran).Replace(" /S ", " ") | Set-Content -NoNewline $Ran\n',
            id="not-silent",
        ),
        pytest.param(
            '(Get-Content -Raw $Ran).Replace("Ragon App", "Other") | Set-Content -NoNewline $Ran\n',
            id="elsewhere",
        ),
        pytest.param("Remove-Item -LiteralPath $Ran\n", id="never"),
    ],
)
def test_the_windows_tests_still_refuse_another_start_of_the_setup(
    tmp_path: Path, log: str
) -> None:
    result = app_setup_check(tmp_path, log)
    assert result.returncode != 0
    assert "FAILED: the Setup exe ran once, silently" in result.stdout + result.stderr


def test_every_windows_powershell_test_is_invoked_in_ci():
    workflows = (ROOT / ".github" / "workflows").glob("*.y*ml")
    commands = [
        step.get("run", "")
        for workflow in workflows
        for job in yaml.safe_load(workflow.read_text(encoding="utf-8")).get("jobs", {}).values()
        for step in job.get("steps", [])
    ]
    missing = [
        path.name
        for path in sorted((ROOT / "tests" / "windows").glob("*.tests.ps1"))
        if not any(path.name in command for command in commands)
    ]
    assert not missing, missing


def test_windows_desktop_job_installs_the_shipped_setup_via_install_ps1():
    job = yaml.safe_load(WINDOWS_YML.read_text(encoding="utf-8"))["jobs"]["desktop"]
    smoke = next(
        step for step in job["steps"] if step.get("name") == "Install, start and quit, uninstall"
    )
    script = smoke["run"]
    assert "Copy-Item -LiteralPath $setup.FullName" in script
    assert "sign_fake_release.py" in script
    assert '-File "$kit\\keys\\install.ps1" -Source "$kit\\assets"' in script
    assert "$clientVersion -ne $appClientVersion" in script
