"""The cause of a failed `server start`, as the Admin server page reads it (rival-study R3)."""

from __future__ import annotations

import contextlib
import os
import subprocess
import sys
import time
from pathlib import Path
from unittest import mock
from urllib.parse import urlparse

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


_ARGV = "docker run -d --oom-score-adj=800 --name dreamference-vllm-8000 image"


@pytest.mark.parametrize(
    "echo",
    [
        f"\U0001f680 Starting GB10 vLLM Server: {_ARGV}",
        f"Command '{_ARGV.split()}' returned non-zero exit status 125.",
        "unknown flag near --oom-score-adj=800",
        "oom-score-adj=800 --name dreamference-vllm-8000 image",  # the tail cut the line
    ],
)
def test_an_echoed_argument_is_no_cause(echo):
    log = f"{echo}\ndocker: Error response from daemon: invalid mount config."
    assert start_failure.classify(log) is None


@pytest.mark.parametrize(
    "line",
    [
        "Out of memory: Killed process 4242 (python3)",
        "the container was OOM-killed",
        "kernel: oom-kill:constraint=CONSTRAINT_MEMCG",
        "OOM",
    ],
)
def test_a_real_oom_after_the_launch_line_is_still_memory(line):
    log = f"\U0001f680 Starting GB10 vLLM Server: {_ARGV}\n{line}"
    assert start_failure.classify(log) == "memory"


def test_the_real_launch_line_names_no_cause():
    from dreamference.hardware.model_matrix_registry import DEFAULT_MODEL_ALIAS
    from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

    with mock.patch.object(VLLMServerManager, "is_docker_available", return_value=True):
        command = VLLMServerManager().build_launch_command(
            model=DEFAULT_MODEL_ALIAS, engine="ragon"
        )
    assert any(part.startswith("--oom-score-adj=") for part in command)
    log = f"\U0001f680 Starting GB10 vLLM Server: {' '.join(command)}\nexit status 1"
    assert start_failure.classify(log) is None


def test_only_the_tail_of_a_long_log_counts():
    old = "port is already allocated\n" + "x" * (start_failure.TAIL_BYTES + 10)
    assert start_failure.classify(old) is None


@pytest.fixture
def failed_start(monkeypatch, tmp_path):
    from dreamference.node.node_advertiser import NodeAdvertiser

    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv(start_failure.RECOVERY_ENV, "1")
    monkeypatch.setattr(NodeAdvertiser, "model_port", lambda: 9123)
    monkeypatch.setattr(
        "dreamference.admin.start_failure.docker_events",
        lambda argv, **kw: "",
    )

    def make(text, state="failed", inputs=None, **more):
        record = AdminJobs.create(
            "11111111-1111-4111-8111-111111111111",
            "server.start",
            inputs or {},
            {"id": "a", "username": "a"},
        )
        (AdminJobs.job_dir(record["id"]) / "log.txt").write_text(text)
        record.update(state=state, **more)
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


def test_start_recovery_is_off_by_default(failed_start, monkeypatch):
    monkeypatch.delenv(start_failure.RECOVERY_ENV, raising=False)
    failed_start("bind: address already in use")
    assert _logs() == {"events": []}


def test_start_recovery_can_be_switched_on(failed_start, monkeypatch):
    monkeypatch.setenv(start_failure.RECOVERY_ENV, "1")
    failed_start("bind: address already in use")
    assert _logs()["failure"] == "port"


def test_minimum_strix_session_refusal_has_no_retry(failed_start):
    failed_start(
        "Not enough GPU memory for one ragon-serve session.\n"
        "   The graphics memory carve-out is too small for the weights, the drafter and\n"
        "   a session of 32,768 tokens beside the engine's reserve."
    )
    assert _logs() == {"events": []}


def test_a_start_that_did_not_fail_names_no_cause(failed_start):
    failed_start("port is already allocated", state="done")
    assert "failure" not in _logs()


@pytest.fixture
def same_second(monkeypatch):
    """Every job is stamped in one second; the returned call sets the order the store is listed in."""
    monkeypatch.setattr(AdminJobs, "stamp", classmethod(lambda cls: "2026-01-01T00:00:00Z"))

    def listed(*records):
        names = [record["id"] for record in records]
        monkeypatch.setattr(AdminJobs, "_list_dir_at", lambda store: list(names))

    return listed


@pytest.mark.parametrize("old_first", [True, False])
def test_the_newest_of_two_failures_in_one_second_is_the_one_named(
    failed_start, same_second, old_first
):
    old = failed_start("port is already allocated", inputs={"port": 9000})
    new = failed_start("CUDA out of memory", inputs={"port": 9001})
    same_second(*((old, new) if old_first else (new, old)))
    fields = _logs()
    assert (fields["failure"], fields["failed_port"]) == ("memory", 9001)


