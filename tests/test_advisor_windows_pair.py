"""Offline Windows weight packing, model-store integrity and the fixed-cut lower bound."""

import hashlib
import json
from pathlib import Path

import pytest

from dreamference.advisor.packed_advisor_source import PackedAdvisorSource
from dreamference.advisor.store import ModelStore
from dreamference.cli.advisor_windows_weights import AdvisorWindowsWeights

EMBED = "model.language_model.embed_tokens.weight"
LAST_FRONT = "model.language_model.layers.23.test.weight"
FIRST_BACK = "model.language_model.layers.24.test.weight"
NORM = "model.language_model.norm.weight"
HEAD = "lm_head.weight"
SCALE = ".ragon_row_scale"


def config(tmp_path: Path, monkeypatch: pytest.MonkeyPatch, value: str = "true") -> None:
    path = tmp_path / "settings.toml"
    monkeypatch.setenv("DREAMFERENCE_CONFIG_PATH", str(path))
    if value:
        path.write_text(f"[features]\nadvisor_windows_pair = {value}\n")


@pytest.mark.parametrize("value", ["", "false", '"true"'])
def test_windows_pack_requires_boolean_opt_in(tmp_path, monkeypatch, capsys, value):
    config(tmp_path, monkeypatch, value)
    destination = tmp_path / "output"
    assert AdvisorWindowsWeights.run(["pack", str(tmp_path), str(destination)]) == 2
    assert "advisor_windows_pair" in capsys.readouterr().out
    assert not destination.exists()


def test_windows_plan_counts_both_halves_and_refuses_front(tmp_path, monkeypatch, capsys):
    config(tmp_path, monkeypatch)
    assert AdvisorWindowsWeights.run(["plan"]) == 1
    message = capsys.readouterr().out
    assert "96 GiB dedicated less 12 GiB Windows reserve" in message
    assert "90316496872 B + cache 508638720 B = 84.587 GiB; margin -630822376 B" in message
    assert "89657668680 B + cache 428354816 B = 83.899 GiB; margin +108289720 B" in message


def check_half(store, entries, half, raw):
    import torch
    from safetensors.torch import load_file

    tensors = {}
    for entry in entries:
        if entry.half == half:
            payload = (store.dir / entry.name).read_bytes()
            assert hashlib.sha256(payload).hexdigest() == entry.sha256
            tensors.update(load_file(store.dir / entry.name))
    key = HEAD if half else EMBED
    others = {FIRST_BACK, NORM} if half else {LAST_FRONT}
    assert set(tensors) == {key, key + SCALE, *others}
    q, scale = tensors[key], tensors[key + SCALE]
    assert q.dtype == torch.int8 and q.shape == raw[key].shape
    assert scale.dtype == torch.float32 and scale.shape == (len(raw[key]),)
    assert (scale > 0).all() and (q[1] == 0).all()
    error = (q.double() * scale[:, None] - raw[key].double()).abs()
    assert (error <= 0.5 * scale[:, None]).all()
    for name in others:
        assert tensors[name].dtype == raw[name].dtype
        assert torch.equal(tensors[name], raw[name])


def test_windows_pack_round_trip_and_manifest(tmp_path, monkeypatch, capsys):
    import torch
    from safetensors.torch import save_file

    config(tmp_path, monkeypatch)
    matrix = torch.tensor([[7.0, -6.5, 0.125], [0, 0, 0], [-0.5, 0.25, 0.125]]).bfloat16()
    norm = torch.tensor([-1.0, 3.5]).bfloat16()
    packed_expert = torch.tensor([[0, 128, 255]], dtype=torch.uint8)
    scalar = torch.tensor(0.125, dtype=torch.float32)
    raw = {
        EMBED: matrix,
        LAST_FRONT: packed_expert,
        FIRST_BACK: scalar,
        NORM: norm,
        HEAD: -matrix,
        "model.language_model.layers.45.test.weight": torch.ones(3),
        "model.visual.patch.weight": torch.zeros(3),
    }
    source = tmp_path / "checkpoint"
    source.mkdir()
    save_file(raw, source / "part.safetensors")
    digests = []
    for repeat in range(2):
        destination = tmp_path / f"output-{repeat}"
        assert AdvisorWindowsWeights.run(["pack", str(source), str(destination)]) == 0
        digest = capsys.readouterr().out.strip()
        source_pack = PackedAdvisorSource(destination)
        entries = source_pack.manifest()
        assert {e.half for e in entries} == {0, 1}
        assert digest == ModelStore.manifest_digest(entries)
        digests.append(digest)
        for half in (0, 1):
            store = ModelStore(tmp_path / f"store-{repeat}-{half}", digest)
            files = store.fetch(source_pack, half)
            assert set(files) == {e.name for e in entries if e.half == half}
            assert store.is_complete(source_pack, half)
            check_half(store, entries, half, raw)
    assert digests[0] == digests[1]


def test_windows_pack_missing_indexed_shard_leaves_no_output(tmp_path, monkeypatch):
    import torch
    from safetensors.torch import save_file

    config(tmp_path, monkeypatch)
    save_file({EMBED: torch.ones(2, 2).bfloat16()}, tmp_path / "front.safetensors")
    index = {"weight_map": {EMBED: "front.safetensors", HEAD: "missing.safetensors"}}
    (tmp_path / "model.safetensors.index.json").write_text(json.dumps(index))
    destination = tmp_path / "result"
    assert AdvisorWindowsWeights.run(["pack", str(tmp_path), str(destination)]) == 1
    assert not destination.exists()
