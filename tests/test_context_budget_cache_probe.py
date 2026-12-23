"""Unit tests for `scripts/context_budget_cache_probe.py` calculations and report formatting.

All HTTP interactions stub `urllib.request.urlopen` in memory so no network socket is opened.
"""

import importlib.util
import io
import json
import re
import sys
import urllib.request
from pathlib import Path
from types import ModuleType, TracebackType
from typing import Final, Self

import pytest

SCRIPT_PATH: Final[Path] = (
    Path(__file__).resolve().parent.parent / "scripts" / "context_budget_cache_probe.py"
)
LINE_PATTERN: Final[re.Pattern[str]] = re.compile(
    r"^(?P<name>\w+) line (?P<idx>\d+): value_(?P<val>\d+) = compute\((?P<arg>\d+)\)$"
)


def load_probe() -> ModuleType:
    """Load `scripts/context_budget_cache_probe.py` by path without mutating `sys.modules`."""
    spec = importlib.util.spec_from_file_location("context_budget_cache_probe", SCRIPT_PATH)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"Unable to load module spec for {SCRIPT_PATH}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class FakeResponse:
    """In-memory context manager stand-in for an HTTP response read by `json.load`."""

    def __init__(self, payload: dict[str, object]) -> None:
        self._stream = io.BytesIO(json.dumps(payload).encode("utf-8"))
        self.closed_on_exit = False

    def read(self, size: int = -1) -> bytes:
        return self._stream.read(size)

    def __enter__(self) -> Self:
        return self

    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc_val: BaseException | None,
        exc_tb: TracebackType | None,
    ) -> None:
        self.closed_on_exit = True
        self._stream.close()


def test_constants_match_probe_specification() -> None:
    probe = load_probe()
    assert probe.TURNS == 30
    assert probe.LINES_PER_TURN == 40
    assert probe.SYSTEM_LINES == 250


def test_segment_is_deterministic_and_varies_with_name_and_tag() -> None:
    probe = load_probe()
    baseline = probe.segment("turn1", 4, "tag-alpha")
    assert probe.segment("turn1", 4, "tag-alpha") == baseline
    assert probe.segment("turn2", 4, "tag-alpha") != baseline
    assert probe.segment("turn1", 4, "tag-beta") != baseline


def test_segment_zero_lines_returns_empty_string() -> None:
    probe = load_probe()
    assert probe.segment("sys", 0, "tag") == ""


def test_segment_line_count_numbering_and_value_bounds() -> None:
    probe = load_probe()
    rendered = probe.segment("turn7", 6, "run-99")
    assert rendered.endswith("\n")
    lines = rendered.splitlines()
    assert len(lines) == 6
    for expected_idx, line in enumerate(lines):
        match = LINE_PATTERN.match(line)
        assert match is not None
        assert match.group("name") == "turn7"
        assert int(match.group("idx")) == expected_idx
        assert 0 <= int(match.group("val")) <= 10**6
        assert 0 <= int(match.group("arg")) <= 999


