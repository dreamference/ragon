"""The primary's ticket for the root helper's §6.2 verbs (specs/DREAMFERENCE_RAGON_ADMIN_UI.md §6.2 rule 2).

A ticket is six lines (the version, job id, node id, verb, the SHA-256 of the exact arguments,
the expiry as epoch seconds) signed with the primary's `admin-ticket` SSH key under the
namespace `ragon-admin-ticket`, passed to the helper on standard input: the body, then the
armoured signature, then (for `overlay-client`) the CA. The helper checks the signature against
the key pinned at install, every field, and burns the job id in its root-owned used-ids file;
this module only issues the ticket and builds the call. The primary issues one only for a job
it started after the admin's confirm (and the step-up where §3.5 asks for it): that decision is
the caller's.
"""

import hashlib
import os
import re
import shutil
import subprocess
import tempfile
import time
from collections.abc import Callable, Sequence
from pathlib import Path
from typing import Final

from dreamference.admin.root_ticket_error import RootTicketError
from dreamference.vllm_server.host_root_helper import HELPER_PATH, TICKET_VERBS

LINE_BREAK: Final[str] = "\n"
NUL: Final[str] = "\0"
NAMESPACE: Final[str] = "ragon-admin-ticket"
MAGIC: Final[str] = "ragon-admin-ticket v1"
WINDOWS_OS: Final[str] = "nt"
GIT_OPENSSH_KEYGEN: Final[str] = r"C:\Program Files\Git\usr\bin\ssh-keygen.exe"
# The longest life the helper takes, by its own clock.
LIFETIME_S: Final[int] = 600
# What a ticket's default life leaves for a node whose clock is behind the signer's.
CLOCK_SKEW_S: Final[int] = 60
SIGN_TIMEOUT_S: Final[float] = 30.0
CALL_TIMEOUT_S: Final[float] = 600.0
JOB_ID: Final[re.Pattern[str]] = re.compile(r"[A-Za-z0-9_-]{1,64}")
NODE_ID: Final[re.Pattern[str]] = re.compile(r"[A-Za-z0-9][A-Za-z0-9-]{0,63}")


