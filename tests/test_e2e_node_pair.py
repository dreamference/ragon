"""Pair a built ragon client with a real Linux node over OpenSSH.

The node uses the installed ragon-admin entry point inside a disposable login
environment. A temporary ssh-agent key stands in for typing the login password.
Run with RAGON_E2E_RAGON set to the built binary. RAGON_E2E_REQUIRE=1 turns
missing prerequisites into failures.
"""

import json
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import time
from contextlib import ExitStack, contextmanager
from ipaddress import IPv4Address
from pathlib import Path
from shlex import quote
from tempfile import TemporaryDirectory

import pytest

RAGON = os.environ.get("RAGON_E2E_RAGON", "")
NODE_ID = "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d"
NODE_USER = "ragon-e2e"
LOOPBACK = str(IPv4Address(socket.INADDR_LOOPBACK))

pytestmark = pytest.mark.loopback_ssh


def _missing(reason):
    if os.environ.get("RAGON_E2E_REQUIRE") == "1":
        pytest.fail(reason)
    pytest.skip(reason)


@pytest.fixture(scope="module")
def tools():
    if sys.platform != "linux" or os.getuid() == 0:
        _missing("requires Linux and an unprivileged user")
    if not RAGON or not Path(RAGON).is_file():
        _missing("RAGON_E2E_RAGON does not name a built ragon")
    found = {
        name: shutil.which(name, path=os.defpath + ":/usr/sbin")
        for name in ("sshd", "ssh", "ssh-agent", "ssh-add", "ssh-keygen", "bwrap", "getent")
    }
    admin = Path(sys.executable).parent / "ragon-admin"
    if not admin.is_file():
        _missing("install the project into the Python environment running pytest")
    missing = [name for name, path in found.items() if not path]
    if missing:
        _missing(f"missing on this machine: {', '.join(missing)}")
    return {**found, "ragon-admin": admin}


def _key(tools, path):
    subprocess.run(
        [tools["ssh-keygen"], "-q", "-t", "ed25519", "-N", "", "-C", "ragon-e2e", "-f", str(path)],
        check=True,
        capture_output=True,
        timeout=15,
    )
    return path.with_suffix(".pub").read_text()


@contextmanager
def _process(args, log, **kwargs):
    with (
        log.open("w") as stream,
        subprocess.Popen(args, stdout=stream, stderr=subprocess.STDOUT, **kwargs) as proc,
    ):
        try:
            yield proc
        finally:
            proc.send_signal(signal.SIGTERM)
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=10)


def _wait_ready(proc, address, log):
    deadline = time.monotonic() + 10
    while proc.poll() is None and time.monotonic() < deadline:
        try:
            with socket.socket(
                socket.AF_UNIX if isinstance(address, str) else socket.AF_INET
            ) as probe:
                probe.settimeout(0.2)
                probe.connect(address)
            return
        except OSError:
            time.sleep(0.05)
    pytest.fail(f"{log.name} did not become ready: {log.read_text()[-800:]}")


def _node_sandbox(tools, node, run):
    # Give sshd its own account database. HOME from pytest has no bearing on the
    # home OpenSSH gets from getpwnam(), or on the home it sets after login.
    passwd = run / "passwd"
    passwd.write_text(f"{NODE_USER}:x:{os.getuid()}:{os.getgid()}::{node}:/bin/sh\n")
    shadow = run / "shadow"
    shadow.write_text(f"{NODE_USER}:NP:1:0:99999:7:::\n")
    shadow.chmod(0o600)
    nsswitch = run / "nsswitch.conf"
    nsswitch.write_text("passwd: files\ngroup: files\nshadow: files\nhosts: files dns\n")
    return [
        tools["bwrap"],
        "--die-with-parent",
        "--unshare-pid",
        "--unshare-ipc",
        "--ro-bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--bind",
        str(node),
        str(node),
        "--bind",
        str(run),
        str(run),
        "--ro-bind",
        str(passwd),
        "/etc/passwd",
        "--ro-bind",
        str(shadow),
        "/etc/shadow",
        "--ro-bind",
        str(nsswitch),
        "/etc/nsswitch.conf",
        "--clearenv",
        "--setenv",
        "PATH",
        os.defpath,
        "--setenv",
        "LC_ALL",
        "C",
        "--chdir",
        str(node),
    ]