@pytest.mark.parametrize("old_first", [True, False])
def test_a_start_queued_in_the_second_of_a_failure_ends_its_retry(
    failed_start, same_second, old_first
):
    old = failed_start("port is already allocated", inputs={"port": 9000})
    new = failed_start("", state="queued", inputs={"port": 9001})
    same_second(*((old, new) if old_first else (new, old)))
    assert _logs() == {"events": []}


@pytest.mark.parametrize("old_first", [True, False])
def test_old_records_of_one_second_offer_no_retry(failed_start, same_second, old_first):
    records = [failed_start("port is already allocated", inputs={"port": p}) for p in (9000, 9001)]
    for record in records:
        del record["created_ns"]
        AdminJobs.write(record)
    same_second(*(records if old_first else records[::-1]))
    assert _logs() == {"events": []}


def test_the_drafter_switch_is_not_filled_in_for_an_ordinary_start():
    from dreamference.admin.catalogue import load_catalogue

    # The page and the primary fill in a plain `bool` as false, and a node from before the switch
    # refuses a start that names it; so it travels only when it is asked for.
    actions = load_catalogue()["actions"]
    filled = AdminJobs._canonical(actions, "server.start", {"port": 8000})
    assert filled["noGate"] is False and "noDraft" not in filled
    assert AdminJobs._canonical(actions, "server.start", {"noDraft": True})["noDraft"] is True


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


def _context(args, flag):
    return args[args.index(flag) + 1]


@pytest.mark.parametrize(
    ("engine", "flag"), [("ragon", "--max-context"), ("sglang", "--context-length")]
)
def test_a_context_above_the_recipes_limit_launches_the_recipes(engine, flag):
    from dreamference.hardware.model_matrix_registry import DEFAULT_MODEL_ALIAS
    from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

    def launched(cap):
        with mock.patch.object(VLLMServerManager, "is_docker_available", return_value=True):
            return VLLMServerManager().build_launch_command(
                model=DEFAULT_MODEL_ALIAS, engine=engine, max_model_len=cap
            )

    ordinary = launched(None)
    limit = int(_context(ordinary, flag))
    # Above the limit, and at it, the whole command is the ordinary one.
    assert launched(4_194_304) == ordinary
    assert launched(limit) == ordinary
    assert _context(launched(limit - 1), flag) == str(limit - 1)
    assert _context(launched(8192), flag) == "8192"


def test_a_model_without_a_recipe_limit_keeps_the_default_one():
    from dreamference.vllm_server.vllm_server_manager import (
        DEFAULT_MAX_MODEL_LEN,
        VLLMServerManager,
    )

    capped = VLLMServerManager.with_context_cap
    assert capped({}, 4_194_304)["max_model_len"] == DEFAULT_MAX_MODEL_LEN
    assert capped({}, 4096)["max_model_len"] == 4096


def test_the_start_command_takes_both_retry_flags():
    from dreamference.admin.runner import AdminRunner

    text = AdminRunner.show_command(
        "server.start", {"maxContext": 8192, "noDraft": True, "port": 9124}
    )
    assert "--max-context 8192" in text and "--no-draft" in text and "--port 9124" in text


def test_a_bare_busy_device_message_is_not_a_gpu_cause():
    assert start_failure.classify("open /dev/sda: device or resource busy") is None
    assert start_failure.classify("cuda: open /dev/nvidia0: device or resource busy") == "gpu"


def test_an_oom_event_never_names_the_cause(failed_start, monkeypatch):
    record = failed_start("", inputs={"port": 9123})
    (AdminJobs.job_dir(record["id"]) / "log.txt").unlink()
    record.update(started="2023-11-14T22:13:20Z", ended="2023-11-14T22:14:20Z")
    AdminJobs.write(record)

    def events(argv, **kw):
        # Inside the job's run, in whichever line format the probe asked for.
        when = "1700000030 " if "{{.Time}}" in argv[-1] else ""
        return f"{when}dreamference-vllm-9123 oom \n"

    monkeypatch.setattr("dreamference.admin.start_failure.docker_events", events)
    assert _logs() == {"events": ["oom"]}


CAUSE_LOGS = {
    "port": "port is already allocated",
    "memory": "out of memory",
    "gpu": "the GPU lock is held",
}


@pytest.mark.parametrize("cause", CAUSE_LOGS)
@pytest.mark.parametrize("port", [None, True, False, "9555", 9555.0, 0, -1, 65536])
def test_an_invalid_recorded_port_names_no_failure(failed_start, cause, port):
    failed_start(CAUSE_LOGS[cause], inputs={"port": port})
    assert "failure" not in _logs() and "failed_port" not in _logs()


@pytest.mark.parametrize("cause", CAUSE_LOGS)
@pytest.mark.parametrize(
    ("inputs", "port"), [({}, 8000), ({"port": 1}, 1), ({"port": 65535}, 65535)]
)
def test_a_valid_or_omitted_recorded_port_is_reported(failed_start, cause, inputs, port):
    failed_start(CAUSE_LOGS[cause], inputs=inputs)
    fields = _logs()
    assert (fields["failure"], fields["failed_port"]) == (cause, port)


