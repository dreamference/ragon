"""The suite is offline by construction (AGENTS.md): the guards of conftest.py, tested as rules."""

import asyncio
import dataclasses
import os
import pathlib
import re
import socket
import subprocess
import sys
import tempfile
from pathlib import Path
from types import SimpleNamespace

import conftest
import pytest
from conftest import (
    INSTALLED_BINARY_DIRS,
    MODEL_SERVER_PORTS,
    OVERLAY_LIVE_ENV,
    REAL_HOME,
    THROWAWAY_OVERLAY_OWNER_LABEL,
    THROWAWAY_OVERLAY_SERVER_ADDRESS,
    THROWAWAY_OVERLAY_SERVER_IMAGE,
    THROWAWAY_OVERLAY_SERVER_PORT,
    THROWAWAY_OVERLAY_SUBNET,
    OverlayFixtureLease,
    _installed_binary,
    _throwaway_overlay,
    own_lan_address,
    reach_own_lan_address,
    register_overlay_fixture,
    write_python_standin,
)

from dreamference.vllm_server import model_gate
from dreamference.vllm_server.model_gate import GATE_DIR

_REAL_POPEN = subprocess.Popen


@pytest.mark.skipif(sys.platform == "win32", reason="directory symlinks may require privileges")
def test_home_fixture_relocates_paths_under_a_symlink(tmp_path, tmp_path_factory, monkeypatch):
    from dreamference import config

    real_home = tmp_path / "profile"
    real_home.mkdir()
    alias = tmp_path / "home"
    alias.symlink_to(real_home, target_is_directory=True)
    monkeypatch.setattr(conftest, "REAL_HOME", str(real_home))
    monkeypatch.setattr(conftest, "REAL_HOME_SPELLING", str(alias))
    monkeypatch.setattr(config, "IMPORTED_CACHE", alias / ".cache", raising=False)
    with monkeypatch.context() as nested_patch:
        conftest._isolate_home.__wrapped__(tmp_path_factory, nested_patch, [])
        moved = config.IMPORTED_CACHE
        assert moved == pathlib.Path.home() / ".cache"


@pytest.mark.skipif(sys.platform != "linux", reason="the Windows simulation runs on Linux")
def test_windows_simulation_rejects_posix_import_during_collection(
    tmp_path: pathlib.Path,
) -> None:
    """The simulation surfaces a collection error that a native Windows run would see."""
    probe = tmp_path / "test_posix_import.py"
    probe.write_text(
        "import pwd\n\ndef test_collected():\n    assert pwd.__name__ == 'pwd'\n",
        encoding="utf-8",
    )
    tests_dir = pathlib.Path(__file__).resolve().parent
    env = {
        **os.environ,
        "PYTHONPATH": os.pathsep.join(map(str, (tests_dir, tests_dir.parent))),
        "PYTEST_DISABLE_PLUGIN_AUTOLOAD": "1",
        "PYTEST_ADDOPTS": "",
    }
    env.pop("RAGON_TEST_SIMULATE_WINDOWS", None)
    args = [
        sys.executable,
        "-m",
        "pytest",
        "-p",
        "conftest",
        "--collect-only",
        "-q",
        str(probe),
    ]
    # Run away from the checkout root so -p conftest loads the tests plugin from PYTHONPATH.
    baseline = subprocess.run(
        args, cwd=tmp_path, env=env, capture_output=True, text=True, timeout=60
    )
    assert baseline.returncode == pytest.ExitCode.OK, baseline.stdout + baseline.stderr
    assert "test_posix_import.py::test_collected" in baseline.stdout

    simulated = subprocess.run(
        args,
        cwd=tmp_path,
        env={**env, "RAGON_TEST_SIMULATE_WINDOWS": "1"},
        capture_output=True,
        text=True,
        timeout=60,
    )
    output = simulated.stdout + simulated.stderr
    assert simulated.returncode == pytest.ExitCode.INTERRUPTED, output
    assert "ModuleNotFoundError: No module named 'pwd'" in output


@pytest.fixture
def windows_bash_lookup(tmp_path, monkeypatch):
    """The Windows guard on Linux: Git's bash and the one PATH finds each print their own name."""
    if sys.platform != "linux":
        pytest.skip("uses Linux stand-ins for Windows shell lookup")
    git_bash = write_python_standin(tmp_path / "git", "bash", 'print("Git bash")')
    native = tmp_path / "native"
    write_python_standin(native, "bash", 'print("normal lookup")')
    monkeypatch.setenv("PATH", str(native))
    windows = SimpleNamespace(**vars(sys))
    windows.platform = "win32"
    monkeypatch.setattr(conftest, "sys", windows)
    monkeypatch.setitem(conftest._WINDOWS_PROGRAMS, "bash", str(git_bash))


def _bash_reached_from(filename: str) -> str:
    """Which bash answers a bare `bash` that code in this file of the repository runs."""
    source = 'import subprocess\noutput = subprocess.check_output(["bash", "--version"], text=True)'
    names: dict[str, str] = {}
    path = pathlib.Path(__file__).resolve().parents[1] / filename
    exec(compile(source, str(path), "exec"), names)
    return names["output"].strip()


