#!/usr/bin/env python3
"""The parts of the release check: which are required, which still owe a green, and their join.

A part is one suite, one packaged Admin entry (`admin:NAME`) or one other required check job
(`job:NAME`, with `[dimension=value]` for a matrix instance). After a red release check, a second
attempt of the same run starts only the parts that failed, never ran, or whose tested files changed;
the join accepts only one green row for every part. In every doubt a part runs again.

    list      the required parts, read from the release check workflow and the suite runner themselves
    archives  which files each part tests on this machine, from the switches the runner declares
    sums      the SHA-256 of those files now, with the run, commit and attempt they belong to
    select    the parts that still have to run
    outputs   a selection as step outputs, by the entry point that starts each part
    record    one part's row in the folder of this attempt: begin, then green or red
    jobs      the rows of the other required check jobs, from the `needs` context in NEEDS
    join      the green rows of all parts, or a refusal

JSON goes to stdout. Exit 2: wrong arguments; exit 1: no proof, or something that cannot be read, with
the reason on stderr and nothing on stdout.
"""

from __future__ import annotations

import argparse
import hashlib
import importlib.util
import itertools
import json
import os
import re
import sys
from functools import lru_cache
from pathlib import Path
from types import ModuleType
from typing import Any, Final

ROOT: Final[Path] = Path(__file__).resolve().parent.parent
WORKFLOW: Final[str] = ".github/workflows/release-check-suites.yml"
RUNNER: Final[str] = "scripts/release_check_suites.py"
MACHINE: Final[str] = ".github/scripts/release_check_machine.sh"
PROGRAM: Final[str] = "scripts/suite_parts.py"
# The job other workflows and the landing check know as the gate of this check.
GATE: Final[str] = "required-suites"
READY: Final[str] = "ready"
ROW_KEYS: Final[frozenset[str]] = frozenset(
    ("run", "commit", "manifest_digest", "part", "archives", "attempt", "result", "cause")
)
STOPPED: Final[str] = "stopped before its end"
NONE: Final[str] = "none"  # an empty selection, told apart from an output that was never written
WORD: Final[str] = r"[A-Za-z0-9][A-Za-z0-9._-]*"

Row = dict[str, Any]
Sums = dict[str, str | None]


class Refused(Exception):
    """No answer can be given; the text says why."""


class Misused(Exception):
    """The caller's arguments name something that is not there."""


# --- the required parts ---------------------------------------------------------------------------


def load_runner(repo: Path) -> ModuleType:
    """The suite runner of a checkout, as Python reads it: its own list is the list."""
    name = "release_check_suites_of_checkout"
    spec = importlib.util.spec_from_file_location(name, repo / RUNNER)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module  # dataclasses look their own module up
    try:
        spec.loader.exec_module(module)
    except Exception as err:
        raise Refused(f"{RUNNER} does not load: {type(err).__name__}") from err
    return module


def condition(item: dict[str, Any]) -> str:
    """An `if` without its expression marks; empty when there is none."""
    return re.sub(r"^\$\{\{\s*|\s*\}\}$", "", str(item.get("if", ""))).strip()


def switched_off(item: dict[str, Any]) -> bool:
    return condition(item).lower() == "false"


def commands(step: dict[str, Any]) -> list[str]:
    """The lines of a step that run something, continued lines joined and comments left out."""
    text = str(step.get("run", "")).replace("\\\n", " ")
    return [line.strip() for line in text.splitlines() if not line.strip().startswith("#")]


def words_of_loop(lines: list[str], variable: str) -> list[str] | None:
    for line in lines:
        if found := re.fullmatch(rf"for {variable} in ((?:{WORD}\s*)+);\s*do", line):
            return found[1].split()
    return None


