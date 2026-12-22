"""Single-stream decode and prefill speed of the running model server, with a correctness check.

The method (specs/DREAMFERENCE_INFERENCE.md §5.3): one stream,
temperature 0, thinking off, a warm-up request per prompt, then the median of three, decode counted
net of time to first token. A comparison measures every arm with this script on the same night.
The A/B of specs/DREAMFERENCE_MODELS.md §2.2 runs it on both checkpoints.

Speed is worthless without evidence the output is still right (on SM121 a wrong kernel corrupts
silently), so each answer is checked: the prose must be words, the code must compile, the JSON must
parse as the asked-for array. A failed check is reported and makes the exit status 1.

    python3 scripts/decode_speed.py [--host http://localhost:8000] [--runs 3] [--out result.json]

`--out` writes the same `result.json` as `ragon-profile` (schema 1, specs/DREAMFERENCE_PROFILING.md),
so the two tools' files compare with one reader; this script fills the fields it measures and leaves
the machine and acceptance figures `null`.

Standard library only, so it runs from any Python. It talks to the model server and nothing else.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import re
import statistics
import sys
import time
import urllib.request
import uuid
from decimal import Decimal
from fractions import Fraction
from pathlib import Path
from typing import Any, Final

PROMPTS: Final[dict[str, str]] = {
    "prose": "Write a 500-word essay on the history of the printing press, in plain paragraphs.",
    "code": (
        "Write a Python implementation of a red-black tree with insert, delete and search, "
        "as one module. Reply with the code only, in one ```python block."
    ),
    "json": (
        "Return a JSON array of 25 objects describing fictional people, each with the keys id "
        "(an integer), name, email, city and age (an integer). Reply with the JSON only."
    ),
}
MAX_TOKENS: Final[int] = 512
# The prefill probe: 1,100 sentences are about 13,400 fresh tokens with Qwen3.8's tokenizer, the size
# of the production figure's prompt. A random first line keeps the prefix cache from serving any of it.
PREFILL_SENTENCES: Final[int] = 1_100

# The SSE sentinel that ends every stream; its payload is the terminator of the protocol, not data.
SSE_DONE: Final[str] = "data: [DONE]"
# The answer the prefill probe asks for, so its correctness check does not carry a magic string.
PREFILL_EXPECTED: Final[str] = "item42"
# What each kind of answer must contain.
# R51 (owner 2026-12-01): a published speed row has at least 3 repetitions and 400 words written.
PROSE_MIN_WORDS: Final[int] = 400
PUBLISH_MIN_RUNS: Final[int] = 3
# The prose answer needs room for 400 words (about 600 tokens); code and JSON keep MAX_TOKENS.
PROSE_MAX_TOKENS: Final[int] = 800
PROSE_TOPIC: Final[str] = "print"
CODE_CLASS: Final[str] = "class"
CODE_DEF: Final[str] = "def"
PEOPLE_NAME_KEY: Final[str] = "name"
# The kinds of answers, so the dispatcher does not carry magic strings.
KIND_PROSE: Final[str] = "prose"
KIND_CODE: Final[str] = "code"


def post_stream(host: str, model: str, content: str, max_tokens: int) -> dict[str, Any]:
    """One streamed chat completion: TTFT, decode time, tokens and the text."""
    body = json.dumps(
        {
            "model": model,
            "messages": [{"role": "user", "content": content}],
            "max_tokens": max_tokens,
            "temperature": 0,
            "stream": True,
            "stream_options": {"include_usage": True},
            "chat_template_kwargs": {"enable_thinking": False},
        }
    ).encode()
    request = urllib.request.Request(
        f"{host}/v1/chat/completions", data=body, headers={"Content-Type": "application/json"}
    )
    start = time.monotonic()
    text, usage, first, end = _read_stream(request)
    first = first or end
    tokens = int(usage.get("completion_tokens") or 0)
    decode_s = end - first
    return {
        "ttft_s": round(first - start, 3),
        "decode_s": round(decode_s, 3),
        "completion_tokens": tokens,
        "prompt_tokens": int(usage.get("prompt_tokens") or 0),
        "decode_tps": round((tokens - 1) / decode_s, 2) if tokens > 1 and decode_s > 0 else 0.0,
        "text": "".join(text),
    }


def _read_stream(
    request: urllib.request.Request,
) -> tuple[list[str], dict[str, Any], float, float]:
    """Drain the SSE response: the text pieces, the usage block, TTFT and the end time."""
    first: float | None = None
    text: list[str] = []
    usage: dict[str, Any] = {}
    with urllib.request.urlopen(request, timeout=900) as response:
        for raw in response:
            chunk, piece = _sse_line(raw)
            if chunk is None:
                continue
            if chunk.get("usage"):
                usage = chunk["usage"]
            if piece:
                first = _note_piece(piece, first, text)
    end = time.monotonic()
    return text, usage, first or end, end


def _note_piece(piece: str, first: float | None, text: list[str]) -> float | None:
    """Stash a content piece, stamping the first token's arrival time when it comes."""
    if first is None:
        first = time.monotonic()
    text.append(piece)
    return first


