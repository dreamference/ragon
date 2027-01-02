#!/usr/bin/env python3
"""The parts of the release check: which are required, which still owe a green, and their join.

A part is one suite, one packaged Admin entry (`admin:NAME`) or one other required check job
(`job:NAME`, with `[dimension=value]` for a matrix instance). After a red release check, a second
attempt of the same run starts only the parts that failed, never ran, or whose tested files changed;
the join accepts only one green row for every part. In every doubt a part runs again.

    list      the required parts, read from the release check workflow and the suite runner themselves
    archives  which files each part tests on this machine: the candidate, the programs PATH gives for its
              names, the Python packages, the browser and its packages, and what the runner's switches name
    key       the run, commit, attempt and list that the rows of one job belong to
    sums      the SHA-256 of those files now, with the same key
    select    the parts that still have to run
    outputs   a selection as step outputs, by the entry point that starts each part
    record    one part's row in the folder of this job: begin, then green or red
    join      the green rows of all parts, or a refusal

A row counts only when the attempt in it is the one in the name of the artifact that brought it
(suite-parts-ATTEMPT of the machine, suite-parts-ATTEMPT-JOB of another check) and no later than the current
one. A file of rows that is torn proves nothing, and nothing before it in the same place does.

Which run of a part counts is decided before any row is read: the newest attempt in which the host's list of
jobs shows its job really started and, for a part on the machine, whose selection (pending.json) names it. A
selection counts only when it says this run, commit, list and attempt, and holds known names, each once; any
other, or none, may have named every part. Only the row of that attempt counts; without it the part is missing,
whatever an older attempt says.

The host's lists count only whole: as many entries as the host says, and no entry twice. An attempt that a job's
own output or an artifact's name says, and the host's list of jobs does not show, stops the join.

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
import shutil
import sys
from collections.abc import Iterable
from dataclasses import dataclass
from functools import lru_cache
from pathlib import Path
from types import ModuleType
from typing import Any, Final

ROOT: Final[Path] = Path(__file__).resolve().parent.parent
WORKFLOW: Final[str] = ".github/workflows/release-check-suites.yml"
RUNNER: Final[str] = "scripts/release_check_suites.py"
MACHINE: Final[str] = ".github/scripts/release_check_machine.sh"
# The job other workflows and the landing check know as the gate of this check.
GATE: Final[str] = "required-suites"
# The job that joins: its own entry in the host's list shows what the callers' names put before each job's.
JOIN: Final[str] = "required-parts"
ROW_KEYS: Final[frozenset[str]] = frozenset(
    ("run", "commit", "manifest_digest", "part", "archives", "attempt", "result", "cause")
)
STOPPED: Final[str] = "stopped before its end"
NONE: Final[str] = "none"  # an empty selection, told apart from an output that was never written
WORD: Final[str] = r"[A-Za-z0-9][A-Za-z0-9._-]*"
INSTANCE: Final[str] = rf"{WORD}(?:\[{WORD}={WORD}(?:,{WORD}={WORD})*\])?"
ARTIFACT: Final[re.Pattern[str]] = re.compile(rf"suite-parts-([1-9][0-9]*)(?:-({INSTANCE}))?")
# The switch that names the folder of the page checks' packages, and switches that only state something. Any
# other switch without a file is a service: nobody can sum it, so its suite runs in every attempt.
PAGES: Final[str] = "RAGON_E2E_PLAYWRIGHT_DIR"
STATEMENTS: Final[frozenset[str]] = frozenset(("RAGON_CONFORM_HERMETIC_PRIMARY",))
# What using a tool leaves beside it: Python's compiled files, and the browser's note that it has started once.
LEFT_BY_USE: Final[frozenset[str]] = frozenset(("__pycache__", "DEPENDENCIES_VALIDATED"))
# Entries of a row that the release's own archives give, so that the join can take their sums anew.
SHIPPED: Final[frozenset[str]] = frozenset(("candidate", "path", "app"))
# Every step of this check's jobs, by the sum of its exact words (its run, uses, with, env, if, all of it). A
# step that is new or changed stops the list: look whether it checks anything. If it does, it must be a part;
# if it only prepares, or is the changed step of a known part, put the sum from the refusal here.
KNOWN_STEPS: Final[dict[str, tuple[str, ...]]] = {
    "actions/checkout": (
        "f5a004bcd710de40a1805e0cff5e7a0b29037f5cb27c4fc8fef44bf95d912e5c",
        "1a57a96ecc3f53109aa33bde04d5bf6e3fdf80d5eb96cacad39c03abd095f0ce",
    ),
    "What the machine must bring, all of it named": (
        "91e89a599fca990a270251c20dc33c4ea4d48d6370c3162f433053ed7fa82a88",
    ),
    "Codex submodule": ("e688eb592ccb0885f57350933d45ab5282c42f9795d7d5f6b99da3c844a99eb0",),
    "actions/download-artifact": (
        "e0639f28be43685fdf0130f110afa4fab972cabfea862c58871a80652a6b43f5",
        "7bb634d27dd447c503aba946608f7da6b44d62be59fd3ad9f1ca878ac79b0f40",
        "dd6c5b18248c82ecc6f392e2c9763cec0cda5e29b2f8a388d6352f19fb5c85cf",
        "5006738220ab9cfeca0f406bb72cbf2c1282fc1ee6bb5896437f94420f6006e2",
    ),
    "Unpack the candidate": ("69d9734c147f5782c75cf098f73b64e7dec6f354dd7ed208c6e3f7843334c533",),
    "Unmodified Codex of the pinned tag": (
        "cdb2f12f3b09ed0f3e55e66550247d7ac4b82ea62cbc5d4cf782166fddaaf183",
    ),
    "Browser test runner for the keycloak-browser suite": (
        "f8409bdc08d50ab9f22576bb15e6f07fa6b7fff62dc2dad19eb9a7e728d3989d",
    ),
    "Terminal emulator for the node-slash suite": (
        "30e1e97d58d57b26bf79941fce276dd4bedbc14cf05e32f17146d86594d4b66d",
    ),
    "Extract pinned NetBird executables for the reachability suite": (
        "fff0508a0720851fc23b52112326d61ce870656647f5bb775613fadfc4d25677",
    ),
    "The candidate's node on this machine": (
        "15499b021f09f2c9a540700bb46a5d19f393ba42ab4acf113d903169ebeaab4a",
    ),
    "Rows of the earlier attempts": (
        "0af0197f14a26ace7e180faf413dd74f984eb2a10923bf0dc9ee91c0c6c982bc",
    ),
    "The parts that still have to run": (
        "3490234438aca853080e972a94e401aa6e0cef49e222e37a49fe7b79c8a0a08e",
    ),
    "Every switch and tool, before the first suite": (
        "547599198c355586f1ecb7f49750d20e3bb93c929f7f6ff69d92d086fa6b2166",
    ),
    "Env-gated suites, switched on": (
        "84d8fe9e327ebc31798f72d54de631c860c15019e57bb314ac6be7f3a9b47571",
    ),
    "Check packaged Admin entry on the disposable primaries": (
        "cfb4d1476d319a7308982bde72f5a398d52c63ee648f6b9dc21ed657a787422a",
    ),
    "Ask in the candidate's web page on the real engine": (
        "3a1c614b6523e03e54d77fb8417eec8e3aaeed34474797db54c47053afc344d5",
    ),
    "Sums of the tested files after the last part": (
        "156022d383b0b83b4b547c0e8f99f5e0bf8d89b702e1f3200adadef69de5e6bb",
    ),
    "Rows of this attempt": ("91a99fa6704de5668a722a8c20d5e1bb5629a64983db3486f28d35fa5bb44708",),
    "Stop the candidate's node": (
        "64e93a449f561ad00aadc683e4b45ff259b96de758227efc016e8e960627a14a",
    ),
    "a step without a name": ("22c30617713297c0e2fc4f44347ac1c4f03ccf6f4211e29c8e2d789e234ac02c",),
    "Unpack the release's archives again": (
        "d7d3067bd4fc203456ef7cc409e5f8963c3daaf38fd66857ab3ba24e3d70181c",
    ),
    "Join the parts of all attempts": (
        "9dae5d22ab7a7724685e1caff4a14ec76916e5e8d533a5a74772810179571fa3",
    ),
    "Require the node suites to pass": (
        "73ac031f986f9e9c87ca866ec83a359f667227df4f8708a908e8eb201282e834",
    ),
    "Say which packaged Admin cases are not run": (
        "8edeea6acaf0febd62ead3d9c0aad779b69de0f3a40c46b6d85d53a4e151d6d3",
    ),
}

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


def switched_off(item: dict[str, Any]) -> bool:
    return re.sub(r"^\$\{\{\s*|\s*\}\}$", "", str(item.get("if", ""))).strip().lower() == "false"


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


def plain(value: Any) -> Any:
    """A value of the workflow without the types a YAML reader may or may not give it."""
    if isinstance(value, dict):
        return {str(key): plain(item) for key, item in value.items()}
    if isinstance(value, list):
        return [plain(item) for item in value]
    return str(value).lower() if isinstance(value, bool) else str(value)


def refuse_unknown_steps(name: str, job: dict[str, Any]) -> None:
    """Every step of a job must be one of KNOWN_STEPS, word for word."""
    for step in job.get("steps", []):
        label = str(step.get("name", step.get("uses", "a step without a name"))).partition("@")[0]
        words = hashlib.sha256(json.dumps(plain(step), sort_keys=True).encode()).hexdigest()
        if words not in KNOWN_STEPS.get(label, ()):
            raise Refused(
                f"cannot place the step '{label}' of job '{name}': is it a check? ({words})"
            )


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


def jobs_of_check(repo: Path) -> dict[str, Any]:
    """The jobs of a checkout's release check, as its workflow file says them."""
    import yaml  # only here: the other commands run where there is no YAML reader

    try:
        jobs: dict[str, Any] = yaml.safe_load((repo / WORKFLOW).read_text(encoding="utf-8"))["jobs"]
    except (OSError, UnicodeError, yaml.YAMLError, KeyError, TypeError) as err:
        raise Refused(f"{WORKFLOW} cannot be read: {type(err).__name__}") from err
    return jobs


