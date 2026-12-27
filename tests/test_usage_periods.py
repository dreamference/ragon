"""The period for a completion follows cluster-local calendar boundaries."""

from datetime import datetime, timedelta, timezone


def test_resets_follow_the_cluster_zone_over_clock_changes():
    from dreamference.accounts.usage_periods import UsagePeriods

    periods = UsagePeriods("Europe/Lisbon")
    for start, hours, day, following in [
        ("2025-03-30T00:00:00+00:00", 23, "2025-03-30", "2025-03-31"),
        ("2025-10-25T23:00:00+00:00", 25, "2025-10-26", "2025-10-27"),
        ("2025-10-31T00:00:00+00:00", 24, "2025-10-31", "2025-11-01"),
    ]:
        first = datetime.fromisoformat(start)
        end = first + timedelta(hours=hours)
        assert periods.at(first) == (day, day[:7])
        assert periods.at(end - timedelta(microseconds=1)) == (day, day[:7])
        assert periods.at(end) == (following, following[:7])


def test_zone_changes_at_midnight_and_rollback_expires():
    from dreamference.accounts.usage_periods import UsagePeriods

    clock = UsagePeriods("UTC")
    before = datetime(2026, 1, 31, 23, tzinfo=timezone.utc)
    assert clock.at(before, zone="Asia/Tokyo", elapsed=0)[0] == "2026-01-31"
    assert clock.at(before + timedelta(hours=1), elapsed=3600)[0] == "2026-02-01"
    assert clock.zone == "Asia/Tokyo"
    assert clock.at(before - timedelta(days=2), elapsed=3601)[0] == "2026-02-01"
    assert clock.at(before - timedelta(days=1), elapsed=90001)[0] == "2026-01-31"
