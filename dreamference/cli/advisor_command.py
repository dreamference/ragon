"""`ragon-admin advisor {setup,status,remove,text-only}`: the product surface of the Advisor pair."""

import argparse
import socket
import subprocess
import sys
from collections.abc import Callable, Sequence
from dataclasses import replace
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
from dreamference.advisor.link_authorization import STATE_REL
from dreamference.advisor.model_source import ModelSource
from dreamference.advisor.native_model_server import MAC_PROGRAM, NativeModelServer
from dreamference.advisor.service import WINDOWS_DISABLED
from dreamference.advisor.stage_answers import StageAnswers
from dreamference.advisor.stage_layout import MAC_CHAIN, PAIR, StageLayout
from dreamference.advisor.stage_record import StageRecord
from dreamference.advisor.windows_service_manager import WindowsServiceManager
from dreamference.cli.advisor_parser import AdvisorParser
from dreamference.cli.advisor_usage_error import AdvisorUsageError
from dreamference.config.config_file_storage_manager import ConfigFileStorageManager
from dreamference.config.config_path_resolver import ConfigPathResolver

_WINDOWS: Final = "win32"
_LINUX: Final = "linux"
_MAC: Final = "darwin"
_STOP: Final = "stop"
_REMOVE: Final = "remove"
USAGE: Final[str] = (
    "usage: ragon-admin advisor {setup --half {0,1} --peer NAME [--keep-desktop],"
    "status,remove [--purge],text-only {on,off}}"
)
WINDOWS_USAGE: Final[str] = (
    "usage: ragon-admin advisor {setup --half {0,1} --peer NAME,"
    "start,stop,restart,status,remove [--purge]}"
)
CHAIN_USAGE: Final[str] = (
    "usage: ragon-admin advisor {setup --half {0,1} --peer NAME [--keep-desktop],"
    "setup --machines A B C,status,remove [--purge],text-only {on,off}}"
)
RECORD_S: Final[float] = 10.0  # one round of questions to the other machines for `status`
USAGE_EXIT: Final[int] = 2
STATE_ON: Final[str] = "on"


