"""The node's service key (specs/DREAMFERENCE_AUTH.md §13).

Every unattended caller of `ragon` (Night Shift, the SWE-bench harness, the egress audit, the
Codex test runner, the first-run check) has no `auth.json`, so it passes the node's service
key as `RAGON_API_KEY`. The key sits in `~/.config/dreamference/service-key`, mode `0600`.
"""

import contextlib
import ctypes
import os
import re
import stat
from collections.abc import MutableMapping
from pathlib import Path
from typing import TYPE_CHECKING, Final
from urllib.parse import urlsplit

if TYPE_CHECKING:
    from dreamference.accounts.accounts_store import AccountsStore

URL_BACKSLASH: Final[str] = "\\"
KEY_VARIABLE: Final[str] = "RAGON_API_KEY"
KEY_PREFIX: Final[str] = "sk-ragon-"
KEY_NAME: Final[str] = "node"
WINDOWS_OS_NAME: Final[str] = "nt"
TOKEN_QUERY: Final[int] = 0x0008
TOKEN_USER_CLASS: Final[int] = 1
SE_FILE_OBJECT: Final[int] = 1
SDDL_REVISION_1: Final[int] = 1
DACL_SECURITY_INFORMATION: Final[int] = 0x04
OWNER_AND_DACL_INFO: Final[int] = 0x05
PROTECTED_DACL_INFO: Final[int] = 0x80000004
ACE_FIELD_COUNT: Final[int] = 6
ACE_TRUSTEE_INDEX: Final[int] = 5
ACE_RIGHTS_INDEX: Final[int] = 2
CAPABILITY_SID_PREFIX: Final[str] = "S-1-15-3-"
TRAVERSE_SYNC_MASK: Final[str] = "0X100020"
SYSTEM_SID: Final[str] = "S-1-5-18"
ADMINS_SID: Final[str] = "S-1-5-32-544"
OWNER_RIGHTS_SID: Final[str] = "S-1-3-4"
LOCAL_ADMIN_RID: Final[str] = "-500"
NULL_DACL_TOKEN: Final[str] = "NO_ACCESS_CONTROL"
ALLOW_ACE_TYPES: Final[frozenset[str]] = frozenset({"A", "XA"})
ACE_PATTERN: Final[re.Pattern[str]] = re.compile(r"\(([^()]*)\)")


def _win_dlls() -> tuple[ctypes.CDLL, ctypes.CDLL]:
    from ctypes import wintypes

    win_dll = ctypes.WinDLL  # type: ignore[attr-defined]
    k32: ctypes.CDLL = win_dll("kernel32", use_last_error=True)
    adv: ctypes.CDLL = win_dll("advapi32", use_last_error=True)
    k32.GetCurrentProcess.argtypes = []
    k32.GetCurrentProcess.restype = wintypes.HANDLE
    k32.CloseHandle.argtypes = [wintypes.HANDLE]
    k32.CloseHandle.restype = wintypes.BOOL
    k32.LocalFree.argtypes = [wintypes.HLOCAL]
    k32.LocalFree.restype = wintypes.HLOCAL
    adv.OpenProcessToken.argtypes = [
        wintypes.HANDLE,
        wintypes.DWORD,
        ctypes.POINTER(wintypes.HANDLE),
    ]
    adv.OpenProcessToken.restype = wintypes.BOOL
    adv.GetTokenInformation.argtypes = [
        wintypes.HANDLE,
        ctypes.c_int,
        ctypes.c_void_p,
        wintypes.DWORD,
        ctypes.POINTER(wintypes.DWORD),
    ]
    adv.GetTokenInformation.restype = wintypes.BOOL
    adv.ConvertSidToStringSidW.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_void_p)]
    adv.ConvertSidToStringSidW.restype = wintypes.BOOL
    adv.GetNamedSecurityInfoW.argtypes = [
        wintypes.LPCWSTR,
        ctypes.c_int,
        wintypes.DWORD,
        ctypes.POINTER(ctypes.c_void_p),
        ctypes.c_void_p,
        ctypes.POINTER(ctypes.c_void_p),
        ctypes.c_void_p,
        ctypes.POINTER(ctypes.c_void_p),
    ]
    adv.GetNamedSecurityInfoW.restype = wintypes.DWORD
    adv.ConvertSecurityDescriptorToStringSecurityDescriptorW.argtypes = [
        ctypes.c_void_p,
        wintypes.DWORD,
        wintypes.DWORD,
        ctypes.POINTER(ctypes.c_void_p),
        ctypes.POINTER(wintypes.ULONG),
    ]
    adv.ConvertSecurityDescriptorToStringSecurityDescriptorW.restype = wintypes.BOOL
    adv.ConvertStringSecurityDescriptorToSecurityDescriptorW.argtypes = [
        wintypes.LPCWSTR,
        wintypes.DWORD,
        ctypes.POINTER(ctypes.c_void_p),
        ctypes.POINTER(wintypes.ULONG),
    ]
    adv.ConvertStringSecurityDescriptorToSecurityDescriptorW.restype = wintypes.BOOL
    adv.GetSecurityDescriptorDacl.argtypes = [
        ctypes.c_void_p,
        ctypes.POINTER(wintypes.BOOL),
        ctypes.POINTER(ctypes.c_void_p),
        ctypes.POINTER(wintypes.BOOL),
    ]
    adv.GetSecurityDescriptorDacl.restype = wintypes.BOOL
    adv.SetNamedSecurityInfoW.argtypes = [
        wintypes.LPWSTR,
        ctypes.c_int,
        wintypes.DWORD,
        ctypes.c_void_p,
        ctypes.c_void_p,
        ctypes.c_void_p,
        ctypes.c_void_p,
    ]
    adv.SetNamedSecurityInfoW.restype = wintypes.DWORD
    return k32, adv


