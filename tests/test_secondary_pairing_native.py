"""`ragon node request` on a node without Python (macOS, Windows), against the real primary (#369).

The primary is the shipped accounts service behind the shipped TLS gate. The node is the Rust
command, `ragon-rs/remote-node`'s `pairing_request` example; RAGON_PAIRING_NODE names it. Stand-ins:
the primary's SSH probe of the node, which here only checks that the node let its key in first, and
the node's authorized keys, which the example writes down as steps (the launcher's own tests in
ragon-rs/src/node_pairing.rs cover the file).
"""

import json
import os
import shlex
import subprocess
import sys
import threading
import time
from contextlib import ExitStack, closing
from http import HTTPStatus

import pytest
from cryptography import x509
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives.serialization import (
    Encoding,
    NoEncryption,
    PrivateFormat,
    PublicFormat,
)

from dreamference.accounts.accounts_service import AccountsService
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.node.cluster_authority import ClusterAuthority
from dreamference.node.cluster_certificate_timer import ClusterCertificateTimer
from dreamference.node.cluster_tls import PRIMARY_FILE, ClusterTls
from dreamference.node.join_transport import PAIRING_APPROVE_PATH, PAIRING_REQUESTS_PATH
from dreamference.node.node_certificate import NodeCertificate
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_pool_timer import NodePoolTimer
from dreamference.node.node_settings import NodeSettings
from dreamference.node.pairing_requests import PENDING_TTL_S, PairingRequests
from dreamference.node.secondary_pairing import KEY_GONE
from dreamference.vllm_server.model_gate_tls import CA_CERT, SERVER_CERT, SERVER_KEY, ModelGateTls
from tests import test_install_mac_node as mac
from tests.test_cluster_certificates import authority  # noqa: F401 - the real certificate authority
from tests.test_e2e_node_request import LOOPBACK, PASSWORD, SWITCH, _gate

# The installer's fixtures, registered here under their own names.
release_keys = mac.release_keys
release_server = mac.release_server
remote_login = mac.remote_login
mac_sudo = mac.mac_sudo

NATIVE = os.environ.get("RAGON_PAIRING_NODE", "")
NODE = "11111111-2222-4333-8444-555555555555"
OTHER = "99999999-2222-4333-8444-555555555555"
CERTIFICATE = ".local/share/dreamference/cluster-tls/node.pem"
MEMBER = "This machine is now a member."

pytestmark = pytest.mark.skipif(
    not NATIVE or not sys.platform.startswith("linux") or os.geteuid() == 0,
    reason="RAGON_PAIRING_NODE names the Rust command; a primary runs on Linux, not as root",
)


def _openssh(private):
    return private.public_key().public_bytes(Encoding.OpenSSH, PublicFormat.OpenSSH).decode()


