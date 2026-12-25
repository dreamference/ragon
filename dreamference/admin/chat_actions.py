"""Admin runner handlers for the phone chat bridge, Telegram, Discord and chat repository settings."""

from __future__ import annotations

import contextlib
import functools
import json
import os
import shutil
import subprocess
import sys
import time
import urllib.error
import urllib.request
from collections.abc import Callable, Mapping
from pathlib import Path
from typing import Any, ClassVar, Final

from dreamference.chat.telegram_bridge_sidecar import TelegramBridgeSidecar
from dreamference.config.config_file_storage_manager import ConfigFileStorageManager
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.config.file_lock import FileLock

Handler = Callable[[Mapping[str, Any]], dict[str, Any]]
TelegramCaller = Callable[[str, str], dict[str, Any]]
DiscordPayload = dict[str, Any] | list[Any]
DiscordCaller = Callable[[str, str, str, DiscordPayload | None], DiscordPayload]

CHAT_STATUS: Final[str] = "chat.status"
CHAT_START: Final[str] = "chat.start"
CHAT_STOP: Final[str] = "chat.stop"
CHAT_TELEGRAM_SETUP: Final[str] = "chat.telegram.setup"
CHAT_TELEGRAM_OFF: Final[str] = "chat.telegram.off"
CHAT_TELEGRAM_USERS: Final[str] = "chat.telegram.users"
CHAT_TELEGRAM_REMOVE: Final[str] = "chat.telegram.remove"
CHAT_DISCORD_SETUP: Final[str] = "chat.discord.setup"
CHAT_DISCORD_OFF: Final[str] = "chat.discord.off"
CHAT_REPOS_FULL_ACCESS: Final[str] = "chat.repos.full-access"

CHAT_TELEGRAM_USERS_LIST: Final[str] = "chat.telegram.users"
CHAT_UNIT_NAME: Final[str] = "ragon-chat.service"
TELEGRAM_SECRET_NAME: Final[str] = "telegram-bot-token"
TOKEN_STUCK: Final[str] = "{name} is still on: a bot token file could not be deleted."
TELEGRAM_API_ROOT: Final[str] = "https://api.telegram.org"
DISCORD_API_ROOT: Final[str] = "https://discord.com/api/v10"
DISCORD_OAUTH_URL: Final[str] = "https://discord.com/oauth2/authorize?client_id="
MIN_DISCORD_TOKEN_LEN: Final[int] = 21
MAX_SNOWFLAKE_LEN: Final[int] = 22
DISCORD_WEBHOOKS_ENABLED: Final[int] = 2
CLI_TIMEOUT_S: Final[int] = 30
HTTP_TIMEOUT_S: Final[int] = 20
PRIVATE_DIR_MODE: Final[int] = 0o700
PRIVATE_FILE_MODE: Final[int] = 0o600
TOKEN_COLON: Final[str] = ":"
CHAT_REPOS_TABLE: Final[str] = "chat_repos"
FULL_ACCESS_KEY: Final[str] = "full_access"


ACCOUNTS_MARKER: Final[str] = "accounts"
BRIDGE_TELEGRAM_DIR: Final[str] = "bridge-telegram"
TELEGRAM_KIND: Final[str] = "telegram"
WINDOWS_PREFIX: Final[str] = "win"
DEFAULT_PROGRAM_DATA: Final[str] = r"C:\ProgramData"
RAGON_NODE_SUBDIR: Final[str] = "Ragon"
NODE_ID_FILE: Final[str] = "node-id"
BRIDGE_FILES: Final[tuple[str, ...]] = (
    "telegram.json",
    "bindings.json",
    "bindings.v2",
    "bindings.lock",
)
NEEDS_ADMINISTRATOR: Final[str] = (
    "A Ragon node is installed here and this account may not read it. "
    "Telegram belongs to the node: run this as an administrator."
)
ACCESS_REFUSED: Final[str] = "This account may not read or write the chat bridge's files."


def _telegram_action(action: Callable[..., dict[str, Any]]) -> Callable[..., dict[str, Any]]:
    """Answer in words when the node, or a file the action meets, refuses this account."""

    @functools.wraps(action)
    def answer(cls: type[AdminChatActions], inputs: Mapping[str, Any]) -> dict[str, Any]:
        if cls._node_refused():
            return cls._access_refused()
        try:
            return action(cls, inputs)
        except PermissionError:
            return cls._access_refused()

    return answer


