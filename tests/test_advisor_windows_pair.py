"""Offline Windows weight packing, model-store integrity and the per-box memory plan."""

import json
from pathlib import Path

import pytest

from dreamference.advisor.packed_advisor_source import PackedAdvisorSource
from dreamference.advisor.store import ModelStore
from dreamference.advisor.windows_pair_plan import MIN_MARGIN, WindowsPairPlan
from dreamference.advisor.windows_pair_storage import WindowsPairStorage
from dreamference.cli.advisor_windows_weights import AdvisorWindowsWeights

PREFIX = "model.language_model.layers."
EMBED = "model.language_model.embed_tokens.weight"
EXPERT = f"{PREFIX}23.mlp.experts.0.up_proj.weight"
SHARED = f"{PREFIX}23.mlp.shared_experts.up_proj.weight"
QUERY = f"{PREFIX}24.self_attn.q_proj.weight"
BIAS = f"{PREFIX}24.self_attn.dt_bias"
NORM = "model.language_model.norm.weight"
HEAD = "lm_head.weight"
ROW_SCALE = ".ragon_row_scale"
E2M1 = (0.0, 0.5, 1.0, 1.5, 2.0, 3.0, 4.0, 6.0)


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


def test_windows_plan_fits_both_halves(tmp_path, monkeypatch, capsys):
    config(tmp_path, monkeypatch)
    assert AdvisorWindowsWeights.run(["plan"]) == 0
    message = capsys.readouterr().out
    assert "weights 88669584172 B + cache 508638720 B + scratch 244319488 B" in message
    assert "weights 88186198948 B + cache 428354816 B + scratch 244319488 B" in message
    assert "83.922 of 84.000 GiB; margin +83902932 B" in message
    assert "83.397 of 84.000 GiB; margin +646952540 B" in message
    assert "does not fit" not in message


def test_windows_plan_inventory_matches_the_checkpoint_headers():
    counted = []
    for stage in WindowsPairPlan.pair():
        shapes = list(stage.matrices())
        small = sum(WindowsPairStorage.four_bit(name) for name, _, _ in shapes)
        size = sum(rows * cols * 2 for _, rows, cols in shapes)
        counted.append((stage.checkpoint, size, sum(rows for _, rows, _ in shapes), small))
    assert counted == [
        (94_743_712_264, 8_866_502_656, 1_508_984, 273),
        (93_682_963_768, 8_061_457_408, 1_358_404, 247),
    ]


def test_windows_plan_refuses_8_bit_everywhere(tmp_path, monkeypatch, capsys):
    config(tmp_path, monkeypatch)
    monkeypatch.setattr(WindowsPairStorage, "four_bit", staticmethod(lambda _name: False))
    assert AdvisorWindowsWeights.run(["plan"]) == 1
    message = capsys.readouterr().out
    assert "margin -1563009768 B" in message and "margin -824517192 B" in message
    assert message.count("does not fit") == 2


@pytest.mark.parametrize(("cut", "short"), [(22, 1), (23, 1), (25, 0), (26, 0)])
def test_windows_plan_has_no_other_cut_that_fits(cut, short):
    margins = [stage.margin() for stage in WindowsPairPlan.pair(cut)]
    assert margins[short] < 0 < margins[1 - short]


def test_windows_plan_holds_one_session_per_box():
    front, back = WindowsPairPlan.pair()
    assert min(front.margin(), back.margin()) >= MIN_MARGIN
    assert WindowsPairPlan(back.first, back.last, sessions=4).margin() < 0


@pytest.mark.parametrize(
    ("options", "short"),
    [
        (["--dedicated-mib", "98304", "65360"], "24-44 + norm/head"),
        (["--dedicated-mib", "65360", "98304"], "embedding + 0-23"),
        (["--in-use-mib", "300", "0"], "embedding + 0-23"),
        (["--in-use-mib", "0", "900"], "24-44 + norm/head"),
    ],
)
def test_windows_plan_names_the_short_box(tmp_path, monkeypatch, capsys, options, short):
    config(tmp_path, monkeypatch)
    assert AdvisorWindowsWeights.run(["plan", *options]) == 1
    refusals = [line for line in capsys.readouterr().out.splitlines() if "does not fit" in line]
    assert len(refusals) == 1 and refusals[0].startswith(f"❌ {short} does not fit")


@pytest.mark.parametrize(
    ("name", "small"),
    [
        (f"{PREFIX}0.self_attn.q_proj.weight", True),
        (f"{PREFIX}3.self_attn.indexer.wq_b.weight", True),
        (SHARED, True),
        (f"{PREFIX}3.mlp.gate.weight", False),
        (f"{PREFIX}3.self_attn.indexer.index_kpool_compress_gate", False),
        (f"{PREFIX}3.hc_attn_fn", False),
        (EMBED, False),
        (HEAD, False),
    ],
)
def test_windows_pack_stores_only_named_matrices_in_4_bits(name, small):
    import torch

    packed = WindowsPairStorage.encode(name, torch.ones(4, 32).bfloat16())
    assert (packed[name].dtype == torch.uint8) is small
    size = sum(t.numel() * t.element_size() for t in packed.values())
    assert size == WindowsPairStorage.stored_bytes(name, 4, 32)


