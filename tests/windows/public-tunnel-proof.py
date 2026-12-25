"""The Windows public web service carries the relay's traffic to the node (tracker #1017, #254).

    python tests/windows/public-tunnel-proof.py <ragon.exe>

The generated install script runs as an administrator runs it, and the service it makes must do its
one job: keep the ssh tunnel up, under its own account and with its own key, so that what reaches the
relay's loopback ports arrives at the node's. The relay is a real SSH server on this machine
(asyncssh, port 22, the name in the hosts file) that lets in the service's key only and forwards the
two public ports only. Behind the tunnel stand-in listeners show first that every byte arrives; then
`ragon web serve` takes their place and its sign-in page is requested through the relay's port, as
the relay box's proxy asks for it. `ragon-admin web public enable` does not run on Windows yet, so the
files it writes on Linux are made here, the start permission closed to all but this account.

It makes and removes a real service, stops the machine's own sshd and edits the hosts file: only
for a machine that is thrown away.
"""

import asyncio
import contextlib
import datetime
import os
import shutil
import signal
import socket
import ssl
import struct
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import asyncssh
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec

from dreamference.remote.remote_public_route import (
    NODE_HTTP_PORT,
    NODE_PUBLIC_PORT,
    PUBLIC_HTTP_TUNNEL_PORT,
    PUBLIC_TUNNEL_PORT,
    RemotePublicRoute,
)
from dreamference.remote.remote_windows_service import ADMINS_SID, SERVICE_NAME, STATE_DIR_DEFAULT
from dreamference.remote.remote_windows_service import RemoteWindowsService as Service

RELAY = "relay.example.org"
USER = "tunnel"
LOOPBACK = "127.0.0.1"
SSH_PORT = 22
PROGRAM = Path("C:/Program Files/Ragon/ragon.exe")
STATE = Path(STATE_DIR_DEFAULT)
HOSTS = Path(os.environ.get("SYSTEMROOT", "C:/Windows"), "System32/drivers/etc/hosts")
SETTINGS = Path.home() / ".config" / "dreamference" / "config.toml"
ROUTES = {PUBLIC_TUNNEL_PORT: NODE_PUBLIC_PORT, PUBLIC_HTTP_TUNNEL_PORT: NODE_HTTP_PORT}
# The service starts a tunnel that ended again after 10 seconds.
UP_WITHIN = 45.0
# What haproxy puts first on a connection, then more than one ssh packet of every byte value.
CONFIG = Path.home() / ".config" / "dreamference"
PAGE = "page.example.org"
SECRET = "0123456789abcdef" * 4
# `ROUTE_TLV` in ragon-rs/web/src/public.rs: where the relay's proxy puts the route's secret.
ROUTE_TLV = 0x05
PAGE_FILES = (CONFIG / "web-public.toml", CONFIG / "web-public.resume")
PERMISSION = PAGE_FILES[1]
PAYLOAD = b"\r\n\r\n\0\r\nQUIT\n\x21\x11\0\x0c" + bytes(range(256)) * 512


class Relay(asyncssh.SSHServer):
    """The relay box's sshd: one account, one key, two forwards."""

    sign_ins = 0

    def begin_auth(self, username: str) -> bool:
        return True

    def server_requested(self, listen_host: str, listen_port: int) -> bool:
        return listen_host == LOOPBACK and listen_port in ROUTES

    def auth_completed(self) -> None:
        type(self).sign_ins += 1


def check(condition: object, what: str) -> None:
    if not condition:
        raise SystemExit(f"FAILED: {what}")
    print(f"  ok: {what}", flush=True)


def run(*argv: str) -> subprocess.CompletedProcess[str]:
    done = subprocess.run(argv, capture_output=True, text=True, check=False)
    print(argv[0], done.returncode, done.stdout.strip(), done.stderr.strip(), flush=True)
    return done


def give_to_administrators(path: Path) -> None:
    """The built-in Administrator, whom the hosted runner uses, owns what it makes; the scripts refuse that."""
    check(run("icacls.exe", str(path), "/setowner", f"*{ADMINS_SID}").returncode == 0, "owner set")


def record_host_key(public: str) -> None:
    known = STATE / "known_hosts"
    known.write_text(f"{RELAY} {public}")
    give_to_administrators(known)


