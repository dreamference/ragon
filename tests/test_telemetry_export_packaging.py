"""`ragon-telemetry-export` (specs/DREAMFERENCE_OBSERVABILITY.md O6, tracker #185) is in the Mac and Windows clients.

The node's supervisor, which starts it, runs on those two only.
"""

import re
from pathlib import Path

import pytest

from dreamference.runner import codex_branded_builder as cbb

ROOT = Path(__file__).resolve().parent.parent
PROGRAM = "ragon-telemetry-export"


@pytest.mark.parametrize("built", [True, False])
def test_the_client_build_makes_it_beside_ragon(monkeypatch, built):
    for name in (
        "SIGNAL",
        "DELEGATE",
        "MONITOR",
        "AUTOMATIONS_RUNNER",
        "AUTOMATIONS_CLI",
        "RESCUE",
        "WATCHDOG",
        "NAME",
    ):
        monkeypatch.setattr(cbb, f"BUILDS_{name}", False)
    monkeypatch.setattr(cbb, "IS_WINDOWS", False)
    monkeypatch.setattr(cbb, "BUILDS_EXPORT", built)
    command, names = [], []
    cbb.CodexBrandedBuilder._add_extra_binaries(command, names, {})
    assert command == (["-p", PROGRAM, "--bin", PROGRAM] if built else [])
    assert names == ([(PROGRAM, PROGRAM)] if built else [])


@pytest.mark.parametrize(
    "path",
    [
        "scripts/package_ragon.sh",
        ".github/scripts/package_ragon.py",
        "scripts/macos/sign_binaries.sh",
        ".github/workflows/build-clients.yml",
        "install.ps1",
    ],
)
def test_every_step_from_the_build_to_the_installation_names_it(path):
    # Beside the update rollback's program or in the list of what is packed when it was built.
    assert re.search(rf"\b{PROGRAM}\b", (ROOT / path).read_text(encoding="utf-8"))


def test_a_mac_installs_it_beside_ragon_and_not_on_the_path():
    sh = (ROOT / "install.sh").read_text()
    line = rf'^\[ "\$\(uname -s\)" = Darwin \] && OPTIONAL="\$OPTIONAL {PROGRAM}"$'
    assert re.search(line, sh, re.M)
    unlinked = re.search(r'case "\$name" in ([a-z|-]+)\) ;; \*\) link', sh).group(1)
    assert PROGRAM in unlinked.split("|")
