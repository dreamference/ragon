"""`ragon-admin node provision` never leaves a second forge of record behind (#4079).

The forge runs on one node only (#4463): provisioning gives a machine no forge and no copy of one.
The plain provisioning run drives a new machine whose `ragon-admin` is the real one, in a home of
its own: what is asserted is the role that machine keeps and advertises. Only docker, systemd, ssh
and the network browse are stand-ins.
"""

import contextlib
import io
import json
import os
import re
import subprocess
import sys
import tarfile
import threading
from pathlib import Path
from types import SimpleNamespace

import pytest

from dreamference.forge.forge_accounts import ForgeAccounts
from dreamference.forge.forge_bind import ForgeBind
from dreamference.forge.forge_container import ForgeContainer
from dreamference.forge.forge_mirrors import ForgeMirrors
from dreamference.forge.forge_move import ForgeMove
from dreamference.forge.forge_repositories import ForgeRepositories
from dreamference.forge.forge_serve import ForgeServe
from dreamference.forge.forge_service import PRIMARY_ONLY, ForgeService
from dreamference.forge.forge_settings import SETTLED_RECORD, ForgeSettings
from dreamference.node import NodeAdvertiser, node_provisioner
from dreamference.node.node_browser import NodeBrowser
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_monitor_service import NodeMonitorService
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_provisioner import NodeProvisioner
from dreamference.node.node_service_file import NodeServiceFile
from tests.test_fleet_provision import FakeSession, StandIn, fleet  # noqa: F401

pytestmark = pytest.mark.skipif(
    sys.platform == "win32", reason="nodes are provisioned from and to POSIX machines"
)

REAL_FORGE_SETUP = ForgeService.__dict__["setup"]
ROOT = Path(__file__).resolve().parent.parent
RELEASED = json.loads((ROOT / "tests/fixtures/released_forge_commands.json").read_text())
MAIN, NEW = "main", "new"
AVAHI_FILE = "/etc/avahi/services/ragon-node.service"
NO_DOCKER = "Cannot connect to the Docker daemon at unix:///var/run/docker.sock"
# What the probe's own shell lines ask, answered by the stand-in machine and never by this one.
PROBED = """
v() { printf '%s=%s\\n' "$1" "$2"; }
docker() { [ -z "$DOCKER_SAYS" ] && return 1; echo "$DOCKER_SAYS"; }
sg() { return 1; }
systemctl() { echo "$UNIT_SAYS"; }
"""
DAMAGED = [b"", b'{"role": "rec', b"[]", b'{"role": "recrod"}', b"\xff\xfe"]


