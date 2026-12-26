"""`ragon-admin node provision` never leaves a second forge of record behind (#4079).

The plain provisioning run drives a new machine whose `ragon-admin` is the real one, in a home of
its own: what is asserted is the role that machine keeps and advertises. Only docker, systemd, ssh
and the network browse are stand-ins.
"""

import contextlib
import io
import json
import re
import subprocess
import sys
import threading
from pathlib import Path
from types import SimpleNamespace

import pytest

from dreamference.forge.forge_accounts import ForgeAccounts
from dreamference.forge.forge_bind import ForgeBind
from dreamference.forge.forge_container import ForgeContainer
from dreamference.forge.forge_mirrors import ForgeMirrors
from dreamference.forge.forge_repositories import ForgeRepositories
from dreamference.forge.forge_serve import ForgeServe
from dreamference.forge.forge_service import ForgeService
from dreamference.forge.forge_settings import ForgeSettings
from dreamference.node import NodeAdvertiser, node_provisioner
from dreamference.node.node_browser import NodeBrowser
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_monitor_service import NodeMonitorService
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_provisioner import NodeProvisioner
from tests.test_fleet_provision import FakeSession, StandIn, fleet  # noqa: F401

pytestmark = pytest.mark.skipif(
    sys.platform == "win32", reason="nodes are provisioned from and to POSIX machines"
)

REAL_FORGE_SETUP = ForgeService.__dict__["setup"]
ROOT = Path(__file__).resolve().parent.parent
RELEASED = json.loads((ROOT / "tests/fixtures/released_forge_commands.json").read_text())
MAIN, NEW = "main", "new"
DAMAGED = [b"", b'{"role": "rec', b"[]", b'{"role": "recrod"}', b"\xff\xfe"]


class Lan:
    """The machines of one network: which one runs the code now, and what each one shows."""

    def __init__(self, monkeypatch, root):
        self.monkeypatch, self.root, self.here = monkeypatch, root, MAIN
        self.running, self.installed, self.advertised = set(), set(), {}
        self.announced, self.asked, self.released, self.refused = [], [], False, []
        self.on_stop = lambda: None

    def at(self, name):
        """Make `name` this machine."""
        self.here = name
        self.monkeypatch.setenv("HOME", str(self.root / name))
        return NodeIdentity.ensure()

    @contextlib.contextmanager
    def on(self, name):
        """Run as `name` for a moment."""
        before = self.here
        self.at(name)
        try:
            yield
        finally:
            self.at(before)

    def role(self, name):
        with self.on(name):
            return ForgeSettings.state().get("role")

    def record_of(self, name):
        with self.on(name):
            return ForgeSettings.state().get("record_node")

    def systemctl(self, *arguments):
        verb = arguments[0]
        if verb == "stop":
            self.running.discard(self.here)
            self.on_stop()
        elif verb in ("start", "restart") and "ragon-forge.service" in arguments:
            if self.here not in self.installed:
                return SimpleNamespace(returncode=5, stderr="not loaded")
            self.running.add(self.here)
        return SimpleNamespace(returncode=0, stderr="")

    def admin(self, *arguments):
        """Run the real `ragon-admin` on this machine."""
        from dreamference.cli import main

        out = io.StringIO()
        with (
            self.monkeypatch.context() as patch,
            contextlib.redirect_stdout(out),
            contextlib.redirect_stderr(out),
        ):
            patch.setattr("sys.argv", ["ragon-admin", *arguments])
            try:
                code = main()
            except SystemExit as exit_:
                code = exit_.code
        if isinstance(code, str):
            out.write(code)
            code = 1
        return subprocess.CompletedProcess(arguments, code or 0, out.getvalue(), "")


class MachineSession(FakeSession):
    """A session to a machine whose forge and node commands are carried out for real."""

    lan = None

    def run(self, script, input_text=None, terminal=False, secret_input=False, timeout=None):
        if "dgx-release" in script:
            with self.lan.on(self.host):
                self.machine.state["node_id"] = NodeIdentity.read()
                forge = [line for line in script.splitlines() if "forge" in line]
                read = subprocess.run(
                    ["sh", "-c", "\n".join(['v() { printf \'%s=%s\\n\' "$1" "$2"; }', *forge])],
                    capture_output=True,
                    text=True,
                    check=False,
                ).stdout
            for line in read.splitlines():
                key, _, value = line.partition("=")
                self.machine.state[key] = value
        return super().run(script, input_text, terminal, secret_input, timeout)

    def run_admin(self, arguments, timeout=None, docker=False):
        done = super().run_admin(arguments, timeout, docker)
        if arguments[0] != "forge" and arguments[:2] != ["node", "enable"]:
            return done
        self.lan.asked.append(arguments)
        if self.lan.released and not released_takes(arguments):
            self.lan.refused.append(arguments)
            return subprocess.CompletedProcess(arguments, 2, "", "unrecognized arguments")
        with self.lan.on(self.host):
            return self.lan.admin(*arguments)


