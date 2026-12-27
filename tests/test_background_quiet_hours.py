"""Background quiet hours (admin UI spec RQ-62.2): no indexing, Night Shift or benchmark start inside."""

from datetime import UTC, datetime, time, timedelta, timezone
from pathlib import Path
from subprocess import TimeoutExpired
from unittest.mock import patch

import pytest

from dreamference.admin.runner import AdminRunner
from dreamference.cli.monitor_command import MonitorCommand
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.context_engine import ContextEngine
from dreamference.night_shift import (
    BackgroundQuietHours,
    NightShiftRunner,
    NightShiftSettings,
    background_quiet_hours,
)
from dreamference.night_shift.background_quiet_hours import KINDS
from dreamference.node.node_identity import NodeIdentity
from dreamference.swe_bench import SweBenchRunner, swe_bench_settings
from dreamference.swe_bench.swe_bench_command import SweBenchCommand
from dreamference.swe_bench.swe_bench_evaluator import SweBenchEvaluator
from dreamference.swe_bench.swe_bench_harness import SweBenchHarness


def _config(tmp_path: Path, span: str | None) -> Path:
    path = tmp_path / "dreamference.toml"
    path.write_text(
        "" if span is None else f'[background]\nquiet_hours = "{span}"\n', encoding="utf-8"
    )
    return path


def _at(hour: int, minute: int = 0) -> datetime:
    return datetime(2026, 12, 4, hour, minute, tzinfo=UTC)


def test_parse_accepts_a_span_and_rejects_the_rest() -> None:
    assert BackgroundQuietHours.parse("22:00-06:30") == (time(22), time(6, 30))
    for bad in (
        None,
        "",
        "22:00",
        "x-y",
        "10:00-10:00",
        5,
        "22:00Z-06:00",
        "2200-0600",
        "22:00+00:00-06:00",
        "22:00:30-06:00:30",
        "24:00-06:00",
    ):
        assert BackgroundQuietHours.parse(bad) is None


def test_a_span_that_wraps_midnight() -> None:
    span = (time(22), time(6))
    assert BackgroundQuietHours.contains(span, _at(22))
    assert BackgroundQuietHours.contains(span, _at(23).astimezone(timezone(timedelta(hours=8))))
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


@pytest.fixture
def node_config(tmp_path, monkeypatch):
    path = tmp_path / "node" / "config.toml"
    path.parent.mkdir()
    monkeypatch.setattr(ConfigPathResolver, "user_path", lambda: path)
    return path


@pytest.fixture
def clock(monkeypatch):
    with patch.object(background_quiet_hours, "datetime", wraps=datetime) as fake:
        fake.now.return_value = _at(23)
        yield fake.now


def test_the_node_file_wins_over_the_workspace_and_override(tmp_path, node_config, monkeypatch):
    monkeypatch.chdir(tmp_path)
    local_file = _config(tmp_path, "10:00-11:00")
    monkeypatch.setenv("DREAMFERENCE_CONFIG_PATH", str(local_file))
    node_config.write_text('[background]\nquiet_hours = "22:00-06:00"\n', encoding="utf-8")
    assert BackgroundQuietHours.refusal("index", _at(23))
    assert not BackgroundQuietHours.refusal("index", _at(10))


@pytest.mark.parametrize(
    "config",
    [
        '[background]\nquiet_hours = "22:00Z-06:00"',
        "[broken",
        '[background]\nquiet_hours = "22:00-06:00"',
    ],
)
def test_all_real_start_paths_refuse_before_work(tmp_path, node_config, clock, config):
    node_config.write_text(config, encoding="utf-8")
    engine = ContextEngine(workspace_root=str(tmp_path))
    with (
        patch.object(engine, "collect_files") as collect,
        patch.object(NightShiftRunner, "host_refusal") as admit,
        patch.object(SweBenchRunner, "smoke_passed") as smoke,
    ):
        assert NightShiftRunner.run(night_dir=tmp_path, settings=NightShiftSettings({})) == 0
        assert SweBenchRunner.run() == 1
        with pytest.raises(PermissionError, match="background quiet hours"):
            engine.index_workspace(force_reindex=True)
    collect.assert_not_called()
    admit.assert_not_called()
    smoke.assert_not_called()


def test_benchmark_smoke_rechecks_admission_before_grading(node_config, clock, capsys):
    node_config.write_text('[background]\nquiet_hours = "22:00-06:00"', encoding="utf-8")
    clock.return_value = _at(21, 59)

    def installed_version():
        clock.return_value = _at(22)
        return swe_bench_settings.HARNESS_VERSION

    with (
        patch.object(SweBenchHarness, "rows", return_value=[{}]),
        patch.object(SweBenchHarness, "installed_version", side_effect=installed_version),
        patch.object(SweBenchEvaluator, "validate") as grade,
        patch.object(SweBenchRunner, "run") as run,
    ):
        assert SweBenchCommand.smoke() == 1
    grade.assert_not_called()
    run.assert_not_called()
    assert "background quiet hours" in capsys.readouterr().out


def test_index_refresh_is_skipped_inside_the_hours(node_config, clock, tmp_path):
    node_config.write_text('[background]\nquiet_hours = "22:00-06:00"', encoding="utf-8")
    notes: list[str] = []
    with (
        patch.object(NightShiftRunner.index, "executable", return_value="code"),
        patch.object(NightShiftRunner.index, "refresh") as refresh,
    ):
        NightShiftRunner.refresh_indexes(
            [{"repo": str(tmp_path)}], NightShiftSettings({}), _at(23), notes
        )
    refresh.assert_not_called()
    assert any("not refreshed" in n for n in notes)


