"""The cause of a failed `server start`, as the Admin server page reads it (rival-study R3)."""

from __future__ import annotations

import os
import subprocess
import sys
from unittest import mock

import pytest

from dreamference.admin import start_failure
from dreamference.admin.jobs import AdminJobs
from dreamference.admin.runner import AdminRunner


@pytest.mark.parametrize(
    ("text", "cause"),
    [
        ("docker: Bind for 0.0.0.0:8000 failed: port is already allocated", "port"),
        ("OSError: [Errno 98] Address already in use", "port"),
        ("Not enough memory to start ragon-serve.\n   Missing: 3.20 GB", "memory"),
        ("torch.OutOfMemoryError: CUDA out of memory.", "memory"),
        ("CUDA error: all CUDA-capable devices are busy or unavailable", "gpu"),
        ("the GPU lock is held by a benchmark", "gpu"),
        ("model loaded", None),
        ("", None),
    ],
)
def test_the_cause_comes_from_the_start_output(text, cause):
    assert start_failure.classify(text) == cause


def test_only_the_tail_of_a_long_log_counts():
    old = "port is already allocated\n" + "x" * (start_failure.TAIL_BYTES + 10)
    assert start_failure.classify(old) is None


@pytest.fixture
def failed_start(monkeypatch, tmp_path):
    from dreamference.node.node_advertiser import NodeAdvertiser

    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setattr(NodeAdvertiser, "model_port", lambda: 9123)
    monkeypatch.setattr(
        "dreamference.admin.start_failure.docker_events",
        lambda argv, **kw: "",
    )

    def make(text, state="failed", inputs=None):
        record = AdminJobs.create(
            "11111111-1111-4111-8111-111111111111",
            "server.start",
            inputs or {},
            {"id": "a", "username": "a"},
        )
        (AdminJobs.job_dir(record["id"]) / "log.txt").write_text(text)
        record.update(state=state)
        AdminJobs.write(record)
        return record

    return make


def _logs():
    return AdminRunner.run(
        {"action": "server.logs", "inputs": {"lines": 10}}, platform="linux", airgapped=False
    )["fields"]


def test_server_logs_name_the_cause_of_the_newest_failed_start(failed_start):
    failed_start("bind: address already in use\nsecret-looking-line")
    fields = _logs()
    assert fields["failure"] == "port"
    assert "secret-looking-line" not in repr(fields)


def test_a_start_that_did_not_fail_names_no_cause(failed_start):
    failed_start("port is already allocated", state="done")
    assert "failure" not in _logs()


def test_an_unreadable_cause_stays_unnamed(failed_start):
    failed_start("exit 1")
    assert "failure" not in _logs()


def _server_args(**more):
    from dreamference.hardware.model_matrix_registry import DEFAULT_MODEL_ALIAS, QWEN38_RAGON_IMAGE
    from dreamference.vllm_server.vllm_server_manager import VLLMServerManager
    from tests.test_ragon_serve_engine import split_at_image

    # Building the command asks for a Docker daemon, which a macOS host need not have.
    with mock.patch.object(VLLMServerManager, "is_docker_available", return_value=True):
        command = VLLMServerManager().build_launch_command(
            model=DEFAULT_MODEL_ALIAS, engine="ragon", **more
        )
    return split_at_image(command, QWEN38_RAGON_IMAGE)[1]


def test_the_retry_without_a_drafter_leaves_the_drafter_out():
    assert "--draft" in _server_args()
    assert "--draft" not in _server_args(no_draft=True)


def test_the_retry_with_a_smaller_context_passes_it_to_the_engine():
    args = _server_args(max_model_len=8192)
    assert args[args.index("--max-context") + 1] == "8192"


def test_the_start_command_takes_both_retry_flags():
    from dreamference.admin.runner import AdminRunner

    text = AdminRunner.show_command(
        "server.start", {"maxContext": 8192, "noDraft": True, "port": 9124}
    )
    assert "--max-context 8192" in text and "--no-draft" in text and "--port 9124" in text


def test_a_bare_busy_device_message_is_not_a_gpu_cause():
    assert start_failure.classify("open /dev/sda: device or resource busy") is None
    assert start_failure.classify("cuda: open /dev/nvidia0: device or resource busy") == "gpu"


