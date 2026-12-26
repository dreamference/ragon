"""An advisor machine serves the advisor model only (tracker #2862).

Setup turns search, image search, speech-to-text, mail and the code forge off, `server start` keeps them
off, and the end of the setup starts again what ran. `docker` is a stand-in executable with state, and
systemd a stand-in that remembers the forge's unit; the commands are the shipped ones.
"""

import io
import json
import subprocess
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
from test_advisor_command import FakeKeys, FakeProbe, FakeSource, FakeSystem, pinned, run

from dreamference.advisor import AdvisorEnv, AdvisorState, StubAdvisorEngine
from dreamference.advisor.link_authorization import STATE_REL, LinkAuthorization
from dreamference.advisor.systemd_host import SystemdHost
from dreamference.advisor.windows_service_manager import WindowsServiceManager
from dreamference.chat.google_service import GoogleService
from dreamference.chat.image_search_sidecar import ImageSearchSidecar
from dreamference.chat.searxng_sidecar import SearxngSidecar
from dreamference.chat.sidecar_network import SIDECAR_NETWORK
from dreamference.chat.speech_sidecar import SpeechSidecar
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController as Cli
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
from dreamference.node.node_role_provisioner import NodeRoleProvisioner
from tests.fake_docker import FakeDocker

SEARCH, IMAGES = "dreamference-searxng", "dreamference-image-search"
STT, MAIL = "dreamference-stt", "dreamference-gmail"
SIDECARS = (SEARCH, IMAGES, STT, MAIL)
FORGE = "the code forge"
SET = "forge-20261224-063000"
ONE_LINE = "serves the advisor model only"
CONFIG = Mock(vllm_host="http://127.0.0.1:1")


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

    def server_start(self) -> None:
        """The step of `server start` that brings a node's services up."""
        Cli._ensure_node_sidecars(CONFIG, "m")


@pytest.fixture
def box(tmp_path, monkeypatch):
    NodeIdentity.ensure()
    monkeypatch.setattr("sys.platform", "linux")
    monkeypatch.setattr(WindowsServiceManager, "here", staticmethod(lambda: False))
    monkeypatch.setattr(Cli, "_is_airgapped", classmethod(lambda cls: False))
    return Box(tmp_path, monkeypatch)


@pytest.fixture
def advisor(box, capsys):
    """The same box once it is an advisor machine."""
    assert box.setup() == 0
    capsys.readouterr()
    return box


# -- becoming an advisor machine -----------------------------------------------------------------------


def test_setup_turns_the_five_services_off_before_the_model_loads(box, monkeypatch, capsys):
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
    assert set(box.states().values()) == {"running"} and box.units.on


def test_the_forge_of_record_is_moved_before_the_machine_becomes_an_advisor(box, capsys):
    ForgeSettings.update_state(role=ROLE_RECORD)
    assert box.setup() == 1
    out = capsys.readouterr().out
    assert "forge of record" in out and "ragon-admin forge move" in out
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
    assert capsys.readouterr().out.count("\n") == 1


def test_server_start_stops_even_the_forge_of_record_and_says_how_to_get_it_back(advisor, capsys):
    ForgeSettings.update_state(role=ROLE_RECORD)
    advisor.units.on = True
    advisor.server_start()
    said = capsys.readouterr().out
    assert not advisor.units.on
    assert "forge of record" in said and "ragon-admin forge move" in said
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
    box.server_start()
    assert [double.call_count for double in doubles] == [1, 1, 1]
    assert set(box.states().values()) == {"running"} and box.units.on
    assert box.units.asked == []
    assert not {argv[0] for argv in box.docker.argv()} & {"stop", "start", "rm", "run"}
    assert capsys.readouterr().out == "" and not box.root.exists()


# -- going back -----------------------------------------------------------------------------------------


