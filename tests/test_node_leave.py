"""Removing a node from the cluster (FRONTDOOR R44; ragon-tracker #1117).

The real command on a primary with a real authority. Each node is a home folder of its own, in which
the product's node side runs in processes. The gate reads the list that the command writes.
"""

import asyncio
import base64
import json
import os
import re
import shlex
import subprocess
import sys
import threading
import time
from pathlib import Path

import pytest

from dreamference.admin.runner import AdminRunner
from dreamference.advisor.link_authorization import LEFT_OVER, STATE_REL
from dreamference.advisor.link_binding import PEERS_NAME
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.config.file_lock import FileLock
from dreamference.node.cluster_authority import ClusterAuthority
from dreamference.node.cluster_authority_error import ClusterAuthorityError
from dreamference.node.cluster_certificate_timer import ClusterCertificateTimer
from dreamference.node.cluster_tls import ClusterTls
from dreamference.node.door_node_list import DoorNodeList
from dreamference.node.node_admin_runtime import NodeAdminRuntime
from dreamference.node.node_certificate import PURPOSE, NodeCertificate
from dreamference.node.node_certificate_receiver import NodeCertificateReceiver
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_leave import LEAVE_PURPOSE
from dreamference.node.node_monitor_service import NodeMonitorService
from dreamference.node.node_pairing import KEY_COMMENT, NodePairing
from dreamference.node.node_pool_check import NodePoolCheck
from dreamference.node.node_pool_timer import TIMER_UNIT, NodePoolTimer
from dreamference.node.node_remove import NodeRemove
from dreamference.node.removed_nodes import NOT_CONFIRMED, RemovedNodes
from dreamference.vllm_server import model_gate
from tests.test_cluster_certificates import (  # noqa: F401 - three of them are fixtures
    NODE,
    OTHER,
    Port,
    answer,
    authority,
    nodes,
    primary,
    pytestmark,
)
from tests.test_front_door import ANSWER, PRIMARY, Cluster
from tests.test_group_endpoint_forward import Browser, run, soon

NAME, OTHER_NAME = f"box-{NODE[:4]}", f"box-{OTHER[:4]}"
TAG = "a" * 16
HOST_KEY = base64.b64encode(b"\0\0\0\x0bssh-ed25519\0\0\0\x20" + bytes(32)).decode()
CONFIG = ".config/dreamference"
MOVED = ".local/state/dreamference/move-primary/m1/users.db"


def tree(home):
    return {
        str(path.relative_to(home)): path.read_bytes()
        for path in home.rglob("*")
        if path.is_file() and path.suffix not in (".lock", ".pyc")
    }


def write(home, name, text):
    path = home / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)


@pytest.fixture
def paired(nodes, monkeypatch):  # noqa: F811
    """Both nodes are paired, certified and listed, with secrets and files of their owner."""
    model_gate.GATE_DIR.mkdir(parents=True, exist_ok=True)
    pins = []
    for node_id in (NODE, OTHER):
        node = nodes[node_id]
        NodePairing._save({**node.record, "wipe_token": "tok"})
        assert NodeCertificate.ensure(node.record) == ""
        pins.append(f"{NodePairing.host_alias(node_id)} ssh-ed25519 {HOST_KEY}\n")
        DoorNodeList.place(node_id, "127.0.0.1", 9)
        home = node.home
        write(home, f"{CONFIG}/node-advertise.json", json.dumps({"primary": NodeIdentity.read()}))
        write(home, f"{CONFIG}/service-key", "sk-service")
        write(home, f"{CONFIG}/pairing-completion.json", "{}")
        write(home, f"{CONFIG}/wipe-tokens", f"{TAG} digest\n{'b' * 16} digest\n")
        for name in ("ca.pem", "machine-ca.pem"):
            write(home, f".ragon/nodes/{NodeIdentity.read()}/{name}", "ca")
        write(home, MOVED, "accounts")
        keys = [
            f'command="serve-job --key {tag}",restrict ssh-ed25519 K {KEY_COMMENT}\n'
            for tag in (TAG, "b" * 16)
        ]
        write(home, ".ssh/authorized_keys", "ssh-ed25519 OWN me\n" + "".join(keys))
        write(home, ".ragon/sessions/s1.jsonl", "a session")
        write(home, ".ragon/jobs/j1/log", "a job")
        write(home, "project/main.py", "print()")
        write(home, ".cache/huggingface/hub/model.safetensors", "weights")
    NodePairing.known_hosts().write_text("".join(pins))
    NodeCertificate.ensure_primary()
    return nodes


def is_noted(node_id):
    """Whether the primary has a note about the node's certificate."""
    return (ClusterTls.directory() / f"nodes/{node_id}.json").is_file()


def remove(*arguments):
    """Runs the command as a person does; its exit code."""
    with pytest.raises(SystemExit) as ended:
        DreamferenceCLIController.run_cli(["node", "remove", *arguments])
    return ended.value.code


def leaves_nothing_but_the_owners_files(node, before):
    after = tree(node.home)
    primary_id = NodeIdentity.read()
    gone = {
        *(
            f".local/share/dreamference/cluster-tls/{name}"
            for name in ("node.pem", "paired", "trust.pem")
        ),
        *(f"{CONFIG}/{name}" for name in ("service-key", "pairing-completion.json", node.pin.name)),
        *(f".ragon/nodes/{primary_id}/{name}" for name in ("ca.pem", "machine-ca.pem")),
        MOVED,
    }
    kept = ".local/share/dreamference/cluster-tls/generations/"
    assert not any(name.startswith(kept) for name in after), "the node's key is still there"
    assert {name for name in set(before) - set(after) if not name.startswith(kept)} == gone
    changed = {name for name in after if after[name] != before.get(name)}
    changed -= {f"{CONFIG}/node-advertise.json", f"{CONFIG}/wipe-tokens", ".ssh/authorized_keys"}
    assert changed == set()
    keys = after[".ssh/authorized_keys"].decode()
    assert TAG not in keys and "ssh-ed25519 OWN me" in keys and "b" * 16 in keys
    assert after[f"{CONFIG}/wipe-tokens"].decode() == f"{'b' * 16} digest\n"
    code = "from dreamference.node.node_settings import NodeSettings as S\n"
    code += "print(S.primary_unchosen(), S.pinned_primary())"
    said = subprocess.run(
        [sys.executable, "-c", code],
        env=node.environment(),
        capture_output=True,
        text=True,
        check=True,
    )
    assert said.stdout.split() == ["True", "None"], "it is a node that is not paired"


