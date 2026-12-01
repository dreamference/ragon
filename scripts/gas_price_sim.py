#!/usr/bin/env python3
"""A CPU-only model of ragon-serve's scheduler under the gas price (specs/DREAMFERENCE_GAS_PRICE.md §9).

It replays the ten-conversation mixes of the paged default's fair test (HEAVY: 3x2K, 3x30K, 2x100K,
2x180K; ORDINARY: 4x2K, 4x30K, 2x100K) and the two 180K conversations alone, each conversation sending
its next turn as soon as the last one ends (384 output tokens, a short instruction appended to a fixed
history), at a given gas price per conversation. No GPU and no model server: every cost is one of the
constants below, taken from the measured runs the spec names, so every output is a model estimate,
not a measurement.

    gas_price_sim.py table                  the spec's table: every mix and price set, all rule sets
    gas_price_sim.py sensitivity            HEAVY at one price, gas rules, with the re-read and eviction switched
    gas_price_sim.py run MIX PRICES RULES   one run, as JSON (MIX heavy|ordinary|both180,
                                            PRICES 1/1|1/2|mixed, RULES today|gas|gas-fill|gas-serial)

Rule sets:
    today       the rules the gas price replaces: the decode floor's 3 s hold, the oldest and the shortest
                waiting prefill taking turns, a short prefill reading in a hold, admission overtaking a
                waiting job by at most 1024 pages. Used to check the model against the measured rows.
    gas         the spec: units ordered by (price, highest first; then arrival). A step runs only the
                highest price that has a unit ready; within it the decode batch in arrival order and the
                oldest waiting prefill beside it, never held. Admission in the same order, no overtaking;
                pages and seats are taken from lower-ranked requests (idle first, then running ones).
    gas-fill    as gas, but lower-priced decoders fill decode seats the top price leaves empty.
    gas-serial  as gas, but within one price a prefill waits while an earlier request still decodes.
"""

import json
import math
import statistics
import sys
from dataclasses import dataclass, field
from typing import Final

PAGE: Final[int] = 64  # positions per KV page
POOL_PAGES: Final[int] = 8192  # --kv-pool-mb 32768
SEATS: Final[int] = 8  # --batch: requests running at once
TURN_OUT: Final[int] = 384  # output tokens per turn (the fair test's max_tokens)
APPEND: Final[int] = 60  # a later turn's new instruction, tokens
CHUNK: Final[int] = 1024  # prefill chunk, tokens
TICK: Final[float] = 0.05  # seconds per model step
TOKENS_PER_PASS: Final[float] = (
    3.7  # accepted tokens per stream per decode pass (width 4: 87 tok/s at 170 ms)
)
PASS_BASE_S: Final[float] = 0.066  # decode pass time = PASS_BASE_S + PASS_PER_STREAM_S * width
PASS_PER_STREAM_S: Final[float] = 0.026
PASS_PER_100K_S: Final[float] = 0.06  # each decoder's context adds this per 100K tokens
PASS_SLOWDOWN_BESIDE_CHUNK: Final[float] = 2.5  # width 4: 170 -> 428 ms with a side chunk in flight
CHUNK_BESIDE_S: Final[float] = (
    0.8  # one 1024-token chunk beside decode, plus CHUNK_DEPTH_S per 100K of depth
)
CHUNK_ALONE_S: Final[float] = 0.4  # the same chunk with no decode beside it (about 2.6K tokens/s)
CHUNK_DEPTH_S: Final[float] = 0.25
HOLD_S: Final[float] = 3.0  # today: --prefill-max-hold
WARM_APPEND: Final[int] = 2048  # today: never held
ARRIVAL_SHORT: Final[int] = 8192  # today: reads in another prefill's hold
OVERTAKE_PAGES: Final[int] = 1024  # today: kOvertakePages
WINDOW_S: Final[float] = 3000.0
OUTPUT_WINDOW_S: Final[float] = 1200.0  # the output gate's window
HEAVY_OUTPUT_GATE: Final[float] = 45.6
MIXES: Final[dict[str, list[int]]] = {
    "heavy": [2000] * 3 + [30000] * 3 + [100000] * 2 + [180000] * 2,
    "ordinary": [2000] * 4 + [30000] * 4 + [100000] * 2,
    "both180": [180000] * 2,
}
RULES: Final[tuple[str, ...]] = ("today", "gas", "gas-fill", "gas-serial")
PRICE_SETS: Final[tuple[str, ...]] = ("1/1", "1/2", "mixed")


