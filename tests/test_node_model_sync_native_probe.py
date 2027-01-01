"""A launcher that cannot answer the model-sync probe is no native sync, never a crash."""

import getpass
import os
import select
import shlex
import shutil
import socket
import socketserver
import subprocess
import threading
import time
from hashlib import sha256
from pathlib import Path

import pytest

from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry
from dreamference.node.node_model_sync import SYNC_PROTOCOL, NodeModelSync
from dreamference.node.node_pairing import NodePairing
from dreamference.runner.codex_installer import CodexInstaller

KEY = next(iter(ModelMatrixRegistry.MATRIX))


@pytest.mark.parametrize("failure", [subprocess.TimeoutExpired("probe", 15), FileNotFoundError()])
def test_a_launcher_that_cannot_run_is_not_a_native_receiver(monkeypatch, failure):
    def broken(*_args, **_kwargs):
        raise failure

    monkeypatch.setattr(subprocess, "run", broken)
    assert NodeModelSync._supports_native("/launcher", KEY) is False


@pytest.mark.parametrize("failure", [subprocess.TimeoutExpired("probe", 15), FileNotFoundError()])
def test_the_receiver_refuses_so_the_sender_takes_the_old_transfer(monkeypatch, failure):
    def broken(*_args, **_kwargs):
        raise failure

    monkeypatch.setattr(
        CodexInstaller, "get_codex_executable", classmethod(lambda cls: "/launcher")
    )
    monkeypatch.setattr(subprocess, "run", broken)
    assert NodeModelSync.native_receive(KEY, True) == 2


def forward_ssh(client, channel, receiver_ready, relay_expired):
    # Leave both sockets open when the authenticated remote command starts.
    silent_until = None
    while True:
        ready, _, _ = select.select([client, channel], [], [], 0.05)
        if silent_until is None and receiver_ready.exists():
            silent_until = time.monotonic() + 9
        if silent_until is not None and time.monotonic() >= silent_until:
            relay_expired.set()
            return
        for source in ready:
            data = source.recv(65536)
            if not data:
                return
            if silent_until is None:
                target = channel if source is client else client
                target.sendall(data)


def silent_ssh_relay(sshd, config, receiver_ready, relay_expired):
    class Relay(socketserver.BaseRequestHandler):
        def handle(self):
            with socket.socket() as private:
                private.bind(("localhost", 0))
                private.listen(1)
                with (
                    socket.create_connection(private.getsockname(), timeout=5) as channel,
                    private.accept()[0] as peer,
                    config.with_name("sshd.log").open("ab") as log,
                    subprocess.Popen(
                        [sshd, "-i", "-e", "-f", config], stdin=peer, stdout=peer, stderr=log
                    ),
                ):
                    peer.close()
                    try:
                        forward_ssh(self.request, channel, receiver_ready, relay_expired)
                    finally:
                        channel.shutdown(socket.SHUT_RDWR)

    return Relay


