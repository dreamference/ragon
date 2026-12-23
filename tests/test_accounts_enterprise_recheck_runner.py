"""Unit tests for `dreamference.accounts.accounts_enterprise_recheck_runner`."""

import threading
from pathlib import Path
from types import SimpleNamespace

import pytest

import dreamference.accounts.accounts_enterprise_recheck_runner as runner_mod
from dreamference.accounts.accounts_enterprise_flow import AccountsEnterpriseFlow
from dreamference.accounts.accounts_enterprise_recheck_runner import (
    WAKE_S,
    AccountsEnterpriseRecheckRunner,
)


class _TickFailureError(Exception):
    pass


class _FatalSignal(BaseException):
    pass


def _fake_store(tmp_path: Path, audit_sink=None) -> SimpleNamespace:
    return SimpleNamespace(
        path=tmp_path / "db.sqlite3", primary_name="node-a", audit_sink=audit_sink
    )


def test_init_copies_store_fields_and_sets_idle_lifecycle(tmp_path: Path) -> None:
    sink, logs = [].append, [].append
    runner = AccountsEnterpriseRecheckRunner(_fake_store(tmp_path, audit_sink=sink), logs)
    assert (WAKE_S, runner.path, runner.primary_name) == (5.0, tmp_path / "db.sqlite3", "node-a")
    assert (runner.audit_sink, runner.log, runner.thread) == (sink, logs, None)
    assert isinstance(runner.stop, threading.Event) and not runner.stop.is_set()


def test_build_wires_dedicated_store_links_and_airgapped_provider(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    calls: list[tuple[object, ...]] = []

    def fake_store_cls(path: Path, name: str, *, audit_sink=None) -> tuple[str, Path]:
        calls.append((path, name, audit_sink))
        return ("store", path)

    monkeypatch.setattr(runner_mod, "AccountsStore", fake_store_cls)
    for name in (
        "AccountsEnterpriseStore",
        "AccountsEnterpriseLinks",
        "EnterpriseHttp",
        "EnterpriseProvider",
        "AccountsEnterpriseRecheck",
    ):
        monkeypatch.setattr(runner_mod, name, lambda *a, tag=name: (tag, *a))

    sink = [].append
    runner = AccountsEnterpriseRecheckRunner(_fake_store(tmp_path, audit_sink=sink), [].append)
    links = (
        "AccountsEnterpriseLinks",
        ("AccountsEnterpriseStore", ("store", tmp_path / "db.sqlite3")),
    )
    provider = ("EnterpriseProvider", ("EnterpriseHttp", AccountsEnterpriseFlow.airgapped))
    assert runner.build() == ("AccountsEnterpriseRecheck", links, provider)
    assert calls == [(tmp_path / "db.sqlite3", "node-a", sink)]


def test_run_ticks_each_wake_interval_and_respects_pre_set_stop(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    logs, waits, ticks = [], [], []
    outcomes = iter([False, False, True])
    runner = AccountsEnterpriseRecheckRunner(_fake_store(tmp_path), logs.append)
    monkeypatch.setattr(runner, "build", lambda: SimpleNamespace(tick=lambda: ticks.append(1)))
    monkeypatch.setattr(runner.stop, "wait", lambda t: (waits.append(t), next(outcomes))[1])
    runner.run()
    assert (waits, ticks, logs) == ([WAKE_S, WAKE_S, WAKE_S], [1, 1], [])
    stopped = AccountsEnterpriseRecheckRunner(_fake_store(tmp_path), logs.append)
    monkeypatch.setattr(stopped, "build", lambda: SimpleNamespace(tick=lambda: ticks.append(1)))
    stopped.stop.set()
    stopped.run()
    assert ticks == [1, 1]


def test_run_logs_exception_type_only_and_propagates_base_exception(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    logs: list[str] = []
    outcomes = iter([False, False, False, True])
    items = iter([RuntimeError("secret-token"), _TickFailureError("detail"), None])

    def tick() -> None:
        if (err := next(items)) is not None:
            raise err

    runner = AccountsEnterpriseRecheckRunner(_fake_store(tmp_path), logs.append)
    monkeypatch.setattr(runner, "build", lambda: SimpleNamespace(tick=tick))
    monkeypatch.setattr(runner.stop, "wait", lambda _t: next(outcomes))
    runner.run()
    assert logs == ["enterprise re-check: RuntimeError", "enterprise re-check: _TickFailureError"]

    def fatal_tick() -> None:
        raise _FatalSignal

    monkeypatch.setattr(runner.stop, "wait", lambda _t: False)
    monkeypatch.setattr(runner, "build", lambda: SimpleNamespace(tick=fatal_tick))
    with pytest.raises(_FatalSignal):
        runner.run()


def test_start_launches_daemon_thread_and_stops_cleanly(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    seen: list[str] = []
    runner = AccountsEnterpriseRecheckRunner(_fake_store(tmp_path), [].append)
    monkeypatch.setattr(runner_mod, "WAKE_S", 0.0)
    monkeypatch.setattr(
        runner,
        "build",
        lambda: SimpleNamespace(
            tick=lambda: (seen.append(threading.current_thread().name), runner.stop.set())
        ),
    )
    runner.start()
    assert runner.thread is not None and runner.thread.daemon is True
    assert runner.thread.name == "enterprise-recheck"
    runner.thread.join(timeout=2.0)
    assert not runner.thread.is_alive() and seen == ["enterprise-recheck"]


def test_run_survives_a_failed_build_and_ticks_once_the_store_opens(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A store that is busy or unreadable at startup must not end the re-check for good."""
    logs: list[str] = []
    ticks: list[int] = []
    builds = iter([OSError("database is locked"), SimpleNamespace(tick=lambda: ticks.append(1))])

    def build() -> SimpleNamespace:
        item = next(builds)
        if isinstance(item, Exception):
            raise item
        return item

    outcomes = iter([False, False, True])
    runner = AccountsEnterpriseRecheckRunner(_fake_store(tmp_path), logs.append)
    monkeypatch.setattr(runner, "build", build)
    monkeypatch.setattr(runner.stop, "wait", lambda _t: next(outcomes))
    runner.run()
    assert logs == ["enterprise re-check: OSError"]
    assert ticks == [1]
