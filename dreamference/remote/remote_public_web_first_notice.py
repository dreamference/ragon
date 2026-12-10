"""The notice before the page is first opened, and the typed confirmation it asks for (PW-54, PW-67).

`ragon-admin web public enable` prints `text` and asks the admin to type `CONFIRMATION`. The answer
is read from a terminal only: a pipe, a closed input or any other line is a refusal, so a script
(or an agent) cannot confirm for the admin. The acceptance is a file of the node, written only after
the exact phrase was typed, holding the hash of the notice that was shown; `ragon web` does not open
the listener without it (`ragon-rs/web/src/public_wiring.rs`), and a change of the notice's text asks
again.
"""

import hashlib
import os
import sys
import tempfile
from collections.abc import Callable
from pathlib import Path
from typing import Final

RISK_PARAGRAPH: Final[str] = (
    "With password-only sign-in and nothing refused from the internet, anyone who learns or guesses "
    "one admin's password from anywhere on the internet gets the admin pages and Full Access on the "
    "node (arbitrary commands as the node's user, the user's files and connected Apps). The only "
    "guards are the password length, the rate limits and lockout of §8, the logging, and the hard "
    "security review gate row; there is no second factor."
)
CERTIFICATE_RISK: Final[str] = (
    "An expired certificate keeps serving: every visitor's browser warns, a returning visitor cannot "
    "click through because of HSTS, and nothing forces a lapsed renewal to be fixed."
)
CONFIRMATION: Final[str] = "I accept this risk"
ACCEPTED_FILE: Final[str] = "~/.config/dreamference/web-public-accepted"
ACCEPTED_PREFIX: Final[str] = "accepted "
FILE_MODE: Final[int] = 0o600
MAX_BYTES: Final[int] = 256


def _is_terminal() -> bool:
    return sys.stdin.isatty()


def _ask(prompt: str) -> str:
    return input(prompt)


class PublicWebFirstNotice:
    """What is shown, the check of the typed phrase, and the record that it was typed."""

    def __init__(
        self,
        path: Path | None = None,
        ask: Callable[[str], str] = _ask,
        is_terminal: Callable[[], bool] = _is_terminal,
        show: Callable[[str], None] = print,
    ) -> None:
        """`ask`, `is_terminal` and `show` are the seams the tests replace."""
        self._show = show
        self.path: Path = (path or Path(ACCEPTED_FILE)).expanduser()
        self._ask = ask
        self._is_terminal = is_terminal

    @staticmethod
    def text(name: str, *, staging: bool) -> str:
        """The notice: what the page exposes, the risk paragraph word for word, who sees what."""
        authority = "the authority's staging service" if staging else "the certificate authority"
        return "\n".join(
            [
                f"You are about to put the Ragon page of this node on the internet as {name}.",
                "",
                "It exposes, to anyone who knows or guesses the address and a password:",
                "  - the sign-in page,",
                "  - the node's chat and work threads,",
                "  - the admin pages and Full Access.",
                "",
                RISK_PARAGRAPH,
                "",
                CERTIFICATE_RISK,
                "",
                "Who sees what:",
                "  - The relay box sees the connection (time, source address, bytes each way, "
                "duration) and the TLS server name, and nothing inside it.",
                f"  - The project and {authority} see only the name's DNS queries and the "
                "certificate request; the project sees no password, thread or file.",
                "",
                "While the page is on, the admin banner of the page repeats this notice. "
                "`/airgapped on` closes the page at once and it stays closed until you enable it again.",
            ]
        )

    @classmethod
    def digest(cls) -> str:
        """The hash of the risk paragraph and the certificate warning, which the acceptance records."""
        both = RISK_PARAGRAPH + "\n" + CERTIFICATE_RISK
        return hashlib.sha256(both.encode("utf-8")).hexdigest()

    def accepted(self) -> bool:
        """True when the node holds an acceptance of this notice's paragraph."""
        try:
            meta = self.path.lstat()
            if not self.path.is_file() or self.path.is_symlink() or meta.st_size > MAX_BYTES:
                return False
            return self.path.read_text(encoding="utf-8").strip() == ACCEPTED_PREFIX + self.digest()
        except OSError:
            return False

    def confirm(self, name: str, *, staging: bool) -> bool:
        """Shows the notice when not yet accepted and asks for the phrase; True when accepted."""
        if self.accepted():
            return True
        self._show(self.text(name, staging=staging))
        if not self._is_terminal():
            self._show("The notice needs a typed confirmation at a terminal; the page stays off.")
            return False
        try:
            typed = self._ask(f"\nType exactly “{CONFIRMATION}” to continue: ")
        except (EOFError, OSError):
            return False
        if typed.strip() != CONFIRMATION:
            self._show("Not confirmed; the page stays off.")
            return False
        self._record()
        return True

    def _record(self) -> None:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        handle, temporary = tempfile.mkstemp(dir=self.path.parent, prefix=".web-public-accepted-")
        try:
            os.fchmod(handle, FILE_MODE)
            with os.fdopen(handle, "w", encoding="utf-8") as stream:
                stream.write(ACCEPTED_PREFIX + self.digest() + "\n")
            Path(temporary).replace(self.path)
        except OSError:
            Path(temporary).unlink(missing_ok=True)
            raise