@pytest.mark.usefixtures("windows_bash_lookup")
def test_windows_bare_bash_mapping_only_applies_to_test_callers():
    test_output = subprocess.check_output(["bash", "--version"], text=True).strip()
    if test_output != "Git bash":
        pytest.fail(f"the test caller did not get Git bash: {test_output!r}")

    assert _bash_reached_from("dreamference/bash_probe.py") == "normal lookup"


@pytest.mark.usefixtures("windows_bash_lookup")
def test_windows_bare_bash_of_a_repository_script_is_git_bash():
    # scripts/release_asset_plan.py runs `bash -e` inside the test's own process.
    assert _bash_reached_from("scripts/bash_probe.py") == "Git bash"


@pytest.mark.usefixtures("windows_bash_lookup")
def test_windows_bare_bash_of_a_test_is_git_bash_through_asyncio():
    async def output() -> bytes:
        child = await asyncio.create_subprocess_exec("bash", stdout=asyncio.subprocess.PIPE)
        return (await child.communicate())[0]

    assert asyncio.run(output()).decode().strip() == "Git bash"


def _make_fake_checkout_ragon(directory: pathlib.Path) -> pathlib.Path:
    directory.mkdir(parents=True, exist_ok=True)
    binary = directory / "ragon"
    binary.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    binary.chmod(0o755)
    return binary.resolve()


