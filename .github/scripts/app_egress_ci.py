"""The packaged Linux app's egress audit for the release build (b-desktop-11).

    xvfb-run -a python .github/scripts/app_egress_ci.py <clean|fetch> <app-binary> <ragon-binary>

Runs `ragon-admin audit egress --app` (EgressAudit.run) on the packaged app under strace, against
the stand-in model server. `clean` expects the audit to pass: zero non-loopback connects.
`fetch` is the negative control: the app is started through a wrapper that first reaches for an
external address (a documentation address, never routed), and the audit must FAIL with exit 1.
A control that passes, or a trace that fails (exit 2), is an error here: it would prove nothing.
Exit 0 means the mode got the result it expects.
"""

from __future__ import annotations

import os
import stat
import subprocess
import sys
import tempfile
from collections.abc import Callable
from pathlib import Path

EXPECTED = {"clean": 0, "fetch": 1}
EXTERNAL_URL = "http://192.0.2.1/"
STUB = Path(__file__).with_name("stub_model_server.py")
PORT = "8799"


def wrapper_text(app_bin: str) -> str:
    """A launcher that fetches an external URL, then becomes the app (strace -f follows both)."""
    return (
        "#!/bin/sh\n"
        f"curl -s -m 3 -o /dev/null {EXTERNAL_URL} || true\n"
        f'exec "{app_bin}" "$@"\n'
    )


def default_run(app_bin: str, ragon_bin: str) -> int:
    from dreamference.audit.egress_audit import EgressAudit

    return EgressAudit.run(
        app=True, app_bin=app_bin, ragon_bin=ragon_bin, vllm_host=f"http://127.0.0.1:{PORT}"
    )


def main(argv: list[str], run: Callable[[str, str], int] = default_run) -> int:
    if len(argv) != 3 or argv[0] not in EXPECTED:
        print(__doc__)
        return 2
    mode, app_bin, ragon_bin = argv
    target = app_bin
    with tempfile.TemporaryDirectory(prefix="app-egress-ci-") as folder:
        if mode == "fetch":
            target = str(Path(folder, "ragon-app-fetching"))
            Path(target).write_text(wrapper_text(app_bin), encoding="utf-8")
            os.chmod(target, os.stat(target).st_mode | stat.S_IXUSR)
        code = run(target, ragon_bin)
    if code != EXPECTED[mode]:
        print(f"app egress audit ({mode}): exit {code}, expected {EXPECTED[mode]}")
        return 1
    print(f"app egress audit ({mode}): exit {code}, as expected")
    return 0


if __name__ == "__main__":
    server = subprocess.Popen([sys.executable, str(STUB), PORT])
    try:
        sys.exit(main(sys.argv[1:]))
    finally:
        server.terminate()