def parts_of_step(step: dict[str, Any], runner: ModuleType) -> list[str]:
    """The parts one step starts; a call that cannot be read is refused with the step's name."""
    name = step.get("name", "a step without a name")
    known = {suite.name for suite in runner.SUITES}
    lines = commands(step)
    parts: list[str] = []
    for line in lines:
        if RUNNER in line:
            rest = line.split(RUNNER, 1)[1].strip()
            # a variable after --only holds the default suites that still have to run
            if not rest or re.fullmatch(r'--only\s+(?:"\$[^"]+"|\$\S+)', rest):
                parts += runner.default_names()
            elif (found := re.fullmatch(rf"--only((?:\s+{WORD})+)", rest)) and (
                set(found[1].split()) <= known
            ):
                parts += found[1].split()
            else:
                raise Refused(f"cannot place the suite call of step '{name}': {rest}")
        if found := re.search(rf"{re.escape(MACHINE)}\s+admin\b(.*)", line):
            argument = re.match(rf'\s+(?:"?\$\{{?(\w+)\}}?"?|({WORD}))(?:\s|$)', found[1])
            if argument and argument[2]:
                entries: list[str] | None = [argument[2]]
            else:
                entries = words_of_loop(lines, argument[1]) if argument else None
            if not entries:
                raise Refused(f"cannot place the Admin call of step '{name}'")
            parts += [f"admin:{entry}" for entry in entries]
    return parts


def parts_of_suite_job(job: dict[str, Any], runner: ModuleType) -> list[str]:
    """The parts of the job that holds the machine, and a refusal of a check that is no part."""
    parts: list[str] = []
    ready = False
    for step in job.get("steps", []):
        if switched_off(step):
            continue
        found = parts_of_step(step, runner)
        parts += found
        housekeeping = "always()" in condition(step) and (
            str(step.get("uses", "")).startswith("actions/upload-artifact@")
            or commands(step) == [f"bash {MACHINE} stop"]
        )
        if ready and not found and not housekeeping:
            raise Refused(f"cannot place the step '{step.get('name', step.get('uses', '?'))}'")
        ready = ready or step.get("id") == READY
    if not ready:
        raise Refused(f"the suite job has no step with the id '{READY}'")
    return parts


def instances(name: str, job: dict[str, Any]) -> list[str]:
    """A job as parts: itself, or each instance of its matrix."""
    strategy = job.get("strategy") or {}
    matrix = strategy.get("matrix") if isinstance(strategy, dict) else strategy
    if matrix is None:
        return [f"job:{name}"]
    if (
        not isinstance(matrix, dict)
        or not matrix
        or {"include", "exclude"} & set(matrix)
        or not all(isinstance(values, list) and values for values in matrix.values())
    ):
        raise Refused(f"cannot place the matrix of job '{name}'")
    lines = [[f"{key}={value}" for value in values] for key, values in matrix.items()]
    return [f"job:{name}[{','.join(chosen)}]" for chosen in itertools.product(*lines)]


def needed_by(job: dict[str, Any]) -> list[str]:
    needs = job.get("needs", [])
    return [needs] if isinstance(needs, str) else list(needs)


def keeps_the_books(job: dict[str, Any]) -> bool:
    """A job that does nothing but write or join rows."""
    runs = ["\n".join(commands(step)) for step in job.get("steps", []) if "run" in step]
    return bool(runs) and all(re.search(rf"{re.escape(PROGRAM)}\s+\w", run) for run in runs)


def stands_in_for(job: dict[str, Any], suites: dict[str, Any]) -> bool:
    """The alarm that runs exactly when the suite job has no machine to run on."""
    found = re.fullmatch(r"(vars\.\w+) == ''", condition(job))
    return bool(found) and f"{found[1]} != ''" in condition(suites)


