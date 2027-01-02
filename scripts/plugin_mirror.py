"""Build and refresh the plugin mirror shipped inside every release (RS-6, S26, V18 build, Q4).

A release-build step on the project's build machines reads the repository's pinned plugin manifest
(``.github/release-plugins-mirror.json``, refreshed at each Ragon release by ``refresh`` and never
by a timer), fetches the immutable upstream archive at the pinned commit, checks its SHA-256 and
every kept plugin bundle's SHA-256, drops plugins whose licence forbids redistribution (each drop
is logged), and writes ``plugins-mirror.tar.zst`` holding ``manifest.json``, ``catalogue.json`` and
``plugins/<name>/source.tar.gz`` for every kept plugin. Only the build machines contact the vendor:
the upstream address goes to the release's egress notes file outside ``dist/``, never into the
archive and never onto a user's node.

``verify`` checks an archive without any network access (test T18): the manifest parses, every file
it lists is present, every checksum matches, and the shipped catalogue carries no external URL.

Usage:
  plugin_mirror.py build --pins .github/release-plugins-mirror.json --out DIR --notes-out FILE
  plugin_mirror.py build --catalogue-url URL --catalogue-sha256 HEX --pinned-date YYYY-MM-DD
      --allowed-host HOST [--allowed-host HOST ...] --out DIR --notes-out FILE
  plugin_mirror.py refresh [--pins .github/release-plugins-mirror.json] [--repo openai/plugins]
      [--commit SHA] [--pinned-date YYYY-MM-DD]
  plugin_mirror.py verify ARCHIVE

Standard library plus the ``zstd`` command line tool.
"""

import argparse
import gzip
import hashlib
import io
import json
import re
import subprocess
import sys
import tarfile
import tempfile
import urllib.error
import urllib.parse
import urllib.request
from collections.abc import Callable
from dataclasses import dataclass
from datetime import UTC
from email.utils import parsedate_to_datetime
from pathlib import Path
from random import uniform
from time import sleep, time
from typing import Any, BinaryIO

ARCHIVE_NAME = "plugins-mirror.tar.zst"
EGRESS_NOTES_NAME = "plugins-mirror-egress.txt"
CATALOGUE_NAME = "catalogue.json"
DEFAULT_PINS_PATH = Path(".github/release-plugins-mirror.json")
DEFAULT_UPSTREAM_REPO = "openai/plugins"
MAX_REQUESTS = 4
RETRY_STATUSES = frozenset({429, 502, 503, 504})
RETRY_DELAYS = (5, 15, 45)
MAX_RETRY_AFTER = 60
MANIFEST_NAME = "manifest.json"
SCHEMA = 1

# Licences that allow redistribution. A plugin with no licence, or any other one, is dropped.
REDISTRIBUTABLE = frozenset(
    {
        "0BSD",
        "Apache-2.0",
        "BSD-2-Clause",
        "BSD-3-Clause",
        "CC0-1.0",
        "ISC",
        "MIT",
        "MPL-2.0",
        "Unlicense",
    }
)

_ALLOWED_INSTALL_POLICIES = frozenset({"AVAILABLE", "INSTALLED_BY_DEFAULT", "NOT_AVAILABLE"})
_ALLOWED_AUTH_POLICIES = frozenset({"ON_INSTALL", "ON_USE"})
_COMMIT_RE = re.compile(r"[0-9a-f]{40}")
_DATE_RE = re.compile(r"\d{4}-\d{2}-\d{2}")
_HEX64_RE = re.compile(r"[0-9a-fA-F]{64}")
_HOST = re.compile(r"[a-z0-9]([a-z0-9.-]{0,251}[a-z0-9])?")
_REPO_RE = re.compile(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+")
_URL_TOKEN_RE = re.compile(r"https?://\S+", re.IGNORECASE)


class MirrorError(Exception):
    """A fetch, pin check or archive read that must stop the build (fail closed)."""


class UnapprovedSource(MirrorError):
    """The address in the pinned catalogue is ineligible for mirroring."""


@dataclass(frozen=True)
class Limits:
    """Size and entry caps enforced while streaming downloads and archives."""

    catalogue_bytes: int = 8 * 1024 * 1024
    source_bytes: int = 64 * 1024 * 1024
    total_bytes: int = 1024 * 1024 * 1024
    members: int = 4096
    upstream_members: int = 65536
    plugins: int = 2048


@dataclass
class Response:
    """One answer of the transport; redirects are NOT followed by the transport."""

    status: int
    stream: BinaryIO
    location: str | None = None
    content_length: int | None = None
    retry_after: str | None = None


Transport = Callable[[str], Response]
Fetcher = Callable[[str], bytes]


def sha256(data: bytes) -> str:
    """Lower-case hex SHA-256 of ``data``."""
    return hashlib.sha256(data).hexdigest()


def check_url(url: str, allowed_hosts: frozenset[str] | None = None) -> str:
    """Refuse anything but an https address on an approved host with the default port."""
    parts = urllib.parse.urlsplit(url)
    host = (parts.hostname or "").lower()
    try:
        port = parts.port
    except ValueError as error:
        raise MirrorError(f"refused address {url!r}: bad port") from error
    if parts.scheme != "https" or parts.username is not None or parts.password is not None:
        raise MirrorError(f"refused address {url!r}: only plain https addresses are fetched")
    if (
        not host
        or port not in (None, 443)
        or (allowed_hosts is not None and host not in allowed_hosts)
    ):
        raise MirrorError(f"refused address {url!r}: host or port is not approved")
    return url


def read_limited(stream: BinaryIO, limit: int, content_length: int | None = None) -> bytes:
    """Read at most ``limit`` bytes, counting what arrives (a declared length is not trusted)."""
    if content_length is not None and content_length > limit:
        raise MirrorError(f"body of {content_length} bytes exceeds the {limit} byte limit")
    chunks: list[bytes] = []
    total = 0
    while True:
        chunk = stream.read(min(65536, limit + 1 - total))
        if not chunk:
            return b"".join(chunks)
        total += len(chunk)
        if total > limit:
            raise MirrorError(f"body exceeds the {limit} byte limit")
        chunks.append(chunk)


def _retry_delay(header: str | None, fallback: int) -> float:
    if header is not None:
        value = header.strip()
        if re.fullmatch(r"[0-9]+", value):
            return min(MAX_RETRY_AFTER, float(value))
        try:
            date = parsedate_to_datetime(value)
            if date.tzinfo is None:
                date = date.replace(tzinfo=UTC)
            return max(0, min(MAX_RETRY_AFTER, date.timestamp() - time()))
        except (ValueError, OverflowError):
            pass
    return fallback + uniform(0, fallback / 5)


def checked_fetch(
    url: str, transport: Transport, allowed_hosts: frozenset[str], limit: int
) -> bytes:
    """Fetch through a checked transport, sharing the request cap with redirects."""
    try:
        current = check_url(url, allowed_hosts)
    except MirrorError as error:
        raise UnapprovedSource(str(error)) from error
    delays = iter(RETRY_DELAYS)
    for attempt in range(MAX_REQUESTS):
        response = transport(current)
        try:
            if 300 <= response.status < 400:
                if not response.location:
                    raise MirrorError(f"redirect from {current!r} without a location")
                current = check_url(urllib.parse.urljoin(current, response.location), allowed_hosts)
                continue
            if response.status == 200:
                return read_limited(response.stream, limit, response.content_length)
            service = urllib.parse.urlsplit(current).hostname
            if response.status not in RETRY_STATUSES or attempt == MAX_REQUESTS - 1:
                raise MirrorError(f"{service} answered {response.status}")
        finally:
            response.stream.close()
        sys.stderr.write(f"plugin mirror: retrying {service} HTTP {response.status}\n")
        sleep(_retry_delay(response.retry_after, next(delays)))
    raise MirrorError("too many redirects within the plugin mirror request limit")


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args: Any, **kwargs: Any) -> None:
        return None


