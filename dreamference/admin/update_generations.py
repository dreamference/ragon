"""What `update.rollback` does on a machine that keeps whole versions (spec UPDATE_ROLLBACK §5, "Admin").

`ragon-rescue` owns the record and does the rollback. This module only asks it what it offers, checks
the confirmation of an administrator against that, starts it through the root helper and reads how it
ended. Without a record the machine never set the feature up, and the older restore of
`AdminUpdatePowerActions` stays.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import time
from collections.abc import Mapping, Sequence
from pathlib import Path
from typing import Any, ClassVar, Final

WINDOWS: Final[str] = "win32"
MACOS: Final[str] = "darwin"
RECORD: Final[str] = "record.json"
VERB: Final[str] = "update-rollback"
STABLE: Final[str] = "stable"
UNKNOWN: Final[str] = "unknown"
# The offer reads the record; the check reads every file of the previous version.
OFFER_TIMEOUT_S: Final[int] = 30
CHECK_TIMEOUT_S: Final[int] = 10 * 60

CONFIRMATION_REQUIRED: Final[str] = "confirmation_required"
STALE_CONFIRMATION: Final[str] = "stale_confirmation"
ROLLBACK_DISABLED: Final[str] = "rollback_disabled"
NO_ANSWER: Final[str] = "no_answer"
# Longer than the stops, the health checks and one way back together: each may take ten minutes.
ANSWER_LIMIT_S: Final[int] = 3600
ANSWER_EVERY_S: Final[float] = 2.0
CONFLICT: Final[str] = "conflict"
UNAVAILABLE: Final[str] = "unavailable"
MANUAL: Final[str] = "manual"
# The refusals a node passes on when another node asked it.
CODES: Final[tuple[str, ...]] = (CONFIRMATION_REQUIRED, STALE_CONFIRMATION, ROLLBACK_DISABLED)

TEXT: Final[dict[str, str]] = {
    CONFIRMATION_REQUIRED: "Going back to the previous version needs a confirmation that names both"
    " versions. Nothing was changed.",
    STALE_CONFIRMATION: "The confirmation does not fit this node and its two versions any more."
    " Check again. Nothing was changed.",
    ROLLBACK_DISABLED: "Update rollback was switched off on this node, so it does not go back."
    " Nothing was changed.",
    CONFLICT: "An update or a rollback of this node is not finished. Nothing was changed.",
    UNAVAILABLE: "This node cannot tell which versions it keeps. Nothing was changed.",
}
Refusal = tuple[str, str]


class UpdateGenerations:
    """Reads what `ragon-rescue` offers and asks it for one rollback."""

    # A test points these at its own folder; the product never changes them.
    STATE_DIR: ClassVar[Path | None] = None
    RESCUE: ClassVar[Path | None] = None

    @classmethod
    def state_dir(cls) -> Path:
        """The folder of the records, as `Folders` in ragon-rs/update-rollback/src/platform.rs."""
        if cls.STATE_DIR is not None:
            return cls.STATE_DIR
        if sys.platform == WINDOWS:
            return Path(os.environ.get("ProgramData", r"C:\ProgramData")) / "Ragon-Update"  # noqa: SIM112
        if sys.platform == MACOS:
            return Path("/Library/Application Support/Ragon Update")
        return Path("/var/lib/ragon-update")

    @classmethod
    def rescue(cls) -> Path:
        """The fixed path of `ragon-rescue`, which no update moves."""
        if cls.RESCUE is not None:
            return cls.RESCUE
        if sys.platform == WINDOWS:
            programs = Path(os.environ.get("ProgramFiles", r"C:\Program Files"))  # noqa: SIM112
            return programs / "Ragon-Generations" / "ragon-rescue.exe"
        return Path("/usr/local/lib/ragon-generations/ragon-rescue")

    @classmethod
    def _selector(cls) -> list[str] | None:
        """How to name this installation to `ragon-rescue`; None when no record of it exists.

        Raises:
            OSError: The folder may hold a record, and this user may not look.
        """
        state = cls.state_dir()
        if cls._exists(state / RECORD):
            return []
        own = str(os.getuid()) if hasattr(os, "getuid") else ""
        return [f"--user={own}"] if own and cls._exists(state / own / RECORD) else None

    @staticmethod
    def _exists(path: Path) -> bool:
        try:
            path.lstat()
        except (FileNotFoundError, NotADirectoryError):
            return False
        return True

    @classmethod
    def _ask(cls, args: Sequence[str], timeout: int) -> dict[str, Any]:
        """What `ragon-rescue` answers in JSON; an empty answer for everything else."""
        try:
            answer = subprocess.run(
                [str(cls.rescue()), *args, *(cls._selector() or [])],
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=timeout,
                check=False,
            )
            parsed = json.loads(answer.stdout)
        except (OSError, ValueError, subprocess.SubprocessError):
            return {}
        return parsed if isinstance(parsed, dict) else {}

    @classmethod
    def offer(cls) -> dict[str, Any] | None:
        """What a rollback of this node would do.

        Returns:
            Optional[dict[str, Any]]: None when the feature was never set up here. Else the answer of
                `ragon-rescue --offer`; its `state` is "unknown" when there is none, so that nothing
                is restored on a machine whose record cannot be read.
        """
        try:
            if cls._selector() is None:
                return None
        except OSError:
            return {"state": UNKNOWN}
        offer = cls._ask(["--offer"], OFFER_TIMEOUT_S)
        return offer if isinstance(offer.get("state"), str) else {"state": UNKNOWN}

    @staticmethod
    def _generation(offer: Mapping[str, Any], name: str) -> str:
        found = offer.get(name)
        given = found.get("id") if isinstance(found, Mapping) else None
        return given if isinstance(given, str) else ""

    @classmethod
    def refusal(cls, inputs: Mapping[str, Any], targets: Sequence[str], own: str) -> Refusal | None:
        """Why this node does not take the request, before anything changes.

        Args:
            inputs: The request; `installed` and `previous` name the confirmed versions.
            targets: The nodes it would go back on, in their order.
            own: This node.

        Returns:
            Optional[tuple[str, str]]: A code and a sentence; None when it may go on.
        """
        confirmed = [str(inputs.get(name) or "") for name in ("installed", "previous")]
        offer = cls.offer() if own in targets or any(confirmed) else None
        if offer is None:
            # A confirmation names kept versions, so it never stands for the older restore.
            return cls._refuse(STALE_CONFIRMATION) if any(confirmed) else None
        code = cls._code(offer, confirmed, list(targets) == [own])
        return None if code is None else cls._refuse(code)

    @classmethod
    def _code(cls, offer: Mapping[str, Any], confirmed: list[str], alone: bool) -> str | None:
        if offer.get("enabled") is False:
            return ROLLBACK_DISABLED
        if offer.get("enabled") is not True or offer["state"] in (UNKNOWN, "none", "repair"):
            return UNAVAILABLE
        if offer["state"] != STABLE:
            return CONFLICT
        if not all(confirmed):
            return CONFIRMATION_REQUIRED
        kept = [cls._generation(offer, name) for name in ("installed", "previous")]
        return None if alone and confirmed == kept else STALE_CONFIRMATION

    @staticmethod
    def _refuse(code: str) -> Refusal:
        return code, TEXT[code]

    @classmethod
    def command(cls) -> str:
        """What an administrator types on the node; it asks before it goes back."""
        try:
            named = cls._selector() or []
        except OSError:
            named = []
        args = " ".join(["--rollback", *named])
        if sys.platform == WINDOWS:
            return f'& "{cls.rescue()}" {args}'
        return f"sudo {cls.rescue()} {args}"

    @classmethod
    def helper_can(cls, root_helper: Mapping[str, Any]) -> bool:
        """Whether the installed root helper takes the verb, so that a button can do it.

        The verb goes back the machine's own installation, never the one of a single user.
        """
        try:
            if cls._selector() != []:
                return False
        except OSError:
            return False
        verbs = root_helper.get("verbs")
        if root_helper.get("works") is not True or not isinstance(verbs, list) or VERB not in verbs:
            return False
        from dreamference.node.move_primary import MovePrimary

        return os.access(MovePrimary.paths()["ticketKey"], os.R_OK)

    @classmethod
    def for_page(cls, root_helper: Mapping[str, Any]) -> dict[str, Any] | None:
        """`host.check`'s `rollback`: the offer, whether the button can do it, and the command."""
        offer = cls.offer()
        if offer is None:
            return None
        return {**offer, "button": cls.helper_can(root_helper), "command": cls.command()}

    @classmethod
    def answer(cls, job: str) -> dict[str, Any] | None:
        """How the rollback that this Admin job asked for ended; None as long as nothing says so."""
        found = cls._ask([f"--answer={job}"], OFFER_TIMEOUT_S)
        if found.get("ended") is not True:
            return None
        # A version that fails its health check may stay installed: `done` does not say what changed.
        # `ragon-rescue` answers null where it does not know, and then the job does not say either.
        changed = found.get("changed")
        fields = {"changed": changed} if isinstance(changed, bool) else {}
        return cls._result(
            found.get("done") is True, str(found.get("line") or TEXT[UNAVAILABLE]), **fields
        )

    @classmethod
    def no_answer(cls) -> dict[str, Any]:
        """The end of a job that waited in vain: nobody knows which version runs, so it is no success."""
        status = cls.command().replace("--rollback", "--status")
        line = (
            f"There was no answer about this rollback within {ANSWER_LIMIT_S // 60} minutes, so it is not"
            f" known which version is installed. Look on the node: {status}"
        )
        return {**cls._result(False, line), "refused": NO_ANSWER}

    @staticmethod
    def _result(ok: bool, line: str, **fields: bool) -> dict[str, Any]:
        return {"ok": ok, "summary": line, "fields": fields}

    @classmethod
    def wait(cls, job: str) -> dict[str, Any]:
        """Waits in the job itself.

        The rollback deletes the version that this process runs from, so nothing here may import a
        module for the first time.
        """
        until = time.monotonic() + ANSWER_LIMIT_S
        while (answer := cls.answer(job)) is None:
            if time.monotonic() >= until:
                return cls.no_answer()
            time.sleep(ANSWER_EVERY_S)
        return answer

    @classmethod
    def late_end(cls, record: Mapping[str, Any], age_s: float) -> dict[str, Any] | None:
        """For a job whose process is gone, because this node restarted during the rollback.

        Args:
            record: The open record of a job that asked for a kept version.
            age_s: The seconds since the job started.

        Returns:
            Optional[dict[str, Any]]: The job's result; None while an answer may still come.
        """
        answer = cls.answer(str(record["id"]))
        if answer is None and age_s >= ANSWER_LIMIT_S:
            return cls.no_answer()
        return answer

    @classmethod
    def why_not(cls) -> str | None:
        """The reason of the full check, which reads every file of the previous version."""
        check = cls._ask(["--rollback", "--check", "--json"], CHECK_TIMEOUT_S)
        if check.get("possible") is True:
            return None
        return str(check.get("reason") or TEXT[UNAVAILABLE])