def test_an_oom_event_names_memory_when_the_log_names_no_cause(failed_start, monkeypatch):
    failed_start("exit 1")
    monkeypatch.setattr(
        "dreamference.admin.start_failure.docker_events",
        lambda argv, **kw: "dreamference-vllm-9123 oom\n",
    )
    assert _logs()["failure"] == "memory"


@pytest.mark.parametrize(
    ("text", "cause"),
    [
        ("CUDA error: all CUDA-capable devices are busy or unavailable", "gpu"),
        ("Not enough memory to start ragon-serve.", "memory"),
    ],
)
def test_server_logs_name_gpu_and_memory_end_to_end(failed_start, text, cause):
    failed_start(text)
    assert _logs()["failure"] == cause


def _stubbed_start(monkeypatch, **start):

    from dreamference.hardware.model_matrix_registry import DEFAULT_MODEL_ALIAS
    from dreamference.vllm_server.vllm_server_manager import VLLMServerManager
    from tests.test_ragon_serve_engine import _stub_start

    mgr = VLLMServerManager()
    _stub_start(monkeypatch, mgr, {})
    seen: dict = {}

    def plan(image, model, recipe):
        seen["plan_recipe"] = recipe
        return {"sessions": 3, "batch": 3, "max_context": 262144, "planned_bytes": 82_400_000_000}

    def launch(**kwargs):
        seen["launch"] = kwargs

    monkeypatch.setattr(mgr, "ragon_serve_plan", plan)
    monkeypatch.setattr(mgr, "build_launch_command", launch)
    with pytest.raises(TypeError):  # the launch is stubbed to give no command
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=True, engine="ragon", **start)
    return seen


def test_start_server_sizes_and_launches_the_smaller_context_without_the_drafter(monkeypatch):
    seen = _stubbed_start(monkeypatch, max_context=8192, no_draft=True)
    assert seen["plan_recipe"]["max_model_len"] == 8192
    assert "speculative_config" not in seen["plan_recipe"]
    assert seen["launch"]["max_model_len"] == 8192 and seen["launch"]["no_draft"] is True


def test_start_server_without_the_retry_inputs_changes_nothing(monkeypatch):
    seen = _stubbed_start(monkeypatch)
    assert seen["plan_recipe"]["max_model_len"] != 8192
    assert "speculative_config" in seen["plan_recipe"]
    assert seen["launch"]["max_model_len"] is None and seen["launch"]["no_draft"] is False


def test_failed_context_survives_an_unavailable_events_probe(failed_start, monkeypatch):
    def offline(*args, **kwargs):
        raise subprocess.TimeoutExpired("docker", 5)

    failed_start("out of memory", inputs={"maxContext": 8192})
    monkeypatch.setattr(start_failure, "docker_events", offline)
    assert _logs() == {"failure": "memory", "failed_context": 8192}


def test_read_only_the_log_tail_at_the_descriptor(failed_start, monkeypatch):
    limit = start_failure.TAIL_BYTES
    text = "port is already allocated" + " " * limit + "out of memory"
    failed_start(text)
    reads = []
    pread = os.pread

    def track(fd, size, offset):
        reads.append((size, offset))
        return pread(fd, size, offset)

    monkeypatch.setattr(os, "pread", track)
    assert _logs()["failure"] == "memory"
    assert reads == [(limit, len(text) - limit)]


def test_skip_a_replaced_log(failed_start, tmp_path):
    record = failed_start("")
    log = AdminJobs.job_dir(record["id"]) / "log.txt"
    target = tmp_path / "outside"
    target.write_text("out of memory")
    log.unlink()
    log.symlink_to(target)
    assert "failure" not in _logs()


def test_default_start_uses_the_effective_engine_plan(failed_start):
    failed_start(
        "Not enough memory to start ragon-serve.\n"
        "   Plan: 8 GB (ragon-serve's plan: 1 sessions x 8,192 tokens, batch 1)"
    )
    assert _logs()["failed_context"] == 8192


def test_event_probe_discards_oversized_output():
    command = [sys.executable, "-c", f"print('a' * {start_failure.TAIL_BYTES})"]
    with pytest.raises(ValueError, match="exceeded"):
        start_failure.docker_events(command, timeout=5)