def _sid_string(k32: ctypes.CDLL, adv: ctypes.CDLL, psid: int | None) -> str:
    ptr = ctypes.c_void_p()
    if not psid or not adv.ConvertSidToStringSidW(psid, ctypes.byref(ptr)) or not ptr.value:
        raise OSError("ConvertSidToStringSidW failed")
    try:
        return ctypes.wstring_at(ptr.value)
    finally:
        k32.LocalFree(ptr.value)


def _current_user_sid(k32: ctypes.CDLL, adv: ctypes.CDLL) -> str:
    from ctypes import wintypes

    token = wintypes.HANDLE()
    if not adv.OpenProcessToken(k32.GetCurrentProcess(), TOKEN_QUERY, ctypes.byref(token)):
        raise OSError("OpenProcessToken failed")
    try:
        size = wintypes.DWORD(0)
        adv.GetTokenInformation(token, TOKEN_USER_CLASS, None, 0, ctypes.byref(size))
        buf = ctypes.create_string_buffer(size.value)
        if not adv.GetTokenInformation(
            token, TOKEN_USER_CLASS, buf, size.value, ctypes.byref(size)
        ):
            raise OSError("GetTokenInformation failed")
        psid = ctypes.c_void_p.from_buffer(buf).value
        return _sid_string(k32, adv, psid)
    finally:
        k32.CloseHandle(token)


def _sddl_allows_only_owner(sddl: str, user_sid: str) -> bool:
    if NULL_DACL_TOKEN in sddl:
        return False
    allowed = {"SY", "BA", "OW", SYSTEM_SID, ADMINS_SID, OWNER_RIGHTS_SID, user_sid}
    if user_sid.endswith(LOCAL_ADMIN_RID):  # Windows writes the built-in Administrator by its alias
        allowed.add("LA")
    for ace in ACE_PATTERN.findall(sddl):
        parts = ace.split(";")
        if len(parts) != ACE_FIELD_COUNT or parts[0] not in ALLOW_ACE_TYPES:
            continue
        who = parts[ACE_TRUSTEE_INDEX].upper()
        rights = parts[ACE_RIGHTS_INDEX].upper()
        if who.startswith(CAPABILITY_SID_PREFIX) and rights == TRAVERSE_SYNC_MASK:
            continue
        if who not in allowed:
            return False
    return True


def _dacl_sddl(k32: ctypes.CDLL, adv: ctypes.CDLL, sd: ctypes.c_void_p) -> str:
    sddl = ctypes.c_void_p()
    if not adv.ConvertSecurityDescriptorToStringSecurityDescriptorW(
        sd.value, SDDL_REVISION_1, DACL_SECURITY_INFORMATION, ctypes.byref(sddl), None
    ):
        raise OSError("ConvertSecurityDescriptorToStringSecurityDescriptorW failed")
    try:
        return ctypes.wstring_at(sddl.value) if sddl.value else ""
    finally:
        k32.LocalFree(sddl.value)


