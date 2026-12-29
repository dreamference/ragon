"""The upgrade from 0.9.11: one box, and two in either order (specs/DREAMFERENCE_FRONTDOOR.md §2.11).

The machines start as 0.9.11 left them: its settings, its pairing record, its key pin, no
certificate. The second box is a home folder of its own that real processes run in.
"""

import json
import sqlite3
import subprocess
import sys
import time
from contextlib import closing
from types import SimpleNamespace

import pytest

from dreamference.accounts.accounts_store import AccountsStore
from dreamference.admin.runner import AdminRunner
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.node import cluster_upgrade
from dreamference.node.cluster_door_setup import SOCKET_UNIT, ClusterDoorSetup
from dreamference.node.cluster_upgrade import NO_DOOR, ClusterUpgrade
from dreamference.node.door_node_list import DoorNodeList
from dreamference.node.node_browser import NodeBrowser
from dreamference.node.node_certificate import NodeCertificate
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_pool_check import NodePoolCheck
from dreamference.node.node_settings import NodeSettings
from dreamference.node.old_way_nodes import NAMES_NO_PRIMARY, OLD_WAY, OldWayNodes
from tests.test_cluster_certificates import (  # noqa: F401 - fixtures
    NODE,
    OTHER,
    answer,
    authority,
    nodes,
    primary,
    pytestmark,
)

ELSEWHERE = "0f0e0d0c-0b0a-4908-8706-050403020100"


@pytest.fixture
def door(tmp_path, monkeypatch):
    """The door of this machine: `open()` is what the installer's step leaves behind."""

    class Door:
        problem = "the door does not answer"

        def open(self):
            folder.mkdir(exist_ok=True)
            (folder / SOCKET_UNIT).write_text("")
            self.problem = None

    folder, made = tmp_path / "units", Door()
    monkeypatch.setattr(ClusterDoorSetup, "unit_dir", folder)
    monkeypatch.setattr(ClusterDoorSetup, "problem", classmethod(lambda cls, path="": made.problem))
    monkeypatch.setattr(ClusterDoorSetup, "name_problem", classmethod(lambda cls: None))
    return made


@pytest.fixture
def network(monkeypatch):
    """What a browse finds."""
    found = []
    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, *_, **__: list(found)))
    return found


@pytest.fixture
def cluster(nodes, primary, door, network, monkeypatch):  # noqa: F811
    """A primary and two nodes as 0.9.11 paired them; `info` is answered by the node itself."""
    offline_run = NodePairing.run

    def run(cls, record, request, **options):
        if request == "info" and record["node"] not in nodes["offline"]:
            return nodes[record["node"]].serve("info")
        return offline_run(record, request, **options)

    monkeypatch.setattr(NodePairing, "run", classmethod(run))
    own = NodeIdentity.read()
    NodePairing.nodes_dir().mkdir(parents=True, exist_ok=True)
    for node_id in (NODE, OTHER):
        node = nodes[node_id]
        settings = {"advertise": True, "web": True, "auth": None, "primary": own}
        (node.pin.parent / "node-advertise.json").write_text(json.dumps(settings))
        record = {**node.record, "ssh_port": 22}
        NodePairing.record_path(node_id).write_text(json.dumps(record))
    return nodes


def certified(node):
    return (node.folder / "node.pem").exists()


def in_node(node, code):
    """Runs Python on the second box, with its home folder."""
    done = subprocess.run(
        [sys.executable, "-c", code],
        env=node.environment(),
        capture_output=True,
        text=True,
        check=False,
        timeout=60,
    )
    assert done.returncode == 0, done.stderr
    return done.stdout


UPGRADE = (
    "from dreamference.node.node_browser import NodeBrowser\n"
    "NodeBrowser.browse = classmethod(lambda cls, *a, **k: [])\n"
    "from dreamference.node.cluster_upgrade import ClusterUpgrade\n"
    "print(ClusterUpgrade.run()); ClusterUpgrade.run(notice=True)\n"
)
PRIMARY_ONLY = (
    "from dreamference.node.node_primary_only import NodePrimaryOnly; print(NodePrimaryOnly.on())"
)


# -- one box -----------------------------------------------------------------------------------


