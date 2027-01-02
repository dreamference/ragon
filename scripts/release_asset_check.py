"""Fail a release that would ship fewer assets than the previous published release.

The release workflow (``.github/workflows/release.yml``) runs this before it publishes: the names
of the files about to be uploaded are compared with the names of the previous release's assets,
the previous version replaced by the new one in each name. A name that is missing stops the run,
unless ``--allow-fewer`` is given (the workflow's ``allow_fewer_assets`` input), in which case the
missing names are printed as a warning and the run goes on.

Usage: release_asset_check.py --version 0.9.3 --previous-version 0.9.2 \\
           --previous-assets previous.txt --files artifacts [--allow-fewer] [--without-windows]

``--without-windows`` is for a release built without the Windows client (the weekly Linux and Mac
pre-release, 0.9.11-beta.N): the previous release's Windows assets are not expected, the rest are,
and a Windows file among the new release's files fails the check.

``--previous-assets`` is a file with one asset name per line; ``--files`` is the directory the
release's files were downloaded to (searched recursively) and ``--extra`` names more files
(SHA256SUMS and its signature). Standard library only.
"""

import argparse
import hashlib
import re
import sys
from pathlib import Path

import promotion_checksums

# The pre-release labels a release version may carry (0.9.9-rc.1, the weekly 0.9.11-beta.1) and
# their PEP 440 spelling.
_PRE_RELEASE = re.compile(r"-(rc|beta)\.(\d+)$")
_PEP440_LABEL = {"rc": "rc", "beta": "b"}

# Windows files: the pc-windows-msvc binaries, the installers, the Windows node engine and the
# PowerShell scripts (install.ps1, fit.ps1).
_WINDOWS_ASSET = re.compile(r"pc-windows-msvc|-windows-|\.exe$|\.msi$|\.ps1$")


def _pep440(version: str) -> str:
    """The version in wheel and sdist names, as setuptools writes it: 0.9.9-rc.1 -> 0.9.9rc1."""
    return _PRE_RELEASE.sub(lambda m: f"{_PEP440_LABEL[m.group(1)]}{m.group(2)}", version)


def _deb(version: str) -> str:
    """The version as the deb maker writes it: 0.9.9-rc.1 -> 0.9.9~rc.1 (a tilde sorts before the release)."""
    return _PRE_RELEASE.sub(r"~\1.\2", version)


def _deb_published(version: str) -> str:
    """The version in a deb's name as the host publishes it: the tilde is rewritten, 0.9.9-rc.1 -> 0.9.9.rc.1."""
    return _PRE_RELEASE.sub(r".\1.\2", version)


def is_windows_asset(name: str) -> bool:
    """Whether only the Windows build makes this asset (``--without-windows`` does not expect it)."""
    return bool(_WINDOWS_ASSET.search(name))


def _is_deb(name: str, arch: str) -> bool:
    """Whether this is the desktop app's .deb of one architecture (``ragon_<version>_<arch>.deb``)."""
    return name.startswith("ragon_") and name.endswith(f"_{arch}.deb")


def _spellings(name: str, previous_version: str, version: str) -> set[str]:
    """The names a new release may carry for one previous asset name, one per spelling of the version.

    A full release has one spelling, so the set is the single name it always was.
    """
    names = {name.replace(previous_version, version)}
    if name.endswith((".whl", ".tar.gz")):
        names.add(name.replace(_pep440(previous_version), _pep440(version)))
    if name.endswith(".deb"):
        names.add(name.replace(_deb(previous_version), _deb(version)))
        # The names of an uploaded release: the host publishes the maker's ~ as a dot.
        names.add(name.replace(_deb_published(previous_version), _deb_published(version)))
        names.add(name.replace(previous_version, _deb_published(version)))
        names.add(name.replace(previous_version, _deb(version)))
    return names


def missing_assets(
    previous_names: list[str], new_names: list[str], previous_version: str, version: str
) -> list[str]:
    """Return the previous release's asset names (version substituted) that the new files lack.

    Args:
        previous_names: asset names of the previous published release.
        new_names: names of the files the new release will carry.
        previous_version: the previous release's version, as it appears in names.
        version: the version being released.

    Returns:
        The expected names that no spelling of the version has in ``new_names``, sorted. A pre-release
        is accepted under its PEP 440 form (``.whl``, ``.tar.gz``) and its deb form (``.deb``).
    """
    have = set(new_names)
    # The signed JetBrains plugin is approved for each release separately, so a release may omit it.
    optional = f"ragon-jetbrains-{previous_version}-signed.zip"
    missing = {
        name.replace(previous_version, version)
        for name in previous_names
        if name and name != optional and not _spellings(name, previous_version, version) & have
    }
    return sorted(missing)