def test_server_logs_name_the_failed_attempts_port(failed_start):
    failed_start("port is already allocated", inputs={"port": 9555})
    assert _logs()["failed_port"] == 9555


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
    downloads: dict = {}
    monkeypatch.setattr(
        "dreamference.hardware.download_recipe_companions",
        lambda model, **kw: downloads.update(kw) or True,
    )

    from dreamference.hardware.model_matrix_registry import DEFAULT_MODEL_ALIAS
    from dreamference.vllm_server.vllm_server_manager import VLLMServerManager
    from tests.test_ragon_serve_engine import _stub_start

    mgr = VLLMServerManager()
    _stub_start(monkeypatch, mgr, {})
    seen: dict = {"downloads": downloads}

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
    # Nothing the drafter reads is left to fetch, so the downloader is not asked at all.
    assert seen["downloads"] == {}


def test_start_server_sizes_the_recipes_context_when_asked_for_more(monkeypatch, capsys):
    ordinary = _stubbed_start(monkeypatch)["plan_recipe"]
    capsys.readouterr()
    seen = _stubbed_start(monkeypatch, max_context=4_194_304)
    assert seen["plan_recipe"] == ordinary
    said = capsys.readouterr().out
    assert f"context limit is {ordinary['max_model_len']:,} tokens" in said


def test_start_server_without_the_retry_inputs_changes_nothing(monkeypatch):
    seen = _stubbed_start(monkeypatch)
    assert seen["plan_recipe"]["max_model_len"] != 8192
    assert "speculative_config" in seen["plan_recipe"]
    assert seen["launch"]["max_model_len"] is None and seen["launch"]["no_draft"] is False


def test_failed_context_survives_an_unavailable_events_probe(failed_start, monkeypatch):
    def offline(*args, **kwargs):
        raise subprocess.TimeoutExpired("docker", 5)

    failed_start("out of memory", inputs={"maxContext": 8192}, context=8192)
    monkeypatch.setattr(start_failure, "docker_events", offline)
    assert _logs() == {
        "failure": "memory",
        "failed_port": 8000,
        "failed_context": 8192,
        "min_context": 256,
        "failed_settings": {"maxContext": 8192},
    }


def test_read_only_the_log_tail_at_the_descriptor(failed_start, monkeypatch):
    limit = start_failure.TAIL_BYTES
    text = "port is already allocated" + " " * limit + "out of memory"
    failed_start(text)
    reads = []
    real_read = os.read

    def track(fd, size):
        offset = os.lseek(fd, 0, os.SEEK_CUR)
        chunk = real_read(fd, size)
        reads.append((len(chunk), offset))
        return chunk

    monkeypatch.setattr(os, "read", track)
    assert _logs()["failure"] == "memory"
    assert (limit, len(text) - limit) in reads
    assert max(size for size, _ in reads) <= limit


def test_skip_a_replaced_log(failed_start, tmp_path):
    record = failed_start("")
    log = AdminJobs.job_dir(record["id"]) / "log.txt"
    target = tmp_path / "outside"
    target.write_text("out of memory")
    log.unlink()
    log.symlink_to(target)
    assert "failure" not in _logs()


@pytest.mark.parametrize("recorded", [None, True, 0, -1, 255, 4_194_305, "8192", 8192.0])
def test_a_record_without_a_context_offers_no_larger_one(failed_start, recorded):
    # Neither the request nor a plan the log happens to show stands in for it.
    said = "ragon-serve's plan: 1 sessions x 8,192 tokens, batch 1\nout of memory"
    failed_start(said, inputs={"maxContext": 4_194_304}, context=recorded)
    fields = _logs()
    assert fields["failure"] == "memory" and "failed_context" not in fields
    old = failed_start(said, inputs={"maxContext": 4_194_304})
    assert "context" not in old and "failed_context" not in _logs()


