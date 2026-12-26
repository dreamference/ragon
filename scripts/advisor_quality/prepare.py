#!/usr/bin/env python3
"""Writes the questions of a set as the token ids that the packed advisor reads, one job a line.

    prepare.py PROMPTS TOKENIZER REFERENCE OUT --max-new low=2048 high=4096

PROMPTS has one {"id", "messages"[, "tools"]} a line. The packed program renders a chat at low effort and
without tools, so a job holds the ids of the rendered prompt instead. REFERENCE has the recorded answers:
where one exists, the ids must have its hash and its length, or nothing is written. Needs `tokenizers`.
"""

import argparse
import hashlib
import json
import sys
from pathlib import Path
from typing import Any

TOOLS_BEFORE = (
    "<|system|>\n# Tools\n\nYou may call one or more functions to assist with the user query.\n\nYou are "
    "provided with function signatures within <tools></tools> XML tags:\n<tools>\n"
)
TOOLS_AFTER = (
    "</tools>\n\nFor each function call, output the function name and arguments within the following XML "
    "format:\n<tool_call>{function-name}<arg_key>{arg-key-1}</arg_key><arg_value>{arg-value-1}</arg_value>"
    "<arg_key>{arg-key-2}</arg_key><arg_value>{arg-value-2}</arg_value>...</tool_call>"
)


def render(prompt: dict[str, Any], effort: str) -> str:
    """The model's chat template for user messages and tools; anything else is refused."""
    out = f"[gMASK]<sop><|system|>Reasoning Effort: {effort.capitalize()}"
    if tools := prompt.get("tools"):
        lines = (json.dumps(tool["function"], ensure_ascii=False) + "\n" for tool in tools)
        out += TOOLS_BEFORE + "".join(lines) + TOOLS_AFTER
    for message in prompt["messages"]:
        if message["role"] != "user" or not isinstance(message["content"], str):
            raise ValueError(f"{prompt['id']}: only a user's text can be rendered")
        out += "<|user|>" + message["content"]
    return out + "<|assistant|><think>"


def ids_sha256(ids: list[int]) -> str:
    """The hash that the reference rows give for a prompt."""
    return hashlib.sha256(json.dumps(ids).encode()).hexdigest()


def main() -> int:
    """Writes OUT; exit code 1 and no file when a prompt is not the recorded one."""
    from tokenizers import Tokenizer

    parser = argparse.ArgumentParser(description=(__doc__ or "").splitlines()[0])
    for name in ("prompts", "tokenizer", "reference", "out"):
        parser.add_argument(name, type=Path)
    parser.add_argument("--max-new", nargs="+", required=True, metavar="EFFORT=TOKENS")
    args = parser.parse_args()
    tokenizer = Tokenizer.from_file(str(args.tokenizer))
    rows = map(json.loads, args.reference.read_text(encoding="utf-8").splitlines())
    known = {(r["prompt_id"], r["effort"]): r for r in rows}
    jobs, checked = [], 0
    for line in args.prompts.read_text(encoding="utf-8").splitlines():
        prompt = json.loads(line)
        for effort, limit in (pair.split("=") for pair in args.max_new):
            ids = tokenizer.encode(render(prompt, effort), add_special_tokens=False).ids
            job = {"id": f"{prompt['id']} {effort}", "max_new": int(limit), "tokens": ids}
            if row := known.get((prompt["id"], effort)):
                want = (row["prompt_sha256"], row["n_prompt"], row["max_new"])
                if (ids_sha256(ids), len(ids), int(limit)) != want:
                    print(f"{job['id']}: not the recorded prompt; nothing was written")
                    return 1
                checked += 1
            jobs.append(job)
    args.out.write_text("".join(json.dumps(job) + "\n" for job in jobs), encoding="utf-8")
    print(f"{len(jobs)} jobs, {checked} of them equal to a recorded prompt of {len(known)}")
    return 0 if checked == len(known) else 1


if __name__ == "__main__":
    sys.exit(main())
