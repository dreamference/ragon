"""Whether this node is advertised, and what it shares (specs/DREAMFERENCE_RAGON_NODE.md §4).

Kept in `~/.config/dreamference/node-advertise.json`, not in `dreamference.toml`: that file is
resolved from the working directory first, and the address a service publishes on must not
depend on the folder a command happened to be run from.
"""

import json
import os
import re
import sys
from pathlib import Path
from typing import Any, Final, NoReturn

from dreamference import toml_reader

LOOPBACK: Final[str] = "127.0.0.1"
EVERY_INTERFACE: Final[str] = "0.0.0.0"
AUTH_PRIMARY: Final[str] = "primary"
ROLE_SINGLE: Final[str] = "single"
ROLE_PRIMARY: Final[str] = "primary"
ROLE_SECONDARY: Final[str] = "secondary"
MAX_PORT: Final[int] = 65535
PRIMARY_BROWSE_TIMEOUT_S: Final[int] = 2
# The settings the advertisement shows (`NodeServiceFile.place`).
ADVERTISED_SETTINGS: Final[frozenset[str]] = frozenset({"auth", "primary", "cluster_name"})
NODE_ID_PATTERN: Final[re.Pattern[str]] = re.compile(
    r"(?:node-([0-9A-Fa-f]{8})|([0-9A-Fa-f]{8})-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12})",
)
MAX_ROLE_JSON_DEPTH: Final[int] = 32
DISPLAY_NAME_RECORD: Final[str] = "display-name"
# The primary of a machine whose key of it holds no id.
UNNAMED_PRIMARY: Final[str] = "the primary"
DISPLAY_NAME_SEPARATORS: Final[str] = " -_"
NODE_PAIRING_V2: Final[str] = "node_pairing_v2"
# On a node: which of its pairings with the primary this is. The primary's record has the same id.
PAIRING_ID: Final[str] = "pairing"

# What the accounts service noted about a later promotion ends with an explicit choice of the role.
WRITER_CHOSEN: Final[dict[str, None]] = {
    "account_writer_replaced_by": None,
    "account_writer_notice": None,
}
# This machine is to be a node and waits for its primary (unpaired_node.py).
UNPAIRED: Final[str] = "unpaired"
LINUX: Final[str] = "linux"
# How a platform is named to a caller whose request it has no service for.
PLATFORM_NAMES: Final[dict[str, str]] = {"darwin": "macOS", "win32": "Windows"}
# The three pairing entry points of 0.9.11 that leave in 0.9.13, each with what replaces it.
LEGACY_PAIRING_NOTICES: Final[dict[str, str]] = {
    "node add": (
        "`ragon-admin node add` goes away in 0.9.13. Instead, run `ragon-admin node request` on "
        "the other machine and approve the request on the primary."
    ),
    "node provision": (
        "`ragon-admin node provision` goes away in 0.9.13. Instead, run `ragon-admin node push "
        "<address> --user <account> --identity <SSH key>` on the primary, once per machine."
    ),
    "remote code": (
        "Pairing a node through `ragon-admin remote code` goes away in 0.9.13; joining the "
        "overlay stays. Once a node has joined, run `ragon-admin node request` on it and enter "
        "the primary's overlay name."
    ),
}
# Whether the node advertises the accounts service (`[accounts] enabled`). On from 0.9.9, so the
# launcher asks for a sign-in; 0.9.8 shipped it off.
DEFAULT_ACCOUNTS_ENABLED: Final[bool] = True
ACCOUNTS_ENABLED_VARIABLE: Final[str] = "DREAMFERENCE_ACCOUNTS_ENABLED"