def _failed_job(monkeypatch, inputs, noise="", plan_context=262_144):
    """Runs a `server.start` job for real up to its launch, which prints `noise` and runs out of memory."""
    from dreamference.admin.catalogue import load_catalogue
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
    from dreamference.hardware.model_matrix_registry import DEFAULT_MODEL_ALIAS
    from dreamference.vllm_server.vllm_server_manager import VLLMServerManager
    from tests.test_ragon_serve_engine import _stub_start

    monkeypatch.setattr("dreamference.hardware.download_recipe_companions", lambda *a, **k: True)
    build = VLLMServerManager.build_launch_command
    commands: list[list[str]] = []

    def start(args):
        mgr = VLLMServerManager()
        plan = {"sessions": 3, "batch": 3, "planned_bytes": 82_400_000_000}
        _stub_start(monkeypatch, mgr, {"plan": {**plan, "max_context": plan_context}})

        def launch(**kwargs):
            commands.append(build(mgr, **kwargs))
            print(noise + "out of memory")
            raise SystemExit(1)

        monkeypatch.setattr(mgr, "build_launch_command", launch)
        mgr.start_server(
            model=DEFAULT_MODEL_ALIAS,
            background=True,
            engine=args.engine,
            max_context=args.max_context,
            no_draft=args.no_draft,
        )

    monkeypatch.setattr(DreamferenceCLIController, "run_cli", lambda args: start(args))
    # A start still waits for the root ticket path: only that gate is opened, the rest of the vet runs.
    monkeypatch.setitem(load_catalogue()["actions"]["server.start"], "root", "none")
    record = AdminJobs.create(
        "11111111-1111-4111-8111-111111111111",
        "server.start",
        AdminJobs._canonical(load_catalogue()["actions"], "server.start", inputs),
        {"id": "a", "username": "a"},
    )
    assert AdminRunner.execute_job(record["id"]) == 1
    assert len(commands) == 1, AdminJobs.read(record["id"]).get("result")
    return commands


@pytest.mark.parametrize(
    ("engine", "flag"), [("ragon", "--max-context"), ("sglang", "--context-length")]
)
@pytest.mark.parametrize("asked", [None, 8192, 4_194_304])
def test_the_job_record_keeps_the_context_the_engine_was_given(
    failed_start, monkeypatch, engine, flag, asked
):
    inputs = {"engine": engine, **({"maxContext": asked} if asked else {})}
    noise = "loading model weights\n" * (start_failure.TAIL_BYTES // 20 + 2)
    (command,) = _failed_job(monkeypatch, inputs, noise)
    fields = _logs()
    assert fields["failure"] == "memory"
    assert fields["failed_context"] == int(_context(command, flag))
    assert fields["failed_context"] < 4_194_304


def test_the_job_record_keeps_the_engines_own_smaller_plan(failed_start, monkeypatch):
    _failed_job(monkeypatch, {"engine": "ragon"}, plan_context=65_536)
    assert _logs()["failed_context"] == 65_536


def _writes(monkeypatch, fails):
    """Lists the record of every write a job makes from its claim on; `fails` picks those lost."""
    real = AdminJobs.write.__func__
    written: list[dict] = []

    def write(cls, record):
        if record["state"] != "queued":
            written.append(dict(record))
            if fails(len(written), record):
                raise OSError("disk full")
        return real(cls, record)

    monkeypatch.setattr(AdminJobs, "write", classmethod(write))
    return written


@pytest.mark.parametrize("lost", [None, 2, 3, 4])
def test_a_lost_record_write_leaves_no_context_above_the_plan(failed_start, monkeypatch, lost):
    # The recipe asks for 196,608 and the engine plans 65,536: half of the first is no smaller retry.
    _writes(monkeypatch, lambda count, record: count == lost)
    with contextlib.suppress(OSError):  # a job whose last write is lost never ends as failed
        _failed_job(monkeypatch, {"engine": "ragon"}, plan_context=65_536)
    (record,) = AdminJobs.records()
    assert record.get("context") in (None, 65_536)
    assert (record["state"] == "failed") == ("context" in record)


def test_the_context_and_the_failure_share_one_write(failed_start, monkeypatch):
    written = _writes(monkeypatch, lambda count, record: False)
    _failed_job(monkeypatch, {"engine": "ragon"}, plan_context=65_536)
    assert [(r["state"], r.get("context")) for r in written if "context" in r] == [
        ("failed", 65_536)
    ]


def _told(monkeypatch, plans, free_gb=110.0):
    """Everything a ragon start tells about its context, when the engine answers `plans` in turn."""
    from dreamference.hardware.model_matrix_registry import DEFAULT_MODEL_ALIAS
    from dreamference.vllm_server import vllm_server_manager as module
    from tests.test_ragon_serve_engine import _stub_start

    monkeypatch.setattr("dreamference.hardware.download_recipe_companions", lambda *a, **k: True)
    mgr = module.VLLMServerManager()
    _stub_start(monkeypatch, mgr, {})
    answers = iter(plans)
    monkeypatch.setattr(mgr, "ragon_serve_plan", lambda *a: next(answers))
    told: list[int | None] = []
    token = module.CONTEXT_SINK.set(told.append)
    try:
        with pytest.raises((TypeError, SystemExit)):  # the stubbed launch gives no command
            mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=True, engine="ragon")
    finally:
        module.CONTEXT_SINK.reset(token)
    return told


def _plan(context, gigabytes):
    return {
        "sessions": 3,
        "batch": 3,
        "max_context": context,
        "planned_bytes": gigabytes * 10**9,
    }


def test_a_start_whose_engine_gave_no_plan_has_no_known_context(monkeypatch):
    # The engine sizes itself then, maybe far below the recipe.
    assert _told(monkeypatch, [None])[-1] is None


