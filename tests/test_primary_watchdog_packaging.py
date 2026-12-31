"""The primary's watchdog (specs/DREAMFERENCE_PRIMARY_WATCHDOG.md, tracker #200) is in every client.

It is brought and nothing more: its own `install`, run as root or administrator with the switch on, starts its service.
"""

import re
import subprocess
import sys
import tomllib
from pathlib import Path

import pytest

from dreamference.admin.update_power_actions import SIBLING_BINARIES
from dreamference.node.fleet_bundle import OPTIONAL_BINARIES

ROOT = Path(__file__).resolve().parents[1]
WATCHDOG = "ragon-primary-watchdog"
TARGET = "aarch64-unknown-linux-gnu"
CLIENT = [
    "ragon",
    "codex-code-mode-host",
    "ragon-search",
    "ragon-fetch",
    "ragon-code",
    "ragon-rescue",
]
BUILD = (ROOT / ".github" / "workflows" / "release-build.yml").read_text(encoding="utf-8")


@pytest.mark.skipif(sys.platform == "win32", reason="a Bash script of the Linux and Mac packages")
@pytest.mark.parametrize("built", [True, False])
def test_a_client_carries_it_where_it_was_built(tmp_path, built):
    folder = tmp_path / "bin"
    folder.mkdir()
    for name in [*CLIENT, *([WATCHDOG] if built else [])]:
        (folder / name).write_text("#!/bin/sh\n", encoding="utf-8")
        (folder / name).chmod(0o755)
    script = ROOT / "scripts" / "package_ragon.sh"
    subprocess.run(["bash", script, TARGET, folder, tmp_path / "out"], check=True)
    sums = (tmp_path / "out" / f"ragon-{TARGET}.sha256sums").read_text(encoding="utf-8")
    assert (f"{WATCHDOG}-{TARGET}.gz" in sums) == built
    assert (tmp_path / "out" / f"{WATCHDOG}-{TARGET}.gz").exists() == built


def test_the_release_packs_it_after_its_test_on_the_built_program():
    assert f'"$bin/{WATCHDOG}" > "dist/{WATCHDOG}-$target.gz"' in BUILD
    listed = re.search(r'sha256sum ("ragon-\$target.gz"[^>]*)>', BUILD)
    assert listed and f'"{WATCHDOG}-$target.gz"' in listed.group(1)
    tested = BUILD.index('sudo python3 scripts/ci/primary_watchdog_container.py "$bin"')
    assert tested < BUILD.index("- name: Package\n")


@pytest.mark.parametrize("system", ["linux", "darwin", "win32"])
def test_every_build_makes_it(system):
    script = (
        "import importlib, sys; import dreamference.runner.codex_branded_builder as builder\n"
        f"sys.platform = {system!r}; print(importlib.reload(builder).BUILDS_WATCHDOG)"
    )
    done = subprocess.run(
        [sys.executable, "-c", script], cwd=ROOT, check=True, capture_output=True, text=True
    )
    assert done.stdout.strip() == "True"


@pytest.mark.parametrize("system", ['target_os = "linux"', 'target_os = "macos"', "windows"])
def test_the_launcher_makes_it_a_member_of_that_systems_build(system):
    manifest = tomllib.loads((ROOT / "ragon-rs" / "Cargo.toml").read_text(encoding="utf-8"))
    (rule,) = (
        rule for rule, part in manifest["target"].items() if WATCHDOG in part["dependencies"]
    )
    assert system in rule


def test_a_windows_release_cannot_lack_it_and_its_installer_brings_it():
    script = "import runpy; print(runpy.run_path('.github/scripts/package_ragon.py')['WINDOWS_REQUIRED'])"
    done = subprocess.run(
        [sys.executable, "-c", script], cwd=ROOT, check=True, capture_output=True, text=True
    )
    assert WATCHDOG in done.stdout
    text = (ROOT / "install.ps1").read_text(encoding="utf-8")
    assert f'"{WATCHDOG}"' in re.search(r"^    \$Optional = @\((.*)\)$", text, re.M).group(1)
    assert not re.search(rf"{WATCHDOG}\S* (install|setup)", text)


