"""The overlay for real: join by code, ping the overlay name, revoke, ping fails.

The other remote-access tests stand NetBird in. This one runs the pinned `netbird-server` and two
NetBird clients, in throwaway containers on an internal Docker network of their own, and drives the
node's own code against them: the CA and certificate, the server's `docker run`, the owner's token,
the enrolment listener, the client's join script, the node's join script and `remote revoke`.
Nothing is published, `HOME` is a temporary folder, and every name and key is made for the run.

It needs Docker, `/dev/net/tun` and `openssl`, so it runs only when `RAGON_OVERLAY_LIVE=1`:

    RAGON_OVERLAY_LIVE=1 pytest tests/test_remote_overlay_live.py
"""

import base64
import hmac
import json
import os
import secrets
import socket
import subprocess
import threading
import time
import urllib.error
import urllib.request
import uuid
from pathlib import Path

import pytest

import dreamference.remote.remote_control_plane as control_module
from dreamference.remote import (
    RemoteAccess,
    RemoteCertificateAuthority,
    RemoteEnrolment,
)
from dreamference.remote.remote_join_script import RemoteJoinScript
from dreamference.remote.remote_node_peer import RemoteNodePeer
from dreamference.remote.remote_settings import (
    ENROL_PATH,
    NETBIRD_VERSION,
    OVERLAY_DOMAIN,
    RemoteSettings,
)

pytestmark = [
    pytest.mark.overlay_containers,
    pytest.mark.skipif(
        os.environ.get("RAGON_OVERLAY_LIVE") != "1",
        reason="needs Docker and /dev/net/tun: set RAGON_OVERLAY_LIVE=1",
    ),
]

RUN = f"ragon-overlay-test-{uuid.uuid4().hex[:8]}"
PEER_IMAGE = f"ragon-test/overlay-peer:{NETBIRD_VERSION}"
# A /24 of its own, so a node's real control plane on the same host is left alone.
SUBNET = "172.31.231.0/24"
SERVER_ADDRESS = "172.31.231.10"
DNS_NAME = "box.ragon.test"
NODE_PEER = "ragon-test-node"
CLIENT_PEER = "test-laptop"
# A machine with NetBird's client, curl and an SSH server, so the join script installs nothing.
DOCKERFILE = f"""
FROM netbirdio/netbird:{NETBIRD_VERSION} AS netbird
FROM ubuntu:24.04
RUN apt-get update -qq && apt-get install -y -qq --no-install-recommends \
    ca-certificates curl iproute2 iptables iputils-ping openssh-server >/dev/null
COPY --from=netbird /usr/local/bin/netbird /usr/local/bin/netbird
"""


def _docker(*args: str, stdin: str | None = None, timeout: int = 600) -> str:
    """Runs one docker command and returns its output; a failure fails the test with the reason."""
    result = subprocess.run(
        ["docker", *args],
        input=stdin,
        capture_output=True,
        text=True,
        timeout=timeout,
        check=False,
    )
    assert result.returncode == 0, f"docker {args[0]}: {(result.stdout + result.stderr)[-2000:]}"
    return result.stdout


def _pings(container: str, target: str) -> bool:
    """Whether `target` answers one ping from inside the container."""
    command = ["docker", "exec", container, "ping", "-c", "1", "-W", "2", target]
    return subprocess.run(command, capture_output=True, timeout=60, check=False).returncode == 0


def _wait(condition, what: str, seconds: int = 90) -> None:
    """Waits until the condition holds, or fails the test naming what did not happen."""
    deadline = time.monotonic() + seconds
    while not condition():
        assert time.monotonic() < deadline, f"after {seconds} s: {what}"
        time.sleep(1)


def _machine(name: str) -> None:
    """Starts one machine: NetBird's daemon in a network namespace of its own."""
    _docker(
        "run", "-d", "--name", name, "--hostname", name,
        "--network", RUN, "--add-host", f"{DNS_NAME}:{SERVER_ADDRESS}",
        "--cap-add", "NET_ADMIN", "--device", "/dev/net/tun",
        PEER_IMAGE, "netbird", "service", "run", "--log-file", "console",
    )  # fmt: skip


