"""#4745: an adapter the engine would refuse at load is never installed nor given to a start.

ragon-serve ends on the first adapter it refuses, so one such adapter keeps the base model from
starting. The two lists of each engine are what its loader does: every configuration it refuses is
refused here with the reason, and every one it loads still installs.
"""

import argparse
import hashlib
import json

import pytest

from dreamference.cli.adapter_command import AdapterCommand
from dreamference.config import DreamferenceConfig
from dreamference.hardware.adapter_base_digest import AdapterBaseDigest
from dreamference.hardware.adapter_installer import AdapterInstaller
from dreamference.hardware.adapter_store import TRUST_DREAMFERENCE, AdapterStore
from dreamference.hardware.adapter_verifier import AdapterVerifier
from dreamference.hardware.model_downloader import ModelDownloader
from dreamference.hardware.model_matrix_registry import (
    DEFAULT_MODEL_ALIAS,
    ENGINE_RAGON,
    ENGINE_SGLANG,
    ModelMatrixRegistry,
)
from dreamference.node.node_adapter_sync import NodeAdapterSync
from dreamference.node.node_identity import NodeIdentity
from dreamference.vllm_server.adapter_serving import AdapterServing
from tests.test_adapter_serving import engines, quiet_server  # noqa: F401  (a fixture)
from tests.test_adapters import (  # noqa: F401  (fixtures)
    ADAPTER_REPO,
    BASE_REPO,
    BASE_REVISION,
    COMMIT,
    base_snapshot,
    catalogued,
    keys,
    make_adapter,
    remote,
    served,
    session_keys,
    sign,
)

ABSENT = object()
CONFIG = "adapter_config.json"
DRAFTER = "drafter/adapter_config.json"

# What each engine's loader refuses: the change to a configuration it loads, and the word the
# reason must carry.
RAGON_REFUSES = [
    ({"peft_type": "IA3"}, "peft_type"),
    ({"peft_type": "lora"}, "peft_type"),
    ({"peft_type": None}, "peft_type"),
    ({"r": 16.0}, "r is not"),
    ({"lora_alpha": ABSENT}, "lora_alpha"),
    ({"lora_alpha": None}, "lora_alpha"),
    ({"lora_alpha": "32"}, "lora_alpha"),
    ({"lora_alpha": True}, "lora_alpha"),
    ({"use_dora": True}, "use_dora"),
    ({"use_dora": 0}, "use_dora"),
    ({"rank_pattern": {"q_proj": 8}}, "rank_pattern"),
    ({"alpha_pattern": {"q_proj": 8}}, "alpha_pattern"),
    ({"bias": "all"}, "bias"),
    ({"bias": None}, "bias"),
    ({"modules_to_save": ["lm_head"]}, "modules_to_save"),
    ({"fan_in_fan_out": True}, "fan_in_fan_out"),
    ({"layers_to_transform": [3]}, "layers_to_transform"),
    ({"layers_to_transform": []}, "layers_to_transform"),
    ({"scale": float("nan")}, "NaN"),
]
RAGON_LOADS = [
    {},
    {"peft_type": ABSENT},
    {"lora_alpha": 12.5},
    {"use_rslora": True},
    {"use_dora": False, "fan_in_fan_out": False},
    {"use_dora": None, "fan_in_fan_out": None},
    {"rank_pattern": {}, "alpha_pattern": {}},
    {"rank_pattern": None, "alpha_pattern": None},
    {"bias": "none"},
    {"modules_to_save": None},
    {"modules_to_save": []},
    {"layers_to_transform": None, "layers_pattern": None},
    {"revision": None, "inference_mode": True, "task_type": "CAUSAL_LM"},
]
SGLANG_REFUSES = [
    ({"peft_type": ABSENT}, "peft_type"),
    ({"peft_type": None}, "peft_type"),
    ({"peft_type": "IA3"}, "peft_type"),
    ({"lora_alpha": ABSENT}, "lora_alpha"),
    ({"lora_alpha": "32"}, "lora_alpha"),
    ({"use_dora": True}, "use_dora"),
]
SGLANG_LOADS = [
    {},
    {"peft_type": "lora"},
    {"use_dora": False},
    {"rank_pattern": {"q_proj": 8}},
    {"bias": "all"},
    {"modules_to_save": ["lm_head"]},
    {"layers_to_transform": [3]},
    {"fan_in_fan_out": True},
]


def named(value):
    """A row's name: its change."""
    return repr(value).replace(repr(ABSENT), "absent") if isinstance(value, dict) else ""


