"""Every fetch of a model takes the commit the model registry pins, for the drafter too.

Once `ragon-admin model download` on a new node fetched the Hub's default branch
(319f741) instead of the pinned 52d1adc, because only `server start` passed the recipe's
revision. Here the Hub is a recorder in place of `huggingface_hub`; nothing reaches the network,
and the hub cache is the test's own folder.
"""

import os
import re
import sys
import types
from pathlib import Path

import pytest

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.hardware import ModelDownloader, ReleaseAssetDownloader
from dreamference.hardware.model_matrix_registry import (
    DEFAULT_MODEL_ALIAS,
    QWEN38_SGLANG_RECIPE,
    QWEN38_SPARSE_HEAD_ASSET,
    ModelMatrixRegistry,
)

MODEL_PIN = QWEN38_SGLANG_RECIPE["revision"]
DRAFTER_REPO = QWEN38_SGLANG_RECIPE["speculative_config"]["model"]
DRAFTER_PIN = QWEN38_SGLANG_RECIPE["speculative_config"]["revision"]
DRAFTER_KEY = "qwen3.8-27b-dflash2-draft"
HUB_DEFAULT_BRANCH = "319f741"


@pytest.fixture
def hub(tmp_path, monkeypatch):
    """The test's own hub cache and a stand-in for huggingface_hub that records every fetch."""
    cache = tmp_path / "hub"
    monkeypatch.setenv("HF_HUB_CACHE", str(cache))
    fetched = []

    def snapshot_download(repo_id, token=None, revision=None):
        fetched.append((repo_id, revision))
        snapshot = (
            cache
            / ("models--" + repo_id.replace("/", "--"))
            / "snapshots"
            / (revision or HUB_DEFAULT_BRANCH)
        )
        snapshot.mkdir(parents=True, exist_ok=True)
        (snapshot / "config.json").write_text("{}", encoding="utf-8")
        return str(snapshot)

    monkeypatch.setitem(
        sys.modules, "huggingface_hub", types.SimpleNamespace(snapshot_download=snapshot_download)
    )

    # A release-hosted drafter never reaches the Hub: its fetch is recorded at the release's tag.
    def release_ensure(cls, model_key):
        source = ModelMatrixRegistry.get_release_source(model_key)
        fetched.append((ModelMatrixRegistry.resolve_hf_repo(model_key), source["revision"]))
        return True

    monkeypatch.setattr(ReleaseAssetDownloader, "ensure", classmethod(release_ensure))
    return types.SimpleNamespace(cache=cache, fetched=fetched)


def snapshot_of(cache, repo, revision):
    folder = cache / ("models--" + repo.replace("/", "--")) / "snapshots" / revision
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "config.json").write_text("{}", encoding="utf-8")
    return folder


def test_the_registry_pins_the_default_model_and_its_drafter():
    assert ModelMatrixRegistry.pinned_revision(DEFAULT_MODEL_ALIAS) == MODEL_PIN
    assert (
        ModelMatrixRegistry.pinned_revision(
            ModelMatrixRegistry.resolve_hf_repo(DEFAULT_MODEL_ALIAS)
        )
        == MODEL_PIN
    )
    # The drafter's entry carries no recipe: its pin is the one the recipes naming it give.
    assert ModelMatrixRegistry.pinned_revision(DRAFTER_KEY) == DRAFTER_PIN
    assert ModelMatrixRegistry.pinned_revision(DRAFTER_REPO) == DRAFTER_PIN
    assert ModelMatrixRegistry.pinned_revision("someone/unpinned-model") is None


def test_every_recipe_naming_a_drafter_pins_it_at_one_commit():
    # pinned_revision takes the first recipe that names a drafter; that is safe only while they agree.
    pins: dict[str, set] = {}
    for spec in ModelMatrixRegistry.MATRIX.values():
        for recipe in (spec.launch_overrides, *spec.engine_recipes.values()):
            spec_config = recipe.get("speculative_config") or {}
            if spec_config.get("model") and spec_config.get("revision"):
                pins.setdefault(spec_config["model"].lower(), set()).add(spec_config["revision"])
    assert pins and all(len(commits) == 1 for commits in pins.values()), pins


def test_a_download_without_a_revision_fetches_the_pinned_commit(hub):
    assert ModelDownloader.download_model(DEFAULT_MODEL_ALIAS) is True
    assert ModelDownloader.download_model(DRAFTER_KEY) is True
    assert hub.fetched == [
        (ModelMatrixRegistry.resolve_hf_repo(DEFAULT_MODEL_ALIAS), MODEL_PIN),
        (DRAFTER_REPO, DRAFTER_PIN),
    ]


def test_a_cache_holding_only_the_hubs_default_branch_is_fetched_again_at_the_pin(hub):
    repo = ModelMatrixRegistry.resolve_hf_repo(DEFAULT_MODEL_ALIAS)
    snapshot_of(hub.cache, repo, HUB_DEFAULT_BRANCH)
    assert not ModelDownloader.is_model_downloaded(DEFAULT_MODEL_ALIAS)
    assert ModelDownloader.download_model(DEFAULT_MODEL_ALIAS) is True
    assert hub.fetched == [(repo, MODEL_PIN)]
    assert ModelDownloader.is_model_downloaded(DEFAULT_MODEL_ALIAS)
    # A second download finds it and fetches nothing.
    assert ModelDownloader.download_model(DEFAULT_MODEL_ALIAS) is True
    assert len(hub.fetched) == 1


