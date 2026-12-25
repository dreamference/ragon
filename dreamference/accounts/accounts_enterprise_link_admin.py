"""`ragon-admin node sso`: the account links of a primary (spec §4.1).

Listing shows subjects masked. Giving an account without a password a temporary one and clearing
a deny record are sensitive: each takes the second step, an admin's password typed again, and is
audited.
"""

import argparse
import getpass
import sys
import time
from typing import Final

from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_flow import AccountsEnterpriseFlow
from dreamference.accounts.accounts_enterprise_links import AccountsEnterpriseLinks
from dreamference.accounts.accounts_enterprise_store import AccountsEnterpriseStore
from dreamference.accounts.accounts_step_up import LOCKED, NO_PASSWORD, OK, AccountsStepUp
from dreamference.accounts.accounts_store import ROLE_ADMIN

COMMANDS: Final[tuple[str, ...]] = (
    "links",
    "temp_password",
    "denied",
    "clear_deny",
    "approve_link",
    "lift_suspension",
    "password_policy",
)
STAMP: Final[str] = "%Y-%m-%d %H:%M"


class AccountsEnterpriseLinkAdmin:
    """The link sub-commands of `node sso`."""

    @classmethod
    def add_parser(cls, sub: "argparse._SubParsersAction[argparse.ArgumentParser]") -> None:
        """Adds the sub-commands under `ragon-admin node sso`."""
        links = sub.add_parser("links", help="The company sign-in links; subjects are masked")
        links.add_argument("name", nargs="?", help="Show one user's link only")
        temp = sub.add_parser(
            "temp-password",
            help="Give an account a temporary password, changed at its next sign-in",
        )
        temp.add_argument("name", help="The account name")
        sub.add_parser("denied", help="Removed accounts whose company sign-in is refused")
        sub.add_parser(
            "password-policy",
            help="Accounts with an empty or below-policy password (names and counts only)",
        )
        clear = sub.add_parser(
            "clear-deny", help="Allow a removed account's company identity again"
        )
        clear.add_argument("name", help="The removed account's name or user ID")
        approve = sub.add_parser(
            "approve-link", help="Approve a link made before the client registration changed"
        )
        approve.add_argument("name", help="The account name")
        lift = sub.add_parser(
            "lift-suspension",
            help="Lift the suspension after the provider refused a person",
        )
        lift.add_argument("name", help="The account name")
        for command in (temp, clear, approve, lift):
            command.add_argument("--admin", required=True, help="Your admin account: second step")

    @staticmethod
    def say(text: str) -> None:
        """One line of output."""
        sys.stdout.write(text + "\n")
        sys.stdout.flush()

    @classmethod
    def second_step(cls, state: AccountsEnterpriseStore, admin: str) -> str:
        """An admin's password, typed again (from a prompt or standard input).

        Raises:
            EnterpriseError: When it does not prove a live admin.
        """
        user = state.accounts.user_by_name(admin)
        if user["role"] != ROLE_ADMIN or user["service"]:
            raise EnterpriseError(
                "not-admin",
                f"{admin} is not an admin account. Give --admin the name of an admin who can sign in with a password.",
            )
        if sys.stdin.isatty():
            typed = getpass.getpass(f"Password of {user['username']}: ")
        else:
            typed = sys.stdin.readline().rstrip("\r\n")
        result = AccountsStepUp(state.accounts).check(user["username"], typed)
        if result == NO_PASSWORD:
            raise EnterpriseError(
                "no-password",
                f"That admin account has no password yet, and this step needs one. Run "
                f"`ragon-admin node user reset {user['username']}` and sign in once to set a "
                f"password for it, then repeat the command.",
            )
        if result == LOCKED:
            raise EnterpriseError(
                "locked",
                "Too many wrong passwords; this admin is locked for ten minutes. Wait, then repeat the command "
                "with the right password.",
            )
        if result != OK:
            raise EnterpriseError(
                "wrong-password",
                "The password is wrong. Repeat the command and type the password of the --admin account.",
            )
        return str(user["username"])

    @classmethod
    def do_links(cls, args: argparse.Namespace, state: AccountsEnterpriseStore) -> int:
        """`sso links [name]`."""
        links = AccountsEnterpriseLinks(state).links()
        if args.name:
            links = [link for link in links if link["username"].lower() == args.name.lower()]
        for link in links:
            checked = (
                time.strftime(STAMP, time.gmtime(link["checked"])) if link["checked"] else "never"
            )
            flags = "".join(
                f"\t{name}"
                for name, on in (
                    ("review", link["review"]),
                    ("suspended", link["suspended"] is not None),
                    ("unchecked", not link["refresh"]),
                )
                if on
            )
            cls.say(
                f"{link['username']}\t{link['role']}\t{link['iss']}\t"
                f"{AccountsEnterpriseFlow.mask(link['sub'])}\tchecked {checked}"
                f" {link['check_result'] or '-'}{flags}"
            )
        if not links:
            cls.say("No company sign-in links.")
        return 0

    @classmethod
    def do_temp_password(cls, args: argparse.Namespace, state: AccountsEnterpriseStore) -> int:
        """`sso temp-password <name> --admin <you>`."""
        admin = cls.second_step(state, args.admin)
        one_time = state.accounts.reset_password(args.name, first=True)
        state.accounts.audit("temp-password", args.name, f"admin:{admin}", "ok")
        cls.say(f"✅ One-time password for {args.name} (shown once): {one_time}")
        cls.say("💡 The next sign-in must set a new password; sessions are revoked.")
        return 0

    @classmethod
    def do_lift_suspension(cls, args: argparse.Namespace, state: AccountsEnterpriseStore) -> int:
        """`sso lift-suspension <name> --admin <you>` (§4.2), in every company sign-in mode."""
        links = AccountsEnterpriseLinks(state)
        admin = cls.second_step(state, args.admin)
        user = state.accounts.user_by_name(args.name)
        link = links.link_for_user(user["user_id"])
        if link is None or link["suspended"] is None:
            raise EnterpriseError("not-suspended", f"{user['username']} is not suspended.")
        links.resume(user["user_id"])
        state.accounts.audit("lift-suspension", user["username"], f"admin:{admin}", "ok")
        cls.say(f"✅ Lifted the suspension of {user['username']}; they sign in again.")
        cls.say("💡 Keys and bindings suspended for more than 30 days were revoked: make new ones.")
        return 0

    @classmethod
    def do_password_policy(cls, args: argparse.Namespace, state: AccountsEnterpriseStore) -> int:
        """`sso password-policy`: the password policy report (spec §6.3), never a password."""
        report = state.accounts.policy.report()
        cls.say(f"Password policy: {'on' if report['active'] else 'off (company sign-in is off)'}")
        for key, label in (
            ("empty", "empty password (cannot sign in while the policy is on)"),
            ("below_policy", "below policy (flagged at their last sign-in)"),
            ("below_policy_admins", "admins below policy (must change at next sign-in)"),
        ):
            group = report[key]
            names = ", ".join(group["usernames"]) or "-"
            cls.say(f"{group['count']} {label}: {names}")
        cls.say(f"{report['unchecked']} not checked yet (a password is only seen at sign-in)")
        return 0

    @classmethod
    def do_approve_link(cls, args: argparse.Namespace, state: AccountsEnterpriseStore) -> int:
        """`sso approve-link <name> --admin <you>`."""
        links = AccountsEnterpriseLinks(state)
        admin = cls.second_step(state, args.admin)
        links.approve_review(state.accounts.user_by_name(args.name)["user_id"])
        state.accounts.audit("oidc-link-approve", args.name, f"admin:{admin}", "ok")
        cls.say(f"✅ {args.name}'s company sign-in is approved for the current settings.")
        return 0

    @classmethod
    def do_denied(cls, args: argparse.Namespace, state: AccountsEnterpriseStore) -> int:
        """`sso denied`."""
        del args
        records = AccountsEnterpriseLinks(state).deny_records()
        for record in records:
            when = time.strftime(STAMP, time.gmtime(record["created"]))
            cls.say(f"{record['username']}\t{record['user_id']}\tdenied since {when}")
        if not records:
            cls.say("No deny records.")
        return 0

    @classmethod
    def do_clear_deny(cls, args: argparse.Namespace, state: AccountsEnterpriseStore) -> int:
        """`sso clear-deny <name> --admin <you>`."""
        links = AccountsEnterpriseLinks(state)
        admin = cls.second_step(state, args.admin)
        if not links.clear_deny(args.name):
            raise EnterpriseError(
                "no-record",
                f"No deny record names {args.name}. Run `ragon-admin node sso denied` to list the names that have one.",
            )
        state.accounts.audit("oidc-deny-clear", args.name, f"admin:{admin}", "ok")
        cls.say(
            f"✅ Cleared. A removed account's identity may sign in again; a restored one is"
            f" linked back to {args.name} under Account, Sign-in methods."
        )
        return 0
