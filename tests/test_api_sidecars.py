"""The node starts its embedding and text-to-speech services (RAGON_CLAUDE_API CL-60, row CA17).

Only the `docker` executable is a stand-in: `server start`'s own step, the settings, the gate's
`node.json` and the memory check's allowance are the shipped code.
"""

import importlib
import json
import os
import re
import shutil
import socket
import subprocess
import sys
from pathlib import Path

import pytest

from dreamference.chat.api_sidecar import SPEECH
from dreamference.chat.sidecar_network import SIDECAR_NETWORK
from dreamference.chat.speech_sidecar import STT_IMAGE
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController as Cli
from dreamference.node.node_settings import NodeSettings
from dreamference.runner import docs_index_setup
from dreamference.vllm_server import VLLMServerManager, model_gate
from tests.fake_docker import FakeDocker
from tests.fake_model_hub import FakeModelHub

EMBEDDINGS, TTS = "dreamference-embeddings", "dreamference-tts"
ON = "[features]\nclaude_api = true\n"
OWN = "[api_services]\nembeddings_port = 9001\nspeech_port = 9002\n"
CAP_GB = 2048 * 2**20 / 1e9


class Machine:
    """A Linux node with a settings file, the document index's model and a stand-in docker."""

    model = "m"
    vllm_host = "http://127.0.0.1:1"

    def __init__(self, tmp_path, docker):
        self.settings = tmp_path / ".config" / "dreamference" / "config.toml"
        self.settings.parent.mkdir(parents=True)
        self.settings.write_text(ON)
        self.model_folder = tmp_path / "docs-model"
        self.model_folder.mkdir()
        for name in ("model.onnx", "tokenizer.json"):
            (self.model_folder / name).write_text("x")
        self.docker = docker

    def start(self):
        Cli._ensure_node_sidecars(self, "m")

    def runs(self):
        """The `docker run` of each container created so far."""
        argvs = [argv for argv in self.docker.argv() if argv[0] == "run"]
        return {argv[argv.index("--name") + 1]: argv for argv in argvs}

    def running(self):
        return set(self.docker.containers())


@pytest.fixture
def node(tmp_path, monkeypatch):
    from dreamference.chat.google_service import GoogleService
    from dreamference.chat.image_search_sidecar import ImageSearchSidecar
    from dreamference.chat.speech_sidecar import SpeechSidecar
    from dreamference.node.node_identity import NodeIdentity

    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setattr("sys.platform", "linux")
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: "node-1"))
    for other in (GoogleService, ImageSearchSidecar, SpeechSidecar):
        monkeypatch.setattr(other, "ensure_on_node", classmethod(lambda cls, *a: None))
    monkeypatch.setattr(ImageSearchSidecar, "renew_siglip", classmethod(lambda cls: None))
    machine = Machine(tmp_path, FakeDocker.install(tmp_path / "docker", monkeypatch))
    monkeypatch.setattr(docs_index_setup, "DOCS_MODEL_DIR", str(machine.model_folder))
    return machine


def value(argv, option):
    return argv[argv.index(option) + 1]


def test_a_node_start_serves_both_ports_that_the_gate_is_told(node, capsys):
    node.start()
    told = model_gate.ModelGate.node_info()["api_services"]
    runs = node.runs()
    assert {name: value(argv, "-p") for name, argv in runs.items()} == {
        EMBEDDINGS: f"127.0.0.1:{told['embeddings']['port']}:8000",
        TTS: f"127.0.0.1:{told['speech']['port']}:8000",
    }
    assert told["embeddings"] == {"port": 8201, "model": "Snowflake/snowflake-arctic-embed-m-v2.0"}
    assert told["speech"] == {"port": 8202, "model": "speaches-ai/Kokoro-82M-v1.0-ONNX"}
    assert node.running() == {EMBEDDINGS, TTS}
    assert capsys.readouterr().out == ""


def test_each_service_has_a_hard_cap_that_the_model_load_sets_aside(node, monkeypatch):
    from dreamference.forge.forge_service import ForgeService

    monkeypatch.setattr(ForgeService, "memory_allowance_gb", classmethod(lambda cls: 0.0))
    assert VLLMServerManager.side_service_allowance() == []  # nothing runs yet
    node.start()
    for argv in node.runs().values():
        assert value(argv, "--memory") == value(argv, "--memory-swap") == "2048m"
        assert (value(argv, "--cpus"), value(argv, "--network")) == ("4", SIDECAR_NETWORK)
        assert "--gpus" not in argv
    assert VLLMServerManager.side_service_allowance() == [
        (f"the embedding service, {EMBEDDINGS}", CAP_GB),
        (f"the text-to-speech service, {TTS}", CAP_GB),
    ]