def _opener(https: urllib.request.BaseHandler | None = None) -> urllib.request.OpenerDirector:
    """An opener with no FileHandler, FTPHandler or DataHandler: HTTPS only."""
    opener = urllib.request.OpenerDirector()
    for handler in (
        https or urllib.request.HTTPSHandler(),
        _NoRedirect(),
        urllib.request.HTTPDefaultErrorHandler(),
        urllib.request.HTTPErrorProcessor(),
    ):
        opener.add_handler(handler)
    return opener


def http_transport(url: str, opener: urllib.request.OpenerDirector | None = None) -> Response:
    """The one place the build step touches the network (no redirect is followed here)."""
    check_url(url)
    request = urllib.request.Request(url, headers={"User-Agent": "ragon-release-build"})
    try:
        answer = (opener or _opener()).open(request, timeout=60)  # noqa: S310 (checked https, build machine only)
    except urllib.error.HTTPError as error:
        if 300 <= error.code < 400:
            return Response(error.code, error, error.headers.get("Location"))
        return Response(error.code, error, retry_after=error.headers.get("Retry-After"))
    length = answer.headers.get("Content-Length")
    return Response(
        answer.status, answer, None, int(length) if length and length.isdigit() else None
    )


def _safe_name(name: str) -> bool:
    return bool(re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]{0,127}", name))


def _clean_text(value: Any, max_len: int = 2048) -> str:
    """Normalize a text field and strip external URLs so the shipped catalogue carries none."""
    if not isinstance(value, str):
        return ""
    stripped = _URL_TOKEN_RE.sub("", value)
    collapsed = re.sub(r"[ \t]{2,}", " ", stripped).strip()
    return collapsed[:max_len]


def _parse_skill_frontmatter(raw: bytes) -> dict[str, str] | None:
    """Read ``name`` and ``description`` from a ``SKILL.md`` YAML frontmatter block."""
    text = raw.decode("utf-8", errors="replace")
    if not text.startswith("---"):
        return None
    lines = text.splitlines()
    end = next((i for i in range(1, len(lines)) if lines[i].strip() == "---"), None)
    if end is None:
        return None
    fields: dict[str, str] = {}
    for line in lines[1:end]:
        if ":" not in line or line[:1].isspace():
            continue
        key, _, val = line.partition(":")
        key = key.strip()
        if key in ("name", "description"):
            fields[key] = val.strip().strip("\"'")
    name = _clean_text(fields.get("name", ""), 128)
    if not name:
        return None
    return {"name": name, "description": _clean_text(fields.get("description", ""), 512)}


def _pack_plugin_bundle(plugin_files: dict[str, tuple[bytes, int]]) -> bytes:
    """Pack one plugin tree deterministically into a ``.tar.gz`` Codex's bundle installer unpacks."""
    tar_buf = io.BytesIO()
    with tarfile.open(fileobj=tar_buf, mode="w", format=tarfile.PAX_FORMAT) as tar:
        for rel_path in sorted(plugin_files):
            data, mode = plugin_files[rel_path]
            info = tarfile.TarInfo(rel_path)
            info.size = len(data)
            info.mtime = 0
            info.uid = 0
            info.gid = 0
            info.uname = ""
            info.gname = ""
            info.mode = 0o755 if (mode & 0o111) else 0o644
            tar.addfile(info, io.BytesIO(data))
    gz_buf = io.BytesIO()
    with gzip.GzipFile(filename="", mode="wb", fileobj=gz_buf, compresslevel=9, mtime=0) as gz:
        gz.write(tar_buf.getvalue())
    return gz_buf.getvalue()


