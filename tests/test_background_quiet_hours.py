"""Background quiet hours (admin UI spec RQ-62.2): no indexing, Night Shift or benchmark start inside."""

from datetime import datetime, time
from pathlib import Path
from unittest.mock import patch

import pytest

from dreamference.night_shift import BackgroundQuietHours, NightShiftRunner, NightShiftSettings
from dreamference.night_shift.background_quiet_hours import KINDS


def _config(tmp_path: Path, span: str | None) -> Path:
    path = tmp_path / "dreamference.toml"
    path.write_text("" if span is None else f'[background]\nquiet_hours = "{span}"\n')
    return path


def _at(hour: int, minute: int = 0) -> datetime:
    return datetime(2026, 12, 4, hour, minute)


def test_parse_accepts_a_span_and_rejects_the_rest() -> None:
    assert BackgroundQuietHours.parse("22:00-06:30") == (time(22), time(6, 30))
    for bad in (None, "", "22:00", "x-y", "10:00-10:00", 5):
        assert BackgroundQuietHours.parse(bad) is None


def test_a_span_that_wraps_midnight() -> None:
    span = (time(22), time(6))
    assert BackgroundQuietHours.contains(span, _at(23))
    assert BackgroundQuietHours.contains(span, _at(5, 59))
    assert not BackgroundQuietHours.contains(span, _at(6))
    assert not BackgroundQuietHours.contains(span, _at(12))


def test_a_same_day_span_and_no_span() -> None:
    assert BackgroundQuietHours.contains((time(9), time(17)), _at(9))
    assert not BackgroundQuietHours.contains((time(9), time(17)), _at(17))
    assert not BackgroundQuietHours.contains(None, _at(3))


@pytest.mark.parametrize("kind", KINDS)
def test_no_start_inside_the_hours_whatever_the_kind(tmp_path: Path, kind: str) -> None:
    path = _config(tmp_path, "22:00-06:00")
    assert "quiet hours" in (BackgroundQuietHours.refusal(kind, _at(23), path) or "")
    assert BackgroundQuietHours.refusal(kind, _at(12), path) is None
    assert BackgroundQuietHours.refusal(kind, _at(23), _config(tmp_path, None)) is None


def test_night_shift_run_does_not_start_inside_the_hours(tmp_path: Path) -> None:
    with (
        patch.object(BackgroundQuietHours, "refusal", return_value="background quiet hours"),
        patch.object(NightShiftRunner, "admit") as admit,
        patch.object(NightShiftRunner, "lanes") as lanes,
    ):
        assert NightShiftRunner.run(night_dir=tmp_path, settings=NightShiftSettings({})) == 0
    admit.assert_not_called()
    lanes.assert_not_called()


def test_index_refresh_is_skipped_inside_the_hours() -> None:
    notes: list[str] = []
    with (
        patch.object(
            BackgroundQuietHours,
            "refusal",
            side_effect=lambda kind, *a, **k: "quiet" if kind == "index" else None,
        ),
        patch.object(NightShiftRunner.index, "refresh") as refresh,
    ):
        NightShiftRunner.refresh_indexes(
            [{"repo": "/tmp"}], NightShiftSettings({}), datetime.now().astimezone(), notes
        )
    refresh.assert_not_called()
    assert any("not refreshed" in n for n in notes)
