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
Packing is deterministic: entries sorted by name, one fixed modification time, owner 0:0 and no
names, gzip without a timestamp or file name; the same inputs give the same bytes.
"""
from __future__ import annotations

import argparse
import gzip
import hashlib
import io
import json
import re
import sys
import tarfile
from pathlib import Path
from typing import Any

ARCHES = ("amd64", "arm64")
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
    lock = json.loads(path.read_text(encoding="utf-8"))
    for key in ("source_date_epoch", "images", "arches"):
        if key not in lock:
            raise Refused(f"lock lacks {key}")
    return lock


def check_images(lock: dict[str, Any]) -> list[tuple[str, str]]:
    out = []
    for name, ref in sorted(lock["images"].items()):
        if not isinstance(ref, str) or not DIGEST_RE.fullmatch(ref):
            raise Refused(f"image {name} is not pinned by @sha256:<64 hex>: {ref!r}")
        out.append((name, ref))
    return out


def arch_inputs(lock: dict[str, Any], arch: str) -> dict[str, Any]:
    if arch not in ARCHES or arch not in lock["arches"]:
        raise Refused(f"architecture {arch} is not in the lock")
    spec = lock["arches"][arch]
    files = [("base", spec.get("base")), *[("deb", d) for d in spec.get("debs", [])]]
    if not spec.get("base") or not spec.get("debs"):
        raise Refused(f"{arch}: base or Docker Engine packages missing")
    for kind, f in files:
        if not f or not f.get("file") or "/" in f["file"] or not SHA_RE.fullmatch(str(f.get("sha256"))):
            raise Refused(f"{arch}: {kind} {f and f.get('file')} has no pinned sha256")
    return spec


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def verify_inputs(spec: dict[str, Any], inputs: Path) -> None:
    for f in [spec["base"], *spec["debs"]]:
        p = inputs / f["file"]
        if not p.is_file():
            raise Refused(f"input {f['file']} is missing")
        if sha256_file(p) != f["sha256"]:
            raise Refused(f"input {f['file']} does not match the lock's sha256")


def fetch(lock: dict[str, Any], arch: str, inputs: Path) -> None:
    """Downloads each input named by its lock `url` into `inputs`, then checks it (the CI job's step)."""
    import urllib.request

    spec = arch_inputs(lock, arch)
    inputs.mkdir(parents=True, exist_ok=True)
    for f in [spec["base"], *spec["debs"]]:
        if not f.get("url", "").startswith(("https://", "file://")):
            raise Refused(f"input {f['file']} has no https url in the lock")
        with urllib.request.urlopen(f["url"]) as r, (inputs / f["file"]).open("wb") as w:  # noqa: S310
            w.write(r.read())
    verify_inputs(spec, inputs)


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
            "read the base root filesystem, normalise every entry (owner 0:0, fixed mtime)",
            f"add {DEBS_DIR}/<deb> for each Docker Engine package",
            f"add {IMAGES_LOCK} (the sidecar images by digest) and {INFO_FILE}",
            f"add {WSL_CONF}",
            "sort entries by name, write a tar with no timestamps, gzip without a timestamp",
            "write the manifest with the tarball's sha256",
        ],
    }


def _norm(ti: tarfile.TarInfo, epoch: int) -> tarfile.TarInfo:
    ti.uid = ti.gid = 0
    ti.uname = ti.gname = ""
    ti.mtime = epoch
    ti.pax_headers = {}
    return ti


def _file_member(name: str, data: bytes, epoch: int, mode: int = 0o644) -> tuple[tarfile.TarInfo, bytes]:
    ti = tarfile.TarInfo(name)
    ti.size = len(data)
    ti.mode = mode
    return _norm(ti, epoch), data


def _strip_dot_slash(name: str) -> str:
    """Drop leading "./" and "/" only: a dot-file such as ./.dockerenv keeps its dot."""
    while name.startswith(("./", "/")):
        name = name[1:]
    return name


def pack(lock: dict[str, Any], arch: str, inputs: Path, out: Path) -> dict[str, Any]:
    p = plan(lock, arch)
    spec = arch_inputs(lock, arch)
    verify_inputs(spec, inputs)
    epoch = int(lock["source_date_epoch"])
    entries: dict[str, tuple[tarfile.TarInfo, bytes | None]] = {}
    with tarfile.open(inputs / spec["base"]["file"], "r:*") as base:
        for m in base:
            name = _strip_dot_slash(m.name) or "."
            if name in (".", "") or name.startswith("/") or ".." in Path(name).parts:
                continue
            data = base.extractfile(m).read() if m.isfile() else None
            m.name = name
            entries[name] = (_norm(m, epoch), data)
    added = []
    for f in spec["debs"]:
        added.append(_file_member(f"{DEBS_DIR}/{f['file']}", (inputs / f["file"]).read_bytes(), epoch))
    image_lines = "".join(f"{n} {ref}\n" for n, ref in sorted(p["images"].items()))
    added.append(_file_member(IMAGES_LOCK, image_lines.encode(), epoch))
    info = {"arch": arch, "base": spec["base"]["sha256"], "images": p["images"]}
    added.append(_file_member(INFO_FILE, (json.dumps(info, sort_keys=True) + "\n").encode(), epoch))
    added.append(_file_member(WSL_CONF, WSL_CONF_TEXT.encode(), epoch))
    for ti, data in added:
        entries[ti.name] = (ti, data)
    for ti, _ in entries.values():
        ti.mode &= 0o7777
    out.mkdir(parents=True, exist_ok=True)
    tar_path = out / p["output"]
    with tar_path.open("wb") as raw:
        with gzip.GzipFile(filename="", mode="wb", fileobj=raw, mtime=0, compresslevel=9) as gz:
            with tarfile.open(fileobj=gz, mode="w", format=tarfile.GNU_FORMAT) as tf:
                for name in sorted(entries):
                    ti, data = entries[name]
                    tf.addfile(ti, io.BytesIO(data) if data is not None else None)
    manifest = {
        "arch": arch,
        "file": p["output"],
        "sha256": sha256_file(tar_path),
        "base": spec["base"],
        "debs": spec["debs"],
        "images": p["images"],
        "source_date_epoch": epoch,
    }
    (out / f"ragon-wsl-{arch}.manifest.json").write_text(
        json.dumps(manifest, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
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
    except Refused as e:
        print(f"refused: {e}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
