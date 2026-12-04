"""Shared inspection helpers for DOCX, PPTX, PDF, CSV, and XLSX desk checkers."""

from __future__ import annotations

import csv
import hashlib
import io
import math
import re
import sys
from collections.abc import Callable
from pathlib import Path
from typing import Any

import docx
import pptx
import pypdf
from PIL import Image

from tests.desk._xlsx_eval import WorkbookView

PLACEHOLDER_RE = re.compile(r"\{\{[A-Za-z0-9_.-]+\}\}")
WS_RE = re.compile(r"\s+")


def norm_ws(text: str) -> str:
    return WS_RE.sub(" ", text).strip()


def resolve_output(workdir: Path, rel_path: str) -> Path | None:
    rel = Path(rel_path)
    candidates = [
        workdir / rel,
        workdir / "output" / rel,
        workdir / "output" / "doc" / rel.name,
        workdir / "output" / "pdf" / rel.name,
        workdir / "output" / "spreadsheet" / rel.name,
        workdir / "output" / "slides" / rel.name,
    ]
    for cand in candidates:
        if cand.is_file():
            return cand
    return None


def approx_eq(actual: Any, expected: float, tol: float = 0.02) -> bool:
    if actual is None or isinstance(actual, bool):
        return False
    try:
        text = str(actual).strip().replace(",", "").replace("$", "")
        val = float(text[:-1]) if text.endswith("%") else float(text)
    except ValueError:
        return False
    return math.isclose(val, expected, abs_tol=tol)


def find_table_row(rows: list[list[Any]], key: str) -> list[Any] | None:
    needle = key.strip().lower()
    for row in rows:
        if any(needle == str(cell or "").strip().lower() for cell in row):
            return row
    for row in rows:
        if any(needle in str(cell or "").strip().lower() for cell in row):
            return row
    return None


def ensure_checklib_importable() -> None:
    """No-op marker used by standalone check.py scripts."""
    return


def contains_number(text: str, value: float | int) -> bool:
    if isinstance(value, int) or float(value).is_integer():
        ival = int(value)
        variants = {str(ival), f"{ival:,}"}
    else:
        variants = {f"{value:.2f}", f"{value:,.2f}", f"{value:g}"}
    for var in variants:
        pat = re.compile(rf"(?<![0-9.]){re.escape(var)}(?![0-9])")
        if pat.search(text):
            return True
    return False


class DocxView:
    """Extracts paragraphs, headings, tables, and page breaks from a .docx file."""

    def __init__(self, path: Path) -> None:
        self.path = path
        self.doc = docx.Document(str(path))

    @property
    def paragraphs(self) -> list[str]:
        return [norm_ws(p.text) for p in self.doc.paragraphs if norm_ws(p.text)]

    @property
    def headings(self) -> list[str]:
        out: list[str] = []
        for p in self.doc.paragraphs:
            txt = norm_ws(p.text)
            if not txt:
                continue
            style_name = (p.style.name if p.style else "").lower()
            is_bold = bool(p.runs) and all(bool(r.bold) for r in p.runs if norm_ws(r.text))
            if "heading" in style_name or "title" in style_name or (is_bold and len(txt) < 90):
                out.append(txt)
        return out

    @property
    def tables(self) -> list[list[list[str]]]:
        all_tables: list[list[list[str]]] = []
        for tbl in self.doc.tables:
            rows = [[norm_ws(cell.text) for cell in row.cells] for row in tbl.rows]
            all_tables.append(rows)
        return all_tables

    @property
    def full_text(self) -> str:
        parts = list(self.paragraphs)
        for tbl in self.tables:
            for row in tbl:
                parts.append(" | ".join(row))
        return "\n".join(parts)

    @property
    def word_count(self) -> int:
        return len(self.full_text.split())

    @property
    def page_breaks(self) -> int:
        xml_breaks = len(re.findall(r'w:br[^>]*w:type="page"', self.doc.element.xml))
        prop_breaks = sum(1 for p in self.doc.paragraphs if p.paragraph_format.page_break_before)
        return xml_breaks + prop_breaks

    def has_placeholders(self) -> bool:
        return bool(PLACEHOLDER_RE.search(self.full_text))


