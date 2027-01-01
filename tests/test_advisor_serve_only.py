"""An advisor machine serves the advisor model only (tracker #2862).

Setup turns the normal model server, search, image search, speech-to-text, mail and the code forge off,
`server start` keeps them off, and the end of the setup starts again what ran. `docker` is a stand-in
executable with state, `ragon-admin` one that notes what it was asked for, and systemd a stand-in that
remembers the forge's unit; the commands are the shipped ones.
"""

import contextlib
import io
import json
import multiprocessing
import os
import shlex
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock

import pytest
from conftest import (
    REAL_FORGE_SETUP,
    REAL_GOOGLE_SERVICE_START,
    REAL_IMAGE_SEARCH_START,
    REAL_SPEECH_START,
)
from test_advisor_command import (
    MACHINE_FOLDER,
    FakeKeys,
    FakeProbe,
    FakeSource,
    FakeSystem,
    FakeWindowsSCM,
    pinned,
    run,
)
from test_model_gate import _quiet_start

import dreamference.advisor.rename_new as model_rename
from dreamference.advisor import (
    AdvisorEnv,
    AdvisorState,
    StubAdvisorEngine,
    windows_access_list,
)
from dreamference.advisor.link_authorization import STATE_REL, LinkAuthorization
from dreamference.advisor.serve_only import AdvisorServeOnly
from dreamference.advisor.systemd_host import SystemdHost
from dreamference.advisor.windows_service_manager import WindowsServiceManager
from dreamference.chat.google_service import GoogleService
from dreamference.chat.image_search_sidecar import ImageSearchSidecar
from dreamference.chat.searxng_sidecar import SearxngSidecar
from dreamference.chat.sidecar_network import SIDECAR_NETWORK
from dreamference.chat.speech_sidecar import SpeechSidecar
from dreamference.cli import dreamference_cli_controller as controller
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController as Cli
from dreamference.config import DreamferenceConfig
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.config.labs_registry import DIFFUSION_SIDECAR, LabsRegistry
from dreamference.forge.forge_backup import ForgeBackup
from dreamference.forge.forge_container import ForgeContainer
from dreamference.forge.forge_move import ForgeMove
from dreamference.forge.forge_serve import ForgeServe
from dreamference.forge.forge_service import ForgeService
from dreamference.forge.forge_settings import ROLE_MIRROR, ROLE_RECORD, ForgeSettings
from dreamference.node.node_advertiser import NodeAdvertiser
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_provisioner import NodeProvisioner
from dreamference.node.node_serve import NodeServe
from dreamference.node.node_service_file import NodeServiceFile
from dreamference.vllm_server import psi_watchdog
from dreamference.vllm_server.diffusion_server_manager import DiffusionServerManager
from dreamference.vllm_server.model_gate import ModelGate
from dreamference.vllm_server.psi_guard_unit import RUNNING_SERVERS, PsiGuardUnit
from dreamference.vllm_server.vllm_server_manager import VLLMServerManager
from tests.fake_docker import FakeDocker, _through_python

SEARCH, IMAGES = "dreamference-searxng", "dreamference-image-search"
STT, MAIL = "dreamference-stt", "dreamference-gmail"
SIDECARS = (SEARCH, IMAGES, STT, MAIL)
FORGE, FORGE_NAME = "the code forge", "forge"
SET = "forge-20261224-063000"
ONE_LINE = "serves the advisor model only"
SERVER, OTHER_PORT = "dreamference-vllm-8000", "dreamference-vllm-8011"
GATE, DIFFUSION = "dreamference-gate-8000", "dreamference-diffusion-8001"
SERVER_START = "server start --port 8000"
CONFIG = Mock(vllm_host="http://127.0.0.1:1")
# The real unit, read at import: conftest replaces both methods in every test.
REAL_GUARD = {name: PsiGuardUnit.__dict__[name] for name in ("start", "stop")}


class ForgeUnits:
    """The user's systemd as far as the forge goes: whether its units are on."""

    def __init__(self, on: bool) -> None:
        self.on = on
        self.asked: list[tuple[str, ...]] = []

    def __call__(self, *arguments: str) -> subprocess.CompletedProcess:
        self.asked.append(arguments)
        verb, code = arguments[0], 0
        if verb in ("is-active", "is-enabled"):
            code = 0 if self.on else 3
        elif verb in ("disable", "stop"):
            self.on = False
        elif verb in ("enable", "start", "restart"):
            self.on = True
        return subprocess.CompletedProcess(arguments, code, "", "")


class Box:
    """A paired Linux node on which all five services run, and its advisor command."""

    def __init__(self, tmp_path: Path, monkeypatch) -> None:
        self.root = Path.home() / STATE_REL
        self.docker = FakeDocker.install(tmp_path / "docker", monkeypatch)
        self.units = ForgeUnits(on=True)
        monkeypatch.setattr(ForgeService, "systemctl", self.units)
        monkeypatch.setattr(ForgeContainer, "running", classmethod(lambda cls: self.units.on))
        self.set_containers(dict.fromkeys(SIDECARS, "running"))
        ForgeSettings.update_state(role=ROLE_MIRROR, record_node="n-record", record_name="first")
        self.engine = StubAdvisorEngine()
        self.env = AdvisorEnv(
            root=self.root,
            engine=self.engine,
            source=FakeSource(),
            system=FakeSystem(),
            probe=FakeProbe(),
            keys=FakeKeys(tmp_path),
            manifest_sha256=pinned(),
        )
        target = staticmethod(
            self.env.system.set_default_target
        )  # the end of a pairing asks the host
        monkeypatch.setattr(SystemdHost, "set_default_target", target)
        self.launched = 0  # how often `server start` came as far as the model server
        self.launch_fails = False
        self.answers = True  # whether the model server it launched, or one that runs, answers
        self.loading = SimpleNamespace(
            start=Mock(), stop=Mock(), fatal=None, server_ready=False, get_status=Mock()
        )
        monkeypatch.setattr(VLLMServerManager, "check_health", lambda *a, **k: self.answers)
        monkeypatch.setattr(Cli, "_launch_model_server", self.launch)
        monkeypatch.setattr(Cli, "_wait_for_model_server", self.wait)
        monkeypatch.setattr(Cli, "_after_server_ready", Mock(side_effect=SystemExit(0)))
        monkeypatch.setattr(Cli, "_may_fall_back", lambda *a: False)
        monkeypatch.setattr(Cli, "_refuse_during_night_run", lambda what: None)
        monkeypatch.setattr(
            controller, "create_model_loading_monitor", lambda *a, **k: self.loading
        )
        self.asked = tmp_path / "asked"
        program = Path.home() / ".local/bin/ragon-admin"
        program.parent.mkdir(parents=True, exist_ok=True)
        self.then = tmp_path / "state-when-asked"
        state = self.root / "state.json"
        program.write_text(
            f'#!/bin/sh\ncp "{state}" "{self.then}" 2> /dev/null\necho "$*" >> "{self.asked}"\n'
        )
        program.chmod(0o755)

    def launch(self, *_) -> None:
        self.launched += 1
        if self.launch_fails:
            raise SystemExit(1)

    def wait(self, *_) -> None:
        self.loading.server_ready = self.answers
        self.loading.fatal = None if self.answers else "the weights do not fit"

    def started_servers(self, wait_s: float = 10) -> list[str]:
        """What `ragon-admin` was asked for in the background, once it was asked at all.

        The real `server start` refuses while the record names a half, so there must be none by then.
        """
        end = time.monotonic() + wait_s
        while not (self.asked.exists() and self.asked.read_text().endswith("\n")):
            if time.monotonic() > end:
                return []
            time.sleep(0.02)
        if self.then.exists():  # a wipe leaves no record
            assert json.loads(self.then.read_text()).get("half") is None
        return self.asked.read_text().splitlines()

    def set_containers(self, states: dict[str, str]) -> None:
        containers = {
            name: {"status": state, "network": SIDECAR_NETWORK} for name, state in states.items()
        }
        (self.docker.root / "state.json").write_text(
            json.dumps({"containers": containers, "networks": [SIDECAR_NETWORK]})
        )

    def states(self) -> dict[str, str]:
        return {name: box["status"] for name, box in self.docker.containers().items()}

    def setup(self) -> int:
        return run(self.env, "setup", "--half", "0", "--peer", "peer-a")

    def server_start(self, *, no_diffusion: bool = False) -> int:
        """`ragon-admin server start` up to the model server's launch; its exit code."""
        args = SimpleNamespace(
            **dict.fromkeys(("model", "engine", "max_context", "diffusion_model")),
            port=8000,
            diffusion_port=8001,
            no_diffusion=no_diffusion,
        )
        with pytest.raises(SystemExit) as end:
            Cli._handle_server_start(args, DreamferenceConfig(), [])
        return int(end.value.code or 0)


@pytest.fixture
def box(tmp_path, monkeypatch):
    NodeIdentity.ensure()
    # The simulated Linux node still renames files on the real host filesystem.
    monkeypatch.setattr(model_rename, "sys", SimpleNamespace(platform=sys.platform))
    monkeypatch.setattr("sys.platform", "linux")
    monkeypatch.setattr(WindowsServiceManager, "here", staticmethod(lambda: False))
    monkeypatch.setattr(Cli, "_is_airgapped", classmethod(lambda cls: False))
    return Box(tmp_path, monkeypatch)


class Guard:
    """The unit of the memory-pressure guard: which container it watches, if it is on."""

    def __init__(self) -> None:
        self.watches: str | None = None

    def start(self, container: str) -> bool:
        self.watches = container
        return True

    def stop(self) -> None:
        self.watches = None


@pytest.fixture
def guard(monkeypatch, tmp_path):
    unit = Guard()
    (pressure := tmp_path / "pressure").touch()  # as Linux has it
    monkeypatch.setattr(psi_watchdog, "PSI_MEMORY_PATH", str(pressure))
    monkeypatch.setattr(PsiGuardUnit, "start", unit.start)
    monkeypatch.setattr(PsiGuardUnit, "stop", unit.stop)
    return unit


@pytest.fixture
def advisor(box, capsys):
    """The same box once it is an advisor machine."""
    assert box.setup() == 0
    capsys.readouterr()
    return box


# -- becoming an advisor machine -----------------------------------------------------------------------


@pytest.fixture
def native_rename_used(tmp_path):
    """Run a native rename as an earlier test on this worker could have done."""
    model_rename._native.cache_clear()
    try:
        source = tmp_path / "before"
        source.touch()
        model_rename.rename_new(str(source), str(tmp_path / "after"))
        yield
    finally:
        model_rename._native.cache_clear()


def test_setup_turns_the_five_services_off_before_the_model_loads(
    native_rename_used, box, monkeypatch, capsys
):
    seen = {}
    load = box.engine.load

    def loading(model_dir, half):
        seen.update(box.states(), forge=box.units.on)
        load(model_dir, half)

    monkeypatch.setattr(box.engine, "load", loading)
    assert box.setup() == 0
    assert seen == {**dict.fromkeys(SIDECARS, "exited"), "forge": False}
    said = [line for line in capsys.readouterr().out.splitlines() if ONE_LINE in line]
    assert len(said) == 1
    for name in ("search", "image search", "speech-to-text", "mail", FORGE):
        assert name in said[0]
    assert "ragon-admin advisor remove" in said[0]


