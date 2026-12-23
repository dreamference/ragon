"""install.sh's engine-tarball link check must not be a `tar | grep -q` pipeline."""

import io
import os
import subprocess
import tarfile
from pathlib import Path

INSTALL = Path(__file__).resolve().parents[1] / "install.sh"


def test_link_check_reads_a_listing_file_not_a_pipe():
    text = INSTALL.read_text(encoding="utf-8")
    assert not any("tar -tv" in line and "| grep" in line for line in text.splitlines())
    assert "grep -Eq '^[lh]' \"$WORK/engine.verbose.list\"" in text


def test_the_file_form_finds_a_link_in_a_big_tarball(tmp_path):
    tgz = tmp_path / "engine.tgz"
    with tarfile.open(tgz, "w:gz") as t:
        link = tarfile.TarInfo("e/link")
        link.type = tarfile.SYMTYPE
        link.linkname = "/etc/passwd"
        t.addfile(link)
        for i in range(20000):
            info = tarfile.TarInfo(f"e/{'x' * 60}-{i}")
            info.size = 1
            t.addfile(info, io.BytesIO(b"x"))
    # Git-for-Windows tar reads the "C:" of a drive path as a remote host. The product script only
    # sees a mktemp path, so only this invocation needs --force-local there.
    local = "--force-local " if os.name == "nt" else ""
    script = f'set -euo pipefail; tar {local}-tvzf "$1" > "$2"; grep -Eq "^[lh]" "$2" && echo found'
    out = subprocess.run(
        ["bash", "-c", script, "x", str(tgz), str(tmp_path / "l")],
        capture_output=True,
        text=True,
        check=True,
    )
    assert out.stdout.strip() == "found"
