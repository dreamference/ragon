"""The gate's counts per API key outlive a file that cannot be read for a moment (CL-47)."""

import asyncio
import json
from pathlib import Path

import pytest

from dreamference.vllm_server import model_gate_key_usage
from dreamference.vllm_server.model_gate_key_usage import ModelGateKeyUsage

KEY = "a" * 32
OLDER = {"requests": 7, "input_tokens": 70, "output_tokens": 14}
TODAY = {"requests": 2, "input_tokens": 20, "output_tokens": 4}
USED = {"input_tokens": 5, "output_tokens": 2}


@pytest.fixture
def kept(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """The file an earlier gate left, with counts of yesterday and of today."""
    monkeypatch.setattr(model_gate_key_usage, "SAVE_AFTER_S", 0.01)
    monkeypatch.setattr(ModelGateKeyUsage, "day", staticmethod(lambda ago=0: DAYS[min(ago, 2)]))
    path = tmp_path / model_gate_key_usage.FOLDER / model_gate_key_usage.FILE
    path.parent.mkdir()
    path.write_text(json.dumps({"days": {DAYS[1]: {KEY: OLDER}, DAYS[0]: {KEY: TODAY}}}))
    return path


# Today, yesterday, and the last day that is no longer kept.
DAYS = ("2026-12-30", "2026-12-29", "2026-10-01")


def fail_reads(monkeypatch: pytest.MonkeyPatch, times: int) -> None:
    """The next reads of a file fail as a busy or faulty disk does; writes go through."""
    real, left = Path.read_text, [times]

    def read_text(self: Path, *args: str, **kwargs: str) -> str:
        if self.name == model_gate_key_usage.FILE and left[0] > 0:
            left[0] -= 1
            raise OSError(5, "Input/output error")
        return real(self, *args, **kwargs)

    monkeypatch.setattr(Path, "read_text", read_text)


@pytest.mark.xfail(
    strict=True,
    raises=AssertionError,
    reason="bug #6052: a key usage file that cannot be read once is overwritten",
)
@pytest.mark.parametrize("failures", [1, 3])
def test_a_transient_load_error_preserves_history_and_pending_counts(
    kept: Path, monkeypatch: pytest.MonkeyPatch, failures: int
) -> None:
    fail_reads(monkeypatch, failures)

    async def run() -> None:
        counts = ModelGateKeyUsage(str(kept.parent.parent), lambda _line: None)
        counts.add(KEY, USED)
        await counts.saving
        counts.add(KEY, USED)
        await counts.saving

    asyncio.run(asyncio.wait_for(run(), 20))
    monkeypatch.undo()
    assert json.loads(kept.read_text())["days"] == {
        DAYS[1]: {KEY: OLDER},
        DAYS[0]: {KEY: {"requests": 4, "input_tokens": 30, "output_tokens": 8}},
    }


@pytest.mark.xfail(
    strict=True,
    raises=AssertionError,
    reason="bug #6052: a key usage file that cannot be read once is overwritten",
)
@pytest.mark.parametrize("loop_runs", [True, False])
def test_a_gate_that_stops_before_it_could_read_the_file_leaves_it(
    kept: Path, monkeypatch: pytest.MonkeyPatch, loop_runs: bool
) -> None:
    before, lines = kept.read_text(), []
    fail_reads(monkeypatch, 3)
    counts = ModelGateKeyUsage(str(kept.parent.parent), lines.append)

    async def run() -> None:
        counts.add(KEY, USED)
        await counts.close()

    if loop_runs:
        asyncio.run(asyncio.wait_for(run(), 20))
    else:
        counts.add(KEY, USED)
    monkeypatch.undo()
    assert kept.read_text() == before
    assert "not read" in lines[0] and KEY not in "".join(lines)