def test_setup_leaves_the_users_forge_switch_alone(box):
    assert box.setup() == 0
    assert box.units.on is False
    assert ForgeSettings.enabled() and ForgeSettings.role() == ROLE_MIRROR
    assert not ForgeSettings.config_path().exists()


def at_a_terminal(monkeypatch, answer: str) -> list[str]:
    asked: list[str] = []

    def typed(question: str = "") -> str:
        asked.append(question)
        if not answer:
            raise EOFError
        return answer

    monkeypatch.setattr("sys.stdin", Mock(isatty=lambda: True))
    monkeypatch.setattr("builtins.input", typed)
    return asked


@pytest.mark.parametrize("answer", ["n", ""])
def test_setup_asks_before_the_desktop_goes_off_and_a_no_changes_nothing(
    box, monkeypatch, capsys, answer
):
    asked = at_a_terminal(monkeypatch, answer)
    assert box.setup() == 1
    assert len(asked) == 1 and "text-only" in capsys.readouterr().out
    assert set(box.states().values()) == {"running"} and box.units.on
    assert box.env.system.default_target() == "graphical.target"
    assert AdvisorState.read(box.root) == AdvisorState()


def test_one_yes_turns_the_desktop_off_and_remove_brings_it_back(box, monkeypatch):
    asked = at_a_terminal(monkeypatch, "y")
    assert box.setup() == 0
    assert len(asked) == 1 and box.env.system.default_target() == "multi-user.target"
    assert box.setup() == 0
    assert len(asked) == 1  # it is off already
    assert run(box.env, "remove") == 0
    assert box.env.system.default_target() == "graphical.target"


def test_setup_that_keeps_the_desktop_asks_nothing(box, monkeypatch):
    asked = at_a_terminal(monkeypatch, "n")
    assert run(box.env, "setup", "--half", "0", "--peer", "peer-a", "--keep-desktop") == 0
    assert not asked and box.env.system.default_target() == "graphical.target"


def test_a_setup_that_fails_starts_the_services_again(box, monkeypatch):
    seen = {}

    def broken(model_dir, half):
        seen.update(box.states())
        raise RuntimeError("the engine ended")

    monkeypatch.setattr(box.engine, "load", broken)
    assert box.setup() == 1
    assert set(seen.values()) == {"exited"}
    assert set(box.states().values()) == {"running"}
    assert box.units.on is False, "an old copy of the forge stays off"


def test_the_forge_of_record_is_moved_before_the_machine_becomes_an_advisor(box, capsys):
    ForgeSettings.update_state(role=ROLE_RECORD)
    assert box.setup() == 1
    out = capsys.readouterr().out
    assert "forge of record" in out and "ragon-admin forge promote" in out
    assert box.units.on and set(box.states().values()) == {"running"}
    assert box.env.source.served == [] and not AdvisorState.read(box.root).installed


# -- `server start` --------------------------------------------------------------------------------------


@pytest.mark.parametrize("name", SIDECARS)
def test_server_start_on_an_advisor_machine_stops_a_service_that_runs(advisor, name, capsys):
    """A person started it by hand, or the machine was set up by an older Ragon."""
    advisor.set_containers({name: "running"})
    advisor.server_start()
    assert advisor.states() == {name: "exited"}
    assert capsys.readouterr().out.count(ONE_LINE) == 1


def test_server_start_on_an_advisor_machine_stops_a_forge_that_runs(advisor, capsys):
    advisor.units.on = True
    advisor.server_start()
    assert advisor.units.on is False
    assert capsys.readouterr().out.count(ONE_LINE) == 1


def test_server_start_on_an_advisor_machine_creates_nothing(advisor, monkeypatch, capsys):
    monkeypatch.setattr(GoogleService, "start", REAL_GOOGLE_SERVICE_START)
    monkeypatch.setattr(ImageSearchSidecar, "start", REAL_IMAGE_SEARCH_START)
    monkeypatch.setattr(SpeechSidecar, "start", REAL_SPEECH_START)
    advisor.set_containers({})
    before = len(advisor.docker.argv())
    advisor.server_start()
    changed = {argv[0] for argv in advisor.docker.argv()[before:]}
    assert advisor.states() == {} and not changed & {"run", "create", "pull", "start"}
    assert capsys.readouterr().out.count("\n") == 2  # what is off here, and the refusal


def test_server_start_stops_even_the_forge_of_record_and_says_how_to_get_it_back(advisor, capsys):
    ForgeSettings.update_state(role=ROLE_RECORD)
    advisor.units.on = True
    advisor.server_start()
    said = capsys.readouterr().out
    assert not advisor.units.on
    assert "forge of record" in said and "ragon-admin forge promote" in said
    assert ForgeSettings.enabled() and ForgeSettings.role() == ROLE_RECORD
    assert run(advisor.env, "remove") == 0
    assert advisor.units.on


def test_a_windows_half_claims_nothing_that_it_did_not_stop(advisor, monkeypatch, capsys):
    """Its services are Windows programs, which this change does not stop."""
    monkeypatch.setattr("sys.platform", "win32")
    advisor.server_start()
    assert "Off here" not in capsys.readouterr().out
    rows = dict(Cli._advisor_machine_rows())
    assert rows == {"Machine Role": "advisor"}


def test_a_service_that_does_not_stop_is_named(advisor, monkeypatch, capsys):
    advisor.units.on = True
    monkeypatch.setattr(
        ForgeService,
        "systemctl",
        lambda *a: subprocess.CompletedProcess(a, 0 if a[0] == "is-active" else 1, "", "no bus"),
    )
    advisor.server_start()
    out = capsys.readouterr().out
    assert "no bus" in out and FORGE in out


def test_server_start_on_a_normal_node_does_what_it_did(box, monkeypatch, capsys):
    doubles = []
    for sidecar in (GoogleService, ImageSearchSidecar, SpeechSidecar):
        doubles.append(Mock(return_value=True))
        monkeypatch.setattr(sidecar, "ensure_on_node", doubles[-1])
    Cli._ensure_node_sidecars(CONFIG, "m")  # the step that brings a node's services up
    assert [double.call_count for double in doubles] == [1, 1, 1]
    assert set(box.states().values()) == {"running"} and box.units.on
    assert box.units.asked == []
    assert not {argv[0] for argv in box.docker.argv()} & {"stop", "start", "rm", "run"}
    assert capsys.readouterr().out == "" and not box.root.exists()


# -- the normal model server -----------------------------------------------------------------------------


def test_setup_stops_the_model_server_before_the_model_loads(box, monkeypatch, capsys):
    """On whichever port it runs. The gate in front of it stays: a primary signs its clients in there."""
    monkeypatch.setattr(NodeServiceFile, "update", told := Mock(return_value=None))
    box.set_containers(dict.fromkeys((SERVER, OTHER_PORT, DIFFUSION, GATE), "running"))
    seen = {}
    monkeypatch.setattr(box.engine, "load", lambda *a: seen.update(box.states()))
    assert box.setup() == 0
    assert seen == {
        **dict.fromkeys((SERVER, OTHER_PORT, DIFFUSION), "exited"),
        GATE: "running",
    }
    assert any(call.kwargs.get("state") == "stopped" for call in told.call_args_list)
    said = [line for line in capsys.readouterr().out.splitlines() if ONE_LINE in line]
    assert len(said) == 1 and "the model server" in said[0]


def test_a_setup_whose_model_server_does_not_stop_loads_nothing(box, monkeypatch, capsys):
    box.set_containers({SERVER: "running"})
    monkeypatch.setenv("FAKE_DOCKER_STOP_FAILS", SERVER)
    monkeypatch.setattr(box.engine, "load", load := Mock())
    assert box.setup() == 1
    load.assert_not_called()
    assert "`ragon-admin server stop --port 8000`" in capsys.readouterr().out
    assert AdvisorState.read(box.root) == AdvisorState()
    assert box.started_servers(wait_s=0.5) == []  # it never stopped


def test_a_setup_that_cannot_see_whether_a_model_server_runs_loads_nothing(
    box, monkeypatch, capsys
):
    (box.docker.root / "state.json").write_text("not json")
    monkeypatch.setattr(box.engine, "load", load := Mock())
    assert box.setup() == 1
    load.assert_not_called()
    assert "whether a model server runs" in capsys.readouterr().out


@pytest.fixture
def no_docker(tmp_path, monkeypatch):
    """No `docker` on PATH, as in a session or a unit with a short one."""
    (empty := tmp_path / "no-programs").mkdir()
    monkeypatch.setenv("PATH", str(empty))


@pytest.mark.xfail(strict=True, reason="bug #7100: Windows adapter ignores PATH")
def test_windows_docker_adapter_respects_the_absent_client(box, no_docker):
    script = box.docker.root / "bin" / "docker"
    run = _through_python(subprocess.run, script)

    with pytest.raises(FileNotFoundError):
        run(["docker", "ps"], capture_output=True, check=True)


def test_a_setup_without_the_docker_client_loads_nothing(box, monkeypatch, no_docker, capsys):
    """The client is missing, which says nothing about the servers that run (#4012)."""
    box.set_containers({SERVER: "running"})
    monkeypatch.setattr(box.engine, "load", load := Mock())
    assert box.setup() == 1
    load.assert_not_called()
    assert "whether a model server runs" in capsys.readouterr().out
    assert not AdvisorServeOnly.on()


def test_a_mac_without_docker_loads_its_stage(box, monkeypatch, no_docker):
    """No model server of a Mac is a container, so a missing Docker leaves nothing unknown."""
    original = subprocess.run

    def without_native_model(argv, *args, **kwargs):
        if list(argv[1:]) == ["server", "status"]:
            report = "service_state: not installed\nsupervisor: absent\nprobe: no answer\n"
            return subprocess.CompletedProcess(argv, 3, report, "")
        return original(argv, *args, **kwargs)

    monkeypatch.setattr(subprocess, "run", without_native_model)
    monkeypatch.setattr("sys.platform", "darwin")
    monkeypatch.setattr(box.engine, "load", load := Mock())
    assert box.setup() == 0
    load.assert_called_once()


def test_setup_stops_the_guard_of_the_model_server_after_the_server(box, monkeypatch):
    """Its unit is enabled: left on, it would come back at every start of the machine."""
    box.set_containers({SERVER: "running"})
    seen = []
    monkeypatch.setattr(PsiGuardUnit, "stop", lambda: seen.append(box.states()[SERVER]))
    assert box.setup() == 0
    assert seen == ["exited"]


def test_a_model_server_that_does_not_stop_keeps_its_guard(box, monkeypatch):
    box.set_containers({SERVER: "running"})
    monkeypatch.setenv("FAKE_DOCKER_STOP_FAILS", SERVER)
    monkeypatch.setattr(PsiGuardUnit, "stop", stopped := Mock())
    assert box.setup() == 1
    stopped.assert_not_called()


