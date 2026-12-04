"""`monitor-status` in the forced command (specs/DREAMFERENCE_FLEET_MONITORING.md §7.2, §9, §11.2, §13).

`ragon-admin node serve-job` carries out `monitor-status [<per-node-additions>]` directly in this
process without starting a second Python interpreter or any external command (row FM-06a showed a
second `ragon-admin` call costs >1 s and ~65 MiB beside a serving model, while an in-process read
stays well under §11.2's 1 s and 100 MiB bounds):
1. Checks the optional per-node additions argument strictly against §9's rules (`backup` and
   `mount` lists in URL-safe base64 JSON; absolute paths with no `..` and no control characters,
   fixed duration and size forms, unknown keys refused, single-node consistency and verified local
   canonical UUID match).
2. Writes the call timestamp on this node's own clock to
   `~/.local/share/dreamference/monitor/node/watched-by` — the operation's single write (§13),
   anchored on open `O_DIRECTORY | O_NOFOLLOW` directory descriptors.
3. Reads and prints `~/.local/share/dreamference/monitor/node/status.json` from the verified state
   directory descriptor (refusing symlinks, non-regular files, oversized files and malformed JSON).

Handing the checked per-node list into `ragon-node-monitor`'s fleet round belongs to rows FM-07b
and FM-12.
"""

import base64
import contextlib
import json
import os
import re
import stat
import sys
import time
import uuid
from pathlib import Path
from typing import Final

from dreamference.node.node_identity import NodeIdentity

MONITOR_SUBPATH: Final[tuple[str, ...]] = (
    ".local",
    "share",
    "dreamference",
    "monitor",
    "node",
)
NODE_ID_DIR_SUBPATH: Final[tuple[str, ...]] = (".config", "dreamference")
NODE_ID_FILE: Final[str] = "node-id"
STATUS_FILE: Final[str] = "status.json"
WATCHED_BY_FILE: Final[str] = "watched-by"
WATCHED_BY_MODE: Final[int] = 0o600
STATE_DIR_MODE: Final[int] = 0o700

OK_EXIT: Final[int] = 0
ERROR_EXIT: Final[int] = 1
REFUSED_EXIT: Final[int] = 2

MAX_STATUS_BYTES: Final[int] = 1 << 20
MAX_STATUS_CONTAINERS: Final[int] = 4096
MAX_ARGUMENT_BYTES: Final[int] = 64 * 1024
MAX_NODE_ID_BYTES: Final[int] = 256
MAX_CONTAINERS: Final[int] = 512
MAX_ENTRIES: Final[int] = 256
MAX_PATH_LENGTH: Final[int] = 4096
MAX_NODE_LENGTH: Final[int] = 128
BASE64_QUANTUM: Final[int] = 4
INVALID_BASE64_REMAINDER: Final[int] = 1
TEMP_FILE_ATTEMPTS: Final[int] = 16
TEMP_NONCE_BYTES: Final[int] = 8
POSIX_NOT_NT: Final[str] = "nt"

SLASH: Final[str] = "/"
PARENT_SEGMENT: Final[str] = ".."
EQUALS: Final[str] = "="
QUOTE_CHAR: Final[str] = '"'
BACKUP_KEY: Final[str] = "backup"
MOUNT_KEY: Final[str] = "mount"
NODE_KEY: Final[str] = "node"
PATH_KEY: Final[str] = "path"
EVERY_KEY: Final[str] = "every"
MIN_FREE_KEY: Final[str] = "min_free"

ENCODED_PATTERN: Final[re.Pattern[str]] = re.compile(r"[A-Za-z0-9_-]+={0,2}")
DURATION_PATTERN: Final[re.Pattern[str]] = re.compile(r"[1-9][0-9]{0,11}[smhd]")
SIZE_PATTERN: Final[re.Pattern[str]] = re.compile(r"[1-9][0-9]{0,6}[KMGT]")
CONTROL_PATTERN: Final[re.Pattern[str]] = re.compile(r"[\x00-\x1f\x7f-\x9f]")
CANONICAL_UUID_PATTERN: Final[re.Pattern[str]] = re.compile(
    r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}"
)
STRUCTURAL_JSON_TOKEN_PATTERN: Final[re.Pattern[str]] = re.compile(
    r'"(?:\\.|[^"\\])*(?:"|\\?\Z)|[\{\[]',
    re.DOTALL,
)

