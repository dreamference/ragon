"""Fixture and check of runs/4831.sh: two launches at once over settings with an earlier backup."""

import json
import sys
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path
from unittest import mock

from dreamference.config import DreamferenceConfig
from dreamference.runner import ContinueRunner
from dreamference.vllm_server import VLLMServerManager

EARLIER = b"the backup of an earlier migration"
INCOMING = b'{\n  // my cloud model\n  "userKey": 42\n}\n'


def launch(_: int) -> None:
    """Writes the Continue settings as a launch does, with a stand-in for the model server."""
    config = DreamferenceConfig(vllm_host="http://example.invalid:8000")
    with mock.patch.object(VLLMServerManager, "get_models", return_value=["example.invalid/model"]):
        ContinueRunner(config=config).ensure_continue_config()


def main(home: Path) -> int:
    """Returns 0 when the earlier backup and the incoming settings both survive."""
    if Path.home().resolve() != home.resolve():
        sys.stderr.write("the home folder is not the disposable one; nothing was run\n")
        return 1
    folder = home / ".continue"
    folder.mkdir()
    (folder / "config.json.bak").write_bytes(EARLIER)
    (folder / "config.json").write_bytes(INCOMING)
    launch(0)
    kept = [path.read_bytes() for path in folder.glob("config.json.bak*")]
    checks = {
        "the earlier backup is unchanged": (folder / "config.json.bak").read_bytes() == EARLIER,
        "the incoming settings are in a backup": INCOMING in kept,
        "the new settings are valid": bool(
            json.loads((folder / "config.json").read_bytes())["models"]
        ),
    }
    (folder / "config.json").write_bytes(INCOMING)
    with ProcessPoolExecutor(2) as pool:
        list(pool.map(launch, range(2)))
    after = [path.read_bytes() for path in folder.glob("config.json.bak*")]
    checks["two launches at once lose no backup"] = all(
        after.count(content) >= kept.count(content) for content in kept
    )
    for name, passed in checks.items():
        sys.stdout.write(f"{'ok' if passed else 'FAILED'}: {name}\n")
    return 0 if all(checks.values()) else 1


if __name__ == "__main__":
    sys.exit(main(Path(sys.argv[1])))
