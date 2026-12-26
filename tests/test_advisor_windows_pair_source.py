"""Setup on Windows makes this box's packed half from the pinned checkpoint (trackers #3150, #3506, #3508)."""

import hashlib
import json
import shutil
import sys
from collections.abc import Iterable
from pathlib import Path
from types import SimpleNamespace

import pytest
from test_advisor_command import env, run, windows_scm  # noqa: F401
from test_advisor_windows_pair import checkpoint, config

from dreamference.advisor import windows_pair_packer
from dreamference.advisor.manifest_entry import ManifestEntry
from dreamference.advisor.packed_advisor_source import PackedAdvisorSource
from dreamference.advisor.service import AdvisorService
from dreamference.advisor.state import AdvisorState
from dreamference.advisor.store import ModelStore
from dreamference.advisor.windows_pair_pins import WindowsPairPins
from dreamference.advisor.windows_pair_source import WindowsPairSource
from dreamference.advisor.windows_service_manager import WindowsServiceManager
from dreamference.cli import advisor_command
from dreamference.cli.advisor_command import AdvisorCommand

TOKENIZER = b'{"model": {}}'
REAL_CHECKPOINT_FILES = 33


class Checkpoint:
    """The published checkpoint; notes each file it serves and what lies on the disk then."""

    def __init__(self, folder: Path, model: Path) -> None:
        self.folder, self.model = folder, model
        self.served: list[str] = []
        self.beside: list[int] = []
        self.lost = ""

    def manifest(self) -> list[ManifestEntry]:
        files = sorted(path for path in self.folder.iterdir() if path.is_file())
        return [
            ManifestEntry(
                p.name, hashlib.sha256(p.read_bytes()).hexdigest(), None, p.stat().st_size
            )
            for p in files
        ]

    def open(self, name: str) -> Iterable[bytes]:
        if name == self.lost:
            raise OSError("the connection was lost")
        self.served.append(name)
        self.beside.append(len(list(self.model.rglob("part-*.safetensors"))))
        yield (self.folder / name).read_bytes()

    def weights(self) -> list[str]:
        return [name for name in self.served if name.endswith(".safetensors")]


@pytest.fixture
def pair(env, windows_scm, tmp_path, monkeypatch):  # noqa: F811
    """A checkpoint of two files, the whole pack of it as a reference, and a box that has neither."""
    from safetensors.torch import save_file

    config(tmp_path, monkeypatch)
    monkeypatch.setattr(windows_pair_packer, "SHARD_BYTES", 30)
    folder = tmp_path / "checkpoint"
    raw = checkpoint(folder)
    (folder / "part.safetensors").unlink()
    names = sorted(raw)
    for part, chosen in enumerate((names[::2], names[1::2])):
        save_file({name: raw[name] for name in chosen}, folder / f"part-{part}.safetensors")
    (folder / "generation_config.json").write_text("{}")
    (folder / "tokenizer.json").write_bytes(TOKENIZER)
    whole = tmp_path / "whole"
    windows_pair_packer.WindowsPairPacker.pack(folder, whole)
    packer = windows_pair_packer.WindowsPairPacker
    counts = [len(packer.batches(folder / f"part-{part}.safetensors")) for part in (0, 1)]
    assert min(counts) > 2
    source = Checkpoint(folder, env.root / "model")
    pins = WindowsPairPins(
        manifest=(whole / "manifest.json").read_bytes(),
        first_files=(0, counts[0]),
        tokenizer=ManifestEntry(
            "tokenizer.json", hashlib.sha256(TOKENIZER).hexdigest(), 0, len(TOKENIZER)
        ),
        checkpoint_sha256=ModelStore.manifest_digest(source.manifest()),
        largest_file=max(path.stat().st_size for path in folder.glob("*.safetensors")),
    )
    env.source = WindowsPairSource(env.root, source, pins, say=print)
    env.manifest_sha256 = pins.store_sha256
    env.stage_manifest = pins.manifest_sha256
    return SimpleNamespace(
        env=env,
        checkpoint=source,
        whole=whole,
        pins=pins,
        scm=windows_scm,
        first_of_second=counts[0],
    )


def own(pair, half: int) -> dict[str, bytes]:
    """What this half's folder has to hold, from the reference pack."""
    files = {
        entry.name: (pair.whole / entry.name).read_bytes()
        for entry in PackedAdvisorSource(pair.whole).manifest()
        if entry.half in (None, half)
    }
    return files if half else {**files, "tokenizer.json": TOKENIZER}


def held(pair) -> dict[str, bytes]:
    model = pair.env.root / "model"
    return {
        path.relative_to(model).as_posix(): path.read_bytes()
        for path in model.rglob("*")
        if path.is_file()
    }


def setup(pair, half: int = 0) -> int:
    return run(pair.env, "setup", "--half", str(half), "--peer", "stage-peer")