def prices_for(mix: str, price_set: str) -> list[int]:
    """The gas price of each conversation of a mix.

    Args:
        mix: A key of MIXES.
        price_set: "1/1" every conversation at 1; "1/2" the longest size at 2, the rest at 1 (both180: the
            second conversation at 2); "mixed" alternating 1 and 2 within each size, the first at 1 (both180: the first at 2).

    Returns:
        One price per conversation, in the mix's order.
    """
    sizes = MIXES[mix]
    if price_set == "1/1":
        return [1] * len(sizes)
    if price_set == "1/2":
        if mix == "both180":
            return [1, 2]
        return [2 if s == max(sizes) else 1 for s in sizes]
    if price_set == "mixed" and mix == "both180":
        return [2, 1]
    if price_set == "mixed":
        out, seen = [], {}
        for s in sizes:
            out.append(1 + seen.get(s, 0) % 2)
            seen[s] = seen.get(s, 0) + 1
        return out
    raise ValueError(f"unknown price set {price_set}")


@dataclass
class Request:
    """One turn of one conversation, from its arrival to its last token."""

    conv: int
    turn: int
    price: int
    seq: int  # arrival order, the FIFO key within one price
    arrived: float
    to_read: int  # prompt tokens still to prefill
    read_total: int  # prompt tokens this request prefills (its quota charge with the output)
    written: float = 0.0
    first_token: float | None = None
    admitted: bool = False
    hold_until: float = 0.0
    last_decode: float = -1.0

    def rank(self) -> tuple[int, int]:
        """The order of service: the highest price first, then the earliest arrival."""
        return (-self.price, self.seq)


@dataclass
class Conversation:
    """A conversation of the mix: its fixed history and what of it the pool holds."""

    size: int
    price: int
    kept: int = 0  # history tokens whose KV the pool holds
    tail: int = 0  # pages of the running turn (instruction, output, growth); 0 between turns
    turns_done: int = 0
    last_used: float = 0.0
    reread_turn1: bool = (
        True  # turn 1 of a >= 30K conversation reads again from the start (state checkpoints)
    )

    def pages(self) -> int:
        """The KV pages its session holds."""
        return math.ceil(self.kept / PAGE) + self.tail


TAIL_PAGES: Final[int] = math.ceil((APPEND + TURN_OUT) / PAGE) + 2


