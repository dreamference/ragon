"""`ragon-admin host root-helper install|remove|status`: the root helper on any node.

`install` and `remove` run as root (`sudo ragon-admin host root-helper install`) and are the
one manual step the Admin page shows on a node with no helper; the page never runs them.
`status` needs no root and says whether the helper is there, current, allowed by sudo without a
password, which verbs it has and the fingerprints of the content install pinned into it
(`--json` for the page's read check).

Every text a person reads is in `MESSAGES`, so the translation table moves it in one step.
"""

import argparse
import json
import os
from pathlib import Path
from typing import Final

from dreamference.vllm_server.host_root_helper import ROOT, HostRootHelper
from dreamference.vllm_server.host_root_helper_refusal import HelperRefusedError

ROOT_HELPER_COMMAND: Final[str] = "root-helper"
INSTALL: Final[str] = "install"
REMOVE: Final[str] = "remove"
STATUS: Final[str] = "status"
MANUAL_INSTALL: Final[str] = "sudo ragon-admin host root-helper install"
MANUAL_REMOVE: Final[str] = "sudo ragon-admin host root-helper remove"

# English source strings; `{name}` fields are filled at the call.
MESSAGES: Final[dict[str, str]] = {
    "help": "Install, remove or show the node's root helper and its sudoers line",
    "help.install": "Install the root helper and the sudoers line that allows it (run with sudo)",
    "help.remove": "Remove the root helper and its sudoers line (run with sudo)",
    "help.status": "Show whether the root helper is installed and which verbs it has (no root)",
    "help.json": "Print the status as one JSON object",
    "help.ticket_key": (
        "The primary's admin-ticket public key file to pin into the helper "
        "(default: keep the one pinned now)"
    ),
    "ticket_key_unreadable": "The ticket key file could not be read: {path}",
    "usage": "usage: ragon-admin host root-helper {install,remove,status}",
    "unsupported": "The root helper is for Linux nodes; this system has none.",
    "needs_root": "This needs root. Run: {command}",
    "needs_user": (
        "Run it with sudo from the node's own account, so the sudoers line names that account."
    ),
    "installed": "Installed {path}.",
    "unchanged": "The root helper and its sudoers line are already installed as they should be.",
    "no_desktop_profile": (
        "No desktop profile was pinned. The root helper needs a trusted system desktop package "
        "to run desktop-profile load."
    ),
    "removed": "Removed {path}.",
    "nothing_removed": "No root helper was installed.",
    "failed": "Nothing more was changed: {error}",
    "refused.root_user": "The sudoers line is for the node's user, not root.",
    "refused.user_name": "{user} is not a user name the sudoers line can name.",
    "refused.folder_owner": "{path} is not a folder owned by root.",
    "refused.folder_writable": "{path} can be written by others than root.",
    "refused.not_regular": "{path} is not a regular file; it was left as it is.",
    "refused.check": "{check} refused the new {path}. {detail}",
    "refused.helper_unsafe": (
        "{path} is not a safe copy after it was written; the sudoers line was not written."
    ),
    "refused.ticket_key": "The ticket key is not one OpenSSH public key line.",
    "refused.pin_text": "The {name} text to pin cannot be written into the helper.",
    "broad_grant": "Warning: {path} grants NOPASSWD: ALL. It was left as it is; remove it by hand.",
    "remove_note": (
        "Host setup's root steps now ask for a password, and a role run "
        "(node provision --role) puts the helper and its sudoers line back."
    ),
    "status.absent": "Root helper: not installed ({path}). Install it with: {command}",
    "status.installed": "Root helper: installed ({path}).",
    "status.current": "Version: current.",
    "status.unsafe": (
        "Unsafe: the helper or a folder above it can be changed by others than root; "
        "run {command} to put a safe copy in place."
    ),
    "status.pin": "Pinned {name}: {value}.",
    "status.pin_none": "none",
    "pin.release_keys": "release keys",
    "pin.ticket_key": "primary ticket key",
    "pin.desktop_profile": "desktop profile",
    "pin.packages": "package list",
    "status.outdated": "Version: differs from this release; run {command} to update it.",
    "status.verbs": "Verbs: {verbs}.",
    "status.sudoers_yes": "Sudoers line: present.",
    "status.sudoers_no": "Sudoers line: missing; run {command}.",
    "status.sudoers_unknown": "Sudoers line: not readable without root.",
    "status.works": "sudo runs it without a password: yes.",
    "status.fails": "sudo runs it without a password: no.",
}