def _extract_upstream_tarball(
    raw: bytes, limits: Limits
) -> tuple[dict[str, dict[str, Any]], dict[str, dict[str, tuple[bytes, int]]]]:
    """Safely unpack an upstream repository commit ``.tar.gz`` into marketplace entries and plugin trees."""
    try:
        with gzip.GzipFile(fileobj=io.BytesIO(raw), mode="rb") as gz:
            tar_bytes = read_limited(gz, limits.total_bytes)
    except OSError as error:
        raise MirrorError(f"cannot decompress upstream archive: {error}") from error

    header_count = 0

    class CountedUpstreamHeader(tarfile.TarInfo):
        def __init__(self, name: str = "") -> None:
            nonlocal header_count
            header_count += 1
            if header_count > limits.upstream_members:
                raise MirrorError("the upstream archive has too many members")
            super().__init__(name)

    root_prefix: str | None = None
    seen_paths: set[str] = set()
    marketplaces_raw: list[bytes] = []
    plugins_files: dict[str, dict[str, tuple[bytes, int]]] = {}
    total = 0

    try:
        with tarfile.open(
            fileobj=io.BytesIO(tar_bytes), mode="r:", tarinfo=CountedUpstreamHeader
        ) as tar:
            for member in tar:
                trimmed = member.name.rstrip("/")
                if not trimmed:
                    continue
                parts = trimmed.split("/")
                if "\\" in member.name or any(p in ("", ".", "..") for p in parts):
                    raise MirrorError(f"unsafe upstream archive member {member.name!r}")
                if not (member.isfile() or member.isdir()):
                    raise MirrorError(f"unsupported upstream archive member type {member.name!r}")
                if root_prefix is None:
                    root_prefix = parts[0]
                elif parts[0] != root_prefix:
                    raise MirrorError("upstream archive has multiple root directories")
                if member.isdir() or len(parts) < 2:
                    continue
                rel = "/".join(parts[1:])
                if rel in seen_paths:
                    raise MirrorError(f"duplicate upstream archive member {rel!r}")
                seen_paths.add(rel)
                if member.size > limits.source_bytes or total + member.size > limits.total_bytes:
                    raise MirrorError(f"upstream member {rel!r} exceeds size limits")
                extracted = tar.extractfile(member)
                if extracted is None:
                    raise MirrorError(f"cannot read upstream archive member {rel!r}")
                data = extracted.read()
                total += len(data)
                if rel in (
                    ".agents/plugins/marketplace.json",
                    ".agents/plugins/api_marketplace.json",
                ):
                    marketplaces_raw.append(data)
                elif parts[1] == "plugins" and len(parts) >= 4:
                    plugin_name = parts[2]
                    inner_rel = "/".join(parts[3:])
                    plugins_files.setdefault(plugin_name, {})[inner_rel] = (data, member.mode)
    except tarfile.TarError as error:
        raise MirrorError(f"invalid upstream tar archive: {error}") from error

    marketplace_by_name: dict[str, dict[str, Any]] = {}
    for mp_bytes in reversed(marketplaces_raw):
        try:
            mp = json.loads(mp_bytes)
        except ValueError as error:
            raise MirrorError(f"invalid upstream marketplace manifest: {error}") from error
        for item in mp.get("plugins", []) if isinstance(mp, dict) else []:
            if isinstance(item, dict) and isinstance(item.get("name"), str):
                marketplace_by_name[item["name"]] = item
    return marketplace_by_name, plugins_files


