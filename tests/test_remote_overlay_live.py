"""The overlay for real: join by code via `ragon node remote join --code`, ping, revoke, ping fails.

The other remote-access tests stand NetBird in. The live test here runs the pinned `netbird-server`
and two NetBird clients in throwaway containers on an internal Docker network of their own, and
drives the product's own code on both ends:
- the node's CA and certificate, `RemoteControlPlane`'s `docker run` and owner token,
  `RemoteNodePeer.script`, `NodeServiceFile.render` over `avahi-daemon`, `RemoteAccess.code`, and
  `RemoteAccess.revoke`;
- the client's checkout-built `ragon node remote join --code <code>` CLI inside the isolated laptop
  container, asserting the stored `~/.ragon/node.json` record and CA entry.

The probe, binary-stamp and cleanup ownership tests run unconditionally without Docker; the live
container test needs Docker, `/dev/net/tun`, `openssl` and an explicit checkout-built `ragon`
artifact, so it runs only when `RAGON_OVERLAY_LIVE=1`:

    RAGON_OVERLAY_LIVE=1 RAGON_OVERLAY_BINARY=/path/to/build/ragon pytest tests/test_remote_overlay_live.py
"""

import base64
import json
import os
import re
import secrets
import socket
import subprocess
import time
import uuid
from dataclasses import dataclass, field
from pathlib import Path

import pytest
from conftest import (
    REAL_HOME,
    THROWAWAY_OVERLAY_OWNER_LABEL,
    OverlayFixtureLease,
    _installed_binary,
    _local_unix_docker_sockets,
    _throwaway_overlay,
    register_overlay_fixture,
)

import dreamference.remote.remote_control_plane as control_module
from dreamference.node.node_service_file import NodeServiceFile
from dreamference.remote import RemoteAccess, RemoteCertificateAuthority
from dreamference.remote.remote_node_peer import RemoteNodePeer
from dreamference.remote.remote_settings import (
    NETBIRD_VERSION,
    OVERLAY_DOMAIN,
    RemoteSettings,
)
from dreamference.runner.codex_branded_builder import BUILD_STAMP_NAME, CodexBrandedBuilder

REPO_ROOT = Path(__file__).resolve().parents[1]
OVERLAY_BINARY_ENV = "RAGON_OVERLAY_BINARY"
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


@dataclass
class _OverlayResources:
    lease: OverlayFixtureLease
    owner_token: str
    image_created: bool = False
    network_created: bool = False
    attempted_containers: list[str] = field(default_factory=list)
    created_containers: set[str] = field(default_factory=set)

    def record_container_attempt(self, name: str) -> None:
        if name not in self.attempted_containers:
            self.attempted_containers.append(name)

    def record_container_created(self, name: str) -> None:
        self.record_container_attempt(name)
        self.created_containers.add(name)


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


