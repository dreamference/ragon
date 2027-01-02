"""T35: the move-primary wizard (specs/DREAMFERENCE_RAGON_ADMIN_UI.md RQ-45.1, RQ-45.2; row A30).

Four mocked nodes, each with its own home. Every node step runs the real `MovePrimary.node_step`
in that node's home, and every envelope from one node to another is a real RS256 token checked
by the member's real `NodeAdminHop.hop_claims` against its `primary-jwt.pub.pem`: a node that
follows the new primary refuses the old one. The root helpers and the bridges are fakes that keep
the same rule (a helper takes `primary-key set` only with a ticket signed by the key it pins).
"""

from __future__ import annotations

import contextlib
import itertools
import json
import os
import shutil
import sqlite3
from collections.abc import Iterator, Mapping
from pathlib import Path
from typing import Any

import pytest

from dreamference.accounts import accounts_service
from dreamference.accounts.accounts_enterprise_secret_box import SECRET_KEY_FILE
from dreamference.accounts.accounts_jwt import AccountsJwt
from dreamference.accounts.accounts_secondary import AccountsSecondary
from dreamference.accounts.accounts_service import AccountsService
from dreamference.admin.fleet_busy_error import FleetBusyError
from dreamference.node import move_primary as mp
from dreamference.node.move_primary import MovePrimary
from dreamference.node.node_admin_hop import NodeAdminHop
from dreamference.node.node_admin_runtime import NodeAdminRuntime
from dreamference.node.node_primary_only import NodePrimaryOnly
from dreamference.node.node_settings import NodeSettings
from dreamference.vllm_server.model_gate_tls import CA_CERT, ModelGateTls
from tests.test_accounts_enterprise import Node, assert_company_sign_in


@pytest.fixture(autouse=True)
def _no_wired_steps_leak(monkeypatch):
    """`wire_here` registers into a class attribute; each test starts with none registered."""
    from dreamference.node.move_primary import MovePrimary

    monkeypatch.setattr(MovePrimary, "WIRED", {})


OLD, NEW, MEMBER, OTHER = "node-old", "node-new", "node-member", "node-other"
GROUP = (OLD, NEW, MEMBER, OTHER)


@contextlib.contextmanager
def at(home: Path) -> Iterator[None]:
    """Runs the block as the node whose home is `home`."""
    before = os.environ["HOME"]
    before_profile = os.environ.get("USERPROFILE")
    os.environ["HOME"] = str(home)
    if os.name == "nt":
        os.environ["USERPROFILE"] = str(home)
    try:
        yield
    finally:
        os.environ["HOME"] = before
        if os.name == "nt":
            if before_profile is None:
                os.environ.pop("USERPROFILE", None)
            else:
                os.environ["USERPROFILE"] = before_profile


@pytest.fixture(scope="module")
def signing_keys(tmp_path_factory: pytest.TempPathFactory) -> dict[str, bytes]:
    """One RSA signing key per node and a gate's CA, made once for the module (it is slow)."""
    folder = tmp_path_factory.mktemp("keys")
    keys = {}
    for node in GROUP:
        AccountsJwt(folder / node, issuer="")
        keys[node] = (folder / node).read_bytes()
    ModelGateTls.create_ca(folder)
    keys[CA_CERT] = (folder / CA_CERT).read_bytes()
    return keys


SIGNERS: dict[tuple[Path, bytes], AccountsJwt] = {}


def signer_for(path: Path) -> AccountsJwt:
    """The signer of the key at `path`, loaded once per file and key (loading an RSA key is slow).

    A signer goes on reading beside its own file, so one is never handed out for another path.
    """
    loaded = (path, path.read_bytes())
    if loaded not in SIGNERS:
        SIGNERS[loaded] = AccountsJwt(path, issuer="")
    return SIGNERS[loaded]


def test_a_signer_does_not_read_an_earlier_tests_folder(tmp_path, signing_keys):
    """Every test reuses the module's keys, and the folder of an earlier one may be gone by then."""
    paths = [tmp_path / name / "signing-key.pem" for name in ("earlier", "later")]
    for path in paths:
        path.parent.mkdir()
        path.write_bytes(signing_keys[OLD])
    signer_for(paths[0]).public.public_numbers()
    shutil.rmtree(paths[0].parent)
    assert signer_for(paths[1]).public.public_numbers()


