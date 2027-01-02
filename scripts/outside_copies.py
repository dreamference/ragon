#!/usr/bin/env python3
"""Refresh one pinned outside copy, or verify a directory without using the network."""

import argparse
import hashlib
import http.client
import ipaddress
import json
import os
import random
import re
import stat
import sys
import tarfile
import tempfile
import time
import tomllib
import urllib.error
import urllib.parse
import urllib.request
from contextlib import suppress
from dataclasses import asdict, dataclass, replace
from datetime import UTC, datetime, timedelta
from email.utils import parsedate_to_datetime
from pathlib import Path
from typing import IO, Any, Final, cast

DEFAULT_MANIFEST: Final = Path(__file__).resolve().parents[1] / ".github/outside-copies.toml"
NAME: Final = re.compile(r"[a-z0-9][a-z0-9_-]*")
SHA256: Final = re.compile(r"[0-9a-f]{64}")
UNPINNED: Final = "unpinned"
COPY_SUFFIX: Final = ".copy"
STAGING: Final = ".staging"
PRIVATE: Final = ".private"
PUBLIC: Final = ".public"
MARKERS: Final = {PUBLIC, PRIVATE}
HTTPS: Final = "https"
HTTP: Final = "http"
LOCALHOST: Final = "localhost"
PARENT_DIR: Final = ".."
CRATE_VERSION: Final = re.compile(r"[0-9]+(?:\.[0-9]+){2}(?:[-+][0-9a-zA-Z.+-]+)?")
OCI: Final = "oci"
PYPI_WHEEL: Final = "pypi-wheel"
WHEEL_TYPE: Final = "bdist_wheel"
DIGEST_ALGORITHM: Final = "sha256"
OCI_MANIFESTS: Final = "manifests"
OCI_SCHEMA: Final = 2
BEARER: Final = "bearer"
UNAUTHORIZED: Final = 401
LIST: Final = "list"
CHECK: Final = "check"
BLOCK: Final = 1024 * 1024
HEADER_LIMIT: Final = 4096
SUM_LENGTH: Final = 64
RETRY_CODES: Final = {429, 502, 503, 504}
RETRY_DELAYS: Final = (5, 15, 45)
RETRY_CAP: Final = 60
DECIMAL_CAP_DIGITS: Final = len(str(RETRY_CAP))
HTTP_TIMEOUT: Final = 60
OCI_INDEX: Final = "application/vnd.oci.image.index.v1+json"
OCI_MANIFEST: Final = "application/vnd.oci.image.manifest.v1+json"
OCI_ACCEPT: Final = ", ".join(
    (
        OCI_INDEX,
        OCI_MANIFEST,
        "application/vnd.docker.distribution.manifest.list.v2+json",
        "application/vnd.docker.distribution.manifest.v2+json",
    )
)
OCI_LAYOUT: Final = b'{"imageLayoutVersion":"1.0.0"}\n'
OCI_BLOB_PREFIX: Final = "blobs/sha256/"
OCI_METADATA_LIMIT: Final = 8 * BLOCK


class CopyError(ValueError):
    """Report a policy or integrity failure."""


@dataclass(frozen=True)
class Copy:
    """One explicitly named platform artifact and the evidence for its pin."""

    name: str
    source: str
    version: str
    platform: str
    sha256: str
    pin: str
    licence: str
    redistributable: bool
    max_age_days: int
    pieces: list[str]
    kind: str = "file"

    def validate(self) -> None:
        """Refuse an invalid or ambiguous inventory row."""
        strings = (
            self.name,
            self.source,
            self.version,
            self.platform,
            self.sha256,
            self.pin,
            self.licence,
            self.kind,
        )
        if any(not isinstance(value, str) or not value.strip() for value in strings):
            raise CopyError("invalid inventory text")
        if not NAME.fullmatch(self.name) or self.kind not in {"file", OCI, PYPI_WHEEL}:
            raise CopyError(f"{self.name!r}: unsafe name or kind")
        if self.sha256 != UNPINNED and not SHA256.fullmatch(self.sha256):
            raise CopyError(f"{self.name}: invalid SHA-256")
        if type(self.redistributable) is not bool or type(self.max_age_days) is not int:
            raise CopyError(f"{self.name}: invalid age or redistribution flag")
        if self.max_age_days <= 0 or not isinstance(self.pieces, list) or not self.pieces:
            raise CopyError(f"{self.name}: invalid age or pieces")
        if any(not isinstance(piece, str) or not piece for piece in self.pieces):
            raise CopyError(f"{self.name}: invalid piece")

    def require_pin(self) -> None:
        """Refuse before fetching or checking a row without an exact sum."""
        if self.sha256 == UNPINNED or self.version == UNPINNED:
            raise CopyError(f"{self.name}: unpinned ({self.pin})")


