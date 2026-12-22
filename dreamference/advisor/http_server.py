"""Entry point of the detached advisor serving process: `python -m dreamference.advisor.http_server`."""

import argparse
import json
from collections.abc import Sequence
from pathlib import Path

from dreamference.advisor.advisor_http_server import AdvisorHttpServer
from dreamference.advisor.http_constants import DEFAULT_PORT
from dreamference.advisor.stage_generator import StageGenerator


def main(argv: Sequence[str] | None = None) -> int:
    """Entry point of the detached serving process."""
    parser = argparse.ArgumentParser(prog="advisor-http")
    parser.add_argument("--stage-argv", required=True, help="the stage-0 command as a JSON list")
    parser.add_argument("--ckpt", required=True)
    parser.add_argument("--port", type=int, default=DEFAULT_PORT)
    args = parser.parse_args(argv)
    generator = StageGenerator(json.loads(args.stage_argv), Path(args.ckpt))
    AdvisorHttpServer(generator, args.port).serve_forever()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
