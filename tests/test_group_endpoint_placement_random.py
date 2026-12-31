"""Random event sequences against the placement policy (DREAMFERENCE_FRONTDOOR §2.4.5, R19-R27).

``Reference`` is a slow, literal copy of the pseudocode of §2.4.3. It serves twice: run by itself it
must take the same decisions as the policy, and as the book-keeping of a run it holds the state
(who runs where, who waits, which seats are free) against which one test per requirement checks the
policy's own decisions. A failure names the seed; ``record(seed)`` rebuilds that run.
"""

import functools
import random
from collections import Counter
from collections.abc import Callable, Iterator
from dataclasses import dataclass, field

import pytest

from dreamference.node.group_endpoint.conversation_start import ConversationStart
from dreamference.node.group_endpoint.forked_session import ForkedSession
from dreamference.node.group_endpoint.placement import Placement
from dreamference.node.group_endpoint.placement_limits import PlacementLimits
from dreamference.node.group_endpoint.placement_request import BACKGROUND, INTERACTIVE
from dreamference.node.group_endpoint.placement_step import PlacementStep

SEEDS = range(300)
EVENTS = 120
SHORT = PlacementLimits(
    home_wait_s=3, interactive_wait_s=20, background_wait_s=40, promote_after_s=8
)

Event = tuple  # (name, *arguments)


@dataclass(eq=False)
class Req:
    a: int
    u: str
    s: str | None
    k: str
    length: int
    failed: set[str] = field(default_factory=set)
    home_full_since: float | None = None
    stays: list[list[float]] = field(default_factory=list)  # [entered, left] of the queue
    g: str | None = None  # the session group, for the user cap only
    f: ConversationStart | None = None  # without a session: how its conversation began
    p: str | None = None  # the session its own was forked from

    def counts_as(self) -> str | int:
        return self.g or self.s or self.a


