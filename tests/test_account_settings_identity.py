"""An account's group and limits belong to the person, not to the spelling of the name.

Each test lets a name change hands (`ana`, first person, then `ana`, second person) at another
point and asks every reader what the second person has: the user list, the sign-in answer, the
usage per group and the gate.
"""

import base64
import contextlib
import json
import os
import shutil
import sqlite3
import stat
import subprocess
import sys
import threading
import time
from collections.abc import Callable, Iterator
from concurrent.futures import Future, ThreadPoolExecutor, wait
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import pytest
import test_model_gate_placement as gate_cluster
from test_accounts_enterprise_links import Primary

from dreamference.accounts import accounts_cutover, accounts_service
from dreamference.accounts import groups as groups_module
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_jwt import AccountsJwt
from dreamference.accounts.accounts_oauth import AccountsOauth
from dreamference.accounts.accounts_service import UNIT, AccountsService
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.accounts.groups import GROUPS_FILE, AccountsGroups
from dreamference.accounts.invites import AccountsInvites
from dreamference.accounts.lifecycle import KEEP_SECONDS, AccountLifecycle
from dreamference.admin.backups import AdminBackups
from dreamference.admin.local_reads import AdminLocalReads
from dreamference.admin.runner import AdminRunner
from dreamference.node.accounts_unread_error import AccountsUnreadError
from dreamference.node.cluster_upgrade import ClusterUpgrade
from dreamference.node.group_endpoint.routing_log import RoutingLog
from dreamference.node.move_primary import MovePrimary
from dreamference.vllm_server import model_gate_placement as mgp
from tests.accounts_rows import undo_fence

NAME = "ana"
GROUP = "research"
FIRST_PASS = "first-person-pass"
SECOND_PASS = "second-person-pass"
OWN = {"sessions": 3, "tokensPerDay": 3000}
NONE = {"sessions": None, "tokensPerDay": None}
SECOND_ID = "b" * 32
OLD_SCHEMA = (Path(__file__).parent / "data" / "accounts-0.9.12-schema.sql").read_text("utf-8")
TODAY = time.strftime("%Y-%m-%d", time.gmtime())

fixed_memory = gate_cluster.fixed_memory
fresh_stamps = gate_cluster.fresh_stamps


class Node:
    """A primary's accounts in the test's own home: an admin, and the first person called ana."""

    def __init__(self) -> None:
        self.path = AccountsStore.default_path()
        self.groups = self.path.with_name(GROUPS_FILE)
        with self.open() as store:
            root = store.create_user("root", "strong-admin-pass")
            self.first = str(store.create_user(NAME, FIRST_PASS)["user_id"])
            store.create_user("bob", "member-pass")
        self.admin = {"id": str(root["user_id"]), "username": "root"}

    @contextlib.contextmanager
    def open(self) -> Iterator[AccountsStore]:
        store = AccountsStore(self.path, "box", audit_sink=lambda _line: True)
        try:
            yield store
        finally:
            store.db.close()

    def run(self, action: str, **inputs: Any) -> dict[str, Any]:
        """One admin action, as the Admin page sends it."""
        return AdminRunner.run(
            {"action": action, "inputs": inputs, "admin": self.admin, "stepUp": True},
            platform="linux",
            airgapped=False,
        )

    def ok(self, action: str, **inputs: Any) -> dict[str, Any]:
        answer = self.run(action, **inputs)
        assert answer["ok"] is True, answer
        return answer

    def give_settings(self, name: str = NAME, group: str = GROUP) -> None:
        """The admin puts the live person of that name in a group and sets their own limits."""
        self.ok("node.group.set", group=group, members=[name], sessions=5)
        self.ok("node.user.limits", name=name, **OWN)

    def old_file(self, *, group: str = GROUP, more: dict[str, Any] | None = None) -> None:
        """The groups file as release 0.9.12 leaves it: everything under the spelling of a name."""
        document = {
            "version": 1,
            "fleet": NONE,
            "groups": {group: {"members": [NAME], "sessions": 5, "tokensPerDay": None}},
            "users": {NAME: OWN, **(more or {})},
        }
        self.groups.write_text(json.dumps(document), encoding="utf-8")

    def person(self, user_id: str) -> dict[str, Any]:
        """What the user list shows for one account ID."""
        users = self.ok("node.user.list")["fields"]["users"]
        (found,) = [row for row in users if row.get("userId") == user_id]
        return {key: found[key] for key in ("group", "limits", "effectiveLimits")}

    def settings(self, user_id: str, name: str) -> dict[str, Any]:
        """A person's group and limits at every reader: list, sign-in answer and both usages."""
        with self.open() as store:
            add_usage(store, user_id)
            signer = AccountsJwt(self.path.with_name("test-key.pem"), "https://box", "n1", "box")
            key = store.mint_key(name, "reader")
            status, _, info = AccountsOauth(store, signer).handle(
                "GET", "/oauth/userinfo?include=placement_group", {"api-key": key}, b""
            )
            assert status == 200, info
            store.db.execute("DELETE FROM keys WHERE user_id = ?", (user_id,))
            store.db.commit()
        found = self.person(user_id)
        found["signIn"] = info.get("placement_group", "unreadable")
        found["usage"] = [self.admin_usage(), self.local_usage()]
        return found

    def admin_usage(self) -> dict[str, int]:
        """Tokens per group at the usage report of the Admin page; the unnamed group is left out."""
        rows = self.ok("node.user.usage", **{"from": TODAY, "to": TODAY, "by": "group"})["fields"]
        return self.named(rows["rows"])

    def local_usage(self) -> dict[str, int]:
        """The same from the structured local read."""
        token = AdminRunner._admin.set(self.admin)
        try:
            answer = AdminLocalReads.node_user_usage({"from": TODAY, "to": TODAY, "by": "group"})
        finally:
            AdminRunner._admin.reset(token)
        return self.named(answer["fields"]["rows"])

    @staticmethod
    def named(rows: list[dict[str, Any]]) -> dict[str, int]:
        return {row["key"]: row["tokens"] for row in rows if row["key"] == GROUP}

    def assert_has_nothing(self, user_id: str, name: str = NAME) -> None:
        assert self.settings(user_id, name) == {
            "group": None,
            "limits": NONE,
            "effectiveLimits": NONE,
            "signIn": None,
            "usage": [{}, {}],
        }

    def assert_group_and_limits_are_empty(self, user_id: str) -> None:
        assert self.person(user_id) == {"group": None, "limits": NONE, "effectiveLimits": NONE}

    def lifecycle(self, store: AccountsStore, **more: Any) -> AccountLifecycle:
        return AccountLifecycle(store, wipe=lambda _uid, _name: None, **more)

    def remove_first(self, *, erase: bool = False) -> None:
        """The removal's own commit, with the process stopped right after it."""
        with self.open() as store:
            life = self.lifecycle(store)
            if erase:
                life.start_removal(NAME, NAME, erase_id=self.first)
            else:
                life.remove(NAME, "root")

    def second_person(self, name: str = NAME, user_id: str = SECOND_ID) -> str:
        """Another person gets the name, with an account ID the test knows."""
        with self.open() as store:
            add_person(store, name, user_id)
        return user_id


