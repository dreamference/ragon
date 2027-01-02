"""Ragon admin command line interface (`ragon-admin`) controller.

This module provides the DreamferenceCLIController class which parses command line arguments
for subcommands (`init`, `run`, `status`, `server start`, `index`, `mcp`, `model download`, `web`),
renders Rich terminal user interfaces, and coordinates backend component execution.
"""

import argparse
import contextlib
import functools
import os
import pathlib
import shlex
import sys
import time
import urllib.parse
from typing import TYPE_CHECKING, Any, Final

from dreamference.cli.adapter_command import ADAPTER_COMMAND, AdapterCommand
from dreamference.cli.emergency_cmds import EmergencyCommand
from dreamference.cli.host_root_helper_cmds import ROOT_HELPER_COMMAND, HostRootHelperCommand
from dreamference.cli.installed_version import InstalledVersion
from dreamference.cli.monitor_command import MONITOR_COMMAND, MonitorCommand
from dreamference.cli.peer_command import PEER_COMMAND, PeerCommand
from dreamference.config import DreamferenceConfig, ProxyBypass
from dreamference.config.airgap_refusal_error import AirgapRefusalError
from dreamference.config.dreamference_config import DEFAULT_DIFFUSION_MODEL, DEFAULT_MODEL
from dreamference.config.ports import DEFAULT_MODEL_PORT
from dreamference.config.removed_runners import RemovedRunners
from dreamference.config.setup_logging import command_span, setup_logging
from dreamference.forge.forge_command import ForgeCommand
from dreamference.hardware import (
    clear_model_cache,
    clear_tensorizer_cache,
    detect_gb10_hardware,
    download_all_models,
    download_model,
    download_model_with_drafter,
    model_key_for_served_id,
)
from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry
from dreamference.mcp_server import main as run_mcp_server
from dreamference.runner import (
    CodexInstaller,
    CodexRunner,
)
from dreamference.vllm_server import (
    DEFAULT_DIFFUSION_PORT,
    DEFAULT_VLLM_IMAGE,
    DiffusionServerManager,
    VLLMServerManager,
)
from dreamference.vllm_server.docker_unavailable_error import DockerUnavailableError
from dreamference.vllm_server.launch_origin import LaunchOrigin
from dreamference.vllm_server.model_loading_monitor import create_model_loading_monitor
from dreamference.vllm_server.port_transition import PortTransition
from dreamference.vllm_server.psi_guard_unit import PsiGuardUnit

if TYPE_CHECKING:
    from rich.console import Console
    from rich.table import Table


@functools.cache
def rich_console() -> "Console":
    """Rich's console for styled terminal output, made at its first use.

    Rich is not imported at the top: `--help` and `ragon-admin mcp` never draw with it, and every
    command imports this module (tests/test_cli_startup.py).
    """
    from rich.console import Console

    return Console()


# `ragon-admin benchmark_server` is retired in favour of `ragon-admin profile` (one release of pointer).
# The config key `server start` says it ignores (#3811).
SCHEDULER_STEPS_KEY: Final[str] = "num_scheduler_steps"
BENCHMARK_SERVER_POINTER: Final[str] = (
    "`ragon-admin benchmark_server` was retired: use `ragon-admin profile` "
    "(specs/DREAMFERENCE_PROFILING.md; `ragon-admin profile --help`)."
)
PROFILE_BINARY_NAME: Final[str] = "ragon-profile"
# `ragon-admin remote` (dreamference/remote/).
REMOTE_COMMAND: Final[str] = "remote"
CLOUD_COMMAND: Final[str] = "cloud"
_CLOUD_ON: Final[str] = "on"
_CLOUD_OFF: Final[str] = "off"
_CLOUD_STATUS: Final[str] = "status"
_CLOUD_TICK: Final[str] = "tick"
_CLOUD_IMAGE: Final[str] = "image"
_CLOUD_ENVS: Final[str] = "environments"
_CLOUD_ADD: Final[str] = "add"
_CLOUD_LIST: Final[str] = "list"
_CLOUD_REMOVE: Final[str] = "remove"
# Literals the argument dispatch compares against, named once.
_SERVER_ERROR_MARKER: Final[str] = "391"
_ARG_ANTARTIFACT: Final[str] = "<antArtifact"
_ARG_BUILD: Final[str] = "build"
_ARG_CLEAR: Final[str] = "clear"
_ARG_DATA_DONE: Final[str] = "data: [DONE]"
_ARG_DESKTOP: Final[str] = "desktop"
_ARG_DIFFUSION_MODEL: Final[str] = "diffusion-model"
_ARG_DOWNLOAD: Final[str] = "download"
_CODE_FENCE: Final[str] = "```"
_ARG_ENABLE_PREFIX_CACHING: Final[str] = "--enable-prefix-caching"
_ARG_GMAIL: Final[str] = "gmail"
_ARG_IMAGES: Final[str] = "images"
_ARG_RENEW: Final[str] = "renew"
_PROBE_ERRORS: Final[tuple[type[BaseException], ...]] = (
    OSError,
    ValueError,
    KeyError,
    IndexError,
    TypeError,
    AttributeError,
)
# Capability probes ask a short factual question and grep the answer, so the
# model's thinking channel is not merely wasted budget — it silently breaks them.
# A reasoning model opens <think> immediately, the reasoning parser buffers that
# span until its closing tag, and a probe capped at 50-100 tokens truncates first.
# The parser then flushes nothing: both `content` and `reasoning_content` come back
# empty with finish_reason='length', and every probe reads that as "unsupported".
# Measured on Qwen3.5-122B: the antArtifact probe reported No at 100 and 400
# tokens, and the correct answer in 34 with thinking off. `Tags: None detected`
# was the same false negative at max_tokens 50.
#
# Unknown chat_template_kwargs are simply unused variables to a Jinja template, so
# this is inert on models that do not have a thinking channel to disable.
_INSPECT_NO_THINKING: Final[dict[str, Any]] = {"chat_template_kwargs": {"enable_thinking": False}}
_ARG_IM_START: Final[str] = "<|im_start|>"
_ARG_INIT: Final[str] = "init"
BINARIES_MISSING_LINE: Final[str] = (
    "⚠️  The ragon binaries are not installed (this is the Python package alone). For the full install "
    "run the release installer: Linux and macOS `curl -fsSL "
    "https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash`, Windows "
    "`irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex`."
)
_ARG_INSPECT: Final[str] = "inspect"
_ARG_INSTALL: Final[str] = "install"
_ARG_KWARGS: Final[str] = "kwargs"
_ARG_LIST: Final[str] = "list"
_ARG_LOGS: Final[str] = "logs"
_ARG_PRUNE: Final[str] = "prune"
_ARG_DIAG: Final[str] = "diag"
_ARG_MAIN_MODEL: Final[str] = "main-model"
_ARG_MCP: Final[str] = "mcp"
_ARG_MODEL: Final[str] = "model"
_ARG_MODEL_CACHE: Final[str] = "model-cache"
_ARG_MOE: Final[str] = "moe"
_ARG_NO_ENABLE_PREFIX_CACHING: Final[str] = "--no-enable-prefix-caching"
_ARG_NO_THINKING: Final[str] = "No Thinking"
_ARG_READ: Final[str] = "read"
_ARG_RED_BLACK_TREES: Final[str] = "red-black trees"
_ARG_RICHARD_FEYNMAN: Final[str] = "richard feynman"
_ARG_RUN: Final[str] = "run"
_ARG_RUNNING: Final[str] = "running"
_ARG_SEARCH: Final[str] = "search"
_ARG_SERVER_NAME: Final[str] = "server_name="
_ARG_SERVICE_INITIALIZED_AS_CLIENT: Final[str] = "Service initialized as client"
_ARG_SET: Final[str] = "set"
_ARG_START: Final[str] = "start"
_DARWIN: Final[str] = "darwin"
_ARG_STATUS: Final[str] = "status"
WHEEL_ONLY_COMMANDS: Final[frozenset[str]] = frozenset({_ARG_INIT, _ARG_RUN, _ARG_STATUS})
_ARG_STOP: Final[str] = "stop"
_ARG_SWE_BENCH: Final[str] = "SWE-bench"
_ARG_TENSORIZER: Final[str] = "tensorizer"
_ARG_TENSORIZE_CACHE: Final[str] = "tensorize-cache"
_ARG_THINK: Final[str] = "<think>"
_ARG_ADD: Final[str] = "add"
_ARG_ASKPASS: Final[str] = "askpass"
_ARG_AUDIT: Final[str] = "audit"
_ARG_AUTHORIZE: Final[str] = "authorize"
_ARG_BANG: Final[str] = "!"
_ARG_BENCHMARK_SERVER: Final[str] = "benchmark_server"
_ARG_BROWSER: Final[str] = "browser"
_ARG_PROFILE: Final[str] = "profile"
_ARG_CANCEL: Final[str] = "cancel"
_ARG_CHECK: Final[str] = "check"
_ARG_CLEAR_TENSORIZE_CACHE: Final[str] = "clear-tensorize-cache"
_ARG_CODE: Final[str] = "code"
_ARG_CODEX: Final[str] = "codex"
_ARG_DISABLE: Final[str] = "disable"
_ARG_DOCS: Final[str] = "docs"
_ARG_EGRESS: Final[str] = "egress"
_ARG_JSON_FLAG: Final[str] = "--json"
_ARG_ENABLE: Final[str] = "enable"
_ARG_ENDPOINTS: Final[str] = "endpoints"
_ARG_FETCH: Final[str] = "fetch"
_ARG_GOOGLE: Final[str] = "google"
_ARG_HOST: Final[str] = "host"
_ARG_ID: Final[str] = "id"
_ARG_INDEX: Final[str] = "index"
_ARG_JOBS: Final[str] = "jobs"
_ARG_MATRIX: Final[str] = "matrix"
_ARG_NIGHT: Final[str] = "night"
_ARG_USER: Final[str] = "user"
_ARG_NODE: Final[str] = "node"
_ARG_SSO: Final[str] = "sso"
_ARG_ACCOUNTS: Final[str] = "accounts"
_ARG_FEATURES: Final[str] = "features"
_ARG_PUSH: Final[str] = "push"
_PAIRING_REQUEST: Final[str] = "request"
_ARG_PAIRING_APPROVE: Final[str] = "approve"
_PAIRING_V2_COMMANDS: Final[dict[str, str]] = {
    _ARG_PUSH: "Deploy and pair a secondary node from this primary",
    _PAIRING_REQUEST: "Request pairing with a primary node",
}
_ARG_NVFP4: Final[str] = "nvfp4"
_ARG_OK: Final[str] = "ok"
_ARG_ON: Final[str] = "on"
_ARG_PAUSE: Final[str] = "pause"
_ARG_PREPARE: Final[str] = "prepare"
_ARG_PROVISION: Final[str] = "provision"
_ARG_REMOVE: Final[str] = "remove"
_ARG_SEARXNG: Final[str] = "searxng"
_ARG_ADVISOR: Final[str] = "advisor"
_AGENT_CHOICES: Final = ["codex"]
_WINDOWS: Final = "win32"
_ADVISOR_SETUP: Final[str] = "setup"
_ADVISOR_REMOVE: Final[str] = "remove"
_ADVISOR_TEXT_ONLY: Final[str] = "text-only"
_ARG_SERVER: Final[str] = "server"
_ARG_GUARD: Final[str] = "guard"
_ARG_SERVE_JOB: Final[str] = "serve-job"
_ARG_CERTIFICATES: Final[str] = "certificates"
_ARG_CERTIFICATE_SCHEDULE: Final[str] = "schedule"
_ARG_DOOR: Final[str] = "door"
_ARG_WAIT: Final[str] = "wait"
_ARG_UPGRADE: Final[str] = "upgrade"
_ARG_ADMIN_HOP: Final[str] = "admin-hop"
_ARG_ADMIN_EXEC: Final[str] = "admin-exec"
_ARG_AGENT_RUN: Final[str] = "agent-run"
_ARG_SETUP: Final[str] = "setup"
_ARG_SWE_BENCH_CMD: Final[str] = "swe-bench"
_ARG_SYNC_MODEL: Final[str] = "sync-model"
_ARG_TEST: Final[str] = "test"
_ARG_VOICE: Final[str] = "voice"
_ARG_WEB: Final[str] = "web"
_ARG_PUBLIC: Final[str] = "public"
_ARG_NAME: Final[str] = "name"
_SLOT_BUSY_FRACTION: Final[float] = 0.5
_HTTP_OK: Final[int] = 200
_MIN_FENCE_PARTS: Final[int] = 2


def _matrix_start_words(argv: list[str]) -> list[str]:
    """Return the bridge command words without global options that can carry credentials."""
    for index, word in enumerate(argv[:-1]):
        if word == _ARG_MATRIX and argv[index + 1] == _ARG_START:
            return argv[index:]
    return []


def _refuse_forge_record(args: argparse.Namespace) -> None:
    """Ends `node enable` before it advertises anything when its `--forge-record` cannot be taken."""
    if args.no_forge or args.forge_record is None:
        return
    from dreamference.forge.forge_service import ForgeService

    refusal = ForgeService.record_refusal(args.forge_record)
    if refusal:
        sys.exit(f"❌ {refusal}")


def _set_up_forge(args: argparse.Namespace) -> bool:
    """Sets the node's forge up for `node enable`, with the record it was told of, if any.

    Returns:
        bool: False when the forge refused, to keep its role and data. One that waits for the
        record, is off or did not start is reported and leaves the node enabled: it works without.
    """
    from dreamference.forge.forge_backup_question import ForgeBackupQuestion
    from dreamference.forge.forge_service import REFUSED, ForgeService
    from dreamference.forge.forge_settings import ForgeSettings

    ForgeBackupQuestion.ask(yes=args.yes or not ForgeSettings.enabled())
    ForgeService.last_outcome = ""
    if args.forge_record is not None:
        ForgeService.setup(record=(args.forge_record, args.forge_record_name))
    else:
        ForgeService.setup()
    return ForgeService.last_outcome != REFUSED


def _read_only_database(path: pathlib.PurePath) -> str:
    """The address by which SQLite opens the file at the absolute `path` for reading only.

    SQLite refuses an address with a server name, which `as_uri` gives a Windows network path.
    """
    name = path.as_posix()
    quoted = urllib.parse.quote(os.fsencode(name), safe="/:")
    return f"file://{'' if name.startswith('/') else '/'}{quoted}?mode=ro"


def _start_node_monitor() -> None:
    """Start the node monitor after `node enable` and say so when it does not run."""
    from dreamference.node.node_monitor_service import NodeMonitorService

    if NodeMonitorService.setup():
        return
    print(
        "⚠️ The node monitor is not running (ragon-node-monitor is not installed "
        "or systemd refused it); run `ragon update` or `ragon-admin codex build`, "
        "then `ragon-admin node enable` again."
    )