def _make_test_lease(
    tmp_path: pathlib.Path,
    *,
    run_id: str = "ragon-overlay-test-1234abcd",
    owner_token: str = "0123456789abcdef0123456789abcdef",
) -> OverlayFixtureLease:
    owned_root = (tmp_path / "owned").resolve()
    owned_root.mkdir(parents=True, exist_ok=True)
    ragon_bin = _make_fake_checkout_ragon(tmp_path / "build-bin")
    return OverlayFixtureLease.create(
        run_id=run_id,
        owned_root=owned_root,
        ragon_binary=ragon_bin,
        owner_token=owner_token,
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


def test_running_the_installed_agent_fails_the_test():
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
def test_overlay_guard_requires_explicit_opt_in_even_when_marked(request, tmp_path, monkeypatch):
    lease = _make_test_lease(tmp_path)
    monkeypatch.delenv(OVERLAY_LIVE_ENV, raising=False)
    with (
        pytest.raises(AssertionError, match=OVERLAY_LIVE_ENV),
        register_overlay_fixture(request, lease),
    ):
        pass
    assert not _throwaway_overlay(request, ["docker", "rm", "-f", lease.laptop_container])
    with pytest.raises(AssertionError, match="real docker command"):
        subprocess.run(["docker", "rm", "-f", lease.laptop_container], capture_output=True)
    with pytest.raises(AssertionError, match="off this machine"), socket.socket() as sock:
        sock.connect((THROWAWAY_OVERLAY_SERVER_ADDRESS, THROWAWAY_OVERLAY_SERVER_PORT))


def test_overlay_guard_requires_marker_even_when_opted_in(request, tmp_path, monkeypatch):
    lease = _make_test_lease(tmp_path)
    monkeypatch.setenv(OVERLAY_LIVE_ENV, "1")
    with (
        pytest.raises(AssertionError, match="overlay_containers"),
        register_overlay_fixture(request, lease),
    ):
        pass
    assert not _throwaway_overlay(request, ["docker", "rm", "-f", lease.laptop_container])


@pytest.mark.overlay_containers
def test_overlay_guard_denies_before_and_after_fixture_ownership(request, tmp_path, monkeypatch):
    lease = _make_test_lease(tmp_path)
    owned_root = lease.owned_roots[0]
    monkeypatch.setenv(OVERLAY_LIVE_ENV, "1")
    monkeypatch.setenv("HOME", str(owned_root))
    monkeypatch.setenv("DOCKER_CONFIG", str(owned_root / ".docker"))
    monkeypatch.delenv("DOCKER_CONTEXT", raising=False)
    monkeypatch.delenv("DOCKER_HOST", raising=False)

    # Marked and opted-in, but no fixture lease has been established yet.
    assert not _throwaway_overlay(request, ["docker", "rm", "-f", lease.laptop_container])
    with pytest.raises(AssertionError, match="real docker command"):
        subprocess.run(["docker", "rm", "-f", lease.laptop_container], capture_output=True)
    with pytest.raises(AssertionError, match="off this machine"), socket.socket() as sock:
        sock.connect((THROWAWAY_OVERLAY_SERVER_ADDRESS, THROWAWAY_OVERLAY_SERVER_PORT))

    with register_overlay_fixture(request, lease):
        assert _throwaway_overlay(request, ["docker", "rm", "-f", lease.laptop_container])
        with (
            pytest.raises(AssertionError, match="already active"),
            register_overlay_fixture(request, lease),
        ):
            pass

    # Once the lease exits, both Docker and management-socket exceptions are revoked immediately.
    assert not _throwaway_overlay(request, ["docker", "rm", "-f", lease.laptop_container])
    with pytest.raises(AssertionError, match="off this machine"), socket.socket() as sock:
        sock.connect((THROWAWAY_OVERLAY_SERVER_ADDRESS, THROWAWAY_OVERLAY_SERVER_PORT))


@pytest.mark.overlay_containers
def test_overlay_lease_validation_rejects_unowned_roots_and_binaries(
    request, tmp_path, tmp_path_factory, monkeypatch
):
    monkeypatch.setenv(OVERLAY_LIVE_ENV, "1")
    lease = _make_test_lease(tmp_path)
    basetemp = tmp_path_factory.getbasetemp().resolve()
    repo_root = pathlib.Path(__file__).resolve().parents[1]

    invalid_leases = [
        dataclasses.replace(lease, run_id="ragon-overlay-test-UPPER"),
        dataclasses.replace(lease, peer_image="ragon-test/overlay-peer:0.80.0"),
        dataclasses.replace(lease, owner_label="wrong.label=0123456789abcdef"),
        dataclasses.replace(lease, management_endpoint=("10.99.0.10", 443)),
        dataclasses.replace(lease, management_endpoint=(THROWAWAY_OVERLAY_SERVER_ADDRESS, 8000)),
        dataclasses.replace(lease, owned_roots=(pathlib.Path(REAL_HOME).resolve(),)),
        dataclasses.replace(lease, owned_roots=(basetemp,)),
        dataclasses.replace(lease, owned_roots=(repo_root,)),
        dataclasses.replace(
            lease, ragon_binary=pathlib.Path(REAL_HOME, ".local/bin/ragon").resolve()
        ),
    ]
    for bad in invalid_leases:
        with pytest.raises(AssertionError), register_overlay_fixture(request, bad):
            pass


@pytest.mark.overlay_containers
def test_overlay_guard_binds_exact_run_resources_paths_and_binary(
    request, tmp_path, tmp_path_factory, monkeypatch
):
    monkeypatch.setenv(OVERLAY_LIVE_ENV, "1")
    lease = _make_test_lease(tmp_path)
    owned_root = lease.owned_roots[0]
    monkeypatch.setenv("HOME", str(owned_root))
    monkeypatch.setenv("DOCKER_CONFIG", str(owned_root / ".docker"))
    monkeypatch.delenv("DOCKER_CONTEXT", raising=False)
    monkeypatch.delenv("DOCKER_HOST", raising=False)

    data_dir = owned_root / "server"
    data_dir.mkdir(parents=True, exist_ok=True)
    ca_file = owned_root / "ca.crt"
    ca_file.write_text("pem\n", encoding="utf-8")
    repo_root = pathlib.Path(__file__).resolve().parents[1]

    # Another hypothetical run and sibling pytest temp root under the same session basetemp.
    other_run = "ragon-overlay-test-deadbeef"
    other_image = f"ragon-test/overlay-peer:{other_run}"
    other_label = f"{THROWAWAY_OVERLAY_OWNER_LABEL}=fedcba9876543210fedcba9876543210"
    sibling_tmp = tmp_path_factory.mktemp("other-overlay-run").resolve()
    sibling_ca = sibling_tmp / "ca.crt"
    sibling_ca.write_text("other\n", encoding="utf-8")
    unregistered_ragon = _make_fake_checkout_ragon(sibling_tmp / "bin")

    allowed = [
        ["docker", "build", "-q", "-t", lease.peer_image, "--label", lease.owner_label, "-"],
        ["docker", "image", "rm", "-f", lease.peer_image],
        ["docker", "rmi", "-f", lease.peer_image],
        [
            "docker",
            "network",
            "create",
            "--internal",
            "--subnet",
            THROWAWAY_OVERLAY_SUBNET,
            "--label",
            lease.owner_label,
            lease.run_id,
        ],
        ["docker", "network", "rm", lease.run_id],
        ["docker", "rm", "-f", "-v", lease.server_container],
        ["docker", "container", "rm", "-f", lease.node_container],
        ["docker", "logs", "--tail", "40", lease.server_container],
        ["docker", "exec", "-i", lease.node_container, "sh"],
        ["docker", "cp", str(ca_file), f"{lease.node_container}:/root/ca.crt"],
        ["docker", "cp", str(lease.ragon_binary), f"{lease.laptop_container}:/usr/local/bin/ragon"],
        [
            "docker",
            "run",
            "-d",
            "--name",
            lease.server_container,
            "--restart",
            "unless-stopped",
            "--network",
            lease.run_id,
            "--ip",
            THROWAWAY_OVERLAY_SERVER_ADDRESS,
            "--memory",
            "512m",
            "--memory-swap",
            "512m",
            "--label",
            "dreamference.service=remote-access",
            "--label",
            lease.owner_label,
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
            lease.node_container,
            "--label",
            lease.owner_label,
            "--hostname",
            "ragon-test",
            "--network",
            lease.run_id,
            "--add-host",
            f"box.ragon.test:{THROWAWAY_OVERLAY_SERVER_ADDRESS}",
            "--cap-add",
            "NET_ADMIN",
            "--device",
            "/dev/net/tun",
            "-v",
            f"{owned_root}:/node-home",
            "-v",
            f"{repo_root}:/src:ro",
            lease.peer_image,
            "netbird",
            "service",
            "run",
        ],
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
            f"{data_dir}:/x",
            lease.peer_image,
            "find",
            "/x",
            "-delete",
        ],
    ]
    rejected = [
        # Another run's container, peer image, network, or mixed run IDs in one command.
        ["docker", "rm", "-f", f"{other_run}-node"],
        ["docker", "rm", "-f", lease.node_container, f"{other_run}-node"],
        ["docker", "image", "rm", "-f", other_image],
        ["docker", "image", "rm", "-f", lease.peer_image, other_image],
        ["docker", "rmi", "-f", other_image],
        ["docker", "network", "rm", other_run],
        ["docker", "network", "rm", lease.run_id, other_run],
        ["docker", "exec", "-i", f"{other_run}-node", "sh"],
        ["docker", "logs", "--tail", "20", f"{other_run}-server"],
        # Missing or mismatched owner label on build, network create, or run.
        ["docker", "build", "-q", "-t", lease.peer_image, "-"],
        ["docker", "build", "-q", "-t", lease.peer_image, "--label", other_label, "-"],
        [
            "docker",
            "network",
            "create",
            "--internal",
            "--subnet",
            THROWAWAY_OVERLAY_SUBNET,
            lease.run_id,
        ],
        [
            "docker",
            "run",
            "-d",
            "--name",
            lease.laptop_container,
            "--network",
            lease.run_id,
            lease.peer_image,
        ],
        # Sibling pytest temp directory, unregistered ragon binary, or unowned container names.
        ["docker", "cp", str(sibling_ca), f"{lease.node_container}:/root/ca.crt"],
        ["docker", "cp", str(unregistered_ragon), f"{lease.laptop_container}:/usr/local/bin/ragon"],
        ["docker", "cp", str(lease.ragon_binary), f"{lease.node_container}:/usr/local/bin/ragon"],
        ["docker", "cp", f"{lease.node_container}:/root/ca.crt", str(sibling_ca)],
        ["docker", "rm", "-f", "dreamference-remote"],
        ["docker", "rm", "-f", f"{lease.run_id}-unknown"],
        # Unsafe run options: wrong profile, repo_root rw or on laptop, extra capabilities, host net.
        [
            "docker",
            "run",
            "-d",
            "--privileged",
            "--name",
            lease.laptop_container,
            "--label",
            lease.owner_label,
            "--network",
            lease.run_id,
            lease.peer_image,
        ],
        [
            "docker",
            "run",
            "-d",
            "--name",
            lease.laptop_container,
            "--label",
            lease.owner_label,
            "--network",
            "host",
            lease.peer_image,
        ],
        [
            "docker",
            "run",
            "-d",
            "--name",
            lease.laptop_container,
            "--label",
            lease.owner_label,
            "--network",
            lease.run_id,
            "-v",
            f"{sibling_tmp}:/other",
            lease.peer_image,
        ],
        [
            "docker",
            "run",
            "-d",
            "--name",
            lease.laptop_container,
            "--label",
            lease.owner_label,
            "--network",
            lease.run_id,
            "-v",
            f"{repo_root}:/src:ro",
            lease.peer_image,
        ],
        [
            "docker",
            "run",
            "-d",
            "--name",
            lease.node_container,
            "--label",
            lease.owner_label,
            "--network",
            lease.run_id,
            "-v",
            f"{repo_root}:/src",
            lease.peer_image,
        ],
        [
            "docker",
            "run",
            "-d",
            "--name",
            lease.server_container,
            "--label",
            lease.owner_label,
            "--network",
            lease.run_id,
            "--cap-add",
            "NET_ADMIN",
            THROWAWAY_OVERLAY_SERVER_IMAGE,
        ],
    ]
    with register_overlay_fixture(request, lease):
        for argv in allowed:
            assert _throwaway_overlay(request, argv), f"expected allowed: {argv!r}"
        for argv in rejected:
            assert not _throwaway_overlay(request, argv), f"expected rejected: {argv!r}"