@pytest.fixture
def node() -> Node:
    return Node()


def add_usage(store: AccountsStore, user_id: str) -> None:
    """Seven tokens of today for one account."""
    store.db.execute(
        "INSERT OR REPLACE INTO usage (user_id, day, client_kind, input_tokens, output_tokens)"
        " VALUES (?, ?, 'ragon', 4, 3)",
        (user_id, TODAY),
    )
    store.db.commit()


def add_person(store: AccountsStore, name: str, user_id: str) -> None:
    """Imports one account, as `ragon-admin users import` does."""
    exported = {
        "user_id": user_id,
        "username": name,
        "password_hash": "x",
        "role": "user",
        "service": False,
        "must_change": False,
        "created": 1.0,
    }
    assert store.import_json(json.dumps({"version": 1, "users": [exported]})) == 1


def by_password(node: Node, name: str) -> str:
    with node.open() as store:
        return str(store.create_user(name, SECOND_PASS)["user_id"])


def by_invite(node: Node, name: str) -> str:
    with node.open() as store:
        invites = AccountsInvites(store)
        return str(invites.redeem(invites.issue("root")["code"], name, SECOND_PASS)["user_id"])


CREATIONS: dict[str, Callable[[Node, str], str]] = {
    "password": by_password,
    "invite": by_invite,
    "import": lambda node, name: node.second_person(name),
}


# -- removal, restore and a new person ------------------------------------------------------------


@pytest.mark.parametrize("creation", CREATIONS)
@pytest.mark.parametrize("erase", [False, True], ids=["removed", "self-erased"])
def test_namesake_never_inherits_settings_after_cut_removal_or_restore(
    node: Node, creation: str, erase: bool
) -> None:
    """The process stops right after a removal's commit; the next ana starts with nothing."""
    node.give_settings()
    had = node.person(node.first)
    node.remove_first(erase=erase)

    second = CREATIONS[creation](node, NAME)
    node.assert_has_nothing(second)

    # The same name in other letters, after the second person went too.
    node.ok("node.user.remove", name=NAME)
    variant = by_password(node, "Ana")
    node.assert_has_nothing(variant, "Ana")
    if erase:
        return
    # The first person comes back once the name is free: with what was theirs.
    node.ok("node.user.remove", name="Ana")
    with node.open() as store:
        node.lifecycle(store).restore(node.first, "root")
    assert node.person(node.first) == had
    # An import that is skipped (the ID or the name is there) moves nothing.
    with node.open() as store:
        text = store.export_json()
        assert store.import_json(text) == 0
        assert store.import_json(text.replace(node.first, "c" * 32)) == 0
    assert node.person(node.first) == had


def test_namesake_from_the_company_sign_in_never_inherits_settings(tmp_path: Path) -> None:
    """The company's first sign-in makes the second person."""
    primary = Primary(tmp_path / "accounts.db")
    first = primary.store.create_user("dana", FIRST_PASS)
    groups = AccountsGroups(tmp_path / GROUPS_FILE)
    key = first["user_id"] if getattr(groups_module, "VERSION", 1) > 1 else "dana"
    groups.set_group(GROUP, [key])
    AccountLifecycle(primary.store).remove("dana", "root")

    tokens = primary.first("dana")

    status, info = primary.call("GET", "/oauth/userinfo?include=placement_group", tokens)
    assert status == 200 and info["sub"] != first["user_id"]
    assert info["placement_group"] is None


def test_restored_account_has_its_own_settings_again(node: Node) -> None:
    """Remove and restore in Admin give the person back what they had, with a namesake between."""
    node.give_settings()
    had = node.person(node.first)
    node.ok("node.user.remove", name=NAME)
    second = node.second_person()
    node.ok("node.user.limits", name=NAME, sessions=9)
    node.ok("node.user.remove", name=NAME)

    answer = node.ok("node.user.restore", name=node.first)

    assert node.person(node.first) == had
    assert GROUP in answer["summary"]
    assert node.person(node.first)["limits"] == OWN
    node.ok("node.user.remove", name=NAME)
    answer = node.ok("node.user.restore", name=second)
    assert node.person(second)["limits"] == {"sessions": 9, "tokensPerDay": None}
    assert GROUP not in answer["summary"]