def _docker_inspect_labels(kind: str, target: str) -> dict[str, str] | None:
    """Returns the Docker object's label dict, or None when the object does not exist."""
    result = subprocess.run(
        ["docker", kind, "inspect", target],
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    if result.returncode != 0:
        return None
    try:
        items = json.loads(result.stdout or "[]")
    except json.JSONDecodeError:
        return {}
    if not isinstance(items, list) or not items or not isinstance(items[0], dict):
        return {}
    entry = items[0]
    if kind == "network":
        labels = entry.get("Labels")
    else:
        config = entry.get("Config")
        labels = config.get("Labels") if isinstance(config, dict) else None
    return {str(k): str(v) for k, v in labels.items()} if isinstance(labels, dict) else {}


def _docker_object_exists(kind: str, target: str) -> bool:
    return _docker_inspect_labels(kind, target) is not None


def _owns_docker_object(kind: str, target: str, owner_token: str) -> bool:
    labels = _docker_inspect_labels(kind, target)
    return labels is not None and labels.get(THROWAWAY_OVERLAY_OWNER_LABEL) == owner_token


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


def _checkout_stamp_for(resolved_binary: Path) -> Path | None:
    candidates: list[Path] = []
    if resolved_binary.parent.name == "bin":
        candidates.append(resolved_binary.parent.parent / BUILD_STAMP_NAME)
    candidates.append(resolved_binary.parent / BUILD_STAMP_NAME)
    return next((path for path in candidates if path.is_file()), None)


def _verify_checkout_build_stamp(resolved_binary: Path) -> None:
    expected_key = CodexBrandedBuilder.build_key()
    if not expected_key:
        pytest.fail(
            "CodexBrandedBuilder.build_key() unavailable; run from a checkout with `codex/` ready"
        )
    stamp_path = _checkout_stamp_for(resolved_binary)
    if stamp_path is None:
        pytest.fail(
            f"{OVERLAY_BINARY_ENV} ({resolved_binary}) has no `{BUILD_STAMP_NAME}` stamp; "
            "build from this checkout into an isolated HOME with `ragon-admin codex build`"
        )
    actual_key = stamp_path.read_text(encoding="utf-8").strip()
    if actual_key != expected_key:
        pytest.fail(
            f"{OVERLAY_BINARY_ENV} stamp {actual_key!r} does not match checkout build_key "
            f"{expected_key!r}"
        )


def _ragon_binary() -> Path:
    """Resolves and verifies the explicit checkout-built `ragon` binary under test."""
    raw = os.environ.get(OVERLAY_BINARY_ENV, "").strip()
    if not raw:
        pytest.fail(
            f"{OVERLAY_BINARY_ENV} must explicitly point to the checkout-built `ragon` binary"
        )
    separators = tuple(sep for sep in (os.sep, os.altsep) if sep)
    if not any(sep in raw for sep in separators):
        pytest.fail(f"{OVERLAY_BINARY_ENV} must be a file path, not a PATH name: {raw!r}")
    candidate = Path(raw).expanduser()
    if not candidate.exists():
        pytest.fail(f"{OVERLAY_BINARY_ENV} does not exist: {raw}")
    resolved = candidate.resolve()
    if not resolved.is_file() or not os.access(resolved, os.X_OK) or resolved.name != "ragon":
        pytest.fail(f"{OVERLAY_BINARY_ENV} is not an executable `ragon` binary: {raw}")
    if _installed_binary(str(candidate)) or _installed_binary(str(resolved)):
        pytest.fail(
            f"{OVERLAY_BINARY_ENV} points to a real-home installation ({resolved}); "
            "pass an isolated checkout-built artifact"
        )
    _verify_checkout_build_stamp(resolved)
    return resolved


def _build_peer_image(resources: _OverlayResources) -> None:
    image = resources.lease.peer_image
    assert not _docker_object_exists("image", image), (
        f"refusing to overwrite pre-existing overlay image: {image}"
    )
    _docker(
        "build",
        "-q",
        "-t",
        image,
        "--label",
        resources.lease.owner_label,
        "-",
        stdin=DOCKERFILE,
        timeout=900,
    )
    resources.image_created = True


def _create_overlay_network(resources: _OverlayResources) -> None:
    network = resources.lease.run_id
    assert not _docker_object_exists("network", network), (
        f"refusing to reuse pre-existing overlay network: {network}"
    )
    _docker(
        "network",
        "create",
        "--internal",
        "--subnet",
        resources.lease.subnet,
        "--label",
        resources.lease.owner_label,
        network,
    )
    resources.network_created = True


def _machine(
    name: str,
    hostname: str,
    resources: _OverlayResources,
    extra_args: tuple[str, ...] = (),
) -> None:
    """Starts one machine: NetBird's daemon in a network namespace of its own."""
    assert not _docker_object_exists("container", name), (
        f"refusing to clobber pre-existing overlay container: {name}"
    )
    resources.record_container_attempt(name)
    _docker(
        "run", "-d", "--name", name, "--label", resources.lease.owner_label,
        "--hostname", hostname, "--network", resources.lease.run_id,
        "--add-host", f"{DNS_NAME}:{SERVER_ADDRESS}",
        "--cap-add", "NET_ADMIN", "--device", "/dev/net/tun",
        *extra_args,
        resources.lease.peer_image, "netbird", "service", "run", "--log-file", "console",
    )  # fmt: skip
    resources.record_container_created(name)


def _start_control_plane_container(resources: _OverlayResources) -> None:
    server = resources.lease.server_container
    assert not _docker_object_exists("container", server), (
        f"refusing to clobber pre-existing control-plane container: {server}"
    )
    control = control_module.RemoteControlPlane
    argv = control.run_command(setup_pat=True)
    image_idx = argv.index(control_module.SERVER_IMAGE)
    argv[image_idx:image_idx] = [
        "--label",
        resources.lease.owner_label,
        "-e",
        "NB_DISABLE_GEOLOCATION=true",
    ]
    resources.record_container_attempt(server)
    started = control._run(argv, timeout=600)
    assert started.returncode == 0, started.stderr
    resources.record_container_created(server)


def _bootstrap_control_plane(resources: _OverlayResources, node_peer: str, node_name: str) -> str:
    """Starts the pinned NetBird control plane and records `remote.json` + `admin-token`."""
    server = resources.lease.server_container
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
    _start_control_plane_container(resources)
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


def _start_node_peer(resources: _OverlayResources, node_id: str, token: str) -> None:
    """Enrols the node container on NetBird and publishes its `_ragon-node._tcp` LAN mDNS advert."""
    node = resources.lease.node_container
    owned_root = resources.lease.owned_roots[0]
    node_peer = RemoteSettings.node_peer_name(node_id)
    node_name = RemoteSettings.overlay_name(node_id)
    control = control_module.RemoteControlPlane
    _machine(
        node,
        node_peer,
        resources,
        extra_args=("-v", f"{owned_root}:/node-home", "-v", f"{REPO_ROOT}:/src:ro"),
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


def _join_laptop_via_cli(resources: _OverlayResources) -> str:
    """Runs `RemoteAccess.code()` on `node` and `ragon node remote join --code` in `laptop`."""
    node = resources.lease.node_container
    laptop = resources.lease.laptop_container
    _machine(laptop, CLIENT_PEER, resources)
    # Isolate the throwaway laptop from any mDNS daemon running on the Docker host gateway (.1).
    _docker("exec", laptop, "iptables", "-I", "INPUT", "-s", "172.31.231.1", "-j", "DROP")
    _docker("exec", laptop, "iptables", "-I", "OUTPUT", "-d", "172.31.231.1", "-j", "DROP")
    _docker("cp", str(resources.lease.ragon_binary), f"{laptop}:/usr/local/bin/ragon")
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


def _teardown_overlay(resources: _OverlayResources) -> None:
    """Removes only Docker containers, networks and images verified as created by this run."""
    lease = resources.lease
    for name in reversed(resources.attempted_containers):
        if _owns_docker_object("container", name, resources.owner_token):
            subprocess.run(
                ["docker", "rm", "-f", "-v", name],
                capture_output=True,
                timeout=60,
                check=False,
            )
    if resources.network_created and _owns_docker_object(
        "network", lease.run_id, resources.owner_token
    ):
        subprocess.run(
            ["docker", "network", "rm", lease.run_id],
            capture_output=True,
            timeout=60,
            check=False,
        )
    data = RemoteSettings.path("server")
    owned_root = lease.owned_roots[0]
    if (
        resources.image_created
        and lease.server_container in resources.attempted_containers
        and data.is_dir()
        and data.resolve().is_relative_to(owned_root)
        and _owns_docker_object("image", lease.peer_image, resources.owner_token)
        and not _docker_object_exists("container", lease.clean_container)
    ):
        subprocess.run(
            [
                "docker",
                "run",
                "--rm",
                "--name",
                lease.clean_container,
                "--label",
                lease.owner_label,
                "--network",
                "none",
                "-v",
                f"{data}:/x",
                lease.peer_image,
                "find",
                "/x",
                "-mindepth",
                "1",
                "-delete",
            ],
            capture_output=True,
            timeout=60,
            check=False,
        )
    if resources.image_created and _owns_docker_object(
        "image", lease.peer_image, resources.owner_token
    ):
        subprocess.run(
            ["docker", "image", "rm", "-f", lease.peer_image],
            capture_output=True,
            timeout=60,
            check=False,
        )


def _configure_local_docker_env(owned_root: Path, monkeypatch) -> None:
    docker_host = os.environ.get("DOCKER_HOST", "").strip()
    if docker_host and (
        not docker_host.startswith("unix:///")
        or Path(docker_host.removeprefix("unix://")).resolve() not in _local_unix_docker_sockets()
    ):
        pytest.fail(f"DOCKER_HOST must target the local unix dockerd socket, got {docker_host!r}")
    docker_cfg = owned_root / ".docker"
    docker_cfg.mkdir(parents=True, exist_ok=True)
    monkeypatch.setenv("HOME", str(owned_root))
    monkeypatch.setenv("DOCKER_CONFIG", str(docker_cfg))
    monkeypatch.delenv("DOCKER_CONTEXT", raising=False)
    monkeypatch.delenv("DOCKER_TLS_VERIFY", raising=False)
    monkeypatch.delenv("DOCKER_CERT_PATH", raising=False)


@pytest.fixture
def overlay(request, tmp_path, monkeypatch):
    """The registered lease, disposable peer image, network and owned teardown of one run."""
    ragon_bin = _ragon_binary()
    owned_root = tmp_path.resolve()
    _configure_local_docker_env(owned_root, monkeypatch)
    run_id = f"ragon-overlay-test-{uuid.uuid4().hex[:8]}"
    owner_token = secrets.token_hex(16)
    lease = OverlayFixtureLease.create(
        run_id=run_id,
        owned_root=owned_root,
        ragon_binary=ragon_bin,
        owner_token=owner_token,
    )
    resources = _OverlayResources(lease=lease, owner_token=owner_token)
    monkeypatch.setattr(control_module, "SERVER_CONTAINER", lease.server_container)
    monkeypatch.setattr(control_module, "CONTROL_NETWORK", lease.run_id)
    monkeypatch.setattr(control_module, "CONTROL_ADDRESS", SERVER_ADDRESS)
    monkeypatch.setattr(control_module, "CONTROL_PLANE_PORT", SERVER_PORT)

    # On a node, management is reached through a loopback proxy; here, at the container itself.
    def connect(self):
        raw = socket.create_connection(lease.management_endpoint, self.timeout)
        self.sock = self._tls.wrap_socket(raw, server_hostname=self._server_name)

    monkeypatch.setattr(control_module.RemoteControlPlane._Connection, "connect", connect)
    with register_overlay_fixture(request, lease):
        try:
            _build_peer_image(resources)
            _create_overlay_network(resources)
            yield resources
        finally:
            _teardown_overlay(resources)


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


def test_ragon_binary_requires_explicit_checkout_stamped_artifact(tmp_path, monkeypatch):
    """Requires an explicit checkout-stamped binary; never falls back to PATH or REAL_HOME."""
    expected_key = "0123456789ab-fedcba987654"
    monkeypatch.setattr(CodexBrandedBuilder, "build_key", classmethod(lambda cls: expected_key))
    # Put an executable `ragon` on PATH so any PATH fallback would silently succeed.
    path_dir = tmp_path / "on-path"
    path_dir.mkdir()
    path_bin = path_dir / "ragon"
    path_bin.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    path_bin.chmod(0o755)
    monkeypatch.setenv("PATH", str(path_dir))

    # Missing env var fails instead of consulting PATH or REAL_HOME.
    monkeypatch.delenv(OVERLAY_BINARY_ENV, raising=False)
    with pytest.raises(pytest.fail.Exception, match=OVERLAY_BINARY_ENV):
        _ragon_binary()

    # Bare name, nonexistent path, directory, non-executable, and REAL_HOME install all fail.
    non_exec = tmp_path / "unexec" / "ragon"
    non_exec.parent.mkdir()
    non_exec.write_text("#!/bin/sh\n", encoding="utf-8")
    for invalid in (
        "ragon",
        str(tmp_path / "missing" / "ragon"),
        str(path_dir),
        str(non_exec),
        str(Path(REAL_HOME, ".local/bin/ragon")),
        str(Path(REAL_HOME, ".local/share/dreamference/ragon/bin/ragon")),
    ):
        monkeypatch.setenv(OVERLAY_BINARY_ENV, invalid)
        with pytest.raises(pytest.fail.Exception):
            _ragon_binary()

    # Executable outside REAL_HOME without a `build-key` stamp fails.
    monkeypatch.setenv(OVERLAY_BINARY_ENV, str(path_bin))
    with pytest.raises(pytest.fail.Exception, match=BUILD_STAMP_NAME):
        _ragon_binary()

    # Isolated build layout (`<install>/bin/ragon` + `<install>/build-key`) with stale stamp fails.
    install_dir = tmp_path / "checkout-install"
    bin_dir = install_dir / "bin"
    bin_dir.mkdir(parents=True)
    built_ragon = bin_dir / "ragon"
    built_ragon.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    built_ragon.chmod(0o755)
    stamp = install_dir / BUILD_STAMP_NAME
    stamp.write_text("0123456789ab-000000000000\n", encoding="utf-8")
    monkeypatch.setenv(OVERLAY_BINARY_ENV, str(built_ragon))
    with pytest.raises(pytest.fail.Exception, match="does not match checkout build_key"):
        _ragon_binary()

    # Matching checkout stamp passes (both direct path and symlink into `<install>/bin/ragon`).
    stamp.write_text(expected_key + "\n", encoding="utf-8")
    assert _ragon_binary() == built_ragon.resolve()
    link = tmp_path / "isolated-bin" / "ragon"
    link.parent.mkdir()
    link.symlink_to(built_ragon)
    monkeypatch.setenv(OVERLAY_BINARY_ENV, str(link))
    assert _ragon_binary() == built_ragon.resolve()

    # Unavailable checkout build_key fails closed.
    monkeypatch.setattr(CodexBrandedBuilder, "build_key", classmethod(lambda cls: None))
    with pytest.raises(pytest.fail.Exception, match="build_key"):
        _ragon_binary()


class _FakeOverlayDocker:
    """In-memory Docker daemon state verifying conftest guard compliance and owned cleanup."""

    def __init__(self, request) -> None:
        self.request = request
        self.objects: dict[tuple[str, str], dict[str, str]] = {}
        self.fail_on: dict[tuple[str, str], str] = {}
        self.partial_create_fail: set[str] = set()
        self.removed: list[tuple[str, str]] = []

    @staticmethod
    def _extract_labels(args: list[str]) -> dict[str, str]:
        labels: dict[str, str] = {}
        for idx, token in enumerate(args):
            if token == "--label" and idx + 1 < len(args) and "=" in args[idx + 1]:
                key, _, val = args[idx + 1].partition("=")
                labels[key] = val
        return labels

    def _inspect(self, kind: str, target: str) -> subprocess.CompletedProcess:
        labels = self.objects.get((kind, target))
        if labels is None:
            return subprocess.CompletedProcess(["docker"], 1, "", "No such object")
        payload = [{"Labels": labels}] if kind == "network" else [{"Config": {"Labels": labels}}]
        return subprocess.CompletedProcess(["docker"], 0, json.dumps(payload), "")

    def _handle_run(self, words: list[str]) -> subprocess.CompletedProcess:
        name = words[words.index("--name") + 1]
        if "--rm" in words:
            return subprocess.CompletedProcess(words, 0, "", "")
        if ("container", name) in self.objects:
            return subprocess.CompletedProcess(words, 125, "", "Conflict: name already in use")
        self.objects[("container", name)] = self._extract_labels(words)
        if name in self.partial_create_fail:
            return subprocess.CompletedProcess(words, 125, "", "OCI start error after create")
        return subprocess.CompletedProcess(words, 0, "cid\n", "")

    def _remove_object(
        self, words: list[str], kind: str, target: str
    ) -> subprocess.CompletedProcess:
        self.objects.pop((kind, target), None)
        self.removed.append((kind, target))
        return subprocess.CompletedProcess(words, 0, target, "")

    def _handle_create(
        self, words: list[str], kind: str, target: str
    ) -> subprocess.CompletedProcess:
        exists_clash = kind == "network" and ("network", target) in self.objects
        if (kind, target) in self.fail_on or exists_clash:
            err = self.fail_on.get((kind, target), f"{kind} create failed")
            return subprocess.CompletedProcess(words, 1, "", err)
        self.objects[(kind, target)] = self._extract_labels(words)
        return subprocess.CompletedProcess(words, 0, "ok-id\n", "")

    def run(self, argv, **_kwargs) -> subprocess.CompletedProcess:
        words = [str(w) for w in argv]
        assert words[0] == "docker"
        if len(words) == 4 and words[2] == "inspect":
            return self._inspect(words[1], words[3])
        assert _throwaway_overlay(self.request, words), f"guard rejected: {words!r}"
        verb = words[1]
        if verb == "build":
            return self._handle_create(words, "image", words[words.index("-t") + 1])
        if verb == "network" and words[2] == "create":
            return self._handle_create(words, "network", words[-1])
        if verb == "run":
            return self._handle_run(words)
        rm_kinds = {("rm",): "container", ("network", "rm"): "network", ("image", "rm"): "image"}
        for prefix, kind in rm_kinds.items():
            if tuple(words[1 : 1 + len(prefix)]) == prefix:
                return self._remove_object(words, kind, words[-1])
        raise AssertionError(f"unexpected docker call: {words!r}")


def _prepare_cleanup_lease(tmp_path: Path, monkeypatch) -> tuple[OverlayFixtureLease, str]:
    monkeypatch.setenv("RAGON_OVERLAY_LIVE", "1")
    owned_root = (tmp_path / "run-home").resolve()
    owned_root.mkdir(exist_ok=True)
    _configure_local_docker_env(owned_root, monkeypatch)
    ragon_bin = tmp_path / "bin" / "ragon"
    ragon_bin.parent.mkdir(exist_ok=True)
    ragon_bin.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    ragon_bin.chmod(0o755)
    owner_token = "11112222333344445555666677778888"
    lease = OverlayFixtureLease.create(
        run_id="ragon-overlay-test-89abcdef",
        owned_root=owned_root,
        ragon_binary=ragon_bin.resolve(),
        owner_token=owner_token,
    )
    monkeypatch.setattr(control_module, "SERVER_CONTAINER", lease.server_container)
    monkeypatch.setattr(control_module, "CONTROL_NETWORK", lease.run_id)
    monkeypatch.setattr(control_module, "CONTROL_ADDRESS", SERVER_ADDRESS)
    return lease, owner_token


@pytest.mark.overlay_containers
def test_overlay_cleanup_preserves_preexisting_resources_on_image_or_network_failure(
    request, tmp_path, monkeypatch
):
    """Pre-existing images, networks and containers survive failed image or network setup."""
    lease, owner_token = _prepare_cleanup_lease(tmp_path, monkeypatch)
    foreign_labels = {THROWAWAY_OVERLAY_OWNER_LABEL: "99999999999999999999999999999999"}

    # 1. Pre-existing peer image + network + container: image collision aborts, nothing removed.
    fake = _FakeOverlayDocker(request)
    fake.objects[("image", lease.peer_image)] = foreign_labels
    fake.objects[("network", lease.run_id)] = foreign_labels
    fake.objects[("container", lease.server_container)] = foreign_labels
    monkeypatch.setattr(subprocess, "run", fake.run)
    with register_overlay_fixture(request, lease):
        res = _OverlayResources(lease=lease, owner_token=owner_token)
        with pytest.raises(AssertionError, match="pre-existing overlay image"):
            try:
                _build_peer_image(res)
            finally:
                _teardown_overlay(res)
    assert fake.removed == []
    assert ("image", lease.peer_image) in fake.objects
    assert ("network", lease.run_id) in fake.objects
    assert ("container", lease.server_container) in fake.objects

    # 2. Image builds, then network creation fails while matching foreign containers exist:
    # only this run's peer image is removed; foreign containers survive.
    fake = _FakeOverlayDocker(request)
    fake.fail_on[("network", lease.run_id)] = "subnet conflict"
    for survivor in (lease.server_container, lease.node_container, lease.laptop_container):
        fake.objects[("container", survivor)] = foreign_labels
    monkeypatch.setattr(subprocess, "run", fake.run)
    with register_overlay_fixture(request, lease):
        res = _OverlayResources(lease=lease, owner_token=owner_token)
        with pytest.raises(AssertionError, match="docker network"):
            try:
                _build_peer_image(res)
                _create_overlay_network(res)
            finally:
                _teardown_overlay(res)
    assert fake.removed == [("image", lease.peer_image)]
    for survivor in (lease.server_container, lease.node_container, lease.laptop_container):
        assert ("container", survivor) in fake.objects


@pytest.mark.overlay_containers
def test_overlay_cleanup_handles_container_collision_and_owned_partial_start(
    request, tmp_path, monkeypatch
):
    """Colliding foreign containers survive teardown; owned half-started containers are cleaned."""
    lease, owner_token = _prepare_cleanup_lease(tmp_path, monkeypatch)
    foreign_labels = {THROWAWAY_OVERLAY_OWNER_LABEL: "99999999999999999999999999999999"}

    # 1. Server starts, then node collides with a pre-existing container (and laptop pre-exists):
    # server, network and image are cleaned up; pre-existing node and laptop survive.
    fake = _FakeOverlayDocker(request)
    fake.objects[("container", lease.node_container)] = foreign_labels
    fake.objects[("container", lease.laptop_container)] = {}
    monkeypatch.setattr(subprocess, "run", fake.run)
    with register_overlay_fixture(request, lease):
        res = _OverlayResources(lease=lease, owner_token=owner_token)
        with pytest.raises(AssertionError, match="pre-existing overlay container"):
            try:
                _build_peer_image(res)
                _create_overlay_network(res)
                _start_control_plane_container(res)
                _machine(lease.node_container, "ragon-node", res)
            finally:
                _teardown_overlay(res)
    assert fake.removed == [
        ("container", lease.server_container),
        ("network", lease.run_id),
        ("image", lease.peer_image),
    ]
    assert ("container", lease.node_container) in fake.objects
    assert ("container", lease.laptop_container) in fake.objects

    # 2. Partial container start: Docker creates `node` carrying this run's owner label and then
    # exits 125; teardown removes the half-started owned `node` while sparing foreign `laptop`.
    fake = _FakeOverlayDocker(request)
    fake.partial_create_fail.add(lease.node_container)
    fake.objects[("container", lease.laptop_container)] = foreign_labels
    monkeypatch.setattr(subprocess, "run", fake.run)
    with register_overlay_fixture(request, lease):
        res = _OverlayResources(lease=lease, owner_token=owner_token)
        with pytest.raises(AssertionError, match="docker run"):
            try:
                _build_peer_image(res)
                _create_overlay_network(res)
                _start_control_plane_container(res)
                _machine(lease.node_container, "ragon-node", res)
            finally:
                _teardown_overlay(res)
    assert fake.removed == [
        ("container", lease.node_container),
        ("container", lease.server_container),
        ("network", lease.run_id),
        ("image", lease.peer_image),
    ]
    assert list(fake.objects) == [("container", lease.laptop_container)]


@pytest.mark.overlay_containers
@pytest.mark.skipif(
    os.environ.get("RAGON_OVERLAY_LIVE") != "1",
    reason="needs Docker, /dev/net/tun and checkout-built ragon: set RAGON_OVERLAY_LIVE=1",
)
def test_a_revoked_client_cannot_reach_the_node_over_the_overlay(overlay):
    """Join via `ragon node remote join --code`, ping both ways, `remote revoke`, and ping fails."""
    resources = overlay
    lease = resources.lease
    node, laptop = lease.node_container, lease.laptop_container
    owned_root = lease.owned_roots[0]
    control = control_module.RemoteControlPlane

    node_id = str(uuid.uuid4())
    node_peer = RemoteSettings.node_peer_name(node_id)
    node_name = RemoteSettings.overlay_name(node_id)
    laptop_name = f"{CLIENT_PEER}.{OVERLAY_DOMAIN}"

    node_config = owned_root / ".config" / "dreamference"
    node_config.mkdir(parents=True, exist_ok=True)
    (node_config / "node-id").write_text(node_id + "\n", encoding="utf-8")

    token = _bootstrap_control_plane(resources, node_peer, node_name)
    _start_node_peer(resources, node_id, token)
    join_output = _join_laptop_via_cli(resources)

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
