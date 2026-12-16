#!/usr/bin/env python3
"""The Apple-silicon client staged for a release, and the pin the release checks it against.

A release whose version is the one .github/release-clients-macos.json pins does not build the
Apple-silicon client on a runner: build-clients.yml leaves the aarch64-apple-darwin row out of its
matrix, and the release job takes the client files staged as assets of the draft release the pin
names (a draft makes no tag and is not public), refusing any file whose SHA-256 is not the pinned
one. They then go through the checksum check, the asset check, SHA256SUMS and its signature like
any other build's files. Any other version (a release candidate, a dry run, a push to clients/**)
builds all three clients as before.

The files are built on our own Mac with build-clients.yml's own steps, then checked there with
`verify --start` (the pinned checksums, and each binary started) before they are uploaded to the
stage draft.

    mac_clients_stage.py decide --version V [--mac-runner JSON] [--check-trees DIR]
        prints staged=true|false and the build matrix (matrix={"include": [...]}) for
        $GITHUB_OUTPUT; with --check-trees, fails if the pin's version is V but a client source
        path in DIR's HEAD differs from the commit the staged client was built from
    mac_clients_stage.py fetch --version V --repo OWNER/NAME --out DIR
        downloads the staged files with `gh api` (GH_TOKEN) into DIR and checks them against the
        pin; files off the pin are removed again
    mac_clients_stage.py verify DIR [--start]
        checks the files in DIR against the pin; --start (on an Apple-silicon Mac) also starts
        each binary: `ragon --version` must answer with the pinned version

The checks are tested on Linux in tests/test_mac_clients_stage.py.
"""

from __future__ import annotations

import argparse
import gzip
import hashlib
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PIN = ROOT / ".github" / "release-clients-macos.json"
TARGET = "aarch64-apple-darwin"
HEX64 = re.compile(r"[0-9a-f]{64}")
HEX40 = re.compile(r"[0-9a-f]{40}")
KEYS = (
    "version",
    "target",
    "source_commit",
    "source_trees",
    "staged_release",
    "files",
    "minos",
    "built_on",
)
# The binaries scripts/package_ragon.sh always packages, and the sums file it writes.
BINARIES = ("ragon", "codex-code-mode-host", "ragon-search", "ragon-fetch", "ragon-code")
SUMS = f"ragon-{TARGET}.sha256sums"
# What the client is built from (build-clients.yml): the Codex submodule and its patches, the
# launcher and the web, code and docs crates, the contracts they compile in, the UI `ragon web`
# embeds, the builder and the packaging script.
SOURCE_PATHS = (
    ".gitmodules",
    "codex",
    "codex-patches",
    "ragon-rs",
    "ragon-web-rs",
    "ragon-code-rs",
    "ragon-docs-rs",
    "contracts",
    "desktop/ui",
    "dreamference/runner",
    "scripts/package_ragon.sh",
)
# build-clients.yml's rows; the Apple-silicon runner is the caller's (MACOS_RUNNER or macos-15).
LINUX_ROW = {"target": "x86_64-unknown-linux-gnu", "runner": '"ubuntu-24.04"'}
INTEL_ROW = {"target": "x86_64-apple-darwin", "runner": '"macos-15-intel"'}
DEFAULT_MAC_RUNNER = '"macos-15"'


def load_pin(path: Path = PIN) -> dict:
    pin = json.loads(path.read_text())
    missing = [k for k in KEYS if not pin.get(k)]
    if missing:
        raise SystemExit(f"{path.name} lacks {', '.join(missing)}")
    if pin["target"] != TARGET:
        raise SystemExit(f"{path.name}: the target is {pin['target']}, not {TARGET}")
    if pin["staged_release"] != f"clients-stage-macos-{pin['version']}":
        raise SystemExit(
            f"{path.name}: the staged release {pin['staged_release']} is not the one of {pin['version']}"
        )
    if not HEX40.fullmatch(pin["source_commit"]):
        raise SystemExit(f"{path.name}: source_commit is not a full commit id")
    if sorted(pin["source_trees"]) != sorted(SOURCE_PATHS):
        raise SystemExit(f"{path.name}: source_trees must name exactly {', '.join(SOURCE_PATHS)}")
    for name, tree in pin["source_trees"].items():
        if not HEX40.fullmatch(tree):
            raise SystemExit(f"{path.name}: the tree of {name} is not a full object id")
    expected = {f"{b}-{TARGET}.gz" for b in BINARIES} | {SUMS}
    if not expected <= set(pin["files"]):
        raise SystemExit(
            f"{path.name}: files lack {', '.join(sorted(expected - set(pin['files'])))}"
        )
    for name, digest in pin["files"].items():
        if TARGET not in name or "/" in name:
            raise SystemExit(f"{path.name}: {name} is not a {TARGET} client file")
        if not HEX64.fullmatch(digest):
            raise SystemExit(f"{path.name}: the SHA-256 of {name} is not a SHA-256")
    return pin


def head_trees(repo: Path) -> dict:
    """The object id of every client source path at `repo`'s HEAD (a submodule: its commit)."""
    trees = {}
    for path in SOURCE_PATHS:
        out = subprocess.run(
            ["git", "-C", str(repo), "rev-parse", f"HEAD:{path}"],
            capture_output=True,
            text=True,
            check=False,
        )
        trees[path] = out.stdout.strip() if out.returncode == 0 else ""
    return trees


def staged(pin: dict, version: str, trees: dict | None = None) -> bool:
    """True when this release takes the staged client: its version is exactly the pinned one."""
    if version != pin["version"]:
        return False
    if trees is not None:
        changed = [p for p in SOURCE_PATHS if trees.get(p) != pin["source_trees"][p]]
        if changed:
            raise SystemExit(
                f"{version} builds a client from other sources than the staged one "
                f"({pin['source_commit'][:12]}): {', '.join(changed)} changed"
            )
    return True