def windows_dacl(path: Path) -> str:
    """The access list of a file or directory on Windows, as SDDL with every entry apart.

    Raises:
        OSError: It could not be read.
    """
    k32, adv = _win_dlls()
    dacl, sd = ctypes.c_void_p(), ctypes.c_void_p()
    rc = adv.GetNamedSecurityInfoW(
        str(path),
        SE_FILE_OBJECT,
        DACL_SECURITY_INFORMATION,
        None,
        None,
        ctypes.byref(dacl),
        None,
        ctypes.byref(sd),
    )
    if rc != 0:
        raise OSError(None, f"GetNamedSecurityInfoW failed: {rc}", None, rc)
    try:
        return _dacl_sddl(k32, adv, sd)
    finally:
        k32.LocalFree(sd.value)


def _windows_is_private(path: Path) -> bool:
    try:
        k32, adv = _win_dlls()
        user_sid = _current_user_sid(k32, adv).upper()
    except OSError:
        return False
    owner = ctypes.c_void_p()
    dacl = ctypes.c_void_p()
    sd = ctypes.c_void_p()
    rc = adv.GetNamedSecurityInfoW(
        str(path),
        SE_FILE_OBJECT,
        OWNER_AND_DACL_INFO,
        ctypes.byref(owner),
        None,
        ctypes.byref(dacl),
        None,
        ctypes.byref(sd),
    )
    if rc != 0:
        return False
    try:
        owner_sid = _sid_string(k32, adv, owner.value).upper()
        if owner_sid not in {user_sid, ADMINS_SID, SYSTEM_SID}:
            return False
        sddl = _dacl_sddl(k32, adv, sd)
    except OSError:
        return False
    finally:
        k32.LocalFree(sd.value)
    return bool(sddl) and _sddl_allows_only_owner(sddl, user_sid)


def is_private_path(path: Path) -> bool:
    """Whether `path` is owned by the current user and closed to group and other principals.

    Args:
        path: The file or directory to inspect.

    Returns:
        bool: True when only the owner (plus SYSTEM/Administrators on Windows) can access `path`.
    """
    try:
        info = path.stat()
    except OSError:
        return False
    if os.name == WINDOWS_OS_NAME:
        return _windows_is_private(path)
    return not (info.st_mode & (stat.S_IRWXG | stat.S_IRWXO)) and info.st_uid == os.getuid()


def set_windows_acl(path: Path, *, private: bool = True) -> None:
    r"""Sets an explicit protected NTFS DACL on Windows; no-op on POSIX.

    Args:
        path: The file or directory whose DACL to update.
        private: True to restrict to SYSTEM, Administrators, and current user; False to also
            grant read access to `BUILTIN\Users`.
    """
    if os.name != WINDOWS_OS_NAME:
        return
    user_sid = _current_user_sid(*_win_dlls())
    inh = "OICI" if path.is_dir() else ""
    extra = "" if private else f"(A;{inh};FR;;;BU)"
    owner = f"(A;{inh};FA;;;{user_sid})"
    set_windows_dacl(path, f"D:P(A;{inh};FA;;;SY)(A;{inh};FA;;;BA){owner}{extra}")


def set_windows_dacl(path: Path, sddl: str) -> None:
    """Replaces the access list of a file or directory on Windows.

    Args:
        path: The file or directory. What it holds takes over the entries that say so.
        sddl: The whole list. Marked protected (`D:P`), nothing is inherited from above.

    Raises:
        OSError: The list is not valid, or could not be set.
    """
    from ctypes import wintypes

    k32, adv = _win_dlls()
    protected = sddl.startswith("D:P")
    sd = ctypes.c_void_p()
    if not adv.ConvertStringSecurityDescriptorToSecurityDescriptorW(
        sddl, SDDL_REVISION_1, ctypes.byref(sd), None
    ):
        raise OSError("ConvertStringSecurityDescriptorToSecurityDescriptorW failed")
    try:
        present = wintypes.BOOL()
        defaulted = wintypes.BOOL()
        dacl = ctypes.c_void_p()
        if not adv.GetSecurityDescriptorDacl(
            sd.value, ctypes.byref(present), ctypes.byref(dacl), ctypes.byref(defaulted)
        ):
            raise OSError("GetSecurityDescriptorDacl failed")
        rc = adv.SetNamedSecurityInfoW(
            str(path),
            SE_FILE_OBJECT,
            PROTECTED_DACL_INFO if protected else DACL_SECURITY_INFORMATION,
            None,
            None,
            dacl.value,
            None,
        )
        if rc != 0:
            # The code is Windows' own, so that a missing right is a PermissionError.
            raise OSError(None, f"SetNamedSecurityInfoW failed: {rc}", None, rc)
    finally:
        k32.LocalFree(sd.value)