def _sse_line(raw: bytes) -> tuple[dict[str, Any] | None, str]:
    """One SSE line of the stream: the parsed chunk and its content, or `(None, "")` to skip."""
    line = raw.decode().strip()
    if not line.startswith("data: ") or line == SSE_DONE:
        return None, ""
    chunk: dict[str, Any] = json.loads(line[6:])
    piece = "".join(
        (choice.get("delta") or {}).get("content") or "" for choice in chunk.get("choices") or []
    )
    return chunk, piece


def correct(kind: str, text: str) -> tuple[bool, str]:
    """Whether an answer is plausibly right, and why not."""
    if kind == KIND_PROSE:
        return _prose_correct(text)
    if kind == KIND_CODE:
        return _code_correct(text)
    return _json_correct(text)


def _prose_correct(text: str) -> tuple[bool, str]:
    words = re.findall(r"[A-Za-z]{2,}", text)
    if len(words) < PROSE_MIN_WORDS or PROSE_TOPIC not in text.lower():
        return False, f"{len(words)} words, or the topic is missing"
    return True, ""


def _code_correct(text: str) -> tuple[bool, str]:
    match = re.search(r"```(?:python)?\n(.*?)(?:```|$)", text, re.S)
    source = match.group(1) if match else text
    # A reply cut at max_tokens may end mid-statement; compile what is complete.
    lines = source.splitlines()
    for cut in range(len(lines), max(len(lines) - 15, 0), -1):
        try:
            compile("\n".join(lines[:cut]), "<answer>", "exec")
        except SyntaxError:
            continue
        if CODE_CLASS in source and CODE_DEF in source:
            return True, ""
        return False, "no class or function definitions"
    return False, "the code does not compile"


def _json_correct(text: str) -> tuple[bool, str]:
    match = re.search(r"\[.*", text, re.S)
    candidate = match.group(0) if match else text
    candidate = candidate.split("```")[0]
    try:
        data = json.loads(candidate)
    except ValueError:
        # Cut at max_tokens: the objects that are complete must still parse.
        cut = candidate.rfind("},")
        try:
            data = json.loads(candidate[: cut + 1] + "]") if cut > 0 else None
        except ValueError:
            data = None
    if not _people(data):
        return False, "not a JSON array of people"
    return True, ""


def _people(data: object) -> bool:
    """Whether the parsed answer is a non-empty JSON array of people, each with the name key."""
    return (
        isinstance(data, list)
        and bool(data)
        and all(isinstance(o, dict) and PEOPLE_NAME_KEY in o for o in data)
    )


def server_info(host: str) -> dict[str, Any]:
    """SGLang's own speculative acceptance figure, when the server reports one."""
    try:
        with urllib.request.urlopen(f"{host}/get_server_info", timeout=10) as response:
            info = json.loads(response.read())
    except Exception:  # noqa: BLE001 - a best-effort probe, any failure means no figure
        return {}
    states = info.get("internal_states") or [{}]
    value = (states[0] or {}).get("avg_spec_accept_length")
    return {"avg_spec_accept_length": value} if value is not None else {}


