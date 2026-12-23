"""Gaps left by the earlier misc passes: the swe-bench subcommand table and the config write mode."""

from __future__ import annotations

import argparse
import os
import stat
from pathlib import Path
from unittest import mock

import pytest

from dreamference.config.config_file_storage_manager import ConfigFileStorageManager
from dreamference.swe_bench import swe_bench_command
from dreamference.swe_bench.swe_bench_command import SweBenchCommand


def test_dispatch_table_names_every_subcommand_of_the_usage_line() -> None:
    names = set(SweBenchCommand._dispatch_table())
    advertised = swe_bench_command.USAGE.split("{")[1].split("}")[0].split(",")
    assert names == set(advertised)


@pytest.mark.parametrize("command", [None, "bogus", ""])
def test_unknown_or_missing_subcommand_prints_usage_and_returns_2(command, capsys) -> None:
    said: list[str] = []
    with mock.patch.object(SweBenchCommand, "_say", side_effect=said.append):
        code = SweBenchCommand.dispatch(argparse.Namespace(swe_bench_command=command))
    assert code == 2
    assert said == [swe_bench_command.USAGE]


def test_run_refuses_a_refine_version_without_refine() -> None:
    args = argparse.Namespace(swe_bench_command="run", refine_version="v2", refine=False)
    said: list[str] = []
    with (
        mock.patch.object(SweBenchCommand, "_say", side_effect=said.append),
        mock.patch.object(swe_bench_command.SweBenchRunner, "run") as runner,
    ):
        assert SweBenchCommand.dispatch(args) == 2
    runner.assert_not_called()
    assert "--refine-version" in said[0]


def test_status_and_clean_route_with_their_arguments() -> None:
    with mock.patch.object(SweBenchCommand, "status", return_value=7) as status:
        assert SweBenchCommand.dispatch(argparse.Namespace(swe_bench_command="status")) == 7
    status.assert_called_once_with()
    args = argparse.Namespace(swe_bench_command="clean", run="r1", images=True)
    with mock.patch.object(SweBenchCommand, "clean", return_value=3) as clean:
        assert SweBenchCommand.dispatch(args) == 3
    clean.assert_called_once_with("r1", True)


def test_eval_passes_the_test_hunk_filter_only_when_asked() -> None:
    base = {"swe_bench_command": "eval", "run": "r", "remove_images": False, "image_chunk": 4}
    with mock.patch.object(SweBenchCommand, "evaluate", return_value=0) as evaluate:
        SweBenchCommand.dispatch(argparse.Namespace(**base, drop_test_hunks=False))
        SweBenchCommand.dispatch(argparse.Namespace(**base, drop_test_hunks=True))
    assert evaluate.call_args_list[0].args == ("r", None, False, 4)
    assert evaluate.call_args_list[1].args[1] is swe_bench_command.DROP_TEST_HUNKS


def test_list_commands_go_through_dispatch_lists() -> None:
    for name in ("shard", "merge", "build-images", "pin-images"):
        with mock.patch.object(SweBenchCommand, "dispatch_lists", return_value=5) as lists:
            # The table holds the bound method at call time, so patch before building it.
            assert SweBenchCommand.dispatch(argparse.Namespace(swe_bench_command=name)) == 5
        lists.assert_called_once()


@pytest.mark.skipif(os.name == "nt", reason="POSIX modes")
@pytest.mark.parametrize("with_fchmod", [True, False])
def test_saving_a_config_keeps_the_file_mode_with_or_without_fchmod(
    tmp_path: Path, monkeypatch, with_fchmod: bool
) -> None:
    path = tmp_path / "config.json"
    path.write_text("{}")
    path.chmod(0o600)
    if not with_fchmod:
        monkeypatch.delattr(os, "fchmod")
    ConfigFileStorageManager.save_config_dict(path, {"a": 1})
    assert stat.S_IMODE(path.stat().st_mode) == 0o600
    assert ConfigFileStorageManager.load_config_dict(path) == {"a": 1}
    assert list(tmp_path.glob(".*.tmp")) == []


@pytest.mark.skipif(os.name == "nt", reason="POSIX modes")
def test_a_failed_chmod_without_fchmod_leaves_the_old_file_and_no_staging(
    tmp_path: Path, monkeypatch
) -> None:
    path = tmp_path / "config.json"
    path.write_text('{"old": true}')
    path.chmod(0o640)
    monkeypatch.delattr(os, "fchmod")
    with (
        mock.patch.object(Path, "chmod", side_effect=PermissionError("no")),
        pytest.raises(PermissionError),
    ):
        ConfigFileStorageManager.save_config_dict(path, {"new": 1})
    assert path.read_text() == '{"old": true}'
    assert list(tmp_path.glob(".*.tmp")) == []


def test_saving_a_new_file_without_fchmod_does_not_chmod(tmp_path: Path, monkeypatch) -> None:
    monkeypatch.delattr(os, "fchmod", raising=False)
    path = tmp_path / "fresh.json"
    ConfigFileStorageManager.save_config_dict(path, {"b": 2})
    assert ConfigFileStorageManager.load_config_dict(path) == {"b": 2}
