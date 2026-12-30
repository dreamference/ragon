"""The reverse tunnel's rendered unit, run by the real OpenSSH client (audit row 139).

`render_unit` is parsed back out of the unit file (systemd quoting undone) and its argv is given to
`ssh -G`, which exits 255 on any unknown `-o` option or malformed `-R` forward; then the same argv
(with only the destination and port pointed at a loopback `sshd`) opens the real reverse forward
under the box's real `authorized_keys` line and a byte goes through it.
"""

import getpass
import pathlib
import shlex
import shutil
import socket
import subprocess
import threading
import time

import pytest

from dreamference.remote import RemoteTunnel
from dreamference.remote.remote_settings import (
    BOX_HOOKS_TUNNEL_PORT,
    BOX_TUNNEL_PORT,
    CONTROL_PLANE_PORT,
)

SSH = shutil.which("ssh")
SSHD = shutil.which("sshd") or (
    "/usr/sbin/sshd" if pathlib.Path("/usr/sbin/sshd").exists() else None
)
pytestmark = [
    pytest.mark.skipif(not SSH, reason="OpenSSH client not installed"),
    pytest.mark.loopback_ssh,
]


def _exec_argv(unit: str) -> list[str]:
    line = next(ln for ln in unit.splitlines() if ln.startswith("ExecStart="))
    text = line[len("ExecStart=") :].replace("%%", "%").replace("$$", "$")
    return shlex.split(text)


def _free(port: int) -> bool:
    """Whether nothing listens on the loopback `port`; refused, the probe leaves no connection."""
    with socket.socket() as probe:
        return probe.connect_ex(("127.0.0.1", port)) != 0


def _arrives(plane: socket.socket, wait: float) -> bool:
    """Whether the listener receives one connection within `wait` seconds; it is closed unread."""
    plane.settimeout(max(wait, 0.1))
    try:
        inbound, _ = plane.accept()
    except TimeoutError:
        return False
    inbound.close()
    return True


def _read_ping(inbound: socket.socket) -> bool:
    """Whether one forwarded connection carries `ping` (the readiness probe's is empty)."""
    with inbound:
        inbound.settimeout(5)
        try:
            return inbound.recv(4) == b"ping"
        except OSError:
            return False


def _ping_arrived(plane: socket.socket, wait: float) -> bool:
    """Whether `ping` arrives at the listener within `wait` seconds."""
    end = time.time() + wait
    while time.time() < end:
        plane.settimeout(max(end - time.time(), 0.1))
        try:
            inbound, _ = plane.accept()
        except TimeoutError:
            return False
        if _read_ping(inbound):
            return True
    return False


def _ping_once(port: int, plane: socket.socket, wait: float) -> bool:
    """One fresh connection through the forward, `ping` sent, the listener watched."""
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=10) as client:
            client.sendall(b"ping")
            return _ping_arrived(plane, wait)
    except OSError:
        time.sleep(0.5)
        return False


def _ping_through(port: int, plane: socket.socket, attempts: int = 6, wait: float = 10) -> bytes:
    """Send `ping` through the forward until the listener at its far end has received it.

    The readiness probe also came through, empty, and a connection that the forward loses (a
    loaded machine, a probe closed before the tunnel connected it) must not end the test: each
    attempt opens a fresh connection and waits `wait` seconds for it (#2370).
    """
    if any(_ping_once(port, plane, wait) for _ in range(attempts)):
        return b"ping"
    raise AssertionError("ping never reached the control-plane listener through the tunnel")


def test_the_ping_is_sent_again_when_the_forward_loses_the_first_connection():
    """Bug #2370: the forward lost one connection, the single accept() waited out its time and failed."""
    with (
        socket.create_server(("127.0.0.1", 0)) as plane,
        socket.create_server(("127.0.0.1", 0)) as forward,
    ):
        lost = []

        def relay():
            while True:
                try:
                    conn, _ = forward.accept()
                except OSError:
                    return
                if not lost:  # the first connection goes nowhere, as under a loaded machine
                    lost.append(conn)
                    continue
                with conn, socket.create_connection(plane.getsockname()) as onward:
                    onward.sendall(conn.recv(4))

        threading.Thread(target=relay, daemon=True).start()
        port = forward.getsockname()[1]
        with pytest.raises(AssertionError, match="never reached"):
            _ping_through(port, plane, attempts=1, wait=1)  # the old single try
        assert _ping_through(port, plane, wait=2) == b"ping"