def served_model(host: str) -> tuple[str, int | None]:
    """The id of the model the server reports and its max context, when it reports one."""
    with urllib.request.urlopen(f"{host}/v1/models", timeout=10) as response:
        entry = json.loads(response.read())["data"][0]
    return entry["id"], entry.get("max_model_len")


def refuse_unpublishable(runs: int, kinds: dict[str, dict[str, Any]]) -> None:
    """Refuse a speed row with fewer than 3 repetitions or fewer than 400 words written.

    Args:
        runs: The repetitions behind each figure.
        kinds: The per-kind entries; the prose entry carries `words`.

    Raises:
        ValueError: Naming what is too little.
    """
    if runs < PUBLISH_MIN_RUNS:
        raise ValueError(f"{runs} repetition(s): a published speed row needs {PUBLISH_MIN_RUNS}")
    words = kinds.get(KIND_PROSE, {}).get("words")
    if words is not None and words < PROSE_MIN_WORDS:
        raise ValueError(f"{words} words written: a published speed row needs {PROSE_MIN_WORDS}")


# The three bars of the Windows comparison (tracker #84): first word on a long prompt (lower is
# better), steady writing speed (higher), total throughput over concurrent sessions (higher).
BAR_TTFT: Final[str] = "ttft_long_s"
BAR_STEADY: Final[str] = "steady_tok_s"
BAR_CONCURRENT: Final[str] = "concurrent_tok_s"
SESSIONS_KEY: Final[str] = "sessions"
DECODE_ROWS: Final[str] = "decode"
BARS: Final[dict[str, bool]] = {BAR_TTFT: False, BAR_STEADY: True, BAR_CONCURRENT: True}
# The record fields both arms must agree on.
SAME_FIELDS: Final[tuple[str, ...]] = ("machine_id", "prompts_sha256")


def _median(values: list[float]) -> float:
    return statistics.median(values)


def bars_from_rows(rows: list[dict[str, Any]]) -> dict[str, dict[str, float]]:
    """Fold bench rows (one JSON object per request, as bench.py writes them) into the three bars.

    Same selection and aggregation as the recorded `analyze.py`. Long-prompt first word: median
    `ttft` of the `cold-<n>-*` rows per prompt length n. Steady writing: on the `code-*` rows of the
    `decode` row set (not the smoke or one-off sets, not session rows), tokens after the first over
    decode seconds pooled within each repeat, then the median over repeats. Concurrent: per session
    count, completion tokens over the wall time of the group, median over repeats.
    """
    ttft: dict[str, float] = {}
    for n in sorted({r["id"].split("-")[1] for r in rows if r["id"].startswith("cold-")}, key=int):
        ttft[n] = _median([r["ttft"] for r in rows if r["id"].startswith(f"cold-{n}-")])
    code = [
        r
        for r in rows
        if r["id"].startswith("code-") and SESSIONS_KEY not in r and r.get("rows") == DECODE_ROWS
    ]
    steady: dict[str, float] = {}
    if code:
        per_rep = []
        for rep in sorted({r.get("rep") for r in code}, key=lambda v: (v is None, v)):
            g = [r for r in code if r.get("rep") == rep]
            per_rep.append(
                sum(r["usage"]["completion_tokens"] - 1 for r in g) / sum(r["decode_s"] for r in g)
            )
        steady["all"] = _median(per_rep)
    concurrent: dict[str, float] = {}
    group = [r for r in rows if r.get(SESSIONS_KEY)]
    for n in sorted({r[SESSIONS_KEY] for r in group}):
        totals = []
        for rep in sorted({r["rep"] for r in group if r[SESSIONS_KEY] == n}):
            g = [r for r in group if r[SESSIONS_KEY] == n and r["rep"] == rep]
            wall = max(r["t_send"] + r["t_total"] for r in g) - min(r["t_send"] for r in g)
            totals.append(sum(r["usage"]["completion_tokens"] for r in g) / wall)
        concurrent[str(n)] = _median(totals)
    return {BAR_TTFT: ttft, BAR_STEADY: steady, BAR_CONCURRENT: concurrent}


