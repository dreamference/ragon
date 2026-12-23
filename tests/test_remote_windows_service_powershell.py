"""The public page's generated Windows scripts, read by the real PowerShell parser (tracker #12).

The golden files pin every byte but were made from the same output, so a script PowerShell cannot
read passed. Parsing runs nothing; tests/test_remote_windows_service.py runs the scripts. With
`RAGON_REQUIRE_PWSH=1` (set in Linux CI) a missing `pwsh` fails the test.
"""

import os
import shutil
import subprocess

import pytest

from dreamference.node.node_settings import NodeSettings
from dreamference.remote.remote_windows_service import RemoteWindowsService as Service

PWSH = shutil.which("pwsh")

# Exit 1 with one line per parse error; the script's path is the only argument.
PARSE = (
    "$errors = $null; "
    "$null = [System.Management.Automation.Language.Parser]::ParseInput("
    "[Console]::In.ReadToEnd(), [ref]$null, [ref]$errors); "
    '$errors | ForEach-Object { "line $($_.Extent.StartLineNumber): $($_.Message)" }; '
    "if ($errors) { exit 1 }"
)

pytestmark = pytest.mark.skipif(
    not PWSH and not os.environ.get("RAGON_REQUIRE_PWSH"),
    reason="pwsh is not installed (CI sets RAGON_REQUIRE_PWSH=1)",
)


def _parse(script: str) -> subprocess.CompletedProcess[str]:
    assert PWSH, "RAGON_REQUIRE_PWSH is set but pwsh is not on PATH"
    return subprocess.run(
        [PWSH, "-NoProfile", "-NonInteractive", "-Command", PARSE],
        input=script,
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )


@pytest.mark.parametrize("which", ["install", "uninstall", "purge"])
def test_powershell_parses_the_script(which, monkeypatch):
    monkeypatch.setattr(NodeSettings, "public_web", classmethod(lambda cls: True))
    script = {
        "install": lambda: Service.install_script("relay.example.org", "tunnel"),
        "uninstall": Service.uninstall_script,
        "purge": lambda: Service.uninstall_script(purge_key=True),
    }[which]()
    result = _parse(script)
    assert result.returncode == 0, result.stdout + result.stderr


def test_powershell_rejects_a_broken_script_so_the_check_can_fail():
    result = _parse(Service.uninstall_script().replace("}", "", 1))
    assert result.returncode == 1, result.stdout + result.stderr
    assert "line " in result.stdout, result.stdout + result.stderr