@pytest.mark.parametrize("people", [False, True])
def test_one_box_becomes_a_primary_and_is_told_its_new_address_once(door, network, people, capsys):
    NodeIdentity.ensure()
    NodeSettings.save(True)
    if people:
        NodeSettings.set_self_primary()
    assert ClusterUpgrade.run() == 0
    assert capsys.readouterr().out == ""
    door.open()
    assert ClusterUpgrade.run(notice=True) == 0
    said = capsys.readouterr().out
    assert "This machine is a Ragon primary now" in said and "https://ragon.local" in said
    assert "The old addresses still answer, the models on port 8000" in said
    assert NodeSettings.pinned_primary() is None and NodeSettings.auth_primary() is people
    settings = NodeSettings.path().read_text()
    # A later update changes nothing and says nothing.
    assert ClusterUpgrade.run() == 0 and ClusterUpgrade.run(notice=True) == 0
    assert capsys.readouterr().out == "" and NodeSettings.path().read_text() == settings


def test_a_door_that_did_not_open_is_named_until_it_does(door, network, capsys):
    NodeIdentity.ensure()
    assert ClusterUpgrade.run() == 0
    for _ in range(2):
        assert ClusterUpgrade.run(notice=True) == 0
        said = capsys.readouterr().out
        assert "is not open yet: the door does not answer" in said
        assert "ragon-admin node door --install" in said and "as before" in said
    door.open()
    ClusterUpgrade.run(notice=True)
    assert "It has one new address" in capsys.readouterr().out


def test_a_box_with_accounts_and_no_role_takes_the_role(door, network, capsys):
    NodeIdentity.ensure()
    store = AccountsStore()
    assert ClusterUpgrade.run() == 0
    store.create_user("model-server", "", service=True)
    assert ClusterUpgrade.run() == 0
    assert not NodeSettings.auth_primary(), "a store without people decides nothing"
    store.create_user("ada", "correct horse battery")
    network.append({"node": ELSEWHERE, "name": "box-2", "auth": "primary"})
    assert ClusterUpgrade.run() == 0
    assert NodeSettings.auth_primary()


def test_accounts_that_cannot_be_read_stop_the_upgrade_before_a_change(
    door, network, capsys, monkeypatch
):
    """#4749: a busy database looked like one without people, so another machine kept the role."""
    monkeypatch.setattr(cluster_upgrade, "ACCOUNTS_WAIT_S", 0.2, raising=False)
    NodeIdentity.ensure()
    AccountsStore().create_user("ada", "correct horse battery")
    network.append({"node": ELSEWHERE, "name": "box-2", "auth": "primary"})
    before = NodeSettings.path().read_bytes() if NodeSettings.path().exists() else None
    with closing(sqlite3.connect(AccountsStore.default_path(), isolation_level=None)) as busy:
        busy.execute("BEGIN EXCLUSIVE")
        for notice in (False, True):
            assert ClusterUpgrade.run(notice=notice) not in (0, NO_DOOR)
            said = capsys.readouterr()
            # `ragon update` runs the notice and shows only its standard output.
            told, other = (said.out, said.err) if notice else (said.err, said.out)
            assert "cannot be read: database is locked" in told and other == ""
            assert "run `ragon-admin node upgrade`" in told
        assert (
            NodeSettings.path().read_bytes() if NodeSettings.path().exists() else None
        ) == before
    assert ClusterUpgrade.run() == 0
    assert NodeSettings.auth_primary(), "the next run finishes it"


def test_a_box_that_waits_for_its_primary_goes_on_waiting(door, network, capsys):
    NodeIdentity.ensure()
    NodeSettings.write_value("unpaired", True)
    before = NodeSettings.path().read_text()
    assert ClusterUpgrade.run() == NO_DOOR and ClusterUpgrade.run(notice=True) == 0
    assert NodeSettings.path().read_text() == before and capsys.readouterr().out == ""


@pytest.mark.parametrize("content", [b'{"advertise": true, "primary": "0f0e', b"\xff\xfe", b"[]"])
def test_settings_that_cannot_be_read_are_left_alone(door, network, capsys, content):
    """They may say that this machine follows a primary; a write would replace all of them."""
    NodeIdentity.ensure()
    AccountsStore().create_user("ada", "correct horse battery")
    NodeSettings.path().write_bytes(content)
    assert ClusterUpgrade.run() == NO_DOOR
    said = capsys.readouterr().err
    assert str(NodeSettings.path()) in said and "Repair the file" in said
    assert ClusterUpgrade.run(notice=True) == 0 and "primary now" not in capsys.readouterr().out
    assert NodeSettings.path().read_bytes() == content


# -- two boxes ---------------------------------------------------------------------------------


def test_a_box_without_accounts_leaves_the_name_to_the_one_that_has_them(door, network, capsys):
    """Also when it is updated first: 0.9.11 advertises who has the accounts."""
    NodeIdentity.ensure()
    network.append({"node": ELSEWHERE, "name": "box-1", "auth": "primary"})
    assert ClusterUpgrade.run() == NO_DOOR
    assert ClusterUpgrade.run(notice=True) == 0
    said = capsys.readouterr().out
    assert "box-1" in said and "works as before" in said
    assert f"ragon-admin node primary {ELSEWHERE}" in said
    assert NodeSettings.primary_unchosen() and NodeSettings.read_value("unpaired") is None


