"""An operation on a selected member, driven on the Admin pages in a real browser: run, log, cancel (#255).

Two nodes on this machine, each with its own home and this checkout's real `ragon-admin`. The primary
serves the candidate's own `ragon web serve`. The member holds the primary's real Admin pin, so it
checks every signed request itself, and its job, log and cancel are the real ones.

Stand-ins: `ssh` runs the member's forced command here instead of on another machine; the member's
`systemctl` starts and stops the job's process, since a test cannot load a unit into the user's service
manager; the member's `docker` never finishes creating the container, so that the job is still running
when the page cancels it.

Gated like tests/test_accounts_page_browser.py (RAGON_E2E_RAGON, RAGON_E2E_PLAYWRIGHT_DIR,
RAGON_E2E_REQUIRE=1).
"""

import json
import os
import shlex
import subprocess
import sys
import time
from pathlib import Path

import pytest

from tests.test_accounts_page_browser import NODE, PASSWORD, PLAYWRIGHT_DIR, RAGON
from tests.test_admin_support_bundle_browser import NODE_ID as PRIMARY
from tests.test_admin_support_bundle_browser import REPO, _script, admin_node
from tests.test_admin_support_bundle_browser import pytestmark as linux_browser_marks

pytestmark = linux_browser_marks

DRIVER = Path(__file__).with_name("admin_member_job_driver.js")
MEMBER = "22222222-3333-4444-8555-666666666666"
MEMBER_NAME = "Attic"
PAIRING = "0123456789abcdef0123456789abcdef"  # the request both sides know the pairing by
LOG = "Wrote SearXNG's settings"

# sshd gives the forced command what the client asked for, and nothing of the client's environment.
SSH = """#!/bin/sh
for asked; do :; done
echo "$asked" >>{state}/ssh.log
exec env HOME={home} PATH={commands}:"$PATH" SSH_ORIGINAL_COMMAND="$asked" {admin} node serve-job
"""
SYSTEMCTL = """#!/bin/sh
shift
for unit; do :; done
id="${{unit#ragon-admin-job@}}"; id="${{id%.service}}"
case "$1" in
  start)
    setsid {admin} admin-exec --job "$id" >>{state}/"$id".out 2>&1 </dev/null &
    echo $! >{state}/"$id".pid ;;
  stop) kill -TERM "-$(cat {state}/"$id".pid)" ;;
  is-active)
    if kill -0 "$(cat {state}/"$id".pid 2>/dev/null)" 2>/dev/null; then echo active; else echo inactive; exit 3; fi ;;
esac
"""
DOCKER = """#!/bin/sh
echo "$*" >>{state}/docker.log
case "$1" in network) exit 0 ;; run) exec sleep 600 ;; esac
exit 1
"""
# What `ragon-admin node add` does on both sides once the two nodes have reached each other.
KEY = """
from dreamference.node.node_admin_runtime import NodeAdminRuntime
print(NodeAdminRuntime.pairing_key("ssh-ed25519 AAAA", {member!r}))
"""
PIN = """
import sys
from dreamference.node.node_admin_runtime import NodeAdminRuntime
refused = NodeAdminRuntime.pairing_refusal(sys.stdin.read(), {member!r})
assert refused is None, refused
assert NodeAdminRuntime.follow_authorized_primary({primary!r}, {pairing!r})
"""


def _python(home: Path, code: str, given: str = "") -> str:
    done = subprocess.run(
        [sys.executable, "-c", code],
        cwd=REPO,
        env={**os.environ, "HOME": str(home)},
        input=given,
        capture_output=True,
        text=True,
        check=False,
    )
    assert done.returncode == 0, done.stderr[-3000:]
    return done.stdout