def released_takes(arguments):
    """Whether the released `ragon-admin` knows this command line."""
    if arguments[0] == "forge":
        known = RELEASED["forge on"] if arguments[1] == "on" else []
        return arguments[1] in RELEASED["forge"] and set(arguments[2:]) <= set(known)
    return set(arguments[2:]) <= set(RELEASED["node enable"])


@pytest.fixture
def lan(fleet, monkeypatch, tmp_path):  # noqa: F811
    lan = Lan(monkeypatch, tmp_path / "homes")
    MachineSession.lan = lan
    monkeypatch.setattr(node_provisioner, "FleetSession", MachineSession)
    monkeypatch.delenv("DREAMFERENCE_FORGE", raising=False)

    def stub(owner, name, value):
        monkeypatch.setattr(owner, name, classmethod(value))

    stub(ForgeService, "setup", REAL_FORGE_SETUP.__func__)
    stub(ForgeService, "systemctl", lambda cls, *a: lan.systemctl(*a))
    stub(ForgeService, "install_units", lambda cls: lan.installed.add(lan.here))
    stub(ForgeService, "host_name", lambda cls: lan.here)
    stub(ForgeService, "advertise", lambda cls, role: lan.advertised.update({lan.here: role}))
    for step in ("ensure_phone", "ensure_oauth"):
        stub(ForgeService, step, lambda cls: None)
    for step in ("ensure_image", "ensure_network"):
        stub(ForgeContainer, step, lambda cls: True)
    stub(ForgeContainer, "fetch_refusal", lambda cls: "")
    stub(ForgeContainer, "running", lambda cls: lan.here in lan.running)
    stub(ForgeContainer, "wait_until_answering", lambda cls, s=0: lan.here in lan.running)
    stub(ForgeBind, "advertised_addresses", lambda cls: [])
    stub(ForgeRepositories, "install_hooks", lambda cls, mirror_trigger: 0)
    stub(ForgeRepositories, "all", lambda cls, token=None: [])
    stub(ForgeAccounts, "ensure", lambda cls: (True, None))
    stub(ForgeAccounts, "owner_is_admin", lambda cls: False)
    stub(ForgeAccounts, "mirror_token", lambda cls: "read-token")
    stub(ForgeAccounts, "admin_token", lambda cls: "t" if lan.here in lan.installed else None)
    stub(NodeBrowser, "browse_service", lambda cls, kind: lan.announced)
    stub(NodeAdvertiser, "enable", lambda cls, no_web=False, yes=False: True)
    stub(NodeMonitorService, "setup", lambda cls: True)

    def paired_run(cls, record, request, capture=True, input_text=None, **_):
        if not request.startswith("forge-"):
            return subprocess.CompletedProcess([], 0, '{"model_port": 8000}', "")
        out = io.StringIO()
        with lan.on(record["name"]), monkeypatch.context() as patch:
            patch.setattr("sys.stdin", io.StringIO(input_text or ""))
            with contextlib.redirect_stdout(out):
                code = ForgeServe.serve(*request.split()[:1], request.split()[1:])
        return subprocess.CompletedProcess([], code, out.getvalue(), "")

    stub(NodePairing, "run", paired_run)
    FakeSession.machines[NEW] = StandIn()
    lan.at(MAIN)
    return lan


def provision(lan, **options):
    """`ragon-admin node provision new`, on the main machine."""
    lan.at(MAIN)
    return NodeProvisioner([NEW], options).run()


def make_record(lan, name):
    with lan.on(name):
        assert ForgeService.on() == 0
        assert ForgeSettings.role() == "record"
        return NodeIdentity.read()


def repository(name="app.git"):
    return ForgeSettings.data_dir() / "git" / "repositories" / "owner" / name


def test_a_new_machine_is_no_second_record_when_the_record_is_not_announced(lan):
    main = make_record(lan, MAIN)
    assert provision(lan) == 0
    assert lan.advertised == {MAIN: "record", NEW: "mirror"}
    assert (lan.role(NEW), lan.record_of(NEW)) == ("mirror", main)


def test_a_new_machine_elects_nothing_while_nobody_holds_the_record(lan, capsys):
    assert provision(lan) == 0
    assert lan.role(NEW) is None and NEW not in lan.advertised and NEW not in lan.running
    assert "its forge waits" in capsys.readouterr().out


