"""`ragon-admin node sso recheck`: the provider re-check of a primary (spec §4.2).

Reading (`status`) and asking for a check (`now`) need no second step. Changing the interval,
confirming or releasing a held round, and switching the re-check off or on each take the second
step, an admin's password typed again, and are audited. The service does the checking; `now` only
queues the request for it.
"""

import argparse
import time
from typing import Final

from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_http import EnterpriseHttp
from dreamference.accounts.accounts_enterprise_link_admin import AccountsEnterpriseLinkAdmin
from dreamference.accounts.accounts_enterprise_links import AccountsEnterpriseLinks
from dreamference.accounts.accounts_enterprise_provider import EnterpriseProvider
from dreamference.accounts.accounts_enterprise_recheck import (
    MAX_HOURS,
    MIN_HOURS,
    AccountsEnterpriseRecheck,
)
from dreamference.accounts.accounts_enterprise_store import AccountsEnterpriseStore

COMMANDS: Final[tuple[str, ...]] = ("recheck",)
SUBCOMMANDS: Final[tuple[str, ...]] = (
    "status",
    "now",
    "interval",
    "confirm",
    "release",
    "off",
    "on",
)
STAMP: Final[str] = "%Y-%m-%d %H:%MZ"
MARKS: Final[dict[str, str]] = {"red": "🔴", "amber": "🟠"}


