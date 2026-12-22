"""End to end: `ragon node pair` from a client against a real sshd and the real `ragon node serve-job`.

Nothing here answers for the product: the client is the built `ragon` binary (`ragon node pair
user@host port`), the node is a real OpenSSH `sshd` (its own host key and port, run by the current
user inside a bubblewrap mount namespace so the node's home is a scratch directory and the real
home is never written), and the node's side is the same binary run by sshd as `ragon node id`,
`ragon node authorize` and the forced command `ragon node serve-job --key <tag>`.

The one thing that stands in: the node's PASSWORD login. A test cannot know an account password, so
the first, unrestricted logins of the pairing use the pairing key (held by an ssh-agent, as a person's password would be typed) listed in a second
`AuthorizedKeysFile` that sshd reads after the node's own `authorized_keys`; once `authorize`
has written the restricted line, that line matches first and every later login runs the forced
command.

Run with RAGON_E2E_RAGON=<built ragon>. Without it the tests skip; with RAGON_E2E_REQUIRE=1 a missing
binary, sshd, ssh-keygen or bwrap is a failure (the release check sets it).
"""

import json
import os
import re
import shutil
import socket
import subprocess
import time
from pathlib import Path

import pytest

RAGON = os.environ.get("RAGON_E2E_RAGON", "")
NODE_ID = "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d"


def _missing(reason):
    if os.environ.get("RAGON_E2E_REQUIRE") == "1":
        pytest.fail(reason)
    pytest.skip(reason)


def _free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


@pytest.fixture(scope="module")
def tools():
    if not RAGON or not Path(RAGON).is_file():
        _missing("RAGON_E2E_RAGON does not name a built ragon")
    found = {name: shutil.which(name) or (Path("/usr/sbin") / name if (Path("/usr/sbin") / name).exists() else None) for name in ("sshd", "ssh", "ssh-keygen", "bwrap")}
    absent = [n for n, p in found.items() if not p]
    if absent:
        _missing(f"missing on this machine: {', '.join(absent)}")
    return {n: str(p) for n, p in found.items()}


def build_world(tools, tmp_path, ragon_on_path):
    """A client home, a node home with the real binary installed under ~/.local/bin, and a running sshd."""
    user = os.environ.get("USER") or subprocess.run(["id", "-un"], capture_output=True, text=True).stdout.strip()
    real_home = Path(os.path.expanduser("~"))
    client = tmp_path / "client"
    node = tmp_path / "node"
    run = tmp_path / "sshd"
    for d in (client, node / ".ssh", node / ".local" / "bin", node / ".config" / "dreamference", run):
        d.mkdir(parents=True, exist_ok=True)
    os.chmod(node / ".ssh", 0o700)
    shutil.copy(RAGON, node / ".local" / "bin" / "ragon")
    (node / ".config" / "dreamference" / "node-id").write_text(NODE_ID + "\n")
    # Where the node's password login would be: the pairing key, accepted unrestricted until authorised.
    (client / ".ssh").mkdir(mode=0o700)
    key = client / ".ssh" / "ragon-node"
    subprocess.run([tools["ssh-keygen"], "-q", "-t", "ed25519", "-N", "", "-C", "ragon-node", "-f", str(key)], check=True)
    (run / "bootstrap_keys").write_text((Path(str(key) + ".pub")).read_text())
    subprocess.run([tools["ssh-keygen"], "-q", "-t", "ed25519", "-N", "", "-f", str(run / "host_key")], check=True)
    # The first probe of `pair` offers whatever the agent holds (a person would type the password
    # here); the agent holds the pairing key, which the bootstrap file accepts.
    agent = subprocess.run(["ssh-agent", "-s", "-a", str(run / "agent.sock")], capture_output=True, text=True, check=True)
    agent_pid = int(re.search(r"SSH_AGENT_PID=(\d+)", agent.stdout).group(1))
    subprocess.run(["ssh-add", str(key)], env={**os.environ, "SSH_AUTH_SOCK": str(run / "agent.sock")}, check=True, capture_output=True)
    port = _free_port()
    (run / "sshd_config").write_text(
        f"Port {port}\nListenAddress 127.0.0.1\nHostKey {run}/host_key\nPidFile {run}/sshd.pid\n"
        f"AuthorizedKeysFile {real_home}/.ssh/authorized_keys {run}/bootstrap_keys\n"
        "PasswordAuthentication no\nKbdInteractiveAuthentication no\nUsePAM no\nStrictModes no\n"
        "PubkeyAuthentication yes\nLogLevel ERROR\n"
        + ("PermitUserEnvironment yes\n" if ragon_on_path else "")
    )
    if ragon_on_path:
        # The install the harness otherwise lacks: ragon on the PATH of a non-interactive ssh command.
        (node / ".ssh" / "environment").write_text(f"PATH={real_home}/.local/bin:/usr/local/bin:/usr/bin:/bin\n")
    log = open(run / "sshd.log", "w")
    # The node's home is the scratch directory for everything sshd starts.
    proc = subprocess.Popen(
        [tools["bwrap"], "--dev-bind", "/", "/", "--bind", str(node), str(real_home), tools["sshd"], "-D", "-e", "-f", str(run / "sshd_config")],
        stdout=log, stderr=log,
    )
    for _ in range(100):
        try:
            socket.create_connection(("127.0.0.1", port), timeout=0.2).close()
            break
        except OSError:
            time.sleep(0.1)
    else:
        proc.kill()
        pytest.fail("sshd did not listen: " + (run / "sshd.log").read_text()[-500:])
    state = {"agent": str(run / "agent.sock"), "user": user, "port": port, "client": client, "node": node, "key": key, "known": client / ".config" / "dreamference" / "nodes" / "known_hosts", "run": run, "tools": tools}

    def stop():
        proc.terminate()
        proc.wait(timeout=10)
        os.kill(agent_pid, 15)
        log.close()

    return state, stop