def _join_by_code(node_id: str, record: dict, token: str) -> dict:
    """Takes a client's part in the enrolment against the node's listener; returns the bundle."""
    code = RemoteEnrolment.new_code()
    nonce = secrets.token_hex(16)
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    outcome: list[str] = []
    listener = threading.Thread(
        target=lambda: outcome.append(
            RemoteEnrolment.serve(
                code,
                lambda client: RemoteAccess.bundle(record, token, node_id, client),
                port=port,
                minutes=2,
                host="127.0.0.1",
            )
        ),
        daemon=True,
    )
    listener.start()
    request = urllib.request.Request(
        f"http://127.0.0.1:{port}{ENROL_PATH}",
        data=json.dumps(
            {
                "nonce": nonce,
                "proof": RemoteEnrolment.client_proof(code, nonce),
                "client": CLIENT_PEER,
            }
        ).encode(),
        headers={"Content-Type": "application/json"},
    )
    direct = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def post() -> dict | None:
        try:
            with direct.open(request, timeout=30) as response:
                return json.loads(response.read())
        except ConnectionRefusedError:
            return None
        except urllib.error.URLError as error:
            if isinstance(error.reason, ConnectionRefusedError):
                return None
            raise

    deadline = time.monotonic() + 30
    while (answer := post()) is None:
        assert time.monotonic() < deadline, "the enrolment listener never answered"
        time.sleep(0.2)
    listener.join(30)
    assert outcome == [f"enrolled:{CLIENT_PEER}"], outcome
    expected = RemoteEnrolment.server_mac(code, nonce, answer["bundle"])
    assert hmac.compare_digest(answer["mac"], expected), "the node did not prove it knows the code"
    return json.loads(answer["bundle"])


@pytest.fixture
def overlay(tmp_path, monkeypatch):
    """The network, the machines and the settings of one run, all removed afterwards."""
    monkeypatch.setenv("DOCKER_CONFIG", str(Path("~/.docker").expanduser()))
    monkeypatch.setenv("HOME", str(tmp_path))
    server, node, laptop = f"{RUN}-server", f"{RUN}-node", f"{RUN}-laptop"
    monkeypatch.setattr(control_module, "SERVER_CONTAINER", server)
    monkeypatch.setattr(control_module, "CONTROL_NETWORK", RUN)
    monkeypatch.setattr(control_module, "CONTROL_ADDRESS", SERVER_ADDRESS)
    monkeypatch.setattr(control_module, "CONTROL_PLANE_PORT", 443)

    # On a node, management is reached through a loopback proxy; here, at the container itself.
    def connect(self):
        raw = socket.create_connection((SERVER_ADDRESS, self.port), self.timeout)
        self.sock = self._tls.wrap_socket(raw, server_hostname=self._server_name)

    monkeypatch.setattr(control_module.RemoteControlPlane._Connection, "connect", connect)
    _docker("build", "-q", "-t", PEER_IMAGE, "-", stdin=DOCKERFILE, timeout=900)
    try:
        _docker("network", "create", "--internal", "--subnet", SUBNET, RUN)
        yield server, node, laptop
    finally:
        for name in (laptop, node, server):
            subprocess.run(["docker", "rm", "-f", "-v", name], capture_output=True, check=False)
        subprocess.run(["docker", "network", "rm", RUN], capture_output=True, check=False)
        # The server writes its store as root; only a container can take it away again.
        data = RemoteSettings.path("server")
        if data.is_dir():
            _docker(
                "run", "--rm", "--name", f"{RUN}-clean", "--network", "none", "-v", f"{data}:/x", PEER_IMAGE,
                "find", "/x", "-mindepth", "1", "-delete",
            )  # fmt: skip


