#!/usr/bin/env python3
"""Packaging, verification and marketplace upload of the JetBrains plugin (row IX4d).

specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md §14. The Gradle build makes the plugin zip
(`./gradlew :plugin:buildPlugin`, unsigned; the workflow's signing job signs it); this
script is everything around it, in plain Python so that the same code runs on the three
operating systems and in the unit tests:

  version   check ide/jetbrains/gradle.properties pluginVersion against a release version
  verify    check a plugin zip: layout, plugin.xml id/version/build range, jars, no secrets
  package   verify, then write ragon-jetbrains-<version>.zip and its sha256 line to a directory
  smoke     verify and unpack the zip into a fresh directory, read the unpacked descriptor back
  publish   the marketplace upload: a dry run by default; --upload sends it

The upload reads its token from the environment variable named by --token-env and never prints it.
Nothing here reaches the network unless `publish --upload` is given.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import secrets
import shutil
import sys
import tempfile
import urllib.request
import zipfile
from pathlib import Path
from typing import Any, Callable
from xml.etree import ElementTree

PLUGIN_ID = "ai.dreamference.ragon"
UPLOAD_URL = "https://plugins.jetbrains.com/plugin/uploadPlugin"
TOKEN_ENV = "JETBRAINS_MARKETPLACE_TOKEN"
ROOT = Path(__file__).resolve().parent.parent
PROPERTIES = ROOT / "ide/jetbrains/gradle.properties"
# A release version as release.yml accepts it: three numbers or four (0.9.12.1), then a prerelease tail.
RELEASE_VERSION = re.compile(r"^(\d+)\.(\d+)\.(\d+)(?:\.\d+)?(?:-([0-9A-Za-z.-]+))?$")
# A file with one of these names in the zip is a leaked secret or build debris.
FORBIDDEN = re.compile(r"(^|/)(\.env|id_rsa|id_ed25519|private[-_]?key[^/]*|[^/]*\.(pem|key|p12|jks))$", re.I)
# The IDE brings its own Kotlin standard library; the plugin must not ship a second one.
STDLIB = re.compile(r"(^|/)kotlin-stdlib[^/]*\.jar$")
SECRET_VALUE = re.compile(r"-----BEGIN [A-Z ]*PRIVATE KEY-----")


class PackagingError(Exception):
    """A check failed; the message is the whole explanation."""


def parse_version(text: str) -> tuple[str, str]:
    """Return (version, channel). `v` is stripped; a prerelease tail names the channel."""
    text = text.strip().removeprefix("v")
    m = RELEASE_VERSION.match(text)
    if not m:
        raise PackagingError(f"not a release version: {text!r}")
    pre = m.group(4)
    channel = re.split(r"[.-]", pre)[0].lower() if pre else ""
    return text, channel


def plugin_version(properties: Path = PROPERTIES) -> str:
    for line in properties.read_text().splitlines():
        key, sep, value = line.partition("=")
        if sep and key.strip() == "pluginVersion":
            return value.strip()
    raise PackagingError(f"no pluginVersion in {properties.name}")


def check_version(release: str, properties: Path = PROPERTIES) -> str:
    want, _ = parse_version(release)
    have = plugin_version(properties)
    if have != want:
        raise PackagingError(f"pluginVersion is {have}, the release is {want}")
    return want


def read_descriptor(zf: zipfile.ZipFile) -> dict[str, Any]:
    """Find the plugin.xml of the one plugin jar of the zip and read it."""
    jars = [n for n in zf.namelist() if re.fullmatch(r"[^/]+/lib/[^/]+\.jar", n)]
    for name in jars:
        with zf.open(name) as fh, zipfile.ZipFile(fh) as jar:  # type: ignore[arg-type]
            if "META-INF/plugin.xml" in jar.namelist():
                root = ElementTree.fromstring(jar.read("META-INF/plugin.xml"))
                ide = root.find("idea-version")
                return {
                    "jar": name,
                    "id": (root.findtext("id") or "").strip(),
                    "name": (root.findtext("name") or "").strip(),
                    "version": (root.findtext("version") or "").strip(),
                    "since": ide.get("since-build", "") if ide is not None else "",
                    "until": ide.get("until-build", "") if ide is not None else "",
                    "vendor": (root.findtext("vendor") or "").strip(),
                    "description": (root.findtext("description") or "").strip(),
                }
    raise PackagingError("no jar in <plugin>/lib/ carries META-INF/plugin.xml")


def verify_zip(path: Path, version: str | None = None) -> dict[str, Any]:
    if not zipfile.is_zipfile(path):
        raise PackagingError(f"{path.name} is not a zip")
    with zipfile.ZipFile(path) as zf:
        bad = zf.testzip()
        if bad:
            raise PackagingError(f"corrupt entry {bad}")
        names = zf.namelist()
        tops = {n.split("/", 1)[0] for n in names if n}
        if len(tops) != 1:
            raise PackagingError(f"the zip must hold one top directory, it holds {sorted(tops)}")
        for n in names:
            if n.startswith("/") or ".." in n.split("/"):
                raise PackagingError(f"unsafe path {n!r}")
            if FORBIDDEN.search(n):
                raise PackagingError(f"{n} looks like a secret or key file")
            if STDLIB.search(n):
                raise PackagingError(f"{n}: the plugin must not ship its own Kotlin standard library")
        d = read_descriptor(zf)
        for jar_name in (n for n in names if n.endswith(".jar")):
            with zf.open(jar_name) as fh, zipfile.ZipFile(fh) as jar:  # type: ignore[arg-type]
                for inner in jar.namelist():
                    if FORBIDDEN.search(inner):
                        raise PackagingError(f"{jar_name}:{inner} looks like a secret or key file")
        for n in names:
            if n.endswith((".xml", ".properties", ".json", ".txt")) and not n.endswith("/"):
                if SECRET_VALUE.search(zf.read(n).decode("utf-8", "replace")):
                    raise PackagingError(f"{n} holds a private key")
    if d["id"] != PLUGIN_ID:
        raise PackagingError(f"plugin id is {d['id']!r}, expected {PLUGIN_ID!r}")
    if not d["name"] or not d["vendor"] or not d["description"]:
        raise PackagingError("plugin.xml lacks name, vendor or description")
    if not d["since"]:
        raise PackagingError("plugin.xml has no since-build")
    if d["until"]:
        raise PackagingError(f"until-build {d['until']} would refuse a newer IDE; leave it open")
    try:
        parse_version(d["version"])
    except PackagingError:
        raise PackagingError(f"plugin version {d['version']!r} is not a release version") from None
    if version is not None and d["version"] != parse_version(version)[0]:
        raise PackagingError(f"plugin version is {d['version']}, the release is {version}")
    d["top"] = tops.pop()
    return d


def sha256_of(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def package(zip_path: Path, out: Path, version: str | None = None) -> Path:
    d = verify_zip(zip_path, version)
    out.mkdir(parents=True, exist_ok=True)
    dest = out / f"ragon-jetbrains-{d['version']}.zip"
    if dest.resolve() != zip_path.resolve():
        shutil.copyfile(zip_path, dest)
    (out / f"{dest.name}.sha256").write_text(f"{sha256_of(dest)}  {dest.name}\n")
    return dest


def smoke(zip_path: Path, version: str | None = None) -> dict[str, Any]:
    """Verify, unpack into a fresh directory and read the descriptor from the unpacked jar."""
    d = verify_zip(zip_path, version)
    with tempfile.TemporaryDirectory(prefix="ragon-jb-smoke-") as tmp:
        with zipfile.ZipFile(zip_path) as zf:
            zf.extractall(tmp)
        jar = Path(tmp) / d["jar"]
        if not jar.is_file() or jar.stat().st_size == 0:
            raise PackagingError("the unpacked plugin jar is missing or empty")
        with zipfile.ZipFile(jar) as jf:
            classes = [n for n in jf.namelist() if n.startswith("ai/dreamference/ragon/ide/") and n.endswith(".class")]
        if not classes:
            raise PackagingError("the plugin jar holds no ai.dreamference.ragon.ide classes")
        d["classes"] = len(classes)
    return d


def upload_request(zip_path: Path, token: str, channel: str, boundary: str | None = None) -> urllib.request.Request:
    """The marketplace's multipart upload request (plugin id, channel, file); built, not sent."""
    b = boundary or secrets.token_hex(16)
    parts: list[bytes] = []

    def field(name: str, value: str) -> None:
        parts.append(f'--{b}\r\nContent-Disposition: form-data; name="{name}"\r\n\r\n{value}\r\n'.encode())

    field("xmlId", PLUGIN_ID)
    if channel:
        field("channel", channel)
    parts.append(
        f'--{b}\r\nContent-Disposition: form-data; name="file"; filename="{zip_path.name}"\r\n'
        "Content-Type: application/zip\r\n\r\n".encode() + zip_path.read_bytes() + b"\r\n"
    )
    parts.append(f"--{b}--\r\n".encode())
    return urllib.request.Request(
        UPLOAD_URL,
        data=b"".join(parts),
        method="POST",
        headers={
            "Authorization": f"Bearer {token}",
            "Content-Type": f"multipart/form-data; boundary={b}",
        },
    )


