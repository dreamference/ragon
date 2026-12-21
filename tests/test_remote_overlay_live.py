"""The overlay for real: join by code via `ragon node remote join --code`, ping, revoke, ping fails.

The other remote-access tests stand NetBird in. The live test here runs the pinned `netbird-server`
and two NetBird clients in throwaway containers on an internal Docker network of their own, and
drives the product's own code on both ends:
- the node's CA and certificate, `RemoteControlPlane`'s `docker run` and owner token,
  `RemoteNodePeer.script`, `NodeServiceFile.render` over `avahi-daemon`, `RemoteAccess.code`, and
  `RemoteAccess.revoke`;
- the client's built `ragon node remote join --code <code>` CLI inside the isolated laptop
  container, asserting the stored `~/.ragon/node.json` record and CA entry.

The probe helper tests run unconditionally without Docker; the live container test needs Docker,
`/dev/net/tun`, `openssl` and a built `ragon` binary, so it runs only when `RAGON_OVERLAY_LIVE=1`:

    RAGON_OVERLAY_LIVE=1 pytest tests/test_remote_overlay_live.py
"""

import base64
import json
import os
import re
import secrets
import shutil
import socket
import subprocess
import time
import uuid
from pathlib import Path

import pytest
from conftest import REAL_HOME

import dreamference.remote.remote_control_plane as control_module
from dreamference.node.node_service_file import NodeServiceFile
from dreamference.remote import RemoteAccess, RemoteCertificateAuthority
from dreamference.remote.remote_node_peer import RemoteNodePeer
from dreamference.remote.remote_settings import (
    NETBIRD_VERSION,
    OVERLAY_DOMAIN,
    RemoteSettings,
)

REPO_ROOT = Path(__file__).resolve().parents[1]
SUBNET = "172.31.231.0/24"
SERVER_ADDRESS = "172.31.231.10"
SERVER_PORT = 443
DNS_NAME = "box.ragon.test"
CLIENT_PEER = "test-laptop"
UNRESOLVED_ERRORS = (
    "Name or service not known",
    "No address associated with hostname",
    "Temporary failure in name resolution",
)

AVAHI_CONF = (
    "[server]\\n"
    "use-ipv4=yes\\n"
    "use-ipv6=no\\n"
    "deny-interfaces=wt0\\n"
    "enable-dbus=no\\n"
    "ratelimit-interval-usec=0\\n\\n"
    "[publish]\\n"
    "publish-addresses=yes\\n"
    "publish-hinfo=no\\n"
    "publish-workstation=no\\n"
    "publish-domain=yes\\n"
)

SYSTEMCTL_STUB = (
    "#!/bin/sh\\n"
    'if [ "$1" = "is-active" ]'
    ' && { [ "$2" = "netbird" ] || [ "$2" = "netbird.service" ]; }; then\\n'
    "  if /usr/local/bin/netbird status >/dev/null 2>&1; then echo active; exit 0; fi\\n"
    "  echo inactive; exit 3\\n"
    "fi\\n"
    "exit 1\\n"
)

# A machine with NetBird's client, Avahi for LAN mDNS discovery, Python for `RemoteAccess.code`,
# and sudo/ca-certificates for `ragon node remote join --code`.
DOCKERFILE = (
    f"FROM netbirdio/netbird:{NETBIRD_VERSION} AS netbird\n"
    "FROM ubuntu:24.04\n"
    "RUN apt-get update -qq && apt-get install -y -qq --no-install-recommends \\\n"
    "    avahi-daemon ca-certificates curl iproute2 iptables iputils-ping openssh-server \\\n"
    "    python3 python3-bcrypt python3-cryptography sudo >/dev/null && \\\n"
    "    mkdir -p /run/avahi-daemon /etc/systemd/system && \\\n"
    f"    printf '{AVAHI_CONF}' >/etc/avahi/avahi-daemon.conf && \\\n"
    "    printf '[Service]\\nExecStart=/usr/local/bin/netbird service run\\n'"
    " >/etc/systemd/system/netbird.service && \\\n"
    f"    printf '{SYSTEMCTL_STUB}' >/usr/bin/systemctl && \\\n"
    "    chmod 0755 /usr/bin/systemctl\n"
    "COPY --from=netbird /usr/local/bin/netbird /usr/local/bin/netbird\n"
)

