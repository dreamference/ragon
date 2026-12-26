"""Fixed setup messages for the last refusal in the current stage log."""

from pathlib import Path

import pytest

from dreamference.advisor.stage_log import IN_LOG, TAIL_BYTES, StageLog


@pytest.fixture
def home(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """The home folder of the user who runs setup."""
    monkeypatch.setattr(Path, "home", lambda: tmp_path / "me")
    (tmp_path / "me").mkdir()
    return tmp_path / "me"


def _said(home: Path, line: str) -> str:
    log = StageLog(home / "engine.log")
    with log.path.open("a", encoding="utf-8") as out:
        out.write(f"{line}\n\n")
    return log.reason()


@pytest.mark.parametrize(
    ("line", "reason"),
    [
        (
            "stage 1: stage 2 is not there: made-up-private-value",
            "cannot reach stage 2. Check that it is running",
        ),
        (
            "ragon-mac-stage: refused: advisor stage 1 needs 0024 MiB and must leave "
            "16 MiB available, but only 32 MiB is available: short by 8 MiB. Close applications "
            "and start again.",
            "not enough free memory. The stage needs 24 MiB and must leave 16 MiB free",
        ),
        (
            "memory guard: 900 MiB available, below 16 GiB; deferring stage",
            "not enough free memory. Close other programs and try again",
        ),
        ("OSError: [Errno 98] Address already in use", "the listening port is already in use"),
        (
            "ragon-mac-stage: cannot listen on example.invalid port 7611: Address already in use",
            "the listening port is already in use",
        ),
        (
            "ragon-mac-stage: cannot open config.json",
            "check that the model files are present and match the configured model",
        ),
        (
            "ragon-mac-stage: config.json: vocab_size is made-up-private-value, not a whole number",
            "check that the model files are present and match the configured model",
        ),
        (
            "ragon-mac-stage: truncated shard made-up-private-file",
            "check that the model files are present and match the configured model",
        ),
    ],
)
def test_a_known_refusal_uses_fixed_wording(home: Path, line: str, reason: str) -> None:
    assert _said(home, line) == reason


@pytest.mark.parametrize(
    "line",
    [
        "Traceback",
        "token=x",
        "see stage 1: y",
        "stage one: z",
        "stage 1: layers 16-31 of 48 loaded in 1.5 s, a row is 2048 bytes",
        "stage 1 listening on port 7611",
        "OSError: x",
        "my ragon-mac-stage: w",
        "ragon-glm53-pair: no 192.0.2.7:7611",
        "stage 1: at [2001:db8::7]:7611 or fe80::1%en0",
        "stage 1: resolve mini-c.local: unknown",
        r"ragon-glm53-pair: cannot read C:\Users\example\k",
        "ragon-mac-stage: refused: std::bad_alloc at 12:30",
        "ragon-mac-stage: refused: advisor stage 1 needs private MiB and must leave 10 MiB available",
        "stage 1: stage private is not there: x",
    ],
)
def test_another_text_is_not_shown(home: Path, line: str) -> None:
    assert _said(home, f"stage 1: stage 2 is not there: timeout\n{line}") == IN_LOG


def test_a_long_private_line_is_not_shown(home: Path) -> None:
    assert _said(home, f"stage 1: {'x' * TAIL_BYTES} 192.0.2.77") == IN_LOG


def test_only_this_start_counts(home: Path) -> None:
    line = "OSError: [Errno 98] Address already in use"
    assert _said(home, line) == "the listening port is already in use"
    assert StageLog(home / "engine.log").reason() == IN_LOG
    assert StageLog(home / "none.log").reason() == IN_LOG


def test_the_log_is_named_from_the_home_folder_on_or_by_its_path(home: Path) -> None:
    assert StageLog(home / "a" / "engine.log").name == "~/a/engine.log"
    outside = home.with_name("me-too") / "engine.log"
    assert StageLog(outside).name == str(outside)
