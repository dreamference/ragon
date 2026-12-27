"""Continue IDE Session Runner & Configurator for Dreamference.

This module provides the ContinueRunner class which writes `~/.continue/config.json` with
vLLM OpenAI endpoint settings (including tab autocomplete models), verifies readiness,
and launches VS Code.
"""

import itertools
import json
import os
import secrets
import subprocess
import sys
from pathlib import Path
from typing import Final

from dreamference.config import DreamferenceConfig
from dreamference.runner.continue_installer import ContinueInstaller
from dreamference.runner.vllm_readiness_waiter import VLLMReadinessWaiter
from dreamference.vllm_server import VLLMServerManager

DEFAULT_CONFIG_MODE: Final[int] = 0o666
FILE_MODE_MASK: Final[int] = 0o777
TEMP_TOKEN_BYTES: Final[int] = 8


def _say(text: str) -> None:
    """Writes one line for the person launching Continue."""
    sys.stdout.write(text + "\n")


def _create_exclusive_file(path: Path, content: bytes, mode: int) -> bool:
    """Create a new file with `mode` and `content`, returning False if `path` exists."""
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_BINARY", 0)
    try:
        descriptor = os.open(path, flags, mode)
    except FileExistsError:
        return False
    try:
        with os.fdopen(descriptor, "wb") as handle:
            if hasattr(os, "fchmod"):
                os.fchmod(handle.fileno(), mode)
            handle.write(content)
            handle.flush()
    except BaseException:
        path.unlink(missing_ok=True)
        raise
    return True


def _backup_unmerged_config(config_path: Path, content: bytes, mode: int) -> Path:
    """Save `content` to the first free `config.json.bak`, `config.json.bak.1`, ... path."""
    for number in itertools.count():
        suffix = f".bak.{number}" if number else ".bak"
        candidate = config_path.with_name(f"{config_path.name}{suffix}")
        if _create_exclusive_file(candidate, content, mode):
            return candidate
    raise AssertionError("unreachable")


def _read_existing_config(config_path: Path) -> tuple[bytes, int] | None:
    """Read raw bytes and permission bits from `config_path`, or return None if absent."""
    try:
        with Path(config_path).open("rb") as handle:
            mode = os.fstat(handle.fileno()).st_mode & FILE_MODE_MASK
            return handle.read(), mode
    except FileNotFoundError:
        return None


def _merge_or_backup_existing(
    config_path: Path, defaults: dict[str, object]
) -> tuple[dict[str, object], int | None]:
    """Merge endpoint keys into an existing JSON object, or back up unmergeable bytes."""
    existing_file = _read_existing_config(config_path)
    if existing_file is None:
        return defaults, None
    raw_bytes, mode = existing_file
    try:
        parsed = json.loads(raw_bytes.decode("utf-8"))
    except ValueError:
        parsed = None
    if isinstance(parsed, dict):
        merged: dict[str, object] = {
            **parsed,
            "models": defaults["models"],
            "tabAutocompleteModel": defaults["tabAutocompleteModel"],
        }
        return merged, mode
    # Continue reads JSON with comments, which json.loads cannot: keep the user's file in a
    # fresh exclusive backup rather than overwrite an earlier backup or lose it to ours.
    _backup_unmerged_config(config_path, raw_bytes, mode)
    return defaults, mode


def _allocate_temp_config(config_path: Path, mode: int) -> Path:
    """Reserve an exclusive temporary sibling path in `config_path`'s directory."""
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_BINARY", 0)
    pid = os.getpid()
    for _ in itertools.count():
        token = secrets.token_hex(TEMP_TOKEN_BYTES)
        candidate = config_path.with_name(f".{config_path.name}.{pid}.{token}.tmp")
        try:
            descriptor = os.open(candidate, flags, mode)
        except FileExistsError:
            continue
        os.close(descriptor)
        return candidate
    raise AssertionError("unreachable")


