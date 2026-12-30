"""Whether a checkpoint in the Hugging Face cache can be loaded without asking the Hub.

An engine that runs with `HF_HUB_OFFLINE` cannot fetch a file that is missing: it fails at load,
minutes after its start. So what a loader opens is looked for before that word is given.
"""

import json
import re
from pathlib import Path
from typing import Final

CONFIG_NAMES: Final[tuple[str, ...]] = ("config.json", "model_index.json")
WEIGHT_PATTERNS: Final[tuple[str, ...]] = ("*.safetensors", "*.bin", "*.pt", "*.gguf")
# Matches the weight patterns and is none.
TRAINING_ARGUMENTS: Final[str] = "training_args.bin"
TOKENIZER_PATTERNS: Final[tuple[str, ...]] = (
    *("tokenizer.json", "tokenizer.model", "tokenizer_config.json", "vocab.json", "vocab.txt"),
    *("tekken.json", "*.tiktoken"),
)
# `model-00002-of-00004.safetensors`: the name tells how many there are, also without an index.
SHARD_NAME: Final[re.Pattern[str]] = re.compile(r"^(.*-)(\d+)(-of-)(\d+)(\..+)$")


class CheckpointFiles:
    """Looks for every file a loader opens."""

    @classmethod
    def is_complete(
        cls, hub: Path, repo_id: str, revision: str | None = None, tokenizer: bool = True
    ) -> bool:
        """Whether the cache holds the whole checkpoint at the revision the loader asks for.

        Args:
            hub (Path): The hub cache folder.
            repo_id (str): The repository, `owner/name`.
            revision (Optional[str]): A commit; None for what `refs/main` points at.
            tokenizer (bool): The checkpoint needs a tokenizer of its own.

        Returns:
            bool: True if config, weights, tokenizer and the model's own code are all there.
        """
        snapshot = cls._snapshot(hub, repo_id, revision)
        if snapshot is None:
            return False
        try:
            return (
                any(cls._has(snapshot / name) for name in CONFIG_NAMES)
                and cls.has_weights(snapshot)
                and (not tokenizer or cls._has_tokenizer(snapshot))
                and cls._has_code(hub, snapshot)
            )
        except (OSError, ValueError, AttributeError, TypeError):
            return False  # A file that cannot be read or parsed is not whole.

    @staticmethod
    def _snapshot(hub: Path, repo_id: str, revision: str | None) -> Path | None:
        """The pinned snapshot, or the branch snapshot once its download has settled."""
        repo = hub / ("models--" + repo_id.replace("/", "--"))
        blobs = repo / "blobs"
        # `<blob>.<id>.incomplete` is a blob still being fetched, unless that blob has since landed.
        if revision is None and any(
            not (blobs / part.name.split(".")[0]).exists() for part in blobs.glob("*.incomplete")
        ):
            return None
        try:
            commit = revision or (repo / "refs" / "main").read_text().strip()
        except OSError:
            return None
        return repo / "snapshots" / commit if commit else None

    @staticmethod
    def _has(file: Path) -> bool:
        """Whether the file is there with something in it; a link to nothing is not."""
        return (
            file.is_file()
            and file.stat().st_size > 0
            and (not file.is_symlink() or not file.resolve().name.endswith(".incomplete"))
        )

    @classmethod
    def has_weights(cls, snapshot: Path) -> bool:
        """Whether there are weights, and every shard that an index or a shard's name tells of."""
        wanted = {
            file.relative_to(snapshot).as_posix()
            for pattern in WEIGHT_PATTERNS
            for file in snapshot.rglob(pattern)
            if file.name != TRAINING_ARGUMENTS
        }
        if not wanted:
            return False
        for name in list(wanted):
            shard = SHARD_NAME.match(name)
            if shard:
                start, number, of, total, end = shard.groups()
                wanted.update(
                    f"{start}{index:0{len(number)}d}{of}{total}{end}"
                    for index in range(1, int(total) + 1)
                )
        for index in snapshot.glob("*.index.json"):
            wanted.update(json.loads(index.read_text()).get("weight_map", {}).values())
        return all(cls._has(snapshot / name) for name in wanted)

    @classmethod
    def _has_tokenizer(cls, snapshot: Path) -> bool:
        """Whether any file a tokenizer is loaded from is there."""
        return any(
            cls._has(file) for pattern in TOKENIZER_PATTERNS for file in snapshot.rglob(pattern)
        )

    @classmethod
    def _has_code(cls, hub: Path, snapshot: Path) -> bool:
        """Whether the Python modules the config names (`auto_map`) are there.

        `modeling_x.Class` is a file of this repository, `owner/name--modeling_x.Class` one of
        another, which the loader opens at its `refs/main`.
        """
        config = snapshot / CONFIG_NAMES[0]
        if not config.is_file():
            return True
        for value in (json.loads(config.read_text()).get("auto_map") or {}).values():
            for reference in value if isinstance(value, list) else [value]:
                if not reference:
                    continue
                other, _, name = reference.rpartition("--")
                folder = cls._snapshot(hub, other, None) if other else snapshot
                if folder is None or not cls._has(folder / f"{name.split('.')[0]}.py"):
                    return False
        return True
