"""Every reader of `[features] node_pairing_v2` gives one answer for one file (tracker #385).

ragon-rs/web/tests/fixtures/node-pairing-switch.json is the table of files (there, as the build's export
holds no other folder of tests). Ragon has two readers: the Python one is checked here, the one of the launcher
and the web server in ragon-rs/web/tests/primary_only.rs. The installers for the Mac and Windows have none: they
ask the ragon they installed (`ragon node features`). What cannot be read or parsed may hold the opt-out, so it
is off.
"""

import json
import os
import re
import subprocess
import sys
from pathlib import Path

import pytest

from dreamference.node.node_settings import NODE_PAIRING_V2, NodeSettings

ROOT = Path(__file__).resolve().parents[1]
TABLE = ROOT / "ragon-rs/web/tests/fixtures/node-pairing-switch.json"
CASES = json.loads(TABLE.read_text(encoding="utf-8"))


def installer_function() -> str:
    text = (ROOT / "install.sh").read_text(encoding="utf-8")
    start = text.index("\nmac_pairing_enabled() {")
    return text[start : text.index("\n}\n", start) + 3]


def place(home: Path, case: dict) -> None:
    """Puts the case's file, or what is there instead of one, under this home."""
    folder = home / ".config" / "dreamference"
    config = folder / "config.toml"
    kind = case.get("place", "file")
    home.mkdir()
    if kind == "no folder":
        return
    folder.parent.mkdir()
    if kind == "dangling parent":
        folder.symlink_to(home / "nothing")
        return
    if kind == "file as parent":
        folder.write_text("")
        return
    folder.mkdir()
    if kind == "folder":
        config.mkdir()
    elif kind == "dangling link":
        config.symlink_to(home / "nothing")
    elif kind != "no file":
        text = case.get("text", "[features]\nnode_pairing_v2 = false\n")
        config.write_bytes(text.encode())
    if kind.startswith("unreadable"):
        if os.geteuid() == 0:
            pytest.skip("root reads every file")
        (folder if kind == "unreadable parent" else config).chmod(0)


def read_by_ragon(home: Path, tmp_path: Path) -> bool:
    return NodeSettings._on_unless_refused(
        home / ".config" / "dreamference" / "config.toml", NODE_PAIRING_V2
    )


# Stands in for the launcher's `ragon node features`: Ragon's own reader, on the home it is started in.
FEATURES = f"""if [ "$1 $2" = "node features" ]; then
    exec {sys.executable} -c 'import json, sys
sys.path.insert(0, "{ROOT}")
from dreamference.node.node_settings import NodeSettings
print(json.dumps(NodeSettings.features()))'
fi
"""


def read_by_install_sh(home: Path, tmp_path: Path, launcher: str | None = FEATURES) -> bool:
    """`mac_pairing_enabled` with this launcher installed, and no python3 on the PATH."""
    (tmp_path / "mac/bin").mkdir(parents=True)
    if launcher is not None:
        ragon = tmp_path / "mac/bin/ragon"
        ragon.write_text("#!/bin/bash\n" + launcher, encoding="utf-8")
        ragon.chmod(0o755)
    done = subprocess.run(
        ["/bin/bash", "-c", "set -euo pipefail\n" + installer_function() + "mac_pairing_enabled"],
        env={"HOME": str(home), "PATH": "/nonexistent", "MAC_PREFIX": str(tmp_path / "mac")},
        capture_output=True,
        text=True,
        timeout=60,
    )
    assert done.returncode in (0, 1), done.stderr
    return done.returncode == 0


READERS = {"ragon": read_by_ragon, "install.sh": read_by_install_sh}


@pytest.mark.parametrize("reader", READERS)
@pytest.mark.parametrize("case", CASES, ids=lambda case: case["name"])
def test_every_reader_gives_the_same_answer(tmp_path, case, reader):
    home = tmp_path / "home"
    place(home, case)
    folder = home / ".config" / "dreamference"
    try:
        assert READERS[reader](home, tmp_path) is case["on"]
    finally:
        if folder.is_dir():
            folder.chmod(0o700)


ON = """echo '{"node_pairing_v2": true}'"""


@pytest.mark.parametrize(
    ("launcher", "on"),
    [
        pytest.param(ON, True, id="on"),
        pytest.param("""echo '{"node_pairing_v2": false}'""", False, id="off"),
        pytest.param(f"{ON}; exit 1", False, id="failed"),
        pytest.param("echo 'Usage: ragon node [list [--json]]'; exit 2", False, id="older release"),
        pytest.param("exit 0", False, id="says nothing"),
        pytest.param(None, False, id="not there"),
    ],
)
def test_install_sh_takes_only_a_clear_yes_from_the_ragon_it_installed(tmp_path, launcher, on):
    home = tmp_path / "home"
    place(home, {"text": "[features]\nnode_pairing_v2 = true\n"})
    assert read_by_install_sh(home, tmp_path, launcher) is on


def test_the_run_script_of_5933_names_a_test_that_exists():
    script = (ROOT / "runs" / "5933.sh").read_text(encoding="utf-8")
    named = re.findall(r"(tests/\S+\.py)::(\w+)", script)
    assert named
    for file, test in named:
        assert f"\ndef {test}(" in (ROOT / file).read_text(encoding="utf-8")
