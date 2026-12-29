#!/usr/bin/env python3
r"""The 1.0 development gate's verdict: is the candidate run not worse than the baseline run?

The rule (release scope D1, written before each run): on the slice, paired per instance,
the candidate is **not worse** than the baseline when a one-sided test rejects "the candidate
resolves at least ``margin`` instances per 100 fewer" at ``alpha`` (default: margin 3 per 100,
alpha 0.05). The statistic is the paired normal approximation on the per-instance difference
``d = candidate - baseline`` (each 0 or 1, so ``d`` is -1, 0 or 1): ``z = (mean(d) + m) / se``
with ``m = margin / 100`` and ``se`` from the sample variance of ``d``; ``p = 1 - Phi(z)``.
With no discordant pair ``se`` is 0 and the verdict is a pass when ``m > 0``.

HOLD comes before that test and no margin or alpha overrides it: the candidate is behind on the
tasks that changed side and the exact two-sided sign test over them gives p under 0.05.

A run is one or several reports (a directory is every ``grading.json`` under it, a file is
one report); an instance's result is the one in the **latest** report that holds it (reports
are read in the order given, files inside a directory in path order), so a regrade or a shard
overrides an earlier report of the same run. One
attempt of a task is paired with one attempt: a slice task held by the reports of two runs (a run
is the folder above ``eval*/<n>/``, else the report file itself) is an error. A report is a
grading record (``{"results": {id: {"resolved": bool}}}``) or a report
summary (``{"resolved_ids": [...]}`` with optional ``instances``).

Every slice instance must be present in both runs: anything missing (not graded) is an error,
never a silent failure, and the exit code says so. Instances outside the slice are ignored and
counted. Every report must name its benchmark form (`standard` or `parallel N`), itself or in
its run's manifest, and different forms are refused unless `--allow-mixed-forms`.
Exit codes: 0 pass, 1 fail, 2 mismatch or unreadable input. Usage::

    .venv/bin/python scripts/swe_bench_verdict.py --slice docs/dev/swe-bench/<list>.txt \\
        --baseline runs/base-a runs/base-b --candidate runs/cand [--margin 3] [--alpha 0.05]
"""

from __future__ import annotations

import argparse
import json
import math
import re
import sys
from collections.abc import Collection
from pathlib import Path
from typing import Any, Final

if str(Path(__file__).resolve().parent.parent) not in sys.path:
    sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from dreamference.swe_bench import swe_bench_text
from dreamference.swe_bench.swe_bench_form import (
    ALLOW_MIXED_FLAG,
    UNKNOWN,
    SweBenchForm,
)

DEFAULT_MARGIN: Final[float] = 3.0
DEFAULT_ALPHA: Final[float] = 0.05
PER: Final[int] = 100
HOLD_P: Final[float] = 0.05
# <run>/eval*/<n>/<report>: every grading below one run judges the same attempt.
GRADING_SERIES: Final = re.compile(r"eval(-.+)?")
PASS: Final[int] = 0
FAIL: Final[int] = 1
ERROR: Final[int] = 2
# --candidate-commit: the commit the candidate run was built from, all 40 hex digits.
GRADING_SERIES: Final = re.compile(r"eval(-.+)?")
FULL_COMMIT: Final = re.compile(r"^[0-9a-f]{40}$")


class VerdictError(Exception):
    """Input that cannot be judged: unreadable, empty, or the sets do not match."""


def read_slice(path: Path) -> list[str]:
    """The slice's instance ids, in file order, without comments, blanks or repeats."""
    ids: list[str] = []
    for line in swe_bench_text.read_text(path).splitlines():
        line = line.split("#", 1)[0].strip()
        if line and line not in ids:
            ids.append(line)
    if not ids:
        raise VerdictError(f"the slice {path} lists no instance")
    return ids


def report_files(source: Path) -> list[Path]:
    """The report files of one source: the file itself, or every grading.json under a directory."""
    if source.is_dir():
        files = sorted(source.rglob("grading.json"))
        if not files:
            raise VerdictError(f"no grading.json under {source}")
        return files
    if not source.is_file():
        raise VerdictError(f"{source} does not exist")
    return [source]


def read_record(path: Path) -> dict[str, Any]:
    """A JSON object from a file."""
    try:
        data: Any = json.loads(swe_bench_text.read_text(path))
    except (OSError, ValueError) as error:
        raise VerdictError(f"{path} is not readable JSON: {error}") from error
    if not isinstance(data, dict):
        raise VerdictError(f"{path} is not a JSON object")
    return data


