"""Which account began each turn of this node's shared app-server (tracker #5912).

One app-server runs the turns of every account that attaches to it, and sends all their model
requests with an identity of its own. The gate carries the attaches, so it knows the account of
each, and reads along the app-server's answers there: the answer to a start names the turn that was
accepted. Codex names that turn, and for a sub-agent the turn that began its work, in the metadata
of every model request. A request that also has the app-server's own credential is then charged to
the account that began its turn.

The credential lets no request in and changes no other check. What goes over an attach stays as it
is. Only the standard library: the gate's container has nothing else.
"""

import asyncio
import contextlib
import hmac
import importlib
import json
import re
from pathlib import Path
from typing import Any, Final

# Copied beside this file into the gate's container, where the package is not installed.
try:
    gate_heard = importlib.import_module("dreamference.vllm_server.model_gate_heard")
except ImportError:
    gate_heard = importlib.import_module("model_gate_heard")

# Written by the start of the shared app-server (`ModelGate.keep_app_server_credential`); its unit reads
# this as an environment file.
CREDENTIAL_FILE: Final[str] = "app-server.env"
CREDENTIAL_VARIABLE: Final[str] = "RAGON_APP_SERVER_TOKEN"
CREDENTIAL_LINE: Final[re.Pattern[str]] = re.compile(rf"{CREDENTIAL_VARIABLE}=([0-9a-f]{{64}})\n?")
CREDENTIAL_HEADER: Final[str] = "X-Ragon-App-Server"
CREDENTIAL_KEY: Final[bytes] = CREDENTIAL_HEADER.lower().encode("ascii")
TURN_METADATA: Final[bytes] = b"x-codex-turn-metadata"
THREAD: Final[bytes] = b"thread-id"
# The calls that begin a turn.
STARTS: Final[tuple[bytes, ...]] = (b'"turn/start"', b'"review/start"', b'"thread/queue/start"')
THREAD_FIELD: Final[re.Pattern[bytes]] = re.compile(rb'"threadId"\s*:\s*"([^"\\]+)"')
# How long a turn's first model request may wait for the app-server's answer to a start.
START_WAIT_S: Final[float] = 2.0
MAX_TURNS: Final[int] = 4096
TURN: Final[bytes] = b'"turn"'
# Only a call or a notification has it, never an answer.
METHOD: Final[str] = "method"
# An account's display name and its subject.
Account = tuple[str, str]


