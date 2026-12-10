"""AX1 (AUTOMATIONS AU-1): placement of a node run through the primary, against stand-in nodes.

Three gates run in this process (a primary and two secondaries). Their node calls are replaced by
a function that delivers a call straight to the other gate's handler, so nothing leaves the
process: no network, no certificate, no account, no model.
"""

import asyncio
import json

import pytest

from dreamference.vllm_server import model_gate_placement as mgp

PRIMARY, ONE, TWO = "P", "S1", "S2"
KEYS = {ONE: bytes(range(32)), TWO: bytes(range(1, 33))}
REPO = "git@example.invalid:team/app.git"
OTHER = "git@example.invalid:team/other.git"


def target(node_id):
    return {"node_id": node_id, "host": "127.0.0.1", "port": 9000, "ca_file": "/x/ca.pem"}


class Cluster:
    """Three gates whose calls to each other go through `deliver`."""

    def __init__(self, tmp_path, repos, down=()):
        self.now = 1000.0
        self.down = set(down)
        self.refuse = set()
        self.delivered = []
        self.deliver_ok = True
        self.received = {}
        peers = [{**target(n), "key": KEYS[n].hex(), "repos": repos.get(n)} for n in (ONE, TWO)]
        primary_doc = {
            "node_id": PRIMARY,
            "role": "primary",
            "peers": peers,
            "repos": repos.get(PRIMARY),
        }
        self.gates, self.configs = {}, {}
        for node_id, doc in {
            PRIMARY: primary_doc,
            ONE: {
                "node_id": ONE,
                "role": "secondary",
                "key": KEYS[ONE].hex(),
                "primary": target(PRIMARY),
            },
            TWO: {
                "node_id": TWO,
                "role": "secondary",
                "key": KEYS[TWO].hex(),
                "primary": target(PRIMARY),
            },
        }.items():
            state = tmp_path / node_id
            state.mkdir()
            gate = mgp.GatePlacement(str(state), clock=lambda: self.now)
            gate.call = self.make_call(node_id)
            self.gates[node_id] = gate
            self.configs[node_id] = gate.parse(doc)
            assert self.configs[node_id] is not None

    def make_call(self, caller):
        async def call(tgt, method, path, body, signer, bearer):
            node = tgt.node_id
            if node in self.down:
                raise OSError("down")
            if path == mgp.STATUS_PATH:
                return 200, {"sessions": 0, "capacity": 12}
            doc = json.loads(body)
            if path == mgp.RUN_PATH:
                if node in self.refuse:
                    return 503, None
                got = mgp.AutomationPlacement(self.gates[node]).accept(self.configs[node], doc)
                if got is None:
                    return 401, None
                self.received.setdefault(node, []).append(got)
                return 200, {"ok": True}
            if path == mgp.AUTOMATION_PLACE_PATH:
                request = mgp.AutomationPlacement.read_request(doc)
                if request is None:
                    return 400, None
                gate = self.gates[PRIMARY]
                placement = mgp.AutomationPlacement(gate, self.deliver)
                return await placement.place(self.configs[PRIMARY], "acct-a", request, caller)
            raise AssertionError(path)

        return call

    def ask(self, owner, **more):
        request = {
            "automation": "daily",
            "run": "run-1",
            "repos": [REPO],
            "payload": {"file": {"id": "daily"}, "cwds": more.get("repos", [REPO])},
            **more,
        }
        placement = mgp.AutomationPlacement(self.gates[owner])
        return asyncio.run(placement.ask_primary(self.configs[owner], request))

    async def deliver(self, payload):
        self.delivered.append(payload)
        return self.deliver_ok


def test_the_run_goes_to_the_node_that_holds_the_repository(tmp_path):
    cluster = Cluster(tmp_path, {PRIMARY: [OTHER], ONE: [OTHER], TWO: [REPO]})
    status, answer = cluster.ask(ONE)
    assert (status, answer["node"], answer["local"]) == (200, TWO, False)
    [run] = cluster.received[TWO]
    assert run["automation"] == "daily"
    assert run["run"] == "run-1"
    assert run["payload"] == {"file": {"id": "daily"}, "cwds": [REPO]}


def test_a_node_that_lists_no_repositories_never_gets_a_run_that_names_one(tmp_path):
    cluster = Cluster(tmp_path, {PRIMARY: None, ONE: None, TWO: None})
    status, answer = cluster.ask(ONE)
    assert status == 503
    assert answer["code"] == "no_node"
    assert cluster.received == {}


def test_a_node_that_is_down_is_not_chosen(tmp_path):
    cluster = Cluster(tmp_path, {PRIMARY: [OTHER], ONE: [REPO], TWO: [REPO]}, down=(TWO,))
    status, answer = cluster.ask(TWO)
    assert status == 200
    assert answer["node"] == ONE
    assert ONE in cluster.received


