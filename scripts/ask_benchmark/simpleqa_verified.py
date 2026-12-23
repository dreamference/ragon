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
DATA_NAME, PROMPT_NAME, SUMS_NAME = "simpleqa_verified.csv", "grader_prompt.txt", "checksums.json"
PROMPT_FILE = Path(__file__).with_name("simpleqa_verified_grader_prompt.txt")
SERVED, WEB, OFF = "served", "web", "off"
AGREE_SAMPLE = 100
LETTERS = {"A": "correct", "B": "incorrect", "C": "not_attempted"}
LEAK_MARKS = ("simpleqa", "simple-evals", "huggingface.co/datasets", "kaggle.com/benchmarks")


def sha256(data: bytes) -> str:
    """Hex SHA-256 of `data`."""
    return hashlib.sha256(data).hexdigest()


def install_data(store: Path, source: Path | None) -> None:
    """The one place that may touch the network: store the question set once, with checksums.

    `source` is a local copy of the CSV (offline install); without it the pinned Hugging Face
    commit is downloaded. Either way the bytes must match the pinned SHA-256.
    """
    if source:
        data = source.read_bytes()
    else:
        with urllib.request.urlopen(DATA_URL, timeout=120) as response:
            data = response.read()
    if sha256(data) != DATA_SHA256:
        raise SystemExit(f"the question set differs from the pinned file: {sha256(data)}")
    store.mkdir(parents=True, exist_ok=True)
    prompt = PROMPT_FILE.read_bytes()
    files = {DATA_NAME: data, PROMPT_NAME: prompt}
    for name, blob in files.items():
        (store / name).write_bytes(blob)
        (store / name).chmod(0o444)
    sums = {name: sha256(blob) for name, blob in files.items()} | {"data_commit": DATA_COMMIT}
    (store / SUMS_NAME).write_text(json.dumps(sums, indent=1))


def load_official(store: Path) -> tuple[list[dict], str, dict]:
    """Return (questions, grader template, sha256s) from the local store; never the network."""
    try:
        sums = json.loads((store / SUMS_NAME).read_text())
        data = (store / DATA_NAME).read_bytes()
        template_bytes = (store / PROMPT_NAME).read_bytes()
    except FileNotFoundError:
        raise SystemExit(f"no question set in {store}: run once with --install-data") from None
    if sha256(data) != sums[DATA_NAME] or sha256(template_bytes) != sums[PROMPT_NAME]:
        raise SystemExit(f"the files in {store} do not match their checksums")
    if sums[DATA_NAME] != DATA_SHA256:
        raise SystemExit("the stored question set is not the pinned SimpleQA Verified file")
    rows = list(csv.DictReader(io.StringIO(data.decode("utf-8"))))
    template = template_bytes.decode("utf-8").strip()
    return rows, template, {"data": sums[DATA_NAME], "prompt": sums[PROMPT_NAME]}


def pick(rows: list[dict], limit: int | None) -> list[tuple[int, dict]]:
    """A reproducible subset (random.Random(0).sample; ours, not the benchmark's), else every row."""
    indexed = list(enumerate(rows))
    return random.Random(0).sample(indexed, limit) if limit else indexed


class AskError(Exception):
    """`ragon web ask` exited with an error: there is no answer to grade, so the question is retried."""


def ask(question: str, port: int, limit_s: int) -> tuple[str, float]:
    """One question through the Ask route; returns (answer text, seconds).

    Raises:
        AskError: the command exited nonzero (no server, a refused connection).
    """
    start = time.time()
    done = subprocess.run(
        ["ragon", "web", "ask", "--port", str(port), question],
        capture_output=True,
        text=True,
        timeout=limit_s,
        check=False,
    )
    if done.returncode != 0:
        raise AskError(f"exit {done.returncode}: {done.stderr.strip()[-200:]}")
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


class GradeCache:
    """Gradings by (grader model, filled prompt): an identical question, target and answer is graded once."""

    def __init__(self, path: Path) -> None:
        """Load the JSON-lines file at `path` if it exists."""
        self.path = path
        self.items: dict[str, str] = {}
        if path.exists():
            self.items = {r["key"]: r["letter"] for r in load(path)}

    def get(self, key: str) -> str | None:
        """The stored letter, or None."""
        return self.items.get(key)

    def put(self, key: str, value: str) -> None:
        """Remember and append one grading."""
        self.items[key] = value
        with self.path.open("a") as handle:
            handle.write(json.dumps({"key": key, "letter": value}) + "\n")