def unpack(packed, name):
    import torch

    codes = torch.stack((packed[name] & 15, packed[name] >> 4), dim=2).flatten(1).long()
    values = torch.tensor(E2M1)[codes & 7] * torch.where(codes >= 8, -1.0, 1.0)
    scale = packed[name + "_scale"].float() * packed[name + "_scale_2"]
    return values, scale.repeat_interleave(16, dim=1)


def test_windows_4_bit_codes_scales_and_ties():
    import torch

    # The peak makes the matrix scale exactly 1 and the first block scale 448; seven values lie
    # halfway between two codes and take the smaller one.
    first = [2688, -2688, 112, 336, 560, 784, 1120, 1568, 2240, -112, -224, 0, 448, 896, 1344, 1792]
    matrix = torch.tensor([first + [0.0] * 16]).bfloat16()
    packed = WindowsPairStorage.encode(QUERY, matrix)
    assert packed[QUERY + "_scale_2"].item() == 1.0
    assert packed[QUERY + "_scale"].float().tolist() == [[448.0, 2.0**-9]]
    codes = [7, 15, 0, 1, 2, 3, 4, 5, 6, 0, 9, 0, 2, 4, 5, 6] + [0] * 16
    pairs = zip(codes[::2], codes[1::2], strict=True)
    assert packed[QUERY].tolist() == [[low | high << 4 for low, high in pairs]]


def test_windows_4_bit_error_is_within_one_block_scale():
    import torch

    generator = torch.Generator().manual_seed(203)
    matrix = (torch.randn(64, 256, generator=generator) / 50).bfloat16()
    values, scale = unpack(WindowsPairStorage.encode(SHARED, matrix), SHARED)
    assert ((values * scale - matrix.float()).abs() <= scale * (1 + 1e-6)).all()


@pytest.mark.parametrize(
    ("columns", "fill", "reason"),
    [(24, 1.0, "multiple of 16"), (16, float("nan"), "nonfinite"), (16, 1e-38, "too small")],
)
def test_windows_4_bit_refuses_a_matrix_it_cannot_hold(columns, fill, reason):
    import torch

    with pytest.raises(ValueError, match=reason):
        WindowsPairStorage.encode(QUERY, torch.full((2, columns), fill).bfloat16())


def checkpoint(folder):
    import torch
    from safetensors.torch import save_file

    generator = torch.Generator().manual_seed(1)
    matrix = torch.tensor([[7.0, -6.5, 0.125], [0, 0, 0], [-0.5, 0.25, 0.125]]).bfloat16()
    raw = {
        EMBED: matrix,
        EXPERT: torch.tensor([[0, 128, 255]], dtype=torch.uint8),
        EXPERT + "_scale": torch.tensor([[1.0, 2.0]]).to(torch.float8_e4m3fn),
        SHARED: torch.randn(4, 32, generator=generator).bfloat16(),
        QUERY: torch.randn(8, 16, generator=generator).bfloat16(),
        BIAS: torch.tensor(0.125, dtype=torch.float32),
        NORM: torch.tensor([-1.0, 3.5]).bfloat16(),
        HEAD: -matrix,
        f"{PREFIX}45.self_attn.q_proj.weight": torch.ones(3, 3).bfloat16(),
        "model.visual.patch.weight": torch.zeros(3),
    }
    folder.mkdir()
    save_file(raw, folder / "part.safetensors")
    (folder / "config.json").write_text('{"layers": 45}')
    return raw


def check_half(store, half, raw):
    import torch
    from safetensors.torch import load_file

    tensors = {}
    for path in store.dir.glob("*.safetensors"):
        tensors.update(load_file(path))
    eight, four = (HEAD, QUERY) if half else (EMBED, SHARED)
    kept = {BIAS, NORM} if half else {EXPERT, EXPERT + "_scale"}
    added = {eight + ROW_SCALE, four + "_scale", four + "_scale_2"}
    assert set(tensors) == {eight, four, *added, *kept}
    for name in kept:
        assert tensors[name].dtype == raw[name].dtype
        assert torch.equal(tensors[name].float(), raw[name].float())
    codes, scale = tensors[eight], tensors[eight + ROW_SCALE]
    assert codes.dtype == torch.int8 and scale.dtype == torch.float32
    assert (scale > 0).all() and (codes[1] == 0).all()
    error = (codes.double() * scale[:, None] - raw[eight].double()).abs()
    assert (error <= 0.5 * scale[:, None]).all()
    values, blocks = unpack(tensors, four)
    assert ((values * blocks - raw[four].float()).abs() <= blocks * (1 + 1e-6)).all()