def _start_node(stack, tools, root, public_key):
    node = root / "node"
    run = root / "sshd"
    admin = node / ".local/share/dreamference/venv/bin/ragon-admin"
    admin.parent.mkdir(parents=True)
    admin.symlink_to(tools["ragon-admin"])
    link = node / ".local/bin/ragon-admin"
    link.parent.mkdir()
    link.symlink_to(admin)
    (node / ".ssh").mkdir(mode=0o700)
    config = node / ".config/dreamference"
    config.mkdir(parents=True)
    (config / "node-id").write_text(NODE_ID + "\n")
    run.mkdir(mode=0o700)
    node.chmod(0o700)
    bootstrap = node / ".ssh/bootstrap_keys"
    bootstrap.write_text(public_key)
    _key(tools, run / "host_key")
    with socket.socket() as sock:
        sock.bind((LOOPBACK, 0))
        port = sock.getsockname()[1]
    settings = run / "sshd_config"
    settings.write_text(
        f"Port {port}\nListenAddress {LOOPBACK}\nHostKey {run}/host_key\nPidFile {run}/sshd.pid\n"
        f"AllowUsers {NODE_USER}\nAuthorizedKeysFile .ssh/authorized_keys .ssh/bootstrap_keys\n"
        "PasswordAuthentication no\nKbdInteractiveAuthentication no\nUsePAM no\n"
        "DisableForwarding yes\nPermitUserRC no\nPermitUserEnvironment no\n"
    )
    sandbox = _node_sandbox(tools, node, run)
    account = subprocess.run(
        [*sandbox, tools["getent"], "passwd", NODE_USER],
        capture_output=True,
        text=True,
        timeout=15,
    )
    assert account.returncode == 0, account.stderr
    assert account.stdout.rstrip().split(":")[5] == str(node)
    log = run / "sshd.log"
    proc = stack.enter_context(
        _process([*sandbox, tools["sshd"], "-D", "-e", "-f", str(settings)], log)
    )
    _wait_ready(proc, (LOOPBACK, port), log)
    return {"node": node, "bootstrap": bootstrap, "port": port, "sandbox": sandbox, "sshd_log": log}


@pytest.fixture
def world(tools):
    with TemporaryDirectory(prefix="ragon-pair-") as directory, ExitStack() as stack:
        root = Path(directory)
        client = root / "client"
        (client / ".ssh").mkdir(parents=True, mode=0o700)
        key = client / ".ssh/ragon-node_ed25519"
        public_key = _key(tools, key)
        client_bin = client / "bin"
        client_bin.mkdir()
        ssh = client_bin / "ssh"
        # Use real OpenSSH without runner config that may hash the pending alias.
        config = client / "ssh_config"
        config.write_text("")
        ssh.write_text(f'#!/bin/sh\nexec {quote(tools["ssh"])} -F {quote(str(config))} "$@"\n')
        ssh.chmod(0o700)
        agent = str(root / "agent.sock")
        log = root / "agent.log"
        proc = stack.enter_context(_process([tools["ssh-agent"], "-D", "-a", agent], log))
        _wait_ready(proc, agent, log)
        subprocess.run(
            [tools["ssh-add"], str(key)],
            env={**os.environ, "SSH_AUTH_SOCK": agent},
            check=True,
            capture_output=True,
            timeout=15,
        )
        node = _start_node(stack, tools, root, public_key)
        yield {
            **node,
            "root": root,
            "stack": stack,
            "agent": agent,
            "client": client,
            "ssh_config": config,
            "key": key,
            "known": client / ".config/dreamference/nodes/known_hosts",
            "tools": tools,
            "public_key": public_key,
        }


def ragon_pair(world, port=None):
    env = {
        "HOME": str(world["client"]),
        "PATH": f"{world['client'] / 'bin'}{os.pathsep}{os.defpath}",
        "SSH_AUTH_SOCK": world["agent"],
        "LC_ALL": "C",
    }
    return subprocess.run(
        [RAGON, "node", "pair", f"{NODE_USER}@{LOOPBACK}", str(port or world["port"])],
        env=env,
        capture_output=True,
        text=True,
        timeout=90,
        stdin=subprocess.DEVNULL,
    )


def over_key(world, command, *, paired=True):
    """Run one SSH command with the fixture key and a dedicated known-hosts file."""
    known = world["known"] if paired else world["root"] / "bootstrap_known_hosts"
    checking = "yes" if paired else "accept-new"
    return subprocess.run(
        [
            world["tools"]["ssh"],
            "-F",
            "/dev/null",
            "-i",
            str(world["key"]),
            "-o",
            "IdentitiesOnly=yes",
            "-o",
            "BatchMode=yes",
            "-o",
            "IdentityAgent=none",
            "-p",
            str(world["port"]),
            "-o",
            f"UserKnownHostsFile={known}",
            "-o",
            "GlobalKnownHostsFile=/dev/null",
            "-o",
            f"HostKeyAlias=ragon-node-{NODE_ID}",
            "-o",
            f"StrictHostKeyChecking={checking}",
            f"{NODE_USER}@{LOOPBACK}",
            command,
        ],
        env={**os.environ, "LC_ALL": "C"},
        capture_output=True,
        text=True,
        timeout=30,
        stdin=subprocess.DEVNULL,
    )


def pair_node(world):
    done = ragon_pair(world)
    assert done.returncode == 0, done.stdout + done.stderr
    assert "Paired with" in done.stdout
    world["bootstrap"].unlink()


