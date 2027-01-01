#!/usr/bin/env python3
"""Replay a phone-like conversation beside synthetic worker streams against a model server.

The phone asks a few questions; each question is three chat calls with a pause between calls (a
tool running) and a long pause between questions. N synthetic worker streams keep the server busy
with big prompts of their own. The run is made without and with `prompt_cache_key` (the engine
binds a session to it, so the phone's cached prompt survives the workers' traffic), and the time to
first token and the total time of each phone call are summarised as p50/p95 per stage.

Budgets (written, checked, exit status 1 when the keyed run breaks one):
  - first token of a follow-up call (call 2 or 3 of a question) with the key: <= 5 s;
  - first token of the first call of a question with the key: <= 30 s.

The text is synthetic words only. The server is named on the command line; nothing is read from
the machine's own configuration. Standard library only.

    python3 scripts/signal_latency_probe.py http://HOST:PORT --workers 3
"""

from __future__ import annotations

import argparse
import json
import random
import sys
import threading
import time
import urllib.request
from dataclasses import dataclass, field

FOLLOW_UP_TTFT_BUDGET_S = 5.0  # a follow-up call reuses the phone's cached prompt, so it starts at once
FIRST_QUESTION_TTFT_BUDGET_S = 30.0  # the first call of a question may wait behind a prefill
WORDS = "alpha beta gamma delta river stone cloud paper window garden copper silver orange violet table chair north south".split()


@dataclass
class Sample:
    """One phone call."""

    variant: str
    question: int
    call: int
    ttft_s: float
    total_s: float


@dataclass
class Args:
    url: str
    workers: int = 3
    questions: int = 3
    calls: int = 3
    prompt_tokens: int = 16_000
    tool_gap_s: float = 1.0
    question_gap_s: float = 40.0
    warmup_s: float = 45.0
    seed: int = 1
    variants: list[str] = field(default_factory=lambda: ["without", "with"])
    timeout_s: float = 600.0
    model: str = ""  # what the server lists; main() asks once, before any stream


def parse_args(argv: list[str]) -> Args:
    """The command line, validated; raises SystemExit on a bad one."""
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("url", help="model server base URL, e.g. http://host:8000")
    p.add_argument("--workers", type=int, default=3, help="synthetic worker streams (default 3)")
    p.add_argument("--questions", type=int, default=3)
    p.add_argument("--calls", type=int, default=3, help="chat calls per question")
    p.add_argument("--prompt-tokens", type=int, default=16_000, help="size of the phone's prompt, about one token a word")
    p.add_argument("--tool-gap", type=float, default=1.0, help="seconds between the calls of a question")
    p.add_argument("--question-gap", type=float, default=40.0, help="seconds between questions")
    p.add_argument("--warmup", type=float, default=45.0, help="seconds the workers run before the phone starts")
    p.add_argument("--seed", type=int, default=1)
    p.add_argument("--variant", choices=["without", "with", "both"], default="both", help="run without the key, with it, or both")
    p.add_argument("--timeout", type=float, default=600.0)
    ns = p.parse_args(argv)
    if not ns.url.startswith(("http://", "https://")):
        p.error("url must start with http:// or https://")
    for name in ("workers", "questions", "calls", "prompt_tokens"):
        if getattr(ns, name) < (0 if name == "workers" else 1):
            p.error(f"--{name.replace('_', '-')} is too small")
    for name in ("tool_gap", "question_gap", "warmup"):
        if getattr(ns, name) < 0:
            p.error(f"--{name.replace('_', '-')} cannot be negative")
    variants = ["without", "with"] if ns.variant == "both" else [ns.variant]
    return Args(ns.url.rstrip("/"), ns.workers, ns.questions, ns.calls, ns.prompt_tokens, ns.tool_gap,
                ns.question_gap, ns.warmup, ns.seed, variants, ns.timeout)