def test_a_restore_makes_no_deleted_group_again(node: Node) -> None:
    """The person's group was deleted in the keep; they come back with their own limits only."""
    node.give_settings()
    node.ok("node.user.remove", name=NAME)
    node.ok("node.group.remove", group=GROUP)

    answer = node.ok("node.user.restore", name=NAME)

    assert node.person(node.first) == {"group": None, "limits": OWN, "effectiveLimits": OWN}
    assert answer["summary"] == (
        f"{NAME} is restored. Their previous keys and sessions stay revoked. They are in no group,"
        " with limits of their own (3 sessions at once, 3000 tokens per day)."
    )
    assert node.ok("node.group.list")["fields"]["groups"] == []


# -- a groups file of 0.9.12 ----------------------------------------------------------------------


@pytest.mark.parametrize("earlier", ["erased", "kept", "row-only"])
def test_legacy_live_or_kept_namesakes_need_verified_attribution(node: Node, earlier: str) -> None:
    """A name in an old file proves nothing: the live ana of today may be the second one."""
    node.old_file(more={"bob": {"sessions": 2, "tokensPerDay": None}})
    if earlier == "row-only":  # a removal from before the kept record existed
        with node.open() as store:
            store.db.execute("UPDATE people SET removed = 5.0 WHERE username = ?", (NAME,))
            store.db.commit()
    else:
        node.remove_first(erase=earlier == "erased")
    second = node.second_person()

    node.assert_has_nothing(second)


# -- the change of the file's form ----------------------------------------------------------------


def old_program_opens(path: Path) -> None:
    """What every open of the store by release 0.9.12 runs first."""
    with contextlib.closing(sqlite3.connect(path, timeout=5)) as db:
        db.executescript(OLD_SCHEMA)


def old_service_answers(
    db: sqlite3.Connection, session: int, user_id: str, groups: Path
) -> str | None:
    """The group in the sign-in answer of 0.9.12: its two statements, then the file by name."""
    alive = db.execute(
        "SELECT 1 FROM tokens t JOIN users u ON u.user_id = t.user_id WHERE t.rowid = ?"
        " AND t.user_id = ? AND t.revoked IS NULL AND u.removed IS NULL",
        (session, user_id),
    ).fetchone()
    assert alive is not None
    (name,) = db.execute(
        "SELECT username FROM users WHERE user_id = ? AND removed IS NULL", (user_id,)
    ).fetchone()
    data = json.loads(groups.read_bytes())
    assert data["version"] == 1, "0.9.12 refuses any other version"
    return next((key for key, group in data["groups"].items() if name in group["members"]), None)


def old_program_restores(db: sqlite3.Connection, user_id: str) -> None:
    """The restore of 0.9.12, on a connection that was open before the update."""
    with db:
        db.execute("BEGIN IMMEDIATE")
        db.execute("UPDATE users SET removed = NULL WHERE user_id = ?", (user_id,))
        db.execute("DELETE FROM lifecycle_removed WHERE user_id = ?", (user_id,))


def old_program_purges(db: sqlite3.Connection, user_id: str) -> None:
    """The last step of an erasure of 0.9.12, on a connection that was open before the update."""
    with db:
        db.execute("BEGIN IMMEDIATE")
        db.execute("DELETE FROM lifecycle_removed WHERE user_id = ?", (user_id,))
        db.execute("DELETE FROM users WHERE user_id = ?", (user_id,))


class Stop(BaseException):
    """The process ends here."""


def as_0_9_12(path: Path) -> None:
    """The store without this release's fence, as an update finds it."""
    with contextlib.closing(sqlite3.connect(path)) as db:
        undo_fence(db)


def assert_taken_over(node: Node, old: bytes) -> None:
    """Fenced, every setting of a person set aside, and the kept pair is what 0.9.12 left."""
    with pytest.raises(sqlite3.DatabaseError, match="views may not be indexed"):
        old_program_opens(node.path)
    data = json.loads(node.groups.read_bytes())
    assert data["version"] == 2
    assert data["groups"] == {GROUP: {"members": [], "sessions": 5, "tokensPerDay": None}}
    assert data["users"] == {}
    assert data["setAside"] == {NAME: {"group": GROUP, **OWN}}
    pair = node.path.with_name(accounts_cutover.PAIR_DIR)
    assert sorted(file.name for file in pair.iterdir()) == ["accounts.db", GROUPS_FILE]
    assert (pair / GROUPS_FILE).read_bytes() == old
    assert not list(node.path.parent.glob(f".{accounts_cutover.PAIR_DIR}-*"))
    old_program_opens(pair / "accounts.db")


def stop(*_args: Any) -> None:
    raise Stop


