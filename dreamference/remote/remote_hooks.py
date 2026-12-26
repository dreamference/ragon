"""The hooks name: `ragon-admin remote hooks on|off|status` (specs/DREAMFERENCE_RAGON_MESSENGERS_KAKAO_WECHAT.md §4).

KakaoTalk must reach a public HTTPS address. The user's relay box already has the address, haproxy
and the reverse tunnel, so `hooks.<the box's parent domain>` is a third name on it:

- **Its own ACME account (`ragon-hooks`) and CAA set**, so neither the box's name nor the relay's
  account can get a certificate for it, and its account can get none for theirs.
- **TLS ends on the node.** The certificate and its key stay here (`hooks_cert.pem`, `hooks_key.pem`
  in the remote-access folder, read by `ragon chat serve`); haproxy on the box passes the name through
  in TCP mode to the tunnel's second port, so the box sees ciphertext only. Nothing here sends the
  certificate or the key to the box.
- **The path secret** (32 random bytes, base64url, mode 0600) is made by `on` when there is none, since
  the listener refuses to start without one; `ragon chat kakao setup` reads it for the skill URL.

`on` goes in the order that opens nothing until everything before it holds: the name, its DNS records,
its account and CAA, its certificate, the node's files, and only then the box's haproxy backend and
`permitlisten`, then the tunnel's second `-R`. A failure after the box opened closes it again. `off`
goes the other way: close the exposure first (box, tunnel, the listener's switch), then the DNS
records, the CAA records and the certificate, keep going past a failure, and exit non-zero while
anything is left (the record keeps `hooks_name` then, so `off` can be repeated). `status` checks
that the public handshake presents the node's current leaf; a mismatch is non-zero.

Cloudflare, lego, the box and `systemctl` go through the seams of `RemotePublicCertificate`,
`RemoteBox` and `RemoteTunnel`, which the tests replace.
"""

import json
import logging
import os
import secrets
import shlex
import stat
import sys
from collections.abc import Iterator
from contextlib import contextmanager, suppress
from pathlib import Path
from typing import Any, Final

from dreamference.config.file_lock import FileLock
from dreamference.node.service_key import is_private_path
from dreamference.remote.hooks_certificate import JOURNAL, HooksCertificate
from dreamference.remote.remote_box import (
    AS_ROOT,
    HAPROXY_CONFIG,
    READY_MARK,
    RemoteBox,
)
from dreamference.remote.remote_hooks_record import NAME_KEY, RemoteHooksRecord
from dreamference.remote.remote_public_certificate import RemotePublicCertificate
from dreamference.remote.remote_public_record import RemotePublicRecord
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_record_error import RemoteRecordError
from dreamference.remote.remote_relay_certificate import RemoteRelayCertificate
from dreamference.remote.remote_settings import (
    BOX_HOOKS_TUNNEL_PORT,
    BOX_PUBLIC_KEYS,
    BOX_PUBLIC_PORT,
    BOX_TUNNEL_USER,
    HOOKS_ACCOUNT_ID,
    HOOKS_LABEL,
    HOOKS_PORT,
    SWITCH_FILE,
    RemoteSettings,
)
from dreamference.remote.remote_tunnel import RemoteTunnel

LOG: Final[logging.Logger] = logging.getLogger(__name__)

RECORD_KEY: Final[str] = NAME_KEY
# What lego writes beside a name: the leaf and chain, the key, the issuer, its record, and the optional
# `--pem` and `--pfx` bundles.
LEGO_SUFFIXES: Final[frozenset[str]] = frozenset({"crt", "key", "issuer.crt", "json", "pem", "pfx"})
SETTINGS_FILE: Final[str] = SWITCH_FILE
CERT_FILE: Final[str] = "hooks_cert.pem"
KEY_FILE: Final[str] = "hooks_key.pem"
SECRET_FILE: Final[str] = "hooks_secret"
CHAT_UNIT: Final[str] = "ragon-chat.service"
SECRET_BYTES: Final[int] = 32
SECRET_LENGTH: Final[int] = 43
URLSAFE_EXTRA: Final[str] = "-_"
NOT_ANSWERING: Final[int] = 2
WINDOWS_OS: Final[str] = "nt"
WIN_DIR_REPARSE_MASK: Final[int] = 0x410


def _say(text: str) -> None:
    sys.stdout.write(text + "\n")