def test_a_second_provision_brings_the_record_to_a_machine_that_waits(lan):
    assert provision(lan) == 0
    assert lan.role(NEW) is None
    main = make_record(lan, MAIN)
    assert FakeSession.machines[NEW].state["advertised"] == "1"
    assert provision(lan) == 0
    assert (lan.role(NEW), lan.record_of(NEW)) == ("mirror", main)
    assert lan.advertised[NEW] == "mirror" and NEW in lan.running


def test_provisioning_again_turns_a_running_empty_second_record_into_a_mirror(lan):
    main = make_record(lan, MAIN)
    make_record(lan, NEW)
    FakeSession.machines[NEW].state["advertised"] = "1"
    assert NEW in lan.running
    assert provision(lan) == 0
    assert (lan.role(NEW), lan.record_of(NEW)) == ("mirror", main)
    assert lan.advertised[NEW] == "mirror" and NEW in lan.running


def test_provisioning_again_leaves_a_second_record_with_a_repository_alone(lan, capsys):
    make_record(lan, MAIN)
    make_record(lan, NEW)
    FakeSession.machines[NEW].state["advertised"] = "1"
    with lan.on(NEW):
        repository().mkdir(parents=True)
    assert provision(lan) == 0
    assert lan.role(NEW) == lan.advertised[NEW] == "record" and NEW in lan.running
    assert "forge move" in capsys.readouterr().out


def test_provisioning_again_leaves_a_forge_that_is_off_off(lan):
    make_record(lan, MAIN)
    with lan.on(NEW):
        ForgeSettings.set_enabled(False)
    FakeSession.machines[NEW].state["advertised"] = "1"
    assert provision(lan) == 0
    with lan.on(NEW):
        assert not ForgeSettings.enabled()
    assert NEW not in lan.running and NEW not in lan.advertised


def test_provisioning_a_mirror_again_asks_its_forge_nothing(lan):
    make_record(lan, MAIN)
    assert provision(lan) == 0
    lan.asked.clear()
    assert provision(lan) == 0
    assert lan.asked == []


def test_provisioning_with_an_invalid_record_elects_and_announces_nothing(lan):
    """The main machine mirrors a record whose id it does not hold as one."""
    lan.at(MAIN)
    ForgeSettings.update_state(role="mirror", record_node="not-a-node-id", record_name="gone")
    provision(lan)
    assert lan.role(NEW) is None
    assert NEW not in lan.advertised and NEW not in lan.running


@pytest.mark.parametrize("bad", ["main", "", "0123"])
def test_an_invalid_record_changes_neither_role_nor_announcement(lan, monkeypatch, bad):
    enabled = []
    monkeypatch.setattr(
        NodeAdvertiser,
        "enable",
        classmethod(lambda cls, no_web=False, yes=False: enabled.append(1) or True),
    )
    lan.at(NEW)
    answer = lan.admin("node", "enable", "--forge-record", bad)
    assert answer.returncode != 0 and "takes a node id" in answer.stdout
    assert enabled == []
    assert lan.admin("forge", "on", "--record", bad).returncode != 0
    assert not ForgeService.setup(record=(bad, ""))
    assert "takes a node id" in ForgeService.last_failure
    assert ForgeSettings.state() == {} and lan.advertised == {} and lan.running == set()


def test_a_repository_created_while_the_record_stops_keeps_the_role(lan):
    main = make_record(lan, MAIN)
    make_record(lan, NEW)
    lan.at(NEW)
    lan.on_stop = lambda: repository().mkdir(parents=True)
    assert lan.admin("forge", "on", "--record", main).returncode != 0
    assert ForgeSettings.role() == lan.advertised[NEW] == "record" and NEW in lan.running


def test_a_repository_being_created_is_waited_for_and_keeps_the_role(lan, monkeypatch):
    main = make_record(lan, MAIN)
    make_record(lan, NEW)
    lan.at(NEW)
    asked, release = threading.Event(), threading.Event()

    def api(cls, method, path, token=None, body=None, timeout=30):
        if method == "GET":
            return 404, {}
        asked.set()
        # The other side comes to its decision meanwhile, unless it waits as it must.
        release.wait(1)
        repository().mkdir(parents=True)
        return 201, {}

    monkeypatch.setattr(ForgeContainer, "api", classmethod(api))
    made = []
    creating = threading.Thread(
        target=lambda: made.append(ForgeRepositories.create("owner", "app", private=True))
    )
    creating.start()
    assert asked.wait(10)
    answer = lan.admin("forge", "on", "--record", main)
    release.set()
    creating.join(10)
    assert made == [True] and answer.returncode != 0
    assert ForgeSettings.role() == "record"


