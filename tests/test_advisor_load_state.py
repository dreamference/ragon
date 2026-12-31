"""The front says how far the load for a question is, so that loading has its own limit (#4844)."""

import socket
import sys
import time
from pathlib import Path

import pytest

from dreamference.advisor.stage_generator import StageGenerator

# A stage that loads for a while, says so on stderr as the engine does, and only later answers.
STAGE = """
import sys, time
time.sleep(1)
print("stage 0: layers 0-23 of 45, embedding loaded in 1.0 s", file=sys.stderr, flush=True)
time.sleep(1)
print('{"ids": [1]}', flush=True)
"""


class _Tokens:
    def decode(self, ids: list[int]) -> str:
        return "x"


def _seen(generator: StageGenerator, run, until: float = 10.0) -> list[str]:
    """The states `generator.load` goes through while `run` asks a question."""
    import threading

    states: list[str] = []
    thread = threading.Thread(target=run)
    thread.start()
    end = time.monotonic() + until
    while thread.is_alive() and time.monotonic() < end:
        state = generator.load
        if not states or states[-1] != state:
            states.append(state)
        time.sleep(0.02)
    thread.join(until)
    return [*states, generator.load]


@pytest.mark.xfail(strict=True, reason="bug #4844: the front does not say how far the load is")
def test_the_front_says_loading_then_loaded(tmp_path: Path) -> None:
    generator = StageGenerator(
        [sys.executable, "-c", STAGE], tmp_path, decode=lambda *_: "x"
    )
    generator._command = lambda *_: [  # type: ignore[method-assign]
        sys.executable,
        "-c",
        STAGE + "\nimport pathlib\nif '--out' in sys.argv: "
        "pathlib.Path(sys.argv[-1]).write_text('{\"ids\": [1]}\\n')",
    ]
    states = _seen(generator, lambda: generator.complete([], 8))
    assert states[-3:] == ["loading", "loaded", "idle"]
