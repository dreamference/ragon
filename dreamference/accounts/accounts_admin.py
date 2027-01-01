"""`ragon-admin node user`: the admin commands of a primary's accounts (AUTH spec §12)."""

import argparse
import contextlib
import getpass
import hashlib
import json
import os
import secrets
import shlex
import shutil
import subprocess
import sys
import time
from collections.abc import Iterator
from pathlib import Path
from typing import Final

from dreamference.accounts.accounts_bindings import AccountsBindings
from dreamference.accounts.accounts_enterprise_enforcement import (
    AccountsEnterpriseEnforcement as Enforcement,
)
from dreamference.accounts.accounts_store import (
    AUDIT_TAG,
    ROLE_ADMIN,
    ROLE_USER,
    AccountsError,
    AccountsStore,
)
from dreamference.accounts.accounts_thread_move import AccountsThreadMove
from dreamference.accounts.accounts_unlocks import AccountsUnlocks
from dreamference.accounts.accounts_usage import AccountsUsage
from dreamference.accounts.lifecycle import AccountLifecycle
from dreamference.accounts.refresh_rotation import RefreshRotation

CMD_LOG: Final[str] = "log"
NO_PASSWORD_INPUT: Final[str] = (
    "No password was entered: the input ended at the prompt. Run this command in a terminal, or"
    " add --no-password and give the user a one-time password with `ragon-admin node user reset`."
    " No account was created."
)
CREATION_REFUSED_CLI: Final[str] = (
    "Company sign-in is required: the person signs in with the company account, which makes"
    " their account (`ragon-admin node sso mode` shows the policy)."
)
STAMP: Final[str] = "%Y-%m-%d %H:%M"
CMD_REKEY: Final[str] = "rekey-bridges"
COMMANDS: Final[tuple[str, ...]] = (
    "list",
    "add",
    "reset",
    "remove",
    "promote",
    "demote",
    "key",
    "bind",
    "unbind",
    "rekey-bridges",
    "move-threads",
    "home",
    "log",
    "usage",
    "legacy-sessions",
    "export",
    "import",
)


_KEY_REPLACED_NOTE = "the key was replaced"