def required_parts(repo: Path) -> list[str]:
    """Every part this checkout's release check really starts, each once."""
    runner = load_runner(repo)
    jobs = jobs_of_check(repo)
    homes = [
        name
        for name, job in jobs.items()
        if any(RUNNER in line for step in job.get("steps", []) for line in commands(step))
    ]
    if len(homes) != 1 or GATE not in jobs:
        raise Refused(f"{WORKFLOW} needs one job that runs the suites, and the gate '{GATE}'")
    parts: list[str] = []
    for name, job in jobs.items():
        if switched_off(job):
            continue
        if name == homes[0]:
            for step in job.get("steps", []):
                parts += parts_of_step(step, runner)
            refuse_unknown_steps(name, job)
        elif "uses" in job or name in needed_by(jobs[GATE]):
            parts += instances(name, job)
        else:
            refuse_unknown_steps(name, job)
    for part in parts:
        if part == NONE or not re.fullmatch(rf"(?:(?:admin|job):)?{INSTANCE}", part):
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


@lru_cache(maxsize=None)
def sha256_of_folder(folder: str) -> str | None:
    """One sum for all names, links and bytes below a folder; None when it is empty or not all readable."""

    def stop(err: OSError) -> None:
        raise err

    lines = []
    try:
        for base, folders, files in os.walk(folder, onerror=stop):
            folders[:] = sorted(set(folders) - LEFT_BY_USE)
            for name in [*folders, *sorted(set(files) - LEFT_BY_USE)]:
                path = Path(base, name)
                link = os.readlink(path) if path.is_symlink() else ""
                if path.is_dir() and not link:
                    continue
                digest = sha256(path)
                if digest is None and not link:
                    return None
                lines.append(json.dumps([str(path.relative_to(folder)), link, digest]))
    except OSError:
        return None
    return hashlib.sha256("\n".join(lines).encode()).hexdigest() if lines else None


