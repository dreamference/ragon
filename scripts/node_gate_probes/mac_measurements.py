"""Measurements for Mac node gate rows G4, G5, G6 and G8.

Run the probes through node_gate_evidence.sh. Paths below refer to the candidate
engine build, its model and the untouched outputs of the planned measurements.

G4: NODE_GATE_MAC_DECODE_TRACE points to the candidate's one-stream AgentLong
capture. Export each turn's plain, speculative and repeat token IDs and each
speculative step's accepted output count, elapsed wall time and the GPU's
individual host-decision waits, in milliseconds. Use the hardware's restated
Metal spec §5 byte model for the decode rate denominator.

G5: NODE_GATE_MAC_PREFILL_IDS points to one comma-separated line of at least
35,000 token IDs. NODE_GATE_MAC_GB10_PREFILL points to the CUDA reference
measurement for the same candidate and input, with the input file's SHA-256,
prefill token count and elapsed prefill seconds. The Mac timing comes from a
fresh invocation of NODE_GATE_METAL_RUN (default ragon-metal-run).

G6: NODE_GATE_MAC_L3_CAPTURE and NODE_GATE_MAC_L3_REFERENCE are Metal and
CUDA JSONL captures. Pin the CUDA file via NODE_GATE_MAC_L3_REFERENCE_SHA256.
Each starts with a candidate, held-out corpus SHA-256, paired NLL sums and
token counts, and AgentLong [accepted tokens, steps] runs. Then each line is
[context series, prompt number, teacher-forced position, full logits], in
identical order. Series 0 is the agreement study, 25000 and 64000 are the
separate long-context traces for KL growth. Each long-context position must
reach its series' token floor. The late-position mean is compared with the
Metal L3 budget of 0.0008 nats in each series.

G8: NODE_GATE_MAC_ENGINE_TESTS points at the candidate engine's tests/server
directory. NODE_GATE_METAL_BATCH_RUN is its offline runner implementing
--batch-check, with NODE_GATE_MAC_BATCH_PROMPTS naming paired JSONL prompts.
Both runner checks use NODE_GATE_METAL_MODEL, and G8 uses NODE_GATE_METAL_DRAFT.
"""

from __future__ import annotations

import hashlib
import heapq
import itertools
import json
import math
import os
import re
import statistics
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
from decimal import Decimal
from pathlib import Path
from typing import Any, Final

AGENTLONG: Final = "agentlong"
HOST_DECISIONS_PER_STEP: Final = 2
MIN_DECODE_STEPS: Final = 16
PREFILL_MIN: Final = 35000
BATCH_PASSED: Final = "batch check passed"
BATCH_SIZE: Final = 2
MIN_OBSERVATIONS: Final = 2
L3_KL_CONTEXTS: Final = (25000, 64000)
L3_TOP_K: Final = 5
L3_MEAN_KL_MAX: Final = 0.0008
KL_ROUNDING: Final = 1e-12
L3_POSITIONS: Final = 2490
L3_PROMPTS: Final = 54
PREFILL_LINE: Final = re.compile(
    r"^prompt 0: (\d+) prompt tokens, prefill ([\d.]+) s \([\d.]+ tok/s\), decode 1 tokens ",
    re.MULTILINE,
)


def require(ok: bool, message: str) -> None:
    """Fail the probe when a measurement cannot be interpreted."""
    if not ok:
        raise ValueError(message)


def setting(name: str) -> str:
    """Read a required input from the gate's environment."""
    value = os.environ.get(name)
    if not value:
        raise ValueError(f"set {name} to the candidate's measurement input")
    return value


def positive(value: float, description: str) -> float:
    """Validate a positive, finite measurement."""
    require(
        type(value) in (float, int) and math.isfinite(value) and value > 0, f"invalid {description}"
    )
    return value


def count(value: int, description: str) -> int:
    """Validate a positive integer count."""
    require(type(value) is int and value > 0, f"invalid {description}")
    return value


def token_ids(ids: list[int]) -> bool:
    """Check that the value is a nonempty sequence of token IDs."""
    return (
        isinstance(ids, list)
        and bool(ids)
        and all(type(token) is int and token >= 0 for token in ids)
    )


def run_command(
    args: list[str], timeout: int, *, env: dict[str, str] | None = None, cwd: Path | None = None
) -> str:
    """Run a measurement with a deadline and preserve the diagnostic on failure."""
    result = subprocess.run(
        args, capture_output=True, text=True, timeout=timeout, env=env, cwd=cwd, check=False
    )
    if result.returncode:
        last_lines = (result.stdout + "\n" + result.stderr).strip().splitlines()[-12:]
        raise ValueError(
            f"{Path(args[0]).name} exited {result.returncode}\n" + "\n".join(last_lines)
        )
    return result.stdout