def test_a_setup_that_fails_brings_the_model_server_back(box, monkeypatch, capsys):
    box.set_containers({SERVER: "running"})
    monkeypatch.setattr(box.engine, "load", Mock(side_effect=RuntimeError("the engine ended")))
    assert box.setup() == 1
    assert box.started_servers() == [SERVER_START]
    assert "emergency-restart.log" in capsys.readouterr().out
    assert AdvisorState.read(box.root).services_off == [SERVER]  # until that one answers
    assert box.server_start() == 0
    assert AdvisorState.read(box.root).services_off == []


def test_a_setup_that_is_cut_off_brings_the_model_server_back(box, monkeypatch):
    box.set_containers({SERVER: "running"})
    monkeypatch.setattr(box.engine, "load", Mock(side_effect=KeyboardInterrupt))
    with pytest.raises(KeyboardInterrupt):
        box.setup()
    assert box.started_servers() == [SERVER_START]


def test_a_failed_second_setup_leaves_the_model_server_off_for_the_half_it_puts_back(
    box, monkeypatch
):
    box.set_containers({SERVER: "running"})
    assert box.setup() == 0
    outcomes = iter([RuntimeError("the engine ended"), None])
    monkeypatch.setattr(box.engine, "load", Mock(side_effect=outcomes))
    assert box.setup() == 1
    assert box.started_servers(wait_s=0.5) == []
    assert AdvisorState.read(box.root).services_off == [SERVER, FORGE_NAME]
    assert run(box.env, "remove") == 0
    assert box.started_servers() == [SERVER_START]


def test_after_a_setup_that_was_killed_remove_brings_the_model_server_back(
    box, monkeypatch, capsys
):
    """Nothing ran after the kill: the record on the disk is all there is."""
    box.set_containers({SERVER: "running"})
    monkeypatch.setattr(box.engine, "load", Mock(side_effect=KeyboardInterrupt))
    monkeypatch.setattr("dreamference.advisor.service.AdvisorService._undo", lambda *a: None)
    with pytest.raises(KeyboardInterrupt):
        box.setup()
    capsys.readouterr()
    assert box.server_start() == 1 and box.launched == 0
    assert "`ragon-admin advisor remove`" in capsys.readouterr().out.splitlines()[-1]
    assert run(box.env, "remove") == 0
    assert box.started_servers() == [SERVER_START]


@pytest.mark.parametrize("wipe", [False, True])
def test_the_end_of_the_pairing_brings_the_model_server_back_and_a_wipe_does_not(box, wipe):
    box.set_containers({SERVER: "running"})
    assert box.setup() == 0
    with LinkAuthorization.interval(
        box.root, "node-b", lambda stage: "node-b", end=True, wipe=wipe
    ):
        pass
    assert box.started_servers(wait_s=0.5 if wipe else 10) == ([] if wipe else [SERVER_START])


def test_remove_starts_no_model_server_that_did_not_run(box):
    box.set_containers({SERVER: "exited"})
    assert box.setup() == 0
    assert run(box.env, "remove") == 0
    assert box.started_servers(wait_s=0.5) == []


def test_server_start_on_an_advisor_machine_starts_no_model_server(advisor, monkeypatch, capsys):
    """It stops one that runs all the same, and never says that a model loads here."""
    monkeypatch.setattr(NodeAdvertiser, "on_server_starting", loading := Mock())
    advisor.set_containers({SERVER: "running"})
    assert advisor.server_start() == 1
    assert advisor.launched == 0 and advisor.states() == {SERVER: "exited"}
    loading.assert_not_called()
    last = capsys.readouterr().out.splitlines()[-1]
    assert last.startswith("❌") and "`ragon-admin advisor remove`" in last


def test_a_server_start_that_retries_the_rest_starts_one_model_server(box, monkeypatch):
    """The end of the setup could not start it: this command does, itself and once."""
    box.set_containers({SERVER: "running"})
    assert box.setup() == 0
    program = Path.home() / ".local/bin/ragon-admin"
    program.chmod(0o644)
    assert run(box.env, "remove") == 0
    assert AdvisorState.read(box.root).services_off == [SERVER]
    program.chmod(0o755)
    for sidecar in (GoogleService, ImageSearchSidecar, SpeechSidecar):
        monkeypatch.setattr(sidecar, "ensure_on_node", Mock(return_value=None))
    assert box.server_start() == 0 and box.launched == 1
    assert box.started_servers(wait_s=0.5) == []
    assert AdvisorState.read(box.root).services_off == []


def test_a_model_set_from_the_primary_changes_nothing_on_an_advisor_machine(
    advisor, monkeypatch, capsys
):
    monkeypatch.setattr(NodeServe, "run_admin", admin := Mock(return_value=0))
    assert NodeServe.serve("set-model qwen3.8-27b-nvfp4-dflash2") == 1
    admin.assert_not_called()
    assert "`ragon-admin advisor remove`" in capsys.readouterr().err


# -- the guard of a model server that still runs ----------------------------------------------------------


def cut_the_first_stop(monkeypatch, name: str) -> None:
    """Ctrl-C while `docker stop` waits: the command ends at once, the container does not."""
    docker, cut = AdvisorServeOnly._docker, []

    def command(*arguments: str) -> str:
        if arguments == ("stop", name) and not cut:
            cut.append(name)
            raise KeyboardInterrupt
        return docker(*arguments)

    monkeypatch.setattr(AdvisorServeOnly, "_docker", staticmethod(command))


@pytest.mark.parametrize("stuck", [SERVER, OTHER_PORT])
def test_a_model_server_that_setup_could_not_stop_has_its_guard_again(
    box, guard, monkeypatch, stuck
):
    """Also when another one is stopped after it, which turns the one guard of the machine off."""
    guard.watches = stuck
    box.set_containers(dict.fromkeys((SERVER, OTHER_PORT), "running"))
    monkeypatch.setenv("FAKE_DOCKER_STOP_FAILS", stuck)
    assert box.setup() == 1
    assert box.states()[stuck] == "running" and guard.watches == stuck


@pytest.mark.parametrize("stuck", [SERVER, OTHER_PORT])
def test_a_model_server_that_server_start_could_not_stop_has_its_guard_again(
    advisor, guard, monkeypatch, stuck
):
    guard.watches = stuck
    advisor.set_containers(dict.fromkeys((SERVER, OTHER_PORT), "running"))
    monkeypatch.setenv("FAKE_DOCKER_STOP_FAILS", stuck)
    assert advisor.server_start() == 1
    assert sorted(advisor.states().values()) == ["exited", "running"]
    assert guard.watches == stuck


def test_a_model_server_whose_stop_was_cut_off_has_its_guard_again(box, guard, monkeypatch):
    guard.watches = SERVER
    box.set_containers({SERVER: "running"})
    monkeypatch.setenv("FAKE_DOCKER_STOP_FAILS", SERVER)
    cut_the_first_stop(monkeypatch, SERVER)
    with pytest.raises(KeyboardInterrupt):
        box.setup()
    assert box.states() == {SERVER: "running"} and guard.watches == SERVER


def test_a_model_server_that_ends_after_its_stop_was_cut_off_comes_back(box, monkeypatch):
    """Docker goes on with a stop whose command is gone, so `running` is not the last word."""
    box.set_containers({SERVER: "running"})
    cut_the_first_stop(monkeypatch, SERVER)
    with pytest.raises(KeyboardInterrupt):
        box.setup()
    assert box.states() == {SERVER: "exited"}
    assert box.started_servers() == [SERVER_START]


def test_remove_guards_the_model_server_that_a_killed_setup_had_not_stopped_yet(box, guard):
    """Whatever took its guard: an earlier Ragon stopped that before the server."""
    AdvisorState(half=0, services_off=[SERVER]).write(box.root)
    box.set_containers({SERVER: "running"})
    assert run(box.env, "remove") == 0
    assert guard.watches == SERVER and box.started_servers(wait_s=0.5) == []
    assert AdvisorState.read(box.root).services_off == []


@pytest.mark.parametrize("stuck", [SERVER, OTHER_PORT])
def test_server_stop_leaves_a_server_that_still_runs_its_guard(box, guard, monkeypatch, stuck):
    """The command that a refused setup names: its own server does not stop, or another one runs."""
    guard.watches = stuck
    box.set_containers({SERVER: "running", stuck: "running"})
    monkeypatch.setenv("FAKE_DOCKER_STOP_FAILS", stuck)
    VLLMServerManager(host="http://localhost:8000").stop_server(port=8000)
    assert box.states()[stuck] == "running" and guard.watches == stuck


@pytest.mark.parametrize("why", [KeyboardInterrupt, FileNotFoundError])
def test_a_server_stop_that_does_not_finish_leaves_the_guard(box, guard, monkeypatch, why):
    """Cut off, or without a docker to ask: the server may run on, so its guard stays (#4015)."""
    box.set_containers({SERVER: "running"})
    guard.watches = SERVER
    docker = subprocess.run

    def cut(argv, *args, **kwargs):
        if argv[:2] == ["docker", "stop"]:
            raise why
        return docker(argv, *args, **kwargs)

    monkeypatch.setattr(subprocess, "run", cut)
    with pytest.raises(why):
        VLLMServerManager(host="http://localhost:8000").stop_server(port=8000)
    assert box.states()[SERVER] == "running" and guard.watches == SERVER


def test_the_guard_stays_when_docker_does_not_say_what_runs(box, guard):
    guard.watches = SERVER
    (box.docker.root / "state.json").write_text("not json")
    VLLMServerManager(host="http://localhost:8000").stop_server(port=8000)
    assert guard.watches == SERVER


def test_the_guard_stays_when_docker_does_not_answer_in_time(box, guard, monkeypatch):
    guard.watches, real = SERVER, subprocess.run

    def run_or_hang(argv, *args, **kwargs):
        if argv == RUNNING_SERVERS:
            raise subprocess.TimeoutExpired(argv, 1)
        return real(argv, *args, **kwargs)

    monkeypatch.setattr(subprocess, "run", run_or_hang)
    VLLMServerManager(host="http://localhost:8000").stop_server(port=8000)
    assert guard.watches == SERVER


def test_a_server_that_stopped_needs_no_guard(box, guard):
    guard.watches = SERVER
    box.set_containers({SERVER: "running"})
    VLLMServerManager(host="http://localhost:8000").stop_server(port=8000)
    assert box.states() == {SERVER: "exited"} and guard.watches is None


def test_a_setup_guards_every_server_until_the_last_one_stopped(box, guard, monkeypatch):
    """A kill between two stops must not leave the second one without a guard."""
    guard.watches = OTHER_PORT
    box.set_containers(dict.fromkeys((SERVER, OTHER_PORT), "running"))
    docker, seen = AdvisorServeOnly._docker, []

    def command(*arguments: str) -> str:
        if arguments[0] == "stop":
            seen.append(guard.watches)
        return docker(*arguments)

    monkeypatch.setattr(AdvisorServeOnly, "_docker", staticmethod(command))
    assert box.setup() == 0
    assert seen == [OTHER_PORT, OTHER_PORT] and guard.watches is None


@pytest.mark.parametrize("runs", [SERVER, OTHER_PORT])
def test_a_launch_that_was_cut_off_leaves_what_runs_its_guard(box, guard, runs):
    """`docker run` may have started the container before it was cut off."""
    guard.watches = runs
    box.set_containers({runs: "running"})
    VLLMServerManager(host="http://localhost:8000")._abandon_launch(8000)
    assert guard.watches == runs


