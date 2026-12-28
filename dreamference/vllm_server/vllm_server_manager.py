"""vLLM Server Lifecycle & Process Manager for Dreamference.

This module provides the VLLMServerManager class which handles building vLLM server launch commands
(native CLI > python module > docker container), executing server subprocesses, pre-downloading weights,
polling HTTP health checks, and capturing logs.
"""

import contextlib
import http.client
import os
import re
import shutil
import subprocess
import sys
import time
from collections.abc import Callable, Iterator
from contextvars import ContextVar
from pathlib import Path
from typing import TYPE_CHECKING, Any, ClassVar, Final, TypeVar

from dreamference.config.container_log_options import ContainerLogOptions
from dreamference.config.container_restart import ContainerRestart
from dreamference.config.dreamference_config import (
    DEFAULT_GUIDED_DECODING_BACKEND,
)
from dreamference.config.host_mount_sources import HostMountSources
from dreamference.config.ports import DEFAULT_MODEL_PORT, DEFAULT_VLLM_HOST
from dreamference.config.setup_logging import telemetry_enabled
from dreamference.hardware.gpu_platform import (
    PLATFORM_STRIX_HALO_LINUX,
    STRIX_FIRMWARE_SETTING,
    STRIX_MIN_CONTEXT,
    current_platform,
    gpu_docker_args,
    kernel_meets_strix_floor,
    kfd_has_svm,
    platform_ragon_plan,
    read_strix_memory,
    smallest_context,
    strix_memory_verdict,
    strix_stuck_gpu_memory,
)
from dreamference.hardware.model_matrix_registry import DEFAULT_MODEL_ALIAS as DEFAULT_MODEL
from dreamference.hardware.model_matrix_registry import (
    ENGINE_VLLM,
    QWEN38_RAGON_FLAT_CONTEXT,
    QWEN38_RAGON_KV_POOL_MB,
    QWEN38_RAGON_SESSIONS,
    ModelMatrixRegistry,
    require_pinned_image,
)
from dreamference.vllm_server.container_record import FULL_CONTAINER_ID, ContainerRecord
from dreamference.vllm_server.docker_unavailable_error import DockerUnavailableError
from dreamference.vllm_server.launch_origin import LaunchOrigin
from dreamference.vllm_server.port_transition import PortTransition
from dreamference.vllm_server.psi_guard_unit import PsiGuardUnit
from dreamference.vllm_server.ragon_serve_launch_builder import (
    RAGON_SERVE_PROGRAM,
    TELEMETRY_FLAG,
    TELEMETRY_SOCKET,
    RagonServeLaunchBuilder,
)
from dreamference.vllm_server.sglang_launch_builder import SGLangLaunchBuilder
from dreamference.vllm_server.vllm_log_streamer import VLLMLogStreamer
from dreamference.vllm_server.vllm_server_status import VLLMServerStatus

if TYPE_CHECKING:
    import urllib.request

    from dreamference.vllm_server.adapter_start import AdapterStart
    from dreamference.vllm_server.psi_watchdog import MemoryPressureWatchdog

_T = TypeVar("_T")


def _say(*parts: object) -> None:
    """Write one user-facing line to stdout (the file's single output helper).

    Args:
        *parts: Values joined by spaces, as ``print`` would.
    """
    sys.stdout.write(" ".join(str(part) for part in parts) + "\n")


DEFAULT_MAX_MODEL_LEN: Final[int] = 16384
SPECULATIVE_CONFIG_KEY: Final[str] = "speculative_config"
# The option of an engine's command whose value no printed line carries.
API_KEY_OPTION: Final[str] = "--api-key"
# Told the context (tokens) a start settles on, and None whenever it is not known: the Admin job
# keeps the last word in its record, so that a retry never has to read it back from a log that is cut.
CONTEXT_SINK: Final[ContextVar[Callable[[int | None], None] | None]] = ContextVar(
    "vllm_start_context_sink", default=None
)
# Longest process line a refused start prints: ten full command lines can push the refusal itself
# out of the 16 KiB the Admin page reads its cause from.
PROCESS_LINE_MAX: Final[int] = 200
DEFAULT_GPU_MEMORY_UTILIZATION: Final[float] = 0.50
# Memory held back from the vLLM container so the host keeps a responsive desktop and enough
# page cache to stream weights. On unified memory every byte vLLM pins is a byte the compositor,
# journald and the input stack no longer have.
HOST_MEMORY_RESERVE_GB: Final[float] = 12.0
# What docker says when the container to stop is not there.
_NO_SUCH_CONTAINER = "no such container"

# Comparison values named for readability (PLR2004).
HTTP_OK: Final[int] = 200
HTTP_UNAUTHORIZED: Final[int] = 401
HTTP_UNAVAILABLE: Final[int] = 503
MODEL_ID_KEY: Final[str] = "id"
# The waits of one status report. A busy engine shows its next progress within
# `BUSY_HEALTH_TIMEOUT_S`, which a long prompt's prefill can hold up for seconds.
STATUS_PROBE_TIMEOUT_S: Final[float] = 1.0
# How long the end of the units all gates share waits for a gate that is being replaced.
UNITS_WAIT_S: Final[float] = 30.0
BUSY_HEALTH_TIMEOUT_S: Final[float] = 5.0
PROGRESS_POLL_S: Final[float] = 0.25
DOCKER_STATUS_TIMEOUT_S: Final[float] = 3.0
# What the engines count of finished work: above zero on a server that has served.
SERVED_TOTALS: Final[tuple[str, ...]] = (
    "sglang:prompt_tokens_total",
    "sglang:generation_tokens_total",
    "vllm:prompt_tokens_total",
    "vllm:generation_tokens_total",
)
# What only an engine's own loop moves, so a change is progress. ragon-serve counts tokens when a
# request ends; its running requests, steps and free cache pages move meanwhile. The queue is not
# here: the web front fills it, also in front of an engine that hangs.
PROGRESS_SERIES: Final[tuple[str, ...]] = (
    *SERVED_TOTALS,
    "sglang:num_running_reqs",
    "ragon:batched_steps_total",
    "ragon:prefill_chunks_interleaved_total",
    "ragon:kv_pages_free",
    "vllm:num_requests_running",
    "vllm:kv_cache_usage_perc",
)
# SGLang's own gauges. ragon-serve shares its other names, and not the meaning of its `/health`.
SGLANG_GAUGES: Final[tuple[str, ...]] = (
    "sglang:token_usage",
    "sglang:gen_throughput",
    "sglang:num_used_tokens",
)
# An answered request in the access log of vLLM's and SGLang's web front.
LOG_ANSWERED: Final[re.Pattern[str]] = re.compile(r'"POST /v1/\S+ HTTP/[\d.]+" 200')
SERVED_BEFORE: Final[str] = "Served before"
IMAGE_PATH_SEPARATOR: Final[str] = "/"
# How long Docker may take to say whether it has an image; it answers from its own disk.
IMAGE_CHECK_TIMEOUT_S: Final[float] = 10
TENSORIZER_TRUE: Final[str] = "True"
ATTENTION_AUTO: Final[str] = "auto"
MISTRAL_MARKER: Final[str] = "mistral"
LARGE_MODEL_MARKERS: Final[tuple[str, str]] = ("70b", "72b")
SWAP_FULL_PCT: Final[float] = 100.0
SWAPS_MIN_FIELDS: Final[int] = 3
DOCKER_BINARY: Final[str] = "docker"
DOCKER_TRUE: Final[str] = "true"
LOG_LOADING_SHARDS: Final[str] = "loading safetensors checkpoint shards"
LOG_WARM_UP: Final[str] = "warm up the model"
LOG_WARMING_UP: Final[str] = "warming up"
LOG_LOADING_MODEL: Final[str] = "loading model"
LOG_LOAD_MODEL: Final[str] = "load model"
LOG_DOWNLOADING: Final[str] = "downloading"
LOG_HF_DOWNLOAD: Final[str] = "hf_hub_download"
# ragon-serve's own `--host-reserve-mb` default (16,384 MiB): it refuses a start that would leave the
# host less than this, so the pre-load check counts it. dreamference never passes or lowers the flag.
RAGON_SERVE_HOST_RESERVE_MIB: Final[int] = 16384
# The exit status of ragon-serve's pre-load plan check when the machine is too small.
RAGON_SERVE_REFUSED_EXIT: Final[int] = 3
RAGON_SERVE_HOST_RESERVE_GB: Final[float] = RAGON_SERVE_HOST_RESERVE_MIB * 2**20 / 1e9
# Extra memory a load needs *transiently*, beyond the arena it settles into: page cache for the
# shards being streamed, the loader's staging buffers, and the host's own growth while it waits.
# Expressed as a fraction of checkpoint size because that is what it scales with — a 78 GB
# checkpoint churns an order of magnitude more cache than an 8 GB one.
#
# 0.15 is calibrated against the earlier freeze, which is the tightest known-bad point:
# a 78 GB checkpoint into a 97.3 GB arena with 105.8 GB available, i.e. 8.5 GB of slack, took the
# machine down. 0.15 x 78 = 11.7 GB required, so that launch is refused. Raise it if a load ever
# freezes with this gate satisfied; do not lower it without a load that failed for room to spare.
# A model whose own load was measured may carry `load_transient_gb` in its recipe instead, which
# replaces this estimate for that model only (load_transient_gb()).
LOAD_TRANSIENT_FRACTION: Final[float] = 0.15
# Floor for the above, so a small checkpoint still leaves the host something to breathe with.
MIN_LOAD_TRANSIENT_GB: Final[float] = 4.0
# Slack between the arena and the container's cgroup cap. The cap only means something if it sits
# *below* the point at which the host dies and *above* the arena vLLM legitimately needs; sized
# against total memory it did neither. This is what turns hitting the cap into a dead container
# rather than a dead machine, so it covers the container's own transient loading overhead only.
CONTAINER_MEM_HEADROOM_GB: Final[float] = 8.0
# earlyoom arguments that actually arm it on this hardware, and the command that installs them.
#
# `-s 100` is the load-bearing part: earlyoom acts only when available memory *and* free swap are
# both under their minimums, and driver-pinned pages never reach swap, so any lower value is a
# gate that can never open. `-r 60` replaces the stock hourly report, so the journal carries a
# memory trace into the next freeze instead of one line an hour.
#
# `-m 5,2` rather than the stock 10: on this hardware a *healthy* load sits below 10% for its
# entire duration. The driver pins the whole arena at CUDA init, before any weights are read —
# vLLM logs `worker requested memory: 87.57GiB` and `non_torch_memory=19.76GiB` at 0/9 shards —
# so MemAvailable collapses within seconds of launch and stays there. Measured it
# troughed at 9.82%, 9.79% and 9.90% across three consecutive loads, and stock earlyoom SIGTERMed
# EngineCore every time. A free-memory percentage cannot tell a working load from a dying one
# here; both look the same. That distinction is the PSI watchdog's job (see psi_watchdog), and
# earlyoom's is to be the last resort before a livelock, which 5% still comfortably is.
EARLYOOM_ARGS: Final[str] = "-m 5,2 -s 100 -r 60"
# Above this, earlyoom's memory threshold kills healthy loads rather than dying ones — see the
# measured troughs above. Checked as well as the swap gate, since either misconfiguration makes
# the handler worse than useless: one never fires, the other fires on every successful launch.
MAX_EARLYOOM_MEM_PCT: Final[float] = 6.0
EARLYOOM_CONFIGURE_CMD: Final[str] = (
    f"printf '%s\\n' 'EARLYOOM_ARGS=\"{EARLYOOM_ARGS}\"' | sudo tee /etc/default/earlyoom"
)
# Swap below this leaves the kernel no cheap way to shed cold anonymous pages under load, which
# is when it starts stalling on reclaim instead. Advisory only — a small swap is a warning, not a
# refusal, since it degrades the odds rather than guaranteeing a hang.
MIN_SWAP_GB: Final[float] = 64.0
# Nominates the vLLM container as the OOM killer's preferred victim. The memory cap bounds how
# much the container can take, but says nothing about who dies when the host runs short — and the
# default leaves the compositor as plausible a target as the server. Positive values need no
# privilege (only lowering below zero does), and children inherit it, so the engine workers that
# actually hold the weights are covered. 800 rather than the 1000 maximum: a strongly preferred
# victim, without being so eager that a transient spike takes the server down for no reason.
CONTAINER_OOM_SCORE_ADJ: Final[int] = 800
# Emergency free pages: 1 % of the host's RAM, at most 1 GiB (min_free_kbytes()). The stock value scales
# with memory size but is only ~44 MB on a 128 GB GB10, which a loader pulling gigabytes per second blows
# through between reclaim passes, at which point allocators enter direct reclaim and stall; the GB10's
# 122 GB of host RAM gets the full 1 GiB. A Strix Halo's model lives in its GPU carve-out, so the host
# RAM is what Linux sees (62 GB on a 128 GB machine) and gets 0.65 GB: every MiB here comes off MemAvailable.
MAX_MIN_FREE_KBYTES: Final[int] = 1_048_576
MIN_FREE_KBYTES_PERCENT: Final[int] = 1
# Tenths of a percent of memory between the low and high watermarks. The default of 10 (0.1%, about
# 128 MB here) gives kswapd almost no runway; 200 (2%) lets it reclaim in the background instead of
# handing the stall to whoever allocated next.
WATERMARK_SCALE_FACTOR: Final[int] = 200
DEFAULT_KV_CACHE_DTYPE: Final[str] = "auto"

# Sampling defaults pushed onto the server, overriding whatever the checkpoint's
# generation_config.json asks for.
#
# This is not a preference, it is a correctness requirement for the clients this project drives.
# An OpenAI-compatible request that omits `temperature` does not mean "use zero" — it means "use
# the server's default", and the served checkpoint ships temperature 0.6 / top_p 0.95 / top_k 20.
# Codex has no sampling setting at all (`model_reasoning` and `model_verbosity` exist; nothing for
# temperature), so it can never ask, and every one of its turns sampled at 0.6 until this was set.
# Measured from the request log: 52 requests at temperature=0.6 against 2 at 0.0,
# and the only two at 0.0 were probes that passed it explicitly.
#
# A server default, not a clamp: a client that does send temperature still wins, so benchmarking
# and any deliberately creative use keep working.
DEFAULT_GENERATION_OVERRIDES: Final[dict[str, Any]] = {
    "temperature": 0.0,
    "top_p": 1.0,
    # 0 disables top-k in vLLM. Leaving it at the checkpoint's 20 would keep sampling from a
    # truncated distribution even at temperature 0.
    "top_k": 0,
}
# Let vLLM pick the weight loader. See the resolution site in build_launch_command for why this
# is not fastsafetensors: without GDS — which GB10 does not have — it double-resides the
# checkpoint in host RAM, which on unified memory is the whole memory budget.
DEFAULT_LOAD_FORMAT: Final[str] = "auto"

# Where vLLM keeps everything it can rebuild but would rather not: the torch.compile artefacts
# above all. It defaults to ~/.cache/vllm *inside* the container, which is a fresh tmpfs-like layer
# on every `docker run`, so each restart recompiled the graph from scratch — 8-12 minutes of a
# silent container before the port opens. Pointing it inside the already-mounted dreamference cache
# makes it survive restarts without needing a second volume.
CONTAINER_VLLM_CACHE_ROOT: Final[str] = "/root/.cache/dreamference/vllm"
# Host-side view of the same directory, used to invalidate the compile cache before a launch.
CONTAINER_TELEMETRY_OPT_OUT: Final[dict[str, str]] = {
    "VLLM_NO_USAGE_STATS": "1",
    "DO_NOT_TRACK": "1",
}
# The same as `docker run` options, for the containers of other upstreams.
TELEMETRY_OPT_OUT_ARGS: Final[tuple[str, ...]] = tuple(
    word
    for name, value in CONTAINER_TELEMETRY_OPT_OUT.items()
    for word in ("-e", f"{name}={value}")
)

# One throwaway request after every boot, before `server start` reports ready: the first batch a
# freshly started engine serves runs at about two-thirds speed, so without it the user's first real
# request is the slow one.
# Code, because it runs the speculative drafter at full depth, and long enough to leave prefill.
WARM_UP_PROMPT: Final[str] = (
    "Write a Python function that returns the n-th Fibonacci number iteratively."
)
WARM_UP_MAX_TOKENS: Final[int] = 128
WARM_UP_TIMEOUT_S: Final[float] = 180.0

VLLM_CACHE_HOME: Final[Path] = Path.home() / ".cache" / "dreamference" / "vllm"

# Launch defaults applied when neither the caller nor the model's registry recipe specifies a value.

# Pinned vLLM runtime container built from project Dockerfile with tensorizer support.
# Pinned to an exact tag (never ':latest') so that upstream vLLM CLI changes cannot silently break launches.
DEFAULT_VLLM_IMAGE: Final[str] = "dreamference-vllm-tensorizer:26.07-py3"

# vLLM release that removed `--guided-decoding-backend` in favour of `--structured-outputs-config.*`
STRUCTURED_OUTPUTS_MIN_VERSION: Final[tuple] = (0, 12)

# Backends selectable on current vLLM ('auto' lets vLLM pick per request)
SUPPORTED_STRUCTURED_OUTPUT_BACKENDS: Final[tuple] = ("auto", "xgrammar", "guidance", "outlines")

# Backends that only exist on pre-v0.12 vLLM
LEGACY_STRUCTURED_OUTPUT_BACKENDS: Final[tuple] = ("lm-format-enforcer",)


