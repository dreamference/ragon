"""Every reader of `[features] node_pairing_v2` gives one answer for one file (tracker #385).

ragon-rs/web/tests/fixtures/node-pairing-switch.json is the table of files (there, as the build's export
holds no other folder of tests). Here Ragon's own reader and both readers of install.sh take it; the Windows
installer does in tests/windows/install-node.tests.ps1, and the reader of the launcher and the web server in
ragon-rs/web/tests/primary_only.rs. What cannot be read or parsed may hold the opt-out, so it is off.
"""

import json
import os
import re
import shutil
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


def read_by_install_sh(home: Path, tmp_path: Path, *, tomllib: bool) -> bool:
    """`mac_pairing_enabled` with a python3 that has tomllib, or with one as old as Apple's."""
    tools = tmp_path / "bin"
    tools.mkdir()
    hidden = "" if tomllib else "import sys; sys.modules['tomllib'] = None\n"
    fake = tools / "python3"
    fake.write_text(
        f"#!{sys.executable}\nimport os, sys\n"
        "code = sys.stdin.read()\n"
        "sys.argv = sys.argv[2:]\n"  # python3 -I - FILE
        f"exec({hidden!r} + code, {{'__name__': '__main__'}})\n",
        encoding="utf-8",
    )
    fake.chmod(0o755)
    done = subprocess.run(
        ["bash", "-c", installer_function() + "mac_pairing_enabled"],
        env={"HOME": str(home), "PATH": f"{tools}:/usr/bin:/bin"},
        capture_output=True,
        text=True,
        timeout=60,
    )
    assert done.returncode in (0, 1), done.stderr
    return done.returncode == 0


READERS = {
    "ragon": read_by_ragon,
    "install.sh": lambda home, tmp: read_by_install_sh(home, tmp, tomllib=True),
    "install.sh without tomllib": lambda home, tmp: read_by_install_sh(home, tmp, tomllib=False),
}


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


def test_no_file_is_on_where_there_is_no_python(tmp_path):
    """A clean Mac without the command line tools has no python3 that runs."""
    (tmp_path / "bin").mkdir()
    for tool in ("bash", "dirname"):
        (tmp_path / "bin" / tool).symlink_to(shutil.which(tool))
    done = subprocess.run(
        ["bash", "-c", installer_function() + "mac_pairing_enabled"],
        env={"HOME": str(tmp_path / "home"), "PATH": str(tmp_path / "bin")},
        capture_output=True,
        timeout=60,
    )
    assert done.returncode == 0, done.stderr


def test_the_run_script_of_5933_names_a_test_that_exists():
    script = (ROOT / "runs" / "5933.sh").read_text(encoding="utf-8")
    named = re.findall(r"(tests/\S+\.py)::(\w+)", script)
    assert named
    for file, test in named:
        assert f"\ndef {test}(" in (ROOT / file).read_text(encoding="utf-8")


def test_the_checks_of_run_4875_hold_for_a_python_without_tomllib(tmp_path):
    """The run is for a Mac; its own expectations are checked here with the reader it is about."""
    script = (ROOT / "runs" / "4875.sh").read_text(encoding="utf-8").replace("\\\n", " ")
    checks = re.findall(r"^check '([^']*)' (on|off) +'([^']*)'", script, re.MULTILINE)
    assert len(checks) == int(re.search(r"checked == (\d+)", script)[1])
    for number, (name, expected, text) in enumerate(checks):
        folder = tmp_path / str(number)
        folder.mkdir()
        place(folder / "home", {"text": text.replace("\\n", "\n")})
        found = read_by_install_sh(folder / "home", folder, tomllib=False)
        assert found is (expected == "on"), name