def stop_at(patch: pytest.MonkeyPatch, cut: str, groups: Path) -> None:
    """Ends the process at one step of the first open."""
    cutover = accounts_cutover.AccountsCutover
    keep, sync = cutover._keep_pair, AccountsGroups.sync

    def after_the_pair(*args: Any) -> None:
        keep(*args)
        raise Stop

    def at_the_groups_file(path: Path) -> None:
        if path == groups:
            raise Stop
        sync(path)

    if cut == "copy":  # a killed process also leaves its half copy
        patch.setattr(accounts_cutover.shutil, "rmtree", lambda *_args, **_more: None)
    owner, name, double = {
        "copy": (Path, "rename", stop),
        "pair": (AccountsGroups, "sync", staticmethod(stop)),
        "fence": (cutover, "_keep_pair", after_the_pair),
        "convert": (AccountsGroups, "convert", stop),
    }.get(cut, (AccountsGroups, "sync", staticmethod(at_the_groups_file)))
    patch.setattr(owner, name, double)


def open_that_stops(node: Node, cut: str) -> None:
    """This release's first open of the store, which ends at that step."""
    with pytest.MonkeyPatch.context() as patch:
        stop_at(patch, cut, node.groups)
        with pytest.raises(Stop), node.open():
            pass


@pytest.mark.parametrize("cut", ["copy", "pair", "fence", "convert", "sync", "lost"])
def test_a_stop_in_the_first_open_loses_nothing_and_gives_nobody_a_setting(
    node: Node, cut: str
) -> None:
    """Stopped at each step of the change; the next open does what is missing."""
    node.old_file()
    as_0_9_12(node.path)
    old = node.groups.read_bytes()
    open_that_stops(node, cut)
    if cut in ("copy", "pair", "fence"):
        assert node.groups.read_bytes() == old
        old_program_opens(node.path)  # not fenced yet: 0.9.12 goes on with its own files
    if cut == "lost":  # the power went before the disk kept the replacement
        assert node.groups.read_bytes() != old
        node.groups.write_bytes(old)

    with node.open():
        pass

    assert_taken_over(node, old)
    node.assert_has_nothing(node.first)


def test_two_first_opens_at_once_make_one_change(node: Node) -> None:
    """The accounts service and a command start together after the update."""
    node.old_file()
    as_0_9_12(node.path)
    old = node.groups.read_bytes()
    start = threading.Barrier(2)

    def first_open(_number: int) -> None:
        start.wait(10)
        with node.open():
            pass

    with ThreadPoolExecutor(2) as pool:
        list(pool.map(first_open, range(2)))

    assert_taken_over(node, old)


def test_the_next_erasure_removes_the_kept_pair(node: Node) -> None:
    """An erased person is in both files of it."""
    node.old_file()
    as_0_9_12(node.path)
    with node.open():
        pass
    assert node.path.with_name(accounts_cutover.PAIR_DIR).is_dir()
    node.remove_first(erase=True)
    with node.open() as store:
        node.lifecycle(store).sweep()
    assert not node.path.with_name(accounts_cutover.PAIR_DIR).exists()
    assert NAME not in node.groups.read_text(encoding="utf-8")


@pytest.mark.parametrize("step", ["open", "restore", "purge"])
def test_groups_migration_fences_old_writers_and_recovers_each_cut(node: Node, step: str) -> None:
    """After the first open by this release the program of 0.9.12 changes no account any more."""
    node.old_file()
    node.remove_first()
    as_0_9_12(node.path)
    with contextlib.closing(sqlite3.connect(node.path)) as running:
        with node.open():
            pass  # this release opens the store for the first time beside the running old one
        with pytest.raises(sqlite3.DatabaseError):
            if step == "open":
                old_program_opens(node.path)
            elif step == "restore":
                old_program_restores(running, node.first)
            else:
                old_program_purges(running, node.first)
    with node.open() as store:
        (row,) = node.lifecycle(store).removed()
        assert row["userId"] == node.first


@pytest.mark.parametrize("state", ["stopped", "put back"])
def test_a_running_old_service_answers_nobody_from_the_shared_store(node: Node, state: str) -> None:
    """A service of 0.9.12 runs on while the file by name is there: no request of it is served.

    Stopped: this release's first open ended between the fence and the groups file. Put back:
    someone copied the old file over the new one. The name went to another person before the update.
    """
    node.remove_first()
    second = node.second_person()
    with node.open() as store:
        _, session = store.open_session(NAME, "ragon", "laptop")
    node.old_file()
    as_0_9_12(node.path)
    old = node.groups.read_bytes()
    with contextlib.closing(sqlite3.connect(node.path)) as running:
        assert old_service_answers(running, session, second, node.groups) == GROUP
        if state == "stopped":
            open_that_stops(node, "convert")
        else:
            with node.open():
                pass
            node.groups.write_bytes(old)
        assert node.groups.read_bytes() == old

        with pytest.raises(sqlite3.DatabaseError):
            old_service_answers(running, session, second, node.groups)
        with pytest.raises(sqlite3.DatabaseError):  # its user list, which puts the names together
            running.execute("SELECT * FROM users WHERE removed IS NULL").fetchall()
    with pytest.raises(sqlite3.DatabaseError):  # and it does not come back after a restart
        old_program_opens(node.path)

    node.assert_has_nothing(second)
    pair = node.path.with_name(accounts_cutover.PAIR_DIR)
    old_program_opens(pair / "accounts.db")
    with contextlib.closing(sqlite3.connect(pair / "accounts.db")) as apart:
        assert old_service_answers(apart, session, second, pair / GROUPS_FILE) == GROUP


# -- the service of the older release ends before the store changes --------------------------------

# One request of the 0.9.12 service in a process of its own: after its last question to the database it
# waits for a line, then reads the groups file by name.
OLD_REQUEST = """
import json, sqlite3, sys
store, groups, user_id = sys.argv[1:]
ask = "SELECT username FROM users WHERE user_id = ? AND removed IS NULL"
(name,) = sqlite3.connect(store).execute(ask, (user_id,)).fetchone()
print("asked", flush=True)
sys.stdin.readline()
with open(groups, "rb") as handle:
    data = json.load(handle)
assert data["version"] == 1
print([key for key, group in data["groups"].items() if name in group["members"]])
"""