class ModelGateTurns:
    """The accounts whose turns this node's app-server runs."""

    def __init__(self, state_dir: str) -> None:
        """Set up without a turn.

        Args:
            state_dir: The gate's state folder, with the app-server's credential.
        """
        self.file = Path(state_dir) / CREDENTIAL_FILE
        # None for a turn that no account of the gate began: a later call into it does not take it.
        self.turns: dict[str, Account | None] = {}
        self.threads: dict[str, Account | None] = {}  # whose turn a thread's last request was of
        # The starts without an answer: the attach and the call's id, to the thread and until when
        # the answer is waited for.
        self.starting: dict[tuple[object, int | str | None], tuple[str, float]] = {}
        self.changed = asyncio.Event()

    # -- the attaches --------------------------------------------------------------------------

    def heard(
        self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter, account: Account
    ) -> tuple[Any, Any]:
        """The two streams of an account's attach to the own app-server, read along.

        Args:
            reader: What the app-server sends, behind its handshake.
            writer: The way to the app-server.
            account: Who attached, by a credential the gate checked.
        """
        attach = object()
        return (
            gate_heard.ModelGateHeard(reader, lambda text: self.answered(attach, text, account)),
            gate_heard.ModelGateHeard(writer, lambda text: self.asked(attach, text)),
        )

    def asked(self, attach: object, text: bytes) -> None:
        """A client's message: after a start, an answer that names a turn is on its way."""
        if (
            not any(start in text for start in STARTS)
            or (thread := THREAD_FIELD.search(text)) is None
        ):
            return
        try:
            call = json.loads(text).get("id")
        except (ValueError, RecursionError, AttributeError):  # longer than what is kept of it
            call = None
        now = asyncio.get_running_loop().time()
        self.starting = {key: row for key, row in self.starting.items() if row[1] > now}
        if isinstance(call, int | str | None) and len(self.starting) < MAX_TURNS:
            self.starting[(attach, call)] = (thread[1].decode("latin-1"), now + START_WAIT_S)

    def answered(self, attach: object, text: bytes, account: Account) -> None:
        """A message of the app-server: the answer to a start names the turn that was accepted."""
        if TURN not in text and all(key[0] is not attach for key in self.starting):
            return
        try:
            message = json.loads(text)
        except (ValueError, RecursionError):
            return
        if not isinstance(message, dict) or METHOD in message:
            return
        call, result = message.get("id"), message.get("result")
        turn = result.get("turn") if isinstance(result, dict) else None
        name = turn.get("id") if isinstance(turn, dict) else None
        if isinstance(name, str) and name:
            # A start while a turn runs goes into that turn, which stays with who began it.
            self.remember(self.turns, name, self.turns.get(name, account))
            self.starting.pop((attach, None), None)
        if isinstance(call, int | str):  # a start that was refused is over too
            self.starting.pop((attach, call), None)
        self.changed.set()
        self.changed = asyncio.Event()

    @staticmethod
    def remember(table: dict[str, Account | None], name: str, account: Account | None) -> None:
        """Set a row as the newest one; the oldest goes when there are too many."""
        table.pop(name, None)
        if len(table) >= MAX_TURNS:
            table.pop(next(iter(table)))
        table[name] = account

    # -- the model requests --------------------------------------------------------------------

    def is_app_server(self, headers: list[tuple[bytes, bytes]]) -> bool:
        """Whether a request has the credential of this node's app-server."""
        given = dict(headers).get(CREDENTIAL_KEY)
        if given is None:
            return False
        try:
            line = CREDENTIAL_LINE.fullmatch(self.file.read_text(encoding="ascii"))
        except (OSError, ValueError):
            return False
        return line is not None and hmac.compare_digest(line[1].encode("ascii"), given)

    @staticmethod
    def told(headers: list[tuple[bytes, bytes]]) -> dict[str, Any]:
        """What Codex says of a request's turn; empty when it says nothing that can be read."""
        try:
            told = json.loads(dict(headers).get(TURN_METADATA, b""))
        except (ValueError, RecursionError):
            return {}
        return told if isinstance(told, dict) else {}

    def awaited(self, threads: tuple[object, ...]) -> float:
        """Until when a start on one of these threads may still be answered; 0 without one."""
        return max((end for thread, end in self.starting.values() if thread in threads), default=0)

    async def account(self, headers: list[tuple[bytes, bytes]]) -> Account | None:
        """The account that began the turn of an app-server's request; None when the gate saw none.

        The request may come before the answer that names its turn. It waits for that while a start
        on its own thread has no answer yet, and only then.

        Args:
            headers: The request's headers, names in lower case; `is_app_server` said yes.
        """
        told = self.told(headers)
        names = (told.get("root_turn_id"), told.get("turn_id"))  # a sub-agent's root is not its own
        turn = next((name for name in names if isinstance(name, str) and name), None)
        if turn is None:
            return None
        thread = dict(headers).get(THREAD, b"").decode("latin-1")
        threads = (thread, told.get("parent_thread_id"))  # a review runs in a thread of its own
        loop = asyncio.get_running_loop()
        deadline, waited = loop.time() + START_WAIT_S, False
        while (
            turn not in self.turns and (end := min(deadline, self.awaited(threads))) > loop.time()
        ):
            waited = True
            with contextlib.suppress(TimeoutError):
                await asyncio.wait_for(self.changed.wait(), end - loop.time())
        account = self.turns.get(turn)
        if turn in self.turns or not waited:  # else its answer may still come
            self.remember(self.turns, turn, account)
        if thread:
            self.remember(self.threads, thread, account)
        return account

    def waiting(self, headers: list[tuple[bytes, bytes]]) -> Account | None:
        """Whose request of a thread waits, for a question about its place; it names no turn."""
        return self.threads.get(dict(headers).get(THREAD, b"").decode("latin-1"))
