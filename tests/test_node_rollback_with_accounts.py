"""A node with accounts goes back after an update that failed or that is not wanted (#6909).

`ragon-admin`'s update and its older way back (`update.rollback` on a node that keeps no whole versions),
with the built `ragon`, which really updates itself to a signed release on loopback (`published_release`).
Every program that the release build packs for Linux is in that release, so one that the updater replaces
and the way back forgets shows here. The programs beside `ragon` are scripts that say which release they
are of.

Needs RAGON_CANDIDATE_BIN, the built `ragon`. Without it a test skips, and fails under RAGON_RELEASE_GATE=1.
"""

import json
import os
import re
import signal
import sqlite3
import subprocess
import sys
import time
from contextlib import closing
from pathlib import Path
from types import SimpleNamespace

import pytest
import yaml
from published_release import digests, given, place, release_host, tools, trusting

import tests.test_admin_update_real_binary as real
from dreamference.accounts import AccountsStore
from dreamference.accounts.accounts_service import AccountsService
from dreamference.admin.update_power_actions import (
    INSTALL_LOCK_FILE,
    UNIT_STARTED,
    AdminUpdatePowerActions,
)
from dreamference.config.file_lock import FileLock
from tests.test_admin_update_real_binary import NEW_VERSION, _isolate_environment, _run, update_home

__all__ = ["update_home"]

pytestmark = [
    pytest.mark.installed_binary,
    pytest.mark.skipif(sys.platform != "linux", reason="the older way back of a Linux node"),
]

PASSWORD = "first-password-long-enough"
# What an older release's store does not have yet; this one adds it when it opens the store.
ADDED = (("browser_devices", "last_use"), ("pairing_audit_due", "tried"))
# The service manager: `ragon-web.service` runs, and started after every update began.
SYSTEMCTL = """#!/bin/sh
echo "$*" >>'{work}/asked'
case "$*" in *--property=Id,*) printf 'Id=ragon-web.service\\n{since}={late}\\n' ;; esac
"""
WORKFLOW = Path(__file__).resolve().parent.parent / ".github/workflows/release-build.yml"


def shipped():
    """The programs that the release build packs for Linux, from its own Package step."""
    steps = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]["ragon"]["steps"]
    (script,) = [step["run"] for step in steps if step.get("name") == "Package"]
    names = re.findall(r'^gzip -9 -c "\$bin/([a-z-]+)" > "dist/\1-\$target\.gz"$', script, re.M)
    assert {"ragon", "codex-code-mode-host", "ragon-signal"} < set(names), names
    return sorted(names)


@pytest.fixture
def node(update_home, tmp_path, monkeypatch):
    """A node with one account and every program of this build, and the newer release it is offered."""
    built = given("RAGON_CANDIDATE_BIN", "built ragon")
    names = shipped()
    monkeypatch.setattr(real, "PROGRAMS", tuple(names))
    work = tmp_path / "release"
    work.mkdir()
    made, public = real._signed_release_assets(work)
    files = {name: work / f"asset-{name}" for name in made}
    for name, body in made.items():
        files[name].write_bytes(body)
    folder = update_home / ".local/share/dreamference/ragon/bin"
    for name in names:
        place(folder / name, f"#!/bin/sh\necho '{name} before'\n".encode())
    place(folder / "ragon", trusting(built.read_bytes(), public))
    monkeypatch.setattr(
        AdminUpdatePowerActions, "_ragon_executable", staticmethod(lambda: str(folder / "ragon"))
    )
    accounts().create_user("alice", PASSWORD)
    with release_host(SimpleNamespace(assets=files, tag=f"v{NEW_VERSION}")) as (env, _):
        _isolate_environment(monkeypatch, update_home, tmp_path / "isolated")
        monkeypatch.setenv("PATH", tools(tmp_path / "tools"))
        late = int((time.monotonic() + 3600) * 1_000_000)
        manager = SYSTEMCTL.format(work=work, since=UNIT_STARTED, late=late)
        place(tmp_path / "tools/systemctl", manager.encode())
        for name, value in env.items():
            monkeypatch.setenv(name, value)
        yield SimpleNamespace(
            folder=folder, names=names, files=files, before=digests(folder), work=work
        )


def accounts():
    """The accounts of this node, opened as its service does."""
    path = AccountsStore.default_path()
    return AccountsStore(path, primary_name="box", audit_sink=lambda _line: None)


def signs_in():
    """Whether the account of this node is still there and opens with its password."""
    return accounts().verify_password("alice", PASSWORD) is not None


def test_every_program_goes_back_and_the_accounts_stay(node):
    done = _run("update.run")
    assert done["ok"] is True, done
    after = digests(node.folder)
    assert after.keys() == node.before.keys()
    # The release replaced each of them, or the way back of that one would prove nothing.
    assert [name for name in node.names if after[name] == node.before[name]] == []

    back = _run("update.rollback")

    assert back["ok"] is True, back
    assert digests(node.folder) == node.before
    assert signs_in()