def test_the_snapshot_used_is_the_pinned_one_even_when_another_is_newer(hub):
    repo = ModelMatrixRegistry.resolve_hf_repo(DEFAULT_MODEL_ALIAS)
    pinned = snapshot_of(hub.cache, repo, MODEL_PIN)
    newer = snapshot_of(hub.cache, repo, HUB_DEFAULT_BRANCH)
    os.utime(pinned, (1_000_000, 1_000_000))
    os.utime(newer, (2_000_000, 2_000_000))
    assert ModelDownloader.get_model_snapshot_dir(DEFAULT_MODEL_ALIAS) == pinned


def test_model_download_fetches_the_model_and_its_drafter_at_their_pins(hub):
    with pytest.raises(SystemExit) as exit_info:
        DreamferenceCLIController.run_cli(["model", "download", "--model", DEFAULT_MODEL_ALIAS])
    assert exit_info.value.code == 0
    assert hub.fetched == [
        (ModelMatrixRegistry.resolve_hf_repo(DEFAULT_MODEL_ALIAS), MODEL_PIN),
        (DRAFTER_REPO, DRAFTER_PIN),
        # The sparse head ragon-engine reads, the shipped default since 0.9.0.
        (QWEN38_SPARSE_HEAD_ASSET["repo"], QWEN38_SPARSE_HEAD_ASSET["revision"]),
    ]


def test_download_all_fetches_every_pinned_entry_at_its_pin(hub):
    ModelDownloader.download_all_models()
    fetched = dict(hub.fetched)
    for key, spec in ModelMatrixRegistry.MATRIX.items():
        if spec.compatible_gb10 and ModelMatrixRegistry.is_offered(key):
            assert fetched[spec.hf_repo_id] == ModelMatrixRegistry.pinned_revision(key), key
    assert fetched[DRAFTER_REPO] == DRAFTER_PIN


def test_a_pin_held_only_by_another_engines_recipe_still_counts(monkeypatch):
    from dreamference.hardware.model_spec import ModelSpec

    # The default recipe pins nothing; the ragon recipe pins the checkpoint and its drafter, whose
    # repository id is written with capitals as the Hub spells it.
    monkeypatch.setitem(
        ModelMatrixRegistry.MATRIX,
        "test-engine-pinned",
        ModelSpec(
            name="Test engine-pinned",
            params_b=1.0,
            supported_precisions=["BF16"],
            min_memory_gb=1.0,
            max_memory_gb=2.0,
            compatible_gb10=True,
            notes="Test only.",
            hf_repo_id="example/engine-pinned",
            launch_overrides={"engine": "vllm"},
            engine_recipes={
                "ragon": {
                    "engine": "ragon",
                    "revision": "1" * 40,
                    "speculative_config": {"model": "Example/Engine-Drafter", "revision": "2" * 40},
                }
            },
        ),
    )
    assert ModelMatrixRegistry.pinned_revision("test-engine-pinned") == "1" * 40
    assert ModelMatrixRegistry.pinned_revision("Example/Engine-Drafter") == "2" * 40
    assert ModelMatrixRegistry.pinned_revision("example/engine-drafter") == "2" * 40


def test_a_release_source_is_found_in_any_case_and_handed_out_as_a_copy(monkeypatch):
    from dreamference.hardware import model_matrix_registry

    files = {"model.safetensors": {"url": "https://example.invalid/m", "sha256": "0" * 64}}
    monkeypatch.setitem(
        model_matrix_registry.RELEASE_HOSTED_MODELS,
        "Dreamference/Test-Hosted",
        {"revision": "v1", "files": files},
    )
    source = ModelMatrixRegistry.get_release_source("dreamference/test-hosted")
    assert source == {"revision": "v1", "files": files}
    # A caller that edits what it was given changes nothing in the registry.
    source["files"].clear()
    source = ModelMatrixRegistry.get_release_source("DREAMFERENCE/TEST-HOSTED")
    assert source is not None and source["files"] == {
        "model.safetensors": files["model.safetensors"]
    }
    assert files


ROOT = Path(__file__).resolve().parents[1]
# A model named as a quoted id, in a Hub URL, or as its folder in the hub cache.
NAMED_REPO = re.compile(
    r"models--(?P<org>[\w.-]+?)--(?P<name>[\w.-]+)(?=/)"
    r"|huggingface\.co/(?P<url>[\w.-]+/[\w.-]+)(?=/resolve/)"
    r"|(?<![\w./:-])(?P<id>[A-Za-z][\w.-]*/[\w.-]*\w)(?=[\"'`\s]|$)",
    re.MULTILINE,
)
# A commit given as a revision: in full, or cut short in quotes or before an ellipsis.
NAMED_COMMIT = re.compile(
    r"(?:\bREV(?:ISION)?\b|[Rr]evision\b|\bcommit\b|\bat\b|@|\||/snapshots/|/resolve/)[^\w\n]{0,24}"
    r"(?P<commit>[0-9a-f]{40}|[0-9a-f]{7,39}(?=[…`\"]))(?![0-9a-f])"
)