def adapter(folder, keys, change=None, files=None, drafter=None, vocabulary=None):  # noqa: F811
    """An adapter repository with a changed configuration, signed again; its manifest's bytes.

    `vocabulary` is the base's, where the served base has it, or the base's whole configuration.
    """
    manifest = json.loads(make_adapter(folder, keys))
    if vocabulary is not None:
        text = {"model_type": "qwen3_5_text", "vocab_size": vocabulary}
        text = {"model_type": "qwen3_5", "text_config": text}
        text = vocabulary if isinstance(vocabulary, dict) else text
        (base_snapshot() / "config.json").write_text(json.dumps(text), encoding="utf-8")
        snapshot = ModelDownloader.get_hf_cache_dir() / f"models--{BASE_REPO.replace('/', '--')}"
        manifest["base"]["digest"] = AdapterBaseDigest.compute(
            snapshot / "snapshots" / BASE_REVISION
        )
    config = {**json.loads((folder / CONFIG).read_text(encoding="utf-8")), **(change or {})}
    written = {CONFIG: {k: v for k, v in config.items() if v is not ABSENT}, **(files or {})}
    if drafter is not None:
        (folder / DRAFTER).parent.mkdir()
        (folder / DRAFTER).write_text(json.dumps(drafter), encoding="utf-8")
        manifest["drafter_adapter"] = {"files": {DRAFTER: digest(folder / DRAFTER)}}
    for name, record in written.items():
        written_as = record if isinstance(record, bytes) else json.dumps(record).encode()
        (folder / name).write_bytes(written_as)
        manifest["files"][name] = digest(folder / name)
    data = json.dumps(manifest).encode()
    (folder / "manifest.json").write_bytes(data)
    (folder / "manifest.json.sig").write_bytes(sign(keys, data))
    return data


@pytest.fixture
def publish(keys, remote, catalogued):  # noqa: F811
    """Puts `adapter(...)` in the catalogue, where `AdapterInstaller.install("rust", …)` finds it."""
    return lambda *args, **options: catalogued(adapter(remote[0], keys, *args, **options))


def digest(path):
    return "sha256:" + hashlib.sha256(path.read_bytes()).hexdigest()


def base(engine=None):
    """The served base, with the engine it is served by (None: the recipe's default)."""
    known = served(base_snapshot())
    return known if engine is None else {**known, "engine": engine}


def record_unchecked(keys, change=None, drafter=None):  # noqa: F811
    """An adapter in the installed set as an earlier release recorded it."""
    folder = base_snapshot().parents[2] / f"models--{ADAPTER_REPO.replace('/', '--')}"
    folder = folder / "snapshots" / COMMIT
    adapter(folder, keys, change, drafter=drafter)
    manifest = AdapterVerifier.check_files(folder, signed=True)
    entry = AdapterInstaller.entry(manifest, ADAPTER_REPO, COMMIT, folder, TRUST_DREAMFERENCE)
    AdapterStore.put(entry)
    return entry


# -- install -----------------------------------------------------------------------------------------


@pytest.mark.parametrize(("change", "reason"), RAGON_REFUSES, ids=named)
def test_install_refuses_what_ragon_serve_refuses_at_load(
    publish,
    change,
    reason,
):
    publish(change)
    with pytest.raises(ValueError, match=reason) as refused:
        AdapterInstaller.install("rust", None, base())
    assert "ragon" in str(refused.value)
    assert AdapterStore.entries() == {}


@pytest.mark.parametrize("change", RAGON_LOADS, ids=named)
def test_install_takes_what_ragon_serve_loads(publish, change):
    publish(change)
    entry = AdapterInstaller.install("rust", None, base())
    assert list(AdapterStore.entries()) == ["rust"]
    assert AdapterInstaller.verify(entry, base()) is None


@pytest.mark.parametrize(("change", "reason"), SGLANG_REFUSES, ids=named)
def test_install_refuses_what_sglang_refuses_at_load(
    publish,
    change,
    reason,
):
    publish(change)
    with pytest.raises(ValueError, match=reason) as refused:
        AdapterInstaller.install("rust", None, base(ENGINE_SGLANG))
    assert "SGLang" in str(refused.value)
    assert AdapterStore.entries() == {}


@pytest.mark.parametrize("change", SGLANG_LOADS, ids=named)
def test_install_takes_what_sglang_loads(publish, change):
    publish(change)
    AdapterInstaller.install("rust", None, base(ENGINE_SGLANG))
    assert list(AdapterStore.entries()) == ["rust"]


