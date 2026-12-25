r"""Native Windows and portable sidecar helpers for the Telegram messenger bridge.

Resolves Windows (`%ProgramData%\Ragon\bridge-telegram`, secret store, supervisor
`sidecars-state.json`) versus Unix (`~/.ragon/chat`, `systemctl --user`) paths and process state
for the `bridge-telegram` sidecar without importing Linux-only `fcntl` modules or exposing stored
bot tokens.
"""

from __future__ import annotations

import contextlib
import json
import os
import shutil
import stat
import subprocess
import sys
from collections.abc import Callable, Iterable, Mapping, Sequence
from pathlib import Path, PurePath, PureWindowsPath
from typing import Any, Final

SIDECAR_ID: Final[str] = "bridge-telegram"
DESCRIPTOR_SCHEMA: Final[int] = 1
DEFAULT_PORT: Final[int] = 3192
MIN_USER_PORT: Final[int] = 1024
MAX_TCP_PORT: Final[int] = 65535
EXPECTED_BIND: Final[str] = "loopback"
EXPECTED_NETWORK: Final[str] = "local"
EXPECTED_HEALTH_KIND: Final[str] = "http"
EXPECTED_HEALTH_PATH: Final[str] = "/healthz"
BOT_TOKEN_SEPARATOR: Final[str] = ":"
WINDOWS_OS_NAME: Final[str] = "nt"
WINDOWS_PLATFORM_PREFIX: Final[str] = "win"
BOT_TOKEN_SECRET_NAME: Final[str] = "telegram-bot-token"
TELEGRAM_CONFIG_FILE: Final[str] = "telegram.json"
LINUX_CHAT_UNIT: Final[str] = "ragon-chat.service"
DEFAULT_WINDOWS_PROGRAM_DATA: Final[str] = r"C:\ProgramData"
FORBIDDEN_CLI_FLAGS: Final[tuple[str, ...]] = ("--token", "--bot-token")
SUPERVISOR_STATE_FILES: Final[tuple[str, ...]] = ("sidecars-state.json", "sidecars.json")
RUNNING_STATES: Final[frozenset[str]] = frozenset({"running", "healthy", "starting"})
REPO_ROOT: Final[Path] = Path(__file__).resolve().parents[2]