@pytest.mark.overlay_containers
def test_overlay_guard_keeps_fixture_on_local_docker_daemon(request, tmp_path, monkeypatch):
    monkeypatch.setenv(OVERLAY_LIVE_ENV, "1")
    lease = _make_test_lease(tmp_path)
    owned_root = lease.owned_roots[0]
    base_env = {
        "HOME": str(owned_root),
        "DOCKER_CONFIG": str(owned_root / ".docker"),
    }
    monkeypatch.setenv("HOME", base_env["HOME"])
    monkeypatch.setenv("DOCKER_CONFIG", base_env["DOCKER_CONFIG"])
    monkeypatch.delenv("DOCKER_HOST", raising=False)
    monkeypatch.delenv("DOCKER_CONTEXT", raising=False)

    rm_cmd = ["docker", "rm", "-f", lease.laptop_container]
    with register_overlay_fixture(request, lease):
        assert _throwaway_overlay(request, rm_cmd, base_env)
        assert _throwaway_overlay(
            request, rm_cmd, {**base_env, "DOCKER_HOST": "unix:///var/run/docker.sock"}
        )
        # Global daemon-selection flags are denied even on read-only subcommands.
        for cli_override in (
            ["docker", "-H", "tcp://127.0.0.1:2375", "rm", "-f", lease.laptop_container],
            ["docker", "--context", "remote", "rm", "-f", lease.laptop_container],
            ["docker", "--config", "/tmp", "rm", "-f", lease.laptop_container],
        ):
            assert not _throwaway_overlay(request, cli_override, base_env)
        with pytest.raises(AssertionError, match="local docker daemon"):
            subprocess.run(
                ["docker", "-H", "tcp://127.0.0.1:2375", "info"],
                env=base_env,
                capture_output=True,
            )

        bad_envs = [
            {**base_env, "DOCKER_HOST": "tcp://127.0.0.1:2375"},
            {**base_env, "DOCKER_HOST": "ssh://remote-box"},
            {**base_env, "DOCKER_HOST": f"unix://{tmp_path / 'other.sock'}"},
            {**base_env, "DOCKER_CONTEXT": "remote"},
            {**base_env, "DOCKER_TLS_VERIFY": "1"},
            {**base_env, "DOCKER_CERT_PATH": str(tmp_path)},
            {**base_env, "DOCKER_CONFIG": str(pathlib.Path(REAL_HOME, ".docker"))},
            {"PATH": "/usr/bin"},
        ]
        for bad_env in bad_envs:
            assert not _throwaway_overlay(request, rm_cmd, bad_env), f"expected denied: {bad_env!r}"
        with pytest.raises(AssertionError, match="local docker daemon"):
            subprocess.run(
                ["docker", "info"],
                env={**base_env, "DOCKER_HOST": "tcp://127.0.0.1:2375"},
                capture_output=True,
            )