class OldService:
    """The accounts unit of 0.9.12 with one request in it, and the service manager that runs it."""

    def __init__(self, node: Node, user_id: str) -> None:
        self.node = node
        self.state, self.enabled = "active", True
        self.verbs: list[str] = []
        self.fails: set[str] = set()
        self.before_stop: Callable[[], None] = lambda: None
        self.before_start: Callable[[], None] = lambda: None
        self.request = subprocess.Popen(
            [sys.executable, "-c", OLD_REQUEST, str(node.path), str(node.groups), user_id],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
        )
        assert self.request.stdout is not None
        assert self.request.stdout.readline() == "asked\n"

    def run(self, argv: list[str], **_more: Any) -> subprocess.CompletedProcess[str]:
        """Answers `systemctl --user <verb> ...` as systemd does; the stop waits for the process."""
        assert argv[:2] == ["systemctl", "--user"], argv
        verb = argv[2]
        self.verbs.append(verb)
        code, out = 0, ""
        if verb in self.fails:
            code = 1
        elif verb == "show":
            out = f"{self.state}\n"
        elif verb == "is-enabled":
            code, out = (0, "enabled\n") if self.enabled else (1, "disabled\n")
        elif verb == "stop":
            self.before_stop()
            self.request.kill()
            self.request.wait(10)
            self.state = "inactive"
        elif verb == "start":
            self.before_start()
            self.state = "active"
        else:
            raise AssertionError(argv)
        return subprocess.CompletedProcess(argv, code, out, "")

    def goes_on(self) -> str:
        """What the waiting request still answers; nothing when its process is gone."""
        if self.request.poll() is not None:
            return ""
        return self.request.communicate("\n", timeout=10)[0].strip()


def fenced(path: Path) -> bool:
    """Whether the statements of 0.9.12 fail on the store."""
    with contextlib.closing(sqlite3.connect(path)) as db:
        kind = db.execute("SELECT type FROM sqlite_master WHERE name = 'users'").fetchone()
    return kind == ("view",)


@pytest.fixture
def old_service(node: Node, monkeypatch: pytest.MonkeyPatch) -> Iterator[OldService]:
    """The update finds the service of 0.9.12 at work on the accounts of this node."""
    node.old_file()
    as_0_9_12(node.path)
    unit = AccountsService.unit_dir() / UNIT
    unit.parent.mkdir(parents=True)
    unit.write_text("[Service]\n")
    service = OldService(node, node.first)
    seen = SimpleNamespace(run=service.run, SubprocessError=subprocess.SubprocessError)
    monkeypatch.setattr(accounts_service, "subprocess", seen)
    monkeypatch.setattr(accounts_service.shutil, "which", lambda name: f"/usr/bin/{name}")
    monkeypatch.setattr(AccountsService, "_in_unit", lambda: False, raising=False)
    yield service
    if service.request.poll() is None:
        service.request.kill()
    service.request.communicate()


def test_an_old_request_past_its_last_question_is_over_before_the_store_changes(
    node: Node, old_service: OldService
) -> None:
    """The fence stops the next question of 0.9.12; this request has none left, only the file."""
    old = node.groups.read_bytes()
    at_the_stop: list[tuple[bool, bytes]] = []
    old_service.before_stop = lambda: at_the_stop.append(
        (fenced(node.path), node.groups.read_bytes())
    )

    open_that_stops(node, "convert")

    assert fenced(node.path) and node.groups.read_bytes() == old
    assert old_service.goes_on() == "", "a request of 0.9.12 was served after the fence"
    assert at_the_stop == [(False, old)], "the service ends before anything is changed"
    with pytest.raises(sqlite3.DatabaseError):  # a new request, and a restart of the old program
        old_program_opens(node.path)
    with node.open():
        pass
    assert_taken_over(node, old)  # the pair in `before-0.9.13` still opens with 0.9.12
    assert old_service.state == "active", "the new service runs again"


@pytest.mark.parametrize("cut", ["stop", "copy", "pair", "fence", "convert", "sync", "start"])
def test_the_service_runs_again_after_an_update_that_was_cut_off(
    node: Node, old_service: OldService, cut: str
) -> None:
    """Killed after the note and before the stop, and at each later step up to the start."""
    old = node.groups.read_bytes()
    if cut in ("stop", "start"):
        setattr(old_service, f"before_{cut}", stop)
        with pytest.raises(Stop), node.open():
            pass
        setattr(old_service, f"before_{cut}", lambda: None)
    else:
        open_that_stops(node, cut)
    assert old_service.goes_on() == "" or not fenced(node.path)

    with node.open():
        pass

    assert old_service.state == "active"
    assert_taken_over(node, old)
    asked = len(old_service.verbs)
    with node.open():
        pass
    assert len(old_service.verbs) == asked, "a later open asks the service manager nothing"


