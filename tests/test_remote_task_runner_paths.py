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


def _own_addresses(monkeypatch, *addresses):
    monkeypatch.setattr(
        cloud_job_consumer.ForgeBind, "lan_addresses", classmethod(lambda _cls: list(addresses))
    )


@pytest.mark.parametrize("config", [None, _Config(SECONDARY, None), _Config("primary", None)])
def test_seams_fail_closed_without_the_primarys_address(monkeypatch, tmp_path, config):
    """An unusable file, a node that names no primary, and a primary on no network."""
    _placement(monkeypatch, config, unusable=config is None)
    _own_addresses(monkeypatch)
    make, drop = cloud_job_consumer._linux_egress_seams(tmp_path)
    assert make("ragon-task-x") is False
    assert drop("ragon-task-x") is None


def test_seams_fail_closed_when_the_egress_module_refuses_its_primary(monkeypatch, tmp_path):
    _placement(monkeypatch, _Config(SECONDARY, _Primary()))

    class Refuses:
        @staticmethod
        def TaskEgress(host, port):  # noqa: N802
            raise ValueError("bad primary")

    monkeypatch.setattr(cloud_job_consumer.importlib, "import_module", lambda _n: Refuses())
    make, _drop = cloud_job_consumer._linux_egress_seams(tmp_path)
    assert make("ragon-task-x") is False


@pytest.mark.parametrize(
    ("config", "reached"),
    [
        (_Config(SECONDARY, _Primary()), "10.0.0.5"),
        (_Config("primary", None), "10.0.0.9"),
        (None, "10.0.0.9"),  # a single box: no placement file
    ],
)
def test_seams_reach_the_primary_from_a_node_and_on_the_primary_itself(
    monkeypatch, tmp_path, config, reached
):
    _placement(monkeypatch, config)
    _own_addresses(monkeypatch, "10.0.0.9", "10.0.0.10")
    made = []

    class Egress:
        def __init__(self, host, port):
            made.append((host, port))

        def make(self, name):
            return True

        def drop(self, name):
            return None

    class Module:
        TaskEgress = Egress

    monkeypatch.setattr(cloud_job_consumer.importlib, "import_module", lambda _n: Module())
    make, _drop = cloud_job_consumer._linux_egress_seams(tmp_path)
    assert make("ragon-task-x") is True
    assert made == [(reached, 8000)]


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
