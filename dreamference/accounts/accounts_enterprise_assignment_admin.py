"""`ragon-admin node sso assignment`: the optional assignment claim (spec §4.2).

`status` reads; `set` and `off` take the second step (an admin's password typed again) and are
audited.
"""

import argparse
from typing import Final

from dreamference.accounts.accounts_enterprise_assignment import EnterpriseAssignment
from dreamference.accounts.accounts_enterprise_link_admin import AccountsEnterpriseLinkAdmin
from dreamference.accounts.accounts_enterprise_store import AccountsEnterpriseStore

COMMANDS: Final[tuple[str, ...]] = ("assignment",)
SET: Final[str] = "set"


class AccountsEnterpriseAssignmentAdmin:
    """The `node sso assignment` sub-commands."""

    @classmethod
    def add_parser(cls, sub: "argparse._SubParsersAction[argparse.ArgumentParser]") -> None:
        """Adds `assignment` under `ragon-admin node sso`."""
        assignment = sub.add_parser(
            "assignment", help="Require a claim (a role the application assigns) at the provider"
        )
        steps = assignment.add_subparsers(dest="assignment_command")
        steps.add_parser("status", help="The claim that is required, if any")
        make = steps.add_parser("set", help="Require CLAIM to carry VALUE (dotted for nested)")
        make.add_argument("claim", help="The identity-provider claim to match")
        make.add_argument("value", help="The value the claim must have")
        off = steps.add_parser("off", help="Stop requiring a claim")
        for command in (make, off):
            command.add_argument("--admin", required=True, help="Your admin account: second step")

    @classmethod
    def do_assignment(cls, args: argparse.Namespace, state: AccountsEnterpriseStore) -> int:
        """`sso assignment <sub-command>`."""
        say = AccountsEnterpriseLinkAdmin.say
        step = getattr(args, "assignment_command", None)
        assignment = EnterpriseAssignment(state)
        if step in (None, "status"):
            wanted = assignment.setting()
            say(
                f"assignment claim: {wanted[0]} must carry {wanted[1]}"
                if wanted
                else "assignment claim: off"
            )
            return 0
        admin = AccountsEnterpriseLinkAdmin.second_step(state, args.admin)
        if step == SET:
            assignment.configure(args.claim, args.value)
            state.accounts.audit("oidc-assignment", "-", f"admin:{admin}", "set")
            say("✅ People whose ID token or userinfo lacks it are refused and re-checked as no.")
        else:
            assignment.clear()
            state.accounts.audit("oidc-assignment", "-", f"admin:{admin}", "off")
            say("✅ No claim is required.")
        return 0