def test_the_rendered_units_command_line_is_accepted_by_the_real_ssh_client():
    argv = _exec_argv(RemoteTunnel.render_unit("box.example.org", hooks=True))
    result = subprocess.run([SSH, "-G", *argv[1:]], capture_output=True, text=True, timeout=30)
    assert result.returncode == 0, result.stderr
    config = result.stdout
    assert "exitonforwardfailure yes" in config and "batchmode yes" in config
    assert f"remoteforward [127.0.0.1]:{BOX_TUNNEL_PORT} [127.0.0.1]:" in config
    assert f"remoteforward [127.0.0.1]:{BOX_HOOKS_TUNNEL_PORT} [127.0.0.1]:" in config
    assert "stricthostkeychecking true" in config


def test_ssh_rejects_an_option_it_does_not_know_so_the_check_above_can_fail():
    argv = _exec_argv(RemoteTunnel.render_unit("box.example.org"))
    argv.insert(1, "-o")
    argv.insert(2, "NonExistentSshOptionThatKillsTunnel=yes")
    result = subprocess.run([SSH, "-G", *argv[1:]], capture_output=True, text=True, timeout=30)
    assert result.returncode == 255


@pytest.mark.skipif(not SSHD, reason="sshd not installed")
def test_the_rendered_unit_opens_a_real_reverse_forward_against_a_loopback_sshd(tmp_path):
    if not _free(BOX_TUNNEL_PORT):
        pytest.skip("the box's tunnel port is in use on this machine")
    me = getpass.getuser()
    RemoteTunnel.key().parent.mkdir(parents=True, exist_ok=True)
    public = RemoteTunnel.public_key()
    assert public, "ssh-keygen made the tunnel's key"
    host_key = tmp_path / "host_key"
    subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(host_key)], check=True)
    authorized = tmp_path / "authorized_keys"
    authorized.write_text(RemoteTunnel.authorized_line(public) + "\n")
    authorized.chmod(0o600)
    with socket.socket() as pick:
        pick.bind(("127.0.0.1", 0))
        sshd_port = pick.getsockname()[1]
    config = tmp_path / "sshd_config"
    config.write_text(
        f"Port {sshd_port}\nListenAddress 127.0.0.1\nHostKey {host_key}\n"
        f"AuthorizedKeysFile {authorized}\nPidFile {tmp_path / 'sshd.pid'}\n"
        "PasswordAuthentication no\nStrictModes no\nUsePAM no\n"
    )
    RemoteTunnel.write_known_host(
        f"[127.0.0.1]:{sshd_port}", (tmp_path / "host_key.pub").read_text()
    )
    argv = _exec_argv(RemoteTunnel.render_unit("box.example.org"))
    argv[-1] = f"{me}@127.0.0.1"
    argv[1:1] = ["-p", str(sshd_port)]
    # A listener standing for the control plane at the tunnel's local end: only that port of the
    # `-R` spec is swapped (this machine may run the real one on the fixed port).
    with socket.socket() as plane:  # noqa: PLR1702
        plane.bind(("127.0.0.1", 0))
        index = argv.index(f"127.0.0.1:{BOX_TUNNEL_PORT}:127.0.0.1:{CONTROL_PLANE_PORT}")
        argv[index] = f"127.0.0.1:{BOX_TUNNEL_PORT}:127.0.0.1:{plane.getsockname()[1]}"
        plane.listen(1)
        plane.settimeout(20)
        daemon = subprocess.Popen([SSHD, "-D", "-e", "-f", str(config)], stderr=subprocess.PIPE)
        tunnel = None
        try:
            start_deadline = time.monotonic() + 30
            while _free(sshd_port):
                assert daemon.poll() is None, daemon.stderr.read()
                assert time.monotonic() < start_deadline, "sshd did not listen"
                time.sleep(0.05)
            tunnel = subprocess.Popen(argv, stderr=subprocess.PIPE, text=True)
            deadline = time.time() + 20
            # A bound port only says sshd took the forward; the forward is there once it carries. The
            # poll connects exactly once, when the port is bound, and that connection is the one waited
            # for at the listener before the ping: the queue of `listen(1)` holds two, and behind the
            # probes left there the ping's own connection was dropped and came back only at a later
            # SYN retransmission, seconds behind. Nothing is left queued when the ping follows.
            while time.time() < deadline and _free(BOX_TUNNEL_PORT):
                assert tunnel.poll() is None, tunnel.stderr.read()
                time.sleep(0.2)
            carried = _arrives(plane, deadline - time.time())
            assert carried, "the box's reverse forward never carried a connection to the listener"
            assert _ping_through(BOX_TUNNEL_PORT, plane) == b"ping"
        finally:
            for proc in (tunnel, daemon):
                if proc and proc.poll() is None:
                    proc.terminate()
                    proc.wait(timeout=10)