@pytest.mark.overlay_containers
def test_overlay_socket_guard_allows_only_active_registered_management_endpoint(
    request, tmp_path, monkeypatch
):
    monkeypatch.setenv(OVERLAY_LIVE_ENV, "1")
    custom_endpoint = ("172.31.231.20", 8443)
    lease = dataclasses.replace(_make_test_lease(tmp_path), management_endpoint=custom_endpoint)

    with register_overlay_fixture(request, lease):
        for denied in (
            (THROWAWAY_OVERLAY_SERVER_ADDRESS, THROWAWAY_OVERLAY_SERVER_PORT),
            ("172.31.231.20", 443),
            ("172.31.231.11", 8443),
            ("192.0.2.1", 443),
        ):
            with socket.socket() as sock, pytest.raises(AssertionError, match="off this machine"):
                sock.connect(denied)

        with socket.socket() as sock:
            sock.setblocking(False)
            err = sock.connect_ex(custom_endpoint)
            assert isinstance(err, int)

    with socket.socket() as sock, pytest.raises(AssertionError, match="off this machine"):
        sock.connect(custom_endpoint)


def _assert_refused(host: str, port: int) -> None:
    with socket.socket() as sock, pytest.raises(AssertionError, match="off this machine"):
        sock.connect((host, port))


@pytest.mark.own_lan_address
def test_a_marked_test_reaches_only_its_own_server_at_this_machines_address(request):
    host = own_lan_address()
    if host is None:
        pytest.skip("this machine has no address besides loopback")
    with socket.create_server((host, 0)) as server:
        port = server.getsockname()[1]
        _assert_refused(host, port)
        with reach_own_lan_address(request, port), socket.socket() as sock:
            sock.connect((host, port))
            _assert_refused(host, port + 1)
            _assert_refused("192.0.2.1", port)
        _assert_refused(host, port)


def test_an_unmarked_test_cannot_open_this_machines_address(request):
    with (
        pytest.raises(AssertionError, match="own_lan_address"),
        reach_own_lan_address(request, 1),
    ):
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
        net_admin_run = [w if w != "SYS_ADMIN" else "NET_ADMIN" for w in valid_run]
        assert _throwaway_night_systemd(request, net_admin_run)
        ptrace_run = [w if w != "SYS_ADMIN" else "SYS_PTRACE" for w in valid_run]
        assert not _throwaway_night_systemd(request, ptrace_run)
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


@pytest.mark.parametrize("verb", ["bootstrap", "bootout", "kickstart", "enable", "disable"])
def test_a_test_cannot_change_launchd(verb):
    argv = ["/bin/launchctl", verb, "gui/501/ai.dreamference.ragon-public-tunnel"]
    with pytest.raises(AssertionError, match="real launchd command"):
        subprocess.run(argv, check=False)


def test_a_test_sees_no_page_agent_of_this_mac():
    from dreamference.remote.remote_public_web_launchd import WEB_LABEL, PublicWebLaunchd

    assert PublicWebLaunchd.state(WEB_LABEL) == "absent" and PublicWebLaunchd.web_pid() == 0
    with pytest.raises(AssertionError, match="real launchd command"):
        PublicWebLaunchd._run(["launchctl", "bootout", f"gui/501/{WEB_LABEL}"])