class Pair:
    """The primary in this process and the home of the node that asks it."""

    def __init__(self, folder, stack, monkeypatch, program):
        self.program = program
        self.home = folder / "node"
        self.host_key = _openssh(Ed25519PrivateKey.generate())
        private = Ed25519PrivateKey.generate()
        (self.home / ".ssh").mkdir(parents=True)
        key = self.home / ".ssh/ragon-node_ed25519"
        key.write_bytes(private.private_bytes(Encoding.PEM, PrivateFormat.OpenSSH, NoEncryption()))
        key.chmod(0o600)
        key.with_suffix(".pub").write_text(_openssh(private) + "\n")

        settings = ConfigPathResolver.user_path()
        settings.parent.mkdir(parents=True, exist_ok=True)
        settings.write_text(SWITCH)
        self.id = NodeIdentity.ensure()
        NodeSettings.set_self_primary()
        # The admin key the primary hands to the node; ensure_key would run ssh-keygen.
        monkeypatch.setattr(
            NodePairing, "ensure_key", lambda: _openssh(Ed25519PrivateKey.generate())
        )
        store = AccountsStore(AccountsStore.default_path(), primary_name="box")
        stack.enter_context(closing(store.db))
        store.create_user("fixture-admin", PASSWORD)
        store.set_role("fixture-admin", "admin")
        self.service = AccountsService.build(store)
        self.clock = [time.time()]
        self.service.pairing = PairingRequests(store, now=lambda: self.clock[0])
        self.accounts = accounts = AccountsService.server(self.service, port=0)
        threading.Thread(target=accounts.serve_forever, daemon=True).start()
        stack.callback(accounts.server_close)
        stack.callback(accounts.shutdown)
        state = folder / "gate"
        state.mkdir()
        tls = ModelGateTls.ensure(folder / "tls", ["box"])
        assert ModelGateTls.stage(tls, state)
        info = {"node_id": self.id, "name": "box", "primary_id": self.id}
        (state / "node.json").write_text(json.dumps(info))
        self.accounts_port = accounts.server_address[1]
        self.port = stack.enter_context(_gate(state, self.accounts_port))
        login = {
            "grant_type": "password",
            "client_id": "fixture",
            "username": "fixture-admin",
            "password": PASSWORD,
        }
        self.token = ""
        self.token = self.ask("POST", "/oauth/token", login)["access_token"]
        self.probed = []
        monkeypatch.setattr(NodePairing, "verify_approved_peer", self.probe)
        self.reachable = True

    def ask(self, method, path, fields=None):
        headers = {"content-type": "application/json", "authorization": f"Bearer {self.token}"}
        body = json.dumps(fields or {}).encode()
        # The server answers the node on its own thread; a request of this thread takes the same turn.
        with self.accounts.account_request(callback=False):
            status, _, answer = self.service.handle(method, path, headers, body)
        assert status == HTTPStatus.OK, answer
        return answer

    def probe(self, record, host_key):
        self.probed.append((record["node"], record["user"], host_key))
        assert self.steps()[-1].startswith("stage "), "the node lets the key in before the probe"
        return self.reachable

    def steps(self):
        path = self.home / "steps"
        return path.read_text().splitlines() if path.exists() else []

    def waiting(self):
        return self.ask("GET", PAIRING_REQUESTS_PATH)["requests"]

    def approve(self):
        (request,) = self.waiting()
        self.ask("POST", PAIRING_APPROVE_PATH, {"id": request["id"]})
        return request["code"]

    def command(self, *, node=None):
        advert = f"box|{LOOPBACK}|{self.port}|{node or self.id}"
        return subprocess.Popen(
            [self.program, str(self.home), NODE, self.host_key, advert],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        )

    def requested(self):
        """The command once the primary holds its request."""
        command = self.command()
        command.stdin.write("1\n")
        command.stdin.flush()
        deadline = time.monotonic() + 30
        while not self.waiting() or not self.record().exists():
            assert command.poll() is None, command.stdout.read()
            assert time.monotonic() < deadline, "no request arrived"
            time.sleep(0.05)
        return command

    def record(self):
        return self.home / ".config/dreamference/pairing-request.json"

    def follows(self):
        """The primary in the node's pin: its first line names it, the Admin key follows."""
        path = self.home / ".config/dreamference/primary-jwt.pub.pem"
        if not path.exists():
            return None
        line, _, key = path.read_text().partition("\n")
        assert key.startswith("-----BEGIN PUBLIC KEY-----")
        return line.removeprefix("Primary-Node: ")


@pytest.fixture
def pair(tmp_path, monkeypatch, authority, built_example):  # noqa: F811 - the imported fixture
    assert ClusterAuthority.helper == authority.helper
    monkeypatch.setattr(ClusterCertificateTimer, "install", classmethod(lambda cls: True))
    monkeypatch.setattr(NodePoolTimer, "look_now", classmethod(lambda cls: True))
    with ExitStack() as stack:
        yield Pair(tmp_path, stack, monkeypatch, built_example(NATIVE))


def _end(command, answer=None):
    text, _ = command.communicate(answer, timeout=60)
    return command.returncode, text


def test_an_approved_request_makes_the_node_a_member(pair):
    command = pair.requested()
    assert pair.follows() is None and pair.steps() == []
    shown = pair.approve()
    code, text = _end(command)
    assert code == 0 and MEMBER in text, text
    assert shown in text, "the admin and the node compare one code"
    # Let in for the probe first; the full login comes with the membership.
    (staged, promoted) = pair.steps()
    assert staged.split()[0] == "stage" and promoted == staged.replace("stage", "promote", 1)
    assert pair.probed == [(NODE, "fixture", pair.host_key)]
    assert [record["node"] for record in NodePairing.paired()] == [NODE]
    assert pair.follows() == pair.id
    assert not pair.record().exists()
    own = x509.load_pem_x509_certificate((pair.home / CERTIFICATE).read_bytes())
    names = own.extensions.get_extension_for_class(x509.SubjectAlternativeName).value
    assert any(NODE in name for name in names.get_values_for_type(x509.DNSName))