class PptxView:
    """Extracts slide titles, body text, speaker notes, tables, images, and charts."""

    def __init__(self, path: Path) -> None:
        self.path = path
        self.prs = pptx.Presentation(str(path))

    @property
    def slide_count(self) -> int:
        return len(self.prs.slides)

    def slide_title(self, idx: int) -> str:
        slide = self.prs.slides[idx]
        if slide.shapes.title and norm_ws(slide.shapes.title.text):
            return norm_ws(slide.shapes.title.text)
        text_shapes = [
            (int(sh.top or 0), norm_ws(sh.text_frame.text.splitlines()[0]))
            for sh in slide.shapes
            if sh.has_text_frame and norm_ws(sh.text_frame.text)
        ]
        text_shapes.sort(key=lambda item: item[0])
        return text_shapes[0][1] if text_shapes else ""

    def slide_text(self, idx: int) -> str:
        slide = self.prs.slides[idx]
        chunks: list[str] = []
        for sh in slide.shapes:
            if sh.has_text_frame:
                chunks.append(norm_ws(sh.text_frame.text))
            if sh.has_table:
                for row in sh.table.rows:
                    chunks.append(" | ".join(norm_ws(c.text) for c in row.cells))
        return "\n".join(c for c in chunks if c)

    def slide_notes(self, idx: int) -> str:
        slide = self.prs.slides[idx]
        if not slide.has_notes_slide:
            return ""
        tf = slide.notes_slide.notes_text_frame
        return norm_ws(tf.text) if tf else ""

    def slide_tables(self, idx: int) -> list[list[list[str]]]:
        slide = self.prs.slides[idx]
        return [
            [[norm_ws(c.text) for c in row.cells] for row in sh.table.rows]
            for sh in slide.shapes
            if sh.has_table
        ]

    def slide_pictures(self, idx: int) -> list[dict[str, Any]]:
        slide = self.prs.slides[idx]
        pics: list[dict[str, Any]] = []
        for sh in slide.shapes:
            if hasattr(sh, "image"):
                blob = sh.image.blob
                digest = hashlib.sha256(blob).hexdigest()
                with Image.open(io.BytesIO(blob)) as img:
                    rgb = img.convert("RGB")
                    pixels = list(rgb.getdata())
                    n_px = max(len(pixels), 1)
                    mean_rgb = (
                        sum(p[0] for p in pixels) // n_px,
                        sum(p[1] for p in pixels) // n_px,
                        sum(p[2] for p in pixels) // n_px,
                    )
                pics.append({"sha256": digest, "mean_rgb": mean_rgb, "size": len(blob)})
        return pics

    def slide_charts(self, idx: int) -> list[dict[str, Any]]:
        slide = self.prs.slides[idx]
        charts: list[dict[str, Any]] = []
        for sh in slide.shapes:
            if sh.has_chart:
                series_data = [
                    {"name": norm_ws(str(s.name or "")), "values": [float(v) for v in s.values]}
                    for s in sh.chart.series
                ]
                charts.append({"series": series_data})
        return charts

    @property
    def full_text(self) -> str:
        parts = [
            f"{self.slide_title(i)}\n{self.slide_text(i)}\n{self.slide_notes(i)}"
            for i in range(self.slide_count)
        ]
        return "\n".join(parts)


class PdfView:
    """Extracts page count, text, rotations, and AcroForm field values from a PDF."""

    def __init__(self, path: Path) -> None:
        self.path = path
        self.reader = pypdf.PdfReader(str(path))

    @property
    def page_count(self) -> int:
        return len(self.reader.pages)

    def page_text(self, idx: int) -> str:
        return norm_ws(self.reader.pages[idx].extract_text() or "")

    @property
    def full_text(self) -> str:
        return "\n".join(self.page_text(i) for i in range(self.page_count))

    @property
    def rotations(self) -> list[int]:
        return [int(p.rotation or 0) % 360 for p in self.reader.pages]

    def form_fields(self) -> dict[str, str]:
        raw_fields = self.reader.get_fields() or {}
        out: dict[str, str] = {}
        for name, field in raw_fields.items():
            val = field.get("/V", "")
            text = str(val).strip()
            if text.startswith("/"):
                text = text[1:]
            out[str(name)] = text
        return out


def read_csv_rows(path: Path) -> list[list[str]]:
    with path.open(encoding="utf-8", newline="") as handle:
        return [
            [c.strip() for c in row] for row in csv.reader(handle) if any(c.strip() for c in row)
        ]


def load_xlsx(path: Path) -> WorkbookView:
    return WorkbookView(path)


def run_checker(check_fn: Callable[[Path], list[str]], argv: list[str] | None = None) -> int:
    args = argv if argv is not None else sys.argv[1:]
    if len(args) != 1:
        sys.stderr.write("Usage: check.py <workdir>\n")
        return 2
    workdir = Path(args[0])
    if not workdir.is_dir():
        sys.stderr.write(f"Workdir does not exist: {workdir}\n")
        return 2
    errors = check_fn(workdir)
    if errors:
        for err in errors:
            sys.stderr.write(f"FAIL: {err}\n")
        return 1
    sys.stdout.write("PASS\n")
    return 0


def expect(errors: list[str], cond: bool, msg: str) -> None:
    """Record ``msg`` as a failure when ``cond`` is false."""
    if not cond:
        errors.append(msg)


def find_output(workdir: Path, name: str, errors: list[str]) -> Path | None:
    """Locate an expected output file, recording a failure when it is missing."""
    found = resolve_output(workdir, name)
    if found is None:
        errors.append(f"missing output file {name}")
    return found


def need_text(errors: list[str], text: str, needles: list[str], label: str) -> None:
    """Record a failure for every needle that does not appear in ``text``."""
    for needle in needles:
        if needle not in text:
            errors.append(f"{label}: missing {needle!r}")