@pytest.fixture()
def installed_node(tools, tmp_path):
    """A node as install.sh leaves it: ragon only in ~/.local/bin, which a non-interactive ssh command does not search."""
    state, stop = build_world(tools, tmp_path, ragon_on_path=False)
    yield state
    stop()


@pytest.fixture()
def world(tools, tmp_path):
    """The same node with ~/.local/bin on the PATH of ssh commands, to prove everything after the first probe."""
    state, stop = build_world(tools, tmp_path, ragon_on_path=True)
    yield state
    stop()


def ragon_pair(w, port=None):
    env = {"HOME": str(w["client"]), "PATH": os.environ.get("PATH", ""), "USER": w["user"], "SSH_AUTH_SOCK": w["agent"]}
    return subprocess.run(
        [RAGON, "node", "pair", f"{w['user']}@127.0.0.1", str(port or w["port"])],
        env=env, capture_output=True, text=True, timeout=90, stdin=subprocess.DEVNULL,
    )


def over_key(w, command):
    """What a paired client's key can do: one login, key only, host key pinned to the node."""
    return subprocess.run(
        [w["tools"]["ssh"], "-i", str(w["key"]), "-o", "IdentitiesOnly=yes", "-p", str(w["port"]), "-o", "BatchMode=yes",
         "-o", f"UserKnownHostsFile={w['known']}", "-o", f"HostKeyAlias=ragon-node-{NODE_ID}", "-o", "StrictHostKeyChecking=yes",
         f"{w['user']}@127.0.0.1", command],
        capture_output=True, text=True, timeout=60, stdin=subprocess.DEVNULL,
    )


def test_pair_with_a_node_installed_the_way_install_sh_leaves_it(installed_node):
    """Fails today: the probe runs the bare command `ragon node id`, which a node with ragon only in ~/.local/bin does not find."""
    done = ragon_pair(installed_node)
    assert done.returncode == 0, done.stdout + done.stderr
    assert "Paired with" in done.stdout


def test_pair_with_a_real_node_over_real_ssh(world):
    done = ragon_pair(world)
    assert done.returncode == 0, done.stdout + done.stderr
    assert "Paired with" in done.stdout
    record = json.loads((world["client"] / ".config" / "dreamference" / "nodes" / f"{NODE_ID}.json").read_text())
    assert record["node"] == NODE_ID and record["user"] == world["user"] and record["ssh_port"] == world["port"]
    # The node now holds one forced-command line for the key, carrying the node's own binary.
    lines = (world["node"] / ".ssh" / "authorized_keys").read_text().splitlines()
    assert len(lines) == 1 and re.search(r'command="[^"]*/ragon node serve-job --key [0-9a-f]{16}"', lines[0]), lines
    assert "restrict" in lines[0] or "no-pty" in lines[0]
    # And the host key is pinned under the node's id, not its address.
    assert f"ragon-node-{NODE_ID}" in world["known"].read_text()


def test_a_paired_key_reaches_node_operations_and_nothing_else(world):
    assert ragon_pair(world).returncode == 0
    info = over_key(world, "info")
    assert info.returncode == 0, info.stderr
    assert json.loads(info.stdout)["node"] == NODE_ID
    # Anything that is not a node operation is refused by the forced command, never run.
    marker = world["node"] / "ran"
    refused = over_key(world, f"touch {marker}; id")
    assert refused.returncode == 2 and not marker.exists(), (refused.stdout, refused.stderr)
    # The paired key can unpair itself, and then its login no longer works.
    assert over_key(world, "unpair").stdout.strip() == "unpaired"
    assert (world["node"] / ".ssh" / "authorized_keys").read_text().strip() == ""
    # (the bootstrap file still lists the key in this harness, so the login now runs no forced command)
    assert over_key(world, "info").returncode != 0 or "node" not in over_key(world, "info").stdout


def test_a_different_host_key_for_the_same_node_is_refused(world):
    assert ragon_pair(world).returncode == 0
    # Replace the pinned key with another one: the next login must stop, not fall back to asking.
    known = world["known"]
    other = world["run"] / "other"
    subprocess.run([world["tools"]["ssh-keygen"], "-q", "-t", "ed25519", "-N", "", "-f", str(other)], check=True)
    pub = Path(str(other) + ".pub").read_text().split()
    lines = [l for l in known.read_text().splitlines() if not l.startswith(f"ragon-node-{NODE_ID} ")]
    known.write_text("\n".join(lines + [f"ragon-node-{NODE_ID} {pub[0]} {pub[1]}"]) + "\n")
    changed = over_key(world, "info")
    assert changed.returncode != 0 and "host key verification failed" in changed.stderr.lower()
