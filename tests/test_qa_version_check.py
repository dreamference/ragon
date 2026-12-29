"""The QA scripts accept the published `--version` line of a release.

v0.9.8.1 was published printing Cargo's stamp, `ragon 0.9.8+1`, so the macOS, Linux and Windows
QA failed a release that installed and updated correctly. Until every published release prints
its own number, a check for `0.9.8.1` also accepts `0.9.8+1`. Promoted candidates
keep their build suffix, such as `ragon 0.9.12+g0123456789ab`.
"""

import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

import pytest
from test_node_gate_probes_amd import pairing, run_probe, update

ROOT = Path(__file__).resolve().parent.parent
SCRIPTS = [ROOT / "scripts" / "qa" / "macos_qa.sh", ROOT / "scripts" / "qa" / "desktop_linux_qa.sh"]
WINDOWS = ROOT / ".github" / "workflows" / "windows-qa.yml"
PACKAGE_CHANNELS = WINDOWS.with_name("package-channels.yml")
CANDIDATE_LINE = "ragon 0.9.12+g0123456789ab"

# `ragon --version | tail -1` of the published v0.9.8.1 binary and of a build that prints the release.
PUBLISHED = "ragon 0.9.8+1"
FIXED = "ragon 0.9.8.1"

ACCEPTED = [
    (PUBLISHED, "0.9.8.1"),
    (FIXED, "0.9.8.1"),
    ("ragon 0.9.8", "0.9.8"),
    ("ragon 0.10.0", "0.10.0"),
    ("ragon 0.9.12", "0.9.12"),
    (CANDIDATE_LINE, "0.9.12"),
    ("ragon 0.9.12.1+g0123456789ab", "0.9.12.1"),
    ("ragon 0.9.12+1+g0123456789ab", "0.9.12.1"),
]
REFUSED = [
    ("ragon 0.9.8", "0.9.8.1"),
    ("ragon 0.9.8+2", "0.9.8.1"),
    ("ragon 0.9.8+1", "0.9.8"),
    ("ragon 0.9.8.1", "0.9.8"),
    ("ragon 10.9.8+1", "0.9.8.1"),
    ("ragon 0.9.8+1 extra", "0.9.8.1"),
    ("ragon 0x9x8+1", "0.9.8.1"),
    ("ragon 0.9.13+g0123456789ab", "0.9.12"),
    ("ragon 0.9.12+g0123456789a", "0.9.12"),
    ("ragon 0.9.12+g0123456789abc", "0.9.12"),
    ("ragon 0.9.12+g0123456789az", "0.9.12"),
    ("ragon 0.9.12+x0123456789ab", "0.9.12"),
    ("ragon 0.9.12+g0123456789ab extra", "0.9.12"),
    (CANDIDATE_LINE, "0.9.12.1"),
    ("ragon 0.9.12+2+g0123456789ab", "0.9.12.1"),
    ("", "0.9.8.1"),
    ("absent", "0.9.8.1"),
]


def helper(script: Path) -> str:
    # The scripts are piped to the test machine on standard input, so the function is cut out.
    return re.search(
        r"^shows_version\(\) \{.*?^\}", script.read_text(encoding="utf-8"), re.S | re.M
    ).group(0)


def shows(script: Path, line: str, want: str) -> bool:
    if sys.platform == "win32":
        pytest.skip("macos_qa.sh and desktop_linux_qa.sh are Linux/macOS bash QA scripts")
    run = subprocess.run(
        ["bash", "-c", helper(script) + '\nshows_version "$1" "$2"', "_", line, want],
        capture_output=True,
        text=True,
    )
    assert run.stderr == ""
    return run.returncode == 0


@pytest.mark.parametrize("script", SCRIPTS, ids=lambda p: p.name)
@pytest.mark.parametrize(("line", "want"), ACCEPTED)
def test_the_release_and_its_published_form_pass(script, line, want):
    assert shows(script, line, want), f"{script.name} rejected {line!r} for release {want}"


@pytest.mark.parametrize("script", SCRIPTS, ids=lambda p: p.name)
@pytest.mark.parametrize(("line", "want"), REFUSED)
def test_another_version_fails(script, line, want):
    assert not shows(script, line, want), f"{script.name} accepted {line!r} for release {want}"


@pytest.mark.parametrize("script", SCRIPTS, ids=lambda p: p.name)
def test_every_version_check_goes_through_the_helper(script):
    text = script.read_text(encoding="utf-8")
    # No check compares the line with the bare release number any more.
    assert not re.search(r'\$(version|after)" [!=]= \*" \$(latest|previous)"', text)
    assert len(re.findall(r'shows_version "\$(version|after)" "\$(latest|previous)"', text)) >= 2


def test_both_scripts_carry_the_same_rule():
    assert helper(SCRIPTS[0]) == helper(SCRIPTS[1])


def windows_function() -> str:
    text = WINDOWS.read_text(encoding="utf-8")
    block = re.search(r"^( *)function Test-Version\(.*?^\1\}", text, re.S | re.M).group(0)
    return "\n".join(line.strip() for line in block.splitlines())


