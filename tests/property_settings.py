"""Shared settings of the property tests (docs/dev/contracts-and-properties.md)."""

import os
import tempfile
from pathlib import Path
from typing import Final

from hypothesis import configuration, settings

# The release suite: the same examples on every run, and no more of them than this.
EXAMPLES: Final[int] = 100
# The nightly search (`RAGON_PROPERTY_SEARCH=wide`): new examples on every run.
WIDE_EXAMPLES: Final[int] = 5000
WIDE: Final[bool] = os.environ.get("RAGON_PROPERTY_SEARCH") == "wide"

# Hypothesis caches what it learns beside the current folder unless told otherwise.
configuration.set_hypothesis_home_dir(Path(tempfile.gettempdir()) / "ragon-hypothesis")

PROPERTY: Final[settings] = settings(
    max_examples=WIDE_EXAMPLES if WIDE else EXAMPLES,
    derandomize=not WIDE,
    database=None,
    deadline=None,
    print_blob=True,
)