class RootTicket:
    """Issues tickets and builds the call to the root helper."""

    @staticmethod
    def keygen_executable() -> str:
        """Return the `ssh-keygen` binary, preferring Git's OpenSSH on Windows.

        Returns:
            str: Executable name or path for `ssh-keygen`.
        """
        if os.name == WINDOWS_OS:
            git_tool = shutil.which(GIT_OPENSSH_KEYGEN)
            if git_tool is not None:
                return git_tool
        return "ssh-keygen"

    @classmethod
    def args_hash(cls, args: Sequence[str]) -> str:
        """Return the SHA-256 the ticket carries: each argument followed by a NUL byte.

        The helper computes the same over its own arguments (a printf of each plus a NUL).

        Args:
            args: The arguments after the verb, exactly as the helper will receive them.

        Returns:
            str: The hex digest.

        Raises:
            RootTicketError: No argument, or one that is empty or holds a line break or NUL.
        """
        if not args or any(not a or LINE_BREAK in a or NUL in a for a in args):
            raise RootTicketError("args")
        return hashlib.sha256(b"".join(a.encode("utf-8") + b"\0" for a in args)).hexdigest()

    @classmethod
    def ca_digest(cls, ca_pem: str) -> str:
        """Return the SHA-256 `overlay-client install` names for a CA: its text with one final newline.

        Args:
            ca_pem: The CA certificate in PEM.

        Returns:
            str: The hex digest of what `ticket_input` sends.
        """
        return hashlib.sha256(cls.payload_text(ca_pem).encode("utf-8")).hexdigest()

    @classmethod
    def payload_text(cls, payload: str) -> str:
        """Return a payload as the helper stores it: no trailing blank lines, one final newline."""
        return payload.rstrip("\n") + "\n" if payload else ""

    @classmethod
    def body(cls, job_id: str, node_id: str, verb: str, args: Sequence[str], expires: int) -> str:
        """Return the text that is signed.

        Args:
            job_id: The job the primary started; the helper accepts each id once.
            node_id: The node the ticket is for.
            verb: A verb of `TICKET_VERBS`.
            args: The arguments after the verb.
            expires: Epoch seconds, at most `LIFETIME_S` ahead when the helper checks.

        Returns:
            str: Six lines.

        Raises:
            RootTicketError: A field the helper would refuse.
        """
        if not JOB_ID.fullmatch(job_id):
            raise RootTicketError("job_id")
        if not NODE_ID.fullmatch(node_id):
            raise RootTicketError("node_id")
        if verb not in TICKET_VERBS:
            raise RootTicketError("verb", verb=verb)
        return (
            f"{MAGIC}\njob: {job_id}\nnode: {node_id}\nverb: {verb}\n"
            f"args: {cls.args_hash(args)}\nexpires: {int(expires)}\n"
        )

    @classmethod
    def issue(  # noqa: PLR0913 - one per field of the ticket
        cls,
        key_file: str,
        job_id: str,
        node_id: str,
        verb: str,
        args: Sequence[str],
        now: float | None = None,
        lifetime_s: int = LIFETIME_S - CLOCK_SKEW_S,
    ) -> str:
        """Sign a ticket with the primary's `admin-ticket` key (`ssh-keygen -Y sign`).

        Args:
            key_file: The private key file (mode 0600), never read by this process.
            job_id: The job the primary started after the confirm.
            node_id: The node the verb runs on.
            verb: A verb of `TICKET_VERBS`.
            args: The arguments after the verb, as the helper receives them.
            now: Epoch seconds; the clock when None.
            lifetime_s: Seconds until expiry, at most `LIFETIME_S`.

        Returns:
            str: The body and its signature, ready for the helper's standard input.

        Raises:
            RootTicketError: A field the helper would refuse, or a key that cannot sign.
        """
        if not 0 < lifetime_s <= LIFETIME_S:
            raise RootTicketError("lifetime")
        expires = int((time.time() if now is None else now) + lifetime_s)
        body = cls.body(job_id, node_id, verb, args, expires)
        with tempfile.TemporaryDirectory(prefix="ragon-ticket-") as work:
            target = Path(work) / "ticket"
            target.write_text(body, encoding="utf-8", newline="\n")
            try:
                result = subprocess.run(
                    [
                        cls.keygen_executable(),
                        "-Y",
                        "sign",
                        "-f",
                        key_file,
                        "-n",
                        NAMESPACE,
                        str(target),
                    ],
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    timeout=SIGN_TIMEOUT_S,
                    check=False,
                )
                signature = Path(f"{target}.sig").read_text(encoding="utf-8")
            except (OSError, subprocess.SubprocessError) as error:
                raise RootTicketError("key_unreadable") from error
            if result.returncode != 0:
                raise RootTicketError("key_unreadable")
        return body + signature

    @classmethod
    def command(cls, verb: str, args: Sequence[str], helper_path: str = HELPER_PATH) -> list[str]:
        """Return the argument list that runs a verb through sudo, without a password.

        Args:
            verb: The helper verb.
            args: Its arguments.
            helper_path: The helper's path.

        Returns:
            list[str]: `sudo -n <helper> <verb> <args...>`; the shown "exact verb and arguments".
        """
        return ["sudo", "-n", helper_path, verb, *args]

    @classmethod
    def call(
        cls,
        verb: str,
        args: Sequence[str],
        ticket: str = "",
        payload: str = "",
        helper_path: str = HELPER_PATH,
        run: Callable[..., subprocess.CompletedProcess[str]] = subprocess.run,
    ) -> subprocess.CompletedProcess[str]:
        """Run a verb through the helper with its ticket (and payload) on standard input.

        Args:
            verb: The helper verb.
            args: Its arguments.
            ticket: What `issue` returned; empty for `emergency-check`, whose code goes in `payload`.
            payload: The CA for `overlay-client`, the code for `emergency-check`.
            helper_path: The helper's path.
            run: The transport; `subprocess.run`, replaced by a test.

        Returns:
            subprocess.CompletedProcess[str]: The helper's result; its exit code is the verdict.
        """
        return run(
            cls.command(verb, args, helper_path),
            input=ticket + cls.payload_text(payload) if ticket else payload,
            capture_output=True,
            text=True,
            timeout=CALL_TIMEOUT_S,
            check=False,
        )