NODE_CODE_SNIPPET = f"""
import socket, sys
import dreamference.remote.remote_control_plane as cp
cp.CONTROL_PLANE_PORT = {SERVER_PORT}
def _connect(self):
    raw = socket.create_connection(({SERVER_ADDRESS!r}, self.port), self.timeout)
    self.sock = self._tls.wrap_socket(raw, server_hostname=self._server_name)
cp.RemoteControlPlane._Connection.connect = _connect
from dreamference.remote import RemoteAccess
sys.exit(RemoteAccess.code())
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


def _pings(container: str, target: str, *, allow_unresolved: bool = False) -> bool:
    """Whether `target` answers one ICMP echo from `container`; broken probes raise AssertionError."""
    command = ["docker", "exec", container, "ping", "-c", "1", "-W", "2", target]
    result = subprocess.run(command, capture_output=True, text=True, timeout=60, check=False)
    if result.returncode == 0 and "1 packets transmitted, 1 received" in result.stdout:
        return True
    wire_cutoff = (
        result.returncode == 1 and "1 packets transmitted, 0 received" in result.stdout
    ) or (result.returncode == 2 and "connect: Network is unreachable" in result.stderr)
    unresolved = (
        allow_unresolved
        and result.returncode == 2
        and any(reason in result.stderr for reason in UNRESOLVED_ERRORS)
    )
    if wire_cutoff or unresolved:
        return False
    combined = f"{result.stdout}\n{result.stderr}".strip()
    raise AssertionError(
        f"ping probe failed in {container} -> {target} (rc={result.returncode}): {combined[-1000:]}"
    )


def _wait(condition, what: str, seconds: int = 90) -> None:
    """Waits until the condition holds, or fails the test naming what did not happen."""
    deadline = time.monotonic() + seconds
    while not condition():
        assert time.monotonic() < deadline, f"after {seconds} s: {what}"
        time.sleep(1)


def _ragon_binary() -> Path:
    """Resolves the built `ragon` binary to copy into the isolated laptop container."""
    candidates = [
        os.environ.get("RAGON_OVERLAY_BINARY", ""),
        shutil.which("ragon") or "",
        str(Path(REAL_HOME, ".local/share/dreamference/ragon/bin/ragon")),
        str(Path(REAL_HOME, ".local/bin/ragon")),
    ]
    for raw in candidates:
        if raw and Path(raw).resolve().is_file() and os.access(Path(raw).resolve(), os.X_OK):
            return Path(raw).resolve()
    pytest.fail(
        "built `ragon` binary not found; run `ragon-admin codex build` or set RAGON_OVERLAY_BINARY"
    )


def _machine(
    name: str,
    hostname: str,
    network: str,
    peer_image: str,
    extra_args: tuple[str, ...] = (),
) -> None:
    """Starts one machine: NetBird's daemon in a network namespace of its own."""
    _docker(
        "run", "-d", "--name", name, "--hostname", hostname,
        "--network", network, "--add-host", f"{DNS_NAME}:{SERVER_ADDRESS}",
        "--cap-add", "NET_ADMIN", "--device", "/dev/net/tun",
        *extra_args,
        peer_image, "netbird", "service", "run", "--log-file", "console",
    )  # fmt: skip


def _bootstrap_control_plane(server: str, node_peer: str, node_name: str) -> str:
    """Starts the pinned NetBird control plane and records `remote.json` + `admin-token`."""
    control = control_module.RemoteControlPlane
    assert RemoteCertificateAuthority.ensure([DNS_NAME, RemoteSettings.relay_name(DNS_NAME)])
    issued = RemoteCertificateAuthority.issue("control-plane", [DNS_NAME])
    assert issued is not None
    control.write_files(
        DNS_NAME,
        secrets.token_hex(32),
        base64.b64encode(secrets.token_bytes(32)).decode(),
        issued[0].read_text(),
        issued[1].read_text(),
    )
    argv = control.run_command(setup_pat=True)
    image_idx = argv.index(control_module.SERVER_IMAGE)
    argv[image_idx:image_idx] = ["-e", "NB_DISABLE_GEOLOCATION=true"]
    started = control._run(argv, timeout=600)
    assert started.returncode == 0, started.stderr
    if not control.wait_ready(DNS_NAME):
        logs = subprocess.run(
            ["docker", "logs", server], capture_output=True, text=True, check=False
        )
        pytest.fail("the control plane never answered:\n" + (logs.stdout + logs.stderr)[-6000:])
    token = control.bootstrap(DNS_NAME, node_peer)
    assert token, _docker("logs", "--tail", "40", server)
    RemoteSettings.write(
        {
            "dns_name": DNS_NAME,
            "overlay_name": node_name,
            "overlay_domain": OVERLAY_DOMAIN,
            "node_peer": True,
        }
    )
    RemoteSettings.write_private("admin-token", token + "\n")
    return token