def _extract_plugin_catalogue_fields(
    name: str,
    plugin_files: dict[str, tuple[bytes, int]],
    marketplace_item: dict[str, Any] | None,
) -> tuple[str, str, dict[str, Any]]:
    """Read version, SPDX licence and URL-free Codex directory metadata from one plugin tree."""
    manifest_entry = plugin_files.get(".codex-plugin/plugin.json")
    if manifest_entry is None:
        return "", "", {}
    try:
        manifest = json.loads(manifest_entry[0])
    except ValueError as error:
        raise MirrorError(f"{name}: invalid .codex-plugin/plugin.json: {error}") from error
    if not isinstance(manifest, dict):
        raise MirrorError(f"{name}: .codex-plugin/plugin.json must be an object")

    version = _clean_text(manifest.get("version") or "0.0.0", 64) or "0.0.0"
    licence = str(manifest.get("license") or "").strip()
    interface = manifest.get("interface") if isinstance(manifest.get("interface"), dict) else {}
    author = manifest.get("author") if isinstance(manifest.get("author"), dict) else {}
    mp = marketplace_item or {}
    policy = mp.get("policy") if isinstance(mp.get("policy"), dict) else {}

    install_policy = str(policy.get("installation") or "AVAILABLE").upper()
    if install_policy not in _ALLOWED_INSTALL_POLICIES:
        install_policy = "AVAILABLE"
    auth_policy = str(policy.get("authentication") or "ON_INSTALL").upper()
    if auth_policy not in _ALLOWED_AUTH_POLICIES:
        auth_policy = "ON_INSTALL"

    raw_prompts = interface.get("defaultPrompt")
    prompts: list[str] = []
    if isinstance(raw_prompts, str):
        cleaned = _clean_text(raw_prompts, 128)
        if cleaned:
            prompts.append(cleaned)
    elif isinstance(raw_prompts, list):
        for item in raw_prompts:
            cleaned = _clean_text(item, 128)
            if cleaned:
                prompts.append(cleaned)
            if len(prompts) == 3:
                break

    capabilities = [
        _clean_text(c, 64)
        for c in (interface.get("capabilities") or [])
        if isinstance(c, str) and _clean_text(c, 64)
    ][:16]
    keywords = [
        _clean_text(k, 64)
        for k in (manifest.get("keywords") or [])
        if isinstance(k, str) and _clean_text(k, 64)
    ][:32]

    skills: list[dict[str, str]] = []
    for rel_path in sorted(plugin_files):
        parts = rel_path.split("/")
        if len(parts) == 3 and parts[0] == "skills" and parts[2] == "SKILL.md":
            parsed = _parse_skill_frontmatter(plugin_files[rel_path][0])
            if parsed is not None:
                skills.append(parsed)

    mcp_servers: list[dict[str, str]] = []
    mcp_entry = plugin_files.get(".mcp.json")
    if mcp_entry is not None:
        try:
            mcp_doc = json.loads(mcp_entry[0])
        except ValueError:
            mcp_doc = {}
        servers = mcp_doc.get("mcpServers") if isinstance(mcp_doc, dict) else None
        if isinstance(servers, dict):
            for key in sorted(servers):
                cleaned_key = _clean_text(key, 64)
                if cleaned_key:
                    mcp_servers.append({"key": cleaned_key})

    brand_color = _clean_text(interface.get("brandColor"), 32)
    category = _clean_text(interface.get("category") or mp.get("category"), 64)
    developer_name = _clean_text(interface.get("developerName") or author.get("name"), 128)
    display_name = _clean_text(interface.get("displayName") or name, 64) or name
    description = _clean_text(
        manifest.get("description") or interface.get("shortDescription") or display_name, 512
    )
    short_description = _clean_text(interface.get("shortDescription") or description, 256)
    long_description = _clean_text(interface.get("longDescription") or description, 2048)

    meta: dict[str, Any] = {
        "display_name": display_name,
        "description": description,
        "short_description": short_description,
        "long_description": long_description,
        "developer_name": developer_name,
        "category": category,
        "capabilities": capabilities,
        "brand_color": brand_color,
        "default_prompts": prompts,
        "keywords": keywords,
        "installation_policy": install_policy,
        "authentication_policy": auth_policy,
        "skills": skills,
        "mcp_servers": mcp_servers,
    }
    return version, licence, meta


def collect(
    catalogue_url: str,
    catalogue_sha256: str,
    pinned_date: str,
    fetch: Callable[[str, int], bytes],
    log: Callable[[str], None],
    limits: Limits = Limits(),
) -> tuple[dict[str, Any], dict[str, bytes]]:
    """Fetch the pinned catalogue and the kept plugins; return (manifest, files by archive path).

    ``fetch(url, limit)`` is already restricted to approved destinations.
    """
    raw = fetch(check_url(catalogue_url), limits.catalogue_bytes)
    if sha256(raw) != catalogue_sha256.lower():
        raise MirrorError("the catalogue does not match the pinned digest; nothing was built")
    catalogue = json.loads(raw)
    listed = catalogue.get("plugins", []) if isinstance(catalogue, dict) else None
    if not isinstance(listed, list) or len(listed) > limits.plugins:
        raise MirrorError("the catalogue's plugin list is missing or too long")
    files: dict[str, bytes] = {}
    entries: list[dict[str, Any]] = []
    seen: set[str] = set()
    total = 0
    for plugin in listed:
        if not isinstance(plugin, dict):
            log("dropped an entry that is not an object")
            continue
        name = str(plugin.get("name", ""))
        if not _safe_name(name) or name in seen:
            log(f"dropped {name!r}: unusable or repeated name")
            continue
        licence = str(plugin.get("license") or "")
        if licence not in REDISTRIBUTABLE:
            log(f"dropped {name}: licence {licence or 'none'} does not allow redistribution")
            continue
        source = plugin.get("source_url")
        if not source or not isinstance(source, str):
            log(f"dropped {name}: no source address")
            continue
        want = plugin.get("sha256")
        if not isinstance(want, str) or not _HEX64_RE.fullmatch(want):
            log(f"dropped {name}: the catalogue gives no source checksum")
            continue
        try:
            check_url(source)
        except MirrorError as error:
            log(f"dropped {name}: {error}")
            continue
        try:
            body = fetch(source, min(limits.source_bytes, limits.total_bytes - total))
        except UnapprovedSource as error:
            log(f"dropped {name}: {error}")
            continue
        if sha256(body) != want.lower():
            raise MirrorError(f"{name}: source does not match the pinned checksum")
        seen.add(name)
        total += len(body)
        path = f"plugins/{name}/source.tar.gz"
        files[path] = body
        entries.append(
            {
                "name": name,
                "version": str(plugin.get("version", "")),
                "license": licence,
                "path": path,
                "sha256": sha256(body),
            }
        )
    # The shipped catalogue lists only what the archive holds, by mirror-local path: no dropped
    # plugin, no vendor address.
    files[CATALOGUE_NAME] = (
        json.dumps(
            {"schema": SCHEMA, "plugins": [{**e, "source_path": e["path"]} for e in entries]},
            indent=2,
            sort_keys=True,
        ).encode()
        + b"\n"
    )
    manifest = {
        "schema": SCHEMA,
        "pinned_date": pinned_date,
        "catalogue_sha256": sha256(raw),
        "plugins": entries,
        "files": {path: sha256(data) for path, data in sorted(files.items())},
    }
    return manifest, files


