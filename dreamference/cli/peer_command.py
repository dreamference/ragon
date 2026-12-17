"""`ragon-admin peer info`: this node as a paired node sees it."""

import argparse
import json
from typing import Final

PEER_COMMAND: Final[str] = "peer"
INFO: Final[str] = "info"
USAGE_EXIT: Final[int] = 2


class PeerCommand:
    """Runs the `peer` group: the reads one paired node asks of another."""

    @classmethod
    def add_parser(
        cls, subparsers: "argparse._SubParsersAction[argparse.ArgumentParser]"
    ) -> argparse.ArgumentParser:
        """Adds `peer` and its subcommands.

        Args:
            subparsers: The top-level parser's subcommands.

        Returns:
            argparse.ArgumentParser: The group's parser.
        """
        parser = subparsers.add_parser(PEER_COMMAND, help="What a paired node reads from this one")
        commands = parser.add_subparsers(dest="peer_command")
        commands.add_parser(INFO, help="Print what this node tells a paired node, as JSON")
        return parser

    @classmethod
    def run(cls, args: argparse.Namespace) -> int:
        """Runs one `peer` subcommand.

        Args:
            args: The parsed arguments.

        Returns:
            int: The exit code.
        """
        if getattr(args, "peer_command", None) != INFO:
            print("usage: ragon-admin peer info")
            return USAGE_EXIT
        from dreamference.node.node_serve import NodeServe

        print(json.dumps(NodeServe.info()))
        return 0