def test_a_removed_node_is_out_at_once_and_keeps_nothing_of_the_cluster(paired, tmp_path, capsys):
    """The acceptance of #1117."""
    folders = tmp_path / "by-machine"
    folders.mkdir()
    (folders / PRIMARY).symlink_to(ClusterTls.directory())
    for node_id in (NODE, OTHER):
        (folders / node_id).symlink_to(paired[node_id].folder)
    ports = {node_id: Port(paired[node_id]) for node_id in (NODE, OTHER)}

    async def scenario():
        async with Cluster(folders, model_gate.GATE_DIR) as made:
            await soon(made.ready(NODE, OTHER, PRIMARY))
            home = await made.where("s1")
            gone, stays = (made.a, made.b) if home == NODE else (made.b, made.a)
            node = paired[gone.node_id]
            before = tree(node.home)
            assert ports[home].call(ClusterTls.primary_client_context())[0] == b"served"
            gone.hold.clear()
            async with Browser() as browser:
                work = made.ask(browser, "s1")
                while not gone.running:
                    await asyncio.sleep(0.01)
                assert await asyncio.to_thread(remove, node.record["name"], "--yes") == 0
                assert (await browser.head())[0] == 200
                assert await browser.body() == ANSWER
                assert (await work).node_id == stays.node_id
            assert home not in made.door._placement._pool
            assert await made.where("s1") == stays.node_id

            assert ports[home].call(ClusterTls.primary_client_context())[0] is None
            assert ports[stays.node_id].call(ClusterTls.primary_client_context())[0] == b"served"
            leaves_nothing_but_the_owners_files(node, before)
            return home, stays.node_id

    ended = []

    async def whole():
        ended.append(await scenario())

    try:
        run(whole())
    finally:
        for port in ports.values():
            port.close()
    [(home, stays)] = ended
    assert [record["node"] for record in NodePairing.paired()] == [stays]
    assert set(DoorNodeList.rows()) == {stays} and DoorNodeList.read()["new"] == []
    assert RemovedNodes.all() == []
    assert NodePairing.host_alias(home) not in NodePairing.known_hosts().read_text()
    assert NodePairing.host_alias(stays) in NodePairing.known_hosts().read_text()
    assert "secrets on it are deleted" in capsys.readouterr().out
    # The other node has the new list already.
    trust = (paired[stays].folder / "trust.pem").read_text()
    assert trust == (ClusterTls.directory() / "trust.pem").read_text()
    assert len(NodeCertificateReceiver.parse_trust(trust)[1]) == 1


def test_the_certificate_is_revoked_and_the_row_gone_before_the_node_is_told(paired, monkeypatch):
    seen = []
    send = NodePairing.run

    def watched(record, request, **kwargs):
        revoked = len(
            NodeCertificateReceiver.parse_trust((ClusterTls.directory() / "trust.pem").read_text())[
                1
            ]
        )
        seen.append((record["node"], request, revoked, NODE in DoorNodeList.rows()))
        return send(record, request, **kwargs)

    monkeypatch.setattr(NodePairing, "run", staticmethod(watched))
    assert remove(NAME, "--yes") == 0
    assert seen == [
        (OTHER, "certificate-read", 1, True),
        (OTHER, "certificate-install", 1, True),
        (NODE, "cluster-leave", 1, False),
    ]


def test_a_node_that_is_off_is_removed_and_told_when_it_is_back(paired, primary, capsys):  # noqa: F811
    paired["offline"].update((NODE, OTHER))
    before = tree(paired[NODE].home)
    port = Port(paired[NODE])
    try:
        assert port.call(ClusterTls.primary_client_context())[0] == b"served"
        assert remove(NAME, "--yes") == 0
        # Its certificate and port are still there: only the revocation can refuse it.
        assert port.call(ClusterTls.primary_client_context())[0] is None
    finally:
        port.close()
    said = capsys.readouterr().out
    assert f"{NOT_CONFIRMED} (no route to host)" in said and f"remove {NODE} --local-only" in said
    assert f"daily run: {OTHER_NAME}" in said, "it did not take the new list"
    assert [record["node"] for record in NodePairing.paired()] == [OTHER]
    assert NODE not in DoorNodeList.rows() and tree(paired[NODE].home) == before
    assert "tok" not in RemovedNodes.path(NODE).read_text(), "nobody asked for a wipe"
    assert NOT_CONFIRMED in "\n".join(NodePoolCheck.lines())

    # The last other node goes too: the timer stays for the one that has not answered yet.
    assert remove(OTHER_NAME, "--local-only") == 0
    NodePoolCheck.follow_nodes()
    unit = NodeMonitorService.unit_dir() / TIMER_UNIT
    assert NodePoolCheck.run() == 0
    assert unit.is_file() and len(RemovedNodes.all()) == 1

    paired["offline"].clear()
    assert NodePoolCheck.run() == 0
    leaves_nothing_but_the_owners_files(paired[NODE], before)
    assert RemovedNodes.all() == [] and not unit.exists()
    assert "No node is paired." in capsys.readouterr().out


def test_a_node_that_is_paired_again_is_not_told_to_leave(paired):
    paired["offline"].add(NODE)
    assert remove(NAME, "--yes") == 0
    [record] = RemovedNodes.all()
    paired["offline"].clear()
    NodePairing._hold_pin(NODE)  # as each pairing begins
    before = tree(paired[NODE].home)
    NodePoolCheck.tell_removed()
    assert tree(paired[NODE].home) == before, "its pairing may be saved in this moment"
    assert len(RemovedNodes.lines()) == 1, "a pairing that is cut off leaves the secrets there"
    NodePairing.publish(paired[NODE].record)
    assert NodeCertificate.ensure(paired[NODE].record) == ""
    assert RemovedNodes.lines() == []
    before = tree(paired[NODE].home)
    # A check that had read the record just before.
    assert RemovedNodes.tell(record) == (True, "")
    assert tree(paired[NODE].home) == before and RemovedNodes.all() == []
    assert is_noted(NODE)
    assert NodePairing.host_alias(NODE) in NodePairing.known_hosts().read_text()


def test_a_removed_node_that_is_gone_for_good_is_given_up(paired, capsys):
    paired["offline"].add(NODE)
    assert remove(NAME, "--yes") == 0
    assert remove(NAME, "--yes") == 0, "asked again, it is tried again"
    assert remove(NAME, "--wipe", "--yes") == 1
    assert "pair it again" in capsys.readouterr().out
    assert remove(NAME, "--local-only") == 0
    assert RemovedNodes.all() == []
    assert NodePairing.host_alias(NODE) not in NodePairing.known_hosts().read_text()
    assert remove(NAME, "--local-only") == 1
    assert "No paired node named" in capsys.readouterr().out


@pytest.mark.parametrize("flags", [(), ("--yes",), ("--local-only",), ("--wipe", "--yes")])
def test_a_name_of_two_removed_nodes_changes_nothing_and_both_are_named(paired, capsys, flags):
    """Hosts may report one name: neither removal is given up or asked again (tracker #2181)."""
    for node_id in (NODE, OTHER):
        NodePairing._save({**NodePairing.stored(node_id), "name": "spark"})
    paired["offline"].update((NODE, OTHER))
    for node_id in (NODE, OTHER):
        assert remove(node_id, "--yes") == 0
    capsys.readouterr()
    kept = {node_id: RemovedNodes.path(node_id).read_bytes() for node_id in (NODE, OTHER)}
    pins = NodePairing.known_hosts().read_bytes()

    assert remove("Spark", *flags) == 1
    said = capsys.readouterr().out
    assert "fits 2 nodes" in said
    for node_id in (NODE, OTHER):
        assert f"`ragon-admin node remove {node_id}`" in said
        assert RemovedNodes.path(node_id).read_bytes() == kept[node_id]
    assert NodePairing.known_hosts().read_bytes() == pins

    # Its id still names one of them alone.
    assert remove(NODE, "--local-only") == 0
    assert [each["node"] for each in RemovedNodes.all()] == [OTHER]