async def script(text: str) -> subprocess.CompletedProcess[str]:
    path = Path(tempfile.mkdtemp(dir=os.environ.get("RUNNER_TEMP")), "script.ps1")
    path.write_bytes(text.encode())
    argv = ("powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(path))
    return await asyncio.to_thread(run, *argv)


def running() -> bool:
    return "RUNNING" in run("sc.exe", "query", SERVICE_NAME).stdout


async def node_listener(port: int) -> asyncio.Server:
    """A listener on the node's port: it answers with its own port, then with what it was sent."""

    async def answer(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        with contextlib.suppress(
            asyncio.IncompleteReadError
        ):  # only a look whether the port is open
            sent = await reader.readexactly(len(PAYLOAD))
            writer.write(b"%d:" % port + sent)
            await writer.drain()
        writer.close()

    return await asyncio.start_server(answer, LOOPBACK, port)


async def through(port: int) -> bytes:
    """What the relay's port answers to PAYLOAD; empty when the tunnel is not up."""
    try:
        reader, writer = await asyncio.open_connection(LOOPBACK, port)
    except OSError:
        return b""
    writer.write(PAYLOAD)
    await writer.drain()
    answer = await asyncio.wait_for(reader.read(-1), 20)
    writer.close()
    return answer


def close_to_others(path: Path) -> None:
    """This account owns the file and stands alone in its access list."""
    said = run("whoami.exe", "/user", "/fo", "csv", "/nh").stdout
    me = "*" + said.strip().rsplit('"', 2)[1]
    # A folder that hands nothing down leaves a new file entries of its own for the system and the
    # administrators (#1832), which taking the inherited ones away does not remove.
    machine = ("/remove", "*S-1-5-18", "/remove", f"*{ADMINS_SID}")
    for words in (("/setowner", me), ("/inheritance:r", "/grant:r", f"{me}:F"), machine):
        check(run("icacls.exe", str(path), *words).returncode == 0, f"{path.name} {words[0]}")


def make_page_files() -> str:
    """What `ragon-admin web public enable --staging` leaves on Linux; the certificate's PEM."""
    key = ec.generate_private_key(ec.SECP256R1())
    name = x509.Name([x509.NameAttribute(x509.NameOID.COMMON_NAME, PAGE)])
    now = datetime.datetime.now(datetime.UTC)
    certificate = (
        x509.CertificateBuilder()
        .subject_name(name)
        .issuer_name(name)
        .public_key(key.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(now - datetime.timedelta(hours=1))
        .not_valid_after(now + datetime.timedelta(days=30))
        .add_extension(x509.SubjectAlternativeName([x509.DNSName(PAGE)]), critical=False)
        .sign(key, hashes.SHA256())
        .public_bytes(serialization.Encoding.PEM)
        .decode()
    )
    private = key.private_bytes(
        serialization.Encoding.PEM,
        serialization.PrivateFormat.PKCS8,
        serialization.NoEncryption(),
    ).decode()
    for path, text in {
        PAGE_FILES[0]: f'enabled = true\nname = "{PAGE}"\nstaging = true\n',
        PERMISSION: "1",
        CONFIG / "web-public" / "staging" / PAGE / "serving.pem": private + certificate,
    }.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(text.encode())
        close_to_others(path)
    check(RemotePublicRoute.write_route_secret(SECRET), "the route secret is written privately")
    return certificate


def remove_page_files() -> None:
    for path in PAGE_FILES:
        path.unlink(missing_ok=True)
    shutil.rmtree(CONFIG / "web-public", ignore_errors=True)
    shutil.rmtree(CONFIG / "remote", ignore_errors=True)


def read_all(stream: ssl.SSLSocket) -> bytes:
    """Everything up to the end; a server may close without a TLS goodbye."""
    answer = b""
    with contextlib.suppress(ssl.SSLError, ConnectionError):
        while part := stream.recv(65536):
            answer += part
    return answer


def sign_in_page(certificate: str) -> str:
    """The answer of the relay's TLS port to a visitor, behind the header the relay's proxy sends."""
    tag = SECRET.encode()
    addresses = bytes([203, 0, 113, 7, 10, 0, 0, 1]) + struct.pack(">HH", 40000, 443)
    body = addresses + struct.pack(">BH", ROUTE_TLV, len(tag)) + tag
    header = b"\r\n\r\n\0\r\nQUIT\n\x21\x11" + struct.pack(">H", len(body)) + body
    context = ssl.create_default_context(cadata=certificate)
    with socket.create_connection((LOOPBACK, PUBLIC_TUNNEL_PORT), 10) as plain:
        plain.sendall(header)
        with context.wrap_socket(plain, server_hostname=PAGE) as stream:
            stream.sendall(
                f"GET /auth/signin HTTP/1.1\r\nHost: {PAGE}\r\nConnection: close\r\n\r\n".encode()
            )
            return read_all(stream).decode(errors="replace")


async def prove_page(work: Path) -> None:
    """The real web server behind the service's tunnel."""
    certificate = make_page_files()
    log = work / "web.log"
    ragon_home = work / "ragon-home"
    ragon_home.mkdir()
    with log.open("wb") as out:
        web = subprocess.Popen(
            [str(PROGRAM), "web", "serve"],
            stdout=out,
            stderr=subprocess.STDOUT,
            env={**os.environ, "HOME": str(Path.home()), "CODEX_HOME": str(ragon_home)},
            creationflags=subprocess.CREATE_NEW_PROCESS_GROUP,
        )
    try:

        async def answers() -> bool:
            if web.poll() is not None:
                return True
            return f"Public page for {PAGE}" in log.read_text(errors="replace")

        await wait_for(answers, 60)
        print(log.read_text(errors="replace"), flush=True)
        check(web.poll() is None and await answers(), "ragon web serve opens the public page")
        check(running(), "the service is still running")
        page = await asyncio.to_thread(sign_in_page, certificate)
        check(
            page.startswith("HTTP/1.1 200 ") and "/auth/signin.js" in page,
            "the public page answers through the service's tunnel",
        )
        web.send_signal(signal.CTRL_BREAK_EVENT)
        check(await asyncio.to_thread(web.wait, 60) == 0, "the web server stops cleanly")
        check(PERMISSION.read_bytes() == b"1", "a clean stop grants the next start")
    finally:
        if web.poll() is None:
            web.kill()
            web.wait()


async def wait_for(ready, seconds: float) -> bool:
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if await ready():
            return True
        await asyncio.sleep(0.5)
    return False


async def relay_port_open() -> bool:
    try:
        socket.create_connection((LOOPBACK, PUBLIC_TUNNEL_PORT), 1).close()
    except OSError:
        return False
    return True


def free_ssh_port() -> None:
    """The hosted image runs an sshd of its own on the port the service dials."""
    if "RUNNING" not in run("sc.exe", "query", "sshd").stdout:
        return
    check(run("net.exe", "stop", "sshd").returncode == 0, "the machine's own sshd is stopped")


async def prove(work: Path) -> None:
    host_key = asyncssh.generate_private_key("ssh-ed25519")
    keys = work / "authorized_keys"
    listeners = [await node_listener(port) for port in ROUTES.values()]

    print("The install script makes the service and starts it", flush=True)
    done = await script(Service.install_script(RELAY, USER))
    check(done.returncode == 0 and "ragon-public-web-ready" in done.stdout, "the script says ready")
    check(running(), "the service is running")

    keys.write_text((STATE / "tunnel_ed25519.pub").read_text())
    relay = await asyncssh.listen(
        LOOPBACK,
        SSH_PORT,
        server_factory=Relay,
        server_host_keys=[host_key],
        authorized_client_keys=str(keys),
    )

    print("A relay whose host key is not on record", flush=True)
    stranger = asyncssh.generate_private_key("ssh-ed25519").export_public_key().decode()
    record_host_key(stranger)
    await asyncio.sleep(15)
    check(Relay.sign_ins == 0 and not await relay_port_open(), "the service does not sign in to it")

    print("The relay of record", flush=True)
    record_host_key(host_key.export_public_key().decode())
    check(await wait_for(relay_port_open, UP_WITHIN), "the tunnel comes up")
    check(Relay.sign_ins == 1, "the service signed in with the key the script made")
    for port, node_port in ROUTES.items():
        answer = await through(port)
        check(answer == b"%d:" % node_port + PAYLOAD, f"relay port {port} reaches {node_port}")

    print("The page itself", flush=True)
    for listener in listeners:
        listener.close()
        await listener.wait_closed()
    await prove_page(work)

    print("Stopping the service", flush=True)
    check(run("sc.exe", "stop", SERVICE_NAME).returncode == 0, "the service takes the stop")

    async def gone() -> bool:
        return not await relay_port_open()

    check(await wait_for(gone, 20), "the tunnel is down")
    relay.close()


def main() -> None:
    PROGRAM.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy(sys.argv[1], PROGRAM)
    check(not SETTINGS.exists() and not STATE.exists(), "nothing is left from an earlier run")
    # The node's install makes this folder; the script refuses to make the state directory without it.
    STATE.parent.mkdir(exist_ok=True)
    give_to_administrators(STATE.parent)
    SETTINGS.parent.mkdir(parents=True, exist_ok=True)
    SETTINGS.write_text("[features]\npublic_web = true\n")
    hosts = HOSTS.read_bytes()
    HOSTS.write_bytes(hosts + f"\r\n{LOOPBACK} {RELAY}\r\n".encode())
    free_ssh_port()
    try:
        asyncio.run(prove(Path(tempfile.mkdtemp())))
    finally:
        HOSTS.write_bytes(hosts)
        remove_page_files()
        purged = asyncio.run(script(Service.uninstall_script(purge_key=True)))
        SETTINGS.unlink()
        PROGRAM.unlink(missing_ok=True)
    check(purged.returncode == 0 and not STATE.exists(), "the purge leaves nothing")
    print("Public web service tunnel checks passed.")


if __name__ == "__main__":
    main()