@pytest.mark.parametrize(
    ("cut_plans", "context"),
    [
        ([(32_768, 40)], 32_768),  # fewer sessions fit: the context they start with
        ([(131_072, 500)] * 9, 65_536),  # none fits: no more than the smallest that failed
        ([(49_152, 500)] * 9, 49_152),
        ([None], None),
    ],
)
def test_fewer_sessions_tell_their_own_context(monkeypatch, cut_plans, context):
    plans = [_plan(65_536, 500), *(_plan(*p) if p else None for p in cut_plans)]
    assert _told(monkeypatch, plans)[-1] == context


def test_the_command_line_and_the_catalogue_share_the_smallest_context():
    from dreamference.admin.catalogue import load_catalogue

    kind = load_catalogue()["actions"]["server.start"]["inputs"]["maxContext"]
    assert kind == f"int:{start_failure.MIN_CONTEXT}..{start_failure.MAX_CONTEXT}?"


@pytest.mark.parametrize("engine", ["ragon", "sglang"])
@pytest.mark.parametrize("bad", [0, -1])
def test_no_launch_command_is_built_for_a_context_that_is_not_positive(engine, bad):
    from dreamference.hardware.model_matrix_registry import DEFAULT_MODEL_ALIAS
    from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

    with (
        mock.patch.object(VLLMServerManager, "is_docker_available", return_value=True),
        pytest.raises(ValueError, match="cannot be served"),
    ):
        VLLMServerManager().build_launch_command(
            model=DEFAULT_MODEL_ALIAS, engine=engine, max_model_len=bad
        )


@pytest.mark.parametrize(
    ("platform", "asked"), [("strix", 32_767), ("strix", 256), ("other", 0), ("other", -1)]
)
def test_a_start_below_the_machines_smallest_context_starts_nothing(monkeypatch, platform, asked):
    from dreamference.hardware import gpu_platform
    from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

    name = gpu_platform.PLATFORM_STRIX_HALO_LINUX if platform == "strix" else platform
    monkeypatch.setattr(gpu_platform, "current_platform", lambda: name)
    mgr = VLLMServerManager()
    monkeypatch.setattr(mgr, "is_docker_available", lambda: pytest.fail("went on"))
    with pytest.raises(SystemExit) as stop:
        mgr.start_server(max_context=asked)
    assert "Nothing was started" in str(stop.value)
    assert start_failure.classify(str(stop.value)) is None


@pytest.fixture
def start_effects(monkeypatch):
    """What a typed `server start` does to the machine before the model server's own checks."""
    from dreamference.cli import dreamference_cli_controller as controller
    from dreamference.config.setup_logging import setup_logging
    from dreamference.hardware import gpu_platform
    from dreamference.node import NodeAdvertiser
    from dreamference.vllm_server import SandboxPrerequisite

    done: list[str] = []

    def record(owner, name, answer=None):
        def effect(*args, **kwargs):
            done.append(name)
            return answer

        monkeypatch.setattr(owner, name, effect)

    def reached_docker(self):
        done.append("docker")
        raise SystemExit("the test ends here")

    def log_too(component):
        done.append("setup_logging")
        return setup_logging(component)

    monkeypatch.setenv(gpu_platform.PLATFORM_ENV, gpu_platform.PLATFORM_STRIX_HALO_LINUX)
    cli = controller.DreamferenceCLIController
    monitor = mock.Mock(server_ready=False)
    monitor.start.side_effect = lambda: done.append("monitor.start")
    monkeypatch.setattr(controller, "setup_logging", log_too)
    record(SandboxPrerequisite, "gate", True)
    record(NodeAdvertiser, "on_server_starting")
    record(NodeAdvertiser, "on_server_stopped")
    record(cli, "_ensure_node_sidecars")
    record(cli, "_start_diffusion_sidecar")
    record(controller, "create_model_loading_monitor", monitor)
    monkeypatch.setattr(cli, "_refuse_during_night_run", lambda *a: None)
    monkeypatch.setattr(controller.VLLMServerManager, "is_docker_available", reached_docker)
    return done


EFFECTS = [
    "setup_logging",
    "gate",
    "on_server_starting",
    "_ensure_node_sidecars",
    "_start_diffusion_sidecar",
    "create_model_loading_monitor",
    "monitor.start",
    "docker",
    "on_server_stopped",
]


@pytest.fixture
def state_dir(tmp_path, monkeypatch):
    """A fresh state directory, with the log going to its file as on a terminal."""
    state = tmp_path / "fresh-state"
    monkeypatch.setenv("XDG_STATE_HOME", str(state))
    monkeypatch.delenv("JOURNAL_STREAM", raising=False)
    monkeypatch.delenv("RAGON_LOG_SINK", raising=False)
    exists = Path.exists
    monkeypatch.setattr(Path, "exists", lambda p: str(p) != "/.dockerenv" and exists(p))
    return state


