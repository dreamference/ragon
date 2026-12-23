#!/usr/bin/env python3
"""The weekly public pre-release of the next branch: Linux and Mac, marked pre-release.

Owner ruling 2026-12-15: each Friday when the full suite and a short quality check are green.

The coordinator's Friday timer runs this. It never tags, signs or publishes itself: it dispatches
``release.yml``, which does, exactly as a release is cut, with ``prerelease`` on.

1. The candidate is ``--quality-sha`` (all 40 hex digits): the commit the Thursday night slice
   was built from (the head of ``--branch``, ``next/0.9.11``, at that night). What landed on the
   branch after that night waits for next week. The commit must be on the branch.
2. The check must have passed on that very commit: ``--quality`` is the JSON of
   ``scripts/swe_bench_verdict.py --json --candidate-commit <commit>`` (``"passed": true``), which
   records the commit the candidate run was built from. A verdict that records no commit, or
   another one, is refused before anything is written to GitHub.
3. The version is ``<base>-beta.N`` (``0.9.11-beta.1``, ``-beta.2``, ...): N is one more than any
   ``v<base>-beta.*`` tag or ``release/<base>-beta.*`` branch. ``beta`` rather than ``pre``: PEP 440
   reads ``-pre.1`` as ``rc1``, the wheel version a later ``-rc.1`` carries. It sorts after every
   0.9.10.x and before every ``<base>-rc.M`` and ``<base>`` (semver, PEP 440 and deb alike).
4. A commit that an earlier beta already carries is not released again (exit 0, nothing done).
5. With ``--go``: the branch ``release/<version>`` is created at the commit (the ``release``
   environment, which holds the signing key, admits only ``main`` and ``release/*``; a new branch
   each week, so nothing is ever moved or forced), then ``release.yml`` is dispatched on it with
   ``prerelease`` (never Latest, never offered by ``ragon update``), GitHub's generated notes, and
   the Linux and Mac builds only. The full Python suite is that run's own ``test`` job
   (``release-build.yml``, ``run_tests``) on the same commit: nothing is published unless it passes.
6. ``--verify VERSION`` after the run: the release exists, is a pre-release and no draft, carries no
   Windows asset, and ``/releases/latest`` still names a full release.

Without ``--go`` (and without ``--verify``) it prints the plan and the exact commands, and changes
nothing. Exit codes: 0 done or nothing to do, 1 a gate failed, 2 bad input or a GitHub error.

Usage::

    python3 scripts/weekly_prerelease.py --quality verdict.json --quality-sha <sha> [--go]
    python3 scripts/weekly_prerelease.py --verify 0.9.11-beta.1
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
from collections.abc import Callable, Sequence
from pathlib import Path
from typing import Final

REPO: Final = "dreamference/ragon"
BRANCH: Final = "next/0.9.11"
BASE_VERSION: Final = "0.9.11"
WORKFLOW: Final = "release.yml"
LABEL: Final = "beta"
# A pre-release version carries a suffix after this; a full one never does.
SUFFIX: Final = "-"
# The candidate is named by its full commit id, never a prefix.
FULL_SHA: Final = re.compile(r"^[0-9a-f]{40}$")
# GitHub's compare status when the candidate is the branch head or one of its ancestors.
ON_BRANCH: Final = frozenset({"identical", "behind"})

# release.yml's inputs for the weekly pre-release: Linux (arm64 node binaries, .deb, the x86-64
# client) and Mac (clients, dmgs, engine); no Windows; the suite gates the builds.
DISPATCH_INPUTS: Final[dict[str, str]] = {
    "prerelease": "true",
    "draft": "false",
    "generated_notes": "true",
    "allow_fewer_assets": "false",
    "run_tests": "true",
    "build_desktop": "true",
    "build_ragon": "true",
    "build_windows": "false",
    "build_clients": "true",
    "build_mac_preview": "true",
}

# Mirrors scripts/release_asset_check.py's Windows names: none may be in a Linux and Mac pre-release.
WINDOWS_ASSET: Final = re.compile(r"pc-windows-msvc|-windows-|^ragon-wsl-|\.exe$|\.msi$|\.ps1$")
# What a Linux and Mac pre-release must carry besides SHA256SUMS: the installer and the ragon
# binaries for the arm64 Linux node and the Apple silicon Mac.
REQUIRED_ASSETS: Final = (
    "SHA256SUMS",
    "SHA256SUMS.sig",
    "install.sh",
    "ragon-aarch64-unknown-linux-gnu.gz",
    "ragon-aarch64-apple-darwin.gz",
)

Runner = Callable[[Sequence[str]], str]


def run(args: Sequence[str]) -> str:
    """Run a command and return its standard output; raise on a non-zero exit."""
    return subprocess.run(list(args), check=True, capture_output=True, text=True).stdout


def remote_refs(repo: str, patterns: Sequence[str], runner: Runner = run) -> dict[str, str]:
    """Return ``{ref: sha}`` for the refs of ``repo`` on GitHub matching ``patterns``.

    An annotated tag maps to the commit it points at (its peeled ``^{}`` line).
    """
    out = runner(["git", "ls-remote", f"https://github.com/{repo}.git", *patterns])
    refs: dict[str, str] = {}
    for line in out.splitlines():
        sha, _, ref = line.partition("\t")
        if ref.endswith("^{}"):
            refs[ref[:-3]] = sha
        else:
            refs.setdefault(ref, sha)
    return refs


def next_number(refs: Sequence[str], base: str, label: str = LABEL) -> int:
    """One more than the highest N of any ``v<base>-<label>.N`` tag or ``release/<base>-<label>.N`` branch."""
    pattern = re.compile(
        rf"^refs/(?:tags/v|heads/release/){re.escape(base)}-{re.escape(label)}\.(\d+)$"
    )
    numbers = [int(m.group(1)) for ref in refs if (m := pattern.match(ref))]
    return max(numbers, default=0) + 1


def already_released(
    refs: dict[str, str], commit: str, base: str, label: str = LABEL
) -> str | None:
    """The tag of an earlier pre-release built from ``commit``, if one was."""
    prefix = f"refs/tags/v{base}-{label}."
    for ref, sha in sorted(refs.items()):
        if ref.startswith(prefix) and sha == commit:
            return ref.removeprefix("refs/tags/")
    return None


def quality_problem(verdict: dict[str, object], candidate: str) -> str | None:
    """Why the quality check does not clear ``candidate``, or None when it does.

    The verdict must record the commit its candidate run was built from (``candidate_commit``,
    written by ``swe_bench_verdict.py --candidate-commit``), and that commit must be ``candidate``.
    """
    if not FULL_SHA.match(candidate):
        return f"the candidate {candidate!r} is not a full commit id"
    tested = verdict.get("candidate_commit")
    if not isinstance(tested, str) or not FULL_SHA.match(tested):
        return "the quality verdict records no full candidate_commit (swe_bench_verdict --candidate-commit)"
    if tested != candidate:
        return f"the quality verdict is for {tested}, not for the candidate {candidate}"
    if verdict.get("passed") is not True:
        return "the quality check did not pass (swe_bench_verdict: passed is not true)"
    return None


def on_branch(repo: str, candidate: str, branch: str, runner: Runner = run) -> bool:
    """Whether ``candidate`` is the head of ``branch`` on GitHub or one of its ancestors."""
    status = runner(
        ["gh", "api", f"repos/{repo}/compare/{branch}...{candidate}", "--jq", ".status"]
    ).strip()
    return status in ON_BRANCH


def dispatch_commands(repo: str, version: str, commit: str) -> list[list[str]]:
    """The two GitHub calls of ``--go``: the release branch at ``commit``, then release.yml on it."""
    branch = f"release/{version}"
    create = [
        "gh", "api", "--method", "POST", f"repos/{repo}/git/refs",
        "-f", f"ref=refs/heads/{branch}", "-f", f"sha={commit}",
    ]  # fmt: skip
    dispatch = ["gh", "workflow", "run", WORKFLOW, "--repo", repo, "--ref", branch]
    dispatch += ["-f", f"version={version}"]
    for name, value in DISPATCH_INPUTS.items():
        dispatch += ["-f", f"{name}={value}"]
    return [create, dispatch]


def verify_problems(release: dict[str, object], latest_tag: str, version: str) -> list[str]:
    """What is wrong with the published pre-release ``version``; empty when nothing is."""
    problems = []
    tag = f"v{version}"
    if release.get("tagName") != tag:
        problems.append(f"no release {tag}")
    if release.get("isPrerelease") is not True:
        problems.append(f"{tag} is not marked pre-release")
    if release.get("isDraft") is not False:
        problems.append(f"{tag} is a draft")
    if latest_tag == tag or SUFFIX in latest_tag:
        problems.append(f"/releases/latest names {latest_tag}, not a full release")
    assets = release.get("assets")
    names = [str(a.get("name", "")) for a in assets] if isinstance(assets, list) else []
    windows = sorted(n for n in names if WINDOWS_ASSET.search(n))
    if windows:
        problems.append(f"Windows assets in a Linux and Mac pre-release: {', '.join(windows)}")
    for needed in REQUIRED_ASSETS:
        if needed not in names:
            problems.append(f"{tag} lacks {needed}")
    return problems


def verify(repo: str, version: str, runner: Runner = run) -> int:
    """Check the published pre-release; print every problem; 0 when there is none."""
    release = json.loads(
        runner(
            ["gh", "release", "view", f"v{version}", "--repo", repo,
             "--json", "tagName,isPrerelease,isDraft,assets"]
        )
    )  # fmt: skip
    latest = runner(["gh", "api", f"repos/{repo}/releases/latest", "--jq", ".tag_name"]).strip()
    problems = verify_problems(release, latest, version)
    for problem in problems:
        say(f"FAIL {problem}")
    if not problems:
        say(f"OK v{version} is a signed pre-release (Linux and Mac); Latest is still {latest}")
    return 1 if problems else 0


def say(line: str) -> None:
    """Print one line of the plan or the outcome (the coordinator's timer keeps it in its log)."""
    sys.stdout.write(line + "\n")


def release_head(args: argparse.Namespace, runner: Runner) -> int:
    """Gate the commit the quality check ran on and plan, or with --go dispatch, its pre-release."""
    base = args.base_version
    candidate = args.quality_sha.strip().lower()
    verdict = json.loads(args.quality.read_text(encoding="utf-8"))
    if not isinstance(verdict, dict):
        raise ValueError(f"{args.quality} is not a verdict object")
    problem = quality_problem(verdict, candidate)
    if problem:
        say(f"GATE {problem}; no pre-release this week")
        return 1
    patterns = [f"refs/tags/v{base}-{LABEL}.*", f"refs/heads/release/{base}-{LABEL}.*"]
    refs = remote_refs(args.repo, patterns, runner)
    earlier = already_released(refs, candidate, base)
    if earlier:
        say(f"NOTHING {candidate[:12]} was released as {earlier}")
        return 0
    if not on_branch(args.repo, candidate, args.branch, runner):
        say(f"GATE {candidate[:12]} is not on {args.branch}; no pre-release this week")
        return 1
    version = f"{base}-{LABEL}.{next_number(list(refs), base)}"
    commands = dispatch_commands(args.repo, version, candidate)
    say(f"PLAN v{version} from {args.branch} at {candidate}")
    for command in commands:
        say("  " + " ".join(command))
    if not args.go:
        say("(plan only: run again with --go)")
        return 0
    for command in commands:
        runner(command)
    say(f"DISPATCHED v{version}: gh run list --repo {args.repo} --workflow {WORKFLOW}")
    say(f"then: python3 scripts/weekly_prerelease.py --verify {version}")
    return 0


def main(argv: list[str] | None = None, runner: Runner = run) -> int:
    """Plan, dispatch (--go) or verify (--verify) the weekly pre-release."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--repo", default=REPO)
    parser.add_argument("--branch", default=BRANCH)
    parser.add_argument("--base-version", default=BASE_VERSION)
    parser.add_argument("--quality", type=Path, help="swe_bench_verdict.py --json output")
    parser.add_argument("--quality-sha", default="", help="the full commit the quality night built")
    parser.add_argument("--go", action="store_true", help="create the branch and dispatch")
    parser.add_argument("--verify", metavar="VERSION", help="check a published pre-release")
    args = parser.parse_args(argv)
    if not args.verify and args.quality is None:
        parser.error("--quality is required (the short quality check's verdict)")
    try:
        if args.verify:
            return verify(args.repo, args.verify, runner)
        return release_head(args, runner)
    except (subprocess.CalledProcessError, OSError, ValueError) as error:
        say(f"ERROR {error}")
        return 2


if __name__ == "__main__":
    sys.exit(main())