class Lan:
    """The machines of one network: which one runs the code now, and what each one shows."""

    def __init__(self, monkeypatch, root):
        self.monkeypatch, self.root, self.here = monkeypatch, root, MAIN
        self.running, self.installed, self.advertised = set(), set(), {}
        self.announced, self.asked, self.released, self.refused = [], [], False, []
        self.on_stop = lambda: None
        self.on_install = lambda: None
        self.repositories, self.mirrored, self.half_made = [], [], []
        self.failing_starts = self.failing_migrations = 0
        self.docker_error, self.tree = "", None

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
            if self.failing_starts:
                self.failing_starts -= 1
                return SimpleNamespace(returncode=1, stderr="failed")
            self.running.add(self.here)
        return SimpleNamespace(returncode=0, stderr="")

    def docker(self, argv):
        """What docker says of the forge's container here."""
        if self.docker_error:
            return subprocess.CompletedProcess(argv, 1, "", self.docker_error)
        if self.here in self.running:
            container = f"{'f' * 64}\ntrue\n{ForgeSettings.data_dir()}\n"
            return subprocess.CompletedProcess(argv, 0, container, "")
        return subprocess.CompletedProcess(argv, 1, "", "Error: No such object: ragon-forge")

    def api(self, method, path, body=None):
        """The forge's API here, as far as a mirror plan uses it.

        As the pinned Forgejo does, a migration that fails keeps an empty repository with the
        mirror flag and no pull schedule (#4604).
        """
        name = path.removeprefix("/repos/")
        if method == "GET":
            if name in self.mirrored or name in self.half_made:
                return 200, {
                    "full_name": name,
                    "mirror": True,
                    "original_url": f"http://forge-record:3200/{name}.git",
                    "description": f"Read-only mirror of {MAIN}'s {name}",
                    "empty": name in self.half_made,
                    "size": 0 if name in self.half_made else 24,
                    "mirror_interval": "" if name in self.half_made else "10m0s",
                    "mirror_updated": "0001-01-01T00:00:00Z"
                    if name in self.half_made
                    else "2026-12-26T17:36:28Z",
                }
            return 404, {}
        if method == "DELETE":
            if name not in self.half_made:
                return 404, {}
            self.half_made.remove(name)
            return 204, None
        if self.failing_migrations:
            self.failing_migrations -= 1
            self.half_made.append("owner/app")
            return 422, {"message": "Migration failed: Clone: no route to the record"}
        self.mirrored.append("owner/app")
        return 201, {}

    def probe(self, script):
        """Run the probe's own lines about the forge, on this machine's files."""
        served = self.root / f"{self.here}.service"
        role = self.advertised.get(self.here)
        served.write_text("\n".join(NodeServiceFile._forge_lines("n", (role, 1) if role else None)))
        lines = [line for line in script.splitlines() if "forge" in line]
        runs = self.here in self.running
        return subprocess.run(
            ["sh", "-c", PROBED + "\n".join(lines).replace(AVAHI_FILE, str(served))],
            capture_output=True,
            text=True,
            check=False,
            env={
                **os.environ,
                "DOCKER_SAYS": ""
                if self.docker_error
                else f"{str(runs).lower()} {ForgeSettings.data_dir()}",
                "UNIT_SAYS": "active" if runs else "inactive",
            },
        ).stdout

    def released_command(self, kind, *arguments, input_text=""):
        """Run a command of the released Ragon on this machine, with its own code."""
        world, shared = self.root / "world.json", ("failing_starts", "failing_migrations")
        lists = ("running", "installed", "announced", "mirrored")
        state = {name: list(getattr(self, name)) for name in lists}
        state.update({name: getattr(self, name) for name in shared}, advertised=self.advertised)
        world.write_text(json.dumps(state))
        driver = ROOT / "tests/fixtures/released_forge_driver.py"
        done = subprocess.run(
            [sys.executable, str(driver), str(self.tree), str(world), self.here, kind, *arguments],
            capture_output=True,
            text=True,
            check=False,
            input=input_text,
            cwd=self.root,
        )
        assert "Traceback" not in done.stderr, done.stderr
        state = json.loads(world.read_text())
        self.running, self.installed = set(state["running"]), set(state["installed"])
        self.advertised, self.mirrored = state["advertised"], state["mirrored"]
        self.failing_starts, self.failing_migrations = (state[name] for name in shared)
        return done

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
                read = self.lan.probe(script)
            for line in read.splitlines():
                key, _, value = line.partition("=")
                self.machine.state[key] = value
        return super().run(
            script,
            input_text=input_text,
            terminal=terminal,
            secret_input=secret_input,
            timeout=timeout,
        )

    def run_admin(self, arguments, timeout=None, docker=False):
        done = super().run_admin(arguments, timeout, docker)
        if arguments[0] != "forge" and arguments[:2] != ["node", "enable"]:
            return done
        self.lan.asked.append(arguments)
        if self.lan.released and not released_takes(arguments):
            self.lan.refused.append(arguments)
            return subprocess.CompletedProcess(arguments, 2, "", "unrecognized arguments")
        with self.lan.on(self.host):
            if self.lan.tree:
                return self.lan.released_command("admin", *arguments)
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
    stub(ForgeService, "install_units", lambda cls: lan.installed.add(lan.here) or lan.on_install())
    stub(ForgeService, "host_name", lambda cls: lan.here)
    stub(ForgeService, "advertise", lambda cls, role: lan.advertised.update({lan.here: role}))
    for step in ("ensure_phone", "ensure_oauth"):
        stub(ForgeService, step, lambda cls: None)
    for step in ("ensure_image", "ensure_network"):
        stub(ForgeContainer, step, lambda cls: True)
    stub(ForgeContainer, "fetch_refusal", lambda cls: "")
    stub(ForgeContainer, "docker", lambda cls, argv, *_, **__: lan.docker(argv))
    stub(
        ForgeContainer,
        "api",
        lambda cls, method, path, token=None, body=None, **_: lan.api(method, path, body),
    )
    stub(ForgeContainer, "running", lambda cls: lan.here in lan.running)
    stub(ForgeContainer, "wait_until_answering", lambda cls, s=0: lan.here in lan.running)
    stub(ForgeBind, "advertised_addresses", lambda cls: [])
    stub(ForgeRepositories, "install_hooks", lambda cls, mirror_trigger: 0)
    stub(ForgeRepositories, "all", lambda cls, token=None: lan.repositories)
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
        if lan.tree and record["name"] == NEW:
            with lan.on(NEW):
                return lan.released_command("serve", *request.split(), input_text=input_text or "")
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