def test_a_built_example_runs_from_a_copy_outside_the_install(built_example, tmp_path, monkeypatch):
    """The release build's examples lie in the build's own folder; tests start a copy of them."""
    built = write_python_standin(
        tmp_path / "target" / "release" / "examples", "probe", "print('started')"
    )
    monkeypatch.setattr("conftest.INSTALLED_BINARY_DIRS", (os.path.realpath(tmp_path / "target"),))
    with pytest.raises(AssertionError, match="tried to run the installed"):
        subprocess.run([str(built)], check=True)
    ran = subprocess.run([built_example(str(built))], check=True, capture_output=True, text=True)
    assert ran.stdout == "started\n"


@pytest.mark.parametrize(
    "made,fails",
    [
        ("Application Data/Mozilla", False),
        ("Local Settings/Mozilla", False),
        ("Application Data/dreamference", True),
        (".mozilla", True),
    ],
)
def test_the_profile_guard_passes_over_only_the_mozilla_folders(tmp_path, monkeypatch, made, fails):
    # Bug #4172: a hosted Windows runner gains these two during a run that opens no browser.
    import conftest

    monkeypatch.setattr(conftest, "REAL_HOME", str(tmp_path))
    monkeypatch.setattr(conftest, "_PROFILE_AT_START", conftest._profile_listing())
    for part in made.split("/")[:-1]:
        (tmp_path / part).mkdir()
        monkeypatch.setattr(conftest, "_PROFILE_AT_START", conftest._profile_listing())
    (tmp_path / made).mkdir()
    session = SimpleNamespace(config=SimpleNamespace(), exitstatus=0)
    conftest.pytest_sessionfinish(session, 0)
    assert bool(session.exitstatus) is fails


def test_a_path_taken_from_the_product_by_name_lies_in_the_tests_home():
    """A test that wrote to a folder it had imported by name replaced a serving gate's identity."""
    # Paths only: where this fails, the folder is the machine's own.
    assert model_gate.GATE_DIR.is_relative_to(pathlib.Path.home())
    assert GATE_DIR == model_gate.GATE_DIR


def test_a_real_docker_read_is_answered_without_the_machines_docker():
    """A test sees a docker with nothing in it, whatever this machine has (tracker #4470)."""
    from dreamference.chat.searxng_sidecar import SearxngSidecar

    looked = subprocess.run(
        ["docker", "inspect", "dreamference-searxng"], capture_output=True, text=True, check=False
    )
    assert (looked.returncode, looked.stdout) == (1, "")
    assert "a test never reaches the real docker" in looked.stderr
    listed = subprocess.run(
        ["docker", "ps", "--format", "{{.Names}}"], capture_output=True, text=True, check=False
    )
    assert (listed.returncode, listed.stdout) == (0, "")
    assert SearxngSidecar.published_address() == ""
    with pytest.raises(subprocess.CalledProcessError):
        subprocess.check_output(["docker", "inspect", "x"], stderr=subprocess.DEVNULL)


def _docker_stand_in(folder, word: str) -> None:
    """A `docker` in `folder` that says `word`; on Windows a batch file, found by PATHEXT."""
    if sys.platform == "win32":
        (folder / "docker.cmd").write_text(f"@echo {word}\n")
        return
    (folder / "docker").write_text(f"#!/bin/sh\necho {word}\n")
    (folder / "docker").chmod(0o755)


def _docker_ps(word: str, monkeypatch, folder) -> str:
    """`docker ps` with `folder`'s stand-in saying `word` first on the PATH."""
    _docker_stand_in(folder, word)
    monkeypatch.setenv("PATH", f"{folder}{os.pathsep}{os.environ['PATH']}")
    return subprocess.check_output(["docker", "ps"], text=True).strip()


def test_a_stand_in_docker_of_the_test_is_still_run(tmp_path, monkeypatch):
    assert _docker_ps("stand-in", monkeypatch, tmp_path) == "stand-in"


@pytest.fixture
def outside_the_test():
    """A folder of the temporary folder that no test of this run owns."""
    with tempfile.TemporaryDirectory(prefix="ragon-machine-") as folder:
        yield Path(folder)


def test_a_docker_below_the_temp_folder_is_the_machines(outside_the_test, monkeypatch):
    assert _docker_ps("machine", monkeypatch, outside_the_test) == ""


@pytest.mark.overlay_containers
def test_a_container_mark_without_its_opt_in_reads_no_real_docker(outside_the_test, monkeypatch):
    monkeypatch.delenv(OVERLAY_LIVE_ENV, raising=False)
    assert _docker_ps("machine", monkeypatch, outside_the_test) == ""


@pytest.mark.overlay_containers
@pytest.mark.parametrize("opt_in", ["1", "yes"])
def test_overlay_opt_in_without_a_lease_reads_no_real_docker(opt_in, outside_the_test, monkeypatch):
    monkeypatch.setenv(OVERLAY_LIVE_ENV, opt_in)
    assert _docker_ps("machine", monkeypatch, outside_the_test) == ""


