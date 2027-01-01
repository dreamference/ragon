"""The Windows desktop app's release path.

`windows.yml` builds an NSIS installer per architecture, the release workflow publishes whatever its artifacts
hold and names the installers in its notes, and install.ps1 installs it silently beside the command-line
client (the owner's decision: the one-line installers are the supported way to install), recording it so that
`ragon update` updates it too. No release ever carried the earlier zip. The workflow files and the NSIS script
are read as text: nothing here runs makensis unless one is named in `RAGON_TEST_MAKENSIS` (with `NSISDIR` for
a bundle such as electron-builder's).
"""

import gzip
import hashlib
import json
import os
import re
import shutil
import subprocess
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
WINDOWS_YML = ROOT / ".github" / "workflows" / "windows.yml"
RELEASE_YML = ROOT / ".github" / "workflows" / "release.yml"
RELEASE_BUILD_YML = ROOT / ".github" / "workflows" / "release-build.yml"
INSTALLER_NSI = ROOT / "desktop" / "electron" / "windows" / "installer.nsi"
INSTALL_PS1 = ROOT / "install.ps1"
UPDATE_RS = ROOT / "ragon-rs" / "src" / "update.rs"


def installer_name(version: str, arch: str) -> str:
    """The name windows.yml gives the installer: `Ragon-Setup-$env:RAGON_VERSION-<arch>.exe`."""
    text = WINDOWS_YML.read_text(encoding="utf-8")
    assert '"Ragon-Setup-$env:RAGON_VERSION-${{ matrix.arch }}.exe"' in text
    return f"Ragon-Setup-{version}-{arch}.exe"


def numeric(version: str) -> str:
    """What windows.yml hands makensis as NUMERIC_VERSION: the numbers before a `-` or `+`, padded to four."""
    text = WINDOWS_YML.read_text(encoding="utf-8")
    assert "$numeric = ($env:RAGON_VERSION -split '[-+]')[0]" in text
    assert """if (($numeric -split '\\.').Count -lt 4) { $numeric = "$numeric.0" }""" in text
    numbers = re.split(r"[-+]", version)[0]
    return numbers if numbers.count(".") >= 3 else f"{numbers}.0"


@pytest.mark.parametrize("version", ["0.9.0", "0.9.0-rc.1", "2.0.0+build.5"])
def test_the_release_notes_name_the_installers_the_desktop_job_builds(version):
    release = RELEASE_YML.read_text(encoding="utf-8")
    match = re.search(r"grep -q -- '(Ragon-Setup-[^']*)'", release)
    assert match, "release.yml looks for the installers by name"
    for arch in ("arm64", "x64"):
        name = installer_name(version, arch)
        assert re.search(match.group(1), name), name
    # The notes spell the same two names, and say what the installer does.
    assert "Ragon-Setup-${VERSION}-arm64.exe" in release
    assert "Ragon-Setup-${VERSION}-x64.exe" in release
    assert "Ragon-win32-" not in release


def test_the_installers_are_the_desktop_artifacts_the_release_collects():
    windows = WINDOWS_YML.read_text(encoding="utf-8")
    assert "name: desktop-windows-${{ matrix.arch }}" in windows
    assert "            dist-desktop/Ragon-Setup-*.exe\n" in windows
    assert "            dist-desktop/ragon-desktop-*.files\n" in windows
    # The release downloads every artifact of the run, the called Windows workflow's included,
    # and checksums every file it carries in the signed SHA256SUMS.
    release = RELEASE_YML.read_text(encoding="utf-8")
    assert "uses: ./.github/workflows/release-build.yml" in release
    assert "uses: ./.github/workflows/windows.yml" in RELEASE_BUILD_YML.read_text(encoding="utf-8")
    assert "merge-multiple: true" in release
    assert "mapfile -t files < <(find artifacts -type f | sort)" in release


