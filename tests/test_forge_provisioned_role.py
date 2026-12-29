"""A machine provisioned from another node never makes itself a second forge of record (#4079).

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
from dreamference.forge.forge_service import ForgeService
from dreamference.forge.forge_settings import ForgeSettings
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


def add_repository():
    (ForgeSettings.data_dir() / "git" / "repositories" / "owner" / "app.git").mkdir(parents=True)


@pytest.mark.parametrize("announced", [True, False])
def test_a_provisioned_machine_mirrors_the_record_it_is_told(machines, announced):
    main = record_of_main(machines)
    told = provision(machines)
    if announced:
        machines.lan["announced"] = [{"node": main, "name": "main", "role": "record"}]
    machines.at("new")
    assert forge("on", *told) == 0
    state = ForgeSettings.state()
    assert (state["role"], state["record_node"], state["record_name"]) == ("mirror", main, "main")
    assert ("new", "record") not in machines.lan["roles"]


def test_a_mirror_main_names_the_record_it_mirrors(machines):
    main = record_of_main(machines)
    told = provision(machines)
    machines.at("second")
    assert forge("on", *told) == 0
    machines.at("second")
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
    assert forge("follow", main, "--name", told[-1]) == 0
    assert (ForgeSettings.role(), ForgeSettings.state()["record_node"]) == ("mirror", main)


def test_a_waiting_machine_holds_the_record_only_on_a_persons_word(machines):
    told = provision(machines)
    machines.at("new")
    assert forge("on", *told) == 1
    assert forge("on", "--record", "here") == 0
    assert ForgeSettings.role() == "record"


def test_a_first_machine_alone_is_the_record(machines):
    record_of_main(machines)


def test_the_empty_record_this_fault_made_is_told_the_way_back_and_it_works(machines, capsys):
    main = record_of_main(machines)
    plan = {"record_node": main, "record_name": "main", "token": "t", "repositories": []}
    new = machines.at("new")
    assert forge("on") == 0  # the fault: nothing announced, nothing told
    assert ForgeSettings.role() == "record"
    refusal = ForgeMirrors.apply(plan)
    assert refusal[0].startswith("refused: ") and not ForgeMirrors.took(refusal)
    assert f"`ragon-admin forge on --record {main}`" in refusal[0]
    assert ForgeSettings.role() == "record"  # the plan alone changes nothing
    assert forge("on", "--record", main) == 0
    assert ForgeSettings.state()["record_node"] == main
    assert ForgeSettings.role() == "mirror"
    assert machines.lan["roles"][-1] == ("new", "mirror") and new != main


def test_a_record_that_holds_a_repository_is_never_made_a_mirror(machines, capsys):
    main = record_of_main(machines)
    machines.at("new")
    assert forge("on") == 0
    add_repository()
    refusal = ForgeMirrors.apply({"record_node": main, "repositories": []})[0]
    assert "forge move" in refusal and "--record" not in refusal
    assert forge("on", "--record", main) == 1
    assert "forge move" in capsys.readouterr().out
    assert ForgeSettings.role() == "record"
    # The refusal ends the set-up too: nothing is started or advertised anew.
    before = list(machines.lan["roles"])
    assert not ForgeService.setup(record=(main, "main"))
    assert ForgeSettings.role() == "record" and machines.lan["roles"] == before
    # Without another node's word it goes on running the record.
    assert ForgeService.setup()
    assert ForgeSettings.role() == "record"


def test_a_mirror_does_not_take_the_record_by_being_told_to(machines):
    record_of_main(machines)
    told = provision(machines)
    machines.at("new")
    assert forge("on", *told) == 0
    assert forge("on", "--record", "here") == 1
    assert ForgeSettings.role() == "mirror"


def test_a_record_that_is_not_a_node_id_is_refused(machines):
    machines.at("new")
    assert forge("on", "--record", "main") == 1
    assert ForgeSettings.role() is None


def test_node_enable_keeps_what_provisioning_told_it(machines, monkeypatch):
    """The command provisioning runs first, parsed by the real `ragon-admin`."""
    from dreamference.cli import main
    from dreamference.node import NodeAdvertiser
    from dreamference.node.node_monitor_service import NodeMonitorService

    record = record_of_main(machines)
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
    assert exit_.value.code == 0
    assert ForgeSettings.state()["record_node"] == record
    assert ForgeSettings.role() == "mirror"


@pytest.mark.parametrize("node", ["a" * 32, ""], ids=["named", "nameless"])
def test_a_first_setup_beside_an_announced_record_waits_to_be_told(machines, capsys, node):
    machines.at("new")
    machines.lan["announced"] = [{"node": node, "name": "main", "role": "record"}]
    assert forge("on") == 1
    assert ForgeSettings.role() is None and machines.lan["roles"] == []
    assert "forge on --record here" in capsys.readouterr().out
    # The announcement going away is no news about the record.
    machines.lan["announced"] = []
    assert forge("on") == 1
    assert ForgeSettings.role() is None and machines.lan["roles"] == []
    main = record_of_main(machines)
    machines.at("new")
    assert forge("follow", main, "--name", "main") == 0
    assert (ForgeSettings.role(), ForgeSettings.state()["record_node"]) == ("mirror", main)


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
def test_a_first_setup_waits_while_the_record_is_not_settled(
    machines, monkeypatch, announced, answers
):
    machines.at("new")
    announce(machines, *announced)
    pair(monkeypatch, answers)
    assert forge("on") == 1
    assert ForgeSettings.role() is None and machines.lan["roles"] == []
    assert ForgeService.record_arguments() == ["--record", "unknown"]
    # The announcement going away is no news about the record.
    announce(machines)
    assert forge("on") == 1
    assert ForgeSettings.role() is None and machines.lan["roles"] == []


@pytest.mark.parametrize("others", [[], [B]], ids=["alone", "beside-a-stranger"])
def test_a_first_setup_mirrors_the_paired_node_that_answers(machines, monkeypatch, others):
    machines.at("new")
    announce(machines, A, *others)
    asked = pair(monkeypatch, {A: says(A)})
    assert ForgeService.record_arguments() == ["--record", A, "--record-name", "main"]
    assert forge("on") == 0
    state = ForgeSettings.state()
    # The name is the node's own answer, not the announced one.
    assert (state["role"], state["record_node"], state["record_name"]) == ("mirror", A, "main")
    assert set(asked) == {(A, "forge-mirror-plan")}


def test_a_waiting_machine_goes_on_once_the_record_answers(machines, monkeypatch):
    machines.at("new")
    announce(machines, A)
    pair(monkeypatch, {})
    assert forge("on") == 1
    pair(monkeypatch, {A: says(A)})
    assert forge("on") == 0
    assert (ForgeSettings.role(), ForgeSettings.state()["record_node"]) == ("mirror", A)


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
    assert forge("on") == 0 and ForgeSettings.role() == "mirror"
    assert held and set(held) == {0}