def locked_crates(path: Path, locks: list[dict[str, Any]]) -> list[Copy]:
    """Expand checked-in Cargo checksums to the immutable crate download URLs."""
    registry = "registry+https://github.com/rust-lang/crates.io-index"
    sparse = "sparse+https://index.crates.io/"
    crates: dict[str, Copy] = {}
    for lock in locks:
        relative = Path(lock["path"])
        if relative.is_absolute() or PARENT_DIR in relative.parts:
            raise CopyError("invalid Cargo lock path")
        root = path.parent.parent
        crate_file = root / relative
        inspect_directory(crate_file.parent)
        inspect_path(crate_file)
        with crate_file.open("rb") as source:
            packages = tomllib.load(source)["package"]
        for package in packages:
            entry = crate_entry(package, lock, registry, sparse)
            if entry is None:
                continue
            previous = crates.get(entry.name)
            if previous is not None and previous != replace(entry, pin=previous.pin):
                raise CopyError(f"{entry.name}: conflicting Cargo pins")
            crates.setdefault(entry.name, entry)
    return list(crates.values())


def crate_entry(
    package: dict[str, Any], lock: dict[str, Any], registry: str, sparse: str
) -> Copy | None:
    """Use a Cargo registry pin, or retain an unresolved dependency in the inventory."""
    origin = package.get("source")
    if origin is None:
        return None
    package_name, version = package["name"], package["version"]
    if not NAME.fullmatch(package_name.lower()) or not CRATE_VERSION.fullmatch(version):
        raise CopyError("invalid Cargo package name or version")
    label = re.sub(r"[^a-z0-9_-]", "-", f"crate-{package_name}-{version}".lower())
    checksum = UNPINNED
    url = origin
    if origin in {registry, sparse}:
        checksum = package.get("checksum", UNPINNED)
        url = f"https://static.crates.io/crates/{package_name}/{package_name}-{version}.crate"
    else:
        suffix = hashlib.sha256(origin.encode()).hexdigest()[:12]
        label = f"{label}-{suffix}"
    return Copy(
        label,
        url,
        version,
        "any",
        checksum,
        lock["path"],
        lock["licence"],
        False,
        lock["max_age_days"],
        lock["pieces"],
    )


def load_manifest(path: Path) -> dict[str, Copy]:
    """Read the strict TOML inventory and reject case-folded duplicate names."""
    with path.open("rb") as source:
        rows = tomllib.load(source)
    raw = rows.get("copy")
    if set(rows) - {"copy", "cargo_lock"} or not isinstance(raw, list) or not raw:
        raise CopyError("expected a nonempty [[copy]] inventory")
    entries: dict[str, Copy] = {}
    seen: set[str] = set()
    for entry in [*(Copy(**row) for row in raw), *locked_crates(path, rows.get("cargo_lock", []))]:
        folded = entry.name.casefold() if isinstance(entry.name, str) else ""
        if folded in seen:
            raise CopyError(f"{entry.name!r}: duplicate name")
        entry.validate()
        seen.add(folded)
        entries[entry.name] = entry
    return entries


def inspect_path(path: Path, *, directory: bool = False) -> None:
    """Refuse symlinks, Windows reparse points, and unexpected file types."""
    info = path.lstat()
    attributes = getattr(info, "st_file_attributes", 0)
    if stat.S_ISLNK(info.st_mode) or attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT:
        raise CopyError(f"{path.name!r}: link")
    if directory:
        if not stat.S_ISDIR(info.st_mode):
            raise CopyError(f"{path.name!r}: expected a directory")
    elif not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
        raise CopyError(f"{path.name!r}: expected a regular file without links")


