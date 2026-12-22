"""The compaction audit reads the ledger the real `ragon ledger` hook writes.

`ragon ledger` is the `SessionStart` hook Codex runs after a compaction; its answer is recorded as
a developer message. Here the hook is the built binary (`RAGON_BIN`, else `ragon` on PATH), fed a
rollout and a real git working tree, and the audit must find that ledger and credit it with the
files and the test result it names. A change of the ledger's header or lines on the Rust side that
the audit does not follow fails this test. With `RAGON_RELEASE_GATE=1` a missing binary fails
instead of skipping.
"""

import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

from dreamference.night_shift import NightShiftCompactionAudit
from tests.test_night_shift_compaction_audit import PATCH, call, compacted

pytestmark = pytest.mark.installed_binary


def _binary() -> str:
    found = os.environ.get("RAGON_BIN") or shutil.which("ragon")
    if found:
        return found
    if os.environ.get("RAGON_RELEASE_GATE") == "1":
        pytest.fail("RAGON_RELEASE_GATE=1 but no ragon binary (RAGON_BIN) was given")
    pytest.skip("no ragon binary: set RAGON_BIN")


def _git(repo: Path, *args: str) -> None:
    subprocess.run(
        ["git", "-c", "user.name=t", "-c", "user.email=t@t", *args],
        cwd=repo,
        check=True,
        capture_output=True,
    )


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="The rollout writes a file by a POSIX heredoc to an absolute path; "
    "the audit does not read a Windows drive path there",
)
def test_the_audit_credits_the_ledger_the_real_hook_wrote(tmp_path):
    repo = tmp_path / "repo"
    (repo / "src").mkdir(parents=True)
    (repo / "src" / "util.py").write_text("x = 0\n")
    _git(repo, "init", "-q")
    _git(repo, "add", ".")
    _git(repo, "commit", "-q", "-m", "base")
    (repo / "src" / "util.py").write_text("x = 1\n")

    before = [
        *call("1", PATCH, "Success. Process exited with code 0", custom=True),
        *call(
            "2",
            f"cd {repo} && cat > {repo}/src/util.py <<'EOF'\nx = 1\nEOF",
            "Process exited with code 0",
        ),
        *call(
            "3",
            f"cd {repo} && pytest tests/test_app.py",
            "Process exited with code 1\nE   AssertionError: boom\n1 failed, 2 passed in 0.10s",
        ),
        *compacted("## Handoff\nEdited src/app.py; tests still failing."),
    ]
    meta = {
        "type": "session_meta",
        "payload": {"id": "01a10215-c233", "cwd": str(repo), "timestamp": "2020-10-03T01:00:00Z"},
    }
    day = tmp_path / "sessions" / "2020" / "10" / "03"
    day.mkdir(parents=True)
    path = day / "rollout-2020-10-03T01-00-00-01502e05-ca33-7922-94e0-1f6a473522a8.jsonl"
    path.write_text("\n".join(json.dumps(r) for r in [meta, *before]) + "\n")

    hook = subprocess.run(
        [_binary(), "ledger"],
        input=json.dumps({"source": "compact", "transcript_path": str(path), "cwd": str(repo)}),
        capture_output=True,
        text=True,
        check=True,
        timeout=60,
    )
    context = json.loads(hook.stdout)["hookSpecificOutput"]["additionalContext"]
    developer = {
        "type": "response_item",
        "payload": {
            "type": "message",
            "role": "developer",
            "content": [{"type": "input_text", "text": context}],
        },
    }
    with path.open("a") as rollout:
        rollout.write(json.dumps(developer) + "\n")

    (finding,) = NightShiftCompactionAudit.audit_rollout(path)
    # Every category the summary lost (files, failed command, test result) is named by the ledger.
    assert finding["ledger_covered"] == 3, context