def test_of_two_boxes_the_second_works_as_before_until_it_is_paired(cluster, door, primary, capsys):  # noqa: F811
    second, third = cluster[NODE], cluster[OTHER]
    # The second box may be updated before the primary or after it: it decides alone.
    said = in_node(second, UPGRADE)
    assert said.startswith(f"{NO_DOOR}\n") and "works as before" in said
    assert "ragon-admin node upgrade" in said, "it says what the admin runs"
    assert in_node(second, PRIMARY_ONLY) == "False\n"

    assert ClusterUpgrade.run() == 0
    door.open()
    ClusterUpgrade.run(notice=True)
    said = capsys.readouterr().out
    assert "primary now" in said and f"{second.record['name']}, {third.record['name']}" in said

    # The daily renewal and the look at the nodes leave both alone.
    assert NodeCertificate.run(renew=True, replace_primary=False) == 0
    assert NodeCertificate.renew_all() == []
    assert not certified(second) and not certified(third)
    listed = "\n".join([*NodeCertificate.lines(), *NodePoolCheck.lines()])
    assert listed.count("works as before 0.9.12") == 4
    capsys.readouterr()

    # The admin takes in one of them.
    assert ClusterUpgrade.run(name=second.record["name"]) == 0
    said = capsys.readouterr()
    assert "is a node of this cluster now" in said.out
    assert (
        f"{second.record['name']}: 🔒" in said.err
        and "only this machine and the primary" in said.err
    )
    assert certified(second) and in_node(second, PRIMARY_ONLY) == "True\n"
    assert DoorNodeList.read()["new"] == [NODE]
    assert not OldWayNodes.waits(json.loads(NodePairing.record_path(NODE).read_text()))
    # Once its requests go there the node is no longer listed as new; its certificate is on record.
    DoorNodeList.settled(NODE)
    assert ClusterUpgrade.run() == 0
    assert not OldWayNodes.waits(json.loads(NodePairing.record_path(NODE).read_text()))
    assert in_node(second, UPGRADE) == f"{NO_DOOR}\n", "nothing is left to say there"

    # The pairing started the renewal; the other one still works as before.
    assert ClusterUpgrade.run() == 0
    assert NodeCertificate.run(renew=True, replace_primary=False) == 0
    assert not certified(third) and in_node(third, PRIMARY_ONLY) == "False\n"
    capsys.readouterr()
    ClusterUpgrade.run(notice=True)
    said = capsys.readouterr().out
    assert third.record["name"] in said and second.record["name"] not in said
    assert ClusterUpgrade.run(name=second.record["name"]) == 0
    assert "already" in capsys.readouterr().out


def test_a_new_pairing_does_not_lock_the_nodes_of_the_old_release(cluster):
    """Even when nobody ran the upgrade step: the pairing starts the daily renewal."""
    NodePairing.record_path(NODE).unlink()
    assert NodeCertificate.prepare() == ""
    record = {**cluster[NODE].record, "ssh_port": 22}
    NodePairing.publish(record)
    NodeCertificate.after_pairing(record)
    assert NodeCertificate.renew_all() == []
    assert certified(cluster[NODE]) and not certified(cluster[OTHER])


def test_adding_a_node_of_the_old_release_again_takes_it_in(cluster, monkeypatch, capsys):
    """What a Mac or Windows node of 0.9.11 is told to do: the mark goes with the old record."""
    assert ClusterUpgrade.run() == 0
    assert json.loads(NodePairing.record_path(NODE).read_text())[OLD_WAY] is True
    name = cluster[NODE].record["name"]
    found = {"node": NODE, "name": name, "address": "192.0.2.7"}
    monkeypatch.setattr(NodePairing, "discover", classmethod(lambda cls, *_, **__: found))
    monkeypatch.setattr(NodePairing, "ssh_config", classmethod(lambda cls, _: (None, None)))
    monkeypatch.setattr(NodePairing, "ensure_key", classmethod(lambda cls: "ssh-ed25519 AAAA"))
    monkeypatch.setattr(NodePairing, "authorize_on_node", classmethod(lambda cls, *_: True))
    assert NodePairing.add(name) is True, capsys.readouterr()
    assert not OldWayNodes.waits(json.loads(NodePairing.record_path(NODE).read_text()))
    assert certified(cluster[NODE]) and not certified(cluster[OTHER])