def test_local_only_revokes_the_certificate_too(paired, capsys):
    before = tree(paired[NODE].home)
    assert remove(NAME, "--local-only") == 0
    assert "secrets may still be on it" in capsys.readouterr().out
    trust = (ClusterTls.directory() / "trust.pem").read_text()
    assert len(NodeCertificateReceiver.parse_trust(trust)[1]) == 1
    assert NODE not in DoorNodeList.rows() and RemovedNodes.all() == []
    assert tree(paired[NODE].home) == before


def test_a_certificate_that_cannot_be_revoked_keeps_the_node(paired, monkeypatch, capsys):
    def fails(cls, node_id):
        raise ClusterAuthorityError("the helper is away")

    monkeypatch.setattr(ClusterAuthority, "revoke_node", classmethod(fails))
    before = tree(paired[NODE].home)
    assert remove(NAME, "--yes") == 1
    assert "the helper is away" in capsys.readouterr().out
    assert len(NodePairing.paired()) == 2 and NODE in DoorNodeList.rows()
    assert tree(paired[NODE].home) == before

    # A note that is missing here does not say that it has none: only the authority knows.
    NodeCertificate.forget(NODE)
    assert remove(NAME, "--yes") == 1
    assert "the helper is away" in capsys.readouterr().out
    assert len(NodePairing.paired()) == 2 and RemovedNodes.all() == []


@pytest.mark.parametrize(("unpaired", "left"), [(0, True), (255, False)])
def test_an_older_node_lets_go_of_the_key_and_the_rest_is_named(
    paired, monkeypatch, capsys, unpaired, left
):
    asked = []

    def older(cls, record, request, **_):
        if record["node"] == NODE:
            asked.append(request)
        codes = {"cluster-leave": 2, "unpair": unpaired}
        return answer(codes.get(request, 0), out="{}")

    monkeypatch.setattr(NodePairing, "run", classmethod(older))
    assert remove(NAME, "--yes") == 0
    assert asked == ["cluster-leave", "certificate-install", "unpair"]
    said = capsys.readouterr().out
    assert ("service-key" in said) is left
    # Where the service of an installed Mac node keeps them (`kept_in` of node_link.rs).
    launchd = (Path(__file__).parents[1] / "ragon-rs/supervisor/src/macos_launchd.rs").read_text(
        encoding="utf-8"
    )
    folder = re.search(r'STATE_DIR: &str = "([^"]+)"', launchd)[1]
    assert (f"{folder}/.local/share/dreamference/cluster-tls" in said) is left
    assert (NOT_CONFIRMED in said) is not left
    assert (RemovedNodes.all() == []) is left


def test_a_node_that_refuses_the_key_stays_listed_with_the_way_out(paired, monkeypatch):
    refused = answer(255, err="u@h: Permission denied (publickey).")
    monkeypatch.setattr(NodePairing, "run", classmethod(lambda *_, **__: refused))
    assert remove(NAME, "--yes") == 0
    [line] = RemovedNodes.lines()
    assert "takes no request from this primary" in line and "--local-only" in line


@pytest.mark.parametrize("again", [False, True])
def test_a_lost_answer_to_leave_is_not_said_to_have_left_the_secrets(
    paired, monkeypatch, capsys, again
):
    """#1751: the node had deleted them, and was said to have them still, also on a retry."""
    node, send = paired[NODE], NodePairing.run

    def lost(record, request, **options):
        if record["node"] != NODE:
            return send(record, request, **options)
        if TAG not in (node.home / ".ssh/authorized_keys").read_text():
            return answer(255, err="u@h: Permission denied (publickey).")
        send(record, request, **options)
        return answer(255, err="Connection reset by peer")

    monkeypatch.setattr(NodePairing, "run", staticmethod(lost))
    assert remove(NAME, "--yes") == 0
    if again:
        capsys.readouterr()
        assert remove(NAME, "--yes") == 0
    assert not (node.home / f"{CONFIG}/service-key").exists() and not node.pin.exists()
    for said in (capsys.readouterr().out, RemovedNodes.lines()[0]):
        assert "still on it" not in said and "has left already" not in said
        assert "not confirmed that it deleted the cluster's secrets" in said
        assert ("may have left already" in said) is again and "--local-only" in said


def test_a_node_that_was_paired_again_is_not_said_to_have_deleted_the_secrets(
    paired, monkeypatch, capsys
):
    """#1751: a pairing that ends between the removal and the request took it for a node that left."""
    spread = NodeRemove._spread

    def then_a_pairing(removal):
        notes = spread(removal)
        NodePairing.publish(paired[NODE].record)
        return notes

    monkeypatch.setattr(NodeRemove, "_spread", then_a_pairing)
    before = tree(paired[NODE].home)
    assert remove(NAME, "--yes") == 0
    said = capsys.readouterr().out
    assert "secrets on it are deleted" not in said and "paired again since" in said
    assert tree(paired[NODE].home) == before and NodePairing.is_member(NODE)


@pytest.mark.parametrize(
    ("codes", "why"),
    [
        ({"cluster-leave": 1}, "it did not say why"),
        ({"cluster-leave": 255}, "it did not answer"),
        ({"cluster-leave": -9}, "it did not answer"),
        ({"cluster-leave": 2, "certificate-install": 255}, "did not confirm that its certificate"),
    ],
)
def test_the_reason_says_no_more_than_the_node_did(paired, monkeypatch, codes, why):
    older_node(monkeypatch, codes)
    assert remove(NAME, "--yes") == 0
    [line] = RemovedNodes.lines()
    assert why in line


def test_a_node_that_is_being_paired_is_not_said_to_be_silent(paired, monkeypatch):
    paired["offline"].add(NODE)
    assert remove(NAME, "--yes") == 0
    NodePairing._hold_pin(NODE)
    NodePoolCheck.tell_removed()
    [line] = RemovedNodes.lines()
    assert "a pairing with it has begun, so it was not asked" in line


@pytest.mark.parametrize("timer", [True, False])
def test_the_node_is_said_to_be_asked_again_only_where_the_timer_runs(
    paired, monkeypatch, capsys, timer
):
    """#1751: "It is asked every minute", and then "This machine does not ask by itself"."""
    monkeypatch.setattr(NodePoolTimer, "install", classmethod(lambda _cls: timer))
    paired["offline"].add(NODE)
    assert remove(NAME, "--yes") == 0
    said = capsys.readouterr().out
    assert ("asked every minute" in said) is timer
    assert ("`ragon-admin node check`" in said) is not timer
    [line] = RemovedNodes.lines()
    assert "every minute" not in line and "`ragon-admin node check` asks it again" in line