def below(folder: str, *more: str) -> str:
    """A folder as one entry of a map of files: its path with a slash at the end."""
    return os.path.join(folder, *more, "") if folder else ""


def tree(name: str, folder: str) -> dict[str, str]:
    """Each file below a folder; a folder that is missing or empty stays one unreadable entry."""
    base = Path(folder)
    files = sorted(path for path in base.rglob("*") if path.is_symlink() or not path.is_dir())
    return (
        {f"{name}/{path.relative_to(base)}": str(path) for path in files} if files else {name: ""}
    )


def candidate_files(folder: str) -> dict[str, str]:
    return tree("candidate", folder) if folder else {"candidate": ""}


def files_of_switch(switch: str, value: str, programs: str, runner: ModuleType) -> dict[str, str]:
    """What one switch names; the candidate's own programs are already among the files."""
    if switch in runner.FOLDER_SWITCHES and value:
        return tree(switch, value)
    if switch in runner.FILE_SWITCHES and value:
        name = f"{switch}/{os.path.basename(value)}"
        return {} if os.path.dirname(value) == programs else {name: value}
    return {switch: ""}


def tested_files(part: str, runner: ModuleType, environ: dict[str, str]) -> dict[str, str]:
    """The files a part tests or uses here, by a name that is the same on every machine ('' = not there).

    Every part on the machine tests the candidate: its programs are on PATH and its node is up, also
    for a suite that names no program.
    """
    if part.startswith("job:"):
        return {}  # builds what it tests from the commit
    programs = os.path.dirname(environ.get("RAGON_E2E_RAGON", ""))
    files = candidate_files(programs)
    for path in [path for path in files.values() if os.path.dirname(path) == programs]:
        name = os.path.basename(path)
        files[f"path/{name}"] = shutil.which(name, path=environ.get("PATH", "")) or ""
    files["venv"] = below(environ.get("VIRTUAL_ENV", ""))
    pages = {
        "browser": below(environ.get("PLAYWRIGHT_BROWSERS_PATH", "")),
        "packages": below(environ.get(PAGES, ""), "node_modules"),
    }
    if part.startswith("admin:"):
        app = os.path.dirname(environ.get("RAGON_GATE_APP", ""))
        return files | pages | (tree("app", app) if app else {"app": ""})
    if part in runner.default_names():
        files["terminal"] = below(environ.get("RUNNER_TEMP", ""), "terminal-deps")
    suite = next(suite for suite in runner.SUITES if suite.name == part)
    for switch in suite.needs:
        if switch == PAGES:
            files |= pages
        elif switch not in STATEMENTS:
            files |= files_of_switch(switch, environ.get(switch, ""), programs, runner)
    return files | dict.fromkeys(suite.makes, "")