def test_the_windows_checks_go_through_the_same_rule():
    text = WINDOWS.read_text(encoding="utf-8")
    assert "-notmatch [regex]::Escape($env:" not in text
    assert "if (-not (Test-Version $version $env:PREVIOUS))" in text
    assert "if (-not (Test-Version $version $env:LATEST))" in text
    func = windows_function()
    assert r"'^(\d+\.\d+\.\d+)\.(\d+)$'" in func
    assert '"$($Matches[1])+$($Matches[2])"' in func


@pytest.mark.skipif(shutil.which("pwsh") is None, reason="PowerShell is not installed here")
@pytest.mark.parametrize(
    ("line", "want", "expected"), [(*c, True) for c in ACCEPTED] + [(*c, False) for c in REFUSED]
)
def test_the_windows_rule_in_powershell(line, want, expected, tmp_path):
    script = tmp_path / "check.ps1"
    script.write_text(
        windows_function()
        + "\nif (Test-Version $env:QA_LINE $env:QA_WANT) { 'yes' } else { 'no' }\n",
        encoding="utf-8",
    )
    env = {**os.environ, "QA_LINE": line, "QA_WANT": want}
    run = subprocess.run(
        ["pwsh", "-NoProfile", "-File", str(script)], capture_output=True, text=True, env=env
    )
    assert run.returncode == 0, run.stderr
    assert run.stdout.strip() == ("yes" if expected else "no"), (
        f"Test-Version returned {run.stdout.strip()!r} for {line!r}, release {want}"
    )


@pytest.mark.skipif(sys.platform == "win32", reason="the Homebrew check runs in Bash")
def test_homebrew_accepts_the_promoted_candidate():
    workflow = PACKAGE_CHANNELS.read_text(encoding="utf-8")
    check = re.search(r'^ {12}installed="[^\n]*\n(.*?)^ {10}done$', workflow, re.M | re.S)
    assert check, "could not find the Homebrew version check"
    run = subprocess.run(
        ["bash", "-ec", 'installed="$1"; version="$2"\n' + check[1], "_", CANDIDATE_LINE, "0.9.12"],
        capture_output=True,
        text=True,
    )
    assert run.returncode == 0, f"Homebrew rejected {CANDIDATE_LINE!r}: {run.stdout}{run.stderr}"


@pytest.mark.skipif(shutil.which("pwsh") is None, reason="PowerShell is not installed here")
def test_scoop_accepts_the_promoted_candidate(tmp_path):
    workflow = PACKAGE_CHANNELS.read_text(encoding="utf-8")
    check = re.search(r"^ {12}\$installed = [^\n]*\n(.*?)^ {10}\}$", workflow, re.M | re.S)
    assert check, "could not find the Scoop version check"
    script = tmp_path / "scoop-version.ps1"
    script.write_text(
        "$ErrorActionPreference = 'Stop'\n"
        "$installed = $env:QA_LINE\n"
        "$version = '0.9.12'\n" + check[1],
        encoding="utf-8",
    )
    run = subprocess.run(
        ["pwsh", "-NoProfile", "-File", str(script)],
        capture_output=True,
        text=True,
        env={**os.environ, "QA_LINE": CANDIDATE_LINE},
    )
    assert run.returncode == 0, run.stderr


@pytest.mark.skipif(sys.platform == "win32", reason="the AMD node gate runs POSIX probes")
@pytest.mark.parametrize("row", ["G3", "G18"])
def test_amd_probe_accepts_the_promoted_candidate(tmp_path, row):
    if row == "G3":
        artifacts = {**pairing(False), "node.version": CANDIDATE_LINE + "\n"}
    else:
        artifacts = {
            **update(False),
            "updated.version": CANDIDATE_LINE + "\n",
            "after-failure.version": CANDIDATE_LINE + "\n",
            "failed-update.log": (
                "Error: Ragon 0.9.13 was not installed, and version 0.9.12 is back: "
                "it failed its health check\n"
            ),
        }
    run = run_probe(tmp_path, row, artifacts, candidate="0.9.12")
    assert run.returncode == 0, run.stderr


# The releases page from 11-26 on: the 0.9.9 candidates sit above the latest release, 0.9.8.1.
PAGE = "\n".join(
    f'<a href="/dreamference/ragon/releases/tag/v{tag}">'
    for tag in ["0.9.9-rc.2", "0.9.9-rc.1", "0.9.9-rc.1", "0.9.8.1", "0.9.8", "0.9.7"]
)
PREVIOUS = [
    # 11-26 to 11-28 the cut tag of the candidates gave 0.9.9, never published
    ("0.9.8.1", "0.9.8"),
    ("0.9.8", "0.9.7"),
    ("0.9.9", "0.9.8.1"),  # a latest not on the page: the first release that is not it
    ("", "0.9.8.1"),
    ("0.9.7", ""),
]


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="macos_qa.sh and desktop_linux_qa.sh are Linux/macOS bash QA scripts",
)
def test_the_previous_release_skips_the_candidates_above_the_latest_one():
    script = SCRIPTS[0]
    pattern = r"^previous_release\(\) \{.*?^\}"
    function = re.search(pattern, script.read_text(encoding="utf-8"), re.S | re.M).group(0)
    for latest, want in PREVIOUS:
        run = subprocess.run(
            ["bash", "-c", function + '\nprevious_release "$1"', "_", latest],
            input=PAGE,
            capture_output=True,
            text=True,
        )
        assert (run.returncode, run.stdout.strip(), run.stderr) == (0, want, ""), latest
