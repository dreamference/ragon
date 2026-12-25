"""What the engine's `ragon-mac-stage` takes, read from `data/mac_stage_options.json`, as a check of a command."""

import json
import re
from collections.abc import Sequence
from pathlib import Path
from typing import Any, Final

AGREED: Final[dict[str, Any]] = json.loads(
    (Path(__file__).parent / "data" / "mac_stage_options.json").read_text(encoding="utf-8")
)
USAGE_EXIT: Final = 64
OFF_EXIT: Final = 75
WHOLE: Final = r"0*[1-9]\d{0,8}"
VALUES: Final = {
    "--listen": r"(.*:)?\d{1,5}",
    "--peer": r".+:0*[1-9]\d{0,4}",
    "--up-wait": WHOLE,
    "--max-new": WHOLE,
    "--efforts": r"low|high|low,high",
    "--tokens": r"\d+([,;]\d+)*",
}


def refusal(words: Sequence[str]) -> str:
    """Why the program refuses these options with exit code 64; "" when it takes them."""
    try:
        _check(_given(words))
    except ValueError as error:
        return str(error)
    return ""


def _given(words: Sequence[str]) -> dict[str, str]:
    given: dict[str, str] = {}
    for at in range(0, len(words), 2):
        word, value = words[at], "".join(words[at + 1 : at + 2])
        if not value:
            raise ValueError(f"{word} needs a value")
        if word in given:
            raise ValueError(f"{word} is there twice")
        given[word] = value
    return given


def _check(given: dict[str, str]) -> None:
    number = given.get("--stage", "")
    if number not in ("0", "1", "2"):
        raise ValueError("--stage is 0, 1 or 2")
    every, own = AGREED["every_stage"], AGREED["stages"][int(number)]
    needs, takes = [*every["needs"], *own["needs"]], list(every["takes"])
    if number == "0":
        ways = AGREED["stage_0_asks_one_of"]
        asked = [way for way in ways if way in given]
        if len(asked) != 1:
            raise ValueError(f"stage 0 of the chain needs one of {', '.join(ways)}")
        needs += [asked[0], *ways[asked[0]]["needs"]]
        takes += ways[asked[0]]["takes"]
    if missing := [word for word in needs if word not in given]:
        raise ValueError(f"stage {number} of the chain needs {missing[0]}")
    if other := [word for word in given if word not in needs and word not in takes]:
        raise ValueError(f"stage {number} of the chain takes no {other[0]}")
    fixed = {"--layers": own["layers"], "--stage-cuts": AGREED["stage_cuts"]}
    for word, value in given.items():
        if value != fixed.get(word, value) or not re.fullmatch(VALUES.get(word, ".*"), value):
            raise ValueError(f"{word} cannot be {value}")
