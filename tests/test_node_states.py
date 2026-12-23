"""Health checks and node states (FRONTDOOR §2.6, R43, R46, OP31, OP41).

The clock is the event loop's own, and it is not the real one: it jumps to the next timer, so the
real schedule runs, limits included, and takes no time. The node is a stand-in, except in the last
tests, where the real gate process of a paired node answers the real `ReportReader`.
"""

import asyncio
import contextlib
import selectors
import shutil

import pytest

from dreamference.node.cluster_authority import ClusterAuthority
from dreamference.node.cluster_tls import ClusterTls, ClusterTlsError
from dreamference.node.group_endpoint import node_failed_error
from dreamference.node.group_endpoint.node_report import NodeReport
from dreamference.node.group_endpoint.node_report_error import (
    NOT_A_REPORT,
    REFUSED,
    TURNED_AWAY,
    UNREACHABLE,
    NodeReportError,
)
from dreamference.node.group_endpoint.node_state import (
    CERTIFICATE,
    DOWN,
    DRAINING,
    HELD_OUT,
    READY,
    TESTING,
    UNPAIRED,
)
from dreamference.node.group_endpoint.node_states import NodeStates
from dreamference.node.group_endpoint.placement import Placement
from dreamference.node.group_endpoint.placement_step import PlacementStep
from dreamference.node.node_certificate import NodeCertificate
from dreamference.node.node_certificate_receiver import NodeCertificateReceiver
from dreamference.vllm_server.model_gate_placement import GatePlacement
from dreamference.vllm_server.model_gate_settings import GateSettings
from tests.test_cluster_certificates import (  # noqa: F401 - fixtures
    NODE,
    _short,
    authority,
    nodes,
    primary,
    pytestmark,
)
from tests.test_node_report import rig, unpaired  # noqa: F401 - fixtures

FINE = [{"role": "primary", "state": "ok", "days_left": 9}]
HELD = {"kind": "bench", "until": None}


class Jumps(selectors.DefaultSelector):
    """Does not wait: it moves the clock to the next timer."""

    now = 0.0

    def select(self, timeout=None):
        assert timeout is not None, "nothing would ever happen again"
        self.now += timeout
        return super().select(0)


def _report(state="ok", hold=None, cap=8, longest=1000):
    empty = frozenset()
    return NodeReport(state, hold, "n", "1", "m", 0, 0, cap, longest, None, empty, "")


class StandIn:
    """A node, which gives its `answer`: a report, an error, or None for silence."""

    def __init__(self):
        self.answer, self.took, self.asked, self.asking = _report(), 0.0, [], 0
        self.forgotten = []

    async def read(self, node_id, host, port):
        assert not self.asking, "one question to a node at a time"
        self.asking += 1
        try:
            self.asked.append((asyncio.get_running_loop().time(), node_id, host, port))
            answer = self.answer
            await asyncio.sleep(self.took if answer is not None else 999)
            if isinstance(answer, Exception):
                raise answer
            return answer, PlacementStep()
        finally:
            self.asking -= 1

    def forget(self, node_id):
        self.forgotten.append(node_id)


class Cluster:
    """A primary with one stand-in node `a` and a node `b` that is always there."""

    def __init__(self, gate_dir):
        self.loop = asyncio.get_running_loop()
        self.node, self.sent = StandIn(), []
        self.policy = Placement("p", clock=self.loop.time)
        self.policy.node_ready("b", seats=8, max_length=1000)
        self.settings = GateSettings(gate_dir)
        self.certificates = FINE
        read = GatePlacement(str(gate_dir)).node_settings
        self.states = NodeStates(
            self.policy,
            self.node,
            read,
            lambda step: self.sent.extend(step.sent),
            certificates=lambda: self.certificates,
            clock=self.loop.time,
        )

    def turn(self, session=None):
        """A new request: its id and the node it is sent to."""
        self.states.follow_settings()
        request_id, step = self.policy.arrive(f"user {session}", session, 1)
        return request_id, step.sent[0].node_id

    def serves(self):
        """Whether `a` gets new requests: it is the less loaded one, or gets none at all."""
        taken = [self.turn() for _ in range(2)]
        for request_id, _ in taken:
            self.policy.end(request_id)
        return "a" in {node for _, node in taken}

    async def until(self, word, limit=60.0):
        """How long it takes until `a` is in a state."""
        start = self.loop.time()
        while self.states.word("a") != word:
            assert self.loop.time() - start < limit, self.states.word("a")
            await asyncio.sleep(0.01)
        return self.loop.time() - start

    async def next_check(self):
        count = len(self.node.asked)
        while len(self.node.asked) == count:
            await asyncio.sleep(0.01)
        await asyncio.sleep(0.01)


