#!/usr/bin/env python3
"""Builds the Ragon WSL2 distribution tarball (specs/DREAMFERENCE_RAGON_NODE_SIDECARS.md, W1, SC2).

    scripts/build_wsl_distribution.py plan   --lock LOCK --arch amd64|arm64 [--json]
    scripts/build_wsl_distribution.py fetch  --lock LOCK --arch ARCH --inputs DIR
    scripts/build_wsl_distribution.py build  --lock LOCK --arch ARCH --inputs DIR --out DIR

The tarball is assembled, never installed into: no chroot, no apt, no dockerd runs at build time,
because none of them gives a byte-identical result. The inputs are the Ubuntu base root filesystem
and the Docker Engine .deb packages, each fetched by the CI job into --inputs under the file name the
lock gives, and each checked against the lock's SHA-256 before it is read. The packages are placed
under /opt/ragon/debs and installed by dpkg at the distribution's first start (W1); the four sidecar
images are listed by digest in /usr/share/ragon/images.lock and pulled by digest at first start, so
the tarball carries no image layers (an image update is `ragon update`'s, W8, and needs no new tarball).

Refused, with exit 2 and nothing written: a lock with an image reference lacking `@sha256:`, an
input whose hash differs, a pin the lock leaves empty, an architecture the lock lacks.
Packing is deterministic: entries sorted by name, one fixed modification time, numeric base ownership and no
names, gzip without a timestamp or file name; the same inputs give the same bytes.
"""

from __future__ import annotations

import argparse
import bz2
import fcntl
import gzip
import hashlib
import io
import json
import lzma
import os
import stat
import tempfile
import re
import sys
import tarfile
from contextlib import contextmanager
from pathlib import Path, PurePosixPath
from typing import Any

ARCHES = ("amd64", "arm64")
ROLES = {"forge", "image_search", "search", "speech"}
CHUNK = 1024 * 1024
MAX_INPUT_BYTES = 512 * CHUNK
MAX_ARCHIVE_BYTES = 2 * 1024 * CHUNK
MAX_MEMBERS = 100_000
MAX_LOCK_BYTES = CHUNK
DIGEST_RE = re.compile(r"[^\s@]+@sha256:[0-9a-f]{64}")
SHA_RE = re.compile(r"[0-9a-f]{64}")
DEBS_DIR = "opt/ragon/debs"
IMAGES_LOCK = "usr/share/ragon/images.lock"
INFO_FILE = "usr/share/ragon/distribution.json"
WSL_CONF = "etc/wsl.conf"
WSL_CONF_TEXT = "[boot]\nsystemd=true\n\n[user]\ndefault=root\n"


class Refused(Exception):
    """The lock or an input is not acceptable; nothing is written."""


def load_lock(path: Path) -> dict[str, Any]:
    with _regular(path) as source:
        raw = source.read(MAX_LOCK_BYTES + 1)
    if len(raw) > MAX_LOCK_BYTES:
        raise Refused("lock exceeds the byte limit")
    lock = json.loads(raw)
    if not isinstance(lock, dict):
        raise Refused("lock must be an object")
    for key in ("source_date_epoch", "images", "arches"):
        if key not in lock:
            raise Refused(f"lock lacks {key}")
    return lock


def check_images(lock: dict[str, Any]) -> list[tuple[str, str]]:
    if not isinstance(lock.get("images"), dict) or set(lock["images"]) != ROLES:
        raise Refused("images must contain exactly the four sidecar roles")
    out = []
    for name, ref in sorted(lock["images"].items()):
        if not isinstance(ref, str) or not DIGEST_RE.fullmatch(ref):
            raise Refused(f"image {name} is not pinned by @sha256:<64 hex>: {ref!r}")
        out.append((name, ref))
    return out


def arch_inputs(lock: dict[str, Any], arch: str) -> dict[str, Any]:
    if arch not in ARCHES or not isinstance(lock["arches"], dict) or arch not in lock["arches"]:
        raise Refused(f"architecture {arch} is not in the lock")
    spec = lock["arches"][arch]
    if (
        not isinstance(spec, dict)
        or not isinstance(spec.get("debs"), list)
        or not 1 <= len(spec["debs"]) <= 64
    ):
        raise Refused(f"{arch}: base or Docker Engine packages missing")
    names = set()
    for f in [spec.get("base"), *spec["debs"]]:
        if not isinstance(f, dict) or not isinstance(f.get("file"), str):
            raise Refused(f"{arch}: base or package pin missing")
        name = f["file"]
        if not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9._+~-]{0,254}", name) or name in names:
            raise Refused("invalid or duplicate input filename")
        if not isinstance(f.get("sha256"), str) or not SHA_RE.fullmatch(f["sha256"]):
            raise Refused(f"{arch}: {name} has no pinned sha256")
        names.add(name)
    return spec


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