class VLLMServerManager:
    """Supervisor class managing local vLLM OpenAI API server startup, container fallback, and health monitoring."""

    # Cache of docker image name -> probe results ('vllm_version', 'has_tensorizer').
    # Probing costs a container start, so it is done at most once per image per process.
    _image_probe_cache: ClassVar[dict[str, dict[str, Any]]] = {}

    # The engine's own refusal lines from the last `--plan-only` that exited 3 (empty otherwise).
    plan_refusal: ClassVar[list[str]] = []

    def __init__(self, host: str = DEFAULT_VLLM_HOST, quiet_images: bool = False):
        """Initializes VLLMServerManager with target host endpoint URL.

        Args:
            host (str): Target HTTP endpoint URL (default 'http://localhost:8000').
            quiet_images (bool): Looking for, pulling and building an image print nothing, for a
                caller that reports the result itself.
        """
        self.host: str = host.rstrip("/")
        self.quiet_images = quiet_images
        # Where a pull or a build writes: the terminal, or nowhere.
        nowhere = dict.fromkeys(("stdout", "stderr"), subprocess.DEVNULL)
        self._image_output: dict[str, Any] = nowhere if quiet_images else {}
        self.process: subprocess.Popen | None = None
        self.launched_container_id: str | None = None
        self.launch_generation: str | None = None
        self.fallback_origin: LaunchOrigin | None = None
        # The port's generation when the command began; None for a caller that keeps none.
        self.expected_generation: str | None = None
        self.replaced_engine = False
        self._startup_credential: str | None = None
        self.streamer: VLLMLogStreamer = VLLMLogStreamer()
        # Armed at launch and left armed for the life of the container: a serving process that
        # stalls the whole host is as dangerous as one that stalls while loading.
        self.watchdog: MemoryPressureWatchdog | None = None
        self.psi_guard_running = False
        self.image_check_timed_out: bool = False
        # Of the launch under way: whether the engine that ran on its port is gone, and what of the
        # adapters this one has.
        self.old_engine_gone = False
        self.adapter_start: bool | AdapterStart = False

        from dreamference.vllm_server.diagnostics import ContainerDiagnostics

        self.diagnostics = ContainerDiagnostics(self.host)
        # The lock of the gates, from the admission of a launch until its gate has the port.
        self.gate_change = contextlib.ExitStack()
        # Whether the last health check gave up waiting for the answer to its chat request.
        self._chat_timed_out = False
        # The context the last start asked its engine for; None when no engine was started.
        self._context_setting: int | None = None

    def startup_request_options(self) -> dict[str, Any]:
        """Authenticate this launch's local HTTP probes without proxies or redirects."""
        if self._startup_credential is None:
            return {}
        return {
            "headers": {"Authorization": f"Bearer {self._startup_credential}"},
            "allow_redirects": False,
            "proxies": {"http": "", "https": "", "all": ""},
        }

    def check_health(self, timeout: float = 0.5) -> bool:
        """Checks that the server lists a model and answers a one-token chat completion with it.

        A server lists its models before it can serve them, so `GET /v1/models` alone would call
        a server ready that still fails the first request.

        Args:
            timeout (float): Timeout in seconds for each of the two requests.

        Returns:
            bool: True if both answer HTTP 200.
        """
        # Not at the top: `ragon-admin` imports this for every command (tests/test_cli_startup.py).
        import requests

        self._chat_timed_out = False
        try:
            url = f"{self.host}/v1/models"
            options = self.startup_request_options()
            resp = requests.get(url, timeout=timeout, **options)
            if resp.status_code != HTTP_OK:
                return False

            # Extra check: ensure completions endpoint is actually ready
            import json
            import urllib.request

            chat_url = f"{self.host}/v1/chat/completions"
            payload = {
                "model": resp.json().get("data", [{}])[0].get("id", ""),
                "messages": [{"role": "user", "content": "hello"}],
                "max_tokens": 1,
            }
            data = json.dumps(payload).encode("utf-8")
            req = urllib.request.Request(
                chat_url, data=data, headers={"Content-Type": "application/json"}
            )
            try:
                if options:
                    answer = requests.post(chat_url, json=payload, timeout=timeout, **options)
                    return answer.status_code == HTTP_OK
                return self._answers(req, timeout)
            except OSError as error:
                # A wait for the connection arrives wrapped, a wait for the answer as itself.
                reason = getattr(error, "reason", error)
                self._chat_timed_out = isinstance(reason, (TimeoutError, requests.Timeout))
                return False
        except (OSError, ValueError, http.client.HTTPException):
            return False

    def _answers(self, req: "urllib.request.Request", timeout: float) -> bool:
        """Whether a request gets HTTP 200, with the node's key once a gate here asks for a sign-in.

        Raises:
            OSError: The server does not answer in time or refuses the key.
        """
        import urllib.error
        import urllib.request

        try:
            with urllib.request.urlopen(req, timeout=timeout) as answer:
                return answer.status == HTTP_OK
        except urllib.error.HTTPError as refusal:
            refusal.close()
            key = self._key_after(refusal.code)
        if key is None:
            return False
        # The node's key goes to this machine only: past any proxy, and not on with a redirect.
        req.add_unredirected_header("Authorization", f"Bearer {key}")
        direct = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        with direct.open(req, timeout=timeout) as answer:
            return answer.status == HTTP_OK

    def _key_after(self, status: int) -> str | None:
        """The node's service key for a gate on this machine that asked for a sign-in, else None."""
        from dreamference.node.service_key import ServiceKey

        if status != HTTP_UNAUTHORIZED or not ServiceKey.local_endpoint(self.host):
            return None
        return ServiceKey.read()

    def _engine_metrics(self) -> list[tuple[str, float]]:
        """The engine's counters and gauges by name; empty when it does not say."""
        import requests

        from dreamference.vllm_server.model_gate_report import METRIC, METRICS_PATH

        try:
            answer = requests.get(f"{self.host}{METRICS_PATH}", timeout=STATUS_PROBE_TIMEOUT_S)
            if answer.status_code != HTTP_OK:
                return []
            return [(name, float(value)) for name, value in METRIC.findall(answer.text)]
        except (OSError, ValueError):
            return []

    def _engine_health(self) -> int | None:
        """The status of the engine's own `/health`; None when it does not answer in time."""
        import requests

        try:
            return requests.get(f"{self.host}/health", timeout=BUSY_HEALTH_TIMEOUT_S).status_code
        except OSError:
            return None

    def _makes_progress(self, before: list[tuple[str, float]], deadline: float) -> bool:
        """Whether the engine's work moves on from what `before` says until `deadline`."""

        def work(metrics: list[tuple[str, float]]) -> list[tuple[str, float]]:
            return [(name, value) for name, value in metrics if name in PROGRESS_SERIES]

        while time.monotonic() < deadline:
            now = self._engine_metrics()
            if now and work(now) != work(before):
                return True
            time.sleep(PROGRESS_POLL_S)
        return False

    def _busy_or_served(self, before: list[tuple[str, float]]) -> tuple[bool, bool]:
        """Whether a server that failed the check is busy, and whether it has served before.

        A 200 of `/health` means something else on each engine. SGLang gives it once a request made
        progress since it was asked, so it is the proof; it gives 503 while it starts, when its own
        warm-up counts as work. vLLM gives it until an error ended the engine, and ragon-serve
        always, so with them the counters have to move.

        Args:
            before (list[tuple[str, float]]): The engine's metrics from before the check.

        Returns:
            tuple[bool, bool]: Busy, and served before.
        """
        from dreamference.vllm_server.model_gate_report import QUEUED, RUNNING

        counted = any(name in SERVED_TOTALS and value > 0 for name, value in before)
        in_hand = any(name in (*RUNNING, *QUEUED) and value > 0 for name, value in before)
        waits = in_hand and self._chat_timed_out
        if not (counted or waits):
            return False, False
        sglang = any(name in SGLANG_GAUGES for name, _ in before)
        deadline = time.monotonic() + BUSY_HEALTH_TIMEOUT_S
        health = self._engine_health()
        if health == HTTP_UNAVAILABLE and (sglang or not counted):
            return False, False
        busy = waits and health == HTTP_OK and (sglang or self._makes_progress(before, deadline))
        return busy, True

    def served_context(self, timeout: float = 2.0) -> int | None:
        """The context the running server lists for its base model; None when it does not say."""
        import requests

        try:
            answer = requests.get(
                f"{self.host}/v1/models", timeout=timeout, **self.startup_request_options()
            )
            if answer.status_code != HTTP_OK:
                return None
            # The base model is listed first, before its adapters, which carry no length.
            length = answer.json()["data"][0].get("max_model_len")
        except (OSError, ValueError, LookupError, TypeError, AttributeError):
            return None
        return length if isinstance(length, int) and length > 0 else None

    def tell_served_context(self) -> None:
        """Says once that the started server holds less context than it was set to, if it does.

        The engine sizes its KV pool from the memory left after the weights, so the pool can be
        smaller than the context it was started with. The server enforces and lists the smaller one;
        whoever runs this start is told that figure in place of the setting.
        """
        setting = self._context_setting
        served = self.served_context() if setting else None
        if setting is None or served is None or served >= setting:
            return
        _say(
            f"⚠️  The KV pool holds {served:,} tokens, less than the {setting:,} of context the "
            "server was set to. It serves and advertises the smaller figure."
        )
        self._tell_context(served)

    def get_models(self, timeout: float = 2.0) -> list[str]:
        """Queries /v1/models to list active served model IDs.

        Args:
            timeout (float): Request timeout in seconds.

        Returns:
            List[str]: List of model ID strings served on endpoint.
        """
        import requests

        try:
            url = f"{self.host}/v1/models"
            resp = requests.get(url, timeout=timeout, **self.startup_request_options())
            if resp.status_code == HTTP_OK:
                data = resp.json()
                return [m.get(MODEL_ID_KEY) for m in data.get("data", []) if MODEL_ID_KEY in m]
        except (requests.RequestException, ValueError, AttributeError, TypeError):
            pass
        return []

    def warm_up(self, timeout: float = WARM_UP_TIMEOUT_S) -> float | None:
        """Sends one discarded chat request so the first real one runs at full speed.

        Engine-neutral: it goes through the OpenAI-compatible API both vLLM and SGLang serve.
        A failure never fails the start; the server is up either way.

        Args:
            timeout (float): Request timeout in seconds.

        Returns:
            Optional[float]: Seconds the request took, or None if it could not be made.
        """
        models = self.get_models()
        if not models:
            return None
        start = time.monotonic()
        import requests

        try:
            response = requests.post(
                f"{self.host}/v1/chat/completions",
                json={
                    "model": models[0],
                    "messages": [{"role": "user", "content": WARM_UP_PROMPT}],
                    "max_tokens": WARM_UP_MAX_TOKENS,
                    "temperature": 0.0,
                },
                timeout=timeout,
                **self.startup_request_options(),
            )
        except requests.RequestException:
            return None
        if response.status_code != HTTP_OK:
            return None
        return time.monotonic() - start

    def get_container_reserved_memory(self) -> str | None:
        """Returns reserved memory usage and CPU usage of the Docker container (if running via docker).

        Delegates to ContainerDiagnostics.
        """
        if not self.process:
            return None
        return self.diagnostics.get_diagnostics_line()

    def is_vllm_installed(self) -> bool:
        """Checks if vLLM CLI or python package is installed in environment.

        Returns:
            bool: True if vLLM binary or python package exists.
        """
        if shutil.which("vllm") is not None:
            return True
        try:
            res = subprocess.run([sys.executable, "-c", "import vllm"], capture_output=True)
            return res.returncode == 0
        except (OSError, subprocess.SubprocessError):
            return False

    def is_docker_available(self) -> bool:
        """Checks if Docker daemon is running and accessible.

        Returns:
            bool: True if docker binary exists and `docker ps` succeeds.
        """
        if shutil.which("docker") is None:
            return False
        try:
            res = subprocess.run(["docker", "ps"], capture_output=True, timeout=10)
            return res.returncode == 0
        except (OSError, subprocess.SubprocessError):
            return False

    def _tell(self, text: str) -> None:
        if not self.quiet_images:
            _say(text)

    def is_image_present(self, docker_image: str) -> bool:
        """Checks whether target Docker image is present in local Docker registry.

        Args:
            docker_image (str): Name of Docker image to check.

        Returns:
            bool: True if image exists in local Docker daemon. False too when it did not answer in
                time: that is printed (unless `quiet_images`), and `image_check_timed_out` is set.
        """
        self.image_check_timed_out = False
        if shutil.which("docker") is None:
            return False
        try:
            res = subprocess.run(
                ["docker", "image", "inspect", docker_image],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=IMAGE_CHECK_TIMEOUT_S,
            )
            return res.returncode == 0
        except subprocess.TimeoutExpired:
            self.image_check_timed_out = True
            self._tell(
                f"⚠️ Docker did not answer within {IMAGE_CHECK_TIMEOUT_S:g} s whether the image "
                f"'{docker_image}' is here."
            )
            return False
        except (OSError, subprocess.SubprocessError):
            return False

    def ensure_docker_image(self, docker_image: str = DEFAULT_VLLM_IMAGE) -> bool:
        """Ensures that the Docker image exists locally.

        If missing and a local Dockerfile exists, builds the image locally using `docker build`.

        Args:
            docker_image (str): Target Docker image name.

        Returns:
            bool: True if image is present or successfully built, False otherwise.
        """
        if self.is_image_present(docker_image):
            return True
        if self.image_check_timed_out:
            # It may be here: a pull or a build would ask the same Docker, with no limit.
            return False

        # A registry-qualified reference belongs to somebody else and has to be fetched, not built.
        # Building it would tag this project's own Dockerfile output with a third-party name and
        # then launch it believing it was theirs — which, now that recipes can pin their own image,
        # is a live possibility rather than a hypothetical.
        if IMAGE_PATH_SEPARATOR in docker_image:
            from dreamference.config.airgapped_resolver import AirgappedResolver

            AirgappedResolver.require_fetch(
                f"the Docker image '{docker_image}'",
                "load it from a file made elsewhere (`docker load -i`), or lift the air gap "
                "with `ragon airgapped default off`.",
            )
            self._tell(f"📦 Docker image '{docker_image}' not found locally. Pulling...")
            try:
                subprocess.run(["docker", "pull", docker_image], check=True, **self._image_output)
            except (subprocess.CalledProcessError, OSError) as e:
                self._tell(f"❌ Failed to pull Docker image '{docker_image}': {e}")
                return False
            if self.is_image_present(docker_image):
                self._tell(f"✅ Pulled Docker image '{docker_image}'.")
                return True
            return False

        project_root = Path(__file__).resolve().parent.parent.parent
        dockerfile_path = project_root / "Dockerfile"

        # The plain Dockerfile produces DEFAULT_VLLM_IMAGE and nothing else. A recipe that pins
        # another local tag has to be built by hand under that tag; building the plain Dockerfile
        # under its name used to hand vLLM the wrong engine with the right label.
        if docker_image != DEFAULT_VLLM_IMAGE:
            self._tell(
                f"❌ Docker image '{docker_image}' is not present, and it is not the image "
                f"the project Dockerfile builds ({DEFAULT_VLLM_IMAGE})."
            )
            self._tell("💡 Build that image by hand and tag it as the recipe pins it.")
            return False

        if dockerfile_path.is_file():
            from dreamference.config.airgapped_resolver import AirgappedResolver

            # A build fetches its base image and its packages.
            AirgappedResolver.require_fetch(
                f"the Docker image '{docker_image}'",
                "load it from a file made elsewhere (`docker load -i`), or lift the air gap "
                "with `ragon airgapped default off`.",
            )
            self._tell(
                f"📦 Docker image '{docker_image}' not found locally. Building from {dockerfile_path}..."
            )
            try:
                res = subprocess.run(
                    [
                        "docker",
                        "build",
                        "-t",
                        docker_image,
                        "-f",
                        str(dockerfile_path),
                        str(project_root),
                    ],
                    check=True,
                    **self._image_output,
                )
                if res.returncode == 0 and self.is_image_present(docker_image):
                    self._tell(f"✅ Successfully built Docker image '{docker_image}'.")
                    return True
            except subprocess.CalledProcessError as e:
                self._tell(f"❌ Failed to build Docker image '{docker_image}': {e}")
            except (OSError, ValueError) as e:
                self._tell(f"❌ Unexpected error building Docker image '{docker_image}': {e}")

        elif not dockerfile_path.is_file():
            # A release install has the package but not the repository's Dockerfile beside it.
            self._tell(
                f"❌ Docker image '{docker_image}' is not present, and it is built from the "
                "Dockerfile in Ragon's repository, which a release install does not have."
            )
            self._tell(
                "💡 Clone the repository and run `docker build -t "
                f"{docker_image} .` there, or use a model whose recipe pulls its image "
                "(the default model does)."
            )
            return False

        self._tell(f"⚠️  Docker image '{docker_image}' is missing locally and could not be built.")
        return False

    def probe_image(self, docker_image: str) -> dict[str, Any]:
        """Inspects the target Docker image for the capabilities Dreamference's launch command depends on.

        Runs one short throwaway container that reports the installed vLLM version and whether the
        `tensorizer` package is importable. Both facts change which flags are valid, and neither can
        be inferred from the image name. Results are cached per image name because the probe costs
        a container start.

        Args:
            docker_image (str): Docker image name to probe.

        Returns:
            Dict[str, Any]: {'vllm_version': (major, minor) or None, 'has_tensorizer': bool}.
        """
        if docker_image in self._image_probe_cache:
            return self._image_probe_cache[docker_image]

        result: dict[str, Any] = {"vllm_version": None, "has_tensorizer": False}
        # Probing reports on an image; it does not go and get one. This used to call
        # ensure_docker_image, which was harmless while that only ever built a local Dockerfile —
        # but once recipes could pin a registry image, and ensure_docker_image learned to pull,
        # merely *building a command* for a model whose image was not yet on disk started a
        # multi-gigabyte download. Acquisition belongs to start_server, which does it deliberately
        # and once.
        #
        # The unprobed result is deliberately not cached: the image is usually absent only until
        # start_server pulls it, and a cached "unknown" would outlive the reason for it and pick
        # the wrong flag spelling for the rest of the process.
        if not self.is_image_present(docker_image):
            return result

        script = (
            "import importlib.util as u\n"
            "try:\n"
            "    import vllm; print('vllm=' + vllm.__version__)\n"
            "except Exception: pass\n"
            "print('tensorizer=' + str(u.find_spec('tensorizer') is not None))\n"
        )
        try:
            res = subprocess.run(
                [
                    "docker",
                    "run",
                    "--rm",
                    *ContainerLogOptions.args("engine"),
                    *TELEMETRY_OPT_OUT_ARGS,
                    "--entrypoint",
                    "python3",
                    docker_image,
                    "-c",
                    script,
                ],
                capture_output=True,
                text=True,
                timeout=120,
            )
            if res.returncode == 0:
                self._read_image_probe_output(res.stdout, result)
        except (OSError, ValueError, IndexError, subprocess.SubprocessError):
            pass

        self._image_probe_cache[docker_image] = result
        return result

    @staticmethod
    def _read_image_probe_output(stdout: str, result: dict) -> None:
        """Fills `result` from the probe script's `vllm=` and `tensorizer=` lines.

        Args:
            stdout (str): What the probe script printed inside the image.
            result (dict): The probe result to update in place.

        Raises:
            ValueError: A `vllm=` line whose version does not parse.
            IndexError: A `vllm=` line with no minor version.
        """
        for line in stdout.splitlines():
            if line.startswith("vllm="):
                # Strip local/build suffixes such as '0.12.1+cu129' or '0.11.0rc1'
                parts = line.split("=", 1)[1].strip().split("+")[0].split(".")
                result["vllm_version"] = (
                    int(parts[0]),
                    int(re.sub(r"\D.*$", "", parts[1])),
                )
            elif line.startswith("tensorizer="):
                result["has_tensorizer"] = line.split("=", 1)[1].strip() == TENSORIZER_TRUE

    def detect_image_vllm_version(self, docker_image: str) -> tuple | None:
        """Returns the (major, minor) vLLM version inside the target image, or None if undetectable.

        Args:
            docker_image (str): Docker image name to probe.

        Returns:
            Optional[tuple]: (major, minor) version tuple, or None.
        """
        return self.probe_image(docker_image)["vllm_version"]

    def image_has_tensorizer(self, docker_image: str) -> bool:
        """Returns True when the target image can import `tensorizer`.

        Args:
            docker_image (str): Docker image name to probe.

        Returns:
            bool: True if tensorizer is importable inside the image.
        """
        return bool(self.probe_image(docker_image)["has_tensorizer"])

    def build_structured_outputs_args(self, backend: str, docker_image: str) -> list[str]:
        """Builds the CLI flag that selects the structured-outputs (guided decoding) backend.

        vLLM renamed this interface: `--guided-decoding-backend <b>` was deprecated and removed in
        v0.12.0 in favour of `--structured-outputs-config.backend <b>`. The correct spelling depends
        on the vLLM inside the target image, so probe it. When the version cannot be determined the
        modern form is used, because the default image tracks `vllm/vllm-openai:latest`.

        Args:
            backend (str): Requested backend name (e.g. 'auto', 'xgrammar', 'guidance').
            docker_image (str): Docker image the server will run in.

        Returns:
            List[str]: Two-element flag/value pair to append to the launch command.
        """
        version = self.detect_image_vllm_version(docker_image)

        if version is not None and version < STRUCTURED_OUTPUTS_MIN_VERSION:
            return ["--guided-decoding-backend", backend]

        if backend in LEGACY_STRUCTURED_OUTPUT_BACKENDS:
            _say(
                f"⚠️  Structured-outputs backend '{backend}' was removed in vLLM v{STRUCTURED_OUTPUTS_MIN_VERSION[0]}."
                f"{STRUCTURED_OUTPUTS_MIN_VERSION[1]}. Supported backends are: "
                f"{', '.join(SUPPORTED_STRUCTURED_OUTPUT_BACKENDS)}. Passing it through as requested."
            )
        return ["--structured-outputs-config.backend", backend]

    def resolve_tool_call_parser(
        self, model: str, requested: str | None = None, engine: str | None = None
    ) -> str:
        """Determines which vLLM tool-call parser matches the target model.

        Resolution order is explicit request, then the model's registry recipe, then a family guess
        from the model name. The registry step matters because parser choice is not a per-family
        constant: Qwen 2.5 emits Hermes-style `<tool_call>` blocks while Qwen 3.6 emits XML, so a
        name-substring guess silently produces a model whose tool calls never parse.

        Args:
            model (str): Model short alias or HuggingFace repo ID.
            requested (Optional[str]): Caller-supplied parser; 'auto' is treated as unset.
            engine (str | None): The engine whose recipe is read; None is the model's default.

        Returns:
            str: Parser name to pass to --tool-call-parser.
        """
        if requested and requested != ATTENTION_AUTO:
            return requested

        from dreamference.hardware import get_model_launch_overrides

        recipe_parser = get_model_launch_overrides(model, engine).get("tool_call_parser")
        if recipe_parser:
            return recipe_parser

        model_lower = model.lower()
        if MISTRAL_MARKER in model_lower:
            return "mistral"
        return "hermes"

    def _tensorizer_uri(self, model: str, docker_image: str, is_docker_launch: bool) -> str | None:
        """Where the engine reads the model's tensorized weights, or None when it cannot.

        Prints a notice when the image (or the local environment) has no `tensorizer` package.

        Args:
            model (str): Model key or alias with a tensorized copy.
            docker_image (str): The image the engine runs in.
            is_docker_launch (bool): True when the engine runs in Docker, where the host cache
                directory is mounted at /root/.cache/dreamference.

        Returns:
            str | None: The tensorizer URI as the engine sees it; None without tensorizer support
            or without a tensorized file.
        """
        if not self.image_has_tensorizer(docker_image):
            if is_docker_launch:
                _say(
                    f"⚠️  Notice: Running vLLM via Docker container ({docker_image}) which "
                    f"does not include the 'tensorizer' package."
                )
            else:
                _say(
                    "⚠️  Notice: 'tensorizer' package is not installed in vLLM "
                    "environment. (Install via: pip install 'vllm[tensorizer]')"
                )
            return None
        from dreamference.hardware import get_tensorized_path

        tpath = get_tensorized_path(model)
        if not tpath:
            return None
        tpath_obj = Path(tpath)
        dgx_cache_host = Path("~/.cache/dreamference").expanduser()
        if is_docker_launch and tpath_obj.is_relative_to(dgx_cache_host):
            rel = tpath_obj.relative_to(dgx_cache_host).as_posix()
            return (
                "/root/.cache/dreamference"
                if tpath_obj == dgx_cache_host
                else f"/root/.cache/dreamference/{rel}"
            )
        return str(tpath)

    def build_launch_command(
        self,
        model: str = DEFAULT_MODEL,
        port: int = DEFAULT_MODEL_PORT,
        quantization: str | None = None,
        max_model_len: int | None = None,
        gpu_memory_utilization: float | None = None,
        draft_model: str | None = None,
        num_speculative_tokens: int = 5,
        hf_token: str | None = None,
        enable_prefix_caching: bool = True,
        enable_chunked_prefill: bool = True,
        num_scheduler_steps: int = 8,
        attention_backend: str | None = None,
        kv_cache_dtype: str | None = None,
        api_key: str | None = None,
        enable_auto_tool_choice: bool = True,
        tool_call_parser: str | None = None,
        reasoning_parser: str | None = None,
        moe_backend: str | None = None,
        # None, not 8192. Every optional argument here means "unset, fall back to the model's
        # recipe"; a literal default would satisfy `resolved()` before the recipe is ever
        # consulted, which is what silently pinned this at 8192 for every model regardless of what
        # its launch_overrides asked for. The 8192 fallback lives in `resolved()` below.
        max_num_batched_tokens: int | None = None,
        guided_decoding_backend: str | None = None,
        use_tensorizer: bool | None = None,
        # None so the model's recipe can pin its own image. A concrete default here would shadow
        # `docker_image` in launch_overrides exactly the way the old 8192 shadowed
        # max_num_batched_tokens.
        docker_image: str | None = None,
        gate: bool = False,
        serve_adapters: "bool | AdapterStart" = True,
        engine: str | None = None,
        ragon_sessions: int | None = None,
        no_draft: bool = False,
    ) -> list[str]:
        """Constructs the shell command array to launch vLLM OpenAI API server.

        Docker-only policy: always uses Docker (docker run --gpus all ...).
        Fails cleanly with RuntimeError if Docker is unavailable (no native/python fallbacks).

        Optional arguments left as None fall back to the target model's `launch_overrides` recipe in
        `ModelMatrixRegistry`, and then to the module defaults. Models without a recipe therefore see
        exactly the previous behaviour, while a model that needs specific backends (NVFP4 on SM121)
        carries them as registry data instead of requiring a caller to remember the flag set.
        `attention_backend='auto'` counts as unset, since 'auto' delegates the choice by definition.

        Args:
            model (str): Target model short alias or HuggingFace repo ID.
            port (int): Port number for server.
            quantization (Optional[str]): Quantization method. Suppressed for checkpoints that declare
                their own format (NVFP4, AWQ, …), which vLLM auto-detects.
            max_model_len (Optional[int]): Context length limit, never above the recipe's own.
            gpu_memory_utilization (Optional[float]): Memory allocation fraction.
            draft_model (Optional[str]): Speculative decoding draft model.
            num_speculative_tokens (int): Proposed draft tokens per iteration.
            hf_token (Optional[str]): HuggingFace token.
            enable_prefix_caching (bool): Flag to enable prefix KV cache. A recipe carrying
                `enable_prefix_caching: False` overrides a True passed here, because that setting
                records a checkpoint that cannot run with it rather than a preference.
            enable_chunked_prefill (bool): Flag to enable chunked prefill.
            num_scheduler_steps (int): Multi-step scheduling iteration count.
            attention_backend (Optional[str]): Attention implementation backend.
            kv_cache_dtype (Optional[str]): Datatype for KV cache.
            api_key (Optional[str]): Optional API key for OpenAI-compatible auth (not set by default).
            enable_auto_tool_choice (bool): Enable automatic tool choice.
            tool_call_parser (Optional[str]): Parser name for tool calls.
            reasoning_parser (Optional[str]): Parser for models that emit a separate reasoning channel.
            moe_backend (Optional[str]): Mixture-of-experts kernel backend. Load-bearing on GB10: the
                CUTLASS FP4 experts path is compiled for SM120 and corrupts output on SM121.
            max_num_batched_tokens (Optional[int]): Max tokens per batch when chunked prefill active (GB10).
            guided_decoding_backend (Optional[str]): Structured-outputs backend for deterministic JSON/tool
                calls ('auto', 'xgrammar', 'guidance'). When None, no flag is emitted and vLLM applies its
                own default ('auto').
            use_tensorizer (Optional[bool]): Pass model in tensorize (.tensors) format to vLLM if available.
            docker_image (Optional[str]): Docker image to launch vLLM in. None falls back to the
                model's `docker_image` recipe entry, then to the pinned DEFAULT_VLLM_IMAGE.
            gate (bool): The model gate owns `port` (`ModelGate`): the engine listens on loopback
                at the internal port instead, so nothing reaches it but through the gate. The
                container is still named after `port`.
            serve_adapters (bool | AdapterStart): What `server start` prepared for this launch; True
                takes the installed adapters (the drift check), False none. Only behind the gate,
                and only with no API key of the caller's: the engine's key is the gate's.
            engine (str | None): The engine to serve the model with (`server start --engine`,
                `server_engine` in the config); None is the model's default recipe's.
            ragon_sessions (int | None): Fewer ragon-serve sessions than the recipe's, when `start_server`
                cut them to fit the memory available; the batch follows (never above the sessions).
            no_draft (bool): Leave the recipe's drafter out (a retry after a failed start), not
                just unnamed.

        Returns:
            List[str]: Complete executable command list.
        """
        import json

        from dreamference.hardware import (
            get_model_launch_overrides,
            is_model_tensorized,
            model_declares_own_quantization,
            resolve_model_hf_repo,
        )

        hf_model = resolve_model_hf_repo(model)

        token_env = hf_token or os.getenv("HF_TOKEN") or os.getenv("DREAMFERENCE_HF_TOKEN")

        # Behind the gate the engine is on loopback at an internal port; otherwise it is the
        # public server itself, on every interface (image search and the benchmark's containers reach it
        # from Docker's networks).
        from dreamference.vllm_server.model_gate import (
            CONTAINER_TELEMETRY_DIR,
            ENGINE_BIND_ADDRESS,
            ModelGate,
        )

        engine_host = ENGINE_BIND_ADDRESS if gate else ModelGate.public_address()
        engine_port = ModelGate.engine_port(port) if gate else port

        recipe = get_model_launch_overrides(model, engine)
        if max_model_len is not None:
            # Part of the recipe before the platform cuts it, as in start_server's memory check;
            # applied afterwards it would undo the cut that check sized.
            recipe = self.with_context_cap(recipe, max_model_len)
            max_model_len = None
        # The platform cuts the registry's recipe, as start_server's check did; cutting the already
        # reduced one again keeps the recipe's pool per session and drops 3 sessions to 1.
        if RagonServeLaunchBuilder.is_ragon(recipe):
            recipe = self.with_platform_plan(recipe) or recipe
        if ragon_sessions:
            recipe = self.with_ragon_sessions(recipe, ragon_sessions)
        no_draft = no_draft or num_speculative_tokens == 0
        if no_draft:
            # A retry after a failed start: the recipe's drafter is left out, not just unnamed.
            recipe = ModelMatrixRegistry.without_drafter(recipe)
            draft_model = None

        def resolved(value: _T | None, key: str, fallback: _T) -> _T:
            """Explicit caller argument wins; otherwise the model recipe; otherwise the module default."""
            if value is not None:
                return value
            return recipe.get(key, fallback)

        max_model_len = resolved(max_model_len, "max_model_len", DEFAULT_MAX_MODEL_LEN)
        gpu_memory_utilization = resolved(
            gpu_memory_utilization, "gpu_memory_utilization", DEFAULT_GPU_MEMORY_UTILIZATION
        )
        kv_cache_dtype = resolved(kv_cache_dtype, "kv_cache_dtype", DEFAULT_KV_CACHE_DTYPE)
        moe_backend = resolved(moe_backend, "moe_backend", None)
        reasoning_parser = resolved(reasoning_parser, "reasoning_parser", None)
        use_tensorizer = resolved(use_tensorizer, "use_tensorizer", False)
        guided_decoding_backend = resolved(
            guided_decoding_backend, "guided_decoding_backend", DEFAULT_GUIDED_DECODING_BACKEND
        )
        max_num_batched_tokens = resolved(max_num_batched_tokens, "max_num_batched_tokens", 8192)
        # Resolved before anything inspects the image: image_has_tensorizer and
        # build_structured_outputs_args both probe it, and probing the wrong one produces flags
        # built for a vLLM that is not the one about to run.
        docker_image = resolved(docker_image, "docker_image", DEFAULT_VLLM_IMAGE)
        if not attention_backend or attention_backend == ATTENTION_AUTO:
            attention_backend = recipe.get("attention_backend", "auto")

        # Prefix caching is the one knob a recipe may veto outright rather than merely default.
        # The others express a preference the caller is free to overrule; this one can express an
        # impossibility. A hybrid GDN/mamba target fronted by a drafter with a larger attention
        # page ends up with KV cache groups whose block sizes do not divide the hash granularity,
        # and vLLM's coordinator aborts at startup rather than degrading — so a config-level
        # `enable_prefix_caching = true` has to lose to the checkpoint that cannot honour it.
        if recipe.get("enable_prefix_caching") is False:
            enable_prefix_caching = False

        # 70B/72B checkpoints published in BF16 need an explicit FP8 request to fit GB10. Checkpoints
        # that are already quantized announce their format in config.json, so adding a guess here would
        # override vLLM's own detection with a value derived from nothing but the model name.
        if (
            not quantization
            and not model_declares_own_quantization(model)
            and (LARGE_MODEL_MARKERS[0] in model.lower() or LARGE_MODEL_MARKERS[1] in model.lower())
        ):
            quantization = "fp8"

        tool_call_parser = self.resolve_tool_call_parser(model, tool_call_parser, engine)

        if RagonServeLaunchBuilder.is_ragon(recipe):
            if not self.is_docker_available():
                raise DockerUnavailableError(
                    "Docker is required to run the model server but is not available. "
                    "Please ensure Docker is installed and the daemon is running (`docker ps` must succeed)."
                )
            # ragon-serve has no API key of its own; accepting one here would serve the model open
            # while the caller believes it is closed.
            if api_key:
                raise RuntimeError(
                    "ragon-serve takes no API key. Serve without --api-key, or serve this model with "
                    "SGLang, which does: ragon-admin server start --engine sglang --api-key ..."
                )
            # No HuggingFace token: the weights are fetched on the host before the launch, and the
            # engine never reaches the Hub.
            switched = RagonServeLaunchBuilder.with_grammar_switch(recipe, docker_image)
            cmd = self._docker_run_prefix(port, gpu_memory_utilization, switched, None)
            telemetry = (
                ModelGate.telemetry_volumes()
                if RagonServeLaunchBuilder.takes_telemetry(docker_image)
                else []
            )
            cmd.extend(telemetry)
            # Installed adapters, for a build that lists the feature: the key it is given guards
            # only the load routes and only the gate holds it (the caller's key stays refused).
            from dreamference.vllm_server.adapter_serving import AdapterServing

            adapter_args: list[str] = []
            if gate and serve_adapters:
                drafts = RagonServeLaunchBuilder.drafts(recipe)
                start = AdapterServing.for_launch(model, port, serve_adapters, drafts=drafts)
                adapter_args = AdapterServing.ragon_args(
                    model, recipe, start.adapters, start.library, start.key
                )
                if adapter_args:
                    cmd.extend(AdapterServing.library_mounts(start.library))
            cmd.append(docker_image)
            cmd.extend(
                RagonServeLaunchBuilder.server_args(
                    hf_model,
                    recipe,
                    engine_port,
                    max_model_len,
                    host=engine_host,
                )
            )
            if telemetry:
                cmd.extend([TELEMETRY_FLAG, f"{CONTAINER_TELEMETRY_DIR}/{TELEMETRY_SOCKET}"])
            cmd.extend(adapter_args)
            return cmd

        if SGLangLaunchBuilder.is_sglang(recipe):
            if not self.is_docker_available():
                raise DockerUnavailableError(
                    "Docker is required to run the model server but is not available. "
                    "Please ensure Docker is installed and the daemon is running (`docker ps` must succeed)."
                )
            # Installed adapters (specs/DREAMFERENCE_RAGON_ADAPTERS.md §8): none unless one is
            # installed for this model, so the launch line is otherwise unchanged.
            from dreamference.vllm_server.adapter_serving import AdapterServing

            start = AdapterServing.for_launch(
                model, port, serve_adapters if gate and not api_key else False, own_library=False
            )
            adapters = start.adapters
            cmd = self._docker_run_prefix(
                port,
                gpu_memory_utilization,
                AdapterServing.with_headroom(recipe, adapters),
                token_env,
            )
            for env_key, env_val in sorted(SGLangLaunchBuilder.container_env().items()):
                cmd.extend(["-e", f"{env_key}={env_val}"])
            # The recipe's runtime patches of the image's Python (with the adapters' while they
            # are served), written by start_server before the launch.
            from dreamference.vllm_server.sglang_runtime_patcher import SGLangRuntimePatcher

            cmd.extend(
                SGLangRuntimePatcher.mount_args(
                    SGLangRuntimePatcher.for_launch(recipe, lora=bool(adapters))
                )
            )
            # The image's own entrypoint, as the recipe this entry follows runs it.
            cmd.append(docker_image)
            cmd.extend(
                SGLangLaunchBuilder.server_args(
                    hf_model,
                    recipe,
                    engine_port,
                    max_model_len,
                    gpu_memory_utilization,
                    tool_call_parser,
                    reasoning_parser,
                    api_key,
                    host=engine_host,
                )
            )
            cmd.extend(AdapterServing.server_args(recipe, adapters, start.key))
            return cmd

        base_args: list[str] = [
            "--host",
            engine_host,
            "--port",
            str(engine_port),
            "--max-model-len",
            str(max_model_len),
            "--gpu-memory-utilization",
            str(gpu_memory_utilization),
            "--trust-remote-code",
            "--async-scheduling",
        ]

        if enable_prefix_caching:
            base_args.append("--enable-prefix-caching")
        else:
            # Stated in the negative rather than omitted. vLLM's CacheConfig defaults
            # enable_prefix_caching to True, so leaving the flag off asks for whatever vLLM
            # prefers — which for every model here is "on". Turning it off has to be said.
            base_args.append("--no-enable-prefix-caching")
        if enable_chunked_prefill:
            base_args.append("--enable-chunked-prefill")
            if max_num_batched_tokens and max_num_batched_tokens > 0:
                base_args.extend(["--max-num-batched-tokens", str(max_num_batched_tokens)])
        if attention_backend and attention_backend != ATTENTION_AUTO:
            base_args.extend(["--attention-backend", attention_backend])
        if kv_cache_dtype:
            base_args.extend(["--kv-cache-dtype", kv_cache_dtype])
        if moe_backend:
            base_args.extend(["--moe-backend", moe_backend])
        if api_key:
            base_args.extend(["--api-key", api_key])
        if enable_auto_tool_choice:
            base_args.append("--enable-auto-tool-choice")
        if tool_call_parser:
            base_args.extend(["--tool-call-parser", tool_call_parser])
        if reasoning_parser:
            base_args.extend(["--reasoning-parser", reasoning_parser])
        # Before the image is asked anything: without Docker every question is one more wait.
        if not self.is_docker_available():
            raise DockerUnavailableError(
                "Docker is required to run vLLM but is not available. "
                "Please ensure Docker is installed and the daemon is running (`docker ps` must succeed)."
            )
        if guided_decoding_backend:
            base_args.extend(
                self.build_structured_outputs_args(guided_decoding_backend, docker_image)
            )

        # Resolved like any other recipe key, so a model that genuinely wants the checkpoint's own
        # sampling can set `generation_overrides` to None and get it.
        generation_overrides = resolved(None, "generation_overrides", DEFAULT_GENERATION_OVERRIDES)
        if generation_overrides:
            base_args.extend(["--override-generation-config", json.dumps(generation_overrides)])

        # One resolved loader, emitted once. This used to hardcode fastsafetensors here and append
        # a second --load-format for tensorizer below, leaving two copies of the flag on the
        # command line and the winner decided by argparse rather than by intent.
        #
        # The default is vLLM's own choice rather than fastsafetensors, because fastsafetensors
        # is a pessimisation on this hardware: it is built around GDS, the GB10 platform has no
        # GDS support ("GDS is not supported in this platform but nogds is False"), and its
        # fallback stages every shard through host bounce buffers. On unified memory the bounce
        # buffer and the destination tensor are the same physical RAM, so a 78 GB checkpoint is
        # resident twice at the peak. vLLM's default mmaps the shards instead, which is
        # page-cache backed and therefore reclaimable.
        load_format = resolved(None, "load_format", DEFAULT_LOAD_FORMAT)

        # Ask the image whether it can import tensorizer. The image name says nothing about this.
        t_uri = None
        if use_tensorizer and is_model_tensorized(model):
            t_uri = self._tensorizer_uri(model, docker_image, is_docker_launch=True)
        if t_uri:
            load_format = "tensorizer"
            base_args.extend(
                [
                    "--model-loader-extra-config",
                    json.dumps({"tensorizer_uri": t_uri, "tensorizer_dir": None}),
                ]
            )

        # 'auto' is vLLM's own default, so passing it explicitly only adds noise to the command
        # line and to any future diff of it.
        if load_format and load_format != ATTENTION_AUTO:
            base_args.extend(["--load-format", load_format])

        # A pinned recipe serves the commit it was measured on and downloaded at; without these the
        # engine resolves the repository's default branch, which the cache may not hold.
        revision = recipe.get("revision")
        if revision:
            base_args.extend(["--revision", revision, "--tokenizer-revision", revision])
            # The recipe's patched chat template, written by start_server (ChatTemplatePatcher),
            # as the SGLang launch passes it.
            patches = recipe.get("chat_template_patches")
            if patches:
                from dreamference.vllm_server.chat_template_patcher import ChatTemplatePatcher

                base_args.extend(
                    [
                        "--chat-template",
                        ChatTemplatePatcher.container_path(hf_model, revision, patches),
                    ]
                )

        speculative = (
            None
            if no_draft
            else self.resolve_speculative_config(model, draft_model, num_speculative_tokens)
        )
        cmd = self._docker_run_prefix(port, gpu_memory_utilization, recipe, token_env)
        # Weights that are on the disk are loaded from it, never asked for at the Hub.
        from dreamference.hardware.model_downloader import ModelDownloader

        drafter = speculative or {}
        cmd.extend(
            ModelDownloader.offline_env_args(
                model, recipe.get("revision"), drafter.get("model"), drafter.get("revision")
            )
        )
        # Persist torch.compile output across container lifetimes. This lands inside the
        # dreamference cache volume _docker_run_prefix mounts, so no extra -v is needed; the recipe
        # env above cannot override it, since a per-model cache root would defeat the point.
        cmd.extend(["-e", f"VLLM_CACHE_ROOT={CONTAINER_VLLM_CACHE_ROOT}"])
        cmd.extend(["-e", "CUTE_DSL_ARCH=sm_121a"])
        cmd.extend(["-e", "VLLM_LOGGING_LEVEL=DEBUG"])
        cmd.extend(["-e", "VLLM_DEBUG_LOG_API_SERVER_RESPONSE=1"])
        cmd.extend(["-e", "VLLM_DEBUG_LOG_API_SERVER_REQUEST=1"])
        cmd.extend(["--entrypoint", "vllm", docker_image, "serve", hf_model, *base_args])

        if quantization:
            cmd.extend(["--quantization", quantization])

        if speculative:
            cmd.extend(["--speculative-config", json.dumps(speculative)])

        extra_args = recipe.get("extra_args")
        if extra_args:
            cmd.extend(str(a) for a in extra_args)

        return cmd

    def _docker_run_prefix(
        self,
        port: int,
        gpu_memory_utilization: float,
        recipe: dict[str, Any],
        token_env: str | None,
    ) -> list[str]:
        """Builds the engine-independent part of the `docker run` command.

        Shared by the vLLM and SGLang launches, so both get the same container name, cgroup
        memory cap, CPU limit, OOM score, mounts and recipe environment -- the host-safety layer
        does not depend on which engine runs inside.

        Args:
            port (int): Serving port; names the container.
            gpu_memory_utilization (float): The engine's memory fraction; sizes the cgroup cap.
            recipe (Dict[str, Any]): The model's launch_overrides ('env' and
                'container_headroom_gb' are read here).
            token_env (Optional[str]): HuggingFace token to pass through, if any.

        Returns:
            List[str]: `docker run` and its options, up to but excluding the image.
        """
        from dreamference.hardware.model_downloader import ModelDownloader

        dgx_cache = str(Path("~/.cache/dreamference").expanduser())
        # Created as the user before Docker can create them as root (HostMountSources).
        HostMountSources.prepare()
        HostMountSources.ensure_dir(Path(VLLM_CACHE_HOME))

        # Leave the host some CPU so the desktop keeps scheduling during model load.
        total_cpus = os.cpu_count() or 1
        cpus_limit = max(1.0, total_cpus * 0.7)

        # The memory cap is what actually stops a hard freeze. On unified memory the weights
        # vLLM pins come out of the same pool as the compositor's, and the kernel cannot
        # reclaim driver-pinned pages — so it livelocks in reclaim instead of OOM-killing
        # anything (journals from the freezes show NVRM NV_ERR_NO_MEMORY and page-cache
        # flushing, but no oom-kill). Capping the container's cgroup gives the kernel a
        # bounded scope it *can* kill, turning a power-button reset into a dead container.
        # --memory-swap equal to --memory disables container swap: swapping 70+ GB of weights
        # to a 16 GB swapfile is what drags the desktop under before the cap is ever reached.
        #
        # Size it against the arena, not against total memory. `total - reserve` produced a
        # 110 GB cap for a 97.3 GB arena — a ceiling the container could never
        # reach, so it bounded nothing and the host froze underneath it. Anchored to the arena
        # the cap is reachable by construction, and hitting it kills the container instead.
        # Still clamped by the host reserve, so a reckless recipe cannot raise it back out of
        # range.
        #
        # On strix-halo-linux the cap covers host memory only: the GPU's GTT pages are not charged to
        # the container's cgroup (what the engine allocates on the device never counts here, as on
        # the GB10), so the GPU side is bounded by the session fit and the pre-load check instead.
        from dreamference.hardware.hardware_manager import HardwareManager

        total_mem_gb = HardwareManager.detect_gb10_hardware().total_unified_memory_gb
        container_mem_gb = max(
            1.0,
            min(
                total_mem_gb * float(gpu_memory_utilization)
                + float(recipe.get("container_headroom_gb", CONTAINER_MEM_HEADROOM_GB)),
                total_mem_gb - HOST_MEMORY_RESERVE_GB,
            ),
        )

        cmd = [
            "docker",
            "run",
            *ContainerLogOptions.args("engine", max_size="20m", max_file=5),
            "--ipc=host",
            "--network",
            "host",
            *ContainerRestart.args(),
            "--name",
            f"dreamference-vllm-{port}",
            *gpu_docker_args(),
            f"--cpus={cpus_limit:.1f}",
            f"--memory={container_mem_gb:.0f}g",
            f"--memory-swap={container_mem_gb:.0f}g",
            f"--oom-score-adj={CONTAINER_OOM_SCORE_ADJ}",
            *ModelDownloader.container_volume_args(),
            "-v",
            f"{dgx_cache}:/root/.cache/dreamference",
        ]
        if token_env:
            # By name only: Docker copies the value from the environment start_server gives the
            # `docker run`, so the token never appears in the command it prints or in `ps`.
            cmd.extend(["-e", "HF_TOKEN"])
        # vLLM reports hardware, model architecture, quantisation and settings to stats.vllm.ai at
        # start and every ten minutes after (no prompts). Found running; these turn
        # it off, and DO_NOT_TRACK covers the other libraries in either engine's image that honour
        # it.
        cmd.extend(TELEMETRY_OPT_OUT_ARGS)
        # Kernel-backend selection for some layers (notably NVFP4 MoE) is read from the process
        # environment rather than CLI flags, so the recipe's env has to cross the container boundary.
        for env_key, env_val in sorted(recipe.get("env", {}).items()):
            cmd.extend(["-e", f"{env_key}={env_val}"])
        return cmd

    @classmethod
    def _stop_index_scopes(cls) -> None:
        """Stops every running `ragon-code` index run before a model loads.

        ragon-code runs its indexers in `ragon-index-*` scopes of the user's systemd
        (specs/DREAMFERENCE_RAGON_CODE_INDEX.md §9.2) and stops them itself when it sees a load,
        but only after the load has begun; stopping them here keeps `check_host_safety()`'s view
        of free memory true. A stopped run is recorded `deferred: stopped` (no peak is recorded for it) and retried
        later.
        Without a user systemd (a container, CI) there is nothing to stop.
        """
        with contextlib.suppress(OSError, subprocess.SubprocessError):
            subprocess.run(
                ["systemctl", "--user", "stop", "ragon-index-*"],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=30,
                check=False,
            )

    @classmethod
    def check_host_safety(cls) -> None:
        """Verifies the host can survive loading a large model, and exits with instructions if not.

        Applies to anything that materialises a full checkpoint — serving it or serialising it —
        because both pin the same tens of GB. Every check here failed open earlier, when
        six loads in one hour took the machine down hard enough to need the power button.

        Every condition here is blocking. They are reported together rather than one at a time,
        because each fix needs a separate sudo and discovering them serially would mean five
        edit-rerun cycles to get to a first load.

        Raises:
            SystemExit: If any check fails.
        """
        problems: list[str] = []

        # sysstat's sar/sadc history is the only record of memory and I/O pressure that outlives a
        # hard reset. Without it a freeze leaves nothing to diagnose from.
        if shutil.which("sar") is None:
            problems.append(
                "sysstat is not installed.\n"
                "   Loading a model can freeze the machine, and sysstat's sar/sadc history is the\n"
                "   only post-mortem evidence that survives a hard reset.\n"
                "     sudo apt install sysstat\n"
                "     sudo sed -i 's/^ENABLED=.*/ENABLED=\"true\"/' /etc/default/sysstat\n"
                "     sudo systemctl enable --now sysstat"
            )

        # An OOM handler is the difference between a dead container and a dead machine. Every
        # freeze shared one trait: the kernel OOM killer never ran. Driver-pinned
        # pages are unreclaimable and are not charged to any process the killer would pick, so the
        # kernel grinds in reclaim instead of ending anything. systemd-oomd and earlyoom watch PSI
        # pressure and act *before* that point, which is the only thing that reliably breaks the
        # livelock from inside.
        oom_problem = cls._oom_handler_problem()
        if oom_problem:
            problems.append(oom_problem)

        # Swap is where the kernel puts cold anonymous pages when it needs room. Too little and it
        # has nowhere to shed them to, so it stalls on reclaim instead.
        # 1% tolerance: mkswap reserves a header page, so a file created at exactly the target size
        # reports slightly under it. Without this, `fallocate -l 64G` yields 63.99 GB and the check
        # can never pass however large the file is made.
        swap_gb = cls._swap_total_gb()
        if swap_gb < MIN_SWAP_GB * 0.99:
            problems.append(
                f"Swap is {swap_gb:.2f} GB; {MIN_SWAP_GB:.0f} GB or more is required.\n"
                f"   Swap is what lets the kernel shed cold anonymous pages slowly instead of\n"
                f"   stalling, and it costs only disk.\n"
                f"     sudo swapoff /swap.img\n"
                f"     sudo fallocate -l {MIN_SWAP_GB:.0f}G /swap.img && sudo chmod 600 /swap.img\n"
                f"     sudo mkswap /swap.img && sudo swapon /swap.img"
            )

        # Reclaim headroom. Both of these decide how early kswapd starts freeing pages relative to
        # how fast a loader can consume them. At stock values on a 128 GB box the gap between "we
        # should reclaim" and "we are out" is small enough that a 78 GB load crosses it faster than
        # reclaim can respond, which is the direct-reclaim stall the freezes were made of. Raising
        # them buys the kernel room to work ahead instead of blocking allocators.
        for name, wanted, why in (
            (
                "vm.min_free_kbytes",
                cls.min_free_kbytes(),
                "keeps a larger emergency pool so allocations do not stall waiting on reclaim",
            ),
            (
                "vm.watermark_scale_factor",
                WATERMARK_SCALE_FACTOR,
                "starts background reclaim earlier, so kswapd stays ahead of the loader",
            ),
        ):
            current = cls._sysctl_int(name)
            if current is not None and current < wanted:
                problems.append(
                    f"{name} is {current}; {wanted} or more is required\n"
                    f"   ({why}).\n"
                    f"     sudo sysctl -w {name}={wanted}\n"
                    f"     echo '{name}={wanted}' | sudo tee -a /etc/sysctl.d/99-dreamference.conf"
                )

        problems.extend(cls._strix_halo_problems())

        if problems:
            listed = "\n\n".join(f"{i}. {p}" for i, p in enumerate(problems, 1))
            _say(
                f"\n❌ Refusing to load: {len(problems)} host safety "
                f"{'check' if len(problems) == 1 else 'checks'} failed.\n\n"
                f"{listed}\n\n"
                f"These guard against the freeze mode this hardware is prone to: unreclaimable\n"
                f"driver-pinned pages starving the host with no OOM kill to end it.\n\n"
                f"💡 `ragon-admin host setup` applies these for you (sudo asks for your password).\n"
            )
            sys.exit(1)

    @classmethod
    def _strix_halo_problems(cls) -> list[str]:
        """The checks only a Strix Halo node has: kernel floor, KFD SVM, the memory rule, stuck GPU memory.

        Nothing is written: no GRUB, no firmware, no reboot. Empty on every other platform.
        """
        if current_platform() != PLATFORM_STRIX_HALO_LINUX:
            return []
        problems: list[str] = []
        release = os.uname().release
        if not kernel_meets_strix_floor(release):
            problems.append(
                f"Kernel {release} is below the floor of a Strix Halo node.\n"
                "   AMD's two KFD fixes for gfx1151 are in 6.18.4, Ubuntu 24.04's HWE kernel\n"
                "   6.17.0-19 and its OEM kernel 6.14.0-1018, or later. Install a newer kernel\n"
                "   and reboot; Ragon does not do either."
            )
        if kfd_has_svm() is False:
            problems.append(
                "The kernel's KFD does not report SVM (capability bit 0x08000000 is not set).\n"
                "   The model server needs a kernel built with CONFIG_HSA_AMD_SVM."
            )
        memory = read_strix_memory()
        tier, message = strix_memory_verdict(memory)
        if tier is None:
            problems.append(f"GPU memory: {message}")
        engine_running = cls._process_argv(RAGON_SERVE_PROGRAM) is not None
        stuck = strix_stuck_gpu_memory(memory, engine_running)
        if stuck:
            problems.append(
                f"{stuck}.\n   A killed engine left its GPU pages allocated; the driver frees them only\n"
                "   on reboot, and a new start on top of them fails to load."
            )
        return problems

    @classmethod
    def _oom_handler_problem(cls) -> str | None:
        """Reports why no userspace OOM handler will act on this host, if none will.

        Checks systemd-oomd and earlyoom, the two PSI-driven handlers packaged on Ubuntu. Either
        one is sufficient in principle; the point is that *something* acts on memory pressure
        before the kernel livelocks in reclaim.

        A running unit is not the same as an armed one, which is what the earlier freeze
        cost a power button to establish. earlyoom was active throughout and never so much as
        logged: it only acts when available memory *and* free swap are both under their minimums,
        and the pages that starve this host are driver-pinned and unswappable, so free swap sits
        at 100% and the conjunction can never be satisfied. Adding a 64 GB swapfile that morning
        made it strictly worse — a small swap could at least fill. So earlyoom's actual argv is
        checked, not merely its unit state.

        Returns:
            Optional[str]: A description and fix, or None if a handler is running and armed.
        """
        if cls._unit_is_active("systemd-oomd"):
            return None

        earlyoom_argv = cls._process_argv("earlyoom")
        if earlyoom_argv is not None:
            fault = cls._earlyoom_fault(earlyoom_argv)
            if fault is None:
                return None
            return (
                f"earlyoom is running but is misconfigured for this hardware.\n"
                f"   {fault}\n"
                f"   Install arguments that work here, and report every minute so the next\n"
                f"   freeze leaves a trail:\n"
                f"     {EARLYOOM_CONFIGURE_CMD}\n"
                f"     sudo systemctl restart earlyoom\n"
                f"   Current arguments: {' '.join(earlyoom_argv[1:]) or '(none)'}"
            )

        return (
            "No userspace OOM handler is running.\n"
            "   Loading a large model on unified memory can starve the host without ever\n"
            "   tripping the kernel OOM killer — the pages the driver pins are unreclaimable\n"
            "   and belong to no killable process, so the machine livelocks instead of\n"
            "   dropping the server. A PSI-driven handler ends it before that.\n"
            "     sudo systemctl enable --now systemd-oomd\n"
            "   or, covering every cgroup without per-slice opt-in:\n"
            "     sudo apt install earlyoom\n"
            "     # then arm it — the stock swap gate leaves it unable to fire on this hardware\n"
            f"     {EARLYOOM_CONFIGURE_CMD}\n"
            "     sudo systemctl enable --now earlyoom"
        )

    @staticmethod
    def _unit_is_active(unit: str) -> bool:
        """Reports whether a systemd unit is active.

        Args:
            unit (str): Unit name, without the .service suffix.

        Returns:
            bool: True if systemctl reports the unit active, False otherwise or on error.
        """
        try:
            return (
                subprocess.run(["systemctl", "is-active", "--quiet", unit], timeout=5).returncode
                == 0
            )
        except (OSError, subprocess.SubprocessError):
            return False

    @staticmethod
    def _process_argv(name: str) -> list[str] | None:
        """Returns the argv of a running process, found by executable name.

        Read from /proc directly rather than via pgrep, because the arguments are the whole point:
        a unit file's ExecStart still contains the unexpanded `$EARLYOOM_ARGS`, so only the live
        process knows what the daemon is actually enforcing.

        Args:
            name (str): Executable basename to match, e.g. 'earlyoom'.

        Returns:
            Optional[List[str]]: The process's argv, or None if no such process is running.
        """
        try:
            entries = [entry.name for entry in Path("/proc").iterdir()]
        except OSError:
            return None

        for entry in entries:
            if not entry.isdigit():
                continue
            try:
                with Path(f"/proc/{entry}/cmdline").open("rb") as f:
                    raw = f.read()
            except OSError:
                # Process exited between listdir and open, or belongs to another user.
                continue
            argv = [part.decode(errors="replace") for part in raw.split(b"\0") if part]
            if argv and Path(argv[0]).name == name:
                return argv
        return None

    @staticmethod
    def _earlyoom_flag_value(argv: list[str], flag: str) -> float | None:
        """Reads a numeric earlyoom flag, in either the separated or attached form.

        Args:
            argv (List[str]): earlyoom's argv, including argv[0].
            flag (str): Flag to read, e.g. '-m'.

        Returns:
            Optional[float]: The SIGTERM component of the value — `-m 10,5` means SIGTERM at 10%
            and SIGKILL at 5%, and the SIGTERM point is the one reached first, so it governs.
            None if the flag is absent or unparseable. A repeated flag reads its last
            occurrence, as earlyoom's getopt does.
        """
        for index in range(len(argv) - 1, 0, -1):
            arg = argv[index]
            if arg == flag:
                value = argv[index + 1] if index + 1 < len(argv) else ""
            elif arg.startswith(flag) and len(arg) > len(flag):
                value = arg[len(flag) :]
            else:
                continue
            try:
                return float(value.split(",")[0])
            except ValueError:
                return None
        return None

    @classmethod
    def _earlyoom_fault(cls, argv: list[str]) -> str | None:
        """Reports why earlyoom's thresholds are wrong for this hardware, if they are.

        Two ways to get this wrong, and the stock configuration manages both:

        * The swap gate. earlyoom acts only when available memory *and* free swap are below their
          minimums, and the pages that exhaust this host are driver-pinned and never reach swap,
          so free swap stays pegged near 100% and any `-s` under 100 holds it shut forever. This
          is why it was silent through the earlier freeze.
        * The memory threshold. A healthy load on this hardware runs its whole duration under
          10% available, because the driver pins the arena at CUDA init before any weights are
          read. Stock `-m 10` therefore kills every successful launch, which it did three times
          in a row before this was calibrated.

        Args:
            argv (List[str]): earlyoom's argv, including argv[0].

        Returns:
            Optional[str]: A one-line description of the fault, or None if the thresholds work.
        """
        swap_pct = cls._earlyoom_flag_value(argv, "-s")
        swap_kib = cls._earlyoom_flag_value(argv, "-S")
        gate_open = (swap_pct is not None and swap_pct >= SWAP_FULL_PCT) or (
            swap_kib is not None and swap_kib >= cls._swap_total_gb() * (1024**2)
        )
        if not gate_open:
            return (
                f"Its swap gate ({f'-s {swap_pct:g}' if swap_pct is not None else 'default -s 10'}) "
                f"means it can never fire: it acts only when memory AND free swap are both low, "
                f"and driver-pinned pages never reach swap, so free swap stays at 100%."
            )

        mem_pct = cls._earlyoom_flag_value(argv, "-m")
        mem_pct = 10.0 if mem_pct is None else mem_pct
        if mem_pct > MAX_EARLYOOM_MEM_PCT:
            return (
                f"Its memory threshold (-m {mem_pct:g}) kills healthy loads: the driver pins the "
                f"whole arena at CUDA init, so a working load sits under 10% available for its "
                f"entire duration and earlyoom SIGTERMs the engine every time."
            )
        return None

    @staticmethod
    def _mem_total_kb() -> int:
        """MemTotal from /proc/meminfo in kB, the RAM Linux sees (a GPU carve-out is not in it); 0 if unreadable."""
        try:
            for line in Path("/proc/meminfo").read_text().splitlines():
                if line.startswith("MemTotal:"):
                    return int(line.split()[1])
        except (OSError, ValueError, IndexError):
            pass
        return 0

    @classmethod
    def min_free_kbytes(cls) -> int:
        """The vm.min_free_kbytes host setup asks for: 1 % of the host's RAM, at most 1 GiB (the GB10's).

        Returns:
            int: The value in kB; the cap when MemTotal cannot be read.
        """
        total = cls._mem_total_kb()
        if total <= 0:
            return MAX_MIN_FREE_KBYTES
        return min(MAX_MIN_FREE_KBYTES, total * MIN_FREE_KBYTES_PERCENT // 100)

    @staticmethod
    def _sysctl_int(name: str) -> int | None:
        """Reads an integer sysctl from /proc/sys without shelling out.

        Args:
            name (str): Dotted sysctl name, e.g. 'vm.min_free_kbytes'.

        Returns:
            Optional[int]: The value, or None if the knob is absent or unreadable.
        """
        try:
            with Path("/proc/sys/" + name.replace(".", "/")).open() as f:
                return int(f.read().strip())
        except (OSError, ValueError):
            return None

    @staticmethod
    def _swap_total_gb() -> float:
        """Reads the swap that is backed by disk, in GB.

        Compressed swap in memory (zram) is left out: on unified memory its pages are kept in the
        same RAM the model is short of, so it cannot be where cold pages go to make room, which is
        the whole point of the check. Ubuntu and DGX OS set up a swap file, not zram, but not
        every GB10 machine has been seen (specs/DREAMFERENCE_SETUP.md §3.5).

        Returns:
            float: Disk-backed swap in GB from /proc/swaps; where that cannot be read, SwapTotal
            from /proc/meminfo; 0.0 if neither can.
        """
        try:
            with Path("/proc/swaps").open() as f:
                lines = f.read().splitlines()[1:]
            total_kb = 0
            for line in lines:
                fields = line.split()
                if len(fields) >= SWAPS_MIN_FIELDS and not Path(fields[0]).name.startswith("zram"):
                    total_kb += int(fields[2])
            return total_kb / (1024**2)
        except (OSError, ValueError):
            pass
        try:
            with Path("/proc/meminfo").open() as f:
                swap_line = next((line for line in f if line.startswith("SwapTotal:")), "")
            if swap_line:
                return int(swap_line.split()[1]) / (1024**2)
        except (OSError, ValueError, IndexError):
            pass
        return 0.0

    @staticmethod
    def _evict_model_page_cache(model: str) -> float:
        """Drops the model's shards from the page cache ahead of a load.

        A failed or repeated launch leaves tens of GB of shard pages cached — 98 GB was resident
        when this machine last froze. Those pages are clean and reclaimable in principle, but
        reclaiming them *while* the loader streams the same files is what turns a slow load into a
        livelock. Evicting first means the loader starts against free memory instead of racing
        reclaim for it.

        Uses posix_fadvise(POSIX_FADV_DONTNEED), which needs no privileges and touches only this
        model's files, rather than /proc/sys/vm/drop_caches, which needs root and evicts globally.

        Args:
            model (str): Model key or alias whose snapshot should be evicted.

        Returns:
            float: Approximate GB of file data the eviction was requested for.
        """
        from dreamference.hardware import ModelDownloader
        from dreamference.hardware.file_cache import FileCache

        try:
            snapshot_dir = ModelDownloader.get_model_snapshot_dir(model)
        except (OSError, ValueError, KeyError):
            snapshot_dir = None
        if not snapshot_dir:
            return 0.0

        return FileCache.drop(sorted(snapshot_dir.rglob("*"))) / (1024**3)

    @staticmethod
    def _snapshot_size_bytes(snapshot_dir: Path) -> int:
        """Adds up the size of every file in a model snapshot.

        Snapshots are trees of symlinks into the blob store; they are followed so the shards are
        counted at full size rather than as zero-byte links.

        Args:
            snapshot_dir (Path): The HuggingFace snapshot directory.

        Returns:
            int: Total bytes; a file that cannot be read counts as zero.
        """
        total_bytes = 0
        for path in snapshot_dir.rglob("*"):
            try:
                if path.is_file():
                    total_bytes += path.stat().st_size
            except OSError:
                continue
        return total_bytes

    @staticmethod
    def _estimate_model_weights_gb(model: str) -> float:
        """Estimates the resident weight footprint of a model in GB.

        Prefers the on-disk size of the downloaded HuggingFace snapshot, which is exact for the
        quantized checkpoints this project serves. Falls back to the registry's declared minimum
        when the model has not been fetched yet, so the check still has a number to work with on
        a first run.

        Args:
            model (str): Model key or alias to size.

        Returns:
            float: Estimated weight footprint in GB, or 0.0 if neither source knows the model.
        """
        from dreamference.hardware import ModelDownloader, ModelMatrixRegistry

        try:
            snapshot_dir = ModelDownloader.get_model_snapshot_dir(model)
        except (OSError, ValueError, KeyError):
            snapshot_dir = None

        total_bytes = VLLMServerManager._snapshot_size_bytes(snapshot_dir) if snapshot_dir else 0
        if total_bytes:
            return total_bytes / (1024**3)

        try:
            spec = ModelMatrixRegistry.get_spec(model)
        except (KeyError, ValueError):
            spec = None
        return float(spec.min_memory_gb) if spec else 0.0

    @classmethod
    def side_service_allowance(cls) -> list[tuple[str, float]]:
        """List the capped services beside the model server that the pre-load check sets aside.

        Specs/DREAMFERENCE_RAGON_FORGEJO.md §2.6: the node's forge, and the embedding and
        text-to-speech services of its API (RAGON_CLAUDE_API CL-60).

        Returns:
            list[tuple[str, float]]: (name, GB) for each running one; empty when none runs.
        """
        from dreamference.chat.api_sidecars import ApiSidecars
        from dreamference.forge.forge_service import ForgeService

        forge_gb = ForgeService.memory_allowance_gb()
        forge = [("the forge, ragon-forge", forge_gb)] if forge_gb > 0 else []
        return forge + ApiSidecars.allowances()

    @classmethod
    def load_transient_gb(cls, model: str, weights_gb: float) -> tuple[float, str]:
        """The memory a load needs beyond its arena, which the start gate adds to the arena.

        A recipe's `load_transient_gb` replaces the global estimate for that model alone: a figure
        measured on a guarded load of that checkpoint, for a model the global fraction would refuse
        on any GB10 (owner's approval for Qwen3.8-Flash-Next). It is still floored at
        MIN_LOAD_TRANSIENT_GB, and the gate still refuses a host that cannot meet it. Only this
        pre-load figure changes; the PSI watchdog that guards the load itself does not read it.

        Args:
            model (str): Model alias, HF repo ID, or display name.
            weights_gb (float): The weights the load streams, drafters included.

        Returns:
            tuple[float, str]: The transient in GB, and where it came from, for the refusal message.
        """
        from dreamference.hardware import get_model_launch_overrides

        measured = get_model_launch_overrides(model).get("load_transient_gb")
        if measured is not None:
            return max(
                MIN_LOAD_TRANSIENT_GB, float(measured)
            ), "this model's own figure, load_transient_gb"
        return (
            max(MIN_LOAD_TRANSIENT_GB, weights_gb * LOAD_TRANSIENT_FRACTION),
            f"{LOAD_TRANSIENT_FRACTION:.2f} x weights",
        )

    @classmethod
    def resolve_speculative_config(
        cls,
        model: str,
        draft_model: str | None = None,
        num_speculative_tokens: int | None = None,
    ) -> dict[str, Any] | None:
        """The speculative-decoding config a launch uses: the recipe's, with a `--draft-model` layered on.

        vLLM 0.2x takes speculation only as `--speculative-config` JSON; the `--speculative-model`
        and `--num-speculative-tokens` flags this used to emit no longer exist, so a `--draft-model`
        launch failed at argument parsing. Layering onto the recipe's config, instead of replacing
        it, keeps what the recipe chose that a draft model does not change -- the method, and the
        drafter's attention backend.

        Args:
            model (str): Model alias whose recipe may carry a speculative config.
            draft_model (Optional[str]): Draft model alias or repo from `--draft-model`, if any.
            num_speculative_tokens (Optional[int]): Depth override; None keeps the recipe's.

        Returns:
            Optional[Dict[str, Any]]: The config to pass, or None when the launch has no speculation.
        """
        from dreamference.hardware import get_model_launch_overrides, resolve_model_hf_repo

        if num_speculative_tokens == 0:
            return None
        recipe = dict(get_model_launch_overrides(model).get("speculative_config") or {})
        if not draft_model:
            # No override: the recipe's config exactly, whatever the depth argument's default.
            return recipe or None
        # Carry the recipe's settings over only when it too uses an external drafter. A
        # self-speculation recipe (MTP heads inside the checkpoint, no "model") has a method that
        # means nothing for a separate draft model, so that one is replaced, not layered onto.
        speculative = recipe if recipe.get("model") else {}
        speculative["model"] = resolve_model_hf_repo(draft_model)
        # The recipe's commit is one of the recipe's drafter: another repository does not have it.
        speculative.pop("revision", None)
        if revision := ModelMatrixRegistry.pinned_revision(draft_model):
            speculative["revision"] = revision
        if num_speculative_tokens is not None:
            speculative["num_speculative_tokens"] = num_speculative_tokens
        return speculative

    @classmethod
    def _compile_cache_signature(
        cls,
        model: str,
        draft_model: str | None = None,
        num_speculative_tokens: int | None = None,
    ) -> str:
        """Builds the identity of the compiled graph for a model, for the factors vLLM does not hash.

        vLLM names its compile cache directory after a hash of the engine config, the traced source
        files and the compiler version, so almost any change already lands in a fresh directory.
        `SpeculativeConfig.compute_hash()` is the gap: it contributes only whether the method needs
        auxiliary hidden states and which layers they come from, so retuning `num_speculative_tokens`
        — the first tuning move the DFlash recipe suggests — leaves the key unchanged and the stale
        graph eligible for reuse. Upstream hit the same thing and clears on a `profile:nspec`
        signature; this is that signature.

        Args:
            model (str): Model alias, HF repo ID, or display name.
            draft_model (str | None): The speculative draft model, if any.
            num_speculative_tokens (int | None): Tokens drafted per step, if speculating.

        Returns:
            str: Opaque signature string; a change means the cached graph must not be reused.
        """
        from dreamference.hardware import resolve_model_hf_repo

        # The launched config, not the recipe's: a --draft-model or depth override changes the graph.
        # The drafter is part of it for the same reason as the depth: `compute_hash()` does not
        # name it, so a different drafter at the same depth would otherwise reuse the old graph.
        spec = cls.resolve_speculative_config(model, draft_model, num_speculative_tokens) or {}
        return "|".join(
            str(part)
            for part in (
                resolve_model_hf_repo(model),
                spec.get("method", "none"),
                spec.get("model", "none"),
                spec.get("num_speculative_tokens", 0),
            )
        )

    @classmethod
    def _reset_stale_compile_cache(
        cls,
        model: str,
        docker_image: str = DEFAULT_VLLM_IMAGE,
        draft_model: str | None = None,
        num_speculative_tokens: int | None = None,
    ) -> bool:
        """Drops the persisted torch.compile cache when the graph it holds no longer matches the recipe.

        Removal runs inside the vLLM image rather than on the host: the cache is written by a
        container running as root into a directory the host user only owns the top of, so a
        host-side rmtree fails on the first root-owned subdirectory. Failure here is not fatal —
        the worst case is a recompile or a stale hit, neither of which justifies blocking a launch —
        so problems are reported and swallowed.

        Args:
            model (str): Model whose recipe defines the expected signature.
            docker_image (str): Image used to perform the removal (any image with the mount works).
            draft_model (str | None): The speculative draft model, if any.
            num_speculative_tokens (int | None): Tokens drafted per step, if speculating.

        Returns:
            bool: True if a stale cache was found and cleared.
        """
        signature = cls._compile_cache_signature(model, draft_model, num_speculative_tokens)
        sig_file = VLLM_CACHE_HOME / ".compile_signature"

        try:
            previous = sig_file.read_text().strip() if sig_file.exists() else ""
        except OSError:
            previous = ""

        if previous == signature:
            return False

        cleared = False
        if previous and (VLLM_CACHE_HOME / "torch_compile_cache").exists():
            _say(
                f"🧹 Speculative depth or target changed since the last launch "
                f"({previous} -> {signature}); dropping the torch.compile cache, because vLLM's own "
                f"cache key does not cover num_speculative_tokens."
            )
            try:
                subprocess.run(
                    HostMountSources.ensure(
                        [
                            "docker",
                            "run",
                            "--rm",
                            *ContainerLogOptions.args("engine"),
                            "-v",
                            f"{Path.home() / '.cache' / 'dreamference'}:/root/.cache/dreamference",
                            "--entrypoint",
                            "rm",
                            docker_image,
                            "-rf",
                            f"{CONTAINER_VLLM_CACHE_ROOT}/torch_compile_cache",
                        ]
                    ),
                    check=True,
                    capture_output=True,
                    timeout=120,
                )
                cleared = True
            except (subprocess.SubprocessError, OSError) as exc:
                _say(
                    f"⚠️  Could not clear the compile cache ({exc}). If this launch behaves oddly "
                    f"after a speculative-depth change, remove {VLLM_CACHE_HOME}/torch_compile_cache "
                    f"by hand."
                )
                # The old signature stays, so the next launch sees the mismatch and tries again;
                # recording the new one would mark the stale graph as current for good.
                return False

        try:
            VLLM_CACHE_HOME.mkdir(parents=True, exist_ok=True)
            sig_file.write_text(signature)
        except OSError:
            pass

        return cleared

    @staticmethod
    def context_of(recipe: dict[str, Any]) -> int:
        """The context, in tokens, a recipe is launched with."""
        return int(
            recipe.get("max_model_len")
            or (
                QWEN38_RAGON_FLAT_CONTEXT
                if RagonServeLaunchBuilder.is_ragon(recipe)
                else DEFAULT_MAX_MODEL_LEN
            )
        )

    @classmethod
    def with_context_cap(cls, recipe: dict[str, Any], cap: int) -> dict[str, Any]:
        """Copies a recipe with at most `cap` tokens of context; a cap above the recipe's limit changes nothing.

        Raises:
            ValueError: The cap is not positive. An engine would read 0 or -1 in its own way.
        """
        if cap < 1:
            raise ValueError(f"a context of {cap} tokens cannot be served")
        return {**recipe, "max_model_len": min(cap, cls.context_of(recipe))}

    def _download_companions(
        self,
        model: str,
        engine: str | None,
        overrides: dict[str, Any],
        draft_model: str | None,
        no_draft: bool,
        hf_token: str | None,
    ) -> None:
        """Fetches the recipe's drafter and its engine's assets, at their pins, unless not launched.

        Not tensorized, unlike a caller-named drafter: the format buys nothing on a 1-2 GiB
        checkpoint, and these are named by HF repo ID rather than by the registry alias the
        tensorizer cache keys on.

        Args:
            model (str): The model that is started.
            engine (str | None): The engine that serves it.
            overrides (dict[str, Any]): Its launch overrides.
            draft_model (str | None): The drafter the caller named, which replaces the recipe's.
            no_draft (bool): Whether the start is one without any drafter.
            hf_token (str | None): The Hugging Face token.
        """
        from dreamference.hardware import download_recipe_companions

        recipe = None
        needed = self.launched_drafter(overrides, None) is not None
        if no_draft or (needed and draft_model):
            # The assets of a drafter that is not launched are not read either.
            recipe = ModelMatrixRegistry.without_drafter(overrides)
            needed = bool(ModelMatrixRegistry.assets_of(recipe))
        elif not needed:
            needed = bool(ModelMatrixRegistry.get_engine_assets(model, engine))
        if needed:
            download_recipe_companions(model, hf_token=hf_token, engine=engine, recipe=recipe)

    @staticmethod
    def _usable_draft_model(recipe: dict[str, Any], draft_model: str | None) -> str | None:
        """The drafter the caller named, or None, said once, on an engine that launches only its recipe's."""
        engine = ModelMatrixRegistry.engine_of(recipe)
        if draft_model and engine != ENGINE_VLLM:
            _say(
                f"⚠️  The draft model '{draft_model}' is not used: {engine} starts with the drafter "
                "of the model's recipe only."
            )
            return None
        return draft_model or None

    @staticmethod
    def launched_drafter(
        recipe: dict[str, Any], draft_model: str | None
    ) -> tuple[str, str | None] | None:
        """The one separate drafter a launch loads, with the commit it is fetched at.

        Args:
            recipe (dict[str, Any]): The launch overrides of the engine that runs.
            draft_model (str | None): The drafter the caller named; it replaces the recipe's.

        Returns:
            tuple[str, str | None] | None: The drafter and its commit, None for the newest one;
            None when no separate drafter is loaded.
        """
        if draft_model:
            return draft_model, ModelMatrixRegistry.pinned_revision(draft_model)
        speculative = recipe.get(SPECULATIVE_CONFIG_KEY) or {}
        name = speculative.get("model")
        return (name, speculative.get("revision")) if name else None

    @staticmethod
    def _tell_context(tokens: int | None) -> None:
        """Hands the context this start settled on, or None for unknown, to whoever runs it."""
        sink = CONTEXT_SINK.get()
        if sink is not None:
            sink(tokens)

    @classmethod
    def planned_context(cls, plan: dict[str, int], recipe: dict[str, Any]) -> int:
        """The context the engine's plan serves, never above the recipe's."""
        return min(int(plan["max_context"]), cls.context_of(recipe))

    @staticmethod
    def refuse_small_context(max_context: int | None) -> None:
        """Ends a start that asks for less context than this machine serves.

        Raises:
            SystemExit: `max_context` is below the platform's smallest (32,768 on Strix Halo).
        """
        if max_context is not None and max_context < smallest_context():
            raise SystemExit(
                f"❌ A context of {max_context:,} tokens is below the {smallest_context():,} this "
                "machine serves at least. Nothing was started."
            )

    @staticmethod
    def platform_plan_of(recipe: dict[str, Any]) -> tuple[int, int, int] | None:
        """The (sessions, KV pool MiB, context) the platform's GPU memory allows the recipe, if it cuts."""
        return platform_ragon_plan(
            int(recipe.get("sessions") or QWEN38_RAGON_SESSIONS),
            int(recipe.get("kv_pool_mb") or QWEN38_RAGON_KV_POOL_MB),
            int(recipe.get("max_model_len") or QWEN38_RAGON_FLAT_CONTEXT),
        )

    @classmethod
    def with_platform_plan(cls, recipe: dict[str, Any]) -> dict[str, Any] | None:
        """Copies a ragon recipe cut to the measured GPU memory; None off strix-halo-linux or at 0 sessions."""
        plan = cls.platform_plan_of(recipe)
        if plan is None or plan[0] < 1:
            return None
        sessions, pool_mb, context = plan
        reduced = cls.with_ragon_sessions(recipe, sessions)
        if recipe.get("kv_pages", True):
            reduced["kv_pool_mb"] = pool_mb
        reduced["max_model_len"] = context
        # The HIP build has no vision tower: `--vision on` stops ragon-serve at load ("not ported:
        # VisionTower") after its 32 GB of weights, so the cut recipe starts text-only.
        reduced["vision"] = False
        return reduced

    @staticmethod
    def with_ragon_sessions(recipe: dict[str, Any], sessions: int) -> dict[str, Any]:
        """Copies an `engine: ragon` recipe with `sessions` sessions and a batch no larger than that.

        Args:
            recipe: The model's recipe (left unchanged).
            sessions: The number of sessions to ask of ragon-serve.

        Returns:
            dict[str, Any]: The reduced copy.
        """
        reduced = dict(recipe)
        reduced["sessions"] = sessions
        reduced["batch"] = min(recipe.get("batch") or sessions, sessions)
        return reduced

    def fit_ragon_sessions(
        self,
        docker_image: str,
        model: str,
        recipe: dict[str, Any],
        available_gb: float,
        extra_gb: float,
        planned: int,
    ) -> int | None:
        """Finds the most sessions below the recipe's that fit, and warns that it cut them.

        Args:
            docker_image: The pinned ragon-serve image.
            model: The registry model.
            recipe: The model's `engine: ragon` recipe.
            available_gb: MemAvailable now.
            extra_gb: What a start needs beside the plan: the engine's reserve, the load peak, side services.
            planned: The context of the recipe's own plan, which did not fit.

        Returns:
            int | None: The session count to start with, or None when not even one fits (or no plan).
        """
        refused = [planned]
        # What this launch asks for: a flat one has fewer sessions than its recipe's paged layout.
        most = RagonServeLaunchBuilder.sessions_and_batch(recipe)[0] or QWEN38_RAGON_SESSIONS
        for n in range(most - 1, 0, -1):
            plan = self.ragon_serve_plan(docker_image, model, self.with_ragon_sessions(recipe, n))
            if plan is None:
                self._tell_context(None)
                return None
            # Fewer sessions may come with another context: the start's is the one it launches with,
            # or the smallest that did not fit.
            refused.append(self.planned_context(plan, recipe))
            if available_gb >= self.host_plan_gb(plan) + extra_gb:
                sys.stdout.write(
                    f"⚠️  Only {n} of {most} sessions fit in the memory available "
                    f"({available_gb:.1f} GB). Starting with {n}; close other programs and "
                    f"restart the server to get all {most}.\n"
                )
                self._tell_context(refused[-1])
                return n
        self._tell_context(min(refused))
        return None

    @staticmethod
    def host_plan_gb(plan: dict[str, int]) -> float:
        """The part of ragon-serve's plan that lives in host memory, in GB.

        One rule with the engine (ragon-engine serve/admission.hpp, MemoryRoom): the plan is judged
        against the memory it is allocated from, and host memory keeps the engine's reserve. On a
        GPU that allocates from host memory (the GB10) that is the whole plan; on a GPU with its own
        carve-out (the Strix Halo) the engine reports `host_planned_bytes`, none of it, and the
        carve-out side is the engine's own check. A 46.2 GB plan in a 64 GiB carve-out left
        MemAvailable within 1 GB of where it was before the load.

        Args:
            plan: The engine's `--plan-only` line.

        Returns:
            float: `host_planned_bytes` when the engine gives it, else `planned_bytes`, in GB.
        """
        host = plan.get("host_planned_bytes")
        return (host if isinstance(host, int) else plan["planned_bytes"]) / 1e9

    @classmethod
    def ragon_serve_plan(
        cls, docker_image: str, model: str, recipe: dict[str, Any]
    ) -> dict[str, int] | None:
        """Asks ragon-serve for the memory it plans to take, before anything is loaded.

        ragon-serve sizes its sessions and context from MemAvailable at start (ragon-engine
        specs/DREAMFERENCE_RAGON_ENGINE_BATCHING.md §5.6), so the host-safety check has to follow
        that plan and not the recipe's arena. `--plan-only` prints it as one JSON line and exits.

        Args:
            docker_image: The pinned ragon-serve image.
            model: The registry model.
            recipe: The model's `engine: ragon` recipe.

        Returns:
            dict[str, int] | None: `sessions`, `batch`, `max_context` and `planned_bytes`, or None
                when the engine gave no plan (an image older than the flag, a refusal, a timeout).
        """
        import json

        from dreamference.hardware import resolve_model_hf_repo
        from dreamference.hardware.model_downloader import ModelDownloader

        cmd = [
            "docker",
            "run",
            "--rm",
            *ContainerLogOptions.args("engine"),
            *gpu_docker_args(),
            "--entrypoint",
            RAGON_SERVE_PROGRAM,
            *ModelDownloader.container_volume_args(),
            "-v",
            f"{Path.home() / '.cache' / 'dreamference'}:/root/.cache/dreamference",
            docker_image,
            *RagonServeLaunchBuilder.server_args(
                resolve_model_hf_repo(model),
                recipe,
                8000,
                recipe.get("max_model_len"),
            )[1:],
            "--plan-only",
        ]
        HostMountSources.ensure(cmd)
        try:
            out = subprocess.run(cmd, capture_output=True, text=True, timeout=120, check=False)
        except (OSError, subprocess.SubprocessError):
            return None
        if out.returncode == RAGON_SERVE_REFUSED_EXIT:
            cls.plan_refusal = [ln.strip() for ln in (out.stderr or "").splitlines() if ln.strip()][
                -3:
            ]
            return None
        if out.returncode != 0:
            tail = " | ".join((out.stderr or "").strip().splitlines()[-3:])
            sys.stdout.write(f"⚠️  ragon-serve --plan-only exited {out.returncode}: {tail}\n")
            return None
        for line in reversed(out.stdout.splitlines()):
            try:
                plan = json.loads(line)
            except ValueError:
                continue
            if isinstance(plan, dict) and all(
                isinstance(plan.get(k), int)
                for k in ("sessions", "batch", "max_context", "planned_bytes")
            ):
                return plan
        return None

    def start_server(
        self,
        model: str = DEFAULT_MODEL,
        port: int = DEFAULT_MODEL_PORT,
        quantization: str | None = None,
        draft_model: str | None = None,
        num_speculative_tokens: int = 5,
        hf_token: str | None = None,
        enable_prefix_caching: bool = True,
        enable_chunked_prefill: bool = True,
        num_scheduler_steps: int = 8,
        attention_backend: str | None = None,
        kv_cache_dtype: str | None = None,
        api_key: str | None = None,
        enable_auto_tool_choice: bool = True,
        tool_call_parser: str | None = None,
        reasoning_parser: str | None = None,
        moe_backend: str | None = None,
        max_num_batched_tokens: int | None = None,
        guided_decoding_backend: str | None = None,
        use_tensorizer: bool | None = None,
        background: bool = True,
        # None so a model's recipe may pin its own image; resolved once below and then used
        # for the pull, the compile-cache reset and the launch alike.
        docker_image: str | None = None,
        gate: bool = True,
        engine: str | None = None,
        max_context: int | None = None,
        no_draft: bool = False,
    ) -> subprocess.Popen | None:
        """Pre-downloads model weights, saves in tensorize format, and starts local vLLM OpenAI API server.

        Args:
            model (str): Primary model name.
            port (int): Endpoint port.
            quantization (Optional[str]): Quantization format.
            draft_model (Optional[str]): Draft model for speculative decoding.
            num_speculative_tokens (int): Speculative token length.
            hf_token (Optional[str]): HuggingFace token.
            enable_prefix_caching (bool): Enable prefix KV caching.
            enable_chunked_prefill (bool): Enable chunked prefill.
            num_scheduler_steps (int): Multi-step scheduling count.
            attention_backend (Optional[str]): Attention backend.
            kv_cache_dtype (Optional[str]): KV cache precision.
            api_key (Optional[str]): Optional API key (not set by default).
            enable_auto_tool_choice (bool): Enable automatic tool choice.
            tool_call_parser (Optional[str]): Tool call parser name.
            reasoning_parser (Optional[str]): Reasoning-channel parser name.
            moe_backend (Optional[str]): Mixture-of-experts kernel backend.
            max_num_batched_tokens (Optional[int]): Max tokens per batch when chunked prefill active.
            guided_decoding_backend (Optional[str]): Structured-outputs backend; None leaves vLLM's default.
            use_tensorizer (Optional[bool]): Convert and load model using tensorize (.tensors) format.
            background (bool): If True, run asynchronously as Popen subprocess.
            docker_image (Optional[str]): Docker image to launch vLLM in. None falls back to the
                model's `docker_image` recipe entry, then to the pinned DEFAULT_VLLM_IMAGE.
            gate (bool): Put the model gate on `port` and the engine behind it on loopback
                (specs/DREAMFERENCE_RAGON_SWE_BENCH.md §18). If the gate cannot start, the
                engine serves `port` itself, as before the gate; with `[node] auth_enforce` on
                the start ends instead.
            engine (str | None): The engine to serve the model with; None is the model's
                default recipe's (ragon-serve for the default model since 0.9.0; SGLang with `sglang`).
            max_context (int | None): Cap the model's context length at this many tokens; never
                above the recipe's own limit.
            no_draft (bool): Leave the recipe's drafter out (a retry after a failed start).

        Returns:
            Optional[subprocess.Popen]: Popen object if background=True, else None.

        Raises:
            SystemExit: The start is refused, also when the gate did not start while
                `[node] auth_enforce` is on.
        """
        from dreamference.node.node_settings import NodeSettings
        from dreamference.node.unpaired_node import UnpairedNode

        self._context_setting = None
        self._tell_context(None)
        self.refuse_small_context(max_context)
        UnpairedNode.refuse_start()
        if gate:
            # Ends the start on a config.toml that cannot be read, before the old server goes.
            NodeSettings.auth_enforce()

        if not self.is_docker_available():
            raise DockerUnavailableError(
                "Docker is required to run vLLM but is not available. "
                "Please ensure Docker is installed and the daemon is running (`docker ps` must succeed)."
            )

        from dreamference.vllm_server.model_gate import ModelGate

        ModelGate.require_ports(port, gate)

        # Resolved here rather than left to build_launch_command, because everything below this
        # line — the pull, the compile-cache signature, the tensorizer probe — has to be about the
        # same image the server will actually run.
        from dreamference.hardware import get_model_launch_overrides as _recipe_for_image

        if docker_image is None:
            docker_image = _recipe_for_image(model, engine).get("docker_image", DEFAULT_VLLM_IMAGE)

        try:
            require_pinned_image(docker_image)
        except ValueError as e:
            raise RuntimeError(str(e)) from e

        if not self.ensure_docker_image(docker_image):
            raise RuntimeError(
                f"Docker image '{docker_image}' is missing locally and could not be obtained. "
                "A registry-qualified image is pulled; the project's own image is built from the "
                "Dockerfile. Check the Docker daemon and network."
            )

        # GB10 hardware check
        from dreamference.hardware.hardware_manager import HardwareManager

        hw = HardwareManager.detect_gb10_hardware()
        if not hw.is_gb10 and current_platform() != PLATFORM_STRIX_HALO_LINUX:
            raise RuntimeError(
                "ragon-admin server start requires an NVIDIA GB10 machine (DGX Spark or one of its OEM "
                "siblings) or an AMD Strix Halo Linux node: the model recipes and host-safety checks "
                "are written for those."
            )

        # The code index's runs must not share the machine with a model load: a frozen or running
        # indexer holds memory the pre-flight below would count as free.
        self._stop_index_scopes()
        self.check_host_safety()
        # The folders the containers below mount, created as the user before the first Docker
        # call (ragon-serve's plan run): Docker would create them as root (HostMountSources).
        HostMountSources.prepare()

        # Check memory availability.
        #
        # The budget that matters is the weight footprint, not a fraction of installed memory:
        # gpu_memory_utilization sizes the KV/activation arena vLLM carves out, and scaling total
        # memory by it says nothing about whether the checkpoint itself fits. A 78 GB checkpoint
        # under a 0.3 recipe used to "require" ~38 GB and sail through this gate.
        from dreamference.hardware import get_model_launch_overrides

        overrides = get_model_launch_overrides(model, engine)
        no_draft = no_draft or num_speculative_tokens == 0
        if max_context is not None or no_draft:
            # The retry after a failed start: the memory check below plans the smaller start.
            overrides = dict(overrides)
            if max_context is not None:
                overrides = self.with_context_cap(overrides, max_context)
                if overrides["max_model_len"] < max_context:
                    sys.stdout.write(
                        f"⚠️  The recipe's context limit is {overrides['max_model_len']:,} tokens, "
                        f"below the {max_context:,} asked for. Starting with the recipe's.\n"
                    )
            if no_draft:
                overrides = ModelMatrixRegistry.without_drafter(overrides)
        # Same fallback the launch builder uses, and it has to stay that way. This read used to
        # default to 0.9 against build_launch_command's 0.50, so every model without a recipe — most
        # of the registry — was gated against a 109 GB arena it would never be given, aborted on a
        # 61 GB launch that fits comfortably, and was told to lower a gpu_memory_utilization it does
        # not have. A gate that scores a different configuration than the one that runs is not a
        # gate.
        gpu_memory_utilization = overrides.get(
            "gpu_memory_utilization", DEFAULT_GPU_MEMORY_UTILIZATION
        )

        # A model whose weights are mapped read-only is bound by disk, not the arena (advisor spec 4.1).
        from dreamference.hardware.model_disk_check import check_model_disk

        check_model_disk(model)

        actual_total_gb = hw.total_unified_memory_gb
        actual_free_gb = hw.available_memory_gb

        # A drafter can arrive two ways: the caller names one, or the model's own recipe brings one
        # (DFlash). The one that is launched is resident together with the target, so it is sized
        # here and fetched below; left out, vLLM would fetch it from inside the container during
        # the load, the one phase where this host cannot afford surprises.
        draft_model = self._usable_draft_model(overrides, None if no_draft else draft_model)
        drafter = self.launched_drafter(overrides, draft_model)

        weights_gb = self._estimate_model_weights_gb(model)
        if drafter is not None:
            weights_gb += self._estimate_model_weights_gb(drafter[0])

        # vLLM sizes its whole allocation — weights included — as a fraction of total memory,
        # so this arena is the ceiling on everything the server will pin.
        arena_gb = actual_total_gb * gpu_memory_utilization

        def _abort(headline: str, detail: str) -> None:
            try:
                ps_output = subprocess.check_output(
                    ["ps", "-eo", "pid,user,%mem,rss,cmd", "--sort=-%mem"], text=True
                )
                top_procs = "\n".join(
                    line[:PROCESS_LINE_MAX] for line in ps_output.splitlines()[:11]
                )
            except (OSError, subprocess.SubprocessError):
                top_procs = "Could not retrieve process list."
            _say(f"\n❌ {headline}\n{detail}\n\nTop memory consuming processes:\n{top_procs}\n")
            sys.exit(1)

        # Weights are pinned by the driver and therefore unreclaimable, so they have to fit
        # alongside the host's reserve on their own. This is a static floor only: it cannot model
        # the reclaim storm that actually froze this machine, which is what the container's cgroup
        # memory cap in build_launch_command is there to bound.
        if weights_gb and weights_gb > actual_total_gb - HOST_MEMORY_RESERVE_GB:
            _abort(
                f"'{model}' is too large to load on this machine.",
                f"   Weights:     {weights_gb:.2f} GB\n"
                f"   Usable:      {actual_total_gb - HOST_MEMORY_RESERVE_GB:.2f} GB "
                f"({actual_total_gb:.2f} GB total - {HOST_MEMORY_RESERVE_GB:.2f} GB host reserve)\n\n"
                f"gpu_memory_utilization does not govern this — the weights overrun memory before the\n"
                f"arena is consulted, so lowering it will not help. Serve a smaller checkpoint.",
            )

        # The checkpoint also has to fit the arena it will be loaded into, or vLLM's own budget is
        # incoherent: a 78 GB checkpoint under a 0.3 recipe asks for an arena less than half its
        # own weights. The `total * utilization` check this replaced could not see that.
        if weights_gb and weights_gb >= arena_gb:
            _abort(
                f"Model weights do not fit the configured memory arena for '{model}'.",
                f"   Weights:     {weights_gb:.2f} GB\n"
                f"   Arena:       {arena_gb:.2f} GB "
                f"({gpu_memory_utilization:.2f} x {actual_total_gb:.2f} GB total)\n\n"
                f"This recipe's gpu_memory_utilization is too low to hold its own weights — it needs\n"
                f"at least {weights_gb / actual_total_gb:.2f}. Fix the recipe rather than the machine.",
            )

        # The arena has to leave the host enough to stay alive. Driver-pinned pages are not
        # reclaimable, so an arena that crowds the host does not get an OOM kill — it freezes.
        if actual_total_gb - arena_gb < HOST_MEMORY_RESERVE_GB:
            _abort(
                "Memory arena leaves too little for the host.",
                f"   Arena:       {arena_gb:.2f} GB "
                f"({gpu_memory_utilization:.2f} x {actual_total_gb:.2f} GB total)\n"
                f"   Host left:   {actual_total_gb - arena_gb:.2f} GB\n"
                f"   Reserve:     {HOST_MEMORY_RESERVE_GB:.2f} GB\n\n"
                # Rounded down, so the printed figure itself passes this check.
                f"Lower gpu_memory_utilization to at most "
                f"{(actual_total_gb - HOST_MEMORY_RESERVE_GB) / actual_total_gb * 100 // 1 / 100:.2f}"
                f" for this machine.",
            )

        # Hand the loader free memory rather than memory it has to reclaim out from under itself.
        # Done before the availability check below so that check scores the state the loader will
        # actually see, not the state a previous failed attempt left behind.
        evicted_gb = self._evict_model_page_cache(model)
        if evicted_gb:
            actual_free_gb = HardwareManager.detect_gb10_hardware().available_memory_gb
            _say(
                f"🧹 Dropped ~{evicted_gb:.2f} GB of cached shards for '{model}' "
                f"({actual_free_gb:.2f} GB now available)."
            )

        # And the arena has to be free right now, not merely installed — with room to spare for
        # the load itself.
        #
        # This gate used to compare the arena against MemAvailable alone, and that is what let an
        # earlier freeze through: a 97.30 GB arena against 105.83 GB available passed
        # with 8.5 GB to spare, and the machine still needed the power button. The arena is the
        # steady state, not the peak. Streaming a 78 GB checkpoint through fastsafetensors churns
        # page cache, the loader stages tensors before they are pinned, and the desktop keeps
        # growing throughout — all of it out of whatever is left over. Budget for the peak.
        transient_gb, transient_source = self.load_transient_gb(model, weights_gb)
        # Side services that run beside the model server and may grow up to their caps during
        # the load (the node's forge, FORGEJO §2.6) are set aside too, and named when they are
        # why a load does not fit.
        side_services = self.side_service_allowance()
        side_gb = sum(gb for _, gb in side_services)
        required_gb = arena_gb + transient_gb + side_gb
        # ragon-serve sizes its own sessions and context from MemAvailable at start (BATCHING §5.6), so
        # its recipe's 0.50 arena is not what it takes: for it this check is made below, against the
        # engine's own plan, once the checkpoint is on disk for the engine to read.
        engine_plans = RagonServeLaunchBuilder.is_ragon(overrides)
        ragon_sessions: int | None = None
        # On strix-halo-linux the sessions come from the GPU's measured usable memory (the GB10's come
        # from the engine's plan below): fewer than the recipe's start with what fits and say so,
        # none that fit refuse. The plan below is then asked about the sessions that start.
        platform_plan = self.platform_plan_of(overrides) if engine_plans else None
        platform_sessions: int | None = None
        if platform_plan is not None:
            platform_sessions, pool_mb, context = platform_plan
            if platform_sessions < 1:
                _abort(
                    "Not enough GPU memory for one ragon-serve session.",
                    "   The graphics memory carve-out is too small for the weights, the drafter and\n"
                    f"   a session of {STRIX_MIN_CONTEXT:,} tokens beside the engine's reserve.\n\n"
                    f"Raise the firmware's graphics memory ({STRIX_FIRMWARE_SETTING})\n"
                    "and start again. Ragon does not borrow system RAM silently or change firmware.",
                )
            recipe_sessions = int(overrides.get("sessions") or QWEN38_RAGON_SESSIONS)
            if platform_sessions < recipe_sessions or context < int(
                overrides.get("max_model_len") or QWEN38_RAGON_FLAT_CONTEXT
            ):
                sys.stdout.write(
                    f"⚠️  The GPU memory carve-out fits {platform_sessions} of {recipe_sessions} sessions "
                    f"at {context:,} tokens (KV pool {pool_mb} MiB). Starting with that.\n"
                )
            overrides = self.with_platform_plan(overrides) or overrides
        if not engine_plans:
            # ragon-serve may plan less than its recipe: its context is told with its plan below.
            setting = self.context_of(overrides)
            self._tell_context(setting)
            # Only SGLang starts with a smaller pool than its setting and lists it; vLLM refuses to.
            self._context_setting = setting if SGLangLaunchBuilder.is_sglang(overrides) else None
        if not engine_plans and actual_free_gb < required_gb:
            # The arena is a fraction of total memory, so the fix is expressed as the fraction
            # that would fit — otherwise the operator is left to work backwards from four numbers.
            # Rounded down, so the printed figure itself passes this check.
            max_utilization = max(
                0.0, (actual_free_gb - transient_gb - side_gb) / actual_total_gb * 100 // 1 / 100
            )
            fits_alone = arena_gb <= actual_free_gb
            _abort(
                "Not enough memory to start vLLM.",
                f"   Arena:       {arena_gb:.2f} GB "
                f"({gpu_memory_utilization:.2f} x {actual_total_gb:.2f} GB total)\n"
                f"   Load peak:   {transient_gb:.2f} GB (page cache and staging for "
                f"{weights_gb:.2f} GB of weights; {transient_source})\n"
                + "".join(
                    f"   Side service: {gb:.2f} GB ({name}, its cap)\n"
                    for name, gb in side_services
                )
                + f"   Required:    {required_gb:.2f} GB\n"
                f"   Available:   {actual_free_gb:.2f} GB\n"
                f"   Missing:     {required_gb - actual_free_gb:.2f} GB\n\n"
                + (
                    "The arena alone would fit; the load peak is what does not."
                    if fits_alone
                    else "The arena alone does not fit."
                )
                + " Either free memory on\n"
                f"the host (closing the desktop session recovers the most), or lower this model's\n"
                f"gpu_memory_utilization to at most {max_utilization:.2f}.",
            )

        # Step 1: Pre-download model weights into local cache and convert to tensorize format.
        # Resolve the tensorizer decision up front: some checkpoints opt out in their registry recipe,
        # and converting one anyway would burn time and disk on an artifact the launcher will not use.
        from dreamference.hardware import (
            download_model,
            get_model_launch_overrides,
        )

        tensorize = use_tensorizer
        if tensorize is None:
            tensorize = overrides.get("use_tensorizer", False)
        # A recipe may pin the commits it was measured on; the engine is then told the same
        # revision, so what is served is what was fetched.
        from dreamference.config.airgapped_resolver import AirgappedResolver
        from dreamference.hardware.model_downloader import ModelDownloader

        needed = [(model, overrides.get("revision"), True)]
        needed += [(*drafter, False)] if drafter is not None else []
        for name, revision, tokenizer in needed:
            if ModelDownloader.is_model_complete(name, revision, tokenizer):
                continue
            AirgappedResolver.require_fetch(
                f"the weights of '{name}'",
                "copy them into the Hugging Face cache (HF_HOME) from a machine that has "
                "internet, or lift the air gap with `ragon airgapped default off`.",
            )
        download_model(
            model, hf_token=hf_token, auto_tensorize=tensorize, revision=overrides.get("revision")
        )
        if draft_model:
            download_model(draft_model, hf_token=hf_token, auto_tensorize=tensorize)
        self._download_companions(model, engine, overrides, draft_model, no_draft, hf_token)

        if engine_plans:
            type(self).plan_refusal = []
            plan = self.ragon_serve_plan(docker_image, model, overrides)
            if plan is None and type(self).plan_refusal:
                sys.stdout.write(
                    "❌ ragon-serve refused to start on this machine:\n"
                    + "".join(f"   {ln}\n" for ln in type(self).plan_refusal)
                )
                raise SystemExit(1)
            actual_free_gb = HardwareManager.detect_gb10_hardware().available_memory_gb
            if plan is None:
                basis_gb = arena_gb
                basis = (
                    f"the recipe's arena, {gpu_memory_utilization:.2f} x {actual_total_gb:.2f} GB"
                )
                sys.stdout.write(
                    "⚠️  ragon-serve gave no plan (--plan-only); the pre-load check falls back to the "
                    "recipe's arena.\n"
                )
            else:
                self._tell_context(self.planned_context(plan, overrides))
                basis_gb = self.host_plan_gb(plan)
                basis = (
                    f"ragon-serve's plan: {plan['sessions']} sessions x {plan['max_context']:,} tokens, "
                    f"batch {plan['batch']}"
                )
                if basis_gb < plan["planned_bytes"] / 1e9:
                    basis += (
                        f"; {plan['planned_bytes'] / 1e9:.2f} GB of it in the GPU's carve-out, "
                        "not host memory"
                    )
            # The engine refuses a start that leaves the host less than its own reserve, so that
            # counts too; with no plan the arena is the old figure, unchanged.
            reserve_gb = RAGON_SERVE_HOST_RESERVE_GB if plan is not None else 0.0
            required_gb = basis_gb + reserve_gb + transient_gb + side_gb
            # The registry's session count is a default, not a demand: cut it to what fits and say
            # so. A count anyone else set (a recipe that differs from the default) is theirs, and
            # is refused below as before.
            if (
                plan is not None
                and actual_free_gb < required_gb
                and overrides.get("sessions") == QWEN38_RAGON_SESSIONS
            ):
                ragon_sessions = self.fit_ragon_sessions(
                    docker_image,
                    model,
                    overrides,
                    actual_free_gb,
                    reserve_gb + transient_gb + side_gb,
                    self.planned_context(plan, overrides),
                )
            if not ragon_sessions and actual_free_gb < required_gb:
                _abort(
                    "Not enough memory to start ragon-serve.",
                    f"   Plan:        {basis_gb:.2f} GB ({basis})\n"
                    f"   Load peak:   {transient_gb:.2f} GB (page cache and staging for "
                    f"{weights_gb:.2f} GB of weights; {transient_source})\n"
                    + "".join(
                        f"   Side service: {gb:.2f} GB ({name}, its cap)\n"
                        for name, gb in side_services
                    )
                    + f"   Required:    {required_gb:.2f} GB\n"
                    f"   Available:   {actual_free_gb:.2f} GB\n"
                    f"   Missing:     {required_gb - actual_free_gb:.2f} GB\n\n"
                    f"Free memory on the host (closing the desktop session recovers the most), or give\n"
                    f"ragon-serve fewer sessions or a shorter --max-context.",
                )

        if platform_sessions and platform_sessions < QWEN38_RAGON_SESSIONS:
            ragon_sessions = min(ragon_sessions or platform_sessions, platform_sessions)

        # Step 2: Build launch command
        launch: dict[str, Any] = {
            "ragon_sessions": ragon_sessions,
            "model": model,
            "port": port,
            "quantization": quantization,
            "draft_model": draft_model,
            "num_speculative_tokens": num_speculative_tokens,
            "hf_token": hf_token,
            "enable_prefix_caching": enable_prefix_caching,
            "enable_chunked_prefill": enable_chunked_prefill,
            "num_scheduler_steps": num_scheduler_steps,
            "attention_backend": attention_backend,
            "kv_cache_dtype": kv_cache_dtype,
            "api_key": api_key,
            "enable_auto_tool_choice": enable_auto_tool_choice,
            "tool_call_parser": tool_call_parser,
            "reasoning_parser": reasoning_parser,
            "moe_backend": moe_backend,
            "max_num_batched_tokens": max_num_batched_tokens,
            "guided_decoding_backend": guided_decoding_backend,
            "use_tensorizer": use_tensorizer,
            "docker_image": docker_image,
            "engine": engine,
            "max_model_len": max_context,
            "no_draft": no_draft,
        }
        # From the first file it writes to the last thing its engine gets, the port is this start's.
        from dreamference.vllm_server.adapter_serving import AdapterServing

        with AdapterServing.starting(
            port, lambda: self._engine_exists(f"dreamference-vllm-{port}")
        ) as held:
            self._patch_engine_files(model, docker_image, overrides)
            # The compile cache persists across container lifetimes now, which means it also outlives
            # the recipe that produced it. Reconcile the two before the graph is loaded rather than
            # after.
            # vLLM's cache only: SGLang keeps its own under a separate directory, and running the
            # reset for an SGLang model would re-stamp the signature and cost vLLM its graph when
            # the default model comes back.
            if ModelMatrixRegistry.engine_of(overrides) == ENGINE_VLLM:
                self._reset_stale_compile_cache(
                    model,
                    docker_image=docker_image,
                    draft_model=draft_model,
                    num_speculative_tokens=num_speculative_tokens,
                )
            # What serving adapters needs, before the engine starts: the patched /v1/responses and
            # the library. If they cannot be prepared, this start serves the base alone. The engine
            # that runs keeps its names and its gate's list until `_launch()` has removed it.
            # Told of the drafter only when ragon-serve gets none: it then reads nothing for one.
            alone = {"drafts": False} if RagonServeLaunchBuilder.runs_alone(overrides) else {}
            serve_adapters = AdapterServing.prepare(
                model,
                docker_image,
                gate and not api_key,
                engine,
                port=port,
                **alone,
            )
            try:
                serve_adapters = AdapterServing.with_port(serve_adapters, held)
                return self._start_prepared(launch, overrides, serve_adapters, gate, background)
            finally:
                # The engine's container, if there is one, keeps the library from here on.
                AdapterServing.release(serve_adapters)

    @staticmethod
    def _patch_engine_files(model: str, docker_image: str, overrides: dict[str, Any]) -> None:
        """Writes the patched files of the recipe that the engine's container mounts.

        Args:
            model: The model to serve.
            docker_image: The engine's image.
            overrides: The recipe's launch overrides.

        Raises:
            SystemExit: A patch no longer matches the file it was written for.
        """
        from dreamference.hardware import resolve_model_hf_repo

        # The recipe's chat-template patches, written before the launch names the file. A missing
        # anchor means the checkpoint's template is not the one the recipe was written for, and
        # serving it unpatched would bring back the refusals the patches exist to remove.
        # ragon-serve compiles the patched template in and takes no file, so its recipe has none.
        patches = overrides.get("chat_template_patches")
        if patches and overrides.get("revision"):
            from dreamference.vllm_server.chat_template_patcher import ChatTemplatePatcher

            if (
                ChatTemplatePatcher.prepare(
                    resolve_model_hf_repo(model), overrides["revision"], patches
                )
                is None
            ):
                _say(
                    "❌ The recipe's chat template could not be prepared. Either it could not be written\n"
                    "   (reported above), or a patch no longer matches this checkpoint's template, which\n"
                    "   then differs from the one the registry entry was written for: update the patches in\n"
                    "   model_matrix_registry.py before serving it."
                )
                raise SystemExit(1)

        # The recipe's runtime patches of the image's own Python (the /v1/responses history
        # merge), mounted on every launch. A patch pinned to another image, a file that is not the
        # pinned one, or an anchor that no longer matches means the fix would silently not be there:
        # the start stops instead.
        if SGLangLaunchBuilder.is_sglang(overrides):
            from dreamference.vllm_server.sglang_runtime_patcher import SGLangRuntimePatcher

            runtime_patches = SGLangRuntimePatcher.for_launch(overrides, lora=False)
            problem = (
                SGLangRuntimePatcher.prepare(docker_image, runtime_patches)
                if runtime_patches
                else None
            )
            if problem:
                raise SystemExit(
                    f"❌ The recipe's SGLang runtime patch could not be prepared: {problem}.\n"
                    "   Serving the image unpatched would bring back what the patch fixes. Check the\n"
                    "   patch against the image's file and update runtime_patches in\n"
                    "   model_matrix_registry.py before serving it."
                )

    def _start_prepared(
        self,
        launch: dict[str, Any],
        overrides: dict[str, Any],
        serve_adapters: "AdapterStart",
        gate: bool,
        background: bool,
    ) -> subprocess.Popen[str] | None:
        """Starts the engine, and the gate before it, once everything they need is in place.

        Args:
            launch: `build_launch_command()`'s arguments.
            overrides: The recipe's launch overrides.
            serve_adapters: `AdapterServing.prepare()`'s answer.
            gate: Whether the engine is behind the model gate.
            background: Whether to return while the engine runs.

        Returns:
            subprocess.Popen[str] | None: The log stream in the background, else None.
        """
        cmd = HostMountSources.ensure(
            self.build_launch_command(**launch, gate=gate, serve_adapters=serve_adapters)
        )
        if TELEMETRY_FLAG not in cmd and telemetry_enabled():
            _say(
                "⚠️  Telemetry is on, but the engine starts without --telemetry (its build does not "
                "take it, or the writer's folder cannot be made): its requests leave no span."
            )

        # From here to `docker run` this command and an advisor setup keep each other out: the setup
        # sees the container and stops it, or this start sees the setup's half and refuses.
        port = launch["port"]

        if not background:
            with self._admitted(gate):
                return self._launch(
                    cmd, launch, overrides.get("revision"), gate, background, serve_adapters
                )
        with PortTransition.locked(port) as transition, self._admitted(gate):
            self._require_fallback_origin(port, transition.generation())
            self._require_current_start(transition.generation())
            self.launch_generation = transition.advance()
            return self._launch(
                cmd, launch, overrides.get("revision"), gate, background, serve_adapters
            )

    @contextlib.contextmanager
    def _admitted(self, gate: bool) -> Iterator[None]:
        """Keep advisor setups out of a launch, and other changes of a gate until it has its own.

        The end of another gate waits only a moment for the lock of a setup, so this never waits
        for the lock of the gates while it holds that one.

        Args:
            gate: Whether the launch puts a gate on its port.
        """
        from dreamference.advisor.serve_only import AdvisorServeOnly
        from dreamference.vllm_server.model_gate import ModelGate

        while True:
            with AdvisorServeOnly.admission(), contextlib.ExitStack() as self.gate_change:
                own = ModelGate.changing(0.0) if gate else contextlib.nullcontext()
                try:
                    self.gate_change.enter_context(own)
                except BlockingIOError:
                    pass
                else:
                    yield
                    return
            with ModelGate.changing():
                pass

    def _require_current_start(self, generation: str) -> None:
        """Refuse a start that a stop, removal or newer launch overtook; the port lock is held."""
        if self.expected_generation is not None and generation != self.expected_generation:
            raise SystemExit("Start cancelled: the model server was stopped or replaced.")

    def _require_fallback_origin(
        self, port: int, generation: str, origin: LaunchOrigin | None = None
    ) -> None:
        """Refuse a stale fallback while holding the same lock as start, stop and remove."""
        origin = origin or self.fallback_origin
        if origin is None:
            return
        if origin.generation != generation:
            raise SystemExit("Fallback cancelled: the model server was stopped or replaced.")
        if not origin.container_id:
            return
        try:
            container_id, oom_killed, exit_code, running = subprocess.run(
                [
                    "docker",
                    "inspect",
                    "--format",
                    "{{.Id}} {{.State.OOMKilled}} {{.State.ExitCode}} {{.State.Running}}",
                    f"dreamference-vllm-{port}",
                ],
                capture_output=True,
                text=True,
                check=True,
                timeout=5,
            ).stdout.split()
        except (OSError, ValueError, subprocess.SubprocessError) as error:
            raise SystemExit(
                "Fallback cancelled: the failed container could not be verified."
            ) from error
        if container_id != origin.container_id:
            raise SystemExit("Fallback cancelled: the model server was removed or replaced.")
        docker_true = "true"
        sigkill, sigterm = "137", "143"
        if (
            oom_killed == docker_true
            # After our own `docker stop`, either code is how the engine left: it sends SIGKILL
            # to one that does not answer SIGTERM.
            or (exit_code in (sigkill, sigterm) and not origin.stopped_for_fallback)
        ):
            raise SystemExit(
                "Fallback cancelled: the model server was killed or ran out of memory."
            )
        if running == docker_true and (not origin.fatal_log or origin.stopped_for_fallback):
            raise SystemExit("Fallback cancelled: the model server is still running.")

    def _launch(
        self,
        cmd: list[str],
        launch: dict[str, Any],
        revision: str | None,
        gate: bool,
        background: bool,
        prepared: "AdapterStart",
    ) -> subprocess.Popen[str] | None:
        """Replaces the old engine of the port with a new one; what `start_server` ends with.

        Args:
            cmd: The engine's command.
            launch: What the command was built from.
            revision: The model's pinned revision.
            gate: Whether the model gate takes the public port.
            background: Whether to return once the container exists. Without it no advisor setup
                begins until the engine ends.
            prepared: `AdapterServing.prepare()`'s answer.

        Returns:
            subprocess.Popen[str] | None: The log stream in background mode.
        """
        port = launch["port"]
        container_name = f"dreamference-vllm-{port}"
        in_docker = bool(cmd) and cmd[0] == DOCKER_BINARY
        env = self._engine_env(launch["hf_token"])
        self.watchdog = None
        self.psi_guard_running = False
        replaced, recorded = not in_docker, False
        self.old_engine_gone, self.adapter_start = False, prepared
        try:
            if in_docker:
                self._announce_adapters(port)
                recorded = self._replace_old_engine(container_name, port)
                replaced = self.old_engine_gone = True
                cmd = self._hand_over_adapters(cmd, launch, gate)
                cmd = self._take_public_port(cmd, launch, revision, gate)
                self._withdraw_unserved_adapters(cmd, port)
            self.gate_change.close()
            _say(f"🚀 Starting GB10 vLLM Server: {self._printed_command(cmd)}")
            if in_docker:
                if recorded:
                    self._guard_load(container_name)
                if self.watchdog is not None or self.psi_guard_running:
                    cmd[2:2] = ContainerRecord.args(container_name)
                if background:
                    cmd.insert(2, "-d")
            if in_docker or not background:
                result = subprocess.run(
                    cmd,
                    check=True,
                    env=env,
                    stdout=subprocess.PIPE if background else None,
                    text=background,
                )
                self.launched_container_id = (
                    result.stdout.strip() if background and result.stdout else None
                )
        except BaseException:
            # There is one guard for all servers. Cut off anywhere in here, it can watch the engine
            # that is gone or the one that never came, while the server of another port runs.
            if replaced:
                self._abandon_launch(port)
            else:
                self._disarm(container_name)
            self._withdraw_lost_adapters(container_name, port)
            raise
        self._conclude_adapters(port)
        if not background:
            self._disarm(container_name)
            return None
        self.process = subprocess.Popen(
            ["docker", "logs", "-f", self.launched_container_id or container_name]
            if in_docker
            else cmd,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            bufsize=1,
            env=env,
        )
        self.streamer.start_streaming(self.process.stdout)
        return self.process

    def _withdraw_unserved_adapters(self, cmd: list[str], port: int) -> None:
        """Withdraws the gate's list from an engine without adapters, as when no gate started.

        Args:
            cmd: The engine's command.
            port: The public port.
        """
        from dreamference.vllm_server.adapter_serving import AdapterServing

        if not AdapterServing.served_by(cmd):
            AdapterServing.unserve(self.adapter_start, port)

    def _announce_adapters(self, port: int) -> None:
        """Puts on record that the gate's list is in question, before the old engine is removed.

        Args:
            port: The public port.
        """
        from dreamference.vllm_server.adapter_serving import AdapterServing

        self.adapter_start = AdapterServing.announce(self.adapter_start, port)

    def _conclude_adapters(self, port: int) -> None:
        """Ends that: the gate's list has its engine, or it is gone.

        Args:
            port: The public port.
        """
        from dreamference.vllm_server.adapter_serving import AdapterServing

        AdapterServing.conclude(self.adapter_start, port)

    def _withdraw_lost_adapters(self, container_name: str, port: int) -> None:
        """Withdraws the gate's list once no engine is left of a start that broke off.

        The list names what the removed engine had, or what this one was to have. While docker does
        not say whether an engine exists, the list stays in question for the next command on this
        port (`AdapterServing.settle`).

        Args:
            container_name: The engine's container.
            port: The public port.
        """
        from dreamference.vllm_server.adapter_serving import AdapterServing

        if not self.old_engine_gone and getattr(self.adapter_start, "intent", None) is None:
            return
        exists = self._engine_exists(container_name)
        if exists is False and self.old_engine_gone:
            settled = AdapterServing.unserve(self.adapter_start, port)
        else:
            settled = bool(exists)
        if settled:
            self._conclude_adapters(port)

    def _hand_over_adapters(self, cmd: list[str], launch: dict[str, Any], gate: bool) -> list[str]:
        """Puts this start's adapters in place of the removed engine's: the gate's list, the names.

        Args:
            cmd: The engine's command.
            launch: What the command was built from.
            gate: Whether the model gate takes the public port.

        Returns:
            list[str]: The engine's command, without adapters when the gate's list was not written.
        """
        from dreamference.vllm_server.adapter_serving import AdapterServing

        given = AdapterServing.confirm(self.adapter_start, launch["port"])
        self.adapter_start = given
        AdapterServing.sweep_libraries(given)
        adapters: object = getattr(given, "adapters", ())
        if adapters or not AdapterServing.served_by(cmd):
            return cmd
        return HostMountSources.ensure(
            self.build_launch_command(**launch, gate=gate, serve_adapters=given)
        )

    def _take_public_port(
        self, cmd: list[str], launch: dict[str, Any], revision: str | None, gate: bool
    ) -> list[str]:
        """Puts the model gate on the public port that the old engine has let go of.

        The engine then listens behind it on loopback. A gate that cannot start must not leave the
        model unreachable, so the engine then serves the port itself. Not when another program
        holds a port, nor with `auth_enforce` on: only the gate checks credentials.

        Returns:
            list[str]: The engine's command, without the gate when that did not start.
        """
        from urllib.parse import urlsplit

        from dreamference.hardware import resolve_model_hf_repo
        from dreamference.node.node_settings import NodeSettings
        from dreamference.node.service_key import ServiceKey
        from dreamference.vllm_server.adapter_serving import AdapterServing
        from dreamference.vllm_server.model_gate import ModelGate

        port = launch["port"]
        endpoint = urlsplit(self.host)
        local_start = (
            ServiceKey.local_endpoint(self.host) and endpoint.port == port and not endpoint.path
        )
        self._startup_credential = None
        if gate:
            ModelGate.write_served(resolve_model_hf_repo(launch["model"]), revision)
        if gate and ModelGate.start(port, launch["docker_image"], AdapterServing.served_by(cmd)):
            if local_start and NodeSettings.auth_enforce():
                self._startup_credential = ServiceKey.read()
            _say(
                f"🚦 Model gate on port {port}; the engine listens behind it on "
                f"127.0.0.1:{ModelGate.engine_port(port)}."
            )
            return cmd
        if gate:
            # A port taken since the first look: the engine could not serve it either.
            ModelGate.require_ports(port)
            self._refuse_without_gate(port)
            _say(
                f"⚠️  Without the model gate: the engine serves port {port} itself, and a "
                "benchmark run waits for other requests instead of refusing them."
            )
            cmd = self.build_launch_command(**launch, gate=False)
        if local_start:
            self._startup_credential = launch["api_key"]
        removed = ModelGate.remove(port)
        self._end_shared_units(accounts=False, wait_s=0.0, gate_removed=removed)
        return cmd

    @staticmethod
    def _printed_command(cmd: list[str]) -> str:
        """The engine's command as the one line a start prints, with the key's value replaced.

        The line is kept in terminal output and unit journals; `cmd` itself is what is run.
        """
        return " ".join(
            "<hidden>" if before == API_KEY_OPTION else part
            for before, part in zip(["", *cmd], cmd, strict=False)
        )

    @staticmethod
    def _engine_env(hf_token: str | None) -> dict[str, str]:
        """The engine's environment: the local HuggingFace cache first, and the token if there is one."""
        from dreamference.hardware.model_downloader import ModelDownloader

        env = os.environ.copy()
        token_val = hf_token or os.getenv("HF_TOKEN") or os.getenv("DREAMFERENCE_HF_TOKEN")
        env["HF_HOME"] = str(ModelDownloader.get_hf_home())
        # 0, so that a model that was not downloaded before is fetched on its first load.
        env["HF_HUB_OFFLINE"] = "0"
        # Without a token of the user's the downloads are anonymous.
        if token_val:
            env["HF_TOKEN"] = token_val
            env["HUGGING_FACE_HUB_TOKEN"] = token_val
            _say("   HuggingFace Token: Configured")
        else:
            _say("   HuggingFace Token: Not configured (cache-only mode)")
        return env

    def _guard_load(self, container_name: str) -> None:
        """Guards the load itself.

        The preflight checks are static and the cgroup cap only bounds what the container can take;
        neither can see the host sliding into a reclaim livelock, which is the state that actually
        required the power button. This watches for it and ends the container first.
        """
        # Not at the top: the unit runs that module with `python -m`, and Python warns on
        # every start of it when the package has already imported it.
        from dreamference.vllm_server.psi_watchdog import MemoryPressureWatchdog

        def _report(reason: str, pressure: float, window_s: float) -> None:
            _say(
                f"\n🛑 Aborted the load: memory stalled {pressure:.0f}% of the last "
                f"{window_s:.0f}s ({reason}).\n"
                f"   Every task on the host was blocked on memory — the state that precedes a\n"
                f"   freeze. '{container_name}' has been killed to give the memory back.\n"
                f"   Lower this model's gpu_memory_utilization before retrying.\n"
            )

        self.watchdog = MemoryPressureWatchdog(container_name, on_trip=_report)
        if not self.watchdog.start():
            self.watchdog = None
            _say("⚠️  Kernel does not expose /proc/pressure/memory; load is unguarded.")
        elif PsiGuardUnit.start(container_name):
            # The unit outlives this process and guards the resident server; the thread
            # was only the guard until it was up.
            self.watchdog.stop()
            self.watchdog = None
            self.psi_guard_running = True

    def _disarm(self, container_name: str) -> None:
        """Ends the watch over an engine that is gone, whichever process started it.

        One that still runs, or of which docker says nothing, stays guarded, and so does the server
        of another port. While another command starts one, its guard is there before its container:
        the lock of that start tells, and a busy one leaves the guard alone.
        """
        from dreamference.advisor.link_authorization import LinkAuthorization
        from dreamference.advisor.serve_only import ADMISSION_TRY_S, AdvisorServeOnly

        try:
            with LinkAuthorization.lock(AdvisorServeOnly.home(), wait_s=ADMISSION_TRY_S):
                running = PsiGuardUnit.guard_what_runs()
        except OSError:
            return
        if running is None or container_name in running:
            return
        if self.watchdog is not None:
            self.watchdog.stop()
            self.watchdog = None
        self.psi_guard_running = False

    @staticmethod
    def _engine_exists(container_name: str) -> bool | None:
        """Whether the engine is still registered with Docker, including stopped or renamed ones."""
        for target in ContainerRecord.targets(container_name):
            wanted = f"name=^/{target}$" if target == container_name else f"id={target}"
            try:
                listed = subprocess.run(
                    ["docker", "ps", "-q", "--all", "--filter", wanted],
                    capture_output=True,
                    text=True,
                    timeout=10,
                    check=False,
                )
            except (OSError, subprocess.SubprocessError):
                return None
            if listed.returncode != 0:
                return None
            if listed.stdout.strip():
                return True
        return False

    @staticmethod
    def _remove_container(container_name: str, *, wait_for_removal: bool = False) -> str:
        """Removes a container; what docker said when it is not proven gone, empty otherwise."""
        removed = subprocess.run(
            ["docker", "rm", "-f", container_name], capture_output=True, text=True, check=False
        )
        if removed.returncode == 0:
            return ""
        by_id = FULL_CONTAINER_ID.fullmatch(container_name)
        wanted = f"id={container_name}" if by_id else f"name=^/{container_name}$"
        problem = removed.stderr.strip()
        concurrent = wait_for_removal and (
            f"removal of container {container_name} is already in progress" in problem
        )
        for attempt in range(5 if concurrent else 1):
            if attempt:
                time.sleep(0.25)
            try:
                listed = subprocess.run(
                    ["docker", "ps", "-a", "-q", "--filter", wanted],
                    capture_output=True,
                    text=True,
                    check=False,
                    timeout=1 if concurrent else None,
                )
            except subprocess.TimeoutExpired:
                break
            if listed.returncode == 0 and not listed.stdout.strip():
                return ""
        return problem[-200:] or str(removed.returncode)

    @staticmethod
    def _prepare_record(container_name: str, *, after_removal: bool = False) -> bool:
        """Reserve the cidfile before arming either guard.

        With PSI, a load requires a fresh record. Without PSI, defer preparation until after
        removal so that an unusable record directory cannot cost the running engine.

        Args:
            container_name: The engine's container on this port.
            after_removal: The old engine is gone and its saved record can be discarded.

        Returns:
            bool: Whether Docker can write this launch's ID to a fresh record.

        Raises:
            SystemExit: PSI is available but the launch cannot supply its guard with a record.
        """
        from dreamference.vllm_server.psi_watchdog import read_memory_pressure_full

        required = read_memory_pressure_full() is not None
        if not required and not after_removal:
            return False
        try:
            ContainerRecord.prepare(container_name)
            ContainerRecord.set_aside(container_name)
        except OSError as error:
            folder = ContainerRecord.path(container_name).parent
            if not required:
                # The old engine is gone, and the start goes on. A refused one ends in `_disarm`.
                PsiGuardUnit.guard_what_runs()
                _say(f"⚠️  {folder} cannot be used; load is unguarded.")
                return False
            raise SystemExit(
                f"❌ The engine was not started: {folder} cannot be used ({error}). The memory guard "
                "reads there which container it may stop, and a load without it can freeze this "
                "machine. Check the container's identity and the record folder's ownership and permissions."
            ) from error
        if after_removal:
            ContainerRecord.drop_aside(container_name)
        return True

    def _replace_old_engine(self, container_name: str, port: int) -> bool:
        """Clears the way for the record of the new engine, then removes the old engine.

        In that order, so that a record that cannot be made never costs the engine that runs.

        Args:
            container_name: The engine's container on this port.
            port: The public port of the launch.

        Returns:
            bool: Whether the new engine's ID can be written down; False on a host without a memory
                guard, which needs no record.
        """
        targets = ContainerRecord.targets(container_name)  # Before the record is set aside.
        recorded = self._prepare_record(container_name)
        try:
            for renamed in targets[:-1]:
                self._remove_old_engine(renamed, port)
            self._remove_old_engine(container_name, port)
            self.replaced_engine = True
        except BaseException:
            if recorded:
                ContainerRecord.put_back(container_name)  # The old engine may run on.
            raise
        self.old_engine_gone = True
        if recorded:
            ContainerRecord.drop_aside(container_name)
            return True
        return self._prepare_record(container_name, after_removal=True)

    def _remove_old_engine(self, container_name: str, port: int) -> None:
        """Removes an earlier engine's container, and makes sure that it is gone.

        One that stays may still hold the public port, where it answers without the gate's check.

        Args:
            container_name: The engine's container on this port.
            port: The public port of the launch.

        Raises:
            SystemExit: The removal failed and docker does not say the container is gone.
        """
        if not (problem := self._remove_container(container_name, wait_for_removal=True)):
            return
        from dreamference.node.node_settings import NodeSettings

        try:
            enforced = NodeSettings.auth_enforce()
        except SystemExit:
            enforced = True  # the file that says so cannot be read
        unchecked = " without a sign-in" if enforced else ""
        raise SystemExit(
            f"❌ The engine was not started: the old engine container {container_name} could not "
            f"be removed, so it may still answer on port {port}{unchecked}. Docker said: "
            f"{problem}. Remove it with "
            f"`docker rm -f {container_name}`, then run `ragon-admin server start` again."
        )

    def _refuse_without_gate(self, port: int) -> None:
        """Ends a start whose gate did not start, unless the engine may serve without its check.

        Args:
            port: The public port of the launch.

        Raises:
            SystemExit: `[node] auth_enforce` is on, or the file that says so cannot be read.
        """
        from dreamference.node.node_settings import NodeSettings
        from dreamference.vllm_server.model_gate import ModelGate

        refusal = SystemExit(
            f"❌ The engine was not started: the model gate did not start on port {port} (see "
            "above), and `[node] auth_enforce` is on. Only the gate refuses requests without a "
            "sign-in, so the engine does not serve the port itself. Repair what stopped the gate, "
            "then run `ragon-admin server start` again."
        )
        try:
            # Read now, not before the gate's start: the owner may have turned it on meanwhile.
            if not NodeSettings.auth_enforce():
                return
        except SystemExit as unreadable:
            refusal = unreadable
        with ModelGate.changing():
            if ModelGate.remove(port):
                ModelGate.forget_gate_version()
        raise refusal

    def _abandon_launch(self, port: int) -> None:
        """Takes down what start_server set up around an engine that did not start.

        That is the watchdog, unless the engine runs all the same, and the gate, which alone would
        hold the public port and answer every request 502. The accounts and web services serve
        every gate of the node, so they stay while the gate of another port runs.

        Args:
            port: The public port of the launch.
        """
        self._disarm(f"dreamference-vllm-{port}")
        from dreamference.vllm_server.model_gate import ModelGate

        # No docker means no gate; the launch's own error is the one to report.
        with contextlib.suppress(OSError):
            ModelGate.stop(port)
        self._end_shared_units(wait_s=0.0)

    @staticmethod
    def _end_shared_units(
        *, accounts: bool = True, wait_s: float | None = None, gate_removed: bool = False
    ) -> None:
        """Ends the units that serve every gate of the node, once no gate needs them.

        A gate that is being replaced is not among those docker lists, so the count waits for it.
        One that takes longer keeps the units. A launch does not wait: it holds the lock of an
        advisor setup, and the end of another gate waits only a moment for that one.

        Args:
            accounts: Whether the accounts service ends too, not only the web service.
            wait_s: How long to wait for a gate that is being replaced; None is `UNITS_WAIT_S`.
            gate_removed: Whether Docker confirmed removal, allowing stale version cleanup.
        """
        from dreamference.vllm_server.model_gate import ModelGate

        with contextlib.ExitStack() as held:
            try:
                held.enter_context(ModelGate.changing(UNITS_WAIT_S if wait_s is None else wait_s))
            except OSError as error:
                _say(f"⚠️  The services that the model gates share stay as they are: {error}")
                return
            if VLLMServerManager._a_gate_runs():
                return
            if gate_removed:
                ModelGate.forget_gate_version()
            if accounts:
                ModelGate.stop_accounts()
            ModelGate.stop_web()

    @staticmethod
    def _a_gate_runs() -> bool:
        """Whether a gate of any port runs, one that docker did not end too, or docker does not say.

        Returns:
            bool: False without docker, and when docker lists no gate.
        """
        from dreamference.vllm_server.model_gate import ModelGate

        try:
            listed = subprocess.run(
                ["docker", "ps", "--format", "{{.Names}}"],
                capture_output=True,
                text=True,
                timeout=10,
            )
        except FileNotFoundError:
            return False
        except (OSError, subprocess.SubprocessError):
            return True
        any_gate = re.escape(ModelGate.container_name(0).removesuffix("0")) + r"\d+"
        return listed.returncode != 0 or any(
            re.fullmatch(any_gate, name) for name in listed.stdout.split()
        )

    @staticmethod
    def _end_gate(port: int, end: Callable[[int], object]) -> None:
        """Takes the gate down with its engine: alone it would answer every request 502.

        Not on an advisor machine, where clients reach the half through it. The lock of the setup
        tells which it is, and a busy one leaves the gate alone.

        Args:
            port: The public port.
            end: What ends the gate, its stop or its removal.
        """
        from dreamference.advisor.link_authorization import LinkAuthorization
        from dreamference.advisor.serve_only import ADMISSION_TRY_S, AdvisorServeOnly

        with contextlib.ExitStack() as held:
            try:
                held.enter_context(
                    LinkAuthorization.lock(AdvisorServeOnly.home(), wait_s=ADMISSION_TRY_S)
                )
            except OSError as error:
                _say(f"⚠️  The model gate on port {port} was left as it is: {error}")
                return
            if AdvisorServeOnly.on():
                _say(f"🚦 The model gate on port {port} stays: the advisor is reached through it.")
                return
            end(port)
        # Without the lock of the setup: docker may take its time, and the end of another gate
        # waits only a moment for that lock. A gate that docker did not end counts as well.
        VLLMServerManager._end_shared_units()

    def stop_server(
        self, port: int = DEFAULT_MODEL_PORT, *, container_id: str | None = None
    ) -> bool:
        """Stops the vLLM Docker container for the given port.

        Safe no-op if container is not running.

        Args:
            port: Public port of the engine.
            container_id: If supplied, stop only this launch's Docker container.

        Returns:
            bool: False when docker refused to stop the container (it still runs).
        """
        container_name = f"dreamference-vllm-{port}"
        _say(f"🛑 Stopping vLLM container: {container_name}")
        from dreamference.vllm_server.adapter_serving import AdapterServing

        # First: once this has ended the engine, nobody can tell whether it ever ran.
        AdapterServing.settle(port, lambda: self._engine_exists(container_name))
        # Disarmed only once docker says that it is gone: a stop can be refused or cut off, and the
        # server then runs on. Pressure that lasts through a stop still ends the container.
        for target in [container_id] if container_id else ContainerRecord.targets(container_name):
            result = subprocess.run(
                ["docker", "stop", target],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
                text=True,
            )
            reason = (result.stderr or "").strip()
            if result.returncode and _NO_SUCH_CONTAINER not in reason.lower():
                # Docker refused: the server keeps running, so say so and leave its gate up.
                why = reason or "docker stop failed"
                _say(f"❌ Container {container_name} is still running: {why}")
                return False
        if result.returncode and container_id is not None:
            # This launch's container is gone. Its name and gate may belong to another launch.
            return True
        self._disarm(container_name)
        from dreamference.vllm_server.model_gate import ModelGate

        self._end_gate(port, ModelGate.stop)
        _say(f"✅ Container {container_name} stopped.")
        return True

    def remove_server(self, port: int = DEFAULT_MODEL_PORT) -> None:
        """Removes the vLLM Docker container for the given port.

        Safe no-op if container does not exist.

        Raises:
            SystemExit: Docker did not remove it. Its gate and its place on record stay.
        """
        container_name = f"dreamference-vllm-{port}"
        _say(f"🗑️ Removing vLLM container: {container_name}")
        from dreamference.vllm_server.adapter_serving import AdapterServing

        # First: once this has ended the engine, nobody can tell whether it ever ran.
        AdapterServing.settle(port, lambda: self._engine_exists(container_name))
        for target in ContainerRecord.targets(container_name):
            if problem := self._remove_container(target):
                raise SystemExit(
                    f"❌ The container {container_name} was not removed. Docker said: {problem}. "
                    f"Run `ragon-admin server remove --port {port}` again."
                )
        self._disarm(container_name)
        from dreamference.vllm_server.model_gate import ModelGate

        self._end_gate(port, ModelGate.remove)
        _say(f"✅ Container {container_name} removed.")

    def show_request_logs(self, port: int = DEFAULT_MODEL_PORT) -> None:
        """Tails the vLLM Docker container logs for the given port."""
        container_name = f"dreamference-vllm-{port}"
        _say(f"📄 Tailing logs for vLLM container: {container_name} (Ctrl+C to exit)")
        subprocess.run(["docker", "logs", "-f", container_name])

    def get_new_logs(self) -> list[str]:
        """Retrieves newly accumulated server stdout log lines.

        Returns:
            List[str]: List of unread stdout log strings.
        """
        return self.streamer.pop_logs()

    @staticmethod
    def _container_loading_status(container_name: str) -> str | None:
        """Reads what a running but not yet healthy container is doing from its last log lines.

        Args:
            container_name (str): The model server's container.

        Returns:
            str | None: A loading status, or `SERVED_BEFORE`; None when the container is not
            running or docker cannot be asked or does not answer.
        """
        try:
            res = subprocess.run(
                ["docker", "inspect", "-f", "{{.State.Running}}", container_name],
                capture_output=True,
                text=True,
                timeout=DOCKER_STATUS_TIMEOUT_S,
            )
            if res.stdout.strip() != DOCKER_TRUE:
                return None
            log_res = subprocess.run(
                ["docker", "logs", "--tail", "100", container_name],
                capture_output=True,
                text=True,
                timeout=DOCKER_STATUS_TIMEOUT_S,
            )
        except (OSError, ValueError, subprocess.SubprocessError):
            return None
        return VLLMServerManager._loading_status_from_logs(log_res.stdout + "\n" + log_res.stderr)

    @staticmethod
    def _loading_status_from_logs(logs: str) -> str:
        """Names the loading stage the newest recognised log line belongs to.

        Args:
            logs (str): The container's recent stdout and stderr.

        Returns:
            str: The stage, or "Initializing container..." when no line says; `SERVED_BEFORE` when
            the server answered a request after its last loading stage.
        """
        for line in reversed(logs.splitlines()):
            if LOG_ANSWERED.search(line):
                return SERVED_BEFORE
            line_lower = line.lower()
            if LOG_LOADING_SHARDS in line_lower:
                return line.strip()
            if LOG_WARM_UP in line_lower or LOG_WARMING_UP in line_lower:
                return "Warming up model (CUDA graphs)..."
            if LOG_LOADING_MODEL in line_lower or LOG_LOAD_MODEL in line_lower:
                return "Loading model weights into GPU memory..."
            if LOG_DOWNLOADING in line_lower or LOG_HF_DOWNLOAD in line_lower:
                return "Downloading model components..."
        return "Initializing container..."

    def get_server_status(self) -> dict[str, Any]:
        """Gathers complete server status report.

        A server deep in long prompts answers the health check's chat too late. It is reported as
        healthy and busy when it had requests in hand before the check sent its own, its work goes on
        meanwhile, and it lists its models. One that served before and shows no progress is reported
        as stalled, whatever its start-up log says; the log is read for a server that never served.

        Returns:
            Dict[str, Any]: Dictionary with 'host', 'healthy', 'busy', 'stalled', 'models', 'pid',
                'loading_status'.
        """
        # Asked first: after the check, the count would hold the check's own request.
        before = self._engine_metrics()
        healthy = self.check_health()
        busy, stalled = (False, False) if healthy else self._busy_or_served(before)
        models = self.get_models() if healthy or busy else []
        if busy:
            healthy = busy = bool(models)
        stalled = stalled and not healthy

        loading_status = None
        if not healthy and not stalled:
            from urllib.parse import urlparse

            port = urlparse(self.host).port or DEFAULT_MODEL_PORT
            loading_status = self._container_loading_status(f"dreamference-vllm-{port}")
            if loading_status == SERVED_BEFORE:
                loading_status, stalled = None, True

        status = VLLMServerStatus(
            host=self.host,
            healthy=healthy,
            models=models,
            pid=self.process.pid if self.process else None,
            loading_status=loading_status,
            busy=busy,
            stalled=stalled,
        )
        return {
            "host": status.host,
            "healthy": status.healthy,
            "busy": status.busy,
            "stalled": status.stalled,
            "models": status.models,
            "pid": status.pid,
            "loading_status": status.loading_status,
        }
