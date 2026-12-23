"""The primary's watchdog (specs/DREAMFERENCE_PRIMARY_WATCHDOG.md, tracker #200) is in every Linux client.

It is brought and nothing more: its own `install`, run as root with the switch on, starts its service.
"""

import re
import subprocess
import sys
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


def test_the_installer_brings_it_on_linux_and_neither_links_nor_starts_it():
    text = (ROOT / "install.sh").read_text(encoding="utf-8")
    linux = re.search(r'^\[ "\$\(uname -s\)" = Linux \] && OPTIONAL="([^"]*)"$', text, re.M)
    assert linux and WATCHDOG in linux.group(1).split()
    unlinked = re.search(r'case "\$name" in ([a-z|-]+)\) ;; \*\) link', text)
    assert unlinked and WATCHDOG in unlinked.group(1).split("|")
    assert not re.search(rf"{WATCHDOG}\S* (install|setup)", text)


def test_a_fleet_update_brings_it():
    assert WATCHDOG in OPTIONAL_BINARIES
    assert WATCHDOG in SIBLING_BINARIES