def inspect_directory(path: Path) -> bool:
    """Return whether the existing directory is explicitly private."""
    path = path.absolute()
    for component in (*reversed(path.parents), path):
        inspect_path(component, directory=True)
    markers = {item.name for item in path.iterdir()} & MARKERS
    for name in markers:
        inspect_path(path / name)
    if markers == MARKERS:
        raise CopyError("conflicting visibility markers")
    private = PRIVATE in markers
    if private and any(
        (parent / PUBLIC).exists() or (parent / PUBLIC).is_symlink() for parent in path.parents
    ):
        raise CopyError("private destination is inside a public directory")
    return private


def require_access(entry: Copy, private: bool) -> None:
    """Enforce the pin and visibility before reading or writing a copy."""
    entry.require_pin()
    if not private and not entry.redistributable:
        raise CopyError(f"{entry.name}: requires a private destination")


def retry_delay(retry_after: str | None, fallback: int, now: float) -> float:
    """Use a capped Retry-After or the scheduled wait with up to 20 percent jitter."""
    if retry_after:
        value = retry_after.strip()
        if re.fullmatch(r"[0-9]+", value):
            # Comparing the first part avoids converting an unbounded header to an integer.
            digits = value.lstrip("0")
            return (
                RETRY_CAP
                if len(digits) > DECIMAL_CAP_DIGITS
                else min(RETRY_CAP, int(digits or "0"))
            )
        try:
            date = parsedate_to_datetime(value)
            if date.tzinfo is not None:
                return min(RETRY_CAP, max(0, date.timestamp() - now))
        except (ValueError, OverflowError):
            return fallback + random.uniform(0, fallback / 5)
    return fallback + random.uniform(0, fallback / 5)


def local_host(host: str) -> bool:
    """Recognize localhost and literal loopback addresses without a DNS query."""
    if host == LOCALHOST:
        return True
    with suppress(ValueError):
        return ipaddress.ip_address(host).is_loopback
    return False


def allow_url(url: str) -> None:
    """Permit HTTPS and local HTTP fixtures, without credentials or fragments."""
    parsed = urllib.parse.urlsplit(url)
    if (
        not parsed.hostname
        or (parsed.scheme != HTTPS and not (parsed.scheme == HTTP and local_host(parsed.hostname)))
        or parsed.username is not None
        or parsed.fragment
    ):
        raise CopyError("outside source must use HTTPS without credentials or fragments")


class Redirect(urllib.request.HTTPRedirectHandler):
    """Apply the source policy to redirects and keep registry tokens on their origin."""

    def redirect_request(
        self,
        req: urllib.request.Request,
        fp: IO[bytes],
        code: int,
        msg: str,
        headers: http.client.HTTPMessage,
        newurl: str,
    ) -> urllib.request.Request | None:
        """Validate the redirect target before urllib can contact it."""
        allow_url(newurl)
        redirected = super().redirect_request(req, fp, code, msg, headers, newurl)
        if (
            redirected
            and urllib.parse.urlsplit(req.full_url).netloc != urllib.parse.urlsplit(newurl).netloc
        ):
            redirected.remove_header("Authorization")
        return redirected


def request(url: str, headers: dict[str, str] | None = None) -> IO[bytes]:
    """Open one GET with the §18.5 retry rule shared in shape with the plugin mirror."""
    allow_url(url)
    opener = urllib.request.build_opener(Redirect())
    for attempt in range(len(RETRY_DELAYS) + 1):
        try:
            return cast(
                IO[bytes],
                opener.open(
                    urllib.request.Request(url, headers=headers or {}), timeout=HTTP_TIMEOUT
                ),
            )
        except urllib.error.HTTPError as error:
            if error.code not in RETRY_CODES or attempt == len(RETRY_DELAYS):
                raise
            with error:
                delay = retry_delay(
                    error.headers.get("Retry-After"), RETRY_DELAYS[attempt], time.time()
                )
            sys.stderr.write(f"HTTP {error.code}, request {attempt + 1}, retrying in {delay:g}s\n")
            time.sleep(delay)
    raise AssertionError("request attempts exhausted")