# The one record of the past: this sentence of this document says which commit was downloaded then,
# and the Hub no longer has it. The same commit anywhere else, in this document too, is wrong.
HISTORY_FILE = "docs/dev/flash-next-feasibility.md"
GONE_COMMIT = "6c01ac378d22f6652c9f392c87700496eca8e5dc"
FLASH_NEXT = "local-inference-lab/Qwen3.8-Flash-Next-NVFP4"
FLASH_NEXT_COMMIT = "c7905098299b9db92f4fa6814759be6e609632f7"
HISTORY = (
    f"- **Started on node-b**: `{FLASH_NEXT}` at revision "
    f"`{GONE_COMMIT}` (the publisher has since rewritten the repository's history;"
)


def commits_named_beside(text: str, repos: set[str]) -> list[tuple[int, str, str]]:
    """Each (line, repository, commit) of `text`, for a commit that follows the name of one of `repos`."""
    found = [
        (m.start(), m["id"] or m["url"] or f"{m['org']}/{m['name']}", None)
        for m in NAMED_REPO.finditer(text)
    ]
    found += [(m.start("commit"), None, m["commit"]) for m in NAMED_COMMIT.finditer(text)]
    named, last = [], None
    for at, repo, commit in sorted(found, key=lambda item: item[0]):
        if commit is None:
            last = repo
        elif last in repos:
            named.append((text.count("\n", 0, at) + 1, last, commit))
    return named


def registry_pins() -> dict[str, str]:
    """The commit the registry pins for each repository on the Hub."""
    return {
        spec.hf_repo_id: ModelMatrixRegistry.pinned_revision(key)
        for key, spec in ModelMatrixRegistry.MATRIX.items()
        if ModelMatrixRegistry.pinned_revision(key)
        and ModelMatrixRegistry.get_release_source(key) is None
    }


def other_commits(name: str, text: str, pins: dict[str, str]) -> tuple[set[str], list[str]]:
    """The pinned repositories file `name` gives a commit for, and each place where it is not the pin."""
    if name == HISTORY_FILE:
        text = text.replace(HISTORY, HISTORY.replace(GONE_COMMIT, ""), 1)
    named = commits_named_beside(text, set(pins))
    wrong = [
        f"{name}:{line}: {repo} at {commit}"
        for line, repo, commit in named
        if not pins[repo].startswith(commit)
    ]
    return {repo for _, repo, _ in named}, wrong


def test_every_place_that_names_a_pinned_models_commit_names_the_registrys():
    pins = registry_pins()
    seen, wrong = set(), []
    folders = [ROOT / folder for folder in ("docs", "specs", "scripts", "dreamference")]
    for path in sorted(path for folder in folders for path in folder.rglob("*") if path.is_file()):
        if path.suffix not in {".md", ".py", ".sh", ".json"}:
            continue
        repos, others = other_commits(
            path.relative_to(ROOT).as_posix(), path.read_text("utf-8"), pins
        )
        seen |= repos
        wrong += others
    assert seen == set(pins), "a pinned model whose commit no file names: the search is broken"
    assert not wrong, "\n".join(wrong)


@pytest.mark.parametrize("gone", [GONE_COMMIT, f"{GONE_COMMIT[:8]}…"])
@pytest.mark.parametrize(
    "before, commit",
    [
        ('        "revision": "', FLASH_NEXT_COMMIT),
        (f"1. **Checkpoint:** `{FLASH_NEXT}` at `", f"{FLASH_NEXT_COMMIT[:8]}…"),
    ],
    ids=["recipe", "recommended checkpoint"],
)
def test_an_instruction_beside_the_record_may_not_name_the_gone_commit(before, commit, gone):
    text = (ROOT / HISTORY_FILE).read_text("utf-8")
    assert text.count(before + commit) == 1
    changed = text.replace(before + commit, before + gone)
    line = text[: text.index(before + commit)].count("\n") + 1
    wrong = other_commits(HISTORY_FILE, changed, registry_pins())[1]
    assert wrong == [f"{HISTORY_FILE}:{line}: {FLASH_NEXT} at {gone.rstrip('…')}"]


def test_the_record_of_the_gone_commit_stands_once_and_in_its_own_document():
    text = (ROOT / HISTORY_FILE).read_text("utf-8")
    pins = registry_pins()
    assert text.count(HISTORY) == 1 and other_commits(HISTORY_FILE, text, pins)[1] == []
    assert len(other_commits(HISTORY_FILE, f"{text}\n{HISTORY}\n", pins)[1]) == 1
    assert len(other_commits("docs/dev/flash-next-smoke-boot.md", HISTORY, pins)[1]) == 1