@pytest.mark.usefixtures("door", "network")
@pytest.mark.parametrize(
    ("arguments", "code", "said"),
    [
        ([], NO_DOOR, ""),
        (["--notice"], 0, "This machine follows the primary"),
        (["box-9"], 1, "Only a primary takes nodes"),
    ],
)
def test_the_command_gives_the_installer_its_answer(tmp_path, arguments, code, said, capsys):
    """The installer opens no door on 4, so the exit code itself counts."""
    NodeIdentity.ensure()
    NodeSettings.write_value("primary", ELSEWHERE)
    with pytest.raises(SystemExit) as ended:
        DreamferenceCLIController.run_cli(
            ["--config", str(tmp_path / "d.toml"), "node", "upgrade", *arguments]
        )
    assert ended.value.code == code and said in capsys.readouterr().out


@pytest.mark.parametrize("replace", [False, True])
def test_a_renewal_after_an_upgrade_that_was_cut_off_locks_no_old_node(cluster, replace):
    """The upgrade stopped before it marked them; the daily timer runs all the same."""
    assert NodeCertificate.run(renew=not replace, replace_primary=replace) == 0
    assert not certified(cluster[NODE]) and not certified(cluster[OTHER])
    assert in_node(cluster[NODE], PRIMARY_ONLY) == "False\n"
    assert json.loads(NodePairing.record_path(NODE).read_text())[OLD_WAY] is True


def test_a_pairing_that_was_cut_off_is_still_finished_by_the_renewal(cluster):
    DoorNodeList.welcome(NODE)
    assert NodeCertificate.prepare() == ""
    assert NodeCertificate.renew_all() == []
    assert certified(cluster[NODE]) and not certified(cluster[OTHER])


def test_the_look_asks_a_node_of_the_old_release_only_whom_it_follows(cluster, monkeypatch):
    sought, asked, run = [], [], NodePairing.run

    def noted(cls, record, request, **options):
        asked.append((record["node"], request))
        return run(record, request, **options)

    monkeypatch.setattr(
        NodePoolCheck, "_places", staticmethod(lambda node: sought.append(node) or [])
    )
    monkeypatch.setattr(NodePairing, "run", classmethod(noted))
    ClusterUpgrade.run()
    NodePoolCheck().look()
    assert sorted(asked) == sorted([(NODE, "info"), (OTHER, "info")])
    assert sought == [] and DoorNodeList.rows() == {}


@pytest.mark.parametrize(
    ("reply", "said"),
    [
        (answer(255, err="no route to host"), "does not answer"),
        (answer(out='{"node": "x", "version": "0.9.11"}'), "update it first"),
        (answer(out=json.dumps({"follows": ""})), "ragon-admin node add"),
        (answer(out=json.dumps({"follows": None})), "ragon-admin node primary"),
        (answer(out=json.dumps({"follows": ELSEWHERE})), "it does not follow this primary"),
    ],
)
def test_a_node_that_cannot_take_part_yet_is_left_as_it_is(
    cluster, monkeypatch, capsys, reply, said
):
    ClusterUpgrade.run()
    before = json.loads(NodePairing.record_path(NODE).read_text())
    monkeypatch.setattr(NodePairing, "run", classmethod(lambda cls, *_, **__: reply))
    assert ClusterUpgrade.run(name=cluster[NODE].record["name"]) == 1
    assert said in capsys.readouterr().out
    record = json.loads(NodePairing.record_path(NODE).read_text())
    noted = record.pop(NAMES_NO_PRIMARY, False)  # only what the page offers instead of Pair
    assert noted == (said == "ragon-admin node add")
    assert not certified(cluster[NODE]) and record == before


def nodes_page():
    """The rows of Admin's Nodes page by node id, through the page's own route."""
    done = AdminRunner.run({"action": "fleet.nodes", "inputs": {}}, platform="linux")
    assert done["ok"], done
    return {row["id"]: row for row in done["fields"]["nodes"]}


