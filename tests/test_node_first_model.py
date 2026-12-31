"""The node's side of its first model (FRONTDOOR R40): it is started only on a node that is free."""

import json
import socket
import subprocess

import pytest

from dreamference.advisor.serve_only import AdvisorServeOnly
from dreamference.advisor.state import AdvisorState
from dreamference.config import DreamferenceConfig
from dreamference.night_shift.night_shift_queue import NightShiftQueue
from dreamference.node import NodeServe
from dreamference.node.node_advertiser import NodeAdvertiser

KEY = "qwen3.8-27b-nvfp4-dflash2"
START = ["server", "start", "--model", KEY]
ASSIGN = ["main-model", "set", KEY]


class Host:
    """This machine: its containers, its model port, and the `ragon-admin` calls."""

    def __init__(self):
        self.ran, self.code, self.port = [], 0, 1
        self.containers = subprocess.CompletedProcess([], 0, "", "")

    def docker(self, command, **_):
        assert command[:2] == ["docker", "ps"]
        if isinstance(self.containers, Exception):
            raise self.containers
        return self.containers


@pytest.fixture
def host(tmp_path, monkeypatch):
    made = Host()
    monkeypatch.chdir(tmp_path)  # the repository's own settings name a model
    monkeypatch.delenv("DREAMFERENCE_MODEL", raising=False)
    monkeypatch.setattr(subprocess, "run", made.docker)
    monkeypatch.setattr(NodeAdvertiser, "model_port", classmethod(lambda cls: made.port))
    monkeypatch.setattr(NightShiftQueue, "runner_holder", classmethod(lambda cls: None))
    monkeypatch.setattr(
        NodeServe, "run_admin", classmethod(lambda cls, words: made.ran.append(words) or made.code)
    )
    connect = socket.create_connection
    with socket.socket() as reserved:
        reserved.bind(("127.0.0.1", 0))
        address = reserved.getsockname()
        made.port = address[1]

        def connect_to_model(target, *args, **kwargs):
            # A reserved, non-listening port can time out on macOS.
            if target == address:
                raise ConnectionRefusedError
            return connect(target, *args, **kwargs)

        monkeypatch.setattr(socket, "create_connection", connect_to_model)
        yield made


def in_use(capsys):
    assert NodeServe.serve("first-model") == 0
    return json.loads(capsys.readouterr().out.splitlines()[-1])["in_use"]


def test_a_free_node_starts_its_first_model_and_then_keeps_it(host, capsys):
    assert in_use(capsys) == ""
    assert NodeServe.serve(f"first-model {KEY}") == 0
    assert host.ran == [START, ASSIGN], "nothing is stopped"


def test_a_start_that_fails_leaves_the_node_free(host, capsys):
    host.code = 3
    assert NodeServe.serve(f"first-model {KEY}") == 3
    assert host.ran == [START]
    assert in_use(capsys).strip() == ""


def refused(host, capsys, word):
    assert word in in_use(capsys)
    assert NodeServe.serve(f"first-model {KEY}") == 75
    assert host.ran == []


def test_a_server_that_does_not_answer_yet_is_left_alone(host, capsys):
    """It takes connections and says nothing: loading, or slow."""
    with socket.create_server(("127.0.0.1", 0)) as server:
        host.port = server.getsockname()[1]
        refused(host, capsys, "a server runs on its model port")


def test_a_model_port_that_times_out_is_left_alone(host, capsys, monkeypatch):
    def time_out(*_args, **_kwargs):
        raise TimeoutError("timed out")

    monkeypatch.setattr(socket, "create_connection", time_out)
    refused(host, capsys, "its model port could not be looked at: timed out")


@pytest.mark.parametrize(
    "containers,word",
    [
        (subprocess.CompletedProcess([], 0, "0123abcd\n", ""), "container runs"),
        (subprocess.CompletedProcess([], 1, "", "no daemon"), "no daemon"),
        (FileNotFoundError("docker"), "could not be looked at"),
        (subprocess.TimeoutExpired("docker", 5), "could not be looked at"),
    ],
)
def test_a_container_and_what_cannot_be_seen_count_as_a_server(host, capsys, containers, word):
    host.containers = containers
    refused(host, capsys, word)


def test_an_assignment_and_a_run_are_left_alone(host, capsys, monkeypatch):
    monkeypatch.setenv("DREAMFERENCE_MODEL", KEY)
    refused(host, capsys, "assigned")
    monkeypatch.delenv("DREAMFERENCE_MODEL")
    monkeypatch.setattr(NightShiftQueue, "runner_holder", classmethod(lambda cls: "a run"))
    refused(host, capsys, "a run holds it")


@pytest.mark.parametrize("installed", [False, True])
def test_a_machine_with_a_half_of_the_advisor_is_left_alone(host, capsys, installed):
    """From the start of its setup on, when no server runs there and no model is assigned."""
    AdvisorServeOnly.home().mkdir(parents=True)
    AdvisorState(half=1, peer="peer-a", installed=installed).write(AdvisorServeOnly.home())
    refused(host, capsys, "a half of the advisor")


def test_a_model_that_was_assigned_while_the_first_one_loaded_stays(host, monkeypatch):
    def run_admin(cls, words):
        host.ran.append(words)
        monkeypatch.setenv("DREAMFERENCE_MODEL", "another")
        return 0

    monkeypatch.setattr(NodeServe, "run_admin", classmethod(run_admin))
    assert not DreamferenceConfig().model_assigned
    assert NodeServe.serve(f"first-model {KEY}") == 0
    assert host.ran == [START]


@pytest.mark.parametrize("words", ["no-such-model", "tiny-a2d-coder-0.5b-diffusion", "../x", "a b"])
def test_only_a_main_model_of_the_matrix_is_started(host, words):
    assert NodeServe.serve(f"first-model {words}") == 2
    assert host.ran == []
