"""The pure helpers of the context-budget cache probe (scripts/context_budget_cache_probe.py).

The probe's requests are faked: `urllib.request.urlopen` is replaced, so no socket is opened.
The helper is a script, not a package module, so it is imported by path.
"""

import importlib.util
import io
import json
import sys
from pathlib import Path

_SPEC = importlib.util.spec_from_file_location(
    "context_budget_cache_probe",
    Path(__file__).parent.parent / "scripts" / "context_budget_cache_probe.py",
)
probe = importlib.util.module_from_spec(_SPEC)
sys.modules["context_budget_cache_probe"] = probe
_SPEC.loader.exec_module(probe)


class FakeResponse(io.BytesIO):
    """A closed stand-in for `urlopen`'s result: a context manager that `json.load` can read."""

    def __init__(self, payload: dict) -> None:
        super().__init__(json.dumps(payload).encode())

    def __enter__(self) -> "FakeResponse":
        return self

    def __exit__(self, *exc: object) -> None:
        self.close()


class TestSegment:
    def test_is_deterministic_and_unique_per_name(self) -> None:
        first = probe.segment("turn1", 3, "tag")
        assert probe.segment("turn1", 3, "tag") == first
        assert probe.segment("turn2", 3, "tag") != first

    def test_line_count_and_shape(self) -> None:
        lines = probe.segment("sys", 4, "tag").splitlines()
        assert len(lines) == 4
        assert all(line.startswith("sys line ") and "= compute(" in line for line in lines)


class TestSend:
    def test_posts_the_body_and_prints_the_counts(self, monkeypatch, capsys) -> None:
        captured: dict = {}

        def fake_urlopen(request) -> FakeResponse:
            captured["url"] = request.full_url
            captured["body"] = json.loads(request.data)
            return FakeResponse(
                {"usage": {"input_tokens": 100, "input_tokens_details": {"cached_tokens": 40}}}
            )

        monkeypatch.setattr(probe.urllib.request, "urlopen", fake_urlopen)
        probe.send("http://127.0.0.1:8000", "m", "turn 1", "prompt")
        out = capsys.readouterr().out
        assert captured["url"] == "http://127.0.0.1:8000/v1/responses"
        assert captured["body"] == {
            "model": "m",
            "input": "prompt",
            "max_output_tokens": 2,
            "temperature": 0,
        }
        assert "input    100" in out and "cached     40" in out and "prefilled     60" in out


class TestMain:
    def test_runs_the_full_schedule_with_default_url(self, monkeypatch, capsys) -> None:
        prompts: list[str] = []

        def fake_urlopen(target, *args, **kwargs) -> FakeResponse:
            if str(target).endswith("/v1/models"):
                return FakeResponse({"data": [{"id": "m0"}]})
            prompts.append(json.loads(target.data)["input"])
            return FakeResponse(
                {"usage": {"input_tokens": 1, "input_tokens_details": {"cached_tokens": 0}}}
            )

        monkeypatch.setattr(sys, "argv", ["probe"])
        monkeypatch.setattr(probe.urllib.request, "urlopen", fake_urlopen)
        assert probe.main() == 0
        assert len(prompts) == 32  # 29 turns plus the three masking moves
        assert prompts[20].count("[output of turn") == 8  # move 1: view(20, mask 0-7)
        assert prompts[27].count("[output of turn") == 14  # move 2: view(26, mask 0-13)
        assert prompts[31].count("[output of turn") == 20  # move 3: view(29, mask 0-19)
        assert (
            prompts[0].startswith("SYSTEM ")
            and "turn0 line" in prompts[0]  # the first turn grows from 1
        )
        assert (
            "turn1 line" in prompts[1] and "turn2 line" not in prompts[1]
        )  # view grows by one per turn