def _gate_as_the_door(pair, tmp_path):
    """A gate that shows what the primary's door shows: the certificate the root helper signed."""
    NodeCertificate.ensure_primary(["ragon.local"])
    own = (ClusterTls.directory() / PRIMARY_FILE).read_bytes()
    for name, data in (
        (CA_CERT, ClusterTls.authority_pem().encode()),
        (SERVER_KEY, own),
        (SERVER_CERT, own),
    ):
        (tmp_path / "tls" / name).write_bytes(data)
    assert ModelGateTls.stage(tmp_path / "tls", tmp_path / "gate")
    return _gate(tmp_path / "gate", pair.accounts_port)


def test_the_doors_certificate_counts_only_while_it_names_the_primarys_id(pair, tmp_path):
    """#2095, with the names as the root helper writes them."""
    with _gate_as_the_door(pair, tmp_path) as pair.port:
        command = pair.requested()
        assert pair.approve() in _end(command)[1]
    assert pair.follows() == pair.id
    # The certificate of a former primary, under the same authority.
    (pair.home / ".config/dreamference/primary-jwt.pub.pem").unlink()
    NodeIdentity.path().write_text(OTHER + "\n")
    with _gate_as_the_door(pair, tmp_path) as pair.port:
        code, text = _end(pair.command(), "1\n")
    assert code == 1 and f"does not name node {pair.id}" in text, text
    assert pair.waiting() == []


def test_ctrl_c_withdraws_the_request(pair):
    command = pair.requested()
    (pair.home / "stop").touch()
    code, text = _end(command)
    assert code == 130 and "cancelled" in text.lower(), text
    assert pair.waiting() == [] and pair.steps() == []
    assert not pair.record().exists() and pair.follows() is None


def test_a_node_the_primary_cannot_reach_joins_with_the_next_run(pair):
    pair.reachable = False
    command = pair.requested()
    pair.approve()
    code, text = _end(command)
    assert code == 1 and MEMBER not in text, text
    assert pair.follows() is None and NodePairing.paired() == []
    assert not [step for step in pair.steps() if step.startswith("promote")]
    assert pair.record().stat().st_mode & 0o077 == 0
    # No question is asked again: the admin has decided.
    pair.reachable = True
    code, text = _end(pair.command(), "")
    assert code == 0 and MEMBER in text, text
    assert pair.follows() == pair.id and not pair.record().exists()


def test_a_used_request_whose_key_is_gone_is_closed_and_the_next_run_pairs(pair):
    """#1559: each retry got the same answer, and advice about file permissions."""
    gone = pair.home / "key-gone"
    gone.touch()
    command = pair.requested()
    pair.approve()
    code, text = _end(command)
    assert code == 1 and KEY_GONE.format(command="ragon node request --switched-on") in text, text
    assert [record["node"] for record in NodePairing.paired()] == [NODE]
    assert pair.follows() is None and not pair.record().exists()
    gone.unlink()
    command = pair.requested()
    pair.approve()
    code, text = _end(command)
    assert code == 0 and MEMBER in text, text
    assert pair.follows() == pair.id and not pair.record().exists()


def _service_key(pair):
    """The service key this node holds, once its primary's store knows it as this node's."""
    path = pair.home / ".config/dreamference/service-key"
    assert path.stat().st_mode & 0o077 == 0
    key = path.read_text().strip()
    holder = pair.service.store.verify_key(key)
    assert holder is not None and holder["username"] == AccountsStore.service_name(NODE)
    return key


def test_a_node_whose_account_was_reserved_gets_its_service_key(pair):
    """#6457: and one that follows its primary already, without a key, gets it the same way."""
    store = pair.service.store
    store.ensure_service_account(NODE)
    command = pair.requested()
    pair.approve()
    code, text = _end(command)
    assert code == 0 and "without a service key" not in text, text
    first = _service_key(pair)
    # As paired by an earlier release, which brought none; the admin removes that pairing first.
    with store.db:
        store.db.execute("DELETE FROM keys WHERE key_name = 'node'")
    (pair.home / ".config/dreamference/service-key").unlink()
    NodePairing.record_path(NODE).unlink()
    assert pair.follows() == pair.id
    command = pair.requested()
    pair.approve()
    code, text = _end(command)
    assert code == 0 and MEMBER in text, text
    assert _service_key(pair) != first and pair.follows() == pair.id


def test_a_service_key_that_could_not_be_written_comes_with_the_next_run(pair):
    """#6457: the primary gives it once."""
    place = pair.home / ".config/dreamference/service-key"
    (place / "x").mkdir(parents=True)
    command = pair.requested()
    pair.approve()
    code, text = _end(command)
    assert code == 1 and "service key could not be stored here" in text and MEMBER not in text, text
    (place / "x").rmdir()
    place.rmdir()
    code, text = _end(pair.command(), "")
    assert code == 0 and MEMBER in text, text
    _service_key(pair)
    assert not pair.record().exists()


