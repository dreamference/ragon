"""Deterministic PDF and AcroForm builder for desk quality-set fixtures."""

from __future__ import annotations

from pathlib import Path

import pypdf
from pypdf.generic import (
    ArrayObject,
    BooleanObject,
    DecodedStreamObject,
    DictionaryObject,
    FloatObject,
    NameObject,
    NumberObject,
    TextStringObject,
)


def _pdf_escape(text: str) -> str:
    ascii_text = text.encode("latin-1", "replace").decode("latin-1")
    return ascii_text.replace("\\", "\\\\").replace("(", "\\(").replace(")", "\\)")


def _font_dict(base_font: str) -> DictionaryObject:
    return DictionaryObject(
        {
            NameObject("/Type"): NameObject("/Font"),
            NameObject("/Subtype"): NameObject("/Type1"),
            NameObject("/BaseFont"): NameObject(f"/{base_font}"),
            NameObject("/Encoding"): NameObject("/WinAnsiEncoding"),
        }
    )


def write_text_pdf(
    path: Path,
    pages: list[list[str]],
    rotations: dict[int, int] | None = None,
) -> None:
    """Write a clean multi-page PDF with selectable Helvetica/Courier text lines."""
    path.parent.mkdir(parents=True, exist_ok=True)
    writer = pypdf.PdfWriter()
    f_regular = writer._add_object(_font_dict("Helvetica"))
    f_bold = writer._add_object(_font_dict("Helvetica-Bold"))
    f_mono = writer._add_object(_font_dict("Courier"))
    fonts = DictionaryObject(
        {
            NameObject("/F1"): f_regular,
            NameObject("/F2"): f_bold,
            NameObject("/F3"): f_mono,
        }
    )

    for page_idx, lines in enumerate(pages):
        page = writer.add_blank_page(width=612, height=792)
        page[NameObject("/Resources")] = DictionaryObject({NameObject("/Font"): fonts})
        y_pos = 740
        ops: list[str] = ["BT"]
        for line_idx, raw_line in enumerate(lines):
            if line_idx == 0:
                font_key, size, step = "/F2", 13, 20
            elif raw_line.startswith("|") or "  " in raw_line:
                font_key, size, step = "/F3", 9, 13
            else:
                font_key, size, step = "/F1", 10, 14
            ops.append(f"{font_key} {size} Tf")
            ops.append(f"1 0 0 1 48 {y_pos} Tm")
            ops.append(f"({_pdf_escape(raw_line)}) Tj")
            y_pos -= step
        ops.append("ET")
        stream = DecodedStreamObject()
        stream.set_data("\n".join(ops).encode("latin-1"))
        page[NameObject("/Contents")] = writer._add_object(stream)
        if rotations and page_idx in rotations:
            page.rotate(rotations[page_idx])

    with path.open("wb") as handle:
        writer.write(handle)


def write_acroform_pdf(
    path: Path,
    title: str,
    fields: list[tuple[str, str, str]],
) -> None:
    """Write a single-page fillable AcroForm PDF with optional pre-populated values.

    Args:
        path: Output file path.
        title: Document header drawn at the top of the page.
        fields: Sequence of (field_name, human_label, initial_value) tuples.
    """
    path.parent.mkdir(parents=True, exist_ok=True)
    writer = pypdf.PdfWriter()
    f_regular = writer._add_object(_font_dict("Helvetica"))
    f_bold = writer._add_object(_font_dict("Helvetica-Bold"))
    fonts = DictionaryObject(
        {
            NameObject("/F1"): f_regular,
            NameObject("/F2"): f_bold,
            NameObject("/Helv"): f_regular,
        }
    )

    page = writer.add_blank_page(width=612, height=792)
    page[NameObject("/Resources")] = DictionaryObject({NameObject("/Font"): fonts})

    ops: list[str] = [
        "BT",
        "/F2 14 Tf",
        "1 0 0 1 48 742 Tm",
        f"({_pdf_escape(title)}) Tj",
    ]
    annots = ArrayObject()
    acro_fields = ArrayObject()

    y_pos = 695
    for fname, label, val in fields:
        ops.append("/F1 10 Tf")
        ops.append(f"1 0 0 1 48 {y_pos + 4} Tm")
        ops.append(f"({_pdf_escape(label + ':')}) Tj")
        rect = ArrayObject(
            [
                FloatObject(220),
                FloatObject(y_pos),
                FloatObject(545),
                FloatObject(y_pos + 18),
            ]
        )
        widget = DictionaryObject(
            {
                NameObject("/Type"): NameObject("/Annot"),
                NameObject("/Subtype"): NameObject("/Widget"),
                NameObject("/FT"): NameObject("/Tx"),
                NameObject("/T"): TextStringObject(fname),
                NameObject("/V"): TextStringObject(val),
                NameObject("/DV"): TextStringObject(""),
                NameObject("/Rect"): rect,
                NameObject("/F"): NumberObject(4),
                NameObject("/P"): page.indirect_reference,
                NameObject("/DA"): TextStringObject("/Helv 10 Tf 0 g"),
            }
        )
        ref = writer._add_object(widget)
        annots.append(ref)
        acro_fields.append(ref)
        y_pos -= 34

    ops.append("ET")
    stream = DecodedStreamObject()
    stream.set_data("\n".join(ops).encode("latin-1"))
    page[NameObject("/Contents")] = writer._add_object(stream)
    page[NameObject("/Annots")] = annots

    acro_form = DictionaryObject(
        {
            NameObject("/Fields"): acro_fields,
            NameObject("/NeedAppearances"): BooleanObject(True),
            NameObject("/DR"): DictionaryObject({NameObject("/Font"): fonts}),
            NameObject("/DA"): TextStringObject("/Helv 10 Tf 0 g"),
        }
    )
    writer._root_object[NameObject("/AcroForm")] = writer._add_object(acro_form)

    with path.open("wb") as handle:
        writer.write(handle)