class FakeGroup:
    """The primary's wire to four mocked nodes, with failures injected at one call."""

    def __init__(self, root: Path, keys: Mapping[str, bytes], monkeypatch: pytest.MonkeyPatch):
        """Builds the group: OLD is the primary, the others follow it; OTHER has no accounts."""
        self.homes = {node: root / node for node in GROUP}
        self.calls: list[tuple[str, str, str]] = []
        self.fail_at: int | None = None
        self.lost = False
        self.locked: list[str] = []
        self.busy: str | None = None
        self.helpers: dict[str, str] = {}
        self.used: set[str] = set()
        self.bridges: dict[str, list[str]] = {node: [] for node in GROUP}
        self.bridges[OLD] = ["chat", "signal"]
        self.stopped: dict[str, list[str]] = {}
        self.tickets = itertools.count()
        monkeypatch.setattr(
            MovePrimary, "helper_installed", staticmethod(lambda: (Path.home() / "helper").exists())
        )
        # The bridges and the relay run elsewhere; here the fake below carries them.
        monkeypatch.setattr(MovePrimary, "WIRED", dict.fromkeys(mp.NOT_HERE, lambda _inputs: {}))
        # It asks the host's docker for the search service: no test result may hang on that.
        monkeypatch.setattr(NodePrimaryOnly, "apply", classmethod(lambda cls, **_kwargs: None))
        for node, home in self.homes.items():
            home.mkdir(parents=True)
            with at(home):
                self.set_up(node, home, keys[node])
                if node == NEW:
                    MovePrimary.write(ModelGateTls.directory() / CA_CERT, keys[CA_CERT], 0o644)
        for node in GROUP:
            if node != OTHER:
                self.helpers[node] = self.ticket_public(OLD)

    def set_up(self, node: str, home: Path, key: bytes) -> None:
        """One node before the move: OLD is the primary with the accounts, the others follow it."""
        paths = MovePrimary.paths()
        MovePrimary.write(paths["signingKey"], key, 0o600)
        if node == OLD:
            NodeAdminRuntime.choose_primary(None)
            MovePrimary.ticket_public(paths["ticketKey"], paths["ticketPublic"])
            with contextlib.closing(sqlite3.connect(paths["accounts"])) as db:
                db.execute("create table users (name text, role text)")
                db.execute("insert into users values ('admin', 'admin')")
                db.commit()
        else:
            NodeAdminRuntime.choose_primary(OLD)
            MovePrimary.write(
                paths["primaryKey"],
                NodeAdminRuntime.pin_bytes(OLD, self.public(OLD).encode()),
                0o644,
            )
        if node == MEMBER:
            MovePrimary.write(paths["accounts"], b"SQLite format 3\x00member", 0o600)
        if node != OTHER:
            (home / "helper").write_text("", encoding="utf-8")

    def public(self, node: str) -> str:
        """The node's JWT public key, PEM."""
        from cryptography.hazmat.primitives import serialization

        signer = signer_for(self.homes[node] / ".local/share/dreamference/accounts/signing-key.pem")
        return signer.public.public_bytes(
            serialization.Encoding.PEM, serialization.PublicFormat.SubjectPublicKeyInfo
        ).decode("ascii")

    def ticket_public(self, node: str) -> str:
        """The node's `admin-ticket` public key, or empty."""
        path = self.homes[node] / ".local/share/dreamference/accounts/admin-ticket.pub"
        return path.read_text(encoding="utf-8").strip() if path.exists() else ""

    def accepts(self, signer: str, node: str) -> bool:
        """Whether `node`'s real hop check takes an envelope signed by `signer`."""
        key = self.homes[signer] / ".local/share/dreamference/accounts/signing-key.pem"
        if not key.exists():
            return False
        token = signer_for(key).sign({"iss": "ragon-primary", "node": node})
        with at(self.homes[node]):
            path = NodeAdminHop.primary_key_path()
            return (
                path.exists()
                and NodeAdminHop.hop_claims(token, NodeAdminRuntime.read_pin(path)[1]) is not None
            )

    # ----- FleetTransport

    @contextlib.contextmanager
    def lock(self, node: str, action: str) -> Iterator[None]:
        """Each node's change lock; `busy` names a node another admin holds."""
        if node == self.busy:
            raise FleetBusyError("other-admin", "server.restart", "12:00")
        self.locked.append(node)
        try:
            yield
        finally:
            self.locked.remove(node)

    def run(self, node: str, action: str, inputs: Mapping[str, Any]) -> Mapping[str, Any]:
        """The old primary's hop."""
        return self.deliver(OLD, node, action, dict(inputs))

    def deliver(self, signer: str, node: str, action: str, inputs: dict) -> dict:
        """One envelope; the injected call fails before it runs, or runs and loses its answer."""
        index = len(self.calls)
        self.calls.append((signer, node, action))
        if index == self.fail_at and not self.lost:
            raise ConnectionError(node)
        answer = self.execute(signer, node, action, inputs)
        if index == self.fail_at:
            raise ConnectionError(node)
        return answer

    def execute(self, signer: str, node: str, action: str, inputs: dict) -> dict:
        """The node's side: the signature first, then the step."""
        if signer != node and not self.accepts(signer, node):
            with at(self.homes[node]):
                pinned = NodeAdminHop.primary_key_path().exists()
            refused = "bad_signature" if pinned else "no_primary_key"
            return {"ok": False, "refused": refused, "summary": refused}
        if action == mp.RELAY:
            return self.deliver(node, inputs["node"], inputs["action"], inputs["inputs"])
        if action == mp.TICKET:
            return self.ticket(node, inputs)
        if action == mp.TICKET_KEY:
            return self.ticket_key(node, inputs)
        if action in (mp.BRIDGES_STOP, mp.BRIDGES_START):
            return self.bridge(node, action, inputs)
        with at(self.homes[node]):
            return MovePrimary.node_step(action, inputs)

    def ticket(self, node: str, inputs: dict) -> dict:
        """Signs a ticket with the node's own ticket key (a fake signature naming the key)."""
        by = self.ticket_public(node)
        if not by:
            return {"ok": False, "summary": "key_unreadable"}
        body = {"by": by, "node": inputs["node"], "key": inputs["key"], "id": next(self.tickets)}
        return {"ok": True, "ticket": json.dumps(body)}

    def ticket_key(self, node: str, inputs: dict) -> dict:
        """The helper's `primary-key set`: only with a ticket signed by the key it pins."""
        ticket = json.loads(inputs["ticket"])
        if (
            node not in self.helpers
            or ticket["by"] != self.helpers[node]
            or ticket["node"] != node
            or ticket["key"] != inputs["key"]
            or ticket["id"] in self.used
        ):
            return {"ok": False, "summary": "refused: ticket"}
        self.used.add(ticket["id"])
        self.helpers[node] = inputs["key"]
        return {"ok": True}

    def bridge(self, node: str, action: str, inputs: dict) -> dict:
        """Stops the running bridges (kept by move id) or starts the listed or kept ones."""
        if action == mp.BRIDGES_STOP:
            if "move" in inputs:
                self.stopped[inputs["move"]] = list(self.bridges[node])
                gone = self.bridges[node]
            else:
                gone = inputs["bridges"]
            self.bridges[node] = [b for b in self.bridges[node] if b not in gone]
            return {"ok": True, "bridges": gone}
        start = self.stopped.get(inputs["move"], []) if "move" in inputs else inputs["bridges"]
        self.bridges[node] = sorted(set(self.bridges[node]) | set(start))
        return {"ok": True}

    # ----- what the test compares

    def state(self) -> dict:
        """Every file of every home (bytes and mode), every helper's pin, every node's bridges."""
        files = {}
        for node, home in self.homes.items():
            for path in sorted(home.rglob("*")):
                if path.is_file():
                    files[f"{node}/{path.relative_to(home)}"] = (
                        path.read_bytes(),
                        path.stat().st_mode & 0o777,
                    )
        return {"files": files, "helpers": dict(self.helpers), "bridges": dict(self.bridges)}

    def move(self) -> dict:
        """Runs the wizard on OLD towards NEW."""
        return MovePrimary.run({"primaryId": NEW}, self, list(GROUP), OLD)


@pytest.fixture
def group(tmp_path: Path, signing_keys: dict, monkeypatch: pytest.MonkeyPatch) -> FakeGroup:
    """A fresh group of four mocked nodes."""
    return FakeGroup(tmp_path / "group", signing_keys, monkeypatch)


def read_users(home: Path) -> list[tuple[str, str]]:
    """The users of a node's accounts database."""
    path = home / ".local/share/dreamference/accounts/accounts.db"
    with contextlib.closing(sqlite3.connect(path)) as db:
        return db.execute("select name, role from users").fetchall()


def test_the_move_hands_everything_to_the_new_primary_and_every_secondary_follows(group):
    """RQ-45.1, RQ-45.2: accounts, keys, bridges and the role move; the old primary follows."""
    answer = group.move()

    assert answer["ok"], answer
    assert answer["primary"] == NEW
    assert answer["manual"] == []
    assert [line["step"] for line in answer["steps"]] == list(mp.STEPS)
    new_key = group.public(NEW)
    with at(group.homes[NEW]):
        assert NodeSettings.auth_primary()
    for node in (MEMBER, OTHER, OLD):
        with at(group.homes[node]):
            assert NodeSettings.pinned_primary() == NEW
            assert not NodeSettings.auth_primary()
            assert NodeAdminRuntime.read_pin(NodeAdminHop.primary_key_path()) == (
                NEW,
                new_key.encode(),
            )
    assert read_users(group.homes[NEW]) == [("admin", "admin")]
    assert group.bridges[NEW] == ["chat", "signal"]
    assert group.bridges[OLD] == []
    new_ticket = group.ticket_public(NEW)
    assert new_ticket.startswith("ssh-ed25519 ")
    assert group.helpers == {OLD: new_ticket, NEW: new_ticket, MEMBER: new_ticket}
    assert group.locked == []
    assert not [p for home in group.homes.values() for p in home.joinpath(mp.STATE_DIR).glob("*")]


def test_a_member_hop_verifies_against_the_key_the_move_wrote(group):
    """A member's real hop check takes the new primary's envelope after the move.

    The MUST-DO of review-adm-A20 (follow-up 5): the move writes `primary-jwt.pub.pem`, and the
    old primary's envelope is refused from then on.
    """
    assert group.accepts(OLD, MEMBER)
    assert not group.accepts(NEW, MEMBER)

    assert group.move()["ok"]

    for node in (MEMBER, OTHER, OLD):
        assert group.accepts(NEW, node), node
    assert not group.accepts(OLD, MEMBER)
    assert not group.accepts(OLD, NEW), "the sealed new primary still takes the old one's envelope"
    pem = group.homes[MEMBER] / ".config/dreamference/primary-jwt.pub.pem"
    assert pem.is_file() if os.name == "nt" else pem.stat().st_mode & 0o777 == 0o644