def archive_sums(files: dict[str, str], base: Path) -> Sums:
    sums: Sums = {}
    for name, path in files.items():
        if path.endswith("/"):
            sums[name] = sha256_of_folder(str(base / path))
        else:
            sums[name] = sha256(base / path) if path else None
    return sums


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


@dataclass(frozen=True)
class Upload:
    """One file of rows, and what the name of its artifact says."""

    name: str
    attempt: int
    owner: (
        str | None
    )  # "" = the machine, job:NAME = that job, None = a file outside an artifact's folder
    rows: tuple[Row, ...]
    whole: bool

    def may_bring(self, part: str) -> bool:
        return self.owner is None or self.owner == (part if part.startswith("job:") else "")


def rows_of(path: Path) -> tuple[list[Row], bool]:
    """The rows of a file, and whether it holds nothing else; a file that cannot be read is refused."""
    try:
        text = path.read_text(encoding="utf-8")
        found = [parse(line) for line in text.splitlines()]
    except FileNotFoundError:
        return [], False
    except OSError as err:
        raise Refused(f"rows that cannot be read: {type(err).__name__}") from err
    except ValueError:
        return [], False
    rows = [row for row in found if is_row(row)]
    return rows, len(rows) == len(found) and (not text or text.endswith("\n"))


def read_uploads(files: list[Path], folder: Path | None) -> list[Upload]:
    """Every file of rows: those named, and the one of each artifact in the folder of a download."""
    paths = list(files)
    if folder:
        try:
            for artifact in sorted(folder.iterdir()):
                os.listdir(artifact)  # one that is no folder or stays shut is no missing file
                paths.append(artifact / "rows.jsonl")
        except OSError as err:
            raise Refused(f"the artifacts cannot be listed: {type(err).__name__}") from err
    uploads = []
    for path in paths:
        loose = path.name != "rows.jsonl"
        name = path.stem if loose else path.parent.name
        if not (found := ARTIFACT.fullmatch(name)):
            raise Refused(f"not the name of an artifact of rows: {name}")
        rows, whole = rows_of(path)
        owner = None if loose else f"job:{found[2]}" if found[2] else ""
        uploads.append(Upload(name, int(found[1]), owner, tuple(rows), whole))
    return uploads