def _text(arm: dict[str, Any], key: str) -> str:
    value = arm.get(key)
    if not isinstance(value, str) or not value.strip():
        raise ValueError(f"{key} missing: both arms must record it")
    return value


def _refuse_unproven(ours: dict[str, Any], other: dict[str, Any]) -> None:
    """Refuse a pair without the same named quality check, passed, on both arms."""
    checks = []
    for arm in (ours, other):
        quality = arm.get("quality")
        if not isinstance(quality, dict) or quality.get("passed") is not True:
            raise ValueError(f"quality proof missing or failed for {arm.get('engine', '?')}")
        checks.append(_text(quality, "check"))
    if checks[0] != checks[1]:
        raise ValueError("quality check differs: both arms must pass the same check")


def _reason(ours: dict[str, Any], other: dict[str, Any]) -> str:
    """The recorded reason for different weights or precision: nonblank text, or "" when absent.

    Raises:
        ValueError: When a record carries a reason that is not text (`true`, a number, an object).
    """
    found = ""
    for arm in (ours, other):
        value = arm.get("precision_reason")
        if value is None:
            continue
        if not isinstance(value, str):
            raise ValueError("precision_reason must be text, not " + type(value).__name__)
        found = found or value.strip()
    return found


def refuse_unmatched(ours: dict[str, Any], other: dict[str, Any]) -> None:
    """Refuse a comparison whose two arms are not like for like.

    Each record carries `machine_id`, `prompts_sha256`, `model` (the model identity, always the
    same), `weights` (the weight file's sha256 or name), `precision`, an optional
    `precision_reason`, `quality` ({"passed": true, "check": "<name>"}, the same check on both
    arms) and `bars`. Different weight files or precision of the same model need a recorded reason
    (the other engine cannot load the same file); a different model is never allowed.

    Raises:
        ValueError: Naming the first mismatch or missing proof.
    """
    for name in (*SAME_FIELDS, "model"):
        a, b = _text(ours, name), _text(other, name)
        if a != b:
            raise ValueError(f"{name} differs: {a!r} v {b!r}")
    reason = _reason(ours, other)
    if _text(ours, "weights") != _text(other, "weights") and not reason:
        raise ValueError(
            f"weights differ: {ours['weights']!r} v {other['weights']!r} with no recorded reason"
        )
    _refuse_unproven(ours, other)
    if _text(ours, "precision") != _text(other, "precision") and not reason:
        raise ValueError(
            f"precision differs ({ours['precision']} v {other['precision']}) "
            "with no recorded reason"
        )


MAX_EXPONENT: Final[int] = 5000


def _exact(value: object, label: str) -> Fraction:
    """A recorded bar value as an exact fraction, refusing non-numbers and non-positive values.

    JSON numbers are read as `Decimal` (see `_load_record`) so nothing is rounded before the
    comparison; an exponent beyond `MAX_EXPONENT` is refused instead of expanded.
    """
    if isinstance(value, bool) or not isinstance(value, (int, float, Decimal)):
        raise ValueError(f"{label} is not a number")
    if isinstance(value, Decimal):
        if not value.is_finite():
            raise ValueError(f"{label} is not a positive finite number")
        if abs(value.adjusted()) > MAX_EXPONENT:
            raise ValueError(f"{label} is out of range")
    elif isinstance(value, float):
        if not math.isfinite(value):
            raise ValueError(f"{label} is not a positive finite number")
    elif value.bit_length() > MAX_EXPONENT * 4:
        raise ValueError(f"{label} is out of range")
    exact = Fraction(value)
    if exact <= 0:
        raise ValueError(f"{label} is not a positive finite number")
    return exact


