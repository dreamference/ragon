"""Primary-side serving of the verified plugin mirror and node local plugin index (V18 serve, Q4)."""

import hashlib
import hmac
import io
import json
import os
import re
import secrets
import shutil
import subprocess
import tarfile
import time
import urllib.parse
import zlib
from collections.abc import Callable
from datetime import UTC, datetime
from http import HTTPStatus
from pathlib import Path
from typing import TYPE_CHECKING, Any, Final

from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_plugin_git import GIT_PREFIX, AccountsPluginGit
from dreamference.accounts.accounts_remote_io import exclusive, read_json_strict, write_json

if TYPE_CHECKING:
    from dreamference.accounts.accounts_oauth import AccountsOauth, Answer

ARCHIVE_NAME: Final[str] = "plugins-mirror.tar.zst"
CATALOGUE_NAME: Final[str] = "catalogue.json"
MANIFEST_NAME: Final[str] = "manifest.json"
INSTALLED_FILE: Final[str] = "plugins-installed.json"
GIT_CACHE_DIR: Final[str] = "plugins-git-cache"
LOCAL_INDEX_DIR: Final[str] = "plugins-local"
PS_PREFIX: Final[str] = "/backend-api/ps/plugins"
FEATURED_PATH: Final[str] = "/backend-api/plugins/featured"
PUBLIC_HOST_HEADER: Final[str] = "x-ragon-public-host"
SCHEMA_VERSION: Final[int] = 1
MAX_DECOMPRESSED_BYTES: Final[int] = 512 * 1024 * 1024
MAX_MEMBER_BYTES: Final[int] = 64 * 1024 * 1024
MAX_SNAPSHOT_BUNDLE_BYTES: Final[int] = 512 * 1024 * 1024
MAX_MEMBERS: Final[int] = 4096
MAX_PLUGINS: Final[int] = 2048
MAX_INSTALLED_PER_USER: Final[int] = 512
DEFAULT_PAGE_LIMIT: Final[int] = 200
MAX_PAGE_LIMIT: Final[int] = 200
MAX_PAGE_DIGITS: Final[int] = 12
FEATURED_LIMIT: Final[int] = 12
SUGGESTED_LIMIT: Final[int] = 20
TICKET_TTL_S: Final[int] = 300
TICKET_DIGEST_LEN: Final[int] = 32
READ_CHUNK: Final[int] = 65536
LOOPBACK_ACCOUNTS_HOST: Final[str] = "127.0.0.1:18100"
AIRGAPPED_ON: Final[str] = "on"
SCOPE_GLOBAL: Final[str] = "GLOBAL"
TRUE_WORD: Final[str] = "true"
BUNDLE_INFIX: Final[str] = "/bundle/"
BUNDLE_SEGMENT: Final[str] = "bundle"
SKILLS_SEGMENT: Final[str] = "skills"
SUBPATH_PARTS: Final[int] = 3
TAIL_SHARED: Final[str] = "workspace/shared"
TAIL_SUGGESTED: Final[str] = "suggested/codex"
TAIL_INSTALLED: Final[str] = "installed"
TAIL_SEARCH: Final[str] = "search"
ACTION_INSTALL: Final[str] = "install"
BACKSLASH: Final[str] = "\\"
DOT_PARTS: Final[frozenset[str]] = frozenset({"", ".", ".."})
PLUGIN_ID_RE: Final[re.Pattern[str]] = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$")
HOST_HEADER_RE: Final[re.Pattern[str]] = re.compile(r"^[A-Za-z0-9.\[\]:-]{1,253}$")
URL_RE: Final[re.Pattern[str]] = re.compile(r"https?://\S+", re.IGNORECASE)
BUNDLE_TICKET_RE: Final[re.Pattern[str]] = re.compile(r"^(\d{1,12})-([0-9a-f]{32})\.tar\.gz$")


