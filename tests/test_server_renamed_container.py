"""#4249: a renamed model server is still the one that stop, remove and a new start act on."""

import subprocess

import pytest

from dreamference.vllm_server import VLLMServerManager
from dreamference.vllm_server.adapter_intents import AdapterIntents
from dreamference.vllm_server.adapter_lists import AdapterLists
from dreamference.vllm_server.adapter_serving import AdapterServing
from dreamference.vllm_server.container_record import ContainerRecord
from dreamference.vllm_server.model_gate import ModelGate
from dreamference.vllm_server.psi_guard_unit import PsiGuardUnit

NAME = "dreamference-vllm-8000"
SERVER = "a" * 64
OTHER = "b" * 64


class _Docker:
    """`docker stop`, `rm` and `ps` over a few containers: full ID to name, and which of them run."""

    def __init__(self, containers: dict[str, str]):
        self.names = dict(containers)
        self.running = set(containers)
        self.refuses: set[str] = set()

    def __call__(self, command, **kwargs):
        verb, target = command[1], command[-1]
        found = next((cid for cid, name in self.names.items() if target in (cid, name)), None)
        if verb == "ps":
            if command[-2:] == ["--format", "{{.Names}}"]:
                listed = "\n".join(name for cid, name in self.names.items() if cid in self.running)
                return subprocess.CompletedProcess(command, 0, listed, "")
            key, wanted = target.split("=", 1)
            listed = "".join(
                f"{cid[:12]}\n"
                for cid, n in self.names.items()
                if ("-a" in command or "--all" in command or cid in self.running)
                and (
                    cid == wanted
                    if key == "id"
                    else n == wanted.removeprefix("^/").removesuffix("$")
                )
            )
            return subprocess.CompletedProcess(command, 0, listed, "")
        if found is None:
            return subprocess.CompletedProcess(
                command, 1, "", f"Error: No such container: {target}"
            )
        if found in self.refuses:
            return subprocess.CompletedProcess(command, 1, "", "permission denied")
        self.running.discard(found)
        if verb == "rm":
            del self.names[found]
        return subprocess.CompletedProcess(command, 0, "", "")


def _renamed(monkeypatch, *, another: bool) -> _Docker:
    """The server start's record names SERVER, which now goes by `old`."""
    ContainerRecord.prepare(NAME)
    ContainerRecord.path(NAME).write_text(SERVER)
    docker = _Docker({SERVER: "old", **({OTHER: NAME} if another else {})})
    monkeypatch.setattr(subprocess, "run", docker)
    monkeypatch.setattr(PsiGuardUnit, "guard_what_runs", lambda: None)
    for name in ("stop", "remove", "stop_accounts", "stop_web"):
        if hasattr(ModelGate, name):
            monkeypatch.setattr(ModelGate, name, classmethod(lambda cls, *a: None))
    return docker


@pytest.mark.parametrize("another", [True, False])
def test_server_stop_stops_a_renamed_server(monkeypatch, another):
    docker = _renamed(monkeypatch, another=another)
    assert VLLMServerManager().stop_server(8000) is True
    assert docker.running == set()


def test_a_refused_stop_of_a_renamed_server_is_not_reported_as_stopped(monkeypatch, capsys):
    docker = _renamed(monkeypatch, another=False)
    docker.refuses.add(SERVER)
    assert VLLMServerManager().stop_server(8000) is False
    assert "stopped." not in capsys.readouterr().out


@pytest.mark.parametrize("another", [True, False])
def test_server_remove_removes_a_renamed_server(monkeypatch, another):
    docker = _renamed(monkeypatch, another=another)
    VLLMServerManager().remove_server(8000)
    assert docker.names == {}


def test_a_new_start_removes_a_renamed_old_engine(monkeypatch):
    docker = _renamed(monkeypatch, another=False)
    VLLMServerManager()._replace_old_engine(NAME, 8000)
    assert docker.names == {}


def test_a_renamed_server_that_docker_keeps_is_not_reported_as_removed(monkeypatch):
    docker = _renamed(monkeypatch, another=False)
    docker.refuses.add(SERVER)
    with pytest.raises(SystemExit):
        VLLMServerManager().remove_server(8000)


def test_a_record_of_a_container_that_is_gone_stops_what_has_the_name(monkeypatch):
    docker = _renamed(monkeypatch, another=True)
    del docker.names[SERVER]
    docker.running.discard(SERVER)
    assert VLLMServerManager().stop_server(8000) is True
    assert docker.running == set()


@pytest.mark.parametrize("renamed", [False, True], ids=["stopped", "renamed-stop-refused"])
def test_adapter_recovery_keeps_the_list_of_an_extant_server(monkeypatch, renamed):
    docker = _renamed(monkeypatch, another=False)
    if renamed:
        docker.refuses.add(SERVER)
    else:
        docker.names[SERVER] = NAME
        docker.running.clear()
        ContainerRecord.path(NAME).unlink()  # A launch with only its original name.

    path = AdapterServing.list_path(8000)
    path.parent.mkdir(parents=True, exist_ok=True)
    listing = b'{"adapters":{}}'
    path.write_bytes(listing)
    # The interrupted start released its lock and left the intent.
    with AdapterIntents.hold(path, 0, lambda: None) as intent:
        AdapterIntents.note(intent, AdapterLists.stamp(path))

    assert VLLMServerManager().stop_server(8000) is not renamed
    assert path.is_file(), "recovery withdrew the adapter list of a container that still exists"
    assert path.read_bytes() == listing
