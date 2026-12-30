#!/usr/bin/env python3
"""The Mac clients and Mac dmgs staged for a release, and the pin the release checks them against.

Like the Mac engine (scripts/mac_engine_stage.py): a release whose version is the one
.github/release-clients-macos.json pins does not build on a GitHub macOS runner what the pin
stages. Built on our own Mac and uploaded as assets of the draft release the pin names (a draft
makes no tag and is not public), the files are fetched by release.yml's mac-clients job (only a
token that can write sees a draft), refused on any SHA-256 mismatch, and uploaded as the run's
ragon-client-<target> and desktop-mac-<arch> artifacts, the names and layout the hosted jobs
upload: a hosted dmg bundles a staged client like a built one, and the checksum check, SHA256SUMS
and its signature, the asset check and the upload take them like any build's files.

The pin stages any subset of the two clients (ragon-client-<target>: the <name>-<target>.gz files
and ragon-<target>.sha256sums of scripts/package_ragon.sh) and the two dmgs
(Ragon-<version>-<arch>-preview.dmg); what it does not stage builds on the hosted runners as before.
Any other version, or `--mode build` (the hosted cross-check), builds everything as before.

    mac_clients_stage.py decide --version V [--mode staged|build]
        prints staged=, targets= (the client targets to build) and arches= (the dmgs to build)
        for $GITHUB_OUTPUT; no pin file: staged=false
    mac_clients_stage.py fetch --version V --repo OWNER/NAME --out DIR
        downloads the staged files with `gh api` (GH_TOKEN) into DIR/ragon-client-<target>/ and
        DIR/desktop-mac-<arch>/, and checks them against the pin; files off the pin are removed
    mac_clients_stage.py check DIR
        checks the staged files under DIR (any layout) against the pin
    mac_clients_stage.py pin --version V --dir DIR --staged-release NAME --minos TARGET=VER ...
        writes the pin from the staged files in DIR (the Mac that built them runs this)

The checks are tested on Linux in tests/test_mac_clients_stage.py.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PIN = ROOT / ".github" / "release-clients-macos.json"
LINUX = "x86_64-unknown-linux-gnu"
# The Mac client targets and the dmg architecture that bundles each (mac-preview.yml).
ARCH = {"aarch64-apple-darwin": "arm64", "x86_64-apple-darwin": "x64"}
TARGETS = (LINUX, *ARCH)
# The binaries scripts/package_ragon.sh packs on every target (the Linux-only ones never on a Mac).
BINARIES = ("ragon", "codex-code-mode-host", "ragon-search", "ragon-fetch", "ragon-code")
# The program of the update rollback, the runner of scheduled automations and the telemetry
# exporter are in the clients from this version on.
SINCE_0912 = ("ragon-rescue", "ragon-automation-run-one", "ragon-telemetry-export")
SINCE = (0, 9, 12)
HEX64 = re.compile(r"[0-9a-f]{64}")
KEYS = ("version", "staged_release", "files", "minos", "built_on")
BUILT_ON = "our own Mac (Apple M5), not a GitHub runner"


def dmg(version: str, arch: str) -> str:
    return f"Ragon-{version}-{arch}-preview.dmg"


def sums(target: str) -> str:
    return f"ragon-{target}.sha256sums"


def binaries(version: str) -> tuple[str, ...]:
    """The commands of a Mac client of `version`."""
    number = tuple(int(part) for part in re.findall(r"\d+", version)[:3])
    return (
        BINARIES
        + (SINCE_0912 if number >= SINCE else ())
        + (("ragon-profile",) if number >= (0, 9, 13) else ())
    )


def owner(name: str, version: str) -> str:
    """The artifact a staged file belongs to: ragon-client-<target> or desktop-mac-<arch>."""
    for target, arch in ARCH.items():
        if name == dmg(version, arch):
            return f"desktop-mac-{arch}"
        if name == sums(target) or name.endswith(f"-{target}.gz"):
            return f"ragon-client-{target}"
    raise SystemExit(f"{name} is not a Mac client or dmg file of {version}")


def load_pin(path: Path = PIN) -> dict:
    pin = json.loads(path.read_text())
    missing = [k for k in KEYS if not pin.get(k)]
    if missing:
        raise SystemExit(f"{path.name} lacks {', '.join(missing)}")
    version, files = pin["version"], pin["files"]
    for name, digest in files.items():
        owner(name, version)
        if not HEX64.fullmatch(digest):
            raise SystemExit(f"{path.name}: {name} is not pinned to a SHA-256")
    for target in staged_targets(pin):
        lacking = [b for b in binaries(version) if f"{b}-{target}.gz" not in files]
        if lacking:
            raise SystemExit(f"{path.name} stages {target} without {', '.join(lacking)}")
        if not pin["minos"].get(target):
            raise SystemExit(f"{path.name} gives no minos for {target}")
    for target in ARCH:
        stray = [n for n in files if n.endswith(f"-{target}.gz")]
        if stray and target not in staged_targets(pin):
            raise SystemExit(f"{path.name} pins {stray[0]} but not {sums(target)}")
    return pin


def staged_targets(pin: dict) -> list[str]:
    return [t for t in ARCH if sums(t) in pin["files"]]


def staged_arches(pin: dict) -> list[str]:
    return [a for a in ARCH.values() if dmg(pin["version"], a) in pin["files"]]


def decide(pin: dict | None, version: str, mode: str = "staged") -> dict:
    """What this release builds on the hosted runners, and whether it takes staged files."""
    if mode not in ("staged", "build"):
        raise SystemExit(f"mode {mode!r} is neither staged nor build")
    if pin is None or mode == "build" or version != pin["version"]:
        return {"staged": False, "targets": list(TARGETS), "arches": list(ARCH.values())}
    clients, dmgs = staged_targets(pin), staged_arches(pin)
    return {
        "staged": True,
        "targets": [t for t in TARGETS if t not in clients],
        # A hosted dmg bundles its client from this run's artifacts, staged or built.
        "arches": [a for a in ARCH.values() if a not in dmgs],
    }


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def check(root: Path, pin: dict) -> None:
    """Refuses the staged files unless each is present once with its pinned SHA-256, and each
    client's sums file lists exactly its pinned .gz files with the same SHA-256.
    """
    found: dict[str, Path] = {}
    for path in sorted(p for p in root.rglob("*") if p.is_file()):
        if path.name in pin["files"]:
            if path.name in found:
                raise SystemExit(f"{path.name} is there twice: {found[path.name]} and {path}")
            found[path.name] = path
    missing = sorted(set(pin["files"]) - set(found))
    if missing:
        raise SystemExit(f"staged files missing: {', '.join(missing)}")
    for name, path in found.items():
        got = sha256(path)
        if got != pin["files"][name]:
            raise SystemExit(f"{name} is {got}, the pin is {pin['files'][name]}")
    for target in staged_targets(pin):
        listed = {}
        for line in found[sums(target)].read_text().splitlines():
            if line.strip():
                digest, name = line.split(maxsplit=1)
                listed[name.lstrip("*")] = digest
        pinned = {n: d for n, d in pin["files"].items() if n.endswith(f"-{target}.gz")}
        if listed != pinned:
            raise SystemExit(f"{sums(target)} does not list the pinned {target} files")


def gh_api(path: str, *headers: str) -> bytes:
    cmd = ["gh", "api", path]
    for h in headers:
        cmd += ["-H", h]
    return subprocess.run(cmd, check=True, capture_output=True).stdout


def fetch(pin: dict, repo: str, out: Path) -> list[Path]:
    releases = json.loads(gh_api(f"repos/{repo}/releases?per_page=100"))
    stage = [r for r in releases if r.get("draft") and r.get("name") == pin["staged_release"]]
    if len(stage) != 1:
        raise SystemExit(f"{len(stage)} draft releases named {pin['staged_release']} in {repo}")
    assets = {a["name"]: a["id"] for a in stage[0]["assets"]}
    missing = sorted(set(pin["files"]) - set(assets))
    if missing:
        raise SystemExit(f"{pin['staged_release']} lacks {', '.join(missing)}")
    got: list[Path] = []
    try:
        for name in sorted(pin["files"]):
            path = out / owner(name, pin["version"]) / name
            path.parent.mkdir(parents=True, exist_ok=True)
            got.append(path)
            path.write_bytes(
                gh_api(
                    f"repos/{repo}/releases/assets/{assets[name]}",
                    "Accept: application/octet-stream",
                )
            )
        check(out, pin)
    except BaseException:
        for path in got:
            path.unlink(missing_ok=True)
        raise
    return got


def write_pin(version: str, root: Path, staged_release: str, minos: dict, built_on: str) -> dict:
    files = {}
    for path in sorted(p for p in root.rglob("*") if p.is_file()):
        try:
            owner(path.name, version)
        except SystemExit:
            continue
        files[path.name] = sha256(path)
    return {
        "version": version,
        "staged_release": staged_release,
        "files": files,
        "minos": minos,
        "built_on": built_on,
    }


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--pin", type=Path, default=PIN)
    sub = ap.add_subparsers(dest="cmd", required=True)
    d = sub.add_parser("decide")
    d.add_argument("--version", required=True)
    d.add_argument("--mode", default="staged", help="staged (when pinned) or build (hosted)")
    f = sub.add_parser("fetch")
    f.add_argument("--version", required=True)
    f.add_argument("--repo", required=True)
    f.add_argument("--out", type=Path, required=True)
    c = sub.add_parser("check")
    c.add_argument("dir", type=Path)
    p = sub.add_parser("pin")
    p.add_argument("--version", required=True)
    p.add_argument("--dir", type=Path, required=True)
    p.add_argument("--staged-release", required=True)
    p.add_argument("--minos", action="append", default=[], metavar="TARGET=VERSION")
    p.add_argument("--built-on", default=BUILT_ON)
    args = ap.parse_args(argv)
    if args.cmd == "pin":
        minos = dict(item.split("=", 1) for item in args.minos)
        pin = write_pin(args.version, args.dir, args.staged_release, minos, args.built_on)
        args.pin.write_text(json.dumps(pin, indent=2) + "\n")
        load_pin(args.pin)
        check(args.dir, pin)
        print(f"{args.pin}: {len(pin['files'])} files of {args.version}")
        return 0
    if args.cmd == "decide":
        pin = load_pin(args.pin) if args.pin.exists() else None
        result = decide(pin, args.version, args.mode)
        print(f"staged={'true' if result['staged'] else 'false'}")
        print(f"targets={json.dumps(result['targets'], separators=(',', ':'))}")
        print(f"arches={json.dumps(result['arches'], separators=(',', ':'))}")
        return 0
    pin = load_pin(args.pin)
    if args.cmd == "fetch":
        if not decide(pin, args.version)["staged"]:
            raise SystemExit(f"{args.pin.name} pins {pin['version']}, not {args.version}")
        for path in fetch(pin, args.repo, args.out):
            print(f"{path.relative_to(args.out)} sha256 {pin['files'][path.name]}: staged")
    else:
        check(args.dir, pin)
        print(f"{args.dir}: the {len(pin['files'])} pinned files")
    return 0


if __name__ == "__main__":
    sys.exit(main())
