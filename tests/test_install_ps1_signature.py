"""install.ps1's check of the release signature, run as it is by each PowerShell of the computer."""

import os
import re
import shutil
import signal
import subprocess
import sys
from pathlib import Path

import pytest

from tests.test_release_install import (
    KEYS,
    PUBLIC_REFUSALS,
    _public_release,
    binaries,
    sign,
)
from tests.test_release_install import (
    release_keys as release_keys,
)
from tests.test_release_install import (
    release_server as release_server,
)

CHECKS = Path(__file__).resolve().parent / "windows" / "test-signature.tests.ps1"
LIMIT_S = 120


# Not in the test itself: on Windows conftest.py skips a test whose own source names a POSIX call.
def _stop_tree(process):
    """Ends the shell and the ssh-keygen that hangs under it."""
    if sys.platform == "win32":
        subprocess.run(["taskkill", "/PID", str(process.pid), "/T", "/F"], check=False, timeout=5)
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


def _stage_keygen(tool_dir):
    keygen = tool_dir / "ssh-keygen.exe"
    shutil.copyfile(shutil.which("ssh-keygen"), keygen)
    keygen.chmod(0o755)
    cmd = tool_dir / "cmd.exe"
    cmd.write_text('#!/bin/sh\nexec /bin/sh -c "$RAGON_VERIFY"\n', encoding="utf-8")
    cmd.chmod(0o755)


@pytest.mark.parametrize("fault", [None, *PUBLIC_REFUSALS])
def test_powershell_names_only_a_verified_public_release(tmp_path, release_server, fault):
    shell = shutil.which("pwsh") or shutil.which("powershell")
    if not shell:
        pytest.skip("PowerShell is required")
    target = "x86_64-pc-windows-msvc"
    assets = sign(binaries(target=target) | {"dreamference-9.9.9-py3-none-any.whl": b"wheel"})
    api, public = _public_release(release_server, assets, fault)
    installer = tmp_path / "install.ps1"
    text = (CHECKS.parents[1].parent / "install.ps1").read_text(encoding="utf-8-sig")
    public_key = KEYS["release"].with_suffix(".pub").read_text(encoding="utf-8").strip()
    text = re.sub(r"ssh-ed25519 [A-Za-z0-9+/=]+ ragon-release-[0-9-]+", public_key, text)
    text = text.replace("https://api.github.com", api.url).replace("https://github.com", public.url)
    if sys.platform != "win32":
        text = text.replace("$Build = [Environment]::OSVersion.Version.Build", "$Build = 22631")
        text = text.replace("[Environment]::SystemDirectory", "$env:SystemRoot")
    # End at the release announcement, before the Windows registry or installation is touched.
    marker = '    Say "Installing Ragon $Tag for $Target (preview)"'
    assert marker in text
    installer.write_text(text.replace(marker, marker + "\n    return", 1), encoding="utf-8")
    tool_dir = tmp_path / "tools"
    tool_dir.mkdir()
    if sys.platform != "win32":
        _stage_keygen(tool_dir)
    install_dir = tmp_path / "bin"
    install_dir.mkdir()
    original = install_dir / "ragon.exe"
    original.write_bytes(b"old release")
    env = os.environ | {
        "RAGON_INSTALL_DIR": str(install_dir),
        "RAGON_RELEASE_REPO": "dreamference/ragon",
        "RAGON_RELEASE_API": "",
        "GH_TOKEN": "",
        "GITHUB_TOKEN": "",
        "PROCESSOR_ARCHITECTURE": "AMD64",
        "SystemRoot": os.environ.get("SYSTEMROOT", str(tool_dir)),
        "PATH": f"{tool_dir}{os.pathsep}{os.environ['PATH']}",
    }
    # Windows gives a child PROCESSOR_ARCHITECTURE empty when it gets this variable empty.
    env.pop("PROCESSOR_ARCHITEW6432", None)
    result = subprocess.run(
        [shell, "-NoProfile", "-File", str(installer), "-NoApp"],
        env=env,
        text=True,
        capture_output=True,
        timeout=60,
        check=False,
    )
    assert original.read_bytes() == b"old release"
    assert list(install_dir.iterdir()) == [original]
    printed = result.stdout + result.stderr
    if fault:
        assert result.returncode != 0 and "retry" in printed.lower(), printed
    else:
        assert result.returncode == 0 and "Installing Ragon v9.9.9" in printed, printed
        assert api.requests == []
    assert public.requests[0][0] == "/dreamference/ragon/releases/latest"
    assert not any("/releases/tag/" in path for path, _ in public.requests)