def publish(
    zip_path: Path,
    version: str,
    *,
    upload: bool = False,
    token_env: str = TOKEN_ENV,
    environ: dict[str, str] | None = None,
    send: Callable[[urllib.request.Request], int] | None = None,
) -> dict[str, Any]:
    """Dry run unless `upload`. Returns what was (or would be) sent, never the token."""
    env = os.environ if environ is None else environ
    d = verify_zip(zip_path, version)
    _, channel = parse_version(version)
    plan = {
        "url": UPLOAD_URL,
        "plugin": PLUGIN_ID,
        "version": d["version"],
        "channel": channel or "default",
        "file": zip_path.name,
        "bytes": zip_path.stat().st_size,
        "sha256": sha256_of(zip_path),
        "uploaded": False,
    }
    if not upload:
        return plan
    token = env.get(token_env, "")
    if not token:
        raise PackagingError(f"{token_env} is not set; nothing was uploaded")
    req = upload_request(zip_path, token, channel)
    status = (send or _send)(req)
    if not 200 <= status < 300:
        raise PackagingError(f"the marketplace answered HTTP {status}")
    plan["uploaded"] = True
    return plan


def _send(req: urllib.request.Request) -> int:
    with urllib.request.urlopen(req, timeout=300) as resp:  # noqa: S310 (fixed https URL)
        return resp.status


