"""`ragon-admin forge` (specs/DREAMFERENCE_RAGON_FORGEJO.md §7)."""

import argparse
import os
import sys
import time
from collections.abc import Callable
from pathlib import Path
from typing import Any, Final

from dreamference.config.ports import WEB_PORT
from dreamference.forge.forge_settings import (
    HTTP_PORT,
    OWNER,
    ROLE_RECORD,
    WEB_PATH,
    ForgeSettings,
)

# `forge status` gives an age in seconds below two minutes, in minutes below two hours.
SECONDS_SHOWN_BELOW: Final[int] = 120
MINUTES_SHOWN_BELOW: Final[int] = 7200
SECONDS_PER_MINUTE: Final[int] = 60
SECONDS_PER_HOUR: Final[int] = 3600
# The exit code of a command line that names no known subcommand.
USAGE_EXIT: Final[int] = 2
# `forge follow` on a machine that has no role yet, and on one whose forge is off.
FOLLOW_WAITS_EXIT: Final[int] = 3
FOLLOW_OFF_EXIT: Final[int] = 4
# `forge key`'s only subcommand.
KEY_ADD: Final[str] = "add"
USAGE: Final[str] = (
    "usage: ragon-admin forge {status,on,follow,off,move,promote,backup,restore,key,github-mirror,"
    "password,import,archive,mirrors}"
)