@pytest.fixture
def play(tmp_path):
    """Runs a scene on a clock that jumps, with node `a` Ready."""

    def run(scene, tested=True):
        async def whole():
            cluster = Cluster(tmp_path / "gate")
            cluster.states.add("a", "10.0.0.1", 18200, tested=tested)
            await cluster.until(READY if tested else TESTING)
            try:
                await scene(cluster)
            finally:
                cluster.states.close()

        selector = Jumps()
        loop = asyncio.SelectorEventLoop(selector)
        loop.time = lambda: selector.now
        with contextlib.closing(loop):
            loop.run_until_complete(whole())

    return run


def test_a_silent_node_is_down_within_10_s_and_what_runs_there_fails(play):
    async def scene(cluster):
        assert cluster.serves()
        lost = cluster.states.node("a").lost
        await cluster.next_check()  # the worst moment: right after a good check
        cluster.node.answer = None
        took = await cluster.until(DOWN)
        assert 5 < took <= 8.1  # the second check and its whole limit; one miss is not enough
        assert lost.is_set() and not cluster.serves()
        assert cluster.states.node("a").state.reason == UNREACHABLE

    play(scene)


def test_a_slow_check_does_not_delay_the_next_one(play):
    async def scene(cluster):
        cluster.node.took = 1.9
        await cluster.next_check()
        await cluster.next_check()
        await cluster.next_check()
        times = [asked[0] for asked in cluster.node.asked[-2:]]
        assert times[1] - times[0] == pytest.approx(3, abs=0.02)
        assert cluster.node.asked[-1][1:] == ("a", "10.0.0.1", 18200)

    play(scene)


def test_one_miss_changes_nothing(play):
    async def scene(cluster):
        for _ in range(3):  # misses that are not in a row
            cluster.node.answer = NodeReportError(UNREACHABLE)
            await cluster.next_check()
            assert cluster.states.word("a") == READY and cluster.serves()
            cluster.node.answer = _report()
            await cluster.next_check()

    play(scene)


@pytest.mark.parametrize(
    "kind", [node_failed_error.UNREACHABLE, node_failed_error.LOST, node_failed_error.STALLED]
)
def test_a_failed_request_takes_the_node_out_at_once_and_starts_a_check(play, kind):
    async def scene(cluster):
        await cluster.next_check()
        cluster.node.answer = NodeReportError(UNREACHABLE)
        lost, asked = cluster.states.node("a").lost, len(cluster.node.asked)
        cluster.states.request_failed("a", kind)
        assert cluster.states.word("a") == DOWN and not cluster.serves()
        # The answers of others end once a check agrees, not for one failed request.
        assert not lost.is_set()
        await asyncio.sleep(0.01)
        assert len(cluster.node.asked) == asked + 1 and lost.is_set()

    play(scene)


def test_a_failed_request_on_a_living_node_spares_the_other_answers(play):
    async def scene(cluster):
        lost = cluster.states.node("a").lost
        cluster.states.request_failed("a", node_failed_error.LOST)
        cluster.states.request_failed("a", node_failed_error.LOST)  # sent before the first failed
        took = await cluster.until(READY)
        assert 5.9 < took < 6.1 and not lost.is_set()  # checks at 0, 3 and 6 s

    play(scene)


def test_failures_that_come_in_one_after_the_other_do_not_hurry_the_three_checks(play):
    async def scene(cluster):
        cluster.states.request_failed("a", node_failed_error.LOST)
        start = cluster.loop.time()
        for kind in (node_failed_error.LOST, node_failed_error.NODE_ERROR) * 3:
            await asyncio.sleep(0.1)
            cluster.states.request_failed("a", kind)
        await cluster.until(READY)
        assert 5.9 < cluster.loop.time() - start < 6.1

    play(scene)


