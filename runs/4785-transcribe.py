"""Check the first real transcription against the recorded SC11 case."""

import sys
from pathlib import Path
from typing import Final

TRANSCRIPTION: Final = "transcription"


def main() -> None:
    """Send only the first-use transcription input and check the response."""
    sys.path.insert(0, str(Path(sys.argv[1]).resolve()))
    import sidecar_conformance as conformance

    case = next(
        case
        for case in conformance.load()["sidecars"]["speech"]["cases"]
        if case["name"] == TRANSCRIPTION
    )
    status, body = conformance.request(sys.argv[2], case)
    conformance.check_case(status, body, case)
    sys.stdout.write(f"PASS transcription HTTP {status}\n")


if __name__ == "__main__":
    main()