def test_the_asking_node_runs_it_itself_when_it_is_chosen(tmp_path):
    cluster = Cluster(tmp_path, {PRIMARY: [OTHER], ONE: [REPO], TWO: [OTHER]})
    status, answer = cluster.ask(ONE)
    assert (status, answer) == (200, {"node": ONE, "local": True})
    assert cluster.received == {}


def test_the_primary_takes_a_run_it_holds_the_repository_for(tmp_path):
    cluster = Cluster(tmp_path, {PRIMARY: [REPO], ONE: [OTHER], TWO: [OTHER]})
    status, answer = cluster.ask(ONE)
    assert (status, answer) == (200, {"node": PRIMARY, "local": False})
    assert cluster.delivered == [{"file": {"id": "daily"}, "cwds": [REPO]}]


def test_a_primary_that_cannot_take_the_run_is_a_refusal(tmp_path):
    cluster = Cluster(tmp_path, {PRIMARY: [REPO], ONE: [OTHER], TWO: [OTHER]})
    cluster.deliver_ok = False
    assert cluster.ask(ONE)[0] == 502
    (tmp_path / "x").mkdir()
    nobody = Cluster(tmp_path / "x", {PRIMARY: [REPO], ONE: [OTHER], TWO: [OTHER]})
    placement = mgp.AutomationPlacement(nobody.gates[PRIMARY])
    request = mgp.AutomationPlacement.read_request(
        {"automation": "a", "run": "r", "repos": [REPO], "payload": {"cwds": [REPO]}}
    )
    status, _ = asyncio.run(placement.place(nobody.configs[PRIMARY], "acct-a", request, ONE))
    assert status == 502


def test_a_node_that_refuses_the_run_is_a_refusal_with_no_second_try(tmp_path):
    cluster = Cluster(tmp_path, {PRIMARY: [OTHER], ONE: [OTHER], TWO: [REPO]})
    cluster.refuse.add(TWO)
    status, answer = cluster.ask(ONE)
    assert status == 502
    assert answer["code"] == "refused"


def test_an_unreachable_primary_is_not_answered_locally(tmp_path):
    cluster = Cluster(tmp_path, {PRIMARY: [REPO], ONE: [REPO], TWO: [REPO]}, down=(PRIMARY,))
    assert cluster.ask(ONE) == (0, None)


def test_malformed_requests_are_refused(tmp_path):
    read = mgp.AutomationPlacement.read_request
    assert read({"automation": "a/b", "run": "r"}) is None
    assert read({"automation": "a", "run": ""}) is None
    assert read({"automation": "a", "run": "r", "repos": "x"}) is None
    assert read({"automation": "a", "run": "r", "repos": ["x"] * 17}) is None
    assert read({"automation": "a", "run": "r", "repos": [3]}) is None
    assert read([]) is None
    assert read({"automation": "a", "run": "r"})["repos"] == []


def accept(cluster, node, **changes):
    placement = mgp.AutomationPlacement(cluster.gates[node])
    key = KEYS[node]
    ticket, _ = mgp.Ticket.mint(
        key, {"aud": node, "sub": "acct-a", "aut": "daily", "run": "run-1"}, cluster.now
    )
    document = {
        "ticket": ticket,
        "automation": "daily",
        "run": "run-1",
        "payload": {"x": 1},
        **changes,
    }
    return placement.accept(cluster.configs[node], document)


def test_a_ticket_works_once_and_only_for_its_run(tmp_path):
    cluster = Cluster(tmp_path, {})
    placement = mgp.AutomationPlacement(cluster.gates[ONE])
    ticket, _ = mgp.Ticket.mint(
        KEYS[ONE],
        {
            "aud": ONE,
            "sub": "acct-a",
            "aut": "daily",
            "run": "run-1",
            "own": PRIMARY,
            "ph": mgp.AutomationPlacement.payload_hash({}),
        },
        cluster.now,
    )
    document = {"ticket": ticket, "automation": "daily", "run": "run-1", "payload": {}}
    assert placement.accept(cluster.configs[ONE], {**document, "run": "run-2"}) is None
    assert placement.accept(cluster.configs[ONE], {**document, "automation": "other"}) is None
    assert placement.accept(cluster.configs[ONE], document) is not None
    assert placement.accept(cluster.configs[ONE], document) is None


@pytest.mark.parametrize(
    "mutate",
    [
        {"ticket": "nonsense"},
        {"ticket": None},
        {"payload": None},
        {"payload": "text"},
    ],
)
def test_a_bad_document_is_refused(tmp_path, mutate):
    cluster = Cluster(tmp_path, {})
    assert accept(cluster, ONE, **mutate) is None


