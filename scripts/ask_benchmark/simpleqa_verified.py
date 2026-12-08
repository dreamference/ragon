"""SimpleQA Verified through Ragon's Ask, graded by the benchmark's official autorater prompt.

The 1,000 questions are Google DeepMind's (MIT licence), downloaded unchanged from a pinned
Hugging Face commit and checked by SHA-256; the grader prompt is the paper's Appendix A, kept in
simpleqa_verified_grader_prompt.txt. Each question goes through `ragon web ask`, the route the Ask
surface uses (the model with its search and tools). Specs: docs/dev/ask-benchmark.md.

    .venv/bin/python scripts/ask_benchmark/simpleqa_verified.py --column web --limit 10 --out DIR
    .venv/bin/python scripts/ask_benchmark/simpleqa_verified.py --summary DIR
"""

from __future__ import annotations

import argparse
import csv
import hashlib
import io
import json
import os
import random
import re
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

DATA_COMMIT = "0dc97e0d28d8233463e005cdc4475cc2a13ba2dc"
DATA_URL = (
    f"https://huggingface.co/datasets/google/simpleqa-verified/resolve/{DATA_COMMIT}/"
    "simpleqa_verified.csv"
)
DATA_SHA256 = "b5db21155444763543fe31b67e7cf28ce2bb225742a5b889421c5f182e2f92f5"
PROMPT_FILE = Path(__file__).with_name("simpleqa_verified_grader_prompt.txt")
OFFICIAL_GRADER = "gpt-4.1-2025-04-14"
OPENAI, SERVED, WEB, OFF = "openai", "served", "web", "off"
LETTERS = {"A": "correct", "B": "incorrect", "C": "not_attempted"}
LEAK_MARKS = ("simpleqa", "simple-evals", "huggingface.co/datasets", "kaggle.com/benchmarks")


def fetch(url: str, cache: Path) -> bytes:
    """Return the file at `url`, from the cache when present."""
    if not cache.exists():
        cache.parent.mkdir(parents=True, exist_ok=True)
        with urllib.request.urlopen(url, timeout=120) as response:
            cache.write_bytes(response.read())
    return cache.read_bytes()


def load_official(root: Path) -> tuple[list[dict], str, dict]:
    """Return (questions, grader template, sha256s); the data hash must match the pinned one."""
    data = fetch(DATA_URL, root / "simpleqa_verified.csv")
    digest = hashlib.sha256(data).hexdigest()
    if digest != DATA_SHA256:
        raise SystemExit(f"simpleqa_verified.csv differs from the pinned file: {digest}")
    template = PROMPT_FILE.read_text(encoding="utf-8").strip()
    rows = list(csv.DictReader(io.StringIO(data.decode("utf-8"))))
    hashes = {"data": digest, "prompt": hashlib.sha256(template.encode()).hexdigest()}
    return rows, template, hashes


def pick(rows: list[dict], limit: int | None) -> list[tuple[int, dict]]:
    """A reproducible subset (random.Random(0).sample; ours, not the benchmark's), else every row."""
    indexed = list(enumerate(rows))
    return random.Random(0).sample(indexed, limit) if limit else indexed


def ask(question: str, port: int, limit_s: int) -> tuple[str, float]:
    """One question through the Ask route; returns (answer text, seconds)."""
    start = time.time()
    done = subprocess.run(
        ["ragon", "web", "ask", "--port", str(port), question],
        capture_output=True,
        text=True,
        timeout=limit_s,
        check=False,
    )
    return done.stdout.strip(), time.time() - start


def grade_prompt(template: str, question: str, target: str, answer: str) -> str:
    """The official grader prompt, filled exactly as the official code does."""
    return template.format(question=question, target=target, predicted_answer=answer)


def chat(url: str, model: str, key: str | None, prompt: str) -> str:
    """One chat completion at temperature 0."""
    body = {
        "model": model,
        "temperature": 0,
        "max_tokens": 2048,
        "messages": [{"role": "user", "content": prompt}],
    }
    headers = {"Content-Type": "application/json"}
    if key:
        headers["Authorization"] = f"Bearer {key}"
    request = urllib.request.Request(url, json.dumps(body).encode(), headers)
    with urllib.request.urlopen(request, timeout=600) as response:
        return json.load(response)["choices"][0]["message"]["content"] or ""


def letter(text: str) -> str:
    """The official parse: first A, B or C in the grader's reply, else C."""
    found = re.search(r"(A|B|C)", text)
    return found.group(0) if found else "C"


def grade(kind: str, template: str, row: dict, answer: str, model_port: int) -> str:
    """Grade one answer with the served model or the official OpenAI grader."""
    prompt = grade_prompt(template, row["problem"], row["answer"], answer)
    if kind == OPENAI:
        key = os.environ["OPENAI_API_KEY"]
        return letter(
            chat("https://api.openai.com/v1/chat/completions", OFFICIAL_GRADER, key, prompt)
        )
    models = json.load(
        urllib.request.urlopen(f"http://127.0.0.1:{model_port}/v1/models", timeout=30)
    )
    return letter(
        chat(
            f"http://127.0.0.1:{model_port}/v1/chat/completions",
            models["data"][0]["id"],
            None,
            prompt,
        )
    )