def decode(candidate: str) -> dict[str, float]:
    """Get speculative rate, host gap and token equality from the AgentLong capture."""
    trace = json.loads(Path(setting("NODE_GATE_MAC_DECODE_TRACE")).read_text(encoding="utf-8"))
    require(trace["candidate"] == candidate, "AgentLong capture is for a different candidate")
    require(trace["workload"] == AGENTLONG and trace["streams"] == 1, "need one-stream AgentLong")
    byte_model_rate = positive(trace["byte_model_tokens_per_s"], "byte model token rate")
    spec_equals_plain = repeat_identical = True
    tokens = 0
    elapsed_ms = 0.0
    host_gaps: list[float] = []
    for turn in trace["turns"]:
        plain, spec, repeat = (turn[key] for key in ("plain_ids", "spec_ids", "repeat_ids"))
        require(all(token_ids(ids) for ids in (plain, spec, repeat)), "missing generated token IDs")
        spec_equals_plain &= plain == spec
        repeat_identical &= spec == repeat
        turn_tokens = 0
        for step in turn["steps"]:
            wall = positive(step["wall_ms"], "step elapsed time")
            waits = step["host_wait_ms"]
            require(
                isinstance(waits, list)
                and len(waits) == HOST_DECISIONS_PER_STEP
                and all(
                    type(wait) in (float, int) and math.isfinite(wait) and wait >= 0
                    for wait in waits
                )
                and 0 < sum(waits) <= wall,
                "missing or invalid draft and verify host waits",
            )
            turn_tokens += count(step["tokens"], "step output token count")
            elapsed_ms += wall
            host_gaps.append(sum(waits))
        require(
            turn_tokens == len(spec) - 1,
            "step capture does not cover the continuation after its anchor",
        )
        tokens += turn_tokens
    require(len(host_gaps) >= MIN_DECODE_STEPS, "need at least 16 measured AgentLong steps")
    return {
        "host_gap_ms": max(host_gaps),
        "decode_byte_model_fraction": 1000 * tokens / elapsed_ms / byte_model_rate,
        "spec_equals_plain": int(spec_equals_plain),
        "repeat_identical": int(repeat_identical),
    }


def prefill(candidate: str) -> dict[str, float]:
    """Measure a fresh Metal prefill and compare its rate to the matching CUDA run."""
    prompt = Path(setting("NODE_GATE_MAC_PREFILL_IDS")).resolve()
    prompt_bytes = prompt.read_bytes()
    ids = prompt_bytes.strip()
    require(
        re.fullmatch(rb"[0-9]+(?:,[0-9]+)*", ids) is not None,
        "expected one line of prompt token IDs",
    )
    tokens = ids.count(b",") + 1
    require(tokens >= PREFILL_MIN, "prefill prompt is shorter than 35000 tokens")

    reference = json.loads(Path(setting("NODE_GATE_MAC_GB10_PREFILL")).read_text(encoding="utf-8"))
    require(reference["candidate"] == candidate, "GB10 prefill is for a different candidate")
    require(
        reference["prompt_sha256"] == hashlib.sha256(prompt_bytes).hexdigest()
        and reference["prefill_prompt_tokens"] == tokens,
        "GB10 prefill did not use the same prompt",
    )
    gb10_seconds = positive(reference["prefill_seconds"], "GB10 prefill duration")
    output = run_command(
        [
            os.environ.get("NODE_GATE_METAL_RUN", "ragon-metal-run"),
            "--model",
            setting("NODE_GATE_METAL_MODEL"),
            "--prompts-ids",
            str(prompt),
            "--ctx",
            str(max(40960, tokens + 1)),
            "--max-tokens",
            "1",
        ],
        900,
    )
    matches = PREFILL_LINE.findall(output)
    if len(matches) != 1 or int(matches[0][0]) != tokens:
        raise ValueError("Metal runner did not report one complete prefill of the expected prompt")
    metal_seconds = positive(float(matches[0][1]), "Metal prefill duration")
    return {
        "prefill_prompt_tokens": tokens,
        "prefill_tokens_per_s": tokens / metal_seconds,
        "gb10_prefill_tokens_per_s": tokens / gb10_seconds,
    }


