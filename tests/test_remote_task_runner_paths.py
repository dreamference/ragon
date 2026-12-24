"""Bounded command runner of the task egress, the Linux egress seams, the box resolver."""

import socket
import sys

import pytest

from dreamference.remote import cloud_job_consumer, cloud_task_egress
from dreamference.remote.cloud_task_reservation import OUTPUT_LIMIT
from dreamference.remote.remote_public_web_domain import system_resolver
from dreamference.remote.remote_public_web_domain_refused_error import DomainRefusedError
from dreamference.vllm_server.model_gate_placement import SECONDARY

posix = pytest.mark.skipif(sys.platform == "win32", reason="select on pipes")


@posix
def test_runner_returns_output_and_exit_code():
    assert cloud_task_egress.subprocess_runner(["cat"], "hello") == (0, "hello")
    code, out = cloud_task_egress.subprocess_runner(["sh", "-c", "echo hi; exit 3"])
    assert (code, out) == (3, "hi\n")


def test_runner_reports_a_missing_program_as_127():
    assert cloud_task_egress.subprocess_runner(["/nonexistent/ragon-no-such-tool"]) == (127, "")


@posix
def test_runner_gives_up_on_a_silent_command_at_the_deadline(monkeypatch):
    monkeypatch.setattr(cloud_task_egress, "COMMAND_TIMEOUT_S", 0.3)
    assert cloud_task_egress.subprocess_runner(["sleep", "30"]) == (124, "")


@posix
def test_runner_refuses_output_beyond_the_limit(monkeypatch):
    monkeypatch.setattr(cloud_task_egress, "COMMAND_TIMEOUT_S", 5.0)
    code, out = cloud_task_egress.subprocess_runner(
        [sys.executable, "-c", f"import sys; sys.stdout.write('x' * {OUTPUT_LIMIT * 2})"]
    )
    assert (code, out) == (124, "")


class _Config:
    def __init__(self, role, primary):
        self.role, self.primary = role, primary


class _Primary:
    host, port = "10.0.0.5", 8000


def _placement(monkeypatch, config, *, unusable=False):
    class Fake:
        def __init__(self, _state):
            self.unusable = unusable

        def config(self):
            return config

    monkeypatch.setattr(cloud_job_consumer, "GatePlacement", Fake)


@pytest.mark.parametrize(
    ("config", "unusable"),
    [(None, True), (_Config(SECONDARY, None), False), (_Config(SECONDARY, _Primary()), False)],
)
def test_only_a_primary_gives_a_task_a_network_and_its_gate(
    monkeypatch, tmp_path, config, unusable
):
    """An unusable file and a node that has a primary elsewhere: no space, no relay, no gate."""
    _placement(monkeypatch, config, unusable=unusable)
    monkeypatch.setattr(sys, "platform", "linux")
    assert cloud_job_consumer._gate_address(tmp_path) is None
    job = cloud_job_consumer.default_node_job(tmp_path, tmp_path / "jobs")
    assert job.sandbox.worker is None
    assert job.isolation.create("task_x") is None


@pytest.mark.parametrize("config", [_Config("primary", None), None])
def test_the_primarys_own_gate_is_asked_on_loopback(monkeypatch, tmp_path, config):
    """A cluster's primary, and a single box, which has no placement file."""
    _placement(monkeypatch, config)
    assert cloud_job_consumer._gate_address(tmp_path) == ("127.0.0.1", 8000)


def _answer(address):
    return (0, 0, 0, "", (address, 443))


def test_system_resolver_returns_sorted_unique_addresses(monkeypatch):
    def fake(name, port, type):  # noqa: A002
        assert (port, type) == (443, socket.SOCK_STREAM)
        return [_answer("9.9.9.9"), _answer("1.1.1.1"), _answer("9.9.9.9")]

    monkeypatch.setattr(socket, "getaddrinfo", fake)
    assert system_resolver("a.example.org") == ["1.1.1.1", "9.9.9.9"]


def test_system_resolver_refuses_an_answer_flood(monkeypatch):
    flood = [_answer(f"1.1.{i // 250}.{i % 250}") for i in range(65)]
    monkeypatch.setattr(socket, "getaddrinfo", lambda *a, **k: flood)
    with pytest.raises(DomainRefusedError, match="too many"):
        system_resolver("a.example.org")
