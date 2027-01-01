"""A Windows run whose checks pass but whose editor fixture has an open handle."""

import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[1]
PWSH = shutil.which("pwsh")
HEAD = "a" * 40


@pytest.mark.skipif(
    sys.platform != "win32" or not PWSH, reason="requires native Windows PowerShell"
)
@pytest.mark.xfail(
    strict=True, raises=pytest.fail.Exception, reason="bug #6535: missing handle evidence"
)
def test_locked_editor_fixture_reports_handle_lookup(tmp_path: Path) -> None:
    script = tmp_path / "hold-editor.ps1"
    script.write_text(
        """
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '6535' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $editor = New-Item -ItemType Directory -Path (Join-Path $fixture 'editor')
    $held = [IO.File]::Open((Join-Path $editor.FullName 'held.txt'), 'CreateNew', 'ReadWrite', 'None')
    $script:held = $held
    Write-Output 'Editor fixture checks passed'
}
""",
        encoding="utf-8",
    )
    done = subprocess.run(
        [str(PWSH), "-NoProfile", "-NonInteractive", "-File", str(script)],
        cwd=tmp_path,
        env={
            **os.environ,
            "RUN_REPO": str(REPO),
            "RUN_ISSUE": "6535",
            "RUN_PLATFORM": "windows",
            "RUN_HEAD": HEAD,
            "RUN_EVIDENCE": str(tmp_path / "evidence"),
        },
        capture_output=True,
        text=True,
        timeout=45,
        check=False,
    )
    output = done.stdout + done.stderr
    assert "Editor fixture checks passed" in output
    assert "Fixture cleanup failed:" in output
    assert done.returncode == 1, output
    assert done.stdout.splitlines()[-1] == (
        f"RUN-RESULT issue=6535 result=FAIL platform=windows head={HEAD} needs=none"
    ), output
    (fixture,) = tmp_path.glob("fixture-*")
    if f'handle64.exe -nobanner "{fixture}"' not in output:
        pytest.fail("the failed cleanup omitted the handle lookup command")
