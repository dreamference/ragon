"""The cluster's certificate authority, the certificate a pairing leaves, and mutual TLS (R35, R37, R39).

The authority is the real root helper's script and the real `openssl`; the node port is a real
second process. One thing is a stand-in: the tests are not root, so `id` and `install` in front of
the helper's PATH say "root" and leave the owner out. That the key is root's alone is therefore
shown by its modes and by the helper's text here.

With RAGON_CLUSTER_NODE, the path of ragon-rs/remote-node's `cluster_node` example, every test that
has a node runs a second time against the node without Python (macOS, Windows), and a third time
against one whose service runs as an account of its own and keeps the files (an installed Mac node).
"""

import json
import os
import shutil
import socket
import ssl
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from types import SimpleNamespace

import pytest
from cryptography import x509

from dreamference.chat import searxng_sidecar
from dreamference.node import node_certificate
from dreamference.node.cluster_authority import ClusterAuthority, ClusterAuthorityError
from dreamference.node.cluster_certificate_timer import TIMER_UNIT, ClusterCertificateTimer
from dreamference.node.cluster_tls import ClusterTls, ClusterTlsError
from dreamference.node.door_node_list import DoorNodeList
from dreamference.node.node_admin_hop import NodeAdminHop
from dreamference.node.node_admin_runtime import NodeAdminRuntime
from dreamference.node.node_certificate import NodeCertificate
from dreamference.node.node_certificate_receiver import NodeCertificateReceiver
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_monitor_service import NodeMonitorService
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_pool_timer import NodePoolTimer
from dreamference.node.node_serve import REFUSAL
from dreamference.node.node_settings import NodeSettings
from dreamference.vllm_server import model_gate
from dreamference.vllm_server.host_root_helper import CLUSTER_CA_DIR, STATE_DIR, HostRootHelper
from tests.test_node_pairing import Session, answer

pytestmark = pytest.mark.skipif(
    not sys.platform.startswith("linux") or shutil.which("openssl") is None or os.geteuid() == 0,
    reason="a cluster's primary runs on Linux; the helper would really run as root",
)

REPO = Path(__file__).resolve().parents[1]
NODE = "11111111-2222-4333-8444-555555555555"
OTHER = "99999999-2222-4333-8444-555555555555"
REAL_ASK = ClusterAuthority.__dict__["_ask"]
REAL_RUN = NodePairing.run
RUST_NODE = os.environ.get("RAGON_CLUSTER_NODE", "")

NODE_PORT = """
import socket, sys
from dreamference.node.cluster_tls import ClusterTls
context = ClusterTls.node_server_context()
with socket.create_server(("127.0.0.1", 0)) as listener:
    print(listener.getsockname()[1], flush=True)
    while True:
        connection, _ = listener.accept()
        try:
            with context.wrap_socket(connection, server_side=True) as link:
                link.sendall(b"served")
            print("accepted", flush=True)
        except OSError as error:
            print("refused:", error, flush=True)
"""


class Authority:
    """One authority: the rendered helper, run as a stand-in for root, in a folder of its own."""

    def __init__(self, folder: Path, edit=lambda text: text):
        shim = folder / "shim"
        shim.mkdir(parents=True)
        self.state = folder / "state"
        self.ca = self.state / "cluster-ca"
        (shim / "id").write_text("#!/bin/sh\necho 0\n")
        (shim / "install").write_text(
            '#!/bin/sh\nfor a; do shift; case "$skip$a" in\n'
            '-o|-g) skip=x ;; x*) skip= ;; *) set -- "$@" "$a" ;; esac; done\n'
            'exec /usr/bin/install "$@"\n'
        )
        for name in ("id", "install"):
            (shim / name).chmod(0o755)
        text = HostRootHelper.render().replace(STATE_DIR, str(self.state))
        text = text.replace("\nPATH=", f"\nPATH={shim}:", 1)
        self.script = folder / "helper"
        self.script.write_text(edit(text))
        self.helper = ("sh", str(self.script))

    def run(self, *arguments, request=""):
        return subprocess.run(
            [*self.helper, "cluster-ca", *arguments],
            input=request,
            capture_output=True,
            text=True,
            check=False,
            timeout=60,
        )


@pytest.fixture
def authority(tmp_path, monkeypatch):
    made = Authority(tmp_path / "authority")
    monkeypatch.setattr(ClusterAuthority, "helper", made.helper)
    monkeypatch.setattr(ClusterAuthority, "_ask", REAL_ASK)
    return made


@pytest.fixture
def primary(authority, tmp_path, monkeypatch):
    """This process is the primary; its timer's systemctl calls are recorded."""
    NodeIdentity.ensure()
    NodeSettings.set_self_primary()
    monkeypatch.setattr(model_gate, "GATE_DIR", tmp_path / "gate-state")

    def inspect(command, **_kwargs):
        assert command[:3] == ["docker", "inspect", searxng_sidecar.SEARXNG_CONTAINER_NAME]
        return subprocess.CompletedProcess(command, 1, "", "No such container")

    monkeypatch.setattr(searxng_sidecar, "subprocess", SimpleNamespace(run=inspect))
    calls = []

    def systemctl(*arguments):
        calls.append(arguments)
        return subprocess.CompletedProcess(arguments, 0, "", "")

    monkeypatch.setattr(NodeMonitorService, "systemctl", staticmethod(systemctl))
    return calls


def _empty_docker(folder: Path) -> Path:
    """A folder with a `docker` that has no containers."""
    program = folder / "docker"
    if not program.exists():
        folder.mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(dir=folder) as staging:
            executable = Path(staging) / program.name
            executable.write_text(
                '#!/bin/sh\ncase "$1" in ps|images) exit 0 ;; esac\n'
                "echo 'Error: No such object' >&2\nexit 1\n"
            )
            executable.chmod(0o755)
            executable.replace(program)
    return folder