def _start_node_peer(
    node: str,
    node_id: str,
    token: str,
    run_id: str,
    peer_image: str,
    tmp_path: Path,
) -> None:
    """Enrols the node container on NetBird and publishes its `_ragon-node._tcp` LAN mDNS advert."""
    node_peer = RemoteSettings.node_peer_name(node_id)
    node_name = RemoteSettings.overlay_name(node_id)
    control = control_module.RemoteControlPlane
    _machine(
        node,
        node_peer,
        run_id,
        peer_image,
        extra_args=("-v", f"{tmp_path}:/node-home", "-v", f"{REPO_ROOT}:/src:ro"),
    )
    key = control.setup_key(DNS_NAME, token, "node")
    assert key
    _docker("cp", str(RemoteCertificateAuthority.ca_certificate()), f"{node}:/root/ca.crt")
    _docker("exec", "-i", node, "sh", "-c", "umask 077; cat > /root/key", stdin=key + "\n")
    node_script = RemoteNodePeer.script(
        None,
        Path("/root/ca.crt"),
        RemoteSettings.management_url(DNS_NAME),
        Path("/root/key"),
        node_peer,
    )
    _docker("exec", "-i", node, "sh", stdin=node_script)
    service_xml = NodeServiceFile.render(
        port=8000,
        node_id=node_id,
        version="0.9.12",
        state="ready",
        remote=node_name,
    )
    _docker(
        "exec",
        "-i",
        node,
        "sh",
        "-c",
        "mkdir -p /etc/avahi/services && cat > /etc/avahi/services/ragon-node.service",
        stdin=service_xml,
    )
    _docker(
        "exec",
        "-d",
        node,
        "sh",
        "-c",
        "avahi-daemon --no-rlimits --no-chroot >/tmp/avahi.log 2>&1",
    )
    _wait(
        lambda: (
            "successfully established"
            in _docker("exec", node, "sh", "-c", "cat /tmp/avahi.log 2>/dev/null || true")
        ),
        "avahi-daemon never published the node's LAN advert",
        30,
    )