@pytest.mark.parametrize("generation", [False, True])
def test_windows_pack_gives_each_box_its_half(tmp_path, monkeypatch, capsys, generation):
    config(tmp_path, monkeypatch)
    source = tmp_path / "checkpoint"
    raw = checkpoint(source)
    common = {"config.json"}
    if generation:
        (source / "generation_config.json").write_text("{}")
        common.add("generation_config.json")
    digests = []
    for repeat in range(2):
        destination = tmp_path / f"output-{repeat}"
        assert AdvisorWindowsWeights.run(["pack", str(source), str(destination)]) == 0
        digests.append(capsys.readouterr().out.strip())
        pack = PackedAdvisorSource(destination)
        entries = pack.manifest()
        assert {e.name for e in entries if e.half is None} == common
        assert digests[-1] == ModelStore.manifest_digest(entries)
        for half in (0, 1):
            store = ModelStore(tmp_path / f"store-{repeat}-{half}", digests[-1])
            files = store.fetch(pack, half)
            assert set(files) == {e.name for e in entries if e.half in (None, half)}
            assert store.is_complete(pack, half)
            PackedAdvisorSource(store.dir).check(half)
            check_half(store, half, raw)
    assert digests[0] == digests[1]
    manifest = json.loads((tmp_path / "output-0" / "manifest.json").read_bytes())
    assert manifest["cuts"] == [24]


def test_windows_stage_index_describes_values_and_scales(tmp_path, monkeypatch):
    config(tmp_path, monkeypatch)
    checkpoint(tmp_path / "checkpoint")
    destination = tmp_path / "output"
    assert AdvisorWindowsWeights.run(["pack", str(tmp_path / "checkpoint"), str(destination)]) == 0
    tensors = json.loads((destination / "stage-1.index.json").read_bytes())["tensors"]
    assert tensors[QUERY]["scales"] == [QUERY + "_scale", QUERY + "_scale_2"]
    assert (tensors[QUERY]["dtype"], tensors[QUERY]["shape"]) == ("U8", [8, 8])
    assert (tensors[QUERY + "_scale"]["dtype"], tensors[QUERY + "_scale"]["shape"]) == (
        "F8_E4M3",
        [8, 1],
    )
    assert (tensors[HEAD]["dtype"], tensors[HEAD]["scales"]) == ("I8", [HEAD + ROW_SCALE])
    assert "scales" not in tensors[NORM]


@pytest.mark.parametrize(
    ("name", "value"),
    [
        (QUERY + "_scale_2", 0.0),
        (QUERY + "_scale_2", float("inf")),
        (QUERY + "_scale", float("nan")),
        (HEAD + ROW_SCALE, -1.0),
    ],
)
def test_windows_pack_check_rejects_a_malformed_scale(tmp_path, monkeypatch, name, value):
    from safetensors.torch import load, save_file

    config(tmp_path, monkeypatch)
    checkpoint(tmp_path / "checkpoint")
    destination = tmp_path / "output"
    assert AdvisorWindowsWeights.run(["pack", str(tmp_path / "checkpoint"), str(destination)]) == 0
    pack = PackedAdvisorSource(destination)
    pack.check(1)
    index = json.loads((destination / "stage-1.index.json").read_bytes())
    shard = destination / index["tensors"][name]["file"]
    # Read, not mapped: the test writes this file again.
    tensors = load(shard.read_bytes())
    tensors[name].view(-1)[0] = value
    save_file(tensors, shard)
    with pytest.raises(ValueError, match="malformed scale"):
        pack.check(1)
    del tensors[name]
    save_file(tensors, shard)
    with pytest.raises(ValueError, match="no shard holds"):
        pack.check(1)


def test_windows_pack_refuses_a_name_its_scales_need(tmp_path, monkeypatch, capsys):
    import torch
    from safetensors.torch import save_file

    config(tmp_path, monkeypatch)
    source = tmp_path / "checkpoint"
    checkpoint(source)
    save_file({QUERY + "_scale": torch.ones(1)}, source / "extra.safetensors")
    assert AdvisorWindowsWeights.run(["pack", str(source), str(tmp_path / "output")]) == 1
    assert "reserved tensor name" in capsys.readouterr().out
    assert not (tmp_path / "output").exists()


def test_windows_pack_missing_indexed_shard_leaves_no_output(tmp_path, monkeypatch):
    import torch
    from safetensors.torch import save_file

    config(tmp_path, monkeypatch)
    save_file({EMBED: torch.ones(2, 2).bfloat16()}, tmp_path / "front.safetensors")
    index = {"weight_map": {EMBED: "front.safetensors", HEAD: "missing.safetensors"}}
    (tmp_path / "model.safetensors.index.json").write_text(json.dumps(index))
    (tmp_path / "config.json").write_text("{}")
    destination = tmp_path / "result"
    assert AdvisorWindowsWeights.run(["pack", str(tmp_path), str(destination)]) == 1
    assert not destination.exists()
