"""`ragon-admin advisor {setup,status,remove,text-only}`: the product surface of the Advisor pair."""

import argparse
import subprocess
import sys
from collections.abc import Callable, Sequence
from pathlib import Path
from typing import Final

from dreamference.advisor import (
    AdvisorEngine,
    AdvisorEnv,
    AdvisorService,
    StubAdvisorEngine,
    SystemdHost,
)
from dreamference.advisor.windows_service_manager import WindowsServiceManager
from dreamference.cli.advisor_parser import AdvisorParser
from dreamference.cli.advisor_unavailable_probe import AdvisorUnavailableProbe
from dreamference.cli.advisor_unavailable_source import AdvisorUnavailableSource
from dreamference.cli.advisor_usage_error import AdvisorUsageError
from dreamference.config.config_file_storage_manager import ConfigFileStorageManager
from dreamference.config.config_path_resolver import ConfigPathResolver

_WINDOWS: Final = "win32"
USAGE: Final[str] = (
    "usage: ragon-admin advisor {setup --half {0,1} --peer NAME [--keep-desktop],"
    "status,remove [--purge],text-only {on,off}}"
)
WINDOWS_USAGE: Final[str] = (
    "usage: ragon-admin advisor {setup --half {0,1} --peer NAME [--service-executable PATH],"
    "start,stop,restart,status,remove [--purge]}"
)
USAGE_EXIT: Final[int] = 2
STATE_REL: Final[str] = ".local/share/dreamference/advisor"
STATE_ON: Final[str] = "on"


class AdvisorCommand:
    """Runs the `advisor` group."""

    @staticmethod
    def default_env(config_path: str | None = None) -> AdvisorEnv:
        """The environment of this build: the host is real, the engine and source are not wired yet."""
        engine: AdvisorEngine = StubAdvisorEngine()
        windows = sys.platform == _WINDOWS
        features = (
            ConfigFileStorageManager.load_config_dict(
                ConfigPathResolver.resolve_path(config_path)
            ).get("features")
            if windows
            else None
        )
        enabled = isinstance(features, dict) and features.get("advisor_windows_pair") is True
        return AdvisorEnv(
            root=Path.home() / STATE_REL,
            engine=engine,
            source=AdvisorUnavailableSource(),
            system=SystemdHost(),
            probe=AdvisorUnavailableProbe(),
            windows=windows,
            windows_service=WindowsServiceManager() if enabled else None,
        )

    @staticmethod
    def _parser(windows_enabled: bool) -> argparse.ArgumentParser:
        parser = AdvisorParser(prog="ragon-admin advisor", add_help=False)
        sub = parser.add_subparsers(dest="sub", parser_class=AdvisorParser, required=True)
        setup = sub.add_parser("setup")
        setup.add_argument("--half", type=int, choices=(0, 1), required=True)
        setup.add_argument("--peer", required=True)
        setup.add_argument("--keep-desktop", action="store_true")
        if windows_enabled:
            setup.add_argument("--service-executable", type=Path)
            for verb in ("start", "stop", "restart"):
                sub.add_parser(verb)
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
        env = env or cls.default_env()
        windows_enabled = env.windows_service is not None
        try:
            args = cls._parser(windows_enabled).parse_args(list(argv))
        except AdvisorUsageError:
            print(WINDOWS_USAGE if windows_enabled else USAGE)
            return USAGE_EXIT
        service = AdvisorService(env)
        handlers: dict[str, Callable[[], int]] = {
            "setup": lambda: service.setup(
                args.half,
                args.peer,
                args.keep_desktop,
                service_executable=getattr(args, "service_executable", None),
            ),
            "status": service.status,
            "remove": lambda: service.remove(args.purge),
            "text-only": lambda: service.text_only(args.state == STATE_ON),
        }
        try:
            if windows_enabled and args.sub in ("start", "stop", "restart"):
                return service.windows_control(args.sub)
            return handlers[args.sub]()
        except (RuntimeError, OSError, subprocess.SubprocessError) as error:
            print(f"❌ {error}")
            return 1
