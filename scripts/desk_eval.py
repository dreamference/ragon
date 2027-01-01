#!/usr/bin/env python3
"""Evaluate the 60-task desk quality set across three independent stages.

Implements ``specs/DREAMFERENCE_RAGON_DESK_WORK.md`` §§9.2, 9.3, 10 (``P6.2``) and §14 (``Q8``):
1. **Opens:** reopens every produced deliverable in its library and runs ``ragon desk check`` /
   ``desk_check.py`` (LibreOffice conversion and 80-dpi page rendering).
2. **Correct:** runs each task's ``check.py`` outside the agent against the desk folder.
3. **Looks right:** calls the served model in a fresh stateless vision session seeing **only** the
   rendered page PNGs, ``request.md`` and the five-point rubric — never the agent's transcript or
   final answer.

Supports ``--reference-only`` (stages 1-2 on stored ``reference/`` outputs with no agent or model),
``--calibrate <grades.json>`` (enforcing ``>= 13/15`` human agreement), and Q8's uncalibrated
second-model fallback when no human grades file is supplied.
"""

from __future__ import annotations

import argparse
import base64
import contextlib
import csv
import importlib
import io
import json
import math
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass, field
from http import HTTPStatus
from pathlib import Path
from typing import Final

from PIL import Image, ImageDraw

REPO_ROOT: Final[Path] = Path(__file__).resolve().parents[1]
DEFAULT_DESK_ROOT: Final[Path] = REPO_ROOT / "tests" / "desk"
DESK_ENV_BIN: Final[Path] = REPO_ROOT / "ragon-rs" / "desk-env" / "bin"

TASK_TYPES: Final[tuple[str, ...]] = ("doc", "sheet", "slides", "pdf")
RESERVED_ENTRIES: Final[frozenset[str]] = frozenset(
    {"reference", "check.py", "request.md", "__pycache__"}
)
DESK_CHECK_SUFFIXES: Final[frozenset[str]] = frozenset({".docx", ".xlsx", ".pptx", ".pdf"})
OFFICE_CONVERT_SUFFIXES: Final[frozenset[str]] = frozenset({".docx", ".xlsx", ".pptx"})
TEXT_DELIVERABLE_SUFFIXES: Final[frozenset[str]] = frozenset({".csv", ".md"})
DELIVERABLE_SUFFIXES: Final[frozenset[str]] = DESK_CHECK_SUFFIXES | TEXT_DELIVERABLE_SUFFIXES
OUTPUT_SUBDIRS: Final[tuple[str, ...]] = ("doc", "pdf", "spreadsheet", "slides")

PASS_BAR_PERCENT: Final[int] = 70
TYPE_FLOOR_PERCENT: Final[int] = 50
PERCENT_SCALE: Final[int] = 100
CALIBRATION_COUNT: Final[int] = 15
CALIBRATION_MIN_AGREEMENT: Final[int] = 13

MAX_JUDGE_IMAGES: Final[int] = 8
PREVIEW_DPI: Final[int] = 80
PDF_POINTS_PER_INCH: Final[int] = 72
TEXT_PAGE_WIDTH_PX: Final[int] = 680
TEXT_PAGE_HEIGHT_PX: Final[int] = 880
TEXT_PAGE_MARGIN_PX: Final[int] = 36
TEXT_LINE_HEIGHT_PX: Final[int] = 16
TEXT_WRAP_CHARS: Final[int] = 92
TEXT_LINES_PER_PAGE: Final[int] = 48

DEFAULT_AGENT_TIMEOUT_S: Final[int] = 600
DEFAULT_CHECK_TIMEOUT_S: Final[int] = 120
DEFAULT_JUDGE_TIMEOUT_S: Final[int] = 120
JUDGE_MAX_TOKENS: Final[int] = 1024
MISSING_OFFICE_EXIT: Final[int] = 127
OPEN_FAILURE_EXIT: Final[int] = 2
TIMEOUT_EXIT: Final[int] = 124
USAGE_ERROR_EXIT: Final[int] = 2
MIN_CSV_COLUMNS: Final[int] = 1
INTERNAL_WORKER_MIN_ARGS: Final[int] = 4
EXEC_WORKER_MIN_ARGS: Final[int] = 2
WINDOWS_OS_NAME: Final[str] = "nt"

WEIGHT_INPUT: Final[float] = 0.25
WEIGHT_CACHED: Final[float] = 0.025
WEIGHT_OUTPUT: Final[float] = 1.0

UNCALIBRATED_FALLBACK_LABEL: Final[str] = "uncalibrated (second-model fallback)"
REFERENCE_ONLY_CALIBRATION_LABEL: Final[str] = "not applicable (reference-only)"

TEXT_ONLY_LINE: Final[str] = "Looked at as text only: LibreOffice is not installed"
VIEW_IMAGES_LINE: Final[str] = "View each image with `view_image` before answering."
PREVIEW_IMAGE_PREFIX: Final[str] = "Preview image: "
VISUAL_CHECK_FAILED: Final[str] = "visual or recalculation check failed"
COULD_NOT_OPEN_PREFIX: Final[str] = "Could not open "
OFFICE_CONVERT_ERROR: Final[str] = "LibreOffice could not convert"
DESK_WORKER_ERROR: Final[str] = "Desk worker exited with status"

OFFICE_REQUIRE: Final[str] = "require"
OFFICE_AUTO: Final[str] = "auto"
OFFICE_OFF: Final[str] = "off"
DESK_CHECK_AUTO: Final[str] = "auto"
DESK_CHECK_RAGON: Final[str] = "ragon"
DESK_CHECK_BUILTIN: Final[str] = "builtin"
MODE_HUMAN: Final[str] = "human"
MODE_SECOND_MODEL: Final[str] = "second_model"
MODE_NONE: Final[str] = "none"

EVENT_MSG_TYPE: Final[str] = "event_msg"
TOKEN_COUNT_SUBTYPE: Final[str] = "token_count"
TURN_COMPLETED_TYPE: Final[str] = "turn.completed"
ITEM_COMPLETED_TYPE: Final[str] = "item.completed"
AGENT_MESSAGE_SUBTYPE: Final[str] = "agent_message"
RESPONSE_ITEM_TYPE: Final[str] = "response_item"
MESSAGE_SUBTYPE: Final[str] = "message"
ASSISTANT_ROLE: Final[str] = "assistant"

WORKER_CHECK_OFFICE: Final[str] = "_check_office"
WORKER_EXEC: Final[str] = "_exec"
CSV_SUFFIX: Final[str] = ".csv"
XLSX_MODE: Final[str] = "xlsx"
INTERNAL_WORKER_FLAG: Final[str] = "--internal-desk-worker"
SOFFICE_BIN_ENV: Final[str] = "DESK_EVAL_SOFFICE_BIN"
INPUTS_DIR_NAME: Final[str] = "inputs"
NUL_BYTE: Final[bytes] = b"\x00"
GRADES_KEY: Final[str] = "grades"
LOOKS_RIGHT_KEY: Final[str] = "looks_right"

JOB_TAG_RE: Final[re.Pattern[str]] = re.compile(r"^[A-Za-z0-9_.:/-]{1,128}$")
THINK_BLOCK_RE: Final[re.Pattern[str]] = re.compile(r"<think>.*?</think>", re.DOTALL)
FENCE_RE: Final[re.Pattern[str]] = re.compile(r"```(?:json)?\s*(\{.*?\})\s*```", re.DOTALL)

RUBRIC_KEYS: Final[tuple[str, ...]] = (
    "no_cutoff_or_overlap",
    "readable_sizes",
    "consistent_styles",
    "tables_aligned",
    "no_placeholders",
)

RUBRIC_PROMPT: Final[str] = """You are an independent visual quality judge for office deliverables.
Inspect ONLY the rendered page images and the user request against all five rubric points:
1. no_cutoff_or_overlap: Nothing is cut off at page/slide borders or overlapping other text, shapes, or charts.
2. readable_sizes: Text sizes, margins, and element proportions are legible at normal reading scale.
3. consistent_styles: Headings, body text, spacing, colors, and page/slide hierarchy use consistent styles.
4. tables_aligned: Tables, columns, headers, and numbers are cleanly aligned with no garbled cells or ### overflow.
5. no_placeholders: No unfilled placeholders ({{...}}, [NAME], TBD, TODO, Lorem ipsum) remain visible.

Reply with a single JSON object and no other text:
{
  "criteria": {
    "no_cutoff_or_overlap": true,
    "readable_sizes": true,
    "consistent_styles": true,
    "tables_aligned": true,
    "no_placeholders": true
  },
  "pass": true,
  "reason": "brief visual explanation"
}"""

SECOND_JUDGE_RUBRIC_PROMPT: Final[
    str
] = """You are a second independent calibration reviewer auditing rendered pages.
Evaluate the rendered page images strictly against the user's request and the five visual checks:
- no_cutoff_or_overlap: zero clipped or colliding text boxes, headers, or figures;
- readable_sizes: comfortable font sizes and whitespace;
- consistent_styles: uniform typography, alignment, and visual hierarchy across pages/slides;
- tables_aligned: tidy column alignment and cell wrapping with no ### truncation;
- no_placeholders: zero leftover template tokens or dummy text.

Return ONLY valid JSON:
{
  "criteria": {
    "no_cutoff_or_overlap": true,
    "readable_sizes": true,
    "consistent_styles": true,
    "tables_aligned": true,
    "no_placeholders": true
  },
  "pass": true,
  "reason": "concise independent visual verdict"
}"""


@dataclass(frozen=True)
class DeskTask:
    """One task folder from ``tests/desk/<type>/<name>/``."""

    task_id: str
    task_type: str
    name: str
    path: Path
    request_text: str
    expected_outputs: tuple[str, ...]