@pytest.mark.parametrize("found_by", ["look", "pair"])
def test_the_page_offers_to_add_a_node_again_whose_pairing_names_no_primary(
    cluster, monkeypatch, found_by
):
    """A Mac or Windows node that 0.9.11 paired reports an empty id: Pair can only fail (#1355)."""
    ClusterUpgrade.run()
    path = NodePairing.record_path(NODE)
    path.write_text(json.dumps({**json.loads(path.read_text()), "user": "ana", "ssh_port": 2222}))
    asked, follows = NodePairing.run, [""]

    def run(cls, record, request, **options):
        if (record["node"], request) == (NODE, "info"):
            return answer(out=json.dumps({"node": NODE, "follows": follows[0]}))
        return asked(record, request, **options)

    monkeypatch.setattr(NodePairing, "run", classmethod(run))
    name = cluster[NODE].record["name"]
    if found_by == "look":
        NodePoolCheck().look()
    else:
        assert ClusterUpgrade.run(name=name) == 1
    rows = nodes_page()
    assert {rows[node]["state"] for node in (NODE, OTHER)} == {"old-way"}
    assert rows[NODE]["reason"] == "no-primary-id"
    command = f"ragon-admin node add {name} --user ana --ssh-port 2222"
    assert rows[NODE]["addCommand"] == command
    # The other node names this primary, so it can be paired.
    assert (rows[OTHER]["reason"], rows[OTHER]["addCommand"]) == ("", None)

    follows[0] = NodeIdentity.read()  # `ragon-admin node primary` on the node: it can be paired now
    NodePoolCheck().look()
    row = nodes_page()[NODE]
    assert (row["state"], row["reason"], row["addCommand"]) == ("old-way", "", None)


def test_a_certificate_the_node_refuses_leaves_it_as_it_was(cluster, capsys):
    ClusterUpgrade.run()
    cluster[NODE].pin.unlink()
    assert ClusterUpgrade.run(name=cluster[NODE].record["name"]) == 1
    said = capsys.readouterr().out
    assert "works as before" in said and "ragon-admin node add" in said
    assert json.loads(NodePairing.record_path(NODE).read_text())[OLD_WAY] is True
    # It has no key of the primary, so it says itself that it must be added again.
    assert "ragon-admin node add" in in_node(cluster[NODE], UPGRADE)


def test_only_a_primary_takes_nodes_in(network, capsys):
    assert ClusterUpgrade.run(name="box") == 1
    assert "Only a primary" in capsys.readouterr().out


def pair_with_an_unanswered_read(cluster, monkeypatch, capsys, misses):
    """Pairs the node while its first `misses` certificate reads get no answer.

    Returns the pauses, the output visible before each pause, the certificate reads, and a
    function that makes the node answer again. Only the certificate module's clock is replaced.
    """
    from dreamference.node import node_certificate

    NodePairing.record_path(NODE).unlink()
    assert NodeCertificate.prepare() == ""
    record = {**cluster[NODE].record, "ssh_port": 22}
    NodePairing.publish(record)
    real_run = NodePairing.run
    reads: list[str] = []
    silent = [True]

    def run(cls, rec, operation, *args, **kwargs):
        if silent[0] and operation == node_certificate.READ_OPERATION:
            reads.append(operation)
            if len(reads) <= misses:
                return subprocess.CompletedProcess([], 255, "", "no answer")
        return real_run(rec, operation, *args, **kwargs)

    pauses: list[float] = []
    messages: list[str] = []

    def sleep(pause):
        messages.append(capsys.readouterr().out)
        pauses.append(pause)

    monkeypatch.setattr(NodePairing, "run", classmethod(run))
    clock = SimpleNamespace(sleep=sleep, time=time.time)
    monkeypatch.setattr(node_certificate, "time", clock)
    NodeCertificate.after_pairing(record)
    return pauses, messages, reads, lambda: silent.__setitem__(0, False)


def test_a_node_that_misses_the_first_certificate_request_is_asked_again(
    cluster, monkeypatch, capsys
):
    """Bug #4633: a paired node that did not answer once kept answering everybody for a day."""
    pauses, _, reads, _ = pair_with_an_unanswered_read(cluster, monkeypatch, capsys, misses=1)
    assert len(reads) == 2, "asked again once"
    assert len(pauses) == 1 and 0 < pauses[0] <= 300, "within minutes"
    assert certified(cluster[NODE]) and not certified(cluster[OTHER])


def test_a_node_that_stays_silent_is_asked_four_times_and_left_to_the_daily_run(
    cluster, monkeypatch, capsys
):
    """Bug #4633: the retries end, the pairing returns, and the renewal still certifies the node."""
    pauses, messages, reads, answer_again = pair_with_an_unanswered_read(
        cluster, monkeypatch, capsys, misses=99
    )
    assert len(reads) == 4
    assert pauses == [10, 30, 60]
    name = cluster[NODE].record["name"]
    for pause, output in zip(pauses, messages, strict=True):
        assert f"Asking {name} for its cluster certificate again in {pause} s." in output
    assert "is paired but has no cluster certificate" in capsys.readouterr().out
    assert not certified(cluster[NODE])
    answer_again()
    assert NodeCertificate.renew_all() == []
    assert certified(cluster[NODE]) and not certified(cluster[OTHER])
