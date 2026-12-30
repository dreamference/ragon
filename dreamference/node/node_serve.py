"""What a paired key may ask this node for (specs/DREAMFERENCE_RAGON_NODE.md §12.4, §13.2).

`ragon-admin node serve-job` is the forced command of every paired key: sshd ignores what the
client asked to run and starts this instead, with the request in `SSH_ORIGINAL_COMMAND`. Anything
that is not one of the operations below is refused, so the key cannot open a shell, and every
operation is carried out by this node's own `ragon-admin`, with its own host-safety checks.
Nothing sent from outside can skip them.
"""

import contextlib
import getpass
import hashlib
import hmac
import json
import os
import re
import secrets
import shlex
import socket
import subprocess
import sys
import threading
from collections.abc import Iterator, Sequence
from pathlib import Path
from typing import TYPE_CHECKING, Any, Final

from dreamference.config.file_lock import FileLock
from dreamference.node.key_line import KeyLine
from dreamference.node.key_stays_error import KeyStaysError
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import (
    INFO_OPERATION,
    MIN_KEY_FIELDS,
    NODE_ID,
    PAIRING_PREFIX,
    PAIRING_PROBE_PREFIX,
    ROLE_KEY_PREFIX,
    ROLE_OPERATION,
    WINDOWS_EXECUTABLE_SUFFIX,
    WIPE_TOKEN_PREFIX,
    NodePairing,
)
from dreamference.node.node_refusal import ADMIN_REFUSES, REFUSED_EXIT
from dreamference.node.node_settings import NodeSettings
from dreamference.node.old_way_nodes import FOLLOWS
from dreamference.node.secondary_pairing_record import SecondaryPairingRecord

if TYPE_CHECKING:
    from dreamference.advisor.own_stage import OwnStage

WINDOWS: Final[str] = "win32"
WINDOWS_OS: Final[str] = "nt"

# A paired sender's copy of one signed adapter (RAGON_ADAPTERS §6.4), after the model.
RECEIVE_OPERATION: Final[str] = "adapter-receive"

# A neighbour at the same site switching one of this node's configured smart plugs (node_power_cycle.py).
POWER_OPERATION: Final[str] = "power-plug"

# A model key as the matrix spells them. Checked before the matrix is consulted, so nothing with
# a space, a slash or an option's leading dash ever reaches a command line.
MODEL_KEY: Final[re.Pattern] = re.compile(r"[a-z0-9][a-z0-9._-]{1,80}")

REFUSAL: Final[str] = (
    f"{ADMIN_REFUSES}"
    "(info, status, monitor-status, start, stop, set-model <key>, first-model <key>, model-receive <key>, "
    "adapter-receive, certificate-read, certificate-install, "
    "cluster-leave, unpair, wipe <token>, jobs, night tasks and the forge's)."
)

# A size or an offset in a request: ASCII digits that int() takes (str.isdigit also passes "²").
COUNT: Final[re.Pattern] = re.compile(r"[0-9]{1,19}")
MAX_NAMED: Final[int] = 10  # paths that a wipe names as left, before it counts the others
GIT_RECEIVE: Final[str] = "git-receive-pack"
# The two git services a job's push and fetch ask for, and the only path shape they may name.
GIT_SERVICES: Final[tuple] = (GIT_RECEIVE, "git-upload-pack")
GIT_PATH: Final[re.Pattern] = re.compile(r"/?jobs/([A-Za-z0-9][A-Za-z0-9._-]{0,80})\.git")

# The operations that take no argument, and the `ragon-admin` command line each one runs.
ADMIN_COMMANDS: Final[dict] = {
    "status": ["status"],
    "stop": ["server", "stop"],
    "start": ["server", "start"],
}
MAX_CERT_BYTES: Final[int] = 8192
MONITOR_STATUS_OPERATION: Final[str] = "monitor-status"
MONITOR_STATUS_MAX_ARGUMENTS: Final[int] = 1
SET_MODEL_OPERATION: Final[str] = "set-model"
FIRST_MODEL_OPERATION: Final[str] = "first-model"
UNPAIR_OPERATION: Final[str] = "unpair"
WIPE_OPERATION: Final[str] = "wipe"
# The primary removed this node (node_leave.py): the cluster's secrets go, the owner's data stays.
LEAVE_OPERATION: Final[str] = "cluster-leave"
MODEL_SYNC_VERSION: Final[str] = "model-sync-version"
MODEL_SYNC_RECEIVE: Final[str] = "model-sync-v2"
MODEL_RECEIVE_OPERATION: Final[str] = "model-receive"
# The cluster certificate (node_certificate_receiver.py): the request, and the signed answer.
CERTIFICATE_OPERATIONS: Final[tuple[str, ...]] = ("certificate-read", "certificate-install")
PAIRING_OPERATIONS: Final[tuple[str, ...]] = (
    UNPAIR_OPERATION,
    ROLE_OPERATION,
    *CERTIFICATE_OPERATIONS,
)
MODEL_OPERATIONS: Final[tuple[str, ...]] = (
    FIRST_MODEL_OPERATION,
    MODEL_SYNC_VERSION,
    MODEL_SYNC_RECEIVE,
    MODEL_RECEIVE_OPERATION,
)
MODEL_RECEIVE_ARGUMENTS: Final[int] = 2  # <key> <size>
JOB_SUBMIT: Final[str] = "job-submit"
JOB_LIST: Final[str] = "job-list"
JOB_FETCHED: Final[str] = "job-fetched"
JOB_OUT: Final[str] = "job-out"
JOB_LOGS: Final[str] = "job-logs"
JOB_CANCEL: Final[str] = "job-cancel"
LOG_ARGUMENTS: Final[int] = 2  # <job> [<offset>]
AIRGAPPED_ON: Final[str] = "on"
PARENT_SEGMENT: Final[str] = ".."


def _say(message: str, stream=None, flush: bool = False) -> None:
    """Prints one line of the node's output, to stderr when stream says so, flushed when asked.

    The node's callers read these lines over the connection, so the text, the stream and the
    flushing stay exactly as they were.

    Args:
        message: The line, without a trailing newline.
        stream: The stream to write to; stderr when named, stdout otherwise.
        flush: Flush the stream after the line.
    """
    print(message, file=stream, flush=flush)