@dataclass
class Sim:
    """The model: conversations, the request queue, the running set and the clock."""

    mix: str
    price_set: str
    rules: str
    reread: bool = True  # the second turn of a >= 30K conversation reads its history again
    tail_first: bool = True  # gas rules take pages tail first; False: whole sessions, as today
    convs: list[Conversation] = field(default_factory=list)
    queue: list[Request] = field(default_factory=list)
    running: list[Request] = field(default_factory=list)
    done: list[Request] = field(default_factory=list)
    t: float = 0.0
    seq: int = 0
    chunk_of: Request | None = None
    chunk_left: float = 0.0  # seconds of the chunk in flight, at the beside-decode rate
    last_oldest: bool = False
    output: list[tuple[float, float]] = field(default_factory=list)  # (time, tokens) per tick
    evictions: int = 0
    preemptions: int = 0

    def __post_init__(self) -> None:
        """Builds the conversations and sends each one's first turn, one second apart as the fair test does."""
        for size, price in zip(MIXES[self.mix], prices_for(self.mix, self.price_set), strict=True):
            self.convs.append(
                Conversation(size=size, price=price, reread_turn1=self.reread and size >= 30000)
            )
        self.starts = [float(i) for i in range(len(self.convs))]

    def send(self, conv: int, turn: int) -> None:
        """Queues a conversation's next turn now; it reads what of its history the pool lost."""
        c = self.convs[conv]
        if turn == 1 and c.reread_turn1:
            c.kept = 0
        to_read = c.size + APPEND - c.kept
        self.queue.append(Request(conv, turn, c.price, self.seq, self.t, to_read, to_read))
        self.seq += 1

    def pages_needed(self, r: Request) -> int:
        """The pages admitting r adds: its history's missing pages plus the turn's, or none if it holds them."""
        c = self.convs[r.conv]
        if c.tail:
            return 0
        return math.ceil(c.size / PAGE) - math.ceil(c.kept / PAGE) + TAIL_PAGES

    def free_pages(self) -> int:
        """Pages no session holds."""
        return POOL_PAGES - sum(c.pages() for c in self.convs)

    def owner(self, conv: int) -> Request | None:
        """The conversation's current turn, queued or running, if it has one."""
        for r in self.running + self.queue:
            if r.conv == conv:
                return r
        return None

    def take(self, conv: int, pages: int) -> int:
        """Takes up to `pages` pages from a conversation, tail first; its turn reads the lost tokens again.

        Returns:
            The pages freed.
        """
        c = self.convs[conv]
        from_tail = min(pages, c.tail)
        c.tail -= from_tail
        held = math.ceil(c.kept / PAGE)
        from_history = min(pages - from_tail, held)
        c.kept = min(c.size, (held - from_history) * PAGE)
        lost = (from_tail + from_history) * PAGE
        r = self.owner(conv)
        if r is not None and lost:
            r.to_read = min(c.size + APPEND + int(r.written), r.to_read + lost)
            r.read_total += lost
            if r in self.running:
                self.pause(r)
                self.preemptions += 1
        if lost:
            self.evictions += 1
        return from_tail + from_history

    def pause(self, r: Request) -> None:
        """Moves a running request back to the queue at its own rank; it keeps the pages it still holds."""
        self.running.remove(r)
        if self.chunk_of is r:
            self.chunk_of, self.chunk_left = None, 0.0
        r.admitted = False
        self.queue.append(r)

    def admit(self) -> None:
        """Admits queued requests by the rule set's order, taking pages as the rules allow."""
        if self.rules == "today":
            self.admit_today()
        else:
            self.admit_gas()

    def admit_today(self) -> None:
        """Today: arrival order; a later job overtakes a waiting one only with at most OVERTAKE_PAGES pages."""
        ahead_waits = False
        for r in sorted(self.queue, key=lambda q: q.seq):
            if len(self.running) >= SEATS:
                return
            need = self.pages_needed(r)
            if ahead_waits and need > OVERTAKE_PAGES:
                continue
            busy = {x.conv for x in self.running}
            idle = sorted(
                (
                    i
                    for i, c in enumerate(self.convs)
                    if c.pages() and i not in busy and i != r.conv
                ),
                key=lambda i: self.convs[i].last_used,
            )
            if self.free_pages() + sum(self.convs[i].pages() for i in idle) < need:
                ahead_waits = True
                continue
            while self.free_pages() < need:
                i = idle.pop(0)
                self.take(i, self.convs[i].pages())  # today evicts the whole idle session
            self.start(r)

    def admit_gas(self) -> None:
        """The gas price: strict rank order, no overtaking; seats and pages come from lower ranks, tail first."""
        for r in sorted(self.queue, key=Request.rank):
            if r not in self.queue:
                continue
            lower = sorted((x for x in self.running if x.rank() > r.rank()), key=Request.rank)
            if len(self.running) >= SEATS and not lower:
                return
            need = self.pages_needed(r)
            busy = {x.conv for x in self.running}
            idle = []
            for i, c in enumerate(self.convs):
                o = self.owner(i)
                if (
                    c.pages()
                    and i not in busy
                    and i != r.conv
                    and (o is None or o.rank() > r.rank())
                ):
                    idle.append(i)
            # The lowest-ranked holder gives first: a session whose next turn is served last (or has none).
            idle.sort(
                key=lambda i: o.rank() if (o := self.owner(i)) else (0, 1 << 62), reverse=True
            )
            victims = idle + [x.conv for x in reversed(lower)]
            if self.free_pages() + sum(self.convs[i].pages() for i in victims) < need:
                return  # it waits for higher-ranked requests to finish; nothing behind it goes first
            for i in victims:
                short = need - self.free_pages()
                if short <= 0:
                    break
                self.take(i, short if self.tail_first else self.convs[i].pages())
            if len(self.running) >= SEATS:
                lower = sorted((x for x in self.running if x.rank() > r.rank()), key=Request.rank)
                if not lower:
                    return
                self.pause(lower[-1])
            self.start(r)

    def start(self, r: Request) -> None:
        """Moves r from the queue to the running set with its pages."""
        self.queue.remove(r)
        r.admitted = True
        c = self.convs[r.conv]
        c.kept = c.size
        c.tail = c.tail or TAIL_PAGES
        self.running.append(r)

    def finish(self, r: Request) -> None:
        """Ends a turn and sends the conversation's next one at once."""
        self.running.remove(r)
        self.done.append(r)
        c = self.convs[r.conv]
        c.turns_done += 1
        c.tail = 0
        c.last_used = self.t
        self.send(r.conv, r.turn + 1)

    def units(self) -> tuple[list[Request], list[Request]]:
        """The decoders that run this step and the prefills that may take the side stream, by the rules."""
        decoders = [r for r in self.running if r.to_read == 0]
        prefills = [r for r in self.running if r.to_read > 0]
        if self.rules == "today":
            return decoders[:SEATS], prefills
        ready = decoders + prefills
        if not ready:
            return [], []
        top = max(r.price for r in ready)
        top_dec = sorted((r for r in decoders if r.price == top), key=Request.rank)
        top_pre = sorted((r for r in prefills if r.price == top), key=Request.rank)
        if self.rules == "gas-fill":
            rest = sorted((r for r in decoders if r.price < top), key=Request.rank)
            top_dec = (top_dec + rest)[:SEATS]
        if self.rules == "gas-serial" and top_pre and top_dec:
            top_pre = [p for p in top_pre if all(d.seq > p.seq for d in top_dec)]
        return top_dec, top_pre[:1]

    def pick_today(self, prefills: list[Request], decoding: bool) -> Request | None:
        """Today's prefill_next: the oldest and the shortest take turns; a short one reads in a hold."""
        waiting = [p for p in prefills if p is not self.chunk_of]
        if not waiting:
            return None
        oldest = min(waiting, key=lambda p: p.seq)
        shortest = min(waiting, key=lambda p: (p.to_read, p.seq))
        pick = shortest if self.last_oldest else oldest
        held = decoding and pick.to_read > WARM_APPEND and pick.hold_until > self.t
        if held:
            free = [
                p for p in waiting if p.to_read <= ARRIVAL_SHORT and not (p.hold_until > self.t)
            ]
            if free:
                return min(free, key=lambda p: (p.to_read, p.seq))
            return None
        self.last_oldest = pick is oldest
        return pick

    def chunk_seconds(self, r: Request, beside: bool) -> float:
        """Seconds for r's next chunk: deeper positions read slower."""
        depth = (r.read_total - r.to_read) / 100000
        return (CHUNK_BESIDE_S if beside else CHUNK_ALONE_S) + CHUNK_DEPTH_S * depth

    def step(self) -> None:
        """One tick: admission, the side chunk, the decode pass."""
        self.admit()
        decoders, prefills = self.units()
        if self.chunk_of is not None and self.chunk_of not in prefills and self.rules != "today":
            self.chunk_of, self.chunk_left = (
                None,
                0.0,
            )  # a lower price yields its chunk slot at once
        if self.chunk_of is None:
            nxt = (
                self.pick_today(prefills, bool(decoders))
                if self.rules == "today"
                else (prefills or [None])[0]
            )
            if nxt is not None:
                self.chunk_of, self.chunk_left = nxt, self.chunk_seconds(nxt, bool(decoders))
        made = 0.0
        if decoders:
            depth = sum(self.convs[d.conv].size for d in decoders) / 100000
            pass_s = PASS_BASE_S + PASS_PER_STREAM_S * len(decoders) + PASS_PER_100K_S * depth
            if self.chunk_of is not None:
                pass_s *= PASS_SLOWDOWN_BESIDE_CHUNK
            per = TOKENS_PER_PASS * TICK / pass_s
            for d in decoders:
                if d.first_token is None:
                    d.first_token = self.t
                d.written = min(TURN_OUT, d.written + per)
                made += per
        if self.chunk_of is not None:
            self.chunk_left -= TICK if decoders else TICK * CHUNK_BESIDE_S / CHUNK_ALONE_S
            if self.chunk_left <= 0:
                r = self.chunk_of
                r.to_read = max(0, r.to_read - CHUNK)
                if self.rules == "today" and decoders:
                    r.hold_until = self.t + HOLD_S
                self.chunk_of = None
        self.output.append((self.t, made))
        for d in [d for d in decoders if d.written >= TURN_OUT]:
            self.finish(d)
        self.t += TICK

    def run(self, window: float = WINDOW_S) -> dict[str, object]:
        """Runs the window and returns the summary."""
        started = [False] * len(self.convs)
        while self.t < window:
            for i, s in enumerate(self.starts):
                if not started[i] and self.t >= s:
                    started[i] = True
                    self.send(i, 0)
            self.step()
        return self.summary(window)

    def summary(self, window: float) -> dict[str, object]:
        """Output, first-token times and quota used, per conversation and per size."""
        out_gate = sum(m for t, m in self.output if t < OUTPUT_WINDOW_S) / OUTPUT_WINDOW_S
        everything = self.done + self.running + self.queue
        convs = []
        for i, c in enumerate(self.convs):
            mine = sorted((r for r in everything if r.conv == i), key=lambda r: r.turn)
            first = mine[0].first_token if mine and mine[0].first_token is not None else None
            later = [r.first_token - r.arrived for r in mine[1:] if r.first_token is not None]
            tokens = int(sum(r.read_total + r.written for r in mine))
            convs.append(
                {
                    "size": c.size,
                    "price": c.price,
                    "cold_first_token_s": round(first - self.starts[i], 1)
                    if first is not None
                    else None,
                    "turns": c.turns_done,
                    "later_median_s": round(statistics.median(later), 1) if later else None,
                    "tokens": tokens,
                    "quota_used": tokens * c.price,
                }
            )
        return {
            "mix": self.mix,
            "prices": self.price_set,
            "rules": self.rules,
            "output_tok_s_first_1200": round(out_gate, 1),
            "evictions": self.evictions,
            "preemptions": self.preemptions,
            "conversations": convs,
        }