@pytest.mark.overlay_containers
@pytest.mark.skipif(sys.platform == "win32", reason="the Overlay fixture uses a Unix daemon")
def test_overlay_reads_docker_only_during_its_exact_opt_in_and_lease(
    request, tmp_path, outside_the_test, monkeypatch
):
    lease = _make_test_lease(tmp_path)
    monkeypatch.setenv(OVERLAY_LIVE_ENV, "1")
    monkeypatch.setenv("DOCKER_CONFIG", str(lease.owned_roots[0] / ".docker"))
    for name in ("DOCKER_HOST", "DOCKER_CONTEXT", "DOCKER_TLS_VERIFY", "DOCKER_CERT_PATH"):
        monkeypatch.delenv(name, raising=False)

    with register_overlay_fixture(request, lease):
        assert _docker_ps("machine", monkeypatch, outside_the_test) == "machine"
        monkeypatch.setenv(OVERLAY_LIVE_ENV, "yes")
        assert _docker_ps("machine", monkeypatch, outside_the_test) == ""
        monkeypatch.setenv(OVERLAY_LIVE_ENV, "1")
    assert _docker_ps("machine", monkeypatch, outside_the_test) == ""


def _simulate_windows_child_lookup(outside_the_test: Path, monkeypatch) -> None:
    """Make subprocess calls follow Windows parent-PATH bare lookup and `_PYTHON3_FOLDER`."""
    windows = SimpleNamespace(**vars(sys))
    windows.platform = "win32"
    monkeypatch.setattr(conftest, "sys", windows)
    if not conftest._PYTHON3_FOLDER:
        python3_dir = outside_the_test / "python3"
        python3_dir.mkdir(exist_ok=True)
        monkeypatch.setattr(conftest, "_PYTHON3_FOLDER", str(python3_dir))
    if os.name == "nt":
        return
    real_execute = _REAL_POPEN._execute_child

    def win32_execute_child(self, args, executable, *rest):
        target = (
            executable
            if executable is not None
            else (args if isinstance(args, (str, bytes, os.PathLike)) else args[0])
        )
        text = os.fsdecode(target)
        shell = rest[7]
        if not shell and os.sep not in text:
            executable = conftest.REAL_WHICH(text, path=os.environ.get("PATH")) or executable
        return real_execute(self, args, executable, *rest)

    monkeypatch.setattr(_REAL_POPEN, "_execute_child", win32_execute_child)


def _write_docker_exe_standin(folder: Path, word: str) -> None:
    standin = write_python_standin(folder, "docker", f'print("{word}")')
    if os.name != "nt":
        (folder / "docker.exe").symlink_to(standin)


@pytest.mark.parametrize("program", ["docker", "docker.exe"])
def test_windows_child_docker_resolves_only_on_the_child_path(
    program, outside_the_test, tmp_path, monkeypatch
):
    _write_docker_exe_standin(outside_the_test, "machine")
    monkeypatch.setenv("PATH", f"{outside_the_test}{os.pathsep}{os.environ['PATH']}")
    _simulate_windows_child_lookup(outside_the_test, monkeypatch)

    owned_dir = tmp_path / "owned"
    _write_docker_exe_standin(owned_dir, "owned")
    got = subprocess.check_output([program, "ps"], env={"PATH": str(owned_dir)}, text=True).strip()
    assert got == "owned"

    empty_dir = tmp_path / "empty"
    empty_dir.mkdir()
    with pytest.raises(FileNotFoundError):
        subprocess.run(
            [program, "ps"], env={"PATH": str(empty_dir)}, capture_output=True, check=False
        )


def test_a_mutating_docker_exe_command_fails_the_test():
    for program in ("docker.exe", "DOCKER.EXE", "docker.cmd", "docker.bat"):
        with pytest.raises(AssertionError, match="real docker command"):
            subprocess.run([program, "rm", "-f", "x"], capture_output=True, check=False)


def test_an_empty_path_reads_no_docker_at_all(monkeypatch):
    monkeypatch.setenv("PATH", "")
    assert subprocess.check_output(["docker", "ps"], text=True) == ""


def test_a_path_of_the_tests_own_folders_has_no_docker(tmp_path, monkeypatch):
    monkeypatch.setenv("PATH", str(tmp_path))
    with pytest.raises(FileNotFoundError):
        subprocess.run(["docker", "ps"], capture_output=True, check=False)


@pytest.mark.public_door_containers
def test_the_opted_in_public_door_rig_reads_its_own_docker(outside_the_test, monkeypatch):
    monkeypatch.setenv("RAGON_PUBLIC_DOOR_RIG", "1")
    assert _docker_ps("machine", monkeypatch, outside_the_test) == "machine"
    for disabled in ("yes", "0"):
        monkeypatch.setenv("RAGON_PUBLIC_DOOR_RIG", disabled)
        assert _docker_ps("machine", monkeypatch, outside_the_test) == ""
    monkeypatch.delenv("RAGON_PUBLIC_DOOR_RIG")
    assert _docker_ps("machine", monkeypatch, outside_the_test) == ""