@dataclass(frozen=True)
class TokenUsage:
    """Prompt, cached-prompt, and generated token counts for RBRB accounting."""

    input_tokens: int = 0
    cached_input_tokens: int = 0
    output_tokens: int = 0

    def weighted_tokens(self) -> float:
        """Compute the RBRB price-weighted token total."""
        return round(
            WEIGHT_OUTPUT * self.output_tokens
            + WEIGHT_INPUT * self.input_tokens
            + WEIGHT_CACHED * self.cached_input_tokens,
            3,
        )

    def add(self, other: TokenUsage) -> TokenUsage:
        """Return the element-wise sum of two usage records."""
        return TokenUsage(
            input_tokens=self.input_tokens + other.input_tokens,
            cached_input_tokens=self.cached_input_tokens + other.cached_input_tokens,
            output_tokens=self.output_tokens + other.output_tokens,
        )

    def to_dict(self) -> dict[str, int | float]:
        """Serialize token counts and RBRB weighted total."""
        return {
            "input_tokens": self.input_tokens,
            "cached_input_tokens": self.cached_input_tokens,
            "output_tokens": self.output_tokens,
            "weighted_tokens": self.weighted_tokens(),
        }


@dataclass(frozen=True)
class AgentRunResult:
    """Outcome of running ``ragon exec`` on a desk task."""

    returncode: int
    duration_s: float
    tokens: TokenUsage = field(default_factory=TokenUsage)
    last_message: str = ""
    timed_out: bool = False
    error: str | None = None

    def to_dict(self) -> dict[str, object]:
        """Serialize agent execution metadata (excluding transcript content from grading)."""
        return {
            "returncode": self.returncode,
            "duration_s": self.duration_s,
            "timed_out": self.timed_out,
            "error": self.error,
            "tokens": self.tokens.to_dict(),
        }


@dataclass(frozen=True)
class OpensResult:
    """Stage 1 result: library reopen, conversion check, and rendered page images."""

    passed: bool
    files_checked: tuple[str, ...]
    rendered_images: tuple[Path, ...]
    findings: tuple[str, ...] = ()
    errors: tuple[str, ...] = ()

    def to_dict(self) -> dict[str, object]:
        """Serialize Stage 1 findings and rendered image count."""
        return {
            "passed": self.passed,
            "files_checked": list(self.files_checked),
            "rendered_image_count": len(self.rendered_images),
            "findings": list(self.findings),
            "errors": list(self.errors),
        }


@dataclass(frozen=True)
class CorrectResult:
    """Stage 2 result: standalone task ``check.py`` factual verification."""

    passed: bool
    returncode: int
    stdout: str
    stderr: str

    def to_dict(self) -> dict[str, object]:
        """Serialize Stage 2 exit status and diagnostic output."""
        return {
            "passed": self.passed,
            "returncode": self.returncode,
            "stdout": self.stdout,
            "stderr": self.stderr,
        }


@dataclass(frozen=True)
class LooksRightResult:
    """Stage 3 result: fresh-session five-point visual rubric verdict."""

    passed: bool
    criteria: dict[str, bool]
    reason: str
    tokens: TokenUsage = field(default_factory=TokenUsage)
    skipped: bool = False

    def to_dict(self) -> dict[str, object]:
        """Serialize Stage 3 visual rubric verdict."""
        return {
            "passed": self.passed,
            "skipped": self.skipped,
            "criteria": dict(self.criteria),
            "reason": self.reason,
            "tokens": self.tokens.to_dict(),
        }


@dataclass(frozen=True)
class TaskEvalResult:
    """Combined three-stage evaluation record for a single desk task."""

    task_id: str
    task_type: str
    passed: bool
    opens: OpensResult
    correct: CorrectResult
    looks_right: LooksRightResult | None = None
    agent: AgentRunResult | None = None

    def to_dict(self) -> dict[str, object]:
        """Serialize per-task evaluation details for JSON reporting."""
        return {
            "task_id": self.task_id,
            "task_type": self.task_type,
            "passed": self.passed,
            "opens": self.opens.to_dict(),
            "correct": self.correct.to_dict(),
            "looks_right": self.looks_right.to_dict() if self.looks_right is not None else None,
            "agent": self.agent.to_dict() if self.agent is not None else None,
        }


@dataclass(frozen=True)
class CalibrationResult:
    """Judge calibration summary against 15 human grades or Q8 second-model fallback."""

    label: str
    mode: str
    calibrated: bool
    passed: bool
    agreed: int
    total: int
    min_required: int
    disagreements: tuple[dict[str, object], ...] = ()
    tokens: TokenUsage = field(default_factory=TokenUsage)

    def to_dict(self) -> dict[str, object]:
        """Serialize calibration metadata."""
        return {
            "label": self.label,
            "mode": self.mode,
            "calibrated": self.calibrated,
            "passed": self.passed,
            "agreed": self.agreed,
            "total": self.total,
            "min_required": self.min_required,
            "disagreements": list(self.disagreements),
            "tokens": self.tokens.to_dict(),
        }


JudgeCallable = Callable[[str, Sequence[Path]], LooksRightResult]
AgentRunnerCallable = Callable[[DeskTask, Path], AgentRunResult]


@dataclass(frozen=True)
class Stage1Options:
    """Configuration for Stage 1 reopening, conversion, and page rendering."""

    office_mode: str = OFFICE_REQUIRE
    desk_check_mode: str = DESK_CHECK_AUTO
    ragon_bin: str = "ragon"
    strict_desk_check: bool = False


@dataclass(frozen=True)
class EvalOptions:
    """Configuration for a complete ``desk_eval`` run."""

    reference_only: bool = False
    stage1: Stage1Options = field(default_factory=Stage1Options)
    host: str = ""
    ragon_bin: str = "ragon"
    job_id: str = ""
    agent_timeout_s: int = DEFAULT_AGENT_TIMEOUT_S
    human_grades: Mapping[str, bool] | None = None
    keep_workdirs: Path | None = None
    agent_runner: AgentRunnerCallable | None = None
    judge: JudgeCallable | None = None
    second_judge: JudgeCallable | None = None


def discover_tasks(
    desk_root: Path = DEFAULT_DESK_ROOT,
    *,
    types: Sequence[str] | None = None,
    task_filters: Sequence[str] | None = None,
    limit: int | None = None,
) -> list[DeskTask]:
    """Discover and filter desk tasks under ``desk_root``.

    Args:
        desk_root: Root directory containing ``doc/``, ``sheet/``, ``slides/`` and ``pdf/``.
        types: Optional subset of task types to include.
        task_filters: Optional task identifiers (``<type>/<name>`` or ``<name>``) to include.
        limit: Optional maximum number of tasks to return.

    Returns:
        Ordered list of discovered ``DeskTask`` definitions.

    Raises:
        ValueError: If an unknown task type is requested or no tasks match.
    """
    selected_types = tuple(types) if types else TASK_TYPES
    unknown = [kind for kind in selected_types if kind not in TASK_TYPES]
    if unknown:
        raise ValueError(f"Unknown desk task type(s): {', '.join(unknown)}")
    wanted = set(task_filters or ())
    tasks: list[DeskTask] = []
    for kind in TASK_TYPES:
        if kind not in selected_types:
            continue
        for check_path in sorted((desk_root / kind).glob("*/check.py")):
            task = _load_task(kind, check_path.parent)
            if wanted and task.task_id not in wanted and task.name not in wanted:
                continue
            tasks.append(task)
    if limit is not None and limit >= 0:
        tasks = tasks[:limit]
    if not tasks:
        raise ValueError(f"No desk tasks matched under {desk_root}")
    return tasks


def _load_task(task_type: str, task_dir: Path) -> DeskTask:
    request_path = task_dir / "request.md"
    request_text = request_path.read_text(encoding="utf-8").strip()
    ref_dir = task_dir / "reference"
    expected = (
        tuple(
            sorted(
                item.relative_to(ref_dir).as_posix()
                for item in ref_dir.rglob("*")
                if item.is_file()
            )
        )
        if ref_dir.is_dir()
        else ()
    )
    return DeskTask(
        task_id=f"{task_type}/{task_dir.name}",
        task_type=task_type,
        name=task_dir.name,
        path=task_dir,
        request_text=request_text,
        expected_outputs=expected,
    )


def prepare_workdir(task: DeskTask, workdir: Path, *, copy_reference: bool = False) -> set[str]:
    """Populate a fresh desk workspace with ``task`` inputs and optional ``reference/`` outputs.

    Args:
        task: Task definition to stage.
        workdir: Empty or new directory to populate.
        copy_reference: Copy ``task.path / "reference"`` into ``workdir`` for offline validation.

    Returns:
        Relative POSIX paths of initial input files staged before the agent or reference overlay.
    """
    workdir.mkdir(parents=True, exist_ok=True)
    for item in sorted(task.path.iterdir()):
        if item.name in RESERVED_ENTRIES:
            continue
        if item.name == INPUTS_DIR_NAME and item.is_dir():
            shutil.copytree(item, workdir, dirs_exist_ok=True)
        elif item.is_dir():
            shutil.copytree(item, workdir / item.name, dirs_exist_ok=True)
        else:
            shutil.copy2(item, workdir / item.name)
    initial_files = {
        path.relative_to(workdir).as_posix() for path in workdir.rglob("*") if path.is_file()
    }
    if copy_reference and (task.path / "reference").is_dir():
        shutil.copytree(task.path / "reference", workdir, dirs_exist_ok=True)
    return initial_files