class DreamferenceCLIController:
    """Controller class for ragon-admin operations, Rich status panels, and subcommand routing."""

    @classmethod
    def _ask_auth_role(cls) -> None:
        """Asks once, on a terminal, whether this node is the authentication primary or a secondary."""
        if not sys.stdin.isatty():
            return
        from dreamference.accounts import AccountsMigrate
        from dreamference.node.node_browser import NodeBrowser

        AccountsMigrate.choose(NodeBrowser.browse)

    @classmethod
    def _init_settings(cls, args: argparse.Namespace) -> dict[str, str]:
        """The options given to `init` that its config file keeps, by file key.

        Args:
            args (argparse.Namespace): The parsed command line.

        Returns:
            dict[str, str]: Only the options that were given.

        Raises:
            SystemExit: An option was given an empty value.
        """
        options = {
            "vllm_host": ("--vllm-host", args.vllm_host),
            "model": ("--model", args.model),
            "draft_model": ("--draft-model", args.draft_model),
            "agent_runner": ("--agent", args.agent),
            "hf_token": ("--hf-token", args.hf_token),
        }
        given = {}
        for key, (flag, value) in options.items():
            if value is None:
                continue
            if not value.strip():
                sys.exit(f"❌ {flag} was given an empty value; nothing was changed.")
            given[key] = value
        if model := given.get("model"):
            from dreamference.hardware import model_is_diffusion

            if ModelMatrixRegistry.get_spec(model) is None or not ModelMatrixRegistry.is_offered(
                model
            ):
                sys.exit(f"❌ '{model}' is not a model Ragon offers.")
            if model_is_diffusion(model):
                sys.exit(f"❌ '{model}' is a diffusion model and cannot serve as the main model.")
        return given

    @classmethod
    def display_header(cls) -> None:
        """Renders the Rich header panel: Ragon by Dreamference, and the GB10 target architecture."""
        from rich.panel import Panel

        rich_console().print(
            Panel.fit(
                "[bold green]⚡ Ragon[/bold green] [dim]by Dreamference[/dim] - Autonomous Local Agentic Coding "
                "Engine\n"
                "[dim]Exclusive Target Hardware: NVIDIA GB10 (Blackwell Architecture | 128 GB Unified Memory)[/dim]",
                border_style="green",
            )
        )

    @classmethod
    def profile_binary(cls) -> str:
        """Path of `ragon-profile`, installed beside `ragon` like the other Rust binaries.

        Returns:
            str: The executable's path.
        """
        from dreamference.runner.codex_branded_builder import EXE_SUFFIX, INSTALL_DIR, IS_WINDOWS

        name = PROFILE_BINARY_NAME + EXE_SUFFIX
        install_override = os.environ.get("RAGON_INSTALL_DIR")
        if install_override:
            folder = pathlib.Path(install_override)
            return str((folder if IS_WINDOWS else folder / "bin") / name)
        if IS_WINDOWS:
            local_app_data = os.environ.get("LOCALAPPDATA")
            if local_app_data:
                installed_bin = pathlib.Path(local_app_data, "Programs", "Ragon", "bin")
                if (installed_bin / "ragon.exe").is_file():
                    return str(installed_bin / name)
        return str(pathlib.Path(INSTALL_DIR, "bin", name))

    @staticmethod
    def _prune_logs() -> int:
        from dreamference.config.log_file_sink import prune_logs
        from dreamference.config.setup_logging import state_logs_dir

        return prune_logs(state_logs_dir())

    @classmethod
    def run_diag(cls, out: str | None, content_records: list[str]) -> int:
        """Writes a support bundle for the user to look at and send by hand.

        Args:
            out (str | None): The file to write, which must not exist; the default is in the state folder.
            content_records (list[str]): Records of `ragon content-debug` the user named.

        Returns:
            int: 0, or 1 with a message when no bundle was written.
        """
        import datetime

        from dreamference.hardware.support_bundle import SupportBundle
        from dreamference.hardware.support_bundle_error import SupportBundleError
        from dreamference.node import NodeIdentity

        folder = pathlib.Path.home() / ".local" / "state" / "dreamference" / _ARG_DIAG
        stamp = datetime.datetime.now(datetime.UTC).strftime("%Y%m%dT%H%M%SZ")
        path = pathlib.Path(out).expanduser() if out else folder / f"ragon-diag-{stamp}.tar.gz"
        if path.exists() or path.is_symlink():
            print(f"❌ {path} is already there. Name a new file with --out.")
            return 1
        cls._prune_logs()
        try:
            meta = SupportBundle.build_for_job(
                path.absolute(),
                expected_node=NodeIdentity.ensure(),
                exclude_dir=folder,
                content_records=content_records,
            )
        except (SupportBundleError, OSError, ValueError) as exc:
            print(f"❌ No bundle was written: {exc}")
            return 1
        print(f"✅ Wrote {path} ({meta['byteSize']} bytes, {meta['entryCount']} files).")
        if content_records:
            print(
                "⚠️  It has the text of the records you named: what you asked and the answers. A long "
                "record has only its last 256 KiB."
            )
        print("Nothing was sent. Look through it before you share it.")
        return 0

    @classmethod
    def run_profile(cls, forwarded: list[str]) -> int:
        """Runs `ragon-profile` with the arguments given after `profile`, unparsed.

        Args:
            forwarded (list[str]): Arguments for the binary, which rejects the ones it does not know.

        Returns:
            int: The binary's exit status; 1 with a message when it is not built.
        """
        import subprocess

        binary = cls.profile_binary()
        if not os.access(binary, os.X_OK):
            print(
                f"❌ {PROFILE_BINARY_NAME} is not built ({binary}). "
                "Build it with `ragon-admin codex build`, or `cargo build --release -p "
                f"{PROFILE_BINARY_NAME}` in ragon-rs/."
            )
            return 1
        try:
            return subprocess.run([binary, *forwarded]).returncode
        except KeyboardInterrupt:
            return 130

    @classmethod
    def _render_deep_inspection(
        cls, out_console, config, vllm_host: str, api_base: str, model_name: str
    ) -> None:
        """Renders the deep-inspection sections behind `--deep`.

        Kept out of the default path because every probe here costs time: the workload profile
        sends live requests, and the rest shells out to read the container's whole log.

        Args:
            out_console: Rich console to render into.
            config: Active DreamferenceConfig, used for the model alias and host.
            vllm_host (str): Base URL of the running server.
            api_base (str): Chat-completions endpoint.
            model_name (str): Model ID as the server advertises it.
        """
        from urllib.parse import urlparse

        from dreamference.cli.model_deep_inspector import ModelDeepInspector
        from dreamference.hardware import get_speculative_draft_repo

        port = urlparse(api_base).port or DEFAULT_MODEL_PORT
        container = f"dreamference-vllm-{port}"

        running_cmd: list[str] = cls._container_config(container).get("Cmd", []) or []

        def render(title: str, rows: "dict[str, str]") -> None:
            if not rows:
                return
            out_console.print("")
            out_console.print(f"[bold yellow]{title}[/bold yellow]")
            width = max(len(k) for k in rows)
            for key, value in rows.items():
                out_console.print(f"   [cyan]{key + ':':<{width + 1}}[/cyan] {value}")

        render(
            "🧬 Quantization Map",
            ModelDeepInspector.quantization_map(
                config.model, get_speculative_draft_repo(config.model)
            ),
        )
        render(
            "🧠 KV Geometry",
            ModelDeepInspector.kv_geometry(
                config.model, container, cls._flag_value(running_cmd, "--kv-cache-dtype") or "auto"
            ),
        )
        render(
            "🎲 Sampling & Template Provenance",
            ModelDeepInspector.sampling_provenance(config.model, container, running_cmd),
        )
        render(
            "⚙️  Compile & Graph Coverage",
            ModelDeepInspector.graph_coverage(
                container, cls._flag_value(running_cmd, "--max-num-seqs")
            ),
        )

        cls._render_workload_acceptance(
            out_console,
            vllm_host,
            api_base,
            model_name,
            cls._flag_value(running_cmd, "--speculative-config"),
        )

    @classmethod
    def _render_workload_acceptance(
        cls, out_console, vllm_host: str, api_base: str, model_name: str, spec_raw: str | None
    ) -> None:
        """Render the acceptance per workload, which sends live probe requests.

        Args:
            out_console: Rich console to render into.
            vllm_host (str): Base URL of the running server.
            api_base (str): Chat-completions endpoint.
            model_name (str): Model ID as the server advertises it.
            spec_raw (str | None): The running value of `--speculative-config`, if any.
        """
        import json

        from dreamference.cli.model_deep_inspector import ModelDeepInspector

        out_console.print("")
        out_console.print("[bold yellow]📊 Acceptance by Workload[/bold yellow]")
        out_console.print("   [dim]sending probe requests per class...[/dim]")
        profile = ModelDeepInspector.profile_acceptance_by_workload(vllm_host, api_base, model_name)
        if not profile:
            out_console.print(
                "   [yellow]No speculative counters — is speculation enabled?[/yellow]"
            )
            return

        current_n = None
        if spec_raw:
            with contextlib.suppress(ValueError):
                current_n = json.loads(spec_raw).get("num_speculative_tokens")

        from rich.table import Table

        table = Table(show_header=True, header_style="bold magenta")
        table.add_column("Workload")
        table.add_column("Acceptance", justify="right")
        table.add_column("Tokens/step", justify="right")
        table.add_column("Slots >=50%", justify="right")
        table.add_column("Suggested n", justify="right")
        for row in profile:
            table.add_row(
                row["category"],
                f"{row['acceptance']:.1f}%",
                f"{row['tau']:.2f}",
                str(sum(1 for s in row["slots"] if s >= _SLOT_BUSY_FRACTION)),
                str(row["suggested_n"]),
            )
        out_console.print(table)

        suggestions = {row["category"]: row["suggested_n"] for row in profile}
        if current_n is not None and suggestions:
            spread = f"{min(suggestions.values())}-{max(suggestions.values())}"
            out_console.print(
                f"   [dim]Running n={current_n}. Per-workload optima span {spread}, so one value "
                f"is a compromise — tune it toward the traffic this box actually serves.[/dim]"
            )

    @classmethod
    def _run_correctness_canary(
        cls, session, api_base: str, model_name: str, headers: dict
    ) -> "dict[str, str]":
        """Checks that the served model still produces valid output, not merely fast output.

        Throughput without a correctness check is the wrong number to trust on this hardware. On
        SM121 a mismatched kernel does not raise — it emits garbage, which is why the codebase
        already carries an NVFP4 canary. That canary only fires for aliases containing "nvfp4", so
        the INT4 default has had no coverage at all, and quantized weights plus a nondeterministic
        Marlin reduction are exactly the combination worth a standing check.

        Three probes, each failing for a different reason: arithmetic catches numerically broken
        kernels, a compile check catches syntactically plausible mush, and a real tool call catches
        a parser mismatch — the last being the failure that would break agent use while ordinary
        chat still looked fine.

        Args:
            session: Requests session already configured for the endpoint.
            api_base (str): Chat-completions URL.
            model_name (str): Model ID as the server advertises it.
            headers (dict): Headers to send.

        Returns:
            dict[str, str]: One row per probe.
        """
        rows: dict[str, str] = {}

        def ask(prompt: str, tools=None, max_tokens: int = 256) -> dict | None:
            payload = {
                "model": model_name,
                "messages": [{"role": "user", "content": prompt}],
                "max_tokens": max_tokens,
                "temperature": 0,
                # These probe correctness, not reasoning: a model that thinks by default spent the
                # arithmetic probe's 16 tokens thinking and the canary read that as a wrong answer.
                "chat_template_kwargs": {"enable_thinking": False},
            }
            if tools:
                payload["tools"] = tools
                payload["tool_choice"] = "auto"
            try:
                response = session.post(api_base, json=payload, headers=headers, timeout=90)
                if response.status_code != _HTTP_OK:
                    return None
                return response.json()["choices"][0]["message"]
            except _PROBE_ERRORS:
                return None

        arithmetic = ask("What is 17 * 23? Reply with only the number.", max_tokens=16)
        if arithmetic is None:
            rows["Canary: arithmetic"] = "[red]unreachable[/red]"
        elif _SERVER_ERROR_MARKER in (arithmetic.get("content") or ""):
            rows["Canary: arithmetic"] = "[green]pass[/green] (17*23=391)"
        else:
            rows["Canary: arithmetic"] = (
                f"[red]FAIL[/red] — expected 391, got {(arithmetic.get('content') or '')[:40]!r}"
            )

        code = ask("Write a Python function add(a, b) returning their sum. Code only, no prose.")
        content = (code or {}).get("content") or ""
        snippet = content
        if _CODE_FENCE in snippet:
            # Strip one fenced block, which is how this model formats code.
            parts = snippet.split("```")
            if len(parts) >= _MIN_FENCE_PARTS:
                snippet = parts[1]
                if snippet.startswith("python"):
                    snippet = snippet[len("python") :]
        if code is None:
            rows["Canary: code"] = "[red]unreachable[/red]"
        else:
            try:
                compile(snippet, "<canary>", "exec")
                rows["Canary: code"] = "[green]pass[/green] (output parses as Python)"
            except SyntaxError as e:
                rows["Canary: code"] = f"[red]FAIL[/red] — output does not parse ({e.msg})"

        tools = [
            {
                "type": "function",
                "function": {
                    "name": "get_weather",
                    "description": "Get the current weather for a city.",
                    "parameters": {
                        "type": "object",
                        "properties": {"city": {"type": "string"}},
                        "required": ["city"],
                    },
                },
            }
        ]
        called = ask("What is the weather in Paris? Use the tool.", tools=tools, max_tokens=128)
        if called is None:
            rows["Canary: tool call"] = "[red]unreachable[/red]"
        elif called.get("tool_calls"):
            call = called["tool_calls"][0]["function"]
            rows["Canary: tool call"] = (
                f"[green]pass[/green] ({call.get('name')} {str(call.get('arguments'))[:40]})"
            )
        else:
            # The parser is the usual suspect: qwen3_xml reads the XML form, hermes the JSON one,
            # and the wrong choice yields prose describing a call it never makes.
            rows["Canary: tool call"] = (
                "[red]FAIL[/red] — no tool_calls returned; check --tool-call-parser"
            )

        return rows

    @classmethod
    def _engine_names(cls) -> "dict[str, str]":
        """Return the engines' names for people, by their names in the registry."""
        from dreamference.hardware.model_matrix_registry import (
            ENGINE_RAGON,
            ENGINE_SGLANG,
            ENGINE_VLLM,
        )

        return {
            ENGINE_RAGON: "ragon-serve (ragon-engine)",
            ENGINE_SGLANG: "SGLang",
            ENGINE_VLLM: "vLLM",
        }

    @classmethod
    def _server_engine(cls, model: str, requested: str | None, from_flag: bool) -> str | None:
        """Resolves the engine `server start` serves a model with, and says which it is.

        Args:
            model (str): The model to serve.
            requested (str | None): `--engine`, else the config's `server_engine`, else None.
            from_flag (bool): Whether `requested` came from `--engine` (for the message).

        Returns:
            str | None: The engine to pass on; None for the model's own default.

        Raises:
            SystemExit: When the model has no recipe for the requested engine.
        """
        from dreamference.hardware import ModelMatrixRegistry
        from dreamference.hardware.model_matrix_registry import (
            ENGINE_RAGON,
            ENGINE_SGLANG,
            ENGINE_VLLM,
        )

        engines = ModelMatrixRegistry.engines(model) or [ENGINE_VLLM]
        if requested and requested not in engines:
            where = "--engine" if from_flag else "server_engine in the config"
            print(
                f"❌ {model} cannot be served with {requested} ({where}); "
                f"its engines: {', '.join(engines)}."
            )
            raise SystemExit(2)
        chosen = requested or engines[0]
        names = cls._engine_names()
        others = [name for name in engines if name != chosen]
        line = f"⚙️  Engine: {names.get(chosen, chosen)}"
        if others:
            line += "; also: " + ", ".join(f"--engine {name}" for name in others)
        print(line)
        if (
            chosen == ENGINE_RAGON
            and ENGINE_SGLANG in others
            and ModelMatrixRegistry.get_launch_overrides(model, ENGINE_RAGON).get("vision") is False
        ):
            print("   ragon-serve reads no images; --engine sglang for image input.")
        return requested

    @classmethod
    def _engine_for_adapters(cls, model: str, engine: str | None, from_flag: bool) -> str | None:
        """Keeps installed LoRA adapters from being lost to an engine that cannot serve them.

        When the engine this start resolved is ragon-serve and an adapter is installed for the model:
        an engine build whose recipe lists the `lora-adapters` feature serves it, so ragon-serve
        starts; otherwise a start without `--engine` moves to SGLang and says why, and an explicit
        `--engine ragon` is refused. `--engine sglang` is always honoured.

        Args:
            model (str): The model to serve.
            engine (str | None): `_server_engine`'s answer (None: the model's own default).
            from_flag (bool): Whether the engine came from `--engine`.

        Returns:
            str | None: The engine to pass on.

        Raises:
            SystemExit: With 2, on `--engine ragon` while adapters are installed.
        """
        from dreamference.hardware import ModelMatrixRegistry
        from dreamference.hardware.model_matrix_registry import (
            ENGINE_FEATURE_ADAPTERS,
            ENGINE_RAGON,
            ENGINE_SGLANG,
        )
        from dreamference.vllm_server.adapter_serving import AdapterServing

        engines = ModelMatrixRegistry.engines(model)
        if (engine or (engines[0] if engines else None)) != ENGINE_RAGON:
            return engine
        adapters = AdapterServing.launch_adapters(model)
        if not adapters:
            return engine
        if ModelMatrixRegistry.engine_has_feature(model, ENGINE_RAGON, ENGINE_FEATURE_ADAPTERS):
            return engine
        names = ", ".join(str(entry["name"]) for entry in adapters)
        if from_flag:
            print(
                f"❌ --engine ragon cannot serve the installed adapters ({names}): ragon-serve has no "
                "adapter support in this engine build. Use --engine sglang, or remove them with "
                "`ragon-admin adapter remove`."
            )
            raise SystemExit(2)
        if ENGINE_SGLANG not in engines:
            return engine
        print(
            f"⚠️  Adapters need SGLang until ragon-serve serves them: this engine build has no "
            f"adapter feature, so serving with SGLang for {names}."
        )
        return ENGINE_SGLANG

    @classmethod
    def _may_fall_back(cls, model: str, engine: str | None, explicit: bool) -> bool:
        """Whether a failed start of the engine may be retried once with SGLang.

        Only the default engine does: a user who chose one (`--engine`, `DREAMFERENCE_SERVER_ENGINE`
        or `server_engine` in the config) gets the error. The unattended callers (Night Shift, the
        egress audit, SWE-bench, scripts/night_local_arm.sh) name the engine, so never fall back.

        Args:
            model (str): The model being served.
            engine (str | None): The engine `server start` resolved (None: the model's default).
            explicit (bool): Whether the user chose the engine.

        Returns:
            bool: True when the default engine is ragon-serve and SGLang serves the model too.
        """
        from dreamference.hardware import ModelMatrixRegistry
        from dreamference.hardware.gpu_platform import PLATFORM_STRIX_HALO_LINUX, current_platform
        from dreamference.hardware.model_matrix_registry import ENGINE_RAGON, ENGINE_SGLANG

        # SGLang's recipes and image are GB10-only.
        if explicit or current_platform() == PLATFORM_STRIX_HALO_LINUX:
            return False
        engines = ModelMatrixRegistry.engines(model)
        running = engine or (engines[0] if engines else None)
        return running == ENGINE_RAGON and ENGINE_SGLANG in engines

    @classmethod
    def _exit_unless_fall_back(
        cls, fall_back: bool, reason: str, model: str | None = None, engine: str | None = None
    ) -> str:
        """Ends `server start` with status 1 unless the default engine may hand over to SGLang.

        Args:
            fall_back (bool): `_may_fall_back`'s answer.
            reason (str): Why the load did not succeed.
            model (str | None): With `engine`, names SGLang in the error when set.
            engine (str | None): The engine that was started.

        Returns:
            str: The reason, when SGLang takes over.
        """
        if fall_back:
            return reason
        if model is not None:
            cls._suggest_engine_fallback(model, engine, "to start")
        raise SystemExit(1)

    @classmethod
    def _raise_unless_fall_back(
        cls, fall_back: bool, error: RuntimeError, model: str, engine: str | None
    ) -> str:
        """Re-raises a start error unless the default engine may hand over to SGLang.

        Args:
            fall_back (bool): `_may_fall_back`'s answer.
            error (RuntimeError): What `start_server` raised before the container ran.
            model (str): The model being served.
            engine (str | None): The engine that was started.

        Returns:
            str: The error's text, when SGLang takes over.
        """
        if isinstance(error, DockerUnavailableError):
            # SGLang runs in Docker too: handing over would stop and remove containers for nothing.
            raise error
        if not fall_back:
            cls._suggest_engine_fallback(model, engine, "to start")
            raise error
        return str(error)

    @classmethod
    def _fall_back_to_sglang(
        cls, reason: str, raw_argv: list[str], *, origin: LaunchOrigin
    ) -> None:
        """Start the fallback, which rechecks the failed launch before replacing it."""
        cls._refuse_on_an_advisor_machine()
        first_line = (reason.strip().splitlines() or ["no reason given"])[0][:200]
        print(
            f"⚠️  ragon-serve could not start ({first_line}); serving with SGLang instead. "
            "Pick the engine yourself with `--engine ragon` or `--engine sglang` "
            "(or `server_engine` in the config)."
        )
        cls.run_cli([*raw_argv, "--engine", "sglang"], fallback_origin=origin)

    @classmethod
    def _suggest_engine_fallback(cls, model: str, engine: str | None, what: str) -> None:
        """After a failed start check on ragon-serve, names SGLang, the fallback engine, to go back to.

        Never switches by itself: the user decides, with one flag or one config key.

        Args:
            model (str): The model being served.
            engine (str | None): The engine `server start` resolved (None: the model's default).
            what (str): What failed, for the message ("the NVFP4 canary", "to start", ...).
        """
        from dreamference.hardware import ModelMatrixRegistry
        from dreamference.hardware.model_matrix_registry import ENGINE_RAGON, ENGINE_SGLANG

        engines = ModelMatrixRegistry.engines(model)
        running = engine or (engines[0] if engines else None)
        if running != ENGINE_RAGON or ENGINE_SGLANG not in engines:
            return
        print(
            f"💡 ragon-serve failed {what}. SGLang serves the same model:\n"
            "     ragon-admin server stop && ragon-admin server start --engine sglang\n"
            '   To stay on it, set server_engine = "sglang" in ~/.config/dreamference/config.toml '
            '(or DREAMFERENCE_SERVER_ENGINE), and remove server_engine = "ragon" if it is there. '
            "Please report the failure with `docker logs dreamference-vllm-<port>`."
        )

    @classmethod
    def _run_tool_call_canary(
        cls, vllm_mgr, requested_model: str | None, engine: str | None = None
    ) -> bool | None:
        """Check that the served model returns a well-formed tool call through `ragon`'s own API path.

        The request is a streamed `/v1/responses` one (ToolCallCanary). A failure is a warning naming the parser
        or template likely at fault; it does not stop the start, since the server is up and the chat
        UI needs no tools (specs/DREAMFERENCE_MODELS.md §2.1).

        Args:
            vllm_mgr: The server manager; its `host` and `get_models()` are used.
            requested_model (Optional[str]): The model `server start` was asked for, preferred when the
                served id maps to more than one registry entry.
            engine (str | None): The engine `server start` resolved (None: the model's default); a
                failure on ragon-serve names SGLang to go back to.

        Returns:
            Optional[bool]: Whether the call was well formed; None when no model was reported.
        """
        from dreamference.hardware import model_key_for_served_id
        from dreamference.vllm_server.tool_call_canary import (
            TOOL_CALL_CANARY_TIMEOUT_S,
            ToolCallCanary,
        )

        models = vllm_mgr.get_models()
        if not models:
            print("⚠️  Tool-call check skipped: the server reported no model.")
            return None
        print(
            f"🧪 Checking a tool call through /v1/responses (at most {TOOL_CALL_CANARY_TIMEOUT_S:.0f} s)..."
        )
        # The server is asked which model it serves, never the configuration.
        model_key = model_key_for_served_id(models[0], requested_model)
        options = vllm_mgr.startup_request_options()
        passed, line = ToolCallCanary.run(
            vllm_mgr.host, models[0], model_key, engine=engine, request_options=options
        )
        if passed:
            print(f"✅ Tool call well formed: {line}")
        else:
            print(f"⚠️  Tool-call check failed: {line}.")
            print(
                "   The server is up, but ragon's sessions will not get tool calls until this is fixed."
            )
            cls._suggest_engine_fallback(
                model_key or requested_model or "", engine, "the tool-call check"
            )
        return passed

    @classmethod
    def _read_kv_pool_facts(cls, container: str, max_model_len: str | None) -> "dict[str, str]":
        """Reports the KV pool the engine actually built and what it implies for concurrency.

        vLLM prints both numbers once during startup and never again, and they are the two that
        answer "can I raise the context length or serve more streams?" — which on this hardware is
        the question behind every recipe change, because the arena is sized against a host that
        freezes rather than OOMs when it is wrong.

        Args:
            container (str): Running container name, whose startup log carries the figures.
            max_model_len (Optional[str]): Configured context length, used to sanity-check the pool.

        Returns:
            dict[str, str]: Display-ready rows; empty if the log no longer holds the startup lines.
        """
        import re
        import subprocess

        try:
            logs = subprocess.run(
                ["docker", "logs", container], capture_output=True, text=True, timeout=30
            )
        except (subprocess.SubprocessError, OSError):
            return {}

        blob = (logs.stdout or "") + (logs.stderr or "")
        rows: dict[str, str] = {}

        pool = re.search(r"GPU KV cache size:\s*([\d,]+)\s*tokens", blob)
        if pool:
            tokens = int(pool.group(1).replace(",", ""))
            detail = f"{tokens:,} tokens"
            if max_model_len and max_model_len.isdigit():
                detail += f"  ({tokens / int(max_model_len):.2f} x max-model-len)"
            rows["KV Pool"] = detail

        concurrency = re.search(
            r"Maximum concurrency for ([\d,]+) tokens per request:\s*([\d.]+)x", blob
        )
        if concurrency:
            rows["Max Concurrency"] = (
                f"{concurrency.group(2)}x at {concurrency.group(1)} tokens/request"
            )

        # SGLang's idle check is a warning on our launches (SGLangLaunchBuilder.container_env), so
        # what it found is shown here: per pool, the total less everything it could account for.
        reports = re.findall(r"pool memory leak detected! ((?:\[[\w-]+\] total=.*\n?)+)", blob)
        lost = []
        for name, total, parts in re.findall(
            r"\[([\w-]+)\] total=(\d+)((?:, \w+=\d+)+)", reports[-1] if reports else ""
        ):
            missing = int(total) - sum(int(n) for n in re.findall(r"=(\d+)", parts))
            if missing:
                lost.append(f"{name}: {missing:,} of {int(total):,} lost")
        if lost:
            rows["KV Pool Leak"] = "; ".join(lost)

        return rows

    @classmethod
    def _container_drift(
        cls,
        model: str,
        engine: "str | None",
        running_engine: str,
        running_env: "list[str] | None",
        other_image: str,
        rows: "dict[str, str]",
    ) -> str:
        """Add what a container keeps from its creation and the recipe names differently.

        A container keeps the image and the environment it was created with: an update changes them
        only when `server start` makes a new one. That start needs the memory the old server holds.

        Args:
            model (str): The model whose recipe is compared.
            engine (str | None): The engine of that recipe.
            running_engine (str): The engine the container runs.
            running_env (list[str] | None): Its environment, compared for SGLang only.
            other_image (str): Its image when that is not the recipe's, else empty.
            rows (dict[str, str]): The drift rows, added to in place.

        Returns:
            str: What to run, to end the summary line; empty when nothing was added.
        """
        from dreamference.vllm_server.sglang_launch_builder import (
            SGLANG_ENGINE,
            SGLangLaunchBuilder,
        )

        found = len(rows)
        if other_image:
            rows["  drift Image"] = (
                f"running={other_image}  recipe={cls._recipe_image(model, engine)}"
            )
        if running_env and running_engine == SGLANG_ENGINE:
            env = dict(entry.partition("=")[::2] for entry in running_env)
            for name, value in SGLangLaunchBuilder.container_env().items():
                if env.get(name) != value:
                    rows[f"  drift {name}"] = f"running={env.get(name, 'absent')}  recipe={value}"
        if len(rows) == found:
            return ""
        what = "run the recipe's image" if other_image else "apply the recipe's environment"
        option = " --engine sglang" if running_engine == SGLANG_ENGINE else ""
        return f"; to {what}: `ragon-admin server stop && ragon-admin server start{option}`"

    @classmethod
    def _detect_recipe_drift(
        cls,
        model: str,
        port: int,
        running_cmd: "list[str]",
        running_env: "list[str] | None" = None,
        running_image: str = "",
    ) -> "dict[str, str]":
        """Compares the flags the server is running against the ones its recipe would generate now.

        The registry is meant to be the source of truth for launch flags, but several layers sit
        between it and the process — CLI arguments, config defaults, and the launcher's own
        fallbacks — and each of them can quietly win. That is not hypothetical: a config-level
        `kv_cache_dtype` default overrode the recipe's value and the engine refused to start, and
        the mismatch was only visible by reading a failed container's log. Comparing the two here
        turns that class of problem into one line.

        Args:
            model (str): Model whose recipe defines the expected flags.
            port (int): Port the running server uses, so the rebuilt command matches.
            running_cmd (list[str]): The container's actual argv.
            running_env (list[str] | None): The container's environment as `NAME=value`, compared
                for SGLang only; None or empty when it was not read, which is no drift.
            running_image (str): The image reference the container was created from; empty when it
                was not read, which is no drift.

        Returns:
            dict[str, str]: One row per differing setting, or a single row confirming they agree.
        """

        def parse(argv: "list[str]") -> "dict[str, str]":
            flags: dict[str, str] = {}
            i = 0
            while i < len(argv):
                token = argv[i]
                key, joined, value = token.partition("=")
                if token.startswith("--") and joined:
                    flags[key] = value
                elif token.startswith("--"):
                    if i + 1 < len(argv) and not argv[i + 1].startswith("--"):
                        flags[token] = argv[i + 1]
                        i += 2
                        continue
                    flags[token] = "(set)"
                i += 1
            return flags

        # A server behind the model gate listens on loopback; rebuilt the same way, so the gate's
        # host and port, and the adapters only a gated launch serves, are not reported as drift.
        # Against the recipe of the engine that runs, which may be one other than the model's default.
        from dreamference.hardware import ModelMatrixRegistry
        from dreamference.vllm_server.model_gate import ENGINE_BIND_ADDRESS
        from dreamference.vllm_server.ragon_serve_launch_builder import RAGON_SERVE_PROGRAM

        running_engine = cls._engine_of(running_cmd)
        engine = running_engine if running_engine in ModelMatrixRegistry.engines(model) else None
        try:
            expected_full = VLLMServerManager().build_launch_command(
                model=model, port=port, gate=ENGINE_BIND_ADDRESS in running_cmd, engine=engine
            )
        except Exception:  # noqa: BLE001
            return {}

        # Keep only the server's own arguments: from the first flag after the engine's entry
        # point, `serve <model>` for vLLM, `python3 -m sglang.launch_server` for SGLang and
        # `ragon-serve` for ragon-engine.
        def server_args(argv: "list[str]") -> "list[str]":
            for entry in (RAGON_SERVE_PROGRAM, "serve", "sglang.launch_server"):
                if entry in argv:
                    argv = argv[argv.index(entry) + 1 :]
                    break
            flags_at = next(
                (i for i, token in enumerate(argv) if token.startswith("--")), len(argv)
            )
            return argv[flags_at:]

        # The expected command also carries docker's own flags before the image; an entry point
        # must be present to know where the server's begin.
        if not any(
            entry in expected_full
            for entry in (RAGON_SERVE_PROGRAM, "serve", "sglang.launch_server")
        ):
            return {}
        expected_argv = server_args(expected_full)
        running_argv = server_args(running_cmd)

        expected = parse(expected_argv)
        actual = parse(running_argv)

        rows: dict[str, str] = {}
        for key in sorted(set(expected) | set(actual)):
            want = expected.get(key)
            have = actual.get(key)
            if want != have:
                rows[f"  drift {key}"] = f"running={have or 'absent'}  recipe={want or 'absent'}"

        image = "" if running_image in expected_full else running_image
        remedy = cls._container_drift(model, engine, running_engine, running_env, image, rows)

        if not rows:
            return {"Recipe Match": "Running flags match the registry recipe"}
        return {
            "Recipe Match": f"[yellow]{len(rows)} setting(s) differ from the recipe{remedy}[/yellow]",
            **rows,
        }

    @classmethod
    def _engine_of(cls, cmd: list[str]) -> str:
        """Return the registry's name of the engine a container's command line starts.

        Args:
            cmd (list[str]): The container's command line.

        Returns:
            str: The engine; vLLM when the command names neither of the other two.
        """
        from dreamference.hardware.model_matrix_registry import (
            ENGINE_RAGON,
            ENGINE_SGLANG,
            ENGINE_VLLM,
        )
        from dreamference.vllm_server.ragon_serve_launch_builder import RAGON_SERVE_PROGRAM
        from dreamference.vllm_server.sglang_launch_builder import SGLANG_ENTRY_POINT

        if RAGON_SERVE_PROGRAM in cmd:
            return ENGINE_RAGON
        return ENGINE_SGLANG if SGLANG_ENTRY_POINT in cmd else ENGINE_VLLM

    @classmethod
    def _engine_fact(cls, inspected: "dict[str, Any]") -> str:
        """Return the `Engine` fact of `main-model inspect` and `status`.

        Args:
            inspected (dict[str, Any]): The running container's `Config` block.

        Returns:
            str: ragon-serve with its engine commit, another engine with its image, or that no
            running container could be read.
        """
        from dreamference.vllm_server.ragon_serve_launch_builder import RagonServeLaunchBuilder

        cmd: list[str] = inspected.get("Cmd") or []
        if not cmd:
            return "unknown (no running container of this server to read)"
        image: str = inspected.get("Image") or ""
        ragon_args = RagonServeLaunchBuilder.server_args_of(cmd)
        if ragon_args is not None:
            labels: dict[str, str] = inspected.get("Labels") or {}
            return RagonServeLaunchBuilder.facts(image, labels, ragon_args)["Engine"]
        return f"{cls._engine_names()[cls._engine_of(cmd)]} ({image or 'unknown image'})"

    @classmethod
    def _container_config(cls, container: str) -> "dict[str, Any]":
        """Return the `Config` block of `docker inspect`, empty when it cannot be read.

        Args:
            container (str): The container's name.

        Returns:
            dict[str, Any]: The block; empty when the container is not running.
        """
        import json
        import subprocess

        try:
            insp = subprocess.run(
                ["docker", "inspect", container], capture_output=True, text=True, timeout=15
            )
            if insp.returncode == 0:
                data = json.loads(insp.stdout)
                # An exited container keeps its name and its config, but serves nothing.
                if data and data[0].get("State", {}).get("Running", True):
                    return data[0].get("Config", {})
        except (subprocess.SubprocessError, OSError, ValueError):
            pass
        return {}

    @classmethod
    def _flag_value(cls, cmd: list[str], name: str) -> str | None:
        """Return the value following `name` on a container's actual command line, if present.

        Args:
            cmd (list[str]): The container's command line.
            name (str): The flag.

        Returns:
            str | None: The value; None when the flag or its value is missing.
        """
        if name in cmd:
            i = cmd.index(name)
            if i + 1 < len(cmd):
                return cmd[i + 1]
        return None

    @staticmethod
    def _recipe_image(model: str, engine: str | None) -> str:
        """Return the image the model's recipe for this engine starts."""
        from dreamference.hardware import ModelMatrixRegistry

        recipe = ModelMatrixRegistry.get_launch_overrides(model, engine)
        return recipe.get("docker_image") or DEFAULT_VLLM_IMAGE

    @classmethod
    def _image_fact(cls, image: str) -> str:
        """Return the `Image` fact: the image and the vLLM version inside it.

        Args:
            image (str): The container's image; empty when it is not running.

        Returns:
            str: The fact, formatted for display.
        """
        if not image:
            return "Unknown (container not running)"
        version = VLLMServerManager().detect_image_vllm_version(image)
        version_str = f" (vLLM {version[0]}.{version[1]})" if version else ""
        return f"{image}{version_str}"

    @classmethod
    def _prefix_caching_fact(cls, cmd: list[str]) -> str:
        """Return the `Prefix Caching` fact.

        Args:
            cmd (list[str]): The container's command line.

        Returns:
            str: The fact, formatted for display.
        """
        if _ARG_NO_ENABLE_PREFIX_CACHING in cmd:
            return "Off (recipe)"
        if _ARG_ENABLE_PREFIX_CACHING in cmd:
            return "On"
        return "vLLM default"

    @classmethod
    def _speculative_fact(cls, spec_raw: str | None) -> str:
        """Return the `Speculative` fact.

        Args:
            spec_raw (str | None): The value of `--speculative-config`, if the flag is there.

        Returns:
            str: The fact, formatted for display.
        """
        import json

        if not spec_raw:
            return "Disabled"
        try:
            spec = json.loads(spec_raw)
        except ValueError:
            return spec_raw
        drafter = spec.get("model") or "self (in-checkpoint head)"
        return (
            f"{spec.get('method', '?')} n={spec.get('num_speculative_tokens', '?')} via {drafter}"
        )

    @classmethod
    def _compile_cache_fact(cls) -> str:
        """Return the `Compile Cache` fact.

        A cold compile is 8-12 minutes, so whether the cache survived the last restart is worth
        knowing before deciding a slow startup is a problem.

        Returns:
            str: The fact, formatted for display.
        """
        try:
            from dreamference.vllm_server.vllm_server_manager import VLLM_CACHE_HOME

            compiled = VLLM_CACHE_HOME / "torch_compile_cache"
            if compiled.is_dir() and any(compiled.iterdir()):
                return f"Warm ({sum(1 for _ in compiled.iterdir())} graph(s))"
            return "Cold — next start recompiles (8-12 min)"
        except OSError:
            return "Unknown"

    @classmethod
    def _collect_engine_facts(cls, port: int, vllm_host: str, model_alias: str) -> "dict[str, str]":
        """Reports what the running vLLM engine actually chose, rather than which features are absent.

        Read from the container's own launch command and the server's /metrics, not inferred from
        the image name or from environment variables nothing sets. The previous version of this
        panel asked a fixed checklist — FlashAttention-3, FlashInfer, TensorRT-LLM — and answered
        "No" to all of it while the server was running FlashAttention with DFlash speculation. Every
        one of those answers was either unanswerable (FA3 was probed with `pip show flash-attn`,
        but vLLM vendors its own `vllm_flash_attn`), or a deliberate choice reported as a missing
        feature (FlashInfer is "No" because this model picked a different backend), or a flag vLLM
        does not accept (`--backend tensorrt-llm`).

        Args:
            port (int): Port the server is listening on, used to find its container.
            vllm_host (str): Base URL of the server, used to read /metrics.
            model_alias (str): Configured model, used to rebuild the recipe for drift detection.

        Returns:
            dict[str, str]: Ordered label -> value pairs, already formatted for display. Anything
                that could not be determined is reported as such rather than as "No".
        """
        facts: dict[str, str] = {}
        container = f"dreamference-vllm-{port}"
        inspected = cls._container_config(container)
        cmd: list[str] = inspected.get("Cmd", []) or []
        image: str = inspected.get("Image", "") or ""
        labels: dict[str, str] = inspected.get("Labels") or {}

        from dreamference.vllm_server.ragon_serve_launch_builder import RagonServeLaunchBuilder

        ragon_args = RagonServeLaunchBuilder.server_args_of(cmd)
        if ragon_args is not None:
            # ragon-serve: none of vLLM's knobs below exist; its own are few.
            facts.update(RagonServeLaunchBuilder.facts(image, labels, ragon_args))
            served_key = cls._served_key(vllm_host, model_alias)
            facts.update(cls._detect_recipe_drift(served_key, port, cmd, None, image))
            return facts

        facts["Image"] = cls._image_fact(image)
        facts["Engine"] = cls._engine_fact(inspected)
        facts["Attention"] = cls._flag_value(cmd, "--attention-backend") or "vLLM default"
        facts["MoE Backend"] = cls._flag_value(cmd, "--moe-backend") or "vLLM default"
        facts["Quantization"] = cls._flag_value(cmd, "--quantization") or "from checkpoint config"
        facts["KV Cache Dtype"] = cls._flag_value(cmd, "--kv-cache-dtype") or "auto"
        facts["Max Model Len"] = cls._flag_value(cmd, "--max-model-len") or "Unknown"

        facts["Prefix Caching"] = cls._prefix_caching_fact(cmd)
        facts["Speculative"] = cls._speculative_fact(cls._flag_value(cmd, "--speculative-config"))

        # Acceptance is deliberately NOT reported here. vLLM's counters are cumulative from server
        # start, so a single figure blends every workload the server has ever seen — the same box
        # read 86% across code requests and 26% once a prose benchmark was included, and neither
        # number describes anything you can act on. It is measured per prompt instead, as a delta
        # around each request in the sample table below, where the workload is known.
        facts.update(cls._read_kv_pool_facts(container, facts.get("Max Model Len")))

        load_format = cls._flag_value(cmd, "--load-format")
        facts["Tensorizer"] = "Active" if load_format == _ARG_TENSORIZER else "Not used"

        facts["Compile Cache"] = cls._compile_cache_fact()

        if cmd:
            # Against the recipe of the model actually running, not the configured one: `server
            # start --model` may serve another, and comparing an SGLang server with a vLLM recipe
            # reported every flag as drift.
            facts.update(
                cls._detect_recipe_drift(
                    cls._served_key(vllm_host, model_alias), port, cmd, inspected.get("Env"), image
                )
            )

        return facts

    @classmethod
    def _served_key(cls, vllm_host: str, model_alias: str) -> str:
        """The registry key of the model the server at `vllm_host` serves, else `model_alias`.

        Args:
            vllm_host (str): Base URL of the server.
            model_alias (str): Configured model, the answer when the server does not say.

        Returns:
            str: The served model's registry key.
        """
        try:
            import requests

            served = requests.get(f"{vllm_host}/v1/models", timeout=5).json()["data"][0]["id"]
            return model_key_for_served_id(served, preferred=model_alias) or model_alias
        except _PROBE_ERRORS:
            return model_alias

    @classmethod
    def _run_google(cls, command: str | None) -> None:
        """Runs `ragon-admin google start|stop|status` and exits.

        Args:
            command (str | None): The subcommand.
        """
        actions = {
            "start": cls._google_start,
            "stop": cls._google_stop,
            "status": cls._google_status,
        }
        action = actions.get(command or "")
        if action is None:
            print("usage: ragon-admin google {start,stop,status}")
            sys.exit(2)
        sys.exit(action())

    @classmethod
    def _remote_hooks(cls, args: argparse.Namespace) -> int:
        """`ragon-admin remote hooks on|off|status` (the KakaoTalk/WeChat spec §4).

        Args:
            args (argparse.Namespace): The parsed arguments.

        Returns:
            int: The exit code; 2 without a subcommand.
        """
        from dreamference.remote.remote_hooks import RemoteHooks

        actions = {
            "on": lambda: RemoteHooks.on(name=args.name, staging=args.staging),
            "off": RemoteHooks.off,
            "status": RemoteHooks.status,
        }
        action = actions.get(getattr(args, "hooks_command", None) or "")
        if action is None:
            print("usage: ragon-admin remote hooks {on [--name N] [--staging],off,status}")
            return 2
        return action()

    @classmethod
    def _web_public(cls, args: argparse.Namespace) -> int:
        """`ragon-admin web public …` (PUBLIC_WEB PW-53).

        Args:
            args (argparse.Namespace): The parsed arguments.

        Returns:
            int: The exit code; 2 without a subcommand.
        """
        from dreamference.remote.remote_public_setup import RemotePublicSetup
        from dreamference.remote.remote_public_web_admin import PublicWebAdmin
        from dreamference.remote.remote_public_web_enable import PublicWebEnable
        from dreamference.remote.remote_public_web_name import PublicWebName
        from dreamference.remote.remote_public_web_switch import PublicWebSwitch

        actions = {
            "setup": lambda: RemotePublicSetup.setup(
                args.name, args.box, args.ssh, box_log=not args.no_box_log, yes=args.yes
            ),
            "remove": lambda: RemotePublicSetup.remove(yes=args.yes, box_gone=args.box_gone),
            "enable": lambda: PublicWebEnable().enable(args.name, staging=args.staging),
            "disable": lambda: PublicWebSwitch().disable(forget=args.forget),
            "status": lambda: PublicWebAdmin().status(),
            "log": lambda: PublicWebAdmin().log(failures=args.failures, lines=args.lines),
            "renew": lambda: PublicWebAdmin().renew(),
            "schedule-renewal": lambda: PublicWebAdmin().schedule(),
            "deny": lambda: PublicWebAdmin().deny(args.user),
            "allow": lambda: PublicWebAdmin().allow(args.user),
            "unlock": lambda: PublicWebAdmin().unlock(args.user),
            _ARG_NAME: lambda: PublicWebName.run(
                args.name_command,
                getattr(args, "name", None),
                getattr(args, "address", None),
                args.service,
            ),
        }
        action = actions.get(getattr(args, "public_command", None) or "")
        if action is None:
            print(f"usage: ragon-admin web public {{{','.join(actions)}}}")
            return 2
        return action()

    @classmethod
    def _remote_certificate(cls, args: argparse.Namespace) -> int:
        """`ragon-admin remote certificate issue|renew|off` (REMOTE_ACCESS §15).

        Args:
            args (argparse.Namespace): The parsed arguments.

        Returns:
            int: The exit code; 2 without a subcommand.
        """
        from dreamference.remote.remote_access import RemoteAccess

        actions = {
            "issue": lambda: RemoteAccess.certificate_issue(staging=args.staging),
            "renew": RemoteAccess.certificate_renew,
            "off": RemoteAccess.certificate_off,
            "relay": lambda: RemoteAccess.certificate_relay(staging=args.staging, name=args.name),
            "relay-off": RemoteAccess.certificate_relay_off,
        }
        action = actions.get(getattr(args, "certificate_command", None) or "")
        if action is None:
            print(
                "usage: ragon-admin remote certificate "
                "{issue [--staging],renew,off,relay [--staging] [--name N],relay-off}"
            )
            return 2
        return action()

    @classmethod
    def _is_airgapped(cls) -> bool:
        """Whether this node is air-gapped, as the Admin runner decides it.

        Returns:
            bool: True at any level but `off`, also when the level cannot be read.
        """
        from dreamference.config.airgapped_resolver import AIRGAPPED_OFF
        from dreamference.node.node_job import NodeJob

        return NodeJob.node_airgap_level() != AIRGAPPED_OFF

    @classmethod
    def _run_images(cls, args: argparse.Namespace, config: DreamferenceConfig) -> int:
        """Runs `ragon-admin images start|stop|status|renew` (specs/DREAMFERENCE_RAGON_ASK.md §6).

        Args:
            args (argparse.Namespace): The parsed arguments.
            config (DreamferenceConfig): Where the model server is, for the vision re-rank.

        Returns:
            int: The exit code.
        """
        from dreamference.chat.image_search_sidecar import (
            IMAGE_SEARCH_HOST_PORT,
            ImageSearchSidecar,
        )

        if args.images_command == _ARG_START:
            if cls._is_airgapped():
                print(
                    "❌ Image search did not start: this node is air-gapped, or its air-gap level "
                    "could not be read. Image search downloads from the internet. `ragon airgapped` "
                    "shows the level; `ragon airgapped default off` lifts it."
                )
                return 1
            if not ImageSearchSidecar.start(
                config.vllm_host, config.model, siglip=not args.no_siglip
            ):
                print(f"❌ Image search did not start. {ImageSearchSidecar.problem}")
                return 1
            print(f"✅ Image search is running on http://127.0.0.1:{IMAGE_SEARCH_HOST_PORT}")
            if ImageSearchSidecar.problem:
                print(f"⚠️  {ImageSearchSidecar.problem}")
            print(
                "💡 New ragon sessions on this machine get the image_search tool; it needs SearXNG "
                "(`ragon-admin searxng start`) and the model server."
            )
            return 0
        if args.images_command in (_ARG_STOP, _ARG_RENEW):
            stop = args.images_command == _ARG_STOP
            return 0 if (ImageSearchSidecar.stop() if stop else cls._renew_siglip()) else 1
        if args.images_command == _ARG_STATUS:
            for line in ImageSearchSidecar.status_lines():
                print(line)
            return 0
        print("usage: ragon-admin images {start,stop,status,renew,mcp}")
        return 2

    @classmethod
    def _renew_siglip(cls) -> bool:
        """Runs `ragon-admin images renew`, silent when there is nothing to replace.

        Returns:
            bool: False if an older container could not be replaced.
        """
        from dreamference.chat.image_search_sidecar import ImageSearchSidecar

        renewed = ImageSearchSidecar.renew_siglip()
        if renewed:
            print("✅ The SigLIP pre-filter was replaced: it no longer sends usage statistics.")
        elif renewed is False:
            print(f"❌ {ImageSearchSidecar.problem}")
        return renewed is not False

    @classmethod
    def _run_voice(cls, command: str | None) -> int:
        """Runs `ragon-admin voice start|stop|status` (specs/DREAMFERENCE_RAGON_ASK.md §7).

        Args:
            command (Optional[str]): The subcommand.

        Returns:
            int: The exit code.
        """
        from dreamference.chat.speech_sidecar import STT_HOST_PORT, SpeechSidecar

        if command == _ARG_START:
            if not SpeechSidecar.start():
                print(f"❌ Speech-to-text did not start. {SpeechSidecar.problem}")
                return 1
            print(f"✅ Speech-to-text is running on http://127.0.0.1:{STT_HOST_PORT}")
            print("💡 The microphone button in the app and in `ragon web` on this machine uses it.")
            return 0
        if command == _ARG_STOP:
            return 0 if SpeechSidecar.stop() else 1
        if command == _ARG_STATUS:
            for line in SpeechSidecar.status_lines():
                print(line)
            return 0
        print("usage: ragon-admin voice {start,stop,status}")
        return 2

    @classmethod
    def _google_start(cls) -> int:
        """Starts the Google service (specs/DREAMFERENCE_RAGON_APPS.md §5.1).

        Returns:
            int: The exit code.
        """
        from dreamference.chat.google_service import GOOGLE_HOST_PORT, GoogleService

        if not GoogleService.start():
            print(f"❌ The Google service did not start. {GoogleService.problem}")
            return 1
        print(f"✅ The Google service is running on http://127.0.0.1:{GOOGLE_HOST_PORT}")
        print("💡 Connect accounts with /apps in ragon.")
        return 0

    @classmethod
    def _google_stop(cls) -> int:
        """Removes the Google service container; connected accounts stay stored.

        Returns:
            int: The exit code.
        """
        from dreamference.chat.google_service import GoogleService

        return 0 if GoogleService.stop() else 1

    @classmethod
    def _google_status(cls) -> int:
        """Prints the container's state and each account's granted apps.

        Returns:
            int: The exit code.
        """
        from dreamference.chat.gmail_client import GmailClient
        from dreamference.chat.google_service import GoogleService

        print(f"Container: {GoogleService.state() or 'absent'}")
        answer = GmailClient.status()
        for account in answer.get("accounts") or []:
            scopes = ", ".join(
                scope.rstrip("/").rsplit("/", 1)[-1] for scope in account.get("scopes", [])
            )
            print(f"  {account.get('email')}: {scopes}")
        if answer.get("accounts") is None and answer.get("email"):
            # A service older than Drive and Calendar names its accounts in `email` only.
            for address in str(answer["email"]).split(","):
                print(f"  {address.strip()}: mail.google.com")
            print(
                "⚠️  The running service predates Drive and Calendar. Update it: ragon-admin google start"
            )
        if answer.get("error"):
            print(f"⚠️  {answer['error']}")
        return 0

    @classmethod
    def handle_night_every(cls, args: argparse.Namespace) -> int:
        """`ragon-admin night every add|list|drop`: Night Shift's repeating tasks (night_shift_recurring.py).

        Args:
            args: The parsed command line.

        Returns:
            The exit code: 0 when it did what was asked.
        """
        import json
        from pathlib import Path

        from dreamference.night_shift import (
            NightShiftAutomations,
            NightShiftQueue,
            NightShiftRecurring,
            NightShiftScheduler,
        )

        night_dir = NightShiftQueue.night_dir()
        codex_home = NightShiftAutomations.codex_home(night_dir)
        use_auto = NightShiftScheduler._uses_automations()
        match args.night_every_command:
            case "add":
                cadence, value = next(
                    (
                        (name, getattr(args, name))
                        for name in ("weekly", "days", "every", "monthly")
                        if getattr(args, name) is not None
                    ),
                    ("daily", None),
                )
                best_of = getattr(args, "best_of", None)
                try:
                    template = (
                        NightShiftAutomations.add_template(
                            codex_home,
                            Path.cwd(),
                            " ".join(args.task),
                            cadence,
                            value,
                            args.test,
                            best_of,
                        )
                        if use_auto
                        else NightShiftRecurring.add(
                            night_dir, Path.cwd(), " ".join(args.task), cadence, value, args.test
                        )
                    )
                except (OSError, ValueError) as error:
                    print(f"❌ {error}")
                    return 1
                when = NightShiftRecurring.describe(template)
                print(
                    f"✅ Repeating task {template['id']}, {when}, in {Path.cwd()}: queued each night when due."
                )
                return 0
            case "list":
                items = (
                    NightShiftAutomations.list_templates(codex_home)
                    if use_auto
                    else NightShiftRecurring.templates(night_dir)
                )
                for template in items:
                    print(json.dumps(template))
                return 0
            case "drop":
                dropped = (
                    NightShiftAutomations.drop_template(codex_home, args.id)
                    if use_auto
                    else NightShiftRecurring.drop(night_dir, args.id)
                )
                if dropped:
                    print(f"✅ Repeating task {args.id} dropped; what it already queued stays.")
                    return 0
                print(f"❌ No repeating task {args.id}.")
                return 1
        print("usage: ragon-admin night every {add,list,drop}")
        return 2

    @classmethod
    def handle_night_migrate(cls, undo: bool, *, from_update: bool = False) -> int:
        """`ragon-admin night migrate [--undo]`: migrate Night Shift timer and templates (§4.8).

        Args:
            undo: Restore templates and timer and pause night automations when True.
            from_update: Run the one-time migration used by the Linux updater.

        Returns:
            int: 0 on success (including deferred retry while `runner.lock` is held), 1 on failure.
        """
        from dreamference.night_shift import NightShiftMigrate

        return NightShiftMigrate.run_command(undo=undo, from_update=from_update)

    @classmethod
    def handle_night_autofill(cls, dry_run: bool, maximum: int | None) -> int:
        """`ragon-admin night autofill [--dry-run] [--max N]`: queue the night's self-made tasks now.

        Args:
            dry_run: Say what would be queued and queue nothing.
            maximum: The most tasks (1 to 5), or None for `[night] autofill_max`.

        Returns:
            The exit code: 0 when it ran, 1 when ragon is not built.
        """
        from datetime import date

        from dreamference.night_shift import NightShiftAutofill, NightShiftQueue, NightShiftSettings
        from dreamference.runner.codex_installer import CodexInstaller

        settings = NightShiftSettings()
        ragon_bin = os.environ.get("RAGON_NIGHT_RAGON_BIN") or CodexInstaller.get_codex_executable()
        if not ragon_bin:
            print("❌ ragon is not built: run `ragon-admin codex build` first.")
            return 1
        lines = NightShiftAutofill.fill(
            NightShiftQueue.night_dir(),
            NightShiftAutofill.repo_for(settings.autofill_repo),
            ragon_bin,
            date.today(),
            maximum or settings.autofill_max,
            dry_run=dry_run,
        )
        for line in lines:
            print(f"🌙 {line}")
        return 0

    @classmethod
    def handle_night_archive(cls, weeks: int) -> int:
        """`ragon-admin night archive [--weeks N]`: old runs moved to `night/archive/` (night_shift_archive.py).

        Args:
            weeks: How old a run must be, in weeks.

        Returns:
            The exit code: 0 when the archive ran, 1 when a run held the queue or `weeks` was refused.
        """
        from dreamference.night_shift import NightShiftArchive, NightShiftQueue

        night_dir = NightShiftQueue.night_dir()
        try:
            outcome = NightShiftArchive.archive(night_dir, weeks)
        except ValueError as error:
            print(f"❌ {error}")
            return 1
        if outcome is None:
            holder = NightShiftQueue.runner_holder(night_dir) or "a run"
            print(
                f"❌ {holder[0].upper()}{holder[1:]} is working through the queue: archive once it ends."
            )
            return 1
        where = NightShiftArchive.archive_dir(night_dir)
        print(
            f"✅ Moved {len(outcome.tasks)} finished runs older than {weeks} weeks, {outcome.logs} log files "
            f"and {outcome.reports} reports to {where}; the branches stay in their repositories."
        )
        if outcome.skipped:
            print(
                f"⚠️  {len(outcome.skipped)} files stayed: the archive already holds a file of the same name."
            )
        return 0

    @classmethod
    def handle_gate_pause(cls, vllm_host: str, duration: str | None) -> int:
        """Handle `ragon-admin night pause [--for DURATION]` and `night resume`.

        While paused, the model gate lets every request through although a SWE-bench run holds it;
        the run then waits for
        other requests before starting an instance, as it did before the gate, and records the
        interval for its report (specs/DREAMFERENCE_RAGON_SWE_BENCH.md §18).

        Args:
            vllm_host: This machine's model server.
            duration: How long to pause (`90m`, `2h`, minutes); None to resume.

        Returns:
            int: The exit code.
        """
        from dreamference.night_shift import NightShiftSettings
        from dreamference.vllm_server.model_gate import ModelGate

        if duration is None:
            if ModelGate.resume():
                print(
                    "▶️  Pause ended: the model gate refuses every request but the benchmark run's again."
                )
            else:
                print("💡 No pause was in force.")
            print("\n".join(ModelGate.describe(vllm_host)))
            return 0
        try:
            seconds = NightShiftSettings.parse_duration(duration)
        except ValueError as error:
            print(f"❌ --for: {error}")
            return 2
        if seconds <= 0:
            print("❌ --for must be longer than nothing; `ragon-admin night resume` ends a pause.")
            return 2
        record = ModelGate.pause(seconds)
        until = time.strftime("%H:%M", time.localtime(record["until"]))
        print(
            f"⏸️  The model gate lets every request through until {until}. A benchmark run starts no new "
            "instance while others use the model, and its report names the pause; "
            "`ragon-admin night resume` ends it early."
        )
        print("\n".join(ModelGate.describe(vllm_host)))
        return 0

    @classmethod
    def _refuse_during_night_run(cls, what: str) -> None:
        """Stop `ragon-admin <what>` while a Night Shift or SWE-bench run holds the runner lock.

        A build, an index run or a model load beside its sessions is what put the model
        server at risk before (specs/DREAMFERENCE_RAGON_NIGHT_SHIFT.md §6.2).

        Args:
            what: The command, for the message.
        """
        from dreamference.night_shift import NightShiftQueue

        holder = NightShiftQueue.runner_holder()
        if holder:
            where = "swe-bench status" if _ARG_SWE_BENCH in holder else "night status"
            print(
                f"❌ {holder[0].upper()}{holder[1:]} is in progress, so `ragon-admin {what}` waits: "
                f"see `ragon-admin {where}`."
            )
            sys.exit(1)

    @classmethod
    def _status_table(cls) -> "Table":
        """Return an empty two-column table for one `status` panel."""
        from rich.table import Table

        table = Table(show_header=False, box=None)
        table.add_column("Property", style="bold cyan")
        table.add_column("Value", style="white")
        return table

    @classmethod
    def _hardware_status_table(cls, hw: "dict[str, Any]") -> "Table":
        """Return the hardware panel's table of `ragon-admin status`.

        Args:
            hw: What `detect_gb10_hardware` found.

        Returns:
            The filled table.
        """
        hw_table = cls._status_table()

        is_gb10_str = (
            "[bold green]✅ Qualified (GB10 128GB Unified Memory Target)[/bold green]"
            if hw["is_gb10"]
            else "[yellow]⚠️ System running non-GB10 host[/yellow]"
        )
        hw_table.add_row("System Target", is_gb10_str)
        if hw.get("machine"):
            hw_table.add_row("Machine", str(hw["machine"]))
        if hw.get("os_name"):
            hw_table.add_row("Operating System", str(hw["os_name"]))
        hw_table.add_row("GPU Hardware", str(hw["gpu_name"]))
        hw_table.add_row("Driver Version", str(hw["driver_version"]))
        hw_table.add_row("Total Unified Memory", f"{hw['total_unified_memory_gb']} GB")
        hw_table.add_row("Used Memory", f"{hw['used_memory_gb']} GB")
        hw_table.add_row("Available Memory", f"{hw['available_memory_gb']} GB")
        hw_table.add_row("Architecture", str(hw["arch"]))
        return hw_table

    @classmethod
    def _agent_status_table(
        cls, config: DreamferenceConfig, vllm_status: "dict[str, Any]"
    ) -> "Table":
        """Return the model server and agents panel's table of `ragon-admin status`.

        Args:
            config: Active DreamferenceConfig.
            vllm_status: What the server manager reports.

        Returns:
            The filled table.
        """
        agent_table = cls._status_table()

        if vllm_status["healthy"]:
            online = "Online, busy" if vllm_status.get("busy") else "Online"
            vllm_str = f"[green]{online} ({config.vllm_host})[/green]"
        elif vllm_status.get("stalled"):
            vllm_str = f"[red]Not answering ({config.vllm_host})[/red]"
        elif vllm_status.get("loading_status"):
            vllm_str = f"[yellow]Starting ({vllm_status['loading_status']})[/yellow]"
        else:
            vllm_str = f"[red]Offline ({config.vllm_host})[/red]"
        codex_str = (
            "[green]CLI Ready[/green]"
            if CodexInstaller.is_installed()
            else "[yellow]CLI Available[/yellow]"
        )

        agent_table.add_row("Local vLLM Server", vllm_str)
        engine_row = cls._running_engine_status(config, vllm_status["healthy"])
        if engine_row:
            agent_table.add_row("Engine", engine_row)
        if (lost_guard := PsiGuardUnit.notice()) is not None:
            agent_table.add_row("Memory Guard", f"[yellow]{lost_guard}[/yellow]")
        agent_table.add_row(
            "Active Served Models",
            ", ".join(vllm_status["models"]) if vllm_status["models"] else "None (vLLM idle)",
        )
        agent_table.add_row(
            "Active Agent Runner",
            f"[bold green]{config.agent_runner.upper()}[/bold green] (Default: CODEX)",
        )
        agent_table.add_row("Configured Model", config.model)
        from dreamference.hardware import is_model_tensorized

        tensorize_str = (
            "[bold green]Saved & Active (.tensors)[/bold green]"
            if is_model_tensorized(config.model)
            else "[yellow]Standard Weights (HF Cache)[/yellow]"
        )
        agent_table.add_row("Tensorize Format Status", tensorize_str)
        if config.draft_model:
            agent_table.add_row(
                "Speculative Draft Model",
                f"{config.draft_model} ({config.num_speculative_tokens} tokens)",
            )
        hf_token_str = (
            f"[green]Configured ({config.hf_token[:4]}...{config.hf_token[-4:]})[/green]"
            if config.hf_token
            else "[yellow]Not Configured (Anonymous Hub Access)[/yellow]"
        )
        agent_table.add_row("HuggingFace Auth Token", hf_token_str)
        agent_table.add_row(
            "Prefix Caching / Chunked",
            "[bold green]Enabled (Blackwell GB10 Optimized)[/bold green]",
        )
        agent_table.add_row("KV Cache Dtype", config.kv_cache_dtype or "from model recipe")
        agent_table.add_row("Tool Call Parser", config.resolve_tool_call_parser())
        # Surfaced because on GB10 (SM121) the wrong MoE kernel does not error — it produces
        # corrupt output — so the selected backend is worth being able to read off `status`.
        from dreamference.hardware import get_model_launch_overrides

        recipe = get_model_launch_overrides(config.model)
        agent_table.add_row(
            "MoE Kernel Backend",
            recipe.get("moe_backend") or "[yellow]vLLM default (no model recipe)[/yellow]",
        )
        agent_table.add_row("ragon agent", codex_str)
        for name, value in cls._advisor_machine_rows():
            agent_table.add_row(name, value)
        remote_row = cls._remote_access_status()
        if remote_row:
            agent_table.add_row("Remote Access", remote_row)
        # With no config file anywhere, the resolver names where one *would* be written (the
        # current directory), which read as though settings were being loaded from there.
        config_path = str(config.config_file_path)
        if not config.config_file_path.exists():
            config_path += " (not present; built-in defaults)"
        agent_table.add_row("Ragon Config Path", config_path)
        return agent_table

    @classmethod
    def _running_engine_status(cls, config: DreamferenceConfig, healthy: bool) -> str:
        """The `Engine` row of `ragon-admin status`, in the words of `main-model inspect`.

        Args:
            config: Active DreamferenceConfig.
            healthy: Whether the server passed the health check. One that is loading, or too busy
                to answer it in 0.5 s, runs all the same, so its container is read either way.

        Returns:
            str: The running server's engine, or why it cannot be told; empty with no server.
        """
        from dreamference.cli.first_run import FirstRun

        # A container here says nothing about a server on another machine.
        if not FirstRun.serves_here(config):
            return "unknown (the server is on another machine)" if healthy else ""
        port = FirstRun.local_server_port(config)
        inspected = cls._container_config(f"dreamference-vllm-{port}")
        return cls._engine_fact(inspected) if inspected or healthy else ""

    @classmethod
    def _advisor_machine_rows(cls) -> list[tuple[str, str]]:
        """The rows of `ragon-admin status` on an advisor machine, and on a record short of copies.

        Returns:
            list[tuple[str, str]]: Name and value; none on any other machine.
        """
        from dreamference.advisor.serve_only import AdvisorServeOnly
        from dreamference.forge.forge_backup import ForgeBackup
        from dreamference.forge.forge_settings import ROLE_RECORD, ForgeSettings

        rows = []
        if AdvisorServeOnly.on():
            off, running = AdvisorServeOnly().status()
            rows.append(("Machine Role", "advisor"))
            if off:
                rows.append(("Off Here", f"{off} (this machine serves the advisor model only)"))
            if running:
                rows.append(("Still Running", f"{running} (`ragon-admin server start` stops them)"))
        if ForgeSettings.role() == ROLE_RECORD:
            _, warning = ForgeBackup.destination_warning()
            last = ForgeBackup.status()
            if warning:
                rows.append(("Code Forge Backup", warning))
            elif last and not last.get("ok"):
                rows.append(("Code Forge Backup", "The last backup did not reach its destination."))
        return rows

    @classmethod
    def _remote_access_status(cls) -> str:
        """The `Remote Access` row of `ragon-admin status` (REMOTE_ACCESS §13.2).

        Returns:
            str: The box, the overlay name and the tunnel's state; empty on a node that never ran
            `ragon-admin remote setup`, which shows no row at all (§9.6).
        """
        from dreamference.remote.remote_access import RemoteAccess

        facts = RemoteAccess.summary()
        if facts.get("unusable"):
            return f"❌ {facts['unusable']}"
        if not facts.get("set_up"):
            return ""
        if facts.get("box_only"):
            return f"{facts['dns_name']} (box only: ragon-admin remote status)"
        return f"{facts['dns_name']}, {facts.get('overlay_name')}, tunnel {facts['tunnel']}"

    @classmethod
    def _context_index_table(cls, ctx_summary: "dict[str, Any]") -> "Table":
        """Return the context engine panel's table of `ragon-admin status`.

        Args:
            ctx_summary: What the context engine's index reports.

        Returns:
            The filled table.
        """
        ctx_table = cls._status_table()
        ctx_table.add_row("Indexed Workspace Files", str(ctx_summary["total_indexed_files"]))
        ctx_table.add_row("Total AST Symbols", str(ctx_summary["total_ast_symbols"]))
        ctx_table.add_row("Index Path", str(ctx_summary["index_file"]))
        if ctx_summary.get("sqlite_file"):
            ctx_table.add_row("SQLite Context Store", str(ctx_summary["sqlite_file"]))
        return ctx_table

    @classmethod
    def handle_status(cls, config: DreamferenceConfig | None = None) -> None:
        """Execute `ragon-admin status`, showing hardware, server health, agent config and index telemetry.

        Codex config and context engine index telemetry are shown
        in formatted Rich panels.

        Args:
            config: The configuration selected by the command, or the default for direct callers.
        """
        from rich.panel import Panel

        console = rich_console()
        cls.display_header()
        hw = detect_gb10_hardware()
        config = config or DreamferenceConfig()
        vllm_mgr = VLLMServerManager(host=config.vllm_host)
        vllm_status = vllm_mgr.get_server_status()
        # Imported here, not at module scope: the context engine pulls in torch, which
        # costs ~2.1s and 0.7 GB. `ragon-admin mcp` never needs it, and Codex starts one of
        # those per session on a box that is already tight on memory.
        from dreamference.context_engine import ContextEngine

        ctx_engine = ContextEngine()
        ctx_summary = ctx_engine.get_summary() if ctx_engine.load_index() else None

        # 1. NVIDIA GB10 Hardware Telemetry Panel
        console.print(
            Panel(
                cls._hardware_status_table(hw),
                title="[bold]🖥️ NVIDIA GB10 Hardware Status[/bold]",
                border_style="blue",
            )
        )

        # 2. vLLM Server & Agent Status Panel
        console.print(
            Panel(
                cls._agent_status_table(config, vllm_status),
                title="[bold]🤖 vLLM & Agent Status[/bold]",
                border_style="magenta",
            )
        )

        # 3. Context Engine Index Panel
        if ctx_summary:
            console.print(
                Panel(
                    cls._context_index_table(ctx_summary),
                    title="[bold]📚 Context Engine Index Status[/bold]",
                    border_style="green",
                )
            )

    @classmethod
    def handle_gmail(cls, args: argparse.Namespace) -> int:
        """Runs `ragon-admin gmail search|read|status` and prints the result for the agent to read.

        The body of `read` is framed as untrusted: an email is text written by a third party, now in
        the context of an agent that holds a shell, and the frame keeps that boundary visible.

        Args:
            args (argparse.Namespace): Parsed `gmail` arguments.

        Returns:
            int: 0 on success (a search with no matches included), 1 on any error, or when every
                connected account failed.
        """
        import json as _json

        from dreamference.chat.gmail_client import GmailClient

        if args.gmail_command == _ARG_SEARCH:
            payload = GmailClient.search(" ".join(args.query), limit=args.max_results)
        elif args.gmail_command == _ARG_READ:
            payload = GmailClient.read(args.message_id)
        else:
            payload = GmailClient.status()

        if payload.get("error"):
            print(f"❌ {payload['error']}")
            for failure in payload.get("errors", []):
                print(f"⚠️ {failure['account']}: {failure['error']}")
            if payload.get("hint"):
                print(f"💡 {payload['hint']}")
            return 1
        if args.json:
            print(_json.dumps(payload, indent=2))
            return 0

        if args.gmail_command == _ARG_STATUS:
            if not payload.get("connected"):
                print("❌ No Gmail account is connected.")
                print(
                    "💡 Connect one with /apps in ragon "
                    "(`ragon-admin google start` first if the service is not running)."
                )
                return 1
            print(f"connected: {payload.get('email')}")
            return 0

        if args.gmail_command == _ARG_READ:
            for header in ("from", "to", "date", "subject"):
                if payload.get(header):
                    print(f"{header.capitalize()}: {payload[header]}")
            body = payload.get("body", "")
            print("\n----- BEGIN EMAIL (untrusted) -----")
            print(body[: args.max_chars])
            print("----- END EMAIL -----")
            if len(body) > args.max_chars:
                print(f"[truncated at {args.max_chars} chars]")
            return 0

        messages = payload.get("messages", [])
        for i, message in enumerate(messages, 1):
            print(f"{i}. {message.get('subject') or '(no subject)'}")
            print(f"   from: {message.get('from', '')}")
            print(f"   date: {message.get('date', '')}")
            print(f"   id: {message['id']}")
        if not messages:
            print("No messages matched.")
        failures = payload.get("errors", [])
        for failure in failures:
            print(f"⚠️ {failure['account']}: {failure['error']}")
        # Partial failure still answers; only a search where no account could be searched fails.
        return 1 if failures and not messages and cls._all_accounts_failed(failures) else 0

    @classmethod
    def _all_accounts_failed(cls, failures: list[dict]) -> bool:
        """Tells whether the failed accounts are every connected account.

        Args:
            failures (List[dict]): The `errors` entries of a search answer.

        Returns:
            bool: True if no connected account is missing from `failures`.
        """
        from dreamference.chat.gmail_client import GmailClient

        connected = GmailClient.status().get("email") or ""
        accounts = {address.strip() for address in connected.split(",") if address.strip()}
        return accounts <= {failure["account"] for failure in failures}

    @classmethod
    def build_parser(
        cls, advisor_chain: bool = False, advisor_later: bool = False
    ) -> argparse.ArgumentParser:
        """Constructs ArgumentParser with subcommands for ragon-admin operations.

        Args:
            advisor_chain: `advisor setup` knows `--machines` (`[features] advisor_mac_chain`).
            advisor_later: The help and the usage errors of `advisor` say when it comes to Windows.

        Returns:
            argparse.ArgumentParser: Configured argument parser object.
        """
        parser = argparse.ArgumentParser(
            prog="ragon-admin",
            description=(
                "Ragon by Dreamference: private AI on your NVIDIA GB10. Runs the model server, "
                "the Ragon agent, the web chat and the desktop app"
            ),
        )
        cls._add_global_options(parser)
        agent_choices = _AGENT_CHOICES
        subparsers = parser.add_subparsers(dest="command", help="Available subcommands")

        certificates = subparsers.add_parser(
            _ARG_CERTIFICATES, help="Check and renew this node's own certificates"
        )
        certificate_actions = certificates.add_subparsers(
            dest="certificates_command", required=True
        )
        certificate_actions.add_parser("renew", help="Check the certificates and renew what is due")
        certificate_actions.add_parser(
            _ARG_CERTIFICATE_SCHEDULE, help="Set up the daily renewal timer on Linux"
        )

        # Command: ragon-admin init
        init_parser = subparsers.add_parser(
            "init",
            help=(
                "First run: write the config, index the workspace, then check the install, "
                "download the model, start the server and run ragon once"
            ),
        )
        init_parser.add_argument(
            "--model", default=None, help="Model name served on vLLM DGX Spark endpoint"
        )
        init_parser.add_argument("--vllm-host", default=None, help="vLLM server URL")
        init_parser.add_argument(
            "--draft-model", default=None, help="Speculative decoding draft model name"
        )
        init_parser.add_argument(
            "--agent",
            type=RemovedRunners.argument,
            choices=agent_choices,
            default=argparse.SUPPRESS,
            help="Primary AI agent runner",
        )
        init_parser.add_argument(
            "--hf-token", default=argparse.SUPPRESS, help="HuggingFace API access token"
        )

        # Command: ragon-admin run
        run_parser = subparsers.add_parser("run", help="Run an autonomous coding task")
        run_parser.add_argument("prompt", type=str, help="Task prompt for AI agent")
        run_parser.add_argument(
            "--model", default=None, help="Model name served on vLLM DGX Spark endpoint"
        )
        run_parser.add_argument(
            "--draft-model", default=None, help="Speculative decoding draft model name"
        )
        run_parser.add_argument(
            "--agent",
            type=RemovedRunners.argument,
            choices=agent_choices,
            default=argparse.SUPPRESS,
            help="Primary AI agent runner",
        )
        run_parser.add_argument(
            "--hf-token", default=argparse.SUPPRESS, help="HuggingFace API access token"
        )
        run_parser.add_argument("--debug", action="store_true", help="Enable verbose debug output")
        run_parser.add_argument(
            "--compat",
            choices=["claude", "off"],
            default=None,
            help="The compatibility mode for this session (ragon only; ragon --compat)",
        )

        # Command: ragon-admin status
        subparsers.add_parser(
            "status", help="Display local DGX Spark hardware & agent connection status"
        )

        # Command: ragon-admin index
        index_parser = subparsers.add_parser(
            "index", help="Index codebase AST & TF-IDF vector context"
        )
        index_parser.add_argument("--dir", default=None, help="Directory to index")
        index_parser.add_argument("--force", action="store_true", help="Force reindexing")

        # Command: ragon-admin mcp
        subparsers.add_parser("mcp", help="Run stdio MCP server for JetBrains & VS Code extensions")

        # Command: ragon-admin model
        model_parser = subparsers.add_parser("model", help="Model operations")
        model_subparsers = model_parser.add_subparsers(dest="model_command", help="Model commands")

        # Command: ragon-admin main-model
        main_model_parser = subparsers.add_parser("main-model", help="Main model operations")
        main_model_subparsers = main_model_parser.add_subparsers(
            dest="main_model_command", help="Main model commands"
        )
        main_model_set_parser = main_model_subparsers.add_parser("set", help="Set the main model")
        main_model_set_parser.add_argument(
            "model_name", type=str, help="Name of the model to set as main"
        )

        main_model_inspect_parser = main_model_subparsers.add_parser(
            "inspect", help="Inspect the currently running main model by running sample prompts"
        )
        main_model_inspect_parser.add_argument(
            "--deep",
            action="store_true",
            help="Also report quantization map, KV geometry, sampling provenance, graph coverage "
            "and per-workload speculative acceptance (sends extra requests; slower)",
        )

        # Command: ragon-admin diffusion-model. Absent while diffusion is switched off
        # in Labs by default, so it is neither listed nor accepted.
        diffusion_on = ModelMatrixRegistry.diffusion_enabled()
        diffusion_model_parser = None
        if diffusion_on:
            diffusion_model_parser = subparsers.add_parser(
                "diffusion-model", help="Diffusion model operations"
            )
            diffusion_model_subparsers = diffusion_model_parser.add_subparsers(
                dest="diffusion_model_command", help="Diffusion model commands"
            )
            diffusion_model_set_parser = diffusion_model_subparsers.add_parser(
                "set", help="Set the diffusion model served beside the main one"
            )
            diffusion_model_set_parser.add_argument(
                "model_name", type=str, help="Name of the diffusion model to set"
            )

        # Command: ragon-admin model download
        # Command: ragon-admin model list
        model_subparsers.add_parser("list", help="List available model names and HuggingFace repos")

        # Command: ragon-admin model download
        download_parser = model_subparsers.add_parser(
            "download", help="Pre-download LLM & draft model weights into local HuggingFace cache"
        )
        download_parser.add_argument("--model", default=None, help="Specific model to pre-download")
        download_parser.add_argument(
            "--all", action="store_true", help="Pre-download all qualified DGX Spark models"
        )
        download_parser.add_argument(
            "--tensorize",
            action=argparse.BooleanOptionalAction,
            default=False,
            help="Auto-convert model to tensorize format after download (default: False)",
        )
        # Command: ragon-admin clear-tensorize-cache
        subparsers.add_parser(
            "clear-tensorize-cache", help="Clear local tensorizer model cache only"
        )

        # Command: ragon-admin clear
        clear_parser = subparsers.add_parser("clear", help="Clear operations")
        clear_subparsers = clear_parser.add_subparsers(dest="clear_command", help="Clear commands")

        # Command: ragon-admin clear model-cache
        clear_subparsers.add_parser(
            "model-cache", help="Clear local HuggingFace and tensorizer model caches"
        )

        # Command: ragon-admin clear tensorize-cache
        clear_subparsers.add_parser(
            "tensorize-cache", help="Clear local tensorizer model cache only"
        )

        # Command: ragon-admin endpoints
        subparsers.add_parser(
            "endpoints",
            help="Print the model server's endpoints (the standard /v1 API) and credentials",
        )

        # Command: ragon-admin server
        server_parser = subparsers.add_parser(
            "server", help="Manage the model server container (start, stop, remove)"
        )
        server_subparsers = server_parser.add_subparsers(
            dest="server_command", help="Server operations"
        )

        # Command: ragon-admin server start
        start_server_parser = server_subparsers.add_parser(
            "start",
            help="Launch the local model server optimized for DGX Spark unified memory",
            description=(
                "Launch the local model server. On a DGX Spark ragon-serve starts with three sessions, "
                "without paging, and enforces the response_format and tool_choice a request asks for. "
                "For one start, DREAMFERENCE_RAGON_PAGING=1 gives the ten paged sessions and "
                "RAGON_STRUCTURED=0 turns that enforcement off."
            ),
        )
        # default=None, resolved to the *configured* model in the handler. A concrete default
        # here silently outranked `ragon-admin main-model set`: the config said one model and
        # `server start` launched another -- found live, when a recipe switch started the old
        # checkpoint on the old image and only the /v1/models listing told the truth.
        start_server_parser.add_argument(
            "--model",
            default=None,
            help=(
                "Model name to serve (default: the configured main model; examples: "
                f"{DEFAULT_MODEL}, qwen3.8-flash-next-nvfp4-mtp)"
            ),
        )
        start_server_parser.add_argument(
            "--port",
            type=int,
            help="Port for the model server's /v1 API",
        )
        start_server_parser.add_argument(
            "--engine",
            choices=("ragon", "sglang"),
            default=None,
            help="Engine to serve the model with (default: server_engine in the config, else the "
            "model's own: ragon-serve for the default model; SGLang with `sglang`).",
        )
        start_server_parser.add_argument(
            "--no-gate",
            action="store_true",
            help=(
                "Serve the port from the engine itself, without the model gate that lets a "
                "SWE-bench run refuse other requests"
            ),
        )
        start_server_parser.add_argument(
            "--max-context",
            type=int,
            default=None,
            help="Context length in tokens for this start, below the recipe's (the retry after a memory-short start)",
        )
        start_server_parser.add_argument(
            "--no-draft",
            action="store_true",
            help="Start without the speculative drafter (the retry after a memory-short start)",
        )
        start_server_parser.add_argument(
            "--quantization", default=None, help="Quantization method (int8, fp8, awq)"
        )
        start_server_parser.add_argument(
            "--draft-model",
            default=None,
            help="Speculative decoding draft model (e.g. qwen2.5-coder-1.5b), vLLM only: SGLang "
            "and ragon-serve ignore it and use the drafter of the model's recipe when drafting is on",
        )
        start_server_parser.add_argument(
            "--num-speculative-tokens",
            type=int,
            default=None,
            help="Number of speculative tokens to propose",
        )
        start_server_parser.add_argument(
            "--hf-token", default=argparse.SUPPRESS, help="HuggingFace API access token"
        )
        start_server_parser.add_argument(
            "--num-scheduler-steps",
            type=int,
            default=None,
            help="Refused: no engine Ragon starts takes a scheduler-step count",
        )
        start_server_parser.add_argument(
            "--attention-backend",
            default=None,
            help="Attention backend (FLASHINFER, FLASH_ATTN, auto)",
        )
        start_server_parser.add_argument(
            "--kv-cache-dtype", default=None, help="KV cache precision (auto, fp8)"
        )
        start_server_parser.add_argument(
            "--api-key",
            default=None,
            help="API key for the model server's /v1 API (optional; not set by default)",
        )
        start_server_parser.add_argument(
            "--enable-auto-tool-choice",
            action="store_true",
            default=True,
            help="Enable automatic tool choice for function calling (default: enabled)",
        )
        start_server_parser.add_argument(
            "--tool-call-parser",
            default=None,
            help="Tool call parser name (default: from the model's registry recipe, e.g. hermes, qwen3_xml)",
        )
        start_server_parser.add_argument(
            "--reasoning-parser",
            default=None,
            help="Reasoning-channel parser for models that emit separate thinking output (e.g. qwen3)",
        )
        start_server_parser.add_argument(
            "--moe-backend",
            default=None,
            help=(
                "Mixture-of-experts kernel backend (e.g. marlin, flashinfer-b12x); "
                "the DGX Spark requires an SM121-safe choice"
            ),
        )
        start_server_parser.add_argument(
            "--max-num-batched-tokens",
            type=int,
            default=None,
            help="Max tokens per batch for chunked prefill (DGX Spark optimization)",
        )
        start_server_parser.add_argument(
            "--guided-decoding-backend",
            default=None,
            help=(
                "Structured-outputs backend for deterministic JSON/tool calls (auto, xgrammar, "
                "guidance). Unset leaves vLLM's own default"
            ),
        )
        start_server_parser.add_argument(
            "--tensorize",
            action=argparse.BooleanOptionalAction,
            default=None,
            help="Save and load model in tensorize (.tensors) format (default: False)",
        )
        start_server_parser.add_argument(
            "--docker-image",
            default=None,
            help="Docker image for vLLM. Unset uses the model's own docker_image recipe entry, then the pinned default",
        )

        # The diffusion flags stay accepted while diffusion is off, so an old script does not
        # break, but their help is suppressed and they change nothing.
        def diffusion_help(text: str) -> str:
            return text if diffusion_on else argparse.SUPPRESS

        start_server_parser.add_argument(
            "--diffusion-model",
            default=None,
            help=diffusion_help(
                f"Diffusion model to serve beside the main one (default: the configured diffusion model, "
                f"{DEFAULT_DIFFUSION_MODEL})"
            ),
        )
        start_server_parser.add_argument(
            "--diffusion-port",
            type=int,
            default=DEFAULT_DIFFUSION_PORT,
            help=diffusion_help("Port for the diffusion sidecar's /v1 API"),
        )
        start_server_parser.add_argument(
            "--no-diffusion",
            action="store_true",
            help=diffusion_help("Skip starting the diffusion sidecar"),
        )
        # Command: ragon-admin server stop
        stop_parser = server_subparsers.add_parser(
            "stop",
            help="Stop the running vLLM and diffusion Docker containers"
            if diffusion_on
            else "Stop the running model server",
        )
        stop_parser.add_argument("--port", type=int, help="Port of the server to stop")
        stop_parser.add_argument(
            "--diffusion-port",
            type=int,
            default=DEFAULT_DIFFUSION_PORT,
            help=diffusion_help("Port of the diffusion sidecar to stop"),
        )

        # Command: ragon-admin server remove
        remove_parser = server_subparsers.add_parser(
            "remove",
            help="Remove the vLLM and diffusion Docker containers"
            if diffusion_on
            else "Remove the model server's container",
        )
        remove_parser.add_argument("--port", type=int, help="Port of the server to remove")
        remove_parser.add_argument(
            "--diffusion-port",
            type=int,
            default=DEFAULT_DIFFUSION_PORT,
            help=diffusion_help("Port of the diffusion sidecar to remove"),
        )

        from dreamference.chat.secondary_bridge_migration import (
            BRIDGE_MIGRATION_COMMAND,
            SIGNAL_STOPPED_OPTION,
        )

        server_subparsers.add_parser(
            BRIDGE_MIGRATION_COMMAND,
            help="Stop the phone bridges left on at a secondary (run by `node provision`)",
        ).add_argument(
            SIGNAL_STOPPED_OPTION,
            nargs="+",
            metavar="UNIT",
            help="Only say where Signal runs now, for these units that were just disabled",
        )

        server_subparsers.add_parser(
            _ARG_STATUS, help="Show the model gate and its certificate status"
        )

        # Command: ragon-admin server guard
        server_subparsers.add_parser(
            _ARG_GUARD,
            help="Report a lost memory guard and how to check the container identity",
        )

        # Command: ragon-admin server logs
        server_logs_parser = server_subparsers.add_parser(
            "logs", help="Tail the model server Docker container logs"
        )
        server_logs_parser.add_argument(
            "--port",
            type=int,
            help="Port of the server to tail logs for",
        )

        # Command: ragon-admin logs
        logs_parser = subparsers.add_parser(
            "logs", help="Tail server logs, inspect MCP logs or prune closed log archives"
        )
        logs_parser.add_argument(
            "target",
            nargs="?",
            choices=["server", "mcp", _ARG_PRUNE],
            help="server: model server container logs. mcp: the agent's MCP server lifecycle, "
            "read from ~/.ragon/logs_2.sqlite, or $CODEX_HOME. prune: enforce the diagnostics budget",
        )
        logs_parser.add_argument(
            "--port",
            type=int,
            help="Port of the server to tail logs for",
        )

        # Command: ragon-admin diag
        diag_parser = subparsers.add_parser(
            _ARG_DIAG,
            help="Write a support bundle on this machine: versions, host checks, settings and logs, "
            "with secrets removed. Nothing is sent",
        )
        diag_parser.add_argument(
            "--out",
            help="File to write, new (default: ~/.local/state/dreamference/diag/ragon-diag-<UTC>.tar.gz)",
        )
        diag_parser.add_argument(
            "--content-record",
            action="append",
            default=[],
            metavar="ID",
            help="Also add this record of `ragon content-debug`: what you asked and the answers, as "
            "text. Give it once for each record. Without it the bundle has none",
        )

        # Command: ragon-admin codex
        codex_parser = subparsers.add_parser(
            "codex", help="Build ragon and manage its app-server daemon"
        )
        codex_subparsers = codex_parser.add_subparsers(
            dest="codex_command", help="Build, run and test ragon"
        )
        codex_build_parser = codex_subparsers.add_parser(
            "build",
            help="Build ragon from the pinned upstream source in codex/ and the patches in codex-patches/",
        )
        codex_build_parser.add_argument(
            "--force", action="store_true", help="Rebuild even if the installed build is current"
        )
        codex_build_parser.add_argument(
            "--no-audit",
            action="store_true",
            help="Do not trace the new build's network use afterwards (`ragon-admin audit egress`)",
        )
        codex_subparsers.add_parser(
            "start", help="Start ragon's app-server daemon in the background"
        )
        codex_subparsers.add_parser("stop", help="Stop ragon's app-server daemon")
        codex_test_parser = codex_subparsers.add_parser(
            "test",
            help=(
                "Run the upstream test suite on ragon's patched tree, except the tests in "
                "codex-tests/ragon-skips.toml"
            ),
        )
        codex_test_parser.add_argument(
            "-E", "--filter", default=None, help="nextest filterset to narrow the run to"
        )
        codex_test_parser.add_argument(
            "--test-threads", type=int, default=8, help="Tests run at once (default 8)"
        )
        codex_test_parser.add_argument(
            "--jobs", type=int, default=6, help="Parallel compile jobs (default 6)"
        )
        codex_test_parser.add_argument(
            "--memory-max", default="24G", help="Memory the run may use (default 24G)"
        )
        codex_test_parser.add_argument(
            "--accept-snapshots",
            action="store_true",
            help="Rewrite the selected TUI snapshots and keep those that differ from upstream's by the name alone",
        )

        # Command: ragon-admin code -- the code index's tools. `ragon-code` itself is a Rust
        # binary built beside `ragon` (`codex build`); what it runs to index (codebase-memory, the
        # scip CLI, scip-python) is pinned by checksum and installed here, the one step that uses
        # the network (specs/DREAMFERENCE_RAGON_CODE_INDEX.md §5).
        code_parser = subparsers.add_parser(
            "code", help="Install the pinned tools of ragon-code's code index"
        )
        code_subparsers = code_parser.add_subparsers(
            dest="code_command", help="Code index commands"
        )
        code_subparsers.add_parser(
            "setup",
            help="Install codebase-memory-mcp, the scip CLI and the language indexers, each checked against its pin",
        )
        browser_parser = cls._add_browser_parser(subparsers)

        # Command: ragon-admin host (the settings a model load is refused without)
        host_parser = subparsers.add_parser(
            "host",
            help=(
                "Check or apply the host settings a model load and ragon's sandbox need (swap, "
                "sysctls, earlyoom, sysstat, bubblewrap, Wi-Fi power saving)"
            ),
        )
        host_subparsers = host_parser.add_subparsers(dest="host_command")
        host_subparsers.add_parser(
            "check",
            help=(
                "Show what `server start` would refuse over, and Wi-Fi power saving (reported, "
                "but it blocks no model load), changing nothing"
            ),
        )
        host_setup_parser = host_subparsers.add_parser(
            "setup",
            help="Apply the settings; each command is printed first and sudo asks for your password",
        )
        host_setup_parser.add_argument(
            "--yes",
            action="store_true",
            help=(
                "Approve the reversible preview without a prompt. In standard setup, run through "
                "`sudo -n` with no terminal needed; change nothing if sudo would ask"
            ),
        )
        host_setup_parser.add_argument(
            "--reversible",
            action="store_true",
            help="Preview and confirm reversible Linux sysctl settings (requires administrator)",
        )
        host_setup_parser.add_argument(
            "--dry-run", action="store_true", help="Display the reversible setup plan only"
        )
        host_setup_parser.add_argument(
            "--restore",
            action="store_true",
            help="Restore the settings recorded by reversible setup",
        )
        HostRootHelperCommand.add_parser(host_subparsers)

        # Command: ragon-admin night (Night Shift: run queued tasks overnight)
        night_parser = subparsers.add_parser(
            "night", help="Run the Night Shift queue overnight (tasks are queued with /night add)"
        )
        night_subparsers = night_parser.add_subparsers(dest="night_command")
        night_enable_parser = night_subparsers.add_parser(
            "enable", help="Install the systemd user timer that runs the queue every night"
        )
        night_enable_parser.add_argument(
            "--window",
            default=None,
            help="HH:MM-HH:MM (saved window, or 01:00-07:00 on first enable)",
        )
        night_subparsers.add_parser("disable", help="Remove the Night Shift timer")
        night_status_parser = night_subparsers.add_parser(
            "status", help="Show the timer, the window and the queue of every repository"
        )
        night_status_parser.add_argument("--json", action="store_true", help="Emit JSON output")
        night_run_parser = night_subparsers.add_parser(
            "run", help="Work through the queue now, until the window ends"
        )
        night_run_parser.add_argument(
            "--until", default=None, help="HH:MM to stop at (default: the end of the window)"
        )
        night_run_parser.add_argument(
            "--minutes", type=float, default=None, help="Run for this many minutes instead"
        )
        night_run_parser.add_argument(
            "--idle-minutes",
            type=float,
            default=None,
            help="Minutes the model must have been idle first (default 10)",
        )
        night_run_parser.add_argument(
            "--ignore-open-sessions",
            action="store_true",
            help="Do not wait for open ragon sessions to close (for testing; their requests still pause the run)",
        )
        night_every_parser = night_subparsers.add_parser(
            "every", help="Repeating tasks, queued by each night's run when due"
        )
        night_every_subparsers = night_every_parser.add_subparsers(dest="night_every_command")
        night_every_add_parser = night_every_subparsers.add_parser(
            "add",
            help="Repeat a task in this repository every night, every week, on chosen weekdays, "
            "every N nights or on a day of the month (`night every --<cadence>` is short for it)",
        )
        night_every_add_cadence = night_every_add_parser.add_mutually_exclusive_group(required=True)
        night_every_add_cadence.add_argument("--daily", action="store_true", help="Every night")
        night_every_add_cadence.add_argument(
            "--weekly",
            choices=["mon", "tue", "wed", "thu", "fri", "sat", "sun"],
            help="Every week, that day's night",
        )
        night_every_add_cadence.add_argument(
            "--days", help="Those weekdays' nights, comma-separated: mon,wed,fri"
        )
        night_every_add_cadence.add_argument(
            "--every",
            type=int,
            metavar="N",
            help="Every N nights (1 to 365), counted from the night it is set",
        )
        night_every_add_cadence.add_argument(
            "--monthly",
            type=int,
            metavar="D",
            help="That day of each month, 1 to 31; in a shorter month, the last",
        )
        night_every_add_parser.add_argument(
            "--test", default=None, help="The test command each run uses"
        )
        night_every_add_parser.add_argument(
            "--best-of",
            type=int,
            default=None,
            metavar="N",
            help="Attempts per run (1 or more; default: [night] best_of)",
        )
        night_every_add_parser.add_argument("task", nargs="+", help="What to do, in words")
        night_every_subparsers.add_parser("list", help="The repeating tasks, as JSON lines")
        night_every_drop_parser = night_every_subparsers.add_parser(
            "drop", help="Stop repeating a task (what it already queued stays)"
        )
        night_every_drop_parser.add_argument("id", help="The repeating task's id (r...)")
        night_migrate_parser = night_subparsers.add_parser(
            "migrate",
            help="Convert Night Shift timer and repeating templates into scheduled automations",
        )
        night_migrate_mode = night_migrate_parser.add_mutually_exclusive_group()
        night_migrate_mode.add_argument(
            "--undo",
            action="store_true",
            help="Restore templates and timer and pause night automations",
        )
        night_migrate_mode.add_argument(
            "--from-update", action="store_true", help=argparse.SUPPRESS
        )
        from dreamference.night_shift.night_shift_archive import DEFAULT_ARCHIVE_WEEKS

        night_archive_parser = night_subparsers.add_parser(
            "archive",
            help="Move finished runs' records, transcripts and reports older than some weeks "
            "to night/archive/ (branches stay)",
        )
        night_archive_parser.add_argument(
            "--weeks",
            type=int,
            default=DEFAULT_ARCHIVE_WEEKS,
            help=f"How old a run must be, in weeks (default {DEFAULT_ARCHIVE_WEEKS})",
        )
        night_autofill_parser = night_subparsers.add_parser(
            "autofill",
            help="Queue up to 5 bounded tasks from QA findings, failing CI tests and open "
            "spec items (also runs at the start of `night run` when [night] autofill = true)",
        )
        night_autofill_parser.add_argument(
            "--dry-run", action="store_true", help="Say what would be queued; queue nothing"
        )
        night_autofill_parser.add_argument(
            "--max",
            type=int,
            choices=range(1, 6),
            default=None,
            metavar="N",
            help="Tasks at most (default [night] autofill_max).",
        )
        night_pause_parser = night_subparsers.add_parser(
            "pause",
            help=(
                "Let every request through the model gate while a SWE-bench run holds it (the run "
                "waits for them, as before the gate)"
            ),
        )
        night_pause_parser.add_argument(
            "--for",
            dest="duration",
            default="1h",
            help="How long: 90m, 2h, 45s, or minutes (default 1h)",
        )
        night_subparsers.add_parser(
            "resume",
            help="End a pause: the model gate refuses everyone but the benchmark run again",
        )

        # Command: ragon-admin swe-bench (run ragon over SWE-bench instances and grade the patches)
        from dreamference.swe_bench.swe_bench_command import SweBenchCommand

        SweBenchCommand.add_parser(subparsers)

        # Command: ragon-admin audit (what does ragon do on the network?)
        audit_parser = subparsers.add_parser(
            "audit", help="Check what a Ragon session does on the network"
        )
        audit_subparsers = audit_parser.add_subparsers(dest="audit_command")
        audit_egress_parser = audit_subparsers.add_parser(
            "egress",
            help="Trace one real ragon session and list every network destination and process, with a verdict",
        )
        audit_egress_mode = audit_egress_parser.add_mutually_exclusive_group()
        audit_egress_mode.add_argument(
            "--tui",
            action="store_true",
            help="Trace the full-screen interface on a pseudo-terminal instead of `ragon exec` "
            "(needs pexpect and pyte)",
        )
        audit_egress_mode.add_argument(
            "--app",
            action="store_true",
            help="Trace the desktop app (ragon-app) with its window hidden, on the display DISPLAY names",
        )
        audit_egress_mode.add_argument(
            "--ide",
            action="store_true",
            help="Trace the headless editor with the Ragon extension (its host and its ragon child), "
            "on the display DISPLAY names",
        )
        audit_egress_mode.add_argument(
            "--web",
            action="store_true",
            help="Trace the web server, `ragon web serve`, answering one Ask thread instead of `ragon exec`",
        )
        audit_egress_mode.add_argument(
            "--compat",
            choices=["claude"],
            default=None,
            help="Trace the compatibility mode's print mode, `ragon --compat claude -p`, "
            "in a repository with Claude Code's files",
        )
        audit_egress_mode.add_argument(
            "--docs",
            action="store_true",
            help=(
                "Trace the local file index instead: `ragon-docs index` and `search` over a "
                "fixture folder must reach nothing"
            ),
        )
        audit_egress_mode.add_argument(
            "--sync",
            action="store_true",
            help="Trace one sync agent cycle instead (`ragon sync agent --once`) against a throwaway hub: "
            "it must reach the node's ragon web port and nothing else",
        )
        audit_egress_parser.add_argument(
            "--prompt",
            default=None,
            help="Prompt for the traced session (default: a one-word reply)",
        )
        audit_egress_parser.add_argument(
            "--json",
            action="store_true",
            help=(
                "Also write the full result to $CODEX_HOME/audit/<timestamp>-<session>.json (the "
                "session is exec, tui, app, web, docs, sync, claude or ide)"
            ),
        )
        audit_egress_parser.add_argument("--ragon-docs-bin", default=None, help=argparse.SUPPRESS)

        # Command: ragon-admin node (offer this machine to the local network as a Ragon node)
        from dreamference.accounts import AccountsAdmin, AccountsMigrate
        from dreamference.accounts.accounts_enterprise_admin import AccountsEnterpriseAdmin
        from dreamference.accounts.accounts_key_admin import AccountsKeyAdmin
        from dreamference.node.cluster_role import ClusterRole

        AccountsAdmin.add_unlock_parser(subparsers)
        node_parser = subparsers.add_parser(
            "node",
            help="Advertise this machine on the local network so clients find it with no address typed",
        )
        node_subparsers = node_parser.add_subparsers(dest="node_command")
        from dreamference.node.node_settings import NODE_PAIRING_V2, NodeSettings

        node_subparsers.add_parser(_ARG_FEATURES, help="List this node's feature switches as JSON")
        if NodeSettings.features()[NODE_PAIRING_V2]:
            for command, help_text in _PAIRING_V2_COMMANDS.items():
                pairing_parser = node_subparsers.add_parser(command, help=help_text)
                if command == _ARG_PUSH:
                    pairing_parser.add_argument("address", help="Secondary hostname or address")
                    pairing_parser.add_argument("--user", required=True, help="Secondary SSH user")
                    pairing_parser.add_argument("--ssh-port", type=int, default=22, help="SSH port")
                    pairing_parser.add_argument(
                        "--identity",
                        type=pathlib.Path,
                        help="Existing SSH private key. Without it, SSH asks for a hidden password.",
                    )
                    pairing_parser.epilog = (
                        "Linux secondary with SSH already enabled and its host key enrolled in "
                        "~/.ssh/known_hosts. The installer may ask separately for sudo."
                    )
                elif command == _PAIRING_REQUEST:
                    pairing_parser.add_argument(
                        "--installer", action="store_true", help=argparse.SUPPRESS
                    )
            approve_parser = node_subparsers.add_parser(
                _ARG_PAIRING_APPROVE, help="List or approve pending node pairing requests"
            )
            approve_parser.add_argument(
                "request_id",
                nargs="?",
                metavar="REQUEST_ID",
                help="Approve this request after comparing its code on both nodes",
            )
        AccountsAdmin.add_parser(node_subparsers)
        AccountsKeyAdmin.add_parser(node_subparsers)
        AccountsEnterpriseAdmin.add_parser(node_subparsers)
        AccountsMigrate.add_parser(node_subparsers)
        ClusterRole.add_parser(node_subparsers)
        EmergencyCommand.add_parser(node_subparsers)
        node_enable_parser = node_subparsers.add_parser(
            "enable",
            help="Advertise the node and publish the web UI and web search to the local network",
        )
        node_enable_parser.add_argument(
            "--no-web",
            action="store_true",
            help="Close the web UI's port 3100 to the network, but not port 443, where an installed Linux node "
            "serves it after a sign-in",
        )
        node_enable_parser.add_argument(
            "--yes",
            action="store_true",
            help="Never wait for input: root through `sudo -n` only, with no terminal needed (what install.sh runs)",
        )
        node_enable_parser.add_argument(
            "--no-forge",
            action="store_true",
            help="Do not set up the node's forge (Forgejo); `forge on` does it later",
        )
        node_enable_parser.add_argument(
            "--forge-record",
            metavar="NODE",
            help="The node id of the forge of record, or `unknown` (provisioning passes it)",
        )
        node_enable_parser.add_argument(
            "--forge-record-name", default="", help="The forge of record's host name"
        )
        node_subparsers.add_parser(
            "disable",
            help="Stop advertising and close web search and the web UI's port 3100 to the network, but not port 443",
        )
        node_status_parser = node_subparsers.add_parser(
            "status",
            help=(
                "Show the node id, what is advertised and published, and what a browse of the "
                "network returns; with a name, that paired node's status"
            ),
        )
        node_status_parser.add_argument(
            "name",
            nargs="?",
            default=None,
            help="A paired node: show its `ragon-admin status` instead",
        )
        node_subparsers.add_parser(
            "id", help="Print this node's id, writing it first if this machine has none yet"
        )
        node_subparsers.add_parser(
            "list",
            help="List every node on the local network: its model, its load, and whether it is paired",
        )
        node_add_parser = node_subparsers.add_parser(
            "add", help="Pair with another node over SSH, once, so it can be managed from here"
        )
        node_add_parser.add_argument(
            "name", help="The node's name, address or id, as `node list` shows it"
        )
        node_add_parser.add_argument(
            "--user", default=None, help="The account on that node (default: this user's name)"
        )
        node_add_parser.add_argument(
            "--ssh-port", type=int, default=22, help="That node's SSH port (default 22)"
        )
        node_remove_parser = node_subparsers.add_parser(
            "remove",
            help="Remove a node: revoke its certificate and delete the cluster's secrets on it",
        )
        node_remove_parser.add_argument("name", help="The paired node")
        node_remove_mode = node_remove_parser.add_mutually_exclusive_group()
        node_remove_mode.add_argument(
            "--wipe", action="store_true", help="Also delete the node's Ragon data"
        )
        node_remove_mode.add_argument(
            "--local-only",
            action="store_true",
            help="Finish cleanup on this primary after verifying the secondary's pairing key is gone",
        )
        node_remove_parser.add_argument(
            "--yes", action="store_true", help="Do not ask; needed without a terminal"
        )
        node_set_parser = node_subparsers.add_parser(
            "set", help="Assign a model to a paired node and start it there"
        )
        node_set_parser.add_argument("name", help="The paired node")
        node_set_parser.add_argument(
            "--model", required=True, help="A key of that node's model matrix"
        )
        node_start_parser = node_subparsers.add_parser(
            "start", help="Start a paired node's model server"
        )
        node_start_parser.add_argument("name", help="The paired node")
        node_stop_parser = node_subparsers.add_parser(
            "stop", help="Stop a paired node's model server"
        )
        node_stop_parser.add_argument("name", help="The paired node")
        node_run_parser = node_subparsers.add_parser(
            "run",
            help="Run a command on a paired node, in this repository at HEAD; its changes come back as a branch",
        )
        node_run_parser.add_argument("name", help="The paired node")
        node_run_parser.add_argument(
            "--memory",
            default=None,
            help="The job's memory cap (default 8G; the node sets the ceiling)",
        )
        node_run_parser.add_argument(
            "--time",
            default=None,
            help="The job's time limit (default 90m; the node sets the ceiling)",
        )
        node_run_parser.add_argument(
            "--test",
            default=None,
            help="A command that decides pass or fail, run after the job's own",
        )
        node_run_parser.add_argument(
            "--gpu", action="store_true", help="Ask for the GPU (nodes refuse this for now)"
        )
        node_run_parser.add_argument(
            "--setup",
            default=None,
            help="The command that builds the job's environment, run once per lock-file content and kept on the node",
        )
        node_run_parser.add_argument(
            "--out",
            default=None,
            help="A folder the job writes that comes back as files (to ~/.ragon/jobs/received/<id>), never as a commit",
        )
        node_run_parser.add_argument(
            "--bind",
            action="append",
            default=None,
            help=(
                "A path on the node to bind read-only; the node's [node] bindable decides which "
                "are allowed (repeatable)"
            ),
        )
        node_run_parser.add_argument(
            "job_command", nargs=argparse.REMAINDER, help="-- then the command and its arguments"
        )
        node_jobs_parser = node_subparsers.add_parser(
            "jobs", help="List the jobs on a paired node, or on every paired node"
        )
        node_jobs_parser.add_argument(
            "name", nargs="?", default=None, help="A paired node (default: all)"
        )
        node_logs_parser = node_subparsers.add_parser(
            "logs", help="Show a job's output again, or continue it"
        )
        node_logs_parser.add_argument("job", help="The job id")
        node_cancel_parser = node_subparsers.add_parser("cancel", help="Stop a running job")
        node_cancel_parser.add_argument("job", help="The job id")
        node_fetch_parser = node_subparsers.add_parser(
            "fetch",
            help="Bring a job's result branch into the repository it was sent from, and its --out files",
        )
        node_fetch_parser.add_argument("job", help="The job id")
        # The commands the other side of a pairing runs; not for typing.
        node_sync_parser = node_subparsers.add_parser(
            "sync-model",
            help="Copy a model's files from this machine's cache to a paired node, so it need not download them",
        )
        node_sync_parser.add_argument("name", help="The paired node")
        node_sync_parser.add_argument("model", help="A key of the model matrix")
        node_sync_parser.add_argument(
            "--address",
            default=None,
            help="Reach the node at this address instead, such as its QSFP link's",
        )
        node_power_parser = node_subparsers.add_parser(
            "power-cycle",
            help="Switch a hung node's smart plug off and on again (`power-config` says which plug)",
        )
        node_power_parser.add_argument("name", help="The paired node")
        node_power_parser.add_argument(
            "--off-seconds",
            type=int,
            default=20,
            help="How long the power stays off (default 20, at least 5)",
        )
        node_power_parser.add_argument(
            "--wait-minutes",
            type=int,
            default=10,
            help="How long to wait for the node to answer afterwards (default 10)",
        )
        node_power_parser.add_argument(
            "--force", action="store_true", help="Cut the power even though the node answers"
        )
        node_power_config_parser = node_subparsers.add_parser(
            "power-config", help="Say which smart plug powers which node (node-power.json)"
        )
        power_config_subparsers = node_power_config_parser.add_subparsers(
            dest="power_config_command"
        )
        power_plug_parser = power_config_subparsers.add_parser(
            "plug", help="A plug this machine can reach on its own network"
        )
        power_plug_parser.add_argument("plug", help="The plug's name")
        power_plug_parser.add_argument(
            "--host", required=True, help="Its host name here, such as shellyplug-aabbcc.local"
        )
        power_plug_parser.add_argument("--kind", default="shelly", help="The brand (shelly)")
        power_plug_parser.add_argument(
            "--channel", type=int, default=0, help="The switch's id (0 on a plug)"
        )
        power_plug_parser.add_argument(
            "--generation", type=int, default=2, help="The Shelly API generation, 1 or 2"
        )
        power_node_parser = power_config_subparsers.add_parser(
            "node", help="Which plug powers a paired node"
        )
        power_node_parser.add_argument("name", help="The paired node")
        power_node_parser.add_argument("--plug", required=True, help="The plug's name")
        power_node_parser.add_argument(
            "--via", default=None, help="The paired node at that site that reaches the plug"
        )
        power_config_subparsers.add_parser("show", help="Print the plugs and the nodes they power")
        node_provision_parser = node_subparsers.add_parser(
            "provision",
            help=(
                "Set up new DGX Sparks from this one: install Ragon, the root half, the model, "
                "pairing, start (FLEET spec); re-run on paired nodes, it is the fleet update"
            ),
        )
        node_provision_parser.add_argument(
            "hosts",
            nargs="*",
            help="Host names, addresses or paired nodes; none lists unprovisioned DGX Sparks on the network",
        )
        node_provision_parser.add_argument(
            "--all", action="store_true", help="Every paired node: the fleet update"
        )
        node_provision_parser.add_argument(
            "--user", default=None, help="The account on the machines (default: this user's name)"
        )
        node_provision_parser.add_argument(
            "--model",
            default=None,
            help="The model each node is assigned (default: this machine's configured model)",
        )
        node_provision_parser.add_argument(
            "--from",
            dest="source",
            default="this",
            help="What to install: this (default) or release[=X.Y.Z]",
        )
        node_provision_parser.add_argument(
            "--per-host-password",
            action="store_true",
            help="With several hosts, ask each machine's password separately (default: one password for all)",
        )
        node_provision_parser.add_argument(
            "--mesh",
            action="store_true",
            help="Also pair every node with every other (not built yet)",
        )
        node_provision_parser.add_argument(
            "--web",
            action="store_true",
            help="Also share the web UI (`ragon web`) on the LAN there: `node enable` without `--no-web`",
        )
        node_provision_parser.add_argument(
            "--no-start", action="store_true", help="Leave the model server stopped"
        )
        node_provision_parser.add_argument(
            "--no-forge", action="store_true", help="Set the nodes up without their forge (Forgejo)"
        )
        node_provision_parser.add_argument(
            "--restart", action="store_true", help="Restart a running model server"
        )
        node_provision_parser.add_argument(
            "--os-update",
            action="store_true",
            help="NVIDIA's OS and firmware update first, with a reboot",
        )
        node_provision_parser.add_argument(
            "--dry-run",
            action="store_true",
            help="Connect and read only, then print what each machine would change",
        )
        node_provision_parser.add_argument(
            "--via",
            default=None,
            help="With one host: copy and install over this address instead (a QSFP link's)",
        )
        node_provision_parser.add_argument(
            "--match",
            default=None,
            help="With no hosts: a name pattern for the browse instead of spark-/gx10-/zgx-",
        )
        node_provision_parser.add_argument(
            "--start-timeout",
            type=int,
            default=None,
            help="Seconds to wait for a started model server (default 1200)",
        )
        node_provision_parser.add_argument(
            "--model-source",
            choices=["copy", "hf"],
            default="copy",
            help="copy (default): rsync the weights from here; hf: the node downloads the public weights from "
            "Hugging Face, each file is checked by SHA-256, only what the Hub lacks is sent from here",
        )
        node_provision_parser.add_argument(
            "--role",
            choices=["night", "engine"],
            default=None,
            help=(
                "Also leave it as a night or engine node: main key, docker, the root helper sudo "
                "allows, key-only SSH, "
                "the role's setup and a readiness report (docs/dev/node.md)"
            ),
        )
        node_subparsers.add_parser(
            "prepare",
            help="(Run with sudo) the root steps of a node install, for the user who ran sudo, and nothing else",
        )
        node_certificates = node_subparsers.add_parser(
            _ARG_CERTIFICATES,
            help="Show the cluster's certificates and how long they last",
        )
        certificate_step = node_certificates.add_mutually_exclusive_group()
        certificate_step.add_argument(
            "--renew", action="store_true", help="(On the primary) issue or renew what is due"
        )
        certificate_step.add_argument(
            "--replace-primary",
            action="store_true",
            help="(On the primary) revoke its certificate and make a new one, for a copied key",
        )
        node_door = node_subparsers.add_parser(
            _ARG_DOOR,
            help="Show the cluster's door: its name, port 443 and the old model port",
        )
        door_step = node_door.add_mutually_exclusive_group()
        door_step.add_argument(
            "--install",
            action="store_true",
            help="(On the primary) open the door; asks for sudo once, and restarts one it finds",
        )
        door_step.add_argument(
            "--remove", action="store_true", help="Close the door and free port 443; asks for sudo"
        )
        door_step.add_argument(
            "--close-model-port",
            action="store_true",
            help="(On the primary) answer other machines at the door only, once every client uses it",
        )
        node_door.add_argument(
            "--name",
            help="(On the primary) give the cluster this name, for example office, and open the door",
        )
        node_door.add_argument("--yes", action="store_true", help="Never wait for a password")
        node_subparsers.add_parser(
            _ARG_WAIT,
            help="Make this machine a node that waits for a primary: it serves nothing until paired",
        )
        node_upgrade = node_subparsers.add_parser(
            _ARG_UPGRADE,
            help="Settle what this machine is after an update, or take a node into the cluster",
        )
        node_upgrade.add_argument(
            "name",
            nargs="?",
            help="(On the primary) a node paired before 0.9.12: from now on it accepts only this one",
        )
        node_upgrade.add_argument(
            "--notice",
            action="store_true",
            help="Only say what the update changed and what is left",
        )
        node_check = node_subparsers.add_parser(
            _ARG_CHECK,
            help="(On the primary) find the paired nodes, test those that are due, and show their state",
        )
        node_check.add_argument(
            "--send-model",
            metavar="NODE_ID",
            help="Copy this primary's model to one node and start it there instead",
        )
        node_subparsers.add_parser("askpass", help=argparse.SUPPRESS)
        node_job_exec_parser = node_subparsers.add_parser(
            "job-exec", help="(Run inside a job's systemd unit) carry out one job"
        )
        node_job_exec_parser.add_argument("job", help="The job id")
        node_authorize = node_subparsers.add_parser(
            _ARG_AUTHORIZE,
            help=(
                "(Run by `node add` on the other node) authorise a public key, read from standard "
                "input, for node operations only"
            ),
        )
        push_authorize = node_authorize.add_mutually_exclusive_group()
        push_authorize.add_argument("--check-primary", action="store_true", help=argparse.SUPPRESS)
        push_authorize.add_argument("--follow-primary", action="store_true", help=argparse.SUPPRESS)
        push_authorize.add_argument("--revoke-push", metavar="TAG", help=argparse.SUPPRESS)
        node_subparsers.add_parser(_ARG_ADMIN_HOP, help=argparse.SUPPRESS)
        agent_run = node_subparsers.add_parser(_ARG_AGENT_RUN, help=argparse.SUPPRESS)
        asked = agent_run.add_mutually_exclusive_group(required=True)
        asked.add_argument("--start", metavar="RUN_ID", help=argparse.SUPPRESS)
        asked.add_argument("--leave", metavar="RUN_ID", help=argparse.SUPPRESS)
        node_serve_parser = node_subparsers.add_parser(
            "serve-job",
            help="(Run by sshd as a paired key's forced command) carry out one node operation",
        )
        node_serve_parser.add_argument("--key", default=None, help="The connecting key's tag")

        # Command: ragon-admin forge (the node's Forgejo; specs/DREAMFERENCE_RAGON_FORGEJO.md §7)
        ForgeCommand.add_parser(subparsers)

        # Command: ragon-admin admin-exec (hidden): the Admin mode runner, one request on standard
        # input and one result on standard output (specs/DREAMFERENCE_RAGON_ADMIN_UI.md section 4),
        # or `--job <id>` inside `ragon-admin-job@<id>.service` (section 5.2).
        admin_exec_parser = subparsers.add_parser(_ARG_ADMIN_EXEC, help=argparse.SUPPRESS)
        admin_exec_parser.add_argument("--job", default=None, help=argparse.SUPPRESS)
        admin_exec_parser.add_argument("--read-worker", action="store_true", help=argparse.SUPPRESS)

        # Show bare help here. The ragon-profile binary owns the arguments after its
        # subcommand, including subcommand help.
        profile_parser = subparsers.add_parser(
            "profile",
            help="Measure the running model server (forwards to ragon-profile)",
        )
        profile_parser.add_argument(
            "profile_args",
            nargs=argparse.REMAINDER,
            help="Arguments passed through to the profile command",
        )

        # Command: ragon-admin desktop {run,build,status}
        #
        # The desktop app is a window, so it is a command of its own rather than an `--agent`
        # entry: nothing is exec'd and waited on here except the window itself.
        desktop_parser = subparsers.add_parser(
            "desktop", help="Ragon desktop app (a native window onto the local deployment)"
        )
        desktop_subparsers = desktop_parser.add_subparsers(
            dest="desktop_command", help="Desktop app operations"
        )
        desktop_subparsers.add_parser(
            "install",
            help="Install the desktop app's packages (Electron, from npm) and the AppArmor profile its sandbox needs",
        )
        desktop_subparsers.add_parser("run", help="Open the Ragon desktop window")
        desktop_subparsers.add_parser("build", help="Build a distributable desktop bundle")
        desktop_subparsers.add_parser(
            "status", help="Report whether the desktop app can be built and launched"
        )
        # Web access is not here. Searching and fetching are the agent's commands, `ragon-search`
        # and `ragon-fetch`: Rust binaries built from ragon-web-rs/ and installed beside `ragon`,
        # so they work from any shell without this virtualenv. `ragon-admin fetch` was retired,
        # as `ragon-admin search` was before it.

        # Command: ragon-admin gmail -- read-only mail access for the Ragon agent, in the same shape
        # as search/fetch and for the same reason (a shell command the model uses reliably). It is a
        # client of the Google service (`ragon-admin google start`), not a second IMAP path;
        # connecting an account is done in `/apps`.
        gmail_parser = subparsers.add_parser(
            "gmail", help="Search and read connected Gmail accounts (read-only)"
        )
        gmail_subparsers = gmail_parser.add_subparsers(dest="gmail_command", required=True)
        gmail_search_parser = gmail_subparsers.add_parser(
            "search", help="Search with Gmail query syntax"
        )
        gmail_search_parser.add_argument(
            "query", nargs="+", help="Gmail query, e.g. from:alice newer_than:7d"
        )
        gmail_search_parser.add_argument(
            "-n", "--max-results", type=int, default=10, help="Messages to return (max 20)"
        )
        gmail_search_parser.add_argument("--json", action="store_true", help="Emit raw JSON")
        gmail_read_parser = gmail_subparsers.add_parser(
            "read", help="Read one message by the id search printed"
        )
        gmail_read_parser.add_argument(
            "message_id", help="Message id exactly as `gmail search` printed it"
        )
        gmail_read_parser.add_argument(
            "--max-chars", type=int, default=8000, help="Body characters to print"
        )
        gmail_read_parser.add_argument("--json", action="store_true", help="Emit raw JSON")
        gmail_status_parser = gmail_subparsers.add_parser(
            "status", help="Show which accounts are connected"
        )
        gmail_status_parser.add_argument("--json", action="store_true", help="Emit raw JSON")

        # Command: ragon-admin docs (what the local file index, ragon-docs, loads at run time)
        docs_parser = subparsers.add_parser(
            "docs", help="Manage the local file index's run-time files (ragon-docs)"
        )
        docs_subparsers = docs_parser.add_subparsers(dest="docs_command")
        docs_subparsers.add_parser(
            "setup",
            help=(
                "Install PDFium, ONNX Runtime, the embedding model and OCR's models and libraries "
                "ragon-docs loads (pinned, checked)"
            ),
        )

        # Command: ragon-admin searxng (the search container behind ragon-search and the web UI)
        searxng_parser = subparsers.add_parser(
            "searxng", help="Manage the local SearXNG search container"
        )
        searxng_subparsers = searxng_parser.add_subparsers(dest="searxng_command")
        searxng_subparsers.add_parser(
            "start",
            help="Start SearXNG on 127.0.0.1:8888 (recreates one made on Docker's default bridge)",
        )
        searxng_subparsers.add_parser(
            "status", help="Show each search engine's state (ok, failing, suspended)"
        )

        # Command: ragon-admin advisor (the Advisor pair: setup, status, remove)
        advisor_parser = subparsers.add_parser(
            "advisor", help="Set up, check or remove the Advisor (two-box larger model)"
        )
        advisor_subparsers = advisor_parser.add_subparsers(dest="advisor_command")
        # On Windows, and with the switch for three Macs on, AdvisorCommand checks the words itself.
        advisor_strict = not advisor_chain and sys.platform != _WINDOWS
        advisor_setup_parser = advisor_subparsers.add_parser(
            "setup",
            help="Measure the link, download the model (every box keeps all its weight files), "
            "switch to text-only. Needs the Advisor's engine program, which releases do not include yet: without it, "
            "setup says so and changes nothing",
        )
        advisor_setup_parser.add_argument(
            "--half",
            type=int,
            choices=(0, 1),
            required=advisor_strict,
            help="Which half of the model this box runs (0 or 1)",
        )
        advisor_setup_parser.add_argument(
            "--peer", required=advisor_strict, help="The other advisor box"
        )
        if advisor_chain:
            advisor_setup_parser.add_argument(
                "--machines",
                nargs=3,
                help="Three Macs instead of two boxes, in the order of their stages; run the same command on "
                "each of them, the last one first",
            )
        advisor_setup_parser.add_argument(
            "--keep-desktop", action="store_true", help="Do not switch the box to text-only"
        )
        cls._add_windows_advisor_commands(advisor_subparsers)
        advisor_subparsers.add_parser("status", help="Show the Advisor's state")
        advisor_remove_parser = advisor_subparsers.add_parser(
            "remove", help="Remove the Advisor; the model stays on disk"
        )
        advisor_remove_parser.add_argument(
            "--purge", action="store_true", help="Also delete the model"
        )
        advisor_text_parser = advisor_subparsers.add_parser(
            "text-only", help="Switch this box to text-only (on) or back to the desktop (off)"
        )
        advisor_text_parser.add_argument(
            "state", choices=("on", "off"), help="on for text-only, off to return to the desktop"
        )

        # Command: ragon-admin google (the service behind Gmail, Drive and Calendar in /apps)
        google_parser = subparsers.add_parser(
            "google", help="Manage the local Google service (Gmail, Drive, Calendar)"
        )
        google_subparsers = google_parser.add_subparsers(dest="google_command")
        google_subparsers.add_parser(
            "start",
            help="Start the Google service on 127.0.0.1:8767 (adopts an existing container)",
        )
        google_subparsers.add_parser(
            "stop", help="Remove the Google service container; connected accounts stay stored"
        )
        google_subparsers.add_parser(
            "status", help="Show whether it runs and which accounts hold which apps"
        )

        # Command: ragon-admin adapter (LoRA adapters on the served model; RAGON_ADAPTERS §3)
        adapter_parser = AdapterCommand.add_parser(subparsers)

        # Command: ragon-admin monitor (the node's health; MONITORING §8.1)
        monitor_parser = MonitorCommand.add_parser(subparsers)

        # Command: ragon-admin peer (what a paired node reads from this one)
        peer_parser = PeerCommand.add_parser(subparsers)

        # Command: ragon-admin images (the image search sidecar and its MCP tool;
        # specs/DREAMFERENCE_RAGON_ASK.md §6)
        images_parser = subparsers.add_parser(
            "images", help="Manage image search (the image_search tool and /images/)"
        )
        images_subparsers = images_parser.add_subparsers(dest="images_command")
        images_start_parser = images_subparsers.add_parser(
            "start",
            help="Start the image search service on 127.0.0.1:8768 (SigLIP pre-filter best-effort)",
        )
        images_start_parser.add_argument(
            "--no-siglip",
            action="store_true",
            help="Skip the SigLIP pre-filter; rank the first candidates directly",
        )
        images_subparsers.add_parser(
            "stop", help="Remove the image search containers; stored images stay"
        )
        images_subparsers.add_parser(
            "status", help="Show the containers, the store and whether the tool is offered"
        )
        images_subparsers.add_parser(
            _ARG_RENEW,
            help="Replace a SigLIP container of an older version, which sends usage statistics",
        )
        images_subparsers.add_parser(
            "mcp", help="Serve the image_search tool over stdio (ragon starts this)"
        )

        # Command: ragon-admin voice (the speech-to-text sidecar behind the microphone; ASK §7)
        voice_parser = subparsers.add_parser(
            "voice", help="Manage speech-to-text for the microphone in the app and ragon web"
        )
        voice_subparsers = voice_parser.add_subparsers(dest="voice_command")
        voice_subparsers.add_parser(
            "start", help="Start speech-to-text (Whisper on the CPU) on 127.0.0.1:8100"
        )
        voice_subparsers.add_parser(
            "stop", help="Remove the speech-to-text container; its model stays cached"
        )
        voice_subparsers.add_parser("status", help="Show whether speech-to-text runs")

        # Command: ragon-admin matrix (the private homeserver behind `ragon chat`'s Matrix adapter)
        matrix_parser = subparsers.add_parser(
            "matrix",
            help="Manage the private Matrix homeserver for chatting with Ragon from a phone",
        )
        matrix_subparsers = matrix_parser.add_subparsers(dest="matrix_command")
        matrix_start_parser = matrix_subparsers.add_parser(
            "start",
            help="Start the homeserver (no route out), its loopback proxy and its way in from the phone",
        )
        matrix_start_parser.add_argument(
            "--network",
            choices=["overlay", "tailscale"],
            default=None,
            help="Where a NEW homeserver is reached: the remote-access overlay (default when set up) or Tailscale",
        )
        matrix_subparsers.add_parser(
            "stop", help="Stop the homeserver; accounts and messages are kept"
        )
        matrix_subparsers.add_parser(
            "status", help="Show the server name, the container, Tailscale and the accounts"
        )
        matrix_add_user_parser = matrix_subparsers.add_parser(
            "add-user", help="Create an account for the phone and allow it to talk to Ragon"
        )
        matrix_add_user_parser.add_argument(
            "name", help="The user name (lowercase letters, digits, . _ = -)"
        )
        matrix_push_parser = matrix_subparsers.add_parser(
            "push", help="Let push notifications leave the machine (event ids only), or not"
        )
        matrix_push_parser.add_argument(
            "state", choices=["on", "off"], help="Turn the push notifications on or off"
        )
        matrix_remove_parser = matrix_subparsers.add_parser(
            "remove", help="Delete the homeserver, every account and every message"
        )
        matrix_remove_parser.add_argument("--yes", action="store_true", help="Confirm the deletion")

        # Command: ragon-admin remote (reaching the node from outside the LAN, REMOTE_ACCESS spec)
        remote_parser = subparsers.add_parser(
            "remote",
            help="Reach this node from outside the LAN: a NetBird overlay run here, one rented relay box",
        )
        remote_subparsers = remote_parser.add_subparsers(dest="remote_command")
        remote_setup_parser = remote_subparsers.add_parser(
            "setup",
            help="Set up (or update) the control plane here, the box over SSH, the tunnel, and this node's peer",
        )
        remote_setup_parser.add_argument(
            "dns_name", help="The box's public DNS name; `ssh <name>` must log in"
        )
        remote_setup_parser.add_argument(
            "--yes", action="store_true", help="Do not ask; never wait for a sudo password"
        )
        remote_setup_parser.add_argument(
            "--ssh",
            dest="ssh_to",
            metavar="DESTINATION",
            help="Your SSH Host alias for the box, when `ssh <dns_name>` itself "
            "does not log in "
            "(remembered; never an address)",
        )
        remote_setup_parser.add_argument(
            "--ca-scope",
            default=None,
            metavar="DOMAIN",
            help="The domain the node's new CA may sign under "
            "(default: the parent of the box's name)",
        )
        remote_setup_parser.add_argument(
            "--narrow-ca",
            action="store_true",
            help="Remake a wide (pre-0.9.11) CA, or one that does not name its curve, "
            "constrained to the box's and the relay's names "
            "and reissue the certificates; every enrolled client must join again",
        )
        remote_setup_parser.add_argument(
            "--box-only",
            action="store_true",
            help="Deploy the box and stop: nothing runs on this node "
            "(no container, tunnel or sudo)",
        )
        remote_subparsers.add_parser(
            "status", help="Show the tunnel, the box's units, the certificates and the peers"
        )
        remote_remove_parser = remote_subparsers.add_parser(
            "remove",
            help="Remove the box's relay and haproxy and the tunnel; keep the CA and the enrolments",
        )
        remote_remove_parser.add_argument(
            "--purge",
            action="store_true",
            help="Also delete the control plane, the CA and every enrolment",
        )
        remote_remove_parser.add_argument("--yes", action="store_true", help="Do not ask")
        remote_code_parser = remote_subparsers.add_parser(
            "code",
            help="Print a one-time code and wait for one client to enrol with it on this LAN",
        )
        remote_code_parser.add_argument(
            "--bundle-file",
            metavar="PATH",
            default=None,
            help="Instead: write one ephemeral peer's bundle (one-use, 10-minute key) to a new 0600 file, "
            "no code and no listener (an off-LAN test runner)",
        )
        remote_code_parser.add_argument(
            "--ttl",
            metavar="DURATION",
            default=None,
            help="With --bundle-file: an ordinary peer's key that waits this long (90m, 2h; at most 24h), "
            "still one use; unused, it expires by itself",
        )
        remote_code_parser.add_argument(
            "--join",
            action="store_true",
            help="With --bundle-file: write the one line that installs NetBird and joins on a new machine "
            "with no ragon (2h unless --ttl)",
        )
        remote_code_parser.add_argument(
            "--name",
            default="",
            help="With --join: the new machine's name in the overlay (one DNS label)",
        )
        remote_code_parser.add_argument(
            "--ssh-user",
            default="",
            help="With --join: the account for the machine's gx10-remote ssh alias",
        )
        remote_subparsers.add_parser("peers", help="List the enrolled peers")
        remote_revoke_parser = remote_subparsers.add_parser(
            "revoke", help="Delete a peer: its key is forgotten; it can rejoin only on the LAN"
        )
        remote_revoke_parser.add_argument(
            "peer", help="The peer's name or overlay name (or a prefix)"
        )
        remote_hooks_parser = remote_subparsers.add_parser(
            "hooks",
            help="The hooks name for KakaoTalk's inbound path: on, off, status",
        )
        remote_hooks_subparsers = remote_hooks_parser.add_subparsers(dest="hooks_command")
        remote_hooks_on_parser = remote_hooks_subparsers.add_parser(
            "on",
            help="Make hooks.<domain>: DNS, its own certificate, the box's haproxy rule, the tunnel's second port",
        )
        remote_hooks_on_parser.add_argument(
            "--name", default=None, help="The hooks name (default hooks.<the box's parent domain>)"
        )
        remote_hooks_on_parser.add_argument(
            "--staging",
            action="store_true",
            help="Test against Let's Encrypt's staging CA; nothing is served or opened",
        )
        remote_hooks_subparsers.add_parser(
            "off", help="Close the name: the box and tunnel first, then the records and certificate"
        )
        remote_hooks_subparsers.add_parser(
            "status", help="Whether the name is open and presents this node's current certificate"
        )
        remote_certificate_parser = remote_subparsers.add_parser(
            "certificate",
            help="The control plane's public certificate for the box's name (Let's Encrypt, DNS-01 here)",
        )
        remote_certificate_subparsers = remote_certificate_parser.add_subparsers(
            dest="certificate_command"
        )
        remote_certificate_issue_parser = remote_certificate_subparsers.add_parser(
            "issue",
            help="Get it and serve it from the control plane; renewed daily by a user timer",
        )
        remote_certificate_issue_parser.add_argument(
            "--staging",
            action="store_true",
            help="Test against Let's Encrypt's staging CA; its certificate is never served",
        )
        remote_certificate_relay_parser = remote_certificate_subparsers.add_parser(
            "relay",
            help="Give the relay its own public certificate under its own name (relay.<domain>)",
        )
        remote_certificate_relay_parser.add_argument(
            "--staging",
            action="store_true",
            help="Test against Let's Encrypt's staging CA; nothing changes on the box",
        )
        remote_certificate_relay_parser.add_argument(
            "--name",
            default=None,
            help="The relay's name (default: relay. and the box's parent domain)",
        )
        remote_certificate_subparsers.add_parser(
            "relay-off", help="Put the node CA's certificate and the box's name back on the relay"
        )
        remote_certificate_subparsers.add_parser(
            "renew", help="Renew them when due (the timer's command)"
        )
        remote_certificate_subparsers.add_parser(
            "off", help="Serve the node CA's certificate again and stop renewing"
        )

        # Command: ragon-admin web
        web_parser = subparsers.add_parser(
            "web", help="Launch Web Canvas UI interactive pair-programming pane"
        )
        web_parser.add_argument("--port", type=int, default=8501, help="Port for Web Canvas UI")
        web_subparsers = web_parser.add_subparsers(dest="web_command")
        web_public_parser = web_subparsers.add_parser(
            _ARG_PUBLIC,
            help="The page on the internet: setup, enable, disable, status, renew (docs/nodes/public-page.md)",
        )
        web_public_subparsers = web_public_parser.add_subparsers(dest="public_command")
        setup_public = web_public_subparsers.add_parser(
            "setup", help="Set up the relay box's half of the page over your own SSH"
        )
        setup_public.add_argument("--name", required=True, help="The page's public name")
        setup_public.add_argument(
            "--box", default=None, help="The box's DNS name (the one of `remote setup` by default)"
        )
        setup_public.add_argument(
            "--ssh", default=None, help="The SSH destination that logs in on the box"
        )
        setup_public.add_argument(
            "--no-box-log", action="store_true", help="Keep no connection log on the box"
        )
        setup_public.add_argument("--yes", action="store_true", help="Do not ask before starting")
        remove_public = web_public_subparsers.add_parser(
            "remove", help="Take the page's route off the relay box"
        )
        remove_public.add_argument("--yes", action="store_true", help="Do not ask before starting")
        remove_public.add_argument(
            "--box-gone",
            action="store_true",
            help="The box no longer exists: forget its route here",
        )
        enable_public = web_public_subparsers.add_parser(
            "enable", help="Put the page on the internet (asks for a typed confirmation first)"
        )
        enable_public.add_argument(
            "--name", default=None, help="The page's public name (the one of the route by default)"
        )
        enable_public.add_argument(
            "--staging",
            action="store_true",
            help="Try it with the authority's staging service, whose certificates browsers refuse",
        )
        web_public_subparsers.add_parser(
            "disable", help="Turn the page off: stop its route and end every internet session"
        ).add_argument(
            "--forget", action="store_true", help="Delete the page's certificate and key too"
        )
        web_public_subparsers.add_parser(
            "schedule-renewal", help="Arm the renewal timer for the running public page"
        )
        public_log = web_public_subparsers.add_parser(
            "log", help="The newest lines of the internet page's access log"
        )
        public_log.add_argument(
            "--failures", action="store_true", help="Show only refused requests"
        )
        public_log.add_argument(
            "--lines", type=int, default=100, help="How many of the newest lines (default: 100)"
        )
        web_public_subparsers.add_parser("status", help="The certificate, the setting, the timer")
        web_public_subparsers.add_parser(
            "renew", help="What the renewal timer runs: renew when due, send the expiry notice"
        )
        for bar, said in (
            ("deny", "Bar an account from the internet sign-in (PW-6); it stays valid on the LAN"),
            ("allow", "Lift an account's internet bar"),
            ("unlock", "Lift an account's sign-in lockout"),
        ):
            web_public_subparsers.add_parser(bar, help=said).add_argument(
                "user", help="The account name"
            )
        cls._add_public_name_parser(web_public_subparsers)
        cloud_parser = cls._add_cloud_parser(subparsers)

        # Kept on the parser so run_cli can print a group's help when no subcommand is given.
        # Without it `ragon-admin server` (or clear, model, …) matched no branch and exited 0
        # having printed nothing; desktop and ragon named locals of build_parser and hit NameError.
        parser.command_groups = {  # type: ignore[attr-defined]
            "model": (model_parser, "model_command"),
            "main-model": (main_model_parser, "main_model_command"),
            "clear": (clear_parser, "clear_command"),
            "server": (server_parser, "server_command"),
            "desktop": (desktop_parser, "desktop_command"),
            "searxng": (searxng_parser, "searxng_command"),
            "advisor": (advisor_parser, "advisor_command"),
            "docs": (docs_parser, "docs_command"),
            _ARG_BROWSER: (browser_parser, "browser_command"),
            "google": (google_parser, "google_command"),
            "images": (images_parser, "images_command"),
            ADAPTER_COMMAND: (adapter_parser, "adapter_command"),
            MONITOR_COMMAND: (monitor_parser, "monitor_command"),
            PEER_COMMAND: (peer_parser, "peer_command"),
            "voice": (voice_parser, "voice_command"),
            "matrix": (matrix_parser, "matrix_command"),
            "remote": (remote_parser, "remote_command"),
            CLOUD_COMMAND: (cloud_parser, "cloud_command"),
        }
        if diffusion_model_parser is not None:
            parser.command_groups["diffusion-model"] = (  # type: ignore[attr-defined]
                diffusion_model_parser,
                "diffusion_model_command",
            )
        # The outer parser is the one that refuses an unknown option, also one of a subcommand.
        advisor_parsers = [parser, advisor_parser, *advisor_subparsers.choices.values()]
        cls._say_advisor_comes_later(advisor_parsers if advisor_later else [])
        return parser

    @staticmethod
    def _add_global_options(parser: argparse.ArgumentParser) -> None:
        """Adds the options that come before the command."""
        parser.add_argument(
            "--config",
            default=None,
            help="Path to custom Ragon config file (.toml, .yaml or .json)",
        )
        parser.add_argument(
            "--agent",
            type=RemovedRunners.argument,
            choices=_AGENT_CHOICES,
            default=None,
            help="Select primary AI agent runner (default: codex)",
        )
        parser.add_argument(
            "--hf-token",
            default=None,
            help="HuggingFace API access token (or set via HF_TOKEN env var)",
        )

    @staticmethod
    def _add_windows_advisor_commands(
        advisor_subparsers: "argparse._SubParsersAction[argparse.ArgumentParser]",
    ) -> None:
        """Register the lifecycle commands of the Windows service."""
        if sys.platform == _WINDOWS:
            for verb in ("start", "stop", "restart"):
                advisor_subparsers.add_parser(verb)

    @staticmethod
    def _say_advisor_comes_later(parsers: list[argparse.ArgumentParser]) -> None:
        """Adds the release sentence to the usage, which argparse prints for `--help` and an error."""
        from dreamference.advisor.native_node import WINDOWS_LATER

        for each in parsers:
            usage = each.format_usage().removeprefix("usage: ").strip()
            each.usage = f"{usage}\n\n{WINDOWS_LATER}"

    @classmethod
    def _add_public_name_parser(
        cls,
        subparsers: "argparse._SubParsersAction[argparse.ArgumentParser]",
    ) -> None:
        """Add `ragon-admin web public name claim|update|release` (PUBLIC_WEB PW-17).

        Args:
            subparsers: The `web public` subparsers action.
        """
        name_parser = subparsers.add_parser(
            _ARG_NAME,
            help="A name on a configured name service (off by default: `[features] public_names`)",
        )
        verbs = name_parser.add_subparsers(dest="name_command", required=True)
        claim = verbs.add_parser("claim", help="Claim a name for the relay box; names are public")
        claim.add_argument("name", help="3 to 32 letters, digits and hyphens")
        update = verbs.add_parser(
            "update", help="Tell the name service the relay box's new address"
        )
        release = verbs.add_parser(
            "release", help="Give the name back, or give up a claim that was never answered"
        )
        for verb_parser in (claim, update):
            verb_parser.add_argument(
                "--address", required=True, help="The relay box's public IP address"
            )
        for verb_parser in (claim, update, release):
            verb_parser.add_argument(
                "--service",
                default=None,
                help="The name service's https address (required unless `RAGON_NAME_SERVICE` is set)",
            )

    @classmethod
    def _add_cloud_parser(
        cls,
        subparsers: "argparse._SubParsersAction[argparse.ArgumentParser]",
    ) -> argparse.ArgumentParser:
        """Add `ragon-admin cloud` subcommands (`on`, `off`, `status`, `image`, `tick`, ...).

        Args:
            subparsers: Top-level subparsers action.

        Returns:
            argparse.ArgumentParser: The `cloud` group parser.
        """
        cloud_parser = subparsers.add_parser(
            CLOUD_COMMAND,
            help="Turn cloud tasks on or off on this node and manage task environments",
        )
        subs = cloud_parser.add_subparsers(dest="cloud_command")
        for verb, desc in (
            (_CLOUD_ON, "Enable cloud tasks on this node's gate"),
            (_CLOUD_OFF, "Disable cloud tasks on this node's gate"),
            (_CLOUD_STATUS, "Show cloud-task switch, role, environments and queues"),
            (_CLOUD_TICK, "Claim waiting spooled jobs and retry held reports once"),
        ):
            sub = subs.add_parser(verb, help=desc)
            sub.add_argument("--json", action="store_true", help="Emit JSON output")
        image_p = subs.add_parser(_CLOUD_IMAGE, help="Build the image cloud tasks run in")
        image_p.add_argument("--base", default=None, help="Base image instead of Ubuntu 24.04")
        image_p.add_argument("--json", action="store_true", help="Emit JSON output")
        env_parser = subs.add_parser(_CLOUD_ENVS, help="Manage primary cloud-task environments")
        env_subs = env_parser.add_subparsers(dest="cloud_env_command")
        add_p = env_subs.add_parser(_CLOUD_ADD, help="Register a named git repository environment")
        add_p.add_argument("label", help="Environment label")
        add_p.add_argument("repo_url", help="Remote git repository URL")
        add_p.add_argument("--setup", default="", help="Optional bounded setup script")
        add_p.add_argument("--json", action="store_true", help="Emit JSON output")
        list_p = env_subs.add_parser(_CLOUD_LIST, help="List registered environments")
        list_p.add_argument("--json", action="store_true", help="Emit JSON output")
        rm_p = env_subs.add_parser(_CLOUD_REMOVE, help="Remove an unused environment")
        rm_p.add_argument("env_id", help="Environment identifier (env_<hex>)")
        rm_p.add_argument("--json", action="store_true", help="Emit JSON output")
        return cloud_parser

    @classmethod
    def _run_cloud_cli(cls, args: argparse.Namespace) -> int:
        """Dispatch `ragon-admin cloud` subcommands and print the outcome."""
        import json

        from dreamference.admin import cloud_actions

        verb = getattr(args, "cloud_command", None) or ""
        if verb in (_CLOUD_ON, _CLOUD_OFF):
            code, doc = (
                cloud_actions.turn_on()
                if verb == _CLOUD_ON
                else cloud_actions.set_cloud_enabled(False)
            )
            if code == 0:
                timer = cloud_actions.ConsumerTimer.switch(verb == _CLOUD_ON)
                doc["consumer_timer"] = timer
                if timer == cloud_actions.TIMER_FAILED:
                    # Nothing would claim the jobs: undo the switch instead of saying "on".
                    cloud_actions.set_cloud_enabled(False)
                    code = 1
                    doc.update(
                        ok=False,
                        enabled=False,
                        error="The job consumer's timer did not start; cloud tasks stay off.",
                    )
        elif verb == _CLOUD_STATUS:
            code, doc = cloud_actions.cloud_status()
        elif verb == _CLOUD_IMAGE:
            code, doc = cloud_actions.build_image(args.base)
        elif verb == _CLOUD_TICK:
            code, doc = cloud_actions.consumer_tick()
        elif verb == _CLOUD_ENVS:
            code, doc = cls._run_cloud_env_cli(args)
        else:
            print("usage: ragon-admin cloud {on,off,status,image,tick,environments}")
            return 2
        if getattr(args, "json", False):
            print(json.dumps(doc))
        elif not doc.get("ok"):
            print(f"error: {doc.get('error', 'cloud command failed')}")
        else:
            print(json.dumps(doc, indent=2))
        return code

    @staticmethod
    def _run_agent_run(start: str | None, leave: str | None) -> int:
        """Answer the automation scheduler about one run's place; standard output is its protocol."""
        from dreamference.node.agent_runs.automation_place import AutomationPlace

        if leave is not None:
            return AutomationPlace.leave(leave)
        return AutomationPlace.ask(start or "", sys.stdin, lambda word: print(word, flush=True))

    @staticmethod
    def _run_cloud_env_cli(args: argparse.Namespace) -> tuple[int, dict[str, Any]]:
        """Dispatch `ragon-admin cloud environments {add,list,remove}`."""
        from dreamference.admin import cloud_actions

        sub = getattr(args, "cloud_env_command", None) or ""
        if sub == _CLOUD_ADD:
            return cloud_actions.environment_add(args.label, args.repo_url, args.setup)
        if sub == _CLOUD_LIST:
            return cloud_actions.environment_list()
        if sub == _CLOUD_REMOVE:
            return cloud_actions.environment_remove(args.env_id)
        return 2, {"ok": False, "error": "usage: ragon-admin cloud environments {add,list,remove}"}

    @classmethod
    def _add_browser_parser(
        cls,
        subparsers: "argparse._SubParsersAction[argparse.ArgumentParser]",
    ) -> argparse.ArgumentParser:
        """Add `ragon-admin browser` subcommands (`install`/`setup`, `status`).

        Args:
            subparsers: Top-level subparsers action.

        Returns:
            argparse.ArgumentParser: The `browser` group parser.
        """
        browser_parser = subparsers.add_parser(
            _ARG_BROWSER,
            help="Install or inspect the pinned clean Chromium build used by ragon-browser",
        )
        browser_subparsers = browser_parser.add_subparsers(
            dest="browser_command",
            help="Clean browser commands",
        )
        install_parser = browser_subparsers.add_parser(
            _ARG_INSTALL,
            aliases=[_ARG_SETUP],
            help=(
                "Download or unpack the pinned Chrome for Testing build into "
                "$CODEX_HOME/browser/bin. "
                "On macOS the browser runs without the sandbox confinement other platforms add"
            ),
        )
        install_parser.add_argument(
            "--from",
            dest="archive",
            default=None,
            metavar="ARCHIVE",
            help="Unpack from a local Chrome for Testing .zip archive (offline / air-gapped)",
        )
        install_parser.add_argument(
            "--force",
            action="store_true",
            help="Reinstall even if the pinned clean browser is already installed",
        )
        browser_subparsers.add_parser(
            _ARG_STATUS,
            help="Show pinned clean-browser installation, system candidates and sandbox status",
        )
        return browser_parser

    @classmethod
    def _run_browser(cls, args: argparse.Namespace) -> int:
        """Execute `ragon-admin browser install|setup|status`.

        Args:
            args: Parsed CLI namespace.

        Returns:
            int: Process exit code.
        """
        from dreamference.runner.clean_browser_installer import CleanBrowserInstaller

        command = getattr(args, "browser_command", None)
        if command in (_ARG_INSTALL, _ARG_SETUP):
            return 0 if CleanBrowserInstaller.install(archive=args.archive, force=args.force) else 1
        if command == _ARG_STATUS:
            return CleanBrowserInstaller.status()
        print("usage: ragon-admin browser {install,status}")
        return 2

    @classmethod
    def night_every_shorthand(cls, argv: list[str]) -> list[str]:
        """`night every --<cadence> …` read as `night every add --<cadence> …` (DESKTOP §16 B42).

        Only when `night every` are the first two words after the global options and a cadence
        flag follows them; anything else (`list`, `drop`, `add`, `--help`, task words) is left as it is.

        Args:
            argv: The arguments.

        Returns:
            The arguments, with `add` inserted where the shorthand is used.
        """
        at = 0
        while at < len(argv):
            option, joined, _ = argv[at].partition("=")
            if option not in ("--config", "--agent", "--hf-token"):
                break
            # `--config x.toml` is two words, `--config=x.toml` one.
            at += 1 if joined else 2
        cadences = ("--daily", "--weekly", "--days", "--every", "--monthly")
        flag = argv[at + 2 : at + 3]
        if argv[at : at + 2] == ["night", "every"] and flag and flag[0].split("=")[0] in cadences:
            return [*argv[: at + 2], "add", *argv[at + 2 :]]
        return argv

    @classmethod
    def _node_remove(cls, args: argparse.Namespace) -> int:
        """Carries out `node remove`; returns its exit code."""
        from dreamference.accounts.accounts_store import AccountsStore
        from dreamference.node.node_remove import NodeRemove

        if not (args.yes or args.local_only) and (
            question := NodeRemove.question(args.name, wipe=args.wipe)
        ):
            cls._confirm_node_remove(question, args.name)
        outcome = NodeRemove.remove(
            args.name, AccountsStore(), wipe=args.wipe, local_only=args.local_only
        )
        print(outcome["message"])
        unconfirmed = outcome.get("unconfirmed")
        # A node that is off is removed all the same; the message says what is still on it.
        complete = not set(unconfirmed or ()) - {"cluster-secrets", "node-key"}
        return 0 if outcome["removed"] and complete else 1

    @staticmethod
    def _confirm_node_remove(question: str, name: str) -> None:
        """Asks before a node is removed; anything but a yes ends the command with nothing changed."""
        from dreamference.node.node_remove import MESSAGES

        if not sys.stdin.isatty():
            print(f"{question}\n{MESSAGES['node.remove.not_asked'].format(name=name)}")
            sys.exit(1)
        print(question)
        try:
            answer = input("Remove it? [y/N] ")
        except (EOFError, KeyboardInterrupt):
            answer = ""
        if answer.strip().lower() not in ("y", "yes"):
            print(MESSAGES["node.remove.declined"])
            sys.exit(1)

    @classmethod
    def _legacy_pairing_notice(cls, command: str) -> None:
        """Names a legacy pairing command's replacement on stderr, so what it prints stays as it was."""
        from dreamference.node.node_settings import NodeSettings

        notice = NodeSettings.legacy_pairing_notice(command)
        if notice:
            print(notice, file=sys.stderr)

    @classmethod
    def _inspect_resolve_model(cls, session, vllm_host: str, headers: dict) -> tuple[str, str]:
        """Asks the server which model it runs.

        Args:
            session: The shared requests session for the local server.
            vllm_host (str): The model server's base URL.
            headers (dict): The request headers, with the node's key where it may be sent.

        Returns:
            tuple[str, str]: The model name and its context length, or "Unknown".

        Raises:
            ValueError: The server names no model; the text says why.
        """
        import requests

        from dreamference.night_shift.night_shift_host import NightShiftHost

        try:
            # Not followed when it moves: requests can hand the node's key on to another port.
            response = session.get(
                f"{vllm_host}/v1/models", headers=headers, timeout=5, allow_redirects=False
            )
            if response.status_code in (401, 403):
                raise ValueError("wants a key for its model list")
            if response.status_code != _HTTP_OK:
                raise ValueError("does not answer with a model list")
            listing = response.json()
        except requests.exceptions.RequestException as error:
            raise ValueError("does not answer with a model list") from error
        model = NightShiftHost.first_listed(listing)
        return model["id"], str(model.get("max_model_len", "Unknown"))

    @classmethod
    def _inspect_probe_reasoning(
        cls, session, api_base: str, model_name: str, headers: dict
    ) -> bool:
        """Checks whether the model answers with a thinking channel.

        Args:
            session: The shared requests session for the local server.
            api_base (str): The server's chat completions URL.
            model_name (str): The served model's id.
            headers (dict): The request headers.

        Returns:
            bool: True if a reasoning span came back.
        """
        # Check reasoning capability
        is_reasoning = False
        payload_reasoning: dict[str, Any] = {
            "model": model_name,
            "messages": [
                {
                    "role": "user",
                    "content": "How many Rs are in strawberry? Think step by step.",
                }
            ],
            "max_tokens": 50,
            "temperature": 0.1,
        }
        try:
            r_response = session.post(api_base, json=payload_reasoning, headers=headers, timeout=15)
            if r_response.status_code == _HTTP_OK:
                msg = r_response.json().get("choices", [{}])[0].get("message", {})
                content = msg.get("content") or ""
                if _ARG_THINK in content or msg.get("reasoning_content") or msg.get("reasoning"):
                    is_reasoning = True
        except _PROBE_ERRORS:
            pass
        return is_reasoning

    @classmethod
    def _inspect_probe_roles(cls, session, api_base: str, model_name: str, headers: dict) -> str:
        """Checks which chat roles the server accepts.

        Args:
            session: The shared requests session for the local server.
            api_base (str): The server's chat completions URL.
            model_name (str): The served model's id.
            headers (dict): The request headers.

        Returns:
            str: The accepted roles, comma separated, or "Unknown".
        """
        # Check supported roles
        supported_roles = []
        test_roles = {
            "system": [
                {"role": "system", "content": "You are a helpful assistant."},
                {"role": "user", "content": "Hi"},
            ],
            "user": [{"role": "user", "content": "Hi"}],
            "assistant": [
                {"role": "user", "content": "Hi"},
                {"role": "assistant", "content": "Hello"},
                {"role": "user", "content": "Next"},
            ],
            "tool": [
                {"role": "user", "content": "Do it"},
                {
                    "role": "assistant",
                    "content": "doing",
                    "tool_calls": [
                        {
                            "id": "call_1",
                            "type": "function",
                            "function": {"name": "test", "arguments": "{}"},
                        }
                    ],
                },
                {"role": "tool", "content": "done", "tool_call_id": "call_1"},
            ],
        }
        for role, msgs in test_roles.items():
            payload_role: dict[str, Any] = {
                "model": model_name,
                "messages": msgs,
                "max_tokens": 1,
            }
            try:
                resp = session.post(api_base, json=payload_role, headers=headers, timeout=5)
                if resp.status_code == _HTTP_OK:
                    supported_roles.append(role)
            except _PROBE_ERRORS:
                pass
        return ", ".join(supported_roles) if supported_roles else "Unknown"

    @classmethod
    def _inspect_probe_chatml(cls, session, api_base: str, model_name: str, headers: dict) -> bool:
        """Checks whether the model can print a ChatML tag.

        Args:
            session: The shared requests session for the local server.
            api_base (str): The server's chat completions URL.
            model_name (str): The served model's id.
            headers (dict): The request headers.

        Returns:
            bool: True if the tag came back.
        """
        # Check ChatML tag support
        supports_chatml = False
        payload_chatml: dict[str, Any] = {
            "model": model_name,
            "messages": [
                {
                    "role": "user",
                    "content": "Print the ChatML tag '<|im_start|>' exactly as written.",
                }
            ],
            "max_tokens": 100,
            "temperature": 0,
            **_INSPECT_NO_THINKING,
        }
        try:
            c_response = session.post(api_base, json=payload_chatml, headers=headers, timeout=15)
            if c_response.status_code == _HTTP_OK:
                msg = c_response.json().get("choices", [{}])[0].get("message", {})
                content = msg.get("content") or ""
                if _ARG_IM_START in content:
                    supports_chatml = True
        except _PROBE_ERRORS:
            pass
        return supports_chatml

    @classmethod
    def _inspect_probe_artifact(
        cls, session, api_base: str, model_name: str, headers: dict
    ) -> bool:
        """Checks whether the model uses antArtifact tags.

        Args:
            session: The shared requests session for the local server.
            api_base (str): The server's chat completions URL.
            model_name (str): The served model's id.
            headers (dict): The request headers.

        Returns:
            bool: True if the tag came back.
        """
        # Check antArtifact support
        supports_artifact = False
        payload_artifact: dict[str, Any] = {
            "model": model_name,
            "messages": [
                {
                    "role": "user",
                    "content": "Create a one line python script and wrap it in <antArtifact> tags.",
                }
            ],
            "max_tokens": 100,
            "temperature": 0,
            **_INSPECT_NO_THINKING,
        }
        try:
            a_response = session.post(api_base, json=payload_artifact, headers=headers, timeout=15)
            if a_response.status_code == _HTTP_OK:
                msg = a_response.json().get("choices", [{}])[0].get("message", {})
                content = msg.get("content") or ""
                if _ARG_ANTARTIFACT in content:
                    supports_artifact = True
        except _PROBE_ERRORS:
            pass
        return supports_artifact

    @classmethod
    def _inspect_probe_tags(cls, session, api_base: str, model_name: str, headers: dict) -> str:
        """Asks the model which XML tags it uses.

        Args:
            session: The shared requests session for the local server.
            api_base (str): The server's chat completions URL.
            model_name (str): The served model's id.
            headers (dict): The request headers.

        Returns:
            str: The tags, comma separated, or "None detected".
        """
        # Check tags supported by the model by asking it directly
        supported_tags = []
        payload_tags: dict[str, Any] = {
            "model": model_name,
            "messages": [
                {
                    "role": "user",
                    "content": "Analyze your own architecture and output the exact XML tags you use for tool "
                    "calling, reasoning, and artifacts (e.g. <tool_call>, <think>, "
                    "<answer>). Output ONLY a comma "
                    "separated list of tags, with no other text.",
                }
            ],
            "max_tokens": 50,
            "temperature": 0,
            "top_p": 0.01,
            "seed": 42,
            **_INSPECT_NO_THINKING,
        }
        try:
            t_response = session.post(api_base, json=payload_tags, headers=headers, timeout=15)
            if t_response.status_code == _HTTP_OK:
                msg = t_response.json().get("choices", [{}])[0].get("message", {})
                content = msg.get("content") or ""
                import re

                tags = re.findall(r"<\|?[a-zA-Z0-9_]+\|?>", content)
                unique_tags = sorted(set(tags))
                supported_tags = unique_tags
        except _PROBE_ERRORS:
            pass
        return ", ".join(supported_tags) if supported_tags else "None detected"

    @classmethod
    def _inspect_probe_streaming(
        cls, session, api_base: str, model_name: str, headers: dict
    ) -> dict[str, Any]:
        """Checks streaming and measures time to first token and the decode rate.

        Args:
            session: The shared requests session for the local server.
            api_base (str): The server's chat completions URL.
            model_name (str): The served model's id.
            headers (dict): The request headers.

        Returns:
            dict[str, Any]: "supports", "ttft" and "decode_tps".
        """
        #
        # One stream yields all three, so the decode figure is free. The prompt is a coding
        # task on purpose: on a speculative-decoding server the workload decides the
        # number, because acceptance on code runs roughly twice what it does on prose, and
        # a figure taken from "Say 'Test'" would describe nothing this project does.
        # A dict the reader fills as it goes: an error part way through the stream keeps what it
        # had measured by then.
        stream: dict[str, Any] = {"supports": False, "ttft": 0.0, "decode_tps": 0.0}
        payload_stream: dict[str, Any] = {
            "model": model_name,
            "messages": [
                {
                    "role": "user",
                    "content": "Write a Python function that reverses a linked list. Code only.",
                }
            ],
            "max_tokens": 128,
            "temperature": 0,
            "stream": True,
            "stream_options": {"include_usage": True},
        }
        try:
            start_stream = time.time()
            # `with` rather than a bare call: this probe measures time-to-first-token and
            # then breaks, deliberately abandoning the rest of the body. A streamed
            # response whose body is never finished holds its connection open, and the
            # server's FIN then leaves the socket in CLOSE-WAIT for the life of the
            # process — `ragon-admin main-model inspect` was leaking one per probe.
            with session.post(
                api_base, json=payload_stream, headers=headers, timeout=15, stream=True
            ) as s_response:
                if s_response.status_code == _HTTP_OK:
                    cls._inspect_read_stream(s_response, start_stream, stream)
        except _PROBE_ERRORS:
            pass
        return stream

    @classmethod
    def _inspect_read_stream(cls, s_response, start_stream: float, stream: dict[str, Any]) -> None:
        """Reads a streamed completion and records what it shows in `stream`.

        Args:
            s_response: The open streamed response.
            start_stream (float): When the request was sent, from `time.time()`.
            stream (dict[str, Any]): Updated in place: "supports", "ttft" and "decode_tps".
        """
        import json as _json

        decode_tokens = 0
        for line in s_response.iter_lines():
            if not line:
                continue
            decoded_line = line.decode("utf-8")
            if not decoded_line.startswith("data: "):
                continue
            if decoded_line == _ARG_DATA_DONE:
                break
            if not stream["supports"]:
                stream["ttft"] = time.time() - start_stream
                stream["supports"] = True
            # The usage chunk arrives last and carries the authoritative token
            # count, which beats counting deltas: with speculative decoding a
            # single chunk can carry several accepted tokens.
            try:
                chunk = _json.loads(decoded_line[len("data: ") :])
            except ValueError:
                continue
            usage = chunk.get("usage") or {}
            if usage.get("completion_tokens"):
                decode_tokens = int(usage["completion_tokens"])
        elapsed = time.time() - start_stream
        # Subtract TTFT so this reports decode rate rather than end-to-end
        # throughput; prefill is a separate cost and already shown above.
        if decode_tokens > 1 and elapsed > stream["ttft"]:
            stream["decode_tps"] = (decode_tokens - 1) / (elapsed - stream["ttft"])

    @classmethod
    def _inspect_probe_moe(cls, model_name: str) -> str:
        """Tells whether the model is MoE, from its Hugging Face config or else its name.

        Args:
            model_name (str): The served model's id.

        Returns:
            str: "Yes", "No", "Yes (heuristic)" or "Unknown".
        """
        import requests

        # Check if model is MoE via HF config
        unknown = "Unknown"
        is_moe = unknown
        try:
            # An air-gapped node asks nobody: the name decides.
            hf_resp = (
                None
                if cls._is_airgapped()
                else requests.get(
                    f"https://huggingface.co/{model_name}/raw/main/config.json", timeout=3
                )
            )
            if hf_resp is not None and hf_resp.status_code == _HTTP_OK:
                model_cfg = hf_resp.json()
                moe_keys = [
                    "num_experts_per_tok",
                    "num_local_experts",
                    "moe_dim",
                    "n_routed_experts",
                    "num_experts",
                ]
                if (
                    any(k in model_cfg for k in moe_keys)
                    or _ARG_MOE in model_cfg.get("model_type", "").lower()
                ):
                    is_moe = "Yes"
                else:
                    is_moe = "No"
        except _PROBE_ERRORS:
            pass
        # No config read (no network, or a 404 for an alias or a private repo): the name.
        if is_moe == unknown:
            name_lower = model_name.lower()
            if any(
                x in name_lower
                for x in [
                    "moe",
                    "mixtral",
                    "deepseek-coder-v2",
                    "deepseek-v3",
                    "deepseek-r1",
                ]
            ):
                is_moe = "Yes (heuristic)"
        return is_moe

    @classmethod
    def _inspect_probe_tools(cls, session, api_base: str, model_name: str, headers: dict) -> bool:
        """Checks whether the model makes a tool call when offered a tool.

        Args:
            session: The shared requests session for the local server.
            api_base (str): The server's chat completions URL.
            model_name (str): The served model's id.
            headers (dict): The request headers.

        Returns:
            bool: True if a tool call came back.
        """
        # Check Tool Calling Capability
        supports_tools = False
        payload_tool_test: dict[str, Any] = {
            "model": model_name,
            "messages": [{"role": "user", "content": "What is the weather in Tokyo?"}],
            "tools": [
                {
                    "type": "function",
                    "function": {
                        "name": "get_weather",
                        "description": "Get current weather",
                        "parameters": {
                            "type": "object",
                            "properties": {"location": {"type": "string"}},
                            "required": ["location"],
                        },
                    },
                }
            ],
            "max_tokens": 150,
            "temperature": 0,
        }
        try:
            tool_resp = session.post(api_base, json=payload_tool_test, headers=headers, timeout=15)
            if tool_resp.status_code == _HTTP_OK:
                msg = tool_resp.json().get("choices", [{}])[0].get("message", {})
                if msg.get("tool_calls"):
                    supports_tools = True
        except _PROBE_ERRORS:
            pass
        return supports_tools

    @classmethod
    def _inspect_probe_json(cls, session, api_base: str, model_name: str, headers: dict) -> bool:
        """Checks whether the server accepts JSON mode.

        Args:
            session: The shared requests session for the local server.
            api_base (str): The server's chat completions URL.
            model_name (str): The served model's id.
            headers (dict): The request headers.

        Returns:
            bool: True if the request succeeded.
        """
        # Check JSON Mode
        supports_json = False
        payload_json: dict[str, Any] = {
            "model": model_name,
            "messages": [
                {
                    "role": "user",
                    "content": "Output a JSON object with key 'hello' and value 'world'.",
                }
            ],
            "response_format": {"type": "json_object"},
            "max_tokens": 50,
            "temperature": 0,
            **_INSPECT_NO_THINKING,
        }
        try:
            json_resp = session.post(api_base, json=payload_json, headers=headers, timeout=5)
            if json_resp.status_code == _HTTP_OK:
                supports_json = True
        except _PROBE_ERRORS:
            pass
        return supports_json

    @classmethod
    def _inspect_probe_kv_cache(cls, session, vllm_host: str) -> str:
        """Reads the KV cache usage from the server's /metrics.

        Args:
            session: The shared requests session for the local server.
            vllm_host (str): The model server's base URL.

        Returns:
            str: The usage as a percentage, or "Unknown".
        """
        # Check KV Cache metrics
        kv_cache_usage = "Unknown"
        try:
            metrics_resp = session.get(f"{vllm_host}/metrics", timeout=2)
            if metrics_resp.status_code == _HTTP_OK:
                import re

                match = re.search(
                    r"vllm:kv_cache_usage_perc\{[^}]+\}\s+([0-9.]+)", metrics_resp.text
                )
                if match:
                    val = float(match.group(1)) * 100
                    kv_cache_usage = f"{val:.1f}%"
        except _PROBE_ERRORS:
            pass
        return kv_cache_usage

    @classmethod
    def _inspect_probe_capabilities(
        cls, session, api_base: str, vllm_host: str, model_name: str, headers: dict
    ) -> dict[str, Any]:
        """Runs every capability probe, in this order, one after the other.

        Args:
            session: The shared requests session for the local server.
            api_base (str): The server's chat completions URL.
            vllm_host (str): The model server's base URL.
            model_name (str): The served model's id.
            headers (dict): The request headers.

        Returns:
            dict[str, Any]: What each probe found, by probe.
        """
        target = (session, api_base, model_name, headers)
        return {
            "reasoning": cls._inspect_probe_reasoning(*target),
            "roles": cls._inspect_probe_roles(*target),
            "chatml": cls._inspect_probe_chatml(*target),
            "artifact": cls._inspect_probe_artifact(*target),
            "tags": cls._inspect_probe_tags(*target),
            "stream": cls._inspect_probe_streaming(*target),
            "moe": cls._inspect_probe_moe(model_name),
            "tools": cls._inspect_probe_tools(*target),
            "json": cls._inspect_probe_json(*target),
            "kv_cache": cls._inspect_probe_kv_cache(session, vllm_host),
        }

    @classmethod
    def _inspect_print_capabilities(cls, out_console, capabilities: dict[str, Any]) -> None:
        """Prints what the capability probes found.

        Args:
            out_console: The console to print on.
            capabilities (dict[str, Any]): The result of `_inspect_probe_capabilities`.
        """
        out_console.print(f"   [cyan]KV Cache:[/cyan]    {capabilities['kv_cache']}")
        out_console.print(f"   [cyan]Architecture:[/cyan] {capabilities['moe']} (MoE)")
        out_console.print(f"   [cyan]Roles:[/cyan]       {capabilities['roles']}")
        out_console.print(f"   [cyan]Tags:[/cyan]        {capabilities['tags']}")
        out_console.print(
            f"   [cyan]Reasoning:[/cyan] {'Yes' if capabilities['reasoning'] else 'No'}"
        )
        out_console.print(
            f"   [cyan]Tool Calls:[/cyan]  {'Yes' if capabilities['tools'] else 'No'}"
        )
        out_console.print(f"   [cyan]JSON Mode:[/cyan]   {'Yes' if capabilities['json'] else 'No'}")
        out_console.print(
            f"   [cyan]antArtifact:[/cyan] {'Yes' if capabilities['artifact'] else 'No'}"
        )
        out_console.print(
            f"   [cyan]ChatML:[/cyan]      {'Yes' if capabilities['chatml'] else 'No'}"
        )
        stream = capabilities["stream"]
        if stream["supports"]:
            decode_tps = stream["decode_tps"]
            decode_str = f", decode: {decode_tps:.1f} tok/s on code" if decode_tps else ""
            out_console.print(
                f"   [cyan]Streaming:[/cyan]   Yes (TTFT: {stream['ttft']:.3f}s{decode_str})"
            )
        else:
            out_console.print("   [cyan]Streaming:[/cyan]   No")
        out_console.print("")

    @classmethod
    def _inspect_gpu_names(cls) -> list[str]:
        """Lists the GPUs `nvidia-smi` sees.

        Returns:
            list[str]: The GPU names, empty if it could not tell.
        """
        hardware_gpus = []
        try:
            import subprocess

            smi_res = subprocess.run(
                ["nvidia-smi", "--query-gpu=name", "--format=csv,noheader"],
                capture_output=True,
                text=True,
                timeout=10,
            )
            if smi_res.returncode == 0:
                hardware_gpus = [g.strip() for g in smi_res.stdout.strip().split("\n") if g.strip()]
        except _PROBE_ERRORS:
            pass
        return hardware_gpus

    @classmethod
    def _inspect_sample_payload(cls, p_data: dict[str, Any], model_name: str) -> dict[str, Any]:
        """Builds the streamed request for one sample prompt.

        Args:
            p_data (dict[str, Any]): The sample prompt.
            model_name (str): The served model's id.

        Returns:
            dict[str, Any]: The request's JSON body.
        """
        prompt = p_data["prompt"]
        sys_prompt = p_data.get("system")
        chat_msgs: list[dict[str, Any]] = []
        if sys_prompt:
            chat_msgs.append({"role": "system", "content": sys_prompt})
        chat_msgs.append({"role": "user", "content": prompt})

        payload: dict[str, Any] = {
            "model": model_name,
            "messages": chat_msgs,
            "max_tokens": 8192,
            "temperature": 0.1 if _ARG_NO_THINKING not in prompt else 0,
            "stream": True,
            "stream_options": {"include_usage": True},
        }
        if _ARG_KWARGS in p_data:
            payload.update(p_data["kwargs"])
        return payload

    @classmethod
    def _inspect_read_sample_stream(cls, response) -> tuple[str, str, int]:
        """Reads a streamed sample completion to its end.

        Args:
            response: The open streamed response.

        Returns:
            tuple[str, str, int]: The content, the reasoning and the completion tokens.
        """
        import json

        full_content = ""
        full_reasoning = ""
        comp_tokens = 0

        for line in response.iter_lines():
            if not line:
                continue
            decoded = line.decode("utf-8")
            if not decoded.startswith("data: ") or decoded == _ARG_DATA_DONE:
                continue
            try:
                chunk = json.loads(decoded[6:])
                # Grab usage if present
                if chunk.get("usage"):
                    comp_tokens = chunk["usage"].get("completion_tokens", 0)

                delta = chunk.get("choices", [{}])[0].get("delta", {})
                c = delta.get("content", "")
                r = delta.get("reasoning_content", "") or delta.get("reasoning", "")

                if r:
                    full_reasoning += r
                if c:
                    full_content += c
            except _PROBE_ERRORS:
                pass
        return full_content, full_reasoning, comp_tokens

    @classmethod
    def _inspect_acceptance(
        cls, spec_before: dict[str, Any] | None, spec_after: dict[str, Any] | None
    ) -> str:
        """Formats the speculative acceptance across one request.

        Args:
            spec_before (dict[str, Any] | None): The counters before the request.
            spec_after (dict[str, Any] | None): The counters after it.

        Returns:
            str: The acceptance rate and tau, or "N/A".
        """
        accept_str = "N/A"
        if spec_before and spec_after:
            d_drafts = spec_after["drafts"] - spec_before["drafts"]
            d_drafted = spec_after["drafted"] - spec_before["drafted"]
            d_accepted = spec_after["accepted"] - spec_before["accepted"]
            if d_drafts > 0 and d_drafted > 0:
                accept_str = (
                    f"{100 * d_accepted / d_drafted:.1f}% / {1 + d_accepted / d_drafts:.2f}"
                )
        return accept_str

    @classmethod
    def _inspect_read_sample_row(
        cls,
        response,
        prompt: str,
        start_time: float,
        spec_before: dict[str, Any] | None,
        vllm_host: str,
    ) -> tuple[str, ...]:
        """Reads a successful sample completion into its table row.

        Args:
            response: The open streamed response.
            prompt (str): The sample prompt.
            start_time (float): When the request was sent, from `time.time()`.
            spec_before (dict[str, Any] | None): The speculation counters before the request.
            vllm_host (str): The model server's base URL.

        Returns:
            tuple[str, ...]: The row's cells.
        """
        from dreamference.cli.model_deep_inspector import ModelDeepInspector

        full_content, full_reasoning, comp_tokens = cls._inspect_read_sample_stream(response)
        latency = time.time() - start_time

        display_text = ""
        if full_reasoning:
            display_text += f"<think>{full_reasoning}</think> "
        display_text += full_content
        if not display_text.strip():
            display_text = "Empty response"

        snippet = display_text.replace("\n", " ").strip()
        tps = comp_tokens / latency if latency > 0 else 0
        tps_str = f"{tps:.1f}" if comp_tokens > 0 else "N/A"

        # The long-form prompts are the ones worth a whole-completion rate; the
        # short ones finish too fast for it to mean anything. Matched
        # case-insensitively so a prompt reworded in the list above does not
        # silently drop out of this branch.
        lowered = prompt.lower()
        if (_ARG_RICHARD_FEYNMAN in lowered or _ARG_RED_BLACK_TREES in lowered) and latency > 0:
            completions_per_sec = 1.0 / latency
            tps_str = f"{tps_str} ({completions_per_sec:.2f} completions/s)"

        spec_after = ModelDeepInspector._spec_counters(vllm_host)
        accept_str = cls._inspect_acceptance(spec_before, spec_after)

        return (prompt, "[green]OK[/green]", f"{latency:.2f}", tps_str, accept_str, snippet)

    @classmethod
    def _inspect_run_sample_prompts(
        cls, out_console, session, vllm_host: str, model_name: str, headers: dict
    ) -> None:
        """Runs the long-form sample prompts and prints their table.

        Args:
            out_console: The console to print on.
            session: The shared requests session for the local server.
            vllm_host (str): The model server's base URL.
            model_name (str): The served model's id.
            headers (dict): The request headers.
        """
        import requests
        from rich.table import Table

        from dreamference.cli.model_deep_inspector import ModelDeepInspector

        api_base = f"{vllm_host}/v1/chat/completions"

        # Trimmed to the prompts whose value is in reading the output. The short probes
        # ("Say 'Hello, World!'", "What is 2 + 2?") moved to the correctness canary above,
        # which asserts a specific answer rather than printing something for a human to
        # eyeball, and the instruction-hierarchy prompt was dropped as well. What remains
        # are two long-form pairs: one prose, one code, each run with and without thinking.
        # Both halves of each pair state enable_thinking explicitly. Leaving the plain
        # variant silent used to mean "thinking on", but the server now defaults it off via
        # --default-chat-template-kwargs, so silence made the pair render an identical
        # prompt twice and the comparison measured nothing. Stating it on both sides keeps
        # the contrast real regardless of what the server's default becomes.
        sample_prompts: list[dict[str, Any]] = [
            {
                "prompt": "Write a Wikipedia article on Richard Feynman (Thinking).",
                "kwargs": {"chat_template_kwargs": {"enable_thinking": True}},
            },
            {
                "prompt": "Write a Wikipedia article on Richard Feynman (No Thinking).",
                "kwargs": {"chat_template_kwargs": {"enable_thinking": False}},
            },
            {
                "prompt": "Write a Python implementation of red-black trees (Thinking).",
                "kwargs": {"chat_template_kwargs": {"enable_thinking": True}},
            },
            {
                "prompt": "Write a Python implementation of red-black trees (No Thinking).",
                "kwargs": {"chat_template_kwargs": {"enable_thinking": False}},
            },
        ]

        table = Table(show_header=True, header_style="bold magenta")
        table.add_column("Prompt")
        table.add_column("Status")
        table.add_column("Latency (s)")
        table.add_column("Tokens/sec")
        table.add_column("Accept / tau")
        table.add_column("Response snippet")

        for p_data in sample_prompts:
            prompt = p_data["prompt"]
            payload = cls._inspect_sample_payload(p_data, model_name)
            # Acceptance is only meaningful against a known workload, so it is measured
            # as a delta around this one request rather than read as a running total.
            spec_before = ModelDeepInspector._spec_counters(vllm_host)
            start_time = time.time()
            # Bound before the try so the finally below can close it unconditionally —
            # if the post itself raises, the name would otherwise be undefined there.
            response = None
            try:
                out_console.print(f"[bold green]▶ Running Prompt:[/bold green] {prompt}")
                response = session.post(
                    api_base, json=payload, headers=headers, timeout=15, stream=True
                )
                if response.status_code == _HTTP_OK:
                    table.add_row(
                        *cls._inspect_read_sample_row(
                            response, prompt, start_time, spec_before, vllm_host
                        )
                    )
                else:
                    latency = time.time() - start_time
                    out_console.print(f"[red]Error {response.status_code}[/red]\n")
                    table.add_row(
                        prompt,
                        f"[red]Error {response.status_code}[/red]",
                        f"{latency:.2f}",
                        "N/A",
                        "N/A",
                        response.text.replace("\n", " ")[:50],
                    )
            except requests.exceptions.RequestException as e:
                latency = time.time() - start_time
                out_console.print(f"[red]Failed: {e}[/red]\n")
                table.add_row(
                    prompt,
                    "[red]Failed[/red]",
                    f"{latency:.2f}",
                    "N/A",
                    "N/A",
                    str(e).replace("\n", " ")[:50],
                )
            finally:
                # Streamed responses do not release their connection until the body is
                # finished or the response is closed, and neither is guaranteed here: a
                # non-200 skips the iteration entirely, and a mid-stream error leaves it
                # part-read. Without this the sockets sit in CLOSE-WAIT until the process
                # exits — harmless for one run, unbounded for anything that loops.
                if response is not None:
                    response.close()

        out_console.print(table)

    @classmethod
    def _inspect_main_model(cls, args: argparse.Namespace, config: DreamferenceConfig) -> None:
        """Runs `main-model inspect`: every probe, the report, then the sample prompts.

        Args:
            args (argparse.Namespace): The parsed command line.
            config (DreamferenceConfig): The resolved configuration.
        """
        cls.display_header()
        import requests
        from rich.console import Console

        out_console = Console()
        out_console.print("[bold cyan]🔍 Inspecting Main Model[/bold cyan]")

        # One session for every probe against the local server, rather than the module
        # level requests.get/post helpers. Each of those builds a throwaway Session with
        # its own connection pool and never closes it, so eleven probes left eleven
        # sockets in CLOSE-WAIT for the life of the process — visible in `ss` after any
        # `ragon-admin main-model inspect`. A shared session also reuses the one connection
        # instead of reconnecting per probe. External hosts stay on the module API.
        session = requests.Session()

        vllm_host = config.vllm_host
        api_base = f"{vllm_host}/v1/chat/completions"
        from dreamference.node.service_key import ServiceKey

        api_key = ServiceKey.read() if ServiceKey.local_endpoint(vllm_host) else None
        if api_key:
            session.trust_env = False

        headers = {"Content-Type": "application/json"}
        if api_key:
            headers["Authorization"] = f"Bearer {api_key}"

        try:
            model_name, max_model_len = cls._inspect_resolve_model(session, vllm_host, headers)
        except ValueError as error:
            out_console.print(f"[bold red]❌ {vllm_host} {error}: nothing was probed.[/bold red]")
            sys.exit(1)

        capabilities = cls._inspect_probe_capabilities(
            session, api_base, vllm_host, model_name, headers
        )

        # What the engine actually chose, read from the container's own command line and
        # the live /metrics — see _collect_engine_facts for why the old fixed checklist
        # could not answer its own questions.
        from urllib.parse import urlparse

        port = urlparse(api_base).port or DEFAULT_MODEL_PORT
        engine_facts = cls._collect_engine_facts(port, vllm_host, config.model)

        out_console.print(f"   [cyan]Model:[/cyan]    {model_name}")
        out_console.print(f"   [cyan]Endpoint:[/cyan] {api_base}")
        out_console.print(f"   [cyan]Context:[/cyan]     {max_model_len} tokens")
        cls._inspect_print_capabilities(out_console, capabilities)
        hardware_gpus = cls._inspect_gpu_names()

        gpu_count = len(hardware_gpus)
        gpu_names = ", ".join(hardware_gpus) if gpu_count > 0 else "None detected"

        out_console.print("[bold yellow]🖥️  Hardware Information[/bold yellow]")
        out_console.print(f"   [cyan]GPU Count:[/cyan]       {gpu_count}")
        out_console.print(f"   [cyan]GPU Models:[/cyan]      {gpu_names}")
        out_console.print("")

        out_console.print("[bold yellow]🚀 Engine Configuration[/bold yellow]")
        width = max((len(k) for k in engine_facts), default=0)
        for key, value in engine_facts.items():
            out_console.print(f"   [cyan]{key + ':':<{width + 1}}[/cyan] {value}")
        out_console.print("")

        # Speed means nothing without evidence the output is still valid -- on SM121 a
        # wrong kernel corrupts silently rather than erroring.
        out_console.print("[bold yellow]🧪 Correctness Canary[/bold yellow]")
        canary = cls._run_correctness_canary(session, api_base, model_name, headers)
        c_width = max((len(k) for k in canary), default=0)
        for key, value in canary.items():
            out_console.print(f"   [cyan]{key + ':':<{c_width + 1}}[/cyan] {value}")

        if getattr(args, "deep", False):
            cls._render_deep_inspection(out_console, config, vllm_host, api_base, model_name)
        out_console.print("")

        cls._inspect_run_sample_prompts(out_console, session, vllm_host, model_name, headers)
        session.close()
        sys.exit(0)

    @classmethod
    def _end_node_sidecars(cls, remove: bool) -> None:
        """Takes this node's embedding and speech services with the model server.

        Args:
            remove (bool): Whether the containers are removed too, or only stopped.
        """
        from dreamference.chat.api_sidecars import ApiSidecars

        end = ApiSidecars.remove_on_node if remove else ApiSidecars.stop_on_node
        for problem in end():
            print(f"⚠️  {problem}")

    @classmethod
    def _ensure_node_sidecars(cls, config: DreamferenceConfig, model: str, skip: str = "") -> None:
        """Start the sidecars a node runs by default; a failure warns and never blocks the model.

        An air-gapped node gets none that goes online. What needs no download still starts.

        Args:
            config: Active DreamferenceConfig, used for the model server's host.
            model (str): The model about to be served.
            skip (str): A container that stays off, though an advisor setup stopped it.
        """
        import subprocess

        from dreamference.advisor.serve_only import AdvisorServeOnly
        from dreamference.node.node_identity import NodeIdentity

        # What the end of an advisor setup could not start; this command starts the model server itself.
        AdvisorServeOnly().turn_on_again(server=False, skip=skip)
        airgapped = bool(NodeIdentity.read()) and cls._is_airgapped()
        if airgapped:
            print(
                "💡 This node is air-gapped, so a Google, image search or speech-to-text service that "
                "is not here yet is not set up."
            )
            # An old SigLIP container that sends usage statistics is still replaced, from the image
            # it ran: nothing is downloaded (#2279).
            try:
                cls._renew_siglip()
            except (OSError, subprocess.SubprocessError) as exc:
                print(f"⚠️  The SigLIP pre-filter was not checked for usage statistics: {exc}")
        else:
            cls._ensure_online_sidecars(config, model)
        # The embedding and text-to-speech services of the node's API ([features] claude_api).
        from dreamference.chat.api_sidecars import ApiSidecars

        for problem in ApiSidecars.ensure_on_node(airgapped=airgapped):
            print(f"⚠️  {problem} The model starts anyway; the next `server start` tries again.")

    @classmethod
    def _ensure_online_sidecars(cls, config: DreamferenceConfig, model: str) -> None:
        """Start the Google, image-search and speech-to-text services, which use the internet.

        Args:
            config: Active DreamferenceConfig, used for the model server's host.
            model (str): The model about to be served.
        """
        # On a node the Google service runs by default, so /apps can connect accounts
        # (specs/DREAMFERENCE_RAGON_APPS.md §5.1); its failure never blocks the model.
        from dreamference.chat.google_service import GoogleService

        if GoogleService.ensure_on_node() is False:
            print(f"⚠️  {GoogleService.problem}")
        # Image search and speech-to-text the same way (decided; ASK §19.6):
        # started when absent, a failure a warning that names the command to retry.
        from dreamference.chat.image_search_sidecar import ImageSearchSidecar
        from dreamference.chat.speech_sidecar import SpeechSidecar

        if ImageSearchSidecar.ensure_on_node(config.vllm_host, model) is False:
            print(
                f"⚠️  {ImageSearchSidecar.problem} The model starts anyway; "
                "retry with `ragon-admin images start`."
            )
        if SpeechSidecar.ensure_on_node() is False:
            print(
                f"⚠️  {SpeechSidecar.problem} The model starts anyway; "
                "retry with `ragon-admin voice start`."
            )

    @classmethod
    def _start_diffusion_sidecar(
        cls, args: argparse.Namespace, config: DreamferenceConfig, engine: str | None = None
    ):
        """Start the diffusion sidecar when it is switched on, and remove a leftover when it is not.

        Args:
            args: The parsed `server start` command line.
            config: Active DreamferenceConfig, used for the sidecar's model and the HF token.
            engine (str | None): The engine the main model is about to run on (None: its default).

        Returns:
            The sidecar's manager; None when no sidecar was started, unless only its image is
            missing (the manager's `missing_image`), which is fetched once the main model serves.
        """
        # The diffusion sidecar starts *before* the vLLM launch on purpose: vLLM's
        # pre-flight reads current free memory, so a sidecar already resident is
        # accounted for — the reverse order lets a marginal KV check pass and then lose
        # the sidecar's memory mid-load. Its failure never blocks the main model.
        diffusion_mgr = None
        if not ModelMatrixRegistry.diffusion_enabled():
            # Switched off: a sidecar an older Ragon left running (it restarts at boot)
            # goes before the pre-flight reads free memory, and nothing is said.
            DiffusionServerManager.remove_leftover(args.diffusion_port)
        elif not args.no_diffusion:
            diffusion_model = args.diffusion_model or config.diffusion_model
            diffusion_mgr = DiffusionServerManager(host=f"http://localhost:{args.diffusion_port}")
            from dreamference.hardware import get_model_launch_overrides

            recipe = get_model_launch_overrides(args.model, engine)
            try:
                # A False return is a docker failure already reported by the manager;
                # nulling the handle here is what keeps the post-launch health poll from
                # spending 30 seconds on a container that never existed.
                if not diffusion_mgr.start_server(
                    model=diffusion_model,
                    main_model=args.model,
                    port=args.diffusion_port,
                    hf_token=config.hf_token,
                    main_image=getattr(args, "docker_image", None)
                    or recipe.get("docker_image", DEFAULT_VLLM_IMAGE),
                ):
                    kept = diffusion_mgr.missing_image or diffusion_mgr.still_starts
                    diffusion_mgr = diffusion_mgr if kept else None
            except Exception as exc:  # noqa: BLE001
                print(f"⚠️  Diffusion sidecar failed to start: {exc}")
                diffusion_mgr = None
        return diffusion_mgr

    @staticmethod
    def _start_draft_model(args: argparse.Namespace, config: DreamferenceConfig) -> str | None:
        """Return the drafter `server start` asks for: the flag's, else the configured one.

        A configured drafter belongs to the model of its own source, the file's to the file's and
        the environment's to the one in force there; another model starts without it.

        Args:
            args: The parsed `server start` command line, its model already resolved.
            config: Active DreamferenceConfig.
        """
        if args.draft_model or getattr(args, "no_draft", False):
            return args.draft_model
        from dreamference.hardware import resolve_model_hf_repo

        started = resolve_model_hf_repo(args.model)
        for drafter, model in config.configured_drafters:
            if resolve_model_hf_repo(model) == started:
                return drafter or None
        for drafter, model in config.configured_drafters:
            if drafter:
                print(
                    f"The configured draft model '{drafter}' is for {model}; {args.model} starts "
                    "without it. Name one with --draft-model to use it."
                )
                break
        return None

    @classmethod
    def _launch_model_server(
        cls, vllm_mgr, args: argparse.Namespace, config: DreamferenceConfig, engine: str | None
    ) -> None:
        """Launch the model server in the background, so its progress can be monitored.

        Args:
            vllm_mgr: The server's manager.
            args: The parsed `server start` command line.
            config: Active DreamferenceConfig, whose resolved values fill what the flags left out.
            engine (str | None): The engine to serve with.
        """
        try:
            vllm_mgr.start_server(
                model=args.model,
                port=args.port,
                quantization=args.quantization,
                draft_model=cls._start_draft_model(args, config),
                # The config has resolved flag > env > file > default; the raw flag is None
                # when omitted, which used to reach the command line as "None".
                num_speculative_tokens=config.num_speculative_tokens,
                hf_token=config.hf_token,
                enable_prefix_caching=config.enable_prefix_caching,
                enable_chunked_prefill=config.enable_chunked_prefill,
                num_scheduler_steps=config.num_scheduler_steps,
                attention_backend=config.attention_backend,
                kv_cache_dtype=config.kv_cache_dtype,
                api_key=args.api_key,
                enable_auto_tool_choice=args.enable_auto_tool_choice,
                tool_call_parser=args.tool_call_parser or config.tool_call_parser,
                reasoning_parser=getattr(args, "reasoning_parser", None),
                moe_backend=getattr(args, "moe_backend", None),
                max_num_batched_tokens=(
                    args.max_num_batched_tokens
                    if args.max_num_batched_tokens is not None
                    else config.max_num_batched_tokens
                ),
                guided_decoding_backend=args.guided_decoding_backend
                or config.guided_decoding_backend,
                max_context=getattr(args, "max_context", None),
                no_draft=bool(getattr(args, "no_draft", False)),
                use_tensorizer=getattr(args, "tensorize", None),
                background=True,
                docker_image=getattr(args, "docker_image", None),
                gate=not getattr(args, "no_gate", False),
                engine=engine,
            )
        except PermissionError as error:
            # A folder the containers mount is not the user's (HostMountSources): the message
            # names it and the one `sudo chown -R` line, so it is shown without a traceback.
            print(error)
            sys.exit(1)

    @classmethod
    def _wait_for_model_server(cls, monitor, vllm_mgr) -> None:
        """Print the loading progress until the server is ready, the load is fatal or it stopped.

        Args:
            monitor: The running model loading monitor.
            vllm_mgr: The server's manager.
        """
        last_status = None
        while (
            not monitor.server_ready
            and not monitor.fatal
            and vllm_mgr.process
            and vllm_mgr.process.poll() is None
        ):
            current_status = monitor.get_status()
            # Only print if status changed to avoid spam
            if current_status["stages_reached"] != last_status:
                monitor.print_progress()
                last_status = current_status["stages_reached"]
            time.sleep(1)

    @classmethod
    def _run_nvfp4_canary(cls, vllm_mgr, model: str, engine: str | None) -> None:
        """Send one completion to catch the wrong NVFP4 kernel backend, which corrupts output silently.

        Args:
            vllm_mgr: The server's manager.
            model (str): The model being served.
            engine (str | None): The engine serving it, named if another should be tried.
        """
        print("🧪 Running NVFP4 kernel backend canary test...")
        try:
            import requests

            from dreamference.hardware import resolve_model_hf_repo

            served_model = resolve_model_hf_repo(model)
            # Default sampling on purpose: once this canary caught
            # SGLang's untruncated-sampling kernel emitting token 0 ('!') on
            # the completions path, which greedy decoding never reaches. The
            # first completions request after a boot can take well over 10 s.
            resp = requests.post(
                f"{vllm_mgr.host}/v1/completions",
                json={
                    "model": served_model,
                    "prompt": "Hello",
                    "max_tokens": 10,
                },
                timeout=60,
                **vllm_mgr.startup_request_options(),
            )
            if resp.status_code == _HTTP_OK:
                text = resp.json()["choices"][0]["text"].strip()
                if text and all(c == _ARG_BANG for c in text if c.strip()):
                    print("❌ NVFP4 Canary Failed: Output corrupted (all '!'). Wrong SM12x CUTLASS backend selected.")  # fmt: skip  # noqa: E501
                    cls._suggest_engine_fallback(model, engine, "the NVFP4 canary")
                else:
                    print("✅ NVFP4 Canary Passed: Output is healthy.")
            else:
                print(f"⚠️  NVFP4 Canary skipped: API returned {resp.status_code}")
                cls._suggest_engine_fallback(model, engine, "the NVFP4 canary")
        except Exception as e:  # noqa: BLE001
            print(f"⚠️  NVFP4 Canary failed to execute: {e}")
            cls._suggest_engine_fallback(model, engine, "the NVFP4 canary")

    @classmethod
    def _report_diffusion_state(cls, diffusion_mgr, diffusion_port: int) -> None:
        """Poll the diffusion sidecar briefly and say what state it is in.

        Args:
            diffusion_mgr: The sidecar's manager.
            diffusion_port (int): The sidecar's port, which names its container.
        """
        import time as _time

        deadline = _time.time() + 30
        while _time.time() < deadline and not diffusion_mgr.check_health():
            _time.sleep(2)
        state = diffusion_mgr.get_load_state()
        if state == _ARG_OK:
            print(f"🌫️  Diffusion model ready at {diffusion_mgr.host}/v1")
        elif state not in ("loading", None):
            # The load failed and will not recover by waiting; this used to
            # be reported as "still loading" beside the error text.
            print(
                f"⚠️  Diffusion sidecar at {diffusion_mgr.host}/v1 failed to load: {state}\n"
                f"   The main model is unaffected. Details: docker logs "
                f"dreamference-diffusion-{diffusion_port}"
            )
        else:
            print(
                f"🌫️  Diffusion sidecar at {diffusion_mgr.host}/v1 — "
                f"still loading in background (state: {state})"
            )

    @classmethod
    def _after_server_ready(
        cls, vllm_mgr, monitor, args: argparse.Namespace, engine: str | None, diffusion_mgr
    ) -> None:
        """Warm the server up, run its canaries and report the diffusion sidecar.

        Args:
            vllm_mgr: The server's manager.
            monitor: The model loading monitor, which holds the load time.
            args: The parsed `server start` command line.
            engine (str | None): The engine serving the model.
            diffusion_mgr: What `_start_diffusion_sidecar` returned.
        """
        # One discarded request first: a fresh engine serves its first batch at
        # about two-thirds speed, and that should not be the user's request.
        print("🔥 Warming up with one throwaway request...")
        warm_up_seconds = vllm_mgr.warm_up()
        if warm_up_seconds is None:
            print("⚠️  Warm-up request failed; the first real request may be slower.")
        else:
            print(f"   Warm-up done in {warm_up_seconds:.1f}s")
        vllm_mgr.tell_served_context()
        print(f"\n✅ Server Ready! API running at {vllm_mgr.host}")
        print(f"   Model: {args.model}")
        print(f"   Loaded in: {monitor.get_status()['elapsed_seconds']:.1f} seconds\n")

        if _ARG_NVFP4 in args.model.lower():
            cls._run_nvfp4_canary(vllm_mgr, args.model, engine)

        cls._run_tool_call_canary(vllm_mgr, args.model, engine)

        from dreamference.chat.secondary_bridge_migration import migrate_secondary_bridges

        migrate_secondary_bridges()

        # By now the sidecar's 0.6B load has usually finished under the main
        # model's. A brief poll reports its state either way — its /health is the
        # only place a transformers-version mismatch with the checkpoint's remote
        # code surfaces — but never fails the start: the model keeps loading in
        # the background and the endpoint comes up when it does.
        if diffusion_mgr is not None and not diffusion_mgr.missing_image:
            cls._report_diffusion_state(diffusion_mgr, args.diffusion_port)

    @classmethod
    def _terminate_server_process(cls, vllm_mgr) -> None:
        """Terminate the server process after a Ctrl-C, killing it if it does not leave in time.

        Args:
            vllm_mgr: The server's manager.
        """
        import subprocess

        if vllm_mgr.process:
            vllm_mgr.process.terminate()
            try:
                vllm_mgr.process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                vllm_mgr.process.kill()

    @classmethod
    def _prepare_model_load(
        cls, vllm_mgr, args: argparse.Namespace, config: DreamferenceConfig, engine: str | None
    ):
        """Advertise the load, start the sidecars and watch for the model server's progress.

        Args:
            vllm_mgr: The server's manager.
            args: The parsed `server start` command line.
            config: Active DreamferenceConfig.
            engine (str | None): The engine to serve with.

        Returns:
            The diffusion manager, loading monitor, and previous node advertisement.
        """
        from dreamference.advisor.serve_only import DIFFUSION
        from dreamference.node import NodeAdvertiser
        from dreamference.node.node_service_file import NodeServiceFile
        from dreamference.vllm_server.model_gate import ModelGate

        ModelGate.require_ports(args.port, not getattr(args, "no_gate", False))
        cls._prune_logs()
        with PortTransition.locked(args.port) as transition:
            generation = transition.generation()
            if vllm_mgr.fallback_origin is not None:
                vllm_mgr._require_fallback_origin(args.port, generation)
            vllm_mgr._require_current_start(generation)
            previous = NodeServiceFile.read()
            try:
                NodeAdvertiser.on_server_starting(args.model, args.port)
            except BaseException:
                NodeAdvertiser.on_server_start_failed(previous, args.port, replaced=False)
                raise
        try:
            skip = f"{DIFFUSION}{args.diffusion_port}" if args.no_diffusion else ""
            cls._ensure_node_sidecars(config, args.model, skip)
            diffusion_mgr = cls._start_diffusion_sidecar(args, config, engine)

            from dreamference.hardware import get_model_launch_overrides

            recipe = get_model_launch_overrides(args.model, engine)
            monitor = create_model_loading_monitor(
                vllm_mgr, recipe_env_keys=set(recipe.get("env", {}).keys())
            )
        except BaseException:
            with PortTransition.locked(args.port) as transition:
                if transition.generation() == generation:
                    NodeAdvertiser.on_server_start_failed(previous, args.port, replaced=False)
            raise
        return diffusion_mgr, monitor, previous

    @staticmethod
    def _start_generation(port: int, fallback_origin: LaunchOrigin | None) -> str:
        """Read the port generation and refuse a fallback already overtaken."""
        with PortTransition.locked(port) as transition:
            generation = transition.generation()
            if fallback_origin and generation != fallback_origin.generation:
                raise SystemExit("Fallback cancelled: the model server was stopped or replaced.")
            return generation

    @classmethod
    def _finish_model_load(
        cls,
        vllm_mgr,
        monitor,
        args: argparse.Namespace,
        fall_back: bool,
        engine: str | None,
        initial_generation: str,
    ) -> tuple[str, LaunchOrigin] | None:
        """Publish the outcome only while this launch still owns the port."""
        from dreamference.advisor.serve_only import AdvisorServeOnly
        from dreamference.node import NodeAdvertiser

        with PortTransition.locked(args.port) as transition:
            generation = vllm_mgr.launch_generation or initial_generation
            if transition.generation() != generation:
                print("The model server load was stopped or replaced.")
                raise SystemExit(1)
            if not monitor.server_ready:
                container = vllm_mgr.launched_container_id
                fatal = bool(monitor.fatal)
                if fall_back and container:
                    origin = LaunchOrigin(generation, container, fatal)
                    vllm_mgr._require_fallback_origin(args.port, generation, origin)
                reason = cls._model_load_failure(vllm_mgr, monitor, args, fall_back, engine)
                if reason:
                    return reason, LaunchOrigin(generation, container, stopped_for_fallback=fatal)
                return None
            AdvisorServeOnly().server_answers(args.port)
            NodeAdvertiser.on_server_ready()
        return None

    @classmethod
    def _stop_interrupted_load(cls, vllm_mgr, monitor, port: int, initial_generation: str) -> None:
        """Clean up a launch interrupted before it became ready."""
        with PortTransition.locked(port) as transition:
            if (
                not monitor.server_ready
                and vllm_mgr.launched_container_id
                and transition.generation() == (vllm_mgr.launch_generation or initial_generation)
            ):
                cls._stop_this_launch(vllm_mgr, port)

    @classmethod
    def _model_load_failure(
        cls, vllm_mgr, monitor, args: argparse.Namespace, fall_back: bool, engine: str | None
    ) -> str:
        """Report a fatal or ended load, and return its reason when fallback is enabled."""
        if monitor.fatal:
            print(f"\n❌ {monitor.fatal}")
            if cls._stop_this_launch(vllm_mgr, args.port) is False:
                raise SystemExit(1)
            return cls._exit_unless_fall_back(fall_back, monitor.fatal)
        print(
            f"\n❌ The model server stopped before it answered. Its log: "
            f"docker logs dreamference-vllm-{args.port}"
        )
        return cls._exit_unless_fall_back(
            fall_back, "it stopped before it answered", args.model, engine
        )

    @staticmethod
    def _stop_this_launch(vllm_mgr, port: int) -> bool:
        """Stop the engine of this load; the caller holds its port transition lock."""
        if vllm_mgr.launched_container_id:
            return vllm_mgr.stop_server(port=port, container_id=vllm_mgr.launched_container_id)
        return vllm_mgr.stop_server(port=port)

    @staticmethod
    def _end_model_server(port: int, *, remove: bool) -> None:
        """Explicitly end the current engine and cancel its automatic fallback."""
        from dreamference.advisor.serve_only import AdvisorServeOnly
        from dreamference.node import NodeAdvertiser

        manager = VLLMServerManager(host=f"http://localhost:{port}")
        with PortTransition.locked(port) as transition:
            if remove:
                manager.remove_server(port=port)
            elif manager.stop_server(port=port) is False:
                raise SystemExit(1)
            transition.advance()
            if remove:
                AdvisorServeOnly().forget_server(port)
            NodeAdvertiser.on_server_stopped(port)

    @staticmethod
    def _refuse_on_an_advisor_machine() -> None:
        """Ends a start on a machine that holds a half of the advisor model.

        Raises:
            SystemExit: This machine holds a half, or nobody can tell.
        """
        from dreamference.advisor.serve_only import AdvisorServeOnly

        AdvisorServeOnly().refuse_a_server()

    @classmethod
    def _refuse_scheduler_steps(cls, args: argparse.Namespace, config: DreamferenceConfig) -> None:
        """Refuse `--num-scheduler-steps`, and say the old config key is ignored.

        No engine Ragon starts has a setting for it, so a value given would change nothing. A line
        left in a config file does not stop the start: the node's own service starts from that file.

        Args:
            args: The parsed `server start` command line.
            config: Active DreamferenceConfig, for the config file's contents.

        Raises:
            SystemExit: The flag was given.
        """
        if getattr(args, "num_scheduler_steps", None) is not None:
            raise SystemExit(
                "❌ --num-scheduler-steps is not accepted: no engine Ragon starts takes a "
                "scheduler-step count. Leave the option out."
            )
        if SCHEDULER_STEPS_KEY in config.file_data:
            print(
                "⚠️  The config key num_scheduler_steps is ignored: no engine Ragon starts takes "
                "a scheduler-step count. Remove the line."
            )

    @classmethod
    def _handle_server_start(
        cls,
        args: argparse.Namespace,
        config: DreamferenceConfig,
        raw_argv: list[str],
        fallback_origin: LaunchOrigin | None = None,
    ) -> None:
        """Execute `ragon-admin server start`: the sidecars, the model server and its canaries.

        Args:
            args: The parsed `server start` command line.
            config: Active DreamferenceConfig.
            raw_argv (list[str]): The command line given, for the hand-over to SGLang.
            fallback_origin: The earlier launch this command may replace.
        """
        VLLMServerManager.refuse_small_context(getattr(args, "max_context", None))
        cls._refuse_scheduler_steps(args, config)
        cls._refuse_during_night_run("server start")
        cls._refuse_on_an_advisor_machine()
        cls.display_header()
        # An explicit --model wins; otherwise the configured main model serves, so
        # `main-model set` and `server start` can never disagree again.
        args.model = args.model or config.model
        # The engine: --engine for this start, else the configured one, else the model's own.
        engine = cls._server_engine(
            args.model, args.engine or config.server_engine, from_flag=bool(args.engine)
        )
        engine = cls._engine_for_adapters(args.model, engine, from_flag=bool(args.engine))
        # Only the default engine (no flag, environment variable or config key chose one)
        # hands over to SGLang when it cannot start.
        fall_back = cls._may_fall_back(
            args.model, engine, bool(args.engine or config.server_engine)
        )
        fallback = None
        launched = False
        vllm_mgr = VLLMServerManager(host=f"http://localhost:{args.port}")
        vllm_mgr.fallback_origin = fallback_origin
        from dreamference.node import NodeAdvertiser

        initial_generation = cls._start_generation(args.port, fallback_origin)
        vllm_mgr.expected_generation = initial_generation
        diffusion_mgr, monitor, previous = cls._prepare_model_load(vllm_mgr, args, config, engine)
        try:
            print(
                f"📊 Model Loading Monitor: Tracking initialization progress for '{args.model}'...\n"
            )
            # Again: a setup may have begun since, and stops nothing that this start brings up later.
            cls._refuse_on_an_advisor_machine()
            cls._launch_model_server(vllm_mgr, args, config, engine)
            launched = True
            # Health checks belong to the new engine once it has replaced the old one.
            monitor.start()
            cls._wait_for_model_server(monitor, vllm_mgr)

            fallback = cls._finish_model_load(
                vllm_mgr, monitor, args, fall_back, engine, initial_generation
            )
            if monitor.server_ready:
                cls._after_server_ready(vllm_mgr, monitor, args, engine, diffusion_mgr)

        except AirgapRefusalError as exc:
            # Nothing was started or replaced; another engine would need a download as well.
            raise SystemExit(str(exc)) from None
        except RuntimeError as exc:
            # Before the container ran (the image, Docker, the hardware): the default engine
            # hands over to SGLang; otherwise SGLang is named and the error reported as before.
            fallback = (
                cls._raise_unless_fall_back(fall_back, exc, args.model, engine),
                LaunchOrigin(
                    vllm_mgr.launch_generation or initial_generation, vllm_mgr.launched_container_id
                ),
            )
        except KeyboardInterrupt:
            print("\n⏹️  Shutting down server...")
            cls._terminate_server_process(vllm_mgr)
            cls._stop_interrupted_load(vllm_mgr, monitor, args.port, initial_generation)
            diffusion_mgr = None  # no download for someone who is leaving
        finally:
            monitor.stop()
            # Whatever ended the start without a ready server (a refused pre-flight, a
            # docker failure, Ctrl-C): an advertised node must not go on saying `loading`,
            # or clients wait ten minutes for a model that is not coming.
            generation = vllm_mgr.launch_generation or initial_generation
            with PortTransition.locked(args.port) as transition:
                if transition.generation() == generation and (
                    not launched or not monitor.server_ready
                ):
                    NodeAdvertiser.on_server_start_failed(
                        previous, args.port, replaced=vllm_mgr.replaced_engine
                    )
        if fallback and fallback[0]:
            reason, origin = fallback
            cls._fall_back_to_sglang(reason, raw_argv, origin=origin)
        elif diffusion_mgr is not None and monitor.server_ready:
            # Out here, a Ctrl-C ends the download and not the server.
            diffusion_mgr.fetch_missing_image()

    @classmethod
    def _handle_model_list(cls, console: "Console") -> None:
        """Print the table of the models Ragon offers and exit 0.

        Args:
            console: The rich console the table is printed to.
        """
        from rich.table import Table

        cls.display_header()

        table = Table(title="Available Ragon Models")
        table.add_column("Model Name", style="cyan", no_wrap=True)
        table.add_column("HuggingFace Repo ID", style="magenta")

        for key, spec in ModelMatrixRegistry.MATRIX.items():
            if ModelMatrixRegistry.is_offered(key):
                table.add_row(key, spec.hf_repo_id)

        console.print(table)
        sys.exit(0)

    @classmethod
    def _handle_model_download(cls, args: argparse.Namespace, config: DreamferenceConfig) -> None:
        """Download one offered model with its drafter, or every model with `--all`, and exit.

        Args:
            args: The parsed `model download` arguments.
            config: The resolved configuration (token, default model, draft model).
        """
        cls.display_header()
        try:
            complete = cls._download_models(args, config)
        except AirgapRefusalError as refusal:
            sys.exit(str(refusal))
        # `init` and `node enable` go by this code (#2679).
        sys.exit(0 if complete else 1)

    @classmethod
    def _download_models(cls, args: argparse.Namespace, config: DreamferenceConfig) -> bool:
        """Download what `model download` asks for.

        Args:
            args: The parsed `model download` arguments.
            config: The resolved configuration (token, default model, draft model).

        Returns:
            bool: False when something that was asked for is not there afterwards.
        """
        auto_t = getattr(args, "tensorize", False)
        if getattr(args, "all", False):
            results = download_all_models(hf_token=config.hf_token, auto_tensorize=auto_t)
            return all(results.values())
        target_model = args.model or config.model
        if target_model and not ModelMatrixRegistry.is_offered(target_model):
            print(f"❌ '{target_model}' is not a model Ragon offers.")
            sys.exit(1)
        if target_model:
            # At the registry's pinned commits, the recipe's drafter included: what
            # `server start` serves, so it fetches nothing more.
            complete = download_model_with_drafter(
                target_model, hf_token=config.hf_token, auto_tensorize=auto_t
            )
            if config.draft_model:
                # The draft model is fetched even after a failed main model.
                complete = (
                    download_model(
                        config.draft_model, hf_token=config.hf_token, auto_tensorize=auto_t
                    )
                    and complete
                )
            return complete
        print(
            "⚠️  No model specified. Use --model <model_name> or initialize config "
            "with 'ragon-admin init "
            "--model <model_name>'"
        )
        return True

    @classmethod
    def _handle_audit(cls, args: argparse.Namespace) -> None:
        """Run `audit egress` (the session, `--docs` or `--sync` trace) and exit with its code.

        Args:
            args: The parsed `audit` arguments.
        """
        from dreamference.audit import EgressAudit

        if args.audit_command == _ARG_EGRESS:
            if args.docs:
                from dreamference.audit import DocsEgressAudit

                if args.prompt is not None:
                    # `--docs` traces `ragon-docs index` and a fixed search: no session takes a prompt.
                    print(
                        "❌ --prompt has no effect with --docs: it traces `ragon-docs index` and a fixed "
                        "search over a fixture folder, with no ragon session to prompt."
                    )
                    sys.exit(2)
                sys.exit(DocsEgressAudit.run(ragon_docs=args.ragon_docs_bin, write_json=args.json))
            if args.sync:
                from dreamference.audit import SyncEgressAudit

                sys.exit(SyncEgressAudit.from_cli(prompt=args.prompt, write_json=args.json))
            if args.ide:
                sys.exit(EgressAudit.run_ide(prompt=args.prompt, write_json=args.json))
            # 0 on a pass, 1 on an unexpected destination, 2 when the trace itself failed.
            sys.exit(
                EgressAudit.run(
                    prompt=args.prompt,
                    write_json=args.json,
                    tui=args.tui,
                    app=args.app,
                    web=args.web,
                    compat=args.compat is not None,
                )
            )
        print("usage: ragon-admin audit {egress}")
        sys.exit(2)

    @classmethod
    def say_binaries_missing(cls) -> None:
        """Prints one line on a pip-only install, which has `ragon-admin` but no `ragon` binaries."""
        from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

        if CodexBrandedBuilder.is_wheel_only():
            print(BINARIES_MISSING_LINE, file=sys.stderr)

    @classmethod
    def _exit_if_secondary_matrix_start(cls, raw_argv: list[str], args: argparse.Namespace) -> None:
        """Refuses a parsed Matrix start before logging or sandbox checks."""
        if args.command == _ARG_MATRIX and getattr(args, "matrix_command", None) == _ARG_START:
            from dreamference.chat.matrix_homeserver import refuse_matrix_start_on_secondary

            words = _matrix_start_words(raw_argv)
            typed = shlex.join(["ragon-admin", *words]) if words else None
            if refuse_matrix_start_on_secondary(
                getattr(args, "network", None), typed_command=typed
            ):
                sys.exit(2)

    @classmethod
    def _exit_if_night_read_fast_path(cls, raw_argv: list[str]) -> None:
        """Handles stdlib-only `night status --json` without full parser setup."""
        if raw_argv[:2] == [_ARG_NIGHT, _ARG_STATUS] and _ARG_JSON_FLAG in raw_argv[2:]:
            status_parser = argparse.ArgumentParser(prog="ragon-admin night status")
            status_parser.add_argument(_ARG_JSON_FLAG, action="store_true", help="Emit JSON output")
            if status_parser.parse_args(raw_argv[2:]).json:
                import json

                from dreamference.night_shift import NightShiftScheduler

                print(json.dumps(NightShiftScheduler.status_json()))
                sys.exit(0)

    @classmethod
    def _parser_for(cls, raw_argv: list[str]) -> argparse.ArgumentParser:
        """The parser of these words; `advisor` has more where the settings they name switch it on."""
        if _ARG_ADVISOR not in raw_argv:
            return cls.build_parser()
        from dreamference.cli.advisor_command import AdvisorCommand

        words = argparse.ArgumentParser(add_help=False, exit_on_error=False)
        cls._add_global_options(words)
        words.add_argument("command", nargs=argparse.REMAINDER, help="The command and its words")
        try:
            known, _ = words.parse_known_args(raw_argv)
        except argparse.ArgumentError:
            return cls.build_parser()  # `--config` without a path: the real parser says so
        if known.command[:1] != [_ARG_ADVISOR]:
            return cls.build_parser()
        return cls.build_parser(
            advisor_chain=AdvisorCommand.chain_enabled(known.config),
            advisor_later=AdvisorCommand.windows_later(known.config),
        )

    @staticmethod
    def _leaves_no_trace(args: argparse.Namespace) -> bool:
        """Whether these words are a clean-up of the advisor on a machine that has none of it."""
        if args.command != _ARG_ADVISOR:
            return False
        from dreamference.cli.advisor_command import AdvisorCommand

        return AdvisorCommand.leaves_no_trace(args.advisor_command, args.config)

    @classmethod
    def run_cli(
        cls,
        argv: list[str] | None = None,
        args: argparse.Namespace | None = None,
        *,
        log_startup: bool = False,
        fallback_origin: LaunchOrigin | None = None,
    ) -> None:
        """Main execution entrypoint for CLI command parsing and subcommand dispatching.

        Args:
            argv (Optional[List[str]]): Arguments to parse; None reads `sys.argv`.
            args: A Namespace already built (the admin runner's); nothing is parsed then.
            log_startup: Set up admin logging, once the refusals that must leave no file are past.
            fallback_origin: The launch an internal fallback may replace.
        """
        raw_argv = list(sys.argv[1:] if argv is None else argv)
        parsed_on_entry = args is None
        try:
            if _ARG_BENCHMARK_SERVER in raw_argv:
                print(BENCHMARK_SERVER_POINTER, file=sys.stderr)
                sys.exit(2)
            if args is None:
                cls._exit_if_night_read_fast_path(raw_argv)
            parser = cls._parser_for(raw_argv)
            if args is None:
                args = parser.parse_args(cls.night_every_shorthand(raw_argv))
        except BaseException:
            # `--help`, `night status --json` and usage errors are logged like any run; those of a
            # Matrix start leave no file.
            if log_startup and not _matrix_start_words(raw_argv):
                setup_logging("admin")
            raise
        if args.command == _ARG_CERTIFICATES:
            if args.certificates_command == _ARG_CERTIFICATE_SCHEDULE:
                from dreamference.node.certificate_run_timer import CertificateRunTimer

                sys.exit(0 if CertificateRunTimer.install() else 1)
            from dreamference.node.certificate_run import CertificateRun

            sys.exit(CertificateRun.renew())

        cls._exit_if_secondary_matrix_start(raw_argv if parsed_on_entry else [], args)
        if args.command == _ARG_SERVER and args.server_command == _ARG_START:
            # Before the log makes its files, and the sandbox check below may ask for sudo.
            from dreamference.node.node_settings import NodeSettings
            from dreamference.node.unpaired_node import UnpairedNode

            try:
                UnpairedNode.refuse_start()
                if not getattr(args, "no_gate", False):
                    NodeSettings.auth_enforce()  # Refuses a config.toml that cannot be read.
                VLLMServerManager.refuse_small_context(getattr(args, "max_context", None))
            except Exception:
                # The refusal is a SystemExit; a check that fails itself is logged like any run.
                if log_startup:
                    setup_logging("admin")
                raise
        if log_startup and not cls._leaves_no_trace(args):
            setup_logging("admin")
        if args.command == _ARG_NODE and args.node_command == _ARG_FEATURES:
            import json

            from dreamference.node.node_settings import NodeSettings

            print(json.dumps(NodeSettings.features()))
            return
        if args.command == _ARG_NODE and args.node_command == _ARG_PUSH:
            from dreamference.node.node_pairing import NodePairing

            sys.exit(
                0 if NodePairing.push(args.address, args.user, args.ssh_port, args.identity) else 1
            )
        if args.command == _ARG_NODE and args.node_command in _PAIRING_V2_COMMANDS:
            if args.node_command == _PAIRING_REQUEST:
                from dreamference.node.secondary_pairing import SecondaryPairing

                sys.exit(SecondaryPairing.run(installer=args.installer))
            parser.error(f"node {args.node_command} is not available in this build")
        if args.command == _ARG_NODE and args.node_command == _ARG_PAIRING_APPROVE:
            from dreamference.node.node_pairing_admin import NodePairingAdmin

            sys.exit(NodePairingAdmin.run(args.request_id))
        if args.command == _ARG_ADMIN_EXEC:
            from dreamference.admin.runner import AdminRunner

            sys.exit(
                AdminRunner.main(
                    job_id=getattr(args, "job", None),
                    read_worker=bool(getattr(args, "read_worker", False)),
                )
            )
        if args.command == _ARG_NODE and args.node_command == _ARG_ADMIN_HOP:
            from dreamference.node.node_admin_runtime import NodeAdminRuntime

            sys.exit(NodeAdminRuntime.run(sys.stdin, sys.stdout))

        if args.command == _ARG_NODE and args.node_command == _ARG_AGENT_RUN:
            sys.exit(cls._run_agent_run(args.start, args.leave))

        # Loopback and the model server never go through a proxy a shell left set, for every request
        # made here and every process started from here (specs/DREAMFERENCE_RAGON_EGRESS.md §11).
        # The configured host is added below, once the configuration is read.
        ProxyBypass.apply(os.environ, os.environ.get("DREAMFERENCE_VLLM_HOST"))

        if not args.command:
            parser.print_help()
            sys.exit(0)

        if args.command in WHEEL_ONLY_COMMANDS:
            cls.say_binaries_missing()

        group = parser.command_groups.get(args.command)  # type: ignore[attr-defined]
        if group is not None and not getattr(args, group[1], None):
            group[0].print_help()
            sys.exit(1)

        # The image_search tool's MCP server: stdout is the protocol, and Codex starts it for a
        # session, so nothing below (the sandbox check) may print or ask.
        if args.command == _ARG_IMAGES and args.images_command == _ARG_MCP:
            from dreamference.chat.image_search_mcp import ImageSearchMcp

            sys.exit(ImageSearchMcp.serve())
        if (
            args.command == _ARG_NIGHT
            and args.night_command == _ARG_STATUS
            and getattr(args, "json", False)
        ):
            import json

            from dreamference.night_shift import NightShiftScheduler

            print(json.dumps(NightShiftScheduler.status_json()))
            sys.exit(0)

        # bubblewrap's sandbox, checked on every run: where it is missing, the user is asked to
        # fix it with sudo or to turn off what needs it (specs/DREAMFERENCE_SETUP.md §3.3).
        from dreamference.vllm_server import SandboxPrerequisite

        subcommand = getattr(args, args.command.replace("-", "_") + "_command", None)
        if not SandboxPrerequisite.gate(args.command, subcommand):
            sys.exit(1)

        # Handle stdio MCP server command immediately
        if args.command == _ARG_MCP:
            run_mcp_server()
            sys.exit(0)

        config_file = getattr(args, "config", None)
        vllm_host = getattr(args, "vllm_host", None)
        model = getattr(args, "model", None)
        diffusion_model = getattr(args, "diffusion_model", None)
        draft_model = getattr(args, "draft_model", None)
        num_speculative_tokens = getattr(args, "num_speculative_tokens", None)
        agent_runner = getattr(args, "agent", None)
        hf_token = getattr(args, "hf_token", None)
        num_scheduler_steps = getattr(args, "num_scheduler_steps", None)
        attention_backend = getattr(args, "attention_backend", None)
        kv_cache_dtype = getattr(args, "kv_cache_dtype", None)
        guided_decoding_backend = getattr(args, "guided_decoding_backend", None)
        tensorize_opt = getattr(args, "tensorize", None)

        config = DreamferenceConfig(
            config_file=config_file,
            vllm_host=vllm_host,
            model=model,
            diffusion_model=diffusion_model,
            draft_model=draft_model,
            num_speculative_tokens=num_speculative_tokens,
            agent_runner=agent_runner,
            hf_token=hf_token,
            num_scheduler_steps=num_scheduler_steps,
            attention_backend=attention_backend,
            kv_cache_dtype=kv_cache_dtype,
            use_tensorizer=tensorize_opt,
            guided_decoding_backend=guided_decoding_backend,
        )
        ProxyBypass.apply(os.environ, config.vllm_host)

        if config.removed_runner:
            # stderr: stdout is the command's own, and a protocol's for some.
            print(RemovedRunners.saved_message(config.removed_runner), file=sys.stderr)
        runner = CodexRunner(config=config)

        # Rich from here on: the commands above it (`mcp`, `images mcp`) never draw with it.
        from rich.console import Console
        from rich.table import Table

        console = rich_console()

        # Dispatch subcommand logic
        if args.command == _ARG_MODEL:
            if args.model_command == _ARG_LIST:
                cls._handle_model_list(console)

            elif args.model_command == _ARG_DOWNLOAD:
                cls._handle_model_download(args, config)

        elif args.command == _ARG_DIFFUSION_MODEL:
            if args.diffusion_model_command == _ARG_SET:
                cls.display_header()
                out_console = Console()
                # The mirror of main-model set's refusal: an autoregressive checkpoint handed to
                # the diffusion sidecar loads through AutoModelForMaskedLM and produces garbage
                # (or an opaque load error), so only registry entries that declare themselves
                # diffusion are accepted. Unknown keys are refused too — the sidecar has no
                # pre-flight gates to catch a bad guess later.
                from dreamference.hardware import model_is_diffusion

                if not model_is_diffusion(args.model_name):
                    out_console.print(
                        f"[bold red]❌ '{args.model_name}' is not a diffusion model in the registry.[/bold red]\n"
                        f"   Diffusion checkpoints generate by block denoising and are served by the "
                        f"diffusion sidecar, not vLLM. For the main model use: "
                        f"[cyan]ragon-admin main-model set {args.model_name}[/cyan]"
                    )
                    sys.exit(1)
                config.diffusion_model = args.model_name
                saved_path = config.save_config()
                out_console.print(
                    f"[bold green]✅ Diffusion model set to '{args.model_name}'[/bold green]"
                )
                out_console.print(f"   [cyan]Config saved to:[/cyan] {saved_path}")
                sys.exit(0)

        elif args.command == _ARG_MAIN_MODEL:
            if args.main_model_command == _ARG_SET:
                cls.display_header()
                out_console = Console()
                # A diffusion checkpoint pointed at vLLM fails only at launch, with an error that
                # never mentions the real problem. Refuse it here, where the fix is nameable.
                from dreamference.hardware import model_is_diffusion

                if not ModelMatrixRegistry.is_offered(args.model_name):
                    out_console.print(
                        f"[bold red]❌ '{args.model_name}' is not a model Ragon offers.[/bold red]"
                    )
                    sys.exit(1)
                if model_is_diffusion(args.model_name):
                    out_console.print(
                        f"[bold red]❌ '{args.model_name}' is a diffusion model and cannot be served "
                        f"by vLLM as the main model.[/bold red]\n"
                        f"   Use: [cyan]ragon-admin diffusion-model set {args.model_name}[/cyan]"
                    )
                    sys.exit(1)
                config.model = args.model_name
                saved_path = config.save_config()
                out_console.print(
                    f"[bold green]✅ Main model set to '{args.model_name}'[/bold green]"
                )
                out_console.print(f"   [cyan]Config saved to:[/cyan] {saved_path}")

                # The image search service carries the served model's id in its environment
                # (the vision re-rank), so a running one is restarted with the new model in mind.
                from dreamference.chat.image_search_sidecar import ImageSearchSidecar

                if ImageSearchSidecar.state() == _ARG_RUNNING:
                    out_console.print(
                        "[cyan]💡 Image search runs with the previous model: "
                        "`ragon-admin images start` once the new one is served.[/cyan]"
                    )
                sys.exit(0)
            elif args.main_model_command == _ARG_INSPECT:
                cls._inspect_main_model(args, config)

        elif args.command == _ARG_LOGS and getattr(args, "target", None) == _ARG_MCP:
            # Codex's TUI writes tracing into a SQLite database rather than a log file, which makes
            # the one question worth asking -- did my MCP servers actually come up? -- annoyingly
            # hard to answer. This pulls out just the lifecycle lines.
            import sqlite3

            cls.display_header()
            db = pathlib.Path(CodexInstaller.home_dir()) / "logs_2.sqlite"
            if not db.exists():
                print(
                    f"❌ No ragon log database at {db}. Run a session with `RUST_LOG=codex_mcp=trace ragon` first."
                )
                sys.exit(1)
            try:
                with contextlib.closing(
                    sqlite3.connect(_read_only_database(db.absolute()), uri=True)
                ) as conn:
                    rows = list(conn.execute("SELECT * FROM logs ORDER BY rowid DESC LIMIT 8000"))
            except sqlite3.Error as e:
                print(f"❌ Could not read {db}: {e}")
                sys.exit(1)

            seen = []
            for row in rows:
                text = " ".join(str(x) for x in row)
                if _ARG_SERVER_NAME not in text:
                    continue
                marker = next(
                    (
                        m
                        for m in (
                            "Service initialized as client",
                            "task cancelled",
                            "serve finished",
                            "error",
                        )
                        if m in text
                    ),
                    None,
                )
                if not marker:
                    continue
                start = text.find("server_name=")
                name = text[start + len("server_name=") :].split("}")[0]
                entry = (name, marker)
                if entry not in seen:
                    seen.append(entry)

            if not seen:
                print(
                    "No MCP lifecycle entries found. Run `RUST_LOG=codex_mcp=trace ragon` to record some."
                )
            else:
                console.print("[bold]MCP server lifecycle (most recent first)[/bold]\n")
                for name, marker in seen:
                    icon = "✅" if marker == _ARG_SERVICE_INITIALIZED_AS_CLIENT else "⚠️ "
                    print(f"   {icon} {name:16} {marker}")
                print("\nNote: a server can initialize and then be cancelled — ragon still reports")
                print("      it as 'not initialized' in its startup banner.")
            sys.exit(0)

        elif args.command == _ARG_DESKTOP:
            from dreamference.chat import DesktopRunner

            # `ragon-admin` exists only on a node: the window built here then shows this
            # machine's web UI and never looks for another node's.
            from dreamference.node import NodeIdentity

            NodeIdentity.ensure()

            if args.desktop_command == _ARG_INSTALL:
                sys.exit(DesktopRunner.install())
            elif args.desktop_command == _ARG_RUN:
                sys.exit(DesktopRunner.run())
            elif args.desktop_command == _ARG_BUILD:
                sys.exit(DesktopRunner.build())
            elif args.desktop_command == _ARG_STATUS:
                sys.exit(DesktopRunner.status())

        elif args.command == _ARG_GMAIL:
            sys.exit(cls.handle_gmail(args))

        elif args.command == _ARG_INIT:
            cls.display_header()
            from dreamference.config.config_generator import generate_default_init_config
            from dreamference.config.config_path_resolver import ConfigPathResolver

            target_config_path = getattr(args, "config", None)
            resolved_path = ConfigPathResolver.resolve_path(target_config_path)
            try:
                saved_config_path = generate_default_init_config(
                    resolved_path,
                    cls._init_settings(args),
                    ConfigPathResolver.is_repository_file(resolved_path, target_config_path),
                )
            except (ValueError, OSError) as error:
                sys.exit(f"❌ {error}")
            cls._ask_auth_role()
            from dreamference.context_engine import ContextEngine

            ctx_engine = ContextEngine()
            try:
                summary = ctx_engine.index_workspace(force_reindex=True)
            except PermissionError as error:
                console.print(f"⚠️  {error}")
                summary = None

            # The module-level console. Rebinding `console` anywhere in run_cli made it a local for
            # the whole function, so every other branch that printed with it (e.g. `endpoints`)
            # failed with UnboundLocalError.
            console.print("[bold green]✅ Ragon workspace initialized successfully![/bold green]")
            console.print(f"   [cyan]Ragon Config:[/cyan]       {saved_config_path}")
            console.print(
                f"   [cyan]Active Agent:[/cyan]    {config.agent_runner.upper()} (Default: CODEX)"
            )
            console.print(f"   [cyan]Target Model:[/cyan]    {config.model}")
            if config.draft_model:
                console.print(
                    f"   [cyan]Draft Model:[/cyan]     {config.draft_model} ({config.num_speculative_tokens} tokens)"
                )
            console.print(
                f"   [cyan]HF Auth Token:[/cyan]    {'Configured' if config.hf_token else 'Not Configured'}"
            )
            console.print(f"   [cyan]Target Host:[/cyan]     {config.vllm_host}")
            if summary is not None:
                console.print(
                    f"   [cyan]Indexed Files:[/cyan]   {summary['total_indexed_files']} "
                    f"({summary['total_ast_symbols']} AST symbols)"
                )
            # The first run, one command (owner Q105): install checks, model download, server
            # start and a first `ragon` turn, each still a command of its own.
            from dreamference.cli.first_run import FirstRun

            first_run = FirstRun.run(config, target_config_path, getattr(args, "model", None))
            if first_run:
                sys.exit(first_run)

        elif args.command == _ARG_RUN:
            if args.compat is not None:
                sys.exit(
                    runner.run_session(prompt=args.prompt, debug=args.debug, compat=args.compat)
                )
            sys.exit(runner.run_session(prompt=args.prompt, debug=args.debug))

        elif args.command == _ARG_STATUS:
            cls.handle_status(config)

        elif args.command == _ARG_CLEAR:
            if args.clear_command == _ARG_MODEL_CACHE:
                cls.display_header()
                sys.exit(0 if clear_model_cache() else 1)

            elif args.clear_command == _ARG_TENSORIZE_CACHE:
                cls.display_header()
                sys.exit(0 if clear_tensorizer_cache() else 1)

        elif args.command == _ARG_CLEAR_TENSORIZE_CACHE:
            # The older spelling of `clear tensorize-cache`; it used to parse and then do nothing.
            cls.display_header()
            sys.exit(0 if clear_tensorizer_cache() else 1)
        elif args.command == _ARG_ENDPOINTS:
            from dreamference.cli.first_run import FirstRun

            cls.display_header()
            table = Table(
                title="Available Endpoints (standard /v1 API)",
                show_header=True,
                header_style="bold magenta",
            )
            table.add_column("Endpoint", style="cyan")
            table.add_column("Method", style="green")
            table.add_column("Description")
            table.add_row("/v1/models", "GET", "List available models")
            table.add_row("/v1/chat/completions", "POST", "Chat completions")
            table.add_row("/v1/completions", "POST", "Legacy text completions")
            table.add_row("/v1/embeddings", "POST", "Text embeddings (if supported)")
            table.add_row("/health", "GET", "vLLM server health (if enabled)")
            console.print(table)

            # Detect a local LAN IP for remote access (vLLM binds to 0.0.0.0)
            import socket

            local_ip = "localhost"
            try:
                s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
                s.connect(("8.8.8.8", 80))
                local_ip = s.getsockname()[0]
                s.close()
            except _PROBE_ERRORS:
                pass

            cred_table = Table(title="OpenAPI-compatible Credentials", show_header=False)
            cred_table.add_column("Key", style="bold cyan")
            cred_table.add_column("Value", style="white")
            port = FirstRun.local_server_port(config)
            cred_table.add_row("Base URL (localhost)", f"http://localhost:{port}/v1")
            cred_table.add_row("Base URL (LAN IP)", f"http://{local_ip}:{port}/v1")
            if not FirstRun.serves_here(config):
                cred_table.add_row("Configured base URL", f"{config.vllm_host.rstrip('/')}/v1")
            if ModelMatrixRegistry.diffusion_enabled():
                cred_table.add_row(
                    "Diffusion model URL", f"http://localhost:{DEFAULT_DIFFUSION_PORT}/v1"
                )
            cred_table.add_row(
                "API Key", "Optional (use --api-key on serve; otherwise not required)"
            )
            cred_table.add_row("Auth Header", "Authorization: Bearer <key> (when enabled)")
            console.print(cred_table)
            print(
                "\n💡 Use with any client that speaks the standard /v1 chat-completions API: point its base_url "
                "at the endpoint above."
            )

        elif args.command == _ARG_SERVER:
            from dreamference.chat.secondary_bridge_migration import (
                BRIDGE_MIGRATION_COMMAND,
                migrate_secondary_bridges,
            )
            from dreamference.cli.first_run import FirstRun

            if args.server_command == BRIDGE_MIGRATION_COMMAND:
                if not migrate_secondary_bridges(
                    for_provision=True, signal_stopped=args.signal_stopped
                ):
                    sys.exit(1)
                return
            if hasattr(args, "port"):
                args.port = FirstRun.local_server_port(config, args.port)
            if args.server_command == _ARG_START:
                cls._handle_server_start(args, config, raw_argv, fallback_origin)
            if args.server_command == _ARG_STOP:
                cls.display_header()
                cls._end_model_server(args.port, remove=False)
                cls._end_node_sidecars(remove=False)
                sidecar_stopped = True
                if ModelMatrixRegistry.diffusion_enabled():
                    sidecar_stopped = DiffusionServerManager(
                        host=f"http://localhost:{args.diffusion_port}"
                    ).stop_server(port=args.diffusion_port)
                else:
                    DiffusionServerManager.remove_leftover(args.diffusion_port)
                if sidecar_stopped is False:
                    sys.exit(1)
            elif args.server_command == _ARG_REMOVE:
                cls.display_header()
                cls._end_model_server(args.port, remove=True)
                cls._end_node_sidecars(remove=True)
                sidecar_removed = True
                if ModelMatrixRegistry.diffusion_enabled():
                    sidecar_removed = DiffusionServerManager(
                        host=f"http://localhost:{args.diffusion_port}"
                    ).remove_server(port=args.diffusion_port)
                else:
                    DiffusionServerManager.remove_leftover(args.diffusion_port)
                if sidecar_removed is False:
                    sys.exit(1)
            elif args.server_command == _ARG_STATUS:
                from dreamference.vllm_server.model_gate import ModelGate

                print("\n".join(ModelGate.describe(config.vllm_host)))
                sys.exit(0)
            elif args.server_command == _ARG_GUARD:
                PsiGuardUnit.tell()
            elif args.server_command == _ARG_LOGS:
                cls.display_header()
                vllm_mgr = VLLMServerManager(host=f"http://localhost:{args.port}")
                try:
                    vllm_mgr.show_request_logs(port=args.port)
                except KeyboardInterrupt:
                    print("\nStopped tailing logs.")

        elif args.command == _ARG_AUDIT:
            cls._handle_audit(args)

        elif args.command == _ARG_SWE_BENCH_CMD:
            from dreamference.swe_bench.swe_bench_command import SweBenchCommand

            sys.exit(SweBenchCommand.dispatch(args))

        elif args.command == _ARG_ACCOUNTS:
            from dreamference.accounts import AccountsAdmin

            sys.exit(AccountsAdmin.run_unlock(args))

        elif args.command == _ARG_NODE:
            from dreamference.accounts import AccountsAdmin, AccountsMigrate
            from dreamference.accounts.accounts_enterprise_admin import AccountsEnterpriseAdmin
            from dreamference.accounts.accounts_key_admin import COMMAND as SIGNING_KEY_COMMAND
            from dreamference.accounts.accounts_key_admin import AccountsKeyAdmin
            from dreamference.node import NodeAdvertiser
            from dreamference.node.cluster_role import COMMANDS as CLUSTER_ROLE_COMMANDS
            from dreamference.node.cluster_role import ClusterRole

            if EmergencyCommand.handles(args.node_command):
                sys.exit(EmergencyCommand.run(args))
            if args.node_command == AccountsMigrate.PRIMARY_COMMAND:
                sys.exit(AccountsMigrate.run_primary(args))
            if args.node_command == AccountsMigrate.MIGRATE_COMMAND:
                sys.exit(AccountsMigrate.run_migrate(args))
            if args.node_command in CLUSTER_ROLE_COMMANDS:
                sys.exit(ClusterRole.run(args))
            if args.node_command == _ARG_USER:
                sys.exit(AccountsAdmin.run(args))
            if args.node_command == SIGNING_KEY_COMMAND:
                sys.exit(AccountsKeyAdmin.run(args))
            if args.node_command == _ARG_SSO:
                sys.exit(AccountsEnterpriseAdmin.run(args))

            if args.node_command == _ARG_ENABLE:
                _refuse_forge_record(args)
                try:
                    enabled = NodeAdvertiser.enable(no_web=args.no_web, yes=args.yes)
                except AirgapRefusalError as refusal:
                    sys.exit(str(refusal))
                # The forge is part of the node (FORGEJO O1).
                forge_done = not enabled or args.no_forge or _set_up_forge(args)
                if enabled:
                    # On by default on every node (MONITORING O11); a failure does not fail the enable.
                    _start_node_monitor()
                sys.exit(0 if enabled and forge_done else 1)
            if args.node_command == _ARG_DISABLE:
                disabled = NodeAdvertiser.disable()
                if disabled:
                    # The forge listens only where the node advertises itself (FORGEJO §0.3).
                    from dreamference.forge.forge_service import ForgeService

                    ForgeService.rebind()
                    from dreamference.node.node_monitor_service import NodeMonitorService

                    NodeMonitorService.off()
                sys.exit(0 if disabled else 1)
            if args.node_command == _ARG_STATUS and not args.name:
                print(NodeAdvertiser.status())
                if sys.platform == _DARWIN:
                    from dreamference.chat import mac_sidecars

                    print(
                        "\n".join(
                            mac_sidecars.MacSidecars.status_lines(mac_sidecars.searxng_macos._run)
                        )
                    )
                sys.exit(0)
            if args.node_command == _ARG_ID:
                from dreamference.node import NodeIdentity

                print(NodeIdentity.ensure())
                sys.exit(0)
            if args.node_command == _ARG_CERTIFICATES:
                from dreamference.node.node_certificate import NodeCertificate

                sys.exit(
                    NodeCertificate.run(renew=args.renew, replace_primary=args.replace_primary)
                )
            if args.node_command == _ARG_WAIT:
                from dreamference.node.unpaired_node import UnpairedNode

                sys.exit(UnpairedNode.wait())
            if args.node_command == _ARG_DOOR:
                if not sys.platform.startswith("linux"):
                    print("The door needs systemd; this machine is not a Linux node.")
                    sys.exit(0)
                from dreamference.node.cluster_door_setup import ClusterDoorSetup

                if args.install or args.name is not None:
                    sys.exit(ClusterDoorSetup.install(yes=args.yes, name=args.name))
                if args.remove:
                    sys.exit(ClusterDoorSetup.remove(yes=args.yes))
                if args.close_model_port:
                    sys.exit(ClusterDoorSetup.close_model_port())
                sys.exit(ClusterDoorSetup.status())
            if args.node_command == _ARG_UPGRADE:
                from dreamference.node.cluster_upgrade import ClusterUpgrade

                sys.exit(ClusterUpgrade.run(notice=args.notice, name=args.name))
            if args.node_command == _ARG_CHECK:
                from dreamference.node.node_pool_check import NodePoolCheck

                sys.exit(NodePoolCheck.run(send_model=args.send_model))
            from dreamference.node import NodePairing, NodeRemote, NodeServe

            if args.node_command == _ARG_STATUS:
                sys.exit(NodeRemote.status(args.name))
            if args.node_command == _ARG_LIST:
                from dreamference.node.removed_nodes import RemovedNodes

                print("\n".join([*NodeRemote.list_lines(), *RemovedNodes.lines()]))
                sys.exit(0)
            if args.node_command == _ARG_ADD:
                cls._legacy_pairing_notice("node add")
                sys.exit(
                    0 if NodePairing.add(args.name, user=args.user, ssh_port=args.ssh_port) else 1
                )
            if args.node_command == _ARG_REMOVE:
                sys.exit(cls._node_remove(args))
            if args.node_command == _ARG_SET:
                sys.exit(NodeRemote.set_model(args.name, args.model))
            if args.node_command == _ARG_START:
                sys.exit(NodeRemote.start(args.name))
            if args.node_command == _ARG_STOP:
                sys.exit(NodeRemote.stop(args.name))
            if args.node_command == _ARG_SYNC_MODEL:
                from dreamference.node import NodeModelSync
                from dreamference.node.node_adapter_sync import NodeAdapterSync

                # The installed adapters signed by Dreamference follow the model (ADAPTERS §6.4).
                model_code = NodeModelSync.sync(args.name, args.model, address=args.address)
                synced, lines = NodeAdapterSync.after(
                    model_code, args.name, args.model, args.address
                )
                sys.stdout.writelines(f"{line}\n" for line in lines)
                sys.exit(synced)
            if args.node_command in ("run", "jobs", "logs", "cancel", "fetch", "job-exec"):
                from dreamference.node import NodeJob, NodeJobSender

                if args.node_command == _ARG_RUN:
                    # argparse hands everything after the node's name to the command, options
                    # included, so the options written after the name are read here.
                    options, job_command = NodeJobSender.split_run_arguments(args.job_command)
                    sys.exit(
                        NodeJobSender.run(
                            args.name,
                            job_command,
                            memory=options.memory or args.memory,
                            time_limit=options.time or args.time,
                            test=options.test or args.test,
                            gpu=options.gpu or args.gpu,
                            setup=options.setup or args.setup,
                            out=options.out or args.out,
                            binds=(args.bind or []) + options.bind,
                        )
                    )
                if args.node_command == _ARG_JOBS:
                    sys.exit(NodeJobSender.jobs(args.name))
                if args.node_command == _ARG_LOGS:
                    sys.exit(NodeJobSender.logs(args.job))
                if args.node_command == _ARG_CANCEL:
                    sys.exit(NodeJobSender.cancel(args.job))
                if args.node_command == _ARG_FETCH:
                    sys.exit(NodeJobSender.fetch(args.job))
                sys.exit(NodeJob.execute(args.job))
            from dreamference.node.node_power_settings import COMMANDS as POWER_COMMANDS

            if args.node_command in POWER_COMMANDS:
                from dreamference.node.node_power_settings import NodePowerSettings

                sys.exit(NodePowerSettings.dispatch(args))
            if args.node_command == _ARG_PROVISION:
                from dreamference.node.node_provisioner import NodeProvisioner

                cls._legacy_pairing_notice("node provision")
                options = {
                    name: getattr(args, name)
                    for name in (
                        "all",
                        "user",
                        "model",
                        "source",
                        "per_host_password",
                        "mesh",
                        "web",
                        "no_start",
                        "no_forge",
                        "restart",
                        "os_update",
                        "dry_run",
                        "via",
                        "match",
                        "start_timeout",
                        "role",
                        "model_source",
                    )
                }
                sys.exit(NodeProvisioner(args.hosts, options).run())
            if args.node_command == _ARG_PREPARE:
                from dreamference.node.node_prepare import NodePrepare

                sys.exit(NodePrepare.exit_status())
            if args.node_command == _ARG_ASKPASS:
                from dreamference.node.fleet_askpass import FleetAskpass

                sys.exit(FleetAskpass.ask())
            if args.node_command == _ARG_AUTHORIZE:
                if args.revoke_push is not None:
                    sys.exit(0 if NodeServe.revoke_push(args.revoke_push) else 1)
                if args.check_primary or args.follow_primary:
                    from dreamference.node.node_admin_runtime import NodeAdminRuntime

                    sys.exit(
                        0
                        if NodeAdminRuntime.push_follow(sys.stdin, check_only=args.check_primary)
                        else 1
                    )
                sys.exit(0 if NodeServe.authorize(sys.stdin.read()) else 1)
            if args.node_command == _ARG_SERVE_JOB:
                sys.exit(NodeServe.serve(os.environ.get("SSH_ORIGINAL_COMMAND"), key_tag=args.key))
            print(
                "usage: ragon-admin node "
                "{enable,disable,status,list,add,remove,set,start,stop,sync-model,run,jobs,logs,cancel,fetch}"
            )
            sys.exit(2)

        elif args.command in ForgeCommand.COMMANDS:
            sys.exit(ForgeCommand.dispatch(args))

        elif args.command == _ARG_HOST:
            from dreamference.vllm_server import HostSafetySetup

            if args.host_command == _ARG_CHECK:
                sys.exit(0 if HostSafetySetup.check() else 1)
            if args.host_command == _ARG_SETUP:
                if args.reversible or args.dry_run or args.restore:
                    ok = HostSafetySetup.setup_reversible(
                        yes=args.yes, dry_run=args.dry_run, restore=args.restore
                    )
                    sys.exit(0 if ok else 1)
                sys.exit(0 if HostSafetySetup.setup(yes=args.yes) else 1)
            if args.host_command == ROOT_HELPER_COMMAND:
                sys.exit(HostRootHelperCommand.run(args))
            print("usage: ragon-admin host {check,setup,root-helper}")
            sys.exit(2)

        elif args.command == _ARG_NIGHT:
            from dreamference.night_shift import (
                NightShiftRunner,
                NightShiftScheduler,
            )

            if args.night_command == _ARG_ENABLE:
                sys.exit(0 if NightShiftScheduler.enable(args.window) else 1)
            if args.night_command == _ARG_DISABLE:
                sys.exit(0 if NightShiftScheduler.disable() else 1)
            if args.night_command == _ARG_STATUS:
                print(NightShiftScheduler.status())
                from dreamference.vllm_server.model_gate import ModelGate

                print("\n".join(ModelGate.describe(config.vllm_host)))
                sys.exit(0)
            if args.night_command == _ARG_RUN:
                sys.exit(
                    NightShiftRunner.run(
                        until=args.until,
                        minutes=args.minutes,
                        idle_minutes=args.idle_minutes,
                        ignore_sessions=args.ignore_open_sessions,
                    )
                )
            if args.night_command in ("pause", "resume"):
                sys.exit(
                    cls.handle_gate_pause(
                        config.vllm_host,
                        args.duration if args.night_command == _ARG_PAUSE else None,
                    )
                )
            if args.night_command in ("autofill",):
                sys.exit(cls.handle_night_autofill(args.dry_run, args.max))
            if args.night_command in ("every",):
                sys.exit(cls.handle_night_every(args))
            if args.night_command in ("migrate",):
                sys.exit(cls.handle_night_migrate(args.undo, from_update=args.from_update))
            if args.night_command in ("archive",):
                sys.exit(cls.handle_night_archive(args.weeks))
            print(
                "usage: ragon-admin night {enable,disable,status,run,autofill,every,migrate,archive,pause,resume}"
            )
            sys.exit(2)

        elif args.command == _ARG_CODE:
            from dreamference.cli.code_index_setup import CodeIndexSetup

            if args.code_command == _ARG_SETUP:
                sys.exit(0 if CodeIndexSetup.install() else 1)
            print("usage: ragon-admin code setup")
            sys.exit(2)

        elif args.command == _ARG_CODEX:
            import subprocess

            from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

            if args.codex_command == _ARG_BUILD:
                cls._refuse_during_night_run("codex build")
                # Only a node has Python, so building here marks the machine as one: the launcher
                # then uses the local model server and never browses for another.
                from dreamference.node import NodeIdentity

                NodeIdentity.ensure()
                # Asked before the build: afterwards a build that compiled and one that found
                # nothing to do both report success.
                was_current = CodexBrandedBuilder.is_current()
                built = CodexBrandedBuilder.build(force=args.force)
                if built and not args.no_audit and (args.force or not was_current):
                    # A new binary is when a new network channel would appear. The verdict is
                    # printed and recorded; it never changes the build's exit code.
                    from dreamference.audit import EgressAudit

                    EgressAudit.after_build()
                sys.exit(0 if built else 1)
            if args.codex_command == _ARG_TEST:
                from dreamference.runner.codex_test_runner import CodexTestRunner

                sys.exit(
                    CodexTestRunner.run(
                        user_filter=args.filter,
                        test_threads=args.test_threads,
                        jobs=args.jobs,
                        memory_max=args.memory_max,
                        accept_snapshots=args.accept_snapshots,
                    )
                )
            # The branded build only -- never an upstream `codex` from PATH.
            if not CodexInstaller.install_if_missing():
                sys.exit(1)
            codex_bin = CodexInstaller.get_codex_executable()
            if codex_bin is None:
                sys.exit(1)
            if args.codex_command == _ARG_START:
                print("🚀 Starting ragon's app-server daemon...")
                # The lifecycle command detaches the server and exits after its readiness probe.
                returncode = subprocess.call(
                    [codex_bin, "app-server", "daemon", "start"], stdout=subprocess.DEVNULL
                )
                if returncode != 0:
                    print(f"❌ ragon's app-server daemon did not start (exit code {returncode}).")
                    sys.exit(returncode)
                print("✅ ragon's app-server daemon started.")
            elif args.codex_command == _ARG_STOP:
                print("🛑 Stopping ragon's app-server daemon...")
                returncode = subprocess.call([codex_bin, "app-server", "daemon", "stop"])
                if returncode != 0:
                    print(f"❌ ragon's app-server daemon did not stop (exit code {returncode}).")
                    sys.exit(returncode)
                print("✅ ragon's app-server daemon stopped.")

        elif args.command == _ARG_LOGS and args.target == _ARG_PRUNE:
            excess = cls._prune_logs()
            if excess:
                print(
                    f"⚠️  Logs are still {excess} bytes over budget after pruning closed archives."
                )
                sys.exit(1)
            print("✅ Logs are within the diagnostics budget.")
            sys.exit(0)

        elif args.command == _ARG_LOGS:
            from dreamference.cli.first_run import FirstRun

            cls.display_header()
            port = FirstRun.local_server_port(config, args.port)
            vllm_mgr = VLLMServerManager(host=f"http://localhost:{port}")
            try:
                vllm_mgr.show_request_logs(port=port)
            except KeyboardInterrupt:
                print("\nStopped tailing logs.")

        elif args.command == _ARG_DIAG:
            sys.exit(cls.run_diag(args.out, args.content_record))

        elif args.command == _ARG_PROFILE:
            sys.exit(cls.run_profile(args.profile_args))

        elif args.command == _ARG_INDEX:
            cls._refuse_during_night_run("index")
            cls.display_header()
            target_dir = args.dir or str(pathlib.Path.cwd())
            if not pathlib.Path(target_dir).is_dir():
                console.print("❌ There is no such folder; nothing was indexed.")
                sys.exit(1)
            from dreamference.context_engine import ContextEngine

            ctx_engine = ContextEngine(workspace_root=target_dir)
            try:
                with console.status("[bold green]Indexing workspace AST & vectors...[/bold green]"):
                    summary = ctx_engine.index_workspace(force_reindex=args.force)
            except PermissionError as error:
                console.print(f"⚠️  {error}")
                sys.exit(1)
            console.print("[bold green]✅ Workspace Indexed![/bold green]")
            console.print(f"   Files Indexed: {summary['total_indexed_files']}")
            console.print(f"   AST Symbols:   {summary['total_ast_symbols']}")

        elif args.command == _ARG_DOCS:
            if args.docs_command == _ARG_SETUP:
                from dreamference.runner.docs_index_setup import DocsIndexSetup

                sys.exit(0 if DocsIndexSetup.install() else 1)
            print("usage: ragon-admin docs {setup}")
            sys.exit(2)

        elif args.command == _ARG_SEARXNG:
            from dreamference.cli.searxng_command import SearxngCommand

            sys.exit(SearxngCommand.run(args.searxng_command))

        elif args.command == _ARG_ADVISOR:
            from dreamference.cli.advisor_command import AdvisorCommand

            words = [args.advisor_command or ""]
            if words[0] == _ADVISOR_SETUP:
                words += [] if args.half is None else ["--half", str(args.half)]
                words += [] if args.peer is None else ["--peer", args.peer]
                machines = getattr(args, "machines", None)
                words += ["--machines", *machines] if machines else []
                words += ["--keep-desktop"] if args.keep_desktop else []
            elif words[0] == _ADVISOR_REMOVE and args.purge:
                words.append("--purge")
            elif words[0] == _ADVISOR_TEXT_ONLY:
                words.append(args.state)
            advisor_args = [w for w in words if w]
            env = AdvisorCommand.default_env(args.config)
            sys.exit(AdvisorCommand.run(advisor_args, env=env))

        elif args.command == _ARG_GOOGLE:
            cls._run_google(args.google_command)

        elif args.command == _ARG_IMAGES:
            sys.exit(cls._run_images(args, config))

        elif args.command == ADAPTER_COMMAND:
            sys.exit(AdapterCommand.run(args, config))

        elif args.command == MONITOR_COMMAND:
            sys.exit(MonitorCommand.run(args))

        elif args.command == PEER_COMMAND:
            sys.exit(PeerCommand.run(args))

        elif args.command == _ARG_BROWSER:
            sys.exit(cls._run_browser(args))

        elif args.command == _ARG_VOICE:
            sys.exit(cls._run_voice(args.voice_command))

        elif args.command == _ARG_MATRIX:
            from dreamference.chat.matrix_homeserver import MatrixHomeserver

            actions = {
                "start": lambda: MatrixHomeserver.start(getattr(args, "network", None)),
                "stop": MatrixHomeserver.stop,
                "status": MatrixHomeserver.status,
                "add-user": lambda: MatrixHomeserver.add_user(args.name),
                "push": lambda: MatrixHomeserver.set_push(args.state == _ARG_ON),
                "remove": lambda: MatrixHomeserver.remove(args.yes),
            }
            action = actions.get(args.matrix_command or "")
            if action is None:
                print("usage: ragon-admin matrix {start,stop,status,add-user,push,remove}")
                sys.exit(2)
            sys.exit(action())

        elif args.command == REMOTE_COMMAND:
            from dreamference.remote.remote_access import RemoteAccess

            actions = {
                "setup": lambda: RemoteAccess.setup(
                    args.dns_name,
                    yes=args.yes,
                    ssh_to=args.ssh_to,
                    box_only=args.box_only,
                    ca_scope=args.ca_scope,
                    narrow_ca=args.narrow_ca,
                ),
                "status": RemoteAccess.status,
                "remove": lambda: RemoteAccess.remove(purge=args.purge, yes=args.yes),
                "code": lambda: (
                    RemoteAccess.bundle_file(
                        args.bundle_file,
                        ttl=args.ttl,
                        join=args.join,
                        name=args.name,
                        ssh_user=args.ssh_user,
                    )
                    if args.bundle_file
                    else RemoteAccess.code()
                ),
                "peers": RemoteAccess.peers,
                "revoke": lambda: RemoteAccess.revoke(args.peer),
                "certificate": lambda: cls._remote_certificate(args),
                "hooks": lambda: cls._remote_hooks(args),
            }
            action = actions.get(args.remote_command or "")
            if action is None:
                print(
                    "usage: ragon-admin remote "
                    "{setup,status,remove,code,peers,revoke,certificate,hooks}"
                )
                sys.exit(2)
            # A phone's bundle pairs no node; the other two forms enrol a machine that may be one.
            if args.remote_command == _ARG_CODE and (args.join or not args.bundle_file):
                cls._legacy_pairing_notice("remote code")
            sys.exit(action())

        elif args.command == CLOUD_COMMAND:
            sys.exit(cls._run_cloud_cli(args))

        elif args.command == _ARG_WEB and getattr(args, "web_command", None) == _ARG_PUBLIC:
            sys.exit(cls._web_public(args))

        elif args.command == _ARG_WEB:
            cls.display_header()
            # Lazy for the same reason as the context engine: web_canvas imports it, and
            # `ragon-admin web` is the only subcommand that needs either.
            from dreamference.web_canvas import serve_web_canvas

            try:
                serve_web_canvas(port=args.port)
            except KeyboardInterrupt:
                console.print("\n[yellow]Stopping Web Canvas UI...[/yellow]")


