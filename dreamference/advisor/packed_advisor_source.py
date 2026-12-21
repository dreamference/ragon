"""A local ModelSource for the Windows pair's offline pack."""

import json
from collections.abc import Iterable
from pathlib import Path

from dreamference.advisor.manifest_entry import ManifestEntry
from dreamference.advisor.windows_pair_packer import FORMAT


class PackedAdvisorSource:
    """Supply stage-specific files to ModelStore, which verifies the pinned manifest and file hashes."""

    def __init__(self, directory: Path) -> None:
        """Point at a completed pack."""
        self.directory = directory

    def manifest(self) -> list[ManifestEntry]:
        """Read the file hashes and stage assignments from the pack."""
        data = json.loads((self.directory / "manifest.json").read_bytes())
        if data["format"] != FORMAT:
            raise ValueError("unrecognized Windows advisor pack format")
        return [ManifestEntry(**entry) for entry in data["files"]]

    def open(self, name: str) -> Iterable[bytes]:
        """Stream a single packed file."""
        path = (self.directory / name).resolve()
        if path.parent != self.directory.resolve():
            raise ValueError("expected a file in the advisor pack")
        with path.open("rb") as stream:
            yield from iter(lambda: stream.read(1 << 20), b"")
