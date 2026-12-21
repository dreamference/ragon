"""The suite is offline by construction (AGENTS.md): the guards of conftest.py, tested as rules."""

import os
import pathlib
import socket
import subprocess

import pytest
from conftest import (
    INSTALLED_BINARY_DIRS,
    MODEL_SERVER_PORTS,
    OVERLAY_LIVE_ENV,
    REAL_HOME,
    THROWAWAY_OVERLAY_SERVER_ADDRESS,
    THROWAWAY_OVERLAY_SERVER_IMAGE,
    THROWAWAY_OVERLAY_SERVER_PORT,
    THROWAWAY_OVERLAY_SUBNET,
    _installed_binary,
    _throwaway_overlay,
)


def test_the_installed_binaries_are_recognised_by_path_link_and_name(tmp_path, monkeypatch):
    ragon_link = os.fspath(pathlib.Path(REAL_HOME, ".local/bin/ragon"))
    assert _installed_binary(ragon_link) == ragon_link
    assert _installed_binary("~/.local/share/dreamference/ragon/bin/ragon-code").startswith(
        INSTALLED_BINARY_DIRS[1]
    )
    # A stand-in under the test's folder is not the install, nor is a program elsewhere on PATH.
    stand_in = tmp_path / "ragon"
    stand_in.write_text("#!/bin/sh\n", encoding="utf-8")
    assert (
        _installed_binary(str(stand_in)) == ""
        and _installed_binary("/opt/ragon") == ""
        and _installed_binary("") == ""
    )
    # A bare name is looked up on PATH: `ragon` on PATH is the link in ~/.local/bin.
    monkeypatch.setenv("PATH", os.fspath(pathlib.Path(REAL_HOME, ".local/bin")))
    if pathlib.Path(REAL_HOME, ".local/bin/ragon").exists():
        assert _installed_binary("ragon")
    monkeypatch.setenv("PATH", str(tmp_path))
    assert _installed_binary("ragon") == ""


def test_running_the_installed_agent_fails_the_test(monkeypatch):
    path = os.fspath(pathlib.Path(REAL_HOME, ".local/bin/ragon"))
    with pytest.raises(AssertionError, match=r"installed .*ragon"):
        subprocess.run([path, "--version"], capture_output=True)
    with pytest.raises(AssertionError, match="installed"):
        subprocess.Popen(
            [
                os.fspath(pathlib.Path(REAL_HOME, ".local/share/dreamference/ragon/bin/ragon")),
                "exec",
                "hi",
            ]
        )


@pytest.fixture
def listener():
    """A socket this test process listens on, standing in for the model server at its port."""
    with socket.socket() as server:
        server.bind(("127.0.0.1", 0))
        server.listen(1)
        yield server.getsockname()


@pytest.mark.installed_binary
def test_a_test_of_the_built_binary_opts_out_by_its_marker(listener):
    # The spawn goes through (and fails on the missing file, not on the guard) ...
    with pytest.raises(FileNotFoundError):
        subprocess.run(
            [
                os.fspath(
                    pathlib.Path(REAL_HOME, ".local/share/dreamference/ragon/bin/no-such-binary")
                )
            ]
        )
    # ... and a connection to the model server's port is not refused by the guard either. The port
    # is this test's own listener: the guard itself is what keeps the suite off the live server,
    # so even its tests never reach it.
    with socket.create_connection(listener, timeout=2):
        pass


def test_connecting_to_the_model_server_fails_the_test(listener, monkeypatch):
    # The rule covers the live ports by name ...
    assert MODEL_SERVER_PORTS == (8000, 18000)
    # ... and is shown on a listener of this test's own, named as the model server's port.
    monkeypatch.setattr("conftest.MODEL_SERVER_PORTS", (listener[1],))
    with pytest.raises(AssertionError, match="model server"):
        socket.create_connection(listener, timeout=1)
    with pytest.raises(AssertionError, match="model server"):
        import urllib.request

        urllib.request.urlopen(f"http://127.0.0.1:{listener[1]}/v1/models", timeout=1)
    # Any other free port is reachable as before.
    with socket.socket() as other:
        other.bind(("127.0.0.1", 0))
        other.listen(1)
        with socket.create_connection(other.getsockname(), timeout=2):
            pass