@pytest.mark.parametrize(
    "version, expected",
    [
        ("0.9.0", "0.9.0.0"),
        ("0.9.0-rc.1", "0.9.0.0"),
        ("0.9.1+ci", "0.9.1.0"),
        ("0.9.8.1", "0.9.8.1"),
    ],
)
def test_a_pre_release_version_still_gives_windows_a_four_number_file_version(version, expected):
    assert numeric(version) == expected
    nsi = INSTALLER_NSI.read_text(encoding="utf-8")
    # VIProductVersion takes X.X.X.X only: "0.9.0-rc.1.0" stopped makensis, and so would the five
    # numbers "0.9.8.1.0" of a patch release of a release.
    assert 'VIProductVersion "${NUMERIC_VERSION}"' in nsi
    assert '!define NUMERIC_VERSION "${VERSION}.0"' in nsi
    assert re.fullmatch(r"\d+\.\d+\.\d+\.\d+", expected)
    # The full version is still what the Apps list shows and CI checks.
    assert 'WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"' in nsi
    assert '"/DVERSION=$env:RAGON_VERSION" "/DNUMERIC_VERSION=$numeric"' in WINDOWS_YML.read_text(
        encoding="utf-8"
    )


def test_ci_checks_the_entry_the_installer_writes():
    nsi = INSTALLER_NSI.read_text(encoding="utf-8")
    key = re.search(r'!define UNINSTALL_KEY "([^"]+)"', nsi).group(1)
    windows = WINDOWS_YML.read_text(encoding="utf-8")
    assert f'$key = "HKCU:\\{key}"' in windows
    assert re.search(r'InstallDir "\$LOCALAPPDATA\\Programs\\Ragon\\App"', nsi)
    assert 'Join-Path $env:LOCALAPPDATA "Programs\\Ragon\\App"' in windows
    assert 'WriteUninstaller "$INSTDIR\\Uninstall Ragon.exe"' in nsi
    assert '"Uninstall Ragon.exe"' in windows


def test_the_uninstaller_keeps_the_users_data_and_says_so():
    # The app's data folder (data-folder.ts, WINDOWS_ARM §23.4 W4) and ~\.ragon are the user's.
    nsi = INSTALLER_NSI.read_text(encoding="utf-8")
    uninstall = nsi[nsi.index('Section "Uninstall"') :]
    assert "dev.dreamference.ragon" not in uninstall.split("DetailPrint")[0]
    assert ".ragon" not in "".join(
        line for line in uninstall.splitlines() if "RMDir" in line or "Delete " in line
    )
    assert 'DetailPrint "Kept your data: $LOCALAPPDATA\\dev.dreamference.ragon' in uninstall
    top = re.search(r'!define MUI_UNCONFIRMPAGE_TEXT_TOP "([^"]+)"', nsi).group(1)
    assert "%LOCALAPPDATA%\\dev.dreamference.ragon" in top and "%USERPROFILE%\\.ragon" in top
    assert nsi.index("MUI_UNCONFIRMPAGE_TEXT_TOP") < nsi.index("!insertmacro MUI_UNPAGE_CONFIRM")
    # CI runs the app with a scratch profile and checks the folder lands under its LOCALAPPDATA.
    windows = WINDOWS_YML.read_text(encoding="utf-8")
    assert '$env:LOCALAPPDATA = Join-Path $scratch "AppData\\Local"' in windows
    assert '$data = Join-Path $env:LOCALAPPDATA "dev.dreamference.ragon"' in windows


@pytest.mark.parametrize("version", ["0.9.0", "0.9.2", "0.9.3-rc.1"])
def test_install_ps1_finds_the_installer_windows_yml_names_for_its_own_machine(version):
    text = INSTALL_PS1.read_text(encoding="utf-8")
    pattern = re.search(r'\$_ -match "(\^Ragon-Setup-[^"]+)"', text).group(1)
    assert '$AppArch = if ($Arch -eq "aarch64") { "arm64" } else { "x64" }' in text
    for arch, other in (("arm64", "x64"), ("x64", "arm64")):
        own = pattern.replace("$AppArch", arch)
        assert re.fullmatch(own, installer_name(version, arch), re.IGNORECASE)
        assert not re.fullmatch(own, installer_name(version, other), re.IGNORECASE)
    assert "Ragon-win32" not in text