def test_a_revoked_client_cannot_reach_the_node_over_the_overlay(overlay, tmp_path):
    """Join by code, ping the overlay name both ways, `remote revoke`, and the ping fails."""
    server, node, laptop = overlay
    control = control_module.RemoteControlPlane

    # The node: its CA, its control plane and its own management token, as `remote setup` makes them.
    assert RemoteCertificateAuthority.ensure([DNS_NAME])
    issued = RemoteCertificateAuthority.issue("control-plane", [DNS_NAME])
    assert issued is not None
    control.write_files(
        DNS_NAME,
        secrets.token_hex(32),
        base64.b64encode(secrets.token_bytes(32)).decode(),  # the store's key: 32 bytes
        issued[0].read_text(),
        issued[1].read_text(),
    )
    argv = control.run_command(setup_pat=True)
    image = argv.index(control_module.SERVER_IMAGE)
    # The internal network has no internet, and the server dies at start without its geo database.
    argv[image:image] = ["-e", "NB_DISABLE_GEOLOCATION=true"]
    started = control._run(argv, timeout=600)
    assert started.returncode == 0, started.stderr
    ready = control.wait_ready(DNS_NAME)
    if not ready:
        logs = subprocess.run(
            ["docker", "logs", server], capture_output=True, text=True, check=False
        )
        pytest.fail("the control plane never answered:\n" + (logs.stdout + logs.stderr)[-6000:])
    token = control.bootstrap(DNS_NAME, NODE_PEER)
    assert token, _docker("logs", "--tail", "40", server)
    record = {"dns_name": DNS_NAME, "overlay_name": NODE_PEER, "overlay_domain": OVERLAY_DOMAIN}
    RemoteSettings.write(record)
    RemoteSettings.write_private("admin-token", token + "\n")

    # The node joins with its own script.
    _machine(node)
    key = control.setup_key(DNS_NAME, token, "node")
    assert key
    _docker("cp", str(RemoteCertificateAuthority.ca_certificate()), f"{node}:/root/ca.crt")
    _docker("exec", "-i", node, "sh", "-c", "umask 077; cat > /root/key", stdin=key + "\n")
    node_script = RemoteNodePeer.script(
        None,
        Path("/root/ca.crt"),
        RemoteSettings.management_url(DNS_NAME),
        Path("/root/key"),
        NODE_PEER,
    )
    _docker("exec", "-i", node, "sh", stdin=node_script)

    # The laptop joins by code, then runs the join script its bundle makes.
    bundle = _join_by_code(str(uuid.uuid4()), record, token)
    _machine(laptop)
    _docker("exec", "-i", laptop, "sh", stdin=RemoteJoinScript.script(bundle, CLIENT_PEER))

    node_name = f"{NODE_PEER}.{OVERLAY_DOMAIN}"
    laptop_name = f"{CLIENT_PEER}.{OVERLAY_DOMAIN}"
    _wait(lambda: _pings(laptop, node_name), f"the laptop never reached {node_name}")
    _wait(lambda: _pings(node, laptop_name), f"the node never reached {laptop_name}")
    peers = {peer["name"]: peer for peer in control.peers(DNS_NAME, token) or []}
    node_ip, laptop_ip = peers[NODE_PEER]["ip"], peers[CLIENT_PEER]["ip"]
    assert _pings(laptop, node_ip) and _pings(node, laptop_ip)

    assert RemoteAccess.revoke(CLIENT_PEER) == 0

    # By address as well as by name: a name that stopped resolving must not pass for a revoke.
    _wait(
        lambda: not _pings(laptop, node_ip) and not _pings(node, laptop_ip),
        "the revoked laptop still reaches the node over the overlay",
        60,
    )
    for _ in range(5):
        assert not _pings(laptop, node_name)
        assert not _pings(laptop, node_ip)
        assert not _pings(node, laptop_ip)
        time.sleep(2)
    remaining = [peer["name"] for peer in control.peers(DNS_NAME, token) or []]
    assert remaining == [NODE_PEER], remaining
