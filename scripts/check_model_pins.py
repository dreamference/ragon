#!/usr/bin/env python3
"""Online check: every Hugging Face revision a download here is pinned to still answers.

A publisher can rewrite a repository's history, and then a pinned commit is gone: the copy on disk
goes on working and every fresh download fails (tracker #2987). Only the Hub can say so, so
.github/workflows/engine-flags.yml runs this beside the other check of our pins against their source.

Only the Hub's own "not there" fails (exit 1). A Hub that does not answer, or is too busy, says
nothing about a pin: that pin is reported as not checked, as a warning.

    check_model_pins.py
"""

import json
import sys
import time
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor

from windows_sidecars import SIGLIP, VOICE_MODEL

from dreamference.advisor.stage_layout import MAC_CHAIN, PAIR
from dreamference.context_engine import embedding_calculator
from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry
from dreamference.runner import docs_index_setup
from dreamference.swe_bench.swe_bench_settings import DATASET_REVISIONS

HUB = "https://huggingface.co"
# The repository the embedding model takes its modeling code from (embedding_calculator.py).
EMBEDDING_CODE_REPO = "nomic-ai/nomic-bert-2048"
# The Hub answers 401 for a repository that does not exist or was made private, 404 for a revision.
GONE = (401, 404, 410)
TRIES = 3
WAIT_S = 5.0
TIMEOUT_S = 30


def pinned_downloads() -> list[tuple[str, str, str]]:
    """Each (kind, repository, revision) the product downloads from the Hub at a fixed revision."""
    siglip = json.loads(SIGLIP.read_text(encoding="utf-8"))
    voice_repo, _, voice_file = (
        str(VOICE_MODEL["url"]).removeprefix(f"{HUB}/").partition("/resolve/")
    )
    models = [
        *((layout.repo, layout.revision) for layout in (PAIR, MAC_CHAIN)),
        (docs_index_setup.MODEL_REPO, docs_index_setup.MODEL_REVISION),
        (embedding_calculator.EMBEDDING_MODEL, embedding_calculator.EMBEDDING_REVISION),
        (EMBEDDING_CODE_REPO, embedding_calculator.EMBEDDING_CODE_REVISION),
        (siglip["source"].removeprefix(f"{HUB}/"), siglip["revision"]),
        (voice_repo, voice_file.partition("/")[0]),
    ]
    for spec in ModelMatrixRegistry.MATRIX.values():
        for recipe in (spec.launch_overrides, *spec.engine_recipes.values()):
            drafter = recipe.get("speculative_config") or {}
            models.append((spec.hf_repo_id, recipe.get("revision")))
            models.append((drafter.get("model"), drafter.get("revision")))
    # Release-hosted models are files of our own release, pinned by their SHA-256.
    pins = {
        ("models", repo, revision)
        for repo, revision in models
        if repo and revision and ModelMatrixRegistry.get_release_source(repo) is None
    }
    pins.update(("datasets", repo, revision) for repo, revision in DATASET_REVISIONS.items())
    return sorted(pins)


def hub_status(pin: tuple[str, str, str]) -> int | None:
    """The Hub's status for a pinned revision, or None when it gave no answer about it."""
    kind, repo, revision = pin
    for attempt in range(TRIES):
        if attempt:
            time.sleep(WAIT_S)
        try:
            url = f"{HUB}/api/{kind}/{repo}/revision/{revision}"
            with urllib.request.urlopen(url, timeout=TIMEOUT_S) as answer:
                return int(answer.status)
        except urllib.error.HTTPError as error:
            if error.code in GONE:
                return error.code
        except OSError:
            pass
    return None


def main() -> int:
    """Asks for every pin and prints one line each; 1 when a pinned revision is gone."""
    pins = pinned_downloads()
    with ThreadPoolExecutor(max_workers=4) as pool:
        answers = list(pool.map(hub_status, pins))
    for (_, repo, revision), status in zip(pins, answers, strict=True):
        line = f"{repo}@{revision}: there"
        if status is None:
            line = f"::warning::{repo}@{revision}: NOT CHECKED, Hugging Face gave no answer"
        elif status in GONE:
            line = (
                f"::error::{repo}@{revision}: GONE (HTTP {status}), a fresh download fails. Compare "
                "the files of its present revision with the pinned ones before moving the pin."
            )
        print(line)  # noqa: T201 - CLI output
    return int(any(status in GONE for status in answers))


if __name__ == "__main__":
    sys.exit(main())