class Reference:
    """The state of §2.4.1 and the pseudocode of §2.4.3, recomputed from scratch every time."""

    def __init__(self, k: int, limits: PlacementLimits) -> None:
        self.now = 0.0
        self.K = k
        self.limits = limits
        self.P: dict[str, tuple[int, int]] = {}  # node -> (C(n), length limit)
        self.T: dict[tuple[str, str], str] = {}
        self.T_f: dict[tuple[str, str], str] = {}
        self.waiting: list[Req] = []
        self.running: list[tuple[Req, str]] = []
        self.last_served: dict[str, int] = {}
        self.last_given: dict[str, int] = {}
        self.counter = 0
        self.arrivals = 0
        self.rules: Counter[str] = Counter()

    # The inputs.

    def R(self, n: str) -> int:  # noqa: N802
        return sum(1 for _, node in self.running if node == n)

    def Q(self, n: str) -> int:  # noqa: N802
        return sum(1 for r in self.waiting if self.waits_for_home(r) and self.home(r) == n)

    def L(self, n: str) -> int:  # noqa: N802
        return self.R(n) + self.Q(n)

    def waits_for_home(self, r: Req) -> bool:
        return (
            r.home_full_since is not None
            and self.now - r.home_full_since < self.limits.home_wait_s
            and self.running_sessions(r) < self.K
            and self.home(r) is not None
        )

    def waited(self, r: Req) -> float:
        return sum(left - entered for entered, left in r.stays[:-1]) + self.now - r.stays[-1][0]

    def interactive(self, r: Req) -> bool:
        return r.k == INTERACTIVE or self.waited(r) >= self.limits.promote_after_s

    def queue_wait(self, r: Req) -> float:
        limits = self.limits
        return limits.interactive_wait_s if r.k == INTERACTIVE else limits.background_wait_s

    def fits(self, r: Req, n: str) -> bool:
        return n in self.P and n not in r.failed and r.length <= self.P[n][1]

    def seat(self, r: Req, n: str) -> bool:
        cap = self.P[n][0]
        reserve = 1 if cap >= 3 and not self.interactive(r) else 0
        return self.R(n) < cap - reserve

    def running_sessions(self, r: Req) -> int:
        """The user's running session groups without the group of ``r`` itself."""
        mine = {q.counts_as() for q, _ in self.running if q.u == r.u}
        return len(mine - {r.counts_as()})

    def home(self, r: Req) -> str | None:
        h = self.T.get((r.u, r.s)) if r.s is not None else None
        if r.f is not None and r.f.later:
            h = self.T_f.get((r.u, r.f.key))
        return h if h is not None and self.fits(r, h) else None

    def parent(self, r: Req) -> str | None:
        """The node a fork without a home goes to now: its parent's, if it fits and has a seat."""
        if r.p is None or self.home(r) is not None:
            return None
        g = self.T.get((r.u, r.p))
        return g if g is not None and self.fits(r, g) and self.seat(r, g) else None

    # The pseudocode.

    def order(self, among: list[Req] | None = None) -> list[Req]:
        """The waiting requests, or those of them in `among`, in the order of leaving."""

        def key(r: Req) -> tuple:
            oldest_wait = min(q.a for q in self.waiting if q.u == r.u)
            return (
                0 if self.interactive(r) else 1,
                self.last_served.get(r.u, -1),
                oldest_wait,
                r.a,
            )

        return sorted(self.waiting if among is None else among, key=key)

    def choose(self, r: Req) -> str | None:
        if self.running_sessions(r) >= self.K:
            self.rules["1"] += 1
            return None
        h = self.home(r)
        if h is not None:
            if self.seat(r, h):
                self.rules["2a on the primary" if h == "p" else "2a"] += 1
                self.rules["2a by the start"] += r.f is not None
                return h
            if r.home_full_since is None:
                r.home_full_since = self.now
            if self.now - r.home_full_since < self.limits.home_wait_s:
                self.rules["2b"] += 1
                return None
            self.rules["2c"] += 1
        elif r.p is not None and (r.u, r.p) in self.T:
            g = self.parent(r)
            self.rules["parent" if g else "parent without room"] += 1
            if g:
                return g
        return self.without_a_home(r)

    def without_a_home(self, r: Req) -> str | None:
        """Rules 3 to 5."""
        nodes = [n for n in self.P if n != "p" and self.fits(r, n) and self.seat(r, n)]
        if nodes:
            self.rules["3"] += 1
            self.rules["3 with a waiting load"] += any(self.Q(n) for n in nodes)
            return min(
                nodes,
                key=lambda n: (
                    self.L(n),
                    -(self.P[n][0] - self.R(n)),
                    self.last_given.get(n, -1),
                    n,
                ),
            )
        if "p" in self.P and self.fits(r, "p") and self.seat(r, "p"):
            self.rules["4"] += 1
            return "p"
        self.rules["5"] += 1
        return None

    def send(self, r: Req, n: str) -> None:
        self.waiting.remove(r)
        r.stays[-1][1] = self.now
        self.running.append((r, n))
        self.counter += 1
        self.last_served[r.u] = self.last_given[n] = self.counter
        if r.s is not None:
            self.T[r.u, r.s] = n
        if r.f is not None:
            self.T_f[r.u, r.f.key] = n

    def run(self) -> tuple[list[tuple[int, str]], list[int]]:
        expired = self.expire()
        sent = []
        while True:
            for r in self.order():
                n = self.choose(r)
                if n is not None:
                    self.send(r, n)
                    sent.append((r.a, n))
                    break
            else:
                return sent, expired

    def expire(self) -> list[int]:
        over = [r for r in self.waiting if self.waited(r) >= self.queue_wait(r)]
        self.waiting = [r for r in self.waiting if r not in over]
        self.rules["expired"] += len(over)
        return sorted(r.a for r in over)

    def positions(self) -> dict[int, int | None]:
        """The order of leaving if each could be sent when its turn comes (R28).

        A request held back by the user cap or by the wait for its home competes for no seat, has
        no place and takes no turn of its user.
        """
        waiting, served, counter = list(self.waiting), dict(self.last_served), self.counter
        places = {r.a: None for r in waiting}
        competing = [
            r for r in waiting if self.running_sessions(r) < self.K and not self.waits_for_home(r)
        ]
        for place in range(1, len(competing) + 1):
            r = self.order(competing)[0]
            places[r.a] = place
            competing.remove(r)
            self.waiting.remove(r)
            self.counter += 1
            self.last_served[r.u] = self.counter
        self.waiting, self.last_served, self.counter = waiting, served, counter
        return places

    # The events.

    def apply(self, event: Event) -> None:
        name, *arguments = event
        getattr(self, "on_" + name)(*arguments)

    def on_advance(self, now: float) -> None:
        self.now = now

    def on_arrive(
        self,
        u: str,
        s: str | ForkedSession | ConversationStart | None,
        length: int,
        k: str,
        g: str | None,
    ) -> None:
        self.arrivals += 1
        start = s if isinstance(s, ConversationStart) else None
        fork = s if isinstance(s, ForkedSession) else None
        own = fork.key if fork else s if isinstance(s, str) else None
        r = Req(self.arrivals, u, own, k, length, g=g, f=start, p=fork.parent if fork else None)
        r.stays.append([self.now, self.now])
        self.waiting.append(r)

    def on_end(self, a: int) -> None:
        self.waiting = [r for r in self.waiting if r.a != a]
        self.running = [(r, n) for r, n in self.running if r.a != a]

    def on_retry(self, a: int) -> None:
        r, n = next((r, n) for r, n in self.running if r.a == a)
        self.running.remove((r, n))
        r.failed.add(n)
        r.stays.append([self.now, self.now])
        self.waiting.append(r)

    def on_node_ready(self, n: str, seats: int, max_length: int) -> None:
        self.rules["cap below running"] += seats < self.R(n)
        self.P[n] = (seats, max_length)

    def on_node_out(self, n: str) -> None:
        self.P.pop(n, None)

    def on_node_removed(self, n: str) -> None:
        self.P.pop(n, None)
        self.last_given.pop(n, None)
        self.T = {slot: home for slot, home in self.T.items() if home != n}
        self.T_f = {slot: home for slot, home in self.T_f.items() if home != n}

    def on_history_dropped(self, n: str, u: str, s: str) -> None:
        if self.T.get((u, s)) == n:
            del self.T[u, s]

    def on_set_user_sessions(self, k: int) -> None:
        self.K = k


