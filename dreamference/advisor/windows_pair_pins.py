"""What this build pins of the packed halves and of the checkpoint they are made from."""

import hashlib
import json
from dataclasses import dataclass
from pathlib import Path
from typing import Final

from dreamference.advisor.manifest_entry import ManifestEntry
from dreamference.advisor.packed_advisor_source import MANIFEST
from dreamference.advisor.stage_layout import PAIR
from dreamference.advisor.store import ModelStore

_LISTING: Final = Path(__file__).parent / "data" / "windows_pair_manifest.json"
_TOKENIZER: Final = ManifestEntry(
    "tokenizer.json",
    "19e773648cb4e65de8660ea6365e10acca112d42a854923df93db4a6f333a82d",
    half=0,
    size=20_217_442,
)
# The number of the first packed file that each checkpoint file becomes, in the order of their names.
# fmt: off
_FIRST_FILES: Final = (
    0, 55, 109, 164, 237, 329, 414, 498, 582, 666, 750,
    834, 919, 1004, 1089, 1174, 1259, 1344, 1429, 1514, 1600, 1685,
    1771, 1856, 1941, 2025, 2110, 2195, 2279, 2364, 2448, 2533, 2617,
)
# fmt: on
_LARGEST_FILE: Final = 8_945_740_832


@dataclass(frozen=True)
class WindowsPairPins:
    """The manifest of the pack, byte for byte as the engine reads it, and how to make its files."""

    manifest: bytes
    first_files: tuple[int, ...]
    tokenizer: ManifestEntry  # stage 0 turns text into tokens with it; the pack does not list it
    checkpoint_sha256: str | None  # of the pair's published checkpoint
    largest_file: int  # bytes of the largest checkpoint file

    @classmethod
    def release(cls) -> "WindowsPairPins":
        """The pins of this build."""
        return cls(_LISTING.read_bytes(), _FIRST_FILES, _TOKENIZER, PAIR.manifest, _LARGEST_FILE)

    @property
    def manifest_sha256(self) -> str:
        """What the engine compares: the SHA-256 of the manifest file itself."""
        return hashlib.sha256(self.manifest).hexdigest()

    @property
    def store_sha256(self) -> str:
        """What ModelStore compares: the digest over the names, hashes and halves of all files."""
        return ModelStore.manifest_digest(self.entries())

    def entries(self) -> list[ManifestEntry]:
        """Every file a box may need; the weight files come first, in the order of their numbers."""
        listed = [ManifestEntry(**entry) for entry in json.loads(self.manifest)["files"]]
        own = ManifestEntry(MANIFEST, self.manifest_sha256, size=len(self.manifest))
        return [*listed, self.tokenizer, own]