def _validate_pins_document(
    pins: Any, limits: Limits
) -> tuple[str, str, str, frozenset[str], dict[str, dict[str, str]]]:
    """Validate an in-repo pin manifest and return its checked fields."""
    if not isinstance(pins, dict) or pins.get("schema") != SCHEMA:
        raise MirrorError("pins file has an unsupported or missing schema")
    pinned_date = pins.get("pinned_date")
    if not isinstance(pinned_date, str) or not _DATE_RE.fullmatch(pinned_date):
        raise MirrorError("pins file requires YYYY-MM-DD pinned_date")
    commit = pins.get("upstream_commit")
    if not isinstance(commit, str) or not _COMMIT_RE.fullmatch(commit):
        raise MirrorError("pins file requires a 40-character lowercase hex upstream_commit")
    raw_hosts = pins.get("allowed_hosts")
    if (
        not isinstance(raw_hosts, list)
        or not raw_hosts
        or not all(isinstance(h, str) and _HOST.fullmatch(h.lower()) for h in raw_hosts)
    ):
        raise MirrorError("pins file requires at least one valid allowed_hosts entry")
    allowed_hosts = frozenset(h.lower() for h in raw_hosts)
    tarball_url = pins.get("upstream_tarball_url")
    if not isinstance(tarball_url, str) or not tarball_url.endswith(f"/{commit}"):
        raise MirrorError("upstream_tarball_url must end with the pinned upstream_commit")
    check_url(tarball_url, allowed_hosts)
    tarball_sha = pins.get("upstream_tarball_sha256")
    if not isinstance(tarball_sha, str) or not _HEX64_RE.fullmatch(tarball_sha):
        raise MirrorError("pins file requires a 64-hex upstream_tarball_sha256")
    listed = pins.get("plugins")
    if not isinstance(listed, list) or not listed or len(listed) > limits.plugins:
        raise MirrorError("pins file requires a non-empty plugins list within limits")
    expected: dict[str, dict[str, str]] = {}
    for entry in listed:
        if not isinstance(entry, dict):
            raise MirrorError("pinned plugin entry must be an object")
        name = entry.get("name")
        version = entry.get("version")
        licence = entry.get("license")
        digest = entry.get("sha256")
        if not isinstance(name, str) or not _safe_name(name) or name in expected:
            raise MirrorError(f"invalid or duplicate pinned plugin name {name!r}")
        if not isinstance(version, str) or not version:
            raise MirrorError(f"pinned plugin {name} lacks a version")
        if not isinstance(licence, str) or licence not in REDISTRIBUTABLE:
            raise MirrorError(
                f"pinned plugin {name} carries non-redistributable licence {licence!r}"
            )
        if not isinstance(digest, str) or not _HEX64_RE.fullmatch(digest):
            raise MirrorError(f"pinned plugin {name} lacks a 64-hex sha256")
        expected[name] = {
            "name": name,
            "version": version,
            "license": licence,
            "sha256": digest.lower(),
        }
    return pinned_date, commit, tarball_url, allowed_hosts, expected


def collect_from_pins(
    pins: dict[str, Any],
    fetch: Callable[[str, int], bytes],
    log: Callable[[str], None],
    limits: Limits = Limits(),
) -> tuple[dict[str, Any], dict[str, bytes]]:
    """Fetch the pinned upstream commit archive, verify all checksums and pack kept plugins."""
    pinned_date, commit, tarball_url, allowed_hosts, expected = _validate_pins_document(
        pins, limits
    )
    raw = fetch(check_url(tarball_url, allowed_hosts), limits.total_bytes)
    if sha256(raw) != pins["upstream_tarball_sha256"].lower():
        raise MirrorError("upstream archive does not match upstream_tarball_sha256")

    marketplace_by_name, plugins_files = _extract_upstream_tarball(raw, limits)
    if len(plugins_files) > limits.plugins:
        raise MirrorError("upstream archive has too many plugins")

    files: dict[str, bytes] = {}
    manifest_entries: list[dict[str, Any]] = []
    catalogue_entries: list[dict[str, Any]] = []
    total = 0

    for name in sorted(plugins_files):
        if not _safe_name(name):
            log(f"dropped {name!r}: unusable plugin directory name")
            continue
        tree = plugins_files[name]
        if ".codex-plugin/plugin.json" not in tree:
            log(f"dropped {name}: missing .codex-plugin/plugin.json")
            continue
        version, licence, meta = _extract_plugin_catalogue_fields(
            name, tree, marketplace_by_name.get(name)
        )
        if licence not in REDISTRIBUTABLE:
            log(f"dropped {name}: licence {licence or 'none'} does not allow redistribution")
            continue
        if name not in expected:
            raise MirrorError(f"redistributable plugin {name} is missing from the pin file")
        bundle = _pack_plugin_bundle(tree)
        if len(bundle) > limits.source_bytes or total + len(bundle) > limits.total_bytes:
            raise MirrorError(f"{name}: packed bundle exceeds size limits")
        bundle_sha = sha256(bundle)
        pin = expected[name]
        if bundle_sha != pin["sha256"]:
            raise MirrorError(
                f"{name}: packed bundle sha256 {bundle_sha} does not match pinned {pin['sha256']}"
            )
        if version != pin["version"] or licence != pin["license"]:
            raise MirrorError(f"{name}: metadata ({version}, {licence}) differs from pin file")
        total += len(bundle)
        path = f"plugins/{name}/source.tar.gz"
        files[path] = bundle
        base_entry = {
            "name": name,
            "version": version,
            "license": licence,
            "path": path,
            "sha256": bundle_sha,
        }
        manifest_entries.append(base_entry)
        catalogue_entries.append({**base_entry, "source_path": path, **meta})

    found_names = {e["name"] for e in manifest_entries}
    missing = sorted(set(expected) - found_names)
    if missing:
        raise MirrorError(f"pinned plugins missing from upstream archive: {', '.join(missing)}")

    files[CATALOGUE_NAME] = (
        json.dumps(
            {"schema": SCHEMA, "plugins": catalogue_entries},
            indent=2,
            sort_keys=True,
        ).encode()
        + b"\n"
    )
    manifest = {
        "schema": SCHEMA,
        "pinned_date": pinned_date,
        "upstream_commit": commit,
        "catalogue_sha256": sha256(raw),
        "plugins": manifest_entries,
        "files": {path: sha256(data) for path, data in sorted(files.items())},
    }
    return manifest, files