def test_ssh_login_uses_the_scratch_account_and_only_scratch_is_writable(world):
    login = over_key(world, 'printf "%s\\n" "$HOME"; pwd', paired=False)
    assert login.returncode == 0, login.stderr + world["sshd_log"].read_text()[-800:]
    assert login.stdout.splitlines() == [str(world["node"])] * 2
    outside = world["root"] / "outside"
    outside.touch()
    check = subprocess.run(
        [
            *world["sandbox"],
            sys.executable,
            "-c",
            (
                "import errno, pathlib, sys\n"
                "try:\n"
                "    pathlib.Path(sys.argv[1]).write_text('must stay empty')\n"
                "except OSError as error:\n"
                "    sys.exit(0 if error.errno == errno.EROFS else 1)\n"
                "sys.exit(1)\n"
            ),
            str(outside),
        ],
        capture_output=True,
        text=True,
        timeout=15,
    )
    assert check.returncode == 0, check.stderr
    assert outside.read_text() == ""


def test_pair_with_a_real_node_over_real_ssh(world):
    pair_node(world)
    record = json.loads(world["known"].with_name(f"{NODE_ID}.json").read_text())
    assert record["node"] == NODE_ID and record["user"] == NODE_USER
    assert record["ssh_port"] == world["port"]
    lines = (world["node"] / ".ssh/authorized_keys").read_text().splitlines()
    assert len(lines) == 1
    assert re.search(r'command="[^"]*/ragon-admin node serve-job --key [0-9a-f]{16}"', lines[0])
    assert "restrict" in lines[0]
    assert f"ragon-node-{NODE_ID}" in world["known"].read_text()


def test_a_paired_key_reaches_node_operations_then_unpair_revokes_login(world):
    pair_node(world)
    info = over_key(world, "info")
    assert info.returncode == 0, info.stderr
    assert json.loads(info.stdout)["node"] == NODE_ID

    refused = over_key(world, "echo unexpected-shell")
    assert refused.returncode == 2, refused.stderr
    assert refused.stdout == ""

    unpaired = over_key(world, "unpair")
    assert unpaired.returncode == 0 and unpaired.stdout.strip() == "unpaired", unpaired.stderr
    assert (world["node"] / ".ssh/authorized_keys").read_text().strip() == ""
    denied = over_key(world, "info")
    assert denied.returncode == 255 and "Permission denied (publickey)" in denied.stderr
    assert denied.stdout == ""


def test_the_product_client_rejects_a_different_host_key_for_the_same_node(world):
    pair_node(world)
    record = world["known"].with_name(f"{NODE_ID}.json")
    original_record = record.read_bytes()
    original_pin = world["known"].read_text()
    replacement = _start_node(
        world["stack"], world["tools"], world["root"] / "replacement", world["public_key"]
    )
    changed = ragon_pair(world, port=replacement["port"])
    assert changed.returncode != 0
    assert "differs from the one pinned at an earlier pairing; refusing" in changed.stderr
    assert record.read_bytes() == original_record
    assert f"ragon-node-{NODE_ID} " in original_pin
    assert all(
        line in world["known"].read_text().splitlines() for line in original_pin.splitlines()
    )
    assert not (replacement["node"] / ".ssh/authorized_keys").exists()


def test_pairing_completes_when_openssh_hashes_known_hosts(world):
    # Debian's and Ubuntu's own ssh_config says this, so it is what most clients run with.
    world["ssh_config"].write_text("Host *\n    HashKnownHosts yes\n")
    known = world["known"]
    known.parent.mkdir(parents=True)
    # What an attempt against another machine that never reported a node id left behind.
    other = " ".join(_key(world["tools"], world["root"] / "other").split()[:2])
    known.write_text(f"ragon-node-pending {other}\n")
    subprocess.run(
        [world["tools"]["ssh-keygen"], "-q", "-H", "-f", str(known)],
        check=True,
        capture_output=True,
        timeout=15,
    )

    pair_node(world)
    host_key = " ".join((world["root"] / "sshd/host_key.pub").read_text().split()[:2])
    assert known.read_text() == f"ragon-node-{NODE_ID} {host_key}\n"
    info = over_key(world, "info")
    assert info.returncode == 0, info.stderr
    assert json.loads(info.stdout)["node"] == NODE_ID


def test_a_different_host_key_is_refused_when_the_pinned_name_is_hashed(world):
    world["ssh_config"].write_text("Host *\n    HashKnownHosts yes\n")
    pair_node(world)
    known = world["known"]
    subprocess.run(
        [world["tools"]["ssh-keygen"], "-q", "-H", "-f", str(known)],
        check=True,
        capture_output=True,
        timeout=15,
    )
    pinned = known.read_text()
    assert NODE_ID not in pinned
    replacement = _start_node(
        world["stack"], world["tools"], world["root"] / "replacement", world["public_key"]
    )
    changed = ragon_pair(world, port=replacement["port"])
    assert changed.returncode != 0
    assert "differs from the one pinned at an earlier pairing; refusing" in changed.stderr
    assert set(pinned.splitlines()) <= set(known.read_text().splitlines())
    assert not (replacement["node"] / ".ssh/authorized_keys").exists()