@pytest.mark.parametrize(
    ("tokens", "vocabulary", "refused"),
    [
        ({"<new>": 100}, 100, True),
        ({"<known>": 99}, 100, False),
        ({}, 100, False),
        ({"<new>": 100}, None, False),
        # The size of the pinned base, whose configuration has it under `text_config`.
        ({"<new>": 248320}, 248320, True),
        ({"<known>": 248319}, 248320, False),
        # A base of text alone has it at the top; one that has both is asked for its text's.
        ({"<new>": 100}, {"model_type": "qwen3", "vocab_size": 100}, True),
        ({"<known>": 99}, {"model_type": "qwen3", "vocab_size": 100}, False),
        ({"<known>": 100}, {"vocab_size": 100, "text_config": {"vocab_size": 200}}, False),
        ({"<new>": 100}, {"vocab_size": 200, "text_config": {"vocab_size": 100}}, True),
        ({"<new>": 100}, {"vocab_size": 100, "text_config": {}}, False),
        # An ID is compared as a number, whatever kind of number it is.
        ({"<new>": 100.0}, 100, True),
        ({"<new>": float("inf")}, 100, True),
        ({"<known>": 99.5}, 100, False),
        ({"<known>": True}, 100, False),
        ({"<known>": float("nan")}, 100, False),
        ({"<known>": 1, "<new>": "100"}, 100, True),
        ({"<new>": "1"}, None, True),
        ({"<new>": None}, 100, True),
        ({"<new>": [1]}, 100, True),
        # Anything but an object ends the loader, unless there is nothing in it.
        (["not", "an", "object"], 100, True),
        (["not", "an", "object"], None, True),
        ("text", 100, True),
        (7, 100, True),
        (0, 100, True),
        (False, 100, True),
        ([], 100, False),
        ("", 100, False),
        (None, 100, False),
        # It goes on without a file that is no JSON, and ends on one that is no text.
        (b"{not JSON", 100, False),
        (b"\xef\xbb\xbf{}", 100, False),
        (b'{"\xff": 1}', 100, True),
    ],
)
def test_sglang_alone_refuses_tokens_beyond_the_bases_vocabulary(
    publish,
    tokens,
    vocabulary,
    refused,
):
    """SGLang cannot grow the base's vocabulary; ragon-serve never reads the file."""
    known = base(ENGINE_SGLANG)
    change, files = {"peft_type": "LORA"}, {"added_tokens.json": tokens}
    publish(change, files, vocabulary=vocabulary)
    if refused:
        with pytest.raises(ValueError, match=r"added_tokens\.json"):
            AdapterInstaller.install("rust", None, known)
        assert AdapterStore.entries() == {}
    else:
        AdapterInstaller.install("rust", None, known)
    AdapterInstaller.install("rust", None, {**known, "engine": ENGINE_RAGON})
    assert list(AdapterStore.entries()) == ["rust"]


def test_an_engine_with_no_known_refusals_takes_any_adapter(
    publish,
):
    publish({"use_dora": True})
    AdapterInstaller.install("rust", None, base("vllm"))
    assert list(AdapterStore.entries()) == ["rust"]


@pytest.mark.parametrize(
    ("change", "reason"), [({}, None), ({"bias": "all"}, "bias"), ({"r": 0}, "r is 0")], ids=named
)
def test_the_drafters_configuration_is_checked_as_the_adapters(
    publish,
    change,
    reason,
):
    """ragon-serve loads `drafter/` beside the adapter, by the same rules."""
    drafter = {"r": 8, "lora_alpha": 16, "target_modules": ["q_proj"], **change}
    publish(drafter=drafter)
    if reason is None:
        AdapterInstaller.install("rust", None, base())
        return
    with pytest.raises(ValueError, match=reason) as refused:
        AdapterInstaller.install("rust", None, base())
    assert DRAFTER in str(refused.value)
    assert AdapterStore.entries() == {}


@pytest.mark.parametrize(
    ("configured", "code"), [(None, 1), ("ragon", 1), ("sglang", 0), ("SGLang", 0)]
)
def test_the_command_checks_for_the_configured_engine(
    publish,
    monkeypatch,
    capsys,
    configured,
    code,
):
    """An adapter only SGLang loads installs where SGLang is configured, and nowhere else."""
    known = base()
    publish({"peft_type": "LORA", "bias": "all"})
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: object()))
    monkeypatch.setattr(
        AdapterVerifier, "served_base", classmethod(lambda cls, host, model: dict(known))
    )
    config = DreamferenceConfig()
    monkeypatch.setattr(config, "server_engine", configured)
    args = argparse.Namespace(adapter_command="install", name="rust", repo=None, third_party=False)
    answer = AdapterCommand.run(args, config)
    out = "".join(capsys.readouterr())
    assert answer == code, out
    assert ("bias" in out) == bool(code)
    assert bool(AdapterStore.entries()) == (not code)


# -- start -------------------------------------------------------------------------------------------