def test_the_embedding_service_runs_this_versions_file_on_the_docs_model(node):
    from dreamference.chat import embedding

    node.start()
    argv = node.runs()[EMBEDDINGS]
    mounts = [argv[at + 1] for at, word in enumerate(argv) if word == "-v"]
    assert mounts == [
        f"{node.model_folder}:/model:ro",
        f"{Path(embedding.__file__).resolve().parent}:/service/embedding:ro",
    ]
    python = "/home/ubuntu/speaches/.venv/bin/python"
    assert argv[-7:] == ["-w", "/service", STT_IMAGE, python, "-m", "embedding", "/model"]


def embedding_folder_alone(tmp_path, code, *args):
    """Runs code as the container does: with the mounted folder and none of the rest of Ragon."""
    from dreamference.chat import embedding

    shutil.copytree(Path(embedding.__file__).resolve().parent, tmp_path / "embedding")
    start = "import sys; sys.path.insert(0, sys.argv[1]); import embedding; "
    return subprocess.run(
        [sys.executable, "-I", "-S", "-c", start + code, str(tmp_path), *args],
        capture_output=True,
        text=True,
        timeout=60,
    )


@pytest.mark.xfail(strict=True, reason="bug #7065: the embedding folder imports dreamference")
def test_the_embedding_folder_imports_without_the_rest_of_ragon(tmp_path):
    ran = embedding_folder_alone(tmp_path, "")
    assert ran.returncode == 0, ran.stderr


@pytest.mark.xfail(strict=True, reason="bug #7065: the embedding folder imports dreamference")
def test_the_embedding_folder_alone_names_an_occupied_port(tmp_path):
    with socket.create_server(("127.0.0.1", 0)) as holder:
        port = str(holder.getsockname()[1])
        serve = "embedding.EmbeddingService(None).server('127.0.0.1', int(sys.argv[2]))"
        ran = embedding_folder_alone(tmp_path, serve, port)
    assert ran.returncode != 0
    assert f"port {port} is already in use. Stop the program that holds a port" in ran.stderr


def test_text_to_speech_fetches_its_model_in_the_background(node):
    node.start()
    (fetch,) = [argv for argv in node.docker.argv() if argv[0] == "exec"]
    assert fetch[:3] == ["exec", "-d", TTS]
    assert "dreamference-tts-cache:/home/ubuntu/.cache/huggingface" in node.runs()[TTS]


@pytest.mark.skipif(os.name == "nt", reason="the fetch runs in a Linux container only")
@pytest.mark.parametrize("left", [(), ("README.md",)])
def test_the_speech_server_sees_its_model_whole_or_not_at_all(node, tmp_path, monkeypatch, left):
    """Tracker #1384: it answers 500 for a folder that is not whole, 404 without one."""
    hub = FakeModelHub.install(tmp_path / "model-hub", monkeypatch)
    monkeypatch.setenv("FAKE_DOCKER_SERVER_PORT", "9")  # `docker exec` runs its command
    if left:
        hub.put(SPEECH.model, *left)
    node.start()
    assert node.docker.detached_exit() == 0
    assert hub.seen_by_the_server() == []
    assert hub.files(SPEECH.model) == {"model.onnx", "voices.bin", "README.md"}


@pytest.mark.skipif(os.name == "nt", reason="the fetch runs in a Linux container only")
def test_a_speech_model_that_lacks_a_file_does_not_reach_the_server(node, tmp_path, monkeypatch):
    hub = FakeModelHub.install(tmp_path / "model-hub", monkeypatch)
    hub.now("lacks voices.bin")
    monkeypatch.setenv("FAKE_DOCKER_SERVER_PORT", "9")
    node.start()
    assert node.docker.detached_exit() != 0
    assert hub.files(SPEECH.model) == set()


def test_a_start_leaves_a_same_named_container_that_is_not_this_nodes(node, capsys):
    """#2643: the name alone does not say whose container it is, for a start as for a stop."""
    for name in (EMBEDDINGS, TTS):
        subprocess.run(["docker", "run", "-d", "--name", name, "image"], check=True)
    node.start()
    assert not [argv for argv in node.docker.argv() if argv[0] == "rm"]
    assert len([argv for argv in node.docker.argv() if argv[0] == "run"]) == 2  # only the two above
    assert statuses(node) == {EMBEDDINGS: "running", TTS: "running"}
    out = capsys.readouterr().out
    assert "left as it is" in out and EMBEDDINGS in out and TTS in out


def test_a_second_start_creates_them_anew(node):
    node.start()
    node.start()
    made = [argv for argv in node.docker.argv() if argv[0] == "run"]
    assert len(made) == 4 and node.running() == {EMBEDDINGS, TTS}


# -- on an air-gapped node ---------------------------------------------------------------------------