def simulate(
    mix: str,
    price_set: str,
    rules: str,
    window: float = WINDOW_S,
    reread: bool = True,
    tail_first: bool = True,
) -> dict[str, object]:
    """Runs one mix at one price set under one rule set.

    Args:
        mix: A key of MIXES.
        price_set: One of PRICE_SETS.
        rules: One of RULES.
        window: Simulated seconds.
        reread: Whether the second turn of a >= 30K conversation reads its history again (measured: it does).
        tail_first: Whether the gas rules take pages tail first (0.9.10's eviction) or whole sessions.

    Returns:
        The summary: output over the first 1200 s, and per conversation its price, cold first token,
        later-turn median first token and quota used (tokens read plus written, times the price).
    """
    if rules not in RULES:
        raise ValueError(f"unknown rules {rules}")
    return Sim(mix=mix, price_set=price_set, rules=rules, reread=reread, tail_first=tail_first).run(
        window
    )


def cell(conv: list[dict[str, object]], size: int, key: str) -> str:
    """One table cell: the values of `key` for the conversations of one size, with the price, or '-'."""
    vals = []
    for c in conv:
        if c["size"] == size:
            v = c[key]
            vals.append(f"{'none' if v is None else v}@{c['price']}")
    return " / ".join(vals) or "-"


