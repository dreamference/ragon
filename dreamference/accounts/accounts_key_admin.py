"""`ragon-admin node signing-key`: the primary's signing-key rollover (ENTERPRISE_AUTH §6.2).

Every verb prints one JSON document with `--json` (what the Admin API's actions wrap) and exits 0,
1 for a refusal and 2 for a misuse. A refusal names its reason; nothing here prints a key.
"""

import argparse
import json
import sys
from typing import Any, Final

from dreamference.accounts.accounts_key_set import Members
from dreamference.accounts.accounts_key_set_error import KeySetError
from dreamference.accounts.accounts_store import AccountsStore

COMMAND: Final[str] = "signing-key"
VERB_ROTATE: Final[str] = "rotate"
VERB_RETIRE: Final[str] = "rotate-and-retire"
VERB_AUTO: Final[str] = "auto"
OFF: Final[str] = "off"
VERBS: Final[tuple[str, ...]] = ("status", "rotate", "rotate-and-retire", "auto")


class AccountsKeyAdmin:
    """Parser and runner of the rollover commands."""

    @classmethod
    def add_parser(
        cls, node_subparsers: "argparse._SubParsersAction[argparse.ArgumentParser]"
    ) -> None:
        """Adds `signing-key` and its verbs under `ragon-admin node`."""
        top = node_subparsers.add_parser(COMMAND, help="The primary's token signing-key rollover")
        sub = top.add_subparsers(dest="key_command")
        sub.add_parser("status", help="Current, next and retiring key ids and times")
        rotate = sub.add_parser(
            "rotate",
            help="Rotate now: list a new key; it signs an hour later (no waiting is skipped)",
        )
        retire = sub.add_parser(
            "rotate-and-retire",
            help="Suspected compromise: a new key signs at once and every old key leaves the JWKS",
        )
        for verb in (rotate, retire):
            verb.add_argument(
                "--acknowledge-old-members",
                action="store_true",
                help="Go on although a paired member may not re-read the key set",
            )
        auto = sub.add_parser(
            "auto", help="The automatic rollover interval, 30 to 365 days, or off"
        )
        auto.add_argument("days", help="30..365, or `off`")
        auto.add_argument("--reason", default="", help="Why, when it is switched off (audited)")
        for parser in (top, *sub.choices.values()):
            parser.add_argument("--json", action="store_true", help="Print one JSON document")

    @staticmethod
    def say(text: str) -> None:
        """One line on stdout."""
        sys.stdout.write(text + "\n")

    @classmethod
    def paired_members(cls) -> list[tuple[str, str | None]]:
        """The paired members and the release each one advertises (None: not on the network)."""
        from dreamference.node.node_browser import NodeBrowser
        from dreamference.node.node_pairing import NodePairing

        try:
            seen = {str(entry.get("node")): entry.get("version") for entry in NodeBrowser.browse()}
        except OSError:
            seen = {}
        return [
            (str(record.get("name")), seen.get(str(record.get("node"))) or None)
            for record in NodePairing.paired()
        ]

    @classmethod
    def keyset(cls, members: Members | None = None) -> Any:  # noqa: ANN401
        """The key set beside the account store."""
        from dreamference.accounts.accounts_jwt import KEY_FILE
        from dreamference.accounts.accounts_key_set import AccountsKeySet

        return AccountsKeySet(
            AccountsStore.default_path().parent / KEY_FILE,
            members=members or cls.paired_members,
            journal=AccountsStore._journal,
        )

    @classmethod
    def run(cls, args: argparse.Namespace, keyset: Any = None) -> int:  # noqa: ANN401
        """Runs one verb; `keyset` is a test's."""
        from dreamference.node.node_settings import NodeSettings

        verb = getattr(args, "key_command", None)
        if verb not in VERBS:
            cls.say("❌ Say what to do: " + ", ".join(VERBS))
            return 2
        if keyset is None and NodeSettings.pinned_primary():
            cls.say("❌ This node is a secondary: the signing key lives on the primary.")
            return 1
        keyset = keyset or cls.keyset()
        try:
            if verb == VERB_ROTATE:
                result = keyset.rotate_now(getattr(args, "acknowledge_old_members", False))
            elif verb == VERB_RETIRE:
                result = keyset.rotate_and_retire_now(
                    getattr(args, "acknowledge_old_members", False)
                )
            elif verb == VERB_AUTO:
                off = args.days.lower() == OFF
                result = keyset.set_auto(None if off else int(args.days), args.reason)
            else:
                result = keyset.status()
        except (KeySetError, ValueError) as error:
            cls.say(json.dumps({"error": str(error)}) if args.json else f"❌ {error}")
            return 1
        cls.say(json.dumps(result, sort_keys=True) if args.json else cls.describe(result))
        return 0

    @classmethod
    def describe(cls, status: dict[str, Any]) -> str:
        """The status as lines a person reads."""
        lines = [f"current   {status['current']['kid']}"]
        if status["next"]:
            lines.append(
                f"next      {status['next']['kid']}  signs at {int(status['next']['signs_at'])}"
            )
        if status["retiring"]:
            lines.append(
                f"retiring  {status['retiring']['kid']}  deleted at {int(status['retiring']['deleted_at'])}"
            )
        auto = status["auto_days"]
        lines.append(
            f"automatic every {auto} days"
            if auto
            else f"automatic off ({status['auto_off_reason']})"
        )
        return "\n".join(lines)