def test_night_shift_rechecks_after_waiting_for_idle(node_config, clock, tmp_path, capsys):
    node_config.write_text('[background]\nquiet_hours = "22:00-06:00"', encoding="utf-8")
    clock.return_value = _at(21, 59)

    def wait(*args):
        clock.return_value = _at(22)

    with (
        patch.object(NightShiftRunner, "pending_tasks", return_value=[{"id": "test"}]),
        patch.object(NightShiftRunner.host, "served_model", return_value=("model", 65536)),
        patch.object(NightShiftRunner.host, "metrics", return_value={}),
        patch.object(NightShiftRunner.host, "host_safety_ok", return_value=True),
        patch.object(NightShiftRunner.host, "mem_available_bytes", return_value=100 << 30),
        patch.object(NightShiftRunner.host, "heavy_jobs", return_value=[]),
        patch.object(NightShiftRunner, "wait_for_idle", side_effect=wait) as idle,
        patch.object(NightShiftRunner, "schedule") as schedule,
        patch.object(NightShiftRunner, "_write_report", return_value=tmp_path / "report"),
    ):
        assert (
            NightShiftRunner.run(
                night_dir=tmp_path,
                settings=NightShiftSettings({}),
                ragon_bin="ragon",
                vllm_host="local",
            )
            == 0
        )
    idle.assert_called_once()
    schedule.assert_not_called()
    assert "background quiet hours" in capsys.readouterr().out


def test_energy_runner_reads_and_changes_only_the_selected_node(node_config, monkeypatch):
    node_config.write_text(
        '[night]\nwindow = "01:00-07:00"\n[background]\nother = true\n', encoding="utf-8"
    )
    monkeypatch.setattr(NodeIdentity, "read", lambda: "node-1")
    show = {"action": "energy.show", "inputs": {"node": "node-1", "period": "7d"}}
    save = {
        "action": "quiet-hours.set",
        "inputs": {"node": "node-1", "from": "22:00", "to": "06:00"},
    }
    answer = AdminRunner.run(save, airgapped=False)
    assert answer["ok"] and "Clear quiet hours" in answer["summary"]
    assert BackgroundQuietHours.read() == (time(22), time(6))

    with (
        patch.object(MonitorCommand, "executable", return_value="/mock/monitor"),
        patch("dreamference.admin.runner.subprocess.run") as monitor,
    ):
        monitor.return_value.stdout = (
            '{"current":{"ts":123,"watts":null,"temp_c":51},'
            '"series":[{"ts":60,"watts":0,"temp_c":null}],'
            '"energy_per_day":[{"day":0,"estimated_wh":71}]}'
        )
        answer = AdminRunner.run(show, airgapped=False)
        monitor.assert_called_once_with(
            ["/mock/monitor", "metrics", "--days", "7"],
            capture_output=True,
            text=True,
            check=True,
            timeout=10,
        )
    assert answer["ok"]
    assert answer["fields"] == {
        "current": {"ts": 123, "watts": None, "temp_c": 51},
        "series": [{"ts": 60, "watts": 0, "temp_c": None}],
        "energy_per_day": [{"day": 0, "estimated_wh": 71}],
        "quiet_hours": {"from": "22:00", "to": "06:00"},
    }
    save["inputs"]["node"] = "node-2"
    assert not AdminRunner.run(save, airgapped=False)["ok"]
    assert BackgroundQuietHours.read() == (time(22), time(6))
    save["inputs"].update(node="node-1", **{"from": "00:00", "to": "00:00"})
    answer = AdminRunner.run(save, airgapped=False)
    assert answer["ok"] and "To undo, set 22:00-06:00 UTC" in answer["summary"]
    assert BackgroundQuietHours.read() is None
    assert "[night]" in node_config.read_text(
        encoding="utf-8"
    ) and "other = true" in node_config.read_text(encoding="utf-8")


@pytest.mark.parametrize("monitor_binary", [None, "/mock/monitor"])
def test_quiet_hours_load_and_clear_with_telemetry_unavailable(
    node_config, monkeypatch, monitor_binary
):
    node_config.write_text('[background]\nquiet_hours = "22:00-06:00"', encoding="utf-8")
    monkeypatch.setattr(NodeIdentity, "read", lambda: "node-1")
    show = {"action": "energy.show", "inputs": {"node": "node-1", "period": "24h"}}
    clear = {
        "action": "quiet-hours.set",
        "inputs": {"node": "node-1", "from": "00:00", "to": "00:00"},
    }
    with (
        patch.object(MonitorCommand, "executable", return_value=monitor_binary),
        patch(
            "dreamference.admin.runner.subprocess.run", side_effect=TimeoutExpired("metrics", 10)
        ),
    ):
        answer = AdminRunner.run(show, airgapped=False)
        assert answer["ok"]
        assert answer["fields"] == {
            "quiet_hours": {"from": "22:00", "to": "06:00"},
            "telemetry_unavailable": True,
            "telemetry_reason_code": "no_telemetry",
        }
        answer = AdminRunner.run(clear, airgapped=False)
        assert answer["ok"] and "To undo, set 22:00-06:00 UTC" in answer["summary"]
        assert AdminRunner.run(show, airgapped=False)["fields"]["quiet_hours"] is None
