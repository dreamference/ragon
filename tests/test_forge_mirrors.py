"""`ForgeMirrors`: where the mirror plan comes from, and what a sync does with none or a good one.

The forge, the pairing and the other nodes are stand-ins; the state file lives in the test's HOME.
"""

import json
import subprocess
from pathlib import Path

import pytest

from dreamference.config.file_lock import FileLock
from dreamference.forge import forge_mirrors
from dreamference.forge.forge_accounts import ForgeAccounts
from dreamference.forge.forge_container import ForgeContainer
from dreamference.forge.forge_mirrors import ForgeMirrors
from dreamference.forge.forge_phone import ForgePhone
from dreamference.forge.forge_repositories import ForgeRepositories
from dreamference.forge.forge_settings import ForgeSettings
from dreamference.node.node_pairing import NodePairing

PLAN = {"record_node": "rec-1", "record_name": "record", "token": "t", "repositories": ["o/r"]}


def never(*_, **__):
    pytest.fail("called")


@pytest.fixture(autouse=True)
def _this_machine_is_a_node():
    """The forge runs on a node: its id exists (the backup and the tick never make one)."""
    from dreamference.node.node_identity import NodeIdentity

    NodeIdentity.ensure()


def test_a_record_that_cannot_list_its_repositories_gives_no_plan(monkeypatch):
    def unreadable(cls, token=None):
        raise RuntimeError("the forge did not list /repos/search (HTTP 500)")

    ForgeSettings.update_state(role="record")
    monkeypatch.setattr(ForgeContainer, "running", classmethod(lambda cls: True))
    monkeypatch.setattr(ForgeAccounts, "mirror_token", classmethod(lambda cls: "t"))
    monkeypatch.setattr(ForgeRepositories, "all", classmethod(unreadable))
    assert ForgeMirrors.plan() is None


def test_serving_the_plan_prints_it_or_fails_with_the_reason(monkeypatch, capsys):
    monkeypatch.setattr(ForgeMirrors, "plan", classmethod(lambda cls: None))
    assert ForgeMirrors.serve_plan() == 1
    captured = capsys.readouterr()
    assert captured.out == "" and "not a running forge of record" in captured.err

    monkeypatch.setattr(ForgeMirrors, "plan", classmethod(lambda cls: PLAN))
    assert ForgeMirrors.serve_plan() == 0
    assert json.loads(capsys.readouterr().out) == PLAN


# Fetching the plan


def test_the_record_fetches_its_own_plan_and_asks_no_node(monkeypatch):
    ForgeSettings.update_state(role="record")
    monkeypatch.setattr(ForgeMirrors, "plan", classmethod(lambda cls: PLAN))
    monkeypatch.setattr(NodePairing, "find", classmethod(never))
    assert ForgeMirrors.fetch_plan() == PLAN


def test_a_node_that_knows_no_record_asks_no_one(monkeypatch):
    ForgeSettings.update_state(role="mirror")
    monkeypatch.setattr(NodePairing, "find", classmethod(never))
    assert ForgeMirrors.fetch_plan() is None


def test_a_record_this_node_is_not_paired_with_is_not_asked(monkeypatch):
    ForgeSettings.update_state(role="mirror", record_node="rec-1")
    monkeypatch.setattr(NodePairing, "find", classmethod(lambda cls, name, browse=True: None))
    monkeypatch.setattr(NodePairing, "run", classmethod(never))
    assert ForgeMirrors.fetch_plan() is None


def test_an_answer_that_is_not_json_is_no_plan(monkeypatch):
    ForgeSettings.update_state(role="mirror", record_node="rec-1")
    monkeypatch.setattr(
        NodePairing, "find", classmethod(lambda cls, name, browse=True: {"node": name})
    )
    monkeypatch.setattr(
        NodePairing,
        "run",
        classmethod(lambda cls, *a, **k: subprocess.CompletedProcess([], 0, "{not json", "")),
    )
    assert ForgeMirrors.fetch_plan() is None


# A sync


def test_a_sync_without_a_plan_fails_and_hands_nothing_on(monkeypatch, capsys):
    monkeypatch.setattr(ForgeMirrors, "fetch_plan", classmethod(lambda cls: None))
    monkeypatch.setattr(ForgeMirrors, "apply", classmethod(never))
    monkeypatch.setattr(NodePairing, "paired", classmethod(never))
    assert ForgeMirrors.sync() == 1
    assert "No mirror plan" in capsys.readouterr().out


