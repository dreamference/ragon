"""install.ps1's check of the release signature, run as it is by each PowerShell of the computer."""

import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

CHECKS = Path(__file__).resolve().parent / "windows" / "test-signature.tests.ps1"
LIMIT_S = 120


@pytest.mark.skipif(sys.platform != "win32", reason="the check runs the ssh-keygen of Windows")
@pytest.mark.parametrize("name", ["powershell", "pwsh"])
@pytest.mark.xfail(
    strict=True,
    raises=AssertionError,
    reason="bug #5370: the signature check of a list over 8192 bytes never ends",
)
def test_a_signed_list_of_any_length_is_checked(tmp_path, name):
    shell = shutil.which(name)
    if not shell:
        pytest.skip(f"{name} is not on this computer")
    log = tmp_path / "checks.log"
    command = [shell, "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(CHECKS)]
    folder = str(tmp_path)
    environment = os.environ | {"TEMP": folder, "TMP": folder, "TMPDIR": folder}
    # Each PowerShell finds its own modules; those of 7 do not load in 5.1.
    environment.pop("PSMODULEPATH", None)
    with log.open("wb") as out:
        process = subprocess.Popen(command, stdout=out, stderr=out, env=environment)
        try:
            code = process.wait(LIMIT_S)
        except subprocess.TimeoutExpired:
            code = f"no end after {LIMIT_S} s"
            # The ssh-keygen that hangs is a child of this process.
            subprocess.run(["taskkill", "/PID", str(process.pid), "/T", "/F"], check=False)
            process.wait()
    said = log.read_text(encoding="utf-8", errors="replace")
    assert code == 0, f"{code}\n{said}"
    assert "ok   the long list passes" in said
