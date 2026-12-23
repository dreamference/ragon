"""`ragon-admin peer`: this node as a paired node sees it."""

import argparse
import json
from typing import Final

PEER_COMMAND: Final[str] = "peer"
INFO: Final[str] = "info"
NIGHT_STATUS: Final[str] = "night-status"
JOB_LIST: Final[str] = "job-list"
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
        status = commands.add_parser(
            NIGHT_STATUS, help="Print what this node tells a paired node about a night task"
        )
        status.add_argument("id", help="The task's id")
        commands.add_parser(
            JOB_LIST,
            help="Print what this node tells a paired node about its jobs, one JSON line each",
        )
        return parser

    @classmethod
    def run(cls, args: argparse.Namespace) -> int:
        """Runs one `peer` subcommand.

        Args:
            args: The parsed arguments.

        Returns:
            int: The exit code.
        """
        command = getattr(args, "peer_command", None)
        if command == NIGHT_STATUS:
            from dreamference.night_shift.night_shift_remote import NightShiftRemote

            return NightShiftRemote.serve(NIGHT_STATUS, [args.id])
        if command == JOB_LIST:
            from dreamference.node.node_serve import NodeServe

            for row in NodeServe.job_rows():
                print(json.dumps(row))
            return 0
        if command != INFO:
            print("usage: ragon-admin peer {info,night-status <id>,job-list}")
            return USAGE_EXIT
        from dreamference.node.node_serve import NodeServe

        print(json.dumps(NodeServe.info()))
        return 0
