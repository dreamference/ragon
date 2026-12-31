"""Reject Windows programs that depend on an unbundled Visual C++ runtime."""

import argparse
import gzip
import mmap
import shutil
import struct
import sys
import tempfile
from pathlib import Path
from typing import Final

CRT_PREFIXES: Final = ("vcruntime", "msvcp")


def pe_imports(path: Path) -> list[str]:
    """Read the DLL names from the ordinary and delay-load PE import tables."""
    with path.open("rb") as source, mmap.mmap(source.fileno(), 0, access=mmap.ACCESS_READ) as data:
        if data[:2] != b"MZ":
            raise ValueError("missing DOS signature")
        pe_offset, = struct.unpack_from("<I", data, 0x3C)
        if data[pe_offset : pe_offset + 4] != b"PE\0\0":
            raise ValueError("missing PE signature")

        section_count, = struct.unpack_from("<H", data, pe_offset + 6)
        optional_size, = struct.unpack_from("<H", data, pe_offset + 20)
        optional = pe_offset + 24
        section_table = optional + optional_size
        magic, = struct.unpack_from("<H", data, optional)
        if magic == 0x20B:
            directories = optional + 112
            image_base, = struct.unpack_from("<Q", data, optional + 24)
        elif magic == 0x10B:
            directories = optional + 96
            image_base, = struct.unpack_from("<I", data, optional + 28)
        else:
            raise ValueError(f"unknown PE optional header {magic:#x}")
        directory_count, = struct.unpack_from("<I", data, directories - 4)
        if directories + directory_count * 8 > section_table:
            raise ValueError("data directories extend beyond the optional header")

        sections = [
            struct.unpack_from("<III", data, section_table + index * 40 + 12)
            for index in range(section_count)
        ]

        def raw_range(rva: int) -> tuple[int, int]:
            for address, size, offset in sections:
                if address <= rva < address + size and offset + size <= len(data):
                    return offset + rva - address, offset + size
            raise ValueError(f"RVA {rva:#x} is outside the file's sections")

        imports = []
        for index, width, name_offset in ((1, 20, 12), (13, 32, 4)):
            if index >= directory_count:
                continue
            rva, size = struct.unpack_from("<II", data, directories + index * 8)
            if rva == 0:
                continue
            offset, section_end = raw_range(rva)
            end = min(offset + size, section_end)
            for descriptor in range(offset, end - width + 1, width):
                if not any(data[descriptor : descriptor + width]):
                    break
                name_rva, = struct.unpack_from("<I", data, descriptor + name_offset)
                if index == 13:
                    attributes, = struct.unpack_from("<I", data, descriptor)
                    if not attributes & 1:
                        name_rva -= image_base  # Legacy delay descriptors use virtual addresses.
                name, name_end = raw_range(name_rva)
                terminator = data.find(b"\0", name, name_end)
                if terminator <= name:
                    raise ValueError("missing DLL name")
                imports.append(data[name:terminator].decode("ascii"))
            else:
                raise ValueError("unterminated import table")
        return imports


def check(path: Path, show_imports: bool = False, addons: bool = False) -> int:
    """Check a shipped executable or every executable (and, if asked, Node addon) in a payload."""
    suffixes = (".exe", ".node") if addons else (".exe",)
    programs = (
        sorted(file for file in path.rglob("*") if file.suffix.lower() in suffixes and file.is_file())
        if path.is_dir()
        else [path]
    )
    if not programs:
        print(f"{path}: no Windows executables found", file=sys.stderr)
        return 1

    failed = False
    for program in programs:
        label = program.relative_to(path) if path.is_dir() else program.name
        try:
            imports = pe_imports(program)
        except (OSError, ValueError, struct.error) as error:
            print(f"{label}: cannot read PE imports: {error}", file=sys.stderr)
            failed = True
            continue
        if show_imports:
            print(f"{label}: {', '.join(imports)}")
        local_dlls = {file.name.lower() for file in program.parent.iterdir() if file.is_file()}
        for name in sorted(set(imports), key=str.lower):
            dll = name.lower()
            if dll.startswith(CRT_PREFIXES) and dll.endswith(".dll") and dll not in local_dlls:
                print(f"{label}: imports {name} but it is not shipped beside it", file=sys.stderr)
                failed = True
    if not failed:
        print(f"Windows CRT check passed for {len(programs)} executable(s)")
    return int(failed)


def main() -> int:
    """Check unpacked payloads or the Windows client's individually compressed programs."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("path", type=Path)
    parser.add_argument("--client-target", choices=("x86_64-pc-windows-msvc", "aarch64-pc-windows-msvc"))
    parser.add_argument("--show-imports", action="store_true")
    parser.add_argument("--addons", action="store_true", help="also check every .node addon")
    args = parser.parse_args()
    if args.client_target is None:
        return check(args.path, args.show_imports, args.addons)

    # The client ships .gz files containing exactly one executable each, and no DLLs.
    suffix = f"-{args.client_target}.gz"
    with tempfile.TemporaryDirectory(prefix="ragon-crt-") as directory:
        root = Path(directory)
        for archive in sorted(args.path.glob(f"*{suffix}")):
            program = root / (archive.name.removesuffix(suffix) + ".exe")
            with gzip.open(archive, "rb") as source, program.open("wb") as target:
                shutil.copyfileobj(source, target)
        return check(root, args.show_imports)


if __name__ == "__main__":
    sys.exit(main())