def _open_nofollow(path: Path, flags: int, mode: int = 0o600) -> int:
    """Opens a regular file without following a symlink or reparse point at `path`."""
    if os.name != WINDOWS_OS:
        return os.open(path, flags | getattr(os, "O_NOFOLLOW", 0), mode)

    import ctypes
    import importlib
    from ctypes import wintypes

    ctypes_mod: Any = ctypes
    msvcrt: Any = importlib.import_module("msvcrt")
    win_dll: Any = ctypes_mod.WinDLL
    win_error: Any = ctypes_mod.WinError
    get_last_error: Any = ctypes_mod.get_last_error

    generic_read = 0x80000000
    generic_write = 0x40000000
    share_all = 0x00000001 | 0x00000002 | 0x00000004
    open_existing = 3
    open_always = 4
    flag_open_reparse_point = 0x00200000
    file_type_disk = 1
    attr_directory = 0x00000010
    attr_reparse_point = 0x00000400

    class ByHandleFileInfo(ctypes.Structure):
        _fields_ = [
            ("dwFileAttributes", wintypes.DWORD),
            ("ftCreationTime", wintypes.FILETIME),
            ("ftLastAccessTime", wintypes.FILETIME),
            ("ftLastWriteTime", wintypes.FILETIME),
            ("dwVolumeSerialNumber", wintypes.DWORD),
            ("nFileSizeHigh", wintypes.DWORD),
            ("nFileSizeLow", wintypes.DWORD),
            ("nNumberOfLinks", wintypes.DWORD),
            ("nFileIndexHigh", wintypes.DWORD),
            ("nFileIndexLow", wintypes.DWORD),
        ]

    kernel32 = win_dll("kernel32", use_last_error=True)
    create_file = kernel32.CreateFileW
    create_file.argtypes = [
        wintypes.LPCWSTR,
        wintypes.DWORD,
        wintypes.DWORD,
        wintypes.LPVOID,
        wintypes.DWORD,
        wintypes.DWORD,
        wintypes.HANDLE,
    ]
    create_file.restype = wintypes.HANDLE
    get_file_type = kernel32.GetFileType
    get_file_type.argtypes = [wintypes.HANDLE]
    get_file_type.restype = wintypes.DWORD
    get_file_info = kernel32.GetFileInformationByHandle
    get_file_info.argtypes = [wintypes.HANDLE, ctypes.POINTER(ByHandleFileInfo)]
    get_file_info.restype = wintypes.BOOL
    close_handle = kernel32.CloseHandle
    close_handle.argtypes = [wintypes.HANDLE]
    close_handle.restype = wintypes.BOOL

    writable = bool(flags & (os.O_RDWR | os.O_WRONLY | os.O_CREAT))
    access = (generic_read | generic_write) if writable else generic_read
    disposition = open_always if (flags & os.O_CREAT) else open_existing
    raw = create_file(
        str(path), access, share_all, None, disposition, flag_open_reparse_point, None
    )
    invalid = ctypes.c_void_p(-1).value
    if raw is None or raw == invalid:
        raise win_error(get_last_error())
    info = ByHandleFileInfo()
    try:
        if (
            get_file_type(raw) != file_type_disk
            or not get_file_info(raw, ctypes.byref(info))
            or (info.dwFileAttributes & (attr_directory | attr_reparse_point)) != 0
        ):
            raise OSError("hooks file has unsafe permissions or type")
        crt_flags = (os.O_RDWR if writable else os.O_RDONLY) | getattr(os, "O_BINARY", 0)
        return int(msvcrt.open_osfhandle(raw, crt_flags))
    except BaseException:
        close_handle(raw)
        raise