def test_remove_starts_again_exactly_what_ran(box, capsys):
    box.set_containers({SEARCH: "running", IMAGES: "running", STT: "exited", MAIL: "running"})
    assert box.setup() == 0
    assert set(box.states().values()) == {"exited"}
    assert run(box.env, "remove") == 0
    assert box.states() == {SEARCH: "running", IMAGES: "running", STT: "exited", MAIL: "running"}
    assert box.units.on
    assert "Started again" in capsys.readouterr().out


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
    assert set(advisor.states().values()) == {"running"} and advisor.units.on


def test_the_end_of_the_pairing_starts_them_again(advisor):
    with LinkAuthorization.interval(advisor.root, "node-b", lambda stage: {"node-b"}, end=True):
        pass
    assert set(advisor.states().values()) == {"running"} and advisor.units.on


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


def test_node_enable_starts_no_forge_and_remove_does(advisor, monkeypatch, capsys):
    monkeypatch.setattr(ForgeService, "setup", REAL_FORGE_SETUP)
    monkeypatch.setattr(ForgeContainer, "ensure_image", classmethod(lambda cls: pytest.fail()))
    assert ForgeService.setup() is True
    assert advisor.units.on is False
    assert ONE_LINE in capsys.readouterr().out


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
    assert NodeRoleProvisioner(provisioner, "night").forge_mirror("box", session) is True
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
    assert "never runs the code forge" in "".join(capsys.readouterr())
    assert (held / "manifest.json").read_text() == "{}"


def test_the_records_hourly_plan_is_no_fault_on_an_advisor_machine(advisor, monkeypatch, capsys):
    monkeypatch.setattr(ForgeContainer, "api", classmethod(lambda cls, *a, **k: pytest.fail()))
    monkeypatch.setattr("sys.stdin", io.StringIO('{"record_node": "n", "repositories": ["a/b"]}'))
    assert ForgeServe.serve("forge-mirror-apply", []) == 0
    assert "never runs the code forge" in capsys.readouterr().out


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
    from dreamference.config import DreamferenceConfig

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
    advisor.set_containers({SEARCH: "running"})
    rows = status_rows(monkeypatch)
    assert rows["Off Here"].startswith("image search, speech-to-text, mail, the code forge (")
    assert rows["Still Running"].startswith("search")


def test_status_of_a_normal_node_has_no_new_row(box, monkeypatch):
    assert not {"Machine Role", "Off Here", "Still Running", "Code Forge Copies"} & set(
        status_rows(monkeypatch)
    )


def test_only_half_of_a_pair_is_an_advisor_machine(box):
    """A single machine that serves a whole advisor model records no half, and runs what it ran."""
    box.root.mkdir(parents=True)
    AdvisorState(installed=True, peer="", previous_target="graphical.target").write(box.root)
    box.server_start()
    assert set(box.states().values()) == {"running"} and box.units.on


def test_status_says_that_the_only_copy_is_the_records_own(box, monkeypatch):
    ForgeSettings.update_state(role=ROLE_RECORD)
    ForgeBackup.write_status({"ok": False, "sent_to": [], "error": "reached 0 of 2 nodes"})
    row = status_rows(monkeypatch)["Code Forge Copies"]
    assert "only this machine's" in row and "advisor machine" in row


def test_status_says_that_too_few_other_nodes_hold_a_copy(box, monkeypatch):
    ForgeSettings.update_state(role=ROLE_RECORD)
    ForgeBackup.write_status({"ok": False, "sent_to": ["a"], "error": "reached 1 of 2 nodes"})
    row = status_rows(monkeypatch)["Code Forge Copies"]
    assert "1 of 2" in row and "advisor machine" in row
    ForgeBackup.write_status({"ok": True, "sent_to": ["a", "b"], "error": ""})
    assert "Code Forge Copies" not in status_rows(monkeypatch)


@pytest.mark.parametrize("value", ["search", [1], {"a": 1}, None])
def test_a_record_of_the_wrong_type_is_a_damaged_file(tmp_path, value):
    (tmp_path / "state.json").write_text(json.dumps({"half": 0, "services_off": value}))
    assert AdvisorState.read(tmp_path) == AdvisorState()