def test_a_service_key_from_a_lost_completion_reply_is_recovered(pair, monkeypatch):
    pair.service.store.ensure_service_account(NODE)
    command = pair.requested()
    complete = pair.service.pairing.complete
    lost = []

    def lose_first_answer(fields):
        status, answer = complete(fields)
        if not lost and status == HTTPStatus.OK:
            assert "service_key" in answer
            lost.append(True)
            return HTTPStatus.SERVICE_UNAVAILABLE, {}
        return status, answer

    monkeypatch.setattr(pair.service.pairing, "complete", lose_first_answer)
    pair.approve()
    code, text = _end(command)
    assert code == 1 and lost and pair.record().exists(), text
    assert not (pair.home / ".config/dreamference/service-key").exists()
    code, text = _end(pair.command(), "")
    assert code == 0 and MEMBER in text, text
    _service_key(pair)
    assert not pair.record().exists()


def test_an_expired_request_changes_nothing(pair):
    command = pair.requested()
    pair.clock[0] += PENDING_TTL_S + 1
    code, text = _end(command)
    assert code == 1 and "expired" in text, text
    assert pair.follows() is None and pair.steps() == [] and not pair.record().exists()


def test_a_primary_that_is_another_node_gets_no_request(pair):
    code, text = _end(pair.command(node=OTHER), "1\n")
    assert code == 1 and "Could not verify the primary" in text, text
    assert pair.waiting() == [] and not pair.record().exists()


@pytest.fixture
def quiet_mac(tmp_path, release_server, remote_login, built_example):
    """Installs a Mac node; `ragon node request --join` is the Rust decision, with this Mac's id."""
    node_id = tmp_path / "mac/state-root/.config/dreamference/node-id"
    marker = tmp_path / ".config/dreamference/joins-cluster"

    def install(answers, *options, primaries=()):
        command = [built_example(NATIVE), "--join", str(tmp_path)]
        launcher = f"""#!/bin/bash
[ "$1 $2" = "node request" ] || exit 0
echo "$*" >> "$HOME/launcher-calls"
exec {shlex.join(command)} "$(cat {shlex.quote(str(node_id))} 2>/dev/null)" "" {shlex.join(primaries)}
"""
        result = mac.installed(
            tmp_path,
            release_server,
            "--no-model",
            *options,
            release=mac.mac_release(launcher=launcher.encode()),
            kind="" if marker.exists() else "2\n",
            # No Remote Login, which a first machine does not need.
            terminal_input="n\n" + answers,
        )
        assert result.returncode == 0, result.stdout + result.stderr
        return result.stdout

    return install, marker, node_id


@pytest.mark.parametrize("resumed", [False, True])
def test_a_mac_kept_off_the_network_can_be_the_first_machine(tmp_path, quiet_mac, resumed):
    """Tracker #1455: --no-advertise writes no node id, and an empty network needs none."""
    install, marker, node_id = quiet_mac
    if resumed:
        text = install("n\n", "--no-advertise")
        assert mac.WORDS["none_found"] in text and marker.exists()
        assert "Run this installer again without --no-advertise" in text
        assert "run `ragon node request" not in text, "a command that would refuse"
    text = install("\n", "--no-advertise")
    assert mac.WORDS["none_found"] in text and mac.WORDS["offer_first"] in text
    assert ("Going on with" in text) == resumed
    assert "👉 not paired yet" not in text and "🎉 Done." in text
    assert mac.saved(tmp_path, "install-kind") == "first\n" and not marker.exists()
    assert not node_id.exists(), "it is offered on the network"
    assert mac.pairing_calls(tmp_path) == [mac.REQUEST] * (1 + resumed)


def test_a_mac_kept_off_the_network_is_told_how_to_join_a_primary(tmp_path, quiet_mac):
    install, marker, node_id = quiet_mac
    primaries = [f"box|{LOOPBACK}|9|{OTHER}"]
    text = install("", "--no-advertise", primaries=primaries)
    assert "This machine has no node id" in text and mac.WORDS["offer_first"] not in text
    assert "Run this installer again without --no-advertise" in text
    assert marker.exists() and not node_id.exists()
    # What it says works: the next run gets past the id, to the SSH server this Mac still lacks.
    text = install("", primaries=primaries)
    assert "Going on with" in text and "This machine has no node id" not in text
    assert "No SSH server." in text
    assert marker.exists() and node_id.exists()
