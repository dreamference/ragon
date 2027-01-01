"""The primary of the public door's rig: the product's own writers, run inside its container.

primary.py prepare      the node's state for the public page, from a JSON object on standard input
primary.py permit NAME  turn the page on: one start of the web service is allowed
primary.py certificate DIRECTORY NAME   order the certificate and install it
primary.py account DIRECTORY            the address of the node's account at the authority
primary.py installed NAME               the installed certificate and its chain, without the key
primary.py receive NAME print every request head that arrives on the public listener's port
primary.py tunnel HOST  keep the public page's reverse tunnel up
primary.py model FILE   the stand-in model on loopback; its address goes to FILE
"""

import json
import re
import socket
import ssl
import subprocess
import sys
import threading
import time
from email.utils import formatdate
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from dreamference.remote.remote_public_acme import AcmeClient
    from dreamference.remote.remote_public_web_store import PublicWebStore

# The pause before the tunnel is tried again (the product's unit waits 10 s).
TUNNEL_PAUSE_S = 0.2


def prepare() -> None:
    """The tunnel's key, the box's host key, the route secret and the served name."""
    from dreamference.remote.remote_public_route import RemotePublicRoute
    from dreamference.remote.remote_public_web_store import PublicWebStore
    from dreamference.remote.remote_tunnel import RemoteTunnel

    given = json.load(sys.stdin)
    for path, text in (
        (RemoteTunnel.key(), given["tunnel_key"]),
        (RemoteTunnel.known_hosts(), given["known_hosts"]),
    ):
        path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
        path.touch(mode=0o600)
        path.write_text(text)
    if not RemotePublicRoute.write_route_secret(given["route_secret"]):
        raise SystemExit("the route secret was not written")
    PublicWebStore().save_names(None, given["public_name"])


def permit(name: str) -> None:
    """The page's settings with a fresh permission for one start."""
    from dreamference.remote.remote_public_web_settings import PublicWebSettings

    PublicWebSettings().write(name, staging=True)


def acme_client(directory: str, store: "PublicWebStore") -> "AcmeClient":
    """The node's account at the rig's authority."""
    from dreamference.remote.remote_public_acme import AcmeClient, load_account_key
    from dreamference.remote.remote_public_acme_http import UrllibTransport

    return AcmeClient(
        directory,
        UrllibTransport(),
        load_account_key(store, staging=True),
        sleep=lambda seconds: time.sleep(min(seconds, 0.1)),
    )


def account(directory: str) -> None:
    """Find or make the account; print its address, as a CAA record names it."""
    from dreamference.remote.remote_public_web_store import PublicWebStore

    sys.stdout.write(acme_client(directory, PublicWebStore()).register())


def certificate(directory: str, name: str) -> None:
    """One order at the rig's authority; the web service answers the challenge."""
    from dreamference.remote.remote_public_web_store import PublicWebStore

    store = PublicWebStore()
    store.prepare(name, staging=True)
    client = acme_client(directory, store)
    # The port-80 listener answers for a name without a certificate only while it is marked so.
    with store.issuing(name):
        issued = client.obtain(name, store)
    store.install(name, issued.key_pem, issued.chain_pem, staging=True)


def installed(name: str) -> None:
    """The certificate the web service serves, read from where the product installed it."""
    from dreamference.remote.remote_public_web_store import PublicWebStore

    pem = PublicWebStore().serving(name, staging=True) or b""
    found = re.findall(rb"-----BEGIN CERTIFICATE-----.*?-----END CERTIFICATE-----\n", pem, re.S)
    sys.stdout.buffer.write(b"".join(found))


def _head(line: ssl.SSLSocket) -> str:
    """A request up to the empty line."""
    head = b""
    while b"\r\n\r\n" not in head and (more := line.recv(4096)):
        head += more
    return head.decode()


def receive(name: str) -> None:
    """In the web service's place: one request a connection, its head printed as it arrived."""
    from dreamference.remote.remote_public_route import NODE_PUBLIC_PORT
    from dreamference.remote.remote_public_web_store import SERVING, PublicWebStore

    context = ssl.create_default_context(ssl.Purpose.CLIENT_AUTH)
    context.load_cert_chain(PublicWebStore().folder(name, staging=True) / SERVING)
    with socket.create_server(("127.0.0.1", NODE_PUBLIC_PORT)) as listener:
        while True:
            line, _ = listener.accept()
            # The PROXY protocol's second version: 12 fixed bytes, two more, the length of the rest.
            start = line.recv(16, socket.MSG_WAITALL)
            line.recv(int.from_bytes(start[14:16], "big"), socket.MSG_WAITALL)
            with context.wrap_socket(line, server_side=True) as opened:
                sys.stdout.write(_head(opened))
                sys.stdout.flush()
                date = formatdate(usegmt=True)
                opened.sendall(
                    f"HTTP/1.1 200 OK\r\nDate: {date}\r\nContent-Length: 0\r\n"
                    "Connection: close\r\n\r\n".encode()
                )


def tunnel(host: str) -> None:
    """The product's ssh command, started again whenever it ends (its unit says Restart=always)."""
    from dreamference.remote.remote_public_web_tunnel import PublicWebTunnel

    while True:
        subprocess.run(PublicWebTunnel.arguments(host), check=False)
        time.sleep(TUNNEL_PAUSE_S)


def model(address_file: str) -> None:
    """The stand-in model of the test suite."""
    from mock_engine import MockEngine

    engine = MockEngine().start()
    Path(address_file).write_text(f"http://127.0.0.1:{engine.port}")
    threading.Event().wait()


if __name__ == "__main__":
    {
        "prepare": prepare,
        "permit": permit,
        "account": account,
        "certificate": certificate,
        "installed": installed,
        "receive": receive,
        "tunnel": tunnel,
        "model": model,
    }[sys.argv[1]](*sys.argv[2:])