class RemoteHooks:
    """The hooks name, its certificate, its files on the node and its place on the box."""

    @classmethod
    def default_name(cls, dns_name: str) -> str:
        """The hooks name for a box name.

        Args:
            dns_name: The box's public DNS name.

        Returns:
            str: `hooks.` and the box's parent domain.
        """
        return f"{HOOKS_LABEL}.{RemoteSettings.default_ca_scope(dns_name)}"

    @classmethod
    def valid_name(cls, name: str, record: dict[str, Any]) -> bool:
        """Whether a name can be the hooks name: not the box's, not the relay's, a real DNS name.

        Args:
            name: The proposed name.
            record: `remote.json`.

        Returns:
            bool: True when no other name of this setup is the same.
        """
        return (
            RemoteRelayCertificate.valid_name(name, record["dns_name"])
            and name.lower() != RemoteSettings.relay_name(record["dns_name"]).lower()
        )

    # -- the node's files --------------------------------------------------------------------------

    @staticmethod
    def _read_file(path: Path, limit: int, private: bool = False) -> str:
        flags = os.O_RDONLY | getattr(os, "O_BINARY", 0) | getattr(os, "O_NONBLOCK", 0)
        with os.fdopen(_open_nofollow(path, flags), "rb") as handle:
            mode = os.fstat(handle.fileno()).st_mode
            if (
                not stat.S_ISREG(mode)
                or (private and hasattr(os, "getuid") and mode & 0o077)
                or (private and not is_private_path(path))
            ):
                raise OSError("hooks file has unsafe permissions or type")
            data = handle.read(limit + 1)
        if len(data) > limit:
            raise OSError("hooks file is too large")
        return data.decode("ascii")

    @classmethod
    def make_secret(cls) -> str:
        """Makes the path secret once; a present, well formed one is kept.

        Returns:
            str: The secret (43 characters of base64url).

        Raises:
            OSError: The new secret cannot be written, or others can read it.
        """
        secret_path = RemoteSettings.path(SECRET_FILE)
        try:
            current = cls._read_file(secret_path, 45, private=True).strip()
        except (OSError, UnicodeError):
            current = ""
        if len(current) == SECRET_LENGTH and all(
            c.isalnum() or c in URLSAFE_EXTRA for c in current
        ):
            return current
        if os.name == WINDOWS_OS:
            try:
                attrs = getattr(secret_path.lstat(), "st_file_attributes", 0)
                if attrs & WIN_DIR_REPARSE_MASK == WIN_DIR_REPARSE_MASK:
                    secret_path.rmdir()
            except OSError:
                pass
        secret = secrets.token_urlsafe(SECRET_BYTES)
        RemoteSettings.write_private(SECRET_FILE, secret + "\n")
        if not is_private_path(secret_path):
            raise OSError("hooks file has unsafe permissions or type")
        return secret

    @classmethod
    def write_node_files(cls, name: str) -> bool:
        """Puts lego's certificate and key where `ragon chat serve` reads them, and switches the listener on.

        The key is written with mode 0600. The listener re-reads both when they change, so a
        renewal calls this again and restarts nothing.

        Args:
            name: The hooks name.

        Returns:
            bool: True when the files are written.
        """
        certificate, key = RemotePublicCertificate.files(name)
        try:
            RemoteSettings.write_private(CERT_FILE, cls._read_file(certificate, 256 * 1024))
            RemoteSettings.write_private(KEY_FILE, cls._read_file(key, 64 * 1024))
        except (OSError, UnicodeError):
            LOG.error("❌ lego's certificate for the hooks name could not be copied.")
            return False
        try:
            cls.make_secret()
            RemoteSettings.write_private(
                SETTINGS_FILE,
                json.dumps({"enabled": True, "name": name, "port": HOOKS_PORT}, sort_keys=True)
                + "\n",
            )
        except OSError:
            LOG.error("❌ the hooks listener's secret or setting could not be written.")
            cls.remove_node_files()
            return False
        return True

    @classmethod
    def remove_node_files(cls) -> bool:
        """Switches the listener off first, then deletes its files and the secret.

        Returns:
            bool: True when nothing is left.
        """
        left = False
        # The switch first: a listener that reads `enabled: false` opens nothing even if a delete fails.
        try:
            RemoteSettings.write_private(SETTINGS_FILE, json.dumps({"enabled": False}) + "\n")
        except OSError:
            left = True
        for name in (CERT_FILE, KEY_FILE, SECRET_FILE):
            try:
                RemoteSettings.path(name).unlink(missing_ok=True)
            except OSError:
                left = True
        return not left

    @classmethod
    def restart_listener(cls) -> None:
        """Restarts the chat bridge so the listener starts or stops; a bridge that is not running stays so."""
        RemoteTunnel._run(["systemctl", "--user", "try-restart", CHAT_UNIT])

    # -- DNS ---------------------------------------------------------------------------------------

    @staticmethod
    def certificate_files(name: str, staging: bool) -> list[Path]:
        """The files lego keeps for exactly `name` (not those of a longer name that starts with it)."""
        found = RemotePublicCertificate.folder(staging).glob(f"certificates/{name}.*")
        return [path for path in found if path.name[len(name) + 1 :] in LEGO_SUFFIXES]

    @classmethod
    def remove_certificate(cls, name: str) -> bool:
        """Deletes lego's certificate files for the hooks name (the ACME account stays).

        Args:
            name: The hooks name.

        Returns:
            bool: True when none is left.
        """
        left = False
        for staging in (False, True):
            for path in cls.certificate_files(name, staging=staging):
                try:
                    path.unlink()
                except OSError:
                    left = True
        return not left

    # -- the box and the tunnel --------------------------------------------------------------------

    @classmethod
    def box_script(cls, folder: str, public: bool = False) -> str:
        """The root script that swaps haproxy's configuration and the tunnel account's key line.

        Args:
            folder: Where the archive was staged.
            public: The box has the public page's route: its configuration holds a secret, and sshd
                reads the tunnel account's line from the route's own file.

        Returns:
            str: Installs the staged `haproxy.cfg`, checks it with `haproxy -c` (the old one comes
            back when the check fails), installs `authorized_keys` and reloads haproxy. Nothing else
            on the box is touched.
        """
        mode = "0600" if public else "0644"
        keys = f'install -m 0644 "$stage"/authorized_keys {BOX_PUBLIC_KEYS}'
        return "\n".join(
            [
                "set -eu",
                "stage=$(mktemp -d)",
                f'tar -xzf {shlex.quote(folder)}/stage.tgz -C "$stage" && rm -rf {shlex.quote(folder)}',
                RemoteBox.ipv4_only_step(),
                f'cp -p {HAPROXY_CONFIG} "$stage"/haproxy.prev',
                f'install -m {mode} "$stage"/haproxy.cfg {HAPROXY_CONFIG}',
                f"if ! haproxy -c -q -f {HAPROXY_CONFIG}; then",
                f'  install -m {mode} "$stage"/haproxy.prev {HAPROXY_CONFIG}',
                "  echo 'haproxy refused the new configuration; the old one is back' >&2; exit 1",
                "fi",
                f'install -m 0600 -o {BOX_TUNNEL_USER} "$stage"/authorized_keys '
                f"/var/lib/{BOX_TUNNEL_USER}/.ssh/authorized_keys",
                *([keys] if public else []),
                RemoteBox.start_step(),
                "systemctl reload haproxy || systemctl restart haproxy",
                "sleep 1",
                "systemctl is-active --quiet haproxy",
                'rm -rf "$stage"',
                f"echo {READY_MARK}",
                "",
            ]
        )

    @classmethod
    def update_box(cls, record: dict[str, Any], hooks_name: str | None) -> bool:
        """Gives the box haproxy's rule and the tunnel account's second `permitlisten`, or takes both away.

        Only the stage's two files go to the box: a configuration and a public-key line. Neither the
        hooks certificate nor its key is among them.

        Args:
            record: `remote.json`.
            hooks_name: The hooks name, or None to close.

        Returns:
            bool: True when the box reported haproxy active again.
        """
        dns_name = record["dns_name"]
        public_key = RemoteTunnel.public_key()
        if public_key is None:
            LOG.error("❌ The tunnel's key could not be read.")
            return False
        try:
            public = RemotePublicRecord.box_files(dns_name, public_key, hooks_name)
        except PublicRouteError as error:
            LOG.error(f"❌ Nothing was sent to {dns_name}: {error}.")
            return False
        config, line = public or (
            RemoteBox.haproxy_config(dns_name, hooks_name),
            RemoteTunnel.authorized_line(public_key, hooks=hooks_name is not None),
        )
        archive = RemoteBox.stage(
            {"haproxy.cfg": config.encode(), "authorized_keys": (line + "\n").encode()}
        )
        destination = record.get("ssh") or dns_name
        folder = RemoteBox.stage_folder()
        copied = RemoteBox._run(
            RemoteBox.ssh(destination, RemoteBox.upload_command(folder)), input_bytes=archive
        )
        if copied.returncode != 0:
            LOG.error(f"❌ Could not copy the files to {dns_name}: {copied.stderr.strip()[:300]}")
            return False
        done = RemoteBox._run(
            RemoteBox.ssh(destination, AS_ROOT),
            input_bytes=cls.box_script(folder, public=public is not None).encode(),
        )
        if done.returncode != 0 or READY_MARK not in done.stdout:
            LOG.error(
                f"❌ Changing haproxy on {dns_name} failed:\n{(done.stderr or done.stdout).strip()[-600:]}"
            )
            return False
        RemoteBox.report_ipv6(done)
        return True

    @classmethod
    def stays_closed(cls, record: dict[str, Any]) -> bool:
        """Whether a recorded name was closed, or half closed, after `on`: only `on` opens it again.

        Args:
            record: `remote.json`.

        Returns:
            bool: True when the cleanup record or the listener's switch says closed. A record without
            either (written by an earlier version) counts as open.

        Raises:
            RemoteRecordError: The listener's switch is there and cannot be read.
        """
        held = RemoteHooksRecord.of(record)
        if held.cleanup_malformed or (held.cleanup is not None and held.active is not True):
            return True
        return RemoteSettings.read_switch() is False

    @staticmethod
    def problem(record: dict[str, Any] | None) -> str | None:
        """Why the hooks name cannot be told from its records, for a command that goes on without it.

        Args:
            record: `remote.json`, or None when there is none.

        Returns:
            str | None: The malformed field, or the cleanup record that says open without a name;
            only `hooks off` clears either. None when the records say on or off.
        """
        try:
            held = RemoteHooksRecord.sound(record)
        except RemoteRecordError as error:
            return str(error)
        if held.name is None and held.fault:
            return f"{held.fault}: run `ragon-admin remote hooks off`"
        return None

    @classmethod
    def said_problem(cls, record: dict[str, Any] | None) -> int:
        """Says `problem` for a command that needs no hooks name but must not pass over it.

        Args:
            record: `remote.json`, or None when there is none.

        Returns:
            int: What the command adds to its exit status: 1 when there is one, else 0.
        """
        problem = cls.problem(record)
        if problem:
            _say(f"❌ {problem}.")
        return 1 if problem else 0

    @classmethod
    def confirmed_closed(cls) -> bool:
        """Whether nothing is left that can say the hooks name is open, as `off` leaves it.

        Returns:
            bool: True only for a readable `remote.json` with neither the name nor a cleanup record,
            whatever they hold, and a listener switch that is off or was never written.
        """
        with cls.lock():
            try:
                record, switch = RemoteSettings.read(), RemoteSettings.read_switch()
            except RemoteRecordError:
                return False
            return (
                record is not None
                and not RemoteHooksRecord.of(record).recorded
                and switch is not True
            )

    @staticmethod
    def reopen_hint(record: dict[str, Any]) -> str:
        """What to do with a name that `stays_closed`.

        Args:
            record: `remote.json`.

        Returns:
            str: The commands that work for this record: without the cleanup record, which a setup of
            an earlier version dropped, only `off`, after its owner deleted the DNS records.
        """
        if RemoteHooksRecord.of(record).cleanup is not None:
            return (
                "`ragon-admin remote hooks on` opens it, `ragon-admin remote hooks off` removes "
                "what is left"
            )
        return (
            "it has no cleanup record (an earlier version's setup dropped it): "
            "`ragon-admin remote hooks off` lists the DNS records to delete in Cloudflare by hand and, "
            "once they are gone, closes the name; then `hooks on` works again"
        )

    @classmethod
    def _switch_listener_off(cls, answer: bool | None = False) -> bool:
        """Closes the node's end alone: the certificate, its key and the path secret stay for `on`.

        Args:
            answer: What the switch says; None is no answer (`_close_here`).

        Returns:
            bool: Whether it was written.
        """
        try:
            RemoteSettings.write_private(SETTINGS_FILE, json.dumps({"enabled": answer}) + "\n")
        except OSError:
            return False
        cls.restart_listener()
        return True

    @classmethod
    def rollback_reopen(cls, box: dict[str, Any], name: str) -> None:
        """Closes the hooks name after a setup rerun whose tunnel did not start, and says what is left.

        The name is marked closed first, so that neither a later rerun nor a crash here opens it.

        Args:
            box: The box this run deployed (`dns_name`, optional `ssh`).
            name: The hooks name the rerun was to keep.
        """
        # Nor must a record that cannot be read now: then nothing marks the name closed, which is said.
        usable = RemoteSettings.read_if_usable()
        record = usable or {}
        journal = RemoteHooksRecord.of(record).cleanup
        if journal is not None:
            journal["active"] = False
            # A full disk must not keep the steps below from closing what they can.
            with suppress(OSError):
                RemoteSettings.write(record)
        listener_closed = cls._switch_listener_off()
        box_closed = cls.update_box(box, None)
        try:
            tunnel_closed = RemoteTunnel.install(box["dns_name"], hooks=False)
        except OSError:
            tunnel_closed = False
        left = [
            part
            for part, closed in (
                ("remote.json could not be marked closed", usable is not None),
                ("the listener was not switched off", listener_closed),
                ("the box did not confirm its rule is gone", box_closed),
                ("the plain tunnel was not restored", tunnel_closed),
            )
            if not closed
        ]
        if left:
            _say(
                f"❌ The tunnel did not take the hooks name {name} again after the setup, and it may "
                f"still be open ({'; '.join(left)}): run `ragon-admin remote hooks off`."
            )
        else:
            _say(
                f"⚠️  The tunnel did not take the hooks name {name} again after the setup: it is "
                f"closed again and stays so: {cls.reopen_hint(record)}."
            )

    @classmethod
    def close_exposure(cls, record: dict[str, Any]) -> bool:
        """The box's backend and `permitlisten` first, then the tunnel's second `-R`.

        Args:
            record: `remote.json`.

        Returns:
            bool: True when the box and the tunnel are back as `setup` left them.
        """
        closed = cls.update_box(record, None)
        # The tunnel without the second -R is closed whether or not the box answered.
        return RemoteTunnel.install(record["dns_name"], hooks=False) and closed

    @staticmethod
    @contextmanager
    def lock() -> Iterator[None]:
        """The lock of every command that changes the hooks name, `remote setup` among them.

        Not re-entrant: a caller that holds it uses the steps, never `on`, `off` or `renew`.

        Yields:
            None: While this process holds the lock.
        """
        folder = RemoteSettings.folder()
        folder.mkdir(mode=0o700, parents=True, exist_ok=True)
        flags = os.O_RDWR | os.O_CREAT
        with os.fdopen(_open_nofollow(folder / "hooks.lock", flags, 0o600), "r+b") as handle:
            try:
                FileLock.lock(handle, wait=False)
            except BlockingIOError:
                _say("Another remote access command is running; waiting for it to finish…")
                FileLock.lock(handle)
            try:
                yield
            finally:
                FileLock.unlock(handle)

    # -- the commands ------------------------------------------------------------------------------

    @classmethod
    def _prepare(cls, record: dict[str, Any], name: str, staging: bool) -> bool:
        """The name's DNS records, its ACME account and CAA set, its certificate: nothing is opened."""
        recorded = RemoteHooksRecord.of(record)
        held, journal = recorded.name, recorded.cleanup
        if not cls.valid_name(name, record):
            _say(
                f"❌ {name} cannot be the hooks name: not a name under a domain, or the box's or relay's."
            )
            return False
        if journal is None:
            if held or any(cls.certificate_files(name, staging=stage) for stage in (False, True)):
                _say(
                    f"❌ {held}: {cls.reopen_hint(record)}."
                    if held
                    else "Existing hooks certificate state has no cleanup record; choose a fresh name."
                )
                return False
            record[JOURNAL] = {"name": name, "marker": secrets.token_hex(16), "removed": {}}
            RemoteSettings.write(record)
        elif journal["name"] != name:
            _say("Run `ragon-admin remote hooks off` before choosing another name.")
            return False
        return RemoteRelayCertificate.ensure_addresses(
            name, record["dns_name"], HooksCertificate
        ) and HooksCertificate.obtain(name, staging=staging, account_id=HOOKS_ACCOUNT_ID)

    @classmethod
    def _open(cls, name: str) -> bool:
        """The node's files, the record, then the box and the tunnel last; closes again on a failure."""
        record = RemoteSettings.read() or {}  # `_prepare` wrote into it what it displaced
        journal = RemoteHooksRecord.of(record).cleanup
        if journal is None:
            _say("❌ The hooks cleanup record is gone from remote.json, so nothing was opened.")
            return False
        record[RECORD_KEY] = name
        journal["active"] = False
        RemoteSettings.write(record)
        if not cls.write_node_files(name):
            return False
        if not cls.update_box(record, name) or not RemoteTunnel.install(
            record["dns_name"], hooks=True
        ):
            _say("❌ The box or the tunnel did not take the hooks name; closing it again.")
            cls._rollback(record)
            return False
        journal["active"] = True
        RemoteSettings.write(record)
        if not RemotePublicCertificate.install_timer():
            _say(
                "⚠️  The renewal timer did not start (systemctl --user status ragon-remote-certificate.timer)."
            )
        cls.restart_listener()
        return True

    @classmethod
    @RemoteRecordError.said
    def on(cls, name: str | None = None, staging: bool = False) -> int:
        """`ragon-admin remote hooks on [--name N] [--staging]`.

        Args:
            name: The hooks name; `hooks.<the box's parent domain>` by default.
            staging: Let's Encrypt's staging CA, for a test: nothing is served or opened.

        Returns:
            int: 0 when the name is open and presents the node's certificate or the listener has not
            started yet (said so); 1 when a step failed (nothing is left open).
        """
        with cls.lock():
            return cls._on(name, staging)

    @classmethod
    def _on(cls, name: str | None, staging: bool) -> int:
        record = RemoteSettings.read()
        RemoteHooksRecord.sound(record)
        if record is None:
            _say("Remote access is not set up (ragon-admin remote setup).")
            return 1
        dns_name = record["dns_name"]
        name = (name or cls.default_name(dns_name)).strip(".").lower()
        if not cls._may_open(record, name) or not cls._prepare(record, name, staging):
            return 1
        if staging:
            _say("✅ The staging certificate was issued; nothing was served or opened.")
            return 0
        if not cls._open(name):
            return 1
        _say(f"✅ {name} is open: haproxy passes it to the tunnel, TLS ends on this node.")
        # A listener that has not started is said, not failed: nothing answers a port nobody serves.
        return 0 if cls._check(name) in (0, NOT_ANSWERING) else 1

    @staticmethod
    def _may_open(record: dict[str, Any], name: str) -> bool:
        """Whether what `remote.json` says about a hooks name lets `on` go on with this one."""
        held = RemoteHooksRecord.of(record)
        if held.name and held.name != name:
            _say(
                f"❌ {held.name} is on already: run `ragon-admin remote hooks off` before another name."
            )
        elif held.fault:
            _say(f"❌ {held.fault}; nothing was opened: run `ragon-admin remote hooks off` first.")
        else:
            return True
        return False

    @classmethod
    def _rollback(cls, record: dict[str, Any]) -> None:
        """Closes what `on` opened. The name stays recorded while the box may still carry its rule."""
        closed = cls.close_exposure(record)
        cls.remove_node_files()
        if not closed:
            _say("❌ The box did not confirm the rule is gone: run `ragon-admin remote hooks off`.")

    @classmethod
    @RemoteRecordError.said
    def off(cls) -> int:
        """`ragon-admin remote hooks off`: the exposure first, then the DNS, CAA and certificate.

        Returns:
            int: 0 when everything is closed; 1 while anything remains (`off` can be repeated).
        """
        with cls.lock():
            switch, problem = RemoteSettings.read_switch_seen()
            try:
                record = RemoteSettings.read()
            except RemoteRecordError as error:
                return cls._off_without_record(str(error), switch, problem)
            if record is not None:
                return cls._off(record)
            if switch is None and problem is None:
                _say("The hooks name is not on.")
                return 0
            return cls._off_without_record("remote.json is missing", switch, problem)

    @classmethod
    def _close_here(
        cls, switch: dict[str, Any] | None, problem: str | None, confirmed: bool = True
    ) -> bool:
        """The first step of `off`: this machine's listener, whatever the rest of the records says.

        Args:
            switch: `hooks.json`, as far as it can be read.
            problem: Its fault.
            confirmed: False while nothing but the switch says that a name was open: it then holds
                no answer, which keeps the listener closed and every command from calling it off.

        Returns:
            bool: Whether the listener is off now.
        """
        if problem is None and (switch is None or switch["enabled"] is False):
            return True
        return cls._switch_listener_off(None if not confirmed else False)

    @classmethod
    def _off_without_record(
        cls, why: str, switch: dict[str, Any] | None, problem: str | None
    ) -> int:
        """`off` when remote.json is missing or unusable: the listener alone, and what that leaves."""
        closed = cls._close_here(switch, problem)
        name = (switch or {}).get("name")
        named = f" of {ascii(name)[1:-1]}" if isinstance(name, str) else ""
        _say(f"❌ {why}. It has to be repaired or restored first.")
        if not closed:
            _say("❌ The listener on this machine could not be switched off: delete hooks.json.")
        elif switch is not None or problem is not None:
            _say("   The listener on this machine is off.")
        _say(
            "   Not confirmed: the box's rule, the tunnel's second port, and the DNS records and the "
            f"certificate{named}. With remote.json back, run `ragon-admin remote hooks off` again. If "
            "it is gone for good, check these by hand, then delete hooks.json."
        )
        return 1

    @classmethod
    def _off(cls, record: dict[str, Any]) -> int:
        """`off` with the lock held, on the `remote.json` that was read under it."""
        held = RemoteHooksRecord.of(record)
        switch, problem = RemoteSettings.read_switch_seen()
        was_on = problem is not None or bool(switch and switch["enabled"])
        if not held.recorded and not was_on:
            _say("The hooks name is not on.")
            return 0
        here = cls._close_here(switch, problem, confirmed=held.recorded)
        cls._say_dropped(held, problem)
        other = RemoteHooksRecord.trusted(record, (switch or {}).get("name")) if was_on else None
        if not held.recorded:
            if other is None:
                return cls._off_without_name(record, here)
            # Written down first: a repeated `off` then still knows what to close.
            record[RECORD_KEY] = other
            RemoteSettings.write(record)
            held = RemoteHooksRecord.of(record)
        if held.relay_took:
            return cls._off_for_the_relay(record, held, here)
        name = held.any_name
        if not name:
            return cls._say_broken(held, here and was_on)
        left = [] if here else ["the listener on this machine"]
        left += cls._close_name(record, held, name, was_on)
        if left:
            also = f" hooks.json was for {other}." if other and other != name else ""
            _say(
                f"❌ Not closed: {', '.join(left)}.{also} Run `ragon-admin remote hooks off` again."
            )
            return 1
        kept = {k: v for k, v in record.items() if k not in (RECORD_KEY, JOURNAL)}
        RemoteSettings.write(kept)
        _say(f"✅ {name} is closed: the box, the tunnel, the records and the certificate are gone.")
        return 0 if other in (None, name) else cls._keep_other(kept, other)

    @staticmethod
    def _say_broken(held: RemoteHooksRecord, closed: bool) -> int:
        """What to do about a cleanup record that gives no name."""
        _say(
            f"❌ The hooks record is broken: {held.fault} and gives no name to close, so "
            f"{'only the listener on this machine was switched off' if closed else 'nothing was changed'}"
            ". Restore remote.json. Without a copy of it, correct the hooks name's DNS "
            f"records in Cloudflare by hand, put the name into {RECORD_KEY}, take {JOURNAL} out, "
            "and run `ragon-admin remote hooks off` again."
        )
        return 1

    @classmethod
    def _keep_other(cls, record: dict[str, Any], other: str) -> int:
        """The end of `off` for another name in the switch: recorded until its DNS records are gone."""
        if cls._records_are_gone(other):
            return 0
        RemoteSettings.write({**record, RECORD_KEY: other})
        _say(f"❌ hooks.json was for {other}: run `ragon-admin remote hooks off` again.")
        return 1

    @classmethod
    def _close_name(
        cls, record: dict[str, Any], held: RemoteHooksRecord, name: str, was_on: bool
    ) -> list[str]:
        """The steps of `off` after the listener; what is left of the name."""
        public = RemoteHooksRecord.trusted(record, name) is not None
        if public and held.name is None and (held.fault or was_on):
            record[RECORD_KEY] = name  # closed like any other, also when `off` is repeated
        cls._mark_closed(record)
        left = cls._close_open_name(record) if record.get(RECORD_KEY) or was_on else []
        if not public:
            # The journal of an `on` that could not even find a zone: nothing was made under it, and
            # nothing is asked for or deleted by it.
            _say(f"   {name} can be no public name: it has no DNS records and no certificate.")
            return left
        if not cls._dns_is_back(name, held):
            left.append("the DNS and CAA records")
        if not cls.remove_certificate(name):
            left.append("the certificate files")
        return left

    @staticmethod
    def _mark_closed(record: dict[str, Any]) -> None:
        journal = record.get(JOURNAL)
        if journal and isinstance(journal, dict):
            journal["active"] = False
            RemoteSettings.write(record)

    @classmethod
    def _off_for_the_relay(cls, record: dict[str, Any], held: RemoteHooksRecord, here: bool) -> int:
        """`off` for a name that the relay has too: its DNS records and certificate are the relay's."""
        cls._mark_closed(record)
        left = [] if here else ["the listener on this machine"]
        left += cls._close_open_name(record)
        if left:
            _say(f"❌ Not closed: {', '.join(left)}. Run `ragon-admin remote hooks off` again.")
            return 1
        if JOURNAL in record:
            _say(
                f"❌ {held.fault}, then `ragon-admin remote hooks off` again: the name is closed on "
                "the box and here, and its DNS records stay the relay's until then."
            )
            return 1
        RemoteSettings.write({k: v for k, v in record.items() if k != RECORD_KEY})
        _say(f"✅ {held.relay_took} is closed; its DNS records and certificate stay the relay's.")
        return 0

    @classmethod
    def _off_without_name(cls, record: dict[str, Any], here: bool) -> int:
        """`off` when only the switch said on and gives no name of its own: the box and the tunnel."""
        if not here or not cls.close_exposure(record) or not cls.remove_node_files():
            _say(
                "❌ Not confirmed closed: the listener on this machine, the box's haproxy rule or the "
                "tunnel's second port. Run `ragon-admin remote hooks off` again."
            )
            return 1
        cls.restart_listener()
        _say("The hooks name is not on.")
        return 0

    @staticmethod
    def _say_dropped(held: RemoteHooksRecord, problem: str | None) -> None:
        """Names the malformed fields that `off` writes over."""
        dropped = []
        if held.name_malformed and not held.relay_took:
            dropped.append(f"{NAME_KEY} in remote.json is malformed")
        if held.active is None:
            dropped.append(f"{JOURNAL}.active in remote.json is malformed")
        if problem is not None:
            dropped.append(problem)
        for fault in dropped:
            _say(f"⚠️  {fault}. Dropped what it held: the name is taken for open and closed.")

    @classmethod
    def _close_open_name(cls, record: dict[str, Any]) -> list[str]:
        """The exposure step of `off`: the box, the tunnel and the listener; what is left of them."""
        left = []
        if not cls.close_exposure(record):
            left.append("the box's haproxy rule or the tunnel's second port")
        if not cls.remove_node_files():
            left.append("the listener's files")
        cls.restart_listener()
        return left

    @classmethod
    def _dns_is_back(cls, name: str, held: RemoteHooksRecord) -> bool:
        """The DNS step of `off`: puts back what `on` displaced, or says why it cannot."""
        if held.cleanup is None and not held.cleanup_malformed:
            return cls._records_are_gone(name)
        if held.cleanup is not None and held.cleanup_name == name:
            return HooksCertificate.restore(name, held.cleanup)
        _say(
            f"❌ {cls._why_not_back(held)}, so the DNS records that `hooks on` displaced are not "
            f"put back. Restore remote.json, or correct the records of {name} in Cloudflare by hand "
            f"and take {JOURNAL} out of it."
        )
        return False

    @staticmethod
    def _why_not_back(held: RemoteHooksRecord) -> str:
        if held.cleanup is None:
            return f"{held.cleanup_fault} in remote.json is malformed"
        return f"{JOURNAL} in remote.json belongs to {held.cleanup_name}"

    @classmethod
    def _records_are_gone(cls, name: str) -> bool:
        """Whether Cloudflare holds no record of a name whose cleanup record is lost; lists what it holds.

        Nothing is deleted here: without the cleanup record nothing proves which records are ragon's.

        Args:
            name: The hooks name.

        Returns:
            bool: True only when Cloudflare answered for every kind and holds none.
        """
        zone = HooksCertificate.zone_id(name)
        if zone is None:
            return False
        kinds = ("A", "AAAA", "CAA")
        lists = [HooksCertificate.listed(zone, name, k) for k in kinds]
        held = [item for records in lists for item in records or []]
        if held:
            _say(
                f"❌ {name} has no cleanup record (an earlier version's setup dropped it), so its DNS "
                "records are not deleted for you. Delete these in Cloudflare:"
            )
        for item in held:
            _say(f"   {item['type']} {item.get('content') or json.dumps(item.get('data'))}")
        return not held and None not in lists

    @classmethod
    def close_before_switch(cls, record: dict[str, Any], dns_name: str) -> bool:
        """`remote setup`'s step before another box: a hooks name belongs to the box it was opened on.

        Called with `lock` held, and with a record of which no hooks field is malformed.

        Args:
            record: `remote.json`, still the old box's.
            dns_name: The box the setup goes to.

        Returns:
            bool: True when no name was recorded or the old box's is closed.
        """
        held = RemoteHooksRecord.of(record)
        if not held.recorded:
            return True
        name, old = held.any_name, record["dns_name"]
        _say(f"🔒 The hooks name {name} belongs to {old}: closing it before {dns_name} is set up…")
        if cls._off(record) == 0:
            _say(f"   `ragon-admin remote hooks on` opens one on {dns_name} after the setup.")
            return True
        _say(
            f"❌ {name} may still be open on {old}, so {dns_name} was not set up. When {old} answers, "
            "run `ragon-admin remote hooks off`, then the setup again. If that box is gone for good, "
            "`ragon-admin remote remove --purge` starts over (every client enrols again)."
        )
        return False

    @classmethod
    def off_if_on(cls, record: dict[str, Any] | None) -> int:
        """`remote remove`'s first step: closes the hooks name when `remote.json` records one.

        Args:
            record: `remote.json`, or None.

        Returns:
            int: 0 when it was not on or is closed now; 1 while anything is left.
        """
        switch, problem = RemoteSettings.read_switch_seen()
        on = problem is not None or bool(switch and switch["enabled"])
        return cls.off() if on or RemoteHooksRecord.of(record).recorded else 0

    @classmethod
    def _check(cls, name: str) -> int:
        """Whether the public handshake presents the node's current leaf.

        Returns:
            int: 0 when it does; 1 for another certificate or none on the node; 2 when nothing answers.
        """
        expected = RemotePublicCertificate.fingerprint(RemotePublicCertificate.files(name)[0])
        served = RemotePublicCertificate.fingerprint(
            RemotePublicCertificate._served_der(name, BOX_PUBLIC_PORT, name)
        )
        if expected is None:
            _say("❌ The node has no certificate for the hooks name.")
            return 1
        if served is None:
            _say(
                f"⚠️  Nothing answers the TLS handshake on {name}:{BOX_PUBLIC_PORT}: "
                "is `ragon chat serve` running? (`ragon chat start`)"
            )
            return NOT_ANSWERING
        if served != expected:
            _say(f"❌ {name} presents a certificate that is not the node's current one.")
            return 1
        _say(f"✅ {name} presents the node's current certificate.")
        return 0

    @classmethod
    @RemoteRecordError.said
    def status(cls) -> int:
        """`ragon-admin remote hooks status`.

        Returns:
            int: 0 when it is off, or on and the public handshake presents the node's current leaf;
            1 otherwise.
        """
        found = RemoteSettings.read()
        record, held = found or {}, RemoteHooksRecord.sound(found)
        if held.fault:
            _say(
                f"❌ {held.fault}, so the hooks name may be open: run `ragon-admin remote hooks off`."
            )
            return 1
        name = held.name
        if name is None:
            _say("hooks: off")
            return 0
        if cls.stays_closed(record):
            _say(f"hooks: closed, {name} (a step failed): {cls.reopen_hint(record)}.")
            return 1
        _say(f"hooks: on, {name}")
        secret = RemoteSettings.path(SECRET_FILE)
        private = not secret.is_symlink() and secret.is_file() and is_private_path(secret)
        _say(f"  path secret: {'present, private' if private else 'missing or readable by others'}")
        tunnel_unit = RemoteTunnel.unit_path()
        second = tunnel_unit.is_file() and (
            f"{BOX_HOOKS_TUNNEL_PORT}:127.0.0.1:{HOOKS_PORT}" in tunnel_unit.read_text()
        )
        _say(f"  tunnel second port: {'yes' if second else 'no'}")
        checked = cls._check(name)
        return 0 if checked == 0 and private and second else 1

    @classmethod
    def renew(cls, record: dict[str, Any]) -> bool:
        """The daily step: renews the hooks certificate when due and copies a new one for the listener.

        Args:
            record: `remote.json`, with `hooks_name` set.

        Returns:
            bool: True when the node's files hold lego's current certificate. The listener reads them
            again by itself; nothing restarts and nothing goes to the box.
        """
        with cls.lock():
            try:
                current = RemoteSettings.read() or {}
                held = RemoteHooksRecord.sound(current)
                if held.fault:
                    _say(f"❌ {held.fault}: run `ragon-admin remote hooks off`.")
                elif held.name and held.cleanup is None:
                    _say(f"❌ {held.name}: {cls.reopen_hint(current)}.")
                if (
                    held.fault
                    or held.name != record.get(RECORD_KEY)
                    or held.cleanup is None
                    or not held.active
                ):
                    return False
                return cls._renew(current)
            except RemoteRecordError as error:
                _say(f"❌ {error}.")
                return False

    @classmethod
    def _renew(cls, record: dict[str, Any]) -> bool:
        name = record.get(RECORD_KEY)
        if not isinstance(name, str) or not HooksCertificate.obtain(
            name, account_id=HOOKS_ACCOUNT_ID
        ):
            return False
        current = RemotePublicCertificate.fingerprint(RemotePublicCertificate.files(name)[0])
        held = RemotePublicCertificate.fingerprint(Path(RemoteSettings.path(CERT_FILE)))
        return current == held or cls.write_node_files(name)