def test_an_expired_ticket_and_a_ticket_for_another_node_are_refused(tmp_path):
    cluster = Cluster(tmp_path, {})
    old, _ = mgp.Ticket.mint(
        KEYS[ONE], {"aud": ONE, "sub": "acct-a", "aut": "daily", "run": "run-1"}, cluster.now - 100
    )
    assert accept(cluster, ONE, ticket=old) is None
    other, _ = mgp.Ticket.mint(
        KEYS[TWO], {"aud": TWO, "sub": "acct-a", "aut": "daily", "run": "run-1"}, cluster.now
    )
    assert accept(cluster, ONE, ticket=other) is None
    forged, _ = mgp.Ticket.mint(
        KEYS[TWO], {"aud": ONE, "sub": "acct-a", "aut": "daily", "run": "run-1"}, cluster.now
    )
    assert accept(cluster, ONE, ticket=forged) is None


def test_the_primary_takes_no_ticketed_run_and_a_missing_config_refuses(tmp_path):
    cluster = Cluster(tmp_path, {})
    placement = mgp.AutomationPlacement(cluster.gates[PRIMARY])
    assert placement.accept(cluster.configs[PRIMARY], {"ticket": "x", "payload": {}}) is None
    assert placement.accept(None, {}) is None
    assert asyncio.run(placement.place(cluster.configs[ONE], "acct-a", {}, None))[0] == 400


# -- red-team regressions (F8, F9, F10) ----------------------------------------------------

AP = mgp.AutomationPlacement


def placed(tmp_path, repos, accounts=None):
    cluster = Cluster(tmp_path, repos)
    for config in cluster.configs.values():
        config.allow_placed_runs = True
    if accounts is not None:
        for node, names in accounts.items():
            cluster.configs[PRIMARY].peers[node].accounts = names
    return cluster


def primary_place(cluster, asker, caller, document):
    placement = AP(cluster.gates[PRIMARY], cluster.deliver)
    return asyncio.run(placement.answer_place(cluster.configs[PRIMARY], caller, asker, document))


def doc(**more):
    base = {
        "automation": "daily",
        "run": "run-1",
        "repos": [REPO],
        "payload": {"from": ONE, "run_id": "run-1", "cwds": [REPO]},
    }
    return {**base, **more}


def test_a_place_request_whose_repos_differ_from_its_payload_folders_is_refused(tmp_path):
    # The asker's `repos` is its own claim (the scheduler sets it to the automation's folders,
    # payload["cwds"]). A request that claims no repository while its payload names one
    # must not land on a node without it.
    cluster = placed(tmp_path, {PRIMARY: [OTHER], ONE: [OTHER], TWO: [REPO]}, {ONE: ["acct-a"]})
    status, answer = primary_place(cluster, None, ONE, doc(repos=[], account="acct-a"))
    assert (status, answer.get("node")) != (200, PRIMARY), (
        f"placed on a node without the repo: {status} {answer}"
    )
    assert cluster.delivered == [], cluster.delivered


def test_a_ticket_replayed_after_a_node_restart_is_refused(tmp_path):
    cluster = placed(tmp_path, {})
    payload = {"x": 1}
    ticket, _ = mgp.Ticket.mint(
        KEYS[ONE],
        {
            "aud": ONE,
            "sub": "acct-a",
            "aut": "daily",
            "run": "run-1",
            "own": PRIMARY,
            "ph": AP.payload_hash(payload),
        },
        cluster.now,
    )
    document = {"ticket": ticket, "automation": "daily", "run": "run-1", "payload": payload}
    assert AP(cluster.gates[ONE]).accept(cluster.configs[ONE], document) is not None
    # The node restarts: a new gate over the same state directory (the used-nonce table is memory only).
    reborn = mgp.GatePlacement(str(tmp_path / ONE), clock=lambda: cluster.now)
    assert AP(reborn).accept(cluster.configs[ONE], document) is None, (
        "a restart re-opens a spent ticket within its 30 s life"
    )


def test_the_same_run_placed_twice_is_not_run_twice(tmp_path):
    cluster = placed(tmp_path, {PRIMARY: [OTHER], ONE: [OTHER], TWO: [REPO]}, {ONE: ["acct-a"]})
    first = primary_place(cluster, None, ONE, doc(account="acct-a"))
    second = primary_place(cluster, None, ONE, doc(account="acct-a"))
    assert first[0] == 200
    assert len(cluster.received.get(TWO, [])) == 1, (
        f"a replayed place request ran the run {len(cluster.received.get(TWO, []))} times"
    )
    assert second[0] != 200 or cluster.received[TWO] == cluster.received[TWO][:1]