def old_copy_of(main, name=MAIN):
    """Give this machine the role an earlier version stored for a live copy of `main`."""
    ForgeSettings.update_state(
        role="mirror", record_node=main, record_name=name, **{SETTLED_RECORD: main}
    )


@pytest.fixture(scope="session")
def released_tree(tmp_path_factory):
    """The released package itself: from this checkout's tag, or from the archive that is named."""
    folder = tmp_path_factory.mktemp("released")
    archive = os.environ.get("RAGON_RELEASED_ARCHIVE")
    if not archive:
        archive = folder / "released.tar"
        done = subprocess.run(
            ["git", "archive", "-o", str(archive), RELEASED["release"], "dreamference"],
            cwd=ROOT,
            capture_output=True,
            check=False,
        )
        if done.returncode != 0:
            pytest.skip(f"no {RELEASED['release']} in this checkout and no RAGON_RELEASED_ARCHIVE")
    with tarfile.open(archive) as packed:
        packed.extractall(folder / "tree", filter="data")
    return folder / "tree"


@pytest.fixture
def released(lan, released_tree):
    """The network, where the new machine runs the release's own code."""
    lan.tree = released_tree
    lan.repositories = [{"full_name": "owner/app", "private": False}]
    return lan


def repository(name="app.git"):
    return ForgeSettings.data_dir() / "git" / "repositories" / "owner" / name


@pytest.mark.parametrize("known", [True, False], ids=["a-record", "no-record"])
def test_a_provisioned_machine_gets_no_forge(lan, known):
    if known:
        make_record(lan, MAIN)
    # The second run finds a machine that is set up already.
    for _ in range(2):
        assert provision(lan) == 0
        assert lan.advertised == ({MAIN: "record"} if known else {})
        assert lan.role(NEW) is None and NEW not in lan.running


@pytest.mark.parametrize("holds", [False, True], ids=["empty", "with-a-repository"])
def test_provisioning_again_leaves_a_second_record_alone(lan, holds):
    make_record(lan, MAIN)
    make_record(lan, NEW)
    FakeSession.machines[NEW].state["advertised"] = "1"
    if holds:
        with lan.on(NEW):
            repository().mkdir(parents=True)
    lan.asked.clear()
    assert provision(lan) == 0
    assert lan.asked == []
    assert lan.role(NEW) == lan.advertised[NEW] == "record" and NEW in lan.running
    with lan.on(NEW):
        assert repository().is_dir() == holds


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
    lan.at(NEW)
    old_copy_of(main)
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


@pytest.mark.parametrize("known", [True, False], ids=["a-record", "no-record"])
def test_a_released_bundle_gets_only_commands_it_knows_and_no_forge(lan, known):
    lan.released = True
    if known:
        make_record(lan, MAIN)
    assert provision(lan) == 0
    assert all("--help" in line for line in lan.refused), lan.refused
    assert ["forge", "on"] not in lan.asked
    assert lan.role(NEW) is None and NEW not in lan.advertised and NEW not in lan.running


def test_the_released_commands_are_those_of_the_tag(released_tree):
    def source(path):
        return (released_tree / path).read_text(encoding="utf-8")

    cli = source("dreamference/cli/dreamference_cli_controller.py")
    enable = re.findall(r'node_enable_parser\.add_argument\(\s*"(--[a-z-]+)"', cli)
    assert sorted(enable) == RELEASED["node enable"]
    forge = source("dreamference/forge/forge_command.py")
    assert sorted(re.findall(r'\bcommands\.add_parser\(\s*"([a-z-]+)"', forge)) == RELEASED["forge"]
    assert '        commands.add_parser("on", help=' in forge and RELEASED["forge on"] == []


# -- a set-up that ended on the way (#4079, second review) ---------------------------------------


def test_a_set_up_that_did_not_start_is_an_error_and_a_plain_retry_finishes_it(lan):
    lan.at(NEW)
    lan.failing_starts = 1
    assert lan.admin("forge", "on").returncode != 0
    assert lan.role(NEW) == "record" and NEW not in lan.running and NEW not in lan.advertised
    assert lan.admin("forge", "on").returncode == 0
    assert lan.role(NEW) == lan.advertised[NEW] == "record" and NEW in lan.running