class NodeSettings:
    """The two switches `ragon-admin node enable|disable` set."""

    @classmethod
    def legacy_pairing_notice(cls, command: str) -> str | None:
        """The line a legacy pairing command prints before it runs, or None with the switch off.

        Args:
            command: A key of `LEGACY_PAIRING_NOTICES`.
        """
        return LEGACY_PAIRING_NOTICES[command] if cls.features()[NODE_PAIRING_V2] else None

    @classmethod
    def path(cls) -> Path:
        """Returns `~/.config/dreamference/node-advertise.json`, resolved at call time."""
        return Path("~/.config/dreamference/node-advertise.json").expanduser()

    @classmethod
    def load(cls) -> dict[str, bool]:
        """Returns a dict with `advertise` and `web`.

        `advertise` (the node is offered to the network) and `web` (the web UI is offered
        with it). Both False when the file is missing or unreadable: a node that was never
        enabled keeps every bind on loopback.
        """
        try:
            data: Any = json.loads(cls.path().read_text())
        except (OSError, ValueError):
            data = {}
        if not isinstance(data, dict):
            data = {}
        advertise = data.get("advertise") is True
        return {"advertise": advertise, "web": advertise and data.get("web") is not False}

    @classmethod
    def save(cls, advertise: bool, web: bool = True) -> None:
        """Sets the two switches.

        Args:
            advertise: Whether the node is advertised.
            web: Whether the web UI is shared with the network when it is.
        """
        cls._write({"advertise": advertise, "web": web})

    @classmethod
    def _raw(cls) -> dict[str, Any]:
        """The file's whole content, `{}` when missing or unreadable."""
        try:
            data: Any = json.loads(cls.path().read_text())
        except (OSError, ValueError):
            return {}
        return data if isinstance(data, dict) else {}

    @classmethod
    def retirement(cls) -> dict[str, Any] | None:
        """Reads the pending retirement without treating an unreadable role as a finished switch."""
        settings = cls._read_role_object(warn=False)
        if settings is None:
            raise OSError(f"Could not check the previous primary's retirement in {cls.path()}")
        record = settings.get("retiring_primary")
        if record is None:
            return None
        if not isinstance(record, dict):
            raise OSError("The previous primary's retirement record cannot be read.")
        return record

    @classmethod
    def _write(cls, changes: dict[str, Any]) -> None:
        """Merges `changes` into the file (a None value drops the key) and replaces it atomically."""
        waited, followed = cls.unpaired(), cls.pinned_primary()
        data = cls._replace(changes)
        if (ADVERTISED_SETTINGS | {UNPAIRED}) & changes.keys():
            cls.advertise()
            if data.get(UNPAIRED) is True:
                cls._tell_gate()
        if cls.unpaired() is not waited:
            cls.waiting_changed()
        elif followed and not cls.pinned_primary():
            # A page that runs opens the door and the public page of a primary only at its start.
            from dreamference.node.node_advertiser import NodeAdvertiser

            NodeAdvertiser.restart_running_web()

    @classmethod
    def _replace(cls, changes: dict[str, Any]) -> dict[str, Any]:
        """Commits the settings before callers reconcile the running services."""
        from dreamference.config.file_lock import FileLock

        path = cls.path()
        path.parent.mkdir(parents=True, exist_ok=True)
        # Another service can update the advertisement without owning the Admin pin lock.
        # Serialize the merge as well as the rename so it cannot erase or resurrect a retirement.
        with path.with_suffix(".lock").open("a+b") as lock:
            FileLock.lock(lock)
            try:
                data = json.loads(path.read_text())
            except FileNotFoundError:
                data = {}
            if not isinstance(data, dict):
                raise ValueError(f"{path} does not contain node settings")
            for key, value in changes.items():
                if value is None:
                    data.pop(key, None)
                else:
                    data[key] = value
            staging = path.with_name(f".{path.name}.{os.getpid()}.tmp")
            with staging.open("w") as handle:
                handle.write(json.dumps(data, indent=2) + "\n")
                # On disk before it replaces the old one: a power cut must not leave it empty.
                handle.flush()
                os.fsync(handle.fileno())
            staging.replace(path)
            return data

    @classmethod
    def put_back(cls) -> None:
        """Brings this machine in line with a settings file that a failed step has restored."""
        cls.advertise()
        if cls.unpaired():
            cls.waiting_changed()

    @staticmethod
    def waiting_changed() -> None:
        """Has what already runs here serve clients, or stop serving them, from now on."""
        from dreamference.node.node_advertiser import NodeAdvertiser

        NodeAdvertiser.serve_as_paired_or_not()

    @staticmethod
    def _tell_gate() -> None:
        """Has a gate that runs refuse, or serve again, from its next request on."""
        from dreamference.vllm_server.model_gate import GATE_DIR, ModelGate

        if GATE_DIR.is_dir():
            ModelGate.write_node_info()

    @classmethod
    def advertise(cls) -> None:
        """Brings the advertisement in line with the role and the cluster's name, if there is one."""
        from dreamference.node.node_service_file import NodeServiceFile

        if NodeServiceFile.update(auth_primary=cls.auth_primary()) is False:
            sys.stderr.write(
                f"warning: could not update {NodeServiceFile.service_path}; clients see this "
                "machine's old role until `ragon-admin node enable` is run again\n"
            )

    @classmethod
    def read_value(cls, key: str) -> object:
        """Returns one setting of the file as it is written; None when it is absent."""
        return cls._raw().get(key)

    @classmethod
    def write_value(cls, key: str, value: object) -> None:
        """Sets one setting of the file and keeps the others; None removes it."""
        cls._write({key: value})

    @classmethod
    def auth_primary(cls) -> bool:
        """Whether this node is the authentication primary (specs/DREAMFERENCE_AUTH.md §7)."""
        data = cls._read_role_object(warn=False)
        return data is not None and data.get("auth") == AUTH_PRIMARY

    @classmethod
    def pinned_primary(cls) -> str | None:
        """The node id a secondary pins as its primary, or None."""
        data = cls._read_role_object(warn=False)
        if data is None:
            return None
        value = data.get("primary")
        return value if isinstance(value, str) and value else None

    @classmethod
    def primary_unchosen(cls) -> bool:
        """Whether the settings are absent or readable and contain no accounts role."""
        data = cls._read_role_object(warn=False)
        return data is not None and data.get("auth") is None and data.get("primary") is None

    @classmethod
    def unpaired(cls) -> bool:
        """Whether this machine waits to be paired (R4). Following a primary or being one ends it."""
        data = cls._read_role_object(warn=False)
        return data is not None and data.get(UNPAIRED) is True and cls.primary_unchosen()

    @classmethod
    def set_unpaired(cls) -> None:
        """Makes this machine a node that waits for a primary; a role chosen later ends it."""
        cls._write({UNPAIRED: True})

    @classmethod
    def readable(cls) -> bool:
        """Whether the settings are absent or can be read; else a write would lose what they hold."""
        return cls._read_role_object(warn=False) is not None

    @classmethod
    def _read_role_object(cls, *, warn: bool = True) -> dict[str, object] | None:
        """Reads `node-advertise.json` strictly, warning on stderr when unreadable or malformed."""
        path = cls.path()
        try:
            raw_bytes = path.read_bytes()
        except FileNotFoundError:
            return {}
        except OSError as error:
            if warn:
                sys.stderr.write(
                    f"warning: could not read {path}: {error}; treating this node as single\n"
                )
            return None
        data = _parse_role_bytes(raw_bytes)
        if data is None:
            if warn:
                sys.stderr.write(f"warning: {path} is malformed; treating this node as single\n")
            return None
        return data

    @classmethod
    def role(cls) -> str:
        """Returns this node's role: `single`, `primary` or `secondary`.

        Reads `~/.config/dreamference/node-advertise.json`. A missing file is `single`; an
        unreadable or malformed file prints one warning on stderr and returns `single` so a broken
        file never refuses a lone install's bridges. When both `primary` and `auth=primary` are
        present, the `primary` pin wins (`secondary`).
        """
        data = cls._read_role_object()
        if data is None:
            return ROLE_SINGLE
        pinned = data.get("primary")
        if isinstance(pinned, str) and pinned:
            return ROLE_SECONDARY
        if data.get("auth") == AUTH_PRIMARY:
            return ROLE_PRIMARY
        return ROLE_SINGLE

    @classmethod
    def short_id(cls, node_id: str) -> str:
        """Returns the short display form (`node-` + 8 hex characters) for a node id.

        Args:
            node_id: The full node identifier.

        Returns:
            str: `node-<8 hex>` (never a host name, IP address, or non-hex string).
        """
        match = NODE_ID_PATTERN.fullmatch(node_id.strip())
        if match is None:
            return "node-unknown"
        return f"node-{(match[1] or match[2]).lower()}"

    @classmethod
    def clean_display_name(cls, raw: str) -> str | None:
        """Validate an explicit display name for a one-line bridge refusal."""
        trimmed = raw.strip(" ")
        if trimmed and all(
            (char.isascii() and char.isalnum()) or char in DISPLAY_NAME_SEPARATORS
            for char in trimmed
        ):
            return trimmed
        return None

    @classmethod
    def display_name(cls) -> str | None:
        """Return the optional display_name set in this node's advertisement settings."""
        value = cls._raw().get("display_name")
        return cls.clean_display_name(value) if isinstance(value, str) else None

    @classmethod
    def primary_name(cls, timeout: int = PRIMARY_BROWSE_TIMEOUT_S) -> str:
        """Returns the primary's advertised node name from a <=2 s browse, else its short id.

        That is the pinned primary, or the one that a machine without a role accepts alone.

        Args:
            timeout: Seconds for the mDNS browse, clamped to at most 2 s per spec §2.2.

        Returns:
            str: The primary's explicitly advertised display name, or `node-<8 hex>`.
        """
        from dreamference.node.node_browser import NodeBrowser
        from dreamference.node.node_primary_only import NodePrimaryOnly

        pinned = cls.pinned_primary() or NodePrimaryOnly.primary()
        if not pinned:
            return UNNAMED_PRIMARY
        clamped = max(0, min(timeout, PRIMARY_BROWSE_TIMEOUT_S))

        for entry in NodeBrowser.browse(timeout=clamped):
            if entry.get("node") == pinned:
                cleaned = cls.clean_display_name(entry.get(DISPLAY_NAME_RECORD, ""))
                if cleaned is not None:
                    return cleaned
        return cls.short_id(pinned)

    @classmethod
    def web_elsewhere_line(cls) -> str | None:
        """On a secondary, the one line saying where the web UI is; None on a primary or single node.

        Only the primary serves the web UI (owner 2026-12-20, specs/DREAMFERENCE_RAGON_ASK.md
        §4.6): a secondary's `ragon web` sends every browser to the primary's page and serves
        nothing else. The name comes from a browse of at most 2 s, else the short id.
        """
        if cls.role() != ROLE_SECONDARY:
            return None
        return (
            f"This node is not the primary: Ragon's web UI is on the primary node, "
            f"{cls.primary_name()}; this node only sends browsers there."
        )

    @classmethod
    def set_self_primary(cls) -> None:
        """Makes this node the primary: `auth=primary` is advertised, no other id is pinned."""
        cls._write({"auth": AUTH_PRIMARY, "primary": None, PAIRING_ID: None, **WRITER_CHOSEN})

    @classmethod
    def set_pinned_primary(cls, node_id: str, retiring: dict[str, Any] | None = None) -> None:
        """Makes this node a secondary of the primary with `node_id`."""
        changes: dict[str, Any] = {
            "auth": None,
            "primary": node_id,
            "former_primary": None,
            **WRITER_CHOSEN,
        }
        if retiring is not None:
            # One rename commits the choice and ends the old pairing. Advertise after cleanup.
            cls._replace({**changes, PAIRING_ID: None, "retiring_primary": retiring})
        else:
            cls._write(changes)

    @classmethod
    def pairing(cls) -> str:
        """The id of this node's pairing with its primary; empty for one of an earlier release."""
        value = cls.read_value(PAIRING_ID)
        return value if isinstance(value, str) else ""

    @classmethod
    def set_pairing(cls, pairing: str) -> None:
        """Notes the id of a new pairing, or none when empty. The caller holds the pin lock."""
        cls.write_value(PAIRING_ID, pairing or None)

    @classmethod
    def clear_pinned_primary(cls, *, former: str | None = None) -> None:
        """Ends following a primary, without making this machine one: it is a node that is not paired."""
        cls._write({"primary": None, UNPAIRED: True, "former_primary": former})

    @classmethod
    def features(cls) -> dict[str, bool]:
        """List the node's feature switches as the user configuration leaves them.

        Every `ragon-admin` command asks while it builds its parser.
        """
        from dreamference.config.config_path_resolver import ConfigPathResolver

        enabled = cls._on_unless_refused(ConfigPathResolver.user_path(), NODE_PAIRING_V2)
        return {NODE_PAIRING_V2: enabled}

    @classmethod
    def _on_unless_refused(cls, path: Path, name: str) -> bool:
        """A `[features]` switch that is on unless the user turned it off.

        On with no file or no such key. A file that is there and cannot be read may hold the
        opt-out, so it counts as off, as does any value but true.
        """
        from dreamference.config.config_path_resolver import ConfigPathResolver

        try:
            if ConfigPathResolver.is_missing(path):
                return True
            with path.open("rb") as handle:
                table = toml_reader.load(handle).get("features", {})
        except (OSError, ValueError, RecursionError):
            return False
        return isinstance(table, dict) and table.get(name, True) is True

    @classmethod
    def _opt_in_table(cls, path: Path) -> dict[str, Any]:
        """`[features]` for a switch that opens something when on: empty for a file not readable."""
        from dreamference.night_shift.night_shift_settings import NightShiftSettings

        try:
            return NightShiftSettings.read_table(path, section="features")
        except (ValueError, RecursionError):  # not UTF-8, a number too long, nested too deep
            return {}

    @classmethod
    def auth_enforce(cls) -> bool:
        """Whether a model request with no credential is refused (`[node] auth_enforce`, false).

        Read from the user-level `config.toml`; false (serve and count) unless set to true. A file
        that is there and cannot be read may say true, so it never counts as false.

        Raises:
            SystemExit: The file cannot be read; the message names it.
        """
        path = Path("~/.config/dreamference/config.toml").expanduser()
        try:
            try:
                path.lstat()
            except FileNotFoundError:  # Only this is "no file"; a folder closed to us is not.
                return False
            with path.open("rb") as handle:
                table = toml_reader.load(handle).get("node")
        # Damaged text is a ValueError of some kind (not UTF-8, not TOML, a number too long).
        except (OSError, ValueError, RecursionError) as error:
            raise SystemExit(
                f"❌ Nothing was started: {path} cannot be read "
                f"({type(error).__name__}: {str(error)[:200]}). `[node] auth_enforce` in it says "
                "whether requests without a sign-in are refused. Repair the file, then start again."
            ) from None
        return isinstance(table, dict) and table.get("auth_enforce") is True

    @classmethod
    def claude_api(cls) -> bool:
        """Whether the node answers Claude's Messages API (`[features] claude_api`, false).

        Read from the user-level `config.toml` when the model gate starts.
        """
        from dreamference.night_shift.night_shift_settings import NightShiftSettings

        path = Path("~/.config/dreamference/config.toml").expanduser()
        return NightShiftSettings.read_table(path, section="features").get("claude_api") is True

    @classmethod
    def api_services(cls) -> dict[str, dict[str, object]]:
        """Where this node's own services listen on loopback, for the gate's three API routes.

        Speech to text is the node's own, on its own port, and so are the embedding and the
        text-to-speech service on Linux (`ApiSidecars`). `embeddings_port` and `speech_port` of
        `[api_services]` in the user-level `config.toml` name a service of the user's instead. A value
        that is not a port is named on the console of the start and left out. Where Ragon has no such
        service yet, the entry names the platform instead of a port.
        """
        from dreamference.chat.api_sidecar import SIDECARS
        from dreamference.chat.speech_sidecar import STT_HOST_PORT, STT_MODEL
        from dreamference.night_shift.night_shift_settings import NightShiftSettings

        path = Path("~/.config/dreamference/config.toml").expanduser()
        settings = NightShiftSettings.read_table(path, section="api_services")
        found: dict[str, dict[str, object]] = {
            "transcriptions": {"port": STT_HOST_PORT, "model": STT_MODEL}
        }
        own = {each.name: {"port": each.port, "model": each.model} for each in SIDECARS}
        for name in own:
            port = settings.get(f"{name}_port")
            if type(port) is int and 0 < port <= MAX_PORT:
                found[name] = {"port": port}
            elif port is not None:
                sys.stderr.write(
                    f"warning: [api_services] {name}_port = {str(port)[:40]!r} in {path} is not a "
                    f"port number (1 to {MAX_PORT}, without quotes); the route stays off\n"
                )
            elif sys.platform == LINUX:
                found[name] = own[name]
            else:
                found[name] = {"platform": PLATFORM_NAMES.get(sys.platform, sys.platform)}
        return found

    @classmethod
    def names_api_service(cls, name: str) -> bool:
        """Whether the user names a port, good or not, for a service of their own.

        Args:
            name: `embeddings` or `speech`.
        """
        from dreamference.night_shift.night_shift_settings import NightShiftSettings

        path = Path("~/.config/dreamference/config.toml").expanduser()
        settings = NightShiftSettings.read_table(path, section="api_services")
        return settings.get(f"{name}_port") is not None

    @classmethod
    def openai_api_gaps(cls) -> bool:
        """Whether the OpenAI routes name what they ignore or map (`[features] openai_api_gaps`, false).

        Read from the user-level `config.toml` when the model gate starts.
        """
        from dreamference.night_shift.night_shift_settings import NightShiftSettings

        path = Path("~/.config/dreamference/config.toml").expanduser()
        return (
            NightShiftSettings.read_table(path, section="features").get("openai_api_gaps") is True
        )

    @classmethod
    def public_web(cls) -> bool:
        """Whether the Windows public web service can be set up or purged (`[features] public_web`, false).

        Read from the user-level `config.toml` each time a script is asked for.
        """
        from dreamference.night_shift.night_shift_settings import NightShiftSettings

        path = Path("~/.config/dreamference/config.toml").expanduser()
        return NightShiftSettings.read_table(path, section="features").get("public_web") is True

    @classmethod
    def public_names(cls) -> bool:
        """Whether a public web name can be claimed on a configured name service (`[features] public_names`, false).

        Read from the user-level `config.toml` each time a name command runs; off for a file that
        cannot be read.
        """
        path = Path("~/.config/dreamference/config.toml").expanduser()
        return cls._opt_in_table(path).get("public_names") is True

    @classmethod
    def accounts_enabled(cls) -> bool:
        """Whether the node advertises accounts (`DREAMFERENCE_ACCOUNTS_ENABLED`, `[accounts] enabled`).

        The variable wins (an empty one counts as unset), then the user-level `config.toml`, then
        DEFAULT_ACCOUNTS_ENABLED: true from 0.9.9; `[accounts] enabled = false` or
        DREAMFERENCE_ACCOUNTS_ENABLED=0 turns it off (the launcher asks for a sign-in only when the
        node advertises accounts).
        """
        value = os.environ.get(ACCOUNTS_ENABLED_VARIABLE, "").strip()
        if value:
            return value.lower() in ("1", "true", "yes", "on")
        from dreamference.night_shift.night_shift_settings import NightShiftSettings

        path = Path("~/.config/dreamference/config.toml").expanduser()
        enabled = NightShiftSettings.read_table(path, section="accounts").get("enabled")
        return enabled if isinstance(enabled, bool) else DEFAULT_ACCOUNTS_ENABLED

    @classmethod
    def advertised(cls) -> bool:
        """Returns True once `node enable` has run and `node disable` has not."""
        return cls.load()["advertise"]

    @classmethod
    def search_bind_address(cls) -> str:
        """Returns the SearXNG host address.

        Every interface on an advertised node, loopback otherwise, while it is not paired and on a
        node that accepts only its primary.
        """
        from dreamference.node.node_primary_only import NodePrimaryOnly

        closed = cls.unpaired() or NodePrimaryOnly.on()
        return EVERY_INTERFACE if cls.advertised() and not closed else LOOPBACK

    @classmethod
    def web_bind_address(cls) -> str:
        """Returns the web UI (`ragon web`, port 3100) host address.

        Every interface on an advertised node that shares its web UI, loopback otherwise.
        """
        return EVERY_INTERFACE if cls.load()["web"] else LOOPBACK