def unique_keys(pairs: list[tuple[str, object]]) -> dict[str, object]:
    """Reject duplicate keys in incoming JSON."""
    result: dict[str, object] = {}
    for key, value in pairs:
        if key in result:
            raise CopyError("duplicate JSON field")
        result[key] = value
    return result


def metadata(data: bytes) -> dict[str, Any]:
    """Read an unambiguous JSON object."""
    value = json.loads(data, object_pairs_hook=unique_keys)
    if not isinstance(value, dict):
        raise CopyError("expected a JSON object")
    return value


def descriptor(value: dict[str, Any]) -> str:
    """Read the SHA-256 from an OCI content descriptor."""
    algorithm, _, digest = value["digest"].partition(":")
    if algorithm != DIGEST_ALGORITHM or not SHA256.fullmatch(digest):
        raise CopyError("invalid OCI content digest")
    return digest


def oci_children(data: bytes) -> list[tuple[str, bool]]:
    """Name child manifests or the config and compressed layers of one image."""
    manifest = metadata(data)
    if manifest.get("schemaVersion") != OCI_SCHEMA:
        raise CopyError("expected an OCI schema version 2 manifest")
    if OCI_MANIFESTS in manifest:
        return [(descriptor(row), True) for row in manifest[OCI_MANIFESTS]]
    return [(descriptor(row), False) for row in [manifest["config"], *manifest["layers"]]]


def oci_index(digest: str, data: bytes) -> bytes:
    """Generate an OCI layout index pointing at the exact pinned manifest or index."""
    manifest = metadata(data)
    media_type = manifest.get("mediaType", OCI_INDEX if OCI_MANIFESTS in manifest else OCI_MANIFEST)
    return (
        json.dumps(
            {
                "schemaVersion": 2,
                "manifests": [
                    {"mediaType": media_type, "digest": f"sha256:{digest}", "size": len(data)}
                ],
            },
            separators=(",", ":"),
            sort_keys=True,
        ).encode()
        + b"\n"
    )


def registry_token(challenge: str) -> str:
    """Read a registry's public bearer token using its advertised realm."""
    scheme, _, params = challenge.partition(" ")
    if scheme.lower() != BEARER:
        raise CopyError("unsupported OCI registry authentication")
    fields = urllib.request.parse_keqv_list(urllib.request.parse_http_list(params))
    realm = fields.pop("realm")
    parsed = urllib.parse.urlsplit(realm)
    query = urllib.parse.parse_qsl(parsed.query)
    query.extend(fields.items())
    url = parsed._replace(query=urllib.parse.urlencode(query)).geturl()
    with request(url) as response:
        token = metadata(bounded_metadata(response)).get("token")
    if not isinstance(token, str) or not token or token.split() != [token]:
        raise CopyError("invalid OCI bearer token")
    return token


def stream_sum(source: IO[bytes], target: IO[bytes] | None = None) -> str:
    """Hash a stream in bounded chunks, optionally copying those bytes."""
    digest = hashlib.sha256()
    while chunk := source.read(BLOCK):
        digest.update(chunk)
        if target is not None:
            target.write(chunk)
    return digest.hexdigest()


def bounded_metadata(source: IO[bytes]) -> bytes:
    """Keep the memory cost of parsing OCI manifests bounded."""
    data = source.read(OCI_METADATA_LIMIT + 1)
    if len(data) > OCI_METADATA_LIMIT:
        raise CopyError("OCI metadata too large")
    return data


def registry_request(url: str, headers: dict[str, str]) -> IO[bytes]:
    """Reuse a public registry token for the image's remaining requests."""
    try:
        return request(url, headers)
    except urllib.error.HTTPError as error:
        if error.code != UNAUTHORIZED:
            raise
        with error:
            challenge = error.headers.get("WWW-Authenticate", "")
            headers["Authorization"] = "Bearer " + registry_token(challenge)
    return request(url, headers)