class Node:
    """A node of its own: a home folder, and processes that run in it."""

    def __init__(self, home: Path, node_id: str, program: str = "", service: bool = False):
        """`program`: the node without Python; the Linux node when empty.

        `service`: its service keeps the files, below `kept`, and the paired account asks it.
        """
        self.home, self.node_id, self.program = home, node_id, program
        # Not below `home`: the address of a socket is 100 characters at most.
        self.kept = Path(tempfile.mkdtemp(prefix="ragon-node-")) if service else home
        self.folder = self.kept / ".local/share/dreamference/cluster-tls"
        config = home / ".config/dreamference"
        config.mkdir(parents=True)
        (config / "node-id").write_text(node_id + "\n")
        self.pin = self.kept / ".config/dreamference" / NodeAdminHop.primary_key_path().name
        self.record = {"node": node_id, "name": f"box-{node_id[:4]}", "user": "owner"}
        self.keeper = None
        if service:
            # The program reads the id beside the pin when it opens the ports.
            self.pin.parent.mkdir(parents=True)
            shutil.copy(config / "node-id", self.pin.parent)
            command = [program, str(self.kept), "service", str(home)]
            self.keeper = subprocess.Popen(
                command, stdout=subprocess.PIPE, text=True, env=self.environment()
            )
            assert self.keeper.stdout.readline() == "ready\n"

    def close(self):
        if self.keeper:
            self.keeper.kill()
            self.keeper.wait()
            self.keeper.stdout.close()
            shutil.rmtree(self.kept)
            strays = (
                ".local/share/dreamference/cluster-tls",
                f".config/dreamference/{self.pin.name}",
            )
            assert not any((self.home / name).exists() for name in strays), (
                "not in the account's home"
            )

    def follow(self, primary_id=None):
        key = NodeAdminRuntime.pairing_key("ssh-ed25519 AAAA", self.node_id)
        if self.program:
            assert self.ask("authorize", key).returncode == 0
        key = key.split()[-1]
        found, pem = NodeAdminRuntime.decode_pairing_pin(key, self.node_id)
        pin = NodeAdminRuntime.pin_bytes(primary_id or found, pem)
        assert not self.program or self.pin.read_bytes() == pin
        self.pin.write_bytes(pin)

    def certify(self):
        """Gives it its certificate as a pairing does; whether it is paired stays as it was."""
        path = NodePairing.record_path(self.node_id)
        paired = path.is_file()
        if not paired:
            NodePairing._save(self.record)
        problem = NodeCertificate.ensure(self.record)
        if not paired:
            path.unlink()
        return problem

    def environment(self):
        service = {"RAGON_NODE_SERVICE": str(self.kept)} if self.keeper else {}
        env = {**os.environ, "HOME": str(self.home), "PYTHONPATH": str(REPO), **service}
        # The guard of tests/conftest.py does not reach the node's own process, so its PATH does:
        # an empty docker, unless the test put a stand-in of its own first (tracker #4470).
        own = self.home.parent.resolve()
        found = shutil.which("docker", path=env["PATH"])
        if not found or not Path(found).resolve().is_relative_to(own):
            env["PATH"] = f"{_empty_docker(own / 'empty-docker')}{os.pathsep}{env['PATH']}"
        return env

    def serve(self, operation, input_text=None):
        if self.program:
            return self.ask(operation, input_text)
        code = "import sys; from dreamference.node.node_serve import NodeServe\n"
        code += "sys.exit(NodeServe.serve(sys.argv[1], 'a' * 16))"
        return self.ask(operation, input_text, [sys.executable, "-c", code])

    def ask(self, operation, input_text, command=()):
        return subprocess.run(
            [*(command or (self.program, str(self.home))), operation],
            input=input_text or "",
            env=self.environment(),
            capture_output=True,
            text=True,
            check=False,
            timeout=60,
        )


def pytest_generate_tests(metafunc):
    """This file's tests run against the Rust node too; files that import `nodes` have no params."""
    if RUST_NODE and "nodes" in metafunc.fixturenames:
        kinds = {"linux": ("",), "rust": (RUST_NODE,), "rust-service": (RUST_NODE, True)}
        metafunc.parametrize("nodes", list(kinds.values()), ids=list(kinds), indirect=True)


@pytest.fixture
def nodes(request, primary, tmp_path, monkeypatch, built_example):
    """Two nodes that follow this primary; `NodePairing.run` reaches them as sshd would."""
    program, *more = getattr(request, "param", None) or ("",)
    program = program and built_example(program)
    made = {node_id: Node(tmp_path / node_id, node_id, program, *more) for node_id in (NODE, OTHER)}
    for node in made.values():
        node.follow()
    made["offline"] = set()

    def run(cls, record, request, capture=True, input_text=None, timeout=None, **_):
        if request == "info":
            return answer(out=json.dumps({"node": record["node"]}))
        assert timeout or request == "unpair", "a node that hangs would hold up all the others"
        if record["node"] in made["offline"]:
            return answer(255, err="no route to host")
        return made[record["node"]].serve(request, input_text)

    monkeypatch.setattr(NodePairing, "run", classmethod(run))
    yield made
    for node_id in (NODE, OTHER):
        made[node_id].close()


class Port:
    """The node port, in a process of its own."""

    def __init__(self, node: Node):
        self.name = ClusterTls.node_name(node.node_id)
        python = [sys.executable, "-u", "-c", NODE_PORT]
        self.process = subprocess.Popen(
            [node.program, str(node.kept), "port"] if node.program else python,
            env=node.environment(),
            stdout=subprocess.PIPE,
            text=True,
        )
        self.port = int(self.process.stdout.readline())

    def call(self, context: ssl.SSLContext, name=None):
        """Returns what the caller read (None when refused) and what the port said."""
        read = None
        try:
            with (
                socket.create_connection(("127.0.0.1", self.port), timeout=20) as raw,
                context.wrap_socket(raw, server_hostname=name or self.name) as link,
            ):
                read = link.recv(16)
        except OSError:
            pass
        return read, self.process.stdout.readline().strip()

    def close(self):
        self.process.kill()
        self.process.wait()
        self.process.stdout.close()


@pytest.fixture
def port(nodes):
    assert nodes[NODE].certify() == ""
    NodeCertificate.ensure_primary()
    made = Port(nodes[NODE])
    yield made
    made.close()


def _client(folder: Path, own: Path | None) -> ssl.SSLContext:
    """A caller that trusts the node's authority and shows `own`."""
    context = ssl.create_default_context(cafile=str(folder / "trust.pem"))
    if own is not None:
        context.load_cert_chain(own)
    return context