def test_install_ps1_checks_the_installer_then_runs_it_silently_with_no_mark_of_the_web():
    text = INSTALL_PS1.read_text(encoding="utf-8")
    check = text.index("if ($Actual -ne $AllSums[$SetupName])")
    unblock = text.index("Unblock-File -LiteralPath $AppSetup")
    run = text.index(
        'Start-Process -FilePath $AppSetup -ArgumentList "/S /D=$AppDir" -PassThru -Wait'
    )
    assert check < unblock < run
    # The installer runs after the client's files are in place and before the download folder goes.
    placed = text.index('Replace-ClientBinary (Join-Path $Work "$Name.exe")')
    cleaned = text.index(
        "    if (-not ($Uninstall -or $UndoSsh)) { Remove-Item -Recurse -Force -LiteralPath $Work"
    )
    assert placed < text.index("} finally {\n    $Held | ") < cleaned and run < cleaned
    assert "[switch]$NoApp" in text and "if (-not $NoApp)" in text
    desktop = yaml.safe_load(WINDOWS_YML.read_text(encoding="utf-8"))["jobs"]["desktop"]
    smoke = next(
        step
        for step in desktop["steps"]
        if step.get("name") == "Install, start and quit, uninstall"
    )
    calls = [
        line.strip()
        for line in smoke["run"].splitlines()
        if line.lstrip().startswith("& powershell ")
        and '-File "$kit\\keys\\install.ps1" -Source "$kit\\assets"' in line
    ]
    assert len(calls) == 1, calls
    assert "-noapp" not in calls[0].lower().split()


def test_ragon_update_updates_the_app_install_ps1_recorded():
    # The record install.ps1 writes beside its bin folder is the one update.rs reads, by name and
    # by its two keys, and update.rs looks for the installer by the names windows.yml gives it.
    update = UPDATE_RS.read_text(encoding="utf-8")
    install = INSTALL_PS1.read_text(encoding="utf-8")
    assert 'pub const APP_RECORD: &str = "desktop-app";' in update
    assert '$Record = Join-Path (Split-Path -Parent $InstallDir) "desktop-app"' in install
    assert '@("path=$AppDir", "version=$Tag")' in install
    assert 'name.starts_with("Ragon-Setup-") && name.ends_with(&format!("-{arch}.exe"))' in update
    assert installer_name("0.9.2", "x64").startswith("Ragon-Setup-")
    # Run the same way: silently, after the same SHA256SUMS check.
    assert '.arg("/S")' in update
    assert "Ragon-win32" not in update


def section(nsi: str, name: str) -> str:
    """The body of an NSIS `Section "<name>"` or `Function <name>`, up to its end."""
    start = re.search(
        rf'^(?:Section "{re.escape(name)}"|Function \$\{{UN\}}{re.escape(name)})$', nsi, re.M
    )
    assert start, name
    end = re.compile(r"^(?:SectionEnd|FunctionEnd)$", re.M).search(nsi, start.end())
    return nsi[start.end() : end.start()]


