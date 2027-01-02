"""Runner decisions: what stops a run before it starts, and what an unpullable image costs."""

from datetime import UTC, datetime, timedelta
from types import SimpleNamespace

import pytest

from dreamference.swe_bench import SweBenchRunStore
from dreamference.swe_bench.swe_bench_docker import SweBenchDocker
from dreamference.swe_bench.swe_bench_runner import SweBenchRunner
from dreamference.swe_bench.swe_bench_runtime import SweBenchRuntime
from tests.test_swe_bench import (
    _bench_clock,  # noqa: F401
    run,
)
from tests.test_swe_bench import bench as swe_bench_machine  # noqa: F401


@pytest.fixture
def bench(request):
    return request.getfixturevalue("swe_bench_machine")


def test_a_run_without_a_usable_runtime_starts_no_instance(bench, monkeypatch):
    monkeypatch.setattr(SweBenchRuntime, "ensure", classmethod(lambda cls, *a: None))
    assert run(bench, instances=["acme__widget-1"]) == 1
    assert SweBenchRunStore("r1").manifest() is None
    assert not any(call[0] == "run" for call in bench["docker"].calls)


def test_a_run_naming_an_instance_the_dataset_lacks_is_refused_before_any_container(bench, capsys):
    assert run(bench, instances=["nobody__nothing-9"]) == 1
    assert "nobody__nothing-9" in capsys.readouterr().out
    assert SweBenchRunStore("r1").manifest() is None
    assert not any(call[0] == "run" for call in bench["docker"].calls)


def test_an_image_that_cannot_be_pulled_is_recorded_as_an_error_without_a_prediction(
    monkeypatch, capsys
):
    store = SweBenchRunStore("2020-10-05-a")
    store.write_manifest({"name": store.name})
    monkeypatch.setattr(SweBenchDocker, "ensure_image", classmethod(lambda cls, image: None))
    started = []
    instance = SimpleNamespace(
        image="registry/none:latest",
        store=store,
        instance_id="a__a-1",
        model_name="m",
        run=lambda: started.append(1),
    )
    SweBenchRunner._run_one(instance)
    assert started == []
    assert store.state("a__a-1")["status"] == "error"
    assert store.predictions() == []
    assert "the image could not be pulled" in capsys.readouterr().out


def test_the_default_name_takes_the_next_free_letter(monkeypatch):
    now = datetime(2026, 5, 31, 23, 59)
    monkeypatch.setattr(
        "dreamference.swe_bench.swe_bench_runner.datetime", SimpleNamespace(now=lambda: now)
    )
    today = now.strftime("%Y-%m-%d")
    assert SweBenchRunner.default_name() == f"{today}-a"
    SweBenchRunStore(f"{today}-a").write_manifest({"name": f"{today}-a"})
    assert SweBenchRunner.default_name() == f"{today}-b"


def test_until_time_is_the_next_such_time_never_one_already_past():
    assert SweBenchRunner.until_time(None) is None
    now = datetime.now().astimezone()
    past = (now - timedelta(minutes=5)).strftime("%H:%M")
    got = SweBenchRunner.until_time(past)
    assert got > now and got - now <= timedelta(days=1)


def test_until_preserves_an_absolute_deadline_past_the_next_clock_time():
    deadline = datetime.now(UTC).replace(second=0, microsecond=0) + timedelta(hours=26)
    assert SweBenchRunner.until_time(deadline.isoformat()) == deadline


def test_a_unit_goes_on_starting_until_a_last_start_that_is_a_day_ahead(bench, monkeypatch):
    """A dated `--until` covers midnight, a last time today and one tomorrow."""
    zone = datetime(2026, 12, 30, 18, 4).astimezone().tzinfo
    moment = [datetime(2026, 12, 30, 18, 4, tzinfo=zone)]
    monkeypatch.setattr(
        "dreamference.swe_bench.swe_bench_runner.datetime",
        SimpleNamespace(now=lambda: moment[0], fromisoformat=datetime.fromisoformat),
    )

    today_end = datetime(2026, 12, 30, 20, 0, tzinfo=zone)
    midnight = datetime(2026, 12, 31, 0, 0, tzinfo=zone)
    tomorrow_end = datetime(2026, 12, 31, 20, 0, tzinfo=zone)
    assert SweBenchRunner.until_time("20:00") == today_end
    assert SweBenchRunner.until_time("2026-12-30 20:00") == today_end
    assert SweBenchRunner.until_time("00:00") == midnight
    assert SweBenchRunner.until_time("2026-12-31 00:00") == midnight
    assert SweBenchRunner.until_time("2026-12-31 20:00") == tomorrow_end
    with pytest.raises(ValueError):
        SweBenchRunner.until_time("2026-12-31")

    steps = iter([])
    real_start = SweBenchRunner._start_instance

    def stepped_start(*args, **kwargs):
        thread, instance = real_start(*args, **kwargs)
        thread.join()
        moment[0] = next(steps, moment[0])
        return thread, instance

    monkeypatch.setattr(SweBenchRunner, "_start_instance", stepped_start)
    tasks = ["acme__widget-1", "acme__widget-2", "beta__gadget-7"]

    # Tomorrow (`2026-12-31 20:00`): passes today's 20:00 and midnight and runs all three tasks.
    steps = iter([today_end, midnight, tomorrow_end])
    assert run(bench, name="r-tomorrow", instances=tasks, until="2026-12-31 20:00") == 0
    assert sorted(SweBenchRunStore("r-tomorrow").finished()) == tasks

    # Tomorrow cutoff reached before the third task: stops starting once tomorrow's 20:00 arrives.
    moment[0] = datetime(2026, 12, 30, 18, 4, tzinfo=zone)
    steps = iter([today_end, tomorrow_end])
    assert run(bench, name="r-tomorrow-cut", instances=tasks, until="2026-12-31 20:00") == 0
    assert sorted(SweBenchRunStore("r-tomorrow-cut").finished()) == tasks[:2]

    # Midnight (`2026-12-31 00:00`): passes today's 20:00 and stops at midnight.
    moment[0] = datetime(2026, 12, 30, 18, 4, tzinfo=zone)
    steps = iter([today_end, midnight])
    assert run(bench, name="r-midnight", instances=tasks, until="2026-12-31 00:00") == 0
    assert sorted(SweBenchRunStore("r-midnight").finished()) == tasks[:2]

    # Today (`2026-12-30 20:00`): stops starting once today's 20:00 arrives.
    moment[0] = datetime(2026, 12, 30, 18, 4, tzinfo=zone)
    steps = iter([today_end])
    assert run(bench, name="r-today", instances=tasks, until="2026-12-30 20:00") == 0
    assert SweBenchRunStore("r-today").finished() == tasks[:1]
