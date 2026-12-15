#!/usr/bin/env python3
"""Makes a linked Windows executable independent of the link's temporary folder.

    pe_normalize.py <exe> <epoch>

zig's lld stamps the COFF header, each debug directory entry and the CodeView GUID with a hash
that covers the go linker's random temporary folder (/tmp/go-link-NNN), so two builds of the same
source differ in those 28 bytes only. This sets every stamp to <epoch> (the tag commit's time) and
the CodeView GUID to the first 16 bytes of the SHA-256 of the file with those fields zeroed: the
result depends on the code alone. The PE checksum is 0 in these files and stays 0.
"""

import hashlib
import pathlib
import struct
import sys

IMAGE_DEBUG_TYPE_CODEVIEW = 2
DOS_MAGIC = b"MZ"
PE_SIGNATURE = b"PE\0\0"
PE32_PLUS = 0x20B
CODEVIEW_PDB70 = b"RSDS"
ARGUMENTS = 3


def stamp_fields(data: bytes) -> tuple[list[int], list[int]]:
    """Offsets of the 4-byte time stamps and of the 16-byte CodeView GUIDs."""
    if data[:2] != DOS_MAGIC:
        raise ValueError("not a PE file (no MZ header)")
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe : pe + 4] != PE_SIGNATURE:
        raise ValueError("not a PE file (no PE signature)")
    sections_count = struct.unpack_from("<H", data, pe + 6)[0]
    optional_size = struct.unpack_from("<H", data, pe + 20)[0]
    optional = pe + 24
    magic = struct.unpack_from("<H", data, optional)[0]
    directories = optional + (112 if magic == PE32_PLUS else 96)
    debug_rva, debug_size = struct.unpack_from("<II", data, directories + 6 * 8)
    sections = [
        struct.unpack_from("<8sIIII", data, optional + optional_size + 40 * i)
        for i in range(sections_count)
    ]

    def file_offset(rva: int) -> int:
        for _name, virtual_size, address, raw_size, raw_pointer in sections:
            if address <= rva < address + max(virtual_size, raw_size):
                return rva - address + raw_pointer
        raise ValueError(f"RVA {rva:#x} is in no section")

    stamps, guids = [pe + 8], []
    if debug_size:
        entries = file_offset(debug_rva)
        for i in range(debug_size // 28):
            entry = entries + 28 * i
            stamps.append(entry + 4)
            kind, _size, _rva, pointer = struct.unpack_from("<IIII", data, entry + 12)
            if kind == IMAGE_DEBUG_TYPE_CODEVIEW and data[pointer : pointer + 4] == CODEVIEW_PDB70:
                guids.append(pointer + 4)
    return stamps, guids


def normalize(data: bytes, epoch: int) -> bytes:
    """The file with every stamp set to `epoch` and each CodeView GUID derived from the code."""
    out = bytearray(data)
    stamps, guids = stamp_fields(data)
    for offset in stamps:
        struct.pack_into("<I", out, offset, 0)
    for offset in guids:
        out[offset : offset + 16] = bytes(16)
    guid = hashlib.sha256(out).digest()[:16]
    for offset in stamps:
        struct.pack_into("<I", out, offset, epoch & 0xFFFFFFFF)
    for offset in guids:
        out[offset : offset + 16] = guid
    return bytes(out)


def main() -> int:
    """pe_normalize.py <exe> <epoch>: rewrites the file in place."""
    if len(sys.argv) != ARGUMENTS:
        sys.stderr.write(__doc__.strip().splitlines()[2].strip() + "\n")
        return 2
    path, epoch = sys.argv[1], int(sys.argv[2])
    with pathlib.Path(path).open("rb") as f:
        data = f.read()
    with pathlib.Path(path).open("wb") as f:
        f.write(normalize(data, epoch))
    return 0


if __name__ == "__main__":
    sys.exit(main())