class AccountsAdmin:
    """Parser and dispatch of `ragon-admin node user`."""

    @classmethod
    def add_parser(
        cls, node_subparsers: "argparse._SubParsersAction[argparse.ArgumentParser]"
    ) -> None:
        """Adds `user` and its sub-commands under `ragon-admin node`.

        Args:
            node_subparsers: The `node` parser's sub-parsers.
        """
        user = node_subparsers.add_parser("user", help="Manage the accounts of this primary node")
        sub = user.add_subparsers(dest="user_command")
        listing = sub.add_parser("list", help="Users with role, service flag, created and last use")
        listing.add_argument("--sessions", action="store_true", help="Also every token and binding")
        add = sub.add_parser("add", help="Create a user; the password is read without echo")
        add.add_argument("name", help="The account name")
        add.add_argument(
            "--no-password",
            action="store_true",
            help="Set no known password: nobody sees one; `reset` later gives a one-time password",
        )
        add.add_argument(
            "--exist-ok", action="store_true", help="An existing user of that name is not an error"
        )
        for verb, text in (
            (
                "bind",
                "Bind a chat identity to a user and print the bridge key as JSON (for a pipe)",
            ),
            ("unbind", "Remove a user's binding of a chat identity and revoke its key"),
        ):
            bind = sub.add_parser(verb, help=text)
            bind.add_argument("name", help="The account name")
            bind.add_argument("kind", help="The kind of identity to bind")
            bind.add_argument("identity", help="The identity to bind to the account")
        rekey = sub.add_parser(
            "rekey-bridges",
            help="Give the bridges bound by 0.9.9.2 new binding keys (the release installer runs it)",
        )
        rekey.add_argument("--dry-run", action="store_true", help="Only list the bindings")
        for verb, text in (
            ("reset", "Print a one-time password; the next sign-in must set a new one"),
            ("remove", "Remove a user and revoke tokens, keys and bindings"),
            ("promote", "Make a user an admin"),
            ("demote", "Make an admin a plain user"),
        ):
            sub.add_parser(verb, help=text).add_argument("name", help="The account name")
        key = sub.add_parser("key", help="Mint an API key (shown once) or revoke one by name")
        key.add_argument("name", help="The account name")
        key.add_argument("--name", dest="key_name", default="default", help="The key's name")
        key.add_argument("--revoke", default=None, help="Revoke the key of this name")
        key.add_argument(
            "--json", action="store_true", help="Print the new key as one JSON line (for a pipe)"
        )
        cls._add_move_parser(sub)
        home = sub.add_parser(
            "home",
            help="Write the unit and root script that give a further account its own Unix user,"
            " home and `ragon web` (runs nothing; prints the command to run as root)",
        )
        home.add_argument("name", help="The account name")
        home.add_argument("--port", type=int, required=True, help="Its ragon web's loopback port")
        home.add_argument("--install", type=Path, default=None, help="Default: the ragon on PATH")
        home.add_argument("--out", type=Path, default=None, help="Default: accounts/homes/<id>")
        log = sub.add_parser("log", help="The audit lines from the journal")
        log.add_argument(
            "--admin",
            action="store_true",
            help="The admin audit instead: every Admin mode action of this node",
        )
        log.add_argument("--days", type=int, default=90, help="With --admin: how many days back")
        usage = sub.add_parser("usage", help="Requests and tokens per user per day and client kind")
        usage.add_argument("--days", type=int, default=7, help="How many days back")
        usage.add_argument(
            "--unauthenticated",
            action="store_true",
            help="The requests served without credentials, per day, node, client kind and source",
        )
        legacy = sub.add_parser(
            "legacy-sessions",
            help="Sessions whose client never stores the refresh token it is sent (not rotated)",
        )
        legacy.add_argument("--end", action="store_true", help="Sign every one of them out")
        sub.add_parser("export", help="Print users, roles and key hashes as JSON (never tokens)")
        sub.add_parser("import", help="Import an export").add_argument(
            "file", help="The export file to import"
        )

    @classmethod
    def add_unlock_parser(
        cls, subparsers: "argparse._SubParsersAction[argparse.ArgumentParser]"
    ) -> None:
        """Adds `ragon-admin accounts unlock <user>`."""
        accounts = subparsers.add_parser("accounts", help="Sign-in locks of the accounts")
        sub = accounts.add_subparsers(dest="accounts_command", required=True)
        unlock = sub.add_parser("unlock", help="Clear an account's sign-in lock")
        unlock.add_argument("name", help="The person's account")

    @classmethod
    def run_unlock(cls, args: argparse.Namespace, store: AccountsStore | None = None) -> int:
        """Clears one account's sign-in lock, on the primary."""
        from dreamference.accounts.accounts_service import AccountsService
        from dreamference.node.node_settings import NodeSettings

        pinned = NodeSettings.pinned_primary()
        if pinned:
            cls._say(
                f"❌ This node is a secondary of {pinned}: it keeps no accounts. Run"
                " `ragon-admin accounts unlock` on the primary."
            )
            return 1
        store = store or AccountsStore()
        if args.name.lower() not in {user["username"].lower() for user in store.list_users()}:
            cls._say(f"❌ No account named {args.name}.")
            return 1
        AccountsUnlocks(store).record(
            args.name, shared_throttle=AccountsService.shared_throttle_enabled()
        )
        cls._say(f"✅ {args.name} may sign in again.")
        return 0

    @classmethod
    def _add_move_parser(cls, sub: "argparse._SubParsersAction[argparse.ArgumentParser]") -> None:
        move = sub.add_parser(
            "move-threads",
            help="Move the threads a person's Signal bridge started out of the owner's Ragon home"
            " into the person's own root (copied, verified, then removed; prints one JSON line)",
        )
        move.add_argument("name", help="The person's account")
        move.add_argument("--home", type=Path, default=None, help="The owner's Ragon home")
        move.add_argument(
            "--take",
            type=Path,
            default=None,
            help="A copy of the person's bridge conversation.json",
        )
        move.add_argument(
            "--keep",
            type=Path,
            action="append",
            default=[],
            help="A copy of the owner's bridge conversation.json (repeatable)",
        )
        move.add_argument(
            "--root", type=Path, default=None, help="Default: users/<id> in the data dir"
        )
        move.add_argument("--backup", type=Path, default=None, help="A new folder for the backup")
        move.add_argument("--manifest", type=Path, default=None, help="Where the manifest goes")
        move.add_argument("--dry-run", action="store_true", help="Plan and measure; change nothing")
        move.add_argument(
            "--restore",
            type=Path,
            default=None,
            help="Undo the move this manifest records (refused once either home was used since)",
        )

    @staticmethod
    def _say(text: str) -> None:
        sys.stdout.write(text + "\n")

    @classmethod
    def run(cls, args: argparse.Namespace, store: AccountsStore | None = None) -> int:
        """Runs one sub-command.

        Args:
            args: The parsed arguments.
            store: The store to use; opened at its default path when None.

        Returns:
            int: The exit code.
        """
        command = getattr(args, "user_command", None)
        if command is None:
            cls._say("❌ Say what to do: " + ", ".join(COMMANDS))
            return 2
        if command == CMD_LOG:
            if getattr(args, "admin", False):
                return cls._admin_log(getattr(args, "days", 90))
            return cls._log()
        from dreamference.node.node_settings import NodeSettings

        pinned = NodeSettings.pinned_primary()
        if pinned:  # a secondary keeps no accounts: a user or key made here would never count
            cls._say(
                f"❌ This node is a secondary of {pinned}: it keeps no accounts. Run"
                f" `ragon-admin node user {command}` on the primary."
            )
            return 1
        # Opening the store creates it, and a node with an accounts file calls itself a primary:
        # re-keying bridges on a node that has none opens nothing.
        opens = command != CMD_REKEY or AccountsStore.default_path().exists()
        handler = getattr(cls, f"_do_{command.replace('-', '_')}")
        try:
            if store is None and opens:
                store = AccountsStore()
            if store is None:
                cls._say("No accounts on this node: no bridge binding to re-issue.")
            else:
                handler(args, store)
        except AccountsError as error:
            cls._say(f"❌ {error}")
            return 1
        return 0

    @classmethod
    def _do_list(cls, args: argparse.Namespace, store: AccountsStore) -> None:
        for user in store.list_users(sessions=args.sessions):
            flag = " service" if user["service"] else ""
            last = user["last_use"]
            used = time.strftime(STAMP, time.gmtime(last)) if last else "never"
            created = time.strftime("%Y-%m-%d", time.gmtime(user["created"]))
            cls._say(
                f"{user['username']}\t{user['role']}{flag}\tcreated {created}\tlast use {used}"
            )
            for token in user.get("tokens", []):
                cls._say(f"    session {token['machine']} ({token['client']})")
            for binding in user.get("bindings", []):
                cls._say(f"    binding {binding['kind']}: {binding['identity']}")

    @classmethod
    def _do_add(cls, args: argparse.Namespace, store: AccountsStore) -> None:
        if getattr(args, "exist_ok", False) and any(
            u["username"] == args.name for u in store.list_users()
        ):
            cls._say(f"✅ {args.name} exists already")
            return
        if Enforcement.creation_refused(store, args.name, "cli"):
            raise AccountsError(CREATION_REFUSED_CLI)
        if getattr(args, "no_password", False):
            # A random password nobody sees; the user cannot sign in until `reset` gives a one-time
            # password, and that sign-in must set their own.
            password = secrets.token_urlsafe(32)
        else:
            try:
                password = getpass.getpass("Password: ")
                again = getpass.getpass("Again: ")
            except EOFError as error:
                raise AccountsError(NO_PASSWORD_INPUT) from error
            if password != again:
                raise AccountsError("The two passwords differ.")
        first = store.first_account_open()
        user = store.create_user(args.name, password)
        if getattr(args, "no_password", False):
            store.require_new_password(args.name)
            cls._say(
                f"✅ Created {user['username']} ({user['role']}) with no known password:"
                f" `ragon-admin node user reset {user['username']}` gives a one-time password,"
                " and the first sign-in with it sets the user's own."
            )
        else:
            cls._say(f"✅ Created {user['username']} ({user['role']})")
        if first:
            cls._first_account(store)

    @classmethod
    def _first_account(cls, store: AccountsStore) -> None:
        """The node's first account makes it the primary, as at the sign-in screen (§8.6)."""
        from dreamference.accounts.accounts_migrate import AccountsMigrate
        from dreamference.node.node_identity import NodeIdentity
        from dreamference.node.node_primary_only import NodePrimaryOnly
        from dreamference.node.node_settings import NodeSettings

        if NodeSettings.pinned_primary() or NodePrimaryOnly.on():
            return
        try:
            AccountsMigrate.migrate(store, NodeIdentity.read() or "", [])
        except (AccountsError, OSError) as error:
            cls._say(
                f"⚠️  This node is not the primary yet ({error}): run ragon-admin node migrate."
            )
            return
        cls._say("✅ This node is now the primary: phones and other nodes sign in here.")

    @classmethod
    def _do_reset(cls, args: argparse.Namespace, store: AccountsStore) -> None:
        cls._say(
            f"✅ One-time password for {args.name} (shown once): {store.reset_password(args.name)}"
        )
        cls._say("💡 The next sign-in must set a new password; refresh tokens are revoked.")

    @classmethod
    def _do_remove(cls, args: argparse.Namespace, store: AccountsStore) -> None:
        result = AccountLifecycle(store).start_removal(args.name, "node-admin", allow_service=True)
        cls._say(result["message"])

    @classmethod
    def _do_promote(cls, args: argparse.Namespace, store: AccountsStore) -> None:
        store.set_role(args.name, ROLE_ADMIN)
        cls._say(f"✅ {args.name} is now admin")

    @classmethod
    def _do_demote(cls, args: argparse.Namespace, store: AccountsStore) -> None:
        store.set_role(args.name, ROLE_USER)
        cls._say(f"✅ {args.name} is now user")

    @classmethod
    def _do_key(cls, args: argparse.Namespace, store: AccountsStore) -> None:
        if args.revoke:
            store.revoke_key(args.name, args.revoke)
            cls._say(f"✅ Revoked key {args.revoke} of {args.name}")
        elif getattr(args, "json", False):
            key = store.mint_key(args.name, args.key_name)
            sys.stdout.write(
                json.dumps({"username": args.name, "name": args.key_name, "key": key}) + "\n"
            )
        else:
            cls._say(cls._snippets(store.mint_key(args.name, args.key_name)))

    @classmethod
    def _do_bind(cls, args: argparse.Namespace, store: AccountsStore) -> None:
        user = store.user_by_name(args.name)
        bound = AccountsBindings(store).bind(user, args.kind, args.identity)
        # One JSON line on stdout and nothing else: it is piped to the bridge (the key is a secret
        # and never belongs on a command line).
        sys.stdout.write(
            json.dumps(
                {
                    "username": bound["username"],
                    "key": bound["key"],
                    "identity": bound["chat_identity"],
                    "id": bound["id"],
                }
            )
            + "\n"
        )

    @classmethod
    def _do_rekey_bridges(cls, args: argparse.Namespace, store: AccountsStore) -> None:
        from dreamference.accounts.accounts_rekey import AccountsRekey

        lines = AccountsRekey(store).rekey_all(dry_run=bool(args.dry_run))
        for line in lines or ["No binding holds a key from 0.9.9.2."]:
            cls._say(line)
        failed = [line for line in lines if line.startswith("❌")]
        if any(_KEY_REPLACED_NOTE not in line for line in failed):
            raise AccountsError("Some bridges kept their old key.")
        if failed:
            # Restart-only: the new key is in place, so a rerun has nothing to do.
            raise AccountsError(
                "Every bridge holds its new key, but a unit is stopped: start it as the line says."
            )

    @classmethod
    def _do_unbind(cls, args: argparse.Namespace, store: AccountsStore) -> None:
        user = store.user_by_name(args.name)
        bindings = AccountsBindings(store)
        kind = bindings.check_kind(args.kind)
        if bindings.remove(user["user_id"], bindings.binding_id(kind, args.identity)):
            cls._say(f"✅ Unbound {kind} {args.identity} from {args.name}; its key is revoked")
        else:
            cls._say(f"✅ {args.name} has no {kind} binding of {args.identity}")

    @classmethod
    def _do_home(cls, args: argparse.Namespace, store: AccountsStore) -> None:
        from dreamference.accounts.accounts_home import AccountsHome

        user = store.user_by_name(args.name)
        install = args.install or AccountsHome.default_install()
        if install is None:
            raise AccountsError("No ragon on PATH: name the install with --install.")
        short = AccountsHome.short_id(str(user["user_id"]))
        out = args.out or Path.home() / ".local/share/dreamference/accounts/homes" / short
        done = AccountsHome.render(user, args.port, install, out)
        cls._say(f"✅ Wrote {done['unit_file']} and {done['script']} (nothing run yet)")
        cls._say(f"💡 As root: sudo bash {done['script']}")

    @classmethod
    def _do_move_threads(cls, args: argparse.Namespace, store: AccountsStore) -> None:
        # A dry run with its own --root plans before the account exists (the owner script's preview).
        preview = bool(args.dry_run and args.root)
        user_id = "" if preview else str(store.user_by_name(args.name)["user_id"])
        if args.restore:
            record = json.loads(args.restore.read_text(encoding="utf-8"))
            tops = [Path(record["home"]), Path(record["root"])]
            with cls._handing_back(tops[0], tops[1:]):  # `restore` takes the lock
                after = AccountsThreadMove.restore(record, args.restore)
            restored = {"restored": list(record["moved"]), "owner_threads": len(after["threads"])}
            sys.stdout.write(json.dumps(restored) + "\n")
            return
        if args.home is None or args.take is None:
            raise AccountsError("move-threads needs --home and --take (or --restore MANIFEST)")
        data = Path.home() / ".local/share/dreamference"
        stamp = AccountsThreadMove.stamp()
        root = args.root or data / "users" / user_id
        backup = args.backup or data / "backups" / f"move-threads-{stamp}"
        manifest = args.manifest or data / "backups" / f"move-threads-{stamp}.manifest.json"
        cls._need_access(args.home, root, write=not args.dry_run)
        AccountsThreadMove.refuse_shared(args.home, root)
        take = AccountsThreadMove.conversation_threads(args.take)
        keep = [t for path in args.keep for t in AccountsThreadMove.conversation_threads(path)]
        # A dry run changes nothing, so it takes no lock.
        held = (
            contextlib.nullcontext()
            if args.dry_run
            else AccountsThreadMove.locked(args.home, root, create_root=root)
        )
        with cls._handing_back(args.home, [root, backup, manifest]), held:
            plan = AccountsThreadMove.plan(args.home, root, take, keep)
            if not args.dry_run:
                AccountsThreadMove.prepare_root(args.home, root, user_id)
                AccountsThreadMove.finish(args.home, root, plan["finish"])
            result = AccountsThreadMove.move(
                args.home,
                root,
                plan["move"],
                backup,
                dry_run=args.dry_run,
                copied=lambda so_far: AccountsThreadMove.write_manifest(
                    manifest, {**so_far, "plan": plan}
                ),
            )
            AccountsThreadMove.write_manifest(manifest, {**result, "plan": plan})
        before, after = result["before"], result["after"]
        summary = {
            "dry_run": args.dry_run,
            "root": str(root),
            "moved": plan["move"],
            # A finished thread is in their root and gone from the owner's home, as an earlier one is.
            "already": plan["already"] + ([] if args.dry_run else plan["finish"]),
            "finish": plan["finish"],
            "uncertain": plan["uncertain"],
            "uninspected_rollouts": plan["uninspected_rollouts"],
            "owner_threads": [len(before["home"]["threads"]), len(after["home"]["threads"])],
            "root_threads": [len(before["root"]["threads"]), len(after["root"]["threads"])],
            "backup": str(backup) if plan["move"] and not args.dry_run else "",
            "manifest": str(manifest),
        }
        sys.stdout.write(json.dumps(summary) + "\n")

    @classmethod
    def _need_access(cls, home: Path, root: Path, *, write: bool) -> None:
        """Refuses, before anything is touched, a move this Unix user cannot make.

        A further account's own home (`ragon-admin node user home`) is `0700` and belongs to its
        own Unix user, so only root reaches it; the refusal names the line to run instead.

        Raises:
            AccountsError: The owner's home or the person's root is out of this user's reach.
        """
        mode = os.R_OK | os.X_OK | (os.W_OK if write else 0)
        for folder in (cls._nearest_seen(home), cls._nearest_seen(root)):
            if not os.access(folder, mode):
                # The console script's own path; started some other way (`python -c`), the
                # `ragon-admin` on PATH. Absolute either way: sudo's PATH leaves out ~/.local/bin.
                found = shutil.which(sys.argv[0]) if Path(sys.argv[0]).is_file() else None
                program = found or shutil.which("ragon-admin") or "ragon-admin"
                program = str(Path(program).absolute()) if Path(program).is_file() else program
                line = shlex.join(["sudo", "env", f"HOME={Path.home()}", program, *sys.argv[1:]])
                raise AccountsError(
                    f"{folder} belongs to another Unix user (an account's own home is 0700), so"
                    f" the move needs root. Run it as: {line}"
                )

    @staticmethod
    def _nearest_seen(path: Path) -> Path:
        """The path, or the nearest folder above it, that this Unix user can look up.

        A path inside another user's `0700` folder can be neither found nor ruled out (looking it
        up is refused), so the folder that refuses is the one this user cannot use.
        """
        for candidate in (path, *path.parents):
            try:
                candidate.stat()
            except (FileNotFoundError, NotADirectoryError, PermissionError):
                continue
            return candidate
        return Path(path.anchor or "/")

    @classmethod
    @contextlib.contextmanager
    def _handing_back(cls, home: Path, others: list[Path]) -> Iterator[None]:
        """Around a move or a restore run as root: what it wrote goes back to its owners after.

        The owner's home gets back only what root did not own before; the person's root, the
        backup and the manifest get back everything root owns in them
        (`AccountsThreadMove.hand_back`). Nothing happens unless this process is root.
        """
        before = (
            AccountsThreadMove.owned_by_root(home)
            if hasattr(os, "geteuid") and os.geteuid() == 0
            else frozenset()
        )
        try:
            yield
        finally:
            AccountsThreadMove.hand_back(home, before)
            for top in others:
                AccountsThreadMove.hand_back(top)

    @classmethod
    def _do_usage(cls, args: argparse.Namespace, store: AccountsStore) -> None:
        if getattr(args, "unauthenticated", False):
            for count in AccountsUsage(store).unauthenticated(args.days):
                cls._say(
                    f"{count['day']}\t{count['node_id']}\t{count['client_kind']}\t"
                    f"{count['source']}\t{count['requests']} requests"
                )
            return
        for row in store.usage(args.days):
            cls._say(
                f"{row['day']}\t{row['username']}\t{row['client_kind']}\t{row['requests']} requests\t"
                f"{row['input_tokens']} in\t{row['output_tokens']} out"
            )

    @classmethod
    def _do_legacy_sessions(cls, args: argparse.Namespace, store: AccountsStore) -> None:
        rotation = RefreshRotation(store)
        if args.end:
            cls._say(f"✅ Ended {rotation.end_legacy_sessions()} legacy sessions")
            return
        found = rotation.legacy_sessions()
        cls._say(f"{len(found)} legacy sessions")
        for item in found:
            cls._say(f"    {item['username']}\t{item['machine']} ({item['client_id']})")

    @classmethod
    def _do_export(cls, args: argparse.Namespace, store: AccountsStore) -> None:
        cls._say(store.export_json())

    @classmethod
    def _do_import(cls, args: argparse.Namespace, store: AccountsStore) -> None:
        cls._say(f"✅ Imported {store.import_json(Path(args.file).read_text())} user(s)")

    @classmethod
    def _snippets(cls, key: str) -> str:
        from dreamference.node.cluster_door_setup import ClusterDoorSetup
        from dreamference.vllm_server.model_gate_service import CA_PATH

        node, problem = ClusterDoorSetup.client_address()
        if node is None:
            return (
                f"✅ Key (shown once): {key}\n\n⚠️  {problem}\n"
                "   Do not use the key at that name yet. When `ragon-admin node door` shows the name "
                "as published, make a new key to get the set-up lines."
            )
        return (
            f"✅ Key (shown once): {key}\n\n"
            f'model_provider = "ragon"\n[model_providers.ragon]\nname = "Ragon"\n'
            f'base_url = "{node}/v1"\nwire_api = "responses"\nenv_key = "OPENAI_API_KEY"\n\n'
            f"export OPENAI_BASE_URL={node}/v1\nexport OPENAI_API_KEY={key}\n\n"
            + cls._trust_lines(node + CA_PATH, ClusterDoorSetup.client_authority(node))
        )

    @classmethod
    def _trust_lines(cls, url: str, authority: bytes | None) -> str:
        """Returns the lines that make another computer trust this machine's authority, no other's.

        `curl -k` takes whatever answers at the name, so the file's SHA-256 is checked before any
        tool is told to trust it, and before it takes the place of one that is trusted already.
        """
        if authority is None:
            return "⚠️  This machine has no certificate authority yet, so other computers cannot trust it."
        return (
            "# On the computer that uses the key, so that it trusts this primary and no other:\n"
            f"curl -fsSk {url} -o ragon-ca.pem.new &&\n"
            f"  echo '{hashlib.sha256(authority).hexdigest()}  ragon-ca.pem.new' |\n"
            "  $(command -v sha256sum || echo shasum) -c - &&\n"
            "  mv ragon-ca.pem.new ragon-ca.pem &&\n"
            '  export SSL_CERT_FILE="$PWD/ragon-ca.pem" REQUESTS_CA_BUNDLE="$PWD/ragon-ca.pem" \\\n'
            '    NODE_EXTRA_CA_CERTS="$PWD/ragon-ca.pem"'
        )

    @classmethod
    def _admin_log(cls, days: int) -> int:
        from dreamference.audit.admin_audit import AdminAudit

        for line in AdminAudit().report(days):
            cls._say(line)
        return 0

    @classmethod
    def _log(cls) -> int:
        try:
            result = subprocess.run(
                ["journalctl", "--no-pager", "-t", AUDIT_TAG, "-o", "short-iso"],
                capture_output=True,
                text=True,
                check=False,
                timeout=30,
            )
        except (OSError, subprocess.SubprocessError):
            cls._say("❌ journalctl is not available")
            return 1
        sys.stdout.write(result.stdout)
        return result.returncode
