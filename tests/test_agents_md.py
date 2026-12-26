"""AGENTS.md stays small enough for `ragon` to read whole, and its pointers lead somewhere."""

import re
from pathlib import Path
from typing import Final

from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry

REPO: Final[Path] = Path(__file__).resolve().parent.parent
AGENTS: Final[Path] = REPO / "AGENTS.md"

# AGENTS.md's own rule: under about 24 KB, since `ragon` reads only its first 32 KB
# (`project_doc_max_bytes`); detail goes into docs/dev/.
LIMIT_BYTES: Final[int] = 24_100


def test_agents_md_stays_under_its_size():
    assert len(AGENTS.read_bytes()) < LIMIT_BYTES


def test_every_docs_dev_link_in_agents_md_exists():
    text = AGENTS.read_text(encoding="utf-8")
    targets = set(re.findall(r"\]\((docs/dev/[^)#]+)", text))
    assert targets
    assert [target for target in sorted(targets) if not (REPO / target).is_file()] == []


def test_agents_md_names_the_engine_the_default_model_runs_on():
    """dreamference/ragon-tracker#2981: the line and `QWEN38_DEFAULT_ENGINE` say the same."""
    names = {"ragon": "ragon-serve", "sglang": "SGLang"}
    model = ModelMatrixRegistry.MATRIX["qwen3.8-27b-nvfp4-dflash2"]
    default = names[ModelMatrixRegistry.engine_of(model.launch_overrides)]
    others = " and ".join(names[engine] for engine in model.engine_recipes)
    says = f"names the engine ({default} for the default model, {others} in its `engine_recipes`)"
    assert says in AGENTS.read_text(encoding="utf-8")
