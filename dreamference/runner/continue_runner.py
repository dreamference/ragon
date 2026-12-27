"""Continue IDE Session Runner & Configurator for Dreamference.

This module provides the ContinueRunner class which writes `~/.continue/config.json` with
vLLM OpenAI endpoint settings (including tab autocomplete models), verifies readiness,
and launches VS Code.
"""

import io
import json
import os
import shutil
import stat
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any, TextIO

from dreamference.config import DreamferenceConfig
from dreamference.runner.continue_installer import ContinueInstaller
from dreamference.runner.vllm_readiness_waiter import VLLMReadinessWaiter
from dreamference.vllm_server import VLLMServerManager


def _say(text: str) -> None:
    """Writes one line for the person launching Continue."""
    sys.stdout.write(text + "\n")


def _existing_mode(path: Path) -> int | None:
    """Reads permission bits from an existing file when available.

    Args:
        path: File path whose mode bits should be preserved.

    Returns:
        Permission mode bits suitable for `Path.chmod`, or `None` if unavailable.
    """
    try:
        return stat.S_IMODE(path.stat().st_mode)
    except OSError:
        return None


def _fsync_stream(handle: TextIO) -> None:
    """Flushes an open text stream's file descriptor to storage when backed by an OS fd.

    Args:
        handle: Open text stream that has already flushed its Python buffer.
    """
    try:
        fd = handle.fileno()
    except (AttributeError, io.UnsupportedOperation):
        return
    os.fsync(fd)


def _atomic_backup(source: Path, destination: Path) -> None:
    """Copies `source` to `destination` atomically through a sibling temporary file.

    Args:
        source: Existing file to preserve.
        destination: Backup file path in the same directory.
    """
    fd, raw_tmp = tempfile.mkstemp(
        prefix=f".{destination.name}.",
        suffix=".tmp",
        dir=destination.parent,
    )
    os.close(fd)
    tmp_path = Path(raw_tmp)
    replaced = False
    try:
        shutil.copy2(source, tmp_path)
        tmp_path.replace(destination)
        replaced = True
    finally:
        if not replaced:
            tmp_path.unlink(missing_ok=True)


def _atomic_write_text(target: Path, content: str, mode: int | None) -> None:
    """Writes UTF-8 text to a sibling temporary file and replaces `target` after close.

    Args:
        target: Destination path to create or replace.
        content: Complete UTF-8 text to write.
        mode: Optional permission bits to preserve from an existing file.
    """
    fd, raw_tmp = tempfile.mkstemp(prefix=f".{target.name}.", suffix=".tmp", dir=target.parent)
    os.close(fd)
    tmp_path = Path(raw_tmp)
    replaced = False
    try:
        with tmp_path.open("w", encoding="utf-8") as handle:
            handle.write(content)
            handle.flush()
            _fsync_stream(handle)
        if mode is not None:
            tmp_path.chmod(mode)
        tmp_path.replace(target)
        replaced = True
    finally:
        if not replaced:
            tmp_path.unlink(missing_ok=True)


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

        config_data: dict[str, Any] = {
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

        existing_mode: int | None = None
        if config_path.exists():
            existing_mode = _existing_mode(config_path)
            merged = False
            try:
                with Path(config_path).open(encoding="utf-8") as f:
                    existing = json.load(f)
                if isinstance(existing, dict):
                    existing["models"] = config_data["models"]
                    existing["tabAutocompleteModel"] = config_data["tabAutocompleteModel"]
                    config_data = existing
                    merged = True
            except (OSError, ValueError):
                merged = False
            if not merged:
                # Continue reads JSON with comments, which json.load cannot: keep the user's file
                # rather than lose it to ours.
                _atomic_backup(config_path, config_path.with_name("config.json.bak"))

        _atomic_write_text(config_path, json.dumps(config_data, indent=2), existing_mode)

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