def test_the_node_port_accepts_only_its_primary(port, nodes, tmp_path):
    folder = ClusterTls.directory()
    assert port.call(ClusterTls.primary_client_context()) == (b"served", "accepted")

    read, said = port.call(_client(folder, None))
    assert read is None and (
        "did not return a certificate" in said or "sent no certificates" in said
    )

    assert nodes[OTHER].certify() == ""
    read, said = port.call(_client(folder, nodes[OTHER].folder / "node.pem"))
    assert read is None and ("purpose" in said or "client authentication" in said)

    # Another authority's certificate with the primary's own profile and name.
    stranger = Authority(tmp_path / "stranger")
    key = NodeCertificateReceiver.new_key()
    request = NodeCertificateReceiver.request_for(key)
    signed = stranger.run("sign-primary", "ragon.local", request=request)
    assert signed.stdout.count("-----BEGIN") == 1
    (tmp_path / "stranger.pem").write_bytes(key + signed.stdout.encode())
    read, said = port.call(_client(folder, tmp_path / "stranger.pem"))
    assert read is None and ("issuer certificate" in said or "UnknownIssuer" in said)

    # The very certificate that was accepted above, once it is revoked; the port is not restarted.
    shutil.copy(folder / "primary.pem", tmp_path / "copied.pem")
    copied = _client(folder, tmp_path / "copied.pem")
    assert port.call(copied) == (b"served", "accepted")
    NodePairing._save(nodes[NODE].record)
    assert NodeCertificate.replace_primary() == []
    read, said = port.call(copied)
    assert read is None and "revoked" in said.lower()
    assert port.call(ClusterTls.primary_client_context()) == (b"served", "accepted")


def _primary_names():
    leaf = x509.load_pem_x509_certificate((ClusterTls.directory() / "primary.pem").read_bytes())
    names = leaf.extensions.get_extension_for_class(x509.SubjectAlternativeName).value
    return names.get_values_for_type(x509.DNSName)


@pytest.mark.usefixtures("primary")
def test_the_primarys_certificate_names_its_own_id():
    """#2095: a machine that joins compares it with the id that the primary says."""
    own = ClusterTls.node_name(NodeIdentity.read())
    path = ClusterTls.directory() / "primary.pem"
    # One from before: only the door's names.
    key = NodeCertificateReceiver.new_key()
    ClusterAuthority.ensure()
    signed = ClusterAuthority.sign_primary(["lab.local"], NodeCertificateReceiver.request_for(key))
    ClusterTls.write(path, key + signed.encode())
    NodeCertificate.ensure_primary()
    assert _primary_names() == ["lab.local", own], "signed again, its door's names kept"
    for names in (None, ["lab.local"]):
        before = path.read_bytes()
        NodeCertificate.ensure_primary(names)
        assert path.read_bytes() == before, "one that has it stays"
    NodeCertificate.ensure_primary(["ragon.local", "box.local"])
    assert _primary_names() == ["ragon.local", "box.local", own]
    # A restored backup brings the id of the machine it was made on.
    NodeIdentity.path().write_text(OTHER + "\n")
    NodeCertificate.ensure_primary()
    assert _primary_names() == ["ragon.local", "box.local", ClusterTls.node_name(OTHER)]


def test_the_primary_refuses_a_revoked_node_and_one_that_answers_for_another(port, nodes):
    context = ClusterTls.primary_client_context()
    assert port.call(context, ClusterTls.node_name(OTHER))[0] is None
    before = ClusterTls.generation()
    ClusterAuthority.revoke_node(NODE)
    assert ClusterTls.generation() != before
    with (
        socket.create_connection(("127.0.0.1", port.port), timeout=20) as raw,
        pytest.raises(ssl.SSLCertVerificationError, match="revoked"),
    ):
        ClusterTls.primary_client_context().wrap_socket(raw, server_hostname=port.name)


def test_the_node_port_speaks_no_older_tls(port):
    context = ClusterTls.primary_client_context()
    context.minimum_version = context.maximum_version = ssl.TLSVersion.TLSv1_2
    read, said = port.call(context)
    assert read is None and said.startswith("refused:")


def test_a_node_whose_certificates_are_gone_serves_nobody(port, nodes):
    (nodes[NODE].folder / "trust.pem").unlink()
    read, said = port.call(ClusterTls.primary_client_context())
    assert read is None and said.startswith("refused:")


def test_no_older_tls_and_no_resumed_session_skips_the_revocation_list(port, nodes):
    server = ClusterTls.node_server_context(nodes[NODE].folder)
    assert server.num_tickets == 0
    for context in (server, ClusterTls.primary_client_context()):
        assert context.minimum_version == ssl.TLSVersion.TLSv1_3


def test_no_certificate_is_an_error_and_never_a_plain_port():
    with pytest.raises(ClusterTlsError, match="missing"):
        ClusterTls.node_server_context()
    with pytest.raises(ClusterTlsError, match="unusable"):
        ClusterTls.primary_client_context()
    assert ClusterTls.status() == [{"role": "link", "state": "missing", "days_left": None}]


@pytest.fixture
def pairing_key(monkeypatch):
    monkeypatch.setattr(
        NodePairing, "ensure_key", classmethod(lambda cls: "ssh-ed25519 AAAAsender ragon-node")
    )


def test_pairing_leaves_the_node_with_a_certificate(nodes, primary, pairing_key, capsys):
    session = Session(answer(out=f"{NODE}\nspark-1\n"))
    assert NodePairing.pair_over_session(session)["node"] == NODE
    assert "has its cluster certificate" in capsys.readouterr().out

    node = nodes[NODE]
    # Only the Linux node can have been a primary, so only it marks that a pairing closed it (#3746).
    mark = [] if node.program else ["paired"]
    # And only it keeps the earlier pairs, in generations (CR-14).
    kept = [] if node.program else ["current", "generation.lock", "generations"]
    names = sorted(path.name for path in node.folder.iterdir())
    assert names == [*kept, "node.pem", *mark, "trust.pem"]
    for path in node.folder.rglob("*"):
        assert stat.S_IMODE(path.stat().st_mode) == (0o700 if path.is_dir() else 0o600)
    assert stat.S_IMODE(node.folder.stat().st_mode) == 0o700
    held = (node.folder / "node.pem").read_text()
    leaf = NodeCertificateReceiver.check(
        held[held.index("-----BEGIN CERTIFICATE") :], (node.folder / "trust.pem").read_text(), NODE
    )
    assert leaf.subject.rfc4514_string() == f"CN={NODE},O=ragon-node"
    [row] = NodeCertificate.nodes()
    assert row["problem"] == "" and row["not_after"] > time.time() + 800 * 86400
    assert ("enable", "--now", TIMER_UNIT) in primary
    # Its self-test is due, and runs in the background.
    assert DoorNodeList.read()["new"] == [NODE]
    assert ("start", "--no-block", "ragon-cluster-nodes.service") in primary
    # The primary can call it at once.
    ClusterTls.primary_client_context()

    # Asked again, nothing is due: the same certificate stays.
    assert node.certify() == ""
    assert (node.folder / "node.pem").read_text() == held


