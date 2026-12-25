"""`ragon-admin advisor {setup,status,remove,text-only}`: the product surface of the Advisor pair."""

import argparse
import subprocess
import sys
from collections.abc import Callable, Sequence
from pathlib import Path
from typing import Final

from dreamference.advisor import (
    AdvisorEnv,
    AdvisorPair,
    AdvisorService,
    AdvisorState,
    HuggingFaceSource,
    PairRefusedError,
    ProcessAdvisorEngine,
    SshLinkKeys,
    SshLinkProbe,
    SshPeerStatus,
    SystemdHost,
)
from dreamference.advisor.hf_model_source import MANIFEST_SHA256
from dreamference.advisor.link_authorization import STATE_REL
from dreamference.advisor.model_source import ModelSource
from dreamference.advisor.windows_service_manager import WindowsServiceManager
from dreamference.cli.advisor_parser import AdvisorParser
from dreamference.cli.advisor_usage_error import AdvisorUsageError
from dreamference.config.config_file_storage_manager import ConfigFileStorageManager
from dreamference.config.config_path_resolver import ConfigPathResolver

_WINDOWS: Final = "win32"
USAGE: Final[str] = (
    "usage: ragon-admin advisor {setup --half {0,1} --peer NAME [--keep-desktop],"
    "status,remove [--purge],text-only {on,off}}"
)
WINDOWS_USAGE: Final[str] = (
    "usage: ragon-admin advisor {setup --half {0,1} --peer NAME,"
    "start,stop,restart,status,remove [--purge]}"
)
USAGE_EXIT: Final[int] = 2
STATE_ON: Final[str] = "on"


class AdvisorCommand:
    """Runs the `advisor` group."""

    @staticmethod
    def default_env(config_path: str | None = None) -> AdvisorEnv:
        """The environment of this build: the real engine, Hugging Face source, ssh probe and host."""
        windows = sys.platform == _WINDOWS
        features = (
            ConfigFileStorageManager.load_config_dict(
                ConfigPathResolver.resolve_path(config_path)
            ).get("features")
            if windows
            else None
        )
        enabled = isinstance(features, dict) and features.get("advisor_windows_pair") is True
        root = Path.home() / STATE_REL
        pair = AdvisorPair()

        def peer_name() -> str:
            state = AdvisorState.read(root)
            return state.peer_node or state.peer

        def peer_address() -> str | None:
            name = peer_name()
            try:
                return pair.address(name) if name else None
            except PairRefusedError:
                return None

        engine = ProcessAdvisorEngine(root, peer_address)
        engine.peer_ready = lambda: SshPeerStatus(pair).ready(peer_name())
        source: ModelSource = HuggingFaceSource()
        manifest_sha256, stage_manifest = MANIFEST_SHA256, ""
        if windows:
            from dreamference.advisor.windows_pair_pins import WindowsPairPins
            from dreamference.advisor.windows_pair_source import WindowsPairSource

            pins = WindowsPairPins.release()
            source = WindowsPairSource(root, source, pins)
            manifest_sha256, stage_manifest = pins.store_sha256, pins.manifest_sha256
        return AdvisorEnv(
            root=root,
            engine=engine,
            source=source,
            system=SystemdHost(),
            probe=SshLinkProbe(),
            keys=SshLinkKeys(pair),
            manifest_sha256=manifest_sha256,
            stage_manifest=stage_manifest,
            peer_id=lambda peer: pair.trust(peer).node,
            windows=windows,
            windows_service=WindowsServiceManager() if windows else None,
            windows_pair_enabled=enabled,
        )

    @staticmethod
    def _parser(windows: bool) -> argparse.ArgumentParser:
        parser = AdvisorParser(prog="ragon-admin advisor", add_help=False)
        sub = parser.add_subparsers(dest="sub", parser_class=AdvisorParser, required=True)
        setup = sub.add_parser("setup")
        setup.add_argument("--half", type=int, choices=(0, 1), required=True)
        setup.add_argument("--peer", required=True)
        setup.add_argument("--keep-desktop", action="store_true")
        if windows:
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
        try:
            args = cls._parser(env.windows).parse_args(list(argv))
        except AdvisorUsageError:
            print(WINDOWS_USAGE if env.windows else USAGE)
            return USAGE_EXIT
        service = AdvisorService(env)
        handlers: dict[str, Callable[[], int]] = {
            "setup": lambda: service.setup(
                args.half,
                args.peer,
                args.keep_desktop,
            ),
            "status": service.status,
            "remove": lambda: service.remove(args.purge),
            "text-only": lambda: service.text_only(args.state == STATE_ON),
        }
        try:
            if env.windows and args.sub in ("start", "stop", "restart"):
                return service.windows_control(args.sub)
            return handlers[args.sub]()
        except (RuntimeError, OSError, subprocess.SubprocessError) as error:
            print(f"❌ {error}")
            return 1
