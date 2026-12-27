"""`ragon-admin night every add|list|drop` through the real parser into the real automation store.

Nothing of Night Shift is stubbed: the argv goes through `run_cli`, the argparse tree, the
shorthand rewrite and `NightShiftAutomations`, which writes `automation.toml` files under a
temporary Codex home. The files are parsed back as TOML.
"""

import json
import sys
import tomllib

import pytest

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController as Cli
from dreamference.night_shift import NightShiftQueue

pytestmark = pytest.mark.skipif(
    sys.platform != "linux", reason="Linux schedules through automations"
)


@pytest.fixture
def home(tmp_path, monkeypatch):
    night = tmp_path / "codex-home" / "night"
    night.mkdir(parents=True)
    repo = tmp_path / "repo"
    repo.mkdir()
    monkeypatch.setattr(NightShiftQueue, "night_dir", classmethod(lambda cls: night))
    monkeypatch.chdir(repo)
    return night.parent


def _run(tmp_path, *argv):
    with pytest.raises(SystemExit) as stop:
        Cli.run_cli(["--config", str(tmp_path / "d.toml"), "night", "every", *argv])
    return stop.value.code


def _automation_files(home):
    return sorted(home.glob("automations/*/automation.toml"))


def test_add_list_drop_roundtrip_writes_a_parseable_template(home, tmp_path, capsys):
    assert _run(tmp_path, "--days", "mon,wed", "fix", "the", "flaky", "test") == 0
    out = capsys.readouterr().out
    files = _automation_files(home)
    assert len(files) == 1
    template_id = files[0].parent.name
    automation = tomllib.loads(files[0].read_text())
    assert automation["prompt"] == "fix the flaky test"
    assert automation["rrule"] == "FREQ=WEEKLY;BYDAY=MO,WE;BYHOUR=20;BYMINUTE=0"
    assert automation["status"] == "ACTIVE"
    sidecar = tomllib.loads((home / "ragon-automations" / template_id / "ragon.toml").read_text())
    assert (sidecar["kind"], sidecar["role"]) == ("night", "template")
    assert template_id in out

    assert _run(tmp_path, "list") == 0
    listed = [json.loads(line) for line in capsys.readouterr().out.splitlines()]
    assert len(listed) == 1
    assert listed[0]["id"] == template_id
    assert listed[0]["days"] == ["mon", "wed"]

    assert _run(tmp_path, "drop", template_id) == 0
    assert _automation_files(home) == []
    assert _run(tmp_path, "drop", template_id) == 1


def test_the_store_refuses_the_integer_days_value_the_old_mock_test_passed(home):
    from dreamference.night_shift import NightShiftAutomations

    with pytest.raises(ValueError, match="comma-separated"):
        NightShiftAutomations.add_template(home, home.parent / "repo", "t", "days", 3)


def test_a_bad_weekday_list_is_reported_and_writes_nothing(home, tmp_path, capsys):
    assert _run(tmp_path, "--days", "funday", "task") == 1
    assert "❌" in capsys.readouterr().out
    assert _automation_files(home) == []


def test_every_cadence_flag_lands_in_the_store(home, tmp_path):
    for flags in (["--daily"], ["--weekly", "fri"], ["--every", "3"], ["--monthly", "15"]):
        assert _run(tmp_path, *flags, "t") == 0
    assert len(_automation_files(home)) == 4
