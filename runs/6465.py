"""Asks Admin mode of a real `ragon web` for the model server, with and without the Advisor's program.

6465.py BIN ALONE HOMES EVIDENCE: BIN has ragon.exe, ragon-admin.exe and advisor-runtime; ALONE has
ragon.exe only. Started by runs/6465.ps1 with BIN's own Python. Exits 0 when every layout answers
as ALONE does, and only the program that the user names is taken.
"""

import json
import os
import secrets
import socket
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
import uuid
from http import HTTPStatus
from pathlib import Path

from dreamference.accounts import AccountsService, AccountsStore

USER = "sample"
ACTIONS: dict[str, dict[str, int]] = {
    "server.options": {},
    "server.logs": {"lines": 10},
    "telemetry.export.status": {},
    "airgap.status": {},
}
# How the Python runner refuses on Windows (dreamference/admin/runner.py).
LINUX = "needs Linux"


def ask(url: str, path: str, body: dict[str, object], token: str = "") -> tuple[int, str]:
    """One JSON request of the page: the status and the text of the answer."""
    headers = {"content-type": "application/json", "origin": url}
    if token:
        headers["authorization"] = f"Bearer {token}"
    request = urllib.request.Request(url + path, json.dumps(body).encode(), headers)
    try:
        with urllib.request.urlopen(request, timeout=60) as response:
            return response.status, response.read().decode()
    except urllib.error.HTTPError as refused:
        return refused.code, refused.read().decode()


def say(line: str) -> None:
    """One line for the log of the run."""
    sys.stdout.write(f"{line}\n")
    sys.stdout.flush()


def sign_in(web: "subprocess.Popen[bytes]", url: str, password: str) -> str:
    """The access token of the node's administrator, once the page answers."""
    deadline = time.monotonic() + 60
    while True:
        try:
            status, text = ask(url, "/api/auth/login", {"username": USER, "password": password})
            break
        except OSError as error:
            if web.poll() is not None or time.monotonic() > deadline:
                raise RuntimeError("ragon web does not answer") from error
            time.sleep(0.5)
    if status != HTTPStatus.OK:
        raise RuntimeError(f"the sign-in answered {status}: {text[:300]}")
    return json.loads(text)["access_token"]


def environment(home: Path, base: Path, path: list[Path], accounts_port: int) -> dict[str, str]:
    """The page's variables: nothing of the caller's but what Windows itself needs."""
    windows = Path(os.environ["SYSTEMROOT"])
    kept = ("SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT", "SYSTEMDRIVE", "PROCESSOR_ARCHITECTURE")
    env = {key: os.environ[key] for key in kept if key in os.environ}
    env.update(
        PATH=os.pathsep.join(map(str, [*path, windows / "System32", windows])),
        HOME=str(home),
        USERPROFILE=str(home),
        APPDATA=str(home / "AppData/Roaming"),
        LOCALAPPDATA=str(home / "AppData/Local"),
        ProgramData=str(base / "program-data"),
        TEMP=str(base / "temp"),
        TMP=str(base / "temp"),
        CODEX_HOME=str(home / ".ragon"),
        RAGON_ACCOUNTS_URL=f"http://127.0.0.1:{accounts_port}",
        RAGON_NO_UPDATE_CHECK="1",
    )
    return env


def answers(
    name: str,
    launcher: Path,
    path: list[Path],
    homes: Path,
    evidence: Path,
    named: Path | None = None,
) -> dict[str, tuple[int, str]]:
    """What Admin mode of a new node answers with this launcher and PATH."""
    base = homes / name
    home = base / "home"
    config = home / ".config/dreamference"
    state = home / ".ragon/web"
    for folder in (config, state, home / "AppData/Local", home / "AppData/Roaming", base / "temp"):
        folder.mkdir(parents=True)
    node = str(uuid.uuid4())
    (config / "node-id").write_text(node, encoding="utf-8")
    password = secrets.token_urlsafe(24)
    store = AccountsStore(base / "accounts.db", primary_name="box")
    store.create_user(USER, password)
    served = {"user_id": store.user_by_name(USER)["user_id"], "username": USER}
    (state / "served-account.json").write_text(json.dumps(served), encoding="utf-8")
    accounts = AccountsService.server(AccountsService.build(store), 0)
    threading.Thread(target=accounts.serve_forever, daemon=True).start()
    accounts_port = accounts.server_address[1]
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    env = environment(home, base, path, accounts_port)
    if named:
        env["RAGON_ADMIN_BIN"] = str(named)
    command = [str(launcher), "web", "serve", "--port", str(port), "--node-home", str(home)]
    command += ["--accounts-port", str(accounts_port)]
    url = f"http://127.0.0.1:{port}"
    with (evidence / f"web-{name}.log").open("wb") as log:
        web = subprocess.Popen(
            command, env=env, cwd=home, stdin=subprocess.DEVNULL, stdout=log, stderr=log
        )
    try:
        token = sign_in(web, url, password)
        got = {}
        for action, inputs in ACTIONS.items():
            body = {"node": node, "action": action, "inputs": inputs, "nonce": str(uuid.uuid4())}
            status, text = ask(url, "/api/admin/run", body, token)
            got[action] = (status, text.replace(node, "<node>"))
            say(f"{name}: {action}: {status} {got[action][1][:400]}")
        return got
    finally:
        # `taskkill /T` takes the page by its process id, and what it started.
        subprocess.run(
            [
                Path(os.environ["SYSTEMROOT"]) / "System32/taskkill.exe",
                "/T",
                "/F",
                "/PID",
                str(web.pid),
            ],
            capture_output=True,
            check=False,
        )
        web.wait(timeout=30)
        accounts.shutdown()
        accounts.server_close()


def main() -> int:
    """Four layouts, each a node of its own."""
    node_bin, alone, homes, evidence = map(Path, sys.argv[1:])
    advisor = node_bin / "ragon-admin.exe"
    places = (homes, evidence)
    without = answers("without", alone / "ragon.exe", [], *places)
    beside = answers("beside", node_bin / "ragon.exe", [], *places)
    on_path = answers("on-path", alone / "ragon.exe", [node_bin], *places)
    # The control: the same program, named by the user, is taken and gives the Linux-only answer.
    named = answers("named", node_bin / "ragon.exe", [node_bin], *places, advisor)
    failed = []
    for name, got in (("beside", beside), ("on-path", on_path)):
        if got != without:
            failed.append(f"{name}: Admin mode does not answer as without a ragon-admin")
    if any(LINUX in text for got in (without, beside, on_path) for _, text in got.values()):
        failed.append("Admin mode went to the runner made for Linux")
    if LINUX not in named["server.options"][1]:
        failed.append("control: RAGON_ADMIN_BIN did not lead to the named program")
    for line in failed:
        say(f"FAIL {line}")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