# -- model servers that wait on record --------------------------------------------------------------------


@pytest.fixture
def waiting(box, monkeypatch):
    """No advisor machine any more, whose two model servers could not be started again."""
    box.set_containers(dict.fromkeys((SERVER, OTHER_PORT), "running"))
    assert box.setup() == 0
    program = Path.home() / ".local/bin/ragon-admin"
    program.chmod(0o644)
    assert run(box.env, "remove") == 0
    program.chmod(0o755)
    assert sorted(AdvisorState.read(box.root).services_off) == [SERVER, OTHER_PORT]
    for sidecar in (GoogleService, ImageSearchSidecar, SpeechSidecar):
        monkeypatch.setattr(sidecar, "ensure_on_node", Mock(return_value=None))
    return box


def test_a_server_start_keeps_the_server_of_another_port_on_record(waiting, capsys):
    capsys.readouterr()
    assert waiting.server_start() == 0
    assert AdvisorState.read(waiting.root).services_off == [OTHER_PORT]
    assert "`ragon-admin server start --port 8011`" in capsys.readouterr().out
    assert run(waiting.env, "remove") == 0
    assert waiting.started_servers() == ["server start --port 8011"]


def test_a_server_start_that_launches_nothing_keeps_its_server_on_record(waiting):
    waiting.launch_fails = True
    assert waiting.server_start() == 1
    assert sorted(AdvisorState.read(waiting.root).services_off) == [SERVER, OTHER_PORT]


def test_a_server_start_in_the_background_that_launches_nothing_can_be_tried_again(box):
    """The command ran, which says nothing about the model server that it was to launch."""
    box.set_containers({SERVER: "running"})
    assert box.setup() == 0
    assert run(box.env, "remove") == 0
    assert box.started_servers() == [SERVER_START]
    box.asked.unlink()
    assert run(box.env, "remove") == 0
    assert box.started_servers() == [SERVER_START]


def test_a_replacement_that_failed_after_the_old_container_was_gone_is_tried_again(box):
    """`server start` removes the old container before it creates the new one (#4014)."""
    box.set_containers({SERVER: "running"})
    assert box.setup() == 0
    assert run(box.env, "remove") == 0
    assert box.started_servers() == [SERVER_START]
    VLLMServerManager(host="http://localhost:8000")._remove_old_engine(SERVER, 8000)
    assert SERVER not in box.states()
    box.asked.unlink()
    assert run(box.env, "remove") == 0
    assert SERVER in AdvisorState.read(box.root).services_off
    assert box.started_servers() == [SERVER_START]


def test_a_server_that_never_answered_stays_on_record(waiting, capsys):
    """Its launch worked and its load did not, which leaves the machine without a server."""
    waiting.answers = False
    assert waiting.server_start() == 1 and waiting.launched == 1
    assert sorted(AdvisorState.read(waiting.root).services_off) == [SERVER, OTHER_PORT]


def test_a_remove_while_the_server_loads_keeps_it_on_record(waiting):
    waiting.set_containers({SERVER: "running", OTHER_PORT: "running"})
    waiting.answers = False
    assert run(waiting.env, "remove") == 0
    assert sorted(AdvisorState.read(waiting.root).services_off) == [SERVER, OTHER_PORT]
    assert waiting.started_servers(wait_s=0.5) == []  # it is loading: no second one
    waiting.answers = True
    assert run(waiting.env, "remove") == 0
    assert AdvisorState.read(waiting.root).services_off == []


def test_server_remove_takes_its_server_off_the_record(waiting, monkeypatch):
    """The way to say that it is not to come back; a container that is gone does not say so."""
    monkeypatch.setattr(Cli, "_end_node_sidecars", lambda *a, **k: None)
    with contextlib.suppress(SystemExit):
        Cli.run_cli(["server", "remove", "--port", "8011"])
    assert AdvisorState.read(waiting.root).services_off == [SERVER]


def test_the_model_server_comes_back_with_the_program_beside_the_interpreter(
    box, tmp_path, monkeypatch
):
    """An install without `~/.local/bin/ragon-admin`, and a PATH that does not name it (#4016)."""
    box.set_containers({SERVER: "running"})
    assert box.setup() == 0
    programs = tmp_path / "venv" / "bin"
    programs.mkdir(parents=True)
    (Path.home() / ".local/bin/ragon-admin").rename(programs / "ragon-admin")
    monkeypatch.setattr(sys, "executable", str(programs / "python"))
    monkeypatch.setenv("PATH", os.pathsep.join([str(box.docker.root / "bin"), "/usr/bin", "/bin"]))
    assert run(box.env, "remove") == 0
    assert box.started_servers() == [SERVER_START]


def test_status_after_a_remove_that_was_cut_off_names_the_way_back(box, monkeypatch, capsys):
    box.set_containers({SERVER: "running"})
    assert box.setup() == 0
    with monkeypatch.context() as patched:
        patched.setattr(AdvisorServeOnly, "turn_on_again", Mock(side_effect=KeyboardInterrupt))
        with pytest.raises(KeyboardInterrupt):
            run(box.env, "remove")
    capsys.readouterr()
    assert run(box.env, "status") == 3
    out = capsys.readouterr().out
    assert "the model server" in out and "`ragon-admin advisor remove`" in out
    assert run(box.env, "remove") == 0
    assert box.started_servers() == [SERVER_START]


# -- a server start and a setup at the same time ----------------------------------------------------------


def test_a_server_start_that_a_setup_overtook_starts_no_model_server(box, monkeypatch):
    """It had passed its first check for a half before the setup began (#3887)."""
    box.set_containers({})
    prepare = Cli._prepare_model_load

    def overtaken(*args):
        prepared = prepare(*args)
        assert box.setup() == 0
        return prepared

    monkeypatch.setattr(Cli, "_prepare_model_load", staticmethod(overtaken))
    assert box.server_start() == 1
    assert box.launched == 0 and AdvisorState.read(box.root).installed


def launch_for_real(
    monkeypatch, at_the_gate=lambda: None, before_docker_run=lambda: None, pressure=None
) -> None:
    """`VLLMServerManager.start_server` with the host's checks stood in, on the stand-in docker.

    Args:
        monkeypatch: The pytest fixture.
        at_the_gate: Runs after the old container was removed and before the new one is created.
        before_docker_run: Runs just before Docker receives the new launch.
        pressure: What the kernel reports of memory pressure; None for a host without a memory guard.
    """
    real = subprocess.run
    manager = VLLMServerManager(host="http://localhost:8000")
    _quiet_start(monkeypatch, manager, gate_starts=True)
    # Before the start: it decides whether to guard the load before it removes the old engine.
    monkeypatch.setattr(psi_watchdog, "read_memory_pressure_full", lambda: pressure)

    def docker_only(argv, *args, **kwargs):
        if argv[:2] == ["docker", "run"]:
            before_docker_run()
        if argv[0] == "docker":
            return real(argv, *args, **kwargs)
        return subprocess.CompletedProcess(argv, 0, "", "")

    monkeypatch.setattr(subprocess, "run", docker_only)
    monkeypatch.setattr(ModelGate, "stop", lambda *a: None)
    monkeypatch.setattr(
        manager,
        "build_launch_command",
        lambda **_: ["docker", "run", "--name", SERVER, "image"],
    )
    monkeypatch.setattr(ModelGate, "start", lambda *a: at_the_gate() or True)
    monkeypatch.setattr(manager.streamer, "start_streaming", lambda stream: None)
    manager.start_server(port=8000)
    manager.process.wait(timeout=30)


@pytest.mark.usefixtures("airgap_off")
def test_a_setup_waits_until_a_server_start_has_its_container_and_stops_it(box, monkeypatch):
    """In between neither the half nor the container is there for the other one to see (#3887)."""
    box.set_containers({SERVER: "exited"})
    beside = []
    monkeypatch.setattr(box.engine, "load", lambda *a: beside.append(box.states()[SERVER]))
    setup = threading.Thread(target=box.setup)

    def at_the_gate() -> None:
        setup.start()
        setup.join(timeout=1.5)

    launch_for_real(monkeypatch, at_the_gate)
    setup.join(timeout=60)
    assert beside == ["exited"] and box.states()[SERVER] == "exited"
    assert SERVER in AdvisorState.read(box.root).services_off


@pytest.mark.usefixtures("airgap_off")
def test_a_launch_on_a_machine_with_a_half_removes_and_creates_nothing(advisor, monkeypatch):
    advisor.set_containers({SERVER: "exited"})
    with pytest.raises(SystemExit):
        launch_for_real(monkeypatch)
    assert advisor.states() == {SERVER: "exited"}


@pytest.fixture(params=["no folder", "a folder"])
def plain_windows(request, box, monkeypatch, tmp_path):
    """A Windows machine without an Advisor stage; gives all that is seen of the box's Advisor folder."""
    scm, folder = FakeWindowsSCM(), tmp_path / "RagonAdvisor"
    if request.param == "a folder":
        folder.mkdir()
    monkeypatch.setattr(windows_access_list, "windows_dacl", scm.dacl)
    monkeypatch.setattr(windows_access_list, "set_windows_dacl", scm.set_dacl)
    monkeypatch.setattr(WindowsServiceManager, "here", staticmethod(lambda: True))
    monkeypatch.setattr(WindowsServiceManager, "exists", lambda self: False)
    monkeypatch.setattr(WindowsServiceManager, "machine_path", staticmethod(lambda: folder))
    monkeypatch.setattr(WindowsServiceManager, "machine_folder", MACHINE_FOLDER)
    return lambda: (folder.exists(), sorted(folder.glob("*")), list(scm.commands))


@pytest.mark.usefixtures("airgap_off", "guard")
@pytest.mark.parametrize("command", ["start", "stop", "stop and start", "remove"])
def test_a_model_server_leaves_the_box_folder_of_a_windows_machine_without_the_advisor(
    box, plain_windows, monkeypatch, command
):
    """Only a setup makes that folder, its lock file or its access list (#4326)."""
    box.set_containers({SERVER: "exited" if command == "start" else "running"})
    before = plain_windows()
    for name in ("stop", "remove", "stop_accounts", "stop_web"):
        monkeypatch.setattr(ModelGate, name, lambda *a: None)
    manager = VLLMServerManager(host="http://localhost:8000")
    if command.startswith("stop"):
        manager.stop_server(port=8000)
        assert box.states() == {SERVER: "exited"} and plain_windows() == before
    if command.endswith("start"):
        launch_for_real(monkeypatch)
        assert box.states() == {SERVER: "running"}
    if command == "remove":
        manager.remove_server(port=8000)
        assert box.states() == {}
    assert plain_windows() == before


@pytest.fixture
def held(box):
    """Another command that holds the advisor's lock, until the event is set."""
    ready, done = threading.Event(), threading.Event()

    def hold() -> None:
        with LinkAuthorization.lock(box.root):
            ready.set()
            done.wait(60)

    holder = threading.Thread(target=hold)
    holder.start()
    assert ready.wait(30)
    yield done
    done.set()
    holder.join(timeout=30)