def test_send_posts_json_payload_and_formats_report_line(
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    probe = load_probe()
    captured_requests: list[urllib.request.Request] = []
    fake_response = FakeResponse(
        {"usage": {"input_tokens": 1250, "input_tokens_details": {"cached_tokens": 1000}}}
    )

    def fake_urlopen(request: urllib.request.Request) -> FakeResponse:
        captured_requests.append(request)
        return fake_response

    timestamps = iter([50.0, 51.375])
    monkeypatch.setattr(probe.urllib.request, "urlopen", fake_urlopen)
    monkeypatch.setattr(probe.time, "time", lambda: next(timestamps))

    probe.send("http://127.0.0.1:8000", "qwen3.8-27b", "turn 1", "synthetic prompt")

    assert len(captured_requests) == 1
    req = captured_requests[0]
    assert req.full_url == "http://127.0.0.1:8000/v1/responses"
    assert req.get_method() == "POST"
    assert req.get_header("Content-type") == "application/json"
    assert isinstance(req.data, bytes)
    assert json.loads(req.data.decode("utf-8")) == {
        "model": "qwen3.8-27b",
        "input": "synthetic prompt",
        "max_output_tokens": 2,
        "temperature": 0,
    }
    assert fake_response.closed_on_exit is True
    assert (
        capsys.readouterr().out
        == "turn 1                   input   1250  cached   1000  prefilled    250   1.38 s\n"
    )


def test_send_formats_zero_and_full_cache_hits(
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    probe = load_probe()
    responses = iter(
        [
            FakeResponse(
                {"usage": {"input_tokens": 480, "input_tokens_details": {"cached_tokens": 0}}}
            ),
            FakeResponse(
                {"usage": {"input_tokens": 480, "input_tokens_details": {"cached_tokens": 480}}}
            ),
        ]
    )
    timestamps = iter([10.0, 10.05, 20.0, 32.5])
    monkeypatch.setattr(probe.urllib.request, "urlopen", lambda _req: next(responses))
    monkeypatch.setattr(probe.time, "time", lambda: next(timestamps))

    probe.send("http://127.0.0.1:8000", "m", "move 1: mask 0-7", "p1")
    probe.send("http://127.0.0.1:8000", "m", "move 3: mask 0-19", "p2")

    lines = capsys.readouterr().out.splitlines()
    assert lines == [
        "move 1: mask 0-7         input    480  cached      0  prefilled    480   0.05 s",
        "move 3: mask 0-19        input    480  cached    480  prefilled      0  12.50 s",
    ]


def test_send_closes_response_when_usage_payload_is_malformed(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    probe = load_probe()
    bad_response = FakeResponse({"unexpected": {}})
    monkeypatch.setattr(probe.urllib.request, "urlopen", lambda _req: bad_response)

    with pytest.raises(KeyError):
        probe.send("http://127.0.0.1:8000", "m", "turn 1", "prompt")
    assert bad_response.closed_on_exit is True


def _record_probe_run(
    probe: ModuleType,
    monkeypatch: pytest.MonkeyPatch,
    argv: list[str],
) -> tuple[list[str], list[dict[str, object]]]:
    """Run `probe.main()` against an in-memory `urlopen` and return `(urls, posted_bodies)`."""
    urls: list[str] = []
    bodies: list[dict[str, object]] = []
    step = 0

    def fake_urlopen(target: str | urllib.request.Request) -> FakeResponse:
        nonlocal step
        if isinstance(target, str):
            urls.append(target)
            return FakeResponse({"data": [{"id": "served-qwen"}, {"id": "fallback-model"}]})
        urls.append(target.full_url)
        assert isinstance(target.data, bytes)
        bodies.append(json.loads(target.data.decode("utf-8")))
        step += 1
        return FakeResponse(
            {
                "usage": {
                    "input_tokens": 100 * step,
                    "input_tokens_details": {"cached_tokens": 80 * step},
                }
            }
        )

    clock = iter(float(i) * 0.25 for i in range(200))
    monkeypatch.setattr(sys, "argv", argv)
    monkeypatch.setattr(probe.random, "randint", lambda _lo, _hi: 424242)
    monkeypatch.setattr(probe.time, "time", lambda: next(clock))
    monkeypatch.setattr(probe.urllib.request, "urlopen", fake_urlopen)
    assert probe.main() == 0
    return urls, bodies


def test_main_executes_schedule_and_report_lines_on_default_url(
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    probe = load_probe()
    urls, bodies = _record_probe_run(probe, monkeypatch, ["context_budget_cache_probe.py"])
    report_lines = capsys.readouterr().out.splitlines()

    assert urls[0] == "http://127.0.0.1:8000/v1/models"
    assert urls[1:] == ["http://127.0.0.1:8000/v1/responses"] * 32
    assert len(bodies) == 32
    assert all(body["model"] == "served-qwen" for body in bodies)
    assert all(body["max_output_tokens"] == 2 and body["temperature"] == 0 for body in bodies)

    expected_labels = [
        *[f"turn {count}" for count in range(1, 21)],
        "move 1: mask 0-7",
        *[f"turn {count}" for count in range(21, 27)],
        "move 2: mask 0-13",
        *[f"turn {count}" for count in range(27, 30)],
        "move 3: mask 0-19",
    ]
    assert len(report_lines) == 32
    for idx, (label, line) in enumerate(zip(expected_labels, report_lines, strict=True), start=1):
        expected_input = 100 * idx
        expected_cached = 80 * idx
        expected_prefilled = 20 * idx
        assert line == (
            f"{label:24s} input {expected_input:6d}  cached {expected_cached:6d}  "
            f"prefilled {expected_prefilled:6d}   0.25 s"
        )


def test_main_builds_progressive_and_masked_conversation_views(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    probe = load_probe()
    _urls, bodies = _record_probe_run(probe, monkeypatch, ["context_budget_cache_probe.py"])
    prompts = [str(body["input"]) for body in bodies]

    tag = "424242"
    expected_system = f"SYSTEM {tag}\n" + probe.segment("sys", probe.SYSTEM_LINES, tag)
    assert all(prompt.startswith(expected_system) for prompt in prompts)

    assert prompts[0] == expected_system + probe.segment("turn0", probe.LINES_PER_TURN, tag)
    assert len(prompts[19].splitlines()) == 1 + 250 + 20 * 40
    assert "[output of turn" not in prompts[19]

    move1 = prompts[20]
    assert [f"[output of turn{i} removed]" in move1 for i in range(20)] == [True] * 8 + [False] * 12
    assert "turn7 line 0:" not in move1
    assert "turn8 line 0:" in move1 and "turn19 line 39:" in move1
    assert len(move1.splitlines()) == 1 + 250 + 8 + 12 * 40

    move2 = prompts[27]
    assert [f"[output of turn{i} removed]" in move2 for i in range(26)] == (
        [True] * 14 + [False] * 12
    )
    assert "turn13 line 0:" not in move2 and "turn14 line 0:" in move2
    assert len(move2.splitlines()) == 1 + 250 + 14 + 12 * 40

    move3 = prompts[31]
    assert [f"[output of turn{i} removed]" in move3 for i in range(29)] == [True] * 20 + [False] * 9
    assert "turn19 line 0:" not in move3 and "turn20 line 0:" in move3
    assert "turn28 line 39:" in move3 and "turn29 line 0:" not in move3
    assert len(move3.splitlines()) == 1 + 250 + 20 + 9 * 40


def test_main_accepts_custom_base_url_argument(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    probe = load_probe()
    urls, _bodies = _record_probe_run(
        probe,
        monkeypatch,
        ["context_budget_cache_probe.py", "http://127.0.0.1:18080"],
    )
    assert urls[0] == "http://127.0.0.1:18080/v1/models"
    assert set(urls[1:]) == {"http://127.0.0.1:18080/v1/responses"}