def scores(reference: list[float], capture: list[float]) -> tuple[bool, float, bool, float]:
    """Compute top-token agreement and KL(CUDA || Metal) from matched vocabulary logits."""
    require(
        len(reference) == len(capture) >= L3_TOP_K
        and all(math.isfinite(value) for values in (reference, capture) for value in values),
        "incompatible or nonfinite L3 logit vectors",
    )
    cuda_top = heapq.nlargest(L3_TOP_K, range(len(reference)), key=reference.__getitem__)
    metal_top = heapq.nlargest(L3_TOP_K, range(len(capture)), key=capture.__getitem__)
    flip = cuda_top[0] != metal_top[0]
    gap = reference[cuda_top[0]] - reference[metal_top[0]] if flip else 0.0

    cuda_shift, metal_shift = reference[cuda_top[0]], capture[metal_top[0]]
    weights = [math.exp(value - cuda_shift) for value in reference]
    cuda_total = math.fsum(weights)
    metal_total = math.fsum(math.exp(value - metal_shift) for value in capture)
    weighted_gap = math.fsum(
        weight * ((reference[i] - cuda_shift) - (capture[i] - metal_shift))
        for i, weight in enumerate(weights)
    )
    kl = weighted_gap / cuda_total + math.log(metal_total) - math.log(cuda_total)
    require(math.isfinite(kl) and kl >= -KL_ROUNDING, "invalid L3 KL")
    return flip, gap, set(cuda_top) == set(metal_top), max(kl, 0.0)


def acceptance(runs: list[list[int]]) -> list[float]:
    """Derive per-run acceptance from measured accepted-token and step totals."""
    require(len(runs) >= MIN_OBSERVATIONS, "need repeated AgentLong acceptance observations")
    rates = [
        count(tokens, "AgentLong accepted tokens") / count(steps, "AgentLong steps")
        for tokens, steps in runs
    ]
    require(all(rate >= 1 for rate in rates), "fewer accepted tokens than steps")
    return rates


def loss(metadata: dict[str, Any]) -> float:
    """Get mean negative log likelihood over the held-out token observations."""
    sums = metadata["held_out_nll"]
    counts = metadata["held_out_tokens"]
    require(
        len(sums) == len(counts) >= MIN_OBSERVATIONS
        and all(math.isfinite(value) and value >= 0 for value in sums),
        "missing held-out loss observations",
    )
    return sum(sums) / sum(count(value, "held-out token count") for value in counts)


def growing_kl(samples: dict[int, list[tuple[int, float]]]) -> bool:
    """Apply the engine's longest-bucket KL budget to late positions in each series."""
    grows = False
    for series in samples.values():
        require(len(series) >= MIN_OBSERVATIONS, "missing a long-context L3 series")
        ordered = sorted(series)
        midpoint = len(ordered) // 2
        require(ordered[0][0] < ordered[-1][0], "no position span in L3 series")
        later = statistics.mean(kl for _, kl in ordered[midpoint:])
        grows |= later > L3_MEAN_KL_MAX
    return grows


def l3(candidate: str) -> dict[str, float | str]:
    """Score paired Metal and pinned CUDA observations for the candidate."""
    ref_path = Path(setting("NODE_GATE_MAC_L3_REFERENCE"))
    cap_path = Path(setting("NODE_GATE_MAC_L3_CAPTURE"))
    digest = hashlib.sha256()
    with ref_path.open("rb") as binary:
        for chunk in iter(lambda: binary.read(1 << 20), b""):
            digest.update(chunk)
    require(
        digest.hexdigest() == setting("NODE_GATE_MAC_L3_REFERENCE_SHA256"),
        "GB10 L3 reference SHA-256 mismatch",
    )
    with ref_path.open(encoding="utf-8") as reference, cap_path.open(encoding="utf-8") as capture:
        ref_meta, cap_meta = json.loads(next(reference)), json.loads(next(capture))
        require(
            ref_meta["candidate"] == cap_meta["candidate"] == candidate, "L3 candidate mismatch"
        )
        corpus = ref_meta["held_out_sha256"]
        require(
            re.fullmatch(r"[a-f0-9]{64}", corpus) is not None
            and corpus == cap_meta["held_out_sha256"]
            and ref_meta["held_out_tokens"] == cap_meta["held_out_tokens"],
            "L3 held-out inputs differ",
        )
        ref_rates, cap_rates = acceptance(ref_meta["agentlong"]), acceptance(cap_meta["agentlong"])
        ppl_ratio = math.exp(loss(cap_meta) - loss(ref_meta))
        flips = top5 = 0
        max_gap = 0.0
        agreement_kl: list[float] = []
        seen: set[tuple[int, int, int]] = set()
        samples: dict[int, list[tuple[int, float]]] = {context: [] for context in L3_KL_CONTEXTS}
        for ref_line, cap_line in itertools.zip_longest(reference, capture):
            if ref_line is None or cap_line is None:
                raise ValueError("L3 capture and reference lengths differ")
            series, prompt, position, ref_logits = json.loads(ref_line)
            cap_series, cap_prompt, cap_position, cap_logits = json.loads(cap_line)
            identity = (series, prompt, position)
            require(
                identity == (cap_series, cap_prompt, cap_position)
                and identity not in seen
                and all(type(value) is int for value in identity)
                and (series == 0 or series in samples)
                and prompt >= 0
                and position >= series,
                "L3 teacher-forced positions differ, repeat or lack the specified context",
            )
            seen.add(identity)
            flip, gap, matched, kl = scores(ref_logits, cap_logits)
            if series:
                samples[series].append((position, kl))
                continue
            flips += flip
            top5 += matched
            max_gap = max(max_gap, gap)
            agreement_kl.append(kl)
        require(
            len(agreement_kl) == L3_POSITIONS
            and len({prompt for series, prompt, _ in seen if series == 0}) == L3_PROMPTS,
            "L3 needs all 54 agreement prompts and 2490 positions",
        )
    return {
        "candidate": candidate,
        "top1_flips": flips,
        "max_flip_gap_nats": max_gap,
        "top5_agreement": top5 / len(agreement_kl),
        "mean_kl_nats": statistics.mean(agreement_kl),
        "kl_grows_with_position": int(growing_kl(samples)),
        "ppl_ratio": positive(ppl_ratio, "L3 perplexity ratio"),
        "acceptance_within_spread": int(
            min(ref_rates) <= statistics.mean(cap_rates) <= max(ref_rates)
        ),
    }


