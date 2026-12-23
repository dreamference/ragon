"""Admin > Host > "Make a support bundle", then the archive the browser really downloads.

The web server is the candidate's own `ragon web serve`, `ragon-admin` is this checkout's, and the
admin is signed in against a real accounts service. The one stand-in is `systemctl`: a test cannot
load a unit into the user's service manager from a throwaway HOME, so it starts the job's process
(`ragon-admin admin-exec --job ID`, the unit's `ExecStart`) itself.

Gated like tests/test_accounts_page_browser.py (RAGON_E2E_RAGON, RAGON_E2E_PLAYWRIGHT_DIR,
RAGON_E2E_REQUIRE=1).
"""

import contextlib
import json
import os
import shlex
import subprocess
import sys
import tarfile
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

import pytest

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService, AccountsStore
from tests.test_accounts_page_browser import (
    GATE,
    NODE,
    PASSWORD,
    PLAYWRIGHT_DIR,
    RAGON,
    _free_port,
)
from tests.test_accounts_page_browser import pytestmark as browser_marks

pytestmark = [
    *browser_marks,
    pytest.mark.skipif(
        sys.platform != "linux",
        reason="stands in for the systemd user manager; Windows and macOS jobs have no unit",
    ),
]

REPO = Path(__file__).resolve().parents[1]
DRIVER = Path(__file__).with_name("admin_bundle_driver.js")
NODE_ID = "11111111-2222-4333-8444-555555555555"
MARKER = "marker-7052 supervisor restarted the model server"
SECRET = "hunter2-seeded-7052-do-not-ship"

SYSTEMCTL = """#!/bin/sh
# Stand-in for the user service manager: `start` runs the job's ExecStart, `is-active` asks its pid.
shift
case "$1" in
  start)
    unit="$3"; id="${{unit#ragon-admin-job@}}"; id="${{id%.service}}"
    setsid {admin} admin-exec --job "$id" >>{state}/"$id".log 2>&1 </dev/null &
    echo $! >{state}/"$unit".pid ;;
  is-active)
    if kill -0 "$(cat {state}/"$2".pid 2>/dev/null)" 2>/dev/null; then echo active; else echo inactive; exit 3; fi ;;
esac
"""


def _script(path: Path, text: str) -> Path:
    path.write_text(text)
    path.chmod(0o755)
    return path


@contextlib.contextmanager
def admin_node(tmp_path, repo=REPO, commands=None):
    """Serve a signed-in node whose `ragon-admin` runs `repo`; yields its base URL, HOME and logs.

    `commands` maps names to scripts that stand in for programs on the node's PATH.
    """
    assert GATE, (
        "RAGON_E2E_REQUIRE=1 but RAGON_E2E_RAGON / RAGON_E2E_PLAYWRIGHT_DIR / node are not usable"
    )
    store = AccountsStore(tmp_path / "accounts.db", primary_name="box", audit_sink=lambda _l: None)
    signer = AccountsJwt(tmp_path / "key.pem", AccountsService.issuer("box"), NODE_ID, "box")
    store.create_user("alice", PASSWORD)  # the first account is the admin
    service = AccountsService.server(AccountsOauth(store, signer, log=lambda _l: None), port=0)
    threading.Thread(target=service.serve_forever, daemon=True).start()

    home = tmp_path / "home"
    config = home / ".config" / "dreamference"
    logs = home / ".local" / "state" / "dreamference"
    (home / ".ragon" / "web").mkdir(parents=True)
    (home / ".local" / "bin").mkdir(parents=True)
    config.mkdir(parents=True)
    logs.mkdir(parents=True)
    (home / ".ragon" / "web" / "served-account.json").write_text(
        json.dumps({"user_id": store.user_by_name("alice")["user_id"], "username": "alice"})
    )
    (config / "node-id").write_text(NODE_ID + "\n")
    (config / "node-advertise.json").write_text(
        json.dumps({"name": "Primary", "auth": "primary", "primary": None})
    )
    (logs / "server.log").write_text(f"{MARKER}\npassword={SECRET}\n")

    admin = _script(
        home / ".local" / "bin" / "ragon-admin",
        "#!/bin/sh\n"
        # `python -c` imports from the current folder first.
        f"cd {shlex.quote(str(repo))} && PYTHONPATH={shlex.quote(str(repo))} exec {shlex.quote(sys.executable)} "
        "-c 'from dreamference.cli import main; main()' \"$@\"\n",
    )
    fakes = tmp_path / "fakes"
    fakes.mkdir()
    _script(fakes / "systemctl", SYSTEMCTL.format(admin=admin, state=fakes))
    for name, text in (commands or {}).items():
        _script(fakes / name, text)

    port = _free_port()
    env = dict(
        os.environ,
        HOME=str(home),
        PATH=f"{fakes}{os.pathsep}{os.environ['PATH']}",
        RAGON_ADMIN_BIN=str(admin),
        RAGON_ACCOUNTS_URL=f"http://127.0.0.1:{service.server_address[1]}",
    )
    for name in ("XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME"):
        env.pop(name, None)
    log = (tmp_path / "web.log").open("w")
    web = subprocess.Popen(
        [
            RAGON,
            "web",
            "serve",
            "--port",
            str(port),
            "--accounts-port",
            str(service.server_address[1]),
        ],
        env=env,
        stdout=log,
        stderr=log,
    )
    base = f"http://127.0.0.1:{port}"
    deadline = time.time() + 30
    while time.time() < deadline:
        try:
            urllib.request.urlopen(base + "/signin", timeout=2)
            break
        except urllib.error.HTTPError:
            break
        except OSError:
            time.sleep(0.3)
    try:
        yield {"base": base, "home": home, "jobs": logs / "admin-jobs"}
    finally:
        web.terminate()
        web.wait(timeout=20)
        service.shutdown()
        log.close()


@pytest.fixture
def node(tmp_path):
    with admin_node(tmp_path) as served:
        yield {**served, "save": tmp_path / "downloaded.tar.gz"}


def _drive(node, **extra):
    env = dict(
        os.environ,
        BASE=node["base"],
        USER="alice",
        PASSWORD=PASSWORD,
        SAVE=str(node["save"]),
        NODE_PATH=str(Path(PLAYWRIGHT_DIR) / "node_modules"),
        **extra,
    )
    done = subprocess.run(
        [NODE, str(DRIVER)], env=env, capture_output=True, text=True, timeout=240, check=False
    )
    assert done.returncode == 0, done.stderr[-3000:]
    return json.loads(done.stdout.strip().splitlines()[-1])


def test_the_download_is_this_nodes_log_archive_with_the_seeded_secret_scrubbed(node):
    shown = _drive(node)

    assert shown["downloads"] == 1, shown
    assert shown["message"] == f"Saved {shown['name']} to this machine."
    assert shown["name"].startswith(f"ragon-support-{NODE_ID}-")
    with tarfile.open(node["save"], "r:gz") as archive:
        contents = {
            member.name: archive.extractfile(member).read().decode()
            for member in archive.getmembers()
            if member.isfile()
        }
    log = contents["logs/state/server.log"]
    assert MARKER in log
    assert "password=" in log
    assert not [name for name, text in contents.items() if SECRET in text]


def test_a_download_that_fails_is_reported_and_never_shown_as_saved(node):
    shown = _drive(node, JOBS=str(node["jobs"]))

    assert shown["message"] == "Support bundle could not be prepared or downloaded."
    assert shown["downloads"] == 0
    assert not node["save"].exists()
