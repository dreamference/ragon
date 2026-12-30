"""Common entry checks for runs against a staged release candidate."""

import os
import re
import signal
import subprocess
from pathlib import Path


class Blocked(Exception):
    """The planner has not supplied a prerequisite."""


def need(name):
    """Read a required planner input."""
    value = os.environ.get(name)
    if not value:
        raise Blocked(f"set {name}")
    return value


def git(repo, *args):
    """Read repository metadata without printing local paths."""
    return subprocess.check_output(
        ["git", "-C", str(repo), *args], stderr=subprocess.DEVNULL, text=True, timeout=30
    ).strip()


def candidate():
    """Confirm the nominated commit and its engine pin."""
    root = Path(need("RUN_REPO")).resolve()
    head = need("RUN_HEAD")
    if not re.fullmatch(r"[a-f0-9]{40}", head) or git(root, "rev-parse", "HEAD") != head:
        raise ValueError("the candidate checkout does not match RUN_HEAD")
    if git(root, "status", "--porcelain", "--untracked-files=no", "--ignore-submodules=all"):
        raise ValueError("the candidate checkout has tracked modifications")
    return root, head, git(root, "rev-parse", "HEAD:ragon-engine")


def run(issue, needs, action):
    """Emit the planner's receipt even if the native assertion raises."""
    head = os.environ.get("RUN_HEAD", "unknown")
    if not re.fullmatch(r"[a-f0-9]{40}", head):
        head = "unknown"
    platform = os.environ.get("RUN_PLATFORM", "unknown")
    if platform not in {"linux", "spark", "mac", "windows"}:
        platform = "unknown"
    result = "FAIL"

    def interrupt(_signum, _frame):
        raise InterruptedError("native run interrupted")

    handlers = {event: signal.signal(event, interrupt) for event in (signal.SIGTERM, signal.SIGINT)}
    try:
        action()
        result = "PASS"
    except Blocked as error:
        print(f"BLOCKED {error}")
        return 75
    except Exception as error:
        # A subprocess or network exception can carry a private fixture path or address.
        print(f"FAIL {error if isinstance(error, ValueError) else type(error).__name__}")
    finally:
        for event, previous in handlers.items():
            signal.signal(event, previous)
    if os.environ.get("RUN_WRAPPER_RECEIPT") != "1":
        print(f"RUN-RESULT issue={issue} result={result} platform={platform} head={head} needs={needs}")
    return int(result != "PASS")
