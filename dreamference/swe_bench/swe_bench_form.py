"""A benchmark result's form: `standard` (one task at a time) or `parallel N`."""

import re
from typing import Any, Final

FORM_KEY: Final[str] = "benchmark_form"
STANDARD: Final[str] = "standard"
UNKNOWN: Final[str] = "unknown"
# Comparing results of different forms needs this flag (`swe_bench_compare.py`, `_verdict.py`).
ALLOW_MIXED_FLAG: Final[str] = "--allow-mixed-forms"
_PARALLEL: Final = re.compile(r"parallel ([2-9]|[1-9][0-9]+)")


class SweBenchForm:
    """Names the form of a run or a grading record."""

    @classmethod
    def label(cls, parallelism: object) -> str:
        """The form of a run that held `parallelism` tasks at once.

        Args:
            parallelism: The manifest's `parallelism`.

        Returns:
            str: `standard` for 1, `parallel N` for an integer N > 1, else `unknown`.
        """
        if type(parallelism) is not int or parallelism < 1:
            return UNKNOWN
        return STANDARD if parallelism == 1 else f"parallel {parallelism}"

    @classmethod
    def of(cls, record: dict[str, Any], manifest: dict[str, Any]) -> str:
        """The form of a result: the one it names, else its run's.

        Args:
            record: A grading record or report; `{}` when there is none.
            manifest: The run's manifest; `{}` when there is none.

        Returns:
            str: The form; `unknown` when neither says, or what is named is no form.
        """
        for source in (record, manifest):
            if FORM_KEY in source:
                named = str(source[FORM_KEY])
                return named if named == STANDARD or _PARALLEL.fullmatch(named) else UNKNOWN
        return cls.label(manifest.get("parallelism"))