class ServiceKey:
    """Reads the node's service key and puts it in an environment."""

    @classmethod
    def path(cls) -> Path:
        """Where this node's service key is kept.

        Returns:
            Path: `~/.config/dreamference/service-key`, resolved at call time.
        """
        return Path("~/.config/dreamference/service-key").expanduser()

    @classmethod
    def read(cls) -> str | None:
        """The service key, if the file is private to its owner and holds a key.

        Returns:
            str | None: The key, or None when the file is missing, readable by group or other,
            not ours, or does not hold an `sk-ragon-` key.
        """
        path = cls.path()
        try:
            text = path.read_text(encoding="utf-8").strip()
        except (OSError, ValueError):  # unreadable, or not UTF-8 text (a UTF-16 file from Windows)
            return None
        if not is_private_path(path):
            return None
        return text if text.startswith(KEY_PREFIX) else None

    @staticmethod
    def local_endpoint(url: str) -> bool:
        """Whether the configured HTTP endpoint explicitly names this machine's loopback."""
        endpoint = urlsplit(url)
        return (
            endpoint.scheme in ("http", "https")
            and endpoint.hostname in ("localhost", "127.0.0.1", "::1")
            and endpoint.username is None
            and not endpoint.query
            and not endpoint.fragment
            and URL_BACKSLASH not in url
        )

    @classmethod
    def environment(cls) -> dict[str, str]:
        """The variables a caller that builds its own environment merges in.

        Returns:
            dict[str, str]: `{RAGON_API_KEY: key}`, or empty when there is no usable key.
        """
        env: dict[str, str] = {}
        cls.apply(env)
        return env

    @classmethod
    def apply(cls, env: MutableMapping[str, str]) -> bool:
        """Set `RAGON_API_KEY` in `env` from the key file, unless the caller already set one.

        Args:
            env: The environment of the `ragon` about to start.

        Returns:
            bool: True when `env` now carries a key.
        """
        if env.get(KEY_VARIABLE):
            return True
        key = cls.read()
        if key is None:
            return False
        env[KEY_VARIABLE] = key
        return True

    @classmethod
    def provision(cls, store: "AccountsStore", node_id: str) -> bool:
        """Makes sure a primary has its service account and a usable key file (AUTH §13).

        Idempotent: nothing changes while the file holds a key. Without one (a node set up
        before 0.9.9.1, or a lost file) the account is created if missing and a fresh key,
        named `node`, replaces any older live one. Only a primary calls this; a secondary gets
        its key from the primary at pin time.

        Args:
            store: The primary's account store.
            node_id: This node's id.

        Returns:
            bool: True when a key file was written, False when one was already usable.
        """
        if not node_id or cls.read() is not None:
            return False
        # Here, not at the top: `dreamference.accounts` needs argon2, which the build environments
        # of the clients, the egress audit and the Codex test runner (all import this module) lack.
        from dreamference.accounts.accounts_error import AccountsError

        name = store.ensure_service_account(node_id)["username"]
        with contextlib.suppress(AccountsError):
            store.revoke_key(name, KEY_NAME)
        key = store.mint_key(name, KEY_NAME)
        cls.write(key)
        return True

    @classmethod
    def write(cls, key: str) -> None:
        """Puts `key` in the key file, private to its owner."""
        path = cls.path()
        path.parent.mkdir(parents=True, exist_ok=True)
        temporary = path.with_name(path.name + ".tmp")
        # A leftover file keeps its own mode under O_CREAT, so the key would land in it readable.
        temporary.unlink(missing_ok=True)
        descriptor = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        try:
            with os.fdopen(descriptor, "w") as handle:
                handle.write(key + "\n")
            set_windows_acl(temporary, private=True)
            temporary.replace(path)
        except OSError:
            temporary.unlink(missing_ok=True)
            raise