def test_pairing_never_asks_the_machines_docker(
    nodes, primary, pairing_key, tmp_path_factory, monkeypatch, capsys
):
    """The node runs in a process of its own, which the guard does not reach (tracker #4470)."""
    machine = tmp_path_factory.mktemp("machine")
    program = machine / "docker"
    program.write_text(f"#!/bin/sh\necho \"$*\" >> '{machine / 'asked'}'\necho 0.0.0.0\n")
    program.chmod(0o755)
    monkeypatch.setenv("PATH", f"{machine}{os.pathsep}{os.environ['PATH']}")

    NodePairing.pair_over_session(Session(answer(out=f"{NODE}\nspark-1\n")))

    assert "has its cluster certificate" in capsys.readouterr().out
    assert not (machine / "asked").exists()


def test_pairing_with_no_docker_on_path(nodes, primary, pairing_key, tmp_path, monkeypatch, capsys):
    tools = tmp_path / "tools"
    tools.mkdir()
    for name in ("openssl", "sh"):
        executable = shutil.which(name)
        assert executable, name
        (tools / name).symlink_to(executable)
    monkeypatch.setenv("PATH", str(tools))
    assert shutil.which("docker") is None

    NodePairing.pair_over_session(Session(answer(out=f"{NODE}\nspark-1\n")))

    assert "has its cluster certificate" in capsys.readouterr().out


def test_node_keeper_uses_the_test_docker_path(tmp_path, tmp_path_factory, monkeypatch):
    machine = tmp_path_factory.mktemp("machine")
    asked = machine / "asked"
    docker = machine / "docker"
    docker.write_text(f"#!/bin/sh\ntouch '{asked}'\n")
    docker.chmod(0o755)
    monkeypatch.setenv("PATH", f"{machine}{os.pathsep}{os.environ['PATH']}")
    keeper = tmp_path / "keeper"
    keeper.write_text("#!/bin/sh\ndocker ps\nprintf 'ready\\n'\n")
    keeper.chmod(0o755)

    node = Node(tmp_path / "node", NODE, str(keeper), service=True)
    try:
        assert not asked.exists()
    finally:
        node.close()


def test_node_docker_is_executable_before_it_is_published(tmp_path, monkeypatch):
    folder = tmp_path / "empty-docker"
    program = folder / "docker"
    chmod = Path.chmod

    def check_publication(path, mode):
        assert not program.exists()
        chmod(path, mode)

    with monkeypatch.context() as patch:
        patch.setattr(Path, "chmod", check_publication)
        assert _empty_docker(folder) == folder
    assert os.access(program, os.X_OK)


DOCKER = """#!/bin/sh
echo "$*" >> "$HOME/docker.log"
case "$*" in
    *PortBindings*) cat "$HOME/published" ;;
    *NetworkMode*) echo ragon-net ;;
    run*127.0.0.1:8888:*) echo 127.0.0.1 > "$HOME/published" ;;
    run*0.0.0.0:8888:*) echo 0.0.0.0 > "$HOME/published" ;;
esac
"""


def test_the_certificate_closes_the_ports_of_a_node_that_follows_the_primary(
    nodes, primary, pairing_key, tmp_path, monkeypatch, capsys
):
    if nodes[NODE].program:
        pytest.skip("a node without Python has its model port in ragon-tracker #1118's next part")
    shim = tmp_path / "bin"
    shim.mkdir()
    for name, text in (("docker", DOCKER), ("avahi-browse", "#!/bin/sh\n")):
        (shim / name).write_text(text)
        (shim / name).chmod(0o755)
    monkeypatch.setenv("PATH", f"{shim}:{os.environ['PATH']}")
    for node_id, follows in ((NODE, NodeIdentity.read()), (OTHER, None)):
        home = nodes[node_id].home
        settings = {"advertise": True, "auth": None, "primary": follows}
        (home / ".config/dreamference/node-advertise.json").write_text(json.dumps(settings))
        (home / ".local/state/dreamference/model-gate").mkdir(parents=True)
        (home / "published").write_text("0.0.0.0\n")
        NodePairing._save(nodes[node_id].record)
        assert NodeCertificate.ensure(nodes[node_id].record) == ""

    home = nodes[NODE].home
    record = json.loads((home / ".local/state/dreamference/model-gate/node.json").read_text())
    assert record["secondary"] is True
    assert record["follows_name"] == NodeSettings.short_id(NodeIdentity.read())
    assert (home / "published").read_text() == "127.0.0.1\n"
    # A machine that waited for nobody keeps its role, and closes too (ragon-tracker #3746).
    record = json.loads(
        (nodes[OTHER].home / ".local/state/dreamference/model-gate/node.json").read_text()
    )
    assert record["secondary"] is False and record["only_primary"] == NodeIdentity.read()
    assert (nodes[OTHER].home / "published").read_text() == "127.0.0.1\n"

    said = capsys.readouterr().err
    name = nodes[NODE].record["name"]
    assert f"{name}: 🔒 This machine is a node" in said, "the primary's person reads it too"
    assert f"{nodes[OTHER].record['name']}: 🔒 This machine is a node" in said

    # A renewal finds it closed and starts nothing again.
    (home / "docker.log").unlink()
    (nodes[NODE].folder / "node.pem").unlink()
    assert NodeCertificate.ensure(nodes[NODE].record) == ""
    assert "run" not in (home / "docker.log").read_text().split()
    assert capsys.readouterr().err == ""

    # The primary takes the certificate back: the ports open again without a restart there.
    assert NodeCertificate.withdraw(nodes[NODE].record)
    assert f"{name}: 🔓 This machine is not a node" in capsys.readouterr().err
    assert (home / "published").read_text() == "0.0.0.0\n"
    record = json.loads((home / ".local/state/dreamference/model-gate/node.json").read_text())
    assert "follows_name" not in record