def _marks_read_by(function, seen: set) -> set[str]:
    """The container marks that `function` of conftest looks at, itself or through its helpers."""
    marks = set()
    for name in function.__code__.co_names:
        value = getattr(conftest, name, None)
        if name.endswith("_MARK"):
            marks.add(value)
        elif (
            name not in seen
            and hasattr(value, "__code__")
            and value.__module__ == conftest.__name__
        ):
            seen.add(name)
            marks |= _marks_read_by(value, seen)
    return marks


class _FakeNode:
    """Hashable, weakref-capable pytest node stub for lease dictionaries."""

    def __init__(self, **attrs):
        self.__dict__.update(attrs)


def _guard_request(mark: str, tmp_path: Path, originalname: str | None = None):
    scenario = originalname or next(iter(conftest.UPDATE_CONTAINER_BINARIES))
    node = _FakeNode(
        originalname=scenario,
        stash={},
        funcargs={"tmp_path": tmp_path},
        getparent=lambda _kind: None,
        get_closest_marker=lambda name: True if name == mark else None,
    )
    return SimpleNamespace(node=node)


def _assert_guards_deny(marks, requests, guards) -> None:
    probe = ["docker", "rm", "-f", "x"]
    for mark in sorted(marks):
        req = requests[mark]
        enabled, allow = guards[mark]
        assert not enabled(req) and not conftest._holds_containers(req)
        assert not allow(req, probe)


def test_every_mark_that_may_change_docker_may_read_it(tmp_path, monkeypatch):
    """A new container mark is let through both guards with identical opt-in conditions."""
    non_container = {conftest.INSTALLED_BINARY_MARK, conftest.OWN_LAN_ADDRESS_MARK}
    defined_marks = {
        value
        for name, value in vars(conftest).items()
        if name.endswith("_MARK") and value not in non_container
    }
    assert conftest.PUBLIC_DOOR_MARK in defined_marks

    source = Path(conftest.__file__).read_text(encoding="utf-8")
    opt_ins = sorted(set(re.findall(r'"(RAGON_[A-Z0-9_]+)"', source)))
    for opt_in in opt_ins:
        monkeypatch.setenv(opt_in, "1")

    requests = {mark: _guard_request(mark, tmp_path) for mark in sorted(defined_marks)}
    lease_marks = {conftest.OVERLAY_CONTAINER_MARK, conftest.NIGHT_SYSTEMD_CONTAINER_MARK}
    assert not conftest._holds_containers(_guard_request("another_mark", tmp_path))
    assert {m for m, r in requests.items() if not conftest._holds_containers(r)} == lease_marks

    dummy_lease = SimpleNamespace(owned_roots=(tmp_path.resolve(),))
    monkeypatch.setitem(
        conftest._ACTIVE_OVERLAY_LEASES,
        requests[conftest.OVERLAY_CONTAINER_MARK].node,
        dummy_lease,
    )
    monkeypatch.setitem(
        conftest._ACTIVE_NIGHT_SYSTEMD_LEASES,
        requests[conftest.NIGHT_SYSTEMD_CONTAINER_MARK].node,
        dummy_lease,
    )
    assert [m for m, r in requests.items() if not conftest._holds_containers(r)] == []

    guards = {}
    for enabled, allow in conftest._CONTAINER_GUARDS:
        found = _marks_read_by(enabled, set())
        assert len(found) == 1, f"{enabled.__name__} must read one *_MARK, got {found}"
        assert enabled.__name__ in allow.__code__.co_names
        guards[next(iter(found))] = (enabled, allow)
    assert set(guards) == defined_marks

    probe = ["docker", "rm", "-f", "x"]
    for mark in sorted(lease_marks):
        unleased = _guard_request(mark, tmp_path)
        assert not conftest._holds_containers(unleased) and not guards[mark][1](unleased, probe)

    update_req = requests[conftest.UPDATE_CONTAINER_MARK]
    _, update_allow = guards[conftest.UPDATE_CONTAINER_MARK]
    for bad_image in ("--help", ""):
        with monkeypatch.context() as env:
            env.setenv("RAGON_E2E_NODE_IMAGE", bad_image)
            assert not conftest._holds_containers(update_req)
            assert not update_allow(update_req, probe)
    other_update = _guard_request(conftest.UPDATE_CONTAINER_MARK, tmp_path, "test_other")
    assert not conftest._holds_containers(other_update) and not update_allow(other_update, probe)

    boolean_marks = defined_marks - {conftest.UPDATE_CONTAINER_MARK}
    for disabled in ("yes", "0"):
        for opt_in in opt_ins:
            monkeypatch.setenv(opt_in, disabled)
        _assert_guards_deny(boolean_marks, requests, guards)
    for opt_in in opt_ins:
        monkeypatch.delenv(opt_in, raising=False)
    _assert_guards_deny(defined_marks, requests, guards)