def write_archive(manifest: dict[str, Any], files: dict[str, bytes], out: Path) -> None:
    """Write the tar (manifest first, fixed times and owners) through zstd."""
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w", format=tarfile.PAX_FORMAT) as tar:
        members = {MANIFEST_NAME: json.dumps(manifest, indent=2, sort_keys=True).encode() + b"\n"}
        members.update(dict(sorted(files.items())))
        for path, data in members.items():
            info = tarfile.TarInfo(path)
            info.size = len(data)
            info.mtime = 0
            info.uid = 0
            info.gid = 0
            info.uname = ""
            info.gname = ""
            info.mode = 0o644
            tar.addfile(info, io.BytesIO(data))
    result = subprocess.run(
        ["zstd", "-q", "-19", "-c"], input=buffer.getvalue(), capture_output=True, check=True
    )
    out.write_bytes(result.stdout)


def read_archive(archive: Path, limits: Limits = Limits()) -> dict[str, bytes]:
    """Read the archive, bounding the decompressed stream, member count and sizes while streaming."""
    cap = limits.total_bytes + limits.members * 2048 + limits.catalogue_bytes
    with subprocess.Popen(
        ["zstd", "-q", "-d", "-c", str(archive)], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL
    ) as proc:
        assert proc.stdout is not None
        try:
            data = read_limited(proc.stdout, cap)
        except MirrorError:
            proc.kill()
            raise
        if proc.wait() != 0:
            raise ValueError("zstd could not decompress the archive")
    found: dict[str, bytes] = {}
    total = 0
    header_count = 0

    class CountedHeader(tarfile.TarInfo):
        # tarfile constructs a TarInfo for each real header, including the PAX/GNU
        # metadata headers it consumes internally before yielding a logical member.
        def __init__(self, name: str = "") -> None:
            nonlocal header_count
            header_count += 1
            if header_count > limits.members:
                raise MirrorError("the archive has too many members")
            super().__init__(name)

    with tarfile.open(fileobj=io.BytesIO(data), mode="r:", tarinfo=CountedHeader) as tar:
        for member in tar:
            components = member.name.split("/")
            if (
                not member.isfile()
                or "\\" in member.name
                or any(p in ("", ".", "..") for p in components)
            ):
                raise MirrorError(f"unsafe member {member.name!r}")
            if member.name in found:
                raise MirrorError(f"duplicate archive member {member.name!r}")
            limit = (
                limits.catalogue_bytes
                if member.name in (MANIFEST_NAME, CATALOGUE_NAME)
                else limits.source_bytes
            )
            total += member.size
            if member.size > limit or total > limits.total_bytes + limits.catalogue_bytes:
                raise MirrorError(f"member {member.name!r} is over the size limits")
            extracted = tar.extractfile(member)
            if extracted is None:
                raise MirrorError(f"cannot read member {member.name!r}")
            found[member.name] = extracted.read()
    return found


def verify(archive: Path, limits: Limits = Limits()) -> list[str]:
    """Problems found in the archive; empty means it is complete and intact. No network."""
    try:
        members = read_archive(archive, limits)
    except (MirrorError, tarfile.TarError, ValueError, OSError, RecursionError) as error:
        return [f"cannot read {archive.name}: {error}"]
    if MANIFEST_NAME not in members:
        return ["manifest.json is missing"]
    try:
        manifest = json.loads(members[MANIFEST_NAME])
    except (ValueError, RecursionError):
        return ["manifest.json does not parse"]
    if not isinstance(manifest, dict):
        return ["manifest.json must be an object"]
    listed, plugins = manifest.get("files"), manifest.get("plugins")
    if not isinstance(listed, dict) or not isinstance(plugins, list):
        return ["manifest file and plugin lists have an invalid format"]
    if len(plugins) > limits.plugins or len(listed) > limits.members:
        return ["manifest entries exceed the configured limits"]
    problems = []
    if manifest.get("schema") != SCHEMA:
        problems.append("manifest schema is not understood")
    if not manifest.get("pinned_date"):
        problems.append("manifest has no pinned date")
    if CATALOGUE_NAME not in listed:
        problems.append("catalogue.json has no manifest checksum")
    elif CATALOGUE_NAME in members and _URL_TOKEN_RE.search(
        members[CATALOGUE_NAME].decode("utf-8", errors="replace")
    ):
        problems.append("catalogue.json carries an external URL")
    for path, digest in listed.items():
        if path not in members:
            problems.append(f"{path} is listed but missing")
        elif sha256(members[path]) != digest:
            problems.append(f"{path} does not match its checksum")
    for path in members:
        if path != MANIFEST_NAME and path not in listed:
            problems.append(f"{path} is present but not listed")
    for plugin in plugins:
        if not isinstance(plugin, dict) or not isinstance(plugin.get("path"), str):
            problems.append("plugin entry lacks a path")
        elif plugin["path"] not in listed:
            problems.append(f"plugin {plugin.get('name')} points at a file the manifest lacks")
        elif plugin.get("sha256") != listed[plugin["path"]]:
            problems.append(f"plugin {plugin.get('name')} checksum differs from its file's")
    return problems