def report_form(path: Path) -> str:
    """One report's benchmark form: its own, else its run's (`<run>/eval*/<n>/<report>`)."""
    record = read_record(path)
    grading = path.resolve().parent
    manifest: dict[str, Any] = {}
    # Only a grading series has a run above it; a folder above any other report is not its run.
    if grading.name.isdigit() and GRADING_SERIES.fullmatch(grading.parent.name):
        manifest_path = grading.parent.parent / "manifest.json"
        manifest = read_record(manifest_path) if manifest_path.is_file() else {}
    form = SweBenchForm.of(record, manifest)
    if form == UNKNOWN:
        raise VerdictError(f"{path}: benchmark form unknown (neither it nor its manifest says)")
    return form


def run_forms(sources: list[Path]) -> list[str]:
    """The distinct forms of a run's reports, overridden ones included."""
    return sorted({report_form(path) for source in sources for path in report_files(source)})


def report_results(path: Path) -> dict[str, bool]:
    """One report's per-instance verdicts (`True` resolved)."""
    data = read_record(path)
    if isinstance(data.get("results"), dict):
        return {str(i): bool((r or {}).get("resolved")) for i, r in data["results"].items()}
    resolved = data.get("resolved_ids", data.get("resolved"))
    if isinstance(resolved, list):
        graded = data.get("instances")
        everyone = [str(i) for i in graded] if isinstance(graded, list) else []
        out = dict.fromkeys(everyone, False)
        out.update({str(i): True for i in resolved})
        return out
    raise VerdictError(f"{path} holds neither `results` nor `resolved_ids`")


def run_of(path: Path) -> Path:
    """The run a report grades: the folder above its grading series, else the report itself."""
    report = path.resolve()
    grading = report.parent
    if grading.name.isdigit() and GRADING_SERIES.fullmatch(grading.parent.name):
        return grading.parent.parent
    return report


def load_run(sources: list[Path], tasks: Collection[str] | None = None) -> dict[str, bool]:
    """A run's union of reports: the latest report holding an instance decides it.

    Raises when an instance of `tasks` (all when None) is held by the reports of two runs.
    """
    merged: dict[str, bool] = {}
    attempted: dict[str, Path] = {}
    for source in sources:
        for path in report_files(source):
            results, run = report_results(path), run_of(path)
            checked = results if tasks is None else [t for t in results if t in tasks]
            twice = next((t for t in checked if attempted.setdefault(t, run) != run), None)
            if twice is not None:
                raise VerdictError(
                    f"{twice} was attempted twice ({attempted[twice]} and {run}); "
                    "one attempt is paired with one"
                )
            merged.update(results)
    return merged


def paired(
    slice_ids: list[str], baseline: dict[str, bool], candidate: dict[str, bool]
) -> dict[str, Any]:
    """The paired counts over the slice; raises when either run lacks a slice instance."""
    missing = {
        "baseline": [i for i in slice_ids if i not in baseline],
        "candidate": [i for i in slice_ids if i not in candidate],
    }
    if missing["baseline"] or missing["candidate"]:
        parts = [
            f"{who} lacks {len(ids)}: {', '.join(ids[:5])}" for who, ids in missing.items() if ids
        ]
        raise VerdictError("the runs do not cover the slice (" + "; ".join(parts) + ")")
    both = sum(baseline[i] and candidate[i] for i in slice_ids)
    only_base = sum(baseline[i] and not candidate[i] for i in slice_ids)
    only_cand = sum(candidate[i] and not baseline[i] for i in slice_ids)
    return {
        "n": len(slice_ids),
        "both": both,
        "baseline_only": only_base,
        "candidate_only": only_cand,
        "neither": len(slice_ids) - both - only_base - only_cand,
        "baseline_resolved": both + only_base,
        "candidate_resolved": both + only_cand,
        "outside_slice": len((set(baseline) | set(candidate)) - set(slice_ids)),
    }


def sign_p(lost: int, won: int) -> float:
    """The exact two-sided sign test over the tasks that changed side; none changed: 1."""
    n = lost + won
    tail = sum(math.comb(n, i) for i in range(min(lost, won) + 1))
    return min(1.0, 2 * tail / 2**n)