def primaries(run: FakeGroup) -> list[str]:
    """The nodes that hold the primary role."""
    found = []
    for node, home in run.homes.items():
        with at(home):
            if NodeSettings.auth_primary():
                found.append(node)
    return found


def test_a_mocked_failure_at_each_step_rolls_every_node_back(tmp_path, signing_keys, monkeypatch):
    """T35: a failure at any call of the move rolls every node back.

    Every call up to and including the seal fails once before it runs and once with its answer
    lost; every node ends exactly as it was (every file byte for byte, every helper pin, every
    bridge). The one exception is a lost answer of the seal itself: the seal took, so the move is
    complete, and rolling back would make a second primary.
    """
    clean = FakeGroup(tmp_path / "clean", signing_keys, monkeypatch)
    assert clean.move()["ok"]
    seal = next(i for i, call in enumerate(clean.calls) if call[2] == mp.SEAL)
    # After the seal only the old primary, where the wizard runs, changes: its own services follow.
    assert clean.calls[seal + 1 :] == [(OLD, OLD, mp.FOLLOW), (OLD, OLD, mp.FORGET)]
    assert seal > 30, "the move made fewer calls than its steps need"

    for index in range(seal + 1):
        for lost in (False, True):
            run = FakeGroup(tmp_path / f"run-{index}-{lost}", signing_keys, monkeypatch)
            before = run.state()
            run.fail_at, run.lost = index, lost
            answer = run.move()
            label = f"call {index} {clean.calls[index]} lost={lost}"
            assert run.locked == [], label
            assert len(primaries(run)) == 1, label
            assert not (run.bridges[OLD] and run.bridges[NEW]), label
            if lost and index == seal:
                assert answer["ok"], label
                assert answer["primary"] == NEW, label
                assert primaries(run) == [NEW], label
                assert not run.accepts(OLD, NEW), label
                continue
            assert not answer["ok"], label
            assert answer["primary"] == OLD, label
            assert answer["manual"] == [], label
            assert "rolled back" in answer["summary"], label
            assert run.state() == before, label


def test_a_lost_seal_with_the_new_primary_gone_rolls_nothing_back(group):
    """A lost seal with the new primary gone rolls nothing back.

    The move may be complete, so nothing is rolled back (that could leave two primaries) and the
    last step is left manual.
    """
    real = group.execute

    def gone(signer: str, node: str, action: str, inputs: dict) -> dict:
        if node == NEW and any(call[2] == mp.SEAL for call in group.calls):
            if action == mp.SEAL:
                real(signer, node, action, inputs)
            raise ConnectionError(node)
        return real(signer, node, action, inputs)

    group.execute = gone
    answer = group.move()
    assert not answer["ok"]
    assert answer["primary"] == NEW
    assert "Nothing was rolled back" in answer["summary"]
    assert answer["manual"] == [f"On {NEW}: rm ~/.config/dreamference/primary-jwt.pub.pem"]
    assert primaries(group) == [NEW]


@pytest.mark.parametrize("service", ["accounts service", "port settings"])
def test_a_role_switch_that_fails_at_the_seal_is_reported_and_leaves_no_copies(
    group, monkeypatch, service
):
    """The new primary is sealed; what its services did not follow is left as a manual step."""

    def accounts_service(_cls):
        if Path.home() == group.homes[NEW] and service == "accounts service":
            raise OSError("disk full")
        return False

    def ports(_cls, *, reconcile=False):
        assert reconcile
        failed = Path.home() == group.homes[NEW] and service == "port settings"
        return "disk full" if failed else None

    monkeypatch.setattr(AccountsService, "follow_role", classmethod(accounts_service))
    monkeypatch.setattr(NodePrimaryOnly, "apply", classmethod(ports))

    answer = group.move()

    assert answer["ok"], answer
    assert primaries(group) == [NEW]
    assert not list((group.homes[NEW] / mp.STATE_DIR).glob("*")), "the copies were left behind"
    assert answer["manual"] == [
        f"On {NEW}: ragon-admin node primary --self ({service} (disk full))"
    ]


def followers_services(group: FakeGroup, monkeypatch: pytest.MonkeyPatch) -> tuple[dict, bytes]:
    """Every node has its accounts service: its unit before the move, and the new primary's CA."""
    monkeypatch.setattr(accounts_service.shutil, "which", lambda _name: "/usr/bin/systemctl")
    monkeypatch.setattr(AccountsService, "systemctl", classmethod(lambda cls, *_args: 0))
    before = {}
    for node, home in group.homes.items():
        with at(home):
            unit = AccountsService.unit_dir() / accounts_service.UNIT
            unit.parent.mkdir(parents=True)
            before[node] = AccountsService.unit_text()
            unit.write_text(before[node])
            if node == NEW:
                ca = (ModelGateTls.directory() / CA_CERT).read_bytes()
    return before, ca


def accounts_unit(group: FakeGroup, node: str) -> str:
    """The node's accounts unit as it is now."""
    with at(group.homes[node]):
        return (AccountsService.unit_dir() / accounts_service.UNIT).read_text()


def pinned_ca(group: FakeGroup, node: str) -> bytes | None:
    """The CA that a node pins for the new primary."""
    with at(group.homes[node]):
        path = AccountsSecondary.ca_path(NEW)
        return path.read_bytes() if path.is_file() else None


def test_a_move_pins_the_new_primarys_ca_and_switches_every_accounts_service(group, monkeypatch):
    """What `ragon-admin node primary <id>` does for the accounts service, the move does too."""
    before, ca = followers_services(group, monkeypatch)
    restarted = []

    def systemctl(_cls, *arguments):
        if arguments[0] == "try-restart":
            restarted.append(
                (Path.home().name, NodeSettings.pinned_primary(), pinned_ca(group, OLD) == ca)
            )
        return 0

    monkeypatch.setattr(AccountsService, "systemctl", classmethod(systemctl))
    assert "--secondary" not in before[OLD] and "--secondary" in before[NEW]

    answer = group.move()

    assert answer["ok"], answer
    for node in (MEMBER, OTHER, OLD):
        assert pinned_ca(group, node) == ca, node
        assert "--secondary" in accounts_unit(group, node), node
    assert "--secondary" not in accounts_unit(group, NEW)
    # Each service starts again once its node follows the new primary. The old primary's goes on
    # answering for everybody until the new one's has the role.
    assert [node for node, _follows, _ca in restarted] == [MEMBER, OTHER, NEW, OLD]
    assert [follows for _node, follows, _ca in restarted] == [NEW, NEW, None, NEW]
    assert restarted[-1][2], "the old primary's service started before the CA was there"
    assert answer["manual"] == []