def wheel_url(entry: Copy) -> str:
    """Locate a wheel by the exact published digest rather than a mutable filename or tag."""
    with request(entry.source) as response:
        files = metadata(bounded_metadata(response))["urls"]
    matches = [
        row["url"]
        for row in files
        if row["packagetype"] == WHEEL_TYPE and row["digests"]["sha256"] == entry.sha256
    ]
    if len(matches) != 1:
        raise CopyError(f"{entry.name}: no unique wheel matches its pinned sum")
    return str(matches[0])


def download_image(entry: Copy, stage: Path, target: IO[bytes]) -> None:
    """Fetch the whole digest graph as an OCI layout archive."""
    headers = {"Accept": OCI_ACCEPT}
    pending = [(entry.sha256, True)]
    seen: set[str] = set()
    blobs = stage / "blobs" / "sha256"
    blobs.mkdir(parents=True)
    while pending:
        digest, manifest = pending.pop()
        if digest in seen:
            continue
        endpoint = "manifests" if manifest else "blobs"
        url = f"{entry.source}/{endpoint}/sha256:{digest}"
        response = registry_request(url, headers)
        path = blobs / digest
        with response, path.open("wb") as saved:
            if stream_sum(response, saved) != digest:
                raise CopyError(f"{entry.name}: OCI sum differs")
        if manifest:
            with path.open("rb") as saved:
                pending.extend(oci_children(bounded_metadata(saved)))
        seen.add(digest)

    with (
        (blobs / entry.sha256).open("rb") as root,
        tarfile.open(fileobj=target, mode="w") as archive,
    ):
        (stage / "index.json").write_bytes(oci_index(entry.sha256, bounded_metadata(root)))
        (stage / "oci-layout").write_bytes(OCI_LAYOUT)
        for name in ("oci-layout", "index.json"):
            add_archive_file(archive, stage / name, name)
        for digest in sorted(seen):
            add_archive_file(archive, blobs / digest, OCI_BLOB_PREFIX + digest)


def add_archive_file(archive: tarfile.TarFile, path: Path, name: str) -> None:
    """Add file bytes without recording any worker identity or local file dates."""
    item = tarfile.TarInfo(name)
    item.size = path.stat().st_size
    with path.open("rb") as source:
        archive.addfile(item, source)


def archive_member(archive: tarfile.TarFile, name: str) -> IO[bytes]:
    """Open a regular member without unpacking anything."""
    member = archive.getmember(name)
    if not member.isfile():
        raise CopyError("unexpected OCI archive member type")
    source = archive.extractfile(member)
    if source is None:
        raise CopyError("missing OCI archive member")
    return source


def check_blob(
    archive: tarfile.TarFile,
    name: str,
    digest: str,
    manifest: bool,
) -> list[tuple[str, bool]]:
    """Check a blob's content and return its child descriptors if it is a manifest."""
    with archive_member(archive, name) as member:
        if stream_sum(member) != digest:
            raise CopyError("OCI sum differs")
        if not manifest:
            return []
        member.seek(0)
        return oci_children(bounded_metadata(member))


def check_image(source: IO[bytes], root: str) -> None:
    """Prove the offline OCI layout against the pinned root and every referenced blob."""
    with tarfile.open(fileobj=source, mode="r:") as archive:
        names = archive.getnames()
        known = {"index.json", "oci-layout"}
        pending = [(root, True)]
        while pending:
            digest, manifest = pending.pop()
            name = OCI_BLOB_PREFIX + digest
            if name in known:
                continue
            pending.extend(check_blob(archive, name, digest, manifest))
            known.add(name)
        if len(names) != len(known) or set(names) != known:
            raise CopyError("unlisted or duplicate OCI archive member")
        with (
            archive_member(archive, "oci-layout") as layout,
            archive_member(archive, "index.json") as index,
            archive_member(archive, OCI_BLOB_PREFIX + root) as root_manifest,
        ):
            if bounded_metadata(layout) != OCI_LAYOUT or bounded_metadata(index) != oci_index(
                root, bounded_metadata(root_manifest)
            ):
                raise CopyError("OCI layout record differs")