def rows_that_count(uploads: list[Upload], key: tuple[str, str, str], current: int) -> list[Row]:
    """The rows under this run, commit and list whose attempt is proven.

    What a torn file held is not known: it may be a newer red of any part its job runs, so the rows that
    came from there up to that attempt prove nothing.
    """
    torn: dict[str | None, int] = {}
    good: list[Upload] = []
    for upload in uploads:
        mine = [row for row in upload.rows if row["run"] == key[0]]
        if upload.rows and not mine:
            continue  # another run's: a check started by hand finds them
        if (latest := max([upload.attempt, *(row["attempt"] for row in mine)])) > current:
            raise Refused(f"{upload.name} names attempt {latest}, and this is attempt {current}")
        if wrong := [row["part"] for row in mine if not upload.may_bring(row["part"])]:
            raise Refused(f"{upload.name} brings rows of another job's parts: {' '.join(wrong)}")
        if upload.whole and all(row["attempt"] == upload.attempt for row in mine):
            good.append(upload)
        else:
            print(
                f"{upload.name} is torn or not of its attempt: it proves nothing", file=sys.stderr
            )
            torn[upload.owner] = max(torn.get(upload.owner, 0), upload.attempt)
    return [
        row
        for upload in good
        for row in upload.rows
        if (row["run"], row["commit"], row["manifest_digest"]) == key
        and upload.attempt > torn.get(upload.owner, 0)
    ]


def newest_rows(uploads: list[Upload], key: tuple[str, str, str], current: int) -> dict[str, Row]:
    """The newest row of each part that counts; two in one attempt are refused."""
    newest: dict[str, Row] = {}
    seen: set[tuple[str, int]] = set()
    for row in rows_that_count(uploads, key, current):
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


def chosen_in(
    folder: Path, attempt: int, key: tuple[str, str, str], parts: list[str]
) -> list[str] | None:
    """What an attempt of the machine set out to run; None when that is not known."""
    try:
        value = read_json(folder / f"suite-parts-{attempt}" / "pending.json")
    except Refused:
        return None
    if (
        not isinstance(value, dict)
        or (value.get("run"), value.get("commit"), value.get("manifest_digest")) != key
        or not is_attempt(value.get("attempt"))
        or value["attempt"] != attempt
    ):
        return None
    chosen = value.get("parts")
    known = isinstance(chosen, list) and all(part in parts for part in chosen)
    return chosen if known and not repeated(chosen) else None


def run_that_counts(
    part: str,
    attempts: Iterable[int],
    folder: Path,
    key: tuple[str, str, str],
    parts: list[str],
) -> int | None:
    """The newest of the attempts in which its job started that started this part, or may have."""
    for attempt in sorted(attempts, reverse=True):
        if part.startswith("job:"):
            return attempt
        chosen = chosen_in(folder, attempt, key, parts)
        if chosen is None or part in chosen:
            return attempt
    return None


# --- the commands ---------------------------------------------------------------------------------


def select(args: argparse.Namespace) -> list[str]:
    parts, digest = read_manifest(args.manifest)
    wanted = parts if args.only is None else args.only
    if twice := repeated(wanted):
        raise Misused(f"named twice: {' '.join(twice)}")
    if unknown := [name for name in wanted if name not in parts]:
        raise Misused(f"not a part of this release check: {' '.join(unknown)}")
    uploads = read_uploads(args.rows, args.uploads)
    key = (args.run, args.commit, digest)
    newest = newest_rows(uploads, key, args.attempt)
    now = read_archives(args.archives)
    if set(newest) - set(parts):
        print("the earlier rows name unknown parts: every part runs again", file=sys.stderr)
        newest = {}
    if (
        args.uploads
    ):  # by the join's own rule; an attempt without an artifact may have run the machine
        earlier = range(1, args.attempt)
        newest = {
            part: row
            for part, row in newest.items()
            if part.startswith("job:")
            or row["attempt"] == run_that_counts(part, earlier, args.uploads, key, parts)
        }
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


