"""`ragon-admin node emergency-code` and `ragon-admin node emergency` (spec RQ-25.3, row A31).

`emergency-code` must run with the real `sudo` at the node: it mints the one-time code the
secondary's emergency page asks for. `emergency status|restart|promote --json` is what the node's
own `ragon web` runs for that page; restart and promote read `{"code", "passphrase"}` as JSON on
standard input, never as arguments.
"""

import argparse
import json
import sys
from typing import Final

from dreamference.node.emergency import BODY_CAP, MESSAGES, STATUS, VERBS, Emergency

CODE_COMMAND: Final[str] = "emergency-code"
PAGE_COMMAND: Final[str] = "emergency"


class EmergencyCommand:
    """The two emergency commands under `ragon-admin node`."""

    @classmethod
    def add_parser(cls, node_subparsers: argparse._SubParsersAction) -> None:
        """Add `emergency-code` and `emergency <verb> --json` to the `node` group.

        Args:
            node_subparsers: The `node` group's subparsers.
        """
        node_subparsers.add_parser(
            CODE_COMMAND,
            help="Make a one-time code for this secondary's emergency page (run with sudo at the node)",
        )
        page = node_subparsers.add_parser(
            PAGE_COMMAND,
            help="The emergency page's actions (run by the node's own web server; secrets on standard input)",
        )
        page.add_argument("emergency_verb", choices=VERBS, help="The emergency action to run")
        page.add_argument("--json", action="store_true", help="Answer as JSON")

    @classmethod
    def handles(cls, node_command: str | None) -> bool:
        """Whether `node <node_command>` is one of the emergency commands."""
        return node_command in (CODE_COMMAND, PAGE_COMMAND)

    @classmethod
    def run(cls, args: argparse.Namespace, emergency: Emergency | None = None) -> int:
        """Run one emergency command.

        Returns:
            int: 0 done, 1 refused.
        """
        emergency = emergency or Emergency()
        if args.node_command == CODE_COMMAND:
            try:
                code = emergency.mint()
            except PermissionError:
                print(MESSAGES["needs_sudo"])
                return 1
            print(MESSAGES["minted"])
            print(code)
            return 0
        verb = args.emergency_verb
        answer = emergency.answer(verb, "" if verb == STATUS else sys.stdin.read(BODY_CAP + 1))
        if getattr(args, "json", False):
            print(json.dumps(answer))
        else:
            print(answer.get("summary") or answer.get("error") or json.dumps(answer, indent=2))
        return 0 if answer.get("ok") else 1