@contextlib.contextmanager
def child_process(context, command):
    child = context.Process(target=command)
    child.start()
    try:
        yield child
    finally:
        if child.is_alive():
            child.kill()
            child.join(timeout=10)
        child.close()


@pytest.mark.skipif(sys.platform != "linux", reason="the PSI user unit and fork are Linux fixtures")
@pytest.mark.usefixtures("airgap_off")
@pytest.mark.parametrize("killed", [False, True], ids=["continues", "killed"])
def test_a_stop_leaves_the_guard_of_a_server_that_another_command_starts(box, monkeypatch, killed):
    """Stop one server while a separate start has armed the guard but has yet to ask Docker."""
    context = multiprocessing.get_context("fork")
    armed, continue_starting = context.Event(), context.Event()
    box.set_containers({OTHER_PORT: "running"})
    active = box.asked.with_name("guard-active")

    def systemctl(verb, *_args, **_kwargs):
        if verb == "restart":
            active.touch()
        elif verb == "stop":
            active.unlink(missing_ok=True)
        return True

    # Its unit file is in the test's home and its systemctl is the one above. Without the real stop
    # nothing could take the guard away, and this test would pass on a stop that does.
    monkeypatch.setattr(PsiGuardUnit, "_systemctl", staticmethod(systemctl))
    for name, method in REAL_GUARD.items():
        monkeypatch.setattr(PsiGuardUnit, name, method)

    def start():
        def wait_after_arming():
            assert PsiGuardUnit.container() == SERVER and active.exists()
            armed.set()
            assert continue_starting.wait(30)

        launch_for_real(monkeypatch, before_docker_run=wait_after_arming, pressure=(0.0, 0.0))

    def stop():
        assert VLLMServerManager(host="http://localhost:8011").stop_server(port=8011)

    with child_process(context, start) as launch:
        assert armed.wait(20)
        assert box.states() == {OTHER_PORT: "running"}
        with child_process(context, stop) as stopping:
            stopping.join(timeout=15)
            assert stopping.exitcode == 0
        assert box.states() == {OTHER_PORT: "exited"}
        assert PsiGuardUnit.container() == SERVER and active.exists()
        expected = {OTHER_PORT: "exited"}
        if killed:
            launch.kill()
            exit_code = -signal.SIGKILL
        else:
            continue_starting.set()
            expected[SERVER] = "running"
            exit_code = 0
        launch.join(timeout=20)
        assert launch.exitcode == exit_code
        assert box.states() == expected
        with LinkAuthorization.lock(box.root, wait_s=0):
            assert PsiGuardUnit.container() == SERVER and active.exists()


@pytest.mark.usefixtures("airgap_off")
def test_a_launch_waits_for_the_remove_that_asked_for_it(box, held, monkeypatch):
    """`advisor remove` starts the server while it still holds the lock."""
    box.set_containers({})
    threading.Timer(1.5, held.set).start()
    launch_for_real(monkeypatch)
    assert box.states() == {SERVER: "running"}


@pytest.mark.usefixtures("airgap_off")
def test_a_launch_that_waits_too_long_refuses_and_creates_nothing(box, held, monkeypatch, capsys):
    box.set_containers({SERVER: "exited"})
    monkeypatch.setattr("dreamference.advisor.serve_only.ADMISSION_WAIT_S", 0.3)
    began = time.monotonic()
    with pytest.raises(SystemExit) as end:
        launch_for_real(monkeypatch)
    assert time.monotonic() - began < 6  # two tries of a second each, and not the holder's minute
    assert end.value.code == 1 and "Another command" in capsys.readouterr().out
    assert box.states() == {SERVER: "exited"}


def launch_during_a_setup(box, then=lambda launch: None) -> bool:
    """Whether a launch that found the lock busy was let in, when the lock's holder set a half up.

    Args:
        box: The machine.
        then: Gets the launch's thread after the setup, before the lock is free.
    """
    let_in = []

    def launches() -> None:
        with contextlib.suppress(SystemExit), AdvisorServeOnly.admission():
            let_in.append(True)

    launch = threading.Thread(target=launches)
    with LinkAuthorization.lock(box.root):
        launch.start()
        launch.join(0.5)
        assert launch.is_alive() and box.setup() == 0
        then(launch)
    launch.join(30)
    assert not launch.is_alive()
    return bool(let_in)


def test_a_launch_that_gets_the_lock_after_a_setup_refuses(box, monkeypatch):
    monkeypatch.setattr("dreamference.advisor.serve_only.ADMISSION_TRY_S", 30)  # one try
    assert not launch_during_a_setup(box)


def test_a_launch_refuses_while_the_half_still_loads(box):
    """The load takes minutes and keeps the lock."""

    def refuses(launch) -> None:
        launch.join(10)
        assert not launch.is_alive()

    assert not launch_during_a_setup(box, refuses)


def test_a_launch_refuses_while_the_half_loads_after_a_slow_service_stop(box, monkeypatch):
    """On a loaded host setup still stops services when admission first rechecks the state."""
    units = box.units

    def slow_systemctl(*arguments: str) -> subprocess.CompletedProcess:
        if arguments[0] in ("disable", "stop"):
            time.sleep(1.5)
        return units(*arguments)

    monkeypatch.setattr(ForgeService, "systemctl", slow_systemctl)
    seen: list[threading.Thread] = []

    def refuses(launch: threading.Thread) -> None:
        seen.append(launch)
        launch.join(10)
        assert not launch.is_alive()

    try:
        assert not launch_during_a_setup(box, refuses)
    finally:
        for launch in seen:
            launch.join(10)


def test_a_server_goes_off_the_record_when_its_load_ends(waiting, monkeypatch):
    """Before that it does not answer, and to ask it then would keep it on record for good."""
    waiting.answers = False

    def loads(*_) -> None:
        waiting.answers = waiting.loading.server_ready = True

    monkeypatch.setattr(Cli, "_wait_for_model_server", loads)
    waiting.server_start()
    assert SERVER not in AdvisorState.read(waiting.root).services_off


def test_a_server_that_a_setup_stopped_while_it_loaded_stays_on_record(box, monkeypatch):
    """Its start saw it answer just before the setup stopped it."""
    box.set_containers({})

    def answers_and_is_stopped(*_) -> None:
        box.set_containers({SERVER: "running"})
        assert box.setup() == 0
        box.loading.server_ready = True

    monkeypatch.setattr(Cli, "_wait_for_model_server", answers_and_is_stopped)
    box.server_start()
    assert SERVER in AdvisorState.read(box.root).services_off


def test_an_answer_that_a_setup_overtook_takes_no_server_off_the_record(box):
    """The setup held the lock while the `server start` waited to say that the server answers."""
    AdvisorState(services_off=[SERVER]).write(box.root)
    box.set_containers({SERVER: "running"})
    says = threading.Thread(target=AdvisorServeOnly().server_answers, args=(8000,))
    with LinkAuthorization.lock(box.root):
        says.start()
        says.join(0.5)  # it waits for the lock
        assert says.is_alive() and box.setup() == 0
    says.join(30)
    assert not says.is_alive()
    assert AdvisorState.read(box.root).services_off[0] == SERVER


def test_a_server_that_answers_no_more_stays_on_record(box):
    """A setup stopped it after its answer, failed and began to start it again."""
    AdvisorState(services_off=[SERVER]).write(box.root)
    box.answers = False
    AdvisorServeOnly().server_answers(8000)
    assert AdvisorState.read(box.root).services_off == [SERVER]
    box.answers = True
    AdvisorServeOnly().server_answers(8000)
    assert AdvisorState.read(box.root).services_off == []


def test_a_server_that_a_setup_stopped_hands_over_to_no_other_engine(box, monkeypatch):
    """The hand-over would take the gate down, where a primary signs its clients in."""
    box.set_containers({GATE: "running"})

    def stopped(*_) -> None:
        assert box.setup() == 0

    monkeypatch.setattr(Cli, "_wait_for_model_server", stopped)
    monkeypatch.setattr(Cli, "_may_fall_back", lambda *a: True)
    monkeypatch.setattr(VLLMServerManager, "stop_server", stop := Mock())
    monkeypatch.setattr(Cli, "run_cli", again := Mock())
    assert box.server_start() == 1
    stop.assert_not_called()
    again.assert_not_called()


# -- what cannot be told ----------------------------------------------------------------------------------


def test_a_record_that_cannot_be_read_admits_no_model_server(advisor, capsys):
    """It may name a half. Nothing is stopped or written, so that `advisor remove` finds all of it."""
    record = advisor.root / "state.json"
    record.write_text("{")
    advisor.set_containers({SEARCH: "running"})
    assert advisor.server_start() == 1 and advisor.launched == 0
    assert "`ragon-admin advisor remove`" in capsys.readouterr().out
    assert record.read_text() == "{" and advisor.states() == {SEARCH: "running"}
    assert advisor.env.system.default_target() == "multi-user.target"
    assert run(advisor.env, "text-only", "off") == 1 and record.read_text() == "{"
    assert run(advisor.env, "status") == 3
    assert "`ragon-admin advisor remove`" in capsys.readouterr().out
    assert run(advisor.env, "remove") == 0
    out = capsys.readouterr().out  # what the record named is lost, so the person is told
    assert "`ragon-admin server start`" in out and "set-default graphical.target" in out
    assert advisor.server_start() == 0


def test_a_setup_over_a_record_that_cannot_be_read_says_what_is_lost(advisor, capsys):
    (advisor.root / "state.json").write_text("{")
    assert advisor.setup() == 0 and AdvisorServeOnly.on()
    out = capsys.readouterr().out
    assert "`ragon-admin server start`" in out and "set-default graphical.target" in out


def test_a_failed_setup_over_a_record_that_cannot_be_read_starts_again_what_it_stopped(
    box, monkeypatch, capsys
):
    box.root.mkdir(parents=True, exist_ok=True)
    (box.root / "state.json").write_text("{")
    box.set_containers({SEARCH: "running"})
    monkeypatch.setattr(box.engine, "load", Mock(side_effect=RuntimeError("the engine ended")))
    assert box.setup() == 1
    assert box.states() == {SEARCH: "running"}
    capsys.readouterr()
    run(box.env, "status")
    assert "cannot be read" not in capsys.readouterr().out and not AdvisorServeOnly.on()


@pytest.mark.parametrize("overtaken", [False, True])
def test_a_diffusion_service_does_not_start_beside_a_half(box, monkeypatch, overtaken):
    """Also when the setup ran while the image was looked for."""
    box.set_containers({} if overtaken else {DIFFUSION: "exited"})
    manager = DiffusionServerManager(host="http://localhost:8001")
    monkeypatch.setattr(manager, "resolve_docker_image", lambda *_: "image")
    monkeypatch.setattr(manager, "require_everything_here", lambda *_: None)
    monkeypatch.setattr(manager, "image_is_here", lambda _: not overtaken or box.setup() == 0)
    command = ["docker", "run", "--name", DIFFUSION, "image"]
    monkeypatch.setattr(manager, "build_launch_command", lambda *_, **__: command)
    if not overtaken:
        assert box.setup() == 0
    before = box.states()
    with pytest.raises(SystemExit):
        manager.start_server("model", "main", port=8001)
    assert AdvisorState.read(box.root).installed and box.states() == before


