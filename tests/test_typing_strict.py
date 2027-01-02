"""A new Python file passes mypy strict (specs/DREAMFERENCE_PYTHON_QUALITY.md §12.2).

`tests/typing_strict_baseline.json` records the strict error count of every Python file that
existed when strict typing began; a file it does not name is new and must have none. Only the new
files are checked here: a strict run over the whole tree needs more memory than the suite has.
`tests/test_typing.py` stays the default-mode ratchet.

Seeing the errors of a file:
    .venv/bin/mypy --strict --platform=linux --no-namespace-packages <file>
"""

import sys

from test_code_quality import REPO_ROOT, require_tool
from test_typing import MYPY_VERSION

sys.path.insert(0, str(REPO_ROOT / "scripts"))

from typing_score import (
    BASELINE_NAME,
    MYPY_FLAGS,
    baseline_rises,
    load_baseline,
    strict_counts,
    tracked_files,
)


def test_a_new_python_file_passes_strict() -> None:
    baseline = load_baseline(REPO_ROOT / BASELINE_NAME)
    added = [f for f in tracked_files(REPO_ROOT, (".py",)) if f not in baseline]
    if not added:
        return
    mypy = require_tool("mypy", MYPY_VERSION)
    errors = strict_counts(REPO_ROOT, added, mypy, REPO_ROOT / ".mypy_cache" / "strict-new")
    risen = baseline_rises(errors, baseline)
    see = f"See them with: .venv/bin/mypy {' '.join(MYPY_FLAGS[:3])} <file>"
    assert not risen, f"A new Python file must pass mypy strict. {see}\n" + "\n".join(risen)