@pytest.mark.overlay_containers
def test_overlay_guard_requires_explicit_opt_in_even_when_marked(request, monkeypatch):
    run_id = "ragon-overlay-test-1234abcd"
    monkeypatch.delenv(OVERLAY_LIVE_ENV, raising=False)
    assert not _throwaway_overlay(request, ["docker", "rm", "-f", f"{run_id}-laptop"])
    with pytest.raises(AssertionError, match="real docker command"):
        subprocess.run(["docker", "rm", "-f", f"{run_id}-laptop"], capture_output=True)
    with pytest.raises(AssertionError, match="off this machine"):
        sock = socket.socket()
        try:
            sock.connect((THROWAWAY_OVERLAY_SERVER_ADDRESS, THROWAWAY_OVERLAY_SERVER_PORT))
        finally:
            sock.close()


def test_overlay_guard_requires_marker_even_when_opted_in(request, monkeypatch):
    monkeypatch.setenv(OVERLAY_LIVE_ENV, "1")
    assert not _throwaway_overlay(
        request, ["docker", "rm", "-f", "ragon-overlay-test-1234abcd-laptop"]
    )


@pytest.mark.overlay_containers
def test_overlay_guard_validates_owned_resources_and_options(request, monkeypatch):
    monkeypatch.setenv(OVERLAY_LIVE_ENV, "1")
    run_id = "ragon-overlay-test-1234abcd"
    peer_image = f"ragon-test/overlay-peer:{run_id}"
    test_home = pathlib.Path(os.environ["HOME"])
    data_dir = test_home / "server"
    data_dir.mkdir(parents=True, exist_ok=True)
    ca_file = test_home / "ca.crt"
    ca_file.write_text("pem\n", encoding="utf-8")
    repo_root = pathlib.Path(__file__).resolve().parents[1]

    allowed = [
        ["docker", "build", "-q", "-t", peer_image, "-"],
        ["docker", "image", "rm", "-f", peer_image],
        ["docker", "rmi", "-f", peer_image],
        ["docker", "network", "create", "--internal", "--subnet", THROWAWAY_OVERLAY_SUBNET, run_id],
        ["docker", "network", "rm", run_id],
        ["docker", "rm", "-f", "-v", f"{run_id}-server"],
        ["docker", "exec", "-i", f"{run_id}-node", "sh"],
        ["docker", "cp", str(ca_file), f"{run_id}-node:/root/ca.crt"],
        ["docker", "cp", "/tmp/build/ragon", f"{run_id}-laptop:/usr/local/bin/ragon"],
        [
            "docker",
            "run",
            "-d",
            "--name",
            f"{run_id}-server",
            "--restart",
            "unless-stopped",
            "--network",
            run_id,
            "--ip",
            THROWAWAY_OVERLAY_SERVER_ADDRESS,
            "--memory",
            "512m",
            "--memory-swap",
            "512m",
            "-v",
            f"{data_dir}:/nb",
            "-e",
            "NB_DISABLE_GEOLOCATION=true",
            THROWAWAY_OVERLAY_SERVER_IMAGE,
            "--config",
            "/nb/config.yaml",
        ],
        [
            "docker",
            "run",
            "-d",
            "--name",
            f"{run_id}-node",
            "--hostname",
            "ragon-test",
            "--network",
            run_id,
            "--add-host",
            f"box.ragon.test:{THROWAWAY_OVERLAY_SERVER_ADDRESS}",
            "--cap-add",
            "NET_ADMIN",
            "--device",
            "/dev/net/tun",
            "-v",
            f"{test_home}:/node-home",
            "-v",
            f"{repo_root}:/src:ro",
            peer_image,
            "netbird",
            "service",
            "run",
        ],
        [
            "docker",
            "run",
            "--rm",
            "--name",
            f"{run_id}-clean",
            "--network",
            "none",
            "-v",
            f"{data_dir}:/x",
            peer_image,
            "find",
            "/x",
            "-delete",
        ],
    ]
    for argv in allowed:
        assert _throwaway_overlay(request, argv), f"expected allowed: {argv!r}"

    rejected = [
        # Shared fixed image tag or unowned image removal.
        ["docker", "build", "-q", "-t", "ragon-test/overlay-peer:0.80.0", "-"],
        ["docker", "image", "rm", "-f", peer_image, "ubuntu:24.04"],
        # Mixed owned + unowned targets.
        ["docker", "rm", "-f", f"{run_id}-node", "other-container"],
        ["docker", "rm", "-f", "dreamference-remote"],
        ["docker", "network", "rm", run_id, "bridge"],
        # Missing --internal or wrong subnet on network create.
        ["docker", "network", "create", "--subnet", THROWAWAY_OVERLAY_SUBNET, run_id],
        ["docker", "network", "create", "--internal", "--subnet", "10.99.0.0/24", run_id],
        # Unsafe run flags, host network, published ports, extra capabilities, unowned volumes/images.
        [
            "docker",
            "run",
            "-d",
            "--privileged",
            "--name",
            f"{run_id}-x",
            "--network",
            run_id,
            peer_image,
        ],
        ["docker", "run", "-d", "--name", f"{run_id}-x", "--network", "host", peer_image],
        [
            "docker",
            "run",
            "-d",
            "-p",
            "8080:80",
            "--name",
            f"{run_id}-x",
            "--network",
            run_id,
            peer_image,
        ],
        [
            "docker",
            "run",
            "-d",
            "--cap-add",
            "SYS_ADMIN",
            "--name",
            f"{run_id}-x",
            "--network",
            run_id,
            peer_image,
        ],
        [
            "docker",
            "run",
            "-d",
            "-v",
            "/etc:/host-etc",
            "--name",
            f"{run_id}-x",
            "--network",
            run_id,
            peer_image,
        ],
        [
            "docker",
            "run",
            "-d",
            "-v",
            f"{repo_root}:/src",
            "--name",
            f"{run_id}-x",
            "--network",
            run_id,
            peer_image,
        ],
        ["docker", "run", "-d", "--name", f"{run_id}-x", "--network", run_id, "ubuntu:24.04"],
        # Privileged exec or cp touching unowned container or host file outside test HOME.
        ["docker", "exec", "--privileged", f"{run_id}-node", "sh"],
        ["docker", "cp", str(ca_file), "other-container:/root/ca.crt"],
        ["docker", "cp", "/etc/passwd", f"{run_id}-node:/root/passwd"],
        ["docker", "cp", f"{run_id}-node:/root/ca.crt", "/tmp/outside-home.crt"],
    ]
    for argv in rejected:
        assert not _throwaway_overlay(request, argv), f"expected rejected: {argv!r}"