def test_a_removal_that_ended_before_the_node_was_asked_says_so(paired, monkeypatch):
    with NodePairing.member_lock(NODE):
        RemovedNodes.detach(RemovedNodes.begin(NodePairing.stored(NODE), ask_node=True))
    [line] = RemovedNodes.lines()
    assert "it was not asked yet" in line and "did not answer" not in line
    asked = NodeRemove.question(NAME, wipe=False)
    assert NOT_CONFIRMED in asked and "if they are still on it" in asked


@pytest.mark.parametrize("name", [NAME, NODE])
@pytest.mark.parametrize("flags", [("--yes",), ("--local-only",)])
def test_a_pairing_that_was_not_confirmed_can_be_removed(paired, monkeypatch, name, flags):
    """#1756: the command that the message about such a pairing gives said that there is none."""
    asked, send = [], NodePairing.run
    NodePairing._save({**NodePairing.stored(NODE), "unconfirmed": True})

    def run_there(given, request, **options):
        asked.append(given["node"])
        return send(given, request, **options)

    monkeypatch.setattr(NodePairing, "run", staticmethod(run_there))
    assert NAME in (NodeRemove.question(name, wipe=False) or ""), "a person is asked first"
    assert remove(name, *flags) == 0
    assert NodePairing.stored(NODE) is None and RemovedNodes.all() == []
    assert (NODE in asked) is (flags == ("--yes",))


@pytest.mark.parametrize("name", [NAME, NODE])
def test_a_first_pairing_that_broke_off_is_removed_and_its_key_goes(nodes, capsys, name):  # noqa: F811
    """#1756: the node took the key and nothing else yet: no certificate, row or secret."""
    node = nodes[NODE]
    line = f'command="serve-job --key {TAG}",restrict ssh-ed25519 K {KEY_COMMENT}\n'
    write(node.home, ".ssh/authorized_keys", f"ssh-ed25519 OWN me\n{line}")
    write(node.home, f"{CONFIG}/wipe-tokens", f"{TAG} digest\n")
    NodePairing.publish({**node.record, "wipe_token": "tok", "unconfirmed": True}, confirmed=False)
    NodePairing.known_hosts().write_text(f"{NodePairing.host_alias(NODE)} ssh-ed25519 {HOST_KEY}\n")
    assert NodePairing.paired() == [], "the node never answered"
    assert remove(name, "--yes") == 0, capsys.readouterr().out
    assert (node.home / ".ssh/authorized_keys").read_text() == "ssh-ed25519 OWN me\n"
    assert NodePairing.stored(NODE) is None and RemovedNodes.all() == []
    assert NodePairing.host_alias(NODE) not in NodePairing.known_hosts().read_text()


@pytest.mark.parametrize("gone", [True, False])
def test_another_account_with_the_key_is_asked_and_named_when_it_stays(
    paired, monkeypatch, capsys, gone
):
    """#1756: a primary removed the node, and knew of the key of one account only."""
    send, asked = NodePairing.run, []
    record = NodePairing.stored(NODE)
    NodePairing._save({**record, "other_accounts": {"guest": ""}})

    def run_there(given, request, **options):
        if given["user"] != "guest":
            return send(given, request, **options)
        asked.append(request)
        return answer(out="unpaired\n") if gone else answer(255, err="no route to host")

    monkeypatch.setattr(NodePairing, "run", staticmethod(run_there))
    assert remove(NAME, "--yes") == 0
    said = capsys.readouterr().out
    assert asked == ["unpair"]
    assert ("its account guest may still have this machine's key" in said) is not gone
    assert "the cluster's secrets on it are deleted" in said
    if gone:
        assert RemovedNodes.all() == []
        return
    [line] = RemovedNodes.lines()
    assert "its account guest may still have" in line and NOT_CONFIRMED not in line
    NodePoolCheck.tell_removed()
    assert asked == ["unpair"] * 2 and RemovedNodes.all(), "it stays until the account confirms"
    monkeypatch.setattr(NodePairing, "run", lambda *_, **__: answer(out="unpaired\n"))
    NodePoolCheck.tell_removed()
    assert RemovedNodes.all() == []
    assert NodePairing.host_alias(NODE) not in NodePairing.known_hosts().read_text()


def test_a_removal_asks_the_other_accounts_of_a_node_whose_first_one_is_silent(
    paired, monkeypatch, capsys
):
    """#1756: they were asked only once the first account had confirmed."""
    asked = []
    NodePairing._save({**NodePairing.stored(NODE), "other_accounts": {"guest": "", "x": ""}})

    def run_there(given, request, **_):
        asked.append((given["user"], request))
        gone = given["user"] == "guest"
        return answer(out="unpaired\n") if gone else answer(255, err="no route to host")

    monkeypatch.setattr(NodePairing, "run", staticmethod(run_there))
    assert remove(NAME, "--yes") == 0
    said = capsys.readouterr().out
    assert {("guest", "unpair"), ("x", "unpair")} < set(asked)
    assert NOT_CONFIRMED in said and "its account x may still have this machine's key" in said
    assert "its account guest does not have this machine's key any more" in said
    [entry] = RemovedNodes.all()
    assert entry["other_accounts"].keys() == {"x"} and "node" in entry["open"]
    assert remove(NAME, "--local-only") == 0
    said = capsys.readouterr().out
    assert "its account x may still have" in said and "authorized_keys" in said
    assert RemovedNodes.all() == []


@pytest.mark.parametrize("timer", [True, False])
def test_the_daily_run_is_promised_only_where_its_timer_runs(paired, monkeypatch, capsys, timer):
    """#1751: a node that missed the revocation list "gets it from the daily run", timer or not."""
    monkeypatch.setattr(ClusterCertificateTimer, "install", classmethod(lambda _cls: timer))
    monkeypatch.setattr(NodePoolTimer, "install", classmethod(lambda _cls: not timer))
    paired["offline"].add(OTHER)
    assert remove(NAME, "--yes") == 0
    said = capsys.readouterr().out
    assert ("daily run" in said) is timer
    assert ("`ragon-admin node certificates --renew`" in said) is not timer
    assert OTHER_NAME in said


def test_a_removal_leaves_a_node_that_works_the_old_way_alone(paired, monkeypatch, capsys):
    """#1751: the daily run passes over it, so nothing may be promised of it."""
    NodePairing._save({**NodePairing.stored(OTHER), "old_way": True})
    paired["offline"].add(OTHER)
    assert remove(NAME, "--yes") == 0
    assert OTHER_NAME not in capsys.readouterr().out


def test_primary_keeps_removal_pending_when_a_roleless_node_lost_its_pin(paired):
    node = paired[NODE]
    node.pin.unlink()
    write(node.home, f"{CONFIG}/node-advertise.json", '{"ports_closed": true}')
    before = (node.home / ".ssh/authorized_keys").read_bytes()
    assert remove(NAME, "--yes") == 0
    [line] = RemovedNodes.lines()
    assert "did not leave" in line
    assert (node.home / ".ssh/authorized_keys").read_bytes() == before
    assert NodePairing.host_alias(NODE) in NodePairing.known_hosts().read_text()


