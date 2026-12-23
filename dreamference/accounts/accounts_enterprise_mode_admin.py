"""`ragon-admin node sso mode` and `preview`: the enforcement mode of a primary (spec §5).

`mode` is a policy change: it takes the second step (the admin's password typed again), is
audited, and runs on the primary only. `preview` reads what switching to Required would mean.
"""

import argparse
import json
import sys
from typing import Any, Final

from dreamference.accounts.accounts_enterprise_link_admin import AccountsEnterpriseLinkAdmin
from dreamference.accounts.accounts_enterprise_mode_change import AccountsEnterpriseModeChange
from dreamference.accounts.accounts_enterprise_preview import AccountsEnterprisePreview
from dreamference.accounts.accounts_enterprise_store import MODES, AccountsEnterpriseStore

COMMANDS: Final[tuple[str, ...]] = ("mode", "preview")
LIST_LINES: Final[tuple[tuple[str, str], ...]] = (
    ("emptyPassword", "Empty password (cannot sign in with it while company sign-in is on)"),
    ("belowPolicy", "Password below the policy (flagged; changed at the next password change)"),
    ("noPassword", "No password and no company link (cannot sign in)"),
    ("companyOnly", "Company sign-in only (no password fallback while the provider is down)"),
    ("uncheckedLinks", "Links not re-checked (no stored provider token)"),
)


class AccountsEnterpriseModeAdmin:
    """The `mode` and `preview` sub-commands of `node sso`."""

    @classmethod
    def add_parser(cls, sub: "argparse._SubParsersAction[argparse.ArgumentParser]") -> None:
        """Adds `mode` and `preview` under `ragon-admin node sso`."""
        mode = sub.add_parser(
            "mode", help="Switch company sign-in off, to optional or to required (second step)"
        )
        mode.add_argument("mode", choices=MODES, help="The enterprise sign-in mode to set")
        mode.add_argument("--admin", required=True, help="Your admin account: second step")
        mode.add_argument(
            "--acknowledge",
            action="store_true",
            help="Going back to optional or off: local password sign-in becomes available again",
        )
        preview = sub.add_parser(
            "preview", help="What switching to required would mean, and what blocks it"
        )
        preview.add_argument("--json", action="store_true", help="Print one JSON document")

    @staticmethod
    def say(text: str) -> None:
        """One line of output."""
        sys.stdout.write(text + "\n")
        sys.stdout.flush()

    @classmethod
    def do_mode(cls, args: argparse.Namespace, state: AccountsEnterpriseStore) -> int:
        """`sso mode <mode> --admin <you> [--acknowledge]`."""
        admin = AccountsEnterpriseLinkAdmin.second_step(state, args.admin)
        done = AccountsEnterpriseModeChange(state).change(
            args.mode, admin, bool(args.acknowledge), "cli"
        )
        if not done["changed"]:
            cls.say(f"✅ Company sign-in is already {done['mode']}.")
            return 0
        cls.say(f"✅ Company sign-in is {done['mode']} (policy revision {done['revision']}).")
        if done["cancelled"]:
            cls.say(f"💡 {done['cancelled']} company sign-in(s) under way were cancelled.")
        return 0

    @classmethod
    def do_preview(cls, args: argparse.Namespace, state: AccountsEnterpriseStore) -> int:
        """`sso preview [--json]`."""
        found = AccountsEnterprisePreview(state).preview()
        if args.json:
            cls.say(json.dumps(found, sort_keys=True))
            return 0
        cls.show(found)
        return 0

    @classmethod
    def show(cls, found: dict[str, Any]) -> None:
        """The preview as lines."""
        cls.say(f"mode: {found['mode']} (policy revision {found['revision']})")
        kept = found["localOnlyLive"]
        cls.say(f"Local-only people who keep their sessions and keys: {len(kept)}")
        for person in kept:
            cls.say(f"  {person['username']}\t{person['sessions']} sessions\t{person['keys']} keys")
        for key, title in LIST_LINES:
            names = found[key]
            if names is None:
                cls.say(f"{title}: unknown (no password-policy verdicts yet)")
                continue
            cls.say(f"{title}: {', '.join(names) if names else 'none'}")
        cls.say("Local admins: " + ", ".join(
            f"{admin['username']} ({admin['policy']})" for admin in found["admins"]
        ))  # fmt: skip
        for member in found["members"]:
            able = "can enforce" if member["canEnforce"] else "CANNOT enforce"
            cls.say(f"  member {member['name']}: {member['release'] or 'release unknown'}, {able}")
        for node in found["anonymous"]:
            cls.say(f"  {node['node']} served {node['requests']} requests without a credential")
        if not found["blockers"]:
            cls.say("✅ Required can be switched on.")
            return
        for blocker in found["blockers"]:
            cls.say(f"❌ {blocker['text']}")