def whole_list(listing: Path, what: str) -> list[dict[str, Any]]:
    """The host's own list of this run's artifacts or jobs, all its pages."""
    pages = read_json(listing)
    try:
        found = [item for page in pages for item in page[what]]
        whole = bool(pages) and all(page["total_count"] == len(found) for page in pages)
        readable = all(isinstance(item["name"], str) for item in found)
    except (KeyError, TypeError) as err:
        raise Refused(
            f"the list of this run's {what} cannot be read: {type(err).__name__}"
        ) from err
    if not whole or not readable:
        raise Refused(f"the list of this run's {what} is cut")
    entries = [json.dumps(item, sort_keys=True) for item in found]
    ids = [json.dumps(item["id"]) for item in found if "id" in item]
    if repeated(entries) or repeated(ids):
        raise Refused(f"the list of this run's {what} holds an entry twice")
    return found


def starts_of_jobs(
    listing: Path, names: dict[str, str], current: int
) -> dict[str, dict[int, bool]]:
    """The attempts in which each job (by the name the host shows) really started, and whether each ended.

    A job that is not started again stands in the newer attempt once more, with its old times and runner.
    """
    starts: dict[str, dict[int, bool]] = {owner: {} for owner in names}
    try:
        jobs = sorted(whole_list(listing, "jobs"), key=lambda job: job["run_attempt"])
        before = [
            job["name"].removesuffix(JOIN)
            for job in jobs
            if job["run_attempt"] == current and re.fullmatch(rf"(?:.* / )?{JOIN}", job["name"])
        ]
        if len(before) != 1 or not all(0 < job["run_attempt"] <= current for job in jobs):
            raise Refused(f"the list of this run's jobs does not fit attempt {current}")
        for owner, name in names.items():
            seen, listed = set(), set()
            for job in jobs:
                if not f"{job['name']} / ".startswith(f"{before[0]}{name} / "):
                    continue
                if (job["name"], job["run_attempt"]) in listed:
                    raise Refused(
                        f"the list of this run's jobs holds {job['name']} twice in attempt {job['run_attempt']}"
                    )
                listed.add((job["name"], job["run_attempt"]))
                same = (job["name"], job["started_at"], job["completed_at"], job["runner_id"])
                if job["conclusion"] == "skipped" or same in seen:
                    continue
                seen.add(same)
                ended = job["status"] == "completed" and bool(job["conclusion"])
                attempt = job["run_attempt"]
                starts[owner][attempt] = starts[owner].get(attempt, True) and ended
    except (KeyError, TypeError) as err:
        raise Refused(f"the list of this run's jobs cannot be read: {type(err).__name__}") from err
    return starts


def attempts_not_shown(
    starts: dict[str, dict[int, bool]],
    attempts: dict[str, int],
    uploads: list[Upload],
    machine: str,
) -> list[str]:
    """Where a job's own output or an artifact's name says an attempt that the host's list does not show.

    A job without any start in the list is not named here: its parts are missing anyway.
    """
    wrong = []
    for owner, attempt in attempts.items():
        shown = {
            n for part, begun in starts.items() if part.partition("[")[0] == owner for n in begun
        }
        if shown and max(shown) != attempt:
            name = owner.removeprefix("job:") or machine
            wrong.append(f"{name} ran in attempt {attempt}, the host shows attempt {max(shown)}")
    brought = {(upload.owner, upload.attempt) for upload in uploads if upload.owner is not None}
    for owner, attempt in sorted(brought):
        begun = starts.get(owner)
        if begun and attempt not in begun:
            name = owner.removeprefix("job:") or machine
            wrong.append(
                f"{name} has an artifact of attempt {attempt}, the host shows attempt {max(begun)}"
            )
    return wrong


def shown_name(part: str) -> str:
    """How the host shows the job of a part: an instance of a matrix with its values in brackets."""
    name, _, values = part.removeprefix("job:").rstrip("]").partition("[")
    shown = ", ".join(value.partition("=")[2] for value in values.split(","))
    return f"{name} ({shown})" if values else name