def test_a_node_that_cannot_write_its_files_is_not_said_to_have_left(paired, monkeypatch):
    """#1751: its own "Permission denied" was taken for ssh's, so it "has left already"."""
    denied = "This node did not leave its cluster: [Errno 13] Permission denied: 'node.pem'"
    monkeypatch.setattr(NodePairing, "run", lambda *_, **__: answer(1, err=denied))
    assert remove(NAME, "--yes") == 0
    [line] = RemovedNodes.lines()
    assert denied in line and "takes no request from this primary" not in line


@pytest.mark.parametrize(("operation", "word"), [("cluster-leave", "left"), ("unpair", "unpaired")])
def test_a_node_whose_last_word_arrived_has_left(paired, monkeypatch, operation, word):
    """#1751: the connection was cut after it, and the node refuses the key from then on."""

    def cut(_record, request, **_):
        if request == operation:
            return answer(255, f"{word}\n", "Connection reset by peer")
        return answer(2 if request == "cluster-leave" else 0, "{}")

    monkeypatch.setattr(NodePairing, "run", cut)
    assert remove(NAME, "--yes") == 0
    assert not [entry for entry in RemovedNodes.all() if "node" in entry["open"]]


def test_a_node_leaves_only_for_the_primary_it_follows(paired):
    node = paired[NODE]
    before = tree(node.home)
    nothing = NodeCertificateReceiver.digest("", "")

    def ask(token):
        return node.serve("cluster-leave", json.dumps({"token": token}))

    good = NodeCertificate.signed(node.record, LEAVE_PURPOSE, nothing)
    for token in (
        None,
        "",
        good[:-8] + "AAAAAAAA",
        NodeCertificate.signed(node.record, PURPOSE, nothing),  # deletes only the certificate
        NodeCertificate.signed(paired[OTHER].record, LEAVE_PURPOSE, nothing),
    ):
        assert ask(token).returncode == 1
        assert tree(node.home) == before
    assert node.serve("cluster-leave", "no json").returncode == 1

    node.follow(primary_id=OTHER)
    assert "not signed by this node's primary" in ask(good).stderr
    node.follow()
    assert ask(good).returncode == 0


@pytest.mark.parametrize("warning", [False, True], ids=["plain", "ssh-warning"])
def test_a_leave_that_stops_halfway_is_repeated(paired, tmp_path, monkeypatch, warning):
    """Even a long failure reason tells what happened before the next retry."""
    if warning:
        send = NodePairing.run

        def run_with_warning(record, request, **kwargs):
            result = send(record, request, **kwargs)
            if request == "cluster-leave" and result.returncode:
                notice = "Warning: " + "SSH negotiation warning. " * 10
                result.stderr = f"{notice}\n{result.stderr}\n  \n"
            return result

        monkeypatch.setattr(NodePairing, "run", staticmethod(run_with_warning))

    node = paired[NODE]
    long_home = tmp_path / ("long-directory-" * 14) / "node"
    long_home.parent.mkdir()
    node.home.rename(long_home)
    monkeypatch.setattr(node, "home", long_home)
    before = tree(node.home)
    blocked = node.home / f"{CONFIG}/service-key"
    blocked.unlink()
    (blocked / "in-the-way").mkdir(parents=True)
    assert remove(NAME, "--yes") == 0
    [line] = RemovedNodes.lines()
    assert "did not leave its cluster" in line
    (blocked / "in-the-way").rmdir()
    blocked.rmdir()
    NodePoolCheck.tell_removed()
    assert RemovedNodes.all() == []
    leaves_nothing_but_the_owners_files(node, before)


@pytest.mark.parametrize("confirmed", [True, False])
def test_a_wipe_takes_the_node_out_only_when_it_confirms(paired, monkeypatch, confirmed):
    send = NodePairing.run

    def run_there(record, request, **kwargs):
        if request == "wipe":
            return answer(0 if confirmed else 1)
        return send(record, request, **kwargs)

    monkeypatch.setattr(NodePairing, "run", staticmethod(run_there))
    assert remove(NAME, "--wipe", "--yes") == (0 if confirmed else 1)
    trust = (ClusterTls.directory() / "trust.pem").read_text()
    assert len(NodeCertificateReceiver.parse_trust(trust)[1]) == confirmed
    assert (NODE in DoorNodeList.rows()) is not confirmed
    assert NodePairing.record_path(NODE).exists() is not confirmed
    assert RemovedNodes.all() == []


def test_the_command_asks_first_and_names_what_is_lost(paired, monkeypatch, capsys):
    before = tree(paired[NODE].home)
    assert remove(NAME) == 1, "without a terminal it needs --yes"
    said = capsys.readouterr().out
    assert "Lost: its certificate" in said and "models" in said and "add --yes" in said

    monkeypatch.setattr(sys.stdin, "isatty", lambda: True, raising=False)
    answers = iter(["", "n", "y"])
    monkeypatch.setattr("builtins.input", lambda _="": next(answers))
    for _ in range(2):
        assert remove(NAME) == 1
        assert "Nothing was removed." in capsys.readouterr().out
        assert len(NodePairing.paired()) == 2 and tree(paired[NODE].home) == before
    assert remove(NAME) == 0
    assert [record["node"] for record in NodePairing.paired()] == [OTHER]
    assert remove("nobody") == 1, "an unknown name is no question"


def test_admin_removes_without_a_second_question(paired, capsys):
    inputs = {"name": NAME}
    assert re.search(r"node remove --yes box-", AdminRunner.show_command("node.remove", inputs))
    with pytest.raises(SystemExit) as ended:
        AdminRunner._call_command(AdminRunner.build_namespace("node.remove", inputs))
    assert ended.value.code == 0 and "is removed" in capsys.readouterr().out
    assert [record["node"] for record in NodePairing.paired()] == [OTHER]


def pair(node):
    """Pairs a node as `node add` does: it authorises the key, and the primary saves its record."""
    code = "import sys; from dreamference.node.node_serve import NodeServe\n"
    code += "sys.exit(0 if NodeServe.authorize(sys.argv[1]) else 1)"
    key = NodeAdminRuntime.pairing_key("ssh-ed25519 AAAA", node.node_id)
    said = node.ask(key, None, [sys.executable, "-c", code])
    assert said.returncode == 0, said.stdout
    NodePairing.keep_wipe_token(node.record, said.stdout)
    assert NodePairing._confirm_pairing(node.record, "box")
    assert NodeCertificate.ensure(node.record) == ""


def on(monkeypatch, operation, act):
    """Has `act(send)` answer NODE's next request `operation`; `send` carries it out."""
    send, due = NodePairing.run, [act]

    def run_there(record, request, **kwargs):
        def go():
            return send(record, request, **kwargs)

        if record["node"] == NODE and request == operation and due:
            due.pop()
            return act(lambda: (go(), kwargs.get("input_text")))
        return go()

    monkeypatch.setattr(NodePairing, "run", staticmethod(run_there))


def valid_certificates(authority, node_id):  # noqa: F811
    rows = (authority.ca / "index.txt").read_text().splitlines()
    return [row for row in rows if row.startswith("V") and node_id in row]


