"""An argument parser that raises instead of exiting."""

import argparse

from dreamference.cli.advisor_usage_error import AdvisorUsageError


class AdvisorParser(argparse.ArgumentParser):
    """Turns a parse error into an `AdvisorUsageError`."""

    def error(self, message: str) -> None:  # type: ignore[override]
        """Raises the usage error."""
        raise AdvisorUsageError(message)