def _type_command(monkeypatch, *words):
    """Runs `ragon-admin` as its console script does; returns how it ended."""
    from dreamference.cli import main
    from dreamference.config.setup_logging import ragon_log

    monkeypatch.setattr(sys, "argv", ["ragon-admin", *words])
    with pytest.raises(SystemExit) as stop:
        main()
    ragon_log.flush()  # a thread writes the lines; the process flushes them as it exits
    return stop.value.code


START = ["server", "start", "--engine", "ragon", "--max-context"]


@pytest.mark.parametrize("engine", ["ragon", "sglang"])
@pytest.mark.parametrize("before", [[], ["--config", "example.toml"]])
@pytest.mark.parametrize("asked", [0, -1, 255, 256, 32_767])
def test_a_typed_context_refused_leaves_no_file(
    start_effects, state_dir, monkeypatch, engine, before, asked
):
    words = [*before, "server", "start", "--engine", engine, "--max-context", str(asked)]
    said = _type_command(monkeypatch, *words)
    assert f"{asked:,} tokens is below the 32,768" in str(said)
    assert start_effects == []
    assert list(state_dir.rglob("*")) == []


def test_off_strix_a_typed_context_below_256_leaves_no_file(start_effects, state_dir, monkeypatch):
    from dreamference.hardware import gpu_platform

    monkeypatch.setattr(gpu_platform, "current_platform", lambda: "other")
    assert "below the 256 this machine" in str(_type_command(monkeypatch, *START, "255"))
    assert start_effects == [] and list(state_dir.rglob("*")) == []
    _type_command(monkeypatch, *START, "256")
    assert start_effects == EFFECTS


@pytest.mark.parametrize(
    ("words", "code", "effects"),
    [
        ([*START, "32768"], "the test ends here", EFFECTS),
        ([*START, "many"], 2, ["setup_logging"]),
        (["server", "start", "--no-such-option"], 2, ["setup_logging"]),
        (["server", "start", "--help"], 0, ["setup_logging"]),
        (["benchmark_server"], 2, ["setup_logging"]),
        (["night", "status", "--json"], 0, ["setup_logging"]),
    ],
)
def test_every_other_typed_command_writes_its_log(
    start_effects, state_dir, monkeypatch, words, code, effects
):
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController as Cli

    built: list[bool] = []
    build = Cli.build_parser
    monkeypatch.setattr(Cli, "build_parser", lambda: built.append(True) or build())
    assert _type_command(monkeypatch, *words) == code
    # `night status --json` answers on a short path, and the old benchmark word is only refused.
    assert bool(built) is (words[0] == "server")
    assert start_effects == effects
    log = state_dir / "dreamference" / "logs" / "admin.log"
    assert " admin INFO start version=" in log.read_text(encoding="utf-8")


@pytest.mark.parametrize("asked", ["255", "32768"])
def test_a_context_check_that_fails_itself_writes_the_log(
    start_effects, state_dir, monkeypatch, asked
):
    from dreamference.cli import main
    from dreamference.config.setup_logging import ragon_log
    from dreamference.hardware import gpu_platform

    monkeypatch.setenv(gpu_platform.PLATFORM_ENV, "misspelled")
    monkeypatch.setattr(sys, "argv", ["ragon-admin", *START, asked])
    with pytest.raises(ValueError, match="'misspelled' is not one of"):
        main()
    ragon_log.flush()
    assert start_effects == ["setup_logging"]
    log = state_dir / "dreamference" / "logs" / "admin.log"
    assert " admin INFO start version=" in log.read_text(encoding="utf-8")


@pytest.mark.parametrize(
    ("asked", "effects"), [(0, []), (-1, []), (256, []), (32_767, []), (32_768, EFFECTS)]
)
def test_a_refused_context_from_an_admin_job_has_no_side_effect(start_effects, asked, effects):
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController as Cli

    args = Cli.build_parser().parse_args([*START, str(asked)])
    with pytest.raises(SystemExit) as stop:
        Cli.run_cli(args=args, log_startup=True)
    assert stop.value.code not in (0, None)
    assert start_effects == effects


def test_the_start_handler_refuses_by_itself(start_effects):
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController as Cli
    from dreamference.config.dreamference_config import DreamferenceConfig

    argv = ["server", "start", "--engine", "ragon", "--max-context", "32767"]
    args = Cli.build_parser().parse_args(argv)
    with pytest.raises(SystemExit, match="below the 32,768"):
        Cli._handle_server_start(args, DreamferenceConfig(), argv)
    assert start_effects == []


