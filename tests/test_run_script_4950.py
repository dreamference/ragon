"""runs/4950.sh: a run in a real IDE has its result from what the plug-in sent, and from nothing else."""

import subprocess
import sys
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "runs" / "4950.sh"
pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="the stand-ins are shell scripts")


def test_a_run_in_an_ide_has_a_result_only_from_what_the_plug_in_sent(tmp_path):
    fixture = tmp_path / "fixture"

    def result() -> tuple[int, str]:
        ask = ["bash", SCRIPT, "ide", fixture]
        done = subprocess.run(ask, capture_output=True, text=True, check=False, timeout=60)
        return done.returncode, (done.stdout.splitlines() or [""])[-1]

    failed, passed = (f"RUN-RESULT issue=4950 result={word} " for word in ("FAIL", "PASS"))
    for sent in (
        None,  # the first call prepares, and nothing has run
        "",
        '{"id":7,"result":{"decision":"decline"}}\n',
        '{"id":7,"result":{"decision":"accept"}}\n' * 2,
    ):
        if sent is not None:
            (fixture / "sent").write_text(sent)
        code, last = result()
        assert code == 1 and last.startswith(failed) and last.endswith("part=ide"), sent
    accepted = '{"id":"x","method":"initialized"}\n{"id":7,"result":{"decision":"accept"}}\n'
    (fixture / "sent").write_text(accepted)
    code, last = result()
    assert code == 0 and last.startswith(passed) and last.endswith("part=ide")


def test_invalid_ide_setup_emits_a_failed_receipt():
    done = subprocess.run(
        ["bash", SCRIPT, "ide"], capture_output=True, text=True, check=False, timeout=60
    )
    assert done.returncode == 1
    assert done.stdout.splitlines()[-1].startswith("RUN-RESULT issue=4950 result=FAIL ")


def test_the_ide_receipt_can_require_a_decline(tmp_path):
    fixture = tmp_path / "fixture"

    def run() -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            ["bash", SCRIPT, "ide", fixture, "decline"],
            capture_output=True,
            text=True,
            check=False,
            timeout=60,
        )

    assert run().returncode == 1
    (fixture / "sent").write_text('{"id":7,"result":{"decision":"accept"}}\n')
    assert run().returncode == 1
    (fixture / "sent").write_text('{"id":7,"result":{"decision":"decline"}}\n')
    done = run()
    assert done.returncode == 0
    assert done.stdout.splitlines()[-1].startswith("RUN-RESULT issue=4950 result=PASS ")
