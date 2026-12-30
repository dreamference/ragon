"""Unit tests for dreamference.hardware.adapter_train_run."""

import json
import sys
from pathlib import Path

import pytest

from dreamference.hardware import adapter_train_run as atr
from dreamference.hardware.adapter_train_run import AdapterTrainRun


@pytest.fixture(autouse=True)
def home(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """Point the home folder at tmp_path."""
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("USERPROFILE", str(tmp_path))  # where Windows looks for the home folder
    return tmp_path


@pytest.mark.parametrize("name", ["", "-a", ".a", "a/b", "a b", "x" * 65])
def test_bad_names_are_refused(name: str) -> None:
    with pytest.raises(ValueError, match="not a usable run name"):
        AdapterTrainRun(name)


@pytest.mark.parametrize("name", ["a", "run-1.2_x", "x" * 64])
def test_good_names_are_accepted(name: str) -> None:
    assert AdapterTrainRun(name).name == name


def test_directory_is_under_home(home: Path) -> None:
    run = AdapterTrainRun("node-a")
    assert run.directory == home / ".local/share/dreamference/adapters/train/node-a"
    assert AdapterTrainRun.root() == run.directory.parent


def test_state_is_empty_without_file() -> None:
    assert AdapterTrainRun("node-a").state() == {"done": [], "consented": [], "left_node": []}


@pytest.mark.parametrize("text", ["{not json", "[1, 2]", '"x"'])
def test_state_ignores_unreadable_files(text: str) -> None:
    run = AdapterTrainRun("node-a")
    run.directory.mkdir(parents=True)
    (run.directory / atr.STATE_FILE).write_text(text, encoding="utf-8")
    assert run.state()["done"] == []


def test_state_drops_unknown_stages() -> None:
    run = AdapterTrainRun("node-a")
    run.directory.mkdir(parents=True)
    raw = {"done": ["data", "bogus"], "consented": [1], "left_node": [{"host": "h"}]}
    (run.directory / atr.STATE_FILE).write_text(json.dumps(raw), encoding="utf-8")
    assert run.state() == {"done": ["data"], "consented": ["1"], "left_node": [{"host": "h"}]}


def test_mark_done_is_idempotent_and_drives_next_stage() -> None:
    run = AdapterTrainRun("node-a")
    assert run.next_stage() == "data"
    run.mark_done("data")
    run.mark_done("data")
    assert run.state()["done"] == ["data"]
    assert run.next_stage() == "generate"
    for stage in atr.STAGES:
        run.mark_done(stage)
    assert run.next_stage() is None
    if sys.platform != "win32":  # Windows has no POSIX mode bits.
        assert (run.directory.stat().st_mode & 0o777) == 0o700


def test_consent_and_upload_are_recorded() -> None:
    run = AdapterTrainRun("node-a")
    run.record_consent("trainer.example.invalid")
    run.record_consent("trainer.example.invalid")
    run.record_upload("trainer.example.invalid", "data.jsonl 10 B")
    state = run.state()
    assert state["consented"] == ["trainer.example.invalid"]
    assert state["left_node"] == [{"host": "trainer.example.invalid", "what": "data.jsonl 10 B"}]


def test_write_config_round_trips() -> None:
    run = AdapterTrainRun("node-a")
    run.write_config({"epochs": 3})
    text = (run.directory / atr.CONFIG_FILE).read_text(encoding="utf-8")
    assert json.loads(text) == {"epochs": 3}
    assert text.endswith("\n")


def test_write_config_keeps_the_eval_hosts_and_nothing_else_of_an_old_file() -> None:
    run = AdapterTrainRun("node-a")
    run.write_config({"epochs": 3})
    path = run.directory / atr.CONFIG_FILE
    hosts = {"base": "http://base", "adapter": "http://adapter"}
    old = {"epochs": 3, "eval_hosts": hosts, "eval_attempts": 1}
    path.write_text(json.dumps(old), encoding="utf-8")
    run.write_config({"epochs": 4})
    assert json.loads(path.read_text(encoding="utf-8")) == {"epochs": 4, "eval_hosts": hosts}


@pytest.mark.parametrize("text", ["{", "[1]"], ids=["broken", "a-list"])
def test_write_config_replaces_a_file_that_is_no_recipe(text: str) -> None:
    run = AdapterTrainRun("node-a")
    run.write_config({})
    path = run.directory / atr.CONFIG_FILE
    path.write_text(text, encoding="utf-8")
    run.write_config({"epochs": 3})
    assert json.loads(path.read_text(encoding="utf-8")) == {"epochs": 3}


def test_stage_classes_cover_every_stage() -> None:
    assert set(atr.STAGE_CLASSES) == set(atr.STAGES)


def test_estimate_defaults() -> None:
    est = AdapterTrainRun.estimate(1000)
    assert est["tokens"] == 2 * atr.TOKENS_PER_EPOCH_CAP
    assert est["tokens_per_second"] == atr.DEFAULT_TOKENS_PER_SECOND
    assert est["gpu_hours"] == pytest.approx(est["tokens"] / 225.0 / 3600)


def test_estimate_small_set_rate_and_budget() -> None:
    assert AdapterTrainRun.estimate(10, epochs=1)["tokens"] == 10 * atr.TOKENS_PER_TRAJECTORY
    est = AdapterTrainRun.estimate(1000, tokens_per_second=100.0, budget_hours=1.0)
    assert est["tokens"] == 360_000.0
    assert est["gpu_hours"] == pytest.approx(1.0)
