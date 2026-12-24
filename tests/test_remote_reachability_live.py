"""Opt-in product test with two real NetBird peers and the pinned combined server.

Run on Linux with bubblewrap, iproute2, util-linux, curl, openssl and /dev/net/tun.
Set RAGON_REMOTE_REACHABILITY_BIN_DIR to a directory with the pinned NetBird
client (netbird) and combined server (netbird-server) executables. The test
creates its own network and PID namespaces. It needs no Docker or host VPN.
"""

import base64
import contextlib
import io
import json
import os
import secrets
import subprocess
import sys
import time
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Final, NamedTuple

import pytest

from dreamference.cli import main
from dreamference.remote import RemoteControlPlane, RemoteSettings
from dreamference.remote.remote_box import RemoteBox
from dreamference.remote.remote_certificate_authority import RemoteCertificateAuthority
from dreamference.remote.remote_settings import NETBIRD_VERSION, OVERLAY_DOMAIN
from dreamference.remote.remote_tunnel import RemoteTunnel

BIN_ENV: Final[str] = "RAGON_REMOTE_REACHABILITY_BIN_DIR"
BOX: Final[str] = "management.test"
NODE: Final[str] = "ragon-7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"
LAPTOP: Final[str] = "laptop"
FQDN: Final[str] = f"{NODE}.{OVERLAY_DOMAIN}"
ROOT: Final[Path] = Path("/run/reachability")
NODE_BODY: Final[str] = "disposable node web endpoint"


class _Peer(NamedTuple):
    namespace: tuple[str, ...]
    command: tuple[str, ...]
    daemon: subprocess.Popen


def test_netbird_peer_and_node_reachability(tmp_path):
    """Run the live check only with explicitly supplied, local NetBird executables."""
    if not os.environ.get(BIN_ENV):
        pytest.skip(f"set {BIN_ENV} to run the isolated NetBird check")
    binary_dir = Path(os.environ[BIN_ENV]).resolve()
    for name in ("netbird", "netbird-server"):
        assert (binary_dir / name).is_file()
        assert os.access(binary_dir / name, os.X_OK)
    home = tmp_path / "home"
    home.mkdir()
    hosts = tmp_path / "hosts"
    hosts.write_text(f"127.0.0.1 localhost\n192.0.2.1 {BOX}\n", encoding="utf-8")
    checkout = Path(__file__).resolve().parents[1]
    result = subprocess.run(
        [
            "bwrap",
            "--unshare-all",
            "--unshare-user",
            "--die-with-parent",
            "--uid", "0",
            "--gid", "0",
            "--cap-add", "CAP_SYS_ADMIN",
            "--cap-add", "CAP_NET_ADMIN",
            "--cap-add", "CAP_NET_BIND_SERVICE",
            "--cap-add", "CAP_NET_RAW",
            "--hostname", "reachability-test",
            "--ro-bind", "/", "/",
            "--proc", "/proc",
            "--dev", "/dev",
            "--dir", "/dev/net",
            "--dev-bind", "/dev/net/tun", "/dev/net/tun",
            "--tmpfs", "/run",
            "--bind", str(tmp_path), str(ROOT),
            "--ro-bind", str(hosts), "/etc/hosts",
            "--ro-bind", str(binary_dir), "/run/netbird-bin",
            "--clearenv",
            "--setenv", "PATH", "/usr/sbin:/usr/bin:/sbin:/bin",
            "--setenv", "HOME", str(ROOT / "home"),
            "--setenv", "TMPDIR", str(ROOT),
            "--setenv", "PYTHONPATH", str(checkout),
            "--setenv", "PYTHONDONTWRITEBYTECODE", "1",
            "--",
            sys.executable, __file__, str(Path("/proc/self/ns/net").readlink()),
        ],
        capture_output=True,
        text=True,
        timeout=210,
        check=False,
    )  # fmt: skip
    assert result.returncode == 0, result.stderr[-4000:]


def _run(*args: str, env: dict[str, str] | None = None, check=True):
    # Report the command name and status only. Setup arguments and logs can contain credentials.
    result = subprocess.run(args, env=env, capture_output=True, text=True, timeout=18, check=False)
    if check:
        assert result.returncode == 0, f"{Path(args[0]).name} exited {result.returncode}"
    return result


@contextlib.contextmanager
def _process(
    *args: str, env: dict[str, str] | None = None, log: str | None = None
) -> Iterator[subprocess.Popen]:
    with contextlib.ExitStack() as stack:
        output = stack.enter_context((ROOT / log).open("w")) if log else subprocess.DEVNULL
        process = subprocess.Popen(args, env=env, stdout=output, stderr=output)
    try:
        yield process
    finally:
        if process.poll() is None:
            process.terminate()
            try:
                process.wait(timeout=8)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=8)


def _until(predicate: Callable[[], bool], failure: str, seconds: int = 35) -> None:
    deadline = time.monotonic() + seconds
    while not predicate():
        assert time.monotonic() < deadline, failure
        time.sleep(0.25)