@dataclass
class Run:
    seed: int
    k: int
    limits: PlacementLimits
    log: list[tuple[Event, PlacementStep, dict[int, int | None]]] = field(default_factory=list)


class Driver:
    """The policy under test, driven by events; its clock moves only with ``advance``."""

    def __init__(self, k: int, limits: PlacementLimits) -> None:
        self.now = 0.0
        self.policy = Placement("p", user_sessions=k, limits=limits, clock=lambda: self.now)

    def apply(self, event: Event) -> PlacementStep:
        name, *arguments = event
        if name == "advance":
            self.now = arguments[0]
            return self.policy.tick()
        if name == "arrive":
            return self.policy.arrive(*arguments)[1]
        if name == "node_ready":
            n, seats, max_length = arguments
            return self.policy.node_ready(n, seats=seats, max_length=max_length)
        return getattr(self.policy, name)(*arguments)


class Generator:
    """Random events that make sense in the state the policy's own answers led to."""

    def __init__(self, seed: int) -> None:
        self.rng = random.Random(seed)
        self.k = self.rng.randint(1, 3)
        self.limits = SHORT if seed % 2 else PlacementLimits()
        self.nodes = ["p", *(f"n{i}" for i in range(self.rng.randint(0, 3)))]
        self.running: dict[int, str] = {}
        self.waiting: set[int] = set()
        self.arrivals = 0

    def ready(self) -> Event:
        rng = self.rng
        seats = rng.choice((0, 1, 1, 2, 2, 3, 4))
        return ("node_ready", rng.choice(self.nodes), seats, rng.choice((50, 100, 100)))

    def next(self) -> Event:
        rng = self.rng
        kind = rng.choices(
            ("arrive", "end", "retry", "advance", "ready", "node_out", "node_removed", "drop", "k"),
            (40, 22, 4, 22, 7, 2, 1, 2, 1),
        )[0]
        if kind == "end" and self.running:
            pool = self.running if rng.random() < 0.9 or not self.waiting else self.waiting
            return ("end", rng.choice(sorted(pool)))
        if kind == "retry" and self.running:
            return ("retry", rng.choice(sorted(self.running)))
        make = {
            "advance": lambda: ("advance", rng.choice((0, 0.5, 1, 1, 2, 3, 5, 9, 30))),
            "ready": self.ready,
            "node_out": lambda: ("node_out", rng.choice(self.nodes)),
            "node_removed": lambda: ("node_removed", rng.choice(self.nodes)),
            "drop": lambda: (
                "history_dropped",
                rng.choice(self.nodes),
                rng.choice("abc"),
                rng.choice("st"),
            ),
            "k": lambda: ("set_user_sessions", rng.randint(1, 3)),
        }
        return make.get(kind, self.arrival)()

    def arrival(self) -> Event:
        rng = self.rng
        klass = BACKGROUND if rng.random() < 0.3 else INTERACTIVE
        start = ConversationStart(rng.choice("yz"), later=rng.random() < 0.7)
        fork = ForkedSession(f"fork{self.arrivals // 8}", parent=rng.choice("stx"))
        session = rng.choice(("s", "t", "x", None, start, fork))
        group = rng.choice(("g", "h", None, None))
        length = rng.choice((10, 10, 10, 80))
        return ("arrive", rng.choice("abc"), session, length, klass, group)

    def learn(self, event: Event, step: PlacementStep) -> None:
        if event[0] == "arrive":
            self.arrivals += 1
            self.waiting.add(self.arrivals)
        elif event[0] == "retry":
            del self.running[event[1]]
            self.waiting.add(event[1])
        elif event[0] == "end":
            self.running.pop(event[1], None)
            self.waiting.discard(event[1])
        self.waiting -= set(step.expired)
        for one in step.sent:
            self.waiting.remove(one.request_id)
            self.running[one.request_id] = one.node_id