def test_an_update_that_fails_leaves_every_program_and_the_accounts(node):
    (name,) = [each for each in node.files if each.startswith("ragon-signal-aarch64")]
    for each in (name, name.replace("aarch64", "x86_64")):
        node.files[each].write_bytes(node.files[each].read_bytes() + b"changed")

    done = _run("update.run")

    assert done["ok"] is False, done
    assert digests(node.folder) == node.before
    assert signs_in()
    assert _run("update.rollback")["ok"] is False


def test_the_accounts_of_an_older_release_open_before_and_after_the_way_back(node):
    with closing(sqlite3.connect(AccountsStore.default_path())) as db:
        for table, column in ADDED:
            db.execute(f"ALTER TABLE {table} DROP COLUMN {column}")
        db.commit()

    assert _run("update.run")["ok"] is True
    assert signs_in()  # The newer release opened it, and brought it to its own form.
    with closing(sqlite3.connect(AccountsStore.default_path())) as db:
        for table, column in ADDED:
            assert column in {row[1] for row in db.execute(f"PRAGMA table_info({table})")}

    assert _run("update.rollback")["ok"] is True
    assert digests(node.folder) == node.before
    assert signs_in()


@pytest.fixture
def cut_off(node):
    """An update in a process of its own that stands still once its programs are in place.

    The updater then asks the node's `ragon-admin`, which here gives no answer.
    """
    admin, held = Path.home() / ".local/bin/ragon-admin", node.work / "held"
    place(admin, f"#!/bin/sh\n: >'{held}'\nexec /bin/sleep 120\n".encode())
    worker = os.fork()
    if worker == 0:
        os.setsid()
        try:
            _run("update.run")
        finally:
            os._exit(0)
    try:
        deadline = time.monotonic() + 90
        while not held.exists():
            assert time.monotonic() < deadline, "the update asked nothing after its last program"
            assert os.waitpid(worker, os.WNOHANG) == (0, 0), "the update ended"
            time.sleep(0.05)
        yield lambda: end(worker)
    finally:
        end(worker)


def end(worker):
    """Ends the update as a loss of power does: all of it at once."""
    try:
        os.killpg(worker, signal.SIGKILL)
        os.waitpid(worker, 0)
    except (ProcessLookupError, ChildProcessError):
        return


def test_an_update_cut_off_after_its_writes_is_undone_when_the_accounts_start(node, cut_off):
    halfway = digests(node.folder)
    assert halfway != node.before
    # Meanwhile nobody else changes the programs: no second update, no way back, no start of a service.
    for action in ("update.run", "update.rollback"):
        refused = _run(action)
        assert refused["ok"] is False and refused["refused"] == "busy_now", refused
    # The lock of the update itself also stops what does not come as an Admin action.
    for step in (AdminUpdatePowerActions.update_run, AdminUpdatePowerActions.update_rollback):
        refused = step({})
        assert refused["ok"] is False and "An update is running on this node" in str(refused)
    AccountsService.undo_cut_off_update()
    assert digests(node.folder) == halfway

    cut_off()
    (node.work / "asked").write_text("")
    # In a process of its own, as the service starts; the only service manager on its PATH is the test's.
    code = "from dreamference.accounts.accounts_service import AccountsService as S; S.undo_cut_off_update()"
    subprocess.run(
        [sys.executable, "-c", code],
        cwd=WORKFLOW.parents[2],
        env={**os.environ, "PYTHONPATH": str(WORKFLOW.parents[2])},
        check=True,
        timeout=60,
    )

    assert digests(node.folder) == node.before
    assert signs_in()
    status = Path.home() / ".local/share/dreamference/admin/update-status.json"
    assert "was cut off and undone" in json.loads(status.read_text())["detail"]
    # What may run the newer program is started again on the one that is back.
    (again,) = [
        line for line in (node.work / "asked").read_text().splitlines() if "try-restart" in line
    ]
    assert "ragon-web.service" in again.split()


def test_the_way_back_names_the_service_that_still_runs_the_newer_program(node):
    assert _run("update.run")["ok"] is True
    back = _run("update.rollback")
    assert back["ok"] is True
    assert "may still run the newer release: ragon-web.service" in str(back)


def test_the_way_back_waits_for_an_installation_in_a_terminal(node):
    assert _run("update.run")["ok"] is True
    after = digests(node.folder)
    with (node.folder / INSTALL_LOCK_FILE).open("a") as lock:
        FileLock.lock(lock, wait=False)
        back = _run("update.rollback")
    assert back["ok"] is False and "An installation is running on this node." in str(back), back
    assert digests(node.folder) == after
    assert _run("update.rollback")["ok"] is True
    assert digests(node.folder) == node.before