def test_an_air_gapped_node_starts_the_embedding_service_and_refuses_text_to_speech(
    node, monkeypatch, capsys
):
    monkeypatch.setenv("DREAMFERENCE_RAGON_AIRGAPPED", "on")
    node.start()
    assert node.running() == {EMBEDDINGS}
    assert value(node.runs()[EMBEDDINGS], "--pull") == "never"
    assert [argv for argv in node.docker.argv() if argv[0] == "exec"] == []  # no model is fetched
    (warning,) = [line for line in capsys.readouterr().out.splitlines() if "⚠️" in line]
    assert "text-to-speech service was not started" in warning and "air-gapped" in warning


def test_an_air_gapped_node_keeps_the_text_to_speech_service_that_runs(node, monkeypatch, capsys):
    node.start()
    monkeypatch.setenv("DREAMFERENCE_RAGON_AIRGAPPED", "on")
    node.start()
    made = [value(argv, "--name") for argv in node.docker.argv() if argv[0] == "run"]
    assert made == [EMBEDDINGS, TTS, EMBEDDINGS] and node.running() == {EMBEDDINGS, TTS}
    assert "⚠️" not in capsys.readouterr().out


def test_an_air_gapped_node_warns_of_a_running_tts_container_that_is_not_its_own(
    node, monkeypatch, capsys
):
    """#2643: a running container of the service's name is not accepted without its mark."""
    subprocess.run(["docker", "run", "-d", "--name", TTS, "image"], check=True)
    monkeypatch.setenv("DREAMFERENCE_RAGON_AIRGAPPED", "on")
    node.start()
    out = capsys.readouterr().out
    assert TTS in out and "left as it is" in out and "⚠️" in out


@pytest.mark.parametrize("settings", ["", ON + OWN])
def test_an_air_gapped_node_still_removes_what_is_switched_off(node, monkeypatch, settings):
    node.start()
    monkeypatch.setenv("DREAMFERENCE_RAGON_AIRGAPPED", "on")
    node.settings.write_text(settings)
    node.start()
    assert node.running() == set()


# -- when Ragon's own service does not run -----------------------------------------------------------


def test_with_the_switch_off_nothing_starts_and_nothing_is_set_aside(node, monkeypatch):
    from dreamference.forge.forge_service import ForgeService

    monkeypatch.setattr(ForgeService, "memory_allowance_gb", classmethod(lambda cls: 0.0))
    node.settings.write_text("")
    node.start()
    assert node.runs() == {}
    asked = len(node.docker.argv())
    assert VLLMServerManager.side_service_allowance() == []
    assert len(node.docker.argv()) == asked  # docker is not even asked
    assert "api_services" not in model_gate.ModelGate.node_info()


@pytest.mark.parametrize("settings", ["", ON + OWN])
def test_a_switch_turned_off_or_an_own_port_removes_what_an_earlier_start_left(node, settings):
    node.start()
    node.settings.write_text(settings)
    node.start()
    assert node.running() == set() and len(node.runs()) == 2


def test_an_owners_port_is_the_owners_service(node):
    node.settings.write_text(ON + "[api_services]\nspeech_port = 9002\n")
    node.start()
    assert node.running() == {EMBEDDINGS}
    assert NodeSettings.api_services()["speech"] == {"port": 9002}


def test_a_machine_that_is_no_node_starts_none(node, monkeypatch):
    from dreamference.node.node_identity import NodeIdentity

    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: None))
    for settings in (ON, ""):
        node.settings.write_text(settings)
        node.start()
    assert node.docker.argv() == []  # docker is not even asked


@pytest.mark.parametrize(("platform", "named"), [("darwin", "macOS"), ("win32", "Windows")])
def test_another_platform_is_named_instead_of_a_port(node, monkeypatch, platform, named):
    # Imported while `sys.platform` still names this machine: imported first under "win32", the
    # standard library looks for Windows' certificate store (tracker #2642).
    importlib.import_module("dreamference.night_shift.night_shift_settings")
    monkeypatch.setattr("sys.platform", platform)
    node.start()
    assert node.docker.argv() == []
    told = NodeSettings.api_services()
    assert told["embeddings"] == told["speech"] == {"platform": named}