def percentile(values: list[float], pct: float) -> float:
    """Nearest-rank percentile; 0.0 for no values."""
    if not values:
        return 0.0
    ordered = sorted(values)
    rank = max(1, -(-len(ordered) * pct // 100))
    return ordered[int(rank) - 1]


def stats(values: list[float]) -> dict[str, float]:
    return {"n": len(values), "p50": percentile(values, 50), "p95": percentile(values, 95)}


def summarize(samples: list[Sample]) -> dict[str, dict[str, dict[str, float]]]:
    """Per variant, per group (first-of-question, follow-up), p50/p95 of ttft and total."""
    out: dict[str, dict[str, dict[str, float]]] = {}
    for variant in sorted({s.variant for s in samples}):
        mine = [s for s in samples if s.variant == variant]
        groups = {"first": [s for s in mine if s.call == 0], "follow-up": [s for s in mine if s.call > 0]}
        for group, rows in groups.items():
            for stage, key in (("ttft", "ttft_s"), ("total", "total_s")):
                out.setdefault(variant, {})[f"{group} {stage}"] = stats([getattr(s, key) for s in rows])
    return out


def check_budgets(summary: dict[str, dict[str, dict[str, float]]]) -> list[str]:
    """What the keyed run's p95 breaks; empty when it keeps both budgets."""
    keyed = summary.get("with")
    if not keyed:
        return []
    broken = []
    follow = keyed.get("follow-up ttft", {})
    if follow.get("n") and follow["p95"] > FOLLOW_UP_TTFT_BUDGET_S:
        broken.append(f"follow-up first token p95 {follow['p95']:.2f}s > {FOLLOW_UP_TTFT_BUDGET_S:.0f}s with the key")
    first = keyed.get("first ttft", {})
    if first.get("n") and first["p95"] > FIRST_QUESTION_TTFT_BUDGET_S:
        broken.append(f"first-question first token p95 {first['p95']:.2f}s > {FIRST_QUESTION_TTFT_BUDGET_S:.0f}s with the key")
    return broken


def text(rng: random.Random, tokens: int) -> str:
    return " ".join(rng.choice(WORDS) for _ in range(tokens))


def served_model(url: str) -> str:
    """The first model the server lists; raises ValueError with the reason when there is none."""
    try:
        with urllib.request.urlopen(url + "/v1/models", timeout=5) as resp:
            name = json.load(resp)["data"][0]["id"]
    except OSError as error:
        refused = getattr(error, "code", 0) in (401, 403)
        raise ValueError("wants a key for its model list" if refused else "does not answer") from error
    except (ValueError, KeyError, IndexError, TypeError):
        name = None
    if not isinstance(name, str) or not name:
        raise ValueError("lists no model")
    return name


def chat(url: str, model: str, messages: list[dict], key: str | None, max_tokens: int, timeout: float) -> tuple[float, float, str]:
    """One streamed chat call: (seconds to first token, total seconds, reply)."""
    body = {"model": model, "messages": messages, "max_tokens": max_tokens, "stream": True, "temperature": 0,
            "chat_template_kwargs": {"enable_thinking": False}}
    if key:
        body["prompt_cache_key"] = key
    req = urllib.request.Request(url + "/v1/chat/completions", data=json.dumps(body).encode(), headers={"Content-Type": "application/json"})
    start = time.monotonic()
    first = None
    reply: list[str] = []
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        for line in resp:
            line = line.strip()
            if not line.startswith(b"data:") or line == b"data: [DONE]":
                continue
            choices = json.loads(line[5:]).get("choices") or [{}]
            delta = choices[0].get("delta", {}).get("content") or ""
            if delta and first is None:
                first = time.monotonic() - start
            reply.append(delta)
    total = time.monotonic() - start
    return (first if first is not None else total), total, "".join(reply)


def worker(args: Args, n: int, keyed: bool, stop: threading.Event) -> None:
    rng = random.Random(args.seed * 100 + n)
    key = f"w{n}-{args.seed}" if keyed else None
    messages = [{"role": "system", "content": text(rng, 4000)}, {"role": "user", "content": text(rng, args.prompt_tokens)}]
    while not stop.is_set():
        try:
            _, _, reply = chat(args.url, args.model, messages, key, 120, args.timeout_s)
        except OSError:
            stop.wait(1.0)
            continue
        messages += [{"role": "assistant", "content": reply or "ok"}, {"role": "user", "content": text(rng, 300)}]
        stop.wait(args.tool_gap_s)


def run_variant(args: Args, variant: str, log=lambda line: None) -> list[Sample]:
    """The phone's conversation beside the workers, keyed (`with`) or not (`without`)."""
    keyed = variant == "with"
    stop = threading.Event()
    threads = [threading.Thread(target=worker, args=(args, n, keyed, stop), daemon=True) for n in range(args.workers)]
    for t in threads:
        t.start()
    samples: list[Sample] = []
    try:
        if args.workers:
            time.sleep(args.warmup_s)
        rng = random.Random(args.seed * 100 + 99)
        key = f"phone-{args.seed}" if keyed else None
        system = text(rng, max(1, args.prompt_tokens * 3 // 4))
        messages = [{"role": "system", "content": system}, {"role": "user", "content": text(rng, max(1, args.prompt_tokens // 4))}]
        for q in range(args.questions):
            for c in range(args.calls):
                ttft, total, reply = chat(args.url, args.model, messages, key, 150, args.timeout_s)
                samples.append(Sample(variant, q, c, ttft, total))
                log(f"{variant} q{q} c{c} ttft {ttft:.2f}s total {total:.2f}s")
                messages += [{"role": "assistant", "content": reply or "ok"}, {"role": "user", "content": text(rng, 200)}]
                time.sleep(args.tool_gap_s)
            if q < args.questions - 1:
                time.sleep(args.question_gap_s)
    finally:
        stop.set()
    return samples


def render(summary: dict[str, dict[str, dict[str, float]]]) -> str:
    lines = ["variant  stage                 n     p50 s     p95 s"]
    for variant, rows in summary.items():
        for stage, s in rows.items():
            lines.append(f"{variant:<8} {stage:<20} {int(s['n']):>3} {s['p50']:>9.2f} {s['p95']:>9.2f}")
    return "\n".join(lines)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(sys.argv[1:] if argv is None else argv)
    try:
        args.model = served_model(args.url)
    except ValueError as error:
        print(f"{args.url}/v1/models {error}: nothing was measured", file=sys.stderr)
        return 1
    samples: list[Sample] = []
    for variant in args.variants:
        samples += run_variant(args, variant, lambda line: print(line, file=sys.stderr, flush=True))
    summary = summarize(samples)
    print(render(summary))
    broken = check_budgets(summary)
    for line in broken:
        print(f"BUDGET BROKEN: {line}")
    if not broken and "with" in summary:
        print(f"budgets kept: follow-up <= {FOLLOW_UP_TTFT_BUDGET_S:.0f}s, first question <= {FIRST_QUESTION_TTFT_BUDGET_S:.0f}s (with the key)")
    return 1 if broken else 0


if __name__ == "__main__":
    sys.exit(main())
