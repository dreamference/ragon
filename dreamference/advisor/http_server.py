"""Entry point of the detached advisor serving process: `python -m dreamference.advisor.http_server`."""

import argparse
import json
import signal
import sys
import tempfile
from collections.abc import Sequence
from http.server import ThreadingHTTPServer
from pathlib import Path

from dreamference.advisor.advisor_http_server import AdvisorHttpServer
from dreamference.advisor.advisor_link_server import AdvisorLinkServer
from dreamference.advisor.http_constants import DEFAULT_PORT
from dreamference.advisor.pair_readiness import PairReadiness
from dreamference.advisor.pair_settings import PairSettings
from dreamference.advisor.stage_generator import StageGenerator
from dreamference.advisor.start_memory import ZONEINFO, StartMemory
from dreamference.advisor.state import AdvisorState
from dreamference.config.port_taken_error import PortTakenError
from dreamference.config.ports import NODE_LINK_PORT_OFFSET


def main(argv: Sequence[str] | None = None) -> int:
    """Entry point of the detached serving process."""
    parser = argparse.ArgumentParser(prog="advisor-http")
    parser.add_argument("--stage-argv", required=True, help="the stage-0 command as a JSON list")
    parser.add_argument("--ckpt", required=True)
    parser.add_argument("--root", required=True, help="the advisor directory of the setup")
    parser.add_argument("--zoneinfo", type=Path, default=ZONEINFO, help="the kernel's memory zones")
    parser.add_argument("--port", type=int, default=DEFAULT_PORT)
    args = parser.parse_args(argv)
    # A stop unwinds the folder that holds the question being answered.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
    with tempfile.TemporaryDirectory(prefix="advisor-", ignore_cleanup_errors=True) as scratch:
        stage_argv = json.loads(args.stage_argv)
        root = Path(args.root)
        memory = StartMemory(root, args.zoneinfo)
        pair, model = PairReadiness.of(stage_argv, root), AdvisorState.read(root).layout().model
        generator = StageGenerator(stage_argv, Path(args.ckpt), scratch=scratch, memory=memory)
        if PairSettings.in_command(stage_argv):
            asked = {"refusal": pair.refusal}
        else:
            pair.look()  # once: a healthy pair is not asked again for a question
            asked = {"known": pair.known_difference}

        def link(front: ThreadingHTTPServer) -> None:
            AdvisorLinkServer.follow(front, root, front.server_address[1] + NODE_LINK_PORT_OFFSET)

        try:
            front = AdvisorHttpServer(generator, pair.ready, args.port, model, **asked, beside=link)
        except PortTakenError as error:
            raise SystemExit(str(error)) from None
        front.serve_forever()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