def _join_laptop_via_cli(
    node: str,
    laptop: str,
    ragon_bin: Path,
    run_id: str,
    peer_image: str,
) -> str:
    """Runs `RemoteAccess.code()` on `node` and `ragon node remote join --code` in `laptop`."""
    _machine(laptop, CLIENT_PEER, run_id, peer_image)
    # Isolate the throwaway laptop from any mDNS daemon running on the Docker host gateway (.1).
    _docker("exec", laptop, "iptables", "-I", "INPUT", "-s", "172.31.231.1", "-j", "DROP")
    _docker("exec", laptop, "iptables", "-I", "OUTPUT", "-d", "172.31.231.1", "-j", "DROP")
    _docker("cp", str(ragon_bin), f"{laptop}:/usr/local/bin/ragon")
    _docker("exec", laptop, "chmod", "0755", "/usr/local/bin/ragon")
    _wait(
        lambda: (
            subprocess.run(
                ["docker", "exec", laptop, "/usr/local/bin/netbird", "status"],
                capture_output=True,
                timeout=30,
                check=False,
            ).returncode
            == 0
        ),
        "the laptop's netbird daemon never became ready",
        30,
    )
    code_proc = subprocess.Popen(
        [
            "docker",
            "exec",
            "-e",
            "HOME=/node-home",
            "-e",
            "PYTHONPATH=/src",
            node,
            "python3",
            "-u",
            "-c",
            NODE_CODE_SNIPPET,
        ],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        assert code_proc.stdout is not None
        printed: list[str] = []
        code = ""
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline and "Waiting on port" not in "".join(printed):
            line = code_proc.stdout.readline()
            if not line:
                break
            printed.append(line)
            match = re.search(r"ragon node remote join --code (\d{8})", line)
            if match:
                code = match.group(1)
        if not code:
            out_rest, err_rest = code_proc.communicate(timeout=10)
            pytest.fail(
                f"RemoteAccess.code did not print a join code: {''.join(printed)}{out_rest}{err_rest}"
            )
        _wait(
            lambda: (
                ":0C76 " in _docker("exec", node, "cat", "/proc/net/tcp", "/proc/net/tcp6").upper()
            ),
            "the enrolment listener never bound port 3190",
            15,
        )
        joined = subprocess.run(
            [
                "docker",
                "exec",
                laptop,
                "/usr/local/bin/ragon",
                "node",
                "remote",
                "join",
                "--code",
                code,
            ],
            capture_output=True,
            text=True,
            timeout=180,
            check=False,
        )
        if joined.returncode != 0:
            avahi_log = _docker("exec", node, "sh", "-c", "cat /tmp/avahi.log; ip -4 addr")
            pytest.fail(f"join failed:\n{joined.stdout}{joined.stderr}\navahi:\n{avahi_log}")
        join_output = joined.stdout
        out_rest, err_rest = code_proc.communicate(timeout=30)
        assert code_proc.returncode == 0, (
            f"RemoteAccess.code failed: {''.join(printed)}{out_rest}{err_rest}"
        )
        return join_output
    finally:
        if code_proc.poll() is None:
            code_proc.kill()
            code_proc.wait(timeout=10)


@pytest.fixture
def overlay(tmp_path, monkeypatch):
    """The network, disposable peer image, machines and settings of one run, all removed afterwards."""
    run_id = f"ragon-overlay-test-{uuid.uuid4().hex[:8]}"
    peer_image = f"ragon-test/overlay-peer:{run_id}"
    monkeypatch.setenv("DOCKER_CONFIG", str(Path(REAL_HOME, ".docker")))
    monkeypatch.setenv("HOME", str(tmp_path))
    server, node, laptop = f"{run_id}-server", f"{run_id}-node", f"{run_id}-laptop"
    monkeypatch.setattr(control_module, "SERVER_CONTAINER", server)
    monkeypatch.setattr(control_module, "CONTROL_NETWORK", run_id)
    monkeypatch.setattr(control_module, "CONTROL_ADDRESS", SERVER_ADDRESS)
    monkeypatch.setattr(control_module, "CONTROL_PLANE_PORT", SERVER_PORT)

    # On a node, management is reached through a loopback proxy; here, at the container itself.
    def connect(self):
        raw = socket.create_connection((SERVER_ADDRESS, self.port), self.timeout)
        self.sock = self._tls.wrap_socket(raw, server_hostname=self._server_name)

    monkeypatch.setattr(control_module.RemoteControlPlane._Connection, "connect", connect)
    _docker("build", "-q", "-t", peer_image, "-", stdin=DOCKERFILE, timeout=900)
    try:
        _docker("network", "create", "--internal", "--subnet", SUBNET, run_id)
        yield run_id, peer_image, server, node, laptop
    finally:
        for name in (laptop, node, server):
            subprocess.run(["docker", "rm", "-f", "-v", name], capture_output=True, check=False)
        subprocess.run(["docker", "network", "rm", run_id], capture_output=True, check=False)
        data = RemoteSettings.path("server")
        if data.is_dir():
            subprocess.run(
                [
                    "docker",
                    "run",
                    "--rm",
                    "--name",
                    f"{run_id}-clean",
                    "--network",
                    "none",
                    "-v",
                    f"{data}:/x",
                    peer_image,
                    "find",
                    "/x",
                    "-mindepth",
                    "1",
                    "-delete",
                ],
                capture_output=True,
                check=False,
            )
        subprocess.run(
            ["docker", "image", "rm", "-f", peer_image], capture_output=True, check=False
        )


def test_overlay_ping_probe_distinguishes_wire_outcomes_from_broken_probes(monkeypatch):
    """Negative control for probe failures: Docker/exec/missing-ping errors fail instead of passing."""

    def fake_run(returncode: int, stdout: str = "", stderr: str = ""):
        def runner(*_args, **_kwargs):
            return subprocess.CompletedProcess(["docker"], returncode, stdout, stderr)

        return runner

    reply = "PING 100.64.0.1 (100.64.0.1) 56(84) bytes.\n1 packets transmitted, 1 received\n"
    no_reply = "PING 100.64.0.1 (100.64.0.1) 56(84) bytes.\n1 packets transmitted, 0 received\n"

    monkeypatch.setattr(subprocess, "run", fake_run(0, reply))
    assert _pings("c", "100.64.0.1") is True

    monkeypatch.setattr(subprocess, "run", fake_run(1, no_reply))
    assert _pings("c", "100.64.0.1") is False

    monkeypatch.setattr(
        subprocess, "run", fake_run(2, "", "ping: connect: Network is unreachable\n")
    )
    assert _pings("c", "100.64.0.1") is False

    unresolved_err = "ping: ragon-test.netbird.selfhosted: Name or service not known\n"
    monkeypatch.setattr(subprocess, "run", fake_run(2, "", unresolved_err))
    assert _pings("c", "ragon-test.netbird.selfhosted", allow_unresolved=True) is False
    with pytest.raises(AssertionError, match="ping probe failed"):
        _pings("c", "100.64.0.1", allow_unresolved=False)

    for rc, out, err in (
        (125, "", "Cannot connect to the Docker daemon at unix:///var/run/docker.sock."),
        (127, "", 'OCI runtime exec failed: exec: "ping": executable file not found in $PATH'),
        (1, "", "Error response from daemon: container is not running"),
        (0, "", ""),
    ):
        monkeypatch.setattr(subprocess, "run", fake_run(rc, out, err))
        with pytest.raises(AssertionError, match="ping probe failed"):
            _pings("c", "100.64.0.1", allow_unresolved=True)


@pytest.mark.overlay_containers
@pytest.mark.skipif(
    os.environ.get("RAGON_OVERLAY_LIVE") != "1",
    reason="needs Docker, /dev/net/tun and built ragon: set RAGON_OVERLAY_LIVE=1",
)
def test_a_revoked_client_cannot_reach_the_node_over_the_overlay(overlay, tmp_path):
    """Join via `ragon node remote join --code`, ping both ways, `remote revoke`, and ping fails."""
    run_id, peer_image, server, node, laptop = overlay
    ragon_bin = _ragon_binary()
    control = control_module.RemoteControlPlane

    node_id = str(uuid.uuid4())
    node_peer = RemoteSettings.node_peer_name(node_id)
    node_name = RemoteSettings.overlay_name(node_id)
    laptop_name = f"{CLIENT_PEER}.{OVERLAY_DOMAIN}"

    node_config = tmp_path / ".config" / "dreamference"
    node_config.mkdir(parents=True, exist_ok=True)
    (node_config / "node-id").write_text(node_id + "\n", encoding="utf-8")

    token = _bootstrap_control_plane(server, node_peer, node_name)
    _start_node_peer(node, node_id, token, run_id, peer_image, tmp_path)
    join_output = _join_laptop_via_cli(node, laptop, ragon_bin, run_id, peer_image)

    assert node_name in join_output, join_output
    stored_node = json.loads(_docker("exec", laptop, "cat", "/root/.ragon/node.json"))
    assert stored_node["node"] == node_id, stored_node
    assert stored_node["remote"] == node_name, stored_node
    assert stored_node["remote_management"] == DNS_NAME, stored_node
    _docker("exec", laptop, "test", "-s", f"/root/.ragon/remote/node-ca-{node_id[:8]}.crt")
    _docker(
        "exec",
        laptop,
        "test",
        "-s",
        f"/usr/local/share/ca-certificates/ragon-node-{node_id[:8]}.crt",
    )

    _wait(
        lambda: _pings(laptop, node_name, allow_unresolved=True),
        f"the laptop never reached {node_name}",
    )
    _wait(
        lambda: _pings(node, laptop_name, allow_unresolved=True),
        f"the node never reached {laptop_name}",
    )
    peers = {peer["name"]: peer for peer in control.peers(DNS_NAME, token) or []}
    node_ip, laptop_ip = peers[node_peer]["ip"], peers[CLIENT_PEER]["ip"]
    assert _pings(laptop, node_ip) and _pings(node, laptop_ip)

    assert RemoteAccess.revoke(CLIENT_PEER) == 0

    # By address as well as by name: a name that stopped resolving must not pass for a revoke,
    # and a broken probe raises AssertionError rather than returning False.
    _wait(
        lambda: not _pings(laptop, node_ip) and not _pings(node, laptop_ip),
        "the revoked laptop still reaches the node over the overlay",
        60,
    )
    for _ in range(5):
        assert not _pings(laptop, node_name, allow_unresolved=True)
        assert not _pings(laptop, node_ip)
        assert not _pings(node, laptop_ip)
        time.sleep(2)

    # Independently confirm both probe endpoints and their ping tools remain live after cutoff.
    assert _pings(node, node_ip), "node overlay interface or ping probe became unhealthy"
    assert _pings(laptop, SERVER_ADDRESS), "laptop container network or ping probe became unhealthy"

    remaining = [peer["name"] for peer in control.peers(DNS_NAME, token) or []]
    assert remaining == [node_peer], remaining