@pytest.mark.parametrize("failing", [mp.TICKET_KEY, mp.SEAL])
def test_a_roll_back_puts_the_accounts_services_and_the_pinned_ca_back(group, monkeypatch, failing):
    """At the seal the members have no copies any more; before it each restores its own."""
    followers_services(group, monkeypatch)
    before = group.state()
    real, switched = group.execute, []

    def refusing(signer: str, node: str, action: str, inputs: dict) -> dict:
        if action == failing:
            switched.append(["--secondary" in accounts_unit(group, OLD), pinned_ca(group, MEMBER)])
            return {"ok": False, "summary": "refused"}
        return real(signer, node, action, inputs)

    group.execute = refusing
    started = []

    def accounts_service_follows(_cls, original=AccountsService.follow_role):
        started.append((Path.home().name, NodeSettings.pinned_primary()))
        return original()

    monkeypatch.setattr(AccountsService, "follow_role", classmethod(accounts_service_follows))
    answer = group.move()

    assert not answer["ok"]
    assert answer["manual"] == [], answer["summary"]
    assert switched[0][0] is False and switched[0][1], "the old primary's service must wait"
    assert started == [(MEMBER, NEW), (OTHER, NEW), (OTHER, OLD), (MEMBER, OLD)]
    assert group.state() == before


def test_a_follower_whose_ca_or_services_are_not_done_gets_a_manual_step(group, monkeypatch):
    """The move stands; each line names the node, the command and what is left."""
    followers_services(group, monkeypatch)
    with at(group.homes[MEMBER]):
        other = AccountsSecondary.ca_path(NEW)
        other.parent.mkdir(parents=True)
        other.write_bytes(b"another certificate")

    def accounts_service_follows(_cls):
        if Path.home() == group.homes[OLD]:
            raise OSError("disk full")
        return True

    monkeypatch.setattr(AccountsService, "follow_role", classmethod(accounts_service_follows))
    answer = group.move()

    assert answer["ok"], answer
    assert pinned_ca(group, MEMBER) == b"another certificate", "a pinned CA was replaced"
    command = f"ragon-admin node primary {NEW}"
    assert answer["manual"] == [
        f"On {MEMBER}: {command} (another CA is pinned for {NEW} in {other})",
        f"On {OLD}: {command} (accounts service (disk full))",
    ]


def test_a_new_primary_without_a_ca_leaves_every_follower_a_manual_step(group):
    """Its gate never started, so nobody can pin its CA yet."""
    (group.homes[NEW] / ".local/share/dreamference/tls" / CA_CERT).unlink()
    answer = group.move()
    assert answer["ok"], answer
    assert [line.split(":")[0] for line in answer["manual"]] == [
        f"On {node}" for node in (MEMBER, OTHER, OLD)
    ]
    assert all(f"the CA of {NEW} is not known yet" in line for line in answer["manual"])


def test_nothing_starts_when_a_node_is_busy_or_the_target_is_wrong(group):
    """The checks before the first change: a held lock, no target, this node, a stranger."""
    before = group.state()
    group.busy = MEMBER
    answer = group.move()
    assert not answer["ok"]
    assert "busy" in answer["summary"]
    group.busy = None
    for target in ("", OLD, "node-stranger"):
        assert not MovePrimary.run({"primaryId": target}, group, list(GROUP), OLD)["ok"]
    assert group.calls == []
    assert group.state() == before


def test_a_secondary_that_does_not_follow_this_primary_stops_the_move(group):
    """Every secondary must follow the old primary before the move (RQ-45.2)."""
    with at(group.homes[OTHER]):
        NodeSettings.set_pinned_primary("node-elsewhere")
    before = group.state()
    answer = group.move()
    assert not answer["ok"]
    assert OTHER in answer["summary"]
    assert group.state() == before


def test_an_unreachable_new_primary_during_roll_back_names_the_manual_steps(group):
    """An unreachable new primary leaves the manual steps in the answer.

    A member that follows the new primary can only be set back through it; when the new primary
    is gone too, the answer says which nodes were not rolled back and what to run there.
    """
    calls = 0

    real = group.execute

    def failing(signer: str, node: str, action: str, inputs: dict) -> dict:
        nonlocal calls
        if action == mp.TICKET_KEY and node == MEMBER and signer == NEW and calls == 0:
            calls += 1
            group.homes_down = True
            raise ConnectionError(node)
        if getattr(group, "homes_down", False) and (node == NEW or signer == NEW):
            raise ConnectionError(node)
        return real(signer, node, action, inputs)

    group.execute = failing
    answer = group.move()
    assert not answer["ok"]
    assert "Not rolled back" in answer["summary"]
    assert any(MEMBER in line for line in answer["manual"])


def test_a_helper_that_refused_the_new_key_is_not_reported_as_not_rolled_back(group):
    """A refusal changed nothing, so the roll back asks nothing of that helper (#6379)."""
    real = group.execute

    def refusing(signer: str, node: str, action: str, inputs: dict) -> dict:
        if action == mp.TICKET_KEY and node == MEMBER:
            return {"ok": False, "summary": "refused: the ticket's life is too long"}
        return real(signer, node, action, inputs)

    group.execute = refusing
    answer = group.move()

    assert not answer["ok"], answer
    assert answer["manual"] == [], answer["summary"]
    assert group.helpers[OLD] == group.helpers[NEW] == group.helpers[MEMBER]


def test_node_steps_refuse_what_they_do_not_take(tmp_path, monkeypatch):
    """The node side refuses what it does not take.

    An unknown step, a bad move id, a key that is not an RSA PEM; the steps another module runs
    say so instead of claiming success.
    """
    monkeypatch.setenv("HOME", str(tmp_path))
    assert not MovePrimary.node_step("move-primary.nope", {})["ok"]
    assert not MovePrimary.node_step(mp.SNAPSHOT, {"move": "../../etc"})["ok"]
    assert not MovePrimary.node_step(mp.FOLLOW, {"primaryId": "x", "jwtKey": "not a key"})["ok"]
    assert not MovePrimary.node_step(mp.FOLLOW, {"primaryId": "a b", "jwtKey": ""})["ok"]
    AccountsJwt(tmp_path / "key", issuer="")
    follow = {"primaryId": "x", "jwtKey": MovePrimary.jwt_public(tmp_path / "key")}
    assert not MovePrimary.node_step(mp.FOLLOW, {**follow, "caPem": "not a certificate"})["ok"]
    assert not MovePrimary.node_step(mp.FOLLOW, {**follow, "dropCa": "../x"})["ok"]
    assert not MovePrimary.node_step(mp.CHECK, {"caOf": "../x"})["ok"]
    assert not MovePrimary.node_step(mp.ACCOUNTS_TAKE, {"accounts": "bm90IHNxbGl0ZQ=="})["ok"]
    for step in mp.NOT_HERE:
        assert not MovePrimary.node_step(step, {})["ok"]
    assert not (tmp_path / ".config/dreamference/primary-jwt.pub.pem").exists()


def users_in(path: Path) -> list[str]:
    """The user names of an accounts database, read through a new connection."""
    with contextlib.closing(sqlite3.connect(path)) as db:
        return [row[0] for row in db.execute("select username from users order by username")]