@pytest.mark.loopback_ssh
def test_established_copy_reports_unresponsive_ssh_peer(monkeypatch, tmp_path, capsys):
    sshd = shutil.which("sshd") or "/usr/sbin/sshd"
    if os.name != "posix" or not Path(sshd).is_file() or not shutil.which("ssh-keygen"):
        pytest.skip("OpenSSH server and key generator are required")

    def key(name):
        private = tmp_path / name
        subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", private], check=True)
        return private

    node = "a" * 32
    host_key, client_key = key("host_key"), key("client_key")
    pins = tmp_path / "known_hosts"
    pins.write_text(f"{NodePairing.host_alias(node)} {host_key.with_suffix('.pub').read_text()}")
    receiver_ready = tmp_path / "receiver-ready"
    adopted = tmp_path / "adopted"
    receiver = tmp_path / "receiver"
    receiver.write_text(
        "#!/bin/sh\n"
        'case "$SSH_ORIGINAL_COMMAND" in\n'
        f"  model-sync-version*) printf '%s\n' {shlex.quote(SYNC_PROTOCOL.decode())} ;;\n"
        "  model-sync-v2*)\n"
        f"    touch {shlex.quote(str(receiver_ready))}\n"
        '    if read -r payload && [ "$payload" = complete ]; then\n'
        f"      touch {shlex.quote(str(adopted))}\n"
        "    fi ;;\n"
        "  *) exit 2 ;;\n"
        "esac\n"
    )
    receiver.chmod(0o700)
    config = tmp_path / "sshd_config"
    config.write_text(
        f'HostKey "{host_key}"\n'
        f'AuthorizedKeysFile "{client_key.with_suffix(".pub")}"\n'
        f'ForceCommand "{receiver}"\n'
        "StrictModes no\n"
        "PasswordAuthentication no\n"
        "KbdInteractiveAuthentication no\n"
        "DisableForwarding yes\n"
    )

    address = socket.gethostbyname("localhost")
    relay_expired = threading.Event()
    launcher = tmp_path / "launcher"
    launcher.write_text(
        "#!/bin/sh\n"
        'if [ "$2" = model-sync-version ]; then '
        f"printf '%s\n' {shlex.quote(SYNC_PROTOCOL.decode())};"
        " else cat >/dev/null; fi\n"
    )
    launcher.chmod(0o700)
    monkeypatch.setattr(
        CodexInstaller, "get_codex_executable", classmethod(lambda cls: str(launcher))
    )
    monkeypatch.setattr(NodePairing, "key_path", classmethod(lambda cls: client_key))
    monkeypatch.setattr(NodePairing, "known_hosts", classmethod(lambda cls: pins))
    popen = subprocess.Popen

    def shorten_probe_interval(argv, *args, **kwargs):
        if argv[0] == "ssh" and argv[-1].startswith("model-sync-v2 "):
            # Exercise the configured missed-reply limit without waiting production minutes.
            argv = [
                "ServerAliveInterval=1" if arg.startswith("ServerAliveInterval=") else arg
                for arg in argv
            ]
        return popen(argv, *args, **kwargs)

    monkeypatch.setattr(subprocess, "Popen", shorten_probe_interval)
    handler = silent_ssh_relay(sshd, config, receiver_ready, relay_expired)
    with socketserver.TCPServer((address, 0), handler) as relay:
        thread = threading.Thread(target=relay.serve_forever)
        thread.start()
        try:
            record = {
                "node": node,
                "name": "receiver",
                "user": getpass.getuser(),
                "address": address,
                "address_fixed": True,
                "ssh_port": relay.server_address[1],
                "paired_by_push": True,
            }
            result = NodeModelSync._native_sync(record, KEY, tmp_path)
        finally:
            relay.shutdown()
            thread.join()
    assert receiver_ready.exists(), (tmp_path / "sshd.log").read_text()
    assert not adopted.exists()
    if relay_expired.is_set():
        raise TimeoutError("SSH waited until the fixture closed the silent transport")
    assert result == 1
    assert "the transfer stopped before adoption" in capsys.readouterr().err


def test_a_received_model_replaces_a_damaged_blob(tmp_path):
    blob = Path("models--org--m", "blobs", sha256(b"complete weights").hexdigest())
    staging, hub = tmp_path / "staging", tmp_path / "hub"
    (staging / blob).parent.mkdir(parents=True)
    (staging / blob).write_bytes(b"complete weights")
    (hub / blob).parent.mkdir(parents=True)
    (hub / blob).write_bytes(b"short")

    assert NodeModelSync._merge(staging, hub) == (1, 0)
    assert (hub / blob).read_bytes() == b"complete weights"


@pytest.mark.xfail(strict=True, reason="bug #6274: a damaged plain snapshot is kept")
@pytest.mark.parametrize(
    ("cached", "linked"),
    [(b"short", False), (b"corrupt weights!", False), (b"short", True)],
)
def test_a_received_plain_snapshot_replaces_a_damaged_file(tmp_path, cached, linked):
    revision = Path("models--org--m", "snapshots", "a" * 40)
    snapshot = revision / "nested" / "model.safetensors"
    staging, hub = tmp_path / "staging", tmp_path / "hub"
    received, target = staging / snapshot, hub / snapshot
    complete = b"complete weights"
    received.parent.mkdir(parents=True)
    received.write_bytes(complete)
    target.parent.mkdir(parents=True)
    blob = hub / revision.parts[0] / "blobs" / sha256(complete).hexdigest()
    if linked:
        blob.parent.mkdir()
        blob.write_bytes(cached)
        try:
            target.symlink_to(Path("../../..") / "blobs" / blob.name)
        except OSError as error:
            pytest.skip(f"cannot create fixture symlink: {error}")
    else:
        target.write_bytes(cached)

    assert NodeModelSync._merge(staging, hub) == (1, 0)
    assert target.read_bytes() == complete
    assert not target.is_symlink()
    if linked:
        assert blob.read_bytes() == cached
