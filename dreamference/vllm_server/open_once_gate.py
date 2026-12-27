"""A one-way gate between threads, for code that must go on when memory runs out."""

import threading


class OpenOnceGate:
    """Opens once and stays open. Opening it needs no memory and never blocks.

    A `threading.Event` that runs out of memory can keep its own lock, and the sampler's next call on
    it then blocks for good: no kill, or a child that nobody ends.
    """

    def __init__(self) -> None:
        """Makes a gate that is shut."""
        self._key = [True]  # Whoever takes it opens the gate.
        self._shut = threading.Lock()
        self._shut.acquire()

    def is_set(self) -> bool:
        """True once somebody has opened it."""
        return not self._key

    def set(self) -> bool:
        """Opens it. True for the one call that did."""
        try:
            self._key.pop()
        except Exception:  # noqa: BLE001 - IndexError, or no memory for one: open already
            return False
        self._shut.release()
        return True

    def wait(self, timeout: float = -1) -> bool:
        """Waits until it is open, at most `timeout` seconds if that is not negative."""
        if not self._shut.acquire(timeout=timeout):
            return False
        self._shut.release()  # For the next one that waits.
        return True
