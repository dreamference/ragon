"""`ragon-admin matrix start` and `add-user` for real, and the built bridge on that homeserver (tracker #6872).

Never run by pytest: Docker, systemd and socat are this machine's, under the product's fixed names.
scripts/messenger_live/matrix_bridge.sh prepares a disposable machine and runs it, in the release build
(.github/workflows/matrix-bridge.yml) and in runs/6872.sh.

Once for the tailnet, where the phone is at the loopback proxy, and once for the overlay, where it signs in
over socat's TLS and trusts only the node's Matrix authority. Only the node identity, the remote-access
record and Tailscale are stood in for, and the model.
"""

import contextlib
import http.client
import io
import json
import os
import re
import socket
import ssl
import subprocess
import sys
import tempfile
import urllib.request
from collections.abc import Iterator
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from messenger_matrix import PHONE, MatrixPhone
from test_messenger_matrix_homeserver import pair_ask_and_approve, running

from dreamference.chat import matrix_homeserver as mh
from dreamference.chat.matrix_certificate_authority import MatrixCertificateAuthority
from dreamference.chat.matrix_homeserver import MatrixHomeserver
from dreamference.node.node_identity import NodeIdentity
from dreamference.remote.remote_settings import RemoteSettings

TAILNET_NAME = "smoke.test.ts.net"
OVERLAY_ADDRESS = "100.64.0.1"


def check(condition: object, message: str) -> None:
    if not condition:
        raise SystemExit(f"FAILED: {message}")


def free_port() -> int:
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return int(probe.getsockname()[1])


def refuse_a_machine_with_a_homeserver() -> None:
    check(os.environ.get("RAGON_MATRIX_DISPOSABLE") == "1", "this needs a disposable machine")
    for kind, name in (
        ("container", mh.MATRIX_CONTAINER),
        ("volume", mh.MATRIX_VOLUME),
        ("network", mh.MATRIX_NETWORK),
    ):
        found = subprocess.run(
            ["docker", kind, "inspect", name], capture_output=True, timeout=60, check=False
        )
        check(found.returncode, f"this machine already has the {kind} {name}")
    for unit in (mh.PROXY_SOCKET_UNIT, mh.PROXY_SERVICE_UNIT, mh.TLS_SERVICE_UNIT):
        check(
            not (Path(MatrixHomeserver.unit_dir()) / unit).exists(), f"{unit} is already installed"
        )


def on_overlay(authority: Path) -> urllib.request.OpenerDirector:
    """Trusts only `authority`, and finds every name at the overlay address, as NetBird's DNS does."""

    class Connection(http.client.HTTPSConnection):
        def connect(self) -> None:
            plain = socket.create_connection((OVERLAY_ADDRESS, self.port), self.timeout)
            context = ssl.create_default_context(cafile=str(authority))
            self.sock = context.wrap_socket(plain, server_hostname=self.host)

    class Handler(urllib.request.HTTPSHandler):
        def https_open(self, request: urllib.request.Request) -> http.client.HTTPResponse:
            return self.do_open(Connection, request)

    return urllib.request.build_opener(urllib.request.ProxyHandler({}), Handler)


@contextlib.contextmanager
def homeserver(codex_home: Path, folder: Path, network: str) -> Iterator[MatrixPhone]:
    """The homeserver `ragon-admin` starts for `codex_home`, and its new user's phone."""
    tailscale = folder / "programs" / "tailscale"
    tailscale.parent.mkdir()
    status = {"BackendState": "Running", "Self": {"DNSName": f"{TAILNET_NAME}."}}
    answer = f"[ \"$1\" = status ] && echo '{json.dumps(status)}'"
    # `matrix remove` asks what is still offered, and takes no answer for "not confirmed" (#6980).
    served = "[ \"$1 $2\" = 'serve status' ] && echo '{}'"
    tailscale.write_text(f"#!/bin/sh\n{answer}\n{served}\nexit 0\n")
    tailscale.chmod(0o755)
    remote = folder / "remote"
    remote.mkdir()
    (remote / "remote.json").write_text(json.dumps({"dns_name": "access.example.test"}))
    path = f"{tailscale.parent}{os.pathsep}{os.environ['PATH']}"
    said = io.StringIO()
    with (
        patch.dict(os.environ, {"CODEX_HOME": str(codex_home), "PATH": path}),
        patch.object(NodeIdentity, "read", lambda: "node-1"),
        patch.object(RemoteSettings, "folder", lambda: remote),
    ):
        try:
            with contextlib.redirect_stdout(said):
                done = (
                    MatrixHomeserver.start(network) == 0 and MatrixHomeserver.add_user(PHONE) == 0
                )
            check(done, f"`matrix start --network {network}` or `add-user`: {said.getvalue()}")
            password = re.search(r"^ {4}(\S+)$", said.getvalue(), re.MULTILINE)
            address = re.search(r"sign in to (https://\S+)", said.getvalue())
            check(password and address, "add-user named no password or address")
            if network == mh.NETWORK_OVERLAY:
                opener = on_overlay(MatrixCertificateAuthority.ca_certificate())
                versions = opener.open(f"{address[1]}/_matrix/client/versions", timeout=30).read()
                check(json.loads(versions)["versions"], "no versions over the overlay")
                yield MatrixPhone(address[1], password[1], opener)
            else:
                yield MatrixPhone(mh.PROXY_URL, password[1])
        finally:
            check(MatrixHomeserver.remove(True) == 0, "`matrix remove` failed")


def main() -> None:
    refuse_a_machine_with_a_homeserver()
    for network in (mh.NETWORK_TAILSCALE, mh.NETWORK_OVERLAY):
        with tempfile.TemporaryDirectory(dir=Path.home()) as folder:
            place = Path(folder)
            with (
                running(free_port, place) as node,
                homeserver(node.codex_home, place, network) as phone,
            ):
                pair_ask_and_approve(node, phone, place, node.start_bridge)
        print(f"ok: a chat on the homeserver of `matrix start --network {network}` got its answer")


if __name__ == "__main__":
    main()
