"""`ragon-admin monitor status|history`: the node's health, from `ragon-node-monitor`."""

import argparse
import json
import os
import pathlib
import subprocess
import sys
from typing import Final

from dreamference.cli.fleet_config import FleetConfig
from dreamference.runner.codex_branded_builder import INSTALL_DIR

MONITOR_COMMAND: Final[str] = "monitor"
MONITOR_BINARY: Final[str] = "ragon-node-monitor"
STATUS: Final[str] = "status"
HISTORY: Final[str] = "history"
RUN_TIMEOUT_SECONDS: Final[int] = 60
NOT_BUILT_EXIT: Final[int] = 1
FLEET: Final[str] = "fleet"
SHOW: Final[str] = "show"
CHECK: Final[str] = "check"
FLEET_FILE: Final[str] = "fleet.toml"
FLEET_LAST_GOOD: Final[str] = "fleet.last-good.toml"
USAGE_EXIT: Final[int] = 2
REFUSED_EXIT: Final[int] = 1
MAX_FILE_BYTES: Final[int] = 1 << 20


class MonitorCommand:
    """Runs the `monitor` group (the session monitor stays `ragon monitor`)."""

    @classmethod
    def add_parser(
        cls, subparsers: "argparse._SubParsersAction[argparse.ArgumentParser]"
    ) -> argparse.ArgumentParser:
        """Adds `monitor` and its subcommands.

        Args:
            subparsers: The top-level parser's subcommands.

        Returns:
            argparse.ArgumentParser: The group's parser.
        """
        parser = subparsers.add_parser(
            MONITOR_COMMAND, help="Show the node's health (forwards to ragon-node-monitor)"
        )
        commands = parser.add_subparsers(dest="monitor_command")
        status = commands.add_parser(STATUS, help="Show the node's state and its checks")
        status.add_argument("--json", action="store_true", help="Print the monitor's JSON as is")
        history = commands.add_parser(HISTORY, help="Print the stored series for a window")
        history.add_argument("--window", default="1h", help="30m, 6h, 2d or seconds (default 1h)")
        history.add_argument("--item", default=None, help="Only this item")
        fleet = commands.add_parser(FLEET, help="The fleet additions file (fleet.toml)")
        fleet_commands = fleet.add_subparsers(dest="fleet_command")
        show = fleet_commands.add_parser(SHOW, help="Show the additions in force")
        check = fleet_commands.add_parser(CHECK, help="Check the file strictly")
        for sub in (show, check):
            sub.add_argument("--file", default=None, help="Use this file instead")
            sub.add_argument("--nodes", default=None, help="Comma-separated paired node names")
            sub.add_argument("--clients", default=None, help="Comma-separated client names")
        return parser

    @classmethod
    def executable(cls) -> str | None:
        """Locates the installed `ragon-node-monitor`, beside `ragon`.

        Returns:
            str | None: Absolute path, or None when it has not been built.
        """
        path = pathlib.Path(INSTALL_DIR) / "bin" / MONITOR_BINARY
        return str(path) if path.is_file() and os.access(path, os.X_OK) else None

    @classmethod
    def run(cls, args: argparse.Namespace) -> int:
        """Runs one `monitor` subcommand.

        Args:
            args: The parsed arguments.

        Returns:
            int: The exit code (the binary's own for `status`).
        """
        sub = getattr(args, "monitor_command", None)
        if sub == FLEET:
            return cls.fleet(args)
        if sub == HISTORY:
            extra = ["--window", args.window] + (["--item", args.item] if args.item else [])
            return cls.forward([HISTORY, *extra])
        if sub != STATUS:
            print("usage: ragon-admin monitor status [--json] | history [--window W] [--item I]")
            return 2
        return cls.status(bool(args.json))

    @classmethod
    def config_file(cls, name: str) -> pathlib.Path:
        """Returns a file of `~/.config/dreamference/monitor/`.

        Args:
            name: The file name.

        Returns:
            pathlib.Path: The path.
        """
        return pathlib.Path.home() / ".config" / "dreamference" / "monitor" / name

    @classmethod
    def names(cls, text: str | None, default: list[str] | None) -> list[str] | None:
        """Reads a comma-separated names option.

        Args:
            text: The option, or None.
            default: Used when the option is absent.

        Returns:
            list[str] | None: The names.
        """
        return [name for name in text.split(",") if name] if text is not None else default

    @classmethod
    def paired_nodes(cls) -> list[str]:
        """Lists the paired nodes' ids from the pairing records.

        Returns:
            list[str]: Node ids (empty when none is paired).
        """
        from dreamference.node.node_pairing import NodePairing

        folder = NodePairing.nodes_dir()
        names: set[str] = set()
        for record in sorted(folder.glob("*.json")) if folder.is_dir() else []:
            names.add(record.stem)
            try:
                body = json.loads(record.read_text(encoding="utf-8"))
            except (OSError, ValueError):
                continue
            names.update(
                str(body[key]) for key in ("name", "node") if isinstance(body, dict) and key in body
            )
        return sorted(names)

    @classmethod
    def keep_last_good(cls, path: pathlib.Path, text: str) -> None:
        """Copies a file that passed the check to the last-good name, atomically.

        Args:
            path: The checked file.
            text: Its text.
        """
        kept = path.with_name(FLEET_LAST_GOOD)
        if kept.is_file() and kept.read_text(encoding="utf-8") == text:
            return
        temp = kept.with_suffix(".tmp")
        temp.write_text(text, encoding="utf-8")
        temp.replace(kept)

    @classmethod
    def fleet(cls, args: argparse.Namespace) -> int:
        """Runs `monitor fleet show|check`, behind the switch `[monitor.fleet] enabled`.

        Args:
            args: The parsed arguments.

        Returns:
            int: 0 when the file is good or absent, 1 when refused, 2 for usage or the switch off.
        """
        sub = getattr(args, "fleet_command", None)
        if sub not in (SHOW, CHECK):
            print("usage: ragon-admin monitor fleet show | check [--file F] [--nodes A,B]")
            return USAGE_EXIT
        config = pathlib.Path.home() / ".config" / "dreamference" / "config.toml"
        if not (config.is_file() and FleetConfig.enabled(config.read_text(encoding="utf-8"))):
            print(
                "fleet monitoring is off: set `enabled = true` under [monitor.fleet] in config.toml"
            )
            return USAGE_EXIT
        nodes = cls.names(args.nodes, cls.paired_nodes())
        clients = cls.names(args.clients, None)
        path = pathlib.Path(args.file) if args.file else cls.config_file(FLEET_FILE)
        if not path.exists():
            print(f"no {path.name}: the defaults are in force")
            return 0
        try:
            if not path.is_file() or path.stat().st_size > MAX_FILE_BYTES:
                raise OSError("not a plain file, or too large")
            text = path.read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError):
            text = None
        parsed, errors = (
            FleetConfig.check_text(text, nodes, clients)
            if text is not None
            else (None, [(1, "the file cannot be read as UTF-8 text")])
        )
        if errors:
            for line, message in errors:
                print(f"❌ {path.name}:{line}: {message}", file=sys.stderr)
            print("the last good copy stays in force", file=sys.stderr)
            if sub == SHOW:
                kept = cls.config_file(FLEET_LAST_GOOD)
                text = kept.read_text(encoding="utf-8") if kept.is_file() else ""
                shown = (
                    FleetConfig.check_text(text, nodes, clients)[0] or FleetConfig.check_text("")[0]
                )
                print(json.dumps(shown, indent=2, sort_keys=True))
            return REFUSED_EXIT
        if not args.file:
            cls.keep_last_good(path, text or "")
        print(
            json.dumps(parsed, indent=2, sort_keys=True)
            if sub == SHOW
            else f"✅ {path.name} is good"
        )
        return 0

    @classmethod
    def status(cls, as_json: bool) -> int:
        """Forwards to `ragon-node-monitor status`.

        Args:
            as_json: Print the monitor's JSON unchanged.

        Returns:
            int: 0, the monitor's exit code, or 1 when it is not built.
        """
        return cls.forward([STATUS] + (["--json"] if as_json else []))

    @classmethod
    def forward(cls, arguments: list[str]) -> int:
        """Runs `ragon-node-monitor` with `arguments` and relays its output.

        Args:
            arguments: The monitor's own arguments, subcommand first.

        Returns:
            int: The monitor's exit code, or 1 when it is not built or did not run.
        """
        binary = cls.executable()
        if binary is None:
            print(
                f"❌ {MONITOR_BINARY} is not built. Run `ragon-admin codex build` "
                "(or update the node) to install it.",
                file=sys.stderr,
            )
            return NOT_BUILT_EXIT
        command = [binary, *arguments]
        try:
            done = subprocess.run(
                command, capture_output=True, text=True, timeout=RUN_TIMEOUT_SECONDS, check=False
            )
        except (OSError, subprocess.TimeoutExpired) as error:
            print(f"❌ {MONITOR_BINARY} did not run: {error}", file=sys.stderr)
            return 1
        sys.stdout.write(done.stdout)
        sys.stderr.write(done.stderr)
        return done.returncode