@pytest.mark.parametrize("why", ["stop fails", "no answer", "run by hand"])
def test_a_store_whose_old_service_does_not_end_is_left_as_it_is(
    node: Node, old_service: OldService, monkeypatch: pytest.MonkeyPatch, why: str
) -> None:
    """Nothing is fenced, copied or converted beside it; the next open does it all."""
    old = node.groups.read_bytes()
    monkeypatch.setattr(AccountsService, "_answers", lambda: why != "stop fails", raising=False)
    if why == "run by hand":  # a machine without systemd, such as a Mac
        (AccountsService.unit_dir() / UNIT).unlink()
    old_service.fails = {"stop fails": {"stop"}, "no answer": {"show"}}.get(why, set())

    with pytest.raises(AccountsError, match="accounts service"), node.open():
        pass

    assert not fenced(node.path) and node.groups.read_bytes() == old
    assert not node.path.with_name(accounts_cutover.PAIR_DIR).exists()
    assert old_service.goes_on() == f"['{GROUP}']", "0.9.12 goes on with its own files"
    old_service.fails = set()
    monkeypatch.setattr(AccountsService, "_answers", lambda: False, raising=False)
    with node.open():
        pass
    assert_taken_over(node, old)
    assert old_service.state == "active"


def test_a_second_open_waits_until_the_old_service_is_gone(
    node: Node, old_service: OldService
) -> None:
    """Two commands of this release: one is between its look at the service and the fence."""
    old = node.groups.read_bytes()
    seen: list[bool] = []

    def open_once() -> None:
        with node.open():
            pass

    with ThreadPoolExecutor(1) as pool:

        def meanwhile() -> None:
            others.append(pool.submit(open_once))
            wait(others, 0.5)
            seen.append(others[0].done() or fenced(node.path))

        others: list[Future[None]] = []
        old_service.before_stop = meanwhile
        open_once()
        assert seen == [False], "the second open changed the store beside the old service"
        others[0].result(10)

    assert old_service.verbs.count("stop") == 1, "the new service is not stopped again"
    assert old_service.state == "active"
    assert_taken_over(node, old)


@pytest.mark.parametrize("who", ["the service itself", "another store", "stopped", "switched off"])
def test_the_update_stops_and_starts_no_more_than_it_has_to(
    node: Node, old_service: OldService, monkeypatch: pytest.MonkeyPatch, tmp_path: Path, who: str
) -> None:
    """The new service never ends itself, a copy has no service, and a stop by the admin stays."""
    path = node.path
    if who == "the service itself":
        monkeypatch.setattr(AccountsService, "_in_unit", lambda: True, raising=False)
    elif who == "another store":
        path = tmp_path / "apart" / "accounts.db"
        path.parent.mkdir()
        shutil.copy(node.path, path)
    elif who == "stopped":
        old_service.state = "inactive"
    else:  # `server stop` came between the cut-off update and the next command
        open_that_stops(node, "convert")
        old_service.enabled = False

    AccountsStore(path, "box", audit_sink=lambda _line: True).db.close()

    assert fenced(path)
    assert "start" not in old_service.verbs
    assert ("stop" in old_service.verbs) is (who == "switched off")


def test_node_upgrade_says_that_the_old_service_did_not_end(
    node: Node, old_service: OldService
) -> None:
    """`ragon-admin node upgrade` then ends with the code for accounts it could not read."""
    old_service.fails = {"stop"}
    with pytest.raises(AccountsUnreadError, match="accounts service"):
        ClusterUpgrade._become_primary()
    assert not fenced(node.path)


@pytest.mark.parametrize("fleet", [10, None])
def test_a_stricter_limit_of_the_old_release_waits_for_the_admin(
    node: Node, fleet: int | None
) -> None:
    """Until an admin gives it back, the looser default counts, as the update page says."""
    node.old_file()
    document = json.loads(node.groups.read_bytes())
    document["fleet"]["sessions"] = fleet
    document["users"][NAME]["sessions"] = 1
    node.groups.write_text(json.dumps(document), encoding="utf-8")
    as_0_9_12(node.path)
    with node.open():
        pass

    found = node.person(node.first)
    assert (found["group"], found["limits"]) == (None, NONE)
    assert found["effectiveLimits"]["sessions"] == fleet
    assert json.loads(node.groups.read_bytes())["setAside"][NAME]["sessions"] == 1

    node.ok("node.user.limits", name=NAME, userId=node.first, setAside="give")
    found = node.person(node.first)
    assert (found["group"], found["effectiveLimits"]["sessions"]) == (GROUP, 1)


# -- admin edits and lists while the name changes hands --------------------------------------------


@pytest.fixture
def turnover(node: Node, monkeypatch: pytest.MonkeyPatch) -> Callable[[str], list[str]]:
    """Lets the name change hands once, at the lock of the groups file or after its next read."""

    def arm(where: str) -> list[str]:
        done: list[str] = []

        def change() -> None:
            if not done:
                done.append(SECOND_ID)
                node.remove_first()
                node.second_person()

        if where == "lock":
            real = groups_module.exclusive

            @contextlib.contextmanager
            def at_lock(path: Path) -> Iterator[None]:
                change()
                with real(path):
                    yield

            monkeypatch.setattr(groups_module, "exclusive", at_lock)
        else:
            load = AccountsGroups._load

            def after_read(self: AccountsGroups, *args: Any) -> dict[str, Any]:
                data = load(self, *args)
                change()
                return data

            monkeypatch.setattr(AccountsGroups, "_load", after_read)
        return done

    return arm


@pytest.mark.parametrize("edit", ["limits", "group"])
def test_admin_edits_and_reads_stay_with_selected_uid(
    node: Node, turnover: Callable[[str], list[str]], edit: str
) -> None:
    """The admin picked the first ana; the name changes hands before the file is locked."""
    done = turnover("lock")
    if edit == "limits":
        node.run("node.user.limits", name=NAME, **OWN)
    else:
        node.run("node.group.set", group=GROUP, members=[NAME], sessions=5)
    assert done

    node.assert_has_nothing(SECOND_ID)