def _write_verified_outputs(
    manifest: dict[str, Any],
    files: dict[str, bytes],
    destination: str,
    allowed_hosts: frozenset[str],
    pinned_date: str,
    catalogue_sha256: str,
    log_lines: list[str],
    out_dir: Path,
    notes_out: Path,
    limits: Limits,
) -> Path:
    """Atomically write the verified archive and its out-of-tree egress notes."""
    out_dir.mkdir(parents=True, exist_ok=True)
    archive = out_dir / ARCHIVE_NAME
    notes = [
        "Plugin mirror, build machine only (never contacted from a user's node).",
        f"destination: {destination}",
        f"approved hosts: {', '.join(sorted(allowed_hosts))}",
        f"pinned date: {pinned_date}",
        f"catalogue sha256: {catalogue_sha256.lower()}",
        f"plugins kept: {len(manifest['plugins'])}",
        *log_lines,
    ]
    notes_out.parent.mkdir(parents=True, exist_ok=True)
    with (
        tempfile.TemporaryDirectory(dir=out_dir) as work,
        tempfile.TemporaryDirectory(dir=notes_out.parent) as log_work,
    ):
        staged = Path(work) / ARCHIVE_NAME
        write_archive(manifest, files, staged)
        problems = verify(staged, limits)
        if problems:
            raise MirrorError("; ".join(problems))
        staged_notes = Path(log_work) / EGRESS_NOTES_NAME
        staged_notes.write_text("\n".join(notes) + "\n", encoding="utf-8")
        if notes_out.is_symlink():
            notes_out.unlink()
        if archive.is_symlink():
            archive.unlink()
        staged_notes.replace(notes_out)
        staged.replace(archive)
    return archive


def build(
    catalogue_url: str,
    catalogue_sha256: str,
    pinned_date: str,
    out_dir: Path,
    notes_out: Path,
    allowed_hosts: frozenset[str],
    transport: Transport = http_transport,
    limits: Limits = Limits(),
) -> Path:
    """Build the archive into ``out_dir``; the egress notes go to ``notes_out`` (never ``out_dir``)."""
    if not _HEX64_RE.fullmatch(catalogue_sha256):
        raise MirrorError("the catalogue pin must be a SHA-256 hex digest")
    if not allowed_hosts or not all(_HOST.fullmatch(h) for h in allowed_hosts):
        raise MirrorError("at least one approved host is needed, as a plain host name")
    if notes_out.parent.resolve().is_relative_to(out_dir.resolve()):
        raise MirrorError("the egress notes must not be written into the uploaded directory")
    log_lines: list[str] = []

    def log(line: str) -> None:
        log_lines.append(line)
        print(f"plugin mirror: {line}", file=sys.stderr)

    def fetch(url: str, limit: int) -> bytes:
        return checked_fetch(url, transport, allowed_hosts, limit)

    manifest, files = collect(catalogue_url, catalogue_sha256, pinned_date, fetch, log, limits)
    return _write_verified_outputs(
        manifest,
        files,
        catalogue_url,
        allowed_hosts,
        pinned_date,
        catalogue_sha256,
        log_lines,
        out_dir,
        notes_out,
        limits,
    )


def build_from_pins(
    pins_path: Path,
    out_dir: Path,
    notes_out: Path,
    transport: Transport = http_transport,
    limits: Limits = Limits(),
) -> Path:
    """Build ``plugins-mirror.tar.zst`` from an in-repo pin manifest (``.github/release-plugins-mirror.json``)."""
    if notes_out.parent.resolve().is_relative_to(out_dir.resolve()):
        raise MirrorError("the egress notes must not be written into the uploaded directory")
    try:
        pins = json.loads(pins_path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise MirrorError(f"cannot read pins file {pins_path}: {error}") from error

    pinned_date, _, tarball_url, allowed_hosts, _ = _validate_pins_document(pins, limits)
    log_lines: list[str] = []

    def log(line: str) -> None:
        log_lines.append(line)
        print(f"plugin mirror: {line}", file=sys.stderr)

    def fetch(url: str, limit: int) -> bytes:
        return checked_fetch(url, transport, allowed_hosts, limit)

    manifest, files = collect_from_pins(pins, fetch, log, limits)
    return _write_verified_outputs(
        manifest,
        files,
        tarball_url,
        allowed_hosts,
        pinned_date,
        pins["upstream_tarball_sha256"],
        log_lines,
        out_dir,
        notes_out,
        limits,
    )


def refresh_pins(
    pins_path: Path,
    repo: str = DEFAULT_UPSTREAM_REPO,
    commit: str | None = None,
    pinned_date: str | None = None,
    transport: Transport = http_transport,
    limits: Limits = Limits(),
) -> dict[str, Any]:
    """Refresh the repository's pinned plugin manifest for a Ragon release (never run on a timer)."""
    if not _REPO_RE.fullmatch(repo):
        raise MirrorError(f"invalid upstream repository {repo!r}")
    if commit is not None and not _COMMIT_RE.fullmatch(commit.lower()):
        raise MirrorError("commit must be a 40-character lowercase hex SHA-1")
    if commit is None or pinned_date is None:
        # The date is the pinned commit's own, not the head of main's when --commit names another.
        head_raw = checked_fetch(
            f"https://api.github.com/repos/{repo}/commits/{commit.lower() if commit else 'main'}",
            transport,
            frozenset({"api.github.com"}),
            limits.catalogue_bytes,
        )
        head_doc = json.loads(head_raw)
        resolved_commit = str(head_doc.get("sha") or "").lower()
        committer_date = (
            head_doc.get("commit", {}).get("committer", {}).get("date", "")
            if isinstance(head_doc, dict)
            else ""
        )
        commit = commit or resolved_commit
        pinned_date = pinned_date or str(committer_date)[:10]

    commit = commit.lower()
    if not _COMMIT_RE.fullmatch(commit):
        raise MirrorError("commit must be a 40-character lowercase hex SHA-1")
    if not pinned_date or not _DATE_RE.fullmatch(pinned_date):
        raise MirrorError("pinned_date must be YYYY-MM-DD")

    allowed_hosts = ["codeload.github.com"]
    tarball_url = f"https://codeload.github.com/{repo}/tar.gz/{commit}"
    raw = checked_fetch(tarball_url, transport, frozenset(allowed_hosts), limits.total_bytes)
    tarball_sha = sha256(raw)
    marketplace_by_name, plugins_files = _extract_upstream_tarball(raw, limits)

    pinned_plugins: list[dict[str, str]] = []
    for name in sorted(plugins_files):
        if not _safe_name(name):
            continue
        tree = plugins_files[name]
        if ".codex-plugin/plugin.json" not in tree:
            continue
        version, licence, _ = _extract_plugin_catalogue_fields(
            name, tree, marketplace_by_name.get(name)
        )
        if licence not in REDISTRIBUTABLE:
            print(
                f"plugin mirror refresh: dropped {name}: licence {licence or 'none'} does not allow redistribution",
                file=sys.stderr,
            )
            continue
        bundle = _pack_plugin_bundle(tree)
        pinned_plugins.append(
            {
                "name": name,
                "version": version,
                "license": licence,
                "sha256": sha256(bundle),
            }
        )

    if not pinned_plugins:
        raise MirrorError("no redistributable plugins found in upstream archive")

    document: dict[str, Any] = {
        "schema": SCHEMA,
        "pinned_date": pinned_date,
        "allowed_hosts": allowed_hosts,
        "upstream_repo": repo,
        "upstream_commit": commit,
        "upstream_tarball_url": tarball_url,
        "upstream_tarball_sha256": tarball_sha,
        "plugins": pinned_plugins,
    }

    # Prove the new pin document builds and verifies cleanly against the fetched tarball bytes.
    with tempfile.TemporaryDirectory() as check_root:
        root = Path(check_root)
        staged_pins = root / "pins.json"
        staged_pins.write_text(json.dumps(document, indent=2) + "\n", encoding="utf-8")

        def cached_transport(url: str) -> Response:
            if url != tarball_url:
                raise MirrorError(f"unexpected URL during pin verification: {url}")
            return Response(200, io.BytesIO(raw), None, len(raw))

        build_from_pins(
            staged_pins, root / "dist", root / "notes" / EGRESS_NOTES_NAME, cached_transport, limits
        )

    pins_path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=pins_path.parent) as work:
        staged_out = Path(work) / pins_path.name
        staged_out.write_text(json.dumps(document, indent=2) + "\n", encoding="utf-8")
        staged_out.replace(pins_path)
    return document


