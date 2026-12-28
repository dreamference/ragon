"""A login by ssh to this Mac with a home folder, keys and an sshd of its own (runs/2961.py, runs/5190.py)."""

import hashlib
import socket
import subprocess
import time
from pathlib import Path


def key(path: Path) -> str:
    """Makes a key at `path`; its public line."""
    path.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(
        ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "", "-f", path], check=True
    )
    return " ".join(path.with_name(f"{path.name}.pub").read_text().split()[:2])


def tag(public: str) -> str:
    """What the forced command of a key names."""
    return hashlib.sha256(public.split()[1].encode()).hexdigest()[:16]


def wait(port: int) -> None:
    """Returns once something listens on `port`."""
    deadline = time.monotonic() + 20
    while True:
        try:
            socket.create_connection(("127.0.0.1", port), 1).close()
            return
        except OSError:
            if time.monotonic() > deadline:
                raise
            time.sleep(0.1)


def serve(folder: Path, home: Path) -> tuple[subprocess.Popen, int]:
    """Starts an sshd that lets in the keys of `home` and works there; it keeps its files in `folder`."""
    key(folder / "host")
    with socket.socket() as free:
        free.bind(("127.0.0.1", 0))
        port = free.getsockname()[1]
    (folder / "config").write_text(
        f"ListenAddress 127.0.0.1\nPort {port}\nHostKey {folder}/host\nPidFile none\nStrictModes no\n"
        "UsePAM no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n"
        f"AuthorizedKeysFile {home}/.ssh/authorized_keys\nSetEnv HOME={home}\n"
    )
    log = (folder / "log").open("wb")
    server = subprocess.Popen(["/usr/sbin/sshd", "-D", "-e", "-f", folder / "config"], stderr=log)
    wait(port)
    return server, port
