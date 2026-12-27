#!/usr/bin/env python3
"""The DGX Spark advisor's program staged for a release, and the pin the release checks it against.

GitHub's runners have no CUDA toolkit, so ragon-glm53-pair is built on our own DGX Spark
(scripts/build_ragon_serve_image.sh --advisor-program) and staged as an asset of the draft release
that .github/release-advisor-spark.json names (a draft makes no tag and is not public). release.yml's
advisor-program job fetches it before any build starts and refuses it unless its SHA-256 and that of the
program in it are the pinned ones.

The pin is tied to the engine commit and not to a version: both halves of an advisor and the engine's
other programs come from one commit. A full release whose ragon-engine is another commit stops. A
pre-release goes out without the program, because the weekly one follows every engine change.

    advisor_spark_stage.py decide --engine SHA [--prerelease]
        prints staged=true or staged=false (for $GITHUB_OUTPUT)
    advisor_spark_stage.py fetch --repo OWNER/NAME --out DIR
        downloads the staged file with `gh api` (GH_TOKEN) into DIR and checks it against the pin
    advisor_spark_stage.py check FILE
        checks a file against the pin
"""

from __future__ import annotations

import argparse
import gzip
import json
import sys
from pathlib import Path
from typing import Final

import mac_engine_stage

ROOT: Final[Path] = Path(__file__).resolve().parent.parent
PIN: Final[Path] = ROOT / ".github" / "release-advisor-spark.json"
ASSET: Final[str] = "ragon-glm53-pair-aarch64-unknown-linux-gnu.gz"
KEYS: Final[tuple[str, ...]] = (
    "engine_commit",
    "asset",
    "staged_release",
    "file_sha256",
    "program_sha256",
    "built_on",
)


def load_pin(path: Path = PIN) -> dict:
    """Read the pin and SystemExit when a key is missing or malformed."""
    pin = json.loads(path.read_text(encoding="utf-8"))
    missing = [key for key in KEYS if not pin.get(key)]
    if missing:
        raise SystemExit(f"{path.name} lacks {', '.join(missing)}")
    if pin["asset"] != ASSET:
        raise SystemExit(f"{path.name}: the asset is {pin['asset']}, not {ASSET}")
    if not mac_engine_stage.HEX40.fullmatch(pin["engine_commit"]):
        raise SystemExit(f"{path.name}: engine_commit is not a full commit id")
    for key in ("file_sha256", "program_sha256"):
        if not mac_engine_stage.HEX64.fullmatch(pin[key]):
            raise SystemExit(f"{path.name}: {key} is not a SHA-256")
    return pin


def staged(pin: dict, engine: str, prerelease: bool) -> bool:
    """Whether a release of the ragon-engine commit `engine` takes the staged program."""
    if engine == pin["engine_commit"]:
        return True
    if prerelease:
        return False
    raise SystemExit(
        f"this release's ragon-engine is {engine or 'unknown'}, but the staged DGX Spark advisor "
        f"program is of {pin['engine_commit']}: build and stage it for this commit"
    )


def check(file: Path, pin: dict) -> None:
    """Refuse a file whose SHA-256, or whose program's, is not the pinned one."""
    if file.name != pin["asset"]:
        raise SystemExit(f"{file.name} is not the pinned asset {pin['asset']}")
    data = file.read_bytes()
    got = mac_engine_stage.sha256(data)
    if got != pin["file_sha256"]:
        raise SystemExit(f"{file.name} is {got}, the pin is {pin['file_sha256']}")
    program = mac_engine_stage.sha256(gzip.decompress(data))
    if program != pin["program_sha256"]:
        raise SystemExit(
            f"the program in {file.name} is {program}, the pin is {pin['program_sha256']}"
        )


def fetch(pin: dict, repo: str, out: Path) -> Path:
    """Download the staged file the pin names into out and check it; one off the pin is removed."""
    data = mac_engine_stage.staged_asset(pin, repo)
    out.mkdir(parents=True, exist_ok=True)
    file = out / pin["asset"]
    file.write_bytes(data)
    try:
        check(file, pin)
    except SystemExit:
        file.unlink()
        raise
    return file


def main(argv: list[str] | None = None) -> int:
    """decide/fetch/check against the pin, for release.yml."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--pin", type=Path, default=PIN)
    commands = parser.add_subparsers(dest="command", required=True)
    decide = commands.add_parser("decide")
    decide.add_argument("--engine", required=True)
    decide.add_argument("--prerelease", action="store_true")
    get = commands.add_parser("fetch")
    get.add_argument("--repo", required=True)
    get.add_argument("--out", type=Path, required=True)
    commands.add_parser("check").add_argument("file", type=Path)
    args = parser.parse_args(argv)
    pin = load_pin(args.pin)
    if args.command == "decide":
        taken = staged(pin, args.engine, args.prerelease)
        sys.stdout.write(f"staged={'true' if taken else 'false'}\n")
        return 0
    if args.command == "fetch":
        file = fetch(pin, args.repo, args.out)
    else:
        file = args.file
        check(file, pin)
    sys.stdout.write(f"{file.name} sha256 {pin['file_sha256']}: the pinned advisor program\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