def _shown(value: Fraction) -> float | str:
    """A float for display when it is finite and not collapsed to zero, else exact text."""
    try:
        shown = float(value)
    except OverflowError:
        shown = math.inf
    if math.isfinite(shown) and shown != 0:
        return shown
    return f"{Decimal(value.numerator) / Decimal(value.denominator):.6E}"


def _bar_map(arm: dict[str, Any], bar: str) -> dict[str, Fraction]:
    bars = arm.get("bars")
    rows = bars.get(bar) if isinstance(bars, dict) else None
    if not isinstance(rows, dict) or not rows:
        raise ValueError(f"{bar}: missing or empty in {arm.get('engine', '?')}")
    return {key: _exact(value, f"{bar}[{key}]") for key, value in rows.items()}


def compare_bars(ours: dict[str, Any], other: dict[str, Any]) -> dict[str, Any]:
    """The three bars of `ours` against `other`, after refusing an unmatched pair.

    Per row the `ratio` is above 1 when ours is better: other/ours for the first word (lower is
    better), ours/other for speeds. A bar is met when no row of it is below 1, decided on the
    exact ratio before it is rounded for display. Both arms must cover the same rows.

    Raises:
        ValueError: From `refuse_unmatched`, on a missing, malformed or non-finite bar, or when
            the two arms do not cover the same rows.
    """
    for arm in (ours, other):
        if not isinstance(arm, dict):
            raise ValueError("a record is not a JSON object")
    refuse_unmatched(ours, other)
    bars: dict[str, Any] = {}
    for bar, higher_better in BARS.items():
        mine, theirs = _bar_map(ours, bar), _bar_map(other, bar)
        if set(mine) != set(theirs):
            raise ValueError(
                f"{bar}: rows differ ({sorted(mine)} v {sorted(theirs)}): unmeasured, not compared"
            )
        rows = {}
        for key in sorted(mine):
            a, b = mine[key], theirs[key]
            exact = a / b if higher_better else b / a
            ratio = _shown(exact)
            rows[key] = {
                "ours": _shown(a),
                "other": _shown(b),
                "ratio": round(ratio, 4) if isinstance(ratio, float) else ratio,
                "met": exact >= 1,
            }
        bars[bar] = {"rows": rows, "met": all(r["met"] for r in rows.values())}
    return {
        "machine_id": ours["machine_id"],
        "prompts_sha256": ours["prompts_sha256"],
        "model": ours["model"],
        "bars": bars,
        "all_met": all(b["met"] for b in bars.values()),
        "precision_reason": _reason(ours, other),
    }


def digest_report(arm: dict[str, Any], prompt_tokens: str, sessions: str) -> dict[str, Any]:
    """One arm as the scalar report the nightly digest (scripts/qa/windows_speed_digest.py) reads.

    Picks the named long-prompt length and session count out of the arm's bar maps: `box` is the
    machine id, `prompt_set` the prompts hash, and `first_word_s`, `writing_tps`, `sessions_tps`
    the three bars.

    Raises:
        ValueError: When the arm lacks the identity fields, the date, or a chosen row.
    """
    picks = ((BAR_TTFT, prompt_tokens), (BAR_STEADY, "all"), (BAR_CONCURRENT, sessions))
    values = []
    for bar, key in picks:
        rows = _bar_map(arm, bar)
        if key not in rows:
            raise ValueError(f"{bar}: no row {key!r} (have {sorted(rows)})")
        values.append(rows[key])
    shown = [_shown(v) for v in values]
    if not all(isinstance(v, float) for v in shown):
        raise ValueError("a bar is out of the range a scalar report can show")
    # The chosen rows are part of the identity: the digest only compares reports of the same
    # prompt set, so two different row choices of one arm can never be paired as a regression.
    return {
        "box": _text(arm, "machine_id"),
        "prompt_set": f"{_text(arm, 'prompts_sha256')}#prompt_tokens={prompt_tokens},sessions={sessions}",
        "rows": {"prompt_tokens": prompt_tokens, "sessions": sessions},
        "date": _text(arm, "date"),
        "bars": dict(zip(("first_word_s", "writing_tps", "sessions_tps"), shown, strict=True)),
    }


