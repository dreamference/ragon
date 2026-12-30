"""How a speech container gets its model: whole, or not at all.

The image's server takes a model for installed as soon as its folder is in the cache, and answers
500 while the files are still arriving. So the files are fetched into a folder that the server
does not look at, and the finished folder is moved to its place in one step. Until then the server
says that it does not have the model. A fetch that was cut off goes on where it stopped.

Used for speech to text (`speech_sidecar.py`) and text to speech (`api_sidecars.py`).
"""

from typing import Final

# Every file a model needs. The server does not list a model without its card (README.md).
MODEL_FILES: Final[dict[str, tuple[str, ...]]] = {
    "Systran/faster-whisper-small": (
        "config.json",
        "model.bin",
        "tokenizer.json",
        "vocabulary.*",
        "README.md",
    ),
    "speaches-ai/Kokoro-82M-v1.0-ONNX": ("model.onnx", "voices.bin", "README.md"),
}
# Run inside the container: the time limit in seconds, the model and its files. A model that is
# whole is left alone and the model hub is not asked about it. The lock is for two starts at once.
FETCH_SCRIPT: Final[str] = """\
import fcntl, json, os, pathlib, shutil, signal, sys

signal.alarm(int(sys.argv[1]))
model, files = sys.argv[2], sys.argv[3:]
home = os.environ.get("HF_HOME") or os.path.expanduser("~/.cache/huggingface")
hub = pathlib.Path(os.environ.get("HF_HUB_CACHE") or os.path.join(home, "hub"))
place = hub / ("models--" + model.replace("/", "--"))
aside = hub.parent / "ragon-fetch"

def whole(folder):
    return all(any(f.is_file() and f.stat().st_size for f in folder.glob(n)) for n in files)

def bad_metadata(folder):
    for name in ("config.json", "tokenizer.json"):
        path = folder / name
        if name in files and path.is_file():
            try:
                json.loads(path.read_text(encoding="utf-8"))
            except (OSError, ValueError):
                return True
    return False

aside.mkdir(parents=True, exist_ok=True)
lock = open(aside / "lock", "w")
fcntl.flock(lock, fcntl.LOCK_EX)
# The server opens refs/main. A previous, complete revision cannot repair a partial update.
ref = place / "refs" / "main"
revision = ref.read_text(encoding="ascii", errors="replace").strip() if ref.is_file() else ""
active = place / "snapshots" / revision
invalid = revision.isalnum() and bad_metadata(active)
if revision.isalnum() and not invalid and whole(active):
    sys.exit(0)
from huggingface_hub import snapshot_download

part = aside / place.name
if place.exists():
    shutil.rmtree(part, ignore_errors=True)
    # The hub would reuse a corrupt cached blob from the same revision.
    if invalid:
        shutil.rmtree(place)
    else:
        place.rename(part)
downloaded = pathlib.Path(snapshot_download(model, cache_dir=aside, allow_patterns=files))
if bad_metadata(downloaded):
    shutil.rmtree(part)
    sys.exit("The model hub returned invalid metadata for " + model)
if not whole(downloaded):
    sys.exit("The model hub does not have every file of " + model)
hub.mkdir(parents=True, exist_ok=True)
part.rename(place)
"""


class SpeechModelFetch:
    """Builds the command that fetches a model inside its container."""

    @classmethod
    def command(cls, model: str, limit_s: int) -> list[str]:
        """The command to run in the container.

        Args:
            model (str): The model's id, one of `MODEL_FILES`.
            limit_s (int): After so many seconds the fetch ends itself.

        Returns:
            list[str]: The argv. It ends with 0 once the model is whole in the server's cache.
        """
        return ["python", "-c", FETCH_SCRIPT, str(limit_s), model, *MODEL_FILES[model]]
