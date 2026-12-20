"""Tests for 0.9.11 hosts without POSIX user ids in the SWE-bench container commands."""

from __future__ import annotations

import os
import subprocess
import threading
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import pytest

from dreamference.swe_bench import swe_bench_instance_run as run_module
from dreamference.swe_bench.swe_bench_docker import SweBenchDocker
from dreamference.swe_bench.swe_bench_image_builder import SweBenchImageBuilder

Run = run_module.SweBenchInstanceRun


def _recording_docker(monkeypatch: pytest.MonkeyPatch) -> list[list[str]]:
    calls: list[list[str]] = []

    def fake(cls: Any, args: list[str], **kwargs: Any) -> subprocess.CompletedProcess:
        calls.append(list(args))
        return subprocess.CompletedProcess(args, 0, "", "")

    monkeypatch.setattr(SweBenchDocker, "run", classmethod(fake))
    return calls


def _start(tmp_path: Path, user: str, monkeypatch: pytest.MonkeyPatch) -> list[str]:
    calls = _recording_docker(monkeypatch)
    monkeypatch.setattr(SweBenchDocker, "image_path", classmethod(lambda cls, image: "/usr/bin"))
    run = object.__new__(Run)
    run.stop_event = threading.Event()
    run.container = "box"
    run.scratch = tmp_path / "scratch"
    run.log_path = tmp_path / "logs" / "run.log"
    run.store = SimpleNamespace(name="r1")
    run.image = "img:1"
    run.base_commit = "abc"
    run.model_url = "http://127.0.0.1:1"
    run.extra_env = {}
    run.extra_mounts = []
    run.hooks = []
    run.code_index = None
    run.runtime_dir = tmp_path / "runtime"
    run.settings = SimpleNamespace(task_memory="8g", task_cpus=2)
    run.user = user
    assert run._start_container() is None
    return next(c for c in calls if c[0] == "run")


def test_start_container_passes_the_user_when_the_host_has_ids(tmp_path, monkeypatch) -> None:
    command = _start(tmp_path, "1234:5678", monkeypatch)
    assert command[command.index("--user") + 1] == "1234:5678"


def test_start_container_omits_user_when_the_host_has_no_ids(tmp_path, monkeypatch) -> None:
    command = _start(tmp_path, "", monkeypatch)
    assert "--user" not in command and "--memory" in command


def test_agent_check_uses_a_fixed_user_when_the_host_has_no_ids(monkeypatch) -> None:
    calls = _recording_docker(monkeypatch)
    monkeypatch.delattr(os, "getuid", raising=False)
    monkeypatch.setattr(SweBenchImageBuilder, "test_command", classmethod(lambda cls, s: "pytest"))
    monkeypatch.setattr(SweBenchImageBuilder, "apply_patches", classmethod(lambda c, r, n, u: None))
    SweBenchImageBuilder.agent_check({"eval_script": "x"}, "img:1", "/usr/bin")
    test_run = next(c for c in calls if c[0] == "exec" and "bash" in c)
    assert test_run[test_run.index("-u") + 1] == "1000:1000"


def test_agent_check_uses_the_host_ids_when_present(monkeypatch) -> None:
    calls = _recording_docker(monkeypatch)
    monkeypatch.setattr(os, "getuid", lambda: 4321, raising=False)
    monkeypatch.setattr(os, "getgid", lambda: 8765, raising=False)
    monkeypatch.setattr(SweBenchImageBuilder, "test_command", classmethod(lambda cls, s: "pytest"))
    monkeypatch.setattr(SweBenchImageBuilder, "apply_patches", classmethod(lambda c, r, n, u: None))
    SweBenchImageBuilder.agent_check({"eval_script": "x"}, "img:1", "/usr/bin")
    test_run = next(c for c in calls if c[0] == "exec" and "bash" in c)
    assert test_run[test_run.index("-u") + 1] == "4321:8765"
