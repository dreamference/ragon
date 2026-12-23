"""`ragon-admin node sso`: the primary's company sign-in settings (spec §2, §5).

The one implementation of these settings; the Admin API's actions call into it. The client
secret is read from standard input, a prompt or a file, never from the command line, and nothing
here prints it back.
"""

import argparse
import getpass
import ssl
import sys
import time
import urllib.parse
from pathlib import Path
from typing import Any, Final

from dreamference.accounts.accounts_enterprise_assignment_admin import (
    COMMANDS as ASSIGNMENT_COMMANDS,
)
from dreamference.accounts.accounts_enterprise_assignment_admin import (
    AccountsEnterpriseAssignmentAdmin,
)
from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_flow import AccountsEnterpriseFlow
from dreamference.accounts.accounts_enterprise_http import EnterpriseHttp
from dreamference.accounts.accounts_enterprise_link_admin import (
    COMMANDS as LINK_COMMANDS,
)
from dreamference.accounts.accounts_enterprise_link_admin import AccountsEnterpriseLinkAdmin
from dreamference.accounts.accounts_enterprise_mode_admin import (
    COMMANDS as MODE_COMMANDS,
)
from dreamference.accounts.accounts_enterprise_mode_admin import AccountsEnterpriseModeAdmin
from dreamference.accounts.accounts_enterprise_provider import ENDPOINTS, EnterpriseProvider
from dreamference.accounts.accounts_enterprise_recheck_admin import (
    COMMANDS as RECHECK_COMMANDS,
)
from dreamference.accounts.accounts_enterprise_recheck_admin import (
    AccountsEnterpriseRecheckAdmin,
)
from dreamference.accounts.accounts_enterprise_store import (
    SLOT_ACTIVE,
    SLOT_STAGED,
    TRANSACTION_LIFETIME_S,
    AccountsEnterpriseStore,
)
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_store import AccountsStore

TEST_PATH: Final[str] = "/auth/enterprise/test"
MAX_SECRET: Final[int] = 4096
MAX_CA: Final[int] = 64 * 1024
NEWLINE: Final[str] = "\n"