def test_a_failed_second_setup_loads_no_half_beside_a_model_server(box, monkeypatch, capsys):
    assert box.setup() == 0
    box.set_containers({SERVER: "running"})
    monkeypatch.setenv("FAKE_DOCKER_STOP_FAILS", SERVER)
    monkeypatch.setattr(box.engine, "load", load := Mock())
    assert box.setup() == 1
    load.assert_not_called()
    assert AdvisorServeOnly.on()
    out = capsys.readouterr().out
    assert "Not everything could be put back" in out and "as they were before" not in out


# -- a setup that is cut off ------------------------------------------------------------------------------


@pytest.fixture(
    params=[
        "SIGTERM",
        pytest.param(
            "SIGHUP",
            marks=pytest.mark.skipif("sys.platform == 'win32'", reason="Windows has no SIGHUP"),
        ),
    ]
)
def cut(request):
    """A signal that ends a program, with a handler of the caller's in place."""
    number = getattr(signal, request.param)
    kept = Mock()
    before = signal.signal(number, kept)
    yield SimpleNamespace(number=number, kept=kept, send=lambda *_: os.kill(os.getpid(), number))
    signal.signal(number, before)


@pytest.mark.skipif(
    "sys.platform == 'win32'", reason="requires POSIX signal delivery to the current process"
)
def test_a_setup_that_a_signal_cuts_off_is_undone(box, monkeypatch, cut):
    """A dropped session sends SIGHUP, `kill` and a shutdown SIGTERM."""
    box.set_containers({SERVER: "running"})
    ignored = box.asked.with_name("ignored")
    program = Path.home() / ".local/bin/ragon-admin"
    disposition = f"import signal; print(signal.getsignal({cut.number}) == signal.SIG_IGN)"
    probe = shlex.join([sys.executable, "-c", disposition])
    program.write_text(
        f'#!/bin/sh\n{probe} > {shlex.quote(str(ignored))} && echo "$*" >> "{box.asked}"\n'
    )
    monkeypatch.setattr(box.engine, "load", cut.send)
    monkeypatch.setattr(box.engine, "unload", unload := Mock())
    with pytest.raises(SystemExit) as end:
        box.setup()
    assert end.value.code == 128 + cut.number
    assert unload.call_count == 2  # before the model loads, and to undo it
    assert box.started_servers() == [SERVER_START]
    assert box.env.system.default_target() == "graphical.target"
    assert not AdvisorServeOnly.on()
    cut.kept.assert_not_called()
    assert signal.getsignal(cut.number) is cut.kept
    assert ignored.read_text().strip() == "False"  # the model server can still be ended


@pytest.mark.skipif(
    "sys.platform == 'win32'", reason="requires POSIX signal delivery to the current process"
)
def test_a_signal_does_not_cut_the_undo_off(box, monkeypatch, cut):
    box.set_containers({SERVER: "running"})
    monkeypatch.setattr(box.engine, "load", Mock(side_effect=RuntimeError("the engine ended")))
    monkeypatch.setattr(box.engine, "unload", Mock(side_effect=[None, None]))
    restore = box.env.system.set_default_target

    def restoring(target: str) -> None:
        if target != "multi-user.target":
            cut.send()
        restore(target)

    monkeypatch.setattr(box.env.system, "set_default_target", restoring)
    assert box.setup() == 1
    cut.kept.assert_not_called()
    assert box.started_servers() == [SERVER_START]
    assert signal.getsignal(cut.number) is cut.kept


def test_a_setup_puts_the_signal_handlers_back(box, cut):
    assert box.setup() == 0
    assert signal.getsignal(cut.number) is cut.kept


@pytest.mark.skipif("sys.platform == 'win32'", reason="requires POSIX nohup and SIGHUP")
def test_a_setup_under_nohup_goes_on(box, monkeypatch):
    before = signal.signal(signal.SIGHUP, signal.SIG_IGN)
    try:
        monkeypatch.setattr(box.engine, "load", lambda *_: os.kill(os.getpid(), signal.SIGHUP))
        assert box.setup() == 0
        assert signal.getsignal(signal.SIGHUP) is signal.SIG_IGN
    finally:
        signal.signal(signal.SIGHUP, before)


class GoneTerminal(io.StringIO):
    """The output of a session that was dropped."""

    def write(self, text: str) -> int:
        raise BrokenPipeError(32, "Broken pipe")


def test_a_setup_whose_session_is_gone_is_undone_without_its_output(box, monkeypatch):
    box.set_containers({SERVER: "running", SEARCH: "running"})

    def dropped(*_) -> None:
        monkeypatch.setattr(sys, "stdout", GoneTerminal())
        monkeypatch.setattr(sys, "stderr", GoneTerminal())
        raise RuntimeError("the engine ended")

    monkeypatch.setattr(box.engine, "load", dropped)
    assert box.setup() == 1
    assert box.started_servers() == [SERVER_START]
    assert box.states()[SEARCH] == "running"
    assert box.units.on is False, "an old copy of the forge stays off"
    assert not AdvisorServeOnly.on()


def test_an_undo_that_is_cut_off_has_the_model_server_on_record(box, monkeypatch):
    """A second Ctrl-C, or a kill, after the files were put back and before the server was started."""
    box.set_containers({SERVER: "running"})
    monkeypatch.setattr(box.engine, "load", Mock(side_effect=KeyboardInterrupt))
    switch = Mock(side_effect=[None, KeyboardInterrupt])
    monkeypatch.setattr(box.env.system, "set_default_target", switch)
    monkeypatch.setattr(
        box.env.system,
        "default_target",
        lambda: "multi-user.target" if switch.called else "graphical.target",
    )
    with pytest.raises(KeyboardInterrupt):
        box.setup()
    assert switch.call_count == 2
    assert SERVER in AdvisorState.read(box.root).services_off
    assert run(box.env, "remove") == 0
    assert box.started_servers() == [SERVER_START]


def test_an_engine_that_does_not_stop_keeps_the_record_and_starts_no_server(
    box, monkeypatch, capsys
):
    """It still holds the memory that the model server needs."""
    box.set_containers({SERVER: "running", SEARCH: "running"})
    stuck = RuntimeError("the engine (process 7) does not stop; it still holds memory")
    monkeypatch.setattr(box.engine, "load", Mock(side_effect=RuntimeError("no answer")))
    monkeypatch.setattr(box.engine, "unload", Mock(side_effect=[None, stuck, None]))
    assert box.setup() == 1
    out = capsys.readouterr().out
    assert "does not stop" in out and "ragon-admin advisor remove" in out
    assert "as they were before" not in out
    state = AdvisorState.read(box.root)
    assert (state.half, state.installed) == (0, False)
    assert {SERVER, SEARCH, FORGE_NAME} <= set(state.services_off)
    assert box.states() == {SERVER: "exited", SEARCH: "exited"}
    assert box.server_start() == 1 and box.launched == 0
    assert box.started_servers(wait_s=0.5) == []
    assert run(box.env, "remove") == 0  # it ended meanwhile
    assert box.started_servers() == [SERVER_START]
    assert box.states()[SEARCH] == "running"
    assert box.env.system.default_target() == "graphical.target"


@pytest.fixture
def killed(box, monkeypatch, capsys):
    """A box whose setup was killed while the model loaded: only the record is left."""
    box.set_containers({SERVER: "running"})
    with monkeypatch.context() as patched:
        patched.setattr(box.engine, "load", Mock(side_effect=KeyboardInterrupt))
        patched.setattr("dreamference.advisor.service.AdvisorService._undo", lambda *a: None)
        with pytest.raises(KeyboardInterrupt):
            box.setup()
    capsys.readouterr()
    return box


def test_status_after_a_setup_that_was_killed_names_the_way_back(killed, capsys):
    assert run(killed.env, "status") == 3
    assert "`ragon-admin advisor remove`" in capsys.readouterr().out


def test_a_failed_setup_after_one_that_was_killed_brings_the_model_server_back(killed, monkeypatch):
    monkeypatch.setattr(killed.engine, "load", Mock(side_effect=RuntimeError("the engine ended")))
    assert killed.setup() == 1
    assert killed.started_servers() == [SERVER_START]
    assert not AdvisorServeOnly.on()


# -- going back -----------------------------------------------------------------------------------------


def test_remove_starts_again_exactly_what_ran(box, capsys):
    box.set_containers({SEARCH: "running", IMAGES: "running", STT: "exited", MAIL: "running"})
    assert box.setup() == 0
    assert set(box.states().values()) == {"exited"}
    assert run(box.env, "remove") == 0
    assert box.states() == {SEARCH: "running", IMAGES: "running", STT: "exited", MAIL: "running"}
    assert box.units.on is False, "an old copy of the forge stays off"
    said = capsys.readouterr().out
    assert "Started again" in said and "code forge" not in said.split("Started again")[1]


def test_remove_starts_no_forge_that_did_not_run(box):
    box.units.on = False
    assert box.setup() == 0
    assert run(box.env, "remove") == 0
    assert box.units.on is False


def test_a_second_setup_and_a_server_start_forget_nothing(advisor):
    assert advisor.setup() == 0
    advisor.server_start()
    assert set(advisor.states().values()) == {"exited"}
    assert run(advisor.env, "remove") == 0
    assert set(advisor.states().values()) == {"running"} and advisor.units.on is False


def test_the_end_of_the_pairing_starts_them_again(advisor):
    with LinkAuthorization.interval(advisor.root, "node-b", lambda stage: {"node-b"}, end=True):
        pass
    assert set(advisor.states().values()) == {"running"} and advisor.units.on is False


@pytest.mark.parametrize("wipe", [False, True])
def test_the_end_of_the_pairing_brings_the_desktop_back(advisor, wipe):
    assert advisor.env.system.default_target() == "multi-user.target"
    with LinkAuthorization.interval(
        advisor.root, "node-b", lambda stage: {"node-b"}, end=True, wipe=wipe
    ):
        pass
    assert advisor.env.system.default_target() == "graphical.target"
    assert AdvisorState.read(advisor.root).previous_target is None


def test_a_desktop_that_does_not_come_back_is_said_and_stays_on_record(
    advisor, monkeypatch, capsys
):
    refuse = Mock(side_effect=subprocess.CalledProcessError(1, "sudo"))
    monkeypatch.setattr(SystemdHost, "set_default_target", refuse)
    with LinkAuthorization.interval(advisor.root, "node-b", lambda stage: {"node-b"}, end=True):
        pass
    assert "sudo systemctl set-default graphical.target" in capsys.readouterr().err
    assert AdvisorState.read(advisor.root).previous_target == "graphical.target"


def test_a_wipe_starts_nothing(advisor):
    with LinkAuthorization.interval(
        advisor.root, "node-b", lambda stage: {"node-b"}, end=True, wipe=True
    ):
        pass
    assert set(advisor.states().values()) == {"exited"} and not advisor.units.on


