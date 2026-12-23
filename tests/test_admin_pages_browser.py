"""Admin pages of the shipped web app, driven in a real browser against a real node (#1023).

The web server is the candidate's own `ragon web serve`; every read and change of the page runs this
checkout's real `ragon-admin` on a node's home the test fills. Only the two commands that would touch the
machine are stand-ins on PATH: `systemctl` and `sudo` write down what they were asked and do nothing.

Gated like tests/test_accounts_page_browser.py (RAGON_E2E_RAGON, RAGON_E2E_PLAYWRIGHT_DIR,
RAGON_E2E_REQUIRE=1).
"""

import contextlib
import json
import os
import shlex
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

import pytest

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService, AccountsStore
from dreamference.admin.backups import AdminBackups
from dreamference.admin.jobs import STATE_RUNNING, AdminJobs
from dreamference.forge.forge_settings import ForgeSettings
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
    pytest.mark.skipif(sys.platform != "linux", reason="a node's systemctl and sudo are Linux's"),
]

REPO = Path(__file__).resolve().parents[1]
DRIVER = Path(__file__).with_name("admin_pages_driver.js")
NODE_ID = "11111111-2222-4333-8444-555555555555"
NODE_NAME = "Primary"

# `ragon-admin` as installed, with the root helper looked for in the test's own folder. No ticket key is
# pinned in that helper, so it would refuse `power` even if something ran it.
ADMIN = """
import sys
sys.path.insert(0, {repo!r})
from dreamference.vllm_server import host_root_helper
host_root_helper.HELPER_PATH = {helper!r}
helper = host_root_helper.HostRootHelper
helper.helper_path = {helper!r}
helper.root_uid = {uid}
helper.trust_root = {root!r}
"""
RUN = "from dreamference.cli import main\nmain()\n"
# As `sudo ragon-admin host root-helper install` writes it; it names its own path.
RENDER = "sys.stdout.write(helper.render(None, '', None, ''))\n"
# `is-active` answers for the job the test leaves running; `probe` is how a node asks whether sudo lets it.
COMMAND = """#!/bin/sh
echo "$(basename "$0") $*" >> {log}
case "$*" in *is-active*) echo active ;; esac
"""


