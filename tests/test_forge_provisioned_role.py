"""A machine that was told of another node's forge never makes itself a second one (#4079).

The forge runs on one node only (#4463): no word about another record makes a machine its mirror.

The real ForgeService runs in two temporary homes, one per machine; only docker, systemd and the
network browse are stand-ins.
"""

import argparse
import json
from contextlib import contextmanager
from types import SimpleNamespace

import pytest

from dreamference.forge.forge_accounts import ForgeAccounts
from dreamference.forge.forge_bind import ForgeBind
from dreamference.forge.forge_command import ForgeCommand
from dreamference.forge.forge_container import ForgeContainer
from dreamference.forge.forge_mirrors import ForgeMirrors
from dreamference.forge.forge_repositories import ForgeRepositories
from dreamference.forge.forge_service import PRIMARY_ONLY, ForgeService
from dreamference.forge.forge_settings import SETTLED_RECORD, ForgeSettings
from dreamference.node.node_browser import NodeBrowser
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NodePairing

REAL_FORGE_SETUP = ForgeService.__dict__["setup"]


@pytest.fixture
def machines(monkeypatch, tmp_path):
    """Two machines, `main` and `new`: `at(name)` makes one of them this machine."""
    lan = {"announced": [], "here": "main", "roles": [], "up": set()}
    ids = {}

    def at(name):
        lan["here"] = name
        monkeypatch.setenv("HOME", str(tmp_path / name))
        ids[name] = NodeIdentity.ensure()
        return ids[name]

    monkeypatch.setattr(ForgeService, "setup", classmethod(REAL_FORGE_SETUP.__func__))
    monkeypatch.setattr(ForgeSettings, "enabled", classmethod(lambda cls: True))
    monkeypatch.setattr(ForgeSettings, "set_enabled", classmethod(lambda cls, value: None))
    for step in ("ensure_image", "ensure_network"):
        monkeypatch.setattr(ForgeContainer, step, classmethod(lambda cls: True))
    monkeypatch.setattr(
        ForgeContainer, "running", classmethod(lambda cls: lan["here"] in lan["up"])
    )
    monkeypatch.setattr(
        ForgeContainer, "stopped", classmethod(lambda cls: lan["here"] not in lan["up"])
    )
    monkeypatch.setattr(ForgeContainer, "foreign_refusal", lambda: "")
    monkeypatch.setattr(ForgeContainer, "fetch_refusal", classmethod(lambda cls: ""))
    monkeypatch.setattr(ForgeContainer, "wait_until_answering", classmethod(lambda cls, s=0: True))
    monkeypatch.setattr(ForgeService, "install_units", classmethod(lambda cls: None))
    monkeypatch.setattr(ForgeService, "host_name", classmethod(lambda cls: lan["here"]))
    monkeypatch.setattr(ForgeBind, "advertised_addresses", classmethod(lambda cls: []))

    def systemctl(cls, *arguments):
        if arguments[0] == "stop":
            lan["up"].discard(lan["here"])
        elif arguments[0] in ("start", "restart"):
            lan["up"].add(lan["here"])
        return SimpleNamespace(returncode=0, stderr="")

    monkeypatch.setattr(ForgeService, "systemctl", classmethod(systemctl))
    monkeypatch.setattr(
        ForgeService,
        "advertise",
        classmethod(lambda cls, role: lan["roles"].append((lan["here"], role))),
    )
    monkeypatch.setattr(
        ForgeRepositories, "install_hooks", classmethod(lambda cls, mirror_trigger: 0)
    )
    for step in ("ensure_phone", "ensure_oauth"):
        monkeypatch.setattr(ForgeService, step, classmethod(lambda cls: None))
    monkeypatch.setattr(ForgeAccounts, "ensure", classmethod(lambda cls: (True, None)))
    monkeypatch.setattr(ForgeAccounts, "owner_is_admin", classmethod(lambda cls: False))
    monkeypatch.setattr(NodeBrowser, "browse_service", classmethod(lambda cls, t: lan["announced"]))
    return SimpleNamespace(at=at, lan=lan, ids=ids)


def forge(*arguments):
    """Run `ragon-admin forge ...` as the parser and the handler do."""
    parser = argparse.ArgumentParser()
    ForgeCommand.add_parser(parser.add_subparsers())
    return ForgeCommand.dispatch(parser.parse_args(["forge", *arguments]))


def record_of_main(machines):
    """Set `main` up as the first machine there is."""
    main = machines.at("main")
    assert forge("on") == 0
    assert ForgeSettings.role() == "record"
    return main


def provision(machines):
    """What provisioning from `main` tells `new`."""
    machines.at("main")
    return ForgeService.record_arguments()