@pytest.mark.parametrize("missing", ["started", "announced"])
def test_a_role_that_is_only_stored_is_not_a_forge_that_runs(lan, missing):
    make_record(lan, NEW)
    lan.at(NEW)
    if missing == "started":
        lan.running.discard(NEW)
    else:
        lan.advertised.pop(NEW)
    assert lan.admin("forge", "on").returncode == 0
    assert NEW in lan.running and lan.advertised[NEW] == lan.role(NEW) == "record"


def test_follow_says_how_it_ended(lan):
    main = make_record(lan, MAIN)
    mine = lan.at(NEW)
    assert lan.admin("forge", "follow", "unknown").returncode == 3
    assert lan.admin("forge", "follow", main).returncode == 1
    assert lan.admin("forge", "follow", "no-node").returncode == 1
    ForgeSettings.set_enabled(False)
    assert lan.admin("forge", "follow", "unknown").returncode == 4
    ForgeSettings.set_enabled(True)
    assert lan.role(NEW) is None and NEW not in lan.running
    assert lan.admin("forge", "follow", mine).returncode == 0
    assert lan.role(NEW) == lan.advertised[NEW] == "record"


# -- what `node enable` says of the forge --------------------------------------------------------


def test_node_enable_with_another_record_is_refused_and_stops_nothing(lan):
    main = make_record(lan, MAIN)
    make_record(lan, NEW)
    lan.at(NEW)
    lan.on_stop = lambda: pytest.fail("the forge was stopped")
    answer = lan.admin("node", "enable", "--forge-record", main)
    assert answer.returncode != 0 and PRIMARY_ONLY in answer.stdout
    assert ForgeSettings.role() == lan.advertised[NEW] == "record" and NEW in lan.running


def test_node_enable_that_waits_or_cannot_start_the_forge_still_enables_the_node(lan):
    mine = lan.at(NEW)
    assert lan.admin("node", "enable", "--forge-record", "unknown").returncode == 0
    lan.failing_starts = 1
    assert lan.admin("node", "enable", "--forge-record", mine).returncode == 0
    assert NEW not in lan.running and NEW not in lan.advertised


# -- what is not known is not safe ---------------------------------------------------------------


@pytest.mark.parametrize("state", [None, "{}", '{"mirrors_synced_at": 1}'])
def test_repositories_without_a_role_are_left_alone_until_a_person_decides(lan, monkeypatch, state):
    main = make_record(lan, MAIN)
    lan.at(NEW)
    repository().mkdir(parents=True)
    if state is not None:
        ForgeSettings.secrets_dir().mkdir(parents=True, exist_ok=True)
        ForgeSettings.state_path().write_text(state)
    FakeSession.machines[NEW].state["advertised"] = "1"
    assert provision(lan) == 0
    lan.at(NEW)
    here = "forge on --record here"
    for command, says in (
        (["on"], here),
        (["on", "--record", main], PRIMARY_ONLY),
        (["on", "--record", "unknown"], here),
    ):
        answer = lan.admin("forge", *command)
        assert answer.returncode != 0 and says in answer.stdout
    plan = {"record_node": main, "record_name": MAIN, "token": "t", "repositories": []}
    assert ForgeMirrors.apply(plan)[0].startswith("refused: ")
    started = []
    monkeypatch.setattr(ForgeService, "run_arguments", classmethod(lambda cls: ["docker"]))
    monkeypatch.setattr("os.execvp", lambda *a: started.append(a))
    assert ForgeService.run() == 1 and started == []
    path = ForgeSettings.state_path()
    assert (path.read_text() if path.exists() else None) == state
    assert NEW not in lan.running and NEW not in lan.advertised
    assert lan.admin("forge", "on", "--record", "here").returncode == 0
    assert ForgeSettings.role() == lan.advertised[NEW] == "record" and repository().is_dir()


def test_a_repositories_folder_that_cannot_be_read_is_not_an_empty_one(lan, monkeypatch):
    lan.at(NEW)
    folder = ForgeSettings.data_dir() / "git" / "repositories"
    folder.mkdir(parents=True)
    real = Path.iterdir

    def iterdir(path):
        if path == folder:
            raise PermissionError(path)
        return real(path)

    monkeypatch.setattr(Path, "iterdir", iterdir)
    assert lan.admin("forge", "on").returncode != 0
    assert ForgeSettings.role() is None and NEW not in lan.running


# -- the role changes while another command sets the forge up ------------------------------------