def test_what_could_not_be_started_again_starts_at_the_next_server_start(
    advisor, monkeypatch, capsys
):
    states = advisor.states()
    broken = advisor.docker.root / "state.json"
    kept = broken.read_text()
    broken.write_text("not json")  # docker answers nothing but errors
    assert run(advisor.env, "remove") == 0
    assert "server start" in capsys.readouterr().out
    broken.write_text(kept)
    assert advisor.states() == states
    for sidecar in (GoogleService, ImageSearchSidecar, SpeechSidecar):
        monkeypatch.setattr(sidecar, "ensure_on_node", Mock(return_value=None))
    advisor.server_start()
    assert set(advisor.states().values()) == {"running"}


@pytest.mark.parametrize(
    "no_diffusion",
    [
        pytest.param(True, id="no-diffusion"),
        pytest.param(False, id="default"),
    ],
)
def test_server_start_recovery_honors_no_diffusion(box, monkeypatch, no_diffusion):
    LabsRegistry.set_switch(DIFFUSION_SIDECAR, True, ConfigPathResolver.user_path())
    box.set_containers({DIFFUSION: "exited", IMAGES: "exited"})
    AdvisorState(services_off=[DIFFUSION, IMAGES]).write(box.root)
    for sidecar in (GoogleService, ImageSearchSidecar, SpeechSidecar):
        monkeypatch.setattr(sidecar, "ensure_on_node", Mock(return_value=None))
    diffusion_start = Mock(return_value=True)
    monkeypatch.setattr(DiffusionServerManager, "start_server", diffusion_start)

    assert box.server_start(no_diffusion=no_diffusion) == 0 and box.launched == 1
    assert box.states()[IMAGES] == "running"
    if no_diffusion:
        diffusion_start.assert_not_called()
        assert ["start", DIFFUSION] not in box.docker.argv(), (
            "Recovery requested docker start for diffusion despite --no-diffusion"
        )
        assert box.states().get(DIFFUSION) != "running"
    else:
        assert box.states()[DIFFUSION] == "running"


OTHER_DIFFUSION = "dreamference-diffusion-8002"


@pytest.mark.parametrize("lab", [True, False], ids=["lab on", "no lab stored"])
def test_the_diffusion_service_a_start_leaves_off_stays_on_record_for_the_next(
    box, monkeypatch, capsys, lab
):
    """#6080: `--no-diffusion` is for one start and for the port of that start."""
    if lab:
        LabsRegistry.set_switch(DIFFUSION_SIDECAR, True, ConfigPathResolver.user_path())
    monkeypatch.setattr(DiffusionServerManager, "start_server", Mock(return_value=True))
    box.set_containers({DIFFUSION: "exited", OTHER_DIFFUSION: "exited"})
    AdvisorState(services_off=[DIFFUSION, OTHER_DIFFUSION]).write(box.root)

    assert box.server_start(no_diffusion=True) == 0 and box.launched == 1
    assert ["start", DIFFUSION] not in box.docker.argv()
    assert box.states()[OTHER_DIFFUSION] == "running"
    assert AdvisorState.read(box.root).services_off == [DIFFUSION]
    assert "tries the rest again" not in capsys.readouterr().out  # nothing failed

    assert box.server_start() == 0
    assert ["start", DIFFUSION] in box.docker.argv() or not lab
    assert AdvisorState.read(box.root).services_off == []


def test_a_start_without_diffusion_completes_a_stop_that_was_cut_off(box):
    """#6080: the setup was killed after it noted the stop and before docker received it."""
    LabsRegistry.set_switch(DIFFUSION_SIDECAR, True, ConfigPathResolver.user_path())
    box.set_containers({DIFFUSION: "running"})
    AdvisorState(services_off=[DIFFUSION], stopping=[DIFFUSION]).write(box.root)

    assert box.server_start(no_diffusion=True) == 0 and box.launched == 1
    assert box.states()[DIFFUSION] == "exited"
    assert ["start", DIFFUSION] not in box.docker.argv()
    record = AdvisorState.read(box.root)
    assert record.services_off == [DIFFUSION] and record.stopping == []


def test_a_start_without_diffusion_keeps_a_stop_that_does_not_end_on_record(box, slow_stop):
    """#6080: once, and the next start completes it."""
    LabsRegistry.set_switch(DIFFUSION_SIDECAR, True, ConfigPathResolver.user_path())
    box.set_containers({DIFFUSION: "running"})
    AdvisorState(services_off=[DIFFUSION], stopping=[DIFFUSION]).write(box.root)

    assert box.server_start(no_diffusion=True) == 0
    record = AdvisorState.read(box.root)
    assert record.services_off == record.stopping == [DIFFUSION]
    slow_stop.end = True
    assert box.server_start(no_diffusion=True) == 0
    assert box.states()[DIFFUSION] == "exited"
    record = AdvisorState.read(box.root)
    assert record.services_off == [DIFFUSION] and record.stopping == []


def test_a_start_without_diffusion_leaves_a_container_that_is_not_on_record_alone(box):
    """#6080: only what the setup stopped is this command's to stop or to start."""
    LabsRegistry.set_switch(DIFFUSION_SIDECAR, True, ConfigPathResolver.user_path())
    box.set_containers({DIFFUSION: "exited", OTHER_DIFFUSION: "running"})
    AdvisorState(services_off=[DIFFUSION]).write(box.root)
    assert box.server_start(no_diffusion=True) == 0
    assert box.states() == {DIFFUSION: "exited", OTHER_DIFFUSION: "running"}
    assert AdvisorState.read(box.root).services_off == [DIFFUSION]


def test_a_container_that_was_removed_meanwhile_is_forgotten(advisor, capsys):
    advisor.set_containers({SEARCH: "exited"})
    assert run(advisor.env, "remove") == 0
    assert advisor.states() == {SEARCH: "running"}
    assert "⚠️" not in capsys.readouterr().out


# -- other ways to start one ------------------------------------------------------------------------------


@pytest.mark.parametrize(
    ("sidecar", "real", "arguments"),
    [
        (GoogleService, REAL_GOOGLE_SERVICE_START, ()),
        (ImageSearchSidecar, REAL_IMAGE_SEARCH_START, ("http://127.0.0.1:1", "m")),
        (SpeechSidecar, REAL_SPEECH_START, ()),
        (SearxngSidecar, SearxngSidecar.start, ()),
    ],
)
def test_no_command_starts_a_service_on_an_advisor_machine(
    advisor, monkeypatch, capsys, sidecar, real, arguments
):
    monkeypatch.setattr(sidecar, "start", real)
    before = len(advisor.docker.argv())
    assert sidecar.start(*arguments) is False
    assert advisor.docker.argv()[before:] == []
    assert ONE_LINE in getattr(sidecar, "problem", "") + "".join(capsys.readouterr())


def test_no_service_starts_beside_a_record_that_cannot_be_read(advisor, monkeypatch):
    """It may name a half."""
    monkeypatch.setattr(SpeechSidecar, "start", REAL_SPEECH_START)
    (advisor.root / "state.json").write_text("{")
    before = len(advisor.docker.argv())
    assert SpeechSidecar.start() is False
    assert advisor.docker.argv()[before:] == []
    assert ONE_LINE in SpeechSidecar.problem


def test_node_enable_starts_no_forge_and_remove_does(advisor, monkeypatch, capsys):
    monkeypatch.setattr(ForgeService, "setup", REAL_FORGE_SETUP)
    monkeypatch.setattr(ForgeContainer, "ensure_image", classmethod(lambda cls: pytest.fail()))
    assert ForgeService.setup() is True
    assert advisor.units.on is False
    assert "The forge runs only on the first node now" in capsys.readouterr().out


def test_node_enable_without_forge_units_calls_no_disable_and_returns_true(
    advisor, monkeypatch, capsys
):
    """Bug #2917: a machine enabled with --no-forge has no forge unit; `disable` fails on it."""
    monkeypatch.setattr(ForgeService, "setup", REAL_FORGE_SETUP)
    ForgeSettings.update_state(role=None)
    asked: list[tuple[str, ...]] = []

    def no_unit(*arguments: str) -> subprocess.CompletedProcess:
        asked.append(arguments)
        verb = arguments[0]
        if verb in ("is-active", "is-enabled"):
            return subprocess.CompletedProcess(arguments, 3, "", "")
        message = "Failed to disable unit: Unit file ragon-forge.service does not exist."
        return subprocess.CompletedProcess(arguments, 1, "", message)

    monkeypatch.setattr(ForgeService, "systemctl", no_unit)
    monkeypatch.setattr(ForgeContainer, "running", classmethod(lambda cls: False))
    assert ForgeService.setup() is True
    out = capsys.readouterr().out
    assert "systemd did not stop" not in out and ONE_LINE in out
    assert not [argv for argv in asked if argv[0] == "disable"]
    assert "forge" in AdvisorState.read(advisor.root).services_off


def test_forge_on_is_refused_and_writes_no_switch(advisor, capsys):
    assert ForgeService.on() == 1
    assert advisor.units.on is False and not ForgeSettings.config_path().exists()
    assert ONE_LINE in capsys.readouterr().out and ForgeService.last_failure


def test_an_advisor_machine_does_not_offer_search_to_the_network(advisor, box):
    assert NodeAdvertiser.search_port() is None


def test_a_node_update_neither_needs_search_nor_the_forge_there(monkeypatch):
    provisioner = object.__new__(NodeProvisioner)
    provisioner.plan = {"folders": []}
    provisioner.options = {}
    provisioner.model = "m"
    provisioner.dry_run = False
    provisioner.results = {"box": {"probe": {"advisor": "1", "free_gb": "500"}}}
    for step in ("_fetch_models", "_images", "_record_copy"):
        monkeypatch.setattr(provisioner, step, Mock(return_value=True))
    session = Mock()
    assert provisioner._step_models("box", session) is True
    session.run_admin.assert_not_called()


# -- the forge's copies -----------------------------------------------------------------------------------


@pytest.mark.parametrize(
    ("operation", "arguments"),
    [("forge-backup-receive", [SET]), ("forge-restore", [SET]), ("forge-promote", [])],
)
def test_an_advisor_machine_takes_no_copy_and_keeps_those_it_has(
    advisor, monkeypatch, capsys, operation, arguments
):
    held = ForgeBackup.received_dir() / SET
    held.mkdir(parents=True)
    (held / "manifest.json").write_text("{}")
    monkeypatch.setattr("sys.stdin", SimpleNamespace(buffer=io.BytesIO(), read=lambda: ""))
    monkeypatch.setattr(ForgeBackup, "install_data", classmethod(lambda cls, f: pytest.fail()))
    assert ForgeServe.serve(operation, arguments) != 0
    reason = (
        "never runs the code forge"
        if operation == "forge-backup-receive"
        else "only receives backups"
    )
    assert reason in capsys.readouterr().err
    assert (held / "manifest.json").read_text() == "{}"


def test_the_role_is_not_pulled_to_an_advisor_machine(advisor, monkeypatch, capsys):
    monkeypatch.setattr(NodePairing, "run", classmethod(lambda cls, *a, **k: pytest.fail()))
    assert ForgeMove.move("here") == 1
    assert "never runs the code forge" in capsys.readouterr().out