def required_parts(repo: Path) -> list[str]:
    """Every part this checkout's release check really starts, each once."""
    import yaml  # only here: the other commands run where there is no YAML reader

    runner = load_runner(repo)
    try:
        jobs = yaml.safe_load((repo / WORKFLOW).read_text(encoding="utf-8"))["jobs"]
    except (OSError, UnicodeError, yaml.YAMLError, KeyError, TypeError) as err:
        raise Refused(f"{WORKFLOW} cannot be read: {type(err).__name__}") from err
    homes = [
        name
        for name, job in jobs.items()
        if any(RUNNER in line for step in job.get("steps", []) for line in commands(step))
    ]
    if len(homes) != 1 or GATE not in jobs:
        raise Refused(f"{WORKFLOW} needs one job that runs the suites, and the gate '{GATE}'")
    suites = jobs[homes[0]]
    parts: list[str] = []
    for name, job in jobs.items():
        if switched_off(job):
            continue
        if name == homes[0]:
            parts += parts_of_suite_job(job, runner)
        elif "uses" in job or name in needed_by(jobs[GATE]):
            parts += instances(name, job)
        elif name != GATE and not keeps_the_books(job) and not stands_in_for(job, suites):
            raise Refused(f"cannot place the job '{name}': is it a required check?")
    plain = re.compile(rf"(?:(?:admin|job):)?{WORD}(?:\[{WORD}={WORD}(?:,{WORD}={WORD})*\])?")
    for part in parts:
        if part == NONE or not plain.fullmatch(part):
            raise Refused(f"not a name for a part: {part!r}")
    if twice := repeated(parts):
        raise Refused(f"duplicate part, started from two places: {' '.join(twice)}")
    return parts


def repeated(names: list[str]) -> list[str]:
    return sorted({name for name in names if names.count(name) > 1})


def digest_of_list(parts: list[str]) -> str:
    return hashlib.sha256(json.dumps(sorted(parts)).encode()).hexdigest()


# --- files: what is tested, and the rows ----------------------------------------------------------