def verdict(counts: dict[str, Any], margin: float, alpha: float) -> dict[str, Any]:
    """The one-sided paired non-inferiority test on the counts."""
    n = counts["n"]
    b, c = counts["baseline_only"], counts["candidate_only"]
    mean = (c - b) / n
    m = margin / PER
    variance = ((b + c) - (c - b) ** 2 / n) / (n - 1) if n > 1 else 0.0
    se = math.sqrt(max(variance, 0.0) / n)
    if se == 0.0:
        z = math.inf if mean + m > 0 else -math.inf
        p = 0.0 if z > 0 else 1.0
    else:
        z = (mean + m) / se
        p = 0.5 * math.erfc(z / math.sqrt(2))
    exact = sign_p(b, c)
    held = b > c and exact < HOLD_P
    return {
        **counts,
        "difference": mean,
        "margin": m,
        "alpha": alpha,
        "z": z,
        "p": p,
        "sign_p": exact,
        "held": held,
        "passed": p < alpha and not held,
    }


def render(result: dict[str, Any]) -> str:
    """The verdict as text, the statistic first."""
    word = "PASS" if result["passed"] else "FAIL"
    if result["held"]:
        word = f"HOLD: behind, exact two-sided sign p = {result['sign_p']:.4f} (< {HOLD_P}); margin"
    return "\n".join(
        [
            f"{word}: paired one-sided p = {result['p']:.4f} "
            f"({'<' if result['p'] < result['alpha'] else '>='} alpha {result['alpha']}), "
            f"z = {result['z']:.3f}, difference {result['difference'] * PER:+.1f} per {PER} "
            f"against a margin of -{result['margin'] * PER:g} per {PER}",
            f"slice {result['n']}: baseline {result['baseline_resolved']}, "
            f"candidate {result['candidate_resolved']}; both {result['both']}, "
            f"baseline only {result['baseline_only']}, candidate only {result['candidate_only']}, "
            f"neither {result['neither']}; {result['outside_slice']} outside the slice ignored",
            f"{'MIXED ' if result['mixed_forms'] else ''}benchmark form: "
            f"baseline {', '.join(result['baseline_forms'])}; "
            f"candidate {', '.join(result['candidate_forms'])}",
        ]
    )


def main(argv: list[str] | None = None) -> int:
    """Judge two runs on a slice; print the verdict."""
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--slice", required=True, type=Path, help="the slice's instance-id list")
    parser.add_argument(
        "--baseline", required=True, nargs="+", type=Path, help="report files or run directories"
    )
    parser.add_argument(
        "--candidate", required=True, nargs="+", type=Path, help="report files or run directories"
    )
    parser.add_argument("--margin", type=float, default=DEFAULT_MARGIN, help="instances per 100")
    parser.add_argument("--alpha", type=float, default=DEFAULT_ALPHA)
    parser.add_argument("--json", action="store_true", help="print the verdict as JSON")
    parser.add_argument(
        ALLOW_MIXED_FLAG, action="store_true", help="judge runs of different benchmark forms"
    )
    parser.add_argument(
        "--candidate-commit",
        default="",
        help="the full commit the candidate run was built from; recorded with the verdict "
        "(the weekly pre-release releases only that commit)",
    )
    args = parser.parse_args(argv)
    commit = args.candidate_commit.strip().lower()
    if commit and not FULL_COMMIT.match(commit):
        sys.stderr.write(f"❌ --candidate-commit {commit!r} is not a full 40-digit commit id\n")
        return ERROR
    try:
        slice_ids = read_slice(args.slice)
        wanted = set(slice_ids)
        counts = paired(
            slice_ids, load_run(args.baseline, wanted), load_run(args.candidate, wanted)
        )
        baseline_forms, candidate_forms = run_forms(args.baseline), run_forms(args.candidate)
        forms = sorted({*baseline_forms, *candidate_forms})
        if len(forms) > 1 and not args.allow_mixed_forms:
            raise VerdictError(
                f"different benchmark forms ({', '.join(forms)}) are not compared; "
                f"pass {ALLOW_MIXED_FLAG} to do it anyway"
            )
    except VerdictError as error:
        print(f"❌ {error}", file=sys.stderr)  # noqa: T201
        return ERROR
    result = verdict(counts, args.margin, args.alpha)
    result.update(
        baseline_forms=baseline_forms,
        candidate_forms=candidate_forms,
        mixed_forms=len(forms) > 1,
    )
    if commit:
        result["candidate_commit"] = commit
    if args.json:
        print(json.dumps(result, indent=2, default=str))  # noqa: T201
    else:
        print(render(result))  # noqa: T201
    return PASS if result["passed"] else FAIL


if __name__ == "__main__":
    raise SystemExit(main())