class AdvisorCommand:
    """Runs the `advisor` group."""

    @classmethod
    def _enabled(cls, feature: str, config_path: str | None, *, default: bool = False) -> bool:
        """Whether `[features]` has `feature = true`; `default` when it is absent, else off."""
        switch = cls._switch(feature, config_path)
        return default if switch is None else switch

    @staticmethod
    def _switch(feature: str, config_path: str | None) -> bool | None:
        """What the settings file says of `feature`; None when it does not name it."""
        features = ConfigFileStorageManager.load_config_dict(
            ConfigPathResolver.resolve_path(config_path)
        ).get("features")
        if not isinstance(features, dict) or feature not in features:
            return None
        return features[feature] is True

    @classmethod
    def chain_enabled(cls, config_path: str | None = None) -> bool:
        """Whether an advisor on three Macs can be set up here."""
        return sys.platform != _WINDOWS and cls._enabled("advisor_mac_chain", config_path)

    @classmethod
    def windows_later(cls, config_path: str | None = None) -> bool:
        """Whether this is Windows without the preview, where this release has no advisor."""
        return sys.platform == _WINDOWS and not cls._enabled("advisor_windows_pair", config_path)

    @classmethod
    def leaves_no_trace(cls, verb: str | None, config_path: str | None) -> bool:
        """Whether this is a stop or a removal that changes nothing, so that not even a log is made.

        One that cannot tell what is here changes nothing either: it says why and ends.
        """
        if verb not in (_STOP, _REMOVE) or not cls.windows_later(config_path):
            return False
        try:
            service = AdvisorService(cls.default_env(config_path))
            return service.windows_has_none(stopping=verb == _STOP)
        except OSError:
            return True

    @classmethod
    def default_env(cls, config_path: str | None = None) -> AdvisorEnv:
        """The environment of this build: the real engine, Hugging Face source, ssh probe and host."""
        windows = sys.platform == _WINDOWS
        enabled = windows and cls._enabled("advisor_windows_pair", config_path)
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

        def others() -> dict[int, StageRecord | None]:
            asked = AdvisorState.read(root).others()
            return StageAnswers.ask(asked, SshPeerStatus(pair).record, RECORD_S)

        def front() -> bool:
            name = AdvisorState.read(root).others().get(0)
            return name is not None and SshPeerStatus(pair).ready(name)

        def engine(layout: StageLayout) -> ProcessAdvisorEngine:
            made = ProcessAdvisorEngine(root, peer_address)
            made.layout, made.peer_ready, made.others = layout, front, others
            return made

        source: ModelSource = HuggingFaceSource()
        manifest_sha256, stage_manifest = PAIR.manifest, ""
        if windows:
            from dreamference.advisor.windows_pair_pins import WindowsPairPins
            from dreamference.advisor.windows_pair_source import WindowsPairSource

            pins = WindowsPairPins.release()
            source = WindowsPairSource(root, source, pins)
            manifest_sha256, stage_manifest = pins.store_sha256, pins.manifest_sha256
        env = AdvisorEnv(
            root=root,
            engine=engine(PAIR),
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
            drafts=cls._switch("advisor_drafts", config_path),
            eight_bit=cls._switch("advisor_8bit_weights", config_path),
            out_of_preview=sys.platform == _LINUX
            and cls._enabled("advisor_out_of_preview", config_path, default=True),
            mac=sys.platform == _MAC,
        )
        chain = replace(
            env,
            engine=engine(MAC_CHAIN),
            source=HuggingFaceSource(layout=MAC_CHAIN),
            manifest_sha256=MAC_CHAIN.manifest,
            layout=MAC_CHAIN,
            out_of_preview=False,
            own_names=cls._own_names,
        )
        if cls.chain_enabled(config_path):
            env.chain = chain.chain = chain
        return chain if AdvisorState.read(root).machines else env

    @staticmethod
    def _own_names() -> set[str]:
        """This machine's node id and its host name, with and without the domain.

        An installed Mac node keeps its id in the daemon's home, and its own `ragon` says the id and the
        name under which the other machines know it.
        """
        from dreamference.node.node_identity import NodeIdentity

        host = socket.gethostname()
        names = {NodeIdentity.read() or "", host, host.partition(".")[0]}
        if NativeModelServer.installed_mac():
            said = subprocess.run(
                [str(MAC_PROGRAM), "node", "id"],
                capture_output=True,
                text=True,
                timeout=RECORD_S,
                check=False,
            ).stdout.split()
            names |= {part for name in said for part in (name, name.partition(".")[0])}
        return names - {""}

    @staticmethod
    def _parser(windows: bool, chain: bool) -> argparse.ArgumentParser:
        parser = AdvisorParser(prog="ragon-admin advisor", add_help=False)
        sub = parser.add_subparsers(dest="sub", parser_class=AdvisorParser, required=True)
        setup = sub.add_parser("setup")
        setup.add_argument("--half", type=int, choices=(0, 1), required=not chain)
        setup.add_argument("--peer", required=not chain)
        setup.add_argument("--keep-desktop", action="store_true")
        if chain:
            setup.add_argument("--machines", nargs=MAC_CHAIN.stages)
        if windows:
            for verb in ("start", "stop", "restart"):
                sub.add_parser(verb)
        sub.add_parser("status")
        remove = sub.add_parser("remove")
        remove.add_argument("--purge", action="store_true")
        text = sub.add_parser("text-only")
        text.add_argument("state", choices=("on", "off"))
        return parser

    @staticmethod
    def _machines(args: argparse.Namespace) -> list[str] | None:
        """The three machines of a setup; None for a pair and for every other subcommand.

        Raises:
            AdvisorUsageError: A setup names both kinds, or neither in full.
        """
        if not hasattr(args, "machines"):
            return None
        pair = (args.half, args.peer)
        if None in pair if args.machines is None else pair != (None, None):
            raise AdvisorUsageError("name the half and the peer, or the three machines")
        return args.machines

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
            args = cls._parser(env.windows, env.chain is not None).parse_args(list(argv))
            machines = cls._machines(args)
        except AdvisorUsageError:
            if env.windows and not env.windows_pair_enabled:
                print(WINDOWS_DISABLED)
            else:
                print(WINDOWS_USAGE if env.windows else CHAIN_USAGE if env.chain else USAGE)
            return USAGE_EXIT
        service = AdvisorService(env.chain if machines and env.chain else env)
        handlers: dict[str, Callable[[], int]] = {
            "setup": lambda: (
                service.setup_chain(machines)
                if machines
                else service.setup(
                    args.half,
                    args.peer,
                    args.keep_desktop,
                )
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