def sanitize_job_id(job_id: str) -> str:
    """Validate and normalize a coordinator job tag for HTTP headers and TOML overrides.

    Args:
        job_id: Raw job identifier string.

    Returns:
        Trimmed job identifier, or ``""`` when empty.

    Raises:
        ValueError: If ``job_id`` contains characters unsafe for header or TOML injection.
    """
    cleaned = job_id.strip()
    if not cleaned:
        return ""
    if not JOB_TAG_RE.fullmatch(cleaned):
        raise ValueError(f"Invalid job id {cleaned!r}: must match {JOB_TAG_RE.pattern}")
    return cleaned


def build_ragon_exec_command(
    ragon_bin: str,
    workdir: Path,
    request_text: str,
    *,
    job_id: str = "",
) -> list[str]:
    """Construct the ``ragon exec`` command line for one desk task.

    Args:
        ragon_bin: Path or name of the ``ragon`` binary.
        workdir: Temporary desk directory where the task runs.
        request_text: Plain-language user prompt from ``request.md``.
        job_id: Optional coordinator job id for RBRB ``X-Ragon-Job`` accounting.

    Returns:
        Argument vector for ``subprocess.run``.
    """
    clean_job = sanitize_job_id(job_id)
    header_override = (
        ["-c", f'model_providers.ragon.http_headers.X-Ragon-Job="{clean_job}"'] if clean_job else []
    )
    return [
        ragon_bin,
        *header_override,
        "exec",
        "--json",
        "-s",
        "workspace-write",
        "-C",
        str(workdir),
        "--skip-git-repo-check",
        request_text,
    ]


def parse_ragon_json_stream(stream_text: str) -> tuple[TokenUsage, str]:
    """Extract cumulative token usage and the final assistant message from ``ragon exec --json``.

    Args:
        stream_text: Newline-delimited JSON event stream written by ``ragon exec --json``.

    Returns:
        Tuple of ``(TokenUsage, last_assistant_message)``.
    """
    usage = TokenUsage()
    last_message = ""
    for line in stream_text.splitlines():
        record = _loads_dict(line)
        if record is None:
            continue
        updated_usage = _extract_event_usage(record)
        if updated_usage is not None:
            usage = updated_usage
        turn_usage = _extract_turn_usage(record)
        if turn_usage is not None:
            usage = usage.add(turn_usage)
        msg = _extract_assistant_text(record)
        if msg:
            last_message = msg
    return usage, last_message


def _loads_dict(raw: str) -> dict[str, object] | None:
    stripped = raw.strip()
    if not stripped.startswith("{"):
        return None
    try:
        parsed = json.loads(stripped)
    except json.JSONDecodeError:
        return None
    return parsed if isinstance(parsed, dict) else None


def _extract_turn_usage(record: Mapping[str, object]) -> TokenUsage | None:
    """Read one turn's usage from ``ragon exec --json``, which reports it per turn."""
    if record.get("type") != TURN_COMPLETED_TYPE:
        return None
    usage = record.get("usage")
    if not isinstance(usage, Mapping):
        return None
    return TokenUsage(
        input_tokens=_as_int(usage.get("input_tokens")),
        cached_input_tokens=_as_int(usage.get("cached_input_tokens")),
        output_tokens=_as_int(usage.get("output_tokens")),
    )


def _extract_event_usage(record: Mapping[str, object]) -> TokenUsage | None:
    if record.get("type") != EVENT_MSG_TYPE:
        return None
    payload = record.get("payload")
    if not isinstance(payload, Mapping) or payload.get("type") != TOKEN_COUNT_SUBTYPE:
        return None
    info = payload.get("info")
    if not isinstance(info, Mapping):
        return None
    totals = info.get("total_token_usage")
    if not isinstance(totals, Mapping):
        return None
    return TokenUsage(
        input_tokens=_as_int(totals.get("input_tokens")),
        cached_input_tokens=_as_int(totals.get("cached_input_tokens")),
        output_tokens=_as_int(totals.get("output_tokens")),
    )


def _extract_assistant_text(record: Mapping[str, object]) -> str:
    rec_type = record.get("type")
    item = record.get("item")
    if rec_type == ITEM_COMPLETED_TYPE and isinstance(item, Mapping):
        text = item.get("text")
        return text if item.get("type") == AGENT_MESSAGE_SUBTYPE and isinstance(text, str) else ""
    payload = record.get("payload")
    if not isinstance(payload, Mapping):
        return ""
    if rec_type == EVENT_MSG_TYPE and payload.get("type") == AGENT_MESSAGE_SUBTYPE:
        message = payload.get("message")
        return message if isinstance(message, str) else ""
    if (
        rec_type == RESPONSE_ITEM_TYPE
        and payload.get("type") == MESSAGE_SUBTYPE
        and payload.get("role") == ASSISTANT_ROLE
    ):
        content = payload.get("content")
        if isinstance(content, list):
            return "".join(
                part.get("text", "")
                for part in content
                if isinstance(part, Mapping) and isinstance(part.get("text"), str)
            )
    return ""


def _as_int(value: object) -> int:
    return value if isinstance(value, int) and not isinstance(value, bool) else 0


def run_agent(
    task: DeskTask,
    workdir: Path,
    *,
    host: str,
    ragon_bin: str = "ragon",
    job_id: str = "",
    timeout_s: int = DEFAULT_AGENT_TIMEOUT_S,
) -> AgentRunResult:
    """Execute ``ragon exec`` in ``workdir`` for ``task``.

    Args:
        task: Desk task to execute.
        workdir: Prepared desk folder containing ``inputs/``.
        host: Explicit ``DREAMFERENCE_VLLM_HOST`` URL (required for unattended runs).
        ragon_bin: Path or command name for ``ragon``.
        job_id: Optional coordinator job id for RBRB tagging.
        timeout_s: Per-task wall-clock limit in seconds.

    Returns:
        ``AgentRunResult`` recording return code, duration, and token spend.

    Raises:
        ValueError: If ``host`` is empty (unattended runs must never mDNS-browse).
    """
    clean_host = host.strip()
    if not clean_host:
        raise ValueError(
            "Unattended desk_eval runs require --host or DREAMFERENCE_VLLM_HOST (AGENTS.md)."
        )
    clean_job = sanitize_job_id(job_id)
    cmd = build_ragon_exec_command(ragon_bin, workdir, task.request_text, job_id=clean_job)
    env = {**os.environ, "DREAMFERENCE_VLLM_HOST": clean_host}
    if clean_job:
        env["COORD_JOB_ID"] = clean_job
        env["DREAMFERENCE_RAGON_JOB"] = clean_job
    started = time.monotonic()
    try:
        completed = subprocess.run(
            cmd,
            cwd=str(workdir),
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout_s,
            check=False,
        )
    except subprocess.TimeoutExpired as exc:
        partial = (
            exc.stdout.decode("utf-8", "replace")
            if isinstance(exc.stdout, bytes)
            else (exc.stdout or "")
        )
        tokens, last_msg = parse_ragon_json_stream(partial)
        return AgentRunResult(
            returncode=TIMEOUT_EXIT,
            duration_s=round(time.monotonic() - started, 2),
            tokens=tokens,
            last_message=last_msg,
            timed_out=True,
            error=f"ragon exec timed out after {timeout_s}s",
        )
    except OSError as exc:
        return AgentRunResult(
            returncode=OPEN_FAILURE_EXIT,
            duration_s=round(time.monotonic() - started, 2),
            error=str(exc),
        )
    tokens, last_msg = parse_ragon_json_stream(completed.stdout)
    err = completed.stderr.strip() or None if completed.returncode != 0 else None
    return AgentRunResult(
        returncode=completed.returncode,
        duration_s=round(time.monotonic() - started, 2),
        tokens=tokens,
        last_message=last_msg,
        error=err,
    )


def resolve_deliverable(workdir: Path, rel_path: str) -> Path | None:
    """Locate an expected deliverable in ``workdir`` using ``tests/desk/_checklib.py`` rules.

    Args:
        workdir: Desk task working directory.
        rel_path: Expected relative output path.

    Returns:
        Resolved file path if present, otherwise ``None``.
    """
    rel = Path(rel_path)
    candidates = [
        workdir / rel,
        workdir / "output" / rel,
        *(workdir / "output" / subdir / rel.name for subdir in OUTPUT_SUBDIRS),
    ]
    for candidate in candidates:
        if candidate.is_file():
            return candidate
    return None


def _discover_produced_deliverables(workdir: Path, initial_files: set[str]) -> list[Path]:
    found: list[Path] = []
    for path in sorted(workdir.rglob("*")):
        if not path.is_file() or path.suffix.lower() not in DELIVERABLE_SUFFIXES:
            continue
        rel = path.relative_to(workdir)
        if rel.parts[0].startswith(".") or rel.parts[0] in {"tmp", "__pycache__"}:
            continue
        if rel.as_posix() not in initial_files:
            found.append(path)
    return found


def resolve_task_deliverables(
    task: DeskTask, workdir: Path, initial_files: set[str]
) -> tuple[list[Path], list[str]]:
    """Resolve all deliverable files to check in Stage 1 alongside any missing-file errors."""
    if task.expected_outputs:
        files: list[Path] = []
        errors: list[str] = []
        for rel_path in task.expected_outputs:
            resolved = resolve_deliverable(workdir, rel_path)
            if resolved is None:
                errors.append(f"Missing expected output: {rel_path}")
            else:
                files.append(resolved)
        return files, errors
    discovered = _discover_produced_deliverables(workdir, initial_files)
    if not discovered:
        return [], ["No deliverable files were produced in the desk folder."]
    return discovered, []


