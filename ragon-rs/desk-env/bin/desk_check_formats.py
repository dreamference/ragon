"""Desk check operations that run inside the conversion memory and time limits."""

import json
import re
import unicodedata
from contextlib import closing
from dataclasses import dataclass, field
from pathlib import Path
from typing import Final

TEXT_LIMIT: Final = 4000
PREVIEW_LIMIT: Final = 8
FINDING_LIMIT: Final = 20
ERRORS: Final = {"#REF!", "#DIV/0!", "#NAME?", "#VALUE!"}
NUMBER: Final = re.compile(r"[+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:e[+-]?[0-9]+)?", re.I)
# Only all-uppercase square brackets count as placeholders. Ordinary bracketed prose is common.
PLACEHOLDER: Final = re.compile(r"\{\{[^{}]+\}\}|\[[A-Z][A-Z_\d ]*\]|(?i:\bLorem\b)")


@dataclass
class Findings:
    """Keep the report short while still evaluating every item."""

    messages: list[str] = field(default_factory=list)
    count: int = 0

    def add(self, message: str) -> None:
        self.count += 1
        if len(self.messages) < FINDING_LIMIT:
            self.messages.append(message[:300])

    def summary(self) -> list[str]:
        if self.count > len(self.messages):
            return [*self.messages, f"{self.count - len(self.messages)} more findings."]
        return self.messages


@dataclass
class Inspection:
    """Small result passed back to the desk command."""

    findings: Findings = field(default_factory=Findings)
    facts: list[str] = field(default_factory=list)
    text: str = ""

    def append_text(self, text: str) -> None:
        remaining = TEXT_LIMIT - len(self.text)
        if remaining > 0:
            self.text += text[:remaining]


def _word(path: Path, result: Inspection) -> None:
    from docx import Document
    from docx.oxml.ns import qn
    from docx.opc.constants import RELATIONSHIP_TYPE

    document = Document(path)
    result.append_text("--- document (pagination unavailable) ---\n")
    parts = [document.part]
    parts.extend(
        rel.target_part
        for rel in document.part.rels.values()
        if rel.reltype in {RELATIONSHIP_TYPE.HEADER, RELATIONSHIP_TYPE.FOOTER}
        and not rel.is_external
    )
    heading = 0
    for part in parts:
        for index, paragraph in enumerate(part.element.iter(qn("w:p")), 1):
            # Include tables, hyperlinks, fields, headers and footers in the placeholder scan.
            text = "".join(node.text or "" for node in paragraph.iter(qn("w:t")))
            result.append_text(text + "\n")
            for match in PLACEHOLDER.finditer(text):
                result.findings.add(f"Placeholder {match[0]!r} in paragraph {index}.")
            if part is document.part:
                level = _heading_level(paragraph, document)
                if level is not None:
                    if level > heading + 1:
                        result.findings.add(
                            f"Heading level {level} follows level {heading} in paragraph {index}."
                        )
                    heading = level
        for image in part.element.iter(qn("a:blip"), "{urn:schemas-microsoft-com:vml}imagedata"):
            relationship = image.get(qn("r:embed")) or image.get(qn("r:id"))
            rel = part.rels.get(relationship)
            if rel is None or rel.is_external or rel.reltype != RELATIONSHIP_TYPE.IMAGE:
                result.findings.add("An image is linked or missing and was not embedded.")


def _heading_level(paragraph, document) -> int | None:
    from docx.oxml.ns import qn
    from docx.enum.style import WD_STYLE_TYPE

    properties = paragraph.pPr
    if properties is None:
        return None
    style = document.styles.get_by_id(properties.style, WD_STYLE_TYPE.PARAGRAPH)
    while properties is not None:
        outline = properties.find(qn("w:outlineLvl"))
        if outline is not None:
            value = int(outline.get(qn("w:val"), "9"))
            return value + 1 if 0 <= value < 9 else None
        if style is None:
            break
        properties, style = style.element.pPr, style.base_style
    return None