def test_a_node_that_closes_once_without_a_word_keeps_its_requests(play):
    async def scene(cluster):
        await cluster.next_check()
        cluster.node.answer = NodeReportError(TURNED_AWAY)
        await cluster.next_check()
        assert cluster.states.word("a") == READY and cluster.serves()
        await cluster.next_check()
        assert cluster.states.word("a") == CERTIFICATE and not cluster.serves()

    play(scene)


@pytest.mark.parametrize("before", [UNREACHABLE, "starting"])
def test_a_node_that_closes_while_it_stops_is_down_and_not_refused(play, before):
    async def scene(cluster):
        await cluster.next_check()
        cluster.node.answer = _report(before) if before == "starting" else NodeReportError(before)
        await cluster.next_check()
        cluster.node.answer = NodeReportError(TURNED_AWAY)
        await cluster.next_check()
        assert cluster.states.word("a") == DOWN

    play(scene)


def test_one_save_that_swaps_the_drained_node_never_empties_the_pool(play):
    async def scene(cluster):
        saved = {"a": {"drain": False}, "c": {"drain": True}}
        cluster.states._settings = lambda: {"nodes": saved}
        cluster.states.add("c", "10.0.0.3", 18200, tested=True)
        while cluster.states.word("c") != DRAINING:
            await asyncio.sleep(0.01)
        pools = []
        cluster.states._on_step = lambda _step: pools.append(set(cluster.policy._pool) - {"b"})
        saved["a"]["drain"], saved["c"]["drain"] = True, False
        cluster.states.follow_settings()
        assert pools == [{"a", "c"}, {"c"}]

    play(scene)


def test_a_caller_that_fails_does_not_end_the_checks(play):
    async def scene(cluster):
        def fail(_step):
            raise RuntimeError("the caller")

        works, cluster.states._on_step = cluster.states._on_step, fail
        cluster.settings.set_drain("a", True)
        await asyncio.sleep(10)
        cluster.states._on_step = works
        cluster.settings.set_drain("a", False)
        cluster.node.answer = NodeReportError(UNREACHABLE)
        await cluster.until(DOWN, 9.1)

    play(scene)


def test_an_error_status_only_starts_a_check(play):
    async def scene(cluster):
        await cluster.next_check()
        asked = len(cluster.node.asked)
        cluster.states.request_failed("a", node_failed_error.NODE_ERROR)
        await asyncio.sleep(0.01)
        assert len(cluster.node.asked) == asked + 1
        assert cluster.states.word("a") == READY and cluster.serves()

    play(scene)


def test_two_error_statuses_in_a_row_take_a_node_with_good_checks_out(play):
    async def scene(cluster):
        error = node_failed_error.NODE_ERROR
        lost = cluster.states.node("a").lost
        cluster.states.request_failed("a", error)
        await asyncio.sleep(10)  # the good checks in between do not see the fault
        assert cluster.states.word("a") == READY and cluster.serves()
        cluster.states.request_failed("a", error)
        assert cluster.states.word("a") == DOWN and not cluster.serves()
        assert cluster.states.node("a").state.reason == error
        start = cluster.loop.time()
        for _ in range(4):  # sent before it was out
            await asyncio.sleep(0.1)
            cluster.states.request_failed("a", error)
        await cluster.until(READY)
        assert 5.9 < cluster.loop.time() - start < 6.1  # three good checks
        assert not lost.is_set() and not cluster.states.node("a").hung.is_set()
        cluster.states.request_failed("a", error)  # the count began anew
        assert cluster.states.word("a") == READY

    play(scene)


def test_a_good_answer_between_two_error_statuses_keeps_the_node(play):
    async def scene(cluster):
        for _ in range(3):
            cluster.states.request_failed("a", node_failed_error.NODE_ERROR)
            cluster.states.request_answered("a")
            assert cluster.states.word("a") == READY and cluster.serves()
        cluster.states.request_answered("gone")
        for _ in range(2):
            cluster.states.request_failed("a", node_failed_error.NODE_ERROR)
        cluster.states.request_answered("a")  # sent before; only checks bring it back
        assert cluster.states.word("a") == DOWN

    play(scene)