def refused_as_it_was(node, body, reason):
    before = tree(node.home)
    late = node.serve("cluster-leave", body)
    assert late.returncode == 1 and reason in late.stderr
    assert tree(node.home) == before


def test_a_late_leave_does_not_end_a_newer_pairing(paired, monkeypatch):
    node = paired[NODE]
    pair(node)
    sent = []

    def lost(_send):
        return answer(255, err="connection reset")

    def noted(record, request, input_text=None, **kwargs):
        if request == "cluster-leave":
            sent.append(input_text)
        return plain(record, request, input_text=input_text, **kwargs)

    on(monkeypatch, "cluster-leave", lost)
    plain = NodePairing.run
    monkeypatch.setattr(NodePairing, "run", staticmethod(noted))
    assert remove(NAME, "--yes") == 0
    pair(node)
    refused_as_it_was(node, sent[0], "paired again")
    assert remove(NAME, "--yes") == 0
    assert RemovedNodes.all() == [] and not node.pin.exists()


def test_a_pairing_made_with_an_older_primary_can_be_ended_after_the_daily_run(paired):
    """The node has an id that the record lacks; the leave is refused until both have the same."""
    node = paired[NODE]
    pair(node)
    node.record.pop("pairing", None)
    NodePairing._save(node.record)
    nothing = NodeCertificateReceiver.digest("", "")
    token = NodeCertificate.signed(node.record, LEAVE_PURPOSE, nothing)
    refused_as_it_was(node, json.dumps({"token": token}), "paired again")
    assert NodeCertificate.renew_all() == []
    assert remove(NAME, "--yes") == 0 and RemovedNodes.all() == []


@pytest.mark.parametrize("lacks", ["primary", "node"])
def test_a_pairing_with_an_older_release_can_be_ended_before_the_daily_run(paired, lacks):
    node = paired[NODE]
    pair(node)
    if lacks == "primary":
        node.record.pop("pairing", None)
        NodePairing._save(node.record)
    else:
        role = node.home / f"{CONFIG}/node-advertise.json"
        role.write_text(json.dumps({"primary": NodeIdentity.read()}))
    paired["offline"].add(NODE)
    assert remove(NAME, "--yes") == 0
    paired["offline"].clear()
    NodePoolCheck.tell_removed()
    assert RemovedNodes.lines() == [] and not node.pin.exists()


def test_a_pairing_that_begins_while_the_node_is_asked_is_left_alone(paired, monkeypatch):
    node = paired[NODE]
    pair(node)
    NodePairing._save({**node.record, "pairing": "of-an-older-release"})

    def begins(send):
        NodePairing._hold_pin(NODE)
        return send()[0]

    on(monkeypatch, "certificate-read", begins)
    assert remove(NAME, "--yes") == 0
    assert node.pin.exists() and len(RemovedNodes.all()) == 1


def breaks_ssh_keygen(monkeypatch, tmp_path):
    """No host pin can be removed until the returned function is called."""
    write(tmp_path, "broken/ssh-keygen", "#!/bin/sh\nexit 1\n")
    (tmp_path / "broken/ssh-keygen").chmod(0o755)
    whole = os.environ["PATH"]
    monkeypatch.setenv("PATH", f"{tmp_path / 'broken'}:{whole}")
    return lambda: monkeypatch.setenv("PATH", whole)


@pytest.mark.parametrize("older", [False, True])
def test_a_node_that_confirmed_is_not_asked_again(paired, monkeypatch, tmp_path, older):
    """What fails here after its answer is done here: its key is gone, it takes no request."""
    if older:
        older_node(monkeypatch, {"cluster-leave": 2, "certificate-install": 0, "unpair": 0})
    asked, send = [], NodePairing.run
    monkeypatch.setattr(
        NodePairing,
        "run",
        staticmethod(
            lambda record, *a, **k: (asked.append(record["node"]), send(record, *a, **k))[1]
        ),
    )
    repair = breaks_ssh_keygen(monkeypatch, tmp_path)
    assert remove(NAME, "--yes") == 0
    told = asked.count(NODE)
    NodePoolCheck.tell_removed()
    assert asked.count(NODE) == told and len(RemovedNodes.all()) == 1
    assert NOT_CONFIRMED not in RemovedNodes.lines()[0]
    repair()
    NodePoolCheck.tell_removed()
    assert asked.count(NODE) == told and RemovedNodes.all() == []
    assert NodePairing.host_alias(NODE) not in NodePairing.known_hosts().read_text()


def pairing_began_long_ago(node_id):
    path = RemovedNodes.path(node_id)
    path.write_text(json.dumps({**json.loads(path.read_text()), "pin_in_use": time.time() - 700}))


def test_a_pairing_that_was_cut_off_holds_up_the_leave_for_minutes_only(paired):
    node = paired[NODE]
    paired["offline"].add(NODE)
    assert remove(NAME, "--yes") == 0
    paired["offline"].clear()
    NodePairing._hold_pin(NODE)
    NodePairing._prepare_certificate(node.record)
    NodePoolCheck.tell_removed()
    assert node.pin.exists(), "its pairing may be saved in this moment"
    pairing_began_long_ago(NODE)
    NodePoolCheck.tell_removed()
    assert RemovedNodes.all() == [] and not node.pin.exists()
    assert NodePairing.host_alias(NODE) not in NodePairing.known_hosts().read_text()


def test_a_pairing_that_was_cancelled_leaves_no_old_host_key(paired, monkeypatch, tmp_path):
    """The host key could not be removed, then a pairing began that nobody finished."""
    repair = breaks_ssh_keygen(monkeypatch, tmp_path)
    assert remove(NAME, "--yes") == 0
    repair()
    NodePairing._hold_pin(NODE)
    alias = NodePairing.host_alias(NODE)
    NodePoolCheck.tell_removed()
    assert alias in NodePairing.known_hosts().read_text(), "the pairing may need it now"
    [removal] = RemovedNodes.all()
    assert removal["open"] == ["pin"]
    pairing_began_long_ago(NODE)
    NodePoolCheck.tell_removed()
    assert alias not in NodePairing.known_hosts().read_text() and RemovedNodes.all() == []


def test_giving_up_during_a_pairing_changes_nothing(paired, capsys):
    paired["offline"].add(NODE)
    assert remove(NAME, "--yes") == 0
    NodePairing._hold_pin(NODE)
    capsys.readouterr()
    assert remove(NAME, "--local-only") == 1
    assert "pairing with it has begun" in capsys.readouterr().out
    assert NOT_CONFIRMED in RemovedNodes.lines()[0]
    pairing_began_long_ago(NODE)
    assert remove(NAME, "--local-only") == 0 and RemovedNodes.all() == []
    assert NodePairing.host_alias(NODE) not in NodePairing.known_hosts().read_text()