def grade(template: str, row: dict, answer: str, model_port: int, cache: GradeCache) -> str:
    """Grade one answer with the served model and the official prompt, unchanged; cached."""
    prompt = grade_prompt(template, row["problem"], row["answer"], answer)
    models = json.load(
        urllib.request.urlopen(f"http://127.0.0.1:{model_port}/v1/models", timeout=30)
    )
    model = models["data"][0]["id"]
    key = sha256(json.dumps([model, prompt]).encode())
    found = cache.get(key)
    if found:
        return found
    reply = letter(chat(f"http://127.0.0.1:{model_port}/v1/chat/completions", model, None, prompt))
    cache.put(key, reply)
    return reply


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


def load(path: Path) -> list[dict]:
    """The records of one JSON-lines file."""
    return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]


def table(out: Path) -> str:
    """A markdown table of every results file in `out` (one row per column)."""
    lines = [
        "| column | grader | n | correct | incorrect | not attempted | acc. given attempted | F1 |",
        "|---|---|---|---|---|---|---|---|",
    ]
    for path in sorted(out.glob("results-*.jsonl")):
        records = load(path)
        if records:
            s = summarize(records, SERVED)
            lines.append(
                f"| {path.stem[8:]} | served | {s['n']} | {s['correct']:.3f} | {s['incorrect']:.3f} | "
                f"{s['not_attempted']:.3f} | {s['accuracy_given_attempted']:.3f} | {s['f1']:.3f} |"
            )
    return "\n".join(lines)


def agree_export(out: Path, template: str, rows: list[dict]) -> int:
    """Write the grading prompts of a fixed 100-item sample for the worker model."""
    pool = [(path.stem[8:], r) for path in sorted(out.glob("results-*.jsonl")) for r in load(path)]
    sample = random.Random(1).sample(pool, min(AGREE_SAMPLE, len(pool)))
    with (out / "agree-prompts.jsonl").open("w") as handle:
        for column, r in sample:
            row = rows[r["id"]]
            prompt = grade_prompt(template, row["problem"], row["answer"], r["answer"])
            handle.write(json.dumps({"column": column, "id": r["id"], "prompt": prompt}) + "\n")
    return len(sample)


def agreement(out: Path) -> str:
    """Served-vs-worker grader agreement on the sample (agree-worker.jsonl: column, id, letter)."""
    path = out / "agree-worker.jsonl"
    if not path.exists():
        return "agreement served vs worker model: no worker grades yet"
    mine = {
        (c, r["id"]): r[SERVED]
        for c in (p.stem[8:] for p in out.glob("results-*.jsonl"))
        for r in load(out / f"results-{c}.jsonl")
    }
    pairs = [
        (mine[(w["column"], w["id"])], LETTERS[letter(w["letter"])])
        for w in load(path)
        if (w["column"], w["id"]) in mine
    ]
    same = sum(1 for a, b in pairs if a == b)
    return (
        f"agreement served vs worker model: {same}/{len(pairs)} = {same / max(len(pairs), 1):.3f}"
    )


def import_worker_grades(folder: Path, source: Path) -> None:
    """Store the worker's grades once they are one A, B or C for each exported (column, id).

    Raises:
        SystemExit: a record is missing, repeated, outside the sample or has another label;
            the grades already stored are left as they were.
    """
    sample = {(r["column"], r["id"]) for r in load(folder / "agree-prompts.jsonl")}
    records = load(source)
    graded = [(r.get("column"), r.get("id")) for r in records]
    repeated = len(graded) - len(set(graded))
    outside = len(set(graded) - sample)
    missing = len(sample - set(graded))
    labels = sum(1 for r in records if r.get("letter") not in LETTERS)
    if repeated or outside or missing or labels:
        raise SystemExit(
            f"worker grades refused: {missing} missing, {repeated} repeated, "
            f"{outside} not in the sample, {labels} not A, B or C"
        )
    (folder / "agree-worker.jsonl").write_text(source.read_text())