@functools.cache
def record(seed: int) -> Run:
    """Drive the policy through one random run and log every event with its answer."""
    generator = Generator(seed)
    run = Run(seed, generator.k, generator.limits)
    driver = Driver(run.k, run.limits)

    def do(event: Event) -> None:
        step = driver.apply(event)
        generator.learn(event, step)
        places = {a: driver.policy.position(a) for a in sorted(generator.waiting)}
        run.log.append((event, step, places))

    for node in generator.nodes:
        do(("node_ready", node, generator.rng.randint(1, 4), 100))
    for _ in range(EVENTS):
        event = generator.next()
        if event[0] != "advance":
            do(event)
            continue
        until = driver.now + event[1]
        while (timer := driver.policy.next_timer()) is not None and timer < until:
            do(("advance", timer))
        do(("advance", until))
    return run


Before = Callable[[Reference, Req, str], None]
After = Callable[[Reference], None]


def replay(run: Run, before: Before | None = None, after: After | None = None) -> None:
    """Apply the policy's decisions to the book-keeping; check before each send and after events."""
    world = Reference(run.k, run.limits)
    for event, step, _ in run.log:
        world.apply(event)
        for a in step.expired:
            world.waiting = [r for r in world.waiting if r.a != a]
        for one in step.sent:
            look(world, one.request_id)
            r = next(r for r in world.waiting if r.a == one.request_id)
            if before:
                before(world, r, one.node_id)
            world.send(r, one.node_id)
        look(world, None)
        if after:
            after(world)