def test_an_older_node_is_never_said_to_have_deleted_the_secrets(
    paired, monkeypatch, tmp_path, capsys
):
    """What to do by hand is said again by each `node remove` until the host key is gone."""
    older_node(monkeypatch, {"cluster-leave": 2, "certificate-install": 0, "unpair": 0})
    repair = breaks_ssh_keygen(monkeypatch, tmp_path)
    for attempt in range(3):
        if attempt == 2:
            repair()
        assert remove(NAME, "--yes") == 0
        said = capsys.readouterr().out
        assert "service-key" in said and "secrets on it are deleted" not in said
    assert RemovedNodes.all() == []


def test_the_text_for_an_older_node_outlives_a_minute_check_in_between(
    paired, monkeypatch, tmp_path, capsys
):
    """The check ends the entry after `node remove` read it; the text is said all the same."""
    older_node(monkeypatch, {"cluster-leave": 2, "certificate-install": 0, "unpair": 0})
    repair = breaks_ssh_keygen(monkeypatch, tmp_path)
    assert remove(NAME, "--yes") == 0
    capsys.readouterr()
    repair()
    spread = RemovedNodes.spread

    def then_the_minute_check(removals):
        missed = spread(removals)
        monkeypatch.setattr(RemovedNodes, "spread", spread)
        NodePoolCheck.tell_removed()
        assert RemovedNodes.all() == []
        return missed

    monkeypatch.setattr(RemovedNodes, "spread", then_the_minute_check)
    assert remove(NAME, "--yes") == 0
    said = capsys.readouterr().out
    assert "service-key" in said and "secrets on it are deleted" not in said


def pairs_in_vain(node, monkeypatch, how):
    """The node takes the key of a new pairing, then does not answer through it."""
    on(monkeypatch, "info", lambda _send: answer(255, err="connection reset"))
    if how == "login":
        assert NodePairing.pin_host_keys(NODE, [f"ssh-ed25519 {HOST_KEY}"])
        assert not NodePairing._confirm_pairing(node.record, "box")
        return
    shown = {"node": NODE, "name": NAME, "address": "127.0.0.1"}
    monkeypatch.setattr(NodePairing, "discover", lambda _name: shown)
    monkeypatch.setattr(NodePairing, "ssh_config", lambda _name: ("owner", None))
    monkeypatch.setattr(NodePairing, "ensure_key", lambda: "ssh-ed25519 AAAA")
    monkeypatch.setattr(NodePairing, "authorize_on_node", lambda *_: True)
    assert not NodePairing.add(NAME)


@pytest.mark.parametrize("how", ["browse", "login"])
def test_a_removal_outlives_a_new_pairing_that_fails(paired, monkeypatch, how):
    node = paired[NODE]
    paired["offline"].add(NODE)
    assert remove(NAME, "--yes") == 0
    pairs_in_vain(node, monkeypatch, how)
    assert not NodePairing.record_path(NODE).exists()
    assert NOT_CONFIRMED in "".join(RemovedNodes.lines())
    paired["offline"].clear()
    pairing_began_long_ago(NODE)
    NodePoolCheck.tell_removed()
    assert RemovedNodes.all() == [] and not node.pin.exists()


@pytest.mark.parametrize("how", ["browse", "login"])
def test_a_removal_that_was_cut_off_outlives_a_new_pairing_that_fails(paired, monkeypatch, how):
    """Its service key is revoked by the command only, which finds the node by its record."""
    RemovedNodes.begin(paired[NODE].record, ask_node=True)
    paired["offline"].add(NODE)
    pairs_in_vain(paired[NODE], monkeypatch, how)
    assert NodePairing.record_path(NODE).is_file()
    assert "its removal was cut off" in "".join(RemovedNodes.lines())


def leave_request(node):
    pairing = node.record.get("pairing", "")
    digest = NodeCertificateReceiver.digest(pairing, "")
    token = NodeCertificate.signed(node.record, LEAVE_PURPOSE, digest)
    return json.dumps({"token": token, "pairing": pairing})


def test_a_node_that_became_the_primary_keeps_its_new_role(paired):
    """A move of the primary leaves the old pin there until its end."""
    node = paired[NODE]
    role = node.home / f"{CONFIG}/node-advertise.json"
    role.write_text(json.dumps({"auth": "primary"}))
    refused_as_it_was(node, leave_request(node), "does not follow")

    # The role changes while the request waits for the lock.
    role.write_text(json.dumps({"primary": NodeIdentity.read()}))
    ended = []
    asked = threading.Thread(
        target=lambda: ended.append(node.serve("cluster-leave", leave_request(node)))
    )
    with node.pin.with_suffix(".lock").open("a+b") as lock:
        FileLock.lock(lock)
        asked.start()
        time.sleep(4)
        role.write_text(json.dumps({"auth": "primary"}))
        before = tree(node.home)
    asked.join(60)
    assert ended[0].returncode == 1 and tree(node.home) == before


def test_a_leave_goes_on_after_the_role_or_the_pin_is_gone(paired):
    node = paired[NODE]
    pair(node)
    role = node.home / f"{CONFIG}/node-advertise.json"
    role.write_text(json.dumps({"pairing": node.record.get("pairing", "")}))
    assert node.serve("cluster-leave", leave_request(node)).returncode == 0
    assert not node.pin.exists()
    keys = node.home / ".ssh/authorized_keys"
    keys.write_text(f'command="serve-job --key {TAG}",restrict ssh-ed25519 K {KEY_COMMENT}\n')
    assert node.serve("cluster-leave", leave_request(node)).returncode == 0
    assert TAG not in keys.read_text()


@pytest.mark.parametrize("how_far", ["paired", "pinned"])
def test_a_late_answer_takes_nothing_from_a_new_pairing(paired, monkeypatch, how_far):
    node = paired[NODE]

    def again(send):
        said, _ = send()
        if how_far == "paired":
            pair(node)
        else:
            assert NodePairing.pin_host_keys(NODE, [f"ssh-ed25519 {HOST_KEY}"])
        return said

    on(monkeypatch, "cluster-leave", again)
    assert remove(NAME, "--yes") == 0
    assert NodePairing.host_alias(NODE) in NodePairing.known_hosts().read_text()
    left = [each["open"] for each in RemovedNodes.all()]
    assert left == ([] if how_far == "paired" else [["pin"]]), "a pairing may still fail"
    assert is_noted(NODE)
    assert NodePairing.record_path(NODE).is_file() is (how_far == "paired")


def test_a_renewal_during_the_removal_signs_nothing(paired, authority, monkeypatch):  # noqa: F811
    revoke, problems = NodeRemove.revoke_service_key, []

    def renewed_meanwhile(node_id, store):
        problems.append(NodeCertificate.ensure(paired[NODE].record))
        return revoke(node_id, store)

    monkeypatch.setattr(NodeRemove, "revoke_service_key", staticmethod(renewed_meanwhile))
    assert remove(NAME, "--yes") == 0
    assert valid_certificates(authority, NODE) == []
    assert "being removed" in problems[0]


def test_a_renewal_that_began_before_the_removal_signs_nothing(paired, authority, monkeypatch):  # noqa: F811
    def removed_meanwhile(send):
        said, _ = send()
        assert remove(NAME, "--local-only") == 0
        return answer(out=json.dumps({**json.loads(said.stdout), "certificate": ""}))

    on(monkeypatch, "certificate-read", removed_meanwhile)
    assert NodeCertificate.ensure(paired[NODE].record) != ""
    assert valid_certificates(authority, NODE) == []
    assert not is_noted(NODE)