def _formula_syntax(formula: str) -> bool:
    from openpyxl.formula.tokenizer import Token, Tokenizer, TokenizerError

    try:
        tokens = [token for token in Tokenizer(formula).items if token.type != Token.WSPACE]
    except (TokenizerError, IndexError):
        return False
    operators = {Token.OP_IN, Token.OP_PRE}
    if not tokens or tokens[-1].type in operators | {Token.SEP}:
        return False
    depth = 0
    previous = None
    for token in tokens:
        if token.subtype == Token.OPEN:
            depth += 1
        elif token.subtype == Token.CLOSE:
            depth -= 1
            if depth < 0 or previous in operators:
                return False
        if token.type == Token.OP_IN and previous in operators | {None, Token.SEP, Token.OPEN}:
            return False
        if token.type == Token.SEP and previous in operators:
            return False
        previous = Token.OPEN if token.subtype == Token.OPEN else token.type
    return depth == 0


def _sheet(path: Path, result: Inspection, *, recalculated: bool) -> None:
    from openpyxl import load_workbook

    with closing(
        load_workbook(path, read_only=True, data_only=recalculated, keep_links=False)
    ) as book:
        if not recalculated:
            result.facts.append(f"Sheets: {len(book.sheetnames)}.")
        for sheet in book.worksheets:
            result.append_text(f"--- sheet {sheet.title} ---\n")
            # Some producers declare an inexact used range. Read rows from the sheet XML.
            sheet.reset_dimensions()
            for row in sheet.iter_rows():
                values = []
                for cell in row:
                    value = cell.value
                    if value is None:
                        continue
                    if len(result.text) < TEXT_LIMIT:
                        values.append(str(value)[:TEXT_LIMIT])
                    if cell.data_type == "e" and value in ERRORS:
                        result.findings.add(f"{sheet.title}!{cell.coordinate} shows {value}.")
                    if recalculated:
                        continue
                    if cell.data_type == "f":
                        formula = value if isinstance(value, str) else getattr(value, "text", None)
                        if formula is not None and not _formula_syntax(formula):
                            result.findings.add(
                                f"{sheet.title}!{cell.coordinate} has invalid formula syntax."
                            )
                    elif isinstance(value, str) and NUMBER.fullmatch(value.strip()):
                        result.findings.add(
                            f"{sheet.title}!{cell.coordinate} stores a number as text."
                        )
                if values:
                    result.append_text(" | ".join(values) + "\n")


def _slides(path: Path, result: Inspection) -> None:
    from pptx import Presentation

    deck = Presentation(path)
    result.facts.append(f"Slides: {len(deck.slides)}.")
    for number, slide in enumerate(deck.slides, 1):
        result.append_text(f"--- slide {number} ---\n")
        title = slide.shapes.title
        if title is None or not title.text.strip():
            result.findings.add(f"Slide {number} has no title.")
        for shape in slide.shapes:
            if shape.has_text_frame:
                result.append_text(shape.text + "\n")
        for shape in slide.placeholders:
            if shape.has_text_frame and not shape.text.strip():
                result.findings.add(f"Slide {number} has an empty placeholder ({shape.name}).")


def _pdf(path: Path, result: Inspection) -> None:
    from pypdf import PdfReader

    with path.open("rb") as stream:
        reader = PdfReader(stream)
        result.facts.append(f"Pages: {len(reader.pages)}.")
        has_text = False
        for number, page in enumerate(reader.pages, 1):
            # Once there is a text layer and the excerpt is full, avoid parsing further page streams.
            if has_text and len(result.text) >= TEXT_LIMIT:
                break
            text = page.extract_text().strip()
            has_text = has_text or bool(text)
            result.append_text(f"--- page {number} ---\n{text}\n")
        result.facts.append("Text layer: present." if has_text else "Text layer: absent.")
        for name, field in (reader.get_fields() or {}).items():
            value = field.get("/V")
            if field.get("/FT") in {"/Tx", "/Ch", "/Btn", "/Sig"} and (
                value is None or value == "/Off" or isinstance(value, str) and not value.strip()
            ):
                # Push buttons are controls without a value to fill in.
                if field.get("/FT") != "/Btn" or not int(field.get("/Ff", 0)) & (1 << 16):
                    result.findings.add(f"Form field {name!r} is empty.")