def look(world: Reference, until: int | None) -> None:
    """Note who finds their home full, among the requests looked at before ``until``."""
    for r in world.order():
        if r.a == until:
            return
        home = world.home(r)
        below_cap = world.running_sessions(r) < world.K
        if r.home_full_since is None and below_cap and home and not world.seat(r, home):
            r.home_full_since = world.now


def runs() -> Iterator[Run]:
    return (record(seed) for seed in SEEDS)


def open_nodes(world: Reference, r: Req) -> list[str]:
    return [n for n in world.P if world.fits(r, n) and world.seat(r, n)]


def test_the_policy_decides_like_the_pseudocode() -> None:
    rules: Counter[str] = Counter()
    for run in runs():
        reference = Reference(run.k, run.limits)
        for number, (event, step, places) in enumerate(run.log):
            reference.apply(event)
            sent, expired = reference.run()
            where = f"seed={run.seed} event {number} {event}"
            assert [(s.request_id, s.node_id) for s in step.sent] == sent, where
            assert list(step.expired) == expired, where
            assert places == reference.positions(), where
        rules += reference.rules
    every = {
        "1",
        "2a",
        "2a on the primary",
        "2a by the start",
        "2b",
        "2c",
        "parent",
        "parent without room",
        "3",
        "3 with a waiting load",
        "4",
        "5",
    }
    assert {rule for rule, count in rules.items() if count >= 20} >= every | {
        "expired",
        "cap below running",
    }, rules


def test_r19_a_node_is_never_overfilled() -> None:
    for run in runs():

        def before(world: Reference, r: Req, n: str, seed: int = run.seed) -> None:
            assert n in world.P, f"seed={seed} {r} sent to {n}, which is not Ready"
            assert world.R(n) < world.P[n][0], f"seed={seed} {r} overfills {n}"
            assert world.fits(r, n), f"seed={seed} {r} does not fit {n}"
            assert world.seat(r, n), f"seed={seed} {r} takes the reserved seat of {n}"

        replay(run, before)


def test_r20_a_home_with_a_seat_gets_its_session() -> None:
    for run in runs():

        def before(world: Reference, r: Req, n: str, seed: int = run.seed) -> None:
            home = world.home(r)
            if home is not None and world.seat(r, home):
                assert n == home, f"seed={seed} {r} sent to {n}, home {home} has a seat"

        replay(run, before)


def test_a_fork_without_a_home_gets_its_parents_node_while_that_has_a_seat() -> None:
    for run in runs():

        def before(world: Reference, r: Req, n: str, seed: int = run.seed) -> None:
            parent = world.parent(r)
            if parent is not None:
                assert n == parent, f"seed={seed} {r} sent to {n}, its parent's {parent} has a seat"

        replay(run, before)


def test_r21_a_request_waits_for_a_busy_home_and_then_moves() -> None:
    for run in runs():

        def waited(world: Reference, r: Req) -> bool:
            since = r.home_full_since
            return since is not None and world.now - since >= world.limits.home_wait_s

        def before(world: Reference, r: Req, n: str, seed: int = run.seed) -> None:
            home = world.home(r)
            if home is not None and n != home:
                assert waited(world, r), f"seed={seed} {r} left busy home {home} too early"

        def after(world: Reference, seed: int = run.seed) -> None:
            for r in world.waiting:
                if waited(world, r) and world.running_sessions(r) < world.K:
                    assert not open_nodes(world, r), f"seed={seed} {r} still waits for its home"

        replay(run, before, after)


def test_r22_a_request_without_its_home_goes_to_the_least_loaded_node() -> None:
    for run in runs():

        def before(world: Reference, r: Req, n: str, seed: int = run.seed) -> None:
            if n in ("p", world.home(r), world.parent(r)):
                return
            loads = {m: world.L(m) for m in open_nodes(world, r) if m != "p"}
            assert loads[n] == min(loads.values()), f"seed={seed} {r} sent to {n} of {loads}"

        replay(run, before)


