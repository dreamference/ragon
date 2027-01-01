"""install.ps1's check of the release signature, run as it is by each PowerShell of the computer."""

import os
import shutil
import signal
import subprocess
import sys
from pathlib import Path

import pytest

CHECKS = Path(__file__).resolve().parent / "windows" / "test-signature.tests.ps1"
LIMIT_S = 120


# Not in the test itself: on Windows conftest.py skips a test whose own source names a POSIX call.
def _stop_tree(process):
    """Ends the shell and the ssh-keygen that hangs under it."""
    if sys.platform == "win32":
        subprocess.run(
            ["taskkill", "/PID", str(process.pid), "/T", "/F"], check=False, timeout=5
        )
    else:
        os.killpg(process.pid, signal.SIGKILL)
    process.wait(timeout=5)


@pytest.mark.skipif(
    sys.platform == "darwin", reason="it runs on Windows, and on Linux with stand-ins"
)
@pytest.mark.parametrize("name", ["powershell", "pwsh"])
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
        process = subprocess.Popen(
            command, stdout=out, stderr=out, env=environment, start_new_session=True
        )
        try:
            code = process.wait(LIMIT_S)
        except subprocess.TimeoutExpired:
            code = f"no end after {LIMIT_S} s"
            _stop_tree(process)
    said = log.read_text(encoding="utf-8", errors="replace")
    assert code == 0, f"{code}\n{said}"
    assert "ok   the long list passes" in said
    assert "ok   an older release with a long list is refused, not waited for" in said