def table() -> str:
    """The spec's table: every mix and price set under each rule set, as Markdown."""
    head = (
        "| mix | prices | rules | output tok/s (first 1200 s) | cold first token s (size: value@price) "
        "| later-turn median s, 2K / 30K |\n|---|---|---|---|---|---|\n"
    )
    rows = []
    for mix in MIXES:
        for ps in PRICE_SETS:
            for rules in RULES:
                if rules == "today" and ps != "1/1":
                    continue
                s = simulate(mix, ps, rules)
                conv = s["conversations"]
                assert isinstance(conv, list)
                firsts = "; ".join(
                    f"{size // 1000}K: {cell(conv, size, 'cold_first_token_s')}"
                    for size in sorted(set(MIXES[mix]))
                )
                later = " / ".join(cell(conv, size, "later_median_s") for size in (2000, 30000))
                rows.append(
                    f"| {mix} | {ps} | {rules} | {s['output_tok_s_first_1200']} | {firsts} | {later} |"
                )
    return head + "\n".join(rows) + "\n"


def sensitivity() -> str:
    """HEAVY at one price under the gas rules with the model's two uncertain inputs switched, as Markdown."""
    rows = [
        "| second-turn re-read | eviction | output tok/s (first 1200 s) | 180K first tokens s | 2K later median s |",
        "|---|---|---|---|---|",
    ]
    for reread in (True, False):
        for tail_first in (True, False):
            s = simulate("heavy", "1/1", "gas", reread=reread, tail_first=tail_first)
            conv = s["conversations"]
            assert isinstance(conv, list)
            rows.append(
                f"| {'on' if reread else 'off'} | {'tail first' if tail_first else 'whole session'} "
                f"| {s['output_tok_s_first_1200']} | {cell(conv, 180000, 'cold_first_token_s')} "
                f"| {cell(conv, 2000, 'later_median_s')} |"
            )
    return "\n".join(rows) + "\n"


def main(argv: list[str]) -> int:
    """The command line (see the module docstring)."""
    if argv[:1] == ["table"]:
        print(table(), end="")
        return 0
    if argv[:1] == ["sensitivity"]:
        print(sensitivity(), end="")
        return 0
    if argv[:1] == ["run"] and len(argv) == 4:
        print(json.dumps(simulate(argv[1], argv[2], argv[3]), indent=1))
        return 0
    print(__doc__)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