@pytest.mark.parametrize("reader", ["list", "usage", "local-usage"])
def test_admin_reads_never_join_settings_by_name(
    node: Node,
    turnover: Callable[[str], list[str]],
    monkeypatch: pytest.MonkeyPatch,
    reader: str,
) -> None:
    """The name changes hands after the groups file was read and before the accounts are."""
    node.give_settings()
    monkeypatch.setattr(RoutingLog, "tokens", staticmethod(lambda *_args: {(TODAY, SECOND_ID): 11}))
    done = turnover("read")
    if reader == "list":
        users = node.ok("node.user.list")["fields"]["users"]
        shown = [row for row in users if row.get("userId") == SECOND_ID]
        assert done
        assert all((row["group"], row["limits"]) == (None, NONE) for row in shown), shown
        return
    real = AccountsStore.import_json

    def with_usage(self: AccountsStore, text: str) -> int:
        added = real(self, text)
        add_usage(self, SECOND_ID)
        return added

    monkeypatch.setattr(AccountsStore, "import_json", with_usage)
    found = node.admin_usage() if reader == "usage" else node.local_usage()
    assert done
    assert found == {}


def test_a_saved_member_list_keeps_a_removed_member(node: Node) -> None:
    """The page sends the live members; the kept one is still in the group when restored."""
    node.ok("node.group.set", group=GROUP, members=["bob", NAME], sessions=5)
    node.ok("node.user.remove", name=NAME)
    node.ok("node.group.set", group=GROUP, members=["root"], expectedMembers='["bob"]')
    node.ok("node.user.restore", name=NAME)

    assert node.person(node.first)["group"] == GROUP
    (group,) = node.ok("node.group.list")["fields"]["groups"]
    assert group["members"] == [NAME, "root"]


# -- placement ------------------------------------------------------------------------------------

FIRST_KEY, SECOND_KEY = "sk-ragon-first", "sk-ragon-second"


class TwoPeople(gate_cluster.Cluster):
    """A primary whose accounts service answers for two people who had one name, one after the other."""

    groups: dict[str, str | None]

    def primary_users(self, method: str, path: str, headers: dict[str, str]) -> tuple:
        bearer = headers.get("authorization", "").removeprefix("Bearer ")
        if bearer not in self.groups:
            return 401, {}, {}
        answer = {"preferred_username": "alice", "sub": f"id-{bearer}"}
        if "placement_group" in path:
            answer["placement_group"] = self.groups[bearer]
        return 200, {}, answer


@pytest.mark.parametrize("second_group", [None, GROUP], ids=["outside", "inside"])
def test_delayed_placement_answer_cannot_supply_another_subjects_group(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, second_group: str | None
) -> None:
    """The first person's late answer arrives while the second person's place call looks for a relay."""
    for key in (FIRST_KEY, SECOND_KEY):
        monkeypatch.setitem(gate_cluster.USERS, key, "alice")

    async def go() -> bytes:
        cluster = TwoPeople(tmp_path)
        cluster.groups = {
            FIRST_KEY: GROUP if second_group is None else None,
            SECOND_KEY: second_group,
        }
        await cluster.start()
        try:
            cluster.write_config()
            primary = cluster.nodes["P"]
            file = primary["state"] / mgp.PLACEMENT_FILE
            config = json.loads(file.read_text())
            rule = {"accepts": True, "reservedUser": None, "reservedGroup": GROUP}
            config["rules"] = {"P": rule, "S": rule}
            file.write_text(json.dumps(config))
            gate = primary["gate"]
            monkeypatch.setattr(gate, "relay_placement_enabled", lambda _config: True)
            late: list[str] = []

            async def no_paired_host(_headers: object, admitted: Any) -> None:
                if admitted.sub == f"id-{SECOND_KEY}" and not late:
                    late.append("first")
                    _reader, writer, _head = await gate_cluster.attach_at(
                        cluster.nodes["S"], FIRST_KEY
                    )
                    writer.close()

            monkeypatch.setattr(gate.control, "pairing_account", no_paired_host)
            _reader, writer, head = await gate_cluster.attach_at(cluster.nodes["S"], SECOND_KEY)
            writer.close()
            assert late
            return head
        finally:
            await cluster.stop()

    head = gate_cluster.run(go())
    expected = b"HTTP/1.1 503 " if second_group is None else b"HTTP/1.1 101 "
    assert head.startswith(expected), head


# -- a damaged file -------------------------------------------------------------------------------


def test_restore_with_damaged_groups_file_keeps_the_account_restored(node: Node) -> None:
    """The person is back at once; the answer says that the settings cannot be read, not "none"."""
    node.give_settings()
    had = node.person(node.first)
    with node.open() as store:
        store.db.execute("INSERT INTO bindings VALUES ('telegram', '42', ?, 1.0)", (node.first,))
        store.db.commit()
    node.ok("node.user.remove", name=NAME)
    good = node.groups.read_bytes()
    node.groups.write_bytes(good[:-9])

    answer = node.ok("node.user.restore", name=NAME)

    with node.open() as store:
        assert store.verify_password(NAME, FIRST_PASS) is not None
        kept = store.db.execute("SELECT user_id FROM bindings").fetchall()
        assert [row[0] for row in kept] == [node.first]
        assert node.lifecycle(store, clock=lambda: time.time() + 2 * KEEP_SECONDS).sweep() == []
    assert answer["summary"] == (
        f"{NAME} is restored. Their previous keys and sessions stay revoked. Their group and limits"
        " are unknown now: groups.json: The groups file is damaged; repair it or put a good copy back."
        " They were not changed."
    )
    node.groups.write_bytes(good)
    assert node.person(node.first) == had


