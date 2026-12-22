"""The managed Matrix homeserver for real: `matrix start`, `add-user`, a sign-in and a room (tracker #703).

Run by .github/workflows/matrix-homeserver.yml on a disposable runner, never by pytest: it starts the
real container and the real loopback proxy units. Only what a runner cannot have is stood in for: the
node identity and Tailscale (a `tailscale` script on PATH).
"""

import contextlib
import io
import json
import os
import pathlib
import re
import sys
import tempfile
import urllib.parse

from dreamference.chat.matrix_homeserver import PROXY_URL, MatrixHomeserver
from dreamference.node.node_identity import NodeIdentity

NAME = "smoke.test.ts.net"
CLIENT = f"{PROXY_URL}/_matrix/client/v3"


def check(condition: object, message: str) -> None:
    if not condition:
        raise SystemExit(f"FAILED: {message}")


def call(method: str, path: str, body: dict | None = None, token: str | None = None) -> dict:
    status, answer = MatrixHomeserver._http(method, f"{CLIENT}{path}", body, token)
    check(status == 200, f"{method} {path} answered {status} {answer}")
    return answer


def main() -> None:
    home = pathlib.Path(tempfile.mkdtemp())
    os.environ["CODEX_HOME"] = str(home / "ragon")
    tailscale = home / "tailscale"
    status = json.dumps({"BackendState": "Running", "Self": {"DNSName": f"{NAME}."}})
    tailscale.write_text(f"#!/bin/sh\n[ \"$1\" = status ] && echo '{status}'\nexit 0\n")
    tailscale.chmod(0o755)
    os.environ["PATH"] = f"{home}{os.pathsep}{os.environ['PATH']}"
    NodeIdentity.read = classmethod(lambda cls: True)

    check(MatrixHomeserver.start("tailscale") == 0, "`matrix start` failed")
    said = io.StringIO()
    with contextlib.redirect_stdout(said):
        added = MatrixHomeserver.add_user("ada")
    check(added == 0, f"`matrix add-user` failed: {said.getvalue()}")
    password = re.search(r"^ {4}(\S+)$", said.getvalue(), re.MULTILINE)
    check(password, "add-user printed no password")

    signed_in = call(
        "POST",
        "/login",
        {
            "type": "m.login.password",
            "identifier": {"type": "m.id.user", "user": "ada"},
            "password": password.group(1),
        },
    )
    bridge = MatrixHomeserver._load("matrix.json")
    check(
        signed_in["user_id"] in bridge["allowed"], "the new user is not on the bridge's allow-list"
    )
    room = call(
        "POST",
        "/createRoom",
        {"invite": [bridge["user_id"]], "is_direct": True, "preset": "private_chat"},
        signed_in["access_token"],
    )["room_id"]
    call("POST", f"/join/{urllib.parse.quote(room)}", {}, bridge["access_token"])
    joined = call("GET", "/joined_rooms", token=bridge["access_token"])["joined_rooms"]
    check(room in joined, "the bridge account is not in the room")
    print("ok: add-user's account signs in and the bridge account joins its room")

    # With registration off, setup must say so and fail, not report a running homeserver.
    check(MatrixHomeserver.remove(True) == 0, "`matrix remove` failed")
    real = MatrixHomeserver.run_command.__func__

    def closed(cls, server_name: str, push: bool) -> list[str]:
        command = real(cls, server_name, push)
        check("TUWUNEL_ALLOW_REGISTRATION=true" in command, "the registration setting moved")
        return [a.replace("ALLOW_REGISTRATION=true", "ALLOW_REGISTRATION=false") for a in command]

    MatrixHomeserver.run_command = classmethod(closed)
    check(MatrixHomeserver.start("tailscale") != 0, "setup passed with registration disabled")
    print("ok: setup fails when the homeserver refuses registration")
    check(MatrixHomeserver.remove(True) == 0, "cleanup failed")


if __name__ == "__main__":
    sys.exit(main())