def _network() -> None:
    _run("ip", "link", "set", "lo", "up")
    _run("ip", "link", "add", "underlay", "type", "bridge")
    _run("ip", "address", "add", "192.0.2.1/24", "dev", "underlay")
    _run("ip", "link", "set", "underlay", "up")


@contextlib.contextmanager
def _peer(name: str, address: str, setup_key: str) -> Iterator[_Peer]:
    state = ROOT / name
    state.mkdir()
    env = {
        **os.environ,
        "NB_STATE_DIR": str(state),
        "SSL_CERT_FILE": str(RemoteCertificateAuthority.ca_certificate()),
        "NB_WG_KERNEL_DISABLED": "true",
        "NB_DISABLE_EBPF_WG_PROXY": "true",
    }
    client = ("/run/netbird-bin/netbird", "--daemon-addr", f"unix://{state}/daemon.sock")
    with _process(
        "unshare", "--net", "--", *client, "service", "run", "--log-file", "console",
        env=env, log=f"{name}.log",
    ) as daemon:  # fmt: skip
        _until(lambda: (state / "daemon.sock").is_socket(), f"{name} daemon did not start")
        network = ("nsenter", "--net", "-t", str(daemon.pid), "--")
        _run("ip", "link", "add", address, "type", "veth", "peer", "name", "eth0")
        _run("ip", "link", "set", "eth0", "netns", str(daemon.pid))
        _run("ip", "link", "set", address, "master", "underlay")
        _run("ip", "link", "set", address, "up")
        _run(*network, "ip", "link", "set", "lo", "up")
        _run(*network, "ip", "address", "add", f"192.0.2.{address[1:]}/24", "dev", "eth0")
        _run(*network, "ip", "link", "set", "eth0", "up")
        key_file = state / "setup-key"
        key_file.touch(mode=0o600)
        try:
            key_file.write_text(setup_key, encoding="utf-8")
            _run(
                *network, *client, "up", "--management-url", f"https://{BOX}",
                "--setup-key-file", str(key_file), "--hostname", name, "--disable-dns", env=env,
            )  # fmt: skip
        finally:
            key_file.unlink()
        yield _Peer(network, (*network, *client), daemon)


def _server_config() -> Path:
    assert RemoteCertificateAuthority.ensure(BOX)
    issued = RemoteCertificateAuthority.issue("control-plane", [BOX])
    assert issued is not None
    secret = secrets.token_urlsafe(32)
    store_key = base64.b64encode(secrets.token_bytes(32)).decode()
    RemoteControlPlane.write_files(
        BOX, secret, store_key, issued[0].read_text(), issued[1].read_text()
    )
    config_path = RemoteSettings.path("server", "config.yaml")
    config = config_path.read_text(encoding="utf-8")
    # Use the combined server's embedded relay and STUN inside the isolated underlay.
    prefix, trailing = config.split("  stuns:\n", 1)
    config_path.write_text(
        (prefix + "  auth:\n" + trailing.split("  auth:\n", 1)[1]).replace(
            "/nb/", f"{config_path.parent}/"
        ),
        encoding="utf-8",
    )
    return config_path


def _admin(command: str) -> str:
    output = io.StringIO()
    with contextlib.redirect_stdout(output), pytest.raises(SystemExit) as exited:
        main(["remote", command])
    assert exited.value.code == 0, f"remote {command} failed"
    return output.getvalue()


def _admin_peer(connected: int, name: str, expected: str) -> bool:
    if f"2 enrolled, {connected} connected" not in _admin("status"):
        return False
    return any(
        line.split()[0] == name and expected in line
        for line in _admin("peers").splitlines()
        if line.strip()
    )


def _netbird_status(device: _Peer) -> str:
    return _run(*device.command, "status", "--json").stdout


def _client_node(status: dict) -> dict:
    assert status["management"]["connected"] is True, "laptop lost management"
    peers = status["peers"]["details"] or []
    return next((peer for peer in peers if peer["fqdn"] == FQDN), {})


def _probe(device: _Peer, node_ip: str):
    return _run(
        *device.namespace, "curl", "--silent", "--noproxy", "*", "--connect-timeout", "2",
        "--max-time", "3", "--resolve", f"{FQDN}:3100:{node_ip}",
        "--write-out", "%{time_connect}", f"http://{FQDN}:3100/node-health",
        check=False,
    )  # fmt: skip


def _assert_client_offline(report: str, device: _Peer, node_ip: str) -> None:
    assert _client_node(json.loads(report)).get("status") != "Connected", (
        "laptop still reports the stopped node connected"
    )
    probe = _probe(device, node_ip)
    assert probe.returncode in (7, 28) and probe.stdout == "0.000000", (
        "laptop did not fail to connect to the stopped node"
    )


def _assert_admin_offline(seconds: int = 35) -> None:
    _until(
        lambda: _admin_peer(1, NODE, "last seen"),
        "admin still reports the stopped node connected",
        seconds=seconds,
    )