class NodeServe:
    """The node's side of a pairing."""

    # Set in the thread that holds `keys_lock`, so that it can take it again.
    _keys_held: Final = threading.local()

    @classmethod
    def authorized_keys(cls) -> Path:
        """Locates the authorized keys file.

        Returns:
            Path: `~/.ssh/authorized_keys`.
        """
        return Path("~/.ssh/authorized_keys").expanduser()

    @classmethod
    def admin_executable(cls) -> str:
        """Locates this node's `ragon-admin`.

        Returns:
            str: The absolute path of this node's `ragon-admin`. sshd runs the forced command
            with a minimal PATH, so the line names the program by path.
        """
        suffix = WINDOWS_EXECUTABLE_SUFFIX if sys.platform == WINDOWS else ""
        linked = Path(f"~/.local/bin/ragon-admin{suffix}").expanduser()
        if linked.exists():
            return str(linked)
        # A Windows install keeps its console scripts in `Scripts`, beside the interpreter.
        for folder in (Path(sys.executable).parent, Path(sys.executable).parent / "Scripts"):
            candidate = folder / f"ragon-admin{suffix}"
            if candidate.exists():
                return str(candidate)
        return str(Path(sys.argv[0]).resolve())

    @classmethod
    def lock_exclusive(cls, handle) -> None:
        """Takes an exclusive lock on an open file, on Linux, macOS and Windows.

        Args:
            handle: An open file; the lock lasts until it is closed.
        """
        if sys.platform == WINDOWS or os.name == WINDOWS_OS:
            import msvcrt

            handle.seek(0)
            msvcrt.locking(handle.fileno(), msvcrt.LK_LOCK, 1)  # type: ignore[attr-defined]
            return
        import fcntl

        fcntl.flock(handle, fcntl.LOCK_EX)

    @staticmethod
    def admin_jobs_supported(platform: str | None = None) -> bool:
        """Whether the member can run Admin jobs in Linux user units."""
        from dreamference.admin.runner import LINUX, AdminRunner

        return (platform or AdminRunner.platform_name()) == LINUX

    @classmethod
    def admin_platform_answer(
        cls, action: str, job: bool = False, platform: str | None = None
    ) -> dict | None:
        """The greyed answer when this member's platform cannot carry out `action`, else None.

        Args:
            action: A catalogue action id.
            job: True for a start as a job; jobs are user units, which only Linux members have.
            platform: `linux`, `darwin` or `win32`; this node's when absent.

        Returns:
            dict | None: The runner's greyed answer (`ok` false, `greyed`, `reason`), never a missing action.
        """
        from dreamference.admin.runner import PLATFORM_NAMES, AdminRunner

        platform = platform or AdminRunner.platform_name()
        grey = AdminRunner.platform_answer(action, platform)
        if grey is None and job and not cls.admin_jobs_supported(platform):
            reason = (
                f"This node runs {PLATFORM_NAMES.get(platform, platform)}; "
                "long actions run as jobs, which need Linux for now."
            )
            return {
                "ok": False,
                "summary": reason,
                "fields": {},
                "log": [],
                "once": {},
                "greyed": True,
                "reason": reason,
            }
        return grey

    @classmethod
    def key_tag(cls, public_key: str) -> str:
        """Args: public_key: A public key's text.

        Returns:
            str: A short digest of the key, written into its forced command so that `unpair`,
            which sshd does not tell which key connected, removes that key's line and no other.
        """
        body = public_key.strip().split()[1]
        return hashlib.sha256(body.encode()).hexdigest()[:16]

    @classmethod
    @contextlib.contextmanager
    def keys_lock(cls) -> Iterator[None]:
        """Held from reading `authorized_keys` or the wipe tokens to replacing the file.

        One lock for both, across processes and threads. Whoever holds it may take it again.
        The commands that the fleet runs here over SSH (`under_keys_lock` in `fleet_session.py`) and the
        launcher of a Mac or Windows node (`node_pairing.rs`) take the same file.

        The locks have one order for every path, and none takes them the other way round:
            on a node: the pin (`NodeAdminRuntime.pin_lock`), the advisor stage's (the box, the
                profile: `stage_ended`), then this one. It is the last: nothing inside takes another.
            on a primary: `NodePairing.member_lock`, the known hosts, the advisor stage's, then
                `NodePairing.node_lock`.
        """
        if getattr(cls._keys_held, "value", False):
            yield
            return
        path = cls.authorized_keys().with_name(".ragon-keys.lock")
        path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        with path.open("a+b") as lock:
            FileLock.lock(lock)
            cls._keys_held.value = True
            try:
                yield
            finally:
                cls._keys_held.value = False

    @classmethod
    def authorize(
        cls,
        public_key: str,
        *,
        issue_wipe: bool = True,
        probe_only: bool = False,
        staged_only: bool = False,
    ) -> bool:
        """Authorises a sender's key for `serve-job` only.

        Run on the node, by an ordinary SSH login, during `ragon-admin node add`.

        Args:
            public_key: The sender's public key.
            issue_wipe: Whether the provisioning caller can receive a separate wipe capability.
            probe_only: Installs a node-id probe until approved membership is confirmed.
            staged_only: Promotes such a probe, and adds nothing once it was removed.

        Returns:
            bool: True if the line is in place (it is not added twice).
        """
        try:
            tag = cls.key_tag(public_key)
        except IndexError:
            _say("❌ That is not a public key.")
            return False
        executable = cls.admin_executable()
        probe_tag = f"{PAIRING_PROBE_PREFIX}{tag}"
        arguments = f"node serve-job --key {probe_tag if probe_only else tag}"
        primary = cls.primary_of(public_key)
        try:
            if sys.platform == WINDOWS:
                line = NodePairing.authorized_line(
                    public_key, arguments, windows_executable=executable, primary=primary
                )
            else:
                line = NodePairing.authorized_line(
                    public_key, f"{shlex.quote(executable)} {arguments}", primary=primary
                )
        except ValueError as exc:
            _say(f"❌ Could not authorise this key: {exc}.")
            return False
        from dreamference.node.node_admin_runtime import PIN_COMMENT, NodeAdminRuntime

        if reason := NodeAdminRuntime.pairing_refusal(
            public_key, NodeIdentity.ensure(), persist_pin=not probe_only
        ):
            _say(f"❌ {reason}")
            return False
        with cls.keys_lock():
            path = cls.authorized_keys()
            path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
            existing = path.read_text(encoding="utf-8").splitlines() if path.is_file() else []
            own = [KeyLine.read(entry) for entry in existing]
            tags = {key.tag for key in own if key}
            if staged_only and not tags & {tag, probe_tag}:
                return False
            if probe_only and tag in tags:
                return True
            kept = [
                entry
                for entry, key in zip(existing, own, strict=True)
                if key is None or key.tag not in (tag, probe_tag, f"{ROLE_KEY_PREFIX}{tag}")
            ]
            kept.append(line)
            staging = path.with_name(f".{path.name}.{os.getpid()}.tmp")
            staging.write_text("\n".join(kept) + "\n", encoding="utf-8")
            Path(staging).chmod(0o600)
            Path(staging).replace(path)
            _say(f"✅ Authorised for Ragon node operations only ({path}).")
            if issue_wipe and not probe_only:
                _say(f"{WIPE_TOKEN_PREFIX}{cls.issue_wipe_token(tag)}")
                if f" {PIN_COMMENT}:" in public_key:
                    _say(f"{PAIRING_PREFIX}{NodeSettings.pairing()}")
            return True

    @classmethod
    def finish_pairing(cls, public_key: str) -> bool:
        """Promotes a staged key after the primary has accepted membership, and saved it.

        A key authorised in full before keeps its line and what was added to it, but names its
        primary from now on. Then the former primary's key goes.
        """
        if len(public_key.split()) < MIN_KEY_FIELDS:
            return False
        tag, primary, keys = cls.key_tag(public_key), cls.primary_of(public_key), cls.paired_keys()
        if tag in keys:
            from dreamference.node.node_admin_runtime import NodeAdminRuntime

            if reason := NodeAdminRuntime.pairing_refusal(public_key, NodeIdentity.ensure()):
                _say(f"❌ {reason}")
                return False
            # The pin is written, so no other primary removes the key from here on. Before, a former
            # one's renewal may have done it since the look above.
            if primary and not cls.name_primary(tag, primary):
                return False
        # `authorize` takes the lock of the pin first, so this holds no lock; it looks again.
        elif f"{PAIRING_PROBE_PREFIX}{tag}" not in keys or not cls.authorize(
            public_key, issue_wipe=False, staged_only=True
        ):
            return False
        if primary:
            cls._try_revoke_former(primary)
        return True

    @staticmethod
    def primary_of(public_key: str) -> str:
        """The id of the primary that sends this pairing key to be followed; empty for another."""
        from dreamference.node.node_admin_runtime import PIN_COMMENT

        prefix, _, rest = public_key.strip().split()[-1].partition(":")
        primary = rest.partition(":")[0]
        return primary if prefix == PIN_COMMENT and NODE_ID.fullmatch(primary) else ""

    @classmethod
    def paired_keys(cls) -> dict[str, str]:
        """The tag of each key Ragon authorised here, with the primary its line names (or "")."""
        path = cls.authorized_keys()
        lines = path.read_text(encoding="utf-8").splitlines() if path.is_file() else []
        return {key.tag: key.primary for line in lines if (key := KeyLine.read(line))}

    @classmethod
    def holds(cls, public_key: str) -> bool:
        """Whether this key is authorised here, in full or staged."""
        tag = cls.key_tag(public_key)
        with cls.keys_lock():
            return not {tag, f"{PAIRING_PROBE_PREFIX}{tag}"}.isdisjoint(cls.paired_keys())

    @classmethod
    def lets_in(cls, primary: str) -> bool:
        """Whether a key authorised in full here is this primary's, or may be: its line names none."""
        with cls.keys_lock():
            return any(
                named in ("", primary) and not tag.startswith(PAIRING_PROBE_PREFIX)
                for tag, named in cls.paired_keys().items()
            )

    @classmethod
    def keep_role_key(cls, primary: str) -> None:
        """Lets the primary that this node replaces ask for the accounts role, and nothing else.

        The promotion then removes its full key. Without this line the former primary could not
        learn, once it runs again, that another node was promoted in the meantime.

        Args:
            primary: The id of the primary that this node still follows.

        Raises:
            OSError: The file cannot be written; it is as it was.
        """
        with cls.keys_lock():
            path = cls.authorized_keys()
            lines = path.read_text(encoding="utf-8").splitlines() if path.is_file() else []
            keys = [key for line in lines if (key := KeyLine.read(line))]
            full = [key for key in keys if not key.tag.startswith(PAIRING_PROBE_PREFIX)]
            # A line of an earlier release names no primary; it counts when no other line does.
            own = [key for key in full if key.primary == primary] or [
                key for key in full if not key.primary
            ]
            added = [key.role_only(primary) for key in own]
            if not added:
                return
            kept = [
                line
                for line in lines
                if (key := KeyLine.read(line)) is None or not key.tag.startswith(ROLE_KEY_PREFIX)
            ]
            staging = path.with_name(f".{path.name}.{os.getpid()}.tmp")
            staging.write_text("\n".join([*kept, *added]) + "\n", encoding="utf-8")
            staging.chmod(0o600)
            staging.replace(path)

    @classmethod
    def staying_keys(cls, but: str = "") -> str:
        """Says which keys no pairing removes, since their lines name no primary, and how to do it.

        Args:
            but: The tag of a key to leave out.
        """
        path = cls.authorized_keys()
        lines = path.read_text(encoding="utf-8").splitlines() if path.is_file() else []
        said = [
            f"line {number} of {path}, by `ragon-admin node authorize --revoke-push {key.tag}`"
            for number, line in enumerate(lines, 1)
            if (key := KeyLine.read(line)) and not key.primary and key.tag != but
            if PAIRING_PROBE_PREFIX not in key.tag  # it opens nothing
        ]
        return (
            "An SSH key paired by an earlier version, or by a machine that is no primary, stays"
            f" until you remove it here: {'; '.join(said)}."
            if said
            else ""
        )

    @classmethod
    def revoke_former(cls, primary: str) -> None:
        """Removes the keys of every other primary: a node follows one, and lets no other in.

        Args:
            primary: The one that asks. It removes nothing once this node follows another.
        """
        for tag, named in cls.paired_keys().items():
            if named and named != primary:
                # Only a first look: another primary may take this node, and save its key, meanwhile.
                with (
                    contextlib.suppress(KeyStaysError),
                    cls._stage_interval(tag, end=True, pairing=cls._former_held(tag, primary)),
                ):
                    cls._drop_wipe_token(tag)
                    cls._drop_authorized_key(tag)

    @classmethod
    @contextlib.contextmanager
    def _former_held(cls, tag: str, primary: str) -> Iterator[None]:
        """Holds the keys while one of a former primary is removed, its advisor stage included.

        A primary's key gets its name only after this node follows it. So whom the node follows is
        read here, under the lock of the keys: read before, it can be out of date for a newer key.

        Raises:
            KeyStaysError: This node no longer follows `primary`, that one has no key here itself, or
                the key is no former primary's.
        """
        from dreamference.advisor.link_authorization import LinkAuthorization
        from dreamference.node.node_admin_runtime import NodeAdminRuntime

        with LinkAuthorization.or_busy(cls.keys_lock()):
            keys = cls.paired_keys()
            has_own = any(
                named == primary and not own.startswith(PAIRING_PROBE_PREFIX)
                for own, named in keys.items()
            )
            follows = NodeAdminRuntime.followed()
            if follows != primary or not has_own or keys.get(tag, "") in ("", primary):
                raise KeyStaysError
            yield

    @classmethod
    def _try_revoke_former(cls, primary: str) -> None:
        """As `revoke_former`. A failure undoes no pairing: the daily certificate request repeats it."""
        try:
            cls.revoke_former(primary)
        except (OSError, ValueError) as error:
            _say(f"Could not remove the former primary's key: {error}", stream=sys.stderr)

    @classmethod
    def end_former(cls, tag: str) -> None:
        """Removes the former primary's key once the followed one asks for the node's certificate.

        It asks after it has saved the pairing, and again every day. Before that a pairing may
        still fail, and take its own key back.

        Args:
            tag: The connecting key's tag.
        """
        try:
            primary = cls.paired_keys().get(tag)
        except (OSError, ValueError) as error:
            _say(f"Could not look for a former primary's key: {error}", stream=sys.stderr)
            return
        if primary:
            cls._try_revoke_former(primary)

    @classmethod
    def name_primary(cls, tag: str, primary: str) -> bool:
        """Marks an authorised key as this primary's.

        Args:
            tag: The key's tag; one that is not authorised here changes nothing.
            primary: The id of the primary this node follows from now on.

        Returns:
            bool: Whether the key is authorised here, looked at under the lock of the keys.
        """
        with cls.keys_lock():
            before = cls.paired_keys().get(tag)
            if before is None or before == primary:
                return before is not None
            path = cls.authorized_keys()
            named = [
                key.naming(primary) if (key := KeyLine.read(line)) and key.tag == tag else line
                for line in path.read_text(encoding="utf-8").splitlines()
            ]
            staging = path.with_name(f".{path.name}.{os.getpid()}.tmp")
            staging.write_text("\n".join(named) + "\n", encoding="utf-8")
            staging.chmod(0o600)
            staging.replace(path)
            return True

    @classmethod
    def wipe_tokens(cls) -> Path:
        """Locates the file of wipe-token digests, one `<key tag> <sha256>` line per paired key."""
        return Path("~/.config/dreamference/wipe-tokens").expanduser()

    @classmethod
    def wipe(cls, token: str, key_tag: str) -> int:
        """Deletes this node's Ragon data for the key that holds the wipe token.

        The advisor stage of this node ends first, then the data goes, and the key after it. Until
        then the installed program and the token's digest stay, so that a wipe that was refused or
        failed part-way can be asked again. They are deleted last.

        Args:
            token: What the caller sent.
            key_tag: The connecting key's tag.

        Returns:
            int: 0 once wiped, else 1.
        """
        from dreamference.advisor.stage_stop_error import StageStopError

        if not cls.consume_wipe_token(key_tag, token, spend=False):
            _say("not wiped: this key holds no valid wipe token")
            return 1
        try:
            with cls.stage_ended(key_tag, wipe=True):
                return cls._wipe_here(token, key_tag)
        except StageStopError as error:
            _say(f"not wiped: {str(error).rstrip('.')}; retry wipe")
            return 1

    @classmethod
    def _wipe_here(cls, token: str, key_tag: str) -> int:
        from dreamference.advisor.link_authorization import LOCK_NAME, STATE_REL
        from dreamference.node.node_remove import NodeRemove

        # What the request needs to arrive and be accepted a second time, and the lock held here.
        lock = Path.home() / STATE_REL / LOCK_NAME
        keep = [cls.wipe_tokens(), Path(sys.prefix), Path(sys.base_prefix), lock]
        beyond = NodeRemove.links_beyond(keep)
        note = f"; left, for links led to it: {', '.join(beyond)}" if beyond else ""
        try:
            wiped = NodeRemove.wipe_here(keep=keep)
        except OSError:
            wiped = False
        if not wiped:
            reasons = []
            if elsewhere := NodeRemove.linked_elsewhere():
                reasons.append(
                    f"{', '.join(elsewhere)}: not a folder of Ragon alone, delete it or the link"
                )
            if left := NodeRemove.left_behind(keep):
                reasons.append(f"could not delete {cls._named(left)}")
            why = "; ".join(reasons) or "some of the data could not be deleted"
            _say(f"not wiped: {why}; retry wipe{note}")
            return 1
        try:
            cls._drop_authorized_key(key_tag)
        except OSError:
            _say(f"not wiped: could not update authorized_keys; retry wipe{note}")
            return 1
        # Nothing can be asked again from here on, and what is left is no data of the user's.
        try:
            cls.consume_wipe_token(key_tag, token)
            deleted = NodeRemove.wipe_here()
        except OSError:
            deleted = False
        if not deleted:
            left = NodeRemove.left_behind()
            folders = [
                folder
                for folder in NodeRemove.data_folders()
                if any(
                    path.is_relative_to(at)
                    for path in left
                    for at in (folder, os.path.realpath(folder))
                )
            ]
            note = f"; delete by hand on it: {cls._named(folders or left)}{note}"
        _say(f"wiped{note}")
        return 0

    @staticmethod
    def _named(paths: Sequence[Path]) -> str:
        """Names the first `MAX_NAMED` of some paths, fit for one line, and how many more there are."""
        shown = ", ".join(str(path) for path in paths[:MAX_NAMED])
        line = "".join(char if char.isprintable() else "?" for char in shown)
        more = len(paths) - MAX_NAMED
        return f"{line} and {more} more" if more > 0 else line

    @classmethod
    def issue_wipe_token(cls, tag: str) -> str:
        """Makes the one-time token that lets the pairing's owner wipe this node.

        The token is shown once, to the machine that paired, and only its digest stays here: a
        key that was paired by another machine, or stolen, does not know it.

        Args:
            tag: The paired key's tag.

        Returns:
            str: The token.
        """
        token = secrets.token_hex(24)
        with cls.keys_lock():
            path = cls.wipe_tokens()
            path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
            existing = path.read_text(encoding="utf-8").splitlines() if path.is_file() else []
            kept = [entry for entry in existing if not entry.startswith(f"{tag} ")]
            kept.append(f"{tag} {hashlib.sha256(token.encode()).hexdigest()}")
            staging = path.with_name(f".{path.name}.{os.getpid()}.tmp")
            staging.write_text("\n".join(kept) + "\n", encoding="utf-8")
            Path(staging).chmod(0o600)
            Path(staging).replace(path)
        return token

    @classmethod
    def consume_wipe_token(cls, tag: str, token: str, spend: bool = True) -> bool:
        """Checks a wipe token and, by default, spends it.

        Args:
            tag: The connecting key's tag.
            token: What the caller sent.
            spend: Drop the token's line (False checks only).

        Returns:
            bool: True if the token is the one issued for that key (it is then spent).
        """
        with cls.keys_lock():
            path = cls.wipe_tokens()
            if not path.is_file() or not re.fullmatch(r"[0-9a-f]{16}", tag or ""):
                return False
            wanted = hashlib.sha256(token.encode()).hexdigest()
            lines = path.read_text(encoding="utf-8").splitlines()
            match = [entry for entry in lines if entry.startswith(f"{tag} ")]
            if not match or not hmac.compare_digest(match[0].split(" ", 1)[1], wanted):
                return False
            if spend:
                path.write_text(
                    "\n".join(e for e in lines if e not in match) + "\n", encoding="utf-8"
                )
            return True

    @classmethod
    def _stage_interval(
        cls,
        tag: str,
        *,
        end: bool,
        wipe: bool = False,
        pairing: contextlib.AbstractContextManager[None] | None = None,
    ) -> contextlib.AbstractContextManager[str]:
        from dreamference.advisor.link_authorization import STATE_REL, LinkAuthorization

        # A probe key pairs nothing yet, so no stage is set up with it.
        removed = "" if tag.startswith(PAIRING_PROBE_PREFIX) else tag

        root = Path.home() / STATE_REL

        def recorded(stage: "OwnStage") -> set[str]:
            return {cls.key_tag(key) for key in stage.peer_keys(root)}

        held = pairing or contextlib.nullcontext()
        return LinkAuthorization.interval(root, removed, recorded, end=end, wipe=wipe, pairing=held)

    @classmethod
    def stage_stopped(cls, tag: str) -> contextlib.AbstractContextManager[str]:
        """Runs its body with the advisor stage set up with a paired key stopped, its setup kept.

        Raises:
            StageStopError: It does not stop, or nothing proves whose it is; the body did not run.
        """
        return cls._stage_interval(tag, end=False)

    @classmethod
    def stage_ended(cls, tag: str, *, wipe: bool = False) -> contextlib.AbstractContextManager[str]:
        """Runs its body once the advisor setup made with a paired key is gone.

        The body deletes what the removal takes away. After a refusal all of it is still here, so
        that the same request can be sent again.

        Args:
            tag: The key's tag.
            wipe: The body deletes this node's data too, so its stage stops whichever key it was
                set up with.

        Raises:
            StageStopError: The stage does not stop, or nothing proves whose it is; the body did not
                run.
        """
        return cls._stage_interval(tag, end=True, wipe=wipe)

    @classmethod
    def unauthorize(cls, tag: str) -> bool:
        """Removes one paired key's line, once the advisor stage set up with that key has stopped.

        Args:
            tag: The key's tag, as `authorize` wrote it.

        Returns:
            bool: True if a line was removed.

        Raises:
            OSError: The stage does not stop, nothing proves whether it belongs to this key, or the
                file cannot be written. The key stays, so that the same request can be sent again.
        """
        if not re.fullmatch(
            rf"(?:{ROLE_KEY_PREFIX}|{PAIRING_PROBE_PREFIX})?[0-9a-f]{{16}}", tag or ""
        ):
            return False
        with cls.stage_ended(tag):
            return cls._drop_authorized_key(tag)

    @classmethod
    def _drop_authorized_key(cls, tag: str) -> bool:
        with cls.keys_lock():
            path = cls.authorized_keys()
            try:
                lines = path.read_text(encoding="utf-8").splitlines()
            except FileNotFoundError:
                return False
            kept = [
                entry for entry in lines if (key := KeyLine.read(entry)) is None or key.tag != tag
            ]
            if len(kept) == len(lines):
                return False
            staging = path.with_name(f".{path.name}.{os.getpid()}.tmp")
            staging.write_text("\n".join(kept) + ("\n" if kept else ""), encoding="utf-8")
            Path(staging).chmod(0o600)
            Path(staging).replace(path)
            return True

    @classmethod
    def token_tags(cls) -> set[str]:
        """Reads the tags with a wipe token while the caller owns the keys lock."""
        try:
            lines = cls.wipe_tokens().read_text().splitlines()
        except FileNotFoundError:
            return set()
        return {line.partition(" ")[0] for line in lines if line}

    @classmethod
    def retire_tag(cls, tag: str, primary: str | None) -> None:
        """Retires the token and SSH line independently, preserving the replacement pairing."""
        with cls.keys_lock():
            keys = cls.paired_keys()
            if tag in keys and keys[tag] == primary:
                return
            failures = []
            try:
                cls._drop_wipe_token(tag, remove_empty=True)
            except OSError as error:
                failures.append(str(error))
        if tag in keys:
            try:
                cls._retire_key(tag, primary)
            except OSError as error:
                failures.append(str(error))
        with cls.keys_lock():
            keys = cls.paired_keys()
            if tag in keys and keys[tag] == primary:
                return
            if tag in keys or tag in cls.token_tags():
                raise OSError(", ".join(failures) or "pairing is still authorized")

    @classmethod
    def _retire_key(cls, tag: str, primary: str | None) -> None:
        with cls.stage_ended(tag), cls.keys_lock():
            if cls.paired_keys().get(tag) != primary:
                cls._drop_authorized_key(tag)

    @classmethod
    def revoke_all(cls) -> int:
        """Removes every pairing key of this node, staged ones included; the user's own lines stay.

        So does the key that only asks for the accounts role: an emergency promotion leaves it.

        Returns:
            int: How many were removed.
        """
        tags = [tag for tag in cls.paired_keys() if not tag.startswith(ROLE_KEY_PREFIX)]
        for tag in tags:
            if tag.startswith(PAIRING_PROBE_PREFIX):
                cls.unauthorize(tag)
            else:
                cls.drop_push(tag)
        with cls.keys_lock():
            # A lost authorized_keys file can leave wipe tokens with no matching line.
            cls.wipe_tokens().unlink(missing_ok=True)
        return len(tags)

    @classmethod
    def revoke_push(cls, tag: str) -> bool:
        """Carries out `node authorize --revoke-push`; says why the key stays when its stage does."""
        from dreamference.advisor.stage_stop_error import StageStopError

        try:
            return cls.drop_push(tag)
        except StageStopError as error:
            _say(str(error), stream=sys.stderr)
            return False

    @classmethod
    def drop_push(cls, tag: str) -> bool:
        """Removes the provisional push key and its wipe token, including on retry.

        The stage stops first and the key goes last: over it a removal that was cut off is asked for
        again.

        Raises:
            OSError: As `unauthorize`; the wipe token and the key stay.
        """
        if not re.fullmatch(r"[0-9a-f]{16}", tag):
            return False
        with cls.stage_ended(tag):
            cls._drop_wipe_token(tag)
            cls._drop_authorized_key(tag)
        return True

    @classmethod
    def _drop_wipe_token(cls, tag: str, *, remove_empty: bool = False) -> None:
        with cls.keys_lock():
            path = cls.wipe_tokens()
            if not path.is_file():
                return
            lines = path.read_text().splitlines(keepends=True)
            kept = [line for line in lines if not line.startswith(f"{tag} ")]
            if remove_empty and kept != lines and not kept:
                path.unlink()
            elif kept != lines:
                staging = path.with_name(f".{path.name}.{os.getpid()}.tmp")
                staging.write_text("".join(kept))
                staging.chmod(0o600)
                staging.replace(path)

    @classmethod
    def serve(cls, request: str | None, key_tag: str | None = None) -> int:
        """Carries out one request from a paired node.

        Args:
            request: `SSH_ORIGINAL_COMMAND`: what the other machine asked for.
            key_tag: The connecting key's tag, from the forced command.

        Returns:
            int: The exit code sent back over SSH.
        """
        if key_tag and key_tag.startswith(PAIRING_PROBE_PREFIX):
            return cls._limited_operation(request, key_tag)
        try:
            words = shlex.split(request or "")
        except ValueError:
            words = []
        operation = words[0] if words else ""
        arguments = words[1:]
        if operation in CERTIFICATE_OPERATIONS:
            cls.end_former(key_tag or "")
        code = cls.node_operation(operation, arguments, key_tag)
        if code is None:
            code = cls.routed_operation(operation, arguments)
        if code is None:
            code = cls.advisor_operation(operation, arguments, key_tag)
        if code is None:
            _say(REFUSAL, stream=sys.stderr)
            return REFUSED_EXIT
        return code

    @classmethod
    def _limited_operation(cls, request: str | None, key_tag: str) -> int:
        """Answers a key that is staged, or that a promotion left only for the accounts role."""
        if request == UNPAIR_OPERATION:
            return 0 if cls.unauthorize(key_tag) else 1
        if key_tag.startswith(ROLE_KEY_PREFIX):
            if request == ROLE_OPERATION:
                return cls.accounts_role()
        elif request == INFO_OPERATION and SecondaryPairingRecord.wanted(NodeIdentity.read()):
            _say(json.dumps({"node": NodeIdentity.read()}))
            return 0
        _say(REFUSAL, stream=sys.stderr)
        return REFUSED_EXIT

    @classmethod
    def removal(cls, operation: str, key_tag: str) -> int:
        """Answers the primary that removes this node; what allows it comes on standard input.

        Never in the argument list, which other users of the machine can read (spec §10.5).
        """
        from dreamference.node.node_leave import NodeLeave

        if operation == WIPE_OPERATION:
            return cls.wipe(sys.stdin.readline().strip(), key_tag)
        return NodeLeave.serve(sys.stdin, key_tag)

    @classmethod
    def node_operation(
        cls, operation: str, arguments: list[str], key_tag: str | None
    ) -> int | None:
        """Carries out an operation on this node itself: info, the server, a model, unpairing.

        Args:
            operation: The operation's name.
            arguments: Its arguments.
            key_tag: The connecting key's tag.

        Returns:
            int | None: The exit code, or None when this is not one of these operations.
        """
        if operation in ADMIN_COMMANDS and not arguments:
            return cls.run_admin(ADMIN_COMMANDS[operation])
        if operation == INFO_OPERATION and not arguments:
            if key_tag:
                # The primary checks its new key with this request: only now is the node paired.
                from dreamference.node.node_admin_runtime import NodeAdminRuntime

                NodeAdminRuntime.end_waiting()
            _say(json.dumps(cls.info()))
            return 0
        if operation == SET_MODEL_OPERATION and len(arguments) == 1:
            return cls.set_model(arguments[0])
        if operation in (WIPE_OPERATION, LEAVE_OPERATION) and not arguments:
            return cls.removal(operation, key_tag or "")
        if operation in PAIRING_OPERATIONS and not arguments:
            return cls._pairing_operation(operation, key_tag or "")
        return None

    @classmethod
    def accounts_role(cls) -> int:
        """Says which node this is, and the emergency promotion that made it the primary, if any."""
        from dreamference.node.promotion_status import PromotionStatus

        _say(json.dumps(PromotionStatus.document()))
        return 0

    @classmethod
    def _pairing_operation(cls, operation: str, key_tag: str) -> int:
        """Answers what a paired node asks about the pairing; a refusal is on standard error."""
        if operation == ROLE_OPERATION:
            return cls.accounts_role()
        if operation in CERTIFICATE_OPERATIONS:
            from dreamference.node.node_certificate_receiver import NodeCertificateReceiver

            return NodeCertificateReceiver.serve(operation, sys.stdin, key_tag)
        from dreamference.advisor.stage_stop_error import StageStopError
        from dreamference.advisor.stage_unproven_error import StageUnprovenError

        try:
            removed = cls.unauthorize(key_tag)
        except StageUnprovenError as error:
            _say(str(error), stream=sys.stderr)
        except StageStopError as error:
            _say(f"{str(error).rstrip('.')}. The key was kept; retry unpair.", stream=sys.stderr)
        except (OSError, UnicodeError):
            _say("Could not update authorized_keys; retry unpair.", stream=sys.stderr)
        else:
            _say("unpaired" if removed else "no such key")
            return 0 if removed else 1
        return 1

    @staticmethod
    def advisor_operation(
        operation: str, arguments: list[str], key_tag: str | None = None
    ) -> int | None:
        """Answers the Advisor pair's fixed requests, which `NodeAdvisorServe` lists.

        Returns:
            int | None: The exit code, or None when this is not one of them.
        """
        if not operation.startswith("advisor-"):
            return None
        from dreamference.node.node_advisor_serve import NodeAdvisorServe

        return NodeAdvisorServe.serve(operation, arguments, key_tag)

    @classmethod
    def routed_operation(cls, operation: str, arguments: list[str]) -> int | None:
        """Routes git, job and subsystem operations.

        Args:
            operation: The operation's name.
            arguments: Its arguments.

        Returns:
            int | None: The exit code, or None when this is not one of these operations.
        """
        if operation in MODEL_OPERATIONS:
            return cls._model_operation(operation, arguments)
        if operation == RECEIVE_OPERATION:
            from dreamference.node.node_adapter_sync import NodeAdapterSync

            return NodeAdapterSync.receive(arguments)
        if operation in GIT_SERVICES and len(arguments) == 1:
            return cls.git_service(operation, arguments[0])
        if operation.startswith("job-"):
            return cls.job_operation(operation, arguments)
        if operation.startswith(("night-", "forge-", "power-", "admin-")) or (
            operation == MONITOR_STATUS_OPERATION and len(arguments) <= MONITOR_STATUS_MAX_ARGUMENTS
        ):
            return cls.subsystem_operation(operation, arguments)
        return None

    @classmethod
    def _model_operation(cls, operation: str, arguments: list[str]) -> int | None:
        """Route only the model protocol's fixed request shapes."""
        if operation == FIRST_MODEL_OPERATION:
            from dreamference.node.node_first_model import NodeFirstModel

            return NodeFirstModel.serve(arguments)
        if operation in (MODEL_SYNC_VERSION, MODEL_SYNC_RECEIVE) and len(arguments) == 1:
            from dreamference.node.node_model_sync import NodeModelSync

            return NodeModelSync.native_receive(arguments[0], operation == MODEL_SYNC_VERSION)
        if (
            operation == MODEL_RECEIVE_OPERATION
            and len(arguments) == MODEL_RECEIVE_ARGUMENTS
            and COUNT.fullmatch(arguments[1])
        ):
            from dreamference.node.node_model_sync import NodeModelSync

            return NodeModelSync.receive(arguments[0], int(arguments[1]))
        return None

    @classmethod
    def subsystem_operation(cls, operation: str, arguments: list[str]) -> int:
        """Hand a Night Shift (`night-*`), forge (`forge-*`) or monitor operation to its subsystem.

        Args:
            operation: The operation's name.
            arguments: Its arguments.

        Returns:
            int: The subsystem's exit code.
        """
        if operation == MONITOR_STATUS_OPERATION:
            from dreamference.node.node_monitor_status import NodeMonitorStatus

            return NodeMonitorStatus.serve(arguments)
        if operation in ("admin-action", "admin-job"):
            from dreamference.node.node_admin_hop import NodeAdminHop

            return NodeAdminHop.serve(operation, arguments, sys.stdin)
        if operation == POWER_OPERATION:
            from dreamference.node.node_power_cycle import NodePowerCycle

            return NodePowerCycle.serve(arguments)
        if operation.startswith("night-"):
            from dreamference.night_shift.night_shift_remote import NightShiftRemote

            return NightShiftRemote.serve(operation, arguments)
        from dreamference.forge.forge_serve import ForgeServe

        return ForgeServe.serve(operation, arguments)

    @classmethod
    def git_service(cls, service: str, path: str) -> int:
        """Runs git's own server side for a job repository.

        what a `git push` or `git fetch` through the forced command asks for (the pattern gitolite
        uses). Any other path is refused, so the key reaches no repository of the node's owner.

        Args:
            service: `git-receive-pack` or `git-upload-pack`.
            path: The path the client named, `jobs/<name>.git`.

        Returns:
            int: Git's exit code; 2 when the path is refused.
        """
        from dreamference.node.node_job import NodeJob

        match = GIT_PATH.fullmatch(path)
        if not match or PARENT_SEGMENT in path:
            _say(
                "ragon-admin node serve-job: only a job repository (jobs/<name>.git) can be pushed to or fetched from.",
                stream=sys.stderr,
            )
            return 2
        repo = NodeJob.repo_path(match.group(1))
        if not repo.is_dir():
            if service != GIT_RECEIVE:
                _say("ragon-admin node serve-job: no such job repository.", stream=sys.stderr)
                return 2
            repo.parent.mkdir(parents=True, exist_ok=True)
            created = subprocess.run(
                ["git", "init", "--quiet", "--bare", str(repo)],
                capture_output=True,
                text=True,
                check=False,
            )
            if created.returncode != 0:
                _say(
                    f"could not create the job repository: {created.stderr.strip()[-200:]}",
                    stream=sys.stderr,
                )
                return 1
        return subprocess.run([service, str(repo)], check=False).returncode

    @classmethod
    def job_operation(cls, operation: str, arguments: list[str]) -> int:
        """Carries out a job request: submit (and show the output), logs, list, cancel.

        Args:
            operation: `job-submit`, `job-logs`, `job-list` or `job-cancel`.
            arguments: Its arguments.

        Returns:
            int: The job's exit code for submit and logs; 2 for a refused request.
        """
        if operation == JOB_SUBMIT and len(arguments) == 1:
            return cls.job_submit(arguments[0])
        if operation == JOB_LIST and not arguments:
            return cls.job_list()
        code = cls.job_by_id(operation, arguments)
        if code is not None:
            return code
        _say(REFUSAL, stream=sys.stderr)
        return REFUSED_EXIT

    @classmethod
    def job_submit(cls, encoded: str) -> int:
        """Starts a job from a request and shows its output.

        Args:
            encoded: The request, JSON in URL-safe base64.

        Returns:
            int: The job's exit code; 2 when the node refuses it.
        """
        import base64

        from dreamference.node.node_job import NodeJob

        try:
            request = json.loads(base64.urlsafe_b64decode(encoded.encode()))
            record = NodeJob.submit(request, cls.admin_executable())
        except (ValueError, TypeError, RecursionError) as error:
            _say(f"❌ The node refused the job: {error}", stream=sys.stderr)
            return 2
        _say(
            f"🚀 Job {record['id']} started on {socket.gethostname()} "
            f"(memory {record['memory']}, time {record['time']}, network "
            f"{'off' if record['airgapped'] == AIRGAPPED_ON else 'on'}).",
            flush=True,
        )
        return NodeJob.follow(record["id"])

    @classmethod
    def job_list(cls) -> int:
        """Prints one JSON line for each job.

        Returns:
            int: 0.
        """
        from dreamference.node.node_job import NodeJob

        NodeJob.prune()
        for record in NodeJob.records():
            _say(json.dumps(cls.job_row(NodeJob.reconcile(record["id"]) or record)))
        return 0

    @classmethod
    def job_rows(cls) -> list[dict[str, Any]]:
        """What `job-list` tells, read without pruning or writing anything.

        A job past its keep is still listed, and a dead job is told as failed at the time of
        asking; its record is left for the `job-list` verb to settle.

        Returns:
            List[Dict[str, Any]]: One row for each job, oldest first.
        """
        from dreamference.node.node_job import NodeJob

        return [
            cls.job_row(NodeJob.settle(record["id"])[0] or record) for record in NodeJob.records()
        ]

    @classmethod
    def job_row(cls, record: dict[str, Any]) -> dict[str, Any]:
        """Args: record: A job's record.

        Returns:
            Dict[str, Any]: The fields of it a sender is told.
        """
        from dreamference.node.node_job import NodeJob

        listed = {
            key: record.get(key)
            for key in (
                "id",
                "status",
                "command",
                "branch",
                "submitted",
                "finished",
                "exit_code",
                "note",
                "fetched",
                "out_files",
            )
        }
        if record.get("result_unsaved"):
            listed["result_unsaved"] = True
        listed["prune_after"] = NodeJob.prune_after(record)
        return listed

    @classmethod
    def job_by_id(cls, operation: str, arguments: list[str]) -> int | None:
        """Carries out a request that names an existing job: fetched, out, cancel, logs.

        Args:
            operation: The operation's name.
            arguments: Its arguments, the first being the job's id.

        Returns:
            int | None: The exit code, or None when the request is refused.
        """
        from dreamference.node.node_job import JOB_ID, NodeJob

        if (
            not arguments
            or not JOB_ID.fullmatch(arguments[0])
            or NodeJob.read(arguments[0]) is None
        ):
            return None
        job_id = arguments[0]
        if operation == JOB_FETCHED and len(arguments) == 1:
            return 0 if NodeJob.mark_fetched(job_id) else 1
        if operation == JOB_OUT and len(arguments) == 1:
            return NodeJob.send_out(job_id)
        if operation == JOB_CANCEL and len(arguments) == 1:
            cancelled = NodeJob.cancel(job_id)
            _say("cancelled" if cancelled else "the job is not running")
            return 0 if cancelled else 1
        if (
            operation == JOB_LOGS
            and len(arguments) <= LOG_ARGUMENTS
            and all(COUNT.fullmatch(a) for a in arguments[1:])
        ):
            return NodeJob.follow(
                job_id, offset=int(arguments[1]) if len(arguments) == LOG_ARGUMENTS else 0
            )
        return None

    @classmethod
    def set_model(cls, model_key: str) -> int:
        """Assigns a model to this node and starts it.

        the node keeps its own assignment, in its own config, so it comes back with it after a
        reboot without the other machine being up.

        Args:
            model_key: A key of this node's own model matrix; never a repository name.

        Returns:
            int: 0 when the server started; 1 on an advisor machine, where nothing changes; the
                failing command's code otherwise.
        """
        from dreamference.advisor.serve_only import NO_SERVER, AdvisorServeOnly
        from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry
        from dreamference.night_shift import NightShiftQueue

        if AdvisorServeOnly.on():
            _say(f"❌ {NO_SERVER}", stream=sys.stderr)
            return 1
        if not MODEL_KEY.fullmatch(model_key) or model_key not in ModelMatrixRegistry.MATRIX:
            known = ", ".join(sorted(ModelMatrixRegistry.MATRIX))
            _say(
                f"❌ {model_key!r} is not a model this node knows. Its models: {known}",
                stream=sys.stderr,
            )
            return 2
        if ModelMatrixRegistry.is_diffusion(model_key):
            _say(
                f"❌ {model_key} is a diffusion model and cannot be a node's main model.",
                stream=sys.stderr,
            )
            return 2
        if holder := NightShiftQueue.runner_holder():
            status = (
                "`ragon-admin swe-bench status`"
                if holder.startswith("a SWE-bench")
                else "`ragon-admin night status`"
            )
            _say(
                f"❌ {holder[0].upper()}{holder[1:]} is in progress. "
                f"See {status} before changing the model.",
                stream=sys.stderr,
            )
            return 1
        code = cls.run_admin(["main-model", "set", model_key])
        if code != 0:
            return code
        # Stopping a server that is not running is not a failure of the assignment.
        cls.run_admin(["server", "stop"])
        return cls.run_admin(["server", "start"])

    @classmethod
    def model_probe_certificate(cls) -> str | None:
        """Read the public leaf staged for this node's model gate without creating any keys."""
        import stat

        try:
            from cryptography import x509
            from cryptography.hazmat.primitives.serialization import Encoding

            from dreamference.vllm_server.model_gate import GATE_DIR
            from dreamference.vllm_server.model_gate_tls import SERVER_CERT, STAGED_DIR

            path = GATE_DIR / STAGED_DIR / SERVER_CERT
            flags = os.O_RDONLY | getattr(os, "O_NONBLOCK", 0) | getattr(os, "O_NOFOLLOW", 0)
            with os.fdopen(os.open(path, flags), "rb") as source:
                if not stat.S_ISREG(os.fstat(source.fileno()).st_mode):
                    return None
                pem = source.read(MAX_CERT_BYTES + 1)
            if len(pem) > MAX_CERT_BYTES:
                return None
            leaf = x509.load_pem_x509_certificate(pem)
        except (ImportError, OSError, ValueError):
            return None
        return leaf.public_bytes(Encoding.PEM).decode("ascii")

    @classmethod
    def info(cls) -> dict:
        """Describes this node.

        Returns:
            dict: This node's id, name, user, version, whether lingering is on (a job or a
            model load started over SSH stops with the connection when it is off), its model
            server's port, its free and total memory in bytes, what holds its runner lock
            (a night or benchmark run), if anything, and the id of the primary it follows.
        """
        from dreamference import __version__
        from dreamference.night_shift.night_shift_host import NightShiftHost
        from dreamference.night_shift.night_shift_queue import NightShiftQueue
        from dreamference.node.node_advertiser import NodeAdvertiser

        available: int | None
        total: int | None
        try:
            available = NightShiftHost.mem_available_bytes()
            total = NightShiftHost.mem_total_bytes()
        except OSError:
            available = total = None
        return {
            "node": NodeIdentity.read(),
            "name": socket.gethostname(),
            "user": getpass.getuser(),
            "version": __version__,
            "linger": cls.linger(),
            "model_port": NodeAdvertiser.model_port(),
            "model_probe_leaf": cls.model_probe_certificate(),
            "mem_available": available,
            "mem_total": total,
            "runner": NightShiftQueue.runner_holder(),
            FOLLOWS: cls._follows(),
        }

    @staticmethod
    def _follows() -> str | None:
        """The primary this node follows, also without a role; empty when its key names nobody."""
        from dreamference.node.node_admin_hop import NodeAdminHop
        from dreamference.node.node_admin_runtime import NodeAdminRuntime

        if NodeSettings.auth_primary():
            return NodeSettings.pinned_primary()
        try:
            named = NodeAdminRuntime.followed()
        except (OSError, ValueError):
            return ""
        return named if named or NodeAdminHop.primary_key_path().is_file() else None

    @classmethod
    def linger(cls) -> bool | None:
        """Reads whether systemd lingering is on.

        Returns:
            bool | None: Whether systemd lingering is on for this user; None if unknown.
        """
        try:
            result = subprocess.run(
                ["loginctl", "show-user", getpass.getuser(), "-p", "Linger", "--value"],
                capture_output=True,
                text=True,
                timeout=10,
                check=False,
            )
        except (OSError, subprocess.SubprocessError):
            return None
        value = result.stdout.strip().lower()
        return {"yes": True, "no": False}.get(value)

    @classmethod
    def run_admin(cls, arguments: list[str]) -> int:
        """Runs this node's own `ragon-admin`, from the home folder, with its output going back over the connection.

        Args:
            arguments: The command line after `ragon-admin`.

        Returns:
            int: Its exit code.
        """
        try:
            return subprocess.run(
                [cls.admin_executable(), *arguments],
                cwd=str(Path("~").expanduser()),
                stdin=subprocess.DEVNULL,
                check=False,
            ).returncode
        except OSError as error:
            _say(f"❌ could not run ragon-admin: {error}", stream=sys.stderr)
            return 1