def _reject_json_constant(value: str) -> NoReturn:
    raise ValueError(value)


def _ignore_json_number(_value: str) -> int:
    return 0


def _decode_role_pairs(
    pairs: list[tuple[str, object]], object_depths: dict[int, int]
) -> dict[str, object]:
    max_depth = 0
    for key, value in pairs:
        key.encode("utf-8")
        stack: list[tuple[object, int]] = [(value, 1)]
        while stack:
            item, depth = stack.pop()
            if isinstance(item, str):
                item.encode("utf-8")
            elif isinstance(item, dict):
                # Include descendants of duplicate keys that the nested hook already collapsed.
                depth += object_depths.pop(id(item))
            elif isinstance(item, list):
                stack.extend((child, depth + 1) for child in item)
            if depth > MAX_ROLE_JSON_DEPTH:
                raise ValueError("role JSON nesting is too deep")
            max_depth = max(max_depth, depth)
    decoded = dict(pairs)
    object_depths[id(decoded)] = max_depth
    return decoded


def _parse_role_bytes(raw_bytes: bytes) -> dict[str, object] | None:
    object_depths: dict[int, int] = {}
    try:
        raw_text = raw_bytes.decode("utf-8")
        data: object = json.loads(
            raw_text,
            object_pairs_hook=lambda pairs: _decode_role_pairs(pairs, object_depths),
            parse_constant=_reject_json_constant,
            parse_int=_ignore_json_number,
            parse_float=_ignore_json_number,
        )
    except (UnicodeDecodeError, ValueError, RecursionError):
        return None
    return data if isinstance(data, dict) else None
