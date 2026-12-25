"""Default Configuration Generator.

Writes the config file for `ragon-admin init`. A file that already exists is kept as it is.
"""

import sys
from pathlib import Path

from dreamference.config.config_file_storage_manager import ConfigFileStorageManager
from dreamference.config.dreamference_config import DEFAULT_AGENT_RUNNER


def generate_default_init_config(target_path: Path) -> Path:
    """Generates the default sparse dreamference.toml file for the 'init' command.

    Args:
        target_path (Path): The file path where the config should be written.

    Returns:
        Path: The path to the written (or kept) configuration file.

    Raises:
        ValueError: An existing file cannot be read.
    """
    target = Path(target_path)
    if not target.exists():
        ConfigFileStorageManager.save_config_dict(target, {"agent_runner": DEFAULT_AGENT_RUNNER})
        return target_path
    try:
        ConfigFileStorageManager.parse_config_file(target)
    except Exception as error:
        raise ValueError(f"{target} could not be read, so it was not changed: {error}") from error
    sys.stdout.write(f"📝 {target} exists and was kept as it is.\n")
    return target_path