def no_repeated_keys(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    if repeated([key for key, _ in pairs]):
        raise ValueError("a key stands twice")
    return dict(pairs)


def parse(text: str) -> Any:
    return json.loads(text, object_pairs_hook=no_repeated_keys)


def read_json(path: Path) -> Any:
    try:
        return parse(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as err:
        raise Refused(f"{path.name} cannot be read: {type(err).__name__}") from err


def read_manifest(path: Path) -> tuple[list[str], str]:
    value = read_json(path)
    parts = value.get("parts") if isinstance(value, dict) else None
    if (
        not isinstance(parts, list)
        or not parts
        or not all(isinstance(part, str) for part in parts)
        or repeated(parts)
        or value.get("manifest_digest") != digest_of_list(parts)
    ):
        raise Refused(f"{path.name} is not a list of parts with its own digest")
    return parts, value["manifest_digest"]


@lru_cache(maxsize=None)
def sha256(path: Path) -> str | None:
    """The sum of a file's bytes, or None when it cannot be read as a file."""
    try:
        if not path.is_file():
            return None
        with path.open("rb") as file:
            return hashlib.file_digest(file, "sha256").hexdigest()
    except OSError:
        return None


def tree(name: str, folder: str) -> dict[str, str]:
    """Each file below a folder; a folder that is missing or empty stays one unreadable entry."""
    base = Path(folder)
    files = sorted(path for path in base.rglob("*") if path.is_symlink() or not path.is_dir())
    return (
        {f"{name}/{path.relative_to(base)}": str(path) for path in files} if files else {name: ""}
    )


def tested_files(part: str, runner: ModuleType, environ: dict[str, str]) -> dict[str, str]:
    """The files a part tests here, by a name that is the same on every machine ('' = not there).

    Every part on the machine tests the candidate: its programs are on PATH and its node is up, also
    for a suite that names no program.
    """
    if part.startswith("job:"):
        return {}  # builds what it tests from the commit
    programs = os.path.dirname(environ.get("RAGON_E2E_RAGON", ""))
    files = tree("candidate", programs) if programs else {"candidate": ""}
    if part.startswith("admin:"):
        app = os.path.dirname(environ.get("RAGON_GATE_APP", ""))
        return files | (tree("app", app) if app else {"app": ""})
    suite = next(suite for suite in runner.SUITES if suite.name == part)
    for switch in suite.needs:
        value = environ.get(switch, "")
        if switch in runner.FOLDER_SWITCHES:
            files |= tree(switch, value) if value else {switch: ""}
        elif switch in runner.FILE_SWITCHES and os.path.dirname(value) != programs:
            files[f"{switch}/{os.path.basename(value)}"] = value
        elif switch in runner.FILE_SWITCHES and not value:
            files[switch] = ""
    return files | dict.fromkeys(suite.makes, "")


def archive_sums(files: dict[str, str], base: Path) -> Sums:
    return {name: sha256(base / path) if path else None for name, path in files.items()}


def read_archives(path: Path) -> dict[str, Sums]:
    """The sums of the files an --archives map names, taken from their bytes now."""
    value = read_json(path)
    if not isinstance(value, dict) or not all(
        isinstance(files, dict) and all(isinstance(file, str) for file in files.values())
        for files in value.values()
    ):
        raise Refused(f"{path.name} does not map parts to named files")
    return {part: archive_sums(files, path.parent) for part, files in value.items()}


def are_sums(value: Any) -> bool:
    return isinstance(value, dict) and all(
        item is None or (isinstance(item, str) and re.fullmatch(r"[0-9a-f]{64}", item))
        for item in value.values()
    )


def is_attempt(value: Any) -> bool:
    return type(value) is int and value > 0


def is_row(row: Any) -> bool:
    return (
        isinstance(row, dict)
        and set(row) == ROW_KEYS
        and all(isinstance(row[key], str) for key in ROW_KEYS - {"archives", "attempt"})
        and is_attempt(row["attempt"])
        and are_sums(row["archives"])
        and row["result"] in ("green", "red")
        and (row["result"] == "red") == bool(row["cause"])
    )


def read_rows(paths: list[Path]) -> tuple[list[Row], list[str]]:
    """The rows of all files, and the names of the files that hold anything else."""
    rows: list[Row] = []
    torn: list[str] = []
    for path in paths:
        try:
            found = [parse(line) for line in path.read_text(encoding="utf-8").splitlines()]
            whole = all(map(is_row, found))
        except (OSError, ValueError):
            found, whole = [], False
        rows += [row for row in found if is_row(row)]
        if not whole:
            torn.append(path.name)
    return rows, torn


def newest_rows(rows: list[Row], key: tuple[str, str, str]) -> dict[str, Row]:
    """The newest row of each part under this run, commit and list; two in one attempt are refused."""
    newest: dict[str, Row] = {}
    seen: set[tuple[str, int]] = set()
    for row in rows:
        if (row["run"], row["commit"], row["manifest_digest"]) != key:
            continue
        part, attempt = row["part"], row["attempt"]
        if (part, attempt) in seen:
            raise Refused(f"duplicate rows of {part} in attempt {attempt}")
        seen.add((part, attempt))
        if part not in newest or newest[part]["attempt"] < attempt:
            newest[part] = row
    return newest


def same_files(row: Row, now: Sums | None, attempt: int | None = None) -> bool:
    """Whether a row tested the files that are there now.

    A file without a sum proves nothing, except in the attempt the sums are of: that is no reuse.
    """
    if now is None or row["archives"] != now:
        return False
    return None not in now.values() or row["attempt"] == attempt


# --- the commands ---------------------------------------------------------------------------------


def select(args: argparse.Namespace) -> list[str]:
    parts, digest = read_manifest(args.manifest)
    wanted = parts if args.only is None else args.only
    if twice := repeated(wanted):
        raise Misused(f"named twice: {' '.join(twice)}")
    if unknown := [name for name in wanted if name not in parts]:
        raise Misused(f"not a part of this release check: {' '.join(unknown)}")
    rows, torn = read_rows(args.rows)
    newest = newest_rows(rows, (args.run, args.commit, digest))
    now = read_archives(args.archives)
    if torn or set(newest) - set(parts):
        # what is missing in such a file may be a newer red
        print("the earlier rows are not whole: every part runs again", file=sys.stderr)
        newest = {}
    return [
        part
        for part in parts
        if part in wanted
        and not (
            part in newest
            and newest[part]["result"] == "green"
            and same_files(newest[part], now.get(part))
        )
    ]


def newest_sums(paths: list[Path], key: tuple[str, str, str]) -> tuple[dict[str, Sums], int]:
    """The sums of the newest attempt that had the machine."""
    found: dict[int, dict[str, Sums]] = {}
    for path in paths:
        value = read_json(path)
        if (
            not isinstance(value, dict)
            or not is_attempt(value.get("attempt"))
            or not isinstance(value.get("archives"), dict)
            or not all(map(are_sums, value["archives"].values()))
        ):
            raise Refused(f"{path.name} holds no sums of tested archives")
        if (value.get("run"), value.get("commit"), value.get("manifest_digest")) != key:
            continue
        if value["attempt"] in found:
            raise Refused(f"duplicate sums of attempt {value['attempt']}")
        found[value["attempt"]] = value["archives"]
    if not found:
        raise Refused("missing: the sums of the tested archives of this run, commit and list")
    return found[max(found)], max(found)


def join(args: argparse.Namespace) -> list[Row]:
    parts, digest = read_manifest(args.manifest)
    key = (args.run, args.commit, digest)
    rows, torn = read_rows(args.rows)
    if torn:
        raise Refused(f"malformed rows in {' '.join(torn)}")
    newest = newest_rows(rows, key)
    if extra := sorted(set(newest) - set(parts)):
        raise Refused(f"extra parts that the list does not know: {' '.join(extra)}")
    if args.sums:
        now, attempt = newest_sums(args.sums, key)
    else:
        now, attempt = read_archives(args.archives), None
    wrong = []
    for part in parts:
        row = newest.get(part)
        if row is None:
            wrong.append(f"{part}: missing")
        elif row["result"] != "green":
            wrong.append(f"{part}: red in attempt {row['attempt']} ({row['cause']})")
        elif not same_files(row, now.get(part), attempt):
            wrong.append(f"{part}: unproven, attempt {row['attempt']} tested another archive")
    if wrong:
        raise Refused("\n".join(wrong))
    return [newest[part] for part in parts]


def job_rows(args: argparse.Namespace, needs: str) -> list[Row]:
    """A row for each part that is a job; a matrix is green only as a whole."""
    parts, digest = read_manifest(args.manifest)
    try:
        results = {name: str(job["result"]) for name, job in parse(needs).items()}
    except (ValueError, AttributeError, KeyError, TypeError) as err:
        raise Refused(f"NEEDS is no `needs` context: {type(err).__name__}") from err
    rows = []
    for part in parts:
        name = part.removeprefix("job:").partition("[")[0]
        if part.startswith("job:") and name in results:
            green = results[name] == "success"
            rows.append(
                {
                    "run": args.run,
                    "commit": args.commit,
                    "manifest_digest": digest,
                    "part": part,
                    "archives": {},
                    "attempt": args.attempt,
                    "result": "green" if green else "red",
                    "cause": "" if green else results[name] or "no result",
                }
            )
    return rows


def outputs(pending: list[str], runner: ModuleType) -> dict[str, str]:
    """A selection by entry point: the default call, the steps that name one suite, Admin, jobs."""
    default = runner.default_names()
    named = [suite.name for suite in runner.SUITES if suite.explicit_only]
    groups = {
        "suites": [part for part in pending if part in default],
        "explicit": [part for part in pending if part in named],
        "admin": [part for part in pending if part.startswith("admin:")],
        "jobs": [part for part in pending if part.startswith("job:")],
    }
    if left := set(pending) - set(itertools.chain(*groups.values())):
        raise Refused(f"no entry point starts {' '.join(sorted(left))}")
    return {name: " ".join(parts) or NONE for name, parts in groups.items()}


def record(
    folder: Path, part: str, state: str, cause: str, runner: ModuleType, environ: dict[str, str]
) -> None:
    """Write one part's row: red at its begin, so that a stopped part leaves one, its result at its end.

    The sums are those of the files there at the begin; other files at the end make the part red.
    """
    key = read_json(folder / "sums.json")
    if part not in key["archives"]:
        raise Refused(f"not a part of this release check: {part}")
    path = folder / "rows.jsonl"
    rows, torn = read_rows([path]) if path.exists() else ([], [])
    if torn:
        raise Refused("malformed rows of this attempt")
    sha256.cache_clear()
    now = archive_sums(tested_files(part, runner, environ), Path("/"))
    mine = [row for row in rows if row["part"] == part]
    changed = False
    if state == "begin":
        if mine:
            raise Refused(f"duplicate run of {part} in one attempt")
        row = {name: key[name] for name in ("run", "commit", "manifest_digest", "attempt")}
        rows.append(row | {"part": part, "archives": now, "result": "red", "cause": STOPPED})
    else:
        if [row["cause"] for row in mine] != [STOPPED]:
            raise Refused(f"{part} has not begun, or has already ended")
        changed = state == "green" and mine[0]["archives"] != now
        if changed:
            state, cause = "red", "a tested file changed while it ran"
        mine[0].update(result=state, cause="" if state == "green" else cause or "failed")
    partial = folder / "rows.jsonl.partial"
    with partial.open("w", encoding="utf-8") as file:
        file.writelines(json.dumps(row) + "\n" for row in rows)
        file.flush()
        os.fsync(file.fileno())
    partial.replace(path)
    if changed:
        raise Refused(f"{part}: {cause}")


def note(folder: str, part: str, state: str, cause: str, runner: ModuleType) -> str | None:
    """`record` for the suite runner: the reason why there is no row, or None."""
    try:
        record(Path(folder), part, state, cause, runner, dict(os.environ))
    except (Refused, OSError, KeyError, TypeError) as err:
        return f"no row of this part: {err}"
    return None


def parser() -> argparse.ArgumentParser:
    top = argparse.ArgumentParser(description=__doc__.split("\n")[0], allow_abbrev=False)
    commands_ = top.add_subparsers(dest="command", required=True)

    def command(name: str, *flags: str) -> argparse.ArgumentParser:
        sub = commands_.add_parser(name, allow_abbrev=False)
        for flag in flags:
            kind = {"--run": str, "--commit": str, "--attempt": int}.get(flag, Path)
            sub.add_argument(flag, required=True, type=kind)
        return sub

    command("list").add_argument("--repo", type=Path, default=ROOT)
    command("archives", "--manifest")
    command("sums", "--manifest", "--run", "--commit", "--attempt", "--archives")
    chosen = command("select", "--manifest", "--run", "--commit", "--archives")
    chosen.add_argument("--rows", type=Path, action="append", default=[])
    chosen.add_argument("--only", nargs="*", action="extend", metavar="ID")
    command("outputs", "--pending")
    writer = command("record", "--folder")
    writer.add_argument("part")
    writer.add_argument("state", choices=("begin", "green", "red"))
    writer.add_argument("--cause", default="")
    command("jobs", "--manifest", "--run", "--commit", "--attempt")
    joined = command("join", "--manifest", "--run", "--commit")
    joined.add_argument("--rows", type=Path, action="append", default=[])
    tested = joined.add_mutually_exclusive_group(required=True)
    tested.add_argument("--archives", type=Path)
    tested.add_argument("--sums", type=Path, action="append", default=[])
    return top


def answer(args: argparse.Namespace) -> str:
    """What a command prints."""
    if args.command == "list":
        parts = required_parts(args.repo)
        return json.dumps({"parts": parts, "manifest_digest": digest_of_list(parts)}, indent=1)
    if args.command == "archives":
        runner, environ = load_runner(ROOT), dict(os.environ)
        parts, _ = read_manifest(args.manifest)
        return json.dumps({part: tested_files(part, runner, environ) for part in parts})
    if args.command == "sums":
        _, digest = read_manifest(args.manifest)
        key = {"run": args.run, "commit": args.commit, "manifest_digest": digest}
        return json.dumps(
            {**key, "attempt": args.attempt, "archives": read_archives(args.archives)}
        )
    if args.command == "select":
        return json.dumps(select(args))
    if args.command == "outputs":
        found = outputs(read_json(args.pending), load_runner(ROOT))
        return "\n".join(f"{name}={value}" for name, value in found.items())
    if args.command == "jobs":
        rows = job_rows(args, os.environ.get("NEEDS", ""))
        return "\n".join(map(json.dumps, rows))
    if args.command == "join":
        return json.dumps(join(args), indent=1)
    record(args.folder, args.part, args.state, args.cause, load_runner(ROOT), dict(os.environ))
    return ""


def main(argv: list[str]) -> int:
    args = parser().parse_args(argv)
    try:
        text = answer(args)
    except Misused as err:
        print(f"suite_parts: {err}", file=sys.stderr)
        return 2
    except Refused as err:
        print(f"suite_parts: {err}", file=sys.stderr)
        return 1
    if text:
        print(text)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