def result_json(
    model: str,
    host: str,
    runs: int,
    kinds: dict[str, dict[str, Any]],
    prefill: dict[str, Any] | None,
    failures: int,
) -> dict[str, Any]:
    """The `result.json` of ragon-profile (schema 1), single-stream, from this script's figures.

    Raises:
        ValueError: When the row has fewer than 3 repetitions or 400 words written (R51).
    """
    refuse_unpublishable(runs, kinds)
    figures: dict[str, Any] = {}
    for kind, entry in kinds.items():
        figures[kind] = {
            "ttft_s": {"median": entry["ttft_s"], "spread_pct": None, "n": runs},
            "cache_state": None,
            "prompt_tokens": None,
            "reused_tokens": None,
            "prefill_ms_per_1k": None,
            "decode_tok_s": entry["decode_tps"],
            "inter_token_gap_ms": None,
            "tokens_per_pass": None,
            "acceptance_pct": None,
            "draft_ms_per_step": None,
            "verify_ms_per_step": None,
            "step_period_ms": None,
            "energy_j_per_token": None,
        }
    if prefill:
        figures["prefill"] = {
            "prompt_tokens": prefill["prompt_tokens"],
            "ttft_s": prefill["ttft_s"],
            "prefill_tok_s": prefill["prefill_tps"],
        }
    same = sum(1 for e in kinds.values() if e["identical_runs"])
    state = "clean" if not failures else f"{failures} correctness check(s) failed"
    manifest = "\n".join(sorted(PROMPTS.values()))
    return {
        "schema": 1,
        "build": {"ragon_version": "n/a", "engine": "n/a", "model": model, "drafter": "n/a"},
        "flags": "production",
        "shape": {
            "name": "one-stream",
            "reps_counted": runs,
            "warmup_reps": 1,
            "streams": 1,
            "long_prefix_chars": None,
        },
        "workload_sha256": hashlib.sha256(manifest.encode()).hexdigest(),
        "window": "no window",
        "started_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "machine": {"node": host, "summary": None, "sm_clock_normal_mhz": None},
        "state": state,
        "identical": f"{same}/{len(kinds)}",
        "figures": figures,
        "verdict": (
            "no verdict (single arm; compare needs two runs)"
            if not failures
            else f"no verdict ({state})"
        ),
    }


def _no_constant(name: str) -> object:
    raise ValueError(f"{name} is not a JSON number")


def _load_record(path: str) -> object:
    """Read a recorded JSON file with exact numbers (decimals kept as `Decimal`, no NaN)."""
    return json.loads(
        Path(path).read_text(encoding="utf-8"), parse_float=Decimal, parse_constant=_no_constant
    )


def _recorded_mode(args: argparse.Namespace) -> int:
    """The two offline modes: --compare (exit 0 all met, 1 a bar lost, 2 refused) and --digest."""
    try:
        paths = args.compare or [args.digest]
        records = [_load_record(p) for p in paths]
        if args.compare:
            outcome = compare_bars(*records)
        else:
            if not isinstance(records[0], dict):
                raise ValueError("a record is not a JSON object")
            outcome = digest_report(records[0], args.prompt_tokens, args.sessions)
    except (ValueError, OSError, RecursionError) as err:  # JSONDecodeError is a ValueError
        print(f"refused: {err}", file=sys.stderr)  # noqa: T201
        return 2
    print(json.dumps(outcome, indent=2, allow_nan=False))  # noqa: T201
    return 0 if args.digest or outcome["all_met"] else 1