def grade_opens(
    task: DeskTask,
    workdir: Path,
    render_dir: Path,
    initial_files: set[str],
    options: Stage1Options | None = None,
) -> OpensResult:
    """Run Stage 1 (Opens): library reopen, conversion check, and page rendering.

    Args:
        task: Desk task being graded.
        workdir: Desk workspace containing produced deliverables.
        render_dir: Separate directory outside ``workdir`` where preview PNGs are rendered.
        initial_files: Initial relative input paths created before the task ran.
        options: Stage 1 conversion and checker options.

    Returns:
        ``OpensResult`` with pass status, findings, errors, and up to 8 rendered page PNGs.
    """
    cfg = options or Stage1Options()
    render_dir.mkdir(parents=True, exist_ok=True)
    deliverables, errors = resolve_task_deliverables(task, workdir, initial_files)
    checked: list[str] = []
    findings: list[str] = []
    per_file_images: list[list[Path]] = []
    for file_path in deliverables:
        checked.append(file_path.name)
        suffix = file_path.suffix.lower()
        if suffix in DESK_CHECK_SUFFIXES:
            imgs, file_findings, file_errors = _check_binary_deliverable(file_path, render_dir, cfg)
        else:
            imgs, file_findings, file_errors = _check_text_deliverable(
                file_path, render_dir, cfg.office_mode
            )
        findings.extend(file_findings)
        errors.extend(file_errors)
        if imgs:
            per_file_images.append(imgs)
    selected = _select_balanced_images(per_file_images, MAX_JUDGE_IMAGES)
    return OpensResult(
        passed=bool(checked) and not errors,
        files_checked=tuple(checked),
        rendered_images=tuple(selected),
        findings=tuple(findings),
        errors=tuple(errors),
    )


def _select_balanced_images(groups: Sequence[Sequence[Path]], limit: int) -> list[Path]:
    """Select up to ``limit`` images guaranteeing every deliverable's early pages appear."""
    if not groups:
        return []
    picked: set[tuple[int, int]] = set()
    max_pages = max(len(group) for group in groups)
    for page_idx in range(max_pages):
        for group_idx, group in enumerate(groups):
            if len(picked) >= limit:
                break
            if page_idx < len(group):
                picked.add((group_idx, page_idx))
    return [groups[g_idx][p_idx] for g_idx, p_idx in sorted(picked)]


def _use_ragon_desk_check(cfg: Stage1Options) -> bool:
    if cfg.desk_check_mode == DESK_CHECK_RAGON:
        return True
    if cfg.desk_check_mode == DESK_CHECK_BUILTIN:
        return False
    codex_home = Path(os.environ.get("CODEX_HOME") or (Path.home() / ".ragon"))
    desk_tool = codex_home / "desk" / "bin" / "desk_tool.py"
    return desk_tool.is_file() and shutil.which(cfg.ragon_bin) is not None


def _check_binary_deliverable(
    file_path: Path, render_dir: Path, cfg: Stage1Options
) -> tuple[list[Path], list[str], list[str]]:
    if _use_ragon_desk_check(cfg):
        proc = subprocess.run(
            [cfg.ragon_bin, "desk", "check", str(file_path)],
            cwd=str(render_dir),
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=DEFAULT_CHECK_TIMEOUT_S,
            check=False,
        )
        rc, stdout, stderr = proc.returncode, proc.stdout, proc.stderr
    else:
        rc, stdout, stderr = _run_builtin_desk_check(file_path, render_dir, cfg.office_mode)
    return _interpret_desk_check(file_path, rc, stdout, stderr, cfg)


def _run_builtin_desk_check(
    file_path: Path, render_dir: Path, office_mode: str
) -> tuple[int, str, str]:
    if str(DESK_ENV_BIN) not in sys.path:
        sys.path.insert(0, str(DESK_ENV_BIN))
    desk_check_mod = importlib.import_module("desk_check")
    lock_root = render_dir / ".desk-lock-root"
    lock_root.mkdir(parents=True, exist_ok=True)
    (lock_root / ".conversion.lock").touch()
    script_path = str(Path(__file__).resolve())

    def worker_command(*args: str) -> list[str]:
        return [
            sys.executable,
            script_path,
            INTERNAL_WORKER_FLAG,
            str(lock_root),
            office_mode,
            *args,
        ]

    out_buf = io.StringIO()
    err_buf = io.StringIO()
    previous_cwd = Path.cwd()
    try:
        os.chdir(render_dir)
        with contextlib.redirect_stdout(out_buf), contextlib.redirect_stderr(err_buf):
            rc = int(
                desk_check_mod.check(
                    [str(file_path)],
                    root=lock_root,
                    worker_command=worker_command,
                    docs_command=None,
                )
            )
    finally:
        os.chdir(previous_cwd)
    return rc, out_buf.getvalue(), err_buf.getvalue()


def _interpret_desk_check(
    file_path: Path,
    returncode: int,
    stdout: str,
    stderr: str,
    cfg: Stage1Options,
) -> tuple[list[Path], list[str], list[str]]:
    lines = stdout.splitlines()
    first = lines[0].strip() if lines else ""
    findings = [line[2:] for line in lines if line.startswith("- ")]
    images = _parse_preview_images(lines)
    errors: list[str] = []
    if returncode == OPEN_FAILURE_EXIT or first.startswith(COULD_NOT_OPEN_PREFIX):
        detail = first or stderr.strip() or f"exit {returncode}"
        errors.append(f"{file_path.name}: {detail}")
        return images, findings, errors
    if VISUAL_CHECK_FAILED in first or any(
        item.startswith((OFFICE_CONVERT_ERROR, DESK_WORKER_ERROR)) for item in findings
    ):
        errors.append(f"{file_path.name}: {first or '; '.join(findings)}")
    if (
        first == TEXT_ONLY_LINE
        and cfg.office_mode == OFFICE_REQUIRE
        and file_path.suffix.lower() in OFFICE_CONVERT_SUFFIXES
    ):
        errors.append(f"{file_path.name}: LibreOffice is required for conversion check.")
    if cfg.strict_desk_check and returncode != 0 and not errors:
        errors.append(f"{file_path.name}: desk check findings: {'; '.join(findings)}")
    return images, findings, errors


def _parse_preview_images(lines: Sequence[str]) -> list[Path]:
    if VIEW_IMAGES_LINE not in lines:
        return []
    end_idx = lines.index(VIEW_IMAGES_LINE)
    paths: list[Path] = []
    for raw in reversed(lines[:end_idx]):
        if not raw.strip():
            break
        candidate = (
            json.loads(raw.removeprefix(PREVIEW_IMAGE_PREFIX))
            if raw.startswith(PREVIEW_IMAGE_PREFIX)
            else raw
        )
        img_path = Path(str(candidate))
        if img_path.is_file():
            paths.append(img_path)
    paths.reverse()
    return paths


def _check_text_deliverable(
    file_path: Path, render_dir: Path, office_mode: str
) -> tuple[list[Path], list[str], list[str]]:
    text, text_err = _read_text_deliverable(file_path)
    if text_err is not None:
        return [], [], [text_err]
    display_lines: list[str]
    if file_path.suffix.lower() == CSV_SUFFIX:
        csv_lines, csv_err = _validate_csv_text(file_path.name, text)
        if csv_err is not None:
            return [], [], [csv_err]
        display_lines = csv_lines
    else:
        display_lines = text.splitlines()
    out_dir = render_dir / "tmp" / "check" / file_path.name / "rendered"
    out_dir.mkdir(parents=True, exist_ok=True)
    if office_mode != OFFICE_OFF:
        office_imgs, office_err = _convert_text_with_office(file_path, out_dir, office_mode)
        if office_err is not None:
            return [], [], [office_err]
        if office_imgs:
            return office_imgs, [], []
    return _render_text_pages_pil(display_lines, out_dir), [], []


