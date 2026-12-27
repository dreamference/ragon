"""The one refusal of a setup whose model is not the one that it verified any more."""

from pathlib import Path
from typing import Final

CHANGED: Final[str] = (
    "the model files were deleted or changed while this setup ran; run the setup again"
)


class ModelChangedError(RuntimeError):
    """The model was purged, or its folder or a file of it was exchanged, while a setup ran."""

    def __init__(self, folder: Path) -> None:
        """Says it the same way wherever it is noticed; `folder` is the model folder."""
        super().__init__(f"{CHANGED} (model folder: {folder})")
