#!/usr/bin/env python3
"""Writes the 60 questions of `advisor_answer_gate.py` with the token ids that the model's own template gives.

    python3 scripts/advisor_gate_prompts.py --questions prompts.jsonl --model DIR --out flash-prompts.jsonl

`--questions` has one {"id", "messages"[, "tools"]} a line; hashes for another model are replaced. DIR holds the
checkpoint's `chat_template.jinja` and `tokenizer.json`. Each line gets the SHA-256 of its ids at low and at high
effort, and the stage program refuses to answer when its own rendering gives other ids. The template knows xhigh,
medium and low: the advisor's `high` is its `xhigh`.
"""

import argparse
import hashlib
import json
import sys
from pathlib import Path
from typing import Any, Final

from jinja2.ext import loopcontrols
from jinja2.sandbox import ImmutableSandboxedEnvironment
from tokenizers import Tokenizer

EFFORTS: Final = {"low": "low", "high": "xhigh"}
LONGEST: Final = 65536 - 4096  # the stages' context less the longest answer


def _refuse(message: str) -> None:
    raise ValueError(message)


def _json(value: object, **_: object) -> str:
    """As transformers writes a tool into a prompt."""
    return json.dumps(value, ensure_ascii=False)


def rendered(questions: list[dict[str, Any]], model: Path) -> list[dict[str, Any]]:
    """The questions with their token count and hash at each effort.

    Raises:
        ValueError: The template refuses a question, or one leaves no room for its answer.
    """
    env = ImmutableSandboxedEnvironment(
        trim_blocks=True, lstrip_blocks=True, extensions=[loopcontrols]
    )
    env.filters["tojson"], env.globals["raise_exception"] = _json, _refuse
    template = env.from_string((model / "chat_template.jinja").read_text(encoding="utf-8"))
    tokenizer = Tokenizer.from_file(str(model / "tokenizer.json"))
    made = []
    for question in questions:
        render = {}
        for effort, word in EFFORTS.items():
            text = template.render(
                messages=question["messages"], tools=question.get("tools"),
                add_generation_prompt=True, reasoning_effort=word,
            )  # fmt: skip
            ids = tokenizer.encode(text, add_special_tokens=False).ids
            if len(ids) > LONGEST:
                raise ValueError(f"{question['id']} has {len(ids)} tokens, more than {LONGEST}")
            digest = hashlib.sha256(json.dumps(ids).encode()).hexdigest()
            render[effort] = {"n_tokens": len(ids), "ids_sha256": digest}
        made.append({**question, "render": render})
    return made


def main(argv: list[str] | None = None) -> int:
    """Writes the file; `argv` is the command line's when None."""
    parser = argparse.ArgumentParser(description=(__doc__ or "").splitlines()[0])
    for name in ("--questions", "--model", "--out"):
        parser.add_argument(name, type=Path, required=True)
    args = parser.parse_args(argv)
    lines = args.questions.read_text(encoding="utf-8").splitlines()
    made = rendered([json.loads(line) for line in lines if line.strip()], args.model)
    args.out.write_text(
        "".join(json.dumps(question, ensure_ascii=False) + "\n" for question in made),
        encoding="utf-8",
    )
    tokens = sum(each["n_tokens"] for question in made for each in question["render"].values())
    print(f"{len(made)} questions, {tokens} prompt tokens at both efforts")
    return 0


if __name__ == "__main__":
    sys.exit(main())
