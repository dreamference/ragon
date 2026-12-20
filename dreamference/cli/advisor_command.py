"""`ragon-admin advisor {setup,status,remove,text-only}`: the product surface of the Advisor pair."""

import argparse
import subprocess
from collections.abc import Callable, Sequence
from pathlib import Path
from typing import Final

from dreamference.advisor import (
    AdvisorEngine,
    AdvisorEnv,
    AdvisorPair,
    AdvisorService,
    AdvisorState,
    HuggingFaceSource,
    PairRefusedError,
    ProcessAdvisorEngine,
    SshLinkKeys,
    SshLinkProbe,
    SystemdHost,
)
from dreamference.advisor.release_manifest import (
    CHECKPOINT_REPO,
    RELEASE_MANIFEST_DIGEST,
    RELEASE_REVISION,
)
from dreamference.advisor.system import valid_peer
from dreamference.cli.advisor_parser import AdvisorParser
from dreamference.cli.advisor_usage_error import AdvisorUsageError


def _peer_name(value: str) -> str:
    """Argparse type: a plain host name only."""
    if not valid_peer(value):
        raise argparse.ArgumentTypeError("peer must be a plain host name")
    return value


USAGE: Final[str] = (
    "usage: ragon-admin advisor {setup --half {0,1} --peer NAME [--keep-desktop],"
    "status,remove [--purge],text-only {on,off}}"
)
USAGE_EXIT: Final[int] = 2
STATE_REL: Final[str] = ".local/share/dreamference/advisor"
STATE_ON: Final[str] = "on"


class AdvisorCommand:
    """Runs the `advisor` group."""

    @staticmethod
    def default_env() -> AdvisorEnv:
        """The environment of this build: the real engine, Hugging Face source, ssh probe and host."""
        root = Path.home() / STATE_REL
        pair = AdvisorPair()

        def peer_address() -> str | None:
            name = AdvisorState.read(root).peer
            try:
                return pair.address(name) if name else None
            except PairRefusedError:
                return None

        engine: AdvisorEngine = ProcessAdvisorEngine(root, peer_address)
        return AdvisorEnv(
            root=root,
            engine=engine,
            source=HuggingFaceSource(CHECKPOINT_REPO, revision=RELEASE_REVISION),
            system=SystemdHost(),
            probe=SshLinkProbe(pair),
            keys=SshLinkKeys(pair),
            trusted_manifest_digest=RELEASE_MANIFEST_DIGEST,
        )

    @staticmethod
    def _parser() -> argparse.ArgumentParser:
        parser = AdvisorParser(prog="ragon-admin advisor", add_help=False)
        sub = parser.add_subparsers(dest="sub", parser_class=AdvisorParser, required=True)
        setup = sub.add_parser("setup")
        setup.add_argument("--half", type=int, choices=(0, 1), required=True)
        setup.add_argument("--peer", required=True, type=_peer_name)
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
        except AdvisorUsageError:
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