def test_a_failure_during_a_check_waits_for_that_check(play):
    async def scene(cluster):
        cluster.node.took = 1.0
        await cluster.next_check()
        assert cluster.node.asking
        asked = len(cluster.node.asked)
        cluster.states.request_failed("a", node_failed_error.LOST)
        await asyncio.sleep(1.1)  # the stand-in refuses two questions at a time
        assert len(cluster.node.asked) == asked + 1

    play(scene)


def test_a_node_is_ready_again_only_after_three_good_checks_in_a_row(play):
    async def scene(cluster):
        cluster.node.answer = NodeReportError(UNREACHABLE)
        await cluster.until(DOWN)
        lost = cluster.states.node("a").lost
        for good in (True, True, False, True, True):
            cluster.node.answer = _report() if good else NodeReportError(UNREACHABLE)
            await cluster.next_check()
            assert cluster.states.word("a") == DOWN and not cluster.serves()
        await cluster.next_check()
        assert cluster.states.word("a") == READY and cluster.serves()
        # The next requests there are not dropped for the old death.
        assert lost.is_set() and not cluster.states.node("a").lost.is_set()

    play(scene)


def test_a_draining_node_gets_no_new_request_and_finishes_its_running_ones(play):
    async def scene(cluster):
        running, home = cluster.turn("s")
        assert home == "a"
        lost = cluster.states.node("a").lost
        cluster.settings.set_drain("a", True)
        # The very next request, also of the session that has its history there.
        assert cluster.turn("s")[1] == "b" and not cluster.serves()
        assert cluster.states.word("a") == DRAINING
        await asyncio.sleep(60)
        assert not lost.is_set()
        cluster.policy.retry(running)  # it still runs there: else this is a KeyError
        cluster.settings.set_drain("a", False)
        cluster.states.follow_settings()
        assert cluster.states.word("a") == READY and cluster.serves()

    play(scene)


def test_a_drain_that_ends_on_a_dead_node_does_not_make_it_ready(play):
    async def scene(cluster):
        cluster.settings.set_drain("a", True)
        cluster.node.answer = NodeReportError(UNREACHABLE)
        await cluster.until(DOWN)
        cluster.settings.set_drain("a", False)
        cluster.states.follow_settings()
        assert cluster.states.word("a") == DOWN and not cluster.serves()
        cluster.settings.set_drain("a", True)
        cluster.node.answer = _report()
        await cluster.until(DRAINING)
        await asyncio.sleep(30)
        assert not cluster.serves()

    play(scene)


def test_unreadable_settings_keep_the_last_drains_and_at_a_start_drain_all(play, tmp_path):
    async def scene(cluster):
        cluster.settings.set_drain("a", True)
        cluster.states.follow_settings()
        (tmp_path / "gate" / "node-settings.json").write_text("{")
        cluster.states.follow_settings()
        assert cluster.states.word("a") == DRAINING
        fresh = Cluster(tmp_path / "gate")
        fresh.states.add("a", "10.0.0.1", 18200, tested=True)
        await fresh.until(DRAINING)
        fresh.states.close()

    play(scene)


@pytest.mark.parametrize("state", ["ok", "unhealthy"])  # the job may have stopped the engine
def test_a_hold_is_a_drain(play, state):
    async def scene(cluster):
        lost = cluster.states.node("a").lost
        cluster.node.answer = _report(state, HELD)
        await cluster.until(DRAINING, 3.1)
        assert cluster.states.node("a").state.reason == "bench" and not cluster.serves()
        await asyncio.sleep(30)
        assert cluster.states.word("a") == DRAINING and not lost.is_set()
        cluster.node.answer = _report()
        took = await cluster.until(READY)
        assert took < (3.1 if state == "ok" else 9.1)

    play(scene)


def test_an_engine_that_is_still_away_after_a_hold_and_a_held_node_that_dies_are_down(play):
    async def scene(cluster):
        for after in (_report("unhealthy"), NodeReportError(UNREACHABLE)):
            cluster.node.answer = _report("unhealthy", HELD)
            await cluster.until(DRAINING)
            await asyncio.sleep(9)
            cluster.node.answer = after
            await cluster.until(DOWN, 6.1)

    play(scene)