def old_copy_of(main):
    """Give this machine the role an earlier version stored for a live copy of `main`."""
    ForgeSettings.update_state(
        role="mirror", record_node=main, record_name="main", **{SETTLED_RECORD: main}
    )


def add_repository():
    (ForgeSettings.data_dir() / "git" / "repositories" / "owner" / "app.git").mkdir(parents=True)


@pytest.mark.parametrize("announced", [True, False])
@pytest.mark.parametrize("command", ["on", "follow"])
def test_a_machine_told_of_another_record_is_refused(machines, capsys, announced, command):
    main = record_of_main(machines)
    told = provision(machines)
    assert told == ["--record", main, "--record-name", "main"]
    if announced:
        machines.lan["announced"] = [{"node": main, "name": "main", "role": "record"}]
    machines.at("new")
    arguments = told if command == "on" else [main, "--name", "main"]
    assert forge(command, *arguments) == 1
    assert PRIMARY_ONLY in capsys.readouterr().out
    assert ForgeSettings.state() == {}
    assert "new" not in machines.lan["up"] and machines.lan["roles"] == [("main", "record")]


def test_an_old_copy_names_the_record_it_mirrored(machines):
    main = record_of_main(machines)
    machines.at("second")
    old_copy_of(main)
    assert ForgeService.record_arguments() == ["--record", main, "--record-name", "main"]


def test_a_machine_told_nothing_is_known_has_no_role_until_it_knows(machines, capsys):
    """The record is away: main has no forge and nothing announces one."""
    told = provision(machines)
    assert told == ["--record", "unknown"]
    machines.at("new")
    assert forge("on", *told) == 1
    assert ForgeSettings.role() is None
    assert machines.lan["roles"] == []
    # A later caller with no news (the Admin page, the end of an advisor pairing) elects nothing.
    assert forge("on") == 1
    assert ForgeSettings.role() is None
    assert "forge on --record here" in capsys.readouterr().out
    # It was told to wait, and waits until somebody tells it more.
    machines.lan["announced"] = [{"node": "a" * 8, "name": "main", "role": "record"}]
    assert forge("on") == 1
    assert ForgeSettings.role() is None
    machines.lan["announced"] = []
    main = record_of_main(machines)
    told = provision(machines)
    machines.at("new")
    assert forge("follow", main, "--name", told[-1]) == 1
    assert forge("on") == 1
    assert ForgeSettings.role() is None
    assert machines.lan["roles"] == [("main", "record")]


def test_a_waiting_machine_holds_the_record_only_on_a_persons_word(machines):
    told = provision(machines)
    machines.at("new")
    assert forge("on", *told) == 1
    assert forge("on", "--record", "here") == 0
    assert ForgeSettings.role() == "record"


def test_a_first_machine_alone_is_the_record(machines):
    record_of_main(machines)


@pytest.mark.parametrize("holds", [False, True], ids=["empty", "with-a-repository"])
def test_a_record_told_of_another_stays_as_it_is(machines, capsys, holds):
    main = record_of_main(machines)
    machines.at("new")
    assert forge("on") == 0
    if holds:
        add_repository()
    plan = {"record_node": main, "record_name": "main", "token": "t", "repositories": []}
    refusal = ForgeMirrors.apply(plan)
    assert refusal[0].startswith("refused: ") and not ForgeMirrors.took(refusal)
    before = list(machines.lan["roles"])
    assert forge("on", "--record", main) == 1
    # The refusal ends the set-up too: nothing is started or advertised anew.
    assert not ForgeService.setup(record=(main, "main"))
    assert PRIMARY_ONLY in capsys.readouterr().out
    assert ForgeSettings.role() == "record" and machines.lan["roles"] == before
    assert "new" in machines.lan["up"]
    # Without another node's word it goes on running the record.
    assert ForgeService.setup()
    assert ForgeSettings.role() == "record"


def test_a_mirror_does_not_take_the_record_by_being_told_to(machines):
    main = record_of_main(machines)
    machines.at("new")
    old_copy_of(main)
    assert forge("on", "--record", "here") == 1
    assert ForgeSettings.role() == "mirror"


def test_a_record_that_is_not_a_node_id_is_refused(machines):
    machines.at("new")
    assert forge("on", "--record", "main") == 1
    assert ForgeSettings.role() is None


