#!/usr/bin/env python3
"""The Mac engine tarball staged for a release, and the pin the release checks it against.

A release whose version is the one .github/release-engine-macos.json pins does not build the Mac
engine on a runner: mac-engine.yml skips its build, and the release job takes the tarball staged as
an asset of the draft release the pin names (a draft makes no tag and is not public), refusing it
unless the SHA-256 of the archive and each of its two engine programs matches the pin. It then goes through
the checksum check, the asset check, SHA256SUMS and its signature like any other build's file.
Any other version (a release candidate, a dry run) builds the engine as before.

    mac_engine_stage.py decide --version V [--engine-ref REF] [--submodule SHA]
        prints staged=true or staged=false (for $GITHUB_OUTPUT); fails if the pin's version is V
        but its engine commit is not the one the release builds
    mac_engine_stage.py fetch --version V --repo OWNER/NAME --out DIR
        downloads the staged tarball with `gh api` (GH_TOKEN) into DIR and checks it against the
        pin; a tarball off the pin is removed again
    mac_engine_stage.py check TARBALL
        checks a tarball against the pin

The checks are tested on Linux in tests/test_mac_engine_workflow.py.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import subprocess
import sys
import tarfile
from pathlib import Path
from typing import Final

ROOT = Path(__file__).resolve().parent.parent
PIN = ROOT / ".github" / "release-engine-macos.json"
SERVE = "bin/ragon-serve"
STAGE = "bin/ragon-mac-stage"
HEX64 = re.compile(r"[0-9a-f]{64}")
HEX40 = re.compile(r"[0-9a-f]{40}")
PER_PAGE: Final[int] = 100
ONE: Final[int] = 1
COMMANDS: Final[tuple[str, ...]] = ("decide", "fetch")
KEYS = (
    "version",
    "engine_commit",
    "asset",
    "staged_release",
    "tarball_sha256",
    "ragon_serve_sha256",
    "ragon_mac_stage_sha256",
    "minos",
    "built_on",
)


def load_pin(path: Path = PIN) -> dict:
    """Read the pin and SystemExit when a key is missing or malformed."""
    pin = json.loads(path.read_text())
    missing = [k for k in KEYS if not pin.get(k)]
    if missing:
        raise SystemExit(f"{path.name} lacks {', '.join(missing)}")
    if pin["asset"] != f"ragon-engine-macos-arm64-{pin['version']}.tar.gz":
        raise SystemExit(
            f"{path.name}: the asset {pin['asset']} is not the one of {pin['version']}"
        )
    if not HEX40.fullmatch(pin["engine_commit"]):
        raise SystemExit(f"{path.name}: engine_commit is not a full commit id")
    for key in ("tarball_sha256", "ragon_serve_sha256", "ragon_mac_stage_sha256"):
        if not HEX64.fullmatch(pin[key]):
            raise SystemExit(f"{path.name}: {key} is not a SHA-256")
    return pin


def staged(pin: dict, version: str, engine_ref: str = "", submodule: str = "") -> bool:
    """True when this release takes the staged tarball: its version is exactly the pinned one."""
    if version != pin["version"]:
        return False
    ref = engine_ref or submodule
    if ref and ref != pin["engine_commit"]:
        raise SystemExit(
            f"{version} builds ragon-engine {ref}, but the staged tarball is {pin['engine_commit']}"
        )
    return True


def sha256(data: bytes) -> str:
    """The SHA-256 of data, lowercase hex."""
    return hashlib.sha256(data).hexdigest()


def check(tarball: Path, pin: dict) -> None:
    """Refuses a tarball whose archive or engine program differs from its pin."""
    if tarball.name != pin["asset"]:
        raise SystemExit(f"{tarball.name} is not the pinned asset {pin['asset']}")
    got = sha256(tarball.read_bytes())
    if got != pin["tarball_sha256"]:
        raise SystemExit(f"{tarball.name} is {got}, the pin is {pin['tarball_sha256']}")
    with tarfile.open(tarball) as tar:
        for name, key in (
            (SERVE, "ragon_serve_sha256"),
            (STAGE, "ragon_mac_stage_sha256"),
            ("bin/ragon-admin", None),
        ):
            try:
                entry = tar.getmember(name)
            except KeyError:
                raise SystemExit(f"{tarball.name} has no {name}") from None
            if not entry.isfile() or not entry.mode & 0o111:
                raise SystemExit(f"{name} in {tarball.name} is not an executable file")
            if key:
                member = tar.extractfile(entry)
                assert member is not None  # regular file above
                digest = sha256(member.read())
                if digest != pin[key]:
                    raise SystemExit(f"{name} in {tarball.name} is {digest}, the pin is {pin[key]}")


def gh_api(path: str, *headers: str) -> bytes:
    """The body of a `gh api` GET, with one `-H` header each."""
    cmd = ["gh", "api", path]
    for h in headers:
        cmd += ["-H", h]
    return subprocess.run(cmd, check=True, capture_output=True).stdout


def staged_asset(pin: dict, repo: str) -> bytes:
    """The asset the pin names, from the draft release it names; SystemExit when either is not there."""
    releases = json.loads(gh_api(f"repos/{repo}/releases?per_page={PER_PAGE}"))
    stage = [r for r in releases if r.get("draft") and r.get("name") == pin["staged_release"]]
    if len(stage) != ONE:
        raise SystemExit(f"{len(stage)} draft releases named {pin['staged_release']} in {repo}")
    assets = [a for a in stage[0]["assets"] if a["name"] == pin["asset"]]
    if len(assets) != ONE:
        raise SystemExit(f"{pin['staged_release']} has no asset {pin['asset']}")
    return gh_api(
        f"repos/{repo}/releases/assets/{assets[0]['id']}", "Accept: application/octet-stream"
    )


def fetch(pin: dict, repo: str, out: Path) -> Path:
    """Download the staged tarball the pin names into out and check it against the pin."""
    data = staged_asset(pin, repo)
    out.mkdir(parents=True, exist_ok=True)
    tarball = out / pin["asset"]
    tarball.write_bytes(data)
    try:
        check(tarball, pin)
    except SystemExit:
        tarball.unlink()
        raise
    return tarball


def main(argv: list[str] | None = None) -> int:
    """decide/fetch/check against the pin, for the workflows."""
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--pin", type=Path, default=PIN)
    sub = ap.add_subparsers(dest="cmd", required=True)
    d = sub.add_parser("decide")
    d.add_argument("--version", required=True)
    d.add_argument("--engine-ref", default="")
    d.add_argument("--submodule", default="")
    f = sub.add_parser("fetch")
    f.add_argument("--version", required=True)
    f.add_argument("--repo", required=True)
    f.add_argument("--out", type=Path, required=True)
    c = sub.add_parser("check")
    c.add_argument("tarball", type=Path)
    args = ap.parse_args(argv)
    pin = load_pin(args.pin)
    if args.cmd == COMMANDS[0]:
        sys.stdout.write(
            f"staged={'true' if staged(pin, args.version, args.engine_ref, args.submodule) else 'false'}\n"
        )
    elif args.cmd == COMMANDS[1]:
        if not staged(pin, args.version):
            raise SystemExit(f"{args.pin.name} pins {pin['version']}, not {args.version}")
        tarball = fetch(pin, args.repo, args.out)
        sys.stdout.write(
            f"{tarball.name} sha256 {pin['tarball_sha256']} (ragon-serve "
            f"{pin['ragon_serve_sha256']}): the staged tarball\n"
        )
    else:
        check(args.tarball, pin)
        sys.stdout.write(f"{args.tarball.name}: the pinned tarball\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