def integrity_problems(files: list[Path], extra: list[Path]) -> list[str]:
    """Problems with the files themselves, not their names.

    Every file of ``--files`` and ``--extra`` must exist and be non-empty. When a ``SHA256SUMS`` is
    among the extras, every file of ``--files`` must be listed in it, or in a target's list that it
    names, under its name with its real SHA-256, and no listed name may lack a file (the sums file is
    read as ``sha256sum`` writes it).
    """
    problems = [f"{p} does not exist" for p in extra if not p.is_file()]
    problems += [
        f"{p.name} is empty" for p in [*files, *extra] if p.is_file() and p.stat().st_size == 0
    ]
    sums_file = next((p for p in extra if p.name == "SHA256SUMS" and p.is_file()), None)
    if sums_file is None:
        return problems
    sums = sums_file.read_text(encoding="utf-8")
    try:
        sums = promotion_checksums.full(files, sums)
    except ValueError as error:
        problems.append(str(error))
    listed: dict[str, set[str]] = {}
    for line in sums.splitlines():
        digest, _, name = line.strip().partition(" ")
        if digest and name:
            listed.setdefault(name.strip().lstrip("*"), set()).add(digest)
    have = {p.name for p in files}
    problems += [
        f"SHA256SUMS lists {n}, which is not among the files" for n in sorted(set(listed) - have)
    ]
    for path in files:
        digest = hashlib.sha256(path.read_bytes()).hexdigest()
        if path.name not in listed:
            problems.append(f"SHA256SUMS does not list {path.name}")
        elif digest not in listed[path.name]:
            problems.append(f"SHA256SUMS has a different digest for {path.name}")
    return problems


def main(argv: list[str] | None = None) -> int:
    """Run the check; exit 1 when assets are missing and fewer are not allowed."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--version", required=True)
    parser.add_argument("--previous-version", required=True)
    parser.add_argument("--previous-assets", required=True, type=Path)
    parser.add_argument("--files", required=True, type=Path)
    parser.add_argument("--extra", nargs="*", default=[])
    parser.add_argument("--allow-fewer", action="store_true")
    # A release built without the Windows client: the previous release's Windows assets are not expected.
    parser.add_argument("--without-windows", action="store_true")
    # A desktop architecture this release builds no .deb for: the previous release's deb of it is not expected.
    parser.add_argument("--without-deb", action="append", default=[], choices=["arm64", "amd64"])
    # Names the release must carry although the previous one did not (a new platform's asset).
    parser.add_argument("--require", action="append", default=[])
    args = parser.parse_args(argv)
    previous = args.previous_assets.read_text(encoding="utf-8").split("\n")
    if args.without_windows:
        skipped = [n.strip() for n in previous if n.strip() and is_windows_asset(n.strip())]
        previous = [n for n in previous if not is_windows_asset(n.strip())]
        sys.stdout.write(
            f"Without Windows: {len(skipped)} Windows assets of the previous release not expected.\n"
        )
    for arch in args.without_deb:
        skipped = [n for n in previous if _is_deb(n.strip(), arch)]
        previous = [n for n in previous if not _is_deb(n.strip(), arch)]
        sys.stdout.write(f"Without a {arch} deb: {len(skipped)} of the previous release not expected.\n")
    found = [p for p in args.files.rglob("*") if p.is_file()]
    names = [p.name for p in found]
    names += [Path(e).name for e in args.extra]
    problems = integrity_problems(found, [Path(e) for e in args.extra])
    if problems:
        for problem in problems:
            print(f"::error::{problem}")
        print(
            "::error::The release files do not match SHA256SUMS or are empty. Nothing was published."
        )
        return 1
    missing = missing_assets(
        [n.strip() for n in previous], names, args.previous_version, args.version
    )
    # A required name may spell the version any way the release does (a pre-release's deb has a dot).
    missing = sorted(
        set(missing)
        | {r for r in args.require if not _spellings(r, args.version, args.version) & set(names)}
    )
    if args.without_windows:
        windows = sorted(n for n in names if is_windows_asset(n))
        if windows:
            sys.stdout.write(
                f"::error::Windows files in a release built without Windows: {', '.join(windows)}. "
                "Nothing was published.\n"
            )
            return 1
    if not missing:
        print(
            f"All {len([n for n in previous if n.strip()])} asset names of the previous release are present."
        )
        return 0
    listing = ", ".join(missing)
    if args.allow_fewer:
        print(
            f"::warning::Publishing with fewer assets than v{args.previous_version} "
            f"(allowed by input): missing {listing}"
        )
        return 0
    print(
        f"::error::Missing against v{args.previous_version}: {listing}. Nothing was published; "
        "dispatch with allow_fewer_assets to release without them."
    )
    return 1


if __name__ == "__main__":
    sys.exit(main())