def refuse_cut_download(listing: Path, folder: Path) -> None:
    """The host's own list of this run's artifacts against what the download brought."""
    found = whole_list(listing, "artifacts")
    names = [item["name"] for item in found if item["name"].startswith("suite-parts-")]
    try:
        there = sorted(path.name for path in folder.iterdir())
    except OSError as err:
        raise Refused(f"the artifacts cannot be listed: {type(err).__name__}") from err
    if sorted(names) != there:
        raise Refused(
            f"rows that did not arrive whole: {' '.join(sorted(set(names) ^ set(there)))}"
        )


def attempts_of_jobs(
    parts: list[str], uploads: list[Upload], needs: str, current: int
) -> tuple[dict[str, int], list[str], str]:
    """In which attempt each producing job last ran (`job:NAME`, or "" for the machine), as it says itself.

    Also what is wrong: a job that did not succeed, or whose rows of that attempt are not among the uploads.
    And the name of the machine's job.
    """
    try:
        jobs = {
            name: (job["result"], job["outputs"].get("attempt"))
            for name, job in parse(needs).items()
        }
    except (ValueError, AttributeError, KeyError, TypeError) as err:
        raise Refused(f"NEEDS is no `needs` context: {type(err).__name__}") from err
    others = {part.partition("[")[0] for part in parts if part.startswith("job:")}
    machine = [name for name in jobs if f"job:{name}" not in others]
    if len(machine) != 1 or len(jobs) != len(others) + 1:
        raise Refused("NEEDS does not hold the machine's job and each other required check")
    attempts, wrong = {}, []
    for name, (result, attempt) in jobs.items():
        owner = "" if name in machine else f"job:{name}"
        if result != "success":
            wrong.append(f"{name} ended {result or 'without a result'}")
        elif not re.fullmatch(r"[1-9][0-9]*", str(attempt)) or int(attempt) > current:
            wrong.append(f"{name} does not say in which attempt it ran")
        elif not any(
            (upload.attempt, (upload.owner or "").partition("[")[0]) == (int(attempt), owner)
            for upload in uploads
        ):
            wrong.append(f"{name} ran in attempt {attempt} and its rows are not there")
        else:
            attempts[owner] = int(attempt)
    return attempts, wrong, machine[0]


def sums_at_the_join(
    args: argparse.Namespace, key: tuple[str, str, str], attempt: int
) -> dict[str, Sums]:
    """What each part must have tested.

    That is the archives of the release as they are now, and the machine's own tools after its last part.
    """
    path = args.uploads / f"suite-parts-{attempt}" / "final.json"
    value = read_json(path)
    if (
        not isinstance(value, dict)
        or (value.get("run"), value.get("commit"), value.get("manifest_digest")) != key
        or value.get("attempt") != attempt
        or not isinstance(value.get("archives"), dict)
        or not all(map(are_sums, value["archives"].values()))
    ):
        raise Refused(f"{path.name} holds no sums of attempt {attempt}")
    shipped = archive_sums(candidate_files(str(args.candidate)), Path("/"))
    for name, digest in list(shipped.items()):
        if name.count("/") == 1:
            shipped["path/" + name.partition("/")[2]] = digest
    app = archive_sums(tree("app", str(args.app)), Path("/"))
    now: dict[str, Sums] = {}
    for part, sums in value["archives"].items():
        tools = {name: item for name, item in sums.items() if name.partition("/")[0] not in SHIPPED}
        if part.startswith("job:"):
            now[part] = sums
        else:
            now[part] = tools | shipped | (app if part.startswith("admin:") else {})
    return now