def test_a_windows_build_runs_the_packed_one_against_the_service_manager():
    text = (ROOT / ".github" / "workflows" / "windows.yml").read_text(encoding="utf-8")
    tested = text.index("primary_watchdog_windows.ps1 $watchdog")
    assert text.index("python .github/scripts/package_ragon.py dist") < tested
    assert text.index("- name: install.ps1 under Windows PowerShell 5.1") < tested


def test_an_update_brings_it_on_every_system():
    text = (ROOT / "ragon-rs" / "src" / "update.rs").read_text(encoding="utf-8")
    linux_only = text[: text.index('os == "linux"')].rsplit("match name {", 1)[1]
    assert "MONITOR_COMMAND" in linux_only and "WATCHDOG_COMMAND" not in linux_only


def test_a_mac_release_signs_and_notarises_it():
    clients = (ROOT / ".github" / "workflows" / "build-clients.yml").read_text(encoding="utf-8")
    signed = (ROOT / "scripts" / "macos" / "sign_binaries.sh").read_text(encoding="utf-8")
    for text in (clients, signed):
        listed = re.search(r"for name in (ragon codex-code-mode-host ragon-search [^;]*);", text)
        assert listed and WATCHDOG in listed.group(1).split()


def test_a_mac_build_runs_it_against_launchd_after_signing_and_before_packing():
    clients = (ROOT / ".github" / "workflows" / "build-clients.yml").read_text(encoding="utf-8")
    tested = clients.index('sudo python3 scripts/ci/primary_watchdog_mac.py "$RAGON_BIN"')
    assert clients.index("scripts/macos/sign_binaries.sh") < tested
    assert tested < clients.index("- name: Package\n")


def test_the_installer_brings_it_and_neither_links_nor_starts_it():
    text = (ROOT / "install.sh").read_text(encoding="utf-8")
    everywhere = re.search(r'^OPTIONAL="([^"]*)"$', text, re.M)
    assert everywhere and WATCHDOG in everywhere.group(1).split()
    unlinked = re.search(r'case "\$name" in ([a-z0-9|-]+)\) ;; \*\) link', text)
    assert unlinked and WATCHDOG in unlinked.group(1).split("|")
    assert not re.search(rf"{WATCHDOG}\S* (install|setup)", text)


def test_a_fleet_update_brings_it():
    assert WATCHDOG in OPTIONAL_BINARIES
    assert WATCHDOG in SIBLING_BINARIES


def test_the_reclaimer_compares_the_link_count_without_a_conversion():
    """st_nlink differs in type per platform: converting it fails clippy where it is already u64."""
    code = (ROOT / "ragon-rs" / "watchdog" / "src" / "reclaim.rs").read_text(encoding="utf-8")
    assert "stat.st_nlink == 1" in code
    assert "from(stat.st_nlink)" not in code


def test_the_windows_drill_expects_the_program_kept_beside_another_programs_service():
    """The uninstall leaves the program while another program holds the service's name (#4353)."""
    script = (ROOT / "scripts/ci/primary_watchdog_windows.ps1").read_text(encoding="utf-8")
    refusal = script.index('.Said.Contains("runs another program")')
    then = script[refusal : script.index("Remove-NodeWatchdog", refusal)]
    assert 'Assert (Test-Path "$Installed\\$Own.exe")' in then
    # A program put back by the drill would hide one that the uninstall took away.
    assert "Copy-Item" not in then
    # Without another program there, the uninstall takes the program too.
    plain = script[: script.index("function Reset-Watchdog")]
    assert '-not (Test-Path "$Installed\\*.exe")) "no service and no program"' in plain