class TelegramBridgeSidecar:
    """Path, secret-store, descriptor, and process-state helpers for `bridge-telegram`."""

    @classmethod
    def has_source(cls) -> bool:
        """Return whether the checkout carries `ragon-rs/supervisor/sidecars/`.

        Returns:
            bool: True when running from a source checkout containing the descriptor directory.
        """
        return (REPO_ROOT / "ragon-rs" / "supervisor" / "sidecars").is_dir()

    @classmethod
    def descriptor_path(cls) -> Path:
        """Return the repository path to `bridge-telegram.json`.

        Returns:
            Path: Absolute path to `ragon-rs/supervisor/sidecars/bridge-telegram.json`.
        """
        return REPO_ROOT / "ragon-rs" / "supervisor" / "sidecars" / f"{SIDECAR_ID}.json"

    @classmethod
    def load_descriptor(cls, path: Path | None = None) -> dict[str, Any]:
        """Load and validate the `bridge-telegram` sidecar descriptor (interfaces I1 and I2).

        Args:
            path: Optional explicit descriptor file; defaults to the source checkout's file.

        Returns:
            dict[str, Any]: Parsed descriptor JSON object.

        Raises:
            FileNotFoundError: When no descriptor exists in a wheel-only install without `path`.
            ValueError: When any required I1/I2 invariant is violated.
        """
        target = path if path is not None else cls.descriptor_path()
        if path is None and not cls.has_source():
            msg = "source checkout descriptor directory is not available"
            raise FileNotFoundError(msg)
        raw = json.loads(target.read_text(encoding="utf-8"))
        if not isinstance(raw, dict):
            msg = "descriptor must be a JSON object"
            raise ValueError(msg)
        cls.validate_descriptor(raw)
        return raw

    @classmethod
    def validate_descriptor(cls, descriptor: Mapping[str, Any]) -> None:
        """Validate a `bridge-telegram` Schema 1 descriptor against interfaces I1 and I2.

        Args:
            descriptor: Parsed JSON mapping from `bridge-telegram.json`.

        Raises:
            ValueError: When schema, id, loopback port, health check, or secret rules fail.
        """
        cls._validate_identity(descriptor)
        port_spec = cls._primary_port(descriptor)
        cls._validate_health(descriptor, str(port_spec["name"]))
        cls._validate_args_without_secrets(descriptor)

    @staticmethod
    def _validate_identity(descriptor: Mapping[str, Any]) -> None:
        if descriptor.get("schema") != DESCRIPTOR_SCHEMA:
            msg = f"descriptor schema must be {DESCRIPTOR_SCHEMA}"
            raise ValueError(msg)
        if descriptor.get("id") != SIDECAR_ID:
            msg = f"descriptor id must be {SIDECAR_ID!r}"
            raise ValueError(msg)
        has_program = bool(descriptor.get("program"))
        has_binary = bool(descriptor.get("binary"))
        if has_program == has_binary:
            msg = "descriptor must specify either `program` or `binary`"
            raise ValueError(msg)
        executable = str(descriptor.get("program") or descriptor.get("binary") or "")
        if PureWindowsPath(executable).name != executable:
            msg = (
                "descriptor program must be adjacent to the supervisor executable "
                f"(got nested path {executable!r})"
            )
            raise ValueError(msg)
        if descriptor.get("network") != EXPECTED_NETWORK:
            msg = f"bridge-telegram network must be {EXPECTED_NETWORK!r}"
            raise ValueError(msg)

    @staticmethod
    def _primary_port(descriptor: Mapping[str, Any]) -> Mapping[str, Any]:
        ports = descriptor.get("ports")
        if not isinstance(ports, list) or not ports or not isinstance(ports[0], Mapping):
            msg = "descriptor must declare at least one port entry in `ports`"
            raise ValueError(msg)
        first = ports[0]
        if first.get("bind") != EXPECTED_BIND:
            msg = "bridge-telegram health port must bind to loopback only"
            raise ValueError(msg)
        if first.get("advertise") is not None:
            msg = "bridge-telegram must not advertise a LAN port"
            raise ValueError(msg)
        port = first.get("port")
        if (
            isinstance(port, bool)
            or not isinstance(port, int)
            or not (MIN_USER_PORT <= port <= MAX_TCP_PORT)
        ):
            msg = f"invalid loopback port {port!r}"
            raise ValueError(msg)
        name = first.get("name")
        if not isinstance(name, str) or not name:
            msg = "descriptor port entry must carry a non-empty `name`"
            raise ValueError(msg)
        return first

    @staticmethod
    def _validate_health(descriptor: Mapping[str, Any], port_name: str) -> None:
        health = descriptor.get("health")
        if (
            not isinstance(health, Mapping)
            or health.get("kind") != EXPECTED_HEALTH_KIND
            or health.get("port") != port_name
            or health.get("path") != EXPECTED_HEALTH_PATH
        ):
            msg = "bridge-telegram health check must probe HTTP /healthz on its loopback port"
            raise ValueError(msg)

    @staticmethod
    def _validate_args_without_secrets(descriptor: Mapping[str, Any]) -> None:
        args = descriptor.get("args")
        if not isinstance(args, list) or not all(isinstance(a, str) for a in args):
            msg = "descriptor args must be a list of strings"
            raise ValueError(msg)
        for arg in args:
            if any(arg == flag or arg.startswith(f"{flag}=") for flag in FORBIDDEN_CLI_FLAGS):
                msg = f"descriptor args must never pass a secret flag ({arg})"
                raise ValueError(msg)

    @classmethod
    def windows_node_paths(
        cls, program_data: str | PurePath | None = None
    ) -> dict[str, PureWindowsPath]:
        r"""Compute canonical Windows node directories and files for `bridge-telegram` (I2).

        Args:
            program_data: Value of `%ProgramData%` (defaults to `C:\ProgramData`).

        Returns:
            dict[str, PureWindowsPath]: Keys `node_dir`, `data_dir`, `state_dir`, `log_file`,
            `node_secret`, `local_secret`, and `sidecars_state`.
        """
        base_text = str(program_data).strip() if program_data is not None else ""
        root = PureWindowsPath(base_text or DEFAULT_WINDOWS_PROGRAM_DATA) / "Ragon"
        data_dir = root / SIDECAR_ID
        state_dir = root / "node"
        return {
            "node_dir": root,
            "data_dir": data_dir,
            "state_dir": state_dir,
            "log_file": root / "logs" / f"{SIDECAR_ID}.log",
            "node_secret": root / "secrets" / BOT_TOKEN_SECRET_NAME,
            "local_secret": data_dir / "secrets" / BOT_TOKEN_SECRET_NAME,
            "sidecars_state": state_dir / "sidecars-state.json",
        }

    @classmethod
    def expand_command(
        cls,
        descriptor: Mapping[str, Any],
        *,
        install_dir: PurePath,
        data_root: PurePath,
        port_override: int | None = None,
    ) -> list[str]:
        r"""Expand the supervisor command line for `bridge-telegram` on Windows or Unix.

        Args:
            descriptor: Validated sidecar descriptor mapping.
            install_dir: Directory containing the running supervisor executable (`ragon.exe`).
            data_root: Node data root (`C:\ProgramData\Ragon` on Windows).
            port_override: Optional user-configured port override (Q83).

        Returns:
            list[str]: Full argv starting with the resolved binary path.
        """
        cls.validate_descriptor(descriptor)
        port_spec = cls._primary_port(descriptor)
        port_name = str(port_spec["name"])
        port = str(port_override if port_override is not None else port_spec["port"])
        binary = str(descriptor.get("program") or descriptor.get("binary") or "")
        program = install_dir / PurePath(binary)
        replacements = {
            "{port}": port,
            f"{{port:{port_name}}}": port,
            f"{{addr:{port_name}}}": f"127.0.0.1:{port}",
            "{data_dir}": str(data_root / SIDECAR_ID),
            "{data}": str(data_root / SIDECAR_ID),
            "{state_dir}": str(data_root / "node"),
            "{log_dir}": str(data_root / "logs"),
            "{logs}": str(data_root / "logs"),
            "{install}": str(install_dir),
        }
        expanded = [str(program)]
        for raw_arg in descriptor["args"]:
            item = str(raw_arg)
            for placeholder, value in replacements.items():
                item = item.replace(placeholder, value)
            expanded.append(item)
        return expanded

    @classmethod
    def secret_candidates(cls, data_dir: Path, secret_roots: Sequence[Path] = ()) -> list[Path]:
        r"""Return candidate secret-store files for the Telegram bot token, highest priority first.

        Args:
            data_dir: Bridge data folder (`ProgramData\Ragon\bridge-telegram` or `~/.ragon/chat`).
            secret_roots: Explicit node or user roots (`RAGON_NODE_DIR`, isolated user home).

        Returns:
            list[Path]: Candidate `telegram-bot-token` paths without duplicates.
        """
        paths: list[Path] = [data_dir / "secrets" / BOT_TOKEN_SECRET_NAME]
        for root in secret_roots:
            for candidate in (
                root / "secrets" / BOT_TOKEN_SECRET_NAME,
                root / ".config" / "dreamference" / "secrets" / BOT_TOKEN_SECRET_NAME,
            ):
                if candidate not in paths:
                    paths.append(candidate)
        return paths

    @staticmethod
    def node_probe(path: Path, directory: bool = False) -> bool | None:
        """Look for a node's file or folder, keeping "not there" apart from "may not look".

        `Path.exists` cannot: it raises on a refused access before Python 3.14 and answers False
        from it on.

        Args:
            path: The file or folder to look for.
            directory: Count it only when it is a folder.

        Returns:
            bool | None: True when it is there, False when it is not, None when access is refused.
        """
        try:
            mode = path.stat().st_mode
        except PermissionError:
            return None
        except (FileNotFoundError, NotADirectoryError):
            return False
        return stat.S_ISDIR(mode) if directory else True

    @classmethod
    def node_token_paths(cls, node_dir: Path) -> list[Path]:
        """A node's token files and the folders they are in, `secret_candidates` of a node.

        Args:
            node_dir: The node's data root.

        Returns:
            list[Path]: The folders first, then the files.
        """
        files = cls.secret_candidates(node_dir / SIDECAR_ID, (node_dir,))
        return [*(path.parent for path in files), *files]

    @staticmethod
    def first_refused(paths: Iterable[Path]) -> Path | None:
        """The first of `paths` that this account may not read.

        Each is opened as a reader would: a `stat` only asks the parent folder, so it succeeds on
        a folder or file that is itself closed.

        Args:
            paths: Files and folders; one that does not exist refuses nothing.

        Returns:
            Path | None: The refused one, or None.
        """
        return next((path for path in paths if TelegramBridgeSidecar._refuses(path)), None)

    @staticmethod
    def _refuses(path: Path) -> bool:
        try:
            if stat.S_ISDIR(path.stat().st_mode):
                with os.scandir(path):
                    os.stat(os.path.join(path, "."))  # noqa: PTH116, PTH118 - pathlib drops "."
            else:
                with path.open("rb"):
                    pass
        except PermissionError:
            return True
        except (FileNotFoundError, NotADirectoryError):
            return False
        return False

    @classmethod
    def has_configured_token(
        cls,
        data_dir: Path,
        secret_roots: Sequence[Path] = (),
        *,
        allow_legacy_json: bool = False,
    ) -> bool:
        """Check whether a syntactically valid bot token is configured for the bridge.

        For the supervised sidecar (`allow_legacy_json=False`, the default), only the secret store
        is consulted so rotating or removing the secret never leaves a stale `telegram.json` token
        active. Never returns or logs the token text itself.

        Args:
            data_dir: Bridge data directory.
            secret_roots: Additional node/home roots containing `secrets/telegram-bot-token`.
            allow_legacy_json: Whether an unsupervised legacy `telegram.json` token counts.

        Returns:
            bool: True when a bot token (`<digits>:<secret>`) is present.
        """
        if any(
            cls._file_has_bot_token(candidate)
            for candidate in cls.secret_candidates(data_dir, secret_roots)
        ):
            return True
        return allow_legacy_json and cls._json_has_bot_token(data_dir / TELEGRAM_CONFIG_FILE)

    @classmethod
    def _json_has_bot_token(cls, path: Path) -> bool:
        text = cls._read_regular_file(path)
        if not text:
            return False
        with contextlib.suppress(ValueError, TypeError):
            doc = json.loads(text)
            if isinstance(doc, Mapping):
                return cls._looks_like_bot_token(str(doc.get("token") or "").strip())
        return False

    @classmethod
    def _file_has_bot_token(cls, path: Path) -> bool:
        return cls._looks_like_bot_token(cls._read_regular_file(path).strip())

    @staticmethod
    def _read_regular_file(path: Path) -> str:
        with contextlib.suppress(OSError, ValueError):
            if path.is_file() and not path.is_symlink():
                return path.read_text(encoding="utf-8")
        return ""

    @staticmethod
    def _looks_like_bot_token(value: str) -> bool:
        return (
            bool(value) and BOT_TOKEN_SEPARATOR in value and not any(ch.isspace() for ch in value)
        )

    @classmethod
    def sidecar_running_in_state(cls, state_dir: Path, sidecar_id: str = SIDECAR_ID) -> bool | None:
        r"""Read whether `sidecar_id` is running from supervisor `sidecars-state.json`.

        Args:
            state_dir: Supervisor state directory (`ProgramData\Ragon\node`).
            sidecar_id: Sidecar identifier (defaults to `bridge-telegram`).

        Returns:
            bool | None: True/False when found in a supervisor state file, or None if absent.
        """
        for filename in SUPERVISOR_STATE_FILES:
            text = cls._read_regular_file(state_dir / filename)
            if not text:
                continue
            with contextlib.suppress(ValueError, TypeError):
                verdict = cls._extract_running(json.loads(text), sidecar_id)
                if verdict is not None:
                    return verdict
        return None

    @classmethod
    def _extract_running(cls, doc: object, sidecar_id: str) -> bool | None:
        entries: Sequence[object] | None = None
        if isinstance(doc, list):
            entries = doc
        elif isinstance(doc, Mapping):
            if isinstance(doc.get("sidecars"), list):
                entries = doc["sidecars"]
            elif isinstance(doc.get(sidecar_id), Mapping):
                return cls._entry_running(doc[sidecar_id])
        if entries is not None:
            for item in entries:
                if isinstance(item, Mapping) and item.get("id") == sidecar_id:
                    return cls._entry_running(item)
        return None

    @staticmethod
    def _entry_running(entry: Mapping[str, Any]) -> bool:
        running = entry.get("running")
        if isinstance(running, bool):
            return running
        state = str(entry.get("state") or "").strip().lower()
        return state in RUNNING_STATES

    @classmethod
    def is_active(
        cls,
        *,
        data_dir: Path,
        state_dir: Path | None = None,
        secret_roots: Sequence[Path] = (),
        platform_name: str | None = None,
        unit_checker: Callable[[str], bool] | None = None,
    ) -> bool:
        r"""Determine whether the Telegram bridge is both configured and running on Windows or Linux.

        Args:
            data_dir: Bridge data directory (`ProgramData\Ragon\bridge-telegram` or `~/.ragon/chat`).
            state_dir: Optional supervisor state directory (`ProgramData\Ragon\node`).
            secret_roots: Explicit node/home secret roots.
            platform_name: Platform identifier (defaults to `sys.platform`, e.g. `'win32'`, `'linux'`).
            unit_checker: Optional override checking a systemd user unit on Linux.

        Returns:
            bool: True when a bot token is configured and the supervised sidecar (or Linux user unit)
            is active.
        """
        if not cls.has_configured_token(data_dir, secret_roots):
            return False
        plat = platform_name or sys.platform
        if state_dir is not None:
            supervised = cls.sidecar_running_in_state(state_dir, SIDECAR_ID)
            if supervised is not None:
                return supervised
        if plat.startswith(WINDOWS_PLATFORM_PREFIX) or (
            not platform_name and os.name == WINDOWS_OS_NAME
        ):
            return False
        if unit_checker is not None:
            return unit_checker(LINUX_CHAT_UNIT)
        systemctl = shutil.which("systemctl")
        if systemctl is None:
            return False
        result = subprocess.run(
            [systemctl, "--user", "is-active", "--quiet", LINUX_CHAT_UNIT],
            check=False,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        return result.returncode == 0
