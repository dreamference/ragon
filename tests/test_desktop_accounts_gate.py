"""Regression tests for the disposable Desktop accounts gate."""

import os
import subprocess
import sys
from pathlib import Path
from typing import Final

import pytest

ROOT: Final = Path(__file__).resolve().parents[1]
GATE_PROBE: Final = """
import asyncio
import json
import runpy
import socket
import sys
from types import SimpleNamespace

from dreamference.config.port_taken_error import PortTakenError

serve = runpy.run_path(sys.argv[1])["serve"]
fixture = serve.__globals__
stolen = None

class Probe(socket.socket):
    def __exit__(self, *exc):
        global stolen
        if stolen is None:
            # Keep the first port occupied after the probe closes, without a scheduling race.
            stolen = self.dup()
            stolen.listen()
        super().__exit__(*exc)

done = asyncio.Event()
done.set()
fixture["socket"] = SimpleNamespace(socket=Probe, gethostname=socket.gethostname)
fixture["asyncio"] = SimpleNamespace(Event=lambda: done)
try:
    asyncio.run(serve(9))
except PortTakenError as error:
    if stolen is not None and error.port == stolen.getsockname()[1]:
        sys.exit(73)
    raise

assert stolen is not None
node_info = json.loads((fixture["GATE_DIR"] / fixture["NODE_FILE"]).read_text())
issuer = node_info["issuer"]
assert issuer != f"https://{fixture['HOST']}:{stolen.getsockname()[1]}"
print(f"ISSUER {issuer}")
"""


class GateProbePortTakenError(AssertionError):
    """The real gate failed to bind the port held by the regression fixture."""


@pytest.mark.xfail(strict=True, raises=GateProbePortTakenError, reason="bug #7217: probe port taken")
def test_accounts_gate_retries_a_taken_probe_port(tmp_path: Path) -> None:
    gate = ROOT / "desktop/electron/e2e/real-accounts-gate.py"
    result = subprocess.run(
        [sys.executable, "-c", GATE_PROBE, str(gate)],
        cwd=tmp_path,
        env={
            **os.environ,
            "HOME": str(tmp_path),
            "PYTHONPATH": str(ROOT),
            "DREAMFERENCE_ACCOUNTS_ENABLED": "1",
        },
        capture_output=True,
        text=True,
        timeout=30,
    )
    if result.returncode == 73:
        raise GateProbePortTakenError("serve() failed with PortTakenError on the first candidate port")
    assert result.returncode == 0, result.stderr[-4000:]
    lines = result.stdout.splitlines()
    gate_url = next(line.removeprefix("GATE ") for line in lines if line.startswith("GATE "))
    assert f"ISSUER {gate_url}" in lines