# -- erasure --------------------------------------------------------------------------------------


@contextlib.contextmanager
def broken(groups: Path, fault: str) -> Iterator[None]:
    """The disk refuses to replace the groups file, or to make the replacement last."""
    with pytest.MonkeyPatch.context() as patch:
        if fault == "replace":
            real = Path.replace

            def refuse(self: Path, target: Any) -> Path:
                if Path(target) == groups:
                    raise OSError(28, "No space left on device")
                return real(self, target)

            patch.setattr(Path, "replace", refuse)
        else:
            sync = os.fsync

            def no_folder(descriptor: int) -> None:
                if stat.S_ISDIR(os.fstat(descriptor).st_mode):
                    raise OSError(5, "Input/output error")
                sync(descriptor)

            patch.setattr(os, "fsync", no_folder)
        yield


@pytest.mark.parametrize("fault", ["replace", "sync"])
@pytest.mark.parametrize("way", ["self", "purge", "expiry"])
@pytest.mark.skipif(os.name == "nt", reason="the fault is the sync of a folder")
def test_erase_retries_until_policy_absence_is_durable(node: Node, way: str, fault: str) -> None:
    """The account's rows go only when its group and limits are gone for good."""
    node.give_settings()
    before = node.groups.read_bytes()
    later = time.time() + KEEP_SECONDS + 60
    if way != "self":
        node.remove_first()
        node.second_person()
        node.ok("node.user.limits", name=NAME, sessions=9)
        before = node.groups.read_bytes()

    def erase(clock: Callable[[], float] = lambda: later) -> None:
        with node.open() as store:
            node.lifecycle(store, clock=clock).sweep()

    def first_left() -> bool:
        with AccountsStore.reading(node.path) as db:
            found = db.execute("SELECT 1 FROM users WHERE user_id = ?", (node.first,)).fetchone()
        return found is not None

    with broken(node.groups, fault):
        if way == "self":
            node.remove_first(erase=True)
        elif way == "purge":
            node.run("node.user.purge", name=node.first)
        else:
            erase()
        assert first_left(), "the record that makes the erasure try again is gone"
        erase()  # the entry may be out of the file by now: that is not yet for good
        assert first_left()
        erase()
        assert first_left()
    # The replacement that was never made to last is lost with the power.
    node.groups.write_bytes(before)
    erase()
    assert not first_left()

    if way == "self":
        node.second_person(user_id=node.first)
        node.assert_has_nothing(node.first)
    else:
        assert node.person(SECOND_ID)["limits"] == {"sessions": 9, "tokensPerDay": None}
        node.second_person("ana2", node.first)
        node.assert_group_and_limits_are_empty(node.first)


# -- backups and a move of the primary --------------------------------------------------------------


def install_backup(data: bytes) -> None:
    AdminBackups(Path.home())._restore_accounts(data)


def install_move(data: bytes) -> None:
    accounts = base64.b64encode(data).decode("ascii")
    assert MovePrimary.node_accounts_take({"accounts": accounts})["ok"]


@pytest.mark.parametrize("install", [install_backup, install_move], ids=["backup", "move"])
def test_accounts_of_an_older_release_are_fenced_before_they_are_installed(
    node: Node, tmp_path: Path, install: Callable[[bytes], None]
) -> None:
    """A stop before the install changes no account; the next try installs a fenced store."""
    other = tmp_path / "elsewhere" / "accounts.db"
    store = AccountsStore(other, "other", audit_sink=lambda _line: True)
    store.create_user("root", "strong-admin-pass")
    store.db.execute("UPDATE people SET user_id = ?", (node.admin["id"],))
    add_person(store, NAME, SECOND_ID)
    store.db.close()
    as_0_9_12(other)
    node.give_settings()
    had = node.person(node.first)
    take_over = accounts_cutover.AccountsCutover.take_over

    def then_stop(staged: Path, target: Path) -> None:
        take_over(staged, target)
        raise Stop

    with pytest.MonkeyPatch.context() as patch:
        patch.setattr(accounts_cutover.AccountsCutover, "take_over", staticmethod(then_stop))
        with pytest.raises(Stop):
            install(other.read_bytes())
    assert node.person(node.first) == had

    install(other.read_bytes())

    with pytest.raises(sqlite3.DatabaseError, match="views may not be indexed"):
        old_program_opens(node.path)
    node.assert_has_nothing(SECOND_ID)


@pytest.mark.parametrize("form", ["old-file", "this-release"])
@pytest.mark.parametrize("install", [install_backup, install_move], ids=["backup", "move"])
def test_legacy_backup_and_move_never_activate_unpaired_policy(
    node: Node, tmp_path: Path, install: Callable[[bytes], None], form: str
) -> None:
    """Accounts from elsewhere are installed over a groups file that is about other people."""
    other = tmp_path / "elsewhere" / "accounts.db"
    store = AccountsStore(other, "other", audit_sink=lambda _line: True)
    store.create_user("root", "strong-admin-pass")
    store.db.execute("UPDATE people SET user_id = ?", (node.admin["id"],))
    add_person(store, NAME, SECOND_ID)
    store.db.close()
    if form == "old-file":
        node.old_file()
    else:
        node.give_settings()

    install(other.read_bytes())

    node.assert_has_nothing(SECOND_ID)