def test_node_enable_with_another_nodes_record_is_refused(machines, monkeypatch):
    """The command provisioning runs first, parsed by the real `ragon-admin`."""
    from dreamference.cli import main
    from dreamference.node import NodeAdvertiser
    from dreamference.node.node_monitor_service import NodeMonitorService

    record_of_main(machines)
    told = provision(machines)
    machines.at("new")
    monkeypatch.setattr(
        NodeAdvertiser, "enable", classmethod(lambda cls, no_web=False, yes=False: True)
    )
    monkeypatch.setattr(NodeMonitorService, "setup", classmethod(lambda cls: True))
    flags = [part.replace("--record", "--forge-record", 1) for part in told]
    monkeypatch.setattr("sys.argv", ["ragon-admin", "node", "enable", *flags])
    with pytest.raises(SystemExit) as exit_:
        main()
    assert exit_.value.code not in (0, None)
    assert ForgeSettings.state() == {} and machines.lan["roles"] == [("main", "record")]


@pytest.mark.parametrize("node", ["a" * 32, ""], ids=["named", "nameless"])
def test_a_first_setup_is_the_record_whatever_the_network_announces(machines, node):
    """Another node's forge on the network is another fleet's, or a copy about to stop (#4463)."""
    machines.lan["announced"] = [{"node": node, "name": "other", "role": "record"}]
    record_of_main(machines)
    assert machines.lan["roles"] == [("main", "record")]


@pytest.mark.parametrize("announced", [[], [{"node": "a" * 32, "role": "mirror"}]])
def test_a_first_setup_beside_no_record_is_the_record(machines, announced):
    machines.lan["announced"] = announced
    record_of_main(machines)


A, B = "a" * 32, "b" * 32


def announce(machines, *nodes):
    machines.lan["announced"] = [{"node": n, "name": "said", "role": "record"} for n in nodes]


def pair(monkeypatch, answers):
    """Pair this machine with the nodes of `answers`, each with what it says to the question."""
    asked = []

    def run(cls, record, request, **options):
        asked.append((record["node"], request))
        answer = answers[record["node"]]
        return SimpleNamespace(returncode=int(answer is None), stdout=answer or "", stderr="")

    monkeypatch.setattr(
        NodePairing, "paired", classmethod(lambda cls: [{"node": n, "name": n[0]} for n in answers])
    )
    monkeypatch.setattr(NodePairing, "run", classmethod(run))
    return asked


def says(node, name="main"):
    return json.dumps({"record_node": node, "record_name": name, "token": "t", "repositories": []})


@pytest.mark.parametrize(
    ("announced", "answers"),
    [
        ([A], {}),
        ([""], {A: says(A)}),
        ([A], {B: says(B)}),
        ([A], {A: None}),
        ([A], {A: "no plan"}),
        ([A], {A: "[]"}),
        ([A], {A: says(B)}),
        ([A, B], {A: says(A), B: says(B)}),
    ],
    ids=["stranger", "nameless", "other", "silent", "garbled", "list", "for-another", "two"],
)
def test_a_record_that_is_not_settled_is_not_passed_on(machines, monkeypatch, announced, answers):
    machines.at("new")
    announce(machines, *announced)
    pair(monkeypatch, answers)
    assert ForgeService.record_arguments() == ["--record", "unknown"]
    assert ForgeSettings.role() is None and machines.lan["roles"] == []


@pytest.mark.parametrize("others", [[], [B]], ids=["alone", "beside-a-stranger"])
def test_the_paired_node_that_answers_is_passed_on(machines, monkeypatch, others):
    machines.at("new")
    announce(machines, A, *others)
    asked = pair(monkeypatch, {A: says(A)})
    # The name is the node's own answer, not the announced one.
    assert ForgeService.record_arguments() == ["--record", A, "--record-name", "main"]
    assert set(asked) == {(A, "forge-mirror-plan")}
    assert ForgeSettings.state() == {}


def test_a_waiting_machine_goes_on_waiting_when_another_record_answers(machines, monkeypatch):
    machines.at("new")
    assert forge("on", "--record", "unknown") == 1
    announce(machines, A)
    pair(monkeypatch, {A: says(A)})
    assert forge("on") == 1
    assert ForgeSettings.role() is None and machines.lan["roles"] == []


def test_the_record_is_asked_outside_the_lock(machines, monkeypatch):
    machines.at("new")
    announce(machines, A)
    held, depth = [], []
    real = ForgeSettings.state_lock

    @contextmanager
    def lock():
        with real():
            depth.append(1)
            try:
                yield
            finally:
                depth.pop()

    monkeypatch.setattr(ForgeSettings, "state_lock", lock)
    pair(monkeypatch, {A: says(A)})
    answer = NodePairing.run
    monkeypatch.setattr(
        NodePairing,
        "run",
        classmethod(lambda cls, *a, **k: held.append(len(depth)) or answer(*a, **k)),
    )
    assert ForgeService.record_arguments()[:2] == ["--record", A]
    assert held and set(held) == {0}