class AccountsPluginMirror:
    """Serves the verified plugin mirror, node local plugins, per-user installs and Git mirror."""

    def __init__(
        self,
        oauth: "AccountsOauth",
        archive_path: Path | None = None,
        local_index_dir: Path | None = None,
        airgapped: Callable[[], bool] | None = None,
        clock: Callable[[], float] = time.time,
    ) -> None:
        """Bind the plugin mirror service to the primary's ``AccountsOauth``.

        Args:
            oauth: The primary's OAuth and accounts router.
            archive_path: Override path to ``plugins-mirror.tar.zst``.
            local_index_dir: Override path to the node's local plugin index directory.
            airgapped: Callable returning True when ``/airgapped`` is ``on``.
            clock: Wall-clock provider in epoch seconds.
        """
        self.oauth = oauth
        folder = oauth.store.path.parent
        self.installed_path = folder / INSTALLED_FILE
        self.archive_override = archive_path
        self.local_override = local_index_dir
        self._airgapped_fn = airgapped
        self.clock = clock
        self._ticket_secret = secrets.token_bytes(32)
        self.git = AccountsPluginGit(folder / GIT_CACHE_DIR)
        self._cached_key: tuple[object, ...] | None = None
        self._cached_digest: str = ""
        self._cached_plugins: dict[str, dict[str, Any]] = {}

    @classmethod
    def default_install_dir(cls) -> Path:
        """Return the Ragon install folder (``$RAGON_INSTALL_DIR`` or ``~/.local/share/dreamference/ragon``)."""
        override = os.environ.get("RAGON_INSTALL_DIR", "").strip()
        if override:
            return Path(override)
        return Path("~/.local/share/dreamference/ragon").expanduser()

    def archive_file(self) -> Path:
        """Return the path of ``plugins-mirror.tar.zst``."""
        return self.archive_override or (self.default_install_dir() / ARCHIVE_NAME)

    def local_dir(self) -> Path:
        """Return the node's own local plugin index directory (AUTH §5.9)."""
        return self.local_override or (self.default_install_dir() / LOCAL_INDEX_DIR)

    def is_airgapped(self) -> bool:
        """Return True when ``/airgapped`` is ``on`` on this node."""
        if self._airgapped_fn is not None:
            return self._airgapped_fn()
        if os.environ.get("DREAMFERENCE_RAGON_AIRGAPPED", "").strip().lower() == AIRGAPPED_ON:
            return True
        from dreamference.config.airgapped_resolver import AirgappedResolver
        from dreamference.config.dreamference_config import DreamferenceConfig

        if Path(AirgappedResolver.binary()).is_file():
            return DreamferenceConfig.resolve_airgapped_level() == AIRGAPPED_ON
        return DreamferenceConfig().ragon_airgapped == AIRGAPPED_ON

    # ----- archive verification & loading -------------------------------------------------

    @classmethod
    def _sha256(cls, data: bytes) -> str:
        return hashlib.sha256(data).hexdigest()

    @classmethod
    def _read_bounded(cls, stream: io.BufferedReader | Any, limit: int) -> bytes:  # noqa: ANN401
        chunks: list[bytes] = []
        total = 0
        while True:
            chunk = stream.read(min(READ_CHUNK, limit + 1 - total))
            if not chunk:
                return b"".join(chunks)
            total += len(chunk)
            if total > limit:
                raise ValueError("archive exceeds byte limit")
            chunks.append(chunk)

    @classmethod
    def _read_and_verify_archive(cls, archive: Path) -> dict[str, dict[str, Any]]:
        """Decompress, verify every manifest checksum and return verified plugins by id."""
        if shutil.which("zstd") is None:
            raise ValueError("zstd is not installed")
        with subprocess.Popen(
            ["zstd", "-q", "-d", "-c", str(archive)],
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
        ) as proc:
            if proc.stdout is None:
                raise ValueError("cannot open zstd stdout")
            try:
                tar_data = cls._read_bounded(proc.stdout, MAX_DECOMPRESSED_BYTES)
            except ValueError:
                proc.kill()
                raise
            if proc.wait() != 0:
                raise ValueError("zstd failed to decompress plugin mirror")

        members = cls._unpack_tar_members(tar_data)
        manifest = json.loads(members[MANIFEST_NAME])
        if not isinstance(manifest, dict) or manifest.get("schema") != SCHEMA_VERSION:
            raise ValueError("unsupported manifest schema")
        listed = manifest.get("files")
        manifest_plugins = manifest.get("plugins")
        if not isinstance(listed, dict) or not isinstance(manifest_plugins, list):
            raise ValueError("invalid manifest lists")
        if CATALOGUE_NAME not in listed or len(manifest_plugins) > MAX_PLUGINS:
            raise ValueError("invalid manifest catalogue")
        cls._verify_member_digests(members, listed, manifest_plugins)
        return cls._parse_verified_catalogue(members, listed)

    @classmethod
    def _unpack_tar_members(cls, tar_data: bytes) -> dict[str, bytes]:
        members: dict[str, bytes] = {}
        headers_seen = 0
        total = 0
        with tarfile.open(fileobj=io.BytesIO(tar_data), mode="r:") as tar:
            for member in tar:
                headers_seen += 1
                if headers_seen > MAX_MEMBERS:
                    raise ValueError("too many archive members")
                parts = member.name.split("/")
                if (
                    not member.isfile()
                    or BACKSLASH in member.name
                    or any(p in DOT_PARTS for p in parts)
                    or member.name in members
                ):
                    raise ValueError(f"unsafe or duplicate archive member {member.name!r}")
                total += member.size
                if member.size > MAX_MEMBER_BYTES or total > MAX_DECOMPRESSED_BYTES:
                    raise ValueError("archive member exceeds size cap")
                extracted = tar.extractfile(member)
                if extracted is None:
                    raise ValueError(f"unreadable member {member.name!r}")
                members[member.name] = extracted.read()
        if MANIFEST_NAME not in members or CATALOGUE_NAME not in members:
            raise ValueError("manifest.json or catalogue.json missing")
        return members

    @classmethod
    def _verify_member_digests(
        cls,
        members: dict[str, bytes],
        listed: dict[str, Any],
        manifest_plugins: list[Any],
    ) -> None:
        if URL_RE.search(members[CATALOGUE_NAME].decode("utf-8", errors="replace")):
            raise ValueError("catalogue.json carries an external URL")
        for path, digest in listed.items():
            if path not in members or cls._sha256(members[path]) != digest:
                raise ValueError(f"checksum mismatch for {path}")
        for path in members:
            if path != MANIFEST_NAME and path not in listed:
                raise ValueError(f"unlisted archive member {path}")
        for entry in manifest_plugins:
            if not isinstance(entry, dict) or entry.get("path") not in listed:
                raise ValueError("plugin entry references unlisted file")
            if entry.get("sha256") != listed[entry["path"]]:
                raise ValueError("plugin digest differs from file digest")

    @classmethod
    def _parse_verified_catalogue(
        cls, members: dict[str, bytes], listed: dict[str, Any]
    ) -> dict[str, dict[str, Any]]:
        cat_doc = json.loads(members[CATALOGUE_NAME])
        raw_plugins = cat_doc.get("plugins", []) if isinstance(cat_doc, dict) else []
        loaded: dict[str, dict[str, Any]] = {}
        for item in raw_plugins if isinstance(raw_plugins, list) else []:
            if not isinstance(item, dict):
                continue
            name = str(item.get("name") or "")
            source_path = str(item.get("source_path") or item.get("path") or "")
            if not PLUGIN_ID_RE.fullmatch(name) or source_path not in listed:
                continue
            loaded[name] = {**item, "bundle": members[source_path]}
        return loaded

    @classmethod
    def _merge_local_bundles(
        cls, folder: Path, plugins: dict[str, dict[str, Any]], remaining: int
    ) -> None:
        """Merge operator-placed bundles into the snapshot's remaining byte budget."""
        if not folder.is_dir():
            return
        for bundle_file in sorted(folder.glob("*.tar.gz")):
            if bundle_file.is_symlink():
                continue
            stem = bundle_file.name[: -len(".tar.gz")]
            if not PLUGIN_ID_RE.fullmatch(stem):
                continue
            previous = plugins.get(stem)
            replaced_bytes = len(previous["bundle"]) if previous is not None else 0
            limit = min(MAX_MEMBER_BYTES, remaining + replaced_bytes)
            try:
                if not bundle_file.is_file() or bundle_file.stat().st_size > limit:
                    continue
                with bundle_file.open("rb") as stream:
                    raw = cls._read_bounded(stream, limit)
                meta = cls._inspect_bundle_manifest(stem, raw)
            except (OSError, EOFError, zlib.error, tarfile.TarError, ValueError):
                continue
            if meta is not None:
                plugins[stem] = {**meta, "bundle": raw, "sha256": cls._sha256(raw)}
                remaining += replaced_bytes - len(raw)

    @classmethod
    def _inspect_bundle_manifest(cls, name: str, bundle_bytes: bytes) -> dict[str, Any] | None:
        with tarfile.open(fileobj=io.BytesIO(bundle_bytes), mode="r:gz") as tar:
            try:
                member = tar.getmember(".codex-plugin/plugin.json")
            except KeyError:
                return None
            if not member.isfile() or member.size > READ_CHUNK:
                return None
            extracted = tar.extractfile(member)
            if extracted is None:
                return None
            doc = json.loads(extracted.read())
        if not isinstance(doc, dict):
            return None
        raw_iface = doc.get("interface")
        interface: dict[str, Any] = raw_iface if isinstance(raw_iface, dict) else {}
        display_name = str(interface.get("displayName") or name)[:64]
        description = URL_RE.sub("", str(doc.get("description") or display_name)).strip()[:512]
        return {
            "name": name,
            "version": str(doc.get("version") or "0.1.0")[:64],
            "display_name": display_name,
            "description": description,
            "short_description": URL_RE.sub(
                "", str(interface.get("shortDescription") or description)
            ).strip()[:256],
            "long_description": URL_RE.sub(
                "", str(interface.get("longDescription") or description)
            ).strip()[:2048],
            "developer_name": str(interface.get("developerName") or "")[:128],
            "category": str(interface.get("category") or "Local")[:64],
            "capabilities": [],
            "brand_color": str(interface.get("brandColor") or "")[:32],
            "default_prompts": [],
            "keywords": [],
            "installation_policy": "AVAILABLE",
            "authentication_policy": "ON_INSTALL",
            "skills": [],
            "mcp_servers": [],
        }

    def snapshot(self) -> tuple[str, dict[str, dict[str, Any]]] | None:
        """Return ``(snapshot_digest, plugins_by_id)``, or None if the mirror archive is corrupt."""
        archive = self.archive_file()
        local_folder = self.local_dir()
        archive_stat = (
            (archive.stat().st_mtime_ns, archive.stat().st_size) if archive.is_file() else None
        )
        local_stat = (
            tuple(
                (p.name, p.stat().st_mtime_ns, p.stat().st_size)
                for p in sorted(local_folder.glob("*.tar.gz"))
                if not p.is_symlink()
            )
            if local_folder.is_dir()
            else ()
        )
        cache_key = (archive_stat, local_stat)
        if self._cached_key == cache_key:
            return self._cached_digest, self._cached_plugins

        merged: dict[str, dict[str, Any]] = {}
        if archive_stat is not None:
            try:
                merged.update(self._read_and_verify_archive(archive))
            except (OSError, subprocess.SubprocessError, tarfile.TarError, ValueError) as error:
                self.oauth.log(f"plugin mirror verification failed: {error}")
                return None

        remaining = MAX_SNAPSHOT_BUNDLE_BYTES - sum(len(item["bundle"]) for item in merged.values())
        if remaining < 0:
            self.oauth.log("plugin mirror exceeds snapshot bundle byte limit")
            return None
        self._merge_local_bundles(local_folder, merged, remaining)
        digest_src = "|".join(f"{k}:{merged[k]['sha256']}" for k in sorted(merged)).encode("utf-8")
        self._cached_digest = self._sha256(digest_src)
        self._cached_plugins = merged
        self._cached_key = cache_key
        return self._cached_digest, merged

    # ----- tickets & Codex wire projections -----------------------------------------------

    def mint_bundle_ticket(self, plugin_id: str) -> str:
        """Mint a short-lived HMAC path ticket so unmodified Codex can download ``bundle.tar.gz``."""
        exp = int(self.clock()) + TICKET_TTL_S
        msg = f"{plugin_id}:{exp}".encode()
        mac = hmac.new(self._ticket_secret, msg, hashlib.sha256).hexdigest()[:TICKET_DIGEST_LEN]
        return f"{exp}-{mac}"

    def verify_bundle_ticket(self, plugin_id: str, filename: str) -> bool:
        """Verify an HMAC path ticket ``<exp>-<mac>.tar.gz``."""
        match = BUNDLE_TICKET_RE.fullmatch(filename)
        if match is None:
            return False
        exp = int(match.group(1))
        if exp < int(self.clock()):
            return False
        msg = f"{plugin_id}:{exp}".encode()
        want = hmac.new(self._ticket_secret, msg, hashlib.sha256).hexdigest()[:TICKET_DIGEST_LEN]
        return hmac.compare_digest(match.group(2), want)

    def public_origin(self, headers: dict[str, str]) -> str:
        """Resolve the externally reachable ``scheme://host:port`` for ``bundle_download_url``."""
        issuer_parts = urllib.parse.urlsplit(self.oauth.signer.issuer)
        scheme = issuer_parts.scheme or "https"
        for key in (PUBLIC_HOST_HEADER, "host"):
            candidate = headers.get(key, "").strip()
            if (
                candidate
                and candidate != LOOPBACK_ACCOUNTS_HOST
                and HOST_HEADER_RE.fullmatch(candidate)
            ):
                return f"{scheme}://{candidate}"
        return self.oauth.signer.issuer.rstrip("/")

    def to_directory_item(
        self,
        entry: dict[str, Any],
        headers: dict[str, str],
        include_download_url: bool = False,
    ) -> dict[str, Any]:
        """Project one plugin entry into Codex's ``RemotePluginDirectoryItem`` JSON shape."""
        plugin_id = str(entry["name"])
        prompts = list(entry.get("default_prompts") or [])
        bundle_url = (
            f"{self.public_origin(headers)}{PS_PREFIX}/{plugin_id}/bundle/"
            f"{self.mint_bundle_ticket(plugin_id)}.tar.gz"
            if include_download_url
            else None
        )
        short_desc = entry.get("short_description") or entry.get("description") or plugin_id
        long_desc = entry.get("long_description") or entry.get("description") or short_desc
        return {
            "id": plugin_id,
            "name": plugin_id,
            "canonical_app_id": None,
            "scope": "GLOBAL",
            "installation_policy": entry.get("installation_policy") or "AVAILABLE",
            "authentication_policy": entry.get("authentication_policy") or "ON_INSTALL",
            "status": "AVAILABLE",
            "release": {
                "version": str(entry.get("version") or "0.1.0"),
                "display_name": str(entry.get("display_name") or plugin_id),
                "description": str(entry.get("description") or short_desc),
                "bundle_download_url": bundle_url,
                "app_ids": [],
                "app_templates": [],
                "keywords": list(entry.get("keywords") or []),
                "interface": {
                    "short_description": str(short_desc),
                    "long_description": str(long_desc),
                    "developer_name": entry.get("developer_name") or None,
                    "category": entry.get("category") or None,
                    "capabilities": list(entry.get("capabilities") or []),
                    "website_url": None,
                    "privacy_policy_url": None,
                    "terms_of_service_url": None,
                    "brand_color": entry.get("brand_color") or None,
                    "default_prompt": prompts[0] if prompts else None,
                    "default_prompts": prompts or None,
                    "composer_icon_url": None,
                    "logo_url": None,
                    "logo_url_dark": None,
                    "screenshot_urls": [],
                },
                "skills": [
                    {
                        "name": str(skill["name"]),
                        "description": str(skill.get("description") or ""),
                        "interface": None,
                    }
                    for skill in (entry.get("skills") or [])
                    if isinstance(skill, dict) and skill.get("name")
                ],
                "mcp_servers": [
                    {"key": str(srv["key"])}
                    for srv in (entry.get("mcp_servers") or [])
                    if isinstance(srv, dict) and srv.get("key")
                ],
            },
        }

    # ----- per-account installed plugins store --------------------------------------------

    def _read_installed_all(self) -> dict[str, dict[str, dict[str, str]]]:
        data = read_json_strict(self.installed_path)
        if data is None:
            return {}
        if not isinstance(data, dict):
            raise AccountsError("The stored plugin state is damaged; nothing was changed.")
        return data

    def user_installed(self, user_id: str) -> dict[str, dict[str, str]]:
        """Return installed plugin records ``{plugin_id: {"installed_at": iso}}`` for ``user_id``."""
        raw = self._read_installed_all().get(user_id, {})
        return dict(raw) if isinstance(raw, dict) else {}

    def record_install(self, user_id: str, plugin_id: str) -> None:
        """Record ``plugin_id`` as installed for ``user_id``."""
        stamp = datetime.fromtimestamp(self.clock(), tz=UTC).isoformat().replace("+00:00", "Z")
        with exclusive(self.installed_path):
            state = self._read_installed_all()
            current = dict(state.get(user_id) or {})
            if plugin_id not in current and len(current) >= MAX_INSTALLED_PER_USER:
                raise AccountsError("Installed plugin limit reached.")
            current.setdefault(plugin_id, {"installed_at": stamp})
            state[user_id] = current
            write_json(self.installed_path, state)

    def record_uninstall(self, user_id: str, plugin_id: str) -> None:
        """Remove ``plugin_id`` from ``user_id``'s installed plugin records."""
        with exclusive(self.installed_path):
            state = self._read_installed_all()
            current = dict(state.get(user_id) or {})
            current.pop(plugin_id, None)
            if current:
                state[user_id] = current
            else:
                state.pop(user_id, None)
            write_json(self.installed_path, state)

    # ----- HTTP route dispatch ------------------------------------------------------------

    @classmethod
    def handles(cls, route: str) -> bool:
        """Return True when ``route`` belongs to the plugin mirror or its Git repository."""
        return route in (FEATURED_PATH, PS_PREFIX, GIT_PREFIX) or route.startswith(
            (PS_PREFIX + "/", GIT_PREFIX + "/")
        )

    @classmethod
    def _paginate(
        cls, items: list[dict[str, Any]], query: dict[str, list[str]]
    ) -> tuple[list[dict[str, Any]], str | None] | None:
        raw_limit = query.get("limit", [str(DEFAULT_PAGE_LIMIT)])[0]
        raw_token = query.get("pageToken", ["0"])[0]
        if not raw_limit.isascii() or not raw_limit.isdecimal() or len(raw_limit) > MAX_PAGE_DIGITS:
            return None
        if not raw_token.isascii() or not raw_token.isdecimal() or len(raw_token) > MAX_PAGE_DIGITS:
            return None
        limit = max(1, min(MAX_PAGE_LIMIT, int(raw_limit)))
        start = int(raw_token)
        end = start + limit
        next_token = str(end) if end < len(items) else None
        return items[start:end], next_token

    @classmethod
    def _read_skill_markdown(cls, bundle_bytes: bytes, skill_name: str) -> str | None:
        target = f"skills/{skill_name}/SKILL.md"
        with tarfile.open(fileobj=io.BytesIO(bundle_bytes), mode="r:gz") as tar:
            try:
                member = tar.getmember(target)
            except KeyError:
                return None
            if not member.isfile() or member.size > MAX_MEMBER_BYTES:
                return None
            extracted = tar.extractfile(member)
            return extracted.read().decode("utf-8", errors="replace") if extracted else None

    def handle(self, method: str, route: str, headers: dict[str, str]) -> "Answer":
        """Dispatch a ``/backend-api/ps/plugins/*``, ``/plugins/featured`` or ``.git`` request.

        Only a ticketed bundle download is answered without sign-in (its HMAC ticket is the
        credential); the Git repository carries the node's own plugins and needs a caller.
        """
        if route.startswith(PS_PREFIX + "/") and BUNDLE_INFIX in route:
            return self._handle_ticket_bundle(method, route[len(PS_PREFIX) + 1 :])

        found = self.oauth.caller(headers)
        if found is None:
            return self.oauth.unauthorized()
        if route == GIT_PREFIX or route.startswith(GIT_PREFIX + "/"):
            return self._handle_git(method, route)
        user = found[0]
        query = urllib.parse.parse_qs(headers.get(":query", ""))

        if route == FEATURED_PATH:
            return self.oauth.only(method, "GET") or self._handle_featured()

        tail = route[len(PS_PREFIX) :].strip("/")
        return self._dispatch_ps(method, tail, user, query, headers)

    def _handle_git(self, method: str, route: str) -> "Answer":
        checked = self.oauth.only(method, "GET", "HEAD")
        if checked is not None:
            return checked
        if self.is_airgapped():
            return self.oauth.api_error(
                HTTPStatus.FORBIDDEN, "airgapped", "Plugins are off while /airgapped is on."
            )
        subpath = route[len(GIT_PREFIX) :].lstrip("/")
        loaded = self.snapshot()
        if loaded is None:
            return self.oauth.api_error(
                HTTPStatus.SERVICE_UNAVAILABLE,
                "mirror_damaged",
                "The plugin mirror failed verification.",
            )
        digest, plugins = loaded
        found = self.git.read_object(subpath, digest, plugins)
        if found is None:
            return self.oauth.api_error(HTTPStatus.NOT_FOUND, "not_found", f"Not found: {route}")
        content_type, raw = found
        return HTTPStatus.OK, {"Content-Type": content_type}, raw

    def _handle_ticket_bundle(self, method: str, tail: str) -> "Answer":
        checked = self.oauth.only(method, "GET", "HEAD")
        if checked is not None or self.is_airgapped():
            return checked or self.oauth.api_error(
                HTTPStatus.FORBIDDEN, "airgapped", "Plugins are off while /airgapped is on."
            )
        parts = tail.split("/")
        if (
            len(parts) != SUBPATH_PARTS
            or parts[1] != BUNDLE_SEGMENT
            or not PLUGIN_ID_RE.fullmatch(parts[0])
        ):
            return self.oauth.api_error(HTTPStatus.NOT_FOUND, "not_found", "Unknown bundle path.")
        if not self.verify_bundle_ticket(parts[0], parts[2]):
            return self.oauth.unauthorized()
        loaded = self.snapshot()
        if loaded is None:
            return self.oauth.api_error(
                HTTPStatus.SERVICE_UNAVAILABLE,
                "mirror_damaged",
                "The plugin mirror failed verification.",
            )
        entry = loaded[1].get(parts[0])
        return (
            (HTTPStatus.OK, {"Content-Type": "application/gzip"}, entry["bundle"])
            if entry is not None
            else self.oauth.api_error(HTTPStatus.NOT_FOUND, "not_found", "Unknown plugin.")
        )

    def _handle_featured(self) -> "Answer":
        if self.is_airgapped():
            return HTTPStatus.OK, {}, []
        loaded = self.snapshot()
        if loaded is None:
            return self.oauth.api_error(
                HTTPStatus.SERVICE_UNAVAILABLE,
                "mirror_damaged",
                "The plugin mirror failed verification.",
            )
        return HTTPStatus.OK, {}, sorted(loaded[1])[:FEATURED_LIMIT]

    def _dispatch_ps(
        self,
        method: str,
        tail: str,
        user: dict[str, Any],
        query: dict[str, list[str]],
        headers: dict[str, str],
    ) -> "Answer":
        read_routes = {"list", TAIL_SEARCH, TAIL_SUGGESTED, TAIL_SHARED, TAIL_INSTALLED}
        if tail in read_routes:
            checked = self.oauth.only(method, "GET")
            return checked or self._handle_collection(tail, user, query, headers)
        if self.is_airgapped():
            return self.oauth.api_error(
                HTTPStatus.FORBIDDEN, "airgapped", "Plugins are off while /airgapped is on."
            )
        loaded = self.snapshot()
        if loaded is None:
            return self.oauth.api_error(
                HTTPStatus.SERVICE_UNAVAILABLE,
                "mirror_damaged",
                "The plugin mirror failed verification.",
            )
        return self._handle_item(method, tail, user, query, headers, loaded[1])

    def _handle_collection(
        self,
        tail: str,
        user: dict[str, Any],
        query: dict[str, list[str]],
        headers: dict[str, str],
    ) -> "Answer":
        empty_page = {"plugins": [], "pagination": {"next_page_token": None}}
        if self.is_airgapped() or tail == TAIL_SHARED:
            body: dict[str, Any] = (
                {"enabled": False, "plugins": []} if tail == TAIL_SUGGESTED else empty_page
            )
            return HTTPStatus.OK, {}, body
        loaded = self.snapshot()
        if loaded is None:
            return self.oauth.api_error(
                HTTPStatus.SERVICE_UNAVAILABLE,
                "mirror_damaged",
                "The plugin mirror failed verification.",
            )
        plugins = loaded[1]
        if tail == TAIL_SUGGESTED:
            scope = query.get("scope", [SCOPE_GLOBAL])[0].upper()
            suggested = (
                [
                    {
                        "id": name,
                        "name": name,
                        "display_name": str(plugins[name].get("display_name") or name),
                    }
                    for name in sorted(plugins)[:SUGGESTED_LIMIT]
                ]
                if scope == SCOPE_GLOBAL
                else []
            )
            return HTTPStatus.OK, {}, {"enabled": True, "plugins": suggested}
        if tail == TAIL_INSTALLED:
            return self._handle_installed(user["user_id"], query, headers, plugins)
        return self._handle_list_or_search(tail, query, headers, plugins)

    def _handle_installed(
        self,
        user_id: str,
        query: dict[str, list[str]],
        headers: dict[str, str],
        plugins: dict[str, dict[str, Any]],
    ) -> "Answer":
        scope = query.get("scope", ["ALL"])[0].upper()
        if scope not in ("ALL", SCOPE_GLOBAL):
            return HTTPStatus.OK, {}, {"plugins": [], "pagination": {"next_page_token": None}}
        include_urls = query.get("includeDownloadUrls", ["false"])[0].lower() == TRUE_WORD
        try:
            records = self.user_installed(user_id)
        except AccountsError as error:
            return self.oauth.api_error(HTTPStatus.SERVICE_UNAVAILABLE, "state_damaged", str(error))
        items = [
            {
                **self.to_directory_item(plugins[pid], headers, include_download_url=include_urls),
                "installed_at": meta.get("installed_at"),
                "enabled": True,
                "disabled_skill_names": [],
            }
            for pid, meta in sorted(records.items())
            if pid in plugins
        ]
        paged = self._paginate(items, query)
        if paged is None:
            return self.oauth.api_error(
                HTTPStatus.BAD_REQUEST, "invalid_query", "Invalid page query."
            )
        return HTTPStatus.OK, {}, {"plugins": paged[0], "pagination": {"next_page_token": paged[1]}}

    def _handle_list_or_search(
        self,
        tail: str,
        query: dict[str, list[str]],
        headers: dict[str, str],
        plugins: dict[str, dict[str, Any]],
    ) -> "Answer":
        scope = query.get("scope", [SCOPE_GLOBAL])[0].upper()
        if scope != SCOPE_GLOBAL:
            return HTTPStatus.OK, {}, {"plugins": [], "pagination": {"next_page_token": None}}
        needle = query.get("q", [""])[0].strip().lower() if tail == TAIL_SEARCH else ""
        matched = []
        for name in sorted(plugins):
            entry = plugins[name]
            if needle and not self._matches_query(entry, needle):
                continue
            matched.append(self.to_directory_item(entry, headers))
        paged = self._paginate(matched, query)
        if paged is None:
            return self.oauth.api_error(
                HTTPStatus.BAD_REQUEST, "invalid_query", "Invalid page query."
            )
        return HTTPStatus.OK, {}, {"plugins": paged[0], "pagination": {"next_page_token": paged[1]}}

    @classmethod
    def _matches_query(cls, entry: dict[str, Any], needle: str) -> bool:
        haystack = " ".join(
            [
                str(entry.get("name") or ""),
                str(entry.get("display_name") or ""),
                str(entry.get("description") or ""),
                str(entry.get("category") or ""),
                " ".join(str(k) for k in (entry.get("keywords") or [])),
            ]
        ).lower()
        return needle in haystack

    def _handle_item(  # noqa: PLR0911
        self,
        method: str,
        tail: str,
        user: dict[str, Any],
        query: dict[str, list[str]],
        headers: dict[str, str],
        plugins: dict[str, dict[str, Any]],
    ) -> "Answer":
        parts = [p for p in tail.split("/") if p]
        if not parts or not PLUGIN_ID_RE.fullmatch(parts[0]):
            return self.oauth.api_error(HTTPStatus.NOT_FOUND, "unknown_url", "Unknown plugin path.")
        entry = plugins.get(parts[0])
        if entry is None:
            return self.oauth.api_error(
                HTTPStatus.NOT_FOUND, "not_found", f"Unknown plugin {parts[0]}."
            )
        if len(parts) == 1:
            checked = self.oauth.only(method, "GET")
            include_urls = query.get("includeDownloadUrls", ["false"])[0].lower() == TRUE_WORD
            return checked or (
                HTTPStatus.OK,
                {},
                self.to_directory_item(entry, headers, include_download_url=include_urls),
            )
        if parts[1:] == ["bundle.tar.gz"]:
            checked = self.oauth.only(method, "GET", "HEAD")
            return checked or (HTTPStatus.OK, {"Content-Type": "application/gzip"}, entry["bundle"])
        if parts[1:] in ([ACTION_INSTALL], ["uninstall"]):
            return self._handle_mutation(
                method, parts[0], parts[1] == ACTION_INSTALL, user["user_id"]
            )
        if (
            len(parts) == SUBPATH_PARTS
            and parts[1] == SKILLS_SEGMENT
            and PLUGIN_ID_RE.fullmatch(parts[2])
        ):
            checked = self.oauth.only(method, "GET")
            if checked is not None:
                return checked
            skill_md = self._read_skill_markdown(entry["bundle"], parts[2])
            if skill_md is None:
                return self.oauth.api_error(HTTPStatus.NOT_FOUND, "not_found", "Unknown skill.")
            return (
                HTTPStatus.OK,
                {},
                {"plugin_id": parts[0], "name": parts[2], "skill_md_contents": skill_md},
            )
        return self.oauth.api_error(HTTPStatus.NOT_FOUND, "unknown_url", "Unknown plugin path.")

    def _handle_mutation(
        self, method: str, plugin_id: str, installing: bool, user_id: str
    ) -> "Answer":
        checked = self.oauth.only(method, "POST")
        if checked is not None:
            return checked
        try:
            if installing:
                self.record_install(user_id, plugin_id)
            else:
                self.record_uninstall(user_id, plugin_id)
        except AccountsError as error:
            return self.oauth.api_error(
                HTTPStatus.BAD_REQUEST, "plugin_mutation_refused", str(error)
            )
        return (
            HTTPStatus.OK,
            {},
            {
                "id": plugin_id,
                "enabled": installing,
                "app_ids_needing_auth": [] if installing else None,
            },
        )