def test_the_old_primarys_open_accounts_store_keeps_its_writes_through_a_roll_back(group):
    """Review adm-A30 finding 1: a roll back never puts a copy over the live accounts database.

    The old primary's accounts service holds one connection open on the file for the whole move.
    A user written during the move survives the roll back, and the same connection still writes
    after it (a renamed-over file would leave it read-only and lose the write).
    """
    from dreamference.accounts.accounts_store import AccountsStore

    path = group.homes[OLD] / ".local/share/dreamference/accounts/accounts.db"
    path.unlink()
    store = AccountsStore(path, primary_name="old", audit_sink=lambda _line: None)
    store.create_user("admin", "a-long-test-pass-1")
    real = group.execute

    def failing(signer: str, node: str, action: str, inputs: dict) -> dict:
        if action == mp.FOLLOW and node == OLD and inputs.get("primaryId") == NEW:
            store.create_user("during", "a-long-test-pass-1")
        if action == mp.SEAL:
            raise ConnectionError(node)
        return real(signer, node, action, inputs)

    group.execute = failing
    answer = group.move()

    assert not answer["ok"], answer
    assert answer["primary"] == OLD
    assert "rolled back" in answer["summary"], answer["summary"]
    assert answer["manual"] == []
    store.create_user("after", "a-long-test-pass-1")
    assert users_in(path) == ["admin", "after", "during"]
    assert all("accounts" not in p.name for p in group.homes[OLD].joinpath(mp.STATE_DIR).rglob("*"))


def test_the_target_takes_and_gives_back_the_accounts_through_sqlite(group):
    """The new primary's accounts move in and back through SQLite's backup, not a rename.

    A connection open on the target's own (stale) database sees the old primary's users once the
    accounts are taken, and its own users again after the roll back.
    """
    path = group.homes[NEW] / ".local/share/dreamference/accounts/accounts.db"
    with contextlib.closing(sqlite3.connect(path)) as db:
        db.execute("create table users (name text, role text)")
        db.execute("insert into users values ('stale', 'user')")
        db.commit()
    mode = path.stat().st_mode & 0o777
    reader = sqlite3.connect(path)
    seen: list[list[str]] = []
    real = group.execute

    def failing(signer: str, node: str, action: str, inputs: dict) -> dict:
        if action == mp.TAKE:
            seen.append([row[0] for row in reader.execute("select name from users")])
        if action == mp.SEAL:
            raise ConnectionError(node)
        return real(signer, node, action, inputs)

    group.execute = failing
    try:
        answer = group.move()
        assert not answer["ok"], answer
        assert seen == [["admin"]]
        assert [row[0] for row in reader.execute("select name from users")] == ["stale"]
        reader.execute("insert into users values ('later', 'user')")
        reader.commit()
    finally:
        reader.close()
    assert read_users(group.homes[NEW]) == [("stale", "user"), ("later", "user")]
    assert path.stat().st_mode & 0o777 == mode


def test_only_the_hops_no_primary_key_refusal_counts_as_a_seal(group):
    """Review finding 2: another refusal of the probe after a failed seal leaves the seal unknown."""
    real = group.execute

    def failing(signer: str, node: str, action: str, inputs: dict) -> dict:
        if action == mp.SEAL:
            raise ConnectionError(node)
        if node == NEW and action == mp.CHECK and inputs == {}:
            return {"ok": False, "refused": "expired", "summary": "expired"}
        return real(signer, node, action, inputs)

    group.execute = failing
    answer = group.move()
    assert not answer["ok"], answer
    assert answer["primary"] == NEW
    assert "Nothing was rolled back" in answer["summary"]
    assert answer["manual"] == [f"On {NEW}: rm ~/.config/dreamference/primary-jwt.pub.pem"]


def test_a_node_that_cannot_run_a_step_stops_the_move_before_any_change(group, monkeypatch):
    """Review finding 3: `check` refuses a node that lacks a step it would get (the bridges)."""
    monkeypatch.setattr(MovePrimary, "WIRED", {mp.RELAY: lambda _inputs: {}})
    before = group.state()
    answer = group.move()
    assert not answer["ok"]
    assert mp.BRIDGES_STOP in answer["summary"]
    assert answer["manual"] == []
    assert {call[2] for call in group.calls} == {mp.CHECK}
    assert group.state() == before


def test_a_refused_bridges_stop_leaves_nothing_to_start_again(group):
    """Review finding 3: the undo of a stop is recorded only once the stop may have run."""
    real = group.execute

    def failing(signer: str, node: str, action: str, inputs: dict) -> dict:
        if action in (mp.BRIDGES_STOP, mp.BRIDGES_START):
            return {"ok": False, "summary": "not wired"}
        return real(signer, node, action, inputs)

    before = group.state()
    group.execute = failing
    answer = group.move()
    assert not answer["ok"]
    assert answer["manual"] == [], answer
    assert "rolled back" in answer["summary"] and "Not rolled back" not in answer["summary"]
    assert group.state() == before


def test_an_old_primary_without_a_ticket_key_is_refused_at_check(group):
    """Review finding 4: helpers but no `admin-ticket` key on the old primary: refused at check."""
    keys = group.homes[OLD] / ".local/share/dreamference/accounts"
    (keys / "admin-ticket").unlink()
    (keys / "admin-ticket.pub").unlink()
    before = group.state()
    answer = group.move()
    assert not answer["ok"]
    assert answer["steps"][-1]["step"] == "check"
    assert {call[2] for call in group.calls} == {mp.CHECK}
    assert group.state() == before


def test_a_node_left_un_rolled_back_keeps_its_copies(group):
    """Review finding 10: no forget on a node the roll back could not restore."""
    real = group.execute
    lost = []

    def failing(signer: str, node: str, action: str, inputs: dict) -> dict:
        if action == mp.RESTORE and node == MEMBER:
            return {"ok": False, "summary": "disk full"}
        answer = real(signer, node, action, inputs)
        if action == mp.FOLLOW and node == MEMBER and not lost:
            lost.append(node)
            raise ConnectionError(node)
        return answer

    group.execute = failing
    answer = group.move()
    assert not answer["ok"]
    assert f"Not rolled back on {MEMBER}" in answer["summary"], answer["summary"]
    assert answer["manual"] == [f"On {MEMBER}: ragon-admin node primary {OLD}"]
    copies = list(group.homes[MEMBER].joinpath(mp.STATE_DIR).glob("*/primaryKey"))
    assert len(copies) == 1
    assert NodeAdminRuntime.read_pin(copies[0]) == (OLD, group.public(OLD).encode())
    assert (NEW, MEMBER, mp.FORGET) not in group.calls


def test_snapshot_copies_only_the_named_files(tmp_path, monkeypatch):
    """Review finding 1: a node keeps (and so puts back) only the files the move changes there."""
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("USERPROFILE", str(tmp_path))
    move = {"move": "ab" * 8}
    assert not MovePrimary.node_step(mp.SNAPSHOT, move)["ok"]
    assert not MovePrimary.node_step(mp.SNAPSHOT, {**move, "files": ["passwd"]})["ok"]
    assert MovePrimary.node_step(mp.SNAPSHOT, {**move, "files": list(mp.FOLLOWER_FILES)})["ok"]
    names = {p.name for p in (tmp_path / mp.STATE_DIR / move["move"]).iterdir()}
    assert names == {"advertise.absent", "primaryKey.absent"}


def test_a_wired_step_runs_and_is_reported_by_check(tmp_path, monkeypatch):
    """`wire` registers a NOT_HERE step: `node_step` runs it and `check` lists it."""
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setattr(MovePrimary, "WIRED", {})
    monkeypatch.setattr(MovePrimary, "helper_installed", staticmethod(lambda: False))
    with pytest.raises(ValueError):
        MovePrimary.wire(mp.CHECK, lambda _inputs: {"ok": True})
    assert mp.BRIDGES_STOP not in MovePrimary.node_step(mp.CHECK, {})["steps"]
    assert not MovePrimary.node_step(mp.BRIDGES_STOP, {})["ok"]
    MovePrimary.wire(mp.BRIDGES_STOP, lambda inputs: {"ok": True, "bridges": [inputs["move"]]})
    assert MovePrimary.node_step(mp.BRIDGES_STOP, {"move": "m"}) == {"ok": True, "bridges": ["m"]}
    steps = MovePrimary.node_step(mp.CHECK, {})["steps"]
    assert mp.BRIDGES_STOP in steps
    assert mp.BRIDGES_START not in steps
    assert mp.RELAY not in steps