class ForgeCommand:
    """The parser and the dispatch of `ragon-admin forge`."""

    # The top-level command names this class parses and dispatches.
    COMMANDS: tuple[str, ...] = ("forge",)

    @classmethod
    def add_parser(cls, subparsers: "argparse._SubParsersAction[argparse.ArgumentParser]") -> None:
        """Add the `forge` command and its subcommands to `ragon-admin`'s parser.

        Args:
            subparsers: `ragon-admin`'s subparsers.
        """
        parser = subparsers.add_parser(
            "forge",
            help="The node's Forgejo forge: status, on/off, restore on another node, "
            "backups, keys, the GitHub mirror",
        )
        commands = parser.add_subparsers(dest="forge_command")
        commands.add_parser(
            "status",
            help="Role, repositories, mirror freshness, last backup, GitHub mirror, storage",
        )
        on = commands.add_parser("on", help="Set up the forge on the primary")
        on.add_argument(
            "--record",
            metavar="NODE",
            help="The node id of the forge of record, `here` for this node, or `unknown` "
            "(provisioning passes it)",
        )
        on.add_argument("--record-name", default="", help="The forge of record's host name")
        destination = on.add_mutually_exclusive_group()
        destination.add_argument("--backup-dir", type=Path, help="Existing dedicated backup folder")
        destination.add_argument(
            "--backup-node", help="One paired node to receive the nightly backup"
        )
        follow = commands.add_parser(
            "follow",
            help="Take a provisioning node's word on who holds the forge of record; a forge that is "
            "off stays off",
        )
        follow.add_argument("node", help="The node id of the forge of record")
        follow.add_argument("--name", default="", help="The forge of record's host name")
        commands.add_parser("off", help="Stop the forge and its advertisement; the data is kept")
        move = commands.add_parser("move", help="Disabled in primary-only mode")
        move.add_argument(
            "node", nargs="?", default=None, help="The paired node that becomes the record"
        )
        move.add_argument(
            "--back", action="store_true", help="Move the role back to the node it came from"
        )
        promote = commands.add_parser(
            "promote",
            help="Restore the newest backup on this node and make it the forge's only node",
        )
        promote.add_argument(
            "--yes", action="store_true", help="Restore without the question (unattended use)"
        )
        promote.add_argument("node", nargs="?", default=None, help="This node only")
        backup = commands.add_parser(
            "backup", help="Take a backup now and save it to one destination"
        )
        backup.add_argument("--scheduled", action="store_true", help=argparse.SUPPRESS)
        restore = commands.add_parser(
            "restore", help="Check that the newest backup restores, every ref"
        )
        restore.add_argument(
            "--check",
            action="store_true",
            required=True,
            help="Restore into a scratch folder and compare refs (nothing running is touched)",
        )
        key = commands.add_parser("key", help="SSH keys of the owner account")
        key_commands = key.add_subparsers(dest="key_command")
        key_add = key_commands.add_parser("add", help="Add a public key to the owner account")
        key_add.add_argument("file", help="The public key file")
        github = commands.add_parser(
            "github-mirror", help="This fleet's mirror of every branch to GitHub"
        )
        github_group = github.add_mutually_exclusive_group(required=True)
        github_group.add_argument(
            "--all-branches",
            action="store_true",
            help="Mirror every branch and tag, never deleting on GitHub",
        )
        github_group.add_argument("--off", action="store_true", help="Stop mirroring")
        github_group.add_argument("--run", action="store_true", help=argparse.SUPPRESS)
        github.add_argument("--account", default=None, help="The `gh` account whose login pushes")
        password = commands.add_parser(
            "password", help="Print the owner's password again (this node's terminal only)"
        )
        password.add_argument("--show", action="store_true", required=True)
        importer = commands.add_parser(
            "import", help="Import a GitHub repository's branches and tags"
        )
        importer.add_argument("source", help="The GitHub repository's URL")
        importer.add_argument(
            "name", help="owner/name on the forge (an organisation is created when missing)"
        )
        importer.add_argument(
            "--anonymity",
            choices=("full", "denylist", "off"),
            default="off",
            help="The push hook's check (default off)",
        )
        importer.add_argument(
            "--exempt", action="append", default=[], help="A path the check skips (repeatable)"
        )
        importer.add_argument(
            "--mirror", action="store_true", help="Mirror the forge's branches back to the source"
        )
        archive = commands.add_parser(
            "archive",
            help="Import git bundles into a private, archived repository that is never mirrored",
        )
        archive.add_argument("name", help="owner/name on the forge")
        archive.add_argument("bundles", nargs="+", help="Bundle files")
        mirrors = commands.add_parser("mirrors", help="Live mirrors are disabled")
        mirrors.add_argument(
            "mirrors_command",
            choices=("sync",),
            help="Disabled in primary-only mode",
        )
        run = commands.add_parser(
            "run", help="(The forge's unit) run the container in the foreground"
        )
        run.add_argument("--stop", action="store_true", help=argparse.SUPPRESS)
        commands.add_parser(
            "tick", help="(The forge's timer) storage budget, hooks and GitHub mirrors"
        )

    @classmethod
    def handlers(cls) -> dict[str, Callable[[argparse.Namespace], int]]:
        """Map each subcommand to the classmethod that runs it.

        Returns:
            dict[str, Callable[[argparse.Namespace], int]]: The handler of each subcommand.
        """
        return {
            "status": cls.run_status,
            "on": cls.run_on,
            "follow": cls.run_follow,
            "off": cls.run_off,
            "run": cls.run_run,
            "tick": cls.run_tick,
            "move": cls.run_move,
            "promote": cls.run_promote,
            "backup": cls.run_backup,
            "restore": cls.run_restore,
            "key": cls.run_key,
            "github-mirror": cls.run_github_mirror,
            "password": cls.run_password,
            "import": cls.run_import,
            "archive": cls.run_archive,
            "mirrors": cls.run_mirrors,
        }

    @classmethod
    def dispatch(cls, args: argparse.Namespace) -> int:
        """Run the subcommand the arguments name.

        Args:
            args: The parsed arguments.

        Returns:
            int: The exit code.
        """
        handler = cls.handlers().get(args.forge_command)
        if handler is None:
            return cls.usage()
        return handler(args)

    @classmethod
    def usage(cls) -> int:
        """Print the subcommands `ragon-admin forge` knows.

        Returns:
            int: The exit code of a command line without a known subcommand.
        """
        print(USAGE)
        return USAGE_EXIT

    @classmethod
    def run_status(cls, args: argparse.Namespace) -> int:
        """Print `forge status`'s report.

        Args:
            args: The parsed arguments (unused).

        Returns:
            int: The exit code, always 0.
        """
        print("\n".join(cls.status_lines()))
        return 0

    @classmethod
    def run_on(cls, args: argparse.Namespace) -> int:
        """Turn the forge on and set it up.

        Args:
            args: The parsed arguments (`record`, `record_name`).

        Returns:
            int: The exit code.
        """
        from dreamference.forge.forge_backup import ForgeBackup
        from dreamference.forge.forge_backup_question import ForgeBackupQuestion
        from dreamference.forge.forge_service import ForgeService

        folder = getattr(args, "backup_dir", None)
        node = getattr(args, "backup_node", None)
        if (folder is not None or node is not None) and not ForgeService.primary_refusal():
            try:
                ForgeBackup.configure(folder=folder, node=node)
            except (OSError, RuntimeError, ValueError) as error:
                print(f"❌ {error}")
                return 1
        else:
            ForgeBackupQuestion.ask()
        if getattr(args, "record", None) is not None:
            return ForgeService.on(record=(args.record, args.record_name))
        return ForgeService.on()

    @classmethod
    def run_follow(cls, args: argparse.Namespace) -> int:
        """Take a provisioning node's word on who holds the forge, unless it is off here.

        Args:
            args: The parsed arguments (`node`, `name`).

        Returns:
            int: 0 when the forge runs, 3 when it waits because nobody knows the record, 4 when it
            is off (the record's name is kept), 1 when it was refused or does not run.
        """
        from dreamference.forge.forge_service import OFF, WAITING, ForgeService

        ForgeService.last_outcome = ""
        done = ForgeService.setup(show_password=False, record=(args.node, args.name))
        special = {WAITING: FOLLOW_WAITS_EXIT, OFF: FOLLOW_OFF_EXIT}
        return special.get(ForgeService.last_outcome, 0 if done else 1)

    @classmethod
    def run_off(cls, args: argparse.Namespace) -> int:
        """Stop the forge and its advertisement, keeping the data.

        Args:
            args: The parsed arguments (unused).

        Returns:
            int: The exit code.
        """
        from dreamference.forge.forge_service import ForgeService

        return ForgeService.off()

    @classmethod
    def run_run(cls, args: argparse.Namespace) -> int:
        """Run or stop the container on behalf of the forge's unit."""
        from dreamference.forge.forge_container import ForgeContainer
        from dreamference.forge.forge_service import ForgeService
        from dreamference.forge.forge_state_error import ForgeStateError

        if not getattr(args, "stop", False):
            return ForgeService.run()
        try:
            ForgeContainer.stop()
        except ForgeStateError as error:
            print(f"❌ {error}", file=sys.stderr)
            return 1
        return 0

    @classmethod
    def run_tick(cls, args: argparse.Namespace) -> int:
        """Run the forge timer's periodic work.

        Args:
            args: The parsed arguments (unused).

        Returns:
            int: The exit code.
        """
        from dreamference.forge.forge_service import ForgeService

        return ForgeService.tick()

    @classmethod
    def run_move(cls, args: argparse.Namespace) -> int:
        """Explain that the former live move command is disabled."""
        from dreamference.forge.forge_first_node import ForgeFirstNode

        commands = ForgeFirstNode.hand_over()
        print(
            f"❌ Forge moves are disabled.\n{commands}"
            if commands
            else "❌ Forge moves are disabled. `ragon-admin forge promote` restores the "
            "nightly backup on the node that holds it."
        )
        return USAGE_EXIT

    @classmethod
    def run_promote(cls, args: argparse.Namespace) -> int:
        """Restore the latest backup this node holds, on operator request."""
        from dreamference.forge.forge_move import ForgeMove

        return ForgeMove.promote(args.node, yes=args.yes)

    @classmethod
    def run_backup(cls, args: argparse.Namespace) -> int:
        """Take a backup now and send it to other nodes.

        Args:
            args: The parsed backup arguments.

        Returns:
            int: The exit code.
        """
        from dreamference.forge.forge_backup import ForgeBackup

        return ForgeBackup.run(scheduled=getattr(args, "scheduled", False))

    @classmethod
    def run_restore(cls, args: argparse.Namespace) -> int:
        """Check that the newest backup restores every ref.

        The command line requires `--check`; an admin request may still ask for `check=false`.

        Args:
            args: The parsed arguments (`check`).

        Returns:
            int: The exit code; 2 when something other than the check was asked for.
        """
        from dreamference.forge.forge_backup import ForgeBackup

        if not args.check:
            print(
                "❌ This only checks a backup, so it takes check=true (`--check`); nothing was "
                "restored. To restore the newest backup on this node, run "
                "`ragon-admin forge promote`."
            )
            return 2
        return ForgeBackup.check()

    @classmethod
    def run_key(cls, args: argparse.Namespace) -> int:
        """Add a public key file to the owner account (`forge key add`).

        Args:
            args: The parsed arguments: `key_command` and `file`.

        Returns:
            int: The exit code.
        """
        if getattr(args, "key_command", None) != KEY_ADD:
            return cls.usage()
        from dreamference.forge.forge_accounts import ForgeAccounts

        try:
            text = Path(args.file).expanduser().read_text()
        except OSError as error:
            print(f"❌ {error}")
            return 1
        return 0 if ForgeAccounts.add_key(text, title=Path(args.file).name) else 1

    @classmethod
    def run_github_mirror(cls, args: argparse.Namespace) -> int:
        """Run the GitHub mirror, or turn it on or off.

        Args:
            args: The parsed arguments: `run`, `off` or `all_branches`, and `account`.

        Returns:
            int: The exit code.
        """
        from dreamference.forge.forge_github_mirror import ForgeGithubMirror

        if args.run:
            return ForgeGithubMirror.run()
        if args.off:
            ForgeGithubMirror.save_settings(False, ForgeGithubMirror.settings()["account"])
            print("✅ The GitHub mirror is off; nothing on GitHub was changed.")
            return 0
        ForgeGithubMirror.save_settings(
            True, args.account or ForgeGithubMirror.settings()["account"]
        )
        print(
            "✅ Every branch and tag of the repositories with a GitHub destination is mirrored, never deleted "
            "there. Destinations: " + (", ".join(ForgeGithubMirror.destinations()) or "none yet")
        )
        return 0

    @classmethod
    def run_password(cls, args: argparse.Namespace) -> int:
        """Print the owner's password, on this node's own terminal only.

        Args:
            args: The parsed arguments (unused).

        Returns:
            int: The exit code.
        """
        if (
            not sys.stdin.isatty()
            or not sys.stdout.isatty()
            or os.environ.get("SSH_ORIGINAL_COMMAND")
        ):
            print("❌ The password is printed on this node's own terminal only.")
            return 1
        password = ForgeSettings.read_secret("owner-password")
        print(password or "❌ No owner password on this node (the forge was never set up here).")
        return 0 if password else 1

    @classmethod
    def run_import(cls, args: argparse.Namespace) -> int:
        """Import a GitHub repository's branches and tags.

        Args:
            args: The parsed arguments: `source`, `name`, `anonymity`, `exempt` and `mirror`.

        Returns:
            int: The exit code.
        """
        from dreamference.forge.forge_repositories import ForgeRepositories

        imported = ForgeRepositories.import_github(
            args.source, args.name, args.anonymity, args.exempt, args.mirror
        )
        return 0 if imported else 1

    @classmethod
    def run_archive(cls, args: argparse.Namespace) -> int:
        """Import git bundles into a private, archived repository.

        Args:
            args: The parsed arguments: `name` and `bundles`.

        Returns:
            int: The exit code.
        """
        from dreamference.forge.forge_repositories import ForgeRepositories

        imported = ForgeRepositories.import_bundles(
            [Path(b).expanduser() for b in args.bundles], args.name
        )
        return 0 if imported else 1

    @classmethod
    def run_mirrors(cls, args: argparse.Namespace) -> int:
        """Explain that the former live mirror command is disabled."""
        print("❌ Live forge mirrors are disabled. Nightly backups run on the primary.")
        return USAGE_EXIT

    @classmethod
    def age(cls, at: float | str | None) -> str:
        """Say how long ago a moment was, in words.

        Args:
            at: A UNIX time.

        Returns:
            str: How long ago, in words, or `never` when there is no time.
        """
        if at is None:
            return "never"
        try:
            seconds = time.time() - float(at)
        except (TypeError, ValueError):
            return "never"
        if seconds < SECONDS_SHOWN_BELOW:
            return f"{int(seconds)} s ago"
        if seconds < MINUTES_SHOWN_BELOW:
            return f"{int(seconds / SECONDS_PER_MINUTE)} min ago"
        return f"{seconds / SECONDS_PER_HOUR:.1f} h ago"

    @classmethod
    def status_lines(cls) -> list[str]:
        """Build `forge status`'s report.

        Returns:
            list[str]: The report's lines.
        """
        from dreamference.forge.forge_container import ForgeContainer
        from dreamference.forge.forge_first_node import ForgeFirstNode

        state = ForgeSettings.state()
        role = state.get("role") or "not set up"
        running = ForgeContainer.running()
        lines = cls.header_lines(state, role, running)
        if running:
            lines += cls.repository_lines()
        if role == ROLE_RECORD:
            lines += cls.record_lines()
        received = ForgeFirstNode.set_to_restore()
        if received is not None and role != ROLE_RECORD:
            lines.append(f"Newest backup held here: {received.name}")
        lines += cls.storage_lines()
        if role == ROLE_RECORD and ForgeSettings.read_secret("owner-password"):
            lines.append(
                f"Owner account: `{OWNER}` (`ragon-admin forge password --show` on this node)"
            )
        return lines

    @classmethod
    def header_lines(cls, state: dict[str, Any], role: str, running: bool) -> list[str]:
        """Build the status report's first lines: switch, role, address and freeze.

        Args:
            state: The forge's state file.
            role: This node's role, or `not set up`.
            running: Whether the container runs.

        Returns:
            list[str]: The lines.
        """
        from dreamference.forge.forge_first_node import ForgeFirstNode
        from dreamference.forge.forge_move import ForgeMove
        from dreamference.forge.forge_service import ForgeService

        lines = [
            f"Forge: {'on' if ForgeSettings.enabled() else 'off'}, {role}, "
            f"{'running' if running else 'not running'} at "
            f"https://{ForgeService.host_name()}.local:{WEB_PORT}{WEB_PATH} "
            f"(through `ragon web`; git and the API on port {HTTP_PORT})"
        ]
        if refusal := ForgeService.primary_refusal():
            lines.append(f"💡 {refusal}")
            lines += ForgeFirstNode.hand_over().splitlines()
        if ForgeMove.frozen_flag().exists():
            lines.append("⚠️  Frozen: pushes are refused while the role moves.")
        return lines

    @classmethod
    def repository_lines(cls) -> list[str]:
        """Build one status line per repository on the running forge.

        Returns:
            list[str]: The lines, led by an error line when the repositories cannot be read.
        """
        from dreamference.forge.forge_mirrors import ForgeMirrors
        from dreamference.forge.forge_repositories import ForgeRepositories

        lines = []
        try:
            repositories = ForgeRepositories.all()
        except RuntimeError as error:
            lines.append(f"Repositories: unreadable ({error})")
            repositories = []
        for repo in sorted(repositories, key=lambda r: r["full_name"]):
            kind = "private" if ForgeRepositories.never_mirrored(repo) else "shared"
            extra = ""
            if repo.get("mirror") and not ForgeMirrors.working(repo):
                extra = ", not a working mirror"
            elif repo.get("mirror"):
                extra = f", pulled {cls.age(cls.parse_time(repo.get('mirror_updated')))}"
            settings = ForgeRepositories.settings(repo["full_name"])
            lines.append(
                f"  {repo['full_name']}: {kind}{', archived' if repo.get('archived') else ''}, "
                f"anonymity {settings['scope']}{', → ' + settings['github'] if settings['github'] else ''}"
                f"{extra}"
            )
        return lines

    @classmethod
    def record_lines(cls) -> list[str]:
        """Build the status lines only the forge of record has: last backup and GitHub mirror.

        Returns:
            list[str]: The lines.
        """
        from dreamference.forge.forge_backup import ForgeBackup
        from dreamference.forge.forge_github_mirror import ForgeGithubMirror

        backup = ForgeBackup.status()
        _, warning = ForgeBackup.destination_warning()
        where = (
            "the backup folder"
            if backup and backup.get("saved_to_folder")
            else (", ".join(backup.get("sent_to", [])) if backup else "")
        )
        lines = [
            "Last backup: "
            + (
                f"{backup.get('set')} {cls.age(backup.get('at'))}, sent to "
                f"{where or 'no destination'}"
                f"{' ⚠️ ' + backup['error'] if backup.get('error') else ''}"
                if backup
                else "never"
            )
        ]
        if warning:
            lines.append(f"⚠️  {warning}")
        if ForgeGithubMirror.settings()["enabled"]:
            summary = cls.github_summary(ForgeGithubMirror.status())
            lines.append(f"GitHub mirror: every branch, {summary}")
        else:
            lines.append("GitHub mirror: off")
        return lines

    @classmethod
    def github_summary(cls, last: dict[str, Any] | None) -> str:
        """Summarise the GitHub mirror's last run.

        Args:
            last: The last run's status, or None when it never ran.

        Returns:
            str: The summary: never run, stopped, or which repositories had problems.
        """
        if not last:
            return "last run never"
        if last.get("stopped"):
            return f"STOPPED {cls.age(last.get('at'))}: {last['stopped']}"
        failed = [n for n, r in last.get("repositories", {}).items() if not r.get("ok")]
        held = sum(len(r.get("held") or {}) for r in last.get("repositories", {}).values())
        backed_off = [n for n, r in last.get("repositories", {}).items() if r.get("backoff")]
        return (
            f"last run {cls.age(last.get('at'))}"
            + (f", problems in {', '.join(failed)}" if failed else ", all mirrored")
            + (f", {held} branches held for the owner" if held else "")
            + (f", throttled by GitHub in {', '.join(backed_off)}" if backed_off else "")
        )

    @classmethod
    def storage_lines(cls) -> list[str]:
        """Build the status lines on the forge's storage and its warnings.

        Returns:
            list[str]: The lines.
        """
        from dreamference.forge.forge_storage import GB, ForgeStorage

        usage = ForgeStorage.usage()
        lines = [
            f"Storage: {usage['total'] / GB:.2f} GB (repositories {usage['repositories'] / GB:.2f}, "
            f"logs and artefacts {usage['logs_artefacts'] / GB:.2f}, dumps {usage['dumps'] / GB:.2f}); "
            f"{ForgeStorage.free_gb():.0f} GB free on the disk"
        ]
        lines += [f"⚠️  {warning}" for warning in ForgeStorage.warnings(usage)]
        if kept := ForgeStorage.set_aside():
            lines.append(f"💡 {kept}")
        return lines

    @classmethod
    def parse_time(cls, text: object) -> float | None:
        """Convert an API time to a UNIX time.

        Args:
            text: An RFC 3339 time from the API.

        Returns:
            float | None: The UNIX time, or None when the text is not a time.
        """
        from datetime import datetime

        try:
            return datetime.fromisoformat(str(text).replace("Z", "+00:00")).timestamp()
        except ValueError:
            return None