def test_install_defers_by_path_and_uninstall_can_close_the_app():
    nsi = INSTALLER_NSI.read_text(encoding="utf-8")
    free = section(nsi, "FreeAppFolder")
    install, uninstall = section(nsi, "Install"), section(nsi, "Uninstall")
    assert install.index("Get-CimInstance Win32_Process") < install.index('Rename "$INSTDIR"')
    assert "ExecutablePath.StartsWith($$prefix" in install
    assert "SetErrorLevel 20" in install
    assert "taskkill" not in install
    assert "Call un.FreeAppFolder" in uninstall
    # No fixed wait and no delete over files in use: the folder is moved aside (which fails while
    # anything in it is open) and retried; a folder without the app in it is never touched.
    assert "Sleep 1000" not in nsi
    assert 'IfFileExists "$INSTDIR\\${EXE}" 0 free_done' in free
    assert 'Rename "$INSTDIR" "$INSTDIR.old"' in free
    assert 'RMDir /r "$INSTDIR"\n  SetOutPath' not in install
    # Asked to close first; then ended by path only, so the ragon.exe install.ps1 put in ..\bin (a
    # terminal may be running it) is never touched; then stopped, never installed over leftovers.
    polite, force, failed = (
        free.index('nsExec::Exec \'"$SYSDIR\\taskkill.exe" /im'),
        free.index("free_force:"),
        free.index("free_failed:"),
    )
    assert polite < force < failed
    assert "/f" not in free.lower().split("free_force:")[0]
    assert "ragon.exe" not in free
    assert "ExecutablePath.StartsWith($$folder" in free
    assert 't "RAGON_APP_FOLDER", t "$INSTDIR"' in free
    assert 'Abort "' in free.split("free_failed:")[1].split("free_moved:")[0]
    # CI runs both against a running app.
    assert "Defer setup while the app runs, then replace it after closing" in WINDOWS_YML.read_text(
        encoding="utf-8"
    )


def test_ci_checks_the_start_menu_entry_carries_the_apps_own_id():
    # Windows shows a desktop app's notifications only for an AppUserModelID that a Start menu
    # shortcut carries; the app writes its identifier there (app-identity.ts), and CI reads it back.
    identifier = json.loads(
        (ROOT / "desktop" / "electron" / "app.json").read_text(encoding="utf-8")
    )["identifier"]
    windows = WINDOWS_YML.read_text(encoding="utf-8")
    assert f'if ($id -ne "{identifier}")' in windows
    assert 'ExtendedProperty("System.AppUserModel.ID")' in windows
    nsi = INSTALLER_NSI.read_text(encoding="utf-8")
    assert 'CreateShortCut "$SMPROGRAMS\\${PRODUCT}.lnk" "$INSTDIR\\${EXE}"' in nsi
    assert '!define PRODUCT "Ragon"' in nsi