def record_settings(out: Path, column: str, hashes: dict, settings: dict) -> None:
    """Keep each column's settings in manifest.json, refusing a resume that changes them.

    Raises:
        SystemExit: the folder's results were made from another question set, or this column's
            with other settings or none recorded; nothing is changed.
    """
    path = out / "manifest.json"
    manifest = json.loads(path.read_text()) if path.exists() else {"hashes": hashes, "columns": {}}
    previous = manifest.get("columns", {}).get(column)
    if manifest.get("hashes") != hashes:
        raise SystemExit(f"{out} holds another question set or grader prompt: use a new --out")
    if done_ids(out / f"results-{column}.jsonl") and previous != settings:
        raise SystemExit(
            f"the {column} results in {out} were made with {previous}, not {settings}: "
            "resume with the same settings or use a new --out"
        )
    manifest.setdefault("columns", {})[column] = settings
    path.write_text(json.dumps(manifest, indent=1))


def run(args: argparse.Namespace) -> int:
    """Ask, grade and record every picked question; resumable."""
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    rows, template, hashes = load_official(Path(args.store))
    grades = GradeCache(Path(args.store) / "grades.jsonl")
    level = airgapped_level()
    if (args.column == WEB) == (level != OFF):
        raise SystemExit(
            f"column {args.column} needs /airgapped {'off' if args.column == WEB else 'on'}; it is {level}"
        )
    results = out / f"results-{args.column}.jsonl"
    settings = {"limit": args.limit, "airgapped": level, "ask_limit": args.ask_limit}
    record_settings(out, args.column, hashes, settings)
    seen = done_ids(results)
    failed = 0
    for number, row in pick(rows, args.limit):
        if number in seen:
            continue
        try:
            answer, seconds = ask(row["problem"], args.port, args.ask_limit)
        except subprocess.TimeoutExpired:
            answer, seconds = "", float(args.ask_limit)
        except AskError as error:
            failed += 1
            sys.stderr.write(f"question {number} not recorded, ask failed: {error}\n")
            continue
        record = {
            "id": number,
            "answer": answer,
            "seconds": round(seconds, 1),
            "leak": any(m in answer.lower() for m in LEAK_MARKS),
            "cites_golden": any(u and u in answer for u in row["urls"].split(",")),
        }
        record[SERVED] = LETTERS[grade(template, row, answer, args.model_port, grades)]
        with results.open("a") as handle:
            handle.write(json.dumps(record) + "\n")
    sys.stdout.write(table(out) + "\n" + agreement(out) + "\n")
    if failed:
        sys.stderr.write(f"{failed} questions failed and are not recorded: run again to retry\n")
    return 1 if failed else 0


def main(argv: list[str] | None = None) -> int:
    """Entry point."""
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--out", default="ask-benchmark-run", help="results folder")
    parser.add_argument(
        "--store",
        default=str(Path.home() / ".local/share/dreamference/ask-benchmark/simpleqa-verified"),
        help="the local copy of the question set, its checksums and the grading cache",
    )
    parser.add_argument(
        "--install-data",
        nargs="?",
        const="",
        metavar="CSV",
        help="store the question set once (downloads the pinned file unless a local CSV is given)",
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
    parser.add_argument(
        "--agree-export", metavar="DIR", help="write the 100 worker-model grading prompts and stop"
    )
    parser.add_argument(
        "--agree-import", nargs=2, metavar=("DIR", "FILE"), help="store the worker's grades"
    )
    parser.add_argument(
        "--summary", metavar="DIR", help="print the table of a results folder and stop"
    )
    args = parser.parse_args(argv)
    if args.install_data is not None:
        install_data(Path(args.store), Path(args.install_data) if args.install_data else None)
        sys.stdout.write(f"stored in {args.store}\n")
        return 0
    if args.agree_export:
        rows, template, _ = load_official(Path(args.store))
        count = agree_export(Path(args.agree_export), template, rows)
        sys.stdout.write(f"{count} prompts in {args.agree_export}/agree-prompts.jsonl\n")
        return 0
    if args.agree_import:
        folder, source = Path(args.agree_import[0]), Path(args.agree_import[1])
        import_worker_grades(folder, source)
        sys.stdout.write(agreement(folder) + "\n")
        return 0
    if args.summary:
        sys.stdout.write(table(Path(args.summary)) + "\n" + agreement(Path(args.summary)) + "\n")
        return 0
    return run(args)


if __name__ == "__main__":
    sys.exit(main())