def _write_config_atomically(
    config_path: Path, config_data: dict[str, object], mode: int | None
) -> None:
    """Write `config_data` to a sibling temp file and atomically replace `config_path`."""
    create_mode = DEFAULT_CONFIG_MODE if mode is None else mode
    temp_path = _allocate_temp_config(config_path, create_mode)
    try:
        if mode is not None:
            temp_path.chmod(mode)
        with Path(temp_path).open("w", encoding="utf-8") as handle:
            json.dump(config_data, handle, indent=2)
            handle.flush()
        temp_path.replace(config_path)
    except BaseException:
        temp_path.unlink(missing_ok=True)
        raise


class ContinueRunner:
    """Runner class orchestrating Continue sessions connected to local GB10 vLLM endpoints."""

    def __init__(self, config: DreamferenceConfig | None = None):
        """Initializes ContinueRunner with configuration and vLLM server manager instances.

        Args:
            config (Optional[DreamferenceConfig]): Configuration instance (defaults to DreamferenceConfig()).
        """
        self.config: DreamferenceConfig = config or DreamferenceConfig()
        self.vllm_manager: VLLMServerManager = VLLMServerManager(host=self.config.vllm_host)

    def ensure_continue_config(self) -> Path:
        """Ensures `~/.continue/config.json` holds the local endpoint and tab completion settings.

        Returns:
            Path: Path object pointing to `~/.continue/config.json`.
        """
        continue_dir = Path.home() / ".continue"
        continue_dir.mkdir(parents=True, exist_ok=True)
        config_path = continue_dir / "config.json"

        hf_model = VLLMReadinessWaiter.served_model(self.vllm_manager, self.config.model)
        # The endpoint serves exactly one model. The draft model is a speculative head vLLM uses
        # internally, not a model it serves, and the old 1.5B fallback was never served either, so
        # every autocomplete request named a model that did not exist.
        tab_model = hf_model

        config_data: dict[str, object] = {
            "models": [
                {
                    "title": f"Ragon local ({self.config.model})",
                    "provider": "openai",
                    "model": hf_model,
                    "apiBase": f"{self.config.vllm_host.rstrip('/')}/v1/",
                    "apiKey": "gb10-local-token",
                }
            ],
            "tabAutocompleteModel": {
                "title": "Ragon Tab Autocomplete",
                "provider": "openai",
                "model": tab_model,
                "apiBase": f"{self.config.vllm_host.rstrip('/')}/v1/",
                "apiKey": "gb10-local-token",
            },
        }

        merged_data, existing_mode = _merge_or_backup_existing(config_path, config_data)
        _write_config_atomically(config_path, merged_data, existing_mode)
        return config_path

    def run_session(self, prompt: str | None = None, debug: bool = False) -> int:
        """Configures Continue, checks vLLM health, installs extension, and opens VS Code.

        Args:
            prompt (Optional[str]): Optional prompt message.
            debug (bool): Enable debug logging.

        Returns:
            int: Subprocess exit code (0 for success).
        """
        # Step 1: Ensure local vLLM endpoint is online
        waiter = VLLMReadinessWaiter(config=self.config)
        if not self.vllm_manager.check_health() and not waiter.wait_for_vllm():
            return 1

        # Step 2: Ensure VS Code and Continue extension are installed
        if not ContinueInstaller.is_vscode_installed():
            _say("❌ VS Code CLI (`code` or `codium`) is not installed or not in PATH.")
            _say("💡 Install VS Code or add `code` to PATH to launch Continue.")
            return 1

        ContinueInstaller.install_continue_if_missing()

        # Step 3: Write ~/.continue/config.json
        cfg_path = self.ensure_continue_config()
        _say(f"✅ Configured Continue IDE settings at {cfg_path}")

        code_bin = ContinueInstaller.get_vscode_executable()
        _say(
            f"🚀 Launching VS Code with Continue extension ({self.config.model} + Tab Autocomplete)..."
        )
        try:
            if code_bin is None:
                raise FileNotFoundError("no `code` or `codium` found")
            return subprocess.call([code_bin, str(Path.cwd())])
        except OSError as e:
            _say(f"❌ Failed to launch VS Code: {e}")
            return 1