def test_a_set_up_never_announces_a_role_that_changed_meanwhile(lan, monkeypatch):
    main = make_record(lan, MAIN)
    make_record(lan, NEW)
    lan.at(NEW)

    def ensure(cls):
        old_copy_of(main)
        return True, None

    with monkeypatch.context() as patch:
        patch.setattr(ForgeAccounts, "ensure", classmethod(ensure))
        assert lan.admin("forge", "on").returncode != 0
    assert ForgeSettings.role() == "mirror" and lan.advertised[NEW] == "record"


def test_a_set_up_does_not_start_the_forge_in_a_role_that_is_gone(lan):
    main = make_record(lan, MAIN)
    make_record(lan, NEW)
    lan.at(NEW)

    def follow():
        lan.on_install = lambda: None
        lan.running.discard(NEW)
        old_copy_of(main)

    lan.on_install = follow
    assert lan.admin("forge", "on").returncode != 0
    assert NEW not in lan.running and lan.role(NEW) == "mirror"


def test_a_forge_switched_off_during_its_set_up_is_not_announced(lan, monkeypatch):
    lan.at(NEW)

    def ensure(cls):
        ForgeSettings.set_enabled(False)
        return True, None

    monkeypatch.setattr(ForgeAccounts, "ensure", classmethod(ensure))
    assert not ForgeService.setup()
    assert lan.advertised.get(NEW) is None


@pytest.mark.parametrize("step", ["become_mirror", "restore"])
def test_a_move_touches_no_data_while_docker_does_not_answer(lan, monkeypatch, step):
    from dreamference.forge.forge_backup import ForgeBackup

    main = make_record(lan, MAIN)
    make_record(lan, NEW)
    lan.at(NEW)
    repository().mkdir(parents=True)
    lan.docker_error = NO_DOCKER
    installed = []
    monkeypatch.setattr(
        ForgeBackup,
        "install_data",
        classmethod(lambda cls, folder: installed.append(folder) or (None, None)),
    )
    if step == "restore":
        assert "docker" in ForgeMove.restore_here(Path("/nowhere"), main)["error"]
    else:
        assert not ForgeMove.become_mirror(main, MAIN)
    assert installed == [] and repository().is_dir()
    assert ForgeSettings.role() == "record" and NEW in lan.running


# -- the released Ragon, with its own handlers ---------------------------------------------------


@pytest.mark.parametrize("known", [True, False], ids=["a-record", "no-record"])
def test_the_release_itself_is_set_up_without_a_forge(released, known):
    if known:
        make_record(released, MAIN)
    for _ in range(2):
        assert provision(released) == 0
        assert released.role(NEW) is None and NEW not in released.running
        assert NEW not in released.advertised and released.mirrored == []


def test_a_release_cut_off_after_the_plan_is_not_finished_as_a_copy(released):
    main = make_record(released, MAIN)
    with released.on(NEW):
        plan = {"record_node": main, "record_name": MAIN, "token": "t", "repositories": []}
        released.released_command("serve", "forge-mirror-apply", input_text=json.dumps(plan))
    assert released.role(NEW) == "mirror" and NEW not in released.running
    assert provision(released) == 0
    assert released.role(NEW) == "mirror" and NEW not in released.running
    assert NEW not in released.advertised


def test_a_release_whose_forge_is_off_is_not_turned_on(released):
    make_record(released, MAIN)
    with released.on(NEW):
        ForgeSettings.set_enabled(False)
    assert provision(released) == 0
    with released.on(NEW):
        assert not ForgeSettings.enabled()
    assert NEW not in released.running and ["forge", "on"] not in released.asked


@pytest.mark.parametrize("state", [None, "{}", '{"role": "rec'])
def test_a_release_that_lost_its_role_keeps_its_repositories(released, state):
    make_record(released, MAIN)
    with released.on(NEW):
        repository().mkdir(parents=True)
        path = ForgeSettings.state_path()
        if state is not None:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(state)
    assert provision(released) == 0
    with released.on(NEW):
        assert (path.read_text() if path.exists() else None) == state
        assert repository().is_dir()
    assert NEW not in released.running and NEW not in released.advertised


# -- a mirror that an older Ragon set up ----------------------------------------------------------

OLD_ID = "a" * 32