def _read_text_deliverable(file_path: Path) -> tuple[str, str | None]:
    try:
        raw_bytes = file_path.read_bytes()
        if NUL_BYTE in raw_bytes:
            return "", f"{file_path.name}: binary NUL byte found in text deliverable."
        text = raw_bytes.decode("utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        return "", f"{file_path.name}: could not read UTF-8 text ({exc})."
    if not text.strip():
        return "", f"{file_path.name}: deliverable is empty."
    return text, None


def _validate_csv_text(filename: str, text: str) -> tuple[list[str], str | None]:
    try:
        rows = [row for row in csv.reader(io.StringIO(text)) if any(cell.strip() for cell in row)]
    except csv.Error as exc:
        return [], f"{filename}: invalid CSV syntax ({exc})."
    if not rows or len(rows[0]) < MIN_CSV_COLUMNS:
        return [], f"{filename}: CSV has no populated rows."
    formatted = [" | ".join(cell.strip() for cell in row) for row in rows]
    return formatted, None


def _convert_text_with_office(
    file_path: Path, out_dir: Path, office_mode: str
) -> tuple[list[Path], str | None]:
    soffice = _find_soffice()
    if soffice is None:
        if office_mode == OFFICE_REQUIRE:
            return [], f"{file_path.name}: LibreOffice is required for conversion check."
        return [], None
    with tempfile.TemporaryDirectory(prefix="desk-eval-office-") as scratch:
        scratch_path = Path(scratch)
        pdf_dir = scratch_path / "pdf"
        pdf_dir.mkdir()
        rc = _run_soffice_headless(
            soffice, scratch_path / "profile", ["pdf", "--outdir", str(pdf_dir), str(file_path)]
        )
        pdf_path = pdf_dir / f"{file_path.stem}.pdf"
        if rc != 0 or not pdf_path.is_file() or pdf_path.stat().st_size == 0:
            return [], f"{file_path.name}: LibreOffice could not convert the file to PDF."
        return _render_pdf_pages(pdf_path, out_dir), None


def _render_pdf_pages(pdf_path: Path, out_dir: Path) -> list[Path]:
    pdfium = importlib.import_module("pypdfium2")
    rendered: list[Path] = []
    with contextlib.closing(pdfium.PdfDocument(pdf_path)) as doc:
        page_total = min(len(doc), MAX_JUDGE_IMAGES)
        for idx in range(page_total):
            target = out_dir / f"page-{idx + 1}.png"
            _render_single_pdf_page(doc, idx, target)
            rendered.append(target)
    return rendered


def _render_single_pdf_page(doc: object, idx: int, target: Path) -> None:
    scale = PREVIEW_DPI / PDF_POINTS_PER_INCH
    page = doc[idx]  # type: ignore[index]
    with (
        contextlib.closing(page),
        contextlib.closing(page.render(scale=scale, draw_annots=True)) as bitmap,
    ):
        bitmap.to_pil().save(target)


def _render_text_pages_pil(lines: Sequence[str], out_dir: Path) -> list[Path]:
    wrapped: list[str] = []
    for raw in lines:
        expanded = raw.expandtabs(4)
        if not expanded:
            wrapped.append("")
            continue
        for start in range(0, len(expanded), TEXT_WRAP_CHARS):
            wrapped.append(expanded[start : start + TEXT_WRAP_CHARS])
    if not wrapped:
        wrapped = [""]
    total_pages = min(MAX_JUDGE_IMAGES, math.ceil(len(wrapped) / TEXT_LINES_PER_PAGE))
    images: list[Path] = []
    for page_idx in range(total_pages):
        chunk = wrapped[page_idx * TEXT_LINES_PER_PAGE : (page_idx + 1) * TEXT_LINES_PER_PAGE]
        canvas = Image.new("RGB", (TEXT_PAGE_WIDTH_PX, TEXT_PAGE_HEIGHT_PX), color=(255, 255, 255))
        draw = ImageDraw.Draw(canvas)
        y_pos = TEXT_PAGE_MARGIN_PX
        for line in chunk:
            draw.text((TEXT_PAGE_MARGIN_PX, y_pos), line, fill=(20, 20, 20))
            y_pos += TEXT_LINE_HEIGHT_PX
        target = out_dir / f"page-{page_idx + 1}.png"
        canvas.save(target)
        images.append(target)
    return images


def _find_soffice() -> Path | None:
    if SOFFICE_BIN_ENV in os.environ:
        configured = os.environ[SOFFICE_BIN_ENV].strip()
        if not configured:
            return None
        candidate = Path(configured)
        return candidate if candidate.is_file() and os.access(candidate, os.X_OK) else None
    if str(DESK_ENV_BIN) not in sys.path:
        sys.path.insert(0, str(DESK_ENV_BIN))
    desk_tool_mod = importlib.import_module("desk_tool")
    found = desk_tool_mod.office_command()
    return Path(found) if isinstance(found, Path) else None


def _run_soffice_headless(
    soffice: Path, profile_dir: Path, convert_args: Sequence[str], *, recalculate: bool = False
) -> int:
    if str(DESK_ENV_BIN) not in sys.path:
        sys.path.insert(0, str(DESK_ENV_BIN))
    desk_limits_mod = importlib.import_module("desk_limits")
    desk_tool_mod = importlib.import_module("desk_tool")
    user_dir = profile_dir / "user"
    user_dir.mkdir(parents=True, exist_ok=True)
    profile_xml = (
        desk_tool_mod.OFFICE_PROFILE.replace(
            "</oor:items>", desk_tool_mod.CALC_RECALC + "</oor:items>"
        )
        if recalculate
        else desk_tool_mod.OFFICE_PROFILE
    )
    (user_dir / "registrymodifications.xcu").write_text(profile_xml, encoding="utf-8")
    scope = desk_limits_mod.scope_for(desk_limits_mod.GIB, desk_limits_mod.CONVERSION_SECONDS)
    cmd = [
        *scope,
        str(soffice),
        f"-env:UserInstallation={profile_dir.as_uri()}",
        "--headless",
        "--convert-to",
        *convert_args,
    ]
    return int(
        subprocess.run(
            cmd,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            env={**os.environ, "MAX_CONCURRENCY": "1"},
            timeout=desk_limits_mod.CONVERSION_SECONDS,
            check=False,
        ).returncode
    )


def _internal_desk_worker(argv: Sequence[str]) -> int:
    """Entry point invoked by ``_run_builtin_desk_check`` subprocess stages."""
    if len(argv) < INTERNAL_WORKER_MIN_ARGS:
        return OPEN_FAILURE_EXIT
    lock_root, office_mode, action = Path(argv[0]), argv[1], argv[2]
    rest = list(argv[3:])
    if str(DESK_ENV_BIN) not in sys.path:
        sys.path.insert(0, str(DESK_ENV_BIN))
    if action == WORKER_CHECK_OFFICE:
        return _worker_check_office(lock_root, office_mode, rest)
    desk_formats_mod = importlib.import_module("desk_check_formats")
    cap = int(rest[0])
    if cap and os.name == WINDOWS_OS_NAME:
        # Windows has no RLIMIT_AS: the shim's job object caps the worker, as in desk_tool.py.
        importlib.import_module("desk_windows").enter_job(cap)
    elif cap:
        importlib.import_module("desk_limits").apply_address_limit(cap)
    if action == WORKER_EXEC:
        return (
            OPEN_FAILURE_EXIT
            if len(rest) < EXEC_WORKER_MIN_ARGS
            else int(subprocess.run(rest[1:], check=False).returncode)
        )
    return int(desk_formats_mod.worker(action, rest[1:]))


def _worker_check_office(lock_root: Path, office_mode: str, rest: Sequence[str]) -> int:
    soffice = None if office_mode == OFFICE_OFF else _find_soffice()
    if soffice is None:
        return MISSING_OFFICE_EXIT
    desk_limits_mod = importlib.import_module("desk_limits")
    mode = rest[0]
    conv_tail = rest[2:] if list(rest[1:2]) == ["--convert-to"] else rest[1:]
    with (
        desk_limits_mod.conversion_lock(lock_root / ".conversion.lock"),
        tempfile.TemporaryDirectory(prefix="desk-worker-office-") as prof,
    ):
        return _run_soffice_headless(
            soffice, Path(prof) / "profile", conv_tail, recalculate=(mode == XLSX_MODE)
        )


def grade_correct(task: DeskTask, workdir: Path) -> CorrectResult:
    """Run Stage 2 (Correct): execute ``task/check.py`` outside the agent.

    Args:
        task: Desk task whose factual checker is run.
        workdir: Desk workspace containing the produced files.

    Returns:
        ``CorrectResult`` capturing return code, stdout, and stderr.
    """
    env = {
        **os.environ,
        "PYTHONPATH": str(REPO_ROOT),
        "PYTHONDONTWRITEBYTECODE": "1",
    }
    try:
        completed = subprocess.run(
            [sys.executable, str(task.path / "check.py"), str(workdir)],
            cwd=str(workdir.parent),
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=DEFAULT_CHECK_TIMEOUT_S,
            check=False,
        )
    except subprocess.TimeoutExpired:
        return CorrectResult(
            passed=False,
            returncode=TIMEOUT_EXIT,
            stdout="",
            stderr=f"check.py timed out after {DEFAULT_CHECK_TIMEOUT_S}s",
        )
    return CorrectResult(
        passed=completed.returncode == 0,
        returncode=completed.returncode,
        stdout=completed.stdout.strip(),
        stderr=completed.stderr.strip(),
    )


def build_judge_messages(
    request_text: str,
    image_paths: Sequence[Path],
    *,
    rubric_prompt: str = RUBRIC_PROMPT,
) -> list[dict[str, object]]:
    """Construct fresh-session OpenAI vision messages isolated from any agent output.

    Notice by signature: neither ``AgentRunResult``, agent transcripts, ``workdir``, nor
    ``check.py`` output can be passed here; only ``request_text``, ``image_paths``, and the rubric.

    Args:
        request_text: Task prompt from ``request.md``.
        image_paths: Rendered page PNG files from Stage 1.
        rubric_prompt: System prompt defining the five-point visual rubric.

    Returns:
        List of ``system`` and ``user`` message dicts for ``/v1/chat/completions``.
    """
    user_content: list[dict[str, object]] = [
        {
            "type": "text",
            "text": f"User request:\n{request_text.strip()}\n\nRendered deliverable pages ({len(image_paths)}):",
        }
    ]
    for path in image_paths[:MAX_JUDGE_IMAGES]:
        encoded = base64.b64encode(path.read_bytes()).decode("ascii")
        user_content.append(
            {
                "type": "image_url",
                "image_url": {"url": f"data:image/png;base64,{encoded}"},
            }
        )
    return [
        {"role": "system", "content": rubric_prompt},
        {"role": "user", "content": user_content},
    ]


def parse_judge_verdict(raw_content: str, tokens: TokenUsage | None = None) -> LooksRightResult:
    """Parse a five-point JSON verdict returned by the visual rubric judge.

    Args:
        raw_content: Raw assistant message content from ``/v1/chat/completions``.
        tokens: Optional token usage reported by the model server.

    Returns:
        ``LooksRightResult``; fails closed if JSON or any required rubric key is malformed/false.
    """
    usage = tokens or TokenUsage()
    cleaned = THINK_BLOCK_RE.sub("", raw_content).strip()
    fence_match = FENCE_RE.search(cleaned)
    candidate = fence_match.group(1) if fence_match else _extract_json_braces(cleaned)
    try:
        parsed = json.loads(candidate)
    except json.JSONDecodeError as exc:
        return LooksRightResult(
            passed=False,
            criteria=dict.fromkeys(RUBRIC_KEYS, False),
            reason=f"Judge returned invalid JSON: {exc}",
            tokens=usage,
        )
    if not isinstance(parsed, Mapping):
        return LooksRightResult(
            passed=False,
            criteria=dict.fromkeys(RUBRIC_KEYS, False),
            reason="Judge response was not a JSON object.",
            tokens=usage,
        )
    raw_criteria = parsed.get("criteria")
    criteria_map = raw_criteria if isinstance(raw_criteria, Mapping) else parsed
    criteria = {key: criteria_map.get(key) is True for key in RUBRIC_KEYS}
    overall_flag = parsed.get("pass")
    explicit_pass = overall_flag is True if overall_flag is not None else True
    reason_val = parsed.get("reason")
    reason = str(reason_val).strip() if isinstance(reason_val, str) else ""
    return LooksRightResult(
        passed=all(criteria.values()) and explicit_pass,
        criteria=criteria,
        reason=reason
        or (
            "Passed all five rubric checks." if all(criteria.values()) else "Failed visual rubric."
        ),
        tokens=usage,
    )


def _extract_json_braces(text: str) -> str:
    start = text.find("{")
    end = text.rfind("}")
    if start != -1 and end > start:
        return text[start : end + 1]
    return text


class OpenAIVisionJudge:
    """Stateless fresh-session OpenAI-compatible vision judge over HTTP."""

    def __init__(
        self,
        host: str,
        *,
        model: str | None = None,
        rubric_prompt: str = RUBRIC_PROMPT,
        job_id: str = "",
        timeout_s: int = DEFAULT_JUDGE_TIMEOUT_S,
    ) -> None:
        """Initialize a fresh-session HTTP rubric judge.

        Args:
            host: Base URL of the model server (e.g. ``http://127.0.0.1:8000``).
            model: Optional served model ID; resolved from ``/v1/models`` on first call when omitted.
            rubric_prompt: Five-point rubric system prompt.
            job_id: Optional coordinator job id sent in ``X-Ragon-Job``.
            timeout_s: Per-request HTTP timeout in seconds.
        """
        clean_host = host.strip().rstrip("/")
        if not clean_host:
            raise ValueError("OpenAIVisionJudge requires a non-empty model server host URL.")
        self._host = clean_host
        self._model = model.strip() if model else None
        self._rubric_prompt = rubric_prompt
        self._job_id = sanitize_job_id(job_id)
        self._timeout_s = timeout_s

    def _resolve_model(self) -> str:
        if self._model:
            return self._model
        req = urllib.request.Request(f"{self._host}/v1/models", method="GET")
        with urllib.request.urlopen(req, timeout=self._timeout_s) as resp:
            payload = json.loads(resp.read().decode("utf-8"))
        data = payload.get("data") if isinstance(payload, Mapping) else None
        if not isinstance(data, list) or not data or not isinstance(data[0], Mapping):
            raise RuntimeError(f"Model server {self._host}/v1/models returned no served model.")
        model_id = str(data[0].get("id") or "").strip()
        if not model_id:
            raise RuntimeError(f"Model server {self._host}/v1/models returned an empty model id.")
        self._model = model_id
        return model_id

    def __call__(self, request_text: str, image_paths: Sequence[Path]) -> LooksRightResult:
        """Judge ``image_paths`` in a fresh stateless ``/v1/chat/completions`` call."""
        try:
            model_id = self._resolve_model()
            body = json.dumps(
                {
                    "model": model_id,
                    "messages": build_judge_messages(
                        request_text, image_paths, rubric_prompt=self._rubric_prompt
                    ),
                    "temperature": 0.0,
                    "max_tokens": JUDGE_MAX_TOKENS,
                }
            ).encode("utf-8")
            headers = {"Content-Type": "application/json"}
            if self._job_id:
                headers["X-Ragon-Job"] = self._job_id
            req = urllib.request.Request(
                f"{self._host}/v1/chat/completions", data=body, headers=headers, method="POST"
            )
            with urllib.request.urlopen(req, timeout=self._timeout_s) as resp:
                if resp.status != HTTPStatus.OK:
                    raise RuntimeError(f"HTTP {resp.status}")
                response_json = json.loads(resp.read().decode("utf-8"))
        except (OSError, urllib.error.URLError, RuntimeError, ValueError) as exc:
            return LooksRightResult(
                passed=False,
                criteria=dict.fromkeys(RUBRIC_KEYS, False),
                reason=f"Judge request failed: {exc}",
            )
        return _parse_chat_completion(response_json)


def _parse_chat_completion(payload: object) -> LooksRightResult:
    if not isinstance(payload, Mapping):
        return LooksRightResult(
            passed=False,
            criteria=dict.fromkeys(RUBRIC_KEYS, False),
            reason="Chat completion response was not a JSON object.",
        )
    usage_raw = payload.get("usage")
    tokens = (
        TokenUsage(
            input_tokens=_as_int(usage_raw.get("prompt_tokens")),
            output_tokens=_as_int(usage_raw.get("completion_tokens")),
        )
        if isinstance(usage_raw, Mapping)
        else TokenUsage()
    )
    choices = payload.get("choices")
    if not isinstance(choices, list) or not choices or not isinstance(choices[0], Mapping):
        return LooksRightResult(
            passed=False,
            criteria=dict.fromkeys(RUBRIC_KEYS, False),
            reason="Chat completion response contained no choices.",
            tokens=tokens,
        )
    message = choices[0].get("message")
    content = message.get("content") if isinstance(message, Mapping) else ""
    return parse_judge_verdict(str(content or ""), tokens=tokens)


def grade_looks_right(
    request_text: str,
    rendered_images: Sequence[Path],
    judge: JudgeCallable,
) -> LooksRightResult:
    """Run Stage 3 (Looks right) using ``judge`` on ``request_text`` and ``rendered_images`` alone.

    Args:
        request_text: Plain-language request read from ``task/request.md``.
        rendered_images: Rendered page PNGs produced by Stage 1.
        judge: Stateless judge callable seeing only ``(request_text, rendered_images)``.

    Returns:
        ``LooksRightResult`` verdict.
    """
    if not rendered_images:
        return LooksRightResult(
            passed=False,
            criteria=dict.fromkeys(RUBRIC_KEYS, False),
            reason="No rendered page images available from Stage 1.",
            skipped=True,
        )
    return judge(request_text, tuple(rendered_images[:MAX_JUDGE_IMAGES]))


def load_human_grades(
    grades_path: Path, *, expected_count: int = CALIBRATION_COUNT
) -> dict[str, bool]:
    """Load and validate owner calibration verdicts from ``grades_path``.

    Accepts either ``{"grades": {"doc/01_...": true, ...}}``, a top-level mapping
    ``{"doc/01_...": true, ...}``, or a list of ``{"task": "doc/01_...", "pass": true}`` entries.

    Args:
        grades_path: Path to the JSON file holding human calibration grades.
        expected_count: Expected number of graded calibration tasks (default 15 per §9.2).

    Returns:
        Mapping from ``task_id`` to boolean human ``looks_right`` verdict.

    Raises:
        ValueError: If malformed or count differs from ``expected_count``.
    """
    raw = json.loads(grades_path.read_text(encoding="utf-8"))
    source = raw.get(GRADES_KEY) if isinstance(raw, Mapping) and GRADES_KEY in raw else raw
    parsed: dict[str, bool] = {}
    if isinstance(source, Mapping):
        for key, value in source.items():
            parsed[str(key).strip()] = _coerce_grade_bool(key, value)
    elif isinstance(source, list):
        for item in source:
            if not isinstance(item, Mapping):
                raise ValueError("Each calibration grade entry must be an object.")
            task_key = str(item.get("task") or item.get("task_id") or "").strip()
            if not task_key:
                raise ValueError("Calibration grade entry is missing 'task' / 'task_id'.")
            verdict_raw = (
                item[LOOKS_RIGHT_KEY]
                if LOOKS_RIGHT_KEY in item
                else item.get("pass", item.get("grade"))
            )
            parsed[task_key] = _coerce_grade_bool(task_key, verdict_raw)
    else:
        raise ValueError("Calibration file must be a JSON object or list.")
    if len(parsed) != expected_count:
        raise ValueError(
            f"Calibration requires {expected_count} human-graded tasks (§9.2), got {len(parsed)}."
        )
    return parsed


def _coerce_grade_bool(task_key: object, value: object) -> bool:
    if isinstance(value, bool):
        return value
    if isinstance(value, str) and value.strip().lower() in {"pass", "true", "yes"}:
        return True
    if isinstance(value, str) and value.strip().lower() in {"fail", "false", "no"}:
        return False
    if isinstance(value, Mapping):
        for field_name in ("looks_right", "pass", "grade"):
            if field_name in value:
                return _coerce_grade_bool(task_key, value[field_name])
    raise ValueError(f"Invalid calibration verdict for {task_key!r}: {value!r}")


def select_calibration_tasks(
    tasks: Sequence[DeskTask], count: int = CALIBRATION_COUNT
) -> list[DeskTask]:
    """Deterministically pick a stratified subset of ``count`` tasks across ``TASK_TYPES``."""
    buckets: dict[str, list[DeskTask]] = {kind: [] for kind in TASK_TYPES}
    for task in tasks:
        buckets.setdefault(task.task_type, []).append(task)
    selected: list[DeskTask] = []
    idx = 0
    while len(selected) < min(count, len(tasks)):
        progressed = False
        for kind in TASK_TYPES:
            group = buckets.get(kind, [])
            if idx < len(group) and len(selected) < count:
                selected.append(group[idx])
                progressed = True
        if not progressed:
            break
        idx += 1
    return selected


def check_human_calibration(
    verdicts_by_task: Mapping[str, bool],
    human_grades: Mapping[str, bool],
    *,
    min_agreement: int = CALIBRATION_MIN_AGREEMENT,
) -> CalibrationResult:
    """Compare primary judge ``looks_right`` verdicts against human calibration grades (§9.2).

    Args:
        verdicts_by_task: Primary judge boolean verdicts keyed by ``task_id`` (or task ``name``).
        human_grades: Human grades keyed by ``task_id``.
        min_agreement: Minimum required agreements (13 of 15 per §9.2).

    Returns:
        ``CalibrationResult`` enforcing ``agreed >= min_agreement``.

    Raises:
        ValueError: If any task in ``human_grades`` is missing a primary judge verdict.
    """
    agreed = 0
    disagreements: list[dict[str, object]] = []
    for task_key, human_pass in human_grades.items():
        if task_key not in verdicts_by_task:
            raise ValueError(f"Missing judge verdict for calibrated task {task_key!r}.")
        judge_pass = verdicts_by_task[task_key]
        if judge_pass == human_pass:
            agreed += 1
        else:
            disagreements.append({"task_id": task_key, "human": human_pass, "judge": judge_pass})
    total = len(human_grades)
    passed = agreed >= min_agreement
    label = (
        f"calibrated ({agreed}/{total} owner agreement)"
        if passed
        else f"failed ({agreed}/{total} owner agreement, need >= {min_agreement}/{total})"
    )
    return CalibrationResult(
        label=label,
        mode=MODE_HUMAN,
        calibrated=passed,
        passed=passed,
        agreed=agreed,
        total=total,
        min_required=min_agreement,
        disagreements=tuple(disagreements),
    )


def run_second_model_calibration(
    tasks: Sequence[DeskTask],
    results_by_id: Mapping[str, TaskEvalResult],
    second_judge: JudgeCallable,
    *,
    count: int = CALIBRATION_COUNT,
) -> CalibrationResult:
    """Run Q8's second-model calibration fallback and label the run uncalibrated.

    Args:
        tasks: Evaluated task definitions.
        results_by_id: Completed per-task evaluation results with rendered images.
        second_judge: Independent fresh-session judge callable for the second pass.
        count: Number of calibration tasks to audit (15 per §9.2 / Q8).

    Returns:
        ``CalibrationResult`` whose ``label`` is ``"uncalibrated (second-model fallback)"``.
    """
    chosen = select_calibration_tasks(tasks, count=count)
    agreed = 0
    disagreements: list[dict[str, object]] = []
    extra_tokens = TokenUsage()
    for task in chosen:
        task_res = results_by_id[task.task_id]
        first_pass = bool(task_res.looks_right and task_res.looks_right.passed)
        second_res = grade_looks_right(
            task.request_text, task_res.opens.rendered_images, second_judge
        )
        extra_tokens = extra_tokens.add(second_res.tokens)
        if first_pass == second_res.passed:
            agreed += 1
        else:
            disagreements.append(
                {
                    "task_id": task.task_id,
                    "primary_judge": first_pass,
                    "second_judge": second_res.passed,
                }
            )
    total = len(chosen)
    required = (
        CALIBRATION_MIN_AGREEMENT
        if total == CALIBRATION_COUNT
        else math.ceil(total * CALIBRATION_MIN_AGREEMENT / CALIBRATION_COUNT)
    )
    return CalibrationResult(
        label=UNCALIBRATED_FALLBACK_LABEL,
        mode=MODE_SECOND_MODEL,
        calibrated=False,
        passed=agreed >= required,
        agreed=agreed,
        total=total,
        min_required=required,
        disagreements=tuple(disagreements),
        tokens=extra_tokens,
    )


def evaluate_tasks(tasks: Sequence[DeskTask], options: EvalOptions) -> dict[str, object]:
    """Run the desk evaluation pipeline across ``tasks`` and return the full report dict.

    Args:
        tasks: Tasks to evaluate.
        options: Execution, grading, and calibration configuration.

    Returns:
        Structured JSON-serializable report dictionary.
    """
    judge, second_judge = _resolve_judges(options)
    runner = options.agent_runner or _default_agent_runner(options)
    with tempfile.TemporaryDirectory(prefix="ragon-desk-eval-") as scratch_str:
        base_dir = options.keep_workdirs or Path(scratch_str)
        base_dir.mkdir(parents=True, exist_ok=True)
        results = [_evaluate_single_task(task, base_dir, options, runner, judge) for task in tasks]
        calibration = _resolve_calibration(tasks, results, options, second_judge)
        return summarize_results(results, calibration, reference_only=options.reference_only)


def _resolve_judges(options: EvalOptions) -> tuple[JudgeCallable | None, JudgeCallable | None]:
    if options.reference_only:
        return None, None
    primary = options.judge or OpenAIVisionJudge(options.host, job_id=options.job_id)
    if options.human_grades is not None:
        return primary, None
    secondary = options.second_judge or OpenAIVisionJudge(
        options.host,
        rubric_prompt=SECOND_JUDGE_RUBRIC_PROMPT,
        job_id=options.job_id,
    )
    return primary, secondary


def _default_agent_runner(options: EvalOptions) -> AgentRunnerCallable | None:
    if options.reference_only:
        return None

    def _invoke(task: DeskTask, workdir: Path) -> AgentRunResult:
        return run_agent(
            task,
            workdir,
            host=options.host,
            ragon_bin=options.ragon_bin,
            job_id=options.job_id,
            timeout_s=options.agent_timeout_s,
        )

    return _invoke


def _evaluate_single_task(
    task: DeskTask,
    base_dir: Path,
    options: EvalOptions,
    runner: AgentRunnerCallable | None,
    judge: JudgeCallable | None,
) -> TaskEvalResult:
    slug = task.task_id.replace("/", "__")
    task_root = base_dir / slug
    workdir = task_root / "desk"
    render_dir = task_root / "render"
    if task_root.exists():
        shutil.rmtree(task_root)
    initial_files = prepare_workdir(task, workdir, copy_reference=options.reference_only)
    agent_res = runner(task, workdir) if runner is not None else None
    opens_res = grade_opens(task, workdir, render_dir, initial_files, options.stage1)
    correct_res = grade_correct(task, workdir)
    if options.reference_only or judge is None:
        return TaskEvalResult(
            task_id=task.task_id,
            task_type=task.task_type,
            passed=opens_res.passed and correct_res.passed,
            opens=opens_res,
            correct=correct_res,
            looks_right=None,
            agent=agent_res,
        )
    # Stage 3 receives ONLY task.request_text (from request.md) and Stage 1's rendered PNGs.
    looks_res = grade_looks_right(task.request_text, opens_res.rendered_images, judge)
    return TaskEvalResult(
        task_id=task.task_id,
        task_type=task.task_type,
        passed=opens_res.passed and correct_res.passed and looks_res.passed,
        opens=opens_res,
        correct=correct_res,
        looks_right=looks_res,
        agent=agent_res,
    )


def _resolve_calibration(
    tasks: Sequence[DeskTask],
    results: Sequence[TaskEvalResult],
    options: EvalOptions,
    second_judge: JudgeCallable | None,
) -> CalibrationResult:
    if options.reference_only:
        return CalibrationResult(
            label=REFERENCE_ONLY_CALIBRATION_LABEL,
            mode=MODE_NONE,
            calibrated=False,
            passed=True,
            agreed=0,
            total=0,
            min_required=0,
        )
    if options.human_grades is not None:
        verdicts: dict[str, bool] = {}
        for item in results:
            verdict = bool(item.looks_right and item.looks_right.passed)
            verdicts[item.task_id] = verdict
            verdicts.setdefault(item.task_id.split("/", 1)[-1], verdict)
        return check_human_calibration(verdicts, options.human_grades)
    assert second_judge is not None
    by_id = {item.task_id: item for item in results}
    return run_second_model_calibration(tasks, by_id, second_judge)


def summarize_results(
    results: Sequence[TaskEvalResult],
    calibration: CalibrationResult,
    *,
    reference_only: bool = False,
) -> dict[str, object]:
    """Compute overall 70% bar, per-type 50% floor flags, token totals, and release status.

    Args:
        results: Per-task three-stage evaluation results.
        calibration: Calibration summary (human grades, Q8 fallback, or reference-only).
        reference_only: Whether Stage 3 and agent execution were skipped.

    Returns:
        Complete JSON-serializable evaluation report dictionary.
    """
    overall = _aggregate_group(results)
    total = _as_int(overall["total"])
    passed = _as_int(overall["passed"])
    meets_bar = total > 0 and (passed * PERCENT_SCALE >= PASS_BAR_PERCENT * total)
    by_type: dict[str, dict[str, object]] = {}
    disclosures: list[str] = []
    for kind in TASK_TYPES:
        subset = [item for item in results if item.task_type == kind]
        stats = _aggregate_group(subset)
        k_total = _as_int(stats["total"])
        k_passed = _as_int(stats["passed"])
        below_floor = k_total > 0 and (k_passed * PERCENT_SCALE < TYPE_FLOOR_PERCENT * k_total)
        stats["below_floor"] = below_floor
        by_type[kind] = stats
        if below_floor:
            disclosures.append(kind)
    gate_passed = meets_bar and (reference_only or calibration.passed)
    release_status = "reference_check" if reference_only else ("full" if gate_passed else "preview")
    agent_tokens, judge_tokens = _sum_tokens(results, calibration)
    return {
        "mode": "reference_only" if reference_only else "live",
        "calibration": calibration.label,
        "calibration_detail": calibration.to_dict(),
        "meets_bar": meets_bar,
        "gate_passed": gate_passed,
        "release_status": release_status,
        "pass_bar_percent": PASS_BAR_PERCENT,
        "type_floor_percent": TYPE_FLOOR_PERCENT,
        "release_notes_disclosures": disclosures,
        "overall": overall,
        "by_type": by_type,
        "ragon_tokens": agent_tokens.to_dict(),
        "judge_tokens": judge_tokens.to_dict(),
        "tasks": [item.to_dict() for item in results],
    }


def _aggregate_group(items: Sequence[TaskEvalResult]) -> dict[str, object]:
    total = len(items)
    passed = sum(1 for item in items if item.passed)
    opens_ok = sum(1 for item in items if item.opens.passed)
    correct_ok = sum(1 for item in items if item.correct.passed)
    looks_ok = sum(1 for item in items if item.looks_right is not None and item.looks_right.passed)
    rate = round(passed / total, 4) if total else 0.0
    pct = round(PERCENT_SCALE * passed / total, 1) if total else 0.0
    return {
        "total": total,
        "passed": passed,
        "pass_rate": rate,
        "pass_percent": pct,
        "opens_passed": opens_ok,
        "correct_passed": correct_ok,
        "looks_right_passed": looks_ok,
    }


def _sum_tokens(
    results: Sequence[TaskEvalResult], calibration: CalibrationResult
) -> tuple[TokenUsage, TokenUsage]:
    agent_total = TokenUsage()
    judge_total = calibration.tokens
    for item in results:
        if item.agent is not None:
            agent_total = agent_total.add(item.agent.tokens)
        if item.looks_right is not None:
            judge_total = judge_total.add(item.looks_right.tokens)
    return agent_total, judge_total


def render_markdown_summary(report: Mapping[str, object]) -> str:
    """Format an evaluation report dictionary as a concise Markdown summary."""
    overall = report["overall"]
    assert isinstance(overall, Mapping)
    by_type = report["by_type"]
    assert isinstance(by_type, Mapping)
    disclosures = report["release_notes_disclosures"]
    assert isinstance(disclosures, list)
    ragon_tokens = report["ragon_tokens"]
    assert isinstance(ragon_tokens, Mapping)
    judge_tokens = report["judge_tokens"]
    assert isinstance(judge_tokens, Mapping)

    overall_line = (
        f"- **Overall:** `{overall['passed']}/{overall['total']}` "
        f"(`{overall['pass_percent']}%`, bar `{report['pass_bar_percent']}%`)"
    )
    ragon_line = (
        f"- **Ragon tokens (generated / weighted):** "
        f"`{ragon_tokens['output_tokens']}` / `{ragon_tokens['weighted_tokens']}`"
    )
    judge_line = (
        f"- **Judge tokens (generated / weighted):** "
        f"`{judge_tokens['output_tokens']}` / `{judge_tokens['weighted_tokens']}`"
    )
    lines = [
        "# Desk Work Evaluation Summary",
        "",
        f"- **Mode:** `{report['mode']}`",
        overall_line,
        f"- **Release status:** `{report['release_status']}` (`gate_passed={report['gate_passed']}`)",
        f"- **Calibration:** `{report['calibration']}`",
        ragon_line,
        judge_line,
        "",
        "| Type | Passed | Total | Rate | Opens | Correct | Looks right | Below 50% floor |",
        "|---|---:|---:|---:|---:|---:|---:|---|",
    ]
    for kind in TASK_TYPES:
        row = by_type.get(kind)
        if not isinstance(row, Mapping):
            continue
        flag = "YES (disclose)" if row.get("below_floor") else "no"
        lines.append(
            f"| `{kind}` | {row['passed']} | {row['total']} | {row['pass_percent']}% "
            f"| {row['opens_passed']} | {row['correct_passed']} | {row['looks_right_passed']} | {flag} |"
        )
    if disclosures:
        joined = ", ".join(f"`{name}`" for name in disclosures)
        lines.extend(
            ["", f"> **Release-notes disclosure (§9.3):** type(s) below 50% floor: {joined}."]
        )
    return "\n".join(lines) + "\n"


def build_parser() -> argparse.ArgumentParser:
    """Build the command-line parser for ``scripts/desk_eval.py``."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0] if __doc__ else "")
    parser.add_argument("--desk-root", type=Path, default=DEFAULT_DESK_ROOT)
    parser.add_argument("--type", dest="types", action="append", choices=TASK_TYPES)
    parser.add_argument("--task", dest="tasks", action="append")
    parser.add_argument("--limit", type=int)
    parser.add_argument(
        "--reference-only",
        action="store_true",
        help="Run Stages 1 and 2 against stored reference/ outputs with no agent or model.",
    )
    parser.add_argument(
        "--office",
        choices=(OFFICE_REQUIRE, OFFICE_AUTO, OFFICE_OFF),
        default=None,
        help="LibreOffice conversion policy (default: require in live mode, auto in --reference-only).",
    )
    parser.add_argument(
        "--no-office",
        action="store_true",
        help="Shorthand for --office off (library reopen and check.py without LibreOffice).",
    )
    parser.add_argument(
        "--desk-check",
        choices=(DESK_CHECK_AUTO, DESK_CHECK_RAGON, DESK_CHECK_BUILTIN),
        default=DESK_CHECK_AUTO,
    )
    parser.add_argument("--strict-desk-check", action="store_true")
    parser.add_argument("--host", default=os.environ.get("DREAMFERENCE_VLLM_HOST", ""))
    parser.add_argument("--ragon", default="ragon")
    parser.add_argument("--job-id", default=os.environ.get("COORD_JOB_ID", ""))
    parser.add_argument("--timeout", type=int, default=DEFAULT_AGENT_TIMEOUT_S)
    parser.add_argument("--judge-host", default="")
    parser.add_argument("--judge-model", default="")
    parser.add_argument("--calibrate", type=Path, help="JSON file of 15 human calibration grades.")
    parser.add_argument("--second-judge-host", default="")
    parser.add_argument("--second-judge-model", default="")
    parser.add_argument("--keep-workdirs", type=Path)
    parser.add_argument("--json-out", type=Path)
    parser.add_argument("--markdown-out", type=Path)
    parser.add_argument("--json", action="store_true", help="Write JSON report to stdout.")
    return parser


def _build_cli_options(args: argparse.Namespace) -> EvalOptions:
    office_mode = (
        OFFICE_OFF
        if args.no_office
        else (args.office or (OFFICE_AUTO if args.reference_only else OFFICE_REQUIRE))
    )
    stage1 = Stage1Options(
        office_mode=office_mode,
        desk_check_mode=args.desk_check,
        ragon_bin=args.ragon,
        strict_desk_check=bool(args.strict_desk_check),
    )
    human_grades = load_human_grades(args.calibrate) if args.calibrate is not None else None
    judge: JudgeCallable | None = None
    second_judge: JudgeCallable | None = None
    if not args.reference_only:
        clean_host = str(args.host or "").strip()
        if not clean_host:
            raise ValueError(
                "Live desk_eval runs require --host or DREAMFERENCE_VLLM_HOST (AGENTS.md)."
            )
        j_host = str(args.judge_host or clean_host).strip()
        judge = OpenAIVisionJudge(
            j_host,
            model=args.judge_model or None,
            job_id=args.job_id,
        )
        if human_grades is None:
            sj_host = str(args.second_judge_host or j_host).strip()
            second_judge = OpenAIVisionJudge(
                sj_host,
                model=args.second_judge_model or None,
                rubric_prompt=SECOND_JUDGE_RUBRIC_PROMPT,
                job_id=args.job_id,
            )
    return EvalOptions(
        reference_only=bool(args.reference_only),
        stage1=stage1,
        host=str(args.host or ""),
        ragon_bin=str(args.ragon),
        job_id=str(args.job_id or ""),
        agent_timeout_s=int(args.timeout),
        human_grades=human_grades,
        keep_workdirs=args.keep_workdirs,
        judge=judge,
        second_judge=second_judge,
    )


def _write_outputs(report: Mapping[str, object], args: argparse.Namespace) -> None:
    markdown = render_markdown_summary(report)
    serialized = json.dumps(report, indent=2) + "\n"
    if args.json_out is not None:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(serialized, encoding="utf-8")
    if args.markdown_out is not None:
        args.markdown_out.parent.mkdir(parents=True, exist_ok=True)
        args.markdown_out.write_text(markdown, encoding="utf-8")
    sys.stdout.write(serialized if args.json else markdown)


def main(argv: Sequence[str] | None = None) -> int:
    """CLI entry point for ``scripts/desk_eval.py``.

    Args:
        argv: Command-line arguments (defaults to ``sys.argv[1:]``).

    Returns:
        Exit status: ``0`` when the gate/reference check passes, ``1`` when below bar or failed,
        ``2`` on configuration/usage error.
    """
    raw_args = list(sys.argv[1:] if argv is None else argv)
    if raw_args[:1] == [INTERNAL_WORKER_FLAG]:
        return _internal_desk_worker(raw_args[1:])
    try:
        args = build_parser().parse_args(raw_args)
        tasks = discover_tasks(
            args.desk_root, types=args.types, task_filters=args.tasks, limit=args.limit
        )
        options = _build_cli_options(args)
        report = evaluate_tasks(tasks, options)
    except ValueError as exc:
        sys.stderr.write(f"Error: {exc}\n")
        return USAGE_ERROR_EXIT
    _write_outputs(report, args)
    if args.reference_only:
        overall = report["overall"]
        assert isinstance(overall, Mapping)
        return 0 if overall["passed"] == overall["total"] else 1
    return 0 if report["gate_passed"] is True else 1


if __name__ == "__main__":
    raise SystemExit(main())