def test_a_quiet_sync_where_every_node_took_the_plan_prints_nothing(monkeypatch, capsys):
    ForgeSettings.update_state(role="mirror", record_node="rec-1")
    monkeypatch.setattr(ForgeMirrors, "fetch_plan", classmethod(lambda cls: PLAN))
    monkeypatch.setattr(ForgeMirrors, "apply", classmethod(lambda cls, plan: ["o/r: mirrored"]))
    monkeypatch.setattr(
        NodePairing, "paired", classmethod(lambda cls: [{"node": "rec-1"}, {"node": "m-2"}])
    )
    monkeypatch.setattr(
        NodePairing,
        "run",
        classmethod(lambda cls, *a, **k: subprocess.CompletedProcess([], 0, "o/r: mirrored\n", "")),
    )
    assert ForgeMirrors.sync(quiet=True) == 0
    assert capsys.readouterr().out == ""


def test_a_sync_on_a_node_without_the_admin_token_names_it_instead_of_a_403(monkeypatch):
    ForgeSettings.update_state(role="mirror", record_node="rec-1")
    monkeypatch.setattr(ForgeAccounts, "admin_token", classmethod(lambda cls: None))
    monkeypatch.setattr(ForgeContainer, "api", classmethod(never))
    monkeypatch.setattr(ForgeContainer, "running", classmethod(lambda cls: True))
    lines = ForgeMirrors.apply({**PLAN, "record_node": "rec-1"})
    assert len(lines) == 1 and "forge-admin" in lines[0] and "ragon-admin forge on" in lines[0]
    assert not ForgeMirrors.took(lines)


# `ForgePhone.allow_main`


def test_forge_phone_allow_main_returns_empty_set_when_config_is_unreadable(monkeypatch):
    def unreadable(cls):
        return Path("/nonexistent/config.toml")

    monkeypatch.setattr(ForgeSettings, "config_path", classmethod(unreadable))
    assert ForgePhone.allow_main() == set()


# -- what counts as mirrored (#4604) -----------------------------------------------------------------

ADDRESS = "http://forge-record:3200/o/r.git"
OURS = {"full_name": "o/r", "mirror": True, "original_url": ADDRESS}
HALF_MADE = {
    **OURS,
    "description": "Read-only mirror of record's o/r",
    "empty": True,
    "size": 0,
    "mirror_interval": "",
    "mirror_updated": "0001-01-01T00:00:00Z",
}
WORKING = {
    **HALF_MADE,
    "empty": False,
    "size": 24,
    "mirror_interval": "10m0s",
    "mirror_updated": "2026-12-26T17:36:28Z",
}


class Forgejo:
    """The repository API as the pinned Forgejo answers it on a mirror node.

    A migration that fails keeps the repository it began: the mirror flag, no mirror schedule,
    empty, size 0 (seen on a real node, #4604).
    """

    def __init__(self, repos=None, failing=0, answer=422):
        self.repos, self.failing, self.answer, self.calls = dict(repos or {}), failing, answer, []

    def api(self, cls, method, path, token, body=None, timeout=30):
        self.calls.append((method, path))
        name = path.removeprefix("/repos/")
        if method == "GET":
            found = self.repos.get(name)
            return (200, dict(found)) if isinstance(found, dict) else found or (404, {})
        if method == "DELETE":
            return (204, None) if self.repos.pop(name, None) else (404, {"message": "not found"})
        if path != "/repos/migrate":
            return 200, {}
        made = f"{body['repo_owner']}/{body['repo_name']}"
        started = {**HALF_MADE, "full_name": made, "original_url": body["clone_addr"]}
        started["description"] = body["description"]
        if self.failing:
            self.failing -= 1
            self.repos[made] = started
            return self.answer, {"message": "Migration failed: Clone: exit status 128"}
        self.repos[made] = {**started, **{key: WORKING[key] for key in ("empty", "size")}}
        self.repos[made].update(mirror_interval="10m0s", mirror_updated=WORKING["mirror_updated"])
        return 201, {}

    def changed(self):
        return [call for call in self.calls if call[0] != "GET" and call[1].startswith("/repos/")]


@pytest.fixture
def forgejo(monkeypatch):
    """A running mirror of `rec-1`, its forge on, with the stand-in Forgejo behind it."""
    monkeypatch.setenv("DREAMFERENCE_FORGE", "on")
    ForgeSettings.update_state(role="mirror", record_node="rec-1", record_name="record")
    monkeypatch.setattr(ForgeAccounts, "admin_token", classmethod(lambda cls: "a" * 40))
    forge = Forgejo()
    monkeypatch.setattr(ForgeContainer, "api", classmethod(forge.api))
    return forge