def _assert_stale_management_fails(snapshot: list[dict]) -> None:
    # Replay the real pre-stop management response at the REST boundary.
    request = RemoteControlPlane._request

    def stale_peers(dns_name, method, path, *args, **kwargs):
        if (method, path) == ("GET", "/api/peers"):
            return 200, snapshot
        return request(dns_name, method, path, *args, **kwargs)

    with pytest.MonkeyPatch.context() as broken:
        broken.setattr(RemoteControlPlane, "_request", staticmethod(stale_peers))
        with pytest.raises(AssertionError, match="admin still reports the stopped node"):
            _assert_admin_offline(seconds=0)


def _check_connection(laptop: _Peer, node: _Peer, token: str) -> None:
    _until(lambda: _admin_peer(2, NODE, "connected"), "admin did not see both joined peers")
    _until(
        lambda: bool(_client_node(json.loads(_netbird_status(laptop)))),
        "laptop did not list the node's overlay name",
    )
    node_ip = _client_node(json.loads(_netbird_status(laptop)))["netbirdIp"]
    snapshot = RemoteControlPlane.peers(BOX, token)
    assert snapshot is not None
    assert next(peer["ip"] for peer in snapshot if peer["name"] == NODE) == node_ip
    web_root = ROOT / "web"
    web_root.mkdir()
    (web_root / "node-health").write_text(NODE_BODY, encoding="utf-8")

    def reached_node() -> bool:
        probe = _probe(laptop, node_ip)
        return probe.returncode == 0 and probe.stdout.startswith(NODE_BODY)

    # Keep HTTP alive while NetBird disconnects so only the tunnel can cause the cutoff.
    with _process(
        *node.namespace, sys.executable, "-m", "http.server", "3100",
        "--bind", node_ip, "--directory", str(web_root),
    ) as http_server:  # fmt: skip
        # NetBird may connect on demand, so send traffic before asserting the client state.
        _until(reached_node, "laptop did not reach the node web endpoint")
        client_connected = _netbird_status(laptop)
        assert _client_node(json.loads(client_connected))["status"] == "Connected"
        _run(*node.command, "down")
        node.daemon.terminate()
        node.daemon.wait(timeout=8)
        _assert_admin_offline()
        _until(
            lambda: _client_node(json.loads(_netbird_status(laptop))).get("status") != "Connected",
            "laptop still reports the stopped node connected",
            seconds=65,
        )
        assert http_server.poll() is None, "node web endpoint exited"
        _assert_client_offline(_netbird_status(laptop), laptop, node_ip)
        assert RemoteControlPlane.wait_ready(BOX, seconds=0) is False

    with pytest.raises(AssertionError, match="laptop still reports the stopped node"):
        _assert_client_offline(client_connected, laptop, node_ip)
    _assert_stale_management_fails(snapshot)


def _check_overlay(token: str) -> None:
    laptop_key = RemoteControlPlane.setup_key(BOX, token, LAPTOP)
    node_key = RemoteControlPlane.setup_key(BOX, token, NODE)
    assert laptop_key and node_key
    with _peer(LAPTOP, "p3", laptop_key) as laptop, _peer(NODE, "p2", node_key) as node:
        _check_connection(laptop, node, token)


def _scenario(parent_net: str) -> None:
    assert str(Path("/proc/self/ns/net").readlink()) != parent_net
    assert _network_interfaces() == ["lo"], "expected a new network namespace"
    assert NETBIRD_VERSION in _run("/run/netbird-bin/netbird", "version").stdout.split()
    _network()
    config = _server_config()
    with _process(
        "/run/netbird-bin/netbird-server", "--config", str(config),
        env={**os.environ, "NB_SETUP_PAT_ENABLED": "true", "NB_DISABLE_GEOLOCATION": "true"},
        log="server.log",
    ) as server, pytest.MonkeyPatch.context() as seams:  # fmt: skip
        seams.setattr("dreamference.remote.remote_control_plane.CONTROL_PLANE_PORT", 443)
        seams.setattr("dreamference.remote.remote_control_plane.LOG.disabled", True)
        seams.setattr(
            RemoteBox,
            "unit_states",
            lambda *args, **kwargs: {"haproxy": "active", "relay": "active"},
        )
        seams.setattr(
            RemoteBox, "check_public_port", lambda *args: {"own": "verified", "other": "closed"}
        )
        seams.setattr(RemoteTunnel, "state", lambda: "active")
        seams.setattr(RemoteControlPlane, "running", lambda: server.poll() is None)
        ready = RemoteControlPlane.wait_ready(BOX, seconds=20)
        assert ready is True, f"server startup: management readiness {ready}, exit {server.poll()}"
        token = RemoteControlPlane.bootstrap(BOX, NODE)
        assert token
        RemoteSettings.write(
            {
                "dns_name": BOX,
                "overlay_name": FQDN,
                "overlay_domain": OVERLAY_DOMAIN,
                "node_peer": True,
            }
        )
        RemoteSettings.write_private("admin-token", token + "\n")
        _check_overlay(token)


def _network_interfaces() -> list[str]:
    """List links as seen inside the sandbox's network namespace."""
    return [link["ifname"] for link in json.loads(_run("ip", "-j", "link").stdout)]


if __name__ == "__main__":
    _scenario(sys.argv[1])
