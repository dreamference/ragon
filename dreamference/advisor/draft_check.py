"""Whether the pair can draft here, asked before anything loads (`[features] advisor_drafts`)."""

import json
import re
from pathlib import Path
from typing import Final

from dreamference.advisor.hf_model_source import INDEX
from dreamference.advisor.stage_layout import StageLayout

DRAFT: Final[str] = "--draft"  # the stage program's option: drafted tokens a step
OFFERED: Final[re.Pattern[str]] = re.compile(r"--draft(?![\w-])")
EMBEDDING: Final[str] = ".embed_tokens."
SWITCH: Final[str] = "[features] advisor_drafts"
WITHOUT: Final[str] = (
    f"To run without drafts, set {SWITCH} = false in the settings file on both machines and run the "
    "setup again on both"
)
OLD_PROGRAM: Final[str] = (
    f"Drafts are switched on, but the engine program here does not know {DRAFT}: it is older than this "
    f"Ragon. Install the same newer one on both machines. {WITHOUT}."
)
NO_LAYER: Final[str] = (
    "Drafts are switched on, but the model here has no whole draft layer, which the drafts come from. "
    f"{WITHOUT}."
)


class DraftCheck:
    """What a start with drafts needs beyond one without, besides the program's option: the draft layer.

    The memory is not judged here. The stage program knows what it will take, and refuses before it
    loads anything; a second figure here could only disagree with it. Setup asks it for half 0
    (`DraftAdmission`), and half 1 loads in setup.
    """

    def __init__(self, layout: StageLayout) -> None:
        """Binds the layers of the setup."""
        self.layout = layout

    def model_refusal(self, model_dir: Path, half: int) -> str:
        """Why the drafts have no weights, or "".

        The draft layer is the one behind the last layer. The last stage runs it, with a copy of the
        embedding, so only that stage's machine needs the files; the index is on both.
        """
        try:
            weights = json.loads((model_dir / INDEX).read_text(encoding="utf-8"))["weight_map"]
            layer = f".layers.{self.layout.draft_layer}."
            files = {shard for tensor, shard in weights.items() if layer in tensor}
            if files and half == self.layout.stages - 1:
                files |= {shard for tensor, shard in weights.items() if EMBEDDING in tensor}
                files = files if all((model_dir / name).is_file() for name in files) else set()
        except (OSError, ValueError, KeyError, TypeError, AttributeError):
            files = set()
        return "" if files else NO_LAYER
