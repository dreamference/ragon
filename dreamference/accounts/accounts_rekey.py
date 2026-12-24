"""Re-issues the bridge binding keys of a node updated from 0.9.9.2 (AUTH §14.1).

The accounts service of 0.9.10.1 and later accepts a bridge's binding key only if the primary
recorded it when it minted it. A binding made by 0.9.9.2 has no such record, so its bridge is
refused. `ragon-admin node user rekey-bridges` (run by the release installer on a node) finds those
bindings and, one by one, mints a tracked key, hands it to the bridge and revokes the old one. The
key travels on a pipe or into a 0600 file, never on a command line or in the output. A binding that
could not be handed over keeps its old key and is tried again on the next run.
"""

import json
import os
import sqlite3
import subprocess
import tempfile
from collections.abc import Callable
from pathlib import Path
from typing import Any, Final

from dreamference.accounts.accounts_bindings import AccountsBindings
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.config.file_lock import FileLock

SIGNAL: Final[str] = "signal"
SIGNAL_BRIDGE: Final[str] = "/usr/local/lib/ragon/ragon-signal"
SIGNAL_ACCOUNT: Final[str] = "ragon-signal"
SIGNAL_STATE: Final[str] = "/var/lib"
STEP_TIMEOUT_S: Final[int] = 120

Run = Callable[..., "subprocess.CompletedProcess[str]"]


