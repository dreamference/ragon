"""Offline Poppler-compatible entry points used by the desk skills."""

import argparse
import contextlib
import math
import sys
from pathlib import Path

FORMATS = {"png": "PNG", "jpeg": "JPEG", "tiff": "TIFF", "ppm": "PPM", "pgm": "PPM"}
PDF_COMMANDS = ("pdftoppm", "pdftocairo", "pdfinfo", "pdftotext")


def _positive(value: str) -> float:
    number = float(value)
    if not math.isfinite(number) or number <= 0:
        raise argparse.ArgumentTypeError("expected a positive, finite number")
    return number


def _dimension(value: str) -> int:
    number = int(value)
    if number != -1 and number <= 0:
        raise argparse.ArgumentTypeError("expected a positive number or -1")
    return number


def _parser(command: str) -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog=command, allow_abbrev=False)
    parser.add_argument("-upw", default="")
    parser.add_argument("-opw", default="")
    parser.add_argument("-f", type=int, default=1)
    parser.add_argument("-l", type=int)
    if command in {"pdftoppm", "pdftocairo"}:
        parser.add_argument("-r", type=_positive, default=150)
        for option in ("singlefile", "gray", "cropbox", "hide-annotations"):
            parser.add_argument(f"-{option}", action="store_true")
        for option in ("scale-to", "scale-to-x", "scale-to-y"):
            parser.add_argument(f"-{option}", type=_dimension, default=-1)
        formats = parser.add_mutually_exclusive_group()
        for fmt in ("png", "jpeg", "tiff"):
            formats.add_argument(f"-{fmt}", dest="fmt", action="store_const", const=fmt)
    elif command == "pdftotext":
        parser.add_argument("-layout", action="store_true")
    parser.add_argument("input")
    if command != "pdfinfo":
        parser.add_argument("output", nargs="?")
    return parser


def _pages(args, count: int) -> range:
    first = max(args.f, 1)
    last = min(args.l if args.l and args.l > 0 else count, count)
    if first > last:
        raise ValueError("Invalid page range.")
    return range(first - 1, last)


def _pdf_source(filename: str):
    return sys.stdin.buffer if filename == "-" else Path(filename)


def _dimensions(args, width: float, height: float) -> tuple[int, int]:
    if args.scale_to > 0:
        if width >= height:
            return args.scale_to, math.ceil(args.scale_to * height / width)
        return math.ceil(args.scale_to * width / height), args.scale_to
    x, y = args.scale_to_x, args.scale_to_y
    if x > 0 or y > 0:
        return (
            x if x > 0 else math.ceil(y * width / height),
            y if y > 0 else math.ceil(x * height / width),
        )
    return math.ceil(width * args.r / 72), math.ceil(height * args.r / 72)


def _output_file(input_path: str, output: str):
    if output == "-":
        return contextlib.nullcontext(sys.stdout.buffer)
    if input_path != "-":
        with contextlib.suppress(FileNotFoundError):
            if Path(input_path).samefile(output):
                raise ValueError("Input and output refer to the same file.")
    return open(output, "wb")


def _raster_file(command: str, args, index: int, count: int, ext: str):
    prefix = args.output
    if command == "pdftocairo" and prefix is None:
        if args.input == "-":
            raise ValueError("Specify an output prefix for standard input.")
        prefix = str(Path(args.input).with_suffix(""))
    if prefix in {None, "-"}:
        if command == "pdftocairo" and not args.singlefile:
            raise ValueError("Standard output requires -singlefile.")
        return contextlib.nullcontext(sys.stdout.buffer)
    suffix = "" if args.singlefile else f"-{index + 1:0{len(str(count))}d}"
    return _output_file(args.input, f"{prefix}{suffix}.{ext}")


def _render(command: str, args, document) -> None:
    if command == "pdftocairo" and not args.fmt:
        raise ValueError("Specify -png, -jpeg or -tiff.")
    fmt = args.fmt or ("pgm" if args.gray else "ppm")
    ext = {"jpeg": "jpg", "tiff": "tif"}.get(fmt, fmt)
    pages = _pages(args, len(document))
    if args.singlefile:
        pages = pages[:1]
    for index in pages:
        with contextlib.closing(document[index]) as page:
            if not args.cropbox:
                media = page.get_mediabox(fallback_ok=False)
                # PDFium clips to inherited media, but its getter only sees the leaf.
                page.set_cropbox(*(media or (-1e20, -1e20, 1e20, 1e20)))
            width, height = page.get_size()
            target = _dimensions(args, width, height)
            # PDFium renders proportionally. Resize only if the requested axes differ.
            scale = min(target[0] / width, target[1] / height)
            with contextlib.closing(
                page.render(scale=scale, grayscale=args.gray, draw_annots=not args.hide_annotations)
            ) as bitmap:
                image = bitmap.to_pil()
                if image.size != target:
                    image = image.resize(target)
                with _raster_file(command, args, index, len(document), ext) as output:
                    image.save(output, format=FORMATS[fmt])


def _info(args, document) -> None:
    metadata = document.get_metadata_dict()
    for key in (
        "Title",
        "Subject",
        "Keywords",
        "Author",
        "Creator",
        "Producer",
        "CreationDate",
        "ModDate",
    ):
        if metadata.get(key):
            value = " ".join(metadata[key].splitlines())
            print(f"{key + ':':16}{value}")
    count = len(document)
    print(f"{'Pages:':16}{count}")
    if count:
        pages = _pages(args, count)
        for index in pages if args.l is not None else pages[:1]:
            label = f"Page {index + 1:4}" if args.l is not None else "Page"
            with contextlib.closing(document[index]) as page:
                width, height = page.get_size()
                print(f"{label + ' size:':16}{width:g} x {height:g} pts")
                print(f"{label + ' rot:':16}{page.get_rotation()}")
    if args.input != "-":
        print(f"{'File size:':16}{Path(args.input).stat().st_size} bytes")
    version = document.get_version()
    if version:
        print(f"{'PDF version:':16}{version // 10}.{version % 10}")


def _text(args) -> None:
    import pdfplumber

    source = sys.stdin.buffer if args.input == "-" else args.input
    output = args.output
    if output is None:
        output = "-" if args.input == "-" else str(Path(args.input).with_suffix(".txt"))
    with pdfplumber.open(source, password=args.upw or args.opw) as pdf:
        # Before the output is opened: a refused range leaves an existing file as it was.
        pages = _pages(args, len(pdf.pages))
        with _output_file(args.input, output) as stream:
            for index in pages:
                page = pdf.pages[index]
                text = (page.extract_text(layout=args.layout) or "").rstrip()
                stream.write((f"{text}\n\n" if text else "").encode("utf-8") + b"\f")
                page.close()


def run(command: str, argv: list[str]) -> int:
    """Run a local PDF fallback without executing external commands."""
    if argv == ["-v"]:
        print(f"{command} version 24.0", file=sys.stderr)
        return 0
    import pypdfium2
    from pdfminer.pdfexceptions import PDFException

    args = _parser(command).parse_intermixed_args(argv)
    try:
        if command == "pdftotext":
            _text(args)
        else:
            source = _pdf_source(args.input)
            if args.input == "-":
                source = source.read()
            with pypdfium2.PdfDocument(source, password=args.upw or args.opw) as document:
                if command == "pdfinfo":
                    _info(args, document)
                else:
                    _render(command, args, document)
    except (OSError, ValueError, ArithmeticError, PDFException, pypdfium2.PdfiumError) as error:
        print(f"{command}: {error}", file=sys.stderr)
        return 1
    return 0