@pytest.mark.parametrize("engine", [None, ENGINE_RAGON])
def test_a_start_leaves_out_an_installed_adapter_the_engine_refuses(
    keys,  # noqa: F811
    capsys,
    engine,
):
    """Installed by a release that did not check it: the base starts, and the reason is said."""
    AdapterServing.checked.clear()
    record_unchecked(keys, {"use_dora": True})
    start = AdapterServing.prepare(DEFAULT_MODEL_ALIAS, "image", gated=True, engine=engine, port=1)
    AdapterServing.release(start)
    assert (start.adapters, start.refused) == ((), False)
    said = capsys.readouterr().out
    assert "The adapter rust is not served" in said and "use_dora" in said


@pytest.mark.usefixtures("airgap_off")
def test_a_start_asks_about_the_drafter_only_when_it_has_one(
    keys,  # noqa: F811
    monkeypatch,
    engines,  # noqa: F811
):
    """ragon-serve opens `drafter/` only beside a drafter: without one the adapter loads."""
    AdapterServing.checked.clear()
    record_unchecked(keys, drafter={"r": 8, "lora_alpha": 16, "bias": "all"})
    mgr, _ = quiet_server(monkeypatch, engines)
    for no_draft in (False, True, False, True):
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, port=8000, background=False, no_draft=no_draft)
        command = engines["dreamference-vllm-8000"]
        assert ("--draft" in command) is not no_draft
        assert ("--lora-paths" in command) is no_draft
        rebuilt = mgr.build_launch_command(
            model=DEFAULT_MODEL_ALIAS, port=8000, gate=True, serve_adapters=True, no_draft=no_draft
        )
        assert ("--lora-paths" in rebuilt) is no_draft, "the drift check asks as the start did"


@pytest.mark.usefixtures("airgap_off")
def test_a_start_without_a_drafter_still_leaves_out_what_the_engine_refuses(
    keys,  # noqa: F811
    monkeypatch,
    engines,  # noqa: F811
):
    """The adapter's own configuration is read in both modes."""
    AdapterServing.checked.clear()
    record_unchecked(keys, {"bias": "all"}, drafter={"r": 8, "lora_alpha": 16})
    mgr, _ = quiet_server(monkeypatch, engines)
    mgr.start_server(model=DEFAULT_MODEL_ALIAS, port=8000, background=False, no_draft=True)
    assert "--lora-paths" not in engines["dreamference-vllm-8000"]


def test_a_start_serves_an_adapter_by_the_rules_of_its_own_engine(keys, monkeypatch):  # noqa: F811
    """What ragon-serve refuses SGLang may load: neither start answers from the other's check."""
    AdapterServing.checked.clear()
    monkeypatch.setattr(
        "dreamference.vllm_server.sglang_runtime_patcher.SGLangRuntimePatcher.prepare",
        classmethod(lambda cls, image, patches: None),
    )
    record_unchecked(keys, {"peft_type": "LORA", "layers_to_transform": [3]})
    for engine, names in ((ENGINE_RAGON, []), (ENGINE_SGLANG, ["rust"]), (ENGINE_RAGON, [])):
        start = AdapterServing.prepare(
            DEFAULT_MODEL_ALIAS, "image", gated=True, engine=engine, port=1
        )
        AdapterServing.release(start)
        assert [entry["name"] for entry in start.adapters] == names, engine


def test_ragon_serve_without_the_feature_leaves_the_rules_to_sglang(keys, monkeypatch):  # noqa: F811
    """A build with no adapter support moves the start to SGLang, which is then the one to ask."""
    AdapterServing.checked.clear()
    monkeypatch.setattr(
        ModelMatrixRegistry,
        "engine_has_feature",
        classmethod(lambda cls, key, engine, feature: False),
    )
    record_unchecked(keys, {"peft_type": "LORA", "bias": "all"})
    assert [e["name"] for e in AdapterServing.launch_adapters(DEFAULT_MODEL_ALIAS)] == ["rust"]


def test_a_node_tells_the_sender_which_adapter_its_engine_refuses(
    keys,  # noqa: F811
    monkeypatch,
    capsys,
):
    entry = record_unchecked(keys, {"fan_in_fan_out": True})
    known = base()
    monkeypatch.setattr(
        AdapterVerifier, "served_base", classmethod(lambda cls, host, model: dict(known))
    )
    folder = AdapterInstaller.folder_of(entry)
    assert NodeAdapterSync._record("rust", ADAPTER_REPO, COMMIT, folder, keep=False) == 0
    told = json.loads(capsys.readouterr().out)
    assert told["installed"] is True and "fan_in_fan_out" in told["base"]