def test_the_windows_case_passes_in_a_process_of_its_own():
    """Run alone, nothing has imported what the faked platform must not (tracker #2642)."""
    case = f"{__file__}::test_another_platform_is_named_instead_of_a_port[win32-Windows]"
    ran = subprocess.run(
        [sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider", case],
        capture_output=True,
        text=True,
        timeout=300,
    )

    assert ran.returncode == 0, ran.stdout[-3000:]


# -- a start that fails ------------------------------------------------------------------------------


def test_without_its_model_the_embedding_service_says_what_fetches_it(node, capsys):
    (node.model_folder / "model.onnx").unlink()
    node.start()
    assert node.running() == {TTS}
    said = capsys.readouterr().out
    assert "embedding service was not started" in said and "ragon-admin docs setup" in said


def test_a_port_that_is_taken_is_said_and_leaves_no_container(node, monkeypatch, capsys):
    monkeypatch.setenv("FAKE_DOCKER_RUN_FAILS", "port is already allocated")
    node.start()
    assert re.findall(r"port (\d+) is already in use", capsys.readouterr().out) == ["8201", "8202"]
    assert node.running() == set()


def test_a_machine_without_docker_still_starts_the_model(node, monkeypatch, capsys):
    def absent(*_, **__):
        raise FileNotFoundError("docker")

    monkeypatch.setattr(subprocess, "run", absent)
    node.start()
    assert capsys.readouterr().out.count("The model starts anyway") == 2
    assert VLLMServerManager.side_service_allowance() == []


def test_the_gate_reads_what_the_node_writes(node, tmp_path, monkeypatch):
    monkeypatch.setattr(model_gate, "GATE_DIR", tmp_path / "gate")
    (tmp_path / "gate").mkdir()
    model_gate.ModelGate.write_node_info()
    kept = json.loads((tmp_path / "gate" / "node.json").read_text())
    assert (kept["api_services"]["embeddings"]["port"], kept["claude_api"]) == (8201, True)


def server(monkeypatch, command):
    """`ragon-admin server stop|remove` with the model servers themselves left out."""
    from dreamference.node import NodeAdvertiser
    from dreamference.vllm_server import DiffusionServerManager

    for manager in (VLLMServerManager, DiffusionServerManager):
        for name in ("stop_server", "remove_server"):
            monkeypatch.setattr(manager, name, lambda self, *a, **k: None)
    monkeypatch.setattr(DiffusionServerManager, "remove_leftover", staticmethod(lambda *a: None))
    monkeypatch.setattr(
        NodeAdvertiser, "on_server_stopped", classmethod(lambda cls, port=None: None)
    )
    Cli.run_cli(["server", command])


def statuses(node):
    return {name: box["status"] for name, box in node.docker.containers().items()}


@pytest.mark.parametrize(
    ("command", "left"),
    [("stop", {EMBEDDINGS: "exited", TTS: "exited"}), ("remove", {})],
)
def test_server_stop_and_remove_take_the_nodes_two_services_and_nothing_else(
    node, monkeypatch, command, left
):
    """#2327: no other ragon-admin command stops these two containers."""
    node.start()
    subprocess.run(["docker", "run", "-d", "--name", "somebody-elses", "image"], check=True)
    assert node.running() == {EMBEDDINGS, TTS, "somebody-elses"}
    server(monkeypatch, command)
    assert statuses(node) == {**left, "somebody-elses": "running"}


@pytest.mark.parametrize("command", ["stop", "remove"])
@pytest.mark.parametrize(
    "labels",
    [
        [],
        ["ragon.component={component}"],
        ["ragon.component={component}", "ragon.node=node-2"],
    ],
    ids=["unlabelled", "no node", "another node"],
)
def test_server_stop_and_remove_leave_a_container_that_is_not_this_nodes(
    node, monkeypatch, capsys, command, labels
):
    """#2632: the name alone does not say whose container it is."""
    for name, component in ((EMBEDDINGS, "embeddings"), (TTS, "speech")):
        flags = [f for text in labels for f in ("--label", text.format(component=component))]
        subprocess.run(["docker", "run", "-d", "--name", name, *flags, "image"], check=True)
    server(monkeypatch, command)
    assert statuses(node) == {EMBEDDINGS: "running", TTS: "running"}
    said = [line for line in capsys.readouterr().out.splitlines() if "left as it is" in line]
    assert len(said) == 2 and EMBEDDINGS in said[0] and TTS in said[1]


def test_an_air_gapped_node_has_its_speech_again_after_server_stop(node, monkeypatch, capsys):
    """#2631: the model is fetched once, so a stopped container has to be kept and started."""
    node.start()
    monkeypatch.setenv("DREAMFERENCE_RAGON_AIRGAPPED", "on")
    server(monkeypatch, "stop")
    capsys.readouterr()
    node.start()
    assert statuses(node) == {EMBEDDINGS: "running", TTS: "running"}
    assert "⚠️" not in capsys.readouterr().out


def test_an_air_gapped_node_does_not_start_a_stopped_container_of_somebody_else(
    node, monkeypatch, capsys
):
    """#2631, #2632: only the node's own speech container is started again."""
    subprocess.run(["docker", "run", "-d", "--name", TTS, "image"], check=True)
    subprocess.run(["docker", "stop", TTS], check=True)
    monkeypatch.setenv("DREAMFERENCE_RAGON_AIRGAPPED", "on")
    node.start()
    assert statuses(node)[TTS] == "exited"
    assert "text-to-speech service was not started" in capsys.readouterr().out
