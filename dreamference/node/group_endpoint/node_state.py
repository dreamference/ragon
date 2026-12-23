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
# A node that answers while its engine does not may only be slow, and its answers may still run. They
# count as stalled after the 30 s of OP11: ten checks.
MISSES_TO_STALLED: Final[int] = 10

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
    def answers(self) -> bool:
        """The checks are good, whatever else keeps requests away."""
        return self._health == READY

    @property
    def dead(self) -> bool:
        """An answer that still runs there will not end: the node is silent, or its engine hangs.

        One failed request alone does not say that, because the answers of others may be fine.
        """
        ended = self._silent >= MISSES_TO_DOWN or self._misses >= MISSES_TO_STALLED
        return self._health == DOWN and ended and not self._hold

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
        self._good += 1
        if self._good >= self._needed:
            self._health, self._why = READY, ""

    def missed(self, why: str, hold: str = "", *, silent: bool = False) -> None:
        """A check failed.

        Args:
            why: What was wrong.
            hold: The job that holds the node, when it answered and its engine does not serve.
            silent: The node did not answer at all.
        """
        self._misses += 1
        self._silent = self._silent + 1 if silent else 0
        self._good = 0
        if hold or self._misses >= MISSES_TO_DOWN:
            self._hold = hold
        if self._misses >= MISSES_TO_DOWN:
            self._fail(DOWN, why)

    def refused(self, why: str) -> None:
        """A certificate was refused, which no second try changes."""
        self._misses = self._silent = 0
        self._hold = ""
        self._fail(CERTIFICATE, why)

    def request_failed(self, why: str) -> None:
        """A request found no node there, or lost it: Down at once, and half of a dead node.

        It says nothing new about a node that is out already: it was sent before that.
        """
        if self._health == READY:
            self._misses = self._silent = MISSES_TO_DOWN - 1
            self._fail(DOWN, why)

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
        self._good = 0
        self._needed = CHECKS_TO_READY