def _inspect(source: Path, mode: str, result: Inspection) -> None:
    if mode in {"xlsx", "recalculated"}:
        _sheet(source, result, recalculated=mode == "recalculated")
    else:
        {"docx": _word, "pptx": _slides, "pdf": _pdf}[mode](source, result)


def _letters(text: str) -> str:
    return "".join(
        char for char in unicodedata.normalize("NFKC", text).casefold() if char.isalnum()
    )


def _slide_overflow(page, slide, deck, number: int, result: Inspection) -> None:
    # LibreOffice's PDF coordinates start at the bottom left, unlike PowerPoint's EMUs.
    width, height = page.get_size()
    sx, sy = width / deck.slide_width, height / deck.slide_height
    with closing(page.get_textpage()) as text:
        for shape in slide.shapes:
            if not shape.has_text_frame or shape.rotation or not shape.text.strip():
                continue
            left, top = shape.left * sx, height - shape.top * sy
            right = left + shape.width * sx
            bottom = top - shape.height * sy
            # Allow for differences in font metrics at the edges of the PDF text box.
            shown = _letters(text.get_text_bounded(left - 1, bottom - 1, right + 1, top + 1))
            if any(
                _letters(paragraph.text) not in shown for paragraph in shape.text_frame.paragraphs
            ):
                result.findings.add(
                    f"Slide {number}: text in {shape.name!r} is clipped or extends beyond its box."
                )


def _preview(source: Path, pdf: Path, output: Path, mode: str, result: Inspection) -> None:
    import pypdfium2 as pdfium
    from pypdfium2 import raw

    slides = []
    deck = None
    if mode == "pptx":
        from pptx import Presentation

        deck = Presentation(source)
        slides = [
            (number, slide)
            for number, slide in enumerate(deck.slides, 1)
            if slide._element.get("show") != "0"
        ]
    with closing(pdfium.PdfDocument(pdf)) as document:
        if mode == "docx":
            result.facts.append(f"Pages: {len(document)}.")
        if mode == "pptx" and len(slides) != len(document):
            result.findings.add(
                "The rendered page count differs from the number of visible slides."
            )
        for index in range(len(document)):
            number = index + 1
            with closing(document[index]) as page:
                if mode == "docx":
                    with closing(page.get_textpage()) as text:
                        content = text.get_text_bounded().strip()
                        result.append_text(f"--- page {number} ---\n{content}\n")
                        if not content and not any(
                            page.get_objects(filter=(raw.FPDF_PAGEOBJ_IMAGE, raw.FPDF_PAGEOBJ_PATH))
                        ):
                            result.findings.add(f"Page {number} is empty.")
                if mode == "xlsx":
                    with closing(page.get_textpage()) as text:
                        if re.search(r"#{3,}", text.get_text_bounded()):
                            result.findings.add(
                                f"Printed page {number} shows ### (a column may be too narrow)."
                            )
                if deck is not None and len(slides) == len(document):
                    slide_number, slide = slides[index]
                    _slide_overflow(page, slide, deck, slide_number, result)
                if index < PREVIEW_LIMIT:
                    with closing(page.render(scale=80 / 72, draw_annots=True)) as bitmap:
                        bitmap.to_pil().save(output / f"page-{number}.png")


def worker(action: str, args: list[str]) -> int:
    """Inspect an artifact or its rendered PDF and write a compact result."""
    source, mode, report, *render = args
    result = Inspection()
    try:
        if action == "_inspect":
            _inspect(Path(source), mode, result)
        else:
            pdf, output = map(Path, render)
            _preview(Path(source), pdf, output, mode, result)
    except Exception as error:
        # The libraries use different exceptions for malformed input and missing resources.
        # The command reports a single failed stage instead of a library traceback.
        payload = {"error": str(error).split("\n", 1)[0][:300] or type(error).__name__}
    else:
        payload = {
            "findings": result.findings.summary(),
            "facts": result.facts,
            "text": result.text,
        }
    Path(report).write_text(json.dumps(payload), encoding="utf-8")
    return 0
