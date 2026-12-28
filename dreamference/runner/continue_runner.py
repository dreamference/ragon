"""Continue IDE Session Runner & Configurator for Dreamference.

This module provides the ContinueRunner class which writes `~/.continue/config.json` with
vLLM OpenAI endpoint settings (including tab autocomplete models), verifies readiness,
and launches VS Code.
"""

import json
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any

from dreamference.config import DreamferenceConfig
from dreamference.node.service_key import ServiceKey, set_windows_acl
from dreamference.runner.continue_installer import ContinueInstaller
from dreamference.runner.vllm_readiness_waiter import VLLMReadinessWaiter
from dreamference.vllm_server import VLLMServerManager


def _say(text: str) -> None:
    """Writes one line for the person launching Continue."""
    sys.stdout.write(text + "\n")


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

        key = ServiceKey.read() if ServiceKey.local_endpoint(self.config.vllm_host) else None
        auth = {"apiKey": key} if key else {}
        config_data: dict[str, Any] = {
            "models": [
                {
                    "title": f"Ragon local ({self.config.model})",
                    "provider": "openai",
                    "model": hf_model,
                    "apiBase": f"{self.config.vllm_host.rstrip('/')}/v1/",
                    **auth,
                }
            ],
            "tabAutocompleteModel": {
                "title": "Ragon Tab Autocomplete",
                "provider": "openai",
                "model": tab_model,
                "apiBase": f"{self.config.vllm_host.rstrip('/')}/v1/",
                **auth,
            },
        }

        # Restrict the staging directory before putting any credentials in it. Replacing
        # only completed files also keeps the last working config after a failed write.
        with tempfile.TemporaryDirectory(dir=continue_dir) as directory:
            staging = Path(directory)
            set_windows_acl(staging)
            config_data = self._merge_or_back_up(config_path, config_data, staging)
            new_config = staging / "config.json"
            new_config.touch(mode=0o600)
            set_windows_acl(new_config)
            with new_config.open("w", encoding="utf-8") as handle:
                json.dump(config_data, handle, indent=2)
            new_config.replace(config_path)

        return config_path

    @staticmethod
    def _merge_or_back_up(path: Path, settings: dict[str, Any], staging: Path) -> dict[str, Any]:
        """Merge readable settings or preserve the original bytes in a private backup."""
        if not path.exists():
            return settings
        try:
            existing = json.loads(path.read_bytes())
        except ValueError:
            existing = None
        if isinstance(existing, dict):
            existing.update(settings)
            return existing
        backup = path.with_suffix(".json.bak")
        if backup.exists():
            backup = backup.with_name(f"{backup.name}.{staging.name}")
        copy = staging / "backup"
        copy.touch(mode=0o600)
        set_windows_acl(copy)
        shutil.copyfile(path, copy)
        copy.replace(backup)
        return settings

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