def matrix(is_staged: bool, mac_runner: str = DEFAULT_MAC_RUNNER) -> dict:
    """build-clients.yml's matrix: without the Apple-silicon row when the client is staged."""
    rows = [dict(LINUX_ROW)]
    if not is_staged:
        rows.append({"target": TARGET, "runner": mac_runner or DEFAULT_MAC_RUNNER})
    rows.append(dict(INTEL_ROW))
    return {"include": rows}


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def check_dir(directory: Path, pin: dict) -> None:
    """Refuses unless every pinned file is in `directory` with its pinned SHA-256, and the
    sums file lists each packaged file with that same SHA-256.
    """
    for name, want in sorted(pin["files"].items()):
        path = directory / name
        if not path.is_file():
            raise SystemExit(f"{name} is missing from {directory}")
        got = sha256(path)
        if got != want:
            raise SystemExit(f"{name} is {got}, the pin is {want}")
    listed = {}
    for line in (directory / SUMS).read_text().splitlines():
        if line.strip():
            digest, name = line.split(None, 1)
            listed[name.lstrip("*")] = digest
    packaged = {n: d for n, d in pin["files"].items() if n != SUMS}
    if listed != packaged:
        raise SystemExit(f"{SUMS} does not list the pinned files with the pinned SHA-256s")


def start(directory: Path, pin: dict) -> None:
    """Starts each binary: `ragon --version` must say the pinned version, the rest `--help`."""
    with tempfile.TemporaryDirectory() as scratch:
        for binary in BINARIES:
            exe = Path(scratch) / binary
            with gzip.open(directory / f"{binary}-{TARGET}.gz") as src, exe.open("wb") as dst:
                shutil.copyfileobj(src, dst)
            exe.chmod(0o755)
            args = ["--version"] if binary == "ragon" else ["--help"]
            env = dict(os.environ, HOME=scratch)
            out = subprocess.run(
                [str(exe), *args], capture_output=True, text=True, timeout=60, env=env, check=False
            )
            if out.returncode != 0:
                raise SystemExit(f"{binary} {args[0]} exited {out.returncode}: {out.stderr[-300:]}")
            if binary == "ragon":
                lines = [l for l in out.stdout.splitlines() if l.strip()]
                if not lines or lines[-1].strip() != f"ragon {pin['version']}":
                    raise SystemExit(
                        f"ragon --version says {out.stdout.strip()!r}, not ragon {pin['version']}"
                    )
            print(f"{binary} {args[0]}: ok")


def gh_api(path: str, *headers: str) -> bytes:
    cmd = ["gh", "api", path]
    for h in headers:
        cmd += ["-H", h]
    return subprocess.run(cmd, check=True, capture_output=True).stdout


def fetch(pin: dict, repo: str, out: Path) -> list:
    releases = json.loads(gh_api(f"repos/{repo}/releases?per_page=100"))
    stage = [r for r in releases if r.get("draft") and r.get("name") == pin["staged_release"]]
    if len(stage) != 1:
        raise SystemExit(f"{len(stage)} draft releases named {pin['staged_release']} in {repo}")
    assets = {a["name"]: a["id"] for a in stage[0]["assets"]}
    missing = sorted(set(pin["files"]) - set(assets))
    if missing:
        raise SystemExit(f"{pin['staged_release']} lacks {', '.join(missing)}")
    out.mkdir(parents=True, exist_ok=True)
    written = []
    for name in sorted(pin["files"]):
        path = out / name
        if path.exists():
            raise SystemExit(f"{path} exists already: the Apple-silicon client was built as well")
        path.write_bytes(
            gh_api(
                f"repos/{repo}/releases/assets/{assets[name]}", "Accept: application/octet-stream"
            )
        )
        written.append(path)
    try:
        check_dir(out, pin)
    except SystemExit:
        for path in written:
            path.unlink()
        raise
    return written


def main(argv: list | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--pin", type=Path, default=PIN)
    sub = ap.add_subparsers(dest="cmd", required=True)
    d = sub.add_parser("decide")
    d.add_argument("--version", required=True)
    d.add_argument("--mac-runner", default=DEFAULT_MAC_RUNNER)
    d.add_argument("--check-trees", type=Path)
    f = sub.add_parser("fetch")
    f.add_argument("--version", required=True)
    f.add_argument("--repo", required=True)
    f.add_argument("--out", type=Path, required=True)
    v = sub.add_parser("verify")
    v.add_argument("directory", type=Path)
    v.add_argument("--start", action="store_true")
    args = ap.parse_args(argv)
    pin = load_pin(args.pin)
    if args.cmd == "decide":
        trees = head_trees(args.check_trees) if args.check_trees else None
        is_staged = staged(pin, args.version, trees)
        print(f"staged={'true' if is_staged else 'false'}")
        print(f"matrix={json.dumps(matrix(is_staged, args.mac_runner), separators=(',', ':'))}")
    elif args.cmd == "fetch":
        if not staged(pin, args.version):
            raise SystemExit(f"{args.pin.name} pins {pin['version']}, not {args.version}")
        for path in fetch(pin, args.repo, args.out):
            print(f"{path.name} sha256 {pin['files'][path.name]}: staged")
    else:
        check_dir(args.directory, pin)
        print(f"{len(pin['files'])} files: the pinned ones")
        if args.start:
            if platform.system() != "Darwin" or platform.machine() != "arm64":
                raise SystemExit("--start needs an Apple-silicon Mac")
            start(args.directory, pin)
    return 0


if __name__ == "__main__":
    sys.exit(main())