def now_utc() -> datetime:
    """Read the clock once in UTC."""
    return datetime.fromtimestamp(time.time(), UTC)


def record(entry: Copy, taken: datetime) -> bytes:
    """Serialize a record that identifies the pin and the copy time."""
    return (
        json.dumps(
            {
                "format": 1,
                "kind": entry.kind,
                "name": entry.name,
                "platform": entry.platform,
                "sha256": entry.sha256,
                "taken": taken.isoformat(),
                "version": entry.version,
            },
            separators=(",", ":"),
            sort_keys=True,
        ).encode()
        + b"\n"
    )


def check_envelope(source: IO[bytes], header: bytes, payload_start: int) -> str:
    """Return the payload sum after verifying the record and payload together."""
    size = source.seek(0, os.SEEK_END) - payload_start - SUM_LENGTH
    if size < 0:
        raise CopyError("missing copy sum")
    source.seek(payload_start)
    digest = hashlib.sha256(header)
    payload = hashlib.sha256()
    while size:
        block = source.read(min(size, BLOCK))
        if not block:
            raise CopyError("truncated copy")
        digest.update(block)
        payload.update(block)
        size -= len(block)
    if digest.hexdigest().encode() != source.read(SUM_LENGTH):
        raise CopyError("copy sum differs")
    return payload.hexdigest()


def check_file(path: Path, entry: Copy, now: datetime) -> None:
    """Verify one envelope and its age without relying on any file date."""
    inspect_path(path)
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_BINARY", 0)
    with os.fdopen(os.open(path, flags), "rb") as source:
        header = source.readline(HEADER_LIMIT)
        if not header.endswith(b"\n"):
            raise CopyError("invalid copy record")
        payload_start = source.tell()
        payload_sum = check_envelope(source, header, payload_start)
        taken = datetime.fromisoformat(metadata(header)["taken"])
        if taken.utcoffset() != timedelta(0) or header != record(entry, taken):
            raise CopyError("copy record differs from inventory")
        if taken > now:
            raise CopyError("copy timestamp is in the future")
        if now - taken > timedelta(days=entry.max_age_days):
            raise CopyError("copy is too old")
        if entry.kind == OCI:
            source.seek(payload_start)
            check_image(source, entry.sha256)
        elif payload_sum != entry.sha256:
            raise CopyError("payload sum differs from pin")


def refuse_copy(name: str, reason: object) -> None:
    """Emit the release train's cause on one line per refused copy."""
    label = name if NAME.fullmatch(name) else ascii(name)
    detail = " ".join(str(reason).splitlines())
    sys.stderr.write(f"own copy missing, old or damaged: {label}: {detail}\n")


def check(directory: Path, entries: dict[str, Copy], names: list[str], present_only: bool) -> int:
    """Require the selected copies and verify every file found in the store."""
    if bool(names) == present_only:
        raise CopyError("supply required copy names or --present-only exclusively")
    private = inspect_directory(directory)
    paths = sorted(directory.iterdir())
    now = now_utc()
    present = {path.name for path in paths}
    failed = False
    for name in dict.fromkeys(names):
        if name not in entries or name + COPY_SUFFIX not in present:
            refuse_copy(name, "unlisted copy" if name not in entries else "missing file")
            failed = True
    found = False
    for path in paths:
        if path.name in MARKERS:
            continue
        name = path.name.removesuffix(COPY_SUFFIX)
        try:
            if path.name == STAGING:
                inspect_path(path, directory=True)
                continue
            found = True
            if not path.name.endswith(COPY_SUFFIX) or name not in entries:
                if path.name.endswith(COPY_SUFFIX) and name in names:
                    continue  # Already reported as an unknown requested name.
                raise CopyError("unlisted copy")
            require_access(entries[name], private)
            check_file(path, entries[name], now)
        except (OSError, ValueError, TypeError, KeyError, OverflowError, tarfile.TarError) as error:
            refuse_copy(name, error)
            failed = True
    if present_only:
        print("Checked only present copies.")
        if not found and not failed:
            raise CopyError("empty copy directory")
    return int(failed)