def main(argv: list[str] | None = None) -> int:
    """Run the three prompts and the prefill probe, report to stdout, exit 1 on any wrong answer."""
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--host", default="http://localhost:8000")
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument(
        "--compare",
        nargs=2,
        metavar=("OURS", "OTHER"),
        help="compare two recorded bar records (no server needed) and print the result",
    )
    parser.add_argument(
        "--digest",
        metavar="ARM",
        default=None,
        help="print one recorded arm as the scalar report of the nightly digest (see --prompt-tokens)",
    )
    parser.add_argument("--prompt-tokens", default="32768", help="long-prompt row for --digest")
    parser.add_argument("--sessions", default="4", help="session-count row for --digest")
    parser.add_argument("--out", default=None, help="write the full result as JSON here")
    parser.add_argument(
        "--no-prefill", action="store_true", help="skip the 13K-token prefill probe"
    )
    args = parser.parse_args(argv)
    if args.compare or args.digest:
        return _recorded_mode(args)
    if args.out and args.runs < PUBLISH_MIN_RUNS:
        parser.error(f"--out writes a publishable row: --runs must be at least {PUBLISH_MIN_RUNS}")
    model, context = served_model(args.host)
    result: dict[str, Any] = {
        "model": model,
        "max_model_len": context,
        "host": args.host,
        "when": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
        "runs": args.runs,
        "kinds": {},
    }
    failures = 0
    print(  # noqa: T201 - the report on stdout
        f"Model {model}: single stream, temperature 0, thinking off, median of {args.runs} after a warm-up"
    )
    for kind, prompt in PROMPTS.items():
        limit = PROSE_MAX_TOKENS if kind == KIND_PROSE else MAX_TOKENS
        post_stream(args.host, model, prompt, limit)
        before = server_info(args.host)
        runs = [post_stream(args.host, model, prompt, limit) for _ in range(args.runs)]
        ok, why = correct(kind, runs[-1]["text"])
        failures += 0 if ok else 1
        identical = len({r["text"] for r in runs}) == 1
        entry = {
            "decode_tps": statistics.median(r["decode_tps"] for r in runs),
            "ttft_s": statistics.median(r["ttft_s"] for r in runs),
            "completion_tokens": [r["completion_tokens"] for r in runs],
            "correct": ok,
            "why": why,
            "identical_runs": identical,
            "accept": server_info(args.host) or before,
            "sample": runs[-1]["text"][:400],
            "words": len(re.findall(r"[A-Za-z]{2,}", runs[-1]["text"])),
        }
        result["kinds"][kind] = entry
        print(  # noqa: T201 - the report on stdout
            f"  {kind:<6} {entry['decode_tps']:6.1f} tok/s  TTFT {entry['ttft_s']:.2f} s  "
            f"tokens {entry['completion_tokens']}  {'correct' if ok else 'WRONG: ' + why}"
            f"{'' if identical else '  (runs differ)'}"
        )
    if not args.no_prefill:
        filler = " ".join(f"item{i} is followed by item{i + 1}." for i in range(PREFILL_SENTENCES))
        prompt = f"Session {uuid.uuid4()}.\n{filler}\nWhich item follows item41? Answer with the item only."
        run = post_stream(args.host, model, prompt, 8)
        tps = run["prompt_tokens"] / run["ttft_s"] if run["ttft_s"] > 0 else 0.0
        ok = PREFILL_EXPECTED in run["text"]
        failures += 0 if ok else 1
        result["prefill"] = {
            "prompt_tokens": run["prompt_tokens"],
            "ttft_s": run["ttft_s"],
            "prefill_tps": round(tps, 1),
            "answer": run["text"][:80],
            "correct": ok,
        }
        print(  # noqa: T201 - the report on stdout
            f"  prefill {run['prompt_tokens']} tokens in {run['ttft_s']:.1f} s: {tps:,.0f} tok/s  "
            f"{'correct' if ok else 'WRONG: ' + run['text'][:40]!r}"
        )
    if args.out:
        with Path(args.out).open("w") as handle:
            json.dump(
                result_json(
                    model, args.host, args.runs, result["kinds"], result.get("prefill"), failures
                ),
                handle,
                indent=2,
            )
            handle.write("\n")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
