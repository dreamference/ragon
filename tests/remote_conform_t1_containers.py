"""Conformance T1 (spec §10.2, owner Q9): Linux trust of the primary's CA, in a Debian and a Fedora container.

Run on a box with docker (`python tests/remote_conform_t1_containers.py`), not by pytest: tests/conftest.py
refuses every real docker command from a test, rightly. tests/test_remote_conform_t1.py covers what needs
no docker (the stand-in primary, the certificates, the docker command line) in the suite.

In each container the installer's CA step (`ragon node remote trust-ca`) puts the test CA of a stand-in
primary into the system store. An unmodified `codex --remote wss://…` then attaches with no variable
set; before the step and after `ragon node remote trust-ca --remove` (the uninstaller's step) the same
attach fails at the TLS handshake. The primary is a TLS stand-in on the host's loopback; the containers
share the host network, so nothing leaves the machine.

Needs docker with `debian:trixie-slim` and `fedora:latest` (pulled on first use), openssl, and
`RAGON_CONFORM_CODEX` and `RAGON_CONFORM_RAGON` (tests/remote_conform.py) naming binaries that run in
those images (a static or recent-glibc build). The Debian image gets `ca-certificates` through apt,
as a real Debian install has it. Exit 0 when every image passes.
"""

import base64
import hashlib
import json
import os
import pty
import select
import shutil
import socket
import ssl
import struct
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

from bound_home import bind

NODE_ID = "0123abcd-4567-89ab-cdef-0123456789ab"
GUID = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
IMAGES = {
    "debian": (
        "debian:trixie-slim",
        "apt-get update -qq >/dev/null && apt-get install -y -qq ca-certificates >/dev/null",
    ),
    "fedora": ("fedora:latest", "true"),
}


def openssl(*args, cwd):
    subprocess.run(["openssl", *args], cwd=cwd, check=True, capture_output=True)


def make_certificates(folder: Path):
    """A test CA and a server certificate for `localhost` / 127.0.0.1 signed by it."""
    (folder / "ca.cnf").write_text(
        "[req]\ndistinguished_name = name\nx509_extensions = ca\n[name]\n[ca]\n"
        "basicConstraints = critical,CA:TRUE\nkeyUsage = critical,keyCertSign,cRLSign\n"
        "subjectKeyIdentifier = hash\nauthorityKeyIdentifier = keyid:always\n",
        encoding="utf-8",
    )
    openssl(
        "req",
        "-x509",
        "-sha256",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-keyout",
        "ca.key",
        "-out",
        "ca.pem",
        "-days",
        "2",
        "-subj",
        "/CN=conform test CA",
        "-config",
        "ca.cnf",
        cwd=folder,
    )
    openssl(
        "req",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-keyout",
        "server.key",
        "-out",
        "server.csr",
        "-subj",
        "/CN=localhost",
        cwd=folder,
    )
    (folder / "ext").write_text(
        "subjectAltName=DNS:localhost,IP:127.0.0.1\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n"
        "subjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid\n"
    )
    openssl(
        "x509",
        "-req",
        "-sha256",
        "-in",
        "server.csr",
        "-CA",
        "ca.pem",
        "-CAkey",
        "ca.key",
        "-CAcreateserial",
        "-out",
        "server.pem",
        "-days",
        "2",
        "-extfile",
        "ext",
        cwd=folder,
    )


class Primary:
    """A TLS listener that completes a WebSocket upgrade and records the first request frame's method."""

    def __init__(self, folder: Path):
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(folder / "server.pem", folder / "server.key")
        self.sock = socket.socket()
        self.sock.bind(("127.0.0.1", 0))
        self.sock.listen(8)
        self.port = self.sock.getsockname()[1]
        self.context = context
        self.methods = []
        threading.Thread(target=self.loop, daemon=True).start()

    def loop(self):
        while True:
            try:
                conn, _ = self.sock.accept()
            except OSError:
                return
            threading.Thread(target=self.serve, args=(conn,), daemon=True).start()

    def serve(self, conn):
        try:
            tls = self.context.wrap_socket(conn, server_side=True)
        except (ssl.SSLError, OSError):
            return
        try:
            head = b""
            while b"\r\n\r\n" not in head:
                chunk = tls.recv(4096)
                if not chunk:
                    return
                head += chunk
            key = next(
                (
                    line.split(b":", 1)[1].strip()
                    for line in head.split(b"\r\n")
                    if line.lower().startswith(b"sec-websocket-key")
                ),
                b"",
            )
            accept = base64.b64encode(hashlib.sha1(key + GUID).digest())
            tls.sendall(
                b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n"
                b"Connection: Upgrade\r\nSec-WebSocket-Accept: " + accept + b"\r\n\r\n"
            )
            self.methods.append(read_method(tls))
        except (ssl.SSLError, OSError):
            pass
        finally:
            tls.close()

    def close(self):
        self.sock.close()


def read_exact(tls, count):
    data = b""
    while len(data) < count:
        chunk = tls.recv(count - len(data))
        if not chunk:
            break
        data += chunk
    return data


