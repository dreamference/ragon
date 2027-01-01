"""The Linux run harness tries the app's own Chromium sandbox."""

import os
import subprocess
import sys
from pathlib import Path

import pytest

COMMON = Path(__file__).resolve().parents[1] / "runs" / "common.bash"


@pytest.mark.skipif(sys.platform != "linux", reason="Linux Chromium sandbox")
@pytest.mark.xfail(strict=True, reason="bug #5417: the app's permission is never tested")
@pytest.mark.parametrize(
    ("diagnostic", "expected"),
    [
        ("", 0),
        ("zygote_host_impl_linux.cc:128] No usable sandbox!", 1),
        ("Error: missing runtime library", 0),
    ],
)
def test_chromium_sandbox_is_decided_by_the_app(
    tmp_path: Path, diagnostic: str, expected: int
) -> None:
    bindir = tmp_path / "bin"
    bindir.mkdir()
    probe = tmp_path / "probe"
    restriction = tmp_path / "restricted"
    restriction.write_text("1\n", encoding="utf-8")
    app = tmp_path / "Ragon"
    standins = {
        bindir / "id": 'echo 1000',
        bindir / "xvfb-run": 'shift; exec "$@"',
        app: """[ "$#" = 1 ] && [ "$1" = --version ] || exit 99
printf '%s\n' "$HOME" > "$PROBE"
[ -z "$DIAGNOSTIC" ] || { printf '%s\n' "$DIAGNOSTIC" >&2; exit 1; }
""",
    }
    for path, body in standins.items():
        path.write_text(f"#!/bin/sh\n{body}\n", encoding="utf-8")
        path.chmod(0o700)

    done = subprocess.run(
        ["bash", "-c", 'source "$1"; linux_sandbox_works "$2"', "probe", str(COMMON), str(app)],
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
        env={
            **os.environ,
            "PATH": f"{bindir}:{os.environ['PATH']}",
            "RUN_APPARMOR_RESTRICT": str(restriction),
            "TMPDIR": str(tmp_path),
            "PROBE": str(probe),
            "DIAGNOSTIC": diagnostic,
        },
    )
    assert probe.is_file(), done.stdout + done.stderr
    assert Path(probe.read_text(encoding="utf-8").strip()).is_relative_to(tmp_path)
    assert done.returncode == expected, done.stdout + done.stderr
