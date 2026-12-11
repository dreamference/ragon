"""Build the plugin mirror shipped inside every release (remote-sessions spec RS-6, V18 build, Q4).

A release-build step on the project's build machines fetches the vendor's plugin catalogue and the
plugin sources it lists at a pinned date, drops plugins whose licence forbids redistribution (each
drop is logged), and writes ``plugins-mirror.tar.zst`` holding ``manifest.json`` and
``plugins/<name>/<file>`` for every kept plugin. The manifest records the pinned date, the catalogue
digest, and a SHA-256 for every file. Only the build machines contact the vendor: the catalogue
address is a command-line argument of the build step and is written to the release's egress notes
file, never into the archive and never read on a user's node.

``verify`` checks an archive without any network access (test T18): the manifest parses, every file
it lists is present, and every checksum matches.

The release is bound to an immutable catalogue snapshot: ``--catalogue-sha256`` is the digest of
the catalogue bytes, and the build fails when the fetched bytes differ. Every plugin needs a
source digest to be eligible. A pinned source must be fetched and match that digest. Fetching is restricted to
HTTPS addresses on the ``--allowed-host`` list (the catalogue's own host is not implied), every
redirect is checked against it, and every body, member count and total is bounded while streaming.
The archive carries a kept-only catalogue with mirror-local paths; the egress notes go to
``--notes-out``, outside the uploaded directory.

Usage:
  plugin_mirror.py build --catalogue-url URL --catalogue-sha256 HEX --pinned-date YYYY-MM-DD
      --allowed-host HOST [--allowed-host HOST ...] --out DIR --notes-out FILE
  plugin_mirror.py verify ARCHIVE

Standard library plus the ``zstd`` command line tool.
"""

import argparse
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
from dataclasses import dataclass
from pathlib import Path
from typing import BinaryIO, Callable

ARCHIVE_NAME = "plugins-mirror.tar.zst"
EGRESS_NOTES_NAME = "plugins-mirror-egress.txt"
CATALOGUE_NAME = "catalogue.json"
MAX_REDIRECTS = 3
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


class MirrorError(Exception):
    """A fetch or archive read that must stop the build (fail closed)."""


class UnapprovedSource(MirrorError):
    """The address in the pinned catalogue is ineligible for mirroring."""


@dataclass(frozen=True)
class Limits:
    catalogue_bytes: int = 8 * 1024 * 1024
    source_bytes: int = 64 * 1024 * 1024
    total_bytes: int = 1024 * 1024 * 1024
    members: int = 4096
    plugins: int = 2048


@dataclass
class Response:
    """One answer of the transport; redirects are NOT followed by the transport."""

    status: int
    stream: BinaryIO
    location: str | None = None
    content_length: int | None = None


Transport = Callable[[str], Response]
Fetcher = Callable[[str], bytes]
_HOST = re.compile(r"[a-z0-9]([a-z0-9.-]{0,251}[a-z0-9])?")


def sha256(data: bytes) -> str:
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


def checked_fetch(
    url: str, transport: Transport, allowed_hosts: frozenset[str], limit: int
) -> bytes:
    """Fetch ``url`` through ``transport``: every address (and redirect target) is checked first."""
    try:
        current = check_url(url, allowed_hosts)
    except MirrorError as error:
        raise UnapprovedSource(str(error)) from error
    for _ in range(MAX_REDIRECTS + 1):
        response = transport(current)
        try:
            if 300 <= response.status < 400:
                if not response.location:
                    raise MirrorError(f"redirect from {current!r} without a location")
                current = check_url(
                    urllib.parse.urljoin(current, response.location),
                    frozenset({urllib.parse.urlsplit(url).hostname}),
                )
                continue
            if response.status != 200:
                raise MirrorError(f"{current!r} answered {response.status}")
            return read_limited(response.stream, limit, response.content_length)
        finally:
            response.stream.close()
    raise MirrorError(f"more than {MAX_REDIRECTS} redirects from {url!r}")


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def _opener(https: urllib.request.BaseHandler | None = None) -> urllib.request.OpenerDirector:
    """An opener with no FileHandler, FTPHandler or DataHandler: https, redirects returned to the caller, errors."""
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
        return Response(error.code, error)
    length = answer.headers.get("Content-Length")
    return Response(
        answer.status, answer, None, int(length) if length and length.isdigit() else None
    )


def _safe_name(name: str) -> bool:
    return bool(re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]{0,127}", name))


def collect(
    catalogue_url: str,
    catalogue_sha256: str,
    pinned_date: str,
    fetch: Callable[[str, int], bytes],
    log: Callable[[str], None],
    limits: Limits = Limits(),
) -> tuple[dict, dict[str, bytes]]:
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
    entries = []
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
        if not isinstance(want, str) or not re.fullmatch(r"[0-9a-fA-F]{64}", want):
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


def write_archive(manifest: dict, files: dict[str, bytes], out: Path) -> None:
    """Write the tar (manifest first, fixed times and owners) through zstd."""
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w", format=tarfile.PAX_FORMAT) as tar:
        members = {MANIFEST_NAME: json.dumps(manifest, indent=2, sort_keys=True).encode() + b"\n"}
        members.update(dict(sorted(files.items())))
        for path, data in members.items():
            info = tarfile.TarInfo(path)
            info.size = len(data)
            info.mtime = 0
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
            found[member.name] = tar.extractfile(member).read()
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
    if not re.fullmatch(r"[0-9a-fA-F]{64}", catalogue_sha256):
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
    out_dir.mkdir(parents=True, exist_ok=True)
    archive = out_dir / ARCHIVE_NAME
    notes = [
        "Plugin mirror, build machine only (never contacted from a user's node).",
        f"destination: {catalogue_url}",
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
        staged_notes.write_text("\n".join(notes) + "\n")
        staged_notes.replace(notes_out)
        staged.replace(archive)
    return archive


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="command", required=True)
    b = sub.add_parser("build")
    b.add_argument("--catalogue-url", required=True)
    b.add_argument("--catalogue-sha256", required=True, help="digest of the pinned catalogue bytes")
    b.add_argument("--pinned-date", required=True, help="YYYY-MM-DD, the snapshot's own date")
    b.add_argument("--allowed-host", required=True, action="append", dest="hosts")
    b.add_argument("--out", required=True, type=Path)
    b.add_argument("--notes-out", required=True, type=Path)
    v = sub.add_parser("verify")
    v.add_argument("archive", type=Path)
    args = parser.parse_args(argv)
    if args.command == "build":
        if not re.fullmatch(r"\d{4}-\d{2}-\d{2}", args.pinned_date):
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
    problems = verify(args.archive)
    for problem in problems:
        print(problem, file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
