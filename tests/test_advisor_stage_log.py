"""What setup shows of a stage's log: the stage program's own message, with nothing private in it."""

from pathlib import Path

import pytest

from dreamference.advisor.stage_log import IN_LOG, LINE_CHARS, StageLog


@pytest.fixture
def home(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """The home folder of the user who runs setup."""
    monkeypatch.setattr(Path, "home", lambda: tmp_path / "me")
    (tmp_path / "me").mkdir()
    return tmp_path / "me"


def _said(home: Path, line: str, peer: str = "") -> str:
    log = StageLog(home / "engine.log", peer)
    with log.path.open("a", encoding="utf-8") as out:
        out.write(f"{line}\n\n")
    return log.said()


@pytest.mark.parametrize(
    ("line", "shown"),
    [
        ("stage 1: stage 2 is not there: connect timed out", None),
        ("stage 1: layers 16-31 of 48 loaded in 1.5 s, a row is 2048 bytes", None),
        ("stage 1 listening on port 7611", None),
        ("memory guard: 900 MiB available, below 16 GiB; deferring stage", None),
        ("ragon-mac-stage: refused: std::bad_alloc at 12:30", None),
        ("OSError: [Errno 98] Address already in use", None),
        ("ragon-glm53-pair: no 192.0.2.7:7611.", "ragon-glm53-pair: no <address>."),
        ("stage 1: at 192.0.2.7, gone", "stage 1: at <address>, gone"),
        ("stage 1: at fe80::1%en0: gone", "stage 1: at <address>: gone"),
        ("stage 1: at [2001:db8::7]:7611", "stage 1: at <address>"),
        ("stage 1: at 2001:db8:0:0:1:2:3:4 or ::1", "stage 1: at <address> or <address>"),
        ("stage 1: resolve mini-c.local: unknown", "stage 1: resolve <address>: unknown"),
        ("stage 1: not mini-c.local:7611", "stage 1: not <address>"),
        ("ragon-mac-stage: cannot read /Users/ann/k", "ragon-mac-stage: cannot read ~/k"),
        ("ragon-mac-stage: cannot read /home/ann: no", "ragon-mac-stage: cannot read ~: no"),
        ("ragon-mac-stage: cannot read /root/k", "ragon-mac-stage: cannot read ~/k"),
        (r"ragon-glm53-pair: no C:\Users\ann\k", r"ragon-glm53-pair: no ~\k"),
    ],
)
def test_the_programs_own_message_is_shown_without_addresses_and_homes(
    home: Path, line: str, shown: str | None
) -> None:
    assert _said(home, line, "mini-c.local") == (shown or line)


def test_this_users_home_is_taken_out_wherever_it_is(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    home = Path("/srv/me")  # in none of the usual places, wherever the tests run
    monkeypatch.setattr(Path, "home", lambda: home)
    said = _said(tmp_path, f"ragon-mac-stage: {home}/k, {home}, {home}-2")
    assert said == f"ragon-mac-stage: ~/k, ~, {home}-2"


@pytest.mark.parametrize(
    "line",
    [
        "Traceback",
        "token=x",
        "see stage 1: y",
        "stage one: z",
        "OSError: x",
        "my ragon-mac-stage: w",
    ],
)
def test_another_text_is_not_shown(home: Path, line: str) -> None:
    assert _said(home, f"stage 1: before\n{line}") == IN_LOG


def test_a_private_part_at_the_cut_is_taken_out_before_it(home: Path) -> None:
    said = _said(home, f"stage 1: {'x' * (LINE_CHARS - 14)} 192.0.2.77")
    assert len(said) == LINE_CHARS and "192" not in said


def test_only_this_start_counts(home: Path) -> None:
    assert _said(home, "stage 1: an earlier start") == "stage 1: an earlier start"
    assert StageLog(home / "engine.log").said() == ""
    assert StageLog(home / "none.log").said() == ""


def test_the_log_is_named_from_the_home_folder_on_or_by_its_path(home: Path) -> None:
    assert StageLog(home / "a" / "engine.log").name == "~/a/engine.log"
    outside = home.with_name("me-too") / "engine.log"
    assert StageLog(outside).name == str(outside)