def test_a_refused_first_copy_is_not_left_and_the_next_apply_makes_the_mirror(forgejo):
    forgejo.failing = 1
    assert ForgeMirrors.serve_apply(json.dumps(PLAN)) == 1
    assert "o/r" not in forgejo.repos, "the half-made copy is listed as a repository"
    assert ForgeMirrors.serve_apply(json.dumps(PLAN)) == 0
    assert forgejo.repos["o/r"]["mirror_interval"] == "10m0s"


def test_a_half_made_copy_left_by_an_earlier_apply_is_made_again(forgejo, capsys):
    forgejo.repos["o/r"] = dict(HALF_MADE)
    assert ForgeMirrors.serve_apply(json.dumps(PLAN)) == 1, "a half-made copy is no mirror"
    assert "o/r" not in forgejo.repos and ("DELETE", "/repos/o/r") in forgejo.calls
    assert "o/r: not mirrored: its half-made copy was removed" in capsys.readouterr().out
    assert ForgeMirrors.serve_apply(json.dumps(PLAN)) == 0
    assert forgejo.repos["o/r"]["mirror_interval"] == "10m0s"


def test_a_mirror_of_an_empty_repository_stays_as_it_is(forgejo):
    forgejo.repos["o/r"] = {**WORKING, "empty": True, "size": 0}
    for _ in range(3):
        assert ForgeMirrors.serve_apply(json.dumps(PLAN)) == 0
    assert forgejo.changed() == []


@pytest.mark.parametrize(
    "found",
    [
        {"full_name": "o/r", "mirror": False, "empty": False, "size": 24},
        {**HALF_MADE, "original_url": "http://elsewhere:3200/o/r.git"},
        {**HALF_MADE, "description": "somebody's own"},
        {**HALF_MADE, "empty": False, "size": 24},
        {**HALF_MADE, "size": 1},
        {**HALF_MADE, "mirror_updated": "2026-12-26T17:36:28Z"},
        {**WORKING, "original_url": "http://elsewhere:3200/o/r.git"},
        (500, {"message": "boom"}),
        (0, None),
        (200, "not a repository"),
    ],
)
def test_what_is_not_proven_ours_and_empty_is_named_and_left(forgejo, capsys, found):
    forgejo.repos["o/r"] = found
    assert ForgeMirrors.serve_apply(json.dumps(PLAN)) == 1
    assert forgejo.changed() == [], "it was removed or migrated over"
    assert "o/r: refused" in capsys.readouterr().out


def test_a_migration_that_gave_no_answer_keeps_what_it_left(forgejo, capsys):
    forgejo.failing, forgejo.answer = 1, 0
    assert ForgeMirrors.serve_apply(json.dumps(PLAN)) == 1
    assert "o/r: not mirrored" in capsys.readouterr().out
    # Its pull may still be running: the next apply cannot tell it from a refused one.
    assert ForgeMirrors.serve_apply(json.dumps(PLAN)) == 1
    assert "o/r: refused: its first pull gave no answer" in capsys.readouterr().out
    assert forgejo.changed() == [("POST", "/repos/migrate")], "the copy is left as it is"
    forgejo.repos["o/r"] = dict(WORKING)
    assert ForgeMirrors.serve_apply(json.dumps(PLAN)) == 0, "the pull finished after all"
    forgejo.repos["o/r"] = dict(HALF_MADE)
    assert ForgeMirrors.serve_apply(json.dumps(PLAN)) == 1
    assert "o/r" not in forgejo.repos, "a later half-made copy is removed again"


def test_a_second_apply_on_the_node_waits_a_bounded_time_then_is_refused(
    forgejo, monkeypatch, capsys
):
    monkeypatch.setattr(forge_mirrors, "APPLY_WAIT_S", 0)
    forgejo.repos["o/r"] = dict(WORKING)
    folder = ForgeSettings.secrets_dir()
    folder.mkdir(parents=True, exist_ok=True)
    with (folder / "mirrors.lock").open("a") as held:
        FileLock.lock(held)
        try:
            assert ForgeMirrors.serve_apply(json.dumps(PLAN)) == 1
        finally:
            FileLock.unlock(held)
    assert "refused: another apply of the mirror plan is running" in capsys.readouterr().out
    assert forgejo.changed() == []
    assert ForgeMirrors.serve_apply(json.dumps(PLAN)) == 0
