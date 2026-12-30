"""A stand-in for the model hub, for the script that fetches a speech model in its container.

`FakeModelHub.install(tmp_path, monkeypatch)` puts a `huggingface_hub` first on the path of every
Python started from the test and gives those a cache of the test's own. Its `snapshot_download`
writes the files asked for one after the other, the card first, as a real fetch does when it is
seen half-way, and notes for each what the server's cache holds at that moment.
"""

import json
import os
import pathlib

_MODULE = """
import json, os, pathlib, time

def snapshot_download(model, cache_dir, allow_patterns):
    root = pathlib.Path(os.environ["FAKE_MODEL_HUB"])
    how = (root / "how").read_text()
    def note(what):
        hub = pathlib.Path(os.environ["HF_HOME"]) / "hub"
        with open(root / "log", "a") as log:
            log.write(json.dumps([model, what, sorted(p.name for p in hub.glob("models--*"))]) + "\\n")
    note("asked")
    if how == "stalls":
        time.sleep(60)
    if how == "down":
        raise OSError("The model hub cannot be reached")
    repo = pathlib.Path(cache_dir) / ("models--" + model.replace("/", "--"))
    (repo / "refs").mkdir(parents=True, exist_ok=True)
    (repo / "refs" / "main").write_text("1")
    folder = repo / "snapshots" / "1"
    folder.mkdir(parents=True, exist_ok=True)
    for name in sorted(allow_patterns, key=lambda name: name != "README.md"):
        if how == "lacks " + name:
            continue
        content = "{}" if name in ("config.json", "tokenizer.json") else "x"
        (folder / name.replace("*", "json")).write_text(content)
        note(name)
    return str(folder)
"""


class FakeModelHub:
    """The stand-in's folder, and the cache of the servers that fetch from it."""

    def __init__(self, root: pathlib.Path) -> None:
        self.root = root
        self.cache = root / "cache" / "hub"

    @classmethod
    def install(cls, root: pathlib.Path, monkeypatch) -> "FakeModelHub":
        """Makes the hub in an empty directory of the test's; it answers until `now` says else."""
        (root / "path").mkdir(parents=True)
        (root / "path" / "huggingface_hub.py").write_text(_MODULE, encoding="utf-8")
        hub = cls(root)
        hub.now("up")
        monkeypatch.setenv("FAKE_MODEL_HUB", str(root))
        monkeypatch.setenv("HF_HOME", str(root / "cache"))
        monkeypatch.delenv("HF_HUB_CACHE", raising=False)
        found = os.environ.get("PYTHONPATH")
        monkeypatch.setenv(
            "PYTHONPATH", os.pathsep.join([str(root / "path"), *([found] if found else [])])
        )
        return hub

    def now(self, how: str) -> None:
        """`up`, `down`, `stalls`, or `lacks NAME` for a repository without that file."""
        (self.root / "how").write_text(how, encoding="utf-8")

    def _log(self) -> list[list]:
        log = self.root / "log"
        return [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []

    def fetches(self) -> list[str]:
        """The models that were asked for, one entry for each time."""
        return [model for model, what, _ in self._log() if what == "asked"]

    def seen_by_the_server(self) -> list[str]:
        """The model folders in the server's cache at any moment of a fetch."""
        return sorted({name for _, _, folders in self._log() for name in folders})

    def files(self, model: str) -> set[str]:
        """The files of a model in the server's cache."""
        place = self.cache / ("models--" + model.replace("/", "--"))
        return {path.name for path in place.glob("snapshots/*/*")}

    def put(self, model: str, *names: str) -> None:
        """Leaves files of a model in the server's cache."""
        repo = self.cache / ("models--" + model.replace("/", "--"))
        (repo / "refs").mkdir(parents=True, exist_ok=True)
        (repo / "refs" / "main").write_text("1", encoding="utf-8")
        folder = repo / "snapshots" / "1"
        folder.mkdir(parents=True)
        for name in names:
            content = "{}" if name in ("config.json", "tokenizer.json") else "x"
            (folder / name).write_text(content, encoding="utf-8")
