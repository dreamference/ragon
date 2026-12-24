"""The state of one node (specs/DREAMFERENCE_FRONTDOOR.md §2.6), as a pure state machine.

Whether the node answers, whether it passed its self-test, whether an admin drains it and whether a
job holds it are kept apart, and the state is read from all four. So a drain that ends on a dead
node does not make it Ready, and a drained node that dies and returns is still drained.
"""

from typing import Final

UNPAIRED: Final[str] = "unpaired"
TESTING: Final[str] = "testing"
READY: Final[str] = "ready"
HELD_OUT: Final[str] = "held-out"
DRAINING: Final[str] = "draining"
DOWN: Final[str] = "down"
# One side refuses the other's certificate, or the primary's own is missing. The node may well run.
CERTIFICATE: Final[str] = "certificate"

# OP41 and R46.
MISSES_TO_DOWN: Final[int] = 2
CHECKS_TO_READY: Final[int] = 3
# Requests in a row that a node answered with a server error. One may be the fault of its prompt.
ERRORS_TO_DOWN: Final[int] = 2
# A node that answers while its engine does not may only be slow, and its answers may still run. It
# counts as hung after the time of OP11, and not after a number of checks: a failed request adds one.
HUNG_S: Final[float] = 30.0

UNCHECKED: Final[str] = "unchecked"
ADMIN: Final[str] = "admin"


class NodeState:
    """What is known about one node."""

    def __init__(self, *, tested: bool) -> None:
        """Start with a node that nobody has asked yet: Down, until its first good check.

        Args:
            tested: It passed its self-test before.
        """
        self._health = DOWN
        self._why = UNCHECKED
        self._misses = 0
        self._silent = 0
        self._good = 0
        self._errors = 0
        self._turned_away = False
        self._bad_since: float | None = None
        self._needed = 1
        self._tested = tested
        self._problem = ""
        self._drained = False
        self._hold = ""

    @property
    def word(self) -> str:
        """The state: one of the constants above."""
        return self._read()[0]

    @property
    def reason(self) -> str:
        """Why it is in that state; empty for a node that is Ready or Testing."""
        return self._read()[1]

    @property
    def failure(self) -> str:
        """Why it does not answer; empty for one that does, that is held, or that nobody asked yet."""
        fine = self._health == READY or self._hold or self._why == UNCHECKED
        return "" if fine else self._why

    @property
    def answers(self) -> bool:
        """The checks are good, whatever else keeps requests away."""
        return self._health == READY

    @property
    def dead(self) -> bool:
        """The node is silent, so no answer that runs there will end.

        One failed request alone does not say that, because the answers of others may be fine.
        """
        return self._health == DOWN and self._silent >= MISSES_TO_DOWN and not self._hold

    def hung(self, now: float) -> bool:
        """The checks have failed for `HUNG_S`: an answer that does not move will not end.

        Args:
            now: The time on the clock that `missed` is given.
        """
        since = self._bad_since
        if since is None or self._health != DOWN or self._hold:
            return False
        return now - since >= HUNG_S

    def _read(self) -> tuple[str, str]:
        if self._health == CERTIFICATE:
            return CERTIFICATE, self._why
        # A job that holds the GPU may have stopped the engine: held, not dead (OP31).
        if self._hold:
            return DRAINING, self._hold
        if self._health == DOWN:
            return DOWN, self._why
        if not self._tested:
            return (HELD_OUT, self._problem) if self._problem else (TESTING, "")
        return (DRAINING, ADMIN) if self._drained else (READY, "")

    def good(self, hold: str) -> None:
        """A check was good.

        Args:
            hold: The job that keeps the node from taking requests, or an empty string.
        """
        self._hold = hold
        self._misses = self._silent = 0
        self._turned_away = False
        self._bad_since = None
        self._good += 1
        if self._good >= self._needed:
            self._health, self._why = READY, ""

    def missed(self, why: str, now: float, hold: str = "", *, silent: bool = False) -> None:
        """A check failed.

        Args:
            why: What was wrong.
            now: The time.
            hold: The job that holds the node, when it answered and its engine does not serve.
            silent: The node did not answer at all.
        """
        self._misses += 1
        self._turned_away = False
        if self._bad_since is None:
            self._bad_since = now
        self._silent = self._silent + 1 if silent else 0
        self._good = 0
        if hold or self._misses >= MISSES_TO_DOWN:
            self._hold = hold
        if self._misses >= MISSES_TO_DOWN:
            self._fail(DOWN, why)

    def refused(self, why: str) -> None:
        """A certificate was refused, which no second try changes."""
        self._misses = self._silent = 0
        self._bad_since = None
        self._hold = ""
        self._fail(CERTIFICATE, why)

    def turned_away(self, why: str, unsure: str, now: float) -> None:
        """The node proved who it is and closed without a word.

        A node that refuses the primary's certificate does that each time, a node that shuts down
        once. So the second time in a row is a refusal, and the first is only a failed check.

        Args:
            why: The reason of a refusal.
            unsure: The reason of a failed check.
            now: The time.
        """
        if self._turned_away:
            self.refused(why)
        else:
            self.missed(unsure, now)
        self._turned_away = True

    def request_failed(self, why: str) -> None:
        """A request found no node there, or lost it: Down at once, and half of a dead node.

        It says nothing new about a node that is out already: it was sent before that.
        """
        if self._health == READY:
            self._misses = self._silent = MISSES_TO_DOWN - 1
            self._fail(DOWN, why)

    def request_error(self, why: str) -> None:
        """The node answered a request with a server error: Down at the second one in a row.

        The checks do not see this fault, so a good one between the two changes nothing.
        """
        if self._health == READY:
            self._errors += 1
            if self._errors >= ERRORS_TO_DOWN:
                self._fail(DOWN, why)

    def request_answered(self) -> None:
        """The node gave a good answer to a request."""
        self._errors = 0

    def request_refused(self, why: str) -> None:
        """The node refused the primary's request."""
        if self._health == READY:
            self.refused(why)

    def tested(self, problem: str) -> None:
        """The self-test passed, or failed with a problem."""
        self._tested = not problem
        self._problem = problem

    def drain(self, drained: bool) -> None:
        """An admin drains the node, or ends that."""
        self._drained = drained

    def _fail(self, health: str, why: str) -> None:
        self._health, self._why = health, why
        self._good = self._errors = 0
        self._needed = CHECKS_TO_READY