@pytest.mark.parametrize("half", [0, 1])
def test_setup_packs_this_half_and_keeps_nothing_of_the_checkpoint(pair, half):
    assert setup(pair, half) == 0
    assert held(pair) == own(pair, half)
    assert not (pair.env.root / "model" / "checkpoint").exists()
    assert pair.checkpoint.weights() == ["part-0.safetensors", "part-1.safetensors"]
    assert pair.checkpoint.beside[:2] == [0, 0], "one checkpoint file on the disk at a time"
    PackedAdvisorSource(pair.env.root / "model").check(half)


@pytest.mark.parametrize("half", [0, 1])
def test_the_engine_gets_the_digest_of_the_manifest_file(pair, half, tmp_path):
    """Tracker #3506: ragon-advisor-packed compares the SHA-256 of manifest.json itself."""
    assert setup(pair, half) == 0
    listing = (pair.env.root / "model" / "manifest.json").read_bytes()
    stage = json.loads((tmp_path / "machine folder" / "link" / "stage.json").read_text())
    assert stage["manifest"] == hashlib.sha256(listing).hexdigest()
    assert AdvisorState.read(pair.env.root).manifest == stage["manifest"]
    assert run(pair.env, "status") == 0


def test_stage_0_has_the_tokenizer_that_the_service_names(pair):
    """Tracker #3508: advisor_stage.rs starts stage 0 with MODEL/tokenizer.json."""
    assert setup(pair, 0) == 0
    assert (pair.env.root / "model" / "tokenizer.json").read_bytes() == TOKENIZER


def test_a_setup_that_was_cut_off_goes_on_where_it_stopped(pair, capsys):
    pair.checkpoint.lost = "part-1.safetensors"
    assert setup(pair) == 1
    assert "the connection was lost" in capsys.readouterr().out
    assert held(pair), "what is packed stays"
    pair.checkpoint.lost = ""
    pair.checkpoint.served.clear()
    assert setup(pair) == 0
    assert pair.checkpoint.weights() == ["part-1.safetensors"]
    assert held(pair) == own(pair, 0)


def test_a_second_setup_downloads_nothing(pair):
    assert setup(pair) == 0
    pair.checkpoint.served.clear()
    assert setup(pair) == 0
    assert pair.checkpoint.served == []


def test_a_damaged_packed_file_is_made_again_from_its_own_checkpoint_file(pair):
    assert setup(pair) == 0
    name = next(n for n in sorted(held(pair)) if n.startswith("stage-0-"))
    (pair.env.root / "model" / name).write_bytes(b"damaged")
    pair.checkpoint.served.clear()
    assert setup(pair) == 0
    assert pair.checkpoint.weights() == ["part-0.safetensors"]
    assert held(pair) == own(pair, 0)


@pytest.mark.parametrize("short", [1, 0])
def test_setup_asks_for_the_room_of_the_half_and_one_checkpoint_file(
    pair, monkeypatch, capsys, short
):
    half = sum(map(len, own(pair, 0).values()))
    largest = pair.pins.largest_file
    monkeypatch.setattr(
        shutil, "disk_usage", lambda path: SimpleNamespace(free=half + largest - short)
    )
    assert setup(pair) == short
    out = capsys.readouterr().out
    if short:
        assert "GB free" in out and pair.checkpoint.served == [] and held(pair) == {}


@pytest.mark.parametrize("slack", [0, 1])
def test_a_box_with_just_enough_room_can_start_again(pair, monkeypatch, capsys, slack):
    """Slack 0: exactly what setup asks for; 1: one more checkpoint file of room (#3654)."""
    model = ModelStore(pair.env.root)
    room = sum(map(len, own(pair, 0).values())) + pair.pins.largest_file * (1 + slack)
    monkeypatch.setattr(
        shutil, "disk_usage", lambda path: SimpleNamespace(free=room - model.size_bytes())
    )
    packer = windows_pair_packer.WindowsPairPacker
    encode, calls = packer.encode, []

    def killed(path, names):
        calls.append(path)
        if len(calls) == 2:
            raise KeyboardInterrupt
        return encode(path, names)

    monkeypatch.setattr(packer, "encode", staticmethod(killed))
    with pytest.raises(KeyboardInterrupt):
        setup(pair)
    assert any("part-" in name for name in held(pair)), "the checkpoint file stayed"
    monkeypatch.setattr(packer, "encode", staticmethod(encode))
    assert setup(pair) == 0, capsys.readouterr().out
    assert held(pair) == own(pair, 0)


@pytest.mark.parametrize("half", [0, 1])
def test_setup_says_what_it_opens_before_it_opens_it(pair, monkeypatch, capsys, half):
    """Only half 1 listens, so only there setup names the port and how it is closed (#3652)."""
    opened, said = WindowsServiceManager.open_link_port, []

    def open_link_port(manager, engine, port):
        said.append(capsys.readouterr().out)
        opened(manager, engine, port)

    monkeypatch.setattr(WindowsServiceManager, "open_link_port", open_link_port)
    assert setup(pair, half) == 0
    if half == 0:
        assert said == [] and "firewall" not in capsys.readouterr().out
        return
    assert "7611" in pair.scm.port and "Private,Domain" in pair.scm.port
    line = next(line for line in said[0].splitlines() if "firewall" in line)
    for fact in ("TCP port 7611", "Ragon-Advisor-Link", "ragon-advisor-packed.exe"):
        assert fact in line
    assert "private and domain networks" in line and "ragon-admin advisor remove" in line