@contextmanager
def _regular(path):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as stream:
        if not stat.S_ISREG(os.fstat(stream.fileno()).st_mode):
            raise Refused("expected a regular input file")
        yield stream


def _copy(source, dest, limit):
    digest = hashlib.sha256()
    size = 0
    while chunk := source.read(min(CHUNK, limit - size + 1)):
        size += len(chunk)
        if size > limit:
            raise Refused("input exceeds the byte limit")
        dest.write(chunk)
        digest.update(chunk)
    return digest.hexdigest(), size


def _stage_pins(spec, folder, open_source):
    remaining = MAX_ARCHIVE_BYTES
    for pin in [spec["base"], *spec["debs"]]:
        with open_source(pin) as source, (folder / pin["file"]).open("xb") as dest:
            digest, size = _copy(source, dest, min(remaining, MAX_INPUT_BYTES))
        if digest != pin["sha256"]:
            raise Refused(f"input {pin['file']} does not match the lock's sha256")
        remaining -= size


@contextmanager
def _directory_lock(folder):
    fd = os.open(folder, os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX)
        yield
    finally:
        os.close(fd)


def fetch(lock: dict[str, Any], arch: str, inputs: Path) -> None:
    """Stage bounded downloads privately and publish only verified inputs."""
    import urllib.request

    check_images(lock)
    spec = arch_inputs(lock, arch)

    def download(pin):
        url = pin.get("url", "")
        if not url.startswith(("https://", "file://")):
            raise Refused("input has no supported URL in the lock")
        return urllib.request.urlopen(url, timeout=30)  # noqa: S310

    inputs.mkdir(parents=True, exist_ok=True)
    with _directory_lock(inputs), tempfile.TemporaryDirectory(dir=inputs) as tmp:
        folder = Path(tmp)
        _stage_pins(spec, folder, download)
        for path in folder.iterdir():
            path.replace(inputs / path.name)


def plan(lock: dict[str, Any], arch: str) -> dict[str, Any]:
    images = check_images(lock)
    spec = arch_inputs(lock, arch)
    return {
        "arch": arch,
        "output": f"ragon-wsl-{arch}.tar.gz",
        "source_date_epoch": lock["source_date_epoch"],
        "base": spec["base"],
        "debs": spec["debs"],
        "images": dict(images),
        "steps": [
            "verify every input against the lock's sha256",
            "read the base root filesystem, normalise every entry (numeric ownership preserved, fixed mtime)",
            f"add {DEBS_DIR}/<deb> for each Docker Engine package",
            f"add {IMAGES_LOCK} (the sidecar images by digest) and {INFO_FILE}",
            f"add {WSL_CONF}",
            "sort entries by name, write a tar with no timestamps, gzip without a timestamp",
            "write the manifest with the tarball's sha256",
        ],
    }


def _norm(ti: tarfile.TarInfo, epoch: int) -> tarfile.TarInfo:
    ti.uname = ti.gname = ""
    ti.mtime = epoch
    ti.pax_headers = {
        k: v
        for k, v in ti.pax_headers.items()
        if k not in {"path", "linkpath", "mtime", "atime", "ctime", "uid", "gid", "uname", "gname"}
    }
    return ti


def _file_member(
    name: str, data: bytes, epoch: int, mode: int = 0o644
) -> tuple[tarfile.TarInfo, bytes]:
    ti = tarfile.TarInfo(name)
    ti.size = len(data)
    ti.mode = mode
    return _norm(ti, epoch), data


def _member_name(name: str) -> str:
    if name.startswith("/") or ".." in name.split("/") or len(name) > 4096:
        raise Refused("unsafe base member name")
    while name.startswith("./"):
        name = name[2:]
    if name not in ("", ".") and any(p in ("", ".") for p in name.split("/")):
        raise Refused("ambiguous base member name")
    return name


def _plain_base(source, output):
    with source.open("rb") as raw:
        magic = raw.read(6)
    opener = open
    for signature, unpack in (
        (b"\x1f\x8b", gzip.open),
        (b"BZh", bz2.open),
        (b"\xfd7zXZ", lzma.open),
    ):
        if magic.startswith(signature):
            opener = unpack
            break
    with opener(source, "rb") as archive, output.open("xb") as dest:
        _copy(archive, dest, MAX_ARCHIVE_BYTES)


def _members(base, epoch):
    entries = {}
    for count, member in enumerate(base, 1):
        if count > MAX_MEMBERS or member.size > MAX_ARCHIVE_BYTES or member.issparse():
            raise Refused("base exceeds member or expanded byte limit")
        name = _member_name(member.name)
        if name in {"", "."} and member.isdir():
            continue
        if not name or name == "." or name in entries:
            raise Refused("duplicate, invalid or excessive base entries")
        if member.islnk():
            member.linkname = _member_name(member.linkname)
        member.name = name
        entries[name] = _norm(member, epoch)
    return entries