ALLOWED_TOP_KEYS: Final[frozenset[str]] = frozenset({BACKUP_KEY, MOUNT_KEY})
BACKUP_ITEM_KEYS: Final[frozenset[str]] = frozenset({NODE_KEY, PATH_KEY, MOUNT_KEY, EVERY_KEY})
MOUNT_ITEM_KEYS: Final[frozenset[str]] = frozenset({NODE_KEY, PATH_KEY, MIN_FREE_KEY})

SUPPORTS_DIR_FD: Final[bool] = (
    os.name != POSIX_NOT_NT
    and hasattr(os, "O_DIRECTORY")
    and hasattr(os, "O_NOFOLLOW")
    and {os.open, os.mkdir, os.replace, os.unlink, os.stat} <= os.supports_dir_fd
)

PerNodeEntry = dict[str, str | bool]
PerNodeAdditions = dict[str, list[PerNodeEntry]]


def _unique_object(pairs: list[tuple[str, object]]) -> dict[str, object]:
    """Build a JSON object while refusing duplicate keys."""
    result: dict[str, object] = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate key `{key}`")
        result[key] = value
    return result


def _no_constants(token: str) -> object:
    """Refuse non-standard JSON numeric constants (`NaN`, `Infinity`, `-Infinity`)."""
    raise ValueError(f"unsupported JSON constant `{token}`")


def _canonical_uuid(value: str) -> str | None:
    """Return `value` when it is a canonical lowercase hyphenated UUID, else None."""
    if not CANONICAL_UUID_PATTERN.fullmatch(value):
        return None
    try:
        canonical = str(uuid.UUID(value))
    except ValueError:
        return None
    return canonical if canonical == value else None