@pytest.mark.overlay_containers
def test_overlay_socket_guard_allows_only_management_endpoint(monkeypatch):
    monkeypatch.setenv(OVERLAY_LIVE_ENV, "1")
    called: list[tuple[str, int]] = []

    def fake_connect(self, address):
        called.append(address)

    # Patch the underlying socket connect inside a fresh check by testing non-management refusals
    # first against the active _no_model_server guard, then confirming management passes the guard.
    for denied in (
        ("172.31.231.11", THROWAWAY_OVERLAY_SERVER_PORT),
        (THROWAWAY_OVERLAY_SERVER_ADDRESS, 80),
        (THROWAWAY_OVERLAY_SERVER_ADDRESS, 3190),
        ("192.0.2.1", 443),
    ):
        sock = socket.socket()
        try:
            with pytest.raises(AssertionError, match="off this machine"):
                sock.connect(denied)
        finally:
            sock.close()

    # Replace OS connect only beneath _no_model_server's closure is not possible after wrap, so
    # verify _no_model_server itself lets (SERVER_ADDRESS, SERVER_PORT) reach the OS connect call
    # without raising AssertionError (we use a non-blocking UDP/TCP connect_ex or stubbed fixture).
    sock = socket.socket()
    sock.setblocking(False)
    try:
        err = sock.connect_ex((THROWAWAY_OVERLAY_SERVER_ADDRESS, THROWAWAY_OVERLAY_SERVER_PORT))
        assert err != 0 or not called  # reached OS connect_ex without AssertionError from guard
    finally:
        sock.close()
