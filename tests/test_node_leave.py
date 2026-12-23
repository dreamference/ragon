"""Removing a node from the cluster (FRONTDOOR R44; ragon-tracker #1117).

The real command on a primary with a real authority. Each node is a home folder of its own, in which
the product's node side runs in processes. The gate reads the list that the command writes.
"""

import asyncio
import base64
import json
import re
import subprocess
import sys

import pytest

from dreamference.admin.runner import AdminRunner
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.node.cluster_authority import ClusterAuthority
from dreamference.node.cluster_authority_error import ClusterAuthorityError
from dreamference.node.cluster_tls import ClusterTls
from dreamference.node.door_node_list import DoorNodeList
from dreamference.node.node_certificate import PURPOSE, NodeCertificate
from dreamference.node.node_certificate_receiver import NodeCertificateReceiver
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_leave import LEAVE_PURPOSE
from dreamference.node.node_monitor_service import NodeMonitorService
from dreamference.node.node_pairing import KEY_COMMENT, NodePairing
from dreamference.node.node_pool_check import NodePoolCheck
from dreamference.node.node_pool_timer import TIMER_UNIT
from dreamference.node.removed_nodes import RemovedNodes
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
        assert NodeCertificate.ensure(node.record) == ""
        NodePairing._save({**node.record, "wipe_token": "tok"})
        pins.append(f"{NodePairing.host_alias(node_id)} ssh-ed25519 {HOST_KEY}\n")
        DoorNodeList.place(node_id, "127.0.0.1", 9)
        home = node.home
        write(home, f"{CONFIG}/node-advertise.json", json.dumps({"primary": NodeIdentity.read()}))
        write(home, f"{CONFIG}/service-key", "sk-service")
        write(home, f"{CONFIG}/pairing-completion.json", "{}")
        write(home, f"{CONFIG}/wipe-tokens", f"{TAG} digest\n{'b' * 16} digest\n")
        write(home, f".ragon/nodes/{NodeIdentity.read()}/ca.pem", "ca")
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


def remove(*arguments):
    """Runs the command as a person does; its exit code."""
    with pytest.raises(SystemExit) as ended:
        DreamferenceCLIController.run_cli(["node", "remove", *arguments])
    return ended.value.code


def leaves_nothing_but_the_owners_files(node, before):
    after = tree(node.home)
    primary_id = NodeIdentity.read()
    gone = {
        *(f".local/share/dreamference/cluster-tls/{name}" for name in ("node.pem", "trust.pem")),
        *(f"{CONFIG}/{name}" for name in ("service-key", "pairing-completion.json", node.pin.name)),
        f".ragon/nodes/{primary_id}/ca.pem",
        MOVED,
    }
    assert set(before) - set(after) == gone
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
    assert "still on it (no route to host)" in said and f"remove {NAME} --local-only" in said
    assert f"daily run: {OTHER_NAME}" in said, "it did not take the new list"
    assert [record["node"] for record in NodePairing.paired()] == [OTHER]
    assert NODE not in DoorNodeList.rows() and tree(paired[NODE].home) == before
    assert "tok" not in RemovedNodes.path(NODE).read_text(), "nobody asked for a wipe"
    assert "secrets are still on it" in "\n".join(NodePoolCheck.lines())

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
    NodePoolCheck.expect(NODE)
    before = tree(paired[NODE].home)
    NodePoolCheck.tell_removed()
    assert tree(paired[NODE].home) == before, "its pairing may be saved in this moment"
    assert len(RemovedNodes.lines()) == 1, "a pairing that is cut off leaves the secrets there"
    assert NodeCertificate.ensure(paired[NODE].record) == ""
    NodePairing._save(paired[NODE].record)
    assert RemovedNodes.lines() == []
    before = tree(paired[NODE].home)
    # A check that had read the record just before.
    assert RemovedNodes.tell(record) == (True, "")
    assert tree(paired[NODE].home) == before and RemovedNodes.all() == []
    assert NodeCertificate.may_hold(NODE)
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

    # One that never had a certificate can be removed without an authority.
    NodeCertificate.forget(NODE)
    assert remove(NAME, "--yes") == 0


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
    assert ("secrets are still on it" in said) is not left
    assert (RemovedNodes.all() == []) is left


def test_a_node_that_refuses_the_key_stays_listed_with_the_way_out(paired, monkeypatch):
    refused = answer(255, err="u@h: Permission denied (publickey).")
    monkeypatch.setattr(NodePairing, "run", classmethod(lambda *_, **__: refused))
    assert remove(NAME, "--yes") == 0
    [line] = RemovedNodes.lines()
    assert "takes no request from this primary" in line and "--local-only" in line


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


def test_a_leave_that_stops_halfway_is_repeated(paired):
    """What cannot be deleted keeps the primary's key there, so the next minute tries again."""
    node = paired[NODE]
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