def cut_off(monkeypatch, where, name):
    """Runs the removal, which is killed when it calls `name`."""

    def killed(*_, **__):
        raise KeyboardInterrupt

    with monkeypatch.context() as patched:
        patched.setattr(where, name, killed)
        with pytest.raises(KeyboardInterrupt):
            DreamferenceCLIController.run_cli(["node", "remove", NAME, "--yes"])


@pytest.mark.parametrize("resume", ["remove", "check"])
def test_a_removal_that_was_cut_off_sends_the_list_before_the_node_is_told(
    paired, monkeypatch, resume
):
    cut_off(monkeypatch, NodePoolCheck, "each")
    assert [record["node"] for record in NodePairing.paired()] == [OTHER]
    assert NODE in DoorNodeList.rows()
    seen, send = [], NodePairing.run

    def watched(record, request, **kwargs):
        seen.append((record["node"], request, NODE in DoorNodeList.rows()))
        return send(record, request, **kwargs)

    monkeypatch.setattr(NodePairing, "run", staticmethod(watched))
    if resume == "remove":
        assert remove(NAME, "--yes") == 0
    else:
        NodePoolCheck.tell_removed()
    assert seen == [
        (OTHER, "certificate-read", True),
        (OTHER, "certificate-install", True),
        (NODE, "cluster-leave", False),
    ]
    trust = (paired[OTHER].folder / "trust.pem").read_text()
    assert trust == (ClusterTls.directory() / "trust.pem").read_text()
    assert RemovedNodes.all() == []


def test_a_removal_that_was_cut_off_early_is_shown_and_finished_by_the_command(
    paired,
    authority,  # noqa: F811
    monkeypatch,
):
    cut_off(monkeypatch, NodeRemove, "revoke_service_key")
    assert len(NodePairing.paired()) == 2
    assert NodeCertificate.renew_all() == []
    NodePoolCheck.tell_removed()
    assert valid_certificates(authority, NODE) == []
    [line] = RemovedNodes.lines()
    assert "was cut off" in line and line.endswith(f"node remove {NODE}")
    assert remove(NODE, "--yes") == 0
    assert RemovedNodes.all() == []
    assert [record["node"] for record in NodePairing.paired()] == [OTHER]


def test_the_primarys_key_stays_until_the_rest_is_done(paired):
    """What stops the node after its key is gone could never be finished from the primary."""
    node = paired[NODE]
    before = tree(node.home)
    tokens = node.home / f"{CONFIG}/wipe-tokens"
    whole = tokens.read_bytes()
    tokens.write_bytes(b"\xff" + whole)
    assert remove(NAME, "--yes") == 0
    assert TAG in (node.home / ".ssh/authorized_keys").read_text()
    assert len(RemovedNodes.all()) == 1
    tokens.write_bytes(whole)
    NodePoolCheck.tell_removed()
    assert RemovedNodes.all() == []
    leaves_nothing_but_the_owners_files(node, before)


def older_node(monkeypatch, codes):
    """NODE runs an older release; `codes` is what it answers to each request."""
    asked = []

    def run_there(cls, record, request, **_):
        if record["node"] == NODE:
            asked.append(request)
            return answer(codes[request], out="{}")
        return answer(out="{}")

    monkeypatch.setattr(NodePairing, "run", classmethod(run_there))
    return asked


def test_an_older_node_keeps_the_key_until_its_certificate_is_gone(paired, monkeypatch):
    codes = {"cluster-leave": 2, "certificate-install": 1, "unpair": 0}
    asked = older_node(monkeypatch, codes)
    NodeCertificate.forget(NODE)  # what is known here may be missing
    assert remove(NAME, "--yes") == 0
    assert "unpair" not in asked and "certificate" in RemovedNodes.lines()[0]
    codes["certificate-install"] = 0
    NodePoolCheck.tell_removed()
    assert asked[-1] == "unpair"


@pytest.mark.parametrize("release", ["this one", "without cluster-leave"])
def test_a_removal_names_the_node_that_keeps_parts_of_an_advisor_setup(
    paired, monkeypatch, capsys, release
):
    """#1554: `node remove` on a primary, for a node that has only the peer file of a setup."""
    write(paired[NODE].home, f"{STATE_REL}/{PEERS_NAME}", "ssh-ed25519 K")
    if release != "this one":
        said = answer(0, out="unpaired")
        said.stderr = f"{LEFT_OVER}\n"
        codes = {"cluster-leave": answer(2), "unpair": said}
        monkeypatch.setattr(
            NodePairing, "run", lambda _, request, **__: codes.get(request, answer(0, out="{}"))
        )
    assert remove(NAME, "--yes") == 0
    shown = "".join(capsys.readouterr())
    assert f"run `ragon-admin advisor remove` on {NAME} to delete them." in shown
    assert ("service-key" in shown) == (release != "this one")
    assert RemovedNodes.all() == []


def test_what_is_left_to_do_by_hand_is_shown_until_it_was_read(paired, monkeypatch, capsys):
    codes = {"cluster-leave": 255, "certificate-install": 0, "unpair": 0}
    asked = older_node(monkeypatch, codes)
    assert remove(NAME, "--yes") == 0
    codes["cluster-leave"] = 2  # it is back
    NodePoolCheck.tell_removed()
    told = len(asked)
    capsys.readouterr()
    for _ in range(2):
        NodePoolCheck.tell_removed()
        [line] = NodePoolCheck.lines()[1:]
        assert "service-key" in line and f"remove {NODE} --local-only" in line
    assert len(asked) == told, "its key is gone: it is not asked any more"
    with pytest.raises(SystemExit):
        DreamferenceCLIController.run_cli(["node", "list"])
    assert "service-key" in capsys.readouterr().out
    assert remove(NODE, "--local-only") == 0
    assert RemovedNodes.lines() == []


def test_a_node_that_waits_for_its_removal_is_not_told_without_a_question(paired, capsys):
    paired["offline"].add(NODE)
    assert remove(NAME, "--yes") == 0
    paired["offline"].clear()
    before = tree(paired[NODE].home)
    capsys.readouterr()
    assert remove(NAME) == 1, "without a terminal it needs --yes"
    assert "add --yes" in capsys.readouterr().out
    assert tree(paired[NODE].home) == before and len(RemovedNodes.all()) == 1
    assert remove(NAME, "--yes") == 0 and RemovedNodes.all() == []


def test_giving_up_names_the_removed_node_and_not_one_with_its_name(paired):
    paired["offline"].add(NODE)
    assert remove(NAME, "--yes") == 0
    NodePairing._save({**paired[OTHER].record, "name": NAME})
    [line] = RemovedNodes.lines()
    command = shlex.split(line.rpartition("ragon-admin node remove ")[2])
    assert remove(*command) == 0
    assert RemovedNodes.lines() == []
    assert [record["node"] for record in NodePairing.paired()] == [OTHER]