def test_a_pairing_that_stops_at_its_success_message_leaves_the_node_marked_as_new(
    nodes, primary, pairing_key, monkeypatch
):
    """Cut off there, the next look still gives the node its first model."""

    def stop(*_, **__):
        raise KeyboardInterrupt

    monkeypatch.setattr(NodePairing, "_certify", stop)
    with pytest.raises(KeyboardInterrupt):
        NodePairing.pair_over_session(Session(answer(out=f"{NODE}\nspark-1\n")))
    assert NodePairing.record_path(NODE).is_file()
    assert DoorNodeList.read()["new"] == [NODE]
    assert (NodeMonitorService.unit_dir() / NodePoolTimer.timer).is_file(), (
        "the next look comes by itself"
    )

    found = {"node": OTHER, "name": "spark-2", "address": "spark-2.local"}
    monkeypatch.setattr(NodePairing, "discover", classmethod(lambda cls, name: found))
    monkeypatch.setattr(NodePairing, "ssh_config", classmethod(lambda cls, _: ("owner", Path())))
    monkeypatch.setattr(NodePairing, "authorize_on_node", classmethod(lambda cls, *_: True))
    with pytest.raises(KeyboardInterrupt):
        NodePairing.add("spark-2")
    assert NodePairing.record_path(OTHER).is_file()
    assert DoorNodeList.read()["new"] == [NODE, OTHER]


@pytest.fixture
def retry_pauses(monkeypatch):
    """The pauses a fresh pairing asked for; recorded, so that no time passes."""
    pauses: list[float] = []
    clock = SimpleNamespace(sleep=pauses.append, time=time.time)
    monkeypatch.setattr(node_certificate, "time", clock)
    return pauses


def test_pairing_without_the_root_helper_still_pairs_and_says_what_is_missing(
    nodes, authority, pairing_key, retry_pauses, capsys
):
    authority.script.write_text("echo 'sudo: a password is required' >&2; exit 1\n")
    session = Session(answer(out=f"{NODE}\nspark-1\n"))
    assert NodePairing.pair_over_session(session) is not None
    assert retry_pauses == [10, 30, 60]
    out = capsys.readouterr().out
    assert "no cluster certificate" in out
    assert "sudo ragon-admin host root-helper install" in out
    assert not (nodes[NODE].folder / "node.pem").exists()
    [row] = NodeCertificate.nodes()
    assert row["not_after"] is None and "root helper" in row["problem"]


def test_a_node_that_cannot_write_its_certificates_is_repaired_by_renew(
    nodes, primary, pairing_key, retry_pauses, capsys
):
    folder = nodes[NODE].folder
    folder.parent.mkdir(parents=True, exist_ok=True)
    folder.write_text("in the way")
    session = Session(answer(out=f"{NODE}\nspark-1\n"))
    assert NodePairing.pair_over_session(session) is not None
    assert retry_pauses == [10, 30, 60]
    assert "no cluster certificate" in capsys.readouterr().out
    folder.unlink()
    assert NodeCertificate.run(renew=True, replace_primary=False) == 0
    assert (folder / "node.pem").is_file()


def test_a_sender_that_is_no_primary_pairs_as_before(pairing_key, monkeypatch, capsys):
    monkeypatch.setattr(
        NodePairing,
        "run",
        classmethod(lambda cls, record, request, **_: answer(out=json.dumps({"node": NODE}))),
    )
    session = Session(answer(out=f"{NODE}\nspark-1\n"))
    assert NodePairing.pair_over_session(session) is not None
    assert "certificate" not in capsys.readouterr().out
    assert not ClusterTls.directory().exists()


def test_the_authoritys_key_is_roots_alone_and_never_leaves_the_helper(authority):
    asked = authority.run("init")
    assert asked.returncode == 0, asked.stderr
    assert stat.S_IMODE(authority.ca.stat().st_mode) == 0o700
    assert stat.S_IMODE(authority.state.stat().st_mode) == 0o700
    key = authority.ca / "ca.key"
    assert stat.S_IMODE(key.stat().st_mode) == 0o600
    assert "PRIVATE" not in asked.stdout and "PRIVATE" in key.read_text()
    text = HostRootHelper.render()
    assert f"install -d -m 0700 -o root -g root {CLUSTER_CA_DIR}" in text
    assert "umask 077" in text
    # A second run keeps the authority.
    before = key.read_bytes()
    assert authority.run("init").stdout == asked.stdout and key.read_bytes() == before


def test_a_request_decides_nothing_but_the_key(authority, tmp_path):
    key, config = tmp_path / "key", tmp_path / "request.cnf"
    # The request asks for the primary's name, purpose and address.
    config.write_text(
        "[req]\ndistinguished_name = name\nreq_extensions = wanted\n[name]\n[wanted]\n"
        "extendedKeyUsage = clientAuth\nsubjectAltName = DNS:ragon.local\n",
        encoding="utf-8",
    )
    curve = "openssl ecparam -name prime256v1 -param_enc named_curve -genkey -noout"
    subprocess.run([*curve.split(), "-out", str(key)], check=True, capture_output=True)
    command = ["openssl", "req", "-new", "-sha256", "-key", str(key), "-config", str(config)]
    subject = ["-subj", "/O=ragon-primary/CN=ragon-primary"]
    asked = subprocess.run([*command, *subject], capture_output=True, text=True, check=True).stdout
    assert len(x509.load_pem_x509_csr(asked.encode("ascii")).extensions) == 2
    signed = authority.run("sign-node", NODE, request=asked)
    assert signed.returncode == 0, signed.stderr
    trust = authority.run("trust").stdout
    leaf = NodeCertificateReceiver.check(signed.stdout, trust, NODE)
    assert leaf.subject.rfc4514_string() == f"CN={NODE},O=ragon-node"


