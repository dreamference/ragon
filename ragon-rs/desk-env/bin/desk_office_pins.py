"""Pinned official LibreOffice installers per client target.

A target whose sha256 is None is refused: pin the hash from the vendor's published
checksum, and the address, before enabling it.
"""

OFFICE_PINS = {
    "version": None,
    "license": "MPL-2.0",
    "approx_size_mb": 300,
    "max_bytes": 512 * 1024 * 1024,
    "source": "download.documentfoundation.org",
    "targets": {
        "aarch64-apple-darwin": {"kind": "dmg", "url": None, "sha256": None},
        "x86_64-apple-darwin": {"kind": "dmg", "url": None, "sha256": None},
        "x86_64-pc-windows-msvc": {"kind": "msi", "url": None, "sha256": None},
        "aarch64-pc-windows-msvc": {"kind": "msi", "url": None, "sha256": None},
    },
}