class AccountsEnterpriseAdmin:
    """The `node sso` sub-commands."""

    @classmethod
    def add_parser(
        cls, node_subparsers: "argparse._SubParsersAction[argparse.ArgumentParser]"
    ) -> None:
        """Adds `sso` and its sub-commands under `ragon-admin node`."""
        sso = node_subparsers.add_parser(
            "sso", help="Company sign-in (one OpenID Connect provider) on this primary"
        )
        sub = sso.add_subparsers(dest="sso_command")
        sub.add_parser("show", help="Mode, staged and active settings, last test; no secret")
        settings = sub.add_parser("set", help="Stage the issuer, client ID, label or web origin")
        settings.add_argument("--issuer", help="The provider's exact https issuer")
        settings.add_argument("--client-id", help="The web application's client ID")
        settings.add_argument("--label", help="What people see on the sign-in button")
        settings.add_argument(
            "--web-origin", help="This primary's https web origin (default <name>.local:3100)"
        )
        secret = sub.add_parser(
            "secret", help="Stage a new client secret, from a prompt, a pipe or --file"
        )
        secret.add_argument("--file", type=Path, help="Read the secret from this file")
        ca = sub.add_parser("ca", help="Import the provider's CA certificate (PEM)")
        ca.add_argument(
            "file",
            nargs="?",
            type=Path,
            help="The certificate authority file (default: read it from standard input)",
        )
        ca.add_argument("--clear", action="store_true", help="Trust the system's CAs only")
        sub.add_parser("endpoints", help="Read the issuer's discovery document and show it")
        sub.add_parser("approve", help="Approve the endpoints last shown by `endpoints`")
        test = sub.add_parser("test", help="Sign in once in a browser; a pass saves the settings")
        test.add_argument("--no-wait", action="store_true", help="Print the link and return")
        AccountsEnterpriseModeAdmin.add_parser(sub)
        AccountsEnterpriseLinkAdmin.add_parser(sub)
        AccountsEnterpriseRecheckAdmin.add_parser(sub)
        AccountsEnterpriseAssignmentAdmin.add_parser(sub)

    @staticmethod
    def say(text: str) -> None:
        """One line of output."""
        sys.stdout.write(text + "\n")
        sys.stdout.flush()

    @classmethod
    def run(cls, args: argparse.Namespace, store: AccountsStore | None = None) -> int:
        """Runs one sub-command; 1 for a refusal, 2 without a sub-command."""
        command = getattr(args, "sso_command", None)
        if command is None:
            cls.say(
                "❌ Say what to do: show, set, secret, ca, endpoints, approve, test, mode, preview"
            )
            return 2
        from dreamference.node.node_settings import NodeSettings

        if NodeSettings.pinned_primary():
            cls.say("❌ This node is a secondary: run `ragon-admin node sso` on the primary.")
            return 1
        state = AccountsEnterpriseStore(store or AccountsStore())
        try:
            name = command.replace("-", "_")
            owner: type = AccountsEnterpriseLinkAdmin if name in LINK_COMMANDS else cls
            if name in MODE_COMMANDS:
                owner = AccountsEnterpriseModeAdmin
            if name in RECHECK_COMMANDS:
                owner = AccountsEnterpriseRecheckAdmin
            if name in ASSIGNMENT_COMMANDS:
                owner = AccountsEnterpriseAssignmentAdmin
            return getattr(owner, f"do_{name}")(args, state)
        except (EnterpriseError, AccountsError) as error:
            cls.say(f"❌ {error}")
            return 1

    @classmethod
    def audit(cls, state: AccountsEnterpriseStore, result: str) -> None:
        """The journal's line for a change of settings."""
        state.accounts.audit("oidc-config", "-", "cli", result)

    @classmethod
    def show_revision(
        cls, name: str, config: dict[str, Any] | None, state: AccountsEnterpriseStore
    ) -> None:
        """One revision without its secret."""
        if config is None:
            cls.say(f"{name}: none")
            return
        cls.say(f"{name}: revision {config['revision']}")
        cls.say(f"  label: {config['label'] or '-'}")
        cls.say(f"  issuer: {config['issuer'] or '-'}")
        cls.say(f"  client id: {config['client_id'] or '-'}")
        cls.say(f"  client secret: {'configured' if config['sealed_secret'] else 'none'}")
        cls.say(f"  imported CA: {'yes' if config['ca'] else 'no'}")
        cls.say(
            "  callback to register: "
            + AccountsEnterpriseFlow.redirect_uri(config, state.accounts.primary_name)
        )
        if config["endpoints"]:
            cls.say(f"  endpoints ({'approved' if config['approved'] else 'NOT approved'}):")
            for endpoint in ENDPOINTS:
                cls.say(f"    {endpoint}: {config['endpoints'][endpoint]}")
        else:
            cls.say("  endpoints: not discovered")

    @classmethod
    def do_show(cls, args: argparse.Namespace, state: AccountsEnterpriseStore) -> int:
        """`sso show`."""
        del args
        cls.say(f"mode: {state.mode()}")
        cls.show_revision("active", state.config(SLOT_ACTIVE), state)
        cls.show_revision("staged", state.config(SLOT_STAGED), state)
        last = state.state("last_test")
        cls.say(f"last test: {last or 'none'}")
        return 0

    @classmethod
    def staged_changes(
        cls,
        issuer: str | None,
        client_id: str | None,
        label: str | None,
        web_origin: str | None,
    ) -> dict[str, str]:
        """The checked settings to stage (shared with the Admin API's `node.sso.set`).

        Raises:
            EnterpriseError: For a bad URL, a web origin with a path, or nothing to set.
        """
        changes: dict[str, str] = {}
        if issuer is not None:
            changes["issuer"] = EnterpriseProvider.check_url(issuer, "issuer")
        if client_id is not None:
            changes["client_id"] = client_id
        if label is not None:
            changes["label"] = label
        if web_origin is not None:
            origin = EnterpriseProvider.check_url(web_origin.rstrip("/"), "web origin")
            if urllib.parse.urlsplit(origin).path:
                raise EnterpriseError(
                    "bad-url",
                    "The web origin must be just scheme and host (for example https://ragon.example.org), without a "
                    "path. Repeat the command with the path removed.",
                )
            changes["web_origin"] = origin
        if not changes:
            raise EnterpriseError(
                "nothing",
                "Nothing to set. Give at least one of --issuer, --client-id, --label or --web-origin.",
            )
        return changes

    @classmethod
    def do_set(cls, args: argparse.Namespace, state: AccountsEnterpriseStore) -> int:
        """`sso set`."""
        state.edit(**cls.staged_changes(args.issuer, args.client_id, args.label, args.web_origin))
        cls.audit(state, "staged")
        cls.say("✅ Staged. It takes effect when `ragon-admin node sso test` passes.")
        return 0

    @classmethod
    def read_secret(cls, path: Path | None) -> str:
        """The secret from a file, a pipe or a prompt without echo."""
        if path is not None:
            try:
                text = path.read_text()[: MAX_SECRET + 1]
            except (OSError, UnicodeDecodeError) as error:
                raise EnterpriseError(
                    "secret",
                    f"The secret file {path} cannot be read ({error.__class__.__name__}). Check the path and that you"
                    f" may read it, or pipe the secret in instead.",
                ) from error
        elif sys.stdin.isatty():
            text = getpass.getpass("Client secret: ")
        else:
            text = sys.stdin.read(MAX_SECRET + 1)
        return cls.checked_secret(text.rstrip("\r\n"))

    @classmethod
    def checked_secret(cls, text: str) -> str:
        """The secret, once it is one non-empty line of bounded length."""
        if not text or len(text) > MAX_SECRET or NEWLINE in text:
            raise EnterpriseError(
                "secret",
                f"The secret must be one non-empty line of at most {MAX_SECRET} characters. Copy it again without"
                f" line breaks, or give it with --file.",
            )
        return text

    @classmethod
    def do_secret(cls, args: argparse.Namespace, state: AccountsEnterpriseStore) -> int:
        """`sso secret`."""
        state.edit(secret=cls.read_secret(args.file))
        cls.audit(state, "secret-staged")
        cls.say("✅ Secret staged.")
        return 0

    @classmethod
    def do_ca(cls, args: argparse.Namespace, state: AccountsEnterpriseStore) -> int:
        """`sso ca`."""
        if args.clear == (args.file is not None):
            raise EnterpriseError(
                "ca", "Give exactly one of a PEM file path (`sso ca <file>`) or --clear."
            )
        pem = ""
        if args.file is not None:
            try:
                pem = args.file.read_text()[:MAX_CA]
                EnterpriseHttp.tls_context(pem)
            except (OSError, ValueError, ssl.SSLError) as error:
                raise EnterpriseError(
                    "ca",
                    f"{args.file} is not a readable PEM certificate file (it must start with -----BEGIN "
                    f"CERTIFICATE-----). Export the CA again as PEM, or use --clear to trust the system CAs.",
                ) from error
        state.edit(ca=pem)
        cls.audit(state, "ca-staged")
        cls.say("✅ CA staged; discover and approve the endpoints again.")
        return 0

    @classmethod
    def do_endpoints(cls, args: argparse.Namespace, state: AccountsEnterpriseStore) -> int:
        """`sso endpoints`: discover, stage unapproved, show."""
        del args
        config = state.staged_or_active()
        if config is None or not config["issuer"]:
            raise EnterpriseError(
                "not-configured",
                "No issuer is set. Run `ragon-admin node sso set --issuer <https url>` first.",
            )
        provider = EnterpriseProvider(EnterpriseHttp(AccountsEnterpriseFlow.airgapped))
        found = provider.discover(config["issuer"], config["ca"])
        if found != config["endpoints"]:
            config = state.edit(endpoints=found, approved=False)
        for endpoint in ENDPOINTS:
            cls.say(f"{endpoint}: {found[endpoint]}")
        cls.say(
            "✅ Already approved."
            if config["approved"]
            else "Check them, then `ragon-admin node sso approve`."
        )
        return 0

    @classmethod
    def do_approve(cls, args: argparse.Namespace, state: AccountsEnterpriseStore) -> int:
        """`sso approve`."""
        del args
        config = state.staged_or_active()
        if config is None or not config["endpoints"]:
            raise EnterpriseError("not-discovered", "Run `ragon-admin node sso endpoints` first.")
        state.edit(approved=True)
        cls.audit(state, "endpoints-approved")
        cls.say("✅ Endpoints approved.")
        return 0

    @classmethod
    def do_test(cls, args: argparse.Namespace, state: AccountsEnterpriseStore) -> int:
        """`sso test`: a one-time link, then the outcome of the browser round trip."""
        ticket, link = cls.test_link(state)
        cls.say(f"Open within 5 minutes and sign in as an assigned test user:\n{link}")
        if args.no_wait:
            return 0
        return cls.wait_for_test(state, ticket)

    @classmethod
    def test_link(cls, state: AccountsEnterpriseStore) -> tuple[str, str]:
        """A test ticket and the one-time page link carrying it (shared with `node.sso.test`).

        Raises:
            EnterpriseError: When the settings are not complete and approved.
        """
        config = state.staged_or_active()
        if (
            config is None
            or not config["approved"]
            or not config["client_id"]
            or not config["sealed_secret"]
        ):
            raise EnterpriseError(
                "not-configured",
                "The settings are not complete. Run `ragon-admin node sso show` to see what is missing: "
                "set the issuer and client ID (`sso set`), stage the secret (`sso secret`), "
                "then `sso endpoints` and `sso approve`.",
            )
        ticket = state.make_ticket(config["revision"])
        redirect = AccountsEnterpriseFlow.redirect_uri(config, state.accounts.primary_name)
        origin = redirect[: -len("/auth/enterprise/callback")]
        return ticket, f"{origin}{TEST_PATH}#{ticket}"

    @classmethod
    def wait_for_test(cls, state: AccountsEnterpriseStore, ticket: str) -> int:
        """Waits for the browser round trip of one test ticket and says how it went."""
        deadline = time.monotonic() + TRANSACTION_LIFETIME_S
        outcome = None
        while outcome is None and time.monotonic() < deadline:
            time.sleep(1)
            outcome = state.ticket_outcome(ticket)
        if outcome is None:
            cls.say("❌ No answer; the active settings are unchanged.")
            return 1
        if not outcome["ok"]:
            cls.say(f"❌ {outcome['message']} The active settings are unchanged.")
            return 1
        identity = outcome["identity"]
        cls.say(f"✅ Passed: issuer {identity['issuer']}, subject {identity['subject']}. Saved.")
        return 0