def main(argv: list[str] | None = None) -> int:
    """CLI entry point for ``build``, ``refresh`` and ``verify``."""
    parser = argparse.ArgumentParser(description=(__doc__ or "").splitlines()[0])
    sub = parser.add_subparsers(dest="command", required=True)

    b = sub.add_parser("build")
    b.add_argument(
        "--pins", type=Path, help="in-repo pin manifest (.github/release-plugins-mirror.json)"
    )
    b.add_argument("--catalogue-url")
    b.add_argument("--catalogue-sha256", help="digest of the pinned catalogue bytes")
    b.add_argument("--pinned-date", help="YYYY-MM-DD, the snapshot's own date")
    b.add_argument("--allowed-host", action="append", dest="hosts")
    b.add_argument("--out", required=True, type=Path)
    b.add_argument("--notes-out", required=True, type=Path)

    r = sub.add_parser("refresh")
    r.add_argument("--pins", type=Path, default=DEFAULT_PINS_PATH)
    r.add_argument("--repo", default=DEFAULT_UPSTREAM_REPO)
    r.add_argument("--commit", help="40-hex commit SHA (defaults to upstream main HEAD)")
    r.add_argument("--pinned-date", help="YYYY-MM-DD (defaults to the commit's date)")

    v = sub.add_parser("verify")
    v.add_argument("archive", type=Path)

    args = parser.parse_args(argv)
    if args.command == "build":
        if args.pins is not None:
            if any((args.catalogue_url, args.catalogue_sha256, args.pinned_date, args.hosts)):
                parser.error(
                    "--pins cannot be combined with --catalogue-url/--catalogue-sha256/--pinned-date/--allowed-host"
                )
            try:
                archive = build_from_pins(args.pins, args.out, args.notes_out)
            except MirrorError as error:
                print(f"plugin mirror: {error}", file=sys.stderr)
                return 1
            print(archive)
            return 0
        if not all((args.catalogue_url, args.catalogue_sha256, args.pinned_date, args.hosts)):
            parser.error(
                "pass --pins FILE, or pass --catalogue-url, --catalogue-sha256, --pinned-date and --allowed-host"
            )
        if not _DATE_RE.fullmatch(args.pinned_date):
            parser.error("--pinned-date must be YYYY-MM-DD")
        try:
            archive = build(
                args.catalogue_url,
                args.catalogue_sha256,
                args.pinned_date,
                args.out,
                args.notes_out,
                frozenset(h.lower() for h in args.hosts),
            )
        except MirrorError as error:
            print(f"plugin mirror: {error}", file=sys.stderr)
            return 1
        print(archive)
        return 0

    if args.command == "refresh":
        try:
            doc = refresh_pins(args.pins, args.repo, args.commit, args.pinned_date)
        except MirrorError as error:
            print(f"plugin mirror: {error}", file=sys.stderr)
            return 1
        print(
            f"{args.pins}: pinned {len(doc['plugins'])} plugins at {doc['upstream_commit'][:12]} ({doc['pinned_date']})"
        )
        return 0

    problems = verify(args.archive)
    for problem in problems:
        print(problem, file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