def test_a_mirror_creates_no_repository(lan, monkeypatch, capsys):
    main = make_record(lan, MAIN)
    make_record(lan, NEW)
    lan.at(NEW)
    assert lan.admin("forge", "on", "--record", main).returncode == 0
    calls = []
    monkeypatch.setattr(
        ForgeContainer, "api", classmethod(lambda cls, *a, **k: calls.append(a) or (404, {}))
    )
    assert not ForgeRepositories.create("owner", "app", private=True)
    assert calls == [] and "mirror" in capsys.readouterr().out


def test_an_owner_folder_that_goes_away_during_the_look_is_not_an_empty_forge(lan, monkeypatch):
    main = make_record(lan, MAIN)
    make_record(lan, NEW)
    lan.at(NEW)
    repository().mkdir(parents=True)
    real = Path.iterdir

    def iterdir(path):
        if path.name == "owner":
            raise FileNotFoundError(path)
        return real(path)

    monkeypatch.setattr(Path, "iterdir", iterdir)
    assert lan.admin("forge", "on", "--record", main).returncode != 0
    assert ForgeSettings.role() == "record"


@pytest.mark.parametrize("damage", DAMAGED)
def test_a_damaged_state_is_never_a_first_setup(lan, damage, monkeypatch):
    """The machine holds the record and a repository; its state file no longer says so."""
    main = make_record(lan, MAIN)
    make_record(lan, NEW)
    with lan.on(NEW):
        repository().mkdir(parents=True)
        ForgeSettings.state_path().write_bytes(damage)
    lan.advertised.pop(NEW)
    lan.announced = [{"node": main, "name": MAIN, "role": "record"}]
    FakeSession.machines[NEW].state["advertised"] = "1"
    assert provision(lan) == 0
    lan.at(NEW)
    for command in (["on"], ["on", "--record", main], ["on", "--record", "here"]):
        assert lan.admin("forge", *command).returncode != 0
    plan = {"record_node": main, "record_name": MAIN, "token": "t", "repositories": []}
    assert ForgeMirrors.apply(plan)[0].startswith("refused: ")
    started = []
    monkeypatch.setattr(ForgeService, "run_arguments", classmethod(lambda cls: ["docker"]))
    monkeypatch.setattr("os.execvp", lambda *a: started.append(a))
    assert ForgeService.run() == 1 and started == []
    with contextlib.suppress(OSError):
        ForgeSettings.update_state(mirrors_synced_at=1)
    assert ForgeSettings.state_path().read_bytes() == damage
    assert NEW not in lan.advertised


def test_a_released_bundle_gets_only_commands_it_knows_and_becomes_a_mirror(lan):
    lan.released = True
    main = make_record(lan, MAIN)
    assert provision(lan) == 0
    assert all("--help" in line for line in lan.refused), lan.refused
    assert (lan.role(NEW), lan.record_of(NEW)) == ("mirror", main)
    assert lan.advertised[NEW] == "mirror" and NEW in lan.running


def test_a_released_bundle_is_never_left_to_elect_itself(lan, monkeypatch):
    lan.released = True
    assert provision(lan) == 0
    make_record(lan, MAIN)
    # The record gives no plan: the machine goes on waiting.
    monkeypatch.setattr(ForgeMirrors, "plan", classmethod(lambda cls: None))
    assert provision(lan) == 0
    assert all("--help" in line for line in lan.refused), lan.refused
    assert ["forge", "on"] not in lan.asked
    assert lan.role(NEW) is None and NEW not in lan.advertised


def test_the_released_commands_are_those_of_the_tag():
    def source(path):
        done = subprocess.run(
            ["git", "show", f"{RELEASED['release']}:{path}"],
            cwd=ROOT,
            capture_output=True,
            text=True,
            check=False,
        )
        if done.returncode != 0:
            pytest.skip(f"no {RELEASED['release']} in this checkout")
        return done.stdout

    cli = source("dreamference/cli/dreamference_cli_controller.py")
    enable = re.findall(r'node_enable_parser\.add_argument\(\s*"(--[a-z-]+)"', cli)
    assert sorted(enable) == RELEASED["node enable"]
    forge = source("dreamference/forge/forge_command.py")
    assert sorted(re.findall(r'\bcommands\.add_parser\(\s*"([a-z-]+)"', forge)) == RELEASED["forge"]
    assert '        commands.add_parser("on", help=' in forge and RELEASED["forge on"] == []
