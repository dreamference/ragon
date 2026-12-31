"""A benchmark result's form: `standard` (one task at a time) or `parallel N`."""

import re
from typing import Any, Final

FORM_KEY: Final[str] = "benchmark_form"
STANDARD: Final[str] = "standard"
UNKNOWN: Final[str] = "unknown"
# Comparing results of different forms needs this flag (`swe_bench_compare.py`, `_verdict.py`).
ALLOW_MIXED_FLAG: Final[str] = "--allow-mixed-forms"
_SHARDS_KEY: Final = "shards"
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
        """The form of a result: the one it names or its run's, which must not disagree.

        Args:
            record: A grading record or report; `{}` when there is none.
            manifest: The run's manifest; `{}` when there is none.

        Returns:
            str: The form; `unknown` when neither says, what is named is no form, or the two
            say different forms.
        """
        run = cls._of_manifest(manifest)
        if FORM_KEY not in record:
            return run
        # A merge of no one form stays so: a label cannot settle what its shards did not.
        if run == UNKNOWN and _SHARDS_KEY in manifest:
            return UNKNOWN
        named = cls._named(record[FORM_KEY])
        return named if run in (UNKNOWN, named) else UNKNOWN

    @classmethod
    def _of_manifest(cls, manifest: dict[str, Any]) -> str:
        """A run's form: the one it names, else its merged shards', else its parallelism's."""
        if FORM_KEY in manifest:
            return cls._named(manifest[FORM_KEY])
        # A merge written before it named a form kept the largest count, not the shards' form.
        if _SHARDS_KEY in manifest:
            forms = {cls.label(shard.get("parallelism")) for shard in manifest[_SHARDS_KEY]}
            return forms.pop() if len(forms) == 1 else UNKNOWN
        return cls.label(manifest.get("parallelism"))

    @classmethod
    def _named(cls, value: object) -> str:
        """A written form, or `unknown` when it is none."""
        named = str(value)
        return named if named == STANDARD or _PARALLEL.fullmatch(named) else UNKNOWN