def airgapped_level() -> str:
    """The node's /airgapped level, as the product reports it."""
    out = subprocess.run(
        ["ragon", "airgapped", "--json"], capture_output=True, text=True, check=True
    )
    return json.loads(out.stdout)["level"]


def done_ids(path: Path) -> set[int]:
    """Question ids already in the results file (resume)."""
    if not path.exists():
        return set()
    return {json.loads(line)["id"] for line in path.read_text().splitlines() if line.strip()}


def summarize(records: list[dict], grader: str) -> dict:
    """Official metrics: correct, incorrect, not attempted, accuracy given attempted, F1."""
    n = len(records) or 1
    count = {name: sum(1 for r in records if r.get(grader) == name) for name in LETTERS.values()}
    correct, incorrect = count["correct"] / n, count["incorrect"] / n
    attempted = correct + incorrect
    given = correct / attempted if attempted else 0.0
    f1 = 2 * given * correct / (given + correct) if given + correct else 0.0
    return {
        "n": len(records),
        **{k: v / n for k, v in count.items()},
        "accuracy_given_attempted": given,
        "f1": f1,
    }


def table(out: Path) -> str:
    """A markdown table of every results file in `out` (one row per column and grader)."""
    lines = [
        "| column | grader | n | correct | incorrect | not attempted | acc. given attempted | F1 |",
        "|---|---|---|---|---|---|---|---|",
    ]
    for path in sorted(out.glob("results-*.jsonl")):
        records = [json.loads(line) for line in path.read_text().splitlines() if line.strip()]
        for grader in ("served", "openai"):
            graded = [r for r in records if grader in r]
            if graded:
                s = summarize(graded, grader)
                lines.append(
                    f"| {path.stem[8:]} | {grader} | {s['n']} | {s['correct']:.3f} | {s['incorrect']:.3f} | "
                    f"{s['not_attempted']:.3f} | {s['accuracy_given_attempted']:.3f} | {s['f1']:.3f} |"
                )
    return "\n".join(lines)


def agreement(out: Path) -> str:
    """Served-vs-official grader agreement on the questions graded by both."""
    both = []
    for path in sorted(out.glob("results-*.jsonl")):
        both += [
            r
            for r in (json.loads(x) for x in path.read_text().splitlines() if x.strip())
            if SERVED in r and OPENAI in r
        ]
    if not both:
        return "agreement: no question graded by both"
    same = sum(1 for r in both if r[SERVED] == r[OPENAI])
    return f"agreement served vs official grader: {same}/{len(both)} = {same / len(both):.3f}"


def run(args: argparse.Namespace) -> int:
    """Ask, grade and record every picked question; resumable."""
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    rows, template, hashes = load_official(Path(args.cache))
    level = airgapped_level()
    if (args.column == WEB) == (level != OFF):
        raise SystemExit(
            f"column {args.column} needs /airgapped {'off' if args.column == WEB else 'on'}; it is {level}"
        )
    results = out / f"results-{args.column}.jsonl"
    (out / "manifest.json").write_text(
        json.dumps(
            {
                "hashes": hashes,
                "grader_official": OFFICIAL_GRADER,
                "limit": args.limit,
                "airgapped": level,
            },
            indent=1,
        )
    )
    seen = done_ids(results)
    for number, row in pick(rows, args.limit):
        if number in seen:
            continue
        try:
            answer, seconds = ask(row["problem"], args.port, args.ask_limit)
        except subprocess.TimeoutExpired:
            answer, seconds = "", float(args.ask_limit)
        record = {
            "id": number,
            "answer": answer,
            "seconds": round(seconds, 1),
            "leak": any(m in answer.lower() for m in LEAK_MARKS),
            "cites_golden": any(u and u in answer for u in row["urls"].split(",")),
        }
        for kind in args.grader:
            record[kind] = LETTERS[grade(kind, template, row, answer, args.model_port)]
        with results.open("a") as handle:
            handle.write(json.dumps(record) + "\n")
    sys.stdout.write(table(out) + "\n" + agreement(out) + "\n")
    return 0


def main(argv: list[str] | None = None) -> int:
    """Entry point."""
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--out", default="ask-benchmark-run", help="results folder")
    parser.add_argument(
        "--cache", default=str(Path.home() / ".cache/dreamference/ask-benchmark/simpleqa")
    )
    parser.add_argument("--column", choices=["web", "airgapped"], default="web")
    parser.add_argument(
        "--limit",
        type=int,
        default=None,
        help="smoke-test subset size (a deviation: the score is for all 1000); default all 1000",
    )
    parser.add_argument("--port", type=int, default=3100, help="ragon web port")
    parser.add_argument(
        "--model-port", type=int, default=8000, help="model server port (the served grader)"
    )
    parser.add_argument("--ask-limit", type=int, default=600, help="seconds per question")
    parser.add_argument("--grader", nargs="+", choices=["served", "openai"], default=["served"])
    parser.add_argument(
        "--summary", metavar="DIR", help="print the table of a results folder and stop"
    )
    args = parser.parse_args(argv)
    if args.summary:
        sys.stdout.write(table(Path(args.summary)) + "\n" + agreement(Path(args.summary)) + "\n")
        return 0
    return run(args)


if __name__ == "__main__":
    sys.exit(main())