# ----- row A30-F1: the concrete wire, the relay and the bridges


class OverTheHop:
    """The real `MovePrimary.Wire`, with SSH replaced by each node's real hop in its own home.

    Every call is the member's real `NodeAdminHop.serve` reading the envelope's bytes, and every
    accepted step is the runner's real `admin-exec` (`AdminRunner.main`) in that home.
    """

    def __init__(self, group: FakeGroup, monkeypatch: pytest.MonkeyPatch):
        """Replaces the pairing, the SSH call and the runner child; the rest is real."""
        from dreamference.node.node_identity import NodeIdentity
        from dreamference.node.node_pairing import NodePairing

        self.group = group
        self.calls: list[str] = []
        self.actions: list[str] = []
        monkeypatch.setattr(MovePrimary, "WIRED", {})
        monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: Path.home().name))
        records = [{"node": node, "name": node, "user": "admin"} for node in GROUP]
        monkeypatch.setattr(NodePairing, "paired", classmethod(lambda cls: records))
        monkeypatch.setattr(
            NodePairing,
            "ssh_command",
            classmethod(lambda cls, record, request: ["ssh", record["node"], request]),
        )
        monkeypatch.setattr(NodeAdminHop, "hop_run", classmethod(lambda cls, e: self.child(e)))
        monkeypatch.setattr(MovePrimary, "call", staticmethod(self.call))
        for home in group.homes.values():
            (home / "helper").unlink(missing_ok=True)

    @staticmethod
    def child(envelope: dict) -> dict:
        """The member's `ragon-admin admin-exec`, in this process."""
        import io

        from dreamference.admin.runner import AdminRunner

        request = {"action": envelope["action"], "inputs": envelope.get("inputs", {})}
        out = io.StringIO()
        AdminRunner.main(io.StringIO(json.dumps(request)), out)
        return json.loads(out.getvalue())

    def call(self, command: list[str], data: bytes, timeout: float) -> bytes:
        """One SSH call: the node's own hop reads the bytes in the node's home."""
        import io

        assert command[2] == "admin-action" and timeout > 0
        self.calls.append(command[1])
        self.actions.append(json.loads(data)["action"])
        out = io.StringIO()
        stream = io.TextIOWrapper(io.BytesIO(data), encoding="utf-8")
        with at(self.group.homes[command[1]]), contextlib.redirect_stdout(out):
            assert NodeAdminHop.serve("admin-action", [], stream) == 0
        return out.getvalue().encode("utf-8")


def pinned(group: FakeGroup, node: str) -> tuple[str, bytes]:
    """The primary key a node pins."""
    return NodeAdminRuntime.read_pin(group.homes[node] / ".config/dreamference/primary-jwt.pub.pem")


def test_a_move_over_the_real_hop_relays_through_the_new_primary(group, monkeypatch):
    hop = OverTheHop(group, monkeypatch)
    wire = MovePrimary.Wire(OLD, {"id": "admin-1", "username": "admin"})
    with at(group.homes[OLD]):
        answer = MovePrimary.run({"primaryId": NEW}, wire, list(GROUP), OLD)
    assert answer["ok"], answer
    assert answer["primary"] == NEW
    for node in (OLD, MEMBER, OTHER):
        assert pinned(group, node) == (NEW, group.public(NEW).encode())
    assert read_users(group.homes[NEW]) == [("admin", "admin")]
    # A member that follows the new primary was reached only through the relay (two calls).
    relayed = [node for node in hop.calls if node == NEW]
    assert len(relayed) > len(set(GROUP))
    with at(group.homes[OLD]):
        refused = wire.run(MEMBER, mp.CHECK, {})
    assert refused["refused"] == "bad_signature"


def test_company_sign_in_after_live_move(group, monkeypatch, capfd):
    with at(group.homes[OLD]):
        accounts = MovePrimary.paths()["accounts"]
        accounts.unlink()
        node = Node(accounts)
        node.pass_test()
        user = node.link()
        assert_company_sign_in(node, user)
        node.store.db.close()

    OverTheHop(group, monkeypatch)
    wire = MovePrimary.Wire(OLD, {"id": "admin-1", "username": "admin"})
    with at(group.homes[OLD]):
        answer = MovePrimary.run({"primaryId": NEW}, wire, list(GROUP), OLD)
    assert answer["ok"], answer

    with at(group.homes[NEW]):
        node.path = MovePrimary.paths()["accounts"]
        node.restart()
        try:
            assert_company_sign_in(node, user)
        finally:
            node.store.db.close()

    assert "Company sign-in setup was carried over." in answer["summary"]
    output = capfd.readouterr()
    if node.secret in repr((answer, output, node.logs, node.answers)):
        pytest.fail("The company sign-in credential escaped to output.")
    if any(node.secret.encode() in data for data, _mode in group.state()["files"].values()):
        pytest.fail("The company sign-in credential escaped to disk.")


def test_live_move_rolls_back_company_sign_in_after_a_later_step_fails(group, monkeypatch):
    with at(group.homes[OLD]):
        accounts = MovePrimary.paths()["accounts"]
        accounts.unlink()
        source = Node(accounts)
        source.pass_test()
        source.store.db.close()
    with at(group.homes[NEW]):
        target = Node(MovePrimary.paths()["accounts"])
        target.pass_test()
        user = target.link()
        target.store.db.close()

    def fail_after_accounts(_move):
        # The target has a different provider credential until its snapshot is restored.
        replacement = source.path.with_name(SECRET_KEY_FILE).read_bytes()
        installed = target.path.with_name(SECRET_KEY_FILE).read_bytes()
        if replacement != installed:
            pytest.fail("The move did not install the replacement key before the failure.")
        raise MovePrimary.StepError(NEW, "test failure after account transfer")

    monkeypatch.setattr(MovePrimary, "step_bridges", fail_after_accounts)
    answer = group.move()
    assert answer["ok"] is False
    assert answer["primary"] == OLD
    assert "Company sign-in setup was carried over." not in answer["summary"]
    with at(group.homes[NEW]):
        target.restart()
        try:
            assert_company_sign_in(target, user)
        finally:
            target.store.db.close()