@pytest.mark.parametrize(
    "arguments",
    [
        [],
        ["key"],
        ["init", "extra"],
        ["sign-node"],
        ["sign-node", "a/../b"],
        ["sign-node", "-a"],
        ["sign-node", "a" * 64],
        ["sign-node", "a,DNS:ragon.local"],
        ["sign-primary"],
        ["sign-primary", "ragon.local,IP:10.0.0.1"],
        ["sign-primary", "ragon.local\nother"],
        ["sign-primary", "*.local"],
        ["sign-primary", f"{NODE}.node.ragon.internal"],
        ["sign-primary", f"{NODE}.node.ragon.internal", "ragon.local"],
        ["sign-primary", "ragon.local", *[f"{NODE}.node.ragon.internal"] * 2],
        ["sign-primary", "ragon.local", f"a.{NODE}.node.ragon.internal"],
        ["sign-primary", "ragon.local", ".node.ragon.internal"],
        ["sign-primary", "ragon.local", f"{'a' * 64}.node.ragon.internal"],
        ["revoke-node"],
        ["revoke-primary", NODE],
    ],
)
def test_the_helper_refuses_other_words_before_it_touches_the_authority(authority, arguments):
    asked = authority.run(*arguments)
    assert asked.returncode == 2 and "usage:" in asked.stderr
    assert not authority.state.exists()


