"""Voice dictation against the real speech sidecar of a node (release check, SC11).

`tests/speech_conformance.py --sidecar <origin>` posts the recorded clips (`check.wav`, `check.webm`
and the error cases) to a running speech service and checks every answer. Nothing in CI starts
Whisper, so this test runs only where a node names its sidecar:

* `RAGON_VOICE_SIDECAR_ORIGIN=http://127.0.0.1:<port>` runs the live cases against that sidecar.
* `RAGON_RELEASE_CHECK_LIVE=1` (set by the box release check) turns an unset origin into a
  failure, so the check cannot pass by skipping.

Without either, only the harness itself is exercised (a closed port must fail the run).
"""

import os
import subprocess
import sys
from pathlib import Path

import pytest

TESTS = Path(__file__).resolve().parent
ORIGIN = os.environ.get("RAGON_VOICE_SIDECAR_ORIGIN", "")
LIVE = os.environ.get("RAGON_RELEASE_CHECK_LIVE") == "1"


def conformance(origin):
    return subprocess.run(
        [sys.executable, str(TESTS / "speech_conformance.py"), "--sidecar", origin],
        capture_output=True,
        text=True,
        timeout=900,
        cwd=TESTS,
        check=False,
    )


def test_the_conformance_run_fails_against_a_closed_port():
    done = conformance("http://127.0.0.1:9")
    assert done.returncode != 0
    assert "PASS" not in done.stdout


def test_the_real_speech_sidecar_transcribes_the_recorded_clips():
    if not ORIGIN:
        if LIVE:
            pytest.fail("RAGON_RELEASE_CHECK_LIVE=1 but RAGON_VOICE_SIDECAR_ORIGIN is not set")
        pytest.skip("no speech sidecar named (RAGON_VOICE_SIDECAR_ORIGIN)")
    done = conformance(ORIGIN)
    assert done.returncode == 0, (done.stdout[-800:], done.stderr[-800:])
    assert "PASS live sidecar" in done.stdout
