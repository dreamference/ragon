"""Orchestrate the report and the bounded workers for `ragon desk check`."""

import json
import os
import shutil
import subprocess
import tempfile
from pathlib import Path
from typing import Final

from desk_check_formats import TEXT_LIMIT
from desk_limits import (
    CONVERSION_SECONDS,
    GIB,
    conversion_lock,
    handle_termination,
    run_conversion,
    scope_for,
)

FILE_TYPES: Final = {"docx", "xlsx", "pptx", "pdf"}
TEXT_ONLY: Final = "Looked at as text only: LibreOffice is not installed"
VIEW_IMAGES: Final = "View each image with `view_image` before answering."
EXTRACT_JSON_LIMIT: Final = 1024 * 1024
LINE_BREAKS: Final = ("\n", "\r")
WINDOWS_NAME: Final = "nt"
WINDOWS: Final = os.name == WINDOWS_NAME
# Without this prefix Windows refuses a path of 260 characters or more.
EXTENDED_PREFIX: Final = "\\\\?\\"
MAX_PATH: Final = 260


class CheckError(Exception):
    """A check stage could not be completed."""


def _extended(path: Path) -> Path:
    """The form of an absolute path that Windows accepts at any length."""
    text = str(path)
    if not WINDOWS or text.startswith(EXTENDED_PREFIX):
        return path
    # The path is absolute already; `..` is not resolved behind the prefix.
    text = os.path.normpath(text)
    if text.startswith("\\\\"):
        return Path(f"{EXTENDED_PREFIX}UNC\\{text[2:]}")
    return Path(EXTENDED_PREFIX + text)


def _ordinary(path: Path) -> Path:
    """An extended path as people and other programs write it."""
    text = str(path)
    if text.startswith(f"{EXTENDED_PREFIX}UNC\\"):
        return Path("\\\\" + text[len(EXTENDED_PREFIX) + 4 :])
    return Path(text.removeprefix(EXTENDED_PREFIX))


def _stage(
    command, root: Path, scratch: Path, source: Path, mode: str, action: str, *args: Path
) -> dict:
    report = scratch / f"{action}-{mode}.json"
    with handle_termination(), conversion_lock(root / ".conversion.lock") as lock_fd:
        scope = scope_for(GIB, CONVERSION_SECONDS)
        cap = "0" if scope else str(GIB)
        status = run_conversion(
            [*scope, *command(action, cap, str(source), mode, str(report), *map(str, args))],
            {**os.environ, "OPENBLAS_NUM_THREADS": "1", "OMP_NUM_THREADS": "1"},
            lock_fd=lock_fd,
        )
    if status != 0 or not report.is_file():
        raise CheckError(f"Desk worker exited with status {status}.")
    data = json.loads(report.read_text(encoding="utf-8"))
    if "error" in data:
        raise CheckError(data["error"])
    return data


def _office(command, source: Path, mode: str, target: str, output: Path) -> Path | None:
    output.mkdir()
    status = subprocess.run(
        [
            *command("_check_office", mode),
            "--convert-to",
            target,
            "--outdir",
            str(output),
            str(source),
        ],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        # Calc's export workers otherwise reserve thread stacks for all host cores.
        env={**os.environ, "MAX_CONCURRENCY": "1"},
        check=False,
    ).returncode
    if status == 127:
        return None
    converted = output / f"{source.stem}.{target.split(':', 1)[0]}"
    if status or not converted.is_file() or converted.stat().st_size == 0:
        raise CheckError(
            f"LibreOffice could not convert the file to {target.split(':', 1)[0].upper()}."
        )
    return converted


def _extract(command: Path | None, source: Path) -> str | None:
    if command is None:
        return None
    # The extractor may exceed its character target for the first page. Only read the excerpt.
    try:
        with tempfile.TemporaryFile() as output:
            status = subprocess.run(
                [str(command), "extract", str(source), "--max-chars", str(TEXT_LIMIT), "--json"],
                stdin=subprocess.DEVNULL,
                stdout=output,
                stderr=subprocess.DEVNULL,
                timeout=CONVERSION_SECONDS,
                check=False,
            ).returncode
            if status == 0:
                if output.tell() > EXTRACT_JSON_LIMIT:
                    return None
                output.seek(0)
                units = []
                for unit in json.load(output)["pages"]:
                    location = f"page {unit['page']}" if unit["page"] else unit.get("location")
                    if not location or not isinstance(unit["text"], str):
                        return None
                    units.append(f"--- {location} ---\n{unit['text']}")
                return "\n".join(units)[:TEXT_LIMIT]
    except (OSError, subprocess.TimeoutExpired, ValueError, KeyError, TypeError):
        pass
    return None