def test_long_process_lines_do_not_push_a_refusal_out_of_the_tail(monkeypatch, capsys):
    from dreamference.hardware.model_matrix_registry import DEFAULT_MODEL_ALIAS
    from dreamference.vllm_server import vllm_server_manager as module
    from tests.test_ragon_serve_engine import _stub_start

    mgr = module.VLLMServerManager()
    _stub_start(monkeypatch, mgr, {})
    monkeypatch.setattr(module, "platform_ragon_plan", lambda *a, **k: (0, 0, 0))
    listing = "\n".join("9 u 1 1 " + "x" * 4000 + " out of memory" for _ in range(12))
    monkeypatch.setattr(module.subprocess, "check_output", lambda *a, **k: listing)
    with pytest.raises(SystemExit):
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=True, engine="ragon")
    said = capsys.readouterr().out
    assert "Not enough GPU memory for one ragon-serve session." in said
    assert start_failure.classify(said) is None


def test_event_probe_discards_oversized_output():
    command = [sys.executable, "-c", f"print('a' * {start_failure.TAIL_BYTES})"]
    with pytest.raises(ValueError, match="exceeded"):
        start_failure.docker_events(command, timeout=5)


def test_a_platform_clamp_launches_the_context_the_check_sized(monkeypatch):
    from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

    def clamp(cls, recipe):
        context = min(int(recipe.get("max_model_len") or 262144), 4096)
        return {**recipe, "max_model_len": context}

    monkeypatch.setattr(VLLMServerManager, "with_platform_plan", classmethod(clamp))
    args = _server_args(max_model_len=8192)
    assert args[args.index("--max-context") + 1] == "4096"


def test_the_retry_without_a_drafter_leaves_its_sparse_head_out():
    assert "--sparse-head-dir" in _server_args()
    assert "--sparse-head-dir" not in _server_args(no_draft=True)


def test_the_retry_without_a_drafter_downloads_none(monkeypatch):
    from dreamference.hardware.model_downloader import ModelDownloader

    fetched: list[str] = []
    monkeypatch.setattr(
        ModelDownloader,
        "download_model",
        classmethod(lambda cls, repo, **kw: fetched.append(repo) or True),
    )
    from dreamference.hardware.model_matrix_registry import (
        DEFAULT_MODEL_ALIAS,
        ModelMatrixRegistry,
    )

    recipe = ModelMatrixRegistry.without_drafter(
        ModelMatrixRegistry.get_launch_overrides(DEFAULT_MODEL_ALIAS, "ragon")
    )
    assert ModelDownloader.download_companions(DEFAULT_MODEL_ALIAS, engine="ragon", recipe=recipe)
    assert fetched == []
    ModelDownloader.download_companions(DEFAULT_MODEL_ALIAS, engine="ragon")
    assert fetched


@pytest.mark.parametrize("vram_gb", [68.7, 37.0])
def test_strix_sizing_keeps_the_whole_fixed_budget_without_a_drafter(monkeypatch, vram_gb):
    from dreamference.hardware import gpu_platform
    from dreamference.hardware.model_matrix_registry import (
        DEFAULT_MODEL_ALIAS,
        ModelMatrixRegistry,
    )
    from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

    monkeypatch.setattr(
        gpu_platform, "current_platform", lambda: gpu_platform.PLATFORM_STRIX_HALO_LINUX
    )
    monkeypatch.setattr(gpu_platform, "strix_usable_gpu_gb", lambda: vram_gb)
    recipe = ModelMatrixRegistry.get_launch_overrides(DEFAULT_MODEL_ALIAS, "ragon")
    plan = VLLMServerManager.platform_plan_of(recipe)
    assert plan is not None
    assert VLLMServerManager.platform_plan_of(ModelMatrixRegistry.without_drafter(recipe)) == plan


@pytest.mark.parametrize(
    "tail",
    ["", "\nKernel 6.8 is below the floor.", "\nGPU memory still held by a dead process"],
)
def test_a_host_safety_refusal_is_no_cause(tail):
    from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

    said: list[str] = []
    with (
        mock.patch("dreamference.vllm_server.vllm_server_manager._say", said.append),
        mock.patch.object(VLLMServerManager, "_swap_total_gb", return_value=0.0),
        mock.patch.object(VLLMServerManager, "_sysctl_int", return_value=None),
        pytest.raises(SystemExit),
    ):
        VLLMServerManager.check_host_safety()
    refusal = "\n".join(said)
    assert "Refusing to load" in refusal and "no OOM kill" in refusal
    assert start_failure.classify(refusal + tail) is None
    # The log's tail can lose the refusal's first line.
    assert start_failure.classify(refusal.split("failed.", 1)[1]) is None


def test_a_real_oom_without_a_refusal_is_still_memory():
    assert start_failure.classify("Killed by the OOM killer: out of memory") == "memory"


def _as_windows(monkeypatch):
    """What Windows lacks: these flags, `os.pread`, and `select` on a pipe."""
    for name in ("O_DIRECTORY", "O_NOFOLLOW", "O_NONBLOCK", "pread"):
        monkeypatch.delattr(os, name, raising=False)

    def sockets_only(*args):
        raise OSError(10038, "not a socket")

    monkeypatch.setattr("select.select", sockets_only)