def inherited(released, *, answers=None):
    """This machine as the released Ragon left it: a mirror of a node that was only announced."""
    released.announced = [{"role": "record", "node": OLD_ID, "name": "said"}]
    assert released.released_command("admin", "forge", "on").returncode == 0
    assert (released.role(MAIN), released.record_of(MAIN)) == ("mirror", OLD_ID)
    released.tree, released.announced = None, []
    asked, run = [], NodePairing.run

    def find(cls, name, browse=True):
        return {"node": OLD_ID, "name": "said"} if name == OLD_ID and answers is not None else None

    def answer(cls, record, request, **options):
        if record["node"] != OLD_ID:
            return run(record, request, **options)
        asked.append(request)
        return subprocess.CompletedProcess([], int(not answers), answers, "")

    released.monkeypatch.setattr(NodePairing, "find", classmethod(find))
    released.monkeypatch.setattr(NodePairing, "run", classmethod(answer))
    return asked


def plan_of(node):
    return json.dumps(
        {"record_node": node, "record_name": "kept", "token": "t", "repositories": []}
    )


@pytest.mark.parametrize(
    "answers",
    [None, "", "no plan", "[]", plan_of("b" * 32)],
    ids=["not-paired", "silent", "garbled", "list", "for-another"],
)
def test_an_inherited_record_is_not_passed_on_until_it_answers(released, answers):
    inherited(released, answers=answers)
    assert ForgeService.record_arguments() == ["--record", "unknown"]
    provision(released)
    assert released.role(NEW) is None and NEW not in released.running
    assert not any(OLD_ID in argument for command in released.asked for argument in command)
    # What this machine itself does is left as it was.
    assert (released.role(MAIN), released.record_of(MAIN)) == ("mirror", OLD_ID)


def test_an_inherited_record_is_passed_on_once_it_answered(released):
    asked = inherited(released, answers=plan_of(OLD_ID))
    wanted = ["--record", OLD_ID]
    assert ForgeService.record_arguments()[:2] == wanted
    assert ForgeService.record_arguments()[:2] == wanted
    assert asked == ["forge-mirror-plan"], "the answer is kept"


def test_a_failed_question_is_asked_again(released):
    inherited(released, answers="")
    assert ForgeService.record_arguments() == ["--record", "unknown"]
    inherited_again = {"node": OLD_ID, "name": "said"}
    released.monkeypatch.setattr(
        NodePairing, "find", classmethod(lambda c, n, b=True: inherited_again)
    )
    released.monkeypatch.setattr(
        NodePairing,
        "run",
        classmethod(lambda c, r, q, **_: subprocess.CompletedProcess([], 0, plan_of(OLD_ID), "")),
    )
    assert ForgeService.record_arguments()[:2] == ["--record", OLD_ID]


def test_the_records_own_plan_settles_an_inherited_record(released):
    inherited(released)
    assert ForgeMirrors.took(ForgeMirrors.apply(json.loads(plan_of(OLD_ID))))
    assert ForgeService.record_arguments()[:2] == ["--record", OLD_ID]


def test_a_later_change_by_an_older_ragon_is_not_settled(released):
    inherited(released)
    old_copy_of(OLD_ID, "said")
    ForgeSettings.update_state(record_node="b" * 32)
    assert ForgeService.record_arguments() == ["--record", "unknown"]


def test_a_settled_decision_reads_one_role_snapshot(lan, monkeypatch):
    record = make_record(lan, "record")
    old_copy_of(record, "record")
    state_file = ForgeSettings.state_path()
    reads = []
    read_text = Path.read_text

    def counted(path, *args, **kwargs):
        if path == state_file:
            reads.append(path)
        return read_text(path, *args, **kwargs)

    monkeypatch.setattr(Path, "read_text", counted)
    assert ForgeService.record_arguments() == ["--record", record, "--record-name", "record"]
    assert reads == [state_file]


def test_an_unreadable_local_decision_waits_without_discovery(lan, monkeypatch):
    make_record(lan, MAIN)
    ForgeSettings.state_path().write_text("{")
    browses = []
    monkeypatch.setattr(
        NodeBrowser, "browse_service", classmethod(lambda cls, kind: browses.append(kind) or [])
    )
    assert ForgeService.record_arguments() == ["--record", "unknown"]
    assert browses == []


def test_a_confirmed_record_uses_the_name_kept_at_confirmation(released, monkeypatch):
    inherited(released, answers=plan_of(OLD_ID))
    answer = NodePairing.run

    def reply(cls, *args, **kwargs):
        result = answer(*args, **kwargs)
        ForgeSettings.update_state(record_name="renamed")
        return result

    monkeypatch.setattr(NodePairing, "run", classmethod(reply))
    assert ForgeService.record_arguments() == ["--record", OLD_ID, "--record-name", "renamed"]