def test_a_failure_at_each_call_of_the_real_wire_rolls_every_node_back(
    tmp_path, signing_keys, monkeypatch
):
    """T35 over the real wire: each SSH call fails once before it runs and once with its answer lost.

    Every node ends as it was, byte for byte, but for the hop's record of the nonces it has seen;
    a relay's two calls are failed one by one, so the relay gate of a move being rolled back is
    covered. A lost answer of the seal is the move complete.
    """
    clean = FakeGroup(tmp_path / "clean", signing_keys, monkeypatch)
    hop = OverTheHop(clean, monkeypatch)
    with at(clean.homes[OLD]):
        assert MovePrimary.run({"primaryId": NEW}, MovePrimary.Wire(OLD), list(GROUP), OLD)["ok"]
    calls = list(zip(hop.calls, hop.actions, strict=True))
    seal = max(i for i, (_node, action) in enumerate(calls) if action == mp.SEAL)
    assert mp.RELAY in hop.actions and seal > 10

    def kept(state: dict) -> dict:
        return {k: v for k, v in state["files"].items() if not k.endswith("admin-hop-nonces")}

    for index in range(seal + 1):
        for lost in (False, True):
            run = FakeGroup(tmp_path / f"run-{index}-{lost}", signing_keys, monkeypatch)
            hop = OverTheHop(run, monkeypatch)
            before = kept(run.state())
            real = hop.call

            def failing(command, data, timeout, at_call=(index, lost, real, hop)):
                index, lost, real, hop = at_call
                if len(hop.calls) != index:
                    return real(command, data, timeout)
                if lost:
                    real(command, data, timeout)
                else:
                    hop.calls.append(command[1])
                raise ConnectionError(command[1])

            monkeypatch.setattr(MovePrimary, "call", staticmethod(failing))
            with at(run.homes[OLD]):
                wire = MovePrimary.Wire(OLD)
                answer = MovePrimary.run({"primaryId": NEW}, wire, list(GROUP), OLD)
            label = f"call {index} {calls[index]} lost={lost}"
            assert len(primaries(run)) == 1, label
            if lost and index == seal:
                assert answer["ok"] and primaries(run) == [NEW], label
                continue
            assert not answer["ok"], label
            assert answer["primary"] == OLD and answer["manual"] == [], label
            assert "rolled back" in answer["summary"], label
            assert kept(run.state()) == before, label


def test_the_wire_signs_nothing_but_a_node_step(group, monkeypatch):
    hop = OverTheHop(group, monkeypatch)
    with at(group.homes[OLD]):
        for action in ("server.stop", "node.primary", ""):
            with pytest.raises(ValueError):
                MovePrimary.Wire(OLD).run(MEMBER, action, {})
    assert hop.calls == []


def test_the_wire_carries_a_node_step_of_about_86_mib(group, monkeypatch):
    OverTheHop(group, monkeypatch)
    big = "A" * (mp.MAX_STEP_BYTES - 64 * 1024)
    with at(group.homes[OLD]):
        answer = MovePrimary.Wire(OLD).run(MEMBER, mp.CHECK, {"jwtKey": big})
    assert answer["ok"] is True and answer["keyMatches"] is False


def test_the_wire_hands_back_the_hops_refusal_with_its_key(group, monkeypatch):
    OverTheHop(group, monkeypatch)
    (group.homes[NEW] / ".config/dreamference/primary-jwt.pub.pem").unlink()
    wire = MovePrimary.Wire(OLD)
    with at(group.homes[OLD]):
        answer = wire.run(NEW, mp.CHECK, {})
        assert answer["refused"] == mp.SEALED_REFUSAL and answer["ok"] is False
        assert MovePrimary.sealed({"transport": wire, "target": NEW}) is True


def test_the_wire_raises_for_an_unpaired_node_and_a_lost_answer(group, monkeypatch):
    OverTheHop(group, monkeypatch)
    wire = MovePrimary.Wire(OLD)
    with at(group.homes[OLD]), pytest.raises(LookupError):
        wire.run("node-stranger", mp.CHECK, {})
    monkeypatch.setattr(MovePrimary, "call", staticmethod(lambda *_a: b"not json\n"))
    with at(group.homes[OLD]), pytest.raises(ConnectionError):
        wire.run(MEMBER, mp.CHECK, {})
    monkeypatch.setattr(MovePrimary, "call", staticmethod(lambda *_a: b'{"ok": "yes"}\n'))
    with at(group.homes[OLD]), pytest.raises(ConnectionError):
        wire.run(MEMBER, mp.CHECK, {})


def test_the_call_caps_the_answer_and_raises_on_failure_or_timeout(monkeypatch):
    import sys

    echo = 'import sys; d = sys.stdin.buffer.read(); print(\'{"ok": true, "n": %d}\' % len(d))'
    data = b"x" * (3 * 1024 * 1024)
    answer = MovePrimary.call([sys.executable, "-c", echo], data, 30)
    assert json.loads(answer) == {"ok": True, "n": len(data)}
    with pytest.raises(ConnectionError):
        MovePrimary.call([sys.executable, "-c", "import sys; sys.exit(255)"], data, 30)
    with pytest.raises(ConnectionError):
        MovePrimary.call([sys.executable, "-c", "import time; time.sleep(30)"], b"", 0.5)
    monkeypatch.setattr(mp, "MAX_STEP_BYTES", 16)
    with pytest.raises(ConnectionError):
        MovePrimary.call([sys.executable, "-c", "print('x' * 100)"], b"", 30)


def test_the_relay_signs_only_a_node_step_while_its_move_is_open(group, monkeypatch):
    move = "ab" * 8
    good = {"move": move, "node": MEMBER, "action": mp.CHECK, "inputs": {}}
    monkeypatch.setattr(MovePrimary, "WIRED", {})  # the group's fakes out, the real relay in
    MovePrimary.wire_here()
    with at(group.homes[NEW]):
        from dreamference.node.node_identity import NodeIdentity

        NodeIdentity.path().parent.mkdir(parents=True, exist_ok=True)
        NodeIdentity.path().write_text("00000000-0000-4000-8000-000000000001\n", encoding="utf-8")
        assert MovePrimary.node_step(mp.RELAY, good)["summary"] == mp.TEXT["relay_closed"]
        (Path.home() / mp.STATE_DIR / move).mkdir(parents=True)
        assert MovePrimary.node_step(mp.RELAY, good)["summary"] == mp.TEXT["relay_closed"]
        NodeSettings.set_self_primary()
        answer = MovePrimary.node_step(mp.RELAY, good)
        assert answer["ok"] is True
        envelope = answer["envelope"]
        assert (envelope["action"], envelope["inputs"]) == (mp.CHECK, {})
        assert MovePrimary.node_step(mp.RELAY, {**good, "action": mp.RELAY})["ok"] is False
        assert MovePrimary.node_step(mp.RELAY, {**good, "action": "server.stop"})["ok"] is False
        own = "00000000-0000-4000-8000-000000000001"
        assert MovePrimary.node_step(mp.RELAY, {**good, "node": own})["ok"] is False
        assert MovePrimary.node_step(mp.RELAY, {**good, "extra": 1})["ok"] is False
        assert MovePrimary.node_step(mp.RELAY, {**good, "move": "../x"})["ok"] is False
        large = {**good, "inputs": {"x": "A" * (1024 * 1024)}}
        assert MovePrimary.node_step(mp.RELAY, large)["ok"] is False


def test_the_relay_and_the_bridges_are_registered_in_a_fresh_admin_exec(tmp_path):
    import subprocess
    import sys

    root = Path(__file__).resolve().parents[1]
    request = json.dumps({"action": mp.CHECK, "inputs": {}})
    script = "import sys; from dreamference.admin.runner import AdminRunner; AdminRunner.main()"
    done = subprocess.run(
        [sys.executable, "-c", script],
        input=request,
        capture_output=True,
        text=True,
        check=True,
        cwd=root,
        env={**os.environ, "HOME": str(tmp_path), "PYTHONPATH": str(root)},
        timeout=120,
    )
    answer = json.loads(done.stdout.strip().splitlines()[-1])
    assert answer["ok"] is True
    assert set(mp.NOT_HERE) <= set(answer["steps"])


