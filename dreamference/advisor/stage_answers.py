"""Asks the other machines of a setup, all at the same time, what their stages run."""

from collections.abc import Callable, Mapping
from concurrent.futures import ThreadPoolExecutor, wait

from dreamference.advisor.stage_record import StageRecord


class StageAnswers:
    """One round of questions; a machine that is off costs the others no time."""

    @staticmethod
    def ask(
        others: Mapping[int, str],
        record: Callable[[str, float], StageRecord | None],
        timeout: float,
    ) -> dict[int, StageRecord | None]:
        """Asks each machine for its record.

        Args:
            others: The machines to ask, by stage.
            record: Asks one machine, given its name and the seconds it has.
            timeout: The seconds the whole round may take.

        Returns:
            dict[int, StageRecord | None]: Each stage's record; None without an answer in time.
        """
        if not others:
            return {}
        pool = ThreadPoolExecutor(max_workers=len(others))
        asked = {stage: pool.submit(record, name, timeout) for stage, name in others.items()}
        done, _ = wait(asked.values(), timeout)
        pool.shutdown(wait=False, cancel_futures=True)
        return {stage: each.result() if each in done else None for stage, each in asked.items()}