def _publish(source: Path, rendered: Path) -> list[Path]:
    images = sorted(rendered.glob("page-*.png"))
    if not images:
        return []
    # The folder of a long name, under the task folder, passes Windows' limit.
    directory = _extended(Path.cwd())
    for component in ("tmp", "check", source.name):
        directory /= component
        if directory.is_symlink() or getattr(directory, "is_junction", lambda: False)():
            raise CheckError("The preview directory contains a symbolic link or junction.")
        directory.mkdir(exist_ok=True)
    # A unique run directory keeps concurrent checks and earlier reports independently usable.
    run = Path(tempfile.mkdtemp(prefix="run-", dir=directory))
    try:
        # What is printed stays the ordinary path: Work looks for it under the task folder.
        return [_ordinary(Path(shutil.move(image, run / image.name))) for image in images]
    except OSError:
        shutil.rmtree(run, ignore_errors=True)
        raise


def _report(
    first: str, facts: list[str], findings: list[str], excerpt: str, images: list[Path]
) -> None:
    print(first)
    for fact in facts:
        print(fact)
    for finding in findings:
        print(f"- {finding}")
    if excerpt.strip():
        print(f"\nText excerpt\n{excerpt[:TEXT_LIMIT].rstrip()}")
    if images:
        print()
        for image in images:
            path = str(image)
            # Work reads one preview per line. JSON preserves line breaks in the path.
            if any(break_char in path for break_char in LINE_BREAKS):
                path = f"Preview image: {json.dumps(path)}"
            print(path)
        print(VIEW_IMAGES)


def _prepare_preview(
    command, root: Path, scratch: Path, source: Path, mode: str, inspected: dict
) -> tuple[Path | None, Path]:
    if mode == "pdf":
        return source, source
    text_source = source
    if mode == "xlsx":
        updated = _office(command, source, mode, "xlsx:Calc MS Excel 2007 XML", scratch / "calc")
        if updated is None:
            inspected["facts"].append(
                "Formula syntax checked. Formula results and printed column widths are unknown."
            )
            return None, source
        recalculated = _stage(command, root, scratch, updated, "recalculated", "_inspect")
        findings = inspected["findings"]
        findings.extend(item for item in recalculated["findings"] if item not in findings)
        inspected["text"] = recalculated["text"]
        inspected["facts"].append("Formulas recalculated with LibreOffice.")
        text_source = updated
    return _office(command, text_source, mode, "pdf", scratch / "pdf"), text_source


def _reachable(source: Path) -> Path:
    """The file as named, extended only where its ordinary path is too long to open."""
    # Windows counts UTF-16 code units: a character beyond the basic plane takes two.
    units = len(str(source).encode("utf-16-le", "surrogatepass")) // 2
    return _extended(source) if units >= MAX_PATH else source


def _refusal(source: Path, mode: str, report_name: str) -> str | None:
    """Why the file cannot be checked: its format, or what the filesystem answered."""
    unsupported = "Could not open the file. Desk check supports DOCX, XLSX, PPTX and PDF files."
    if mode not in FILE_TYPES:
        return unsupported
    try:
        source.stat()
    except OSError as error:
        return f"Could not open {report_name}: {error.strerror}."
    return None if source.is_file() else unsupported


def check(args: list[str], *, root: Path, worker_command, docs_command: Path | None) -> int:
    """Reopen a file, check its content and optionally render its pages."""
    source = Path(args[0]).absolute()
    mode = source.suffix.lower().removeprefix(".")
    # Work reads measured facts after the single-line opening record.
    report_name = source.name.replace("\r", r"\r").replace("\n", r"\n")
    source = _reachable(source)
    refusal = _refusal(source, mode, report_name)
    if refusal:
        print(refusal)
        return 2
    if len(args) > 1:
        docs_command = Path(args[1]).absolute()
    with tempfile.TemporaryDirectory(prefix="ragon-desk-check-") as directory:
        scratch = Path(directory)
        try:
            inspected = _stage(worker_command, root, scratch, source, mode, "_inspect")
        except (CheckError, OSError) as error:
            print(f"Could not open {report_name}: {error}")
            return 2
        facts = inspected["facts"]
        findings = inspected["findings"]
        text_source = source
        images = []
        first = f"Opened {report_name}."
        try:
            pdf, text_source = _prepare_preview(
                worker_command, root, scratch, source, mode, inspected
            )
            if pdf is not None:
                rendered = scratch / "rendered"
                rendered.mkdir()
                preview = _stage(
                    worker_command, root, scratch, source, mode, "_preview", pdf, rendered
                )
                facts.extend(preview["facts"])
                findings.extend(preview["findings"])
                images = _publish(source, rendered)
                if mode == "docx":
                    text_source = pdf
                    inspected["text"] = preview["text"]
            else:
                first = TEXT_ONLY
                if mode == "docx":
                    facts.append(
                        "Page count and empty pages are unavailable without a rendered document."
                    )
                elif mode == "pptx":
                    facts.append("Text overflow is unavailable without rendered slides.")
        except (CheckError, OSError) as error:
            first = f"Opened {report_name}, but the visual or recalculation check failed."
            findings.append(str(error))
        extracted = _extract(docs_command, text_source)
        if extracted is None:
            facts.append(
                "Text extracted with the desk library because ragon-docs output was unavailable."
            )
            excerpt = inspected["text"]
        else:
            excerpt = extracted
        _report(first, facts, findings, excerpt, images)
        return int(bool(findings))