class Units:
    """`systemctl --user` for the bridges: which units run, and one that fails to change."""

    def __init__(self, monkeypatch: pytest.MonkeyPatch, active: set[str], broken: str = ""):
        """Replaces the seam; `broken` is a unit whose start and stop fail."""
        self.active = set(active)
        self.broken = broken
        self.calls: list[tuple[str, ...]] = []
        monkeypatch.setattr(MovePrimary, "systemctl", classmethod(lambda cls, *a: self.run(*a)))

    def run(self, *arguments: str) -> bool:
        """One call: `is-active --quiet`, `disable --now` or `enable --now`, then the unit."""
        self.calls.append(arguments)
        unit = arguments[-1]
        if arguments[0] == "is-active":
            return unit in self.active
        assert arguments[:-1] in {("disable", "--now"), ("enable", "--now")}, arguments
        if unit == self.broken:
            return False
        (self.active.discard if arguments[0] == "disable" else self.active.add)(unit)
        return True


def set_up_bridges(*names: str) -> None:
    """Writes the user units of the named bridges in this home."""
    for name in names:
        unit = MovePrimary.unit_path(mp.BRIDGE_UNITS[name])
        unit.parent.mkdir(parents=True, exist_ok=True)
        unit.write_text("[Unit]\n", encoding="utf-8")


@pytest.fixture
def two_bridges(monkeypatch: pytest.MonkeyPatch) -> tuple[str, str]:
    """The chat bridge and a second bridge unit, so a roll back between two can be seen."""
    monkeypatch.setitem(mp.BRIDGE_UNITS, "matrix", "ragon-second.service")
    return mp.BRIDGE_UNITS["chat"], mp.BRIDGE_UNITS["matrix"]


def test_only_the_chat_bridge_moves_with_its_own_stop_and_start():
    assert mp.BRIDGE_UNITS == {"chat": "ragon-chat.service"}
    assert mp.BRIDGE_VERBS == {"stop": ("disable", "--now"), "start": ("enable", "--now")}


def test_the_bridges_stop_under_the_move_and_start_again(tmp_path, monkeypatch, two_bridges):
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("USERPROFILE", str(tmp_path))  # Windows resolves `~` from this
    MovePrimary.wire_here()
    chat, matrix = two_bridges
    units = Units(monkeypatch, {chat, matrix})
    set_up_bridges("chat", "matrix")
    move = {"move": "cd" * 8}
    assert MovePrimary.node_step(mp.BRIDGES_STOP, move)["ok"] is False  # no copies: no move
    (tmp_path / mp.STATE_DIR / move["move"]).mkdir(parents=True)
    check = MovePrimary.node_step(mp.CHECK, {})
    assert check["bridgesRunning"] == ["chat", "matrix"] == check["bridgesSetUp"]
    assert MovePrimary.node_step(mp.BRIDGES_STOP, move) == {
        "ok": True,
        "bridges": ["chat", "matrix"],
    }
    assert units.active == set()
    assert ("disable", "--now", chat) in units.calls  # off at the next boot too
    assert MovePrimary.node_step(mp.BRIDGES_START, move)["ok"] is True
    assert units.active == {chat, matrix}


def test_a_bridge_not_set_up_is_not_started_and_a_failure_puts_the_others_back(
    tmp_path, monkeypatch, two_bridges
):
    monkeypatch.setenv("HOME", str(tmp_path))
    MovePrimary.wire_here()
    chat, matrix = two_bridges
    units = Units(monkeypatch, set(), broken=matrix)
    set_up_bridges("chat")
    assert MovePrimary.node_step(mp.BRIDGES_START, {"bridges": ["matrix"]})["ok"] is False
    assert units.active == set()
    set_up_bridges("matrix")
    answer = MovePrimary.node_step(mp.BRIDGES_START, {"bridges": ["chat", "matrix"]})
    assert answer["ok"] is False and units.active == set()
    assert ("disable", "--now", chat) in units.calls
    signal = MovePrimary.node_step(mp.BRIDGES_STOP, {"bridges": ["signal"]})
    assert signal == {"ok": False, "summary": mp.TEXT["bad_input"]}


def test_a_running_bridge_the_new_primary_has_not_set_up_stops_the_move_at_check():
    move = {"own": OLD, "target": NEW}
    MovePrimary.check_bridges(move, {OLD: {"bridgesRunning": []}, NEW: {}})
    MovePrimary.check_bridges(
        move, {OLD: {"bridgesRunning": ["chat"]}, NEW: {"bridgesSetUp": ["chat", "matrix"]}}
    )
    with pytest.raises(MovePrimary.StepError) as refused:
        MovePrimary.check_bridges(
            move, {OLD: {"bridgesRunning": ["chat", "matrix"]}, NEW: {"bridgesSetUp": ["chat"]}}
        )
    assert refused.value.node == NEW and "matrix" in refused.value.reason


@pytest.mark.parametrize("node,busy", [(MEMBER, False), (MEMBER, True), (NEW, True)])
def test_move_checks_an_open_primary_retirement(group, monkeypatch, tmp_path, node, busy):
    from dreamference.advisor.link_authorization import STATE_REL
    from dreamference.advisor.link_binding import PEERS_NAME
    from dreamference.advisor.process_engine import ProcessAdvisorEngine
    from dreamference.advisor.state import AdvisorState
    from dreamference.advisor.windows_service_manager import WindowsServiceManager
    from dreamference.node.node_pairing import NodePairing
    from dreamference.node.node_serve import NodeServe

    # Reproduce Windows service selection without consulting the real service manager.
    if os.name != "nt":
        monkeypatch.setenv("SYSTEMROOT", str(tmp_path))
    monkeypatch.setattr(WindowsServiceManager, "exists", lambda _service: False)
    # The simulated Advisor stage below uses the process backend.
    monkeypatch.setattr(WindowsServiceManager, "here", lambda: False)

    # The member followed NEW before OLD. The move now asks it to follow NEW again.
    former = NEW if node == MEMBER else OTHER
    key = "ssh-ed25519 AAAA"
    tag = NodeServe.key_tag(key)
    with at(group.homes[node]):
        path = NodeServe.authorized_keys()
        path.parent.mkdir(parents=True, exist_ok=True)
        line = NodePairing.authorized_line(key, f"node serve-job --key {tag}", primary=former)
        path.write_text(line + "\n")
        root = Path.home() / STATE_REL
        AdvisorState(installed=True, half=0, peer=former).write(root)
        peer = root / PEERS_NAME
        peer.write_text(key)
        NodeSettings.set_pinned_primary(
            OLD, retiring={"primary": former, "certified": True, "tags": [tag], "files": {}}
        )

    if busy:

        def running(_engine):
            raise OSError("stage still busy")

        monkeypatch.setattr(ProcessAdvisorEngine, "unload", running)
    else:
        follow = MovePrimary.node_follow

        def observe(inputs):
            if Path.home() == group.homes[node]:
                assert not peer.exists() and AdvisorState.read(root).half is None
                assert tag not in NodeServe.paired_keys()
                assert NodeSettings.retirement() is None
            return follow(inputs)

        monkeypatch.setattr(MovePrimary, "node_follow", staticmethod(observe))

    answer = group.move()
    if busy:
        assert not answer["ok"]
        assert all(word in answer["summary"] for word in (node, former, tag, f"node primary {OLD}"))
        assert all(action == mp.CHECK for _, _, action in group.calls)
        assert peer.exists() and tag in path.read_text()
    else:
        assert answer["ok"], answer
        with at(group.homes[node]):
            assert NodeSettings.pinned_primary() == NEW