def _assemble(plan, stage, epoch, base_path, output):
    image_lines = "".join(f"{n} {ref}\n" for n, ref in sorted(plan["images"].items()))
    info = {"arch": plan["arch"], "base": plan["base"]["sha256"], "images": plan["images"]}
    additions = {
        IMAGES_LOCK: image_lines.encode(),
        WSL_CONF: WSL_CONF_TEXT.encode(),
        INFO_FILE: (json.dumps(info, sort_keys=True) + "\n").encode(),
    }
    packages = {f"{DEBS_DIR}/{f['file']}": stage / f["file"] for f in plan["debs"]}
    with tarfile.open(base_path, "r:") as base:
        entries = _members(base, epoch)
        if entries.keys() & (additions.keys() | packages.keys()):
            raise Refused("base collides with a generated member")
        for name in entries.keys() | additions.keys() | packages.keys():
            for parent in PurePosixPath(name).parents:
                ancestor = entries.get(str(parent))
                if (
                    str(parent) in additions
                    or str(parent) in packages
                    or (ancestor is not None and not ancestor.isdir())
                ):
                    raise Refused("base entry has a non-directory parent")
        with gzip.GzipFile(filename="", mode="wb", fileobj=output, mtime=0) as gz:
            with tarfile.open(fileobj=gz, mode="w", format=tarfile.PAX_FORMAT) as tf:
                for name in sorted(entries.keys() | additions.keys() | packages.keys()):
                    if name in entries:
                        member = entries[name]
                        tf.addfile(member, base.extractfile(member) if member.isfile() else None)
                    elif name in packages:
                        member, _ = _file_member(name, b"", epoch)
                        member.size = packages[name].stat().st_size
                        with packages[name].open("rb") as data:
                            tf.addfile(member, data)
                    else:
                        member, payload = _file_member(name, additions[name], epoch)
                        tf.addfile(member, io.BytesIO(payload))


def pack(lock: dict[str, Any], arch: str, inputs: Path, out: Path) -> dict[str, Any]:
    p = plan(lock, arch)
    epoch = int(lock["source_date_epoch"])
    with tempfile.TemporaryDirectory(dir=inputs.parent) as tmp:
        stage = Path(tmp)
        pins = stage / "inputs"
        pins.mkdir()
        _stage_pins(arch_inputs(lock, arch), pins, lambda pin: _regular(inputs / pin["file"]))
        base = stage / "root.tar"
        _plain_base(pins / p["base"]["file"], base)
        tar_path = stage / p["output"]
        with tar_path.open("xb") as raw:
            _assemble(p, pins, epoch, base, raw)
        manifest = {k: p[k] for k in ("arch", "base", "debs", "images", "source_date_epoch")}
        manifest.update(file=p["output"], sha256=sha256_file(tar_path))
        out.mkdir(parents=True, exist_ok=True)
        with _directory_lock(out), tempfile.TemporaryDirectory(dir=out) as publication:
            dest = Path(publication)
            with tar_path.open("rb") as source, (dest / tar_path.name).open("xb") as target:
                _copy(source, target, 2 * MAX_ARCHIVE_BYTES + MAX_INPUT_BYTES)
            record = dest / f"ragon-wsl-{arch}.manifest.json"
            record.write_text(
                json.dumps(manifest, indent=2, sort_keys=True) + "\n", encoding="utf-8"
            )
            (dest / tar_path.name).replace(out / tar_path.name)
            record.replace(out / record.name)
        return manifest


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    for name in ("plan", "fetch", "build"):
        s = sub.add_parser(name)
        s.add_argument("--lock", type=Path, required=True)
        s.add_argument("--arch", choices=ARCHES, required=True)
        if name == "plan":
            s.add_argument("--json", action="store_true")
        else:
            s.add_argument("--inputs", type=Path, required=True)
        if name == "build":
            s.add_argument("--out", type=Path, required=True)
    a = ap.parse_args(argv)
    try:
        lock = load_lock(a.lock)
        if a.cmd == "plan":
            p = plan(lock, a.arch)
            print(json.dumps(p, indent=2, sort_keys=True) if a.json else "\n".join(p["steps"]))
        elif a.cmd == "fetch":
            fetch(lock, a.arch, a.inputs)
        else:
            m = pack(lock, a.arch, a.inputs, a.out)
            print(f"{m['file']} {m['sha256']}")
    except (Refused, OSError, ValueError, tarfile.TarError) as e:
        print(f"refused: {e}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
