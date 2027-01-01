"""A movable UTC clock for test callers, copied helpers and certificate readers."""

import os
import shlex
import shutil
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import Final

import pytest

INITIAL_TIME: Final = datetime(2030, 1, 1, tzinfo=UTC)
DATE_SHIM: Final = """#!/bin/sh
set -eu
stamp=$(cat "$CERTIFICATE_TEST_CLOCK")
if [ "${{1-}}" = -u ]; then shift; fi
if [ "${{1-}}" = -d ]; then
    stamp="$stamp UTC $2"
    shift 2
fi
exec {date} -u -d "$stamp" "$@"
"""


class CertificateClock:
    """Keep process time and explicit certificate validation at the same instant."""

    def __init__(self, directory: Path) -> None:
        self.timestamp_file = directory / "utc"
        self.now = INITIAL_TIME
        self.set(self.now)

    def set(self, when: datetime) -> None:
        """Set the test instant. Existing libfaketime children see the change."""
        if when.utcoffset() is None or when.microsecond:
            raise ValueError("the clock takes timezone-aware whole seconds")
        instant = when.astimezone(UTC)
        staged = self.timestamp_file.with_suffix(".new")
        staged.write_text(instant.strftime("%Y-%m-%d %H:%M:%S"), encoding="ascii")
        staged.replace(self.timestamp_file)
        self.now = instant

    def advance(self, delta: timedelta) -> None:
        """Move forward or backward by a whole number of seconds."""
        self.set(self.now + delta)

    @property
    def epoch(self) -> int:
        """Supply this instant to callers taking Unix seconds."""
        return int(self.now.timestamp())

    @property
    def verify_time(self) -> list[str]:
        """Pass these arguments to OpenSSL verify for real chain validation."""
        return ["-attime", str(self.epoch)]

    def helper_env(self) -> dict[str, str]:
        """Put a clocked GNU date in front of PATH for an unprivileged helper copy."""
        date = shutil.which("date")
        if date is None:
            raise RuntimeError("the copied helper needs GNU date")
        shim = self.timestamp_file.with_name("date")
        shim.write_text(DATE_SHIM.format(date=shlex.quote(date)), encoding="utf-8")
        shim.chmod(0o700)
        return {
            **os.environ,
            "TZ": "UTC",
            "CERTIFICATE_TEST_CLOCK": str(self.timestamp_file),
            "PATH": os.pathsep.join((str(shim.parent), os.environ.get("PATH", os.defpath))),
        }

    def helper_copy(self, text: str) -> str:
        """Put the clock's date shim first on the copied helper's own PATH.

        Run the copy with the environment from helper_env(), which creates the shim.
        """
        before, path_line, after = text.partition("\nPATH=")
        assert path_line, "the helper copy has no PATH line"
        return f"{before}{path_line}{shlex.quote(str(self.timestamp_file.parent))}:{after}"

    def process_env(self, faketime_library: Path) -> dict[str, str]:
        """Use an explicitly supplied libfaketime for services that read native wall time."""
        library = faketime_library.resolve(strict=True)
        return {
            **os.environ,
            "TZ": "UTC",
            "LD_PRELOAD": str(library),
            "FAKETIME_TIMESTAMP_FILE": str(self.timestamp_file),
            "FAKETIME_NO_CACHE": "1",
            "FAKETIME_DONT_FAKE_MONOTONIC": "1",
        }


@pytest.fixture
def certificate_clock(tmp_path: Path) -> CertificateClock:
    """Give each test an independent clock under its temporary directory."""
    return CertificateClock(tmp_path)