def main(argv: list[str] | None = None) -> int:
    p = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = p.add_subparsers(dest="cmd", required=True)
    s = sub.add_parser("version")
    s.add_argument("release")
    s.add_argument("--properties", type=Path, default=PROPERTIES)
    for name in ("verify", "package", "smoke", "publish"):
        s = sub.add_parser(name)
        s.add_argument("zip", type=Path)
        s.add_argument("--version", help="the release version the plugin must carry")
        if name == "package":
            s.add_argument("--out", type=Path, required=True)
        if name == "publish":
            s.add_argument("--upload", action="store_true", help="really send it (default: dry run)")
            s.add_argument("--token-env", default=TOKEN_ENV)
    a = p.parse_args(argv)
    try:
        if a.cmd == "version":
            print(check_version(a.release, a.properties))
        elif a.cmd == "verify":
            print(json.dumps(verify_zip(a.zip, a.version), indent=2))
        elif a.cmd == "package":
            print(package(a.zip, a.out, a.version))
        elif a.cmd == "smoke":
            print(json.dumps(smoke(a.zip, a.version), indent=2))
        else:
            if not a.version:
                raise PackagingError("publish needs --version")
            print(json.dumps(publish(a.zip, a.version, upload=a.upload, token_env=a.token_env), indent=2))
    except PackagingError as e:
        print(f"error: {e}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