class AdminChatActions:
    """Structured local handlers for `chat.*` catalogue actions."""

    TELEGRAM_GET_ME: ClassVar[TelegramCaller | None] = None
    DISCORD_REQUEST: ClassVar[DiscordCaller | None] = None
    UNIT_ACTIVE: ClassVar[Callable[[], bool] | None] = None

    @classmethod
    def runner_handlers(cls) -> dict[str, Handler]:
        """Catalogue action IDs handled by this module."""
        return {
            CHAT_STATUS: cls.chat_status,
            CHAT_START: cls.chat_start,
            CHAT_STOP: cls.chat_stop,
            CHAT_TELEGRAM_SETUP: cls.chat_telegram_setup,
            CHAT_TELEGRAM_OFF: cls.chat_telegram_off,
            CHAT_TELEGRAM_USERS: cls.chat_telegram_users,
            CHAT_TELEGRAM_REMOVE: cls.chat_telegram_remove,
            CHAT_DISCORD_SETUP: cls.chat_discord_setup,
            CHAT_DISCORD_OFF: cls.chat_discord_off,
            CHAT_REPOS_FULL_ACCESS: cls.chat_repos_full_access,
        }

    @staticmethod
    def _refused(message: str, code: str = "inputs") -> dict[str, Any]:
        from dreamference.admin.runner import AdminRunner

        return AdminRunner._refused(message, refused=code)

    @staticmethod
    def _ragon_executable() -> str:
        from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

        return CodexBrandedBuilder.executable_path()

    @staticmethod
    def _codex_home() -> Path:
        raw = os.environ.get("CODEX_HOME")
        if raw and raw.strip():
            return Path(raw.strip())
        return Path.home() / ".ragon"

    @staticmethod
    def _supervised_node_dir() -> Path | None:
        node_dir = os.environ.get("RAGON_NODE_DIR")
        if node_dir and node_dir.strip():
            return Path(node_dir.strip())
        if (
            sys.platform.startswith(WINDOWS_PREFIX)
            and not (os.environ.get("CODEX_HOME") or "").strip()
        ):
            program_data = os.environ.get("PROGRAMDATA") or DEFAULT_PROGRAM_DATA
            candidate = Path(program_data) / RAGON_NODE_SUBDIR
            # A folder this account may not look into is a node too.
            if TelegramBridgeSidecar.node_probe(candidate / NODE_ID_FILE) is not False:
                return candidate
        return None

    @classmethod
    def _node_refused(cls) -> bool:
        """Whether a supervised node is here with something of its Telegram bridge we may not read."""
        node_dir = cls._supervised_node_dir()
        if node_dir is None:
            return False
        bridge = node_dir / BRIDGE_TELEGRAM_DIR
        return (
            TelegramBridgeSidecar.first_refused(
                [
                    node_dir,
                    node_dir / NODE_ID_FILE,
                    bridge,
                    bridge / "pairing",
                    *(bridge / name for name in BRIDGE_FILES),
                    *TelegramBridgeSidecar.node_token_paths(node_dir),
                ]
            )
            is not None
        )

    @classmethod
    def _access_refused(cls) -> dict[str, Any]:
        why = NEEDS_ADMINISTRATOR if cls._supervised_node_dir() is not None else ACCESS_REFUSED
        return cls._refused(why, code="unavailable")

    @classmethod
    def chat_dir(cls) -> Path:
        """The user's chat folder, `<codex_home>/chat`; a supervised Telegram bridge never moves it."""
        return cls._codex_home() / "chat"

    @classmethod
    def bindings_dir(cls, kind: str) -> Path:
        """The folder whose `bindings.json` holds a messenger's pairings."""
        telegram_dir = cls._telegram_dir()
        if kind == TELEGRAM_KIND and (telegram_dir / "bindings.json").is_file():
            return telegram_dir
        return cls.chat_dir()

    @classmethod
    def _telegram_dir(cls) -> Path:
        node_dir = cls._supervised_node_dir()
        return node_dir / BRIDGE_TELEGRAM_DIR if node_dir is not None else cls.chat_dir()

    @classmethod
    def _secret_roots(cls) -> list[Path]:
        roots: list[Path] = []
        node_dir = cls._supervised_node_dir()
        if node_dir is not None:
            roots.append(node_dir)
        roots.append(Path.home())
        return roots

    @staticmethod
    def _secondary_refusal(command: str) -> str | None:
        adv_path = Path.home() / ".config" / "dreamference" / "node-advertise.json"
        if not adv_path.is_file():
            return None
        try:
            parsed = json.loads(adv_path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return None
        primary = parsed.get("primary") if isinstance(parsed, dict) else None
        if not isinstance(primary, str) or not primary.strip():
            return None
        short = f"node-{primary.strip()[:8]}"
        return f"Phone bridges run only on the primary node, {short}; run `{command}` there."

    @staticmethod
    def _read_json(path: Path) -> dict[str, Any]:
        if not path.is_file():
            return {}
        try:
            parsed = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return {}
        return parsed if isinstance(parsed, dict) else {}

    @staticmethod
    def _write_private(path: Path, text: str) -> None:
        parent = path.parent
        parent.mkdir(parents=True, exist_ok=True, mode=PRIVATE_DIR_MODE)
        with contextlib.suppress(OSError):
            parent.chmod(PRIVATE_DIR_MODE)
        tmp = parent / f".{path.name}.{os.getpid()}.tmp"
        fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, PRIVATE_FILE_MODE)
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as handle:
                handle.write(text)
            with contextlib.suppress(OSError):
                tmp.chmod(PRIVATE_FILE_MODE)
            tmp.replace(path)
        except Exception:
            with contextlib.suppress(OSError):
                tmp.unlink()
            raise

    @staticmethod
    def _clean_telegram_token(raw: object) -> str | None:
        if not isinstance(raw, str):
            return None
        token = raw.strip()
        if not token or TOKEN_COLON not in token or any(ch.isspace() for ch in token):
            return None
        return token

    @staticmethod
    def _clean_discord_token(raw: object) -> str | None:
        if not isinstance(raw, str):
            return None
        token = raw.strip()
        if len(token) < MIN_DISCORD_TOKEN_LEN or any(ch.isspace() for ch in token):
            return None
        return token

    @staticmethod
    def _is_snowflake(value: object) -> bool:
        return (
            isinstance(value, str)
            and 1 <= len(value) <= MAX_SNOWFLAKE_LEN
            and value.isascii()
            and value.isdigit()
        )

    @classmethod
    def _telegram_secret_paths(cls, chat_dir: Path) -> list[Path]:
        paths = [chat_dir / "secrets" / TELEGRAM_SECRET_NAME]
        for root in cls._secret_roots():
            for candidate in (
                root / "secrets" / TELEGRAM_SECRET_NAME,
                root / ".config" / "dreamference" / "secrets" / TELEGRAM_SECRET_NAME,
            ):
                if candidate not in paths:
                    paths.append(candidate)
        return paths

    @classmethod
    def _load_telegram(cls, chat_dir: Path) -> dict[str, Any] | None:
        data = cls._read_json(chat_dir / "telegram.json")
        secret_token: str | None = None
        for candidate in cls._telegram_secret_paths(chat_dir):
            if candidate.is_file():
                with contextlib.suppress(OSError):
                    secret_token = cls._clean_telegram_token(candidate.read_text(encoding="utf-8"))
                if secret_token is not None:
                    break
        inline_token = (
            None
            if cls._supervised_node_dir() is not None
            else cls._clean_telegram_token(data.get("token"))
        )
        token = secret_token or inline_token
        if token is None:
            return None
        raw_users = data.get("users")
        users = (
            [u for u in raw_users if isinstance(u, int) and not isinstance(u, bool)]
            if isinstance(raw_users, list)
            else []
        )
        if cls._accounts_mode(chat_dir):
            # With accounts the pairings are the bindings; `users` of telegram.json is emptied.
            users = [
                int(i) for i in cls._bound_ids(chat_dir, "telegram") if i.lstrip("-").isdigit()
            ]
        consented = data.get("consented")
        return {
            "token": token,
            "inline": inline_token is not None and secret_token is None,
            "consented": consented if isinstance(consented, int) else 0,
            "users": users,
        }

    @classmethod
    def _accounts_mode(cls, chat_dir: Path) -> bool:
        """Whether pairings live in `bindings.json` (the accounts marker is there or a chat is bound)."""
        marker = chat_dir / "bindings.v2"
        with contextlib.suppress(OSError):
            if marker.read_text(encoding="utf-8").strip() == ACCOUNTS_MARKER:
                return True
        return bool(cls._bindings(chat_dir))

    @classmethod
    def _bindings(cls, chat_dir: Path) -> dict[str, Any]:
        raw = cls._read_json(chat_dir / "bindings.json").get("bindings")
        return raw if isinstance(raw, dict) else {}

    @classmethod
    def _bound_ids(cls, chat_dir: Path, kind: str) -> list[str]:
        """The identities bound for one chat kind, in `bindings.json` order."""
        prefix = f"{kind}:"
        return [key[len(prefix) :] for key in cls._bindings(chat_dir) if key.startswith(prefix)]

    @classmethod
    def _edit_bindings(cls, chat_dir: Path, drop: Callable[[str], bool]) -> int:
        """Removes the bindings whose key `drop` accepts, under the bridge's own lock; returns how many."""
        path = chat_dir / "bindings.json"
        if not path.exists():
            return 0
        lock_path = chat_dir / "bindings.lock"
        with lock_path.open("a+") as lock:
            # A failed lock is not "no lock": it propagates before anything is changed. The bridges lock the
            # whole file, so on Windows the first byte FileLock takes excludes them.
            FileLock.lock(lock)
            try:
                # A present but unreadable or malformed store raises: it is not an empty one.
                data = json.loads(path.read_text(encoding="utf-8"))
                if not isinstance(data, dict):
                    raise ValueError("bindings store is not an object")
                bindings = data.get("bindings")
                if not isinstance(bindings, dict):
                    raise ValueError("bindings store has no bindings object")
                kept = {key: value for key, value in bindings.items() if not drop(key)}
                removed = len(bindings) - len(kept)
                if removed:
                    data["bindings"] = kept
                    cls._write_private(path, json.dumps(data, indent=2) + "\n")
                return removed
            finally:
                FileLock.unlock(lock)

    @classmethod
    def _accounts_mode_strict(cls, chat_dir: Path) -> bool:
        """`_accounts_mode`, but a malformed present store raises instead of reading as empty."""
        marker = chat_dir / "bindings.v2"
        with contextlib.suppress(OSError):
            if marker.read_text(encoding="utf-8").strip() == ACCOUNTS_MARKER:
                return True
        path = chat_dir / "bindings.json"
        if not path.exists():
            return False
        data = json.loads(path.read_text(encoding="utf-8"))
        if not isinstance(data, dict) or not isinstance(data.get("bindings"), dict):
            raise ValueError("bindings store is malformed")
        return bool(data["bindings"])

    @classmethod
    def _bindings_busy(cls, error: Exception) -> dict[str, Any]:
        if isinstance(error, PermissionError):
            return cls._access_refused()
        return cls._refused(
            "The pairings store could not be read or locked; nothing was changed. Try again.",
            code="busy",
        )

    @classmethod
    def _unbind(cls, chat_dir: Path, kind: str, identity: str) -> bool:
        return cls._edit_bindings(chat_dir, lambda key: key == f"{kind}:{identity}") > 0

    @classmethod
    def _drop_kind(cls, chat_dir: Path, kind: str) -> int:
        return cls._edit_bindings(chat_dir, lambda key: key.startswith(f"{kind}:"))

    @classmethod
    def telegram_user_ids(cls) -> list[str]:
        """Paired Telegram user IDs as strings for `pick:chat.telegram.users`."""
        if cls._node_refused():
            return []
        loaded = cls._load_telegram(cls._telegram_dir())
        if loaded is None:
            return []
        return [str(uid) for uid in loaded["users"]]

    @classmethod
    def _load_matrix(cls, chat_dir: Path) -> dict[str, Any] | None:
        data = cls._read_json(chat_dir / "matrix.json")
        homeserver = str(data.get("homeserver") or "").strip()
        user_id = str(data.get("user_id") or "").strip()
        token = str(data.get("access_token") or "").strip()
        if not (homeserver and user_id and token):
            return None
        raw_allowed = data.get("allowed")
        allowed = (
            [item for item in raw_allowed if isinstance(item, str) and item]
            if isinstance(raw_allowed, list)
            else []
        )
        return {"homeserver": homeserver, "userId": user_id, "allowedCount": len(allowed)}

    @classmethod
    def _load_discord(cls, chat_dir: Path) -> dict[str, Any] | None:
        data = cls._read_json(chat_dir / "discord.json")
        token = str(data.get("token") or "").strip()
        if not token:
            return None
        app_id = str(data.get("application_id") or "").strip()
        raw_users = data.get("users")
        users = (
            {
                str(k): str(v)
                for k, v in raw_users.items()
                if isinstance(k, str) and isinstance(v, str)
            }
            if isinstance(raw_users, dict)
            else {}
        )
        if cls._accounts_mode(chat_dir):
            users = dict.fromkeys(cls._bound_ids(chat_dir, "discord"), "")
        consented = data.get("consented")
        gw = cls._read_json(chat_dir / "discord-gateway.json")
        gw_state = str(gw.get("state") or "idle")
        return {
            "token": token,
            "applicationId": app_id,
            "consented": consented if isinstance(consented, int) else 0,
            "users": users,
            "gatewayState": gw_state,
        }

    @classmethod
    def _unit_is_active(cls) -> bool:
        if cls.UNIT_ACTIVE is not None:
            return cls.UNIT_ACTIVE()
        with contextlib.suppress(OSError, subprocess.SubprocessError):
            proc = subprocess.run(
                ["systemctl", "--user", "is-active", "--quiet", CHAT_UNIT_NAME],
                stdin=subprocess.DEVNULL,
                capture_output=True,
                timeout=5,
                check=False,
            )
            return proc.returncode == 0
        return False

    @classmethod
    def chat_status(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`chat.status`: structured status of configured phone chat bridges and the user unit."""
        del inputs
        refused = cls._node_refused()
        cdir = cls.chat_dir()
        unit_active = cls._unit_is_active()
        tg = None if refused else cls._load_telegram(cls._telegram_dir())
        mx = cls._load_matrix(cdir)
        dc = cls._load_discord(cdir)
        items = [
            {
                "id": "telegram",
                "messenger": "telegram",
                "configured": tg is not None,
                "pairedUsers": len(tg["users"]) if tg is not None else 0,
            },
            {
                "id": "matrix",
                "messenger": "matrix",
                "configured": mx is not None,
                "pairedUsers": mx["allowedCount"] if mx is not None else 0,
                "userId": mx["userId"] if mx is not None else None,
            },
            {
                "id": "discord",
                "messenger": "discord",
                "configured": dc is not None,
                "pairedUsers": len(dc["users"]) if dc is not None else 0,
                "applicationId": dc["applicationId"] if dc is not None else None,
                "gatewayState": dc["gatewayState"] if dc is not None else "off",
            },
        ]
        if refused:
            items[0]["needsAdministrator"] = True
        configured_count = sum(1 for row in items if row["configured"])
        state_word = "running" if unit_active else "stopped"
        return {
            "ok": True,
            "summary": f"Chat bridge {state_word}; {configured_count} messenger(s) configured."
            + (f" {NEEDS_ADMINISTRATOR}" if refused else ""),
            "fields": {
                "unit": CHAT_UNIT_NAME,
                "unitActive": unit_active,
                "adapters": items,
                "items": items,
            },
        }

    @classmethod
    def _run_chat_cli(cls, subcommand: str) -> tuple[bool, str]:
        try:
            proc = subprocess.run(
                [cls._ragon_executable(), "chat", subcommand],
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=CLI_TIMEOUT_S,
                check=False,
            )
        except OSError:
            return False, "Chat bridge binary is unavailable on this node."
        except subprocess.SubprocessError:
            return False, "Chat bridge command timed out."
        combined = f"{proc.stdout}\n{proc.stderr}".strip()
        lines = [line.strip() for line in combined.splitlines() if line.strip()]
        summary = lines[-1] if lines else ("Done." if proc.returncode == 0 else "Failed.")
        return proc.returncode == 0, summary

    @classmethod
    def chat_start(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`chat.start`: enables and starts the `ragon-chat.service` bridge."""
        del inputs
        refusal = cls._secondary_refusal("ragon chat start")
        if refusal is not None:
            return cls._refused(refusal, code="unavailable")
        ok, summary = cls._run_chat_cli("start")
        return {"ok": ok, "summary": summary, "fields": {"unit": CHAT_UNIT_NAME, "changed": ok}}

    @classmethod
    def chat_stop(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`chat.stop`: stops and disables the `ragon-chat.service` bridge."""
        del inputs
        ok, summary = cls._run_chat_cli("stop")
        return {"ok": ok, "summary": summary, "fields": {"unit": CHAT_UNIT_NAME, "changed": ok}}

    @classmethod
    def _telegram_get_me(cls, token: str) -> dict[str, Any]:
        if cls.TELEGRAM_GET_ME is not None:
            return cls.TELEGRAM_GET_ME(TELEGRAM_API_ROOT, token)
        url = f"{TELEGRAM_API_ROOT}/bot{token}/getMe"
        req = urllib.request.Request(
            url,
            data=b"{}",
            headers={"Content-Type": "application/json"},
            method="POST",
        )
        try:
            with urllib.request.urlopen(req, timeout=HTTP_TIMEOUT_S) as resp:
                payload = json.loads(resp.read().decode("utf-8", errors="replace"))
        except urllib.error.HTTPError as exc:
            raise ValueError(f"Telegram refused that token (HTTP {exc.code}).") from None
        except (OSError, ValueError):
            raise ValueError("Could not reach Telegram to verify the bot token.") from None
        if not isinstance(payload, dict) or payload.get("ok") is not True:
            desc = str(payload.get("description") or "Telegram refused that token.")
            raise ValueError(desc)
        result = payload.get("result")
        if not isinstance(result, dict):
            raise ValueError("Telegram returned an unexpected response.")
        return result

    @classmethod
    @_telegram_action
    def chat_telegram_setup(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`chat.telegram.setup`: verifies the BotFather token and saves it in the secret store."""
        refusal = cls._secondary_refusal("ragon chat telegram setup")
        if refusal is not None:
            return cls._refused(refusal, code="unavailable")
        token = cls._clean_telegram_token(inputs.get("botToken"))
        if token is None:
            return cls._refused("That does not look like a Telegram bot token.")
        try:
            me = cls._telegram_get_me(token)
        except ValueError as err:
            return cls._refused(str(err))
        cdir = cls._telegram_dir()
        existing = cls._read_json(cdir / "telegram.json").get("users")
        users = (
            [u for u in existing if isinstance(u, int) and not isinstance(u, bool)]
            if isinstance(existing, list)
            else []
        )
        node_dir = cls._supervised_node_dir()
        secret_base = node_dir if node_dir is not None else cdir
        cls._write_private(secret_base / "secrets" / TELEGRAM_SECRET_NAME, f"{token}\n")
        metadata = {"consented": int(time.time()), "users": users}
        cls._write_private(cdir / "telegram.json", json.dumps(metadata, indent=2) + "\n")
        username = str(me.get("username") or "")
        label = f"@{username}" if username else "Telegram bot"
        return {
            "ok": True,
            "summary": f"Telegram is on as {label}.",
            "fields": {"username": username, "pairedUsers": len(users), "changed": True},
        }

    @classmethod
    @_telegram_action
    def chat_telegram_off(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`chat.telegram.off`: deletes the Telegram bot token, pairings and pending codes."""
        del inputs
        cdir = cls._telegram_dir()
        removed = False
        try:
            if cls._drop_kind(cdir, "telegram"):
                removed = True
        except (OSError, ValueError) as error:
            return cls._bindings_busy(error)
        stuck: list[Path] = []
        for target in [cdir / "telegram.json", *cls._telegram_secret_paths(cdir)]:
            if target.is_file():
                try:
                    target.unlink()
                    removed = True
                except OSError:
                    stuck.append(target)
        if stuck:
            return cls._refused(TOKEN_STUCK.format(name="Telegram"), code="failed")
        pairing_dir = cdir / "pairing"
        if pairing_dir.is_dir():
            shutil.rmtree(pairing_dir, ignore_errors=True)
            removed = True
        return {
            "ok": True,
            "summary": "Telegram is off: token and pairings removed.",
            "fields": {"changed": removed},
        }

    @classmethod
    @_telegram_action
    def chat_telegram_users(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`chat.telegram.users`: lists paired Telegram user IDs."""
        del inputs
        loaded = cls._load_telegram(cls._telegram_dir())
        if loaded is None:
            return {
                "ok": True,
                "summary": "Telegram is off.",
                "fields": {"configured": False, "users": [], "items": []},
            }
        items = [{"id": str(uid), "userId": uid} for uid in loaded["users"]]
        return {
            "ok": True,
            "summary": f"{len(items)} paired Telegram user(s)",
            "fields": {"configured": True, "users": items, "items": items},
        }

    @classmethod
    @_telegram_action
    def chat_telegram_remove(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`chat.telegram.remove`: unpairs one Telegram user ID."""
        cdir = cls._telegram_dir()
        loaded = cls._load_telegram(cdir)
        if loaded is None:
            return cls._refused("Telegram is off.", code="unavailable")
        raw_id = str(inputs.get("id") or "").strip()
        try:
            user_id = int(raw_id)
        except ValueError:
            return cls._refused("A Telegram user id must be an integer.")
        try:
            accounts = cls._accounts_mode_strict(cdir)
        except (OSError, ValueError) as error:
            return cls._bindings_busy(error)
        users: list[int] = list(loaded["users"])
        if not accounts and user_id not in users:
            return cls._refused("That Telegram user is not paired.")
        remaining = [uid for uid in users if uid != user_id]
        if accounts:
            return cls._remove_bound_telegram(cdir, user_id, len(remaining))
        payload: dict[str, Any] = {"consented": loaded["consented"], "users": remaining}
        if loaded["inline"]:
            payload["token"] = loaded["token"]
        cls._write_private(cdir / "telegram.json", json.dumps(payload, indent=2) + "\n")
        return cls._removed_ok(user_id, len(remaining))

    @classmethod
    def _remove_bound_telegram(cls, cdir: Path, user_id: int, remaining: int) -> dict[str, Any]:
        try:
            unbound = cls._unbind(cdir, "telegram", str(user_id))
        except (OSError, ValueError) as error:
            return cls._bindings_busy(error)
        if not unbound:
            return cls._refused("That Telegram user is not paired.")
        return cls._removed_ok(user_id, remaining)

    @staticmethod
    def _removed_ok(user_id: int, remaining: int) -> dict[str, Any]:
        return {
            "ok": True,
            "summary": f"Removed Telegram user {user_id}.",
            "fields": {"removed": str(user_id), "remaining": remaining, "changed": True},
        }

    @classmethod
    def _discord_call(
        cls, token: str, method: str, path: str, body: DiscordPayload | None = None
    ) -> DiscordPayload:
        if cls.DISCORD_REQUEST is not None:
            return cls.DISCORD_REQUEST(DISCORD_API_ROOT, token, f"{method} {path}", body)
        data = json.dumps(body).encode("utf-8") if body is not None else None
        headers = {
            "Authorization": f"Bot {token}",
            "User-Agent": "RagonBot (https://ragon.ai, 1.0)",
        }
        if data is not None:
            headers["Content-Type"] = "application/json"
        req = urllib.request.Request(
            f"{DISCORD_API_ROOT}{path}", data=data, headers=headers, method=method
        )
        try:
            with urllib.request.urlopen(req, timeout=HTTP_TIMEOUT_S) as resp:
                raw = resp.read().decode("utf-8", errors="replace")
                parsed = json.loads(raw) if raw.strip() else {}
                return parsed if isinstance(parsed, dict | list) else {}
        except urllib.error.HTTPError as exc:
            raise ValueError(f"Discord refused the request (HTTP {exc.code}).") from None
        except (OSError, ValueError):
            raise ValueError("Could not reach Discord.") from None

    @classmethod
    def _verify_discord_app(cls, token: str) -> tuple[str | None, str, str, list[str]]:
        try:
            me = cls._discord_call(token, "GET", "/users/@me")
            app = cls._discord_call(token, "GET", "/applications/@me")
        except ValueError as err:
            return str(err), "", "", []
        if not isinstance(me, Mapping) or not isinstance(app, Mapping):
            return "Discord returned an unexpected response.", "", "", []
        app_error, warnings = cls._check_discord_application(app)
        if app_error is not None:
            return app_error, "", "", []
        app_id = app.get("id")
        if not cls._is_snowflake(app_id):
            return "Discord returned no valid application id.", "", "", []
        return None, str(me.get("username") or ""), str(app_id), warnings

    @staticmethod
    def _check_discord_application(app: Mapping[str, Any]) -> tuple[str | None, list[str]]:
        endpoint = app.get("interactions_endpoint_url")
        if isinstance(endpoint, str) and endpoint.strip():
            return (
                "The application has an Interactions Endpoint URL set; clear it in the Discord Developer Portal.",
                [],
            )
        if app.get("event_webhooks_status") == DISCORD_WEBHOOKS_ENABLED:
            return (
                "The application has webhook events enabled; switch them off in the Discord Developer Portal.",
                [],
            )
        warnings: list[str] = []
        if app.get("bot_public") is True:
            warnings.append(
                "Public Bot is on: switch Public Bot off in the Discord Developer Portal."
            )
        return None, warnings

    @classmethod
    def chat_discord_setup(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`chat.discord.setup`: verifies a Discord bot token and application settings, then saves it."""
        refusal = cls._secondary_refusal("ragon chat discord setup")
        if refusal is not None:
            return cls._refused(refusal, code="unavailable")
        token = cls._clean_discord_token(inputs.get("botToken"))
        if token is None:
            return cls._refused("That does not look like a Discord bot token.")
        verify_err, username, app_id_str, warnings = cls._verify_discord_app(token)
        if verify_err is not None:
            return cls._refused(verify_err)
        cdir = cls.chat_dir()
        legacy = cls._read_json(cdir / "discord.json")
        raw_users = legacy.get("users")
        users = (
            {k: v for k, v in raw_users.items() if isinstance(k, str) and isinstance(v, str)}
            if isinstance(raw_users, dict)
            and str(legacy.get("application_id") or "").strip() == app_id_str
            else {}
        )
        stored = {
            "token": token,
            "consented": int(time.time()),
            "application_id": app_id_str,
            "users": users,
        }
        cls._write_private(cdir / "discord.json", json.dumps(stored, indent=2) + "\n")
        return {
            "ok": True,
            "summary": f"Discord is on as {username or app_id_str}.",
            "fields": {
                "username": username,
                "applicationId": app_id_str,
                "installUrl": f"{DISCORD_OAUTH_URL}{app_id_str}",
                "warnings": warnings,
                "changed": True,
            },
        }

    @classmethod
    def chat_discord_off(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`chat.discord.off`: removes Discord bot configuration, state and pending pairing codes."""
        del inputs
        cdir = cls.chat_dir()
        removed = False
        try:
            if cls._drop_kind(cdir, "discord"):
                removed = True
        except (OSError, ValueError) as error:
            return cls._bindings_busy(error)
        existing = cls._load_discord(cdir)
        if existing is not None and cls._is_snowflake(existing["applicationId"]):
            with contextlib.suppress(ValueError):
                cls._discord_call(
                    existing["token"],
                    "PUT",
                    f"/applications/{existing['applicationId']}/commands",
                    [],
                )
        stuck: list[Path] = []
        for fname in ("discord.json", "discord-state.json", "discord-gateway.json"):
            target = cdir / fname
            if target.is_file():
                try:
                    target.unlink()
                    removed = True
                except OSError:
                    stuck.append(target)
        if stuck:
            return cls._refused(TOKEN_STUCK.format(name="Discord"), code="failed")
        pairing_dir = cdir / "discord" / "pairing"
        if pairing_dir.is_dir():
            shutil.rmtree(pairing_dir, ignore_errors=True)
            removed = True
        return {
            "ok": True,
            "summary": "Discord is off: token and pairings removed.",
            "fields": {"changed": removed},
        }

    @classmethod
    def chat_repos_full_access(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`chat.repos.full-access`: toggles `[chat_repos] full_access` in the user config file."""
        on_val = inputs.get("on")
        if not isinstance(on_val, bool):
            return cls._refused("Field 'on' must be a boolean.")
        cfg_path = ConfigPathResolver.user_path()
        data = ConfigFileStorageManager.load_config_dict(cfg_path) if cfg_path.is_file() else {}
        existing_table = data.get(CHAT_REPOS_TABLE)
        if existing_table is not None and not isinstance(existing_table, dict):
            return cls._refused("Existing [chat_repos] entry in config.toml is not a table.")
        table = dict(existing_table) if isinstance(existing_table, dict) else {}
        previous = bool(table.get(FULL_ACCESS_KEY, False))
        table[FULL_ACCESS_KEY] = on_val
        data[CHAT_REPOS_TABLE] = table
        ConfigFileStorageManager.save_config_dict(cfg_path, data)
        changed = previous != on_val
        state = "enabled" if on_val else "disabled"
        return {
            "ok": True,
            "summary": f"Full Access for phone repository threads {state}.",
            "fields": {"previous": previous, "on": on_val, "changed": changed},
        }

    @classmethod
    def apply_picker_lists(
        cls, action: str, lists: Mapping[str, Any] | None, resolved: dict[str, Any]
    ) -> None:
        """Populates `chat.telegram.users` picker choices for `chat.telegram.remove`."""
        if lists is None and action == CHAT_TELEGRAM_REMOVE:
            resolved.setdefault(CHAT_TELEGRAM_USERS_LIST, cls.telegram_user_ids())

    @classmethod
    def choices(cls, list_name: str) -> list[str] | None:
        """Resolves `chat.telegram.users` for `local_reads.choices`, or None for other lists."""
        if list_name == CHAT_TELEGRAM_USERS_LIST:
            return cls.telegram_user_ids()
        return None
