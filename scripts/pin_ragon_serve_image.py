#!/usr/bin/env python3
"""Moves Ragon's pin of ragon-serve's image: the engine commit, the image digest and the features.

    scripts/pin_ragon_serve_image.py COMMIT DIGEST
    [--features kv-pages,sparse-head,paging-switch,fair-pairing] [--platform gb10|strix-halo-linux] [--check]

COMMIT is the full ragon-engine commit `scripts/build_ragon_serve_image.sh` built the image from; DIGEST
is the `sha256:...` digest GHCR gave `docker push`. The script rewrites QWEN38_RAGON_ENGINE_COMMIT,
QWEN38_RAGON_IMAGE and QWEN38_RAGON_ENGINE_FEATURES in dreamference/hardware/model_matrix_registry.py
and nothing else, so the pin moves in one reviewable diff; the prose around the constants and the
tests that name the old commit (tests/test_ragon_serve_engine.py) are updated by hand.
`--platform strix-halo-linux` moves the HIP image's own constants: QWEN38_RAGON_HIP_IMAGE (the
ragon-serve-hip digest), QWEN38_RAGON_HIP_ENGINE_COMMIT (a published commit with the image's source tree)
and QWEN38_RAGON_HIP_TELEMETRY (whether --features names telemetry); the other features stay the GB10
pin's. Name telemetry only after tracker #1800. `--check` validates the arguments and prints the diff without
writing. Never runs Docker or the network.
"""

import argparse
import difflib
import re
import sys
from pathlib import Path

REGISTRY = (
    Path(__file__).resolve().parent.parent
    / "dreamference"
    / "hardware"
    / "model_matrix_registry.py"
)
KNOWN_FEATURES = (
    "kv-pages",
    "sparse-head",
    "paging-switch",
    "fair-pairing",
    "lora-adapters",
    "telemetry",
)


def repin(text: str, commit: str, digest: str, features: list[str], platform: str = "gb10") -> str:
    """Returns the registry's text with the three pin constants replaced.

    Args:
        commit: The full 40-character ragon-engine commit.
        digest: The image digest, `sha256:` and 64 hex characters.
        features: The engine features that commit has (a subset of KNOWN_FEATURES).
        platform: `gb10` (the three pin constants) or `strix-halo-linux` (the HIP image's three).

    Raises:
        ValueError: When an argument is malformed or a constant is not found exactly once.
    """
    if not re.fullmatch(r"[0-9a-f]{40}", commit):
        raise ValueError("COMMIT must be the full 40-character lower-case commit")
    if not re.fullmatch(r"sha256:[0-9a-f]{64}", digest):
        raise ValueError("DIGEST must be sha256: and 64 lower-case hex characters")
    unknown = [f for f in features if f not in KNOWN_FEATURES]
    if unknown:
        raise ValueError(f"unknown feature(s) {unknown}; known: {', '.join(KNOWN_FEATURES)}")
    tuple_text = (
        "(" + ", ".join(f'"{f}"' for f in features) + ("," if len(features) == 1 else "") + ")"
    )
    edits = (
        (r'(QWEN38_RAGON_ENGINE_COMMIT: Final\[str\] = ")[0-9a-f]{40}(")', commit),
        (r'(ghcr\.io/dreamference/ragon-serve@)sha256:[0-9a-f]{64}(")', digest),
        (
            r"(QWEN38_RAGON_ENGINE_FEATURES: Final\[tuple\[str, \.\.\.\]\] = )\([^)]*\)()",
            tuple_text,
        ),
    )
    if platform == "strix-halo-linux":
        edits = (
            (r'(QWEN38_RAGON_HIP_ENGINE_COMMIT: Final\[str\] = ")[0-9a-f]{40}(")', commit),
            (r'(ghcr\.io/dreamference/ragon-serve-hip@)sha256:[0-9a-f]{64}(")', digest),
            (
                r"(QWEN38_RAGON_HIP_TELEMETRY: Final\[bool\] = )(?:True|False)()",
                str("telemetry" in features),
            ),
        )
    elif platform != "gb10":
        raise ValueError(f"unknown platform {platform!r}; known: gb10, strix-halo-linux")
    for pattern, value in edits:
        text, n = re.subn(pattern, lambda m, v=value: m.group(1) + v + m.group(2), text)
        if n != 1:
            raise ValueError(f"expected one match of {pattern!r}, found {n}")
    return text


def main(argv: list[str]) -> int:
    """Runs the script; returns the exit status."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("commit")
    parser.add_argument("digest")
    parser.add_argument(
        "--features", default="", help="comma-separated engine features of that commit"
    )
    parser.add_argument("--platform", default="gb10", help="gb10 (default) or strix-halo-linux")
    parser.add_argument("--check", action="store_true", help="print the diff, write nothing")
    parser.add_argument("--registry", type=Path, default=REGISTRY, help=argparse.SUPPRESS)
    args = parser.parse_args(argv)
    for stream in (sys.stdout, sys.stderr):
        # A Windows pipe defaults to cp1252, which has no emoji.
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8")
    old = args.registry.read_text(encoding="utf-8")
    try:
        new = repin(
            old, args.commit, args.digest, [f for f in args.features.split(",") if f], args.platform
        )
    except ValueError as exc:
        print(f"❌ {exc}", file=sys.stderr)
        return 2
    sys.stdout.writelines(
        difflib.unified_diff(old.splitlines(True), new.splitlines(True), "old", "new", n=0)
    )
    if not args.check:
        args.registry.write_text(new, encoding="utf-8")
        print("✅ pinned; now update the prose and the test constants")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