def test_windows_reads_the_failed_log(failed_start, monkeypatch):
    failed_start("x" * start_failure.TAIL_BYTES + "\nport is already allocated")
    _as_windows(monkeypatch)
    assert _logs()["failure"] == "port"


def test_windows_refuses_a_linked_log(failed_start, monkeypatch, tmp_path):
    record = failed_start("")
    log = AdminJobs.job_dir(record["id"]) / "log.txt"
    target = tmp_path / "outside"
    target.write_text("out of memory")
    log.unlink()
    log.symlink_to(target)
    _as_windows(monkeypatch)
    assert "failure" not in _logs()


def test_the_event_probe_needs_no_select(monkeypatch):
    _as_windows(monkeypatch)
    command = [sys.executable, "-c", "print('one'); print('two')"]
    assert start_failure.docker_events(command, timeout=20).split() == ["one", "two"]


@pytest.mark.parametrize(
    "script",
    ["import time; time.sleep(30)", "import os, time; os.close(1); time.sleep(30)"],
)
def test_the_event_probe_keeps_its_time_limit(monkeypatch, script):
    _as_windows(monkeypatch)
    started = time.monotonic()
    with pytest.raises((TimeoutError, subprocess.TimeoutExpired)):
        start_failure.docker_events([sys.executable, "-c", script], timeout=1)
    assert time.monotonic() - started < 10


@pytest.mark.parametrize(
    ("inputs", "settings"),
    [
        ({"port": 9000, "noDraft": False, "engine": None}, {}),
        (
            {"engine": "sglang", "maxContext": 8192, "noDraft": True, "noGate": True},
            {"engine": "sglang", "maxContext": 8192, "noDraft": True, "noGate": True},
        ),
        ({"model": "other"}, None),
        ({"apiKey": "<secret>"}, None),
        ({"engine": "vllm"}, None),
        ({"maxContext": True}, None),
    ],
)
def test_server_logs_say_what_a_retry_must_repeat(failed_start, inputs, settings):
    failed_start("out of memory", inputs=inputs)
    assert _logs().get("failed_settings") == settings


@pytest.mark.parametrize(("platform", "minimum"), [("strix", 32768), ("other", 256)])
def test_server_logs_name_the_platforms_smallest_context(
    failed_start, monkeypatch, platform, minimum
):
    from dreamference.hardware import gpu_platform

    name = gpu_platform.PLATFORM_STRIX_HALO_LINUX if platform == "strix" else platform
    monkeypatch.setattr(gpu_platform, "current_platform", lambda: name)
    failed_start("out of memory")
    assert _logs()["min_context"] == minimum


def _server_logs(monkeypatch):
    """The whole `server.logs` answer of a node whose server container has just died."""
    monkeypatch.setattr(
        start_failure, "docker_events", lambda argv, **kw: "dreamference-vllm-9123 die 1\n"
    )
    return AdminRunner.run(
        {"action": "server.logs", "inputs": {"lines": 10}}, platform="linux", airgapped=False
    )


@pytest.mark.parametrize(
    ("text", "cause"),
    [("bind: address already in use", "port"), ("CUDA out of memory", "memory")],
)
def test_a_platform_that_cannot_be_read_keeps_the_events_and_the_cause(
    failed_start, monkeypatch, text, cause
):
    from dreamference.hardware import gpu_platform

    monkeypatch.setenv(gpu_platform.PLATFORM_ENV, "misspelled")
    failed_start(text, inputs={"port": 8001, "noDraft": True}, context=65_536)
    answer = _server_logs(monkeypatch)
    assert answer["ok"] is True
    # Everything but `min_context`, without which the page offers no smaller context.
    assert answer["fields"] == {
        "events": ["die"],
        "failure": cause,
        "failed_port": 8001,
        "failed_context": 65_536,
        "failed_settings": {"noDraft": True},
    }


def test_a_configured_port_that_cannot_be_read_keeps_the_cause(failed_start, monkeypatch):
    from dreamference.node.node_advertiser import NodeAdvertiser

    monkeypatch.setattr(
        NodeAdvertiser, "model_port", lambda: urlparse("http://127.0.0.1:99999").port
    )
    failed_start("bind: address already in use", inputs={"port": 8001})
    answer = _server_logs(monkeypatch)
    assert answer["ok"] is True
    assert answer["summary"] == "Server events unavailable"
    assert "events" not in answer["fields"]
    assert (answer["fields"]["failure"], answer["fields"]["failed_port"]) == ("port", 8001)


def test_a_record_without_readable_inputs_keeps_the_events(failed_start, monkeypatch):
    record = failed_start("bind: address already in use")
    AdminJobs.write({**record, "inputs": None})
    answer = _server_logs(monkeypatch)
    assert answer["ok"] is True
    assert answer["fields"] == {"events": ["die"]}