@pytest.fixture
def nodes(tmp_path):
    """A primary that serves the web app and a member paired with it; yields where each keeps its state."""
    home, state, commands = (tmp_path / name for name in ("member", "member-state", "member-bin"))
    config = home / ".config" / "dreamference"
    for folder in (config, home / ".local" / "bin", state, commands):
        folder.mkdir(parents=True)
    (config / "node-id").write_text(MEMBER + "\n")
    (config / "node-advertise.json").write_text(json.dumps({"name": MEMBER_NAME}))
    admin = _script(
        home / ".local" / "bin" / "ragon-admin",
        f"#!/bin/sh\ncd {shlex.quote(str(REPO))} && PYTHONPATH={shlex.quote(str(REPO))} "
        f"exec {shlex.quote(sys.executable)} -c 'from dreamference.cli import main; main()' \"$@\"\n",
    )
    # A node without its `ragon` counts as air-gapped and starts nothing that needs the network.
    installed = home / ".local" / "share" / "dreamference" / "ragon" / "bin" / "ragon"
    installed.parent.mkdir(parents=True)
    installed.symlink_to(Path(RAGON).resolve())
    paths = {"home": home, "state": state, "commands": commands, "admin": admin}
    _script(commands / "systemctl", SYSTEMCTL.format(**paths))
    _script(commands / "docker", DOCKER.format(**paths))
    with admin_node(tmp_path, commands={"ssh": SSH.format(**paths)}) as primary:
        key = _python(primary["home"], KEY.format(member=MEMBER)).splitlines()[-1]
        _python(home, PIN.format(member=MEMBER, primary=PRIMARY, pairing=PAIRING), key)
        paired = primary["home"] / ".config" / "dreamference" / "nodes"
        paired.mkdir()
        (paired / f"{MEMBER}.json").write_text(
            json.dumps(
                {
                    "node": MEMBER,
                    "name": MEMBER_NAME,
                    "user": "sample",
                    "address": "127.0.0.1",
                    "address_fixed": True,
                    "pairing": PAIRING,
                }
            )
        )
        try:
            yield {**primary, "member": home, "state": state}
        finally:
            for pid in state.glob("*.pid"):
                subprocess.run(
                    ["kill", "-KILL", "--", f"-{pid.read_text().strip()}"],
                    capture_output=True,
                    check=False,
                )


def _running(group: str) -> bool:
    seen = subprocess.run(["pgrep", "-g", group], capture_output=True, text=True, check=False)
    return bool(seen.stdout.split())


def test_an_operation_on_the_selected_member_is_run_read_and_cancelled_from_the_page(nodes):
    done = subprocess.run(
        [NODE, str(DRIVER)],
        env=dict(
            os.environ,
            BASE=nodes["base"],
            USER="alice",
            PASSWORD=PASSWORD,
            MEMBER=MEMBER,
            LOG=LOG,
            NODE_PATH=str(Path(PLAYWRIGHT_DIR) / "node_modules"),
        ),
        capture_output=True,
        text=True,
        timeout=240,
        check=False,
    )
    assert done.returncode == 0, done.stderr[-6000:]
    seen = json.loads(done.stdout.strip().splitlines()[-1])
    job = seen["job"]

    # The page ran it on the member, and the primary kept no job of its own.
    assert seen["jobs"] == 1, seen
    assert MEMBER_NAME in seen["row"] and "Running" in seen["row"], seen
    record = (
        nodes["member"] / ".local" / "state" / "dreamference" / "admin-jobs" / job / "record.json"
    )
    held = json.loads(record.read_text())
    assert (held["node"], held["action"]) == (MEMBER, "searxng.start")
    assert not (nodes["jobs"] / job).exists()

    # The log on the page is the one the member wrote down.
    assert seen["log"].splitlines()[0] in (record.parent / "log.txt").read_text(), seen["log"]

    # Cancelled on the page, in the member's record, and in the process that did the work.
    assert "Cancelled" in seen["cancelled"], seen
    assert held["state"] == "cancelled" and held["cancelled_by"]["username"] == "alice"
    group = (nodes["state"] / f"{job}.pid").read_text().strip()
    deadline = time.time() + 10
    while _running(group) and time.time() < deadline:
        time.sleep(0.2)
    assert not _running(group), "the cancelled job is still working"
    asked = (nodes["state"] / "ssh.log").read_text()
    assert "admin-job start\n" in asked and f"admin-job cancel {job}\n" in asked
