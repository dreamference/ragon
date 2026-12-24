"""The scripts that set up a Mac add their key under the lock that Ragon's own changes take."""

import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

import pytest

from dreamference.node.node_serve import NodeServe

ROOT = Path(__file__).resolve().parents[1]
KEY = "ssh-ed25519 AAAAcoordinator coordinator"
# What stands in for the Mac's own commands: nothing outside the test's home is changed.
STANDS_IN = {
    "uname": "echo Darwin",
    "curl": f"echo '{KEY}'",
    "pmset": "echo",
    "sudo": "true",
    "dseditgroup": "true",
    "xcode-select": "true",
    "netbird": "true",
    "scutil": "true",
}
SCRIPTS = {
    "website/join": [],
    "scripts/setup_macos_runner.sh": ["--ssh-pubkey", KEY],
}

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="bash scripts for a Mac")


def _start(script: str, folder: Path, *, flock: bool, busy: str = "") -> subprocess.Popen:
    """Runs what the script does for ssh: its step for the key, after the settings it begins with."""
    text = (ROOT / script).read_text(encoding="utf-8")
    if script == "website/join":
        parts = [r"\A.*?^say\(\).*?\n", r"^say \"Remote Login.*?(?=^say \"Never sleep)"]
    else:
        parts = [r"\A.*?^step\(\).*?\n", r"^step \"Remote Login.*?(?=^# 4\.)"]
    text = "".join(re.search(part, text, re.S | re.M).group() for part in parts)
    folder.mkdir()
    for name, does in STANDS_IN.items():
        (folder / name).write_text(f"#!/bin/sh\n{does}\n", encoding="utf-8")
        (folder / name).chmod(0o755)
    needed = ["bash", "sh", "grep", "mkdir", "chmod", "perl", "id", "dirname", "cat"]
    for name in [*needed, "flock"] if flock else needed:
        (folder / name).symlink_to(shutil.which(name))
    if busy:  # the command that takes the lock gives up at once
        (folder / busy).unlink(missing_ok=True)
        (folder / busy).write_text("#!/bin/sh\nexit 1\n", encoding="utf-8")
        (folder / busy).chmod(0o755)
    return subprocess.Popen(
        ["bash", "-c", text, script, *SCRIPTS[script]],
        env={"HOME": os.environ["HOME"], "PATH": str(folder)},
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )


@pytest.mark.parametrize("flock", [True, False], ids=["flock", "perl"])
@pytest.mark.parametrize("script", SCRIPTS)
def test_the_key_waits_for_a_change_that_goes_on(script, flock, tmp_path):
    """#1443: a pairing that had read the file replaced it, and the key just added was gone."""
    if flock and not shutil.which("flock"):
        pytest.skip("this machine has no flock command")
    keys = NodeServe.authorized_keys()
    keys.parent.mkdir(parents=True, exist_ok=True)
    keys.write_text("ssh-ed25519 AAAAown own\n", encoding="utf-8")
    with NodeServe.keys_lock():
        read = keys.read_text(encoding="utf-8")
        script_runs = _start(script, tmp_path / "bin", flock=flock)
        time.sleep(1)
        keys.write_text(read + "ssh-ed25519 AAAApaired ragon-node\n", encoding="utf-8")
    said, _ = script_runs.communicate(timeout=20)
    assert script_runs.returncode == 0, said
    # Without a file of its own (curl ... | bash) the script has no BASH_SOURCE. An older bash only says
    # so and goes on; bash 5.3 ends there.
    assert "unbound variable" not in said
    assert KEY in keys.read_text(encoding="utf-8").splitlines(), said
    assert "ssh-ed25519 AAAApaired ragon-node" in keys.read_text(encoding="utf-8")


@pytest.mark.parametrize("flock", [True, False], ids=["flock", "perl"])
@pytest.mark.parametrize("script", SCRIPTS)
def test_the_key_is_not_added_without_the_lock(script, flock, tmp_path):
    """#1443: whoever has the lock would replace the file, and the key would be gone unnoticed."""
    keys = NodeServe.authorized_keys()
    keys.parent.mkdir(parents=True, exist_ok=True)
    keys.write_text("ssh-ed25519 AAAAown own\n", encoding="utf-8")
    folder = tmp_path / "bin"
    script_runs = _start(script, folder, flock=False, busy="flock" if flock else "perl")
    said, _ = script_runs.communicate(timeout=20)
    assert script_runs.returncode != 0, said
    assert KEY not in keys.read_text(encoding="utf-8"), said