class NodeMonitorStatus:
    """Carries out the forced command's `monitor-status` operation."""

    @classmethod
    def state_dir(cls, home: Path | None = None) -> Path:
        """Return `~/.local/share/dreamference/monitor/node` under `home`.

        Args:
            home: The home folder to resolve under; defaults to `Path.home()`.

        Returns:
            Path: The node monitor's state folder.
        """
        base = home if home is not None else Path.home()
        return base.joinpath(*MONITOR_SUBPATH)

    @classmethod
    def status_path(cls, home: Path | None = None) -> Path:
        """Return `~/.local/share/dreamference/monitor/node/status.json` under `home`.

        Args:
            home: The home folder to resolve under; defaults to `Path.home()`.

        Returns:
            Path: The monitor's `status.json` path.
        """
        return cls.state_dir(home) / STATUS_FILE

    @classmethod
    def watched_by_path(cls, home: Path | None = None) -> Path:
        """Return `~/.local/share/dreamference/monitor/node/watched-by` under `home`.

        Args:
            home: The home folder to resolve under; defaults to `Path.home()`.

        Returns:
            Path: The `watched-by` timestamp path.
        """
        return cls.state_dir(home) / WATCHED_BY_FILE

    @classmethod
    def encode_argument(cls, additions: dict[str, object]) -> str:
        """Encode a per-node additions mapping as canonical URL-safe base64 JSON.

        Args:
            additions: A dictionary with optional `backup` and `mount` lists.

        Returns:
            str: One URL-safe base64 word suitable for `monitor-status <arg>`.
        """
        raw = json.dumps(additions, separators=(",", ":"), sort_keys=True).encode("utf-8")
        return base64.urlsafe_b64encode(raw).decode("ascii")

    @classmethod
    def check_argument(cls, encoded: str, local_node_id: str | None = None) -> PerNodeAdditions:
        """Decode and strictly validate `monitor-status`'s per-node additions argument (§9, §13).

        Args:
            encoded: One URL-safe base64 JSON argument from `SSH_ORIGINAL_COMMAND`.
            local_node_id: This node's verified canonical UUID (`NodeIdentity.read()`), when present.

        Returns:
            PerNodeAdditions: Normalized `{"backup": [...], "mount": [...]}` lists.

        Raises:
            ValueError: If the encoding, JSON shape, keys, values or node binding fail §9's checks.
        """
        raw = cls._decode_base64(encoded)
        parsed = cls._load_json_object(raw, MAX_CONTAINERS)
        unknown_top = sorted(set(parsed) - ALLOWED_TOP_KEYS)
        if unknown_top:
            raise ValueError(f"unknown key `{unknown_top[0]}`")
        backups = cls._require_list(parsed.get(BACKUP_KEY, []), BACKUP_KEY)
        mounts = cls._require_list(parsed.get(MOUNT_KEY, []), MOUNT_KEY)
        if len(backups) + len(mounts) > MAX_ENTRIES:
            raise ValueError("too many per-node entries")
        seen_nodes: set[str] = set()
        checked_backups = [cls._check_backup(item, seen_nodes, local_node_id) for item in backups]
        checked_mounts = [cls._check_mount(item, seen_nodes, local_node_id) for item in mounts]
        return {BACKUP_KEY: checked_backups, MOUNT_KEY: checked_mounts}

    @classmethod
    def write_watched_by(cls, home: Path | None = None, now: float | None = None) -> Path:
        """Atomically write the call timestamp in Unix seconds to `watched-by` (§7.2, §13).

        Args:
            home: The home folder to write under; defaults to `Path.home()`.
            now: Unix timestamp in seconds; defaults to `time.time()`.

        Returns:
            Path: The written `watched-by` file.

        Raises:
            OSError: If a path component is a symlink or the file cannot be written.
        """
        base = home if home is not None else Path.home()
        target = cls.watched_by_path(base)
        timestamp = int(time.time() if now is None else now)
        payload = f"{timestamp}\n".encode("ascii")
        if not SUPPORTS_DIR_FD:
            return cls._write_watched_by_fallback(base, target, payload)
        dir_fd = cls._open_subpath_dir(base, MONITOR_SUBPATH, create=True)
        try:
            cls._replace_watched_by_in_dir(dir_fd, payload)
        finally:
            os.close(dir_fd)
        return target

    @classmethod
    def read_status_json(cls, home: Path | None = None) -> str:
        """Read and validate `status.json` without following symlinks or blocking on FIFOs.

        Args:
            home: The home folder to read under; defaults to `Path.home()`.

        Returns:
            str: The validated JSON text without trailing newlines.

        Raises:
            OSError: If `status.json` is missing, not a regular file, a symlink or too large.
            ValueError: If `status.json` is not a valid UTF-8 JSON object.
        """
        base = home if home is not None else Path.home()
        fd = cls._open_regular_in_subpath(base, MONITOR_SUBPATH, STATUS_FILE)
        raw = cls._read_bounded_regular_file(fd, MAX_STATUS_BYTES, STATUS_FILE)
        cls._load_json_object(raw, MAX_STATUS_CONTAINERS)
        return raw.decode("utf-8").rstrip("\r\n")

    @classmethod
    def serve(
        cls,
        arguments: list[str],
        home: Path | None = None,
        now: float | None = None,
    ) -> int:
        """Carry out `monitor-status [<encoded-additions>]` for `NodeServe`.

        Args:
            arguments: Words after `monitor-status` in `SSH_ORIGINAL_COMMAND` (0 or 1).
            home: Optional home override for testing; defaults to `Path.home()`.
            now: Optional clock override in Unix seconds; defaults to `time.time()`.

        Returns:
            int: 0 when `status.json` was printed, 1 when state could not be read/written,
            2 when the request or its per-node argument was refused.
        """
        if len(arguments) > 1:
            sys.stderr.write(
                "ragon-admin node serve-job: monitor-status takes at most one argument.\n"
            )
            return REFUSED_EXIT
        base = home if home is not None else Path.home()
        if arguments:
            local_id = cls._node_id(home)
            try:
                cls.check_argument(arguments[0], local_node_id=local_id)
            except ValueError as error:
                sys.stderr.write(
                    f"ragon-admin node serve-job: invalid monitor-status argument: {error}\n"
                )
                return REFUSED_EXIT
        try:
            cls.write_watched_by(base, now=now)
        except OSError as error:
            sys.stderr.write(f"ragon-admin node serve-job: could not write watched-by: {error}\n")
            return ERROR_EXIT
        try:
            text = cls.read_status_json(base)
        except (OSError, ValueError) as error:
            sys.stderr.write(f"ragon-admin node serve-job: monitor status unavailable: {error}\n")
            return ERROR_EXIT
        sys.stdout.write(f"{text}\n")
        return OK_EXIT

    @classmethod
    def _node_id(cls, home: Path | None) -> str | None:
        """Read `<home>/.config/dreamference/node-id` as a canonical UUID when valid."""
        if home is None or home == Path.home():
            try:
                local_id = NodeIdentity.read()
            except (OSError, ValueError):
                return None
            return _canonical_uuid(local_id) if local_id is not None else None
        try:
            fd = cls._open_regular_in_subpath(home, NODE_ID_DIR_SUBPATH, NODE_ID_FILE)
            raw = cls._read_bounded_regular_file(fd, MAX_NODE_ID_BYTES, NODE_ID_FILE)
            text = raw.decode("utf-8").strip()
            return str(uuid.UUID(text))
        except (OSError, ValueError):
            return None

    @classmethod
    def _dir_open_flags(cls) -> int:
        """Return POSIX `open` flags for traversing directories without following symlinks."""
        return (
            os.O_RDONLY
            | getattr(os, "O_DIRECTORY", 0)
            | getattr(os, "O_NOFOLLOW", 0)
            | getattr(os, "O_CLOEXEC", 0)
        )

    @classmethod
    def _file_read_flags(cls) -> int:
        """Return `open` flags for reading a leaf file without following symlinks or blocking."""
        return (
            os.O_RDONLY
            | getattr(os, "O_NONBLOCK", 0)
            | getattr(os, "O_NOFOLLOW", 0)
            | getattr(os, "O_CLOEXEC", 0)
            | getattr(os, "O_BINARY", 0)
        )

    @classmethod
    def _step_subpath_dir(cls, parent_fd: int, part: str, *, create: bool) -> int:
        """Open (creating when `create` is True) child directory `part` relative to `parent_fd`."""
        flags = cls._dir_open_flags()
        try:
            child_fd = os.open(part, flags, dir_fd=parent_fd)
        except FileNotFoundError:
            if not create:
                raise
            with contextlib.suppress(FileExistsError):
                os.mkdir(part, mode=STATE_DIR_MODE, dir_fd=parent_fd)
            child_fd = os.open(part, flags, dir_fd=parent_fd)
        try:
            if not stat.S_ISDIR(os.fstat(child_fd).st_mode):
                raise OSError(f"refusing non-directory `{part}` in monitor path")
        except BaseException:
            os.close(child_fd)
            raise
        return child_fd

    @classmethod
    def _open_subpath_dir(
        cls,
        base: Path,
        subpath: tuple[str, ...],
        *,
        create: bool,
    ) -> int:
        """Open `base / subpath` step by step via directory descriptors without following symlinks."""
        current_fd = os.open(base, cls._dir_open_flags())
        try:
            if not stat.S_ISDIR(os.fstat(current_fd).st_mode):
                raise OSError("monitor base path is not a plain directory")
            for part in subpath:
                next_fd = cls._step_subpath_dir(current_fd, part, create=create)
                os.close(current_fd)
                current_fd = next_fd
        except BaseException:
            os.close(current_fd)
            raise
        return current_fd

    @classmethod
    def _open_regular_in_subpath(
        cls,
        base: Path,
        subpath: tuple[str, ...],
        filename: str,
    ) -> int:
        """Open `filename` under `base / subpath` without following symlinks."""
        flags = cls._file_read_flags()
        if SUPPORTS_DIR_FD:
            dir_fd = cls._open_subpath_dir(base, subpath, create=False)
            try:
                return os.open(filename, flags, dir_fd=dir_fd)
            finally:
                os.close(dir_fd)
        cls._reject_symlink_subpath(base, subpath)
        path = base.joinpath(*subpath, filename)
        if path.is_symlink():
            raise OSError(f"{filename} is a symlink")
        return os.open(path, flags)

    @classmethod
    def _read_bounded_regular_file(cls, fd: int, max_bytes: int, label: str) -> bytes:
        """Read at most `max_bytes` from `fd` after verifying it refers to a regular file."""
        try:
            info = os.fstat(fd)
            if not stat.S_ISREG(info.st_mode):
                raise OSError(f"{label} is not a regular file")
            if info.st_size > max_bytes:
                raise OSError(f"{label} exceeds the size cap")
            chunks: list[bytes] = []
            total = 0
            while True:
                chunk = os.read(fd, max_bytes + 1 - total)
                if not chunk:
                    break
                chunks.append(chunk)
                total += len(chunk)
                if total > max_bytes:
                    raise OSError(f"{label} exceeds the size cap")
        finally:
            os.close(fd)
        return b"".join(chunks)

    @classmethod
    def _create_temp_file_in_dir(cls, dir_fd: int) -> tuple[int, str]:
        """Create an exclusive mode-0600 temporary file inside `dir_fd`."""
        flags = (
            os.O_WRONLY
            | os.O_CREAT
            | os.O_EXCL
            | getattr(os, "O_NOFOLLOW", 0)
            | getattr(os, "O_CLOEXEC", 0)
        )
        for _ in range(TEMP_FILE_ATTEMPTS):
            candidate = f".watched-by-{os.urandom(TEMP_NONCE_BYTES).hex()}"
            try:
                fd = os.open(candidate, flags, WATCHED_BY_MODE, dir_fd=dir_fd)
            except FileExistsError:
                continue
            return fd, candidate
        raise OSError("could not allocate temporary watched-by file")

    @classmethod
    def _write_all_and_close(cls, fd: int, payload: bytes) -> None:
        """Set mode `0o600`, write `payload` completely to `fd`, and close `fd`."""
        try:
            if hasattr(os, "fchmod"):
                os.fchmod(fd, WATCHED_BY_MODE)
            view = memoryview(payload)
            written = 0
            while written < len(view):
                written += os.write(fd, view[written:])
        finally:
            os.close(fd)

    @classmethod
    def _replace_watched_by_in_dir(cls, dir_fd: int, payload: bytes) -> None:
        """Write `payload` to a temporary file in `dir_fd` and atomically replace `watched-by`."""
        try:
            existing = os.stat(WATCHED_BY_FILE, dir_fd=dir_fd, follow_symlinks=False)
        except FileNotFoundError:
            existing = None
        if existing is not None and not stat.S_ISREG(existing.st_mode):
            raise OSError("watched-by is not a plain file")
        fd, temp_name = cls._create_temp_file_in_dir(dir_fd)
        try:
            cls._write_all_and_close(fd, payload)
            os.replace(temp_name, WATCHED_BY_FILE, src_dir_fd=dir_fd, dst_dir_fd=dir_fd)
        except BaseException:
            with contextlib.suppress(OSError):
                os.unlink(temp_name, dir_fd=dir_fd)
            raise

    @classmethod
    def _write_watched_by_fallback(cls, base: Path, target: Path, payload: bytes) -> Path:
        """Fallback pathname write on platforms without `dir_fd` support."""
        cls._reject_symlink_subpath(base, MONITOR_SUBPATH)
        folder = target.parent
        folder.mkdir(mode=STATE_DIR_MODE, parents=True, exist_ok=True)
        if folder.is_symlink() or not folder.is_dir():
            raise OSError("monitor state folder is not a plain directory")
        if target.is_symlink() or (target.exists() and not target.is_file()):
            raise OSError("watched-by is not a plain file")
        flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_BINARY", 0)
        for _ in range(TEMP_FILE_ATTEMPTS):
            temp_path = folder / f".watched-by-{os.urandom(TEMP_NONCE_BYTES).hex()}"
            try:
                fd = os.open(temp_path, flags, WATCHED_BY_MODE)
            except FileExistsError:
                continue
            try:
                cls._write_all_and_close(fd, payload)
                temp_path.replace(target)
            except BaseException:
                with contextlib.suppress(OSError):
                    temp_path.unlink()
                raise
            return target
        raise OSError("could not allocate temporary watched-by file")

    @classmethod
    def _reject_symlink_subpath(cls, base: Path, subpath: tuple[str, ...]) -> None:
        """Refuse if `base` or any segment of `subpath` is a symlink."""
        if base.is_symlink():
            raise OSError(f"refusing symlink `{base.name}` in monitor path")
        current = base
        for part in subpath:
            current = current / part
            if current.is_symlink():
                raise OSError(f"refusing symlink `{current.name}` in monitor path")

    @classmethod
    def _decode_base64(cls, encoded: str) -> bytes:
        """Validate and decode canonical padded or unpadded URL-safe base64."""
        if not encoded or len(encoded) > MAX_ARGUMENT_BYTES:
            raise ValueError("argument is empty or exceeds the 64 KiB limit")
        remainder = len(encoded) % BASE64_QUANTUM
        if remainder == INVALID_BASE64_REMAINDER or not ENCODED_PATTERN.fullmatch(encoded):
            raise ValueError("argument must be URL-safe base64")
        if EQUALS in encoded and remainder != 0:
            raise ValueError("unaligned base64 padding")
        padded = encoded + EQUALS * ((-len(encoded)) % BASE64_QUANTUM)
        raw = base64.urlsafe_b64decode(padded.encode("ascii"))
        canonical = base64.urlsafe_b64encode(raw).decode("ascii").rstrip(EQUALS)
        if canonical != encoded.rstrip(EQUALS):
            raise ValueError("non-canonical base64")
        return raw

    @classmethod
    def _count_json_containers(cls, text: str, max_containers: int) -> int:
        """Count structural `{` and `[` tokens outside JSON string literals."""
        count = 0
        for match in STRUCTURAL_JSON_TOKEN_PATTERN.finditer(text):
            if match.group(0)[0] != QUOTE_CHAR:
                count += 1
                if count > max_containers:
                    return count
        return count

    @classmethod
    def _load_json_object(cls, raw: bytes, max_containers: int) -> dict[str, object]:
        """Decode UTF-8 bytes as a bounded JSON object without duplicate keys or NaN/Infinity."""
        try:
            text = raw.decode("utf-8")
        except UnicodeDecodeError as error:
            raise ValueError(f"invalid JSON: {error}") from error
        if cls._count_json_containers(text, max_containers) > max_containers:
            raise ValueError("JSON exceeds container limit")
        try:
            parsed = json.loads(
                text,
                object_pairs_hook=_unique_object,
                parse_constant=_no_constants,
            )
        except (ValueError, RecursionError) as error:
            raise ValueError(f"invalid JSON: {error}") from error
        if not isinstance(parsed, dict):
            raise ValueError("expected a JSON object")
        return parsed

    @classmethod
    def _require_list(cls, value: object, name: str) -> list[object]:
        """Ensure `value` is a JSON array."""
        if not isinstance(value, list):
            raise ValueError(f"`{name}` must be a list")
        return value

    @classmethod
    def _check_path(cls, value: object) -> str:
        """Validate a §9 path: non-empty string, <= 4096 chars, no control chars, absolute, no `..`."""
        if not isinstance(value, str) or not value or len(value) > MAX_PATH_LENGTH:
            raise ValueError("`path`: the path must be a non-empty string within 4096 characters")
        if CONTROL_PATTERN.search(value):
            raise ValueError("`path`: must not hold control characters")
        if not value.startswith(SLASH) or PARENT_SEGMENT in value.split(SLASH):
            raise ValueError("`path`: the path must be absolute and hold no `..`")
        return value

    @classmethod
    def _check_node_field(
        cls,
        value: object,
        seen_nodes: set[str],
        local_node_id: str | None,
    ) -> str:
        """Validate an explicit `node` field as this node's verified canonical UUID."""
        if not isinstance(value, str) or not value or len(value) > MAX_NODE_LENGTH:
            raise ValueError("`node`: must not be empty")
        if CONTROL_PATTERN.search(value) or SLASH in value or value != value.strip():
            raise ValueError("`node`: invalid node identifier")
        parsed_uuid = _canonical_uuid(value)
        if parsed_uuid is None:
            raise ValueError("`node`: must be a canonical UUID")
        verified_local = _canonical_uuid(local_node_id) if local_node_id is not None else None
        if verified_local is None:
            raise ValueError("`node`: local node identity unavailable")
        if parsed_uuid != verified_local:
            raise ValueError("`node`: wrong node")
        seen_nodes.add(parsed_uuid)
        if len(seen_nodes) > 1:
            raise ValueError("per-node list names more than one node")
        return parsed_uuid

    @classmethod
    def _check_backup(
        cls,
        item: object,
        seen_nodes: set[str],
        local_node_id: str | None,
    ) -> PerNodeEntry:
        """Validate one `backup` entry against §9 (`node`, `path`, `mount`, `every`)."""
        if not isinstance(item, dict):
            raise ValueError("backup entry must be an object")
        unknown = sorted(set(item) - BACKUP_ITEM_KEYS)
        if unknown:
            raise ValueError(f"unknown key `{unknown[0]}`")
        if PATH_KEY not in item:
            raise ValueError("missing key `path`")
        checked: PerNodeEntry = {PATH_KEY: cls._check_path(item[PATH_KEY])}
        if NODE_KEY in item:
            checked[NODE_KEY] = cls._check_node_field(item[NODE_KEY], seen_nodes, local_node_id)
        if MOUNT_KEY in item:
            mount = item[MOUNT_KEY]
            if not isinstance(mount, bool):
                raise ValueError("`mount`: must be true or false")
            checked[MOUNT_KEY] = mount
        if EVERY_KEY in item:
            every = item[EVERY_KEY]
            if (
                not isinstance(every, str)
                or CONTROL_PATTERN.search(every)
                or not DURATION_PATTERN.fullmatch(every)
            ):
                raise ValueError("`every`: must be a number and one of s, m, h, d")
            checked[EVERY_KEY] = every
        return checked

    @classmethod
    def _check_mount(
        cls,
        item: object,
        seen_nodes: set[str],
        local_node_id: str | None,
    ) -> PerNodeEntry:
        """Validate one `mount` entry against §9 (`node`, `path`, `min_free`)."""
        if not isinstance(item, dict):
            raise ValueError("mount entry must be an object")
        unknown = sorted(set(item) - MOUNT_ITEM_KEYS)
        if unknown:
            raise ValueError(f"unknown key `{unknown[0]}`")
        if PATH_KEY not in item:
            raise ValueError("missing key `path`")
        checked: PerNodeEntry = {PATH_KEY: cls._check_path(item[PATH_KEY])}
        if NODE_KEY in item:
            checked[NODE_KEY] = cls._check_node_field(item[NODE_KEY], seen_nodes, local_node_id)
        if MIN_FREE_KEY in item:
            min_free = item[MIN_FREE_KEY]
            if (
                not isinstance(min_free, str)
                or CONTROL_PATTERN.search(min_free)
                or not SIZE_PATTERN.fullmatch(min_free)
            ):
                raise ValueError("`min_free`: must be a number and one of K, M, G, T")
            checked[MIN_FREE_KEY] = min_free
        return checked