class AccountsRekey:
    """The key hand-over for each chat kind."""

    def __init__(
        self,
        store: AccountsStore,
        *,
        root: Path = Path("/"),
        chat_dir: Path | None = None,
        run: Run = subprocess.run,
    ) -> None:
        """Binds to the store and the places a key is handed over.

        Args:
            store: The primary's accounts.
            root: The filesystem root (a test points it at a temporary tree).
            chat_dir: The folder of the chat bridges' `bindings.json`; None: the node's own.
            run: How a command runs (a test scripts it).
        """
        self.bindings = AccountsBindings(store)
        self.root = root
        self.chat_dir = chat_dir
        self.run = run
        self.notes: list[str] = []

    def pending(self) -> list[dict[str, str]]:
        """The bindings that still hold a key 0.9.9.2 minted."""
        return self.bindings.legacy()

    def rekey_all(self, *, dry_run: bool = False) -> list[str]:
        """Re-issues every legacy binding's key.

        Args:
            dry_run: Only name what would be done.

        Returns:
            list[str]: One line per binding; a line starting `❌` did not finish.
        """
        lines: list[str] = []
        for item in self.pending():
            kind, identity = item["chat_kind"], item["chat_identity"]
            label = f"{kind} {identity} of {item['username']}"
            if dry_run:
                lines.append(f"would re-issue the key of {label}")
                continue
            self.notes.clear()
            try:
                done = self.bindings.rekey(kind, identity, self.deliverer(kind, identity))
            except (AccountsError, OSError, sqlite3.Error, subprocess.SubprocessError) as error:
                lines.append(
                    f"❌ {label}: {error}; the old key stays, run this again after fixing it"
                )
                continue
            if done is not None and self.notes:
                lines.append(f"❌ {label}: {'; '.join(self.notes)}")
            elif done is not None:
                lines.append(f"✅ re-issued the key of {label}")
        for item in self.bindings.legacy(live=False):
            lines.append(
                f"left alone: the bridge key of {item['chat_kind']} {item['chat_identity']} of"
                f" {item['username']} was revoked; unbind it, or bind it again by hand"
            )
        return lines

    def deliverer(self, kind: str, identity: str) -> Callable[[str, str], None]:
        """The hand-over for one binding."""

        def deliver(username: str, key: str) -> None:
            if kind == SIGNAL:
                self.to_signal(username, key, identity)
            else:
                self.to_chat_file(kind, username, key, identity)

        return deliver

    def signal_states(self) -> list[tuple[str, Path]]:
        """The bridge accounts and state folders of this node (`default` first)."""
        base = self.root / SIGNAL_STATE.lstrip("/")
        found: list[tuple[str, Path]] = []
        if base.is_dir():
            for entry in sorted(base.iterdir()):
                if entry.name == SIGNAL_ACCOUNT or entry.name.startswith(SIGNAL_ACCOUNT + "-"):
                    found.append((entry.name, entry))
        return found

    def as_account(self, account: str, *command: str, stdin: str | None = None) -> str:
        """Runs `ragon-signal <command>` as the bridge's account; its stdout."""
        done = self.run(
            ["sudo", "-n", "-u", account, SIGNAL_BRIDGE, *command],
            input=stdin,
            capture_output=True,
            text=True,
            timeout=STEP_TIMEOUT_S,
            check=False,
        )
        if done.returncode != 0:
            raise AccountsError(f"ragon-signal {command[0]} failed (exit {done.returncode})")
        return str(done.stdout)

    def number_of(self, account: str, state: Path) -> str | None:
        """The Signal number a bridge serves (`ragon-signal credential`), None when unreadable."""
        try:
            out = self.as_account(account, "credential", "--state", self.on_host(state))
        except AccountsError:
            return None
        for line in reversed(out.splitlines()):
            if line.lstrip().startswith("{"):
                try:
                    value: Any = json.loads(line)
                except ValueError:
                    return None
                number = value.get("account") if isinstance(value, dict) else None
                return number if isinstance(number, str) else None
        return None

    def on_host(self, path: Path) -> str:
        """A path under the root as the host sees it."""
        return "/" + path.relative_to(self.root).as_posix()

    def to_signal(self, username: str, key: str, identity: str) -> None:
        """Stops the bridge, pipes the binding to `account-bind`, starts it again."""
        for account, state in self.signal_states():
            if self.number_of(account, state) != identity:
                continue
            unit = (
                "ragon-signal.service"
                if account == SIGNAL_ACCOUNT
                else (f"ragon-signal@{account.removeprefix(SIGNAL_ACCOUNT + '-')}.service")
            )
            # A unit a failed run left stopped is started again on the retry: running (or enabled)
            # is what a bridge is for.
            wanted = (
                self.systemctl("is-active", "--quiet", unit) == 0
                or self.systemctl("is-enabled", "--quiet", unit) == 0
            )
            if self.systemctl("stop", unit) != 0:
                raise AccountsError(f"{unit} could not be stopped, so its key was not replaced")
            payload = json.dumps({"username": username, "key": key, "identity": identity})
            failure: AccountsError | None = None
            try:
                self.as_account(
                    account, "account-bind", "--state", self.on_host(state), stdin=payload
                )
            except (AccountsError, subprocess.SubprocessError) as error:
                # A timeout is a failed hand-over like a non-zero exit: the unit is still started
                # again below, and the old key stays.
                failure = (
                    error
                    if isinstance(error, AccountsError)
                    else AccountsError("ragon-signal account-bind did not finish in time")
                )
            try:
                restarted = not wanted or self.systemctl("start", unit) == 0
            except subprocess.SubprocessError:
                # The hand-over is done: a start that times out must not roll the key back.
                restarted = False
            if failure is not None and not restarted:
                raise AccountsError(f"{failure}; and {unit} did not start again")
            if failure is not None:
                raise failure
            if not restarted:
                # The bridge holds the new key and the primary records it: a handed-over key stays
                # committed, and the stopped unit is reported (never silently left down).
                self.notes.append(
                    f"the key was replaced but {unit} did not start again;"
                    f" start it with `sudo systemctl start {unit}`"
                )
            return
        raise AccountsError(f"no Signal bridge on this node serves {identity}")

    def systemctl(self, *args: str) -> int:
        """Runs `systemctl` as root; its exit status."""
        done = self.run(
            ["sudo", "-n", "systemctl", *args],
            capture_output=True,
            text=True,
            timeout=STEP_TIMEOUT_S,
            check=False,
        )
        return int(done.returncode)

    def chat_folder(self, kind: str) -> Path:
        """The folder of the `bindings.json` that holds the pairings of `kind`."""
        if self.chat_dir is not None:
            return self.chat_dir
        from dreamference.admin.chat_actions import AdminChatActions

        return AdminChatActions.bindings_dir(kind)

    def to_chat_file(self, kind: str, username: str, key: str, identity: str) -> None:
        """Replaces the key of `<kind>:<identity>` in the chat bridges' `bindings.json` (0600)."""
        folder = self.chat_folder(kind)
        path = folder / "bindings.json"
        # The chat adapters' own lock (`bindings.lock`): a read-modify-write here must not race
        # an adapter's save, or a stale replace restores a binding that was removed meanwhile.
        flags = os.O_RDWR | os.O_CREAT | getattr(os, "O_NOFOLLOW", 0)  # no O_NOFOLLOW on Windows
        with os.fdopen(os.open(folder / "bindings.lock", flags, 0o600), "r+b") as lock:
            FileLock.lock(lock)
            try:
                self.replace_chat_key(path, kind, username, key, identity)
            finally:
                FileLock.unlock(lock)

    @staticmethod
    def replace_chat_key(path: Path, kind: str, username: str, key: str, identity: str) -> None:
        """The read-modify-write of `to_chat_file`, with the lock held."""
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError) as error:
            raise AccountsError(f"{path.name} of the {kind} bridge is not readable here") from error
        entry = (
            data.get("bindings", {}).get(f"{kind}:{identity}") if isinstance(data, dict) else None
        )
        if not isinstance(entry, dict) or entry.get("username") != username:
            raise AccountsError(f"the {kind} bridge here holds no binding of {identity}")
        entry["key"] = key
        fd, name = tempfile.mkstemp(dir=path.parent, prefix=".bindings-")
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as handle:
                json.dump(data, handle, indent=2)
            Path(name).chmod(0o600)
            Path(name).replace(path)
        except BaseException:
            Path(name).unlink(missing_ok=True)
            raise
