"""`ragon-admin advisor {setup,status,remove,text-only}`: the product surface of the Advisor pair."""

import argparse
import subprocess
from collections.abc import Callable, Iterable, Sequence
from pathlib import Path
from typing import Final

from dreamference.advisor import (
    AdvisorEngine,
    AdvisorEnv,
    AdvisorService,
    LinkReading,
    ManifestEntry,
    StubAdvisorEngine,
    SystemdHost,
)

USAGE: Final[str] = (
    "usage: ragon-admin advisor {setup --half {0,1} --peer NAME [--keep-desktop],"
    "status,remove [--purge],text-only {on,off}}"
)
USAGE_EXIT: Final[int] = 2
STATE_REL: Final[str] = ".local/share/dreamference/advisor"
STATE_ON: Final[str] = "on"
UNAVAILABLE: Final[str] = "The Advisor engine is not part of this build yet."


class _UsageError(Exception):
    pass


class _Parser(argparse.ArgumentParser):
    def error(self, message: str) -> None:  # type: ignore[override]
        raise _UsageError(message)


class _UnavailableSource:
    """The model source of a build without the engine: refuses with a clear line."""

    def manifest(self) -> list[ManifestEntry]:
        raise RuntimeError(UNAVAILABLE)

    def open(self, name: str) -> Iterable[bytes]:
        raise RuntimeError(UNAVAILABLE)


class _UnavailableProbe:
    def measure(self, peer: str) -> LinkReading:
        raise RuntimeError(UNAVAILABLE)


class AdvisorCommand:
    """Runs the `advisor` group."""

    @staticmethod
    def default_env() -> AdvisorEnv:
        """The environment of this build: the host is real, the engine and source are not wired yet."""
        engine: AdvisorEngine = StubAdvisorEngine()
        return AdvisorEnv(
            root=Path.home() / STATE_REL,
            engine=engine,
            source=_UnavailableSource(),
            system=SystemdHost(),
            probe=_UnavailableProbe(),
        )

    @staticmethod
    def _parser() -> argparse.ArgumentParser:
        parser = _Parser(prog="ragon-admin advisor", add_help=False)
        sub = parser.add_subparsers(dest="sub", parser_class=_Parser, required=True)
        setup = sub.add_parser("setup")
        setup.add_argument("--half", type=int, choices=(0, 1), required=True)
        setup.add_argument("--peer", required=True)
        setup.add_argument("--keep-desktop", action="store_true")
        sub.add_parser("status")
        remove = sub.add_parser("remove")
        remove.add_argument("--purge", action="store_true")
        text = sub.add_parser("text-only")
        text.add_argument("state", choices=("on", "off"))
        return parser

    @classmethod
    def run(cls, argv: Sequence[str], env: AdvisorEnv | None = None) -> int:
        """Runs one `advisor` subcommand.

        Args:
            argv (Sequence[str]): The words after `advisor`.
            env (AdvisorEnv | None): The seams; the build's own when None.

        Returns:
            int: 0 ok, 1 failed or not answering, 2 usage, 3 not set up (status).
        """
        try:
            args = cls._parser().parse_args(list(argv))
        except _UsageError:
            print(USAGE)
            return USAGE_EXIT
        service = AdvisorService(env or cls.default_env())
        handlers: dict[str, Callable[[], int]] = {
            "setup": lambda: service.setup(args.half, args.peer, args.keep_desktop),
            "status": service.status,
            "remove": lambda: service.remove(args.purge),
            "text-only": lambda: service.text_only(args.state == STATE_ON),
        }
        try:
            return handlers[args.sub]()
        except (RuntimeError, OSError, subprocess.SubprocessError) as error:
            print(f"❌ {error}")
            return 1
