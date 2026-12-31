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
from dreamference.remote import stored_json
from dreamference.remote.hooks_certificate import JOURNAL, HooksCertificate
from dreamference.remote.hooks_switch import HooksSwitch
from dreamference.remote.remote_box import (
    AS_ROOT,
    HAPROXY_CONFIG,
    READY_MARK,
    RemoteBox,
)
from dreamference.remote.remote_public_certificate import HTTP_OK, RemotePublicCertificate
from dreamference.remote.remote_public_record import RemotePublicRecord
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_record import RemoteRecord
from dreamference.remote.remote_record_error import RemoteRecordError
from dreamference.remote.remote_relay_certificate import DNS_LABEL, RemoteRelayCertificate
from dreamference.remote.remote_settings import (
    BOX_HOOKS_TUNNEL_PORT,
    BOX_PUBLIC_KEYS,
    BOX_PUBLIC_PORT,
    BOX_TUNNEL_USER,
    HOOKS_ACCOUNT_ID,
    HOOKS_LABEL,
    HOOKS_PORT,
    RemoteSettings,
)
from dreamference.remote.remote_tunnel import RemoteTunnel

LOG: Final[logging.Logger] = logging.getLogger(__name__)

RECORD_KEY: Final[str] = "hooks_name"
# What lego writes beside a name: the leaf and chain, the key, the issuer, its record, and the optional
# `--pem` and `--pfx` bundles.
LEGO_SUFFIXES: Final[frozenset[str]] = frozenset({"crt", "key", "issuer.crt", "json", "pem", "pfx"})
SETTINGS_FILE: Final[str] = "hooks.json"
# What `_cleanup_fault` answers for a cleanup record without a name.
NAMELESS: Final[str] = ".name"
RECORD_TYPES: Final[tuple[str, ...]] = ("A", "AAAA", "CAA")  # what a hooks name has in the DNS
# What confirms that a recorded name is the one `on` opened (`_proof`).
SAVED: Final[str] = "the saved DNS records"
SWITCHED: Final[str] = "hooks.json"
CERTIFIED: Final[str] = "the certificate"
MARKED: Final[str] = "the marker on a DNS record"
UNPROVEN: Final[str] = ""
REFUSED: Final[str] = "A name that nothing here confirms is not taken for closed."
LOCK_FILE: Final[str] = "hooks.lock"
SETTINGS_KEYS: Final[frozenset[str]] = frozenset({"enabled", "name", "port"})
# The ports the native listener accepts in it.
LISTENER_PORTS: Final[range] = range(1024, 65536)
SETTINGS_LIMIT: Final[int] = 4096  # bytes; the listener reads no more (ragon-rs/chat/src/hooks.rs)
# Nested arrays and objects: its JSON reader (serde_json) takes no more.
SETTINGS_DEPTH: Final[int] = 127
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
    def _read_bytes(path: Path, limit: int, private: bool = False) -> bytes:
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
        return data

    @classmethod
    def _read_file(cls, path: Path, limit: int, private: bool = False) -> str:
        return cls._read_bytes(path, limit, private).decode("ascii")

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
        if cls._well_formed(current):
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

    @staticmethod
    def _well_formed(secret: str) -> bool:
        return len(secret) == SECRET_LENGTH and all(
            c.isalnum() or c in URLSAFE_EXTRA for c in secret
        )

    @classmethod
    def _secret_fault(cls) -> str | None:
        """Why the path secret cannot be used; None when it can, or there is none.

        A link and a file others can read are no fault: `make_secret` replaces an exposed secret.
        """
        path = RemoteSettings.path(SECRET_FILE)
        try:
            mode = path.lstat().st_mode
            if not stat.S_ISREG(mode) or (hasattr(os, "getuid") and mode & 0o077):
                return None
            if cls._well_formed(cls._read_file(path, 45).strip()):
                return None
            why = "is cut off or damaged"
        except FileNotFoundError:
            return None
        except UnicodeError:
            why = "is cut off or damaged"
        except OSError as error:
            why = f"cannot be read ({error.strerror or type(error).__name__})"
        return f"{path} {why}" if is_private_path(path) else None

    @classmethod
    def _depth(cls, value: object) -> int:
        """How deep arrays and objects are nested in a JSON value (0 for a plain one)."""
        if isinstance(value, dict):
            value = list(value.values())
        return 1 + max(map(cls._depth, value), default=0) if isinstance(value, list) else 0

    @classmethod
    def _switch_extras(cls, *, opening: bool) -> dict[str, Any]:
        """The fields of the listener's switch that this version does not know (none without a file).

        Raises:
            ValueError: The file is there and the listener could not read it as a JSON object.
        """
        try:
            data = cls._read_bytes(RemoteSettings.path(SETTINGS_FILE), SETTINGS_LIMIT)
            settings = stored_json.loads(data.decode("utf-8"), finite=opening)
            too_deep = cls._depth(settings) > SETTINGS_DEPTH
        except FileNotFoundError:
            return {}
        except (OSError, OverflowError, RecursionError) as error:
            raise ValueError(f"{SETTINGS_FILE} cannot be read") from error
        if too_deep or not isinstance(settings, dict):
            raise ValueError(f"{SETTINGS_FILE} holds no object the listener reads")
        stored_json.dumps(settings).encode("utf-8")
        return {key: value for key, value in settings.items() if key not in SETTINGS_KEYS}

    @staticmethod
    def _switch_text(extras: dict[str, Any], **fields: str | int) -> str:
        """Return a switch within the native reader's byte limit."""
        text = stored_json.dumps(extras | fields) + "\n"
        if len(text.encode("utf-8")) > SETTINGS_LIMIT:
            raise ValueError(f"{SETTINGS_FILE} would be larger than {SETTINGS_LIMIT} bytes")
        return text

    @classmethod
    def _switch(cls) -> HooksSwitch:
        """What the listener's switch says; one that cannot be used does not say closed."""
        try:
            data = cls._read_bytes(RemoteSettings.path(SETTINGS_FILE), SETTINGS_LIMIT)
            settings = stored_json.loads(data.decode("utf-8"))
            stored_json.dumps(settings).encode("utf-8")  # what cannot be written back is damaged
        except FileNotFoundError:
            return HooksSwitch(closed=True)
        except (OSError, OverflowError, RecursionError, ValueError):
            return HooksSwitch(closed=False)
        if not isinstance(settings, dict):
            return HooksSwitch(closed=False)
        if cls._switch_field(settings) is None and settings.get("enabled", False) is False:
            return HooksSwitch(closed=True)
        name = settings.get("name")
        return HooksSwitch(closed=False, name=name if isinstance(name, str) and name else None)

    @classmethod
    def _write_switch_unconfirmed(cls, name: str | None) -> bool:
        """Closes the listener and keeps the name, so that a repeated `off` knows what to confirm.

        `null` is no longer than the `true` it replaces: a full file still has room for it.

        Args:
            name: The name the switch is for, or None.

        Returns:
            bool: Whether it was written.
        """
        try:
            extras = cls._switch_extras(opening=False)
        except ValueError:
            extras = {}
        fields = {"enabled": None} | ({"name": name} if name else {})
        try:
            RemoteSettings.write_private(SETTINGS_FILE, stored_json.dumps(extras | fields))
        except OSError:
            return False
        cls.restart_listener()
        return True

    @classmethod
    def _write_switch_off(cls) -> None:
        """Clear the owned fields. Without an enabled field the native listener also stays closed."""
        try:
            extras = cls._switch_extras(opening=False)
        except ValueError:
            extras = {}
        try:
            text = cls._switch_text(extras, enabled=False)
        except ValueError:
            # At the limit even a newline may not fit. Removing owned fields and whitespace
            # from the bounded input leaves room for every extension in the closed object.
            text = stored_json.dumps(extras)
        RemoteSettings.write_private(SETTINGS_FILE, text)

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
        other = cls._switch().other(name)
        if other:
            LOG.error(
                f"❌ {SETTINGS_FILE} is for {other!a}, not {name}: run `ragon-admin remote hooks off`."
            )
            return False
        try:
            extras = cls._switch_extras(opening=True)
        except ValueError:
            LOG.error(
                f"❌ {SETTINGS_FILE} is damaged, so the hooks listener was not switched on: "
                "`ragon-admin remote hooks off` writes it anew."
            )
            return False
        try:
            switch = cls._switch_text(extras, enabled=True, name=name, port=HOOKS_PORT)
        except ValueError:
            LOG.error(
                f"❌ {RemoteSettings.path(SETTINGS_FILE)} holds other fields that leave no room for the "
                f"hooks name (the listener reads {SETTINGS_LIMIT} bytes), so it was not switched on: "
                "shorten them, then run `ragon-admin remote hooks on` again."
            )
            return False
        certificate, key = RemotePublicCertificate.files(name)
        try:
            RemoteSettings.write_private(CERT_FILE, cls._read_file(certificate, 256 * 1024))
            RemoteSettings.write_private(KEY_FILE, cls._read_file(key, 64 * 1024))
        except (OSError, UnicodeError):
            LOG.error("❌ lego's certificate for the hooks name could not be copied.")
            return False
        try:
            cls.make_secret()
            RemoteSettings.write_private(SETTINGS_FILE, switch)
        except OSError:
            LOG.error("❌ the hooks listener's secret or setting could not be written.")
            cls.remove_node_files()
            return False
        return True

    @classmethod
    def remove_node_files(cls, keep_switch: bool = False) -> bool:
        """Switches the listener off first, then deletes its files and the secret.

        Args:
            keep_switch: Leave `hooks.json`, which `off` closed already and still needs.

        Returns:
            bool: True when nothing is left.
        """
        left = False
        # The switch first: a listener that reads `enabled: false` opens nothing even if a delete fails.
        try:
            if not keep_switch:
                cls._write_switch_off()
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
    def _read(cls) -> tuple[dict[str, Any] | None, str | None]:
        """`remote.json`, and why it cannot say whether a name is open (None when it can)."""
        try:
            record = RemoteSettings.read()
        except RemoteRecordError as error:
            return None, str(error)
        return record, cls._record_fault(record)

    @classmethod
    def _record_fault(cls, record: dict[str, Any] | None) -> str | None:
        """Why the record cannot say whether a name is open; None when it can or there is none."""
        if record is None:
            return None
        path = RemoteSettings.path("remote.json")
        name = record.get(RECORD_KEY, "")
        if not isinstance(name, str):
            return f"{RECORD_KEY} in {path} is malformed"
        if JOURNAL not in record:
            return None
        field = cls._cleanup_fault(record[JOURNAL])
        return f"{JOURNAL}{field} in {path} is malformed or missing" if field is not None else None

    @staticmethod
    def _cleanup_fault(journal: object) -> str | None:
        """The part of a cleanup record that `off` cannot go by ("" for all of it), or None.

        `valid_cleanup` in the native programs refuses the same ones.
        """
        if not isinstance(journal, dict):
            return ""
        for key in ("name", "marker"):
            text = journal.get(key)
            if not isinstance(text, str) or not text.strip():
                return f".{key}"
        if not isinstance(journal.get("active", False), bool):
            return ".active"
        removed = journal.get("removed")
        sound = isinstance(removed, dict) and all(
            isinstance(item, dict) and item.get("type") in RECORD_TYPES for item in removed.values()
        )
        return None if sound else ".removed"

    @classmethod
    def refuse_unusable(cls, record: dict[str, Any] | None) -> None:
        """`remote setup`'s check of what it keeps of a hooks name, before anything changes.

        Args:
            record: `remote.json`, or None.

        Raises:
            RemoteRecordError: The record, or the switch of a recorded name, is there and cannot be
                used.
        """
        fault = cls._record_fault(record)
        if fault is None and record and record.get(RECORD_KEY):
            fault = cls._files_fault()
        if fault:
            raise RemoteRecordError(fault)

    @classmethod
    def _files_fault(cls) -> str | None:
        """Why this machine's files of a hooks name cannot be used, with the way out; None if they can."""
        fault = cls._switch_fault() or cls._secret_fault()
        return f"{fault}; `ragon-admin remote hooks off` closes the name" if fault else None

    @classmethod
    def _switch_fault(cls) -> str | None:
        """Why the listener's switch cannot be used; None when it can or there is none."""
        path = RemoteSettings.path(SETTINGS_FILE)
        try:
            settings = RemoteRecord.json_object(path)
        except RemoteRecordError as error:
            return str(error)
        field = cls._switch_field(settings) if settings else None
        return f"{field} in {path} is malformed" if field else None

    @staticmethod
    def _switch_field(settings: dict[str, Any]) -> str | None:
        """The first field of the switch that is there and not what the listener reads; None if sound.

        `null` for `enabled` is sound: `_write_switch_unconfirmed` writes it.
        """
        sound = {
            "enabled": lambda value: value is None or isinstance(value, bool),
            "name": lambda value: isinstance(value, str),
            "port": lambda value: type(value) is int and value in LISTENER_PORTS,
        }
        return next((k for k, ok in sound.items() if k in settings and not ok(settings[k])), None)

    @staticmethod
    def _open_without_name(record: dict[str, Any]) -> bool:
        """Whether the cleanup record says open while no open name is recorded."""
        return bool((record.get(JOURNAL) or {}).get("active")) and not record.get(RECORD_KEY)

    @classmethod
    def nameless_fault(cls, record: dict[str, Any] | None) -> str | None:
        """What a renewal must not pass over when `remote.json` gives no open name.

        Args:
            record: `remote.json`, or None.

        Returns:
            str | None: Why the record cannot say that no name is open, or which name its cleanup
            record says is open; None when nothing is open or a name is recorded.
        """
        if not record or (fault := cls._record_fault(record)):
            return fault if record else None
        if not cls._open_without_name(record):
            return None
        return (
            f"{JOURNAL} in {RemoteSettings.path('remote.json')} says {record[JOURNAL]['name']} is "
            f"open, and no {RECORD_KEY} is recorded; `ragon-admin remote hooks off` closes it"
        )

    @staticmethod
    def _recorded_name(record: dict[str, Any]) -> str | None:
        """The open name, else the one the cleanup record gives."""
        return record.get(RECORD_KEY) or (record.get(JOURNAL) or {}).get("name")

    @classmethod
    def _names(cls, record: dict[str, Any], switch: HooksSwitch) -> tuple[str | None, str | None]:
        """The names `off` closes: the recorded one, and another that only `hooks.json` has."""
        name = cls._recorded_name(record)
        return name, switch.other(name)

    @staticmethod
    def _shown(name: str) -> str:
        """A name from a file as it is printed: as it is only when it is a plain DNS name."""
        plain = all(DNS_LABEL.fullmatch(label) for label in name.split("."))
        return name if plain else f"{name!a}"

    @classmethod
    def names_to_close(cls, record: dict[str, Any]) -> list[str]:
        """What `remote setup` says it closes before another box, in its plan and when it does it.

        Args:
            record: `remote.json`, the old box's.

        Returns:
            list[str]: The names, as they are printed; "in hooks.json" for something open that no
            file names; empty when both files say closed.
        """
        if not cls._to_close(record):
            return []
        name, other = (
            (None, None) if cls._record_fault(record) else cls._names(record, cls._switch())
        )
        names = ([cls._shown(name)] if name else []) + ([f"{other!a}"] if other else [])
        return names or [f"in {SETTINGS_FILE}"]

    @classmethod
    def stays_closed(cls, record: dict[str, Any]) -> bool:
        """Whether a recorded name was closed, or half closed, after `on`: only `on` opens it again.

        Args:
            record: `remote.json`.

        Returns:
            bool: True when the cleanup record or the listener's switch says closed, or the switch is
            there and cannot be used. A record without either (written by an earlier version) counts
            as open.
        """
        journal = record.get(JOURNAL)
        if journal is not None and not journal.get("active"):
            return True
        if cls._switch_fault():
            return True
        settings = RemoteRecord.json_object(RemoteSettings.path(SETTINGS_FILE))
        return settings is not None and settings.get("enabled") is not True

    @staticmethod
    def reopen_hint(record: dict[str, Any]) -> str:
        """What to do with a name that `stays_closed`.

        Args:
            record: `remote.json`.

        Returns:
            str: The commands that work for this record: without the cleanup record, which a setup of
            an earlier version dropped, only `off`, after its owner deleted the DNS records.
        """
        if record.get(JOURNAL):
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
    def _switch_listener_off(cls, name: str) -> bool:
        """Closes the node's end alone: the certificate, its key and the path secret stay for `on`."""
        other = cls._switch().other(name)
        if other:
            return cls._write_switch_unconfirmed(other)
        try:
            cls._write_switch_off()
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
        found, fault = cls._read()
        if fault:
            _say(f"❌ {fault}.")
        record = found if found and not fault else {}
        if record.get(JOURNAL):
            record[JOURNAL]["active"] = False
            # A full disk must not keep the steps below from closing what they can.
            with suppress(OSError):
                RemoteSettings.write(record)
        listener_closed = cls._switch_listener_off(name)
        box_closed = cls.update_box(box, None)
        try:
            tunnel_closed = RemoteTunnel.install(box["dns_name"], hooks=False)
        except OSError:
            tunnel_closed = False
        left = [
            part
            for part, closed in (
                ("remote.json was not marked", not fault),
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

        Not re-entrant: a caller that holds it uses the steps, never `on`, `off` or `renew`. Nothing
        deletes its file, a purge neither: a command that waits for the old file would hold a lock
        that the next command, with a new file, does not see.

        Yields:
            None: While this process holds the lock.
        """
        folder = RemoteSettings.folder()
        folder.mkdir(mode=0o700, parents=True, exist_ok=True)
        flags = os.O_RDWR | os.O_CREAT
        with os.fdopen(_open_nofollow(folder / LOCK_FILE, flags, 0o600), "r+b") as handle:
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
        held = record.get(RECORD_KEY)
        if held and held != name:
            _say(
                f"❌ {held} is on already: run `ragon-admin remote hooks off` before another name."
            )
            return False
        if not cls.valid_name(name, record):
            _say(
                f"❌ {name} cannot be the hooks name: not a name under a domain, or the box's or relay's."
            )
            return False
        other = cls._switch().other(name)
        if other:
            _say(f"❌ hooks.json is for {other!a}: run `ragon-admin remote hooks off` first.")
            return False
        journal = record.get(JOURNAL)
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
        elif journal.get("name") != name:
            _say("Run `ragon-admin remote hooks off` before choosing another name.")
            return False
        return RemoteRelayCertificate.ensure_addresses(
            name, record["dns_name"], HooksCertificate
        ) and HooksCertificate.obtain(name, staging=staging, account_id=HOOKS_ACCOUNT_ID)

    @classmethod
    def _open(cls, record: dict[str, Any], name: str) -> bool:
        """The node's files, the record, then the box and the tunnel last; closes again on a failure."""
        record = RemoteSettings.read() or record
        record[RECORD_KEY] = name
        record[JOURNAL]["active"] = False
        RemoteSettings.write(record)
        if not cls.write_node_files(name):
            return False
        if not cls.update_box(record, name) or not RemoteTunnel.install(
            record["dns_name"], hooks=True
        ):
            _say("❌ The box or the tunnel did not take the hooks name; closing it again.")
            cls._rollback(record)
            return False
        record[JOURNAL]["active"] = True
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
        if record is None:
            _say("Remote access is not set up (ragon-admin remote setup).")
            return 1
        fault = cls._record_fault(record) or cls._files_fault()
        if fault:
            raise RemoteRecordError(fault)
        dns_name = record["dns_name"]
        name = (name or cls.default_name(dns_name)).strip(".").lower()
        held = record.get(RECORD_KEY)
        if held and held != name:
            _say(
                f"❌ {held} is on already: run `ragon-admin remote hooks off` before another name."
            )
            return 1
        if not cls._prepare(record, name, staging):
            return 1
        if staging:
            _say("✅ The staging certificate was issued; nothing was served or opened.")
            return 0
        if not cls._open(record, name):
            return 1
        _say(f"✅ {name} is open: haproxy passes it to the tunnel, TLS ends on this node.")
        # A listener that has not started is said, not failed: nothing answers a port nobody serves.
        return 0 if cls._check(name) in (0, NOT_ANSWERING) else 1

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
            return cls._off()

    @classmethod
    def _off(cls) -> int:
        (record, fault), switch = cls._read(), cls._switch()
        if fault or record is None:
            return cls._off_without_record(record, fault, switch)
        name, other = cls._names(record, switch)
        if not name and switch.closed:
            _say("The hooks name is not on.")
            return 0
        if cls._open_without_name(record):
            record[RECORD_KEY] = name  # closed like any other, also when `off` is repeated
        here = cls._proof_here(record, name, switch) if name else None
        # What only the switch says stays in it, closed, until everything below is confirmed.
        unconfirmed = not switch.closed and (
            not record.get(RECORD_KEY) or other is not None or here == SWITCHED
        )
        left: list[str] = []
        if unconfirmed and not cls._write_switch_unconfirmed(switch.name):
            left.append("the listener on this machine")
        if record.get(JOURNAL):
            record[JOURNAL]["active"] = False
            RemoteSettings.write(record)
        if record.get(RECORD_KEY) or unconfirmed:
            left += cls._close_open_name(record, keep_switch=unconfirmed)
        left += cls._close_names(record, (name, other), here, closed=not left)
        if left:
            _say(f"❌ Not closed: {', '.join(left)}. Run `ragon-admin remote hooks off` again.")
            return 1
        return cls._settle(record, name)

    @classmethod
    def _close_open_name(cls, record: dict[str, Any], keep_switch: bool) -> list[str]:
        """The exposure step of `off`: the box, the tunnel and the listener; what is left of them."""
        left = []
        if not cls.close_exposure(record):
            left.append("the box's haproxy rule or the tunnel's second port")
        if not cls.remove_node_files(keep_switch):
            left.append("the listener's files")
        cls.restart_listener()
        return left

    @classmethod
    def _close_names(
        cls,
        record: dict[str, Any],
        names: tuple[str | None, str | None],
        here: str | None,
        closed: bool,
    ) -> list[str]:
        """The steps of `off` after the exposure, for both of `_names`; what is left of them."""
        name, other = names
        left = cls._close_records(record, name, here, closed) if name else []
        if other and not cls._records_are_gone(record, other):
            left.append(f"the DNS and CAA records of {cls._shown(other)}")
        # The certificate last: it may be all that confirms the name to a repeated `off`.
        if name and closed and not left and not cls.remove_certificate(name.lower()):
            left.append("the certificate files")
        return left

    @classmethod
    def _close_records(
        cls, record: dict[str, Any], name: str, here: str | None, closed: bool
    ) -> list[str]:
        """The step of `off` after the exposure, for the recorded name; what is left of it.

        Args:
            record: `remote.json`.
            name: The recorded name.
            here: What `_proof_here` found.
            closed: Whether the box, the tunnel and the listener are closed.

        Returns:
            list[str]: Empty when its DNS records are gone and it was the confirmed name.
        """
        left, journal = ["the DNS and CAA records"], record.get(JOURNAL)
        proof = cls._proof(record, name, here)
        if not proof:
            if proof is not None:
                cls._say_unproven(name, journal, closed)
            return left
        # The marker goes with the records: until all is closed, the switch keeps the name (closed).
        if proof == MARKED and not cls._switch().name and not cls._write_switch_unconfirmed(name):
            return left
        name = name.lower()  # as `on` wrote it
        if journal:
            gone = cls._found_zone(name) is not None and HooksCertificate.restore(
                name, {**journal, "name": journal["name"].lower()}
            )
        else:
            gone = cls._records_are_gone(record, name)
        return [] if gone else left

    @classmethod
    def _proof(cls, record: dict[str, Any], name: str, here: str | None) -> str | None:
        """What confirms that the recorded name is the one `on` opened.

        The one judge for `off`, with and without a cleanup record: a name that a person typed into
        `remote.json` is a hint, and an empty DNS answer for it says nothing of the real name.

        Args:
            record: `remote.json`.
            name: The recorded name.
            here: What `_proof_here` found, before `off` closed the switch.

        Returns:
            str | None: `SAVED`, `SWITCHED`, `CERTIFIED` or `MARKED`; `UNPROVEN` when nothing
            confirms it; None when what could confirm it was not read (it is said).
        """
        if here is not None:
            return here
        if journal := record.get(JOURNAL):
            marked = cls._is_marked(name.lower(), journal["marker"])
            if marked is not False:
                return MARKED if marked else None
        _, unread = cls._page_name()
        if unread is not None:
            _say(f"❌ {unread}: {name} may be the public page's name.")
            return None
        return UNPROVEN

    @classmethod
    def _proof_here(cls, record: dict[str, Any], name: str, switch: HooksSwitch) -> str | None:
        """The part of `_proof` that needs no DNS; None when the files here do not decide it."""
        name, (page, unread) = name.lower(), cls._page_name()
        taken = (str(record.get("relay_name")).lower(), page)
        if name in taken or not cls.valid_name(name, record):
            return UNPROVEN
        if saved := cls._saved_names(record.get(JOURNAL) or {}):
            return SAVED if name in saved else UNPROVEN
        # The page's certificate is in the same folder: it must not pass for the hooks name's.
        held = (cls.certificate_files(name, staging=stage) for stage in (False, True))
        if unread is None and any(held):
            return CERTIFIED  # asked first: hooks.json is kept only as the last evidence here
        return SWITCHED if (switch.name or "").lower() == name else None

    @staticmethod
    def _page_name() -> tuple[str, str | None]:
        """The public page's name ("" without one), and why its record cannot be read, or None."""
        try:
            page = RemotePublicRecord.read()
        except RemoteRecordError as error:
            return "", str(error)
        return page.public_name.lower() if page else "", None

    @staticmethod
    def _saved_names(journal: dict[str, Any]) -> set[str]:
        """The names of the DNS records that `on` displaced and the cleanup record keeps."""
        saved = (item.get("name") for item in (journal.get("removed") or {}).values())
        return {item.lower() for item in saved if isinstance(item, str) and item}

    @classmethod
    def _is_marked(cls, name: str, marker: str) -> bool | None:
        """Whether a DNS record of the name has the marker; None when that could not be read."""
        zone = cls._found_zone(name)
        if zone is None:
            # `zone_id` gives None for no zone and for no answer: only the first says anything.
            parent = ".".join(name.split(".")[-2:])
            status, _ = HooksCertificate._cloudflare("GET", f"/zones?name={parent}")
            return False if status == HTTP_OK else None
        lists = cls._dns_records(zone, name)
        if any(item.get("comment") == marker for records in lists for item in records or []):
            return True
        if None in lists:
            _say(f"❌ The DNS records of {name} could not be read: the cleanup record stays.")
            return None
        return False

    @staticmethod
    def _dns_records(zone: str, name: str) -> list[list[dict[str, Any]] | None]:
        """Cloudflare's records of a name for every kind in `RECORD_TYPES`; None for one not read."""
        return [
            RemoteRelayCertificate._records(zone, name, kind, HooksCertificate)
            for kind in RECORD_TYPES
        ]

    @classmethod
    def _say_unproven(cls, name: str, journal: dict[str, Any] | None, closed: bool) -> None:
        """Why `off` does not go by a recorded name that nothing confirms, and the ways out.

        Args:
            name: The recorded name.
            journal: The cleanup record, or None.
            closed: Whether the box, the tunnel and the listener are closed: only then may the
                name be taken out, as the next `off` does not ask the box without one.
        """
        keys = f"`{RECORD_KEY}`" + (f" and `{JOURNAL}{NAMELESS}`" if journal else "")
        parts = f"`{RECORD_KEY}`" + (f" and `{JOURNAL}`" if journal else "")
        _say(
            f"❌ Nothing confirms {cls._shown(name)} as the name that `hooks on` opened: no saved DNS "
            "record, no certificate, no hooks.json and no marked DNS record. Nothing of it was "
            "deleted, and remote.json keeps what it says."
        )
        if journal and (saved := cls._saved_names(journal)):
            names = " and ".join(cls._shown(item) for item in sorted(saved))
            _say(f"   The saved DNS records are those of {names}.")
        _say(
            f"   Take the original name from a trusted copy of remote.json, set {keys} to it, and run "
            "`ragon-admin remote hooks off` again."
        )
        look = "   Without such a copy, look at the old DNS records in Cloudflare by hand"
        _say(
            f"{look}: those that `hooks on` made have the comment {journal['marker']!a}."
            if journal
            else f"{look}: nothing here tells which are ragon's."
        )
        _say(
            f"   When none of ragon's is left there, take {parts} out of remote.json (keep a copy) and "
            "run `ragon-admin remote hooks off` again: that clears the state."
            if closed
            else "   Leave remote.json as it is until the box, the tunnel and the listener are closed."
        )

    @classmethod
    def _settle(cls, record: dict[str, Any], name: str | None) -> int:
        """The end of `off`, with everything confirmed: neither file says anything of a name now."""
        if name:
            kept = {k: v for k, v in record.items() if k not in (RECORD_KEY, JOURNAL)}
            RemoteSettings.write(kept)
        if not cls._switch().closed:
            try:
                cls._write_switch_off()
            except OSError:
                _say("❌ hooks.json was not written. Run `ragon-admin remote hooks off` again.")
                return 1
        if name:
            _say(
                f"✅ {cls._shown(name)} is closed: the box, the tunnel, the records and the certificate are gone."
            )
        else:
            _say("✅ The hooks name is closed on this machine, the box and the tunnel.")
        return 0

    @classmethod
    def _off_without_record(
        cls, record: dict[str, Any] | None, fault: str | None, switch: HooksSwitch
    ) -> int:
        """`off` when `remote.json` cannot say which box or name it was: the listener alone."""
        if fault is None and switch.closed:
            _say("The hooks name is not on.")
            return 0
        closed = switch.closed or cls._write_switch_unconfirmed(switch.name)
        _say(f"❌ Not confirmed closed: {fault or 'remote.json is missing'}.")
        _say(f"   The listener on this machine {'is off' if closed else 'could not be closed'}.")
        _say(
            cls._nameless_advice(record, switch)
            or "   Restore remote.json, then run `ragon-admin remote hooks off` again. If it is gone for "
            "good, check the box's rule and the name's DNS records by hand, then delete hooks.json."
        )
        return 1

    @classmethod
    def _nameless_advice(cls, record: dict[str, Any] | None, switch: HooksSwitch) -> str | None:
        """How to mend a cleanup record without a name; None when that is not what is wrong.

        Both ways leave a name in `hooks_name`, so the next `off` asks the box. A record that lacks
        more is taken out, never completed: with a made-up marker `off` would find none of its DNS
        records and call them gone.
        """
        if record is None:
            return None
        journal, recorded = record.get(JOURNAL), record.get(RECORD_KEY, "")
        if not isinstance(journal, dict) or not isinstance(recorded, str):
            return None
        if cls._cleanup_fault(journal) != NAMELESS:
            return None
        known = "the host in the skill URL"
        for source, name in ((RECORD_KEY, recorded), (SETTINGS_FILE, switch.name)):
            if name and cls.valid_name(name, record):
                known = f"{source} says {name!a}"
                break
        if cls._cleanup_fault({**journal, "name": "x"}) is None:
            return (
                f"   In remote.json, set `{RECORD_KEY}` and `{JOURNAL}{NAMELESS}` to the hooks name "
                f"({known}), then run `ragon-admin remote hooks off` again. {REFUSED}"
            )
        return (
            f"   In remote.json, first set `{RECORD_KEY}` to the hooks name ({known}); only then take "
            f"`{JOURNAL}` out, as it lacks more than the name (keep a copy). Then run `ragon-admin "
            "remote hooks off` again: it closes the box and, for a confirmed name, lists the DNS "
            f"records to delete by hand. {REFUSED}"
        )

    @staticmethod
    def _found_zone(name: str) -> str | None:
        """The DNS zone of a name that `off` closes; says so when it is not found."""
        zone = HooksCertificate.zone_id(name)
        if zone is None:
            _say(
                f"❌ The DNS zone of {name} could not be found with the Cloudflare token on this "
                "machine, so its DNS and CAA records are not closed."
            )
        return zone

    @classmethod
    def _records_are_gone(cls, record: dict[str, Any], name: str) -> bool:
        """Whether no DNS record is left of a name without a cleanup record; lists what is there.

        None is deleted: without a cleanup record nothing proves which are ragon's. The name itself is
        confirmed: `_proof` judged the recorded one, and the other is what `hooks.json` says. One of
        `hooks.json` that `on` would not take (no DNS name, the box's, the relay's, the public
        page's) has none of ours.

        Args:
            record: `remote.json`.
            name: The hooks name, or the one that only `hooks.json` has.

        Returns:
            bool: True when Cloudflare answered for every kind and holds none.
        """
        name = name.lower()
        page, unread = cls._page_name()
        if unread is not None:
            _say(f"❌ {unread}: {cls._shown(name)} may be the public page's name.")
            return False
        taken = (str(record.get("relay_name")).lower(), page)
        if name in taken or not cls.valid_name(name, record):
            return True
        zone = cls._found_zone(name)
        if zone is None:
            return False
        lists = cls._dns_records(zone, name)
        held = [item for records in lists for item in records or []]
        if held:
            _say(
                f"❌ {name} has no cleanup record: delete these DNS records in Cloudflare by hand:"
            )
        for item in held:
            _say(f"   {item['type']} {item.get('content') or json.dumps(item.get('data'))}")
        return not held and None not in lists

    @classmethod
    def close_before_switch(cls, record: dict[str, Any], dns_name: str) -> bool:
        """`remote setup`'s step before another box: a hooks name belongs to the box it was opened on.

        Called with `lock` held.

        Args:
            record: `remote.json`, still the old box's.
            dns_name: The box the setup goes to.

        Returns:
            bool: True when no name was recorded or the old box's is closed.
        """
        names = cls.names_to_close(record)
        if not names:
            return True
        name = " and ".join(names)
        old = record["dns_name"]
        _say(f"🔒 The hooks name {name} belongs to {old}: closing it before {dns_name} is set up…")
        if cls._off() == 0:
            _say(f"   `ragon-admin remote hooks on` opens one on {dns_name} after the setup.")
            return True
        _say(
            f"❌ {name} may still be open on {old}, so {dns_name} was not set up. When {old} answers, "
            "run `ragon-admin remote hooks off`, then the setup again. If that box is gone for good, "
            "`ragon-admin remote remove --purge` starts over (every client enrols again)."
        )
        return False

    @classmethod
    def _to_close(cls, record: dict[str, Any] | None) -> bool:
        """Whether anything but two files that agree on closed is there."""
        return bool(
            cls._record_fault(record)
            or (record and (record.get(RECORD_KEY) or record.get(JOURNAL)))
            or not cls._switch().closed
        )

    @classmethod
    def off_if_on(cls) -> int:
        """`remote remove`'s first step: closes the hooks name unless both files say closed.

        Called with `lock` held.

        Returns:
            int: 0 when it was not on or is closed now; 1 while anything is left.
        """
        record, fault = cls._read()
        return cls._off() if fault or cls._to_close(record) else 0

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
    def status(cls) -> int:
        """`ragon-admin remote hooks status`.

        Returns:
            int: 0 when it is off, or on and the public handshake presents the node's current leaf;
            1 otherwise.
        """
        (record, fault), switch = cls._read(), cls._switch()
        name = record.get(RECORD_KEY) if record and not fault else None
        fault = fault or cls._switch_fault()
        if fault is None and not switch.closed and (not name or switch.other(name)):
            held = f"is for {switch.name!a}" if switch.name else "does not say closed"
            fault = f"hooks.json {held}, remote.json has {name or 'no hooks name'}"
        if record and not fault and cls._open_without_name(record):
            fault = f"{JOURNAL} in remote.json says {cls._recorded_name(record)} is open"
        if fault:
            _say(f"hooks: not confirmed, {fault}: run `ragon-admin remote hooks off`.")
            return 1
        if record is None or not name:
            _say("hooks: off")
            return 0
        if cls.stays_closed(record):
            _say(f"hooks: closed, {name} (a step failed): {cls.reopen_hint(record)}.")
            return 1
        _say(f"hooks: on, {name}")
        secret = RemoteSettings.path(SECRET_FILE)
        damaged = cls._secret_fault()
        if damaged:
            _say(f"  path secret: {damaged}: run `ragon-admin remote hooks off`, then on.")
            return 1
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
    def renew(cls, record: dict[str, Any]) -> bool | None:
        """The daily step: renews the hooks certificate when due and copies a new one for the listener.

        Args:
            record: `remote.json`, with `hooks_name` set.

        Returns:
            bool | None: True when the node's files hold lego's current certificate. The listener reads
            them again by itself; nothing restarts and nothing goes to the box. None when the record
            says the name is closed: there is nothing to renew, and that is no failure.
        """
        with cls.lock():
            found, fault = cls._read()
            fault = fault or cls._files_fault()
            if fault:
                _say(f"❌ {fault}.")
                return False
            current_record = found or {}
            if current_record.get(RECORD_KEY) and not current_record.get(JOURNAL):
                _say(f"❌ {current_record[RECORD_KEY]}: {cls.reopen_hint(current_record)}.")
            if current_record.get(RECORD_KEY) != record.get(RECORD_KEY):
                return False
            journal = current_record.get(JOURNAL)
            if journal and not journal.get("active"):
                _say(
                    f"{current_record.get(RECORD_KEY)} is closed; no certificate to renew "
                    "(ragon-admin remote hooks on opens it)."
                )
                return None
            if not journal:
                return False
            return cls._renew(current_record)

    @classmethod
    def _renew(cls, record: dict[str, Any]) -> bool:
        name = record.get(RECORD_KEY)
        if not isinstance(name, str) or not HooksCertificate.obtain(
            name, account_id=HOOKS_ACCOUNT_ID
        ):
            return False
        return cls._node_files_current(name) or cls.write_node_files(name)

    @classmethod
    def _node_files_current(cls, name: str) -> bool:
        """Whether the listener's certificate and key are both the ones lego holds.

        The node's key must also be private: one that others can read counts as different, so it
        is written anew with mode 0600.
        """
        certificate, key = RemotePublicCertificate.files(name)
        try:
            return all(
                cls._read_file(source, limit)
                == cls._read_file(RemoteSettings.path(copy), limit, private=private)
                for source, copy, limit, private in (
                    (certificate, CERT_FILE, 256 * 1024, False),
                    (key, KEY_FILE, 64 * 1024, True),
                )
            )
        except (OSError, UnicodeError):
            return False