def test_a_weak_or_malformed_request_is_refused(authority):
    rsa = subprocess.run(
        [
            "openssl",
            "req",
            "-new",
            "-newkey",
            "rsa:1024",
            "-nodes",
            "-keyout",
            "/dev/null",
            "-subj",
            "/CN=x",
        ],
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    for request in ("", "nonsense", rsa):
        asked = authority.run("sign-node", NODE, request=request)
        assert asked.returncode == 1 and "refused:" in asked.stderr and not asked.stdout


def test_a_half_restored_authority_is_not_replaced_in_silence(authority):
    authority.run("init")
    for name in ("ca.key", "index.txt"):
        kept = (authority.ca / name).read_bytes()
        (authority.ca / name).unlink()
        with pytest.raises(ClusterAuthorityError, match="from the backup"):
            ClusterAuthority.ensure()
        (authority.ca / name).write_bytes(kept)
    assert ClusterAuthority.ensure()


def test_the_authority_outlives_what_it_signed(tmp_path, port, nodes, authority):
    """Its own certificate is issued again with the same key, so nothing it signed stops."""
    old = (authority.ca / "ca.pem").read_bytes()
    text = authority.script.read_text()
    assert "-enddate '1000 days'" in text
    authority.script.write_text(text.replace("-enddate '1000 days'", "-enddate '40 years'"))
    ClusterAuthority.ensure()
    assert (authority.ca / "ca.pem").read_bytes() != old
    assert port.call(ClusterTls.primary_client_context()) == (b"served", "accepted")
    assert nodes[NODE].certify() == ""
    assert (nodes[NODE].folder / "trust.pem").read_bytes() == (
        ClusterTls.directory() / "trust.pem"
    ).read_bytes()
    assert port.call(ClusterTls.primary_client_context()) == (b"served", "accepted")


def test_the_daily_run_sends_the_reissued_authority_to_a_member(nodes, authority):
    node = nodes[NODE]
    DoorNodeList.welcome(NODE)
    NodePairing._save(node.record)
    assert NodeCertificate.run(renew=True, replace_primary=False) == 0
    trust = node.folder / "trust.pem"
    previous = trust.read_bytes()
    leaf = (node.folder / "node.pem").read_bytes()
    text = authority.script.read_text()
    assert "-enddate '1000 days'" in text
    authority.script.write_text(text.replace("-enddate '1000 days'", "-enddate '40 years'"))
    assert NodeCertificate.run(renew=True, replace_primary=False) == 0
    assert trust.read_bytes() != previous
    assert trust.read_bytes() == (ClusterTls.directory() / "trust.pem").read_bytes()
    assert (node.folder / "node.pem").read_bytes() == leaf


def test_a_node_whose_clock_is_behind_accepts_the_authority_and_a_new_revocation_list(
    port, nodes, authority, tmp_path
):
    """All the authority issues starts a day ago, so an hour's difference refuses nobody."""
    ClusterAuthority.revoke_node("another-node")
    trust, leaf = tmp_path / "trust.pem", nodes[NODE].folder / "node.pem"
    trust.write_bytes(
        (authority.ca / "ca.pem").read_bytes() + (authority.ca / "crl.pem").read_bytes()
    )
    for behind, good in ((3600, True), (20 * 3600, True), (2 * 86400, False)):
        checked = subprocess.run(
            [
                *("openssl", "verify", "-x509_strict", "-crl_check"),
                *("-attime", str(int(time.time()) - behind), "-CAfile", str(trust), str(leaf)),
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        assert (checked.returncode == 0) is good, checked.stdout + checked.stderr
    assert "Ragon cluster" not in (authority.ca / "index.txt").read_text()


def _short(authority, days):
    text = authority.script.read_text()
    assert "'825 days'" in text
    authority.script.write_text(text.replace("'825 days'", f"'{days} days'"))


def test_a_certificate_that_is_due_is_renewed_over_the_pairing(nodes, authority):
    node = nodes[NODE]
    DoorNodeList.welcome(NODE)  # as every pairing does before it saves the record
    NodePairing._save(node.record)
    whole = authority.script.read_text()
    _short(authority, 40)
    assert NodeCertificate.renew_all() == []
    held = (node.folder / "node.pem").read_bytes()
    own = (ClusterTls.directory() / "primary.pem").read_bytes()
    assert {row["state"] for row in ClusterTls.status()} == {"renew", "ok"}
    authority.script.write_text(whole)
    assert NodeCertificate.renew_all() == []
    assert (node.folder / "node.pem").read_bytes() != held
    assert (ClusterTls.directory() / "primary.pem").read_bytes() != own
    assert {row["state"] for row in ClusterTls.status()} == {"ok"}


@pytest.mark.parametrize(("days", "alert"), [(40, False), (20, True)])
def test_a_renewal_that_keeps_failing_becomes_an_alert(nodes, authority, capsys, days, alert):
    DoorNodeList.welcome(NODE)  # as every pairing does before it saves the record
    NodePairing._save(nodes[NODE].record)
    whole = authority.script.read_text()
    _short(authority, days)
    NodeCertificate.renew_all()
    authority.script.write_text(whole)
    nodes["offline"].add(NODE)
    assert NodeCertificate.run(renew=True, replace_primary=False) == int(alert)
    shown = capsys.readouterr()
    assert f"node {NODE}: {days - 1} days left (it did not answer" in shown.out
    assert ("❌ box-1111" in shown.err) is alert


def test_an_ended_certificate_is_named_as_such_and_can_still_be_replaced(nodes):
    NodeCertificate.ensure_primary()
    later = time.time() + 900 * 86400
    states = {row["role"]: row["state"] for row in ClusterTls.status(now=later)}
    assert states == {"primary": "expired", "authority": "ok"}


def test_the_timer_renews_daily_and_a_failed_run_alerts(primary):
    assert ClusterCertificateTimer.install()
    units = {path.name: path.read_text() for path in NodeMonitorService.unit_dir().iterdir()}
    assert set(units) == set(ClusterCertificateTimer.units())
    service = units["ragon-cluster-certificates.service"]
    assert "node certificates --renew" in service
    assert "OnFailure=ragon-cluster-certificates-alert.service" in service
    assert "TimeoutStartSec=1h" in service
    primary.clear()
    assert ClusterCertificateTimer.install()
    assert primary == [("is-enabled", TIMER_UNIT), ("is-active", TIMER_UNIT)]


def _inactive_timer(monkeypatch, *, starts):
    """An enabled timer that is not running; returns what was asked of systemd."""
    calls = []

    def systemctl(*arguments):
        calls.append(arguments)
        failed = arguments[0] == "is-active" or (arguments[0] == "enable" and not starts)
        return subprocess.CompletedProcess(arguments, int(failed), "", "")

    monkeypatch.setattr(NodeMonitorService, "systemctl", staticmethod(systemctl))
    return calls


def test_an_enabled_timer_that_is_not_running_is_started(primary, monkeypatch):
    assert ClusterCertificateTimer.install()
    calls = _inactive_timer(monkeypatch, starts=True)
    assert ClusterCertificateTimer.install()
    assert ("enable", "--now", TIMER_UNIT) in calls


def test_pairing_says_when_the_daily_renewal_does_not_run(nodes, pairing_key, monkeypatch, capsys):
    assert ClusterCertificateTimer.install()
    _inactive_timer(monkeypatch, starts=False)
    session = Session(answer(out=f"{NODE}\nspark-1\n"))
    assert NodePairing.pair_over_session(session) is not None
    assert "daily renewal of the certificates is not running" in capsys.readouterr().err


def test_a_primary_that_became_a_node_stops_its_renewal_and_alerts_nobody(
    primary, monkeypatch, capsys
):
    assert ClusterCertificateTimer.install()
    monkeypatch.setattr(NodeCertificate, "is_primary", staticmethod(lambda: False))
    primary.clear()
    # Its role cannot be read: that is an error, and the renewal stays.
    assert NodeCertificate.run(renew=True, replace_primary=False) == 1 and primary == []
    monkeypatch.setattr(NodeSettings, "pinned_primary", lambda: OTHER)
    assert NodeCertificate.run(renew=True, replace_primary=False) == 0
    assert primary == [("disable", "--now", TIMER_UNIT), ("daemon-reload",)]
    assert not any(NodeMonitorService.unit_dir().iterdir())
    assert "no longer a primary" in capsys.readouterr().out
    assert NodeCertificate.run(renew=True, replace_primary=False) == 1


def test_only_a_primary_issues(capsys):
    assert NodeCertificate.run(renew=True, replace_primary=False) == 1
    assert "only a primary" in capsys.readouterr().err


def _package(node_id, certificate, trust, **changed):
    signer = NodeAdminRuntime.signer()
    claims = {
        "iss": signer.issuer,
        "purpose": "ragon-cluster-certificate-v1",
        "primary": NodeIdentity.read(),
        "node": node_id,
        "digest": NodeCertificateReceiver.digest(certificate, trust),
        "exp": int(time.time()) + 60,
        **changed,
    }
    return json.dumps({"token": signer.sign(claims), "certificate": certificate, "trust": trust})


def test_a_node_installs_only_what_its_own_primary_signed(nodes):
    node = nodes[NODE]
    trust = ClusterAuthority.ensure()
    request = json.loads(node.serve("certificate-read").stdout)["request"]
    good = ClusterAuthority.sign_node(NODE, request)
    foreign = ClusterAuthority.sign_node(OTHER, request)
    other_key = NodeCertificateReceiver.request_for(NodeCertificateReceiver.new_key())
    # The right claims under a signature that was made for others.
    forged, signed = (json.loads(_package(NODE, good, trust, **more)) for more in ({}, {"x": 1}))
    forged["token"] = ".".join(
        [*forged["token"].split(".")[:2], signed["token"].rpartition(".")[2]]
    )
    refused = [
        (json.dumps(forged), "not signed by"),
        (_package(NODE, ClusterAuthority.sign_node(NODE, other_key), trust), "another key"),
        (_package(NODE, good, trust, purpose="admin"), "not signed by"),
        (_package(OTHER, good, trust), "not signed by"),
        (_package(NODE, good, trust, digest="0"), "not signed by"),
        (_package(NODE, good, trust, primary=OTHER), "not signed by"),
        (_package(NODE, good, trust, exp=1), "expired"),
        (_package(NODE, foreign, trust), "another node"),
        (_package(NODE, "", trust), "not installed"),
        ("[]", "malformed"),
        ("{", "not installed"),
    ]
    for package, reason in refused:
        result = node.serve("certificate-install", package)
        assert result.returncode == 1 and reason in result.stderr, result.stderr
        assert not (node.folder / "node.pem").exists() and not (node.folder / "trust.pem").exists()
    pin = node.pin.read_bytes()
    node.pin.unlink()
    result = node.serve("certificate-install", _package(NODE, good, trust))
    assert result.returncode == 1 and "follows no primary: add the node again" in result.stderr
    assert f"`ragon-admin node add {NODE}`" in result.stderr  # tracker #1559
    node.pin.write_bytes(pin)
    result = node.serve("certificate-install", _package(NODE, good, trust))
    assert result.returncode == 0, result.stderr


def test_an_older_revocation_list_is_not_taken_back(nodes):
    node = nodes[NODE]
    old = ClusterAuthority.ensure()
    ClusterAuthority.revoke_primary()
    assert node.certify() == ""
    result = node.serve("certificate-install", _package(NODE, "", old))
    assert result.returncode == 1 and "older than" in result.stderr


def test_a_node_that_hangs_counts_as_offline_and_the_next_one_is_served(nodes, monkeypatch):
    for node_id in (NODE, OTHER):
        DoorNodeList.welcome(node_id)
        NodePairing._save(nodes[node_id].record)
    nodes["offline"].add(NODE)
    # Nothing was revoked, so a node that never answered needs nobody.
    assert NodeCertificate.renew_all() == []
    rows = {row["node"]: row["problem"] for row in NodeCertificate.nodes()}
    assert rows[NODE] and rows[OTHER] == ""
    monkeypatch.setattr(NodePairing, "ssh_command", classmethod(lambda *_, **__: ["sleep", "30"]))
    begun = time.monotonic()
    result = REAL_RUN(nodes[NODE].record, "certificate-read", timeout=0.2)
    assert result.returncode == 255 and "timed out" in result.stderr
    assert time.monotonic() - begun < 20


def test_a_node_that_missed_a_revocation_is_named_until_it_has_it(nodes, capsys):
    DoorNodeList.welcome(NODE)  # as every pairing does before it saves the record
    NodePairing._save(nodes[NODE].record)
    assert NodeCertificate.renew_all() == []
    nodes["offline"].add(NODE)
    for replace in (True, False):
        assert NodeCertificate.run(renew=not replace, replace_primary=replace) == 1
        assert "box-1111: it has not got the latest revocations" in capsys.readouterr().err
    nodes["offline"].clear()
    assert NodeCertificate.run(renew=True, replace_primary=False) == 0


def test_a_node_whose_delivery_was_never_recorded_is_named(nodes, monkeypatch, capsys):
    DoorNodeList.welcome(NODE)
    NodePairing._save(nodes[NODE].record)
    send = NodeCertificate._send

    def cut_off(record, certificate, trust):
        send(record, certificate, trust)
        raise KeyboardInterrupt

    with monkeypatch.context() as patch:
        patch.setattr(NodeCertificate, "_send", staticmethod(cut_off))
        with pytest.raises(KeyboardInterrupt):
            NodeCertificate.ensure(nodes[NODE].record)
    assert (nodes[NODE].folder / "trust.pem").is_file()
    nodes["offline"].add(NODE)
    for replace in (True, False):
        assert NodeCertificate.run(renew=not replace, replace_primary=replace) == 1
        assert "box-1111: it has not got the latest revocations" in capsys.readouterr().err


def test_a_revocation_that_was_cut_off_is_finished_by_the_next_run(nodes, authority):
    assert nodes[OTHER].certify() == ""
    leaf = x509.load_pem_x509_certificate((nodes[OTHER].folder / "node.pem").read_bytes())
    whole = authority.script.read_text()
    assert whole.count("    ca_crl\n    rm -f revoke.due") == 1
    authority.script.write_text(
        whole.replace("    ca_crl\n    rm -f revoke.due", "    die 'cut off'")
    )
    with pytest.raises(ClusterAuthorityError, match="cut off"):
        ClusterAuthority.revoke_node(OTHER)
    authority.script.write_text(whole)
    assert NodeCertificate.renew_all() == []
    trust = (ClusterTls.directory() / "trust.pem").read_text()
    revoked = NodeCertificateReceiver.parse_trust(trust)[1]
    assert revoked.get_revoked_certificate_by_serial_number(leaf.serial_number) is not None
    assert not (authority.ca / "revoke.due").exists()


def test_a_detached_node_deletes_its_certificate_and_may_be_added_again(nodes):
    node = nodes[NODE]
    assert node.certify() == ""
    trust = (node.folder / "trust.pem").read_bytes()
    assert NodeCertificate.withdraw(node.record)
    # The empty file that is locked stays: another process may wait for it.
    assert {path.name for path in node.folder.iterdir()} - {"generation.lock"} == {"trust.pem"}
    assert (node.folder / "trust.pem").read_bytes() == trust
    assert node.certify() == ""
    assert (node.folder / "node.pem").exists()


@pytest.mark.parametrize(
    ("stderr", "withdrawn"),
    [
        pytest.param(REFUSAL + "\n", True, id="refusal"),
        pytest.param("Could not write certificate files.\n", False, id="unrelated-error"),
        pytest.param("", False, id="no-stderr"),
    ],
)
def test_certificate_withdraw_distinguishes_powershell_refusal_from_failure(
    primary, monkeypatch, stderr, withdrawn
):
    requests = []

    def ssh(cls, record, request, *, input_text, **kwargs):
        requests.append(request)
        payload = json.loads(input_text)
        assert payload["certificate"] == payload["trust"] == ""
        return answer(1, err=stderr)

    monkeypatch.setattr(NodeCertificate, "signed", lambda *_: "fixture-token")
    monkeypatch.setattr(NodePairing, "run", classmethod(ssh))
    result = NodeCertificate.withdraw({"node": NODE, "name": "fixture-node"})

    assert requests == ["certificate-install"]
    assert result is withdrawn, "an older node that refuses the operation has no certificate"


def test_a_pairing_the_node_asked_for_answers_its_request(nodes, monkeypatch):
    request = json.loads(nodes[NODE].serve("certificate-read").stdout)["request"]
    NodePairing._save(nodes[NODE].record)
    signed = NodeCertificate.answer_request(NODE, request)
    ClusterTls.primary_client_context()
    # The answer may be lost: no end is claimed before the node shows its certificate.
    [row] = NodeCertificate.nodes()
    assert row["not_after"] is None and "confirms" in row["problem"]
    assert row["list_number"] is None
    NodeCertificateReceiver.check(signed["certificate"], signed["trust"], NODE)
    nodes["offline"].add(NODE)
    NodeCertificate.renew_all()
    assert not NodeCertificate.withdraw(nodes[NODE].record), "it may hold the one that was sent"
    nodes["offline"].clear()
    assert NodeCertificate.renew_all() == []
    [row] = NodeCertificate.nodes()
    assert row["not_after"] and row["problem"] == ""
    assert NodeCertificate.answer_request(NODE, None) == {}
    assert NodeCertificate.answer_request(NODE, "nonsense") == {}
    monkeypatch.setattr(NodeCertificate, "is_primary", staticmethod(lambda: False))
    assert NodeCertificate.answer_request(NODE, request) == {}
