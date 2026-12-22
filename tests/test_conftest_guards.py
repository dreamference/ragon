"""The suite is offline by construction (AGENTS.md): the guards of conftest.py, tested as rules."""

import os
import pathlib
import socket
import subprocess

import pytest
from conftest import INSTALLED_BINARY_DIRS, MODEL_SERVER_PORTS, REAL_HOME, _installed_binary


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


def _sample_night_systemd_lease(owned_root: pathlib.Path):
    from conftest import THROWAWAY_NIGHT_SYSTEMD_PREFIX, NightSystemdFixtureLease

    return NightSystemdFixtureLease.create(
        run_id=f"{THROWAWAY_NIGHT_SYSTEMD_PREFIX}0123456789ab",
        owned_root=owned_root,
        allowed_ro_mounts=("/usr:/usr:ro", "/etc/dbus-1:/etc/dbus-1:ro"),
        owner_token="0123456789abcdef0123456789abcdef",
    )


def test_night_systemd_docker_is_denied_without_marker_and_opt_in(request, tmp_path, monkeypatch):
    from conftest import (
        NIGHT_SYSTEMD_CONTAINER_ENV,
        NightSystemdFixtureLease,
        _throwaway_night_systemd,
        register_night_systemd_fixture,
    )

    owned = (tmp_path / "owned").resolve()
    owned.mkdir()
    lease = _sample_night_systemd_lease(owned)
    monkeypatch.setenv(NIGHT_SYSTEMD_CONTAINER_ENV, "1")
    with (
        pytest.raises(AssertionError, match="night_systemd_container"),
        register_night_systemd_fixture(request, lease),
    ):
        pass
    assert not _throwaway_night_systemd(request, ["docker", "rm", "-f", lease.container])
    assert isinstance(lease, NightSystemdFixtureLease)


@pytest.mark.night_systemd_container
def test_night_systemd_lease_binds_exact_run_resources_and_local_dockerd(
    request, tmp_path, monkeypatch
):
    from conftest import (
        CHECKOUT,
        NIGHT_SYSTEMD_CONTAINER_ENV,
        THROWAWAY_NIGHT_SYSTEMD_PREFIX,
        NightSystemdFixtureLease,
        _check_night_systemd_docker_daemon,
        _throwaway_night_systemd,
        register_night_systemd_fixture,
    )

    owned = (tmp_path / "owned").resolve()
    owned.mkdir()
    sibling = (tmp_path / "sibling").resolve()
    sibling.mkdir()
    monkeypatch.setenv("HOME", str(owned))
    lease = _sample_night_systemd_lease(owned)
    other_id = f"{THROWAWAY_NIGHT_SYSTEMD_PREFIX}fedcba987654"

    # Marked, opt-in off: lease registration and Docker actions stay denied.
    monkeypatch.delenv(NIGHT_SYSTEMD_CONTAINER_ENV, raising=False)
    with (
        pytest.raises(AssertionError, match=NIGHT_SYSTEMD_CONTAINER_ENV),
        register_night_systemd_fixture(request, lease),
    ):
        pass

    monkeypatch.setenv(NIGHT_SYSTEMD_CONTAINER_ENV, "1")
    # Marked + opted-in, before lease registration: still denied.
    assert not _throwaway_night_systemd(request, ["docker", "rm", "-f", lease.container])

    # Invalid owned_roots (REAL_HOME, checkout, session basetemp) are rejected at registration.
    basetemp = request.config._tmp_path_factory.getbasetemp().resolve()
    for bad_root in (pathlib.Path(REAL_HOME).resolve(), pathlib.Path(CHECKOUT).resolve(), basetemp):
        bad_lease = NightSystemdFixtureLease.create(
            run_id=lease.run_id,
            owned_root=bad_root,
            allowed_ro_mounts=lease.allowed_ro_mounts,
            owner_token="0123456789abcdef0123456789abcdef",
        )
        with (
            pytest.raises(AssertionError, match="owned_root"),
            register_night_systemd_fixture(request, bad_lease),
        ):
            pass

    with register_night_systemd_fixture(request, lease):
        assert _throwaway_night_systemd(
            request,
            ["docker", "import", "--change", f"LABEL {lease.owner_label}", "-", lease.image],
        )
        valid_run = [
            "docker",
            "run",
            "-d",
            "--name",
            lease.container,
            "--network",
            "none",
            "--pull",
            "never",
            "--cgroupns",
            "private",
            "--cap-add",
            "SYS_ADMIN",
            "--security-opt",
            "apparmor=unconfined",
            "--label",
            lease.owner_label,
            "-v",
            "/usr:/usr:ro",
            "-v",
            f"{owned}/work:/work:rw",
            lease.image,
            "/bin/sh",
            "-c",
            "true",
        ]
        assert _throwaway_night_systemd(request, valid_run)
        assert _throwaway_night_systemd(
            request, ["docker", "exec", lease.container, "systemctl", "--user", "list-timers"]
        )
        assert _throwaway_night_systemd(request, ["docker", "rm", "-f", lease.container])
        assert _throwaway_night_systemd(request, ["docker", "rmi", "-f", lease.image])

        # Another run's resources, mixed-run targets, network!=none, unapproved mounts, and
        # remote/non-local Docker daemon overrides are all denied.
        assert not _throwaway_night_systemd(request, ["docker", "rm", "-f", other_id])
        assert not _throwaway_night_systemd(
            request, ["docker", "rm", "-f", lease.container, other_id]
        )
        assert not _throwaway_night_systemd(request, ["docker", "rmi", "-f", f"{other_id}:latest"])
        assert not _throwaway_night_systemd(
            request, ["docker", "exec", other_id, "systemctl", "--user", "status"]
        )
        bridge_run = [w if w != "none" else "bridge" for w in valid_run]
        assert not _throwaway_night_systemd(request, bridge_run)
        sibling_mount_run = [
            w if w != f"{owned}/work:/work:rw" else f"{sibling}:/work:rw" for w in valid_run
        ]
        assert not _throwaway_night_systemd(request, sibling_mount_run)
        with pytest.raises(AssertionError, match="local docker daemon"):
            _check_night_systemd_docker_daemon(
                request,
                "docker",
                ["docker", "-H", "tcp://127.0.0.1:2375", "info"],
            )
        with pytest.raises(AssertionError, match="local docker daemon"):
            _check_night_systemd_docker_daemon(
                request,
                "docker",
                ["docker", "info"],
                {"HOME": str(owned), "DOCKER_HOST": "tcp://127.0.0.1:2375"},
            )
        with pytest.raises(AssertionError, match="local docker daemon"):
            _check_night_systemd_docker_daemon(
                request,
                "docker",
                ["docker", "info"],
                {"HOME": str(sibling)},
            )

    # After the lease context exits, the same Docker command is denied again.
    assert not _throwaway_night_systemd(request, ["docker", "rm", "-f", lease.container])