def read_method(tls):
    """The `method` of the first masked text frame a client sends."""
    second = read_exact(tls, 2)[1]
    size = second & 0x7F
    if size == 126:
        size = struct.unpack(">H", read_exact(tls, 2))[0]
    elif size == 127:
        size = struct.unpack(">Q", read_exact(tls, 8))[0]
    mask = read_exact(tls, 4) if second & 0x80 else b"\0\0\0\0"
    payload = bytes(byte ^ mask[index % 4] for index, byte in enumerate(read_exact(tls, size)))
    return json.loads(payload).get("method")


def attach(variable):
    """`$variable` names the port of the stand-in that counts this attach (Codex refuses a path in the address)."""
    # `--foreground`: the TUI reads the terminal, which a `timeout` in its own process group may not.
    return (
        "CODEX_HOME=/root/codex-home timeout --foreground 8 /conform/codex "
        f"--remote wss://localhost:${variable} || true"
    )


def container_script(tag_steps=True):
    """The shell run in the container: three attaches told apart by port, the CA step between them."""
    return (
        f"{attach('PORT_BEFORE')}; /conform/ragon node remote trust-ca; {attach('PORT_ATTACHED')}; "
        f"/conform/ragon node remote trust-ca --remove; {attach('PORT_AFTER')}"
    )


def docker_command(image, setup, folder, codex, ragon, ports):
    """The `docker run` of one image: throwaway, host network, the two binaries and the CA read-only."""
    shell = (
        "set -e; export HOME=/root CODEX_HOME=/root/ragon-home; "
        "mkdir -p /root/codex-home; cp -r /conform/ragon-home $CODEX_HOME; "
        f"{setup}; {container_script()}"
    )
    return [
        "docker",
        "run",
        "--rm",
        "-it",
        "--network",
        "host",
        "-v",
        f"{codex}:/conform/codex:ro",
        "-v",
        f"{ragon}:/conform/ragon:ro",
        "-v",
        f"{folder}/ragon-home:/conform/ragon-home:ro",
        "-e",
        f"PORT_BEFORE={ports[0]}",
        "-e",
        f"PORT_ATTACHED={ports[1]}",
        "-e",
        f"PORT_AFTER={ports[2]}",
        image,
        "sh",
        "-c",
        shell,
    ]


def verdict(before, attached, after):
    """The failures in the methods each stand-in saw: a list of sentences, empty when T1 holds."""
    failures = []
    if before:
        failures.append("before the CA step the handshake must fail")
    if "initialize" not in attached:
        failures.append("after trust-ca an unmodified codex must attach with no variable set")
    if after:
        failures.append("after the removal the attach must fail again")
    return failures


def run_in_pty(argv, limit):
    """Runs `argv` with a pseudo terminal for its stdio and answers the terminal queries of Codex's TUI.

    `codex --remote` is a TUI: it needs a terminal on stdin and stdout and asks it for the cursor position
    before it dials. Returns (exit code, raw output).
    """
    master, slave = pty.openpty()
    proc = subprocess.Popen(argv, stdin=slave, stdout=slave, stderr=slave, close_fds=True)
    os.close(slave)
    output, end = b"", time.time() + limit
    while time.time() < end and proc.poll() is None:
        ready, _, _ = select.select([master], [], [], 0.2)
        if master not in ready:
            continue
        try:
            data = os.read(master, 4096)
        except OSError:
            break
        output += data
        for query, answer in (
            (b"\x1b[6n", b"\x1b[1;1R"),
            (b"\x1b[c", b"\x1b[?1;2c"),
            (b"\x1b[?u", b"\x1b[?0u"),
        ):
            if query in data:
                os.write(master, answer)
    if proc.poll() is None:
        proc.kill()
    os.close(master)
    return proc.wait(), output


def run_image(name, folder, codex, ragon):
    image, setup = IMAGES[name]
    bind(folder / "ragon-home", NODE_ID, folder / "ca.pem")
    stand_ins = [Primary(folder) for _ in range(3)]
    try:
        code, output = run_in_pty(
            docker_command(image, setup, folder, codex, ragon, [one.port for one in stand_ins]), 300
        )
        seen = [list(one.methods) for one in stand_ins]
    finally:
        for one in stand_ins:
            one.close()
    tail = output.decode("latin-1")[-400:]
    problems = ([f"docker exited {code}: {tail}"] if code else []) + verdict(*seen)
    return problems, seen


def main():
    codex, ragon = (
        os.environ.get("RAGON_CONFORM_CODEX", ""),
        os.environ.get("RAGON_CONFORM_RAGON", ""),
    )
    if (
        not (Path(codex).is_file() and Path(ragon).is_file())
        or shutil.which("docker") is None
        or shutil.which("openssl") is None
    ):
        print("T1 needs docker, openssl, RAGON_CONFORM_CODEX and RAGON_CONFORM_RAGON")
        return 2
    code = 0
    for name in IMAGES:
        with tempfile.TemporaryDirectory() as folder:
            make_certificates(Path(folder))
            problems, seen = run_image(
                name, Path(folder), str(Path(codex).resolve()), str(Path(ragon).resolve())
            )
        print(
            f"T1 {name}: {'FAILED ' + '; '.join(problems) + ' ' + repr(seen) if problems else 'passed'}"
        )
        code = code or int(bool(problems))
    return code


if __name__ == "__main__":
    sys.exit(main())