def test_a_move_sends_its_second_set_past_a_node_that_refuses_it(monkeypatch):
    target, advisor_box, spare = ({"node": f"n-{at}", "name": at} for at in "abc")
    monkeypatch.setattr(
        NodePairing, "paired", classmethod(lambda cls: [target, advisor_box, spare])
    )
    monkeypatch.setattr(ForgeBackup, "take", classmethod(lambda cls: Path("/sets") / SET))
    sent = []
    monkeypatch.setattr(
        ForgeBackup,
        "send",
        classmethod(lambda cls, folder, to: sent.append(to["name"]) or to is not advisor_box),
    )
    assert ForgeMove.send_set(target, "a") is not None
    assert sent == ["a", "b", "c"]


# -- what status says -------------------------------------------------------------------------------------


def status_rows(monkeypatch) -> dict[str, str]:
    """The model server and agents panel of `ragon-admin status`, as text."""
    monkeypatch.setattr(Cli, "_running_engine_status", classmethod(lambda cls, *a: ""))
    table = Cli._agent_status_table(
        DreamferenceConfig(), {"healthy": False, "loading_status": "", "models": []}
    )
    names, values = (list(column.cells) for column in table.columns)
    return dict(zip(map(str, names), map(str, values), strict=True))


def test_status_shows_the_role_and_what_is_off(advisor, monkeypatch, capsys):
    rows = status_rows(monkeypatch)
    assert "advisor" in rows["Machine Role"]
    assert rows["Off Here"].startswith(
        "search, image search, speech-to-text, mail, the code forge ("
    )
    assert "Still Running" not in rows
    assert run(advisor.env, "status") == 0
    assert "off here: search, image search" in capsys.readouterr().out


def test_status_names_a_service_that_runs_all_the_same(advisor, monkeypatch):
    advisor.set_containers({SEARCH: "running", SERVER: "running"})
    rows = status_rows(monkeypatch)
    assert rows["Off Here"].startswith("image search, speech-to-text, mail, the code forge (")
    assert rows["Still Running"].startswith("the model server, search")


def test_status_of_a_normal_node_has_no_new_row(box, monkeypatch):
    assert not {"Machine Role", "Off Here", "Still Running", "Code Forge Backup"} & set(
        status_rows(monkeypatch)
    )


def test_only_half_of_a_pair_is_an_advisor_machine(box):
    """A single machine that serves a whole advisor model records no half, and runs what it ran."""
    box.root.mkdir(parents=True)
    AdvisorState(installed=True, peer="", previous_target="graphical.target").write(box.root)
    box.server_start()
    assert set(box.states().values()) == {"running"} and box.units.on


def test_status_warns_even_before_the_first_backup(box, monkeypatch):
    ForgeSettings.update_state(role=ROLE_RECORD)
    row = status_rows(monkeypatch)["Code Forge Backup"]
    assert "No backup destination is configured" in row


@pytest.mark.parametrize("value", ["search", [1], {"a": 1}, None])
def test_a_record_of_the_wrong_type_is_a_damaged_file(tmp_path, value):
    (tmp_path / "state.json").write_text(json.dumps({"half": 0, "services_off": value}))
    assert AdvisorState.read(tmp_path) == AdvisorState()


# -- what a review of the states found --------------------------------------------------------------------


def test_an_installed_record_without_its_half_admits_no_model_server(box):
    """The record says that something is set up and not what, so it counts as one that is damaged."""
    box.set_containers({})
    assert box.setup() == 0
    path = box.root / "state.json"
    record = json.loads(path.read_text())
    del record["half"]
    path.write_text(json.dumps(record))
    with pytest.raises(SystemExit), AdvisorServeOnly.admission():
        pytest.fail("a model server was let in")
    assert run(box.env, "remove") == 0
    with AdvisorServeOnly.admission():
        pass


def test_a_record_of_an_older_version_is_read(box):
    """It has no list of the services that are still stopping."""
    AdvisorState(services_off=[SERVER]).write(box.root)
    path = box.root / "state.json"
    record = json.loads(path.read_text())
    del record["stopping"]
    path.write_text(json.dumps(record))
    assert AdvisorState.read(box.root).services_off == [SERVER]
    assert not AdvisorState.damaged(box.root)


@pytest.mark.usefixtures("airgap_off")
@pytest.mark.parametrize("cut_at", ["gate", "guard"])
def test_a_launch_that_is_cut_off_gives_the_guard_back_to_the_server_that_runs(
    box, guard, monkeypatch, cut_at
):
    """One guard for all servers: it watched the replaced engine, or already the one to come.

    The gate goes with what stands beside it: alone it would answer every request 502.
    """
    ended = []
    monkeypatch.setattr(ModelGate, "stop_web", classmethod(lambda cls: ended.append("web")))
    box.set_containers({OTHER_PORT: "running", SERVER: "exited"})
    guard.watches = SERVER
    monkeypatch.setattr(psi_watchdog.MemoryPressureWatchdog, "start", lambda self: True)

    interrupts = [KeyboardInterrupt]

    def cut(*_) -> None:
        if interrupts:  # one Ctrl-C, and the cleanup after it runs to its end
            raise interrupts.pop()

    if cut_at == "guard":
        monkeypatch.setattr(psi_watchdog.MemoryPressureWatchdog, "stop", cut)
    with pytest.raises(KeyboardInterrupt):
        launch_for_real(monkeypatch, cut if cut_at == "gate" else lambda: None)
    assert box.states() == {OTHER_PORT: "running"} and guard.watches == OTHER_PORT
    assert ended == ["web"]


def test_a_late_refusal_leaves_the_server_that_a_removal_brought_back(box, monkeypatch):
    """The start had seen the half; the removal ended before the start stopped anything."""
    box.set_containers({SERVER: "running"})
    assert box.setup() == 0
    turn_off = AdvisorServeOnly.turn_off

    def after_a_removal(self, *args):
        monkeypatch.setattr(AdvisorServeOnly, "turn_off", turn_off)
        assert run(box.env, "remove") == 0
        assert box.started_servers() == [SERVER_START]
        box.set_containers({SERVER: "running"})
        AdvisorServeOnly().server_answers(8000)
        return turn_off(self, *args)

    monkeypatch.setattr(AdvisorServeOnly, "turn_off", after_a_removal)
    AdvisorServeOnly().refuse_a_server()  # there is no half any more, so nothing to refuse
    assert box.states()[SERVER] == "running"


def test_a_late_refusal_leaves_the_forge_that_a_removal_brought_back(advisor):
    ForgeSettings.update_state(role=ROLE_RECORD)
    assert run(advisor.env, "remove") == 0 and advisor.units.on
    AdvisorServeOnly().note_forge()
    assert advisor.units.on and AdvisorState.read(advisor.root).services_off == []


@pytest.fixture
def slow_stop(box, monkeypatch):
    """Docker accepts each stop of a container and does not end it in time, until `end` is set."""
    docker, slow = AdvisorServeOnly._docker, SimpleNamespace(end=False)

    def command(*arguments: str) -> str:
        if arguments[0] == "stop" and not slow.end:
            raise subprocess.TimeoutExpired(("docker", *arguments), 60)
        return docker(*arguments)

    monkeypatch.setattr(AdvisorServeOnly, "_docker", staticmethod(command))
    return slow


def test_a_stop_that_docker_did_not_answer_is_not_over(box, monkeypatch):
    """A refused stop is over. Without an answer it may go on, so the server is stopped for certain."""
    box.set_containers({SERVER: "running"})
    AdvisorState(services_off=[SERVER], stopping=[SERVER]).write(box.root)

    def unreachable(*arguments: str) -> str:
        raise OSError("Cannot connect to the Docker daemon")

    with monkeypatch.context() as patch:
        patch.setattr(AdvisorServeOnly, "_docker", staticmethod(unreachable))
        AdvisorServeOnly().turn_on_again()
    record = AdvisorState.read(box.root)
    assert record.services_off == record.stopping == [SERVER]
    monkeypatch.setenv("FAKE_DOCKER_STOP_FAILS", SERVER)
    AdvisorServeOnly().turn_on_again()  # refused: it runs on and answers
    record = AdvisorState.read(box.root)
    assert record.services_off == record.stopping == []


@pytest.mark.parametrize("name", [SERVER, SEARCH])
def test_a_service_whose_stop_did_not_end_in_time_stays_on_record(box, slow_stop, name):
    """It still answers when the setup is undone, and ends a moment later."""
    box.set_containers({SERVER: "running", SEARCH: "running"})
    assert box.setup() == 1
    assert box.states()[name] == "running"
    record = AdvisorState.read(box.root)
    assert name in record.services_off and name in record.stopping


def test_a_server_whose_stop_ends_later_is_started_by_the_next_remove(box, slow_stop):
    box.set_containers({SERVER: "running"})
    assert box.setup() == 1 and box.started_servers(0.5) == []
    slow_stop.end = True
    assert run(box.env, "remove") == 0
    assert box.states()[SERVER] == "exited" and box.started_servers() == [SERVER_START]
    assert AdvisorState.read(box.root).stopping == []
    AdvisorServeOnly().server_answers(8000)
    assert AdvisorState.read(box.root).services_off == []


def test_a_server_that_docker_does_not_remove_stays_on_record(waiting, monkeypatch, capsys):
    monkeypatch.setattr(Cli, "_end_node_sidecars", lambda *a, **k: None)
    monkeypatch.setenv("FAKE_DOCKER_RM_FAILS", "daemon refuses removal")
    with pytest.raises(SystemExit) as end:
        Cli.run_cli(["server", "remove", "--port", "8011"])
    assert "daemon refuses removal" in str(end.value.code)
    assert "removed." not in capsys.readouterr().out
    assert OTHER_PORT in waiting.states()
    assert OTHER_PORT in AdvisorState.read(waiting.root).services_off


def test_a_server_remove_guards_the_server_of_another_port(box, guard):
    guard.watches = SERVER
    box.set_containers({SERVER: "running", OTHER_PORT: "running"})
    VLLMServerManager(host="http://localhost:8000").remove_server(port=8000)
    assert box.states() == {OTHER_PORT: "running"} and guard.watches == OTHER_PORT


@pytest.mark.parametrize("command", ["stop", "remove"])
def test_the_gate_of_an_advisor_machine_outlives_its_model_server(advisor, command):
    """The advisor is reached through it."""
    advisor.set_containers({GATE: "running", SERVER: "exited"})
    manager = VLLMServerManager(host="http://localhost:8000")
    getattr(manager, f"{command}_server")(port=8000)
    assert advisor.states()[GATE] == "running"
    assert run(advisor.env, "remove") == 0
    getattr(manager, f"{command}_server")(port=8000)
    assert advisor.states().get(GATE) != "running"


def test_the_gate_stays_while_a_setup_runs(box, held):
    box.set_containers({GATE: "running", SERVER: "exited"})
    VLLMServerManager(host="http://localhost:8000").stop_server(port=8000)
    assert box.states()[GATE] == "running"


def test_a_load_that_fails_after_a_setup_took_over_leaves_the_gate(box, monkeypatch):
    box.set_containers({GATE: "running", SERVER: "running"})

    def setup_before_fatal(*_) -> None:
        assert box.setup() == 0
        box.loading.fatal = "model load failed"

    monkeypatch.setattr(Cli, "_wait_for_model_server", setup_before_fatal)
    assert box.server_start() == 1
    assert AdvisorState.read(box.root).installed and box.states()[GATE] == "running"