def executable(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    path.chmod(0o755)
    return path


class AdminNode:
    """A node's home, its `ragon web`, and the commands it was asked to run."""

    def __init__(self, tmp_path, monkeypatch):
        self.home = tmp_path / "home"
        monkeypatch.setenv("HOME", str(self.home))
        self.log = tmp_path / "commands.log"
        self.log.touch()
        self.config = self.home / ".config" / "dreamference"
        self.config.mkdir(parents=True)
        (self.config / "node-id").write_text(NODE_ID + "\n")
        (self.config / "node-advertise.json").write_text(
            json.dumps({"name": NODE_NAME, "auth": "primary", "primary": None})
        )
        commands = tmp_path / "commands"
        for name in ("systemctl", "sudo"):
            executable(commands / name, COMMAND.format(log=shlex.quote(str(self.log))))
        self.path = f"{commands}{os.pathsep}{os.environ['PATH']}"
        self.helper = tmp_path / "sbin" / "ragon-node-root"
        script = ADMIN.format(
            repo=str(REPO), helper=str(self.helper), uid=os.getuid(), root=str(self.helper.parent)
        )
        rendered = subprocess.run(
            [sys.executable, "-c", script + RENDER], capture_output=True, text=True, check=True
        )
        executable(self.helper, rendered.stdout)
        self.helper.parent.chmod(0o755)
        launcher = tmp_path / "ragon_admin.py"
        launcher.write_text(script + RUN)
        self.admin = executable(
            self.home / ".local" / "bin" / "ragon-admin",
            f'#!/bin/sh\nexec {shlex.quote(sys.executable)} {shlex.quote(str(launcher))} "$@"\n',
        )
        installed = self.home / ".local" / "share" / "dreamference" / "ragon" / "bin" / "ragon"
        installed.parent.mkdir(parents=True)
        installed.symlink_to(Path(RAGON).resolve())
        self.base = f"http://127.0.0.1:{_free_port()}"

    def serve(self, tmp_path):
        """Starts the accounts service and the web server; returns what stops them."""
        store = AccountsStore(
            tmp_path / "accounts.db", primary_name="box", audit_sink=lambda _l: None
        )
        signer = AccountsJwt(tmp_path / "key.pem", AccountsService.issuer("box"), "node-1", "box")
        store.create_user("root", PASSWORD)
        service = AccountsService.server(AccountsOauth(store, signer, log=lambda _l: None), port=0)
        threading.Thread(target=service.serve_forever, daemon=True).start()
        self.user_id = store.user_by_name("root")["user_id"]
        served = self.home / ".ragon" / "web"
        served.mkdir(parents=True)
        (served / "served-account.json").write_text(
            json.dumps({"user_id": self.user_id, "username": "root"})
        )
        accounts_port = str(service.server_address[1])
        env = {name: value for name, value in os.environ.items() if not name.startswith("XDG_")}
        env.update(
            HOME=str(self.home),
            PATH=self.path,
            RAGON_ADMIN_BIN=str(self.admin),
            RAGON_ACCOUNTS_URL=f"http://127.0.0.1:{accounts_port}",
        )
        log = (tmp_path / "web.log").open("w")
        port = self.base.rsplit(":", 1)[1]
        web = subprocess.Popen(
            [RAGON, "web", "serve", "--port", port, "--accounts-port", accounts_port],
            env=env,
            stdout=log,
            stderr=log,
        )
        deadline = time.time() + 30
        while time.time() < deadline:
            try:
                urllib.request.urlopen(self.base + "/signin", timeout=2)
                break
            except urllib.error.HTTPError:
                break
            except OSError:
                time.sleep(0.3)

        def stop():
            # The model server is not there: a web server still starting its app-server may take long to stop.
            web.terminate()
            with contextlib.suppress(subprocess.TimeoutExpired):
                web.wait(timeout=5)
            web.kill()
            web.wait()
            service.shutdown()
            log.close()

        return stop

    def drive(self, action, **extra):
        """Runs one action of the driver; returns what the page said."""
        done = subprocess.run(
            [NODE, str(DRIVER), action],
            env=dict(
                os.environ,
                BASE=self.base,
                USER="root",
                PASSWORD=PASSWORD,
                NODE_NAME=NODE_NAME,
                NODE_PATH=str(Path(PLAYWRIGHT_DIR) / "node_modules"),
                **extra,
            ),
            capture_output=True,
            text=True,
            timeout=240,
            check=False,
        )
        assert done.returncode == 0, done.stderr[-12000:]
        return json.loads(done.stdout.strip().splitlines()[-1])

    def changes(self):
        """The commands that change the machine, in order: what is left without the questions."""
        lines = self.log.read_text().splitlines()
        return [line for line in lines if " restart " in line or " power " in line]


@pytest.fixture
def node(tmp_path, monkeypatch):
    assert GATE, (
        "RAGON_E2E_REQUIRE=1 but RAGON_E2E_RAGON / RAGON_E2E_PLAYWRIGHT_DIR / node are not usable"
    )
    # The browser is looked for in the home the test was started with.
    browsers = Path.home() / ".cache" / "ms-playwright"
    if "PLAYWRIGHT_BROWSERS_PATH" not in os.environ and browsers.is_dir():
        monkeypatch.setenv("PLAYWRIGHT_BROWSERS_PATH", str(browsers))
    node = AdminNode(tmp_path, monkeypatch)
    stop = node.serve(tmp_path)
    yield node
    stop()


def test_a_service_restarted_on_the_power_page_is_the_one_unit_the_node_restarts(node):
    seen = node.drive("restart", SERVICE="chat")

    assert f"Restart chat on {NODE_NAME}." in seen["asked"]
    assert seen["said"] == "Restarted ragon-chat.service."
    # The first question was declined.
    assert node.changes() == ["systemctl --user restart ragon-chat.service"]


@pytest.mark.parametrize(("button", "verb"), [("Reboot", "reboot"), ("Shut down", "shutdown")])
def test_reboot_and_shut_down_are_refused_while_a_job_runs_and_forced_they_ask_first(
    node, button, verb
):
    job = AdminJobs.create(
        NODE_ID, "adapter.verify", {"name": "x"}, {"id": node.user_id, "username": "root"}
    )
    AdminJobs.write({**job, "state": STATE_RUNNING})

    seen = node.drive("power", BUTTON=button)

    assert seen["refused"].startswith("1 job is running on ") and seen["askedWhenRefused"] == 0
    assert f"{button} {NODE_NAME}. Every session ends. Running jobs will also end." in seen["asked"]
    assert "Your account password" in seen["asked"]
    assert seen["sent"] == {
        "path": f"/api/admin/v1/nodes/{NODE_ID}/membership:{verb}",
        "force": True,
    }


def test_the_backups_forge_and_sidecars_panes_show_what_the_node_holds(node):
    schedule = {"every": "day", "at": "03:17"}
    AdminBackups()._save_state(
        {"destination": "this-node", "schedule": schedule, "since": "2026-12-01T00:00:00+00:00"}
    )
    ForgeSettings.update_state(role="mirror", record_name="attic-7")
    repositories = ForgeSettings.data_dir() / "git"
    repositories.mkdir(parents=True)
    (repositories / "pack").write_bytes(b"x" * 7_300_000)
    (node.config / "config.toml").write_text('ragon_airgapped = "on"\n')

    seen = node.drive("panes")
    assert "Destination: this-node" in seen["Backups"] and "03:17" in seen["Backups"]
    assert "Role Read-only mirror of attic-7" in seen["Forge"]
    assert "Repositories 7.3 MB" in seen["Forge"]
    assert "Node config file Air-gapped (on)" in seen["Sidecars"]