def server_tests(_candidate: str) -> dict[str, int]:
    """Run the candidate engine's live vision, structured-output and batch checks."""
    tests = Path(setting("NODE_GATE_MAC_ENGINE_TESTS")).resolve()
    url = setting("NODE_GATE_ENGINE_URL")
    runner = setting("NODE_GATE_METAL_BATCH_RUN")
    model = setting("NODE_GATE_METAL_MODEL")
    draft = setting("NODE_GATE_METAL_DRAFT")
    prompt_path = Path(setting("NODE_GATE_MAC_BATCH_PROMPTS"))
    prompts = [json.loads(line) for line in prompt_path.read_text(encoding="utf-8").splitlines()]
    require(
        len(prompts) >= BATCH_SIZE
        and len(prompts) % BATCH_SIZE == 0
        and all(isinstance(p, str) and p for p in prompts),
        "batch check needs pairs of nonempty prompts",
    )
    env = {**os.environ, "RAGON_SERVE_URL": url}
    env.pop("PYTEST_ADDOPTS", None)
    env.pop("PYTEST_PLUGINS", None)
    with tempfile.TemporaryDirectory(prefix="mac-node-g8-") as work:
        for module in ("test_vision.py", "test_structured.py"):
            receipt = Path(work) / f"{module}.xml"
            run_command(
                [
                    sys.executable,
                    "-m",
                    "pytest",
                    "-q",
                    "-p",
                    "no:cacheprovider",
                    module,
                    f"--junitxml={receipt}",
                ],
                1200,
                env=env,
                cwd=tests,
            )
            cases = ET.parse(receipt).findall(".//testcase")
            require(
                bool(cases)
                and all(
                    case.find(tag) is None
                    for case in cases
                    for tag in ("error", "failure", "skipped")
                ),
                f"{module}: every engine test must run and pass",
            )
    output = run_command(
        [
            runner,
            "--model",
            model,
            "--draft",
            draft,
            "--prompts-file",
            str(prompt_path),
            "--batch-check",
            "--sessions",
            str(BATCH_SIZE),
        ],
        900,
    )
    require(
        BATCH_PASSED in output.splitlines(),
        "engine did not report a passing batch-of-two check",
    )
    return {"server_tests_pass": 1}


def main() -> int:
    """Print exactly one row's measured evidence after all its inputs validate."""
    row = sys.argv[1]
    try:
        candidate = setting("NODE_GATE_CANDIDATE")
        require(candidate.isprintable(), "invalid candidate")
        values = {"G4": decode, "G5": prefill, "G6": l3, "G8": server_tests}[row](candidate)
        for key, value in values.items():
            # The Bash gates accept decimal numbers without exponent notation.
            rendered = (
                value if isinstance(value, str) else format(Decimal(str(value)).normalize(), "f")
            )
            sys.stdout.write(f"{key}={rendered}\n")
    except (
        OSError,
        ValueError,
        KeyError,
        TypeError,
        ArithmeticError,
        subprocess.TimeoutExpired,
        ET.ParseError,
        StopIteration,
    ) as error:
        sys.stderr.write(f"{row} Mac probe: {type(error).__name__}: {error}\n")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