@pytest.mark.parametrize(
    ("answer", "reason"),
    [
        (_report("loading"), "loading"),
        (_report("unhealthy"), "unhealthy"),
        (NodeReportError(NOT_A_REPORT), NOT_A_REPORT),
        (_report(cap="many"), NOT_A_REPORT),
        (_report(longest="long"), NOT_A_REPORT),
        (_report(hold="yes"), NOT_A_REPORT),
        (RuntimeError("a fault of the check itself"), UNREACHABLE),
    ],
)
def test_a_node_that_cannot_serve_is_down_and_says_why(play, answer, reason):
    async def scene(cluster):
        cluster.node.answer = answer
        await cluster.until(DOWN, 6.1)
        assert cluster.states.node("a").state.reason == reason and not cluster.serves()
        assert cluster.states.node("a").lost.is_set() == (reason == UNREACHABLE)
        cluster.node.answer = _report()
        await cluster.until(READY)

    play(scene)


def test_a_node_whose_engine_does_not_answer_ends_no_answer_that_moves(play):
    async def scene(cluster):
        node = cluster.states.node("a")
        lost = node.lost
        cluster.node.answer = _report("unhealthy")
        await cluster.until(DOWN)
        assert not cluster.serves()
        await asyncio.sleep(60)
        assert not lost.is_set()  # that would end every answer, also one whose tokens arrive
        assert node.hung.is_set()  # this ends only those that bring nothing (OP11)
        cluster.node.answer = _report()
        await cluster.next_check()
        assert not node.hung.is_set()
        cluster.node.answer = NodeReportError(UNREACHABLE)
        await asyncio.sleep(9)
        assert lost.is_set()  # a silent node ends all of them

    play(scene)


def test_a_node_hangs_after_30_s_and_not_after_a_number_of_checks(play):
    async def scene(cluster):
        node = cluster.states.node("a")
        cluster.node.answer = _report("unhealthy")
        await cluster.next_check()
        start, asked = cluster.loop.time(), len(cluster.node.asked)
        while not node.hung.is_set():
            node.wake.set()  # as a failed request does
            await asyncio.sleep(0.5)
            assert cluster.loop.time() - start < 40
        assert 29.9 < cluster.loop.time() - start < 31
        assert len(cluster.node.asked) - asked > 30 and not node.lost.is_set()

    play(scene)


@pytest.mark.parametrize(
    ("answer", "own", "reason"),
    [
        (NodeReportError(REFUSED), "ok", "refused"),
        (NodeReportError(REFUSED), "expired", "primary-expired"),
        # A node may close on an ended certificate without a word.
        (NodeReportError(UNREACHABLE), "expired", "primary-expired"),
        (ClusterTlsError("gone"), "missing", "primary-missing"),
    ],
)
def test_a_certificate_problem_is_never_shown_as_down(play, answer, own, reason):
    async def scene(cluster):
        lost = cluster.states.node("a").lost
        cluster.node.answer = answer
        cluster.certificates = [{**FINE[0], "state": own}]
        await cluster.until(CERTIFICATE, 3.1)
        assert cluster.states.node("a").state.reason == reason
        for _ in range(20):
            await asyncio.sleep(0.5)
            assert cluster.states.word("a") == CERTIFICATE and not cluster.serves()
        assert not lost.is_set()
        cluster.node.answer, cluster.certificates = _report(), FINE
        assert 5.9 < await cluster.until(READY) < 9.1

    play(scene)


def test_a_node_that_refuses_the_primarys_request_is_out_at_once(play):
    async def scene(cluster):
        cluster.states.request_failed("a", node_failed_error.REFUSED)
        assert cluster.states.word("a") == CERTIFICATE and not cluster.serves()

    play(scene)


def test_a_new_node_waits_for_its_self_test(play):
    async def scene(cluster):
        await asyncio.sleep(30)
        assert cluster.states.word("a") == TESTING and not cluster.serves()
        cluster.states.tested("a", "version 1, the primary has 2")
        assert cluster.states.word("a") == HELD_OUT and not cluster.serves()
        assert cluster.states.node("a").state.reason == "version 1, the primary has 2"
        cluster.states.tested("a")
        assert cluster.states.word("a") == READY and cluster.serves()

    play(scene, tested=False)


