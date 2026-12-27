"""Continue IDE Session Runner & Configurator for Dreamference.

This module provides the ContinueRunner class which writes `~/.continue/config.json` with
vLLM OpenAI endpoint settings (including tab autocomplete models), verifies readiness,
and launches VS Code.
"""

import itertools
import json
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Any

from dreamference.config import DreamferenceConfig
from dreamference.runner.continue_installer import ContinueInstaller
from dreamference.runner.vllm_readiness_waiter import VLLMReadinessWaiter
from dreamference.vllm_server import VLLMServerManager


def _say(text: str) -> None:
    """Writes one line for the person launching Continue."""
    sys.stdout.write(text + "\n")


def _back_up(path: Path, content: bytes) -> Path:
    """Keeps `content`, read from `path`, in the first free `<name>.bak`, `<name>.bak.1`, ….

    The name is taken by an exclusive create, so neither an earlier backup nor one that another
    launch makes at the same moment is written over. The copy gets the rights of the file.
    """
    for number in itertools.count():
        backup = path.with_name(f"{path.name}.bak.{number}" if number else f"{path.name}.bak")
        try:
            backup.touch(mode=0o600, exist_ok=False)
        except FileExistsError:
            continue
        try:
            with backup.open("r+b") as handle:
                handle.write(content)
            shutil.copystat(path, backup)
        except BaseException:
            backup.unlink(missing_ok=True)
            raise
        return backup
    raise AssertionError("unreachable")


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

        if config_path.exists():
            merged = False
            content = config_path.read_bytes()
            try:
                existing = json.loads(content.decode("utf-8"))
                if isinstance(existing, dict):
                    existing["models"] = config_data["models"]
                    existing["tabAutocompleteModel"] = config_data["tabAutocompleteModel"]
                    config_data = existing
                    merged = True
            except ValueError:
                merged = False
            if not merged:
                # Continue reads JSON with comments, which json.loads cannot: keep the user's file
                # rather than lose it to ours.
                backup = _back_up(config_path, content)
                _say(f"📝 {config_path} could not be merged; the file as it was is in {backup}")

        with Path(config_path).open("w", encoding="utf-8") as f:
            json.dump(config_data, f, indent=2)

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