class AccountsEnterpriseRecheckAdmin:
    """The `node sso recheck` sub-commands."""

    @classmethod
    def add_parser(cls, sub: "argparse._SubParsersAction[argparse.ArgumentParser]") -> None:
        """Adds `recheck` and its sub-commands under `ragon-admin node sso`."""
        recheck = sub.add_parser("recheck", help="The periodic re-check of linked people")
        steps = recheck.add_subparsers(dest="recheck_command")
        steps.add_parser("status", help="Interval, last round, red and amber lines")
        now = steps.add_parser("now", help="Check one person, or everyone, as soon as possible")
        now.add_argument("name", nargs="?", help="The person; leave out for everyone")
        now.add_argument("--all", action="store_true", help="Everyone")
        interval = steps.add_parser(
            "interval", help=f"Hours between checks, {MIN_HOURS}..{MAX_HOURS}"
        )
        interval.add_argument("hours", type=int, help="Hours between rechecks")
        steps.add_parser("confirm", help="End the people a held round refused")
        steps.add_parser("release", help="Drop a held round: nobody is ended")
        off = steps.add_parser("off", help="Switch the re-check off (permanent amber line)")
        off.add_argument("--reason", required=True, help="Why; it is audited")
        steps.add_parser("on", help="Switch the re-check on again")
        for command in (interval, off, steps.choices["confirm"], steps.choices["release"],
                        steps.choices["on"]):  # fmt: skip
            command.add_argument("--admin", required=True, help="Your admin account: second step")

    @classmethod
    def build(cls, state: AccountsEnterpriseStore) -> AccountsEnterpriseRecheck:
        """The re-check over a store; the CLI never calls the provider."""
        provider = EnterpriseProvider(EnterpriseHttp(), state.clock)
        return AccountsEnterpriseRecheck(AccountsEnterpriseLinks(state), provider, state.clock)

    @classmethod
    def do_recheck(cls, args: argparse.Namespace, state: AccountsEnterpriseStore) -> int:
        """`sso recheck <sub-command>`."""
        step = getattr(args, "recheck_command", None)
        if step is None:
            AccountsEnterpriseLinkAdmin.say(f"❌ Say what to do: {', '.join(SUBCOMMANDS)}")
            return 2
        recheck = cls.build(state)
        return int(getattr(cls, f"do_{step}")(args, state, recheck))

    @classmethod
    def secured(cls, args: argparse.Namespace, state: AccountsEnterpriseStore) -> str:
        """The second step; the admin's name."""
        return AccountsEnterpriseLinkAdmin.second_step(state, args.admin)

    @classmethod
    def do_status(
        cls,
        args: argparse.Namespace,
        state: AccountsEnterpriseStore,
        recheck: AccountsEnterpriseRecheck,
    ) -> int:
        """`recheck status`."""
        del args, state
        say = AccountsEnterpriseLinkAdmin.say
        found = recheck.status()
        say(
            f"re-check: {'OFF (' + found['off'] + ')' if found['off'] else 'on'}, every {found['hours']} h"
        )
        last = found["last_round"]
        if last:
            when = time.strftime(STAMP, time.gmtime(last["closed"]))
            say(
                f"last round: {when}, {last['links']} links, yes {last['yes']}, no {last['no']},"
                f" unknown {last['unknown']}, ended {last['ended']}, held {last['held']}"
            )
        else:
            say("last round: none yet")
        open_round = found["open_round"]
        if open_round["links"]:
            say(f"open round: {open_round['done']} of {open_round['links']} checked")
        elif found["next_round"]:
            say("next round: " + time.strftime(STAMP, time.gmtime(found["next_round"])))
        for line in found["lines"]:
            say(f"{MARKS[line['level']]} {line['text']}")
        if not found["lines"]:
            say("no red or amber lines")
        return 0

    @classmethod
    def do_now(
        cls,
        args: argparse.Namespace,
        state: AccountsEnterpriseStore,
        recheck: AccountsEnterpriseRecheck,
    ) -> int:
        """`recheck now [name | --all]`: queued for the service, which checks within seconds."""
        say = AccountsEnterpriseLinkAdmin.say
        if bool(args.name) == bool(args.all):
            raise EnterpriseError(
                "which",
                "Name exactly one person, or give --all (not both, not neither). Example: `recheck now alice` or"
                " `recheck now --all`.",
            )
        if args.all:
            recheck.ask_now(None)
            say("✅ Everyone will be checked now; see `recheck status`.")
            return 0
        user = state.accounts.user_by_name(args.name)
        if AccountsEnterpriseLinks(state).link_for_user(user["user_id"]) is None:
            raise EnterpriseError(
                "no-link",
                f"{args.name} has no company sign-in link, so there is nothing to re-check. Run `ragon-admin node"
                f" sso links` to see who has one.",
            )
        recheck.ask_now(user["user_id"])
        say(f"✅ {args.name} will be checked now; see `recheck status`.")
        return 0

    @classmethod
    def do_interval(
        cls,
        args: argparse.Namespace,
        state: AccountsEnterpriseStore,
        recheck: AccountsEnterpriseRecheck,
    ) -> int:
        """`recheck interval HOURS --admin`."""
        cls.secured(args, state)
        recheck.set_hours(args.hours)
        AccountsEnterpriseLinkAdmin.say(f"✅ Linked people are checked every {args.hours} h.")
        return 0

    @classmethod
    def do_confirm(
        cls,
        args: argparse.Namespace,
        state: AccountsEnterpriseStore,
        recheck: AccountsEnterpriseRecheck,
    ) -> int:
        """`recheck confirm --admin`: end the people the held round refused."""
        cls.secured(args, state)
        ended = recheck.confirm()
        AccountsEnterpriseLinkAdmin.say(f"✅ {ended} people ended: sessions, keys and bindings.")
        return 0

    @classmethod
    def do_release(
        cls,
        args: argparse.Namespace,
        state: AccountsEnterpriseStore,
        recheck: AccountsEnterpriseRecheck,
    ) -> int:
        """`recheck release --admin`: nobody is ended."""
        cls.secured(args, state)
        held = recheck.release()
        AccountsEnterpriseLinkAdmin.say(f"✅ Released: {held} people keep their access.")
        return 0

    @classmethod
    def do_off(
        cls,
        args: argparse.Namespace,
        state: AccountsEnterpriseStore,
        recheck: AccountsEnterpriseRecheck,
    ) -> int:
        """`recheck off --reason TEXT --admin`."""
        cls.secured(args, state)
        recheck.switch_off(args.reason)
        AccountsEnterpriseLinkAdmin.say("🟠 Re-check off. Offboarding falls back to local removal.")
        return 0

    @classmethod
    def do_on(
        cls,
        args: argparse.Namespace,
        state: AccountsEnterpriseStore,
        recheck: AccountsEnterpriseRecheck,
    ) -> int:
        """`recheck on --admin`."""
        cls.secured(args, state)
        recheck.switch_on()
        AccountsEnterpriseLinkAdmin.say("✅ Re-check on.")
        return 0
