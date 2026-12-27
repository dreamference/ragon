"""Exercise the sealed driver's dispatch boundary with its two local box fixtures."""

from datetime import datetime, timezone

import pytest

from fixtures import Harness


def seconds(clock):
    return datetime.fromisoformat(f"2026-12-27T{clock}").replace(tzinfo=timezone.utc).timestamp()


def booking_case(tmp_path, end):
    harness = Harness(tmp_path)
    calendar = harness.bookings().replace("18:00Z", end + "Z")
    harness.bookings = lambda: calendar
    return harness


def test_latest_start_fits_booking(tmp_path):
    harness = booking_case(tmp_path, "17:30")
    harness.time = seconds("16:59:55")
    assert harness.go() == 2
    assert harness.calls == []
    assert "fewer than 100 minutes" in (harness.day / "averdict.txt").read_text()


@pytest.mark.parametrize("delay", ["query", "quiet", "directory", "final_lookup", "successor", "none"])
def test_launch_has_full_reserve(tmp_path, monkeypatch, delay):
    import answers

    harness = booking_case(tmp_path, "15:45")
    end = seconds("15:45:00")
    harness.time = end - (6000 if delay == "none" else 6001)
    original_backend = harness.backend
    calendar = harness.bookings
    dispatch = []
    directory_ready = False

    def advance():
        harness.time = end - 5998

    def booked():
        if delay == "query":
            advance()
        if directory_ready and delay == "successor":
            return calendar().replace("; counted run ", "; counted run successor mentioning ")
        return calendar()

    def make_backend(*args):
        backend = original_backend(*args)
        if delay == "quiet":
            backend.wait_quiet = lambda tag: advance()

        def block(*args):
            dispatch.append(end - harness.now())
            raise RuntimeError("local transport reached")

        backend.block = block
        return backend

    mkdir = answers.fresh_dir

    def fresh(path):
        nonlocal directory_ready
        result = mkdir(path)
        if path.parent == harness.day:
            directory_ready = True
            if delay == "directory":
                advance()
        return result

    find = answers.booking.find

    def lookup(*args):
        slots = find(*args)
        if directory_ready and delay == "final_lookup":
            advance()
        return slots

    monkeypatch.setattr(answers.booking, "find", lookup)
    harness.bookings = booked
    harness.backend = make_backend
    monkeypatch.setattr(answers, "fresh_dir", fresh)
    assert harness.go() == 2
    assert dispatch == ([6000] if delay == "none" else [])
    if delay == "successor":
        assert "another counted run" in (harness.day / "averdict.txt").read_text()
    elif delay != "none":
        verdict = (harness.day / "averdict.txt").read_text()
        assert "fewer than 100 minutes" in verdict or "time expired" in verdict