class HostRootHelperCommand:
    """The `root-helper` group under `ragon-admin host`."""

    @classmethod
    def add_parser(cls, host_subparsers: argparse._SubParsersAction) -> argparse.ArgumentParser:
        """Add `root-helper install|remove|status` to the `host` group.

        Args:
            host_subparsers: The `host` group's subparsers.

        Returns:
            argparse.ArgumentParser: The `root-helper` parser.
        """
        parser = host_subparsers.add_parser(ROOT_HELPER_COMMAND, help=MESSAGES["help"])
        commands = parser.add_subparsers(dest="root_helper_command")
        install = commands.add_parser(INSTALL, help=MESSAGES["help.install"])
        install.add_argument("--ticket-key", metavar="FILE", help=MESSAGES["help.ticket_key"])
        commands.add_parser(REMOVE, help=MESSAGES["help.remove"])
        status = commands.add_parser(STATUS, help=MESSAGES["help.status"])
        status.add_argument("--json", action="store_true", help=MESSAGES["help.json"])
        return parser

    @classmethod
    def run(cls, args: argparse.Namespace) -> int:
        """Run one `root-helper` command.

        Args:
            args: The parsed command line.

        Returns:
            int: The exit code (0 done, 1 refused or failed, 2 usage).
        """
        command = getattr(args, "root_helper_command", None)
        if command == STATUS:
            return cls.status(as_json=getattr(args, "json", False))
        if command not in (INSTALL, REMOVE):
            print(MESSAGES["usage"])
            return 2
        if not HostRootHelper.supported():
            print(MESSAGES["unsupported"])
            return 1
        if os.geteuid() != 0:
            print(
                MESSAGES["needs_root"].format(
                    command=MANUAL_INSTALL if command == INSTALL else MANUAL_REMOVE
                )
            )
            return 1
        if command == INSTALL:
            return cls.install(getattr(args, "ticket_key", None))
        return cls.remove()

    @classmethod
    def refusal(cls, error: Exception) -> str:
        """Return the person's text for a refusal: its `MESSAGES` line when it has a key.

        Args:
            error: What install or remove raised.

        Returns:
            str: The line to print.
        """
        if isinstance(error, HelperRefusedError) and f"refused.{error.key}" in MESSAGES:
            reason = MESSAGES[f"refused.{error.key}"].format(**error.fields).strip()
        else:
            reason = str(error)
        return MESSAGES["failed"].format(error=reason)

    @classmethod
    def install(cls, ticket_key_file: str | None = None) -> int:
        """Install for sudo's `SUDO_USER`; refused when run as root directly.

        Args:
            ticket_key_file: The primary's `admin-ticket` public key file to pin, if given.

        Returns:
            int: 0 when installed or already current, 1 otherwise.
        """
        user = os.environ.get("SUDO_USER", "")
        if not user or user == ROOT:
            print(MESSAGES["needs_user"])
            return 1
        ticket_key = None
        if ticket_key_file:
            try:
                with Path(ticket_key_file).open(encoding="utf-8") as handle:
                    ticket_key = handle.read(16384)
            except (OSError, UnicodeDecodeError):
                print(MESSAGES["ticket_key_unreadable"].format(path=ticket_key_file))
                return 1
        try:
            desktop_profile = HostRootHelper.desktop_profile()
            changed = HostRootHelper.install(
                user, ticket_key=ticket_key, desktop_profile=desktop_profile
            )
        except (ValueError, OSError) as error:
            print(cls.refusal(error))
            return 1
        for path in HostRootHelper.broad_grants():
            print(MESSAGES["broad_grant"].format(path=path))
        for path in changed:
            print(MESSAGES["installed"].format(path=path))
        if not changed:
            print(MESSAGES["unchanged"])
        if not desktop_profile:
            print(MESSAGES["no_desktop_profile"])
        return 0

    @classmethod
    def remove(cls) -> int:
        """Remove the sudoers line, then the helper.

        Returns:
            int: 0 when removed or absent, 1 otherwise.
        """
        try:
            removed = HostRootHelper.remove()
        except (ValueError, OSError) as error:
            print(cls.refusal(error))
            return 1
        for path in removed:
            print(MESSAGES["removed"].format(path=path))
        if removed:
            print(MESSAGES["remove_note"])
        if not removed:
            print(MESSAGES["nothing_removed"])
        return 0

    @classmethod
    def status(cls, as_json: bool) -> int:
        """Print the status; exit 0 only when sudo runs the helper without a password.

        Args:
            as_json: Print one JSON object instead of the lines.

        Returns:
            int: 0 when the helper works, 1 otherwise.
        """
        state = HostRootHelper.status()
        if as_json:
            print(json.dumps(state, sort_keys=True))
            return 0 if state["works"] else 1
        if not state["installed"]:
            print(MESSAGES["status.absent"].format(path=state["path"], command=MANUAL_INSTALL))
            return 1
        print(MESSAGES["status.installed"].format(path=state["path"]))
        if not state["safe"]:
            print(MESSAGES["status.unsafe"].format(command=MANUAL_INSTALL))
        else:
            key = "status.current" if state["current"] else "status.outdated"
            print(MESSAGES[key].format(command=MANUAL_INSTALL))
        print(MESSAGES["status.verbs"].format(verbs=", ".join(state["verbs"])))
        for name, value in (state["pins"] or {}).items():
            shown = ", ".join(value) if isinstance(value, list) else value
            print(
                MESSAGES["status.pin"].format(
                    name=MESSAGES[f"pin.{name}"], value=shown or MESSAGES["status.pin_none"]
                )
            )
        sudoers = {
            True: "status.sudoers_yes",
            False: "status.sudoers_no",
            None: "status.sudoers_unknown",
        }
        print(MESSAGES[sudoers[state["sudoers"]]].format(command=MANUAL_INSTALL))
        print(MESSAGES["status.works" if state["works"] else "status.fails"])
        return 0 if state["works"] else 1
