"""Whether the installed `ragon` is the one of this checkout, for the tests that run it (tracker #1915).

A test of the built program takes the one a run names in `RAGON_BIN`, else the installed one. An
installed one of another build fails such tests for what it is, not for what this checkout has, so
they are skipped with the reason.
"""

from __future__ import annotations

import os
from pathlib import Path

import pytest

from scripts.engine_hand_run import checkout_key

# With one of these a run says itself which program it tests; a release build has just made it.
NAMED = ("RAGON_BIN", "RAGON_E2E_RAGON")
REQUIRED = ("RAGON_RELEASE_GATE", "RAGON_E2E_REQUIRE")


def other_build(program: str | Path | None) -> str | None:
    """Why the installed `program` is not this checkout's, or None; a missing one is its test's own case."""
    if any(os.environ.get(name) for name in NAMED):
        return None
    if any(os.environ.get(name) == "1" for name in REQUIRED):
        return None
    if program is None or not Path(program).exists():
        return None
    stamp = Path(program).resolve().parents[1] / "build-key"
    key = stamp.read_text(encoding="utf-8").strip() if stamp.is_file() else "none"
    if key == (own := checkout_key()):
        return None
    return (
        f"{program} was not built from this checkout (its build key: {key}, the checkout's: {own}); "
        "name a built ragon in RAGON_BIN"
    )


def built_here(program: str | Path | None) -> pytest.MarkDecorator:
    """The mark that skips a test when the installed `program` is of another build."""
    reason = other_build(program)
    return pytest.mark.skipif(reason is not None, reason=reason or "")


def scratch_folder(prefix: str) -> Path:
    """A new folder for a built-ragon test, outside /tmp and the real home (#3861).

    `ragon` refuses to make its helpers under /tmp; the conftest isolates the account home.

    It lies in `RAGON_TEST_SCRATCH`, else in `/var/tmp/ragon-test-scratch-<uid>`: outside /tmp, the
    account home and the checkout (which may itself lie in the home). The caller removes it.
    """
    import tempfile

    default = Path("/var/tmp") / f"ragon-test-scratch-{os.getuid()}"
    root = Path(os.environ.get("RAGON_TEST_SCRATCH") or default)
    root.mkdir(parents=True, exist_ok=True)
    return Path(tempfile.mkdtemp(prefix=prefix, dir=root))