def download_file(entry: Copy, target: IO[bytes]) -> None:
    """Fetch a whole file and compare the transported bytes with the pin."""
    url = wheel_url(entry) if entry.kind == PYPI_WHEEL else entry.source
    with request(url) as response:
        if stream_sum(response, target) != entry.sha256:
            raise CopyError(f"{entry.name}: payload sum differs")


def write_file(stage: Path, entry: Copy) -> Path:
    """Write all bytes of an envelope and flush it before publication."""
    saved = stage / "copy"
    flags = os.O_RDWR | os.O_CREAT | os.O_EXCL | getattr(os, "O_BINARY", 0)
    with os.fdopen(os.open(saved, flags, 0o600), "w+b") as target:
        target.write(record(entry, now_utc()))
        target.flush()
        if entry.kind == OCI:
            download_image(entry, stage, target)
        else:
            download_file(entry, target)
        target.seek(0)
        digest = stream_sum(target)
        target.write(digest.encode())
        target.flush()
        os.fsync(target.fileno())
    return saved


def inspect_destination(dest: Path) -> None:
    """Reject case aliases and links before writing or replacing the destination."""
    for other in dest.parent.iterdir():
        if other.name != dest.name and other.name.casefold() == dest.name.casefold():
            raise CopyError(f"{other.name!r}: conflicts with copy name")
    with suppress(FileNotFoundError):
        inspect_path(dest)


def take(directory: Path, entries: dict[str, Copy], name: str) -> None:
    """Fetch one copy into a private staging directory and publish it atomically."""
    if not NAME.fullmatch(name) or name not in entries:
        raise CopyError(f"{name!r}: unlisted or unsafe name")
    entry = entries[name]
    require_access(entry, inspect_directory(directory))
    dest = directory / (name + COPY_SUFFIX)
    inspect_destination(dest)
    staging = directory / STAGING
    with suppress(FileExistsError):
        staging.mkdir(mode=0o700)
    inspect_path(staging, directory=True)
    with tempfile.TemporaryDirectory(dir=staging) as stage:
        saved = write_file(Path(stage), entry)
        require_access(entry, inspect_directory(directory))
        inspect_destination(dest)
        saved.replace(dest)


def main(argv: list[str] | None = None) -> int:
    """List, check, or take an outside copy."""
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--manifest", type=Path, action="append", help="use a different inventory")
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser(LIST, help="print the inventory as JSON")
    check_parser = commands.add_parser(CHECK, help="verify the stored copies offline")
    check_parser.add_argument("directory", type=Path)
    check_parser.add_argument("names", metavar="NAME", nargs="*")
    check_parser.add_argument("--present-only", action="store_true", help="check only present copies")
    take_parser = commands.add_parser("take", help="refresh one copy in an existing directory")
    take_parser.add_argument("name")
    take_parser.add_argument("directory", type=Path)
    args = parser.parse_args(argv)
    if args.manifest and len(args.manifest) != 1:
        parser.error("--manifest may be supplied once")
    manifest = args.manifest[0] if args.manifest else DEFAULT_MANIFEST
    try:
        entries = load_manifest(manifest)
        if args.command == LIST:
            sys.stdout.write(
                json.dumps([asdict(entry) for entry in entries.values()], indent=2) + "\n"
            )
        elif args.command == CHECK:
            return check(args.directory, entries, args.names, args.present_only)
        else:
            take(args.directory, entries, args.name)
    except urllib.error.HTTPError as error:
        error.close()
        refuse_copy(args.name, f"HTTP {error.code}")
        return 1
    except (
        OSError,
        TypeError,
        AttributeError,
        KeyError,
        ValueError,
        OverflowError,
        http.client.HTTPException,
        tarfile.TarError,
    ) as error:
        if args.command == "take":
            refuse_copy(args.name, error)
        elif args.command == CHECK and args.names:
            for name in dict.fromkeys(args.names):
                refuse_copy(name, error)
        else:
            sys.stderr.write(f"{error}\n")
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