def test_a_computer_that_packs_other_bytes_is_refused_at_the_first_file(pair, monkeypatch, capsys):
    packer = windows_pair_packer.WindowsPairPacker
    encode = packer.encode

    def other(path, names):
        data, added = encode(path, names)
        return data[:-1] + bytes([data[-1] ^ 1]), added

    monkeypatch.setattr(packer, "encode", staticmethod(other))
    assert setup(pair) == 1
    assert "hash mismatch for stage-0-" in capsys.readouterr().out
    assert pair.checkpoint.weights() == ["part-0.safetensors"]
    assert not [name for name in held(pair) if name.startswith("stage-")]
    assert pair.scm.image is None


def test_a_computer_that_cannot_pack_is_refused_before_any_download(pair, monkeypatch, capsys):
    """Trackers #3150 and #3659: no packed half is published, so without PyTorch there is none."""
    monkeypatch.setitem(sys.modules, "torch", None)
    assert setup(pair) == 1
    said = capsys.readouterr().out
    assert "PyTorch does not load" in said and "no packed half is published" in said
    assert "Nothing was switched" in said
    assert pair.checkpoint.served == [] and held(pair) == {}
    assert pair.scm.image is None


def test_a_half_that_is_already_packed_needs_no_pytorch(pair, monkeypatch):
    assert setup(pair) == 0
    monkeypatch.setitem(sys.modules, "torch", None)
    assert setup(pair) == 0


def test_a_checkpoint_that_is_not_the_pinned_one_is_not_packed(pair, capsys):
    (pair.checkpoint.folder / "part-0.safetensors").write_bytes(b"another model")
    assert setup(pair) == 1
    assert "not the one pinned" in capsys.readouterr().out
    assert pair.checkpoint.served == [] and pair.scm.image is None


def test_a_purge_deletes_a_checkpoint_file_that_a_cut_off_setup_left(pair, monkeypatch):
    monkeypatch.setattr(
        windows_pair_packer.WindowsPairPacker, "encode", staticmethod(lambda *_: 1 / 0)
    )
    with pytest.raises(ZeroDivisionError):
        setup(pair)
    assert any("part-0" in name for name in held(pair))
    assert AdvisorService(pair.env).remove(purge=True) == 0
    assert not (pair.env.root / "model").exists()


@pytest.mark.parametrize("name", ["personal.txt", "part-1.safetensors"])
def test_packing_refuses_to_retire_an_unverified_checkpoint_file(pair, name, capsys):
    cache = pair.env.root / "model" / "checkpoint" / "model"
    cache.mkdir(parents=True)
    other = cache / name
    other.write_bytes(b"keep these bytes")

    assert setup(pair) == 1
    assert str(other) in capsys.readouterr().out
    assert other.read_bytes() == b"keep these bytes"
    assert not pair.scm.image and not pair.scm.grants and not pair.scm.running


def test_the_build_pins_the_packed_halves_on_windows(monkeypatch, tmp_path):
    """Tracker #3150: the source of the DGX Spark pair serves no file that the Windows engine opens."""
    monkeypatch.setattr(advisor_command, "_WINDOWS", advisor_command.sys.platform)
    settings = tmp_path / "ragon.toml"
    settings.write_text("[features]\nadvisor_windows_pair = true\n", encoding="utf-8")
    default = AdvisorCommand.default_env(str(settings))
    entries = default.source.manifest()
    assert ModelStore.manifest_digest(entries) == default.manifest_sha256
    listing = next(entry for entry in entries if entry.name == "manifest.json")
    assert listing.sha256 == default.stage_manifest
    weights = [entry for entry in entries if entry.name.endswith(".safetensors")]
    assert {entry.half for entry in weights} == {0, 1}
    assert all(entry.name.startswith(f"stage-{entry.half}-") for entry in weights)
    assert next(e for e in entries if e.name == "tokenizer.json").half == 0


def test_the_released_pins_belong_together():
    pins = WindowsPairPins.release()
    files = json.loads(pins.manifest)["files"]
    weights = [entry["name"] for entry in files if entry["name"].endswith(".safetensors")]
    assert [int(name[8:13]) for name in weights] == list(range(len(weights)))
    assert len(pins.first_files) == REAL_CHECKPOINT_FILES
    assert pins.first_files[0] == 0 and pins.first_files[-1] < len(weights)
    assert list(pins.first_files) == sorted(set(pins.first_files))
    release = Path(__file__).parent / "fixtures" / "advisor" / "release_manifest.json"
    published = json.loads(release.read_text("utf-8"))
    assert pins.tokenizer.sha256 in json.dumps(published)