@pytest.mark.skipif(
    not os.environ.get("RAGON_TEST_MAKENSIS"),
    reason="no makensis named in RAGON_TEST_MAKENSIS",
)
@pytest.mark.parametrize("version", ["0.9.0", "0.9.0-rc.1", "0.9.8.1"])
def test_makensis_builds_the_installer(tmp_path, version):
    app = tmp_path / "out" / "Ragon-win32-x64"
    (app / "resources").mkdir(parents=True)
    (app / "Ragon.exe").write_bytes(b"MZ")
    resources = tmp_path / "resources"
    resources.mkdir()
    # A one-image .ico: the header, one directory entry and a 1x1 BMP-less PNG would do; NSIS reads the header only.
    png = bytes.fromhex(
        "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000d4944415478da63f8ffff3f0005fe02fea7d6a4c10000000049454e44ae426082"
    )
    entry = (
        bytes([1, 1, 0, 0, 1, 0, 32, 0])
        + len(png).to_bytes(4, "little")
        + (22).to_bytes(4, "little")
    )
    (resources / "icon.ico").write_bytes(bytes([0, 0, 1, 0, 1, 0]) + entry + png)
    out = tmp_path / "Ragon-Setup.exe"
    result = subprocess.run(
        [
            os.environ["RAGON_TEST_MAKENSIS"],
            "-V2",
            f"-DVERSION={version}",
            f"-DNUMERIC_VERSION={numeric(version)}",
            "-DARCH=x64",
            f"-DSOURCE={app}",
            f"-DOUTFILE={out}",
            str(INSTALLER_NSI),
        ],
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert out.stat().st_size > 0


def test_install_ps1_adds_its_folder_to_a_one_entry_path_and_keeps_its_kind():
    # A fresh profile's user PATH has one entry; `-split | Where-Object` then returns a string,
    # and `+` glued the folder onto it (`...\WindowsAppsC:\...`), so ragon and winget stopped
    # resolving. Found on a real Windows machine. windows.yml runs it with such a PATH.
    text = INSTALL_PS1.read_text(encoding="utf-8")
    assert '$Entries = @($UserPath -split ";" | Where-Object { $_ })' in text
    # Read unexpanded and written back as the kind it was, never turned into REG_SZ.
    assert "DoNotExpandEnvironmentNames" in text and '$Key.SetValue("Path"' in text
    assert '[Environment]::SetEnvironmentVariable("Path"' not in text


def test_install_ps1_names_the_user_by_their_account_not_the_workgroup():
    # Over OpenSSH $env:USERDOMAIN is WORKGROUP, and the sandbox's setup failed with 1332.
    text = INSTALL_PS1.read_text(encoding="utf-8")
    assert "[Security.Principal.WindowsIdentity]::GetCurrent().Name" in text
    assert "$env:USERDOMAIN\\$env:USERNAME" not in text


@pytest.mark.skipif(
    os.name == "nt" or not (shutil.which("bash") and shutil.which("sha256sum")),
    reason="the step is run by bash and checks its downloads with sha256sum",
)
def test_the_desktop_app_is_given_the_sandbox_helpers_and_stops_without_one(tmp_path):
    """Tracker #2788: the job that packages the app stages both helpers from the Windows client build."""
    steps = yaml.safe_load(WINDOWS_YML.read_text(encoding="utf-8"))["jobs"]["desktop"]["steps"]
    script = next(step["run"] for step in steps if step.get("name") == "Bundled binaries")
    target = "x86_64-pc-windows-msvc"
    script = script.replace("${{ matrix.target }}", target)
    # The step starts the Windows program it unpacked; there is none to start here.
    start = "desktop/electron/resources/ragon.exe --version\n"
    assert start in script
    script = script.replace(start, "")
    names = ("ragon", "codex-code-mode-host", "codex-windows-sandbox-setup", "codex-command-runner")

    def run(shipped):
        work = tmp_path / str(len(list(tmp_path.iterdir())))
        clients = work / "clients"
        clients.mkdir(parents=True)
        sums = ""
        for name in shipped:
            data = gzip.compress(name.encode())
            (clients / f"{name}-{target}.gz").write_bytes(data)
            sums += f"{hashlib.sha256(data).hexdigest()}  {name}-{target}.gz\n"
        (clients / f"ragon-{target}.sha256sums").write_text(sums, newline="\n")
        done = subprocess.run(
            ["bash", "--noprofile", "--norc", "-eo", "pipefail", "-c", script],
            cwd=work,
            env={**os.environ, "INPUT_VERSION": "1.2.3", "GITHUB_ENV": (work / "env").as_posix()},
            capture_output=True,
            text=True,
            check=False,
            timeout=60,
        )
        return done, work / "desktop" / "electron" / "resources"

    done, resources = run(names)
    assert done.returncode == 0, done.stderr
    for name in names:
        assert (resources / f"{name}.exe").is_file(), name
    for missing in names[2:]:
        done, _ = run([name for name in names if name != missing])
        assert done.returncode != 0, f"the step passed without {missing}"


def test_only_the_unit_tests_of_0_9_12_report_without_gating_the_desktop_job():
    """The owner's exception for 0.9.12: our own Windows machine runs them at the same commit instead."""
    job = yaml.safe_load(WINDOWS_YML.read_text(encoding="utf-8"))["jobs"]["desktop"]
    lenient = {s["name"]: s["continue-on-error"] for s in job["steps"] if "continue-on-error" in s}
    assert lenient == {"Main process unit tests": "${{ inputs.version == '0.9.12' }}"}
    unit, result = job["steps"][-2:]
    assert unit["name"] == "Main process unit tests" and unit["if"] == "${{ !cancelled() }}"
    assert unit["run"].splitlines()[-1].startswith("npm test 2>&1 | tee ")
    assert result["if"] == "${{ !cancelled() }}" and "GITHUB_STEP_SUMMARY" in result["run"]
    # Time for the whole job beside the longest run of these tests that was seen (42 minutes).
    assert unit["timeout-minutes"] + 30 <= job["timeout-minutes"]
