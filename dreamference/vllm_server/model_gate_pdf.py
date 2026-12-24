"""A PDF's text for the model gate, read in a process of its own (RAGON_CLAUDE_API CL-49).

Copied beside `model_gate_service.py` into the gate's container, so it uses the standard library
only. The file comes from a client, so it is never read inside the gate: the gate starts this file
as `python -I model_gate_pdf.py LIBRARY`, writes the PDF to its input and reads UTF-8 text from its
output. LIBRARY is PDFium, the extractor of the local file index (`ragon-admin docs setup`), which
`ModelGate.start` copies beside the gate's state. A crash or a runaway file ends this process only.
"""

import ctypes
import sys
from pathlib import Path
from typing import Final

LIBRARY_NAME: Final[str] = "libpdfium.so"
# The limits of one document: its size, its pages, the text kept and the processor time.
SIZE_LIMIT: Final[int] = 24 << 20
PAGE_LIMIT: Final[int] = 600
TEXT_LIMIT: Final[int] = 4_000_000
CPU_LIMIT_S: Final[int] = 30
UNREADABLE: Final[int] = 3
NO_LIBRARY: Final[int] = 4
OOM_SCORE: Final[Path] = Path("/proc/self/oom_score_adj")


class ModelGatePdf:
    """PDFium's text of one document."""

    @classmethod
    def library(cls, path: str) -> ctypes.CDLL:
        """PDFium, with the types of the calls used here."""
        pdfium = ctypes.CDLL(path)
        handle, number = ctypes.c_void_p, ctypes.c_int
        for name, result, arguments in (
            ("FPDF_InitLibrary", None, []),
            ("FPDF_LoadMemDocument", handle, [ctypes.c_char_p, number, ctypes.c_char_p]),
            ("FPDF_GetPageCount", number, [handle]),
            ("FPDF_LoadPage", handle, [handle, number]),
            ("FPDF_ClosePage", None, [handle]),
            ("FPDFText_LoadPage", handle, [handle]),
            ("FPDFText_ClosePage", None, [handle]),
            ("FPDFText_CountChars", number, [handle]),
            ("FPDFText_GetText", number, [handle, number, number, handle]),
        ):
            function = getattr(pdfium, name)
            function.restype = result
            function.argtypes = arguments
        pdfium.FPDF_InitLibrary()
        return pdfium

    @classmethod
    def page_text(cls, pdfium: ctypes.CDLL, document: int, index: int) -> str:
        """One page's text; empty for a page PDFium cannot read."""
        page = pdfium.FPDF_LoadPage(document, index)
        if not page:
            return ""
        try:
            text_page = pdfium.FPDFText_LoadPage(page)
            if not text_page:
                return ""
            try:
                count = min(pdfium.FPDFText_CountChars(text_page), TEXT_LIMIT)
                if count <= 0:
                    return ""
                units = (ctypes.c_uint16 * (count + 1))()
                written = pdfium.FPDFText_GetText(text_page, 0, count, units)
                raw = bytes(units)[: max(0, written - 1) * 2]
                return raw.decode("utf-16-le", "replace").replace("\r\n", "\n").strip()
            finally:
                pdfium.FPDFText_ClosePage(text_page)
        finally:
            pdfium.FPDF_ClosePage(page)

    @classmethod
    def text(cls, library: str, data: bytes) -> str | None:
        """The document's text, its pages parted by blank lines; None when it is not readable."""
        pdfium = cls.library(library)
        document = pdfium.FPDF_LoadMemDocument(data, len(data), None)
        if not document:
            return None
        pages: list[str] = []
        size = 0
        for index in range(min(pdfium.FPDF_GetPageCount(document), PAGE_LIMIT)):
            page = cls.page_text(pdfium, document, index)
            if page:
                pages.append(page)
                size += len(page)
            if size >= TEXT_LIMIT:
                break
        return "\n\n".join(pages)[:TEXT_LIMIT]

    @classmethod
    def confine(cls) -> None:
        """Bounds the processor time, and has the kernel end this process before the gate."""
        try:
            import resource

            resource.setrlimit(resource.RLIMIT_CPU, (CPU_LIMIT_S, CPU_LIMIT_S))
            OOM_SCORE.write_text("1000", encoding="ascii")
        except (ImportError, OSError, ValueError):
            pass

    @classmethod
    def main(cls, library: str) -> int:
        """Reads a PDF from the input and writes its text; the exit code says why there is none."""
        cls.confine()
        data = sys.stdin.buffer.read(SIZE_LIMIT + 1)
        if len(data) > SIZE_LIMIT:
            return UNREADABLE
        try:
            text = cls.text(library, data)
        except (OSError, AttributeError):
            return NO_LIBRARY
        if text is None:
            return UNREADABLE
        sys.stdout.buffer.write(text.encode("utf-8", "replace"))
        return 0


if __name__ == "__main__":
    sys.exit(ModelGatePdf.main(sys.argv[1]))