def join(args: argparse.Namespace) -> list[Row]:
    parts, digest = read_manifest(args.manifest)
    key = (args.run, args.commit, digest)
    uploads = read_uploads(args.rows, args.uploads)
    wrong: list[str] = []
    attempts: dict[str, int] = {}
    now: dict[str, Sums] | None = None
    starts: dict[str, dict[int, bool]] = {}
    if args.uploads:
        refuse_cut_download(args.listing, args.uploads)
        attempts, wrong, machine = attempts_of_jobs(
            parts, uploads, os.environ.get("NEEDS", ""), args.attempt
        )
        names = {part: shown_name(part) for part in parts if part.startswith("job:")}
        starts = starts_of_jobs(args.jobs, names | {"": machine}, args.attempt)
        wrong += attempts_not_shown(starts, attempts, uploads, machine)
        if "" in attempts:
            now = sums_at_the_join(args, key, attempts[""])
    else:
        now = read_archives(args.archives)
    newest = newest_rows(uploads, key, args.attempt)
    if extra := sorted(set(newest) - set(parts)):
        raise Refused(f"extra parts that the list does not know: {' '.join(extra)}")
    for part in parts:
        row = newest.get(part)
        job = part.startswith("job:")
        last = attempts.get(part.partition("[")[0] if job else "")
        begun = starts.get(part if job else "", {})
        counts = run_that_counts(part, begun, args.uploads, key, parts) if args.uploads else None
        if args.uploads and counts is None:
            wrong.append(f"{part}: missing, the host shows no start of it")
        elif counts and (row is None or row["attempt"] != counts or not begun[counts]):
            wrong.append(f"{part}: missing in attempt {counts}, the last that started it")
        elif row is None:
            wrong.append(f"{part}: missing")
        elif row["result"] != "green":
            wrong.append(f"{part}: red in attempt {row['attempt']} ({row['cause']})")
        elif last is not None and row["attempt"] > last:
            wrong.append(
                f"{part}: unproven, its job last ran in attempt {last}, not {row['attempt']}"
            )
        elif now is not None and not same_files(row, now.get(part), last):
            wrong.append(f"{part}: unproven, attempt {row['attempt']} tested another archive")
    if wrong:
        raise Refused("\n".join(wrong))
    return [newest[part] for part in parts]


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
    key = read_json(folder / "key.json")
    if part not in key["parts"]:
        raise Refused(f"not a part of this release check: {part}")
    path = folder / "rows.jsonl"
    rows, whole = rows_of(path) if path.exists() else ([], True)
    if not whole:
        raise Refused("malformed rows of this attempt")
    sha256.cache_clear()
    sha256_of_folder.cache_clear()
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
    command("key", "--manifest", "--run", "--commit", "--attempt")
    command("sums", "--manifest", "--run", "--commit", "--attempt", "--archives")
    chosen = command("select", "--manifest", "--run", "--commit", "--attempt", "--archives")
    chosen.add_argument("--uploads", type=Path)
    chosen.add_argument("--rows", type=Path, action="append", default=[])
    chosen.add_argument("--only", nargs="*", action="extend", metavar="ID")
    command("outputs", "--pending")
    writer = command("record", "--folder")
    writer.add_argument("part")
    writer.add_argument("state", choices=("begin", "green", "red"))
    writer.add_argument("--cause", default="")
    joined = command("join", "--manifest", "--run", "--commit", "--attempt")
    joined.add_argument("--rows", type=Path, action="append", default=[])
    tested = joined.add_mutually_exclusive_group(required=True)
    tested.add_argument("--archives", type=Path)
    tested.add_argument(
        "--uploads", type=Path, help="the downloaded artifacts; NEEDS holds the jobs"
    )
    for flag in ("--listing", "--jobs", "--candidate", "--app"):
        joined.add_argument(flag, type=Path, help="with --uploads")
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
    if args.command in {"key", "sums"}:
        parts, digest = read_manifest(args.manifest)
        key = {"run": args.run, "commit": args.commit, "manifest_digest": digest}
        more = (
            {"parts": parts}
            if args.command == "key"
            else {"archives": read_archives(args.archives)}
        )
        return json.dumps({**key, "attempt": args.attempt, **more})
    if args.command == "select":
        chosen = select(args)
        if not args.uploads:
            return json.dumps(chosen)
        _, digest = read_manifest(args.manifest)
        key = {"run": args.run, "commit": args.commit, "manifest_digest": digest}
        return json.dumps({**key, "attempt": args.attempt, "parts": chosen})
    if args.command == "outputs":
        pending = read_json(args.pending)
        if isinstance(pending, dict):
            pending = pending.get("parts")
        if not isinstance(pending, list) or not all(isinstance(part, str) for part in pending):
            raise Refused(f"{args.pending.name} is no selection")
        found = outputs(pending, load_runner(ROOT))
        return "\n".join(f"{name}={value}" for name, value in found.items())
    if args.command == "join":
        beside = (args.listing, args.jobs, args.candidate, args.app)
        if args.uploads and (args.rows or not all(beside)):
            raise Misused(
                "--uploads goes with --listing, --jobs, --candidate and --app, and without --rows"
            )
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
