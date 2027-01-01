"""A node with accounts goes back after an update that failed or that is not wanted (#6909).

`ragon-admin`'s update and its older way back (`update.rollback` on a node that keeps no whole versions),
with the built `ragon`, which really updates itself to a signed release on loopback (`published_release`).
Every program that the release build packs for Linux is in that release, so one that the updater replaces
and the way back forgets shows here. The programs beside `ragon` are scripts that say which release they
are of.

Needs RAGON_CANDIDATE_BIN, the built `ragon`. Without it a test skips, and fails under RAGON_RELEASE_GATE=1.
"""

import re
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest
import yaml
from published_release import digests, given, place, release_host, tools, trusting

import tests.test_admin_update_real_binary as real
from dreamference.accounts import AccountsStore
from dreamference.admin.update_power_actions import AdminUpdatePowerActions
from tests.test_admin_update_real_binary import NEW_VERSION, _isolate_environment, _run, update_home

__all__ = ["update_home"]

pytestmark = [
    pytest.mark.installed_binary,
    pytest.mark.skipif(sys.platform != "linux", reason="the older way back of a Linux node"),
]

PASSWORD = "first-password-long-enough"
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
        for name, value in env.items():
            monkeypatch.setenv(name, value)
        yield SimpleNamespace(folder=folder, names=names, files=files, before=digests(folder))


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