def test_an_unhashable_or_mistyped_payload_folder_is_a_refusal_not_an_error(tmp_path):
    cluster = placed(tmp_path, {PRIMARY: [OTHER], ONE: [OTHER], TWO: [REPO]}, {ONE: ["acct-a"]})
    for bad in ([{}], [[REPO]], [5], "x", {"a": 1}):
        status, _ = primary_place(
            cluster,
            None,
            ONE,
            doc(account="acct-a", payload={"from": ONE, "run_id": "run-1", "cwds": bad}),
        )
        assert status == 400, (bad, status)
    assert cluster.delivered == [] and cluster.received == {}


def test_a_replayed_answer_is_not_given_to_another_node(tmp_path):
    # The answer cached for one asking node must never be returned to a different one.
    cluster = placed(
        tmp_path, {PRIMARY: [OTHER], ONE: [REPO], TWO: [REPO]}, {ONE: ["acct-a"], TWO: ["acct-a"]}
    )
    first = primary_place(cluster, None, ONE, doc(account="acct-a"))
    assert first[1].get("node") == ONE and first[1].get("local") is True
    other = primary_place(
        cluster,
        None,
        TWO,
        doc(account="acct-a", payload={"from": TWO, "run_id": "run-1", "cwds": [REPO]}),
    )
    assert other[1].get("node") != ONE or other[1].get("local") is not True, other


# -- cross-family review of the replay table and the spent-ticket ledger ----------------------


def slow_cluster(tmp_path):
    cluster = placed(tmp_path, {PRIMARY: [OTHER], ONE: [OTHER], TWO: [REPO]}, {ONE: ["acct-a"]})

    async def deliver(payload):
        cluster.delivered.append(payload)
        await asyncio.sleep(0.05)
        return True

    cluster.deliver = deliver
    return cluster


def test_concurrent_duplicate_place_requests_dispatch_once_and_share_the_answer(tmp_path):
    cluster = slow_cluster(tmp_path)
    placement = AP(cluster.gates[PRIMARY], cluster.deliver)

    async def both():
        def ask():
            return placement.answer_place(
                cluster.configs[PRIMARY], ONE, None, doc(account="acct-a")
            )

        return await asyncio.gather(ask(), ask(), ask())

    answers = asyncio.run(both())
    assert len(cluster.received.get(TWO, [])) == 1, cluster.received
    assert all(a == answers[0] for a in answers) and answers[0][0] == 200
    assert cluster.gates[PRIMARY].inflight == {}


def test_a_full_replay_table_refuses_instead_of_dispatching_uncached(tmp_path, monkeypatch):
    cluster = placed(tmp_path, {PRIMARY: [OTHER], ONE: [OTHER], TWO: [REPO]}, {ONE: ["acct-a"]})
    monkeypatch.setattr(mgp, "TABLE_LIMIT", 1)
    assert primary_place(cluster, None, ONE, doc(account="acct-a"))[0] == 200
    second = primary_place(
        cluster,
        None,
        ONE,
        doc(
            account="acct-a", run="run-2", payload={"from": ONE, "run_id": "run-2", "cwds": [REPO]}
        ),
    )
    assert second[0] == 503 and len(cluster.received.get(TWO, [])) == 1, second


@pytest.mark.parametrize("cancel", [False, True], ids=["error", "cancelled"])
def test_failed_shared_delivery_wakes_waiter_and_releases_run_for_retry(tmp_path, cancel):
    cluster = placed(tmp_path, {PRIMARY: [REPO]}, {ONE: ["acct-a"]})
    gate = cluster.gates[PRIMARY]

    async def exercise():
        entered = asyncio.Event()
        release = asyncio.Event()
        waiting = asyncio.Event()
        attempts = []

        async def deliver(payload):
            attempts.append(payload)
            if len(attempts) == 1:
                entered.set()
                await release.wait()
                raise OSError("delivery failed")
            return await cluster.deliver(payload)

        placement = AP(gate, deliver)
        document = doc(account="acct-a")

        async def ask(duplicate=False):
            if duplicate:
                waiting.set()
            return await placement.answer_place(cluster.configs[PRIMARY], ONE, None, document)

        first = asyncio.create_task(ask())
        await asyncio.wait_for(entered.wait(), 2)
        waiter = asyncio.create_task(ask(duplicate=True))
        await waiting.wait()
        assert not waiter.done() and len(attempts) == 1
        if cancel:
            first.cancel()
            with pytest.raises(asyncio.CancelledError):
                await first
        else:
            release.set()
            with pytest.raises(OSError, match="delivery failed"):
                await first
        with pytest.raises(OSError, match="cancelled" if cancel else "delivery failed"):
            await asyncio.wait_for(waiter, 2)
        assert gate.inflight == {} and gate.answered == {}
        assert cluster.delivered == []
        answer = await ask()
        assert answer == (200, {"node": PRIMARY, "local": False})
        assert await ask() == answer
        assert len(attempts) == 2 and cluster.delivered == [document["payload"]]

    asyncio.run(exercise())