def test_r23_the_primary_is_used_last() -> None:
    for run in runs():

        def before(world: Reference, r: Req, n: str, seed: int = run.seed) -> None:
            if n == "p" and "p" not in (world.home(r), world.parent(r)):
                assert open_nodes(world, r) == ["p"], f"seed={seed} {r} sent to the primary"

        replay(run, before)


def test_r24_no_seat_stays_idle_longer_than_the_home_wait() -> None:
    for run in runs():
        idle_since: dict[int, float] = {}

        def after(
            world: Reference, seed: int = run.seed, since: dict[int, float] = idle_since
        ) -> None:
            could = {
                r.a
                for r in world.waiting
                if world.running_sessions(r) < world.K and open_nodes(world, r)
            }
            for a in set(since) - could:
                del since[a]
            for a in sorted(could):
                waited = world.now - since.setdefault(a, world.now)
                assert waited < world.limits.home_wait_s, f"seed={seed} {a} waits beside a seat"

        replay(run, after=after)


def test_r25_users_take_turns() -> None:
    for run in runs():
        # user -> the other users' requests that could be sent at every send since the user's last
        passed_over: dict[str, set[int]] = {}

        def before(
            world: Reference,
            r: Req,
            n: str,
            seed: int = run.seed,
            passed: dict[str, set[int]] = passed_over,
        ) -> None:
            could = {q.a: q for q in world.waiting if sendable(world, q)}
            for user in passed:
                passed[user] &= set(could)
            unfair = [
                q
                for a in sorted(passed.get(r.u, ()))
                if world.interactive(q := could[a]) == world.interactive(r)
            ]
            assert not unfair, f"seed={seed} {r} sent before {unfair}"
            for user in passed:  # r.u was served, so it is no longer waiting for its turn
                passed[user] -= {q.a for q in world.waiting if q.u == r.u}
            passed[r.u] = {q.a for q in world.waiting if q.u != r.u}

        replay(run, before)


def sendable(world: Reference, r: Req) -> bool:
    """Whether §2.4.2 can send the request now."""
    if world.running_sessions(r) >= world.K or not open_nodes(world, r):
        return False
    home = world.home(r)
    if home is None or world.seat(r, home):
        return True
    since = r.home_full_since
    return since is not None and world.now - since >= world.limits.home_wait_s


def test_r26_no_user_gets_more_sessions_than_the_cap() -> None:
    for run in runs():

        def before(world: Reference, r: Req, n: str, seed: int = run.seed) -> None:
            sessions = {q.counts_as() for q, _ in [*world.running, (r, n)] if q.u == r.u}
            assert len(sessions) <= world.K, f"seed={seed} {r} gives {r.u} {sessions}"

        replay(run, before)


def test_r27_the_same_events_give_the_same_decisions() -> None:
    for run in runs():
        driver = Driver(run.k, run.limits)
        for number, (event, step, _) in enumerate(run.log):
            assert driver.apply(event) == step, f"seed={run.seed} event {number} {event}"


@pytest.mark.parametrize("limits", [PlacementLimits(), SHORT])
def test_a_backlog_leaves_in_the_order_of_the_positions(limits: PlacementLimits) -> None:
    """With one node and nothing in the way, position N is the Nth request to be sent."""
    rng = random.Random(7)
    driver = Driver(1000, limits)
    ids = [driver.policy.arrive(rng.choice("abcd"), None, 1)[0] for _ in range(40)]
    places = {driver.policy.position(a): a for a in ids}
    step = driver.policy.node_ready("n", seats=1, max_length=1)
    left = [step.sent[0].request_id]
    while len(left) < len(ids):
        left.append(driver.policy.end(left[-1]).sent[0].request_id)
    assert left == [places[n] for n in range(1, 41)]


def test_op42_equal_speeds_change_no_decision() -> None:
    for run in runs():
        plain, equal = Driver(run.k, run.limits), Driver(run.k, run.limits)
        for event, step, _ in run.log:
            for node in ("p", "n0", "n1", "n2"):
                equal.policy.set_speed(node, 33.3)
            assert plain.apply(event) == equal.apply(event) == step, f"seed={run.seed} {event}"
