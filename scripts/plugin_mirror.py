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

Usage:
  plugin_mirror.py build --catalogue-url URL --pinned-date YYYY-MM-DD --out DIR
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
import urllib.request
from pathlib import Path
from typing import Callable

ARCHIVE_NAME = "plugins-mirror.tar.zst"
EGRESS_NOTES_NAME = "plugins-mirror-egress.txt"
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

Fetcher = Callable[[str], bytes]


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def http_fetch(url: str) -> bytes:
    """The one place the build step touches the network."""
    request = urllib.request.Request(url, headers={"User-Agent": "ragon-release-build"})
    with urllib.request.urlopen(request, timeout=60) as response:  # noqa: S310 (build machine only)
        return response.read()


def _safe_name(name: str) -> bool:
    return bool(re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]{0,127}", name))


def collect(
    catalogue_url: str, pinned_date: str, fetch: Fetcher, log: Callable[[str], None]
) -> tuple[dict, dict[str, bytes]]:
    """Fetch the catalogue and the kept plugins; return (manifest, files by archive path)."""
    raw = fetch(catalogue_url)
    catalogue = json.loads(raw)
    files: dict[str, bytes] = {"catalogue.json": raw}
    entries = []
    seen: set[str] = set()
    for plugin in catalogue.get("plugins", []):
        name = str(plugin.get("name", ""))
        if not _safe_name(name) or name in seen:
            log(f"dropped {name!r}: unusable or repeated name")
            continue
        licence = str(plugin.get("license") or "")
        if licence not in REDISTRIBUTABLE:
            log(f"dropped {name}: licence {licence or 'none'} does not allow redistribution")
            continue
        source = plugin.get("source_url")
        if not source:
            log(f"dropped {name}: no source address")
            continue
        body = fetch(source)
        want = plugin.get("sha256")
        if want and sha256(body) != want:
            log(f"dropped {name}: source does not match the catalogue's checksum")
            continue
        seen.add(name)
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


def read_archive(archive: Path) -> dict[str, bytes]:
    result = subprocess.run(
        ["zstd", "-q", "-d", "-c", str(archive)], capture_output=True, check=True
    )
    found: dict[str, bytes] = {}
    with tarfile.open(fileobj=io.BytesIO(result.stdout), mode="r") as tar:
        for member in tar.getmembers():
            if not member.isfile() or member.name.startswith("/") or ".." in member.name.split("/"):
                raise ValueError(f"unsafe member {member.name!r}")
            found[member.name] = tar.extractfile(member).read()
    return found


def verify(archive: Path) -> list[str]:
    """Problems found in the archive; empty means it is complete and intact. No network."""
    try:
        members = read_archive(archive)
    except (subprocess.CalledProcessError, tarfile.TarError, ValueError, OSError) as error:
        return [f"cannot read {archive.name}: {error}"]
    if MANIFEST_NAME not in members:
        return ["manifest.json is missing"]
    try:
        manifest = json.loads(members[MANIFEST_NAME])
    except ValueError:
        return ["manifest.json does not parse"]
    problems = []
    if manifest.get("schema") != SCHEMA:
        problems.append("manifest schema is not understood")
    if not manifest.get("pinned_date"):
        problems.append("manifest has no pinned date")
    listed = manifest.get("files", {})
    for path, digest in listed.items():
        if path not in members:
            problems.append(f"{path} is listed but missing")
        elif sha256(members[path]) != digest:
            problems.append(f"{path} does not match its checksum")
    for path in members:
        if path != MANIFEST_NAME and path not in listed:
            problems.append(f"{path} is present but not listed")
    for plugin in manifest.get("plugins", []):
        if plugin.get("path") not in listed:
            problems.append(f"plugin {plugin.get('name')} points at a file the manifest lacks")
    return problems


def build(
    catalogue_url: str, pinned_date: str, out_dir: Path, fetch: Fetcher = http_fetch
) -> Path:
    log_lines: list[str] = []

    def log(line: str) -> None:
        log_lines.append(line)
        print(f"plugin mirror: {line}", file=sys.stderr)

    out_dir.mkdir(parents=True, exist_ok=True)
    manifest, files = collect(catalogue_url, pinned_date, fetch, log)
    archive = out_dir / ARCHIVE_NAME
    write_archive(manifest, files, archive)
    problems = verify(archive)
    if problems:
        raise RuntimeError("; ".join(problems))
    notes = [
        "Plugin mirror, build machine only (never contacted from a user's node).",
        f"destination: {catalogue_url}",
        f"pinned date: {pinned_date}",
        f"plugins kept: {len(manifest['plugins'])}",
        *log_lines,
    ]
    (out_dir / EGRESS_NOTES_NAME).write_text("\n".join(notes) + "\n")
    return archive


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="command", required=True)
    b = sub.add_parser("build")
    b.add_argument("--catalogue-url", required=True)
    b.add_argument("--pinned-date", required=True, help="YYYY-MM-DD")
    b.add_argument("--out", required=True, type=Path)
    v = sub.add_parser("verify")
    v.add_argument("archive", type=Path)
    args = parser.parse_args(argv)
    if args.command == "build":
        if not re.fullmatch(r"\d{4}-\d{2}-\d{2}", args.pinned_date):
            parser.error("--pinned-date must be YYYY-MM-DD")
        print(build(args.catalogue_url, args.pinned_date, args.out))
        return 0
    problems = verify(args.archive)
    for problem in problems:
        print(problem, file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
