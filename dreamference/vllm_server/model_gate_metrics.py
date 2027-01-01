"""Allowlisted counters and gauges from the engine's Prometheus response."""

import re
from decimal import Decimal, InvalidOperation
from typing import Final

SGLANG: Final[str] = "sglang"
SNAPSHOT_LIMIT: Final[int] = 1 << 20
SNAPSHOT_TIMEOUT: Final[float] = 5.0
STATUS_TIMEOUT: Final[float] = 0.25
STATUS_PATH: Final[str] = "/v1/models"
COUNTERS_PATH: Final[str] = "/ragon/benchmark-counters"
REQUEST_TOTALS: Final = (
    "requests_started_total",
    "requests_succeeded_total",
    "requests_failed_total",
)
FALLBACK_REASONS: Final = ("candidate_support", "normalization", "unsupported_row")
GAUGES: Final = {
    "sglang": ("sglang:num_running_reqs", "sglang:num_queue_reqs"),
    "vllm": ("vllm:num_requests_running", "vllm:num_requests_waiting"),
}
POOL_NAMES: Final = {"sglang": "sglang:max_total_num_tokens", "vllm": "vllm:cache_config_info"}
SPEC_NAMES: Final = {
    "sglang": ("ragon:spec_drafted_tokens_total", "ragon:spec_accepted_tokens_total"),
    "vllm": (
        "vllm:spec_decode_num_draft_tokens_total",
        "vllm:spec_decode_num_accepted_tokens_total",
    ),
}
PENALTY_NAME: Final = "ragon:spec_penalty_fallback_total"
SAMPLE: Final = re.compile(r'^([\w:]+)(?:\{((?:[^"{}]|"(?:[^"\\]|\\.)*")*)\})?\s+(\S+)(?:\s+\d+)?$')
LABEL: Final = re.compile(r'(\w+)\s*=\s*"((?:[^"\\]|\\.)*)"')


class ModelGateMetrics:
    """Parse only named samples and aggregate within one engine family."""

    def __init__(self, body: bytes) -> None:
        """Index the allowlisted series from the response body."""
        self.samples: dict[str, list[tuple[str, str]]] = {}
        names = {
            "process_start_time_seconds",
            PENALTY_NAME,
            *POOL_NAMES.values(),
            *(name for pair in (*GAUGES.values(), *SPEC_NAMES.values()) for name in pair),
            *(
                f"{family}:{kind}_tokens_total"
                for family in GAUGES
                for kind in ("prompt", "generation")
            ),
        }
        for line in body.decode("utf-8", "replace").splitlines():
            match = SAMPLE.fullmatch(line)
            if match is not None and match[1] in names:
                self.samples.setdefault(match[1], []).append((match[2] or "", match[3]))

    @staticmethod
    def number(raw: str) -> int | None:
        """Read a nonnegative integer, including Prometheus decimal and exponent forms."""
        try:
            number = Decimal(raw)
        except InvalidOperation:
            return None
        if not number.is_finite() or not 0 <= number <= 2**64 - 1:
            return None
        return int(number) if number == number.to_integral_value() else None

    def total(self, name: str, reason: str | None = None) -> int | None:
        """Sum selected samples, returning None for absent or invalid series."""
        total = None
        for labels, raw in self.samples.get(name, []):
            if reason is not None and dict(LABEL.findall(labels)).get("reason") != reason:
                continue
            value = self.number(raw)
            if value is None:
                return None
            total = (total or 0) + value
        return total if total is None or total < 2**64 else None

    def pool(self, family: str) -> int | None:
        """Read the SGLang capacity or one unambiguous vLLM cache configuration."""
        if family == SGLANG:
            return self.total(POOL_NAMES[family])
        sizes = set()
        for labels, _ in self.samples.get(POOL_NAMES[family], []):
            fields = dict(LABEL.findall(labels))
            blocks = self.number(fields.get("num_gpu_blocks", ""))
            size = self.number(fields.get("block_size", ""))
            if blocks is None or size is None or blocks * size >= 2**64:
                return None
            sizes.add(blocks * size)
        return next(iter(sizes)) if len(sizes) == 1 else None

    def gauges(self, family: str | None = None) -> dict[str, int | None]:
        """Read the three public gauges, keeping unknown distinct from zero."""
        if family is None:
            present = [
                family
                for family, gauges in GAUGES.items()
                if any(name in self.samples for name in (*gauges, POOL_NAMES[family]))
            ]
            if len(present) != 1:
                return dict.fromkeys(("kv_pool_tokens", "running_requests", "queued_requests"))
            family = present[0]
        running, queued = GAUGES[family]
        return {
            "kv_pool_tokens": self.pool(family),
            "running_requests": self.total(running),
            "queued_requests": self.total(queued),
        }

    def generation(self) -> str | None:
        """Read a single valid process generation from the engine's startup metric."""
        starts = set()
        for _, raw in self.samples.get("process_start_time_seconds", []):
            try:
                value = Decimal(raw)
            except InvalidOperation:
                return None
            if not value.is_finite() or not 0 < value < 2**64:
                return None
            starts.add(value)
        return str(next(iter(starts))) if len(starts) == 1 else None