def test_a_removed_node_is_forgotten_and_what_runs_there_fails(play):
    async def scene(cluster):
        _, home = cluster.turn("s")
        assert home == "a"
        lost = cluster.states.node("a").lost
        cluster.states.remove("a")
        assert lost.is_set() and cluster.node.forgotten == ["a"]
        assert cluster.states.word("a") == UNPAIRED and cluster.turn("s")[1] == "b"
        asked = len(cluster.node.asked)
        cluster.states.request_failed("a", node_failed_error.LOST)
        cluster.states.tested("a")
        cluster.states.remove("a")
        await asyncio.sleep(30)
        assert len(cluster.node.asked) == asked and not cluster.serves()

    play(scene)


def test_a_new_address_and_unknown_sizes(play):
    async def scene(cluster):
        cluster.states.add("a", "10.0.0.2", 18201, tested=False)
        cluster.node.answer = _report(cap=None, longest=None)
        await cluster.next_check()
        assert cluster.node.asked[-1][2:] == ("10.0.0.2", 18201)
        assert cluster.states.word("a") == READY
        assert [cluster.turn()[1] for _ in range(4)].count("a") == 1

    play(scene)


def test_a_request_that_waits_goes_to_the_node_that_is_back(play):
    async def scene(cluster):
        cluster.node.answer = NodeReportError(UNREACHABLE)
        await cluster.until(DOWN)
        cluster.policy.node_out("b")
        request_id, step = cluster.policy.arrive("someone", None, 1)
        assert not step.sent
        cluster.node.answer = _report()
        await cluster.until(READY)
        assert [(sent.request_id, sent.node_id) for sent in cluster.sent] == [(request_id, "a")]

    play(scene)


def _live(node, scene, **given):
    """Runs a scene with the real reader and the real gate process of a paired node."""

    async def whole():
        states = NodeStates(
            node.policy,
            node.reader,
            lambda: {"nodes": {}},
            lambda _step: None,
            **given,
        )
        states.add(NODE, "127.0.0.1", node.link, tested=True)

        async def until(word):
            async with asyncio.timeout(40):
                while states.word(NODE) != word:
                    await asyncio.sleep(0.02)
            return states.node(NODE).state.reason

        try:
            await scene(until)
        finally:
            states.close()

    asyncio.run(whole())


def test_a_real_node_that_stops_is_down_and_comes_back(rig):  # noqa: F811 - the fixture above
    async def scene(until):
        await until(READY)
        rig.stop()
        assert await until(DOWN) == UNREACHABLE
        rig.start()
        await until(READY)

    _live(rig, scene)


def test_a_real_revoked_certificate_is_not_down(rig):  # noqa: F811 - the fixture above
    async def scene(until):
        await until(READY)
        ClusterAuthority.revoke_node(NODE)
        assert await until(CERTIFICATE) == "node-revoked"

    _live(rig, scene)


@pytest.mark.parametrize("whose", ["node", "primary"])
def test_a_real_expired_certificate_is_not_down(rig, authority, whose):  # noqa: F811
    async def scene(until):
        assert await until(CERTIFICATE) == f"{whose}-expired"

    _short(authority, 0)
    if whose == "node":
        # Put there by hand: a node does not install a certificate that has ended.
        held = rig.node.folder / "node.pem"
        key = held.read_bytes().partition(b"-----BEGIN CERTIFICATE")[0]
        request = NodeCertificateReceiver.request_for(key)
        ClusterTls.write(held, key + ClusterAuthority.sign_node(NODE, request).encode())
    else:
        (ClusterTls.directory() / "primary.pem").unlink()
        NodeCertificate.ensure_primary()
    _live(rig, scene)


def test_a_real_node_says_that_it_refuses_the_primary(rig, authority):  # noqa: F811
    """Also when the primary cannot see what is wrong with its own certificate."""

    async def scene(until):
        assert await until(CERTIFICATE) == "refused"

    _short(authority, 0)
    (ClusterTls.directory() / "primary.pem").unlink()
    NodeCertificate.ensure_primary()
    _live(rig, scene, certificates=lambda: FINE)


def test_a_primary_without_certificates_calls_no_node_down(rig):  # noqa: F811
    async def scene(until):
        await until(READY)
        shutil.rmtree(ClusterTls.directory())
        assert await until(CERTIFICATE) == "primary-missing"

    _live(rig, scene)
