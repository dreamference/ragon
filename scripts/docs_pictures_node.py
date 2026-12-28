#!/usr/bin/env python3
"""A real `ragon web` with a made-up administrator, for the pictures of the web page and Admin.

  docs_pictures_node.py --ragon <the built ragon> --dir <new folder>

Starts the real accounts service in this process, a model list that answers no question and the built
`ragon web serve` with a scratch home below `--dir`. Writes `url`, `user` and `password` there, then
serves until it is stopped. Admin asks `ragon-admin` about the node, so install this checkout in the
running Python and name its command in `RAGON_ADMIN_BIN`. Run it on a disposable machine or
container: Admin shows that machine, and its host name must not be one the pictures show.
`RAGON_DOCS_WEB=<dir>` points `desktop/electron/e2e/docs-pictures.e2e.ts` at it.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
import uuid
from contextlib import closing
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Final

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from dreamference.accounts.accounts_jwt import AccountsJwt
from dreamference.accounts.accounts_oauth import AccountsOauth
from dreamference.accounts.accounts_service import AccountsService
from dreamference.accounts.accounts_store import AccountsStore

USER: Final = "alex"
PORT: Final = 8790
WAIT_SECONDS: Final = 90
MODEL: Final = "qwen3.8-27b"


class OneModel(BaseHTTPRequestHandler):
    """A model server that lists the model the pictures name, and answers no question."""

    def do_GET(self) -> None:
        """`GET /v1/models`; anything else is unknown."""
        if self.path != "/v1/models":
            self.send_error(404)
            return
        body = json.dumps({"object": "list", "data": [{"id": MODEL, "object": "model"}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def serves(record: Path) -> bool:
    """Whether `web/server.json` says the server bound `PORT`.

    It is written only after the bind, in a folder this run made, so no other program's listener can
    put it there.
    """
    try:
        return json.loads(record.read_text())["port"] == PORT
    except (OSError, ValueError, KeyError, TypeError):
        return False


def answers(url: str) -> bool:
    """Whether the server at `url` answers, with any status."""
    try:
        urllib.request.urlopen(url, timeout=5).close()
    except urllib.error.HTTPError:
        return True
    except OSError:
        return False
    return True


def started(web: subprocess.Popen[bytes], record: Path, url: str) -> bool:
    """Waits until the server this run started is the one at `url`; False when it never is.

    Another listener may hold the port, and the child takes a while to notice: an answer alone does
    not say whose server it is.
    """
    deadline = time.monotonic() + WAIT_SECONDS
    while not (serves(record) and answers(url + "login") and web.poll() is None):
        if web.poll() is not None or time.monotonic() > deadline:
            return False
        time.sleep(0.5)
    return True


def main() -> int:
    """Serve the page until the process is stopped."""
    parser = argparse.ArgumentParser()
    parser.add_argument("--ragon", required=True, type=Path)
    parser.add_argument("--dir", required=True, type=Path)
    args = parser.parse_args()
    base = args.dir.resolve()
    base.mkdir(mode=0o700, parents=True)
    home = base / "home"
    ragon_home = home / ".ragon"
    (ragon_home / "web").mkdir(parents=True)
    # This machine is a primary of one node, as a first install leaves it: Admin shows it.
    node = home / ".config" / "dreamference"
    node.mkdir(parents=True)
    (node / "node-id").write_text(f"{uuid.uuid4()}\n")
    (node / "node-advertise.json").write_text(
        json.dumps({"auth": "primary", "name": "node-one", "primary": None})
    )
    ragon = home / ".local" / "bin" / "ragon"
    ragon.parent.mkdir(parents=True)
    shutil.copy2(args.ragon, ragon)

    store = AccountsStore(base / "accounts.db", "node-one", audit_sink=lambda _line: None)
    with closing(store.db):
        signer = AccountsJwt(
            base / "signing-key.pem", AccountsService.issuer("node-one"), "", "node-one"
        )
        password = "t-" + os.urandom(9).hex()
        account = store.create_user(USER, password)
        (ragon_home / "web" / "served-account.json").write_text(
            json.dumps({"user_id": account["user_id"], "username": account["username"]})
        )
        httpd = AccountsService.server(AccountsOauth(store, signer), 0)
        model = ThreadingHTTPServer(("127.0.0.1", 0), OneModel)
        for server in (httpd, model):
            threading.Thread(target=server.serve_forever, daemon=True).start()
        env = {
            **os.environ,
            "HOME": str(home),
            "CODEX_HOME": str(ragon_home),
            "DREAMFERENCE_VLLM_HOST": f"127.0.0.1:{model.server_address[1]}",
        }
        command = [
            str(ragon), "web", "serve", "--port", str(PORT),
            "--accounts-port", str(httpd.server_address[1]),
        ]  # fmt: skip
        with subprocess.Popen(command, env=env) as web:
            url = f"http://127.0.0.1:{PORT}/"
            # The login is published only for this child.
            if not started(web, ragon_home / "web" / "server.json", url):
                web.kill()
                sys.stderr.write(f"ragon web did not start on port {PORT}\n")
                return 1
            for name, value in (("password", password), ("user", USER), ("url", url)):
                (base / name).write_text(value + "\n")
            return web.wait()


if __name__ == "__main__":
    sys.exit(main())