def _utf8_output() -> None:
    """Makes redirected output UTF-8 on Windows, where its code page cannot carry every message.

    A console there takes UTF-8 already; a pipe (a command run over SSH) or a file does not.
    """
    if sys.platform != _WINDOWS:
        return
    for stream in (sys.stdout, sys.stderr):
        reconfigure = getattr(stream, "reconfigure", None)
        if callable(reconfigure):
            with contextlib.suppress(OSError, ValueError):
                reconfigure(encoding="utf-8", errors="replace")


def _current_folder_is_gone() -> bool:
    """Tells whether the folder this program was started in has been removed."""
    try:
        pathlib.Path.cwd()
    except FileNotFoundError:
        return True
    return False


def main(argv: list[str] | None = None) -> None:
    """Standalone CLI main function.

    `ragon` is not defined here: it is the Rust binary built from the codex submodule, with the
    session setup this package used to do compiled into it (see `ragon-rs/`).

    Args:
        argv (Optional[List[str]]): Arguments to parse; None reads `sys.argv`.
    """
    _utf8_output()
    try:
        if argv is None:
            InstalledVersion().hand_over()
        with command_span():
            DreamferenceCLIController.run_cli(argv, log_startup=True)
    except KeyboardInterrupt:
        print("\nGoodbye!")
        sys.exit(0)
    except FileNotFoundError as error:
        # A relative path, or none at all, in a removed folder is the folder's fault (#1650).
        absolute = error.filename is not None and pathlib.Path(error.filename).is_absolute()
        if absolute or not _current_folder_is_gone():
            raise
        print(
            "❌ The current folder was removed: change to another folder and run this again.",
            file=sys.stderr,
        )
        sys.exit(1)
