"""Adapters: the manifest, the signature, install, remove, verify and the copy to a paired node.

specs/DREAMFERENCE_RAGON_ADAPTERS.md §16. No Hugging Face request (the fetch is replaced by a
copy from a folder standing in for the repository), signatures by session keys from ssh-keygen,
never the release key.
"""

import hashlib
import io
import json
import os
import shutil
import struct
import subprocess
import sys
import tarfile
import types
import urllib.error
from pathlib import Path

import pytest

from dreamference.cli.adapter_command import AdapterCommand
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.hardware import adapter_signature, adapter_verifier
from dreamference.hardware.adapter_base_digest import AdapterBaseDigest
from dreamference.hardware.adapter_catalog import AdapterCatalog
from dreamference.hardware.adapter_installer import AdapterInstaller
from dreamference.hardware.adapter_manifest import AdapterManifest
from dreamference.hardware.adapter_signature import RELEASE_KEYS, AdapterSignature
from dreamference.hardware.adapter_store import AdapterStore
from dreamference.hardware.adapter_verifier import AdapterVerifier
from dreamference.hardware.model_downloader import ModelDownloader
from dreamference.hardware.model_matrix_registry import DEFAULT_MODEL_ALIAS, ModelMatrixRegistry

REPO_ROOT = Path(__file__).resolve().parent.parent
BASE_REPO = "RadixArk/Qwen3.8-27B-NVFP4"
BASE_REVISION = ModelMatrixRegistry.get_launch_overrides(DEFAULT_MODEL_ALIAS)["revision"]
ADAPTER_REPO = "dreamference/ragon-rust"
COMMIT = "1" * 40
LAYER = "base_model.model.model.language_model.layers"


@pytest.fixture
def roomy_disk(monkeypatch):
    """The receiving node has room for the adapter.

    The check reads the real disk, and a CI runner has less free than an adapter's margin.
    """
    monkeypatch.setattr(
        "dreamference.node.node_adapter_sync.shutil.disk_usage",
        lambda path: types.SimpleNamespace(total=4 << 40, used=2 << 40, free=2 << 40),
    )


@pytest.fixture(scope="module")
def keys(tmp_path_factory):
    """Two session keys: one standing in for the release key, one for a stranger's."""
    folder = tmp_path_factory.mktemp("keys")
    made = {}
    for name in ("release", "stranger"):
        subprocess.run(
            ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", name, "-f", str(folder / name)],
            check=True,
        )
        made[name] = folder / name
    return made


@pytest.fixture(autouse=True)
def session_keys(keys, monkeypatch):
    monkeypatch.setattr(
        AdapterSignature,
        "keys",
        ((keys["release"].with_suffix(".pub")).read_text(encoding="utf-8").strip(),),
    )


def sign(keys, data, key="release", namespace="ragon-adapter"):
    folder = keys[key].parent / "sign"
    folder.mkdir(exist_ok=True)
    message = folder / "manifest.json"
    message.write_bytes(data)
    Path(f"{message}.sig").unlink(missing_ok=True)
    subprocess.run(
        ["ssh-keygen", "-q", "-Y", "sign", "-f", str(keys[key]), "-n", namespace, str(message)],
        check=True,
        capture_output=True,
    )
    return Path(f"{message}.sig").read_bytes()


def safetensors(tensors, dtype="BF16"):
    """A safetensors file of zero tensors, each of shape [2, 2]."""
    header, offset = {}, 0
    for name in tensors:
        header[name] = {"dtype": dtype, "shape": [2, 2], "data_offsets": [offset, offset + 8]}
        offset += 8
    text = json.dumps(header).encode()
    return struct.pack("<Q", len(text)) + text + b"\0" * offset


def base_snapshot():
    """The served base in this test's hub cache: a weight file linked to its blob, and a config."""
    hub = ModelDownloader.get_hf_cache_dir()
    root = hub / f"models--{BASE_REPO.replace('/', '--')}"
    snapshot = root / "snapshots" / BASE_REVISION
    snapshot.mkdir(parents=True, exist_ok=True)
    (root / "blobs").mkdir(exist_ok=True)
    weights = b"weights"
    blob = root / "blobs" / hashlib.sha256(weights).hexdigest()
    blob.write_bytes(weights)
    link = snapshot / "model.safetensors"
    if not link.is_symlink():
        link.symlink_to(os.path.relpath(blob, snapshot))
    (snapshot / "config.json").write_text('{"model_type": "qwen3_5"}', encoding="utf-8")
    return snapshot


def served(snapshot):
    return {
        "key": DEFAULT_MODEL_ALIAS,
        "repo": BASE_REPO,
        "revision": BASE_REVISION,
        "snapshot": str(snapshot),
        "source": "server",
    }


ADAPTER_DEFAULTS = {
    "name": "rust",
    "modules": ("q_proj", "in_proj_qkvz"),
    "tensors": None,
    "rank": 16,
    "base_digest": None,
    "key": "release",
    "namespace": "ragon-adapter",
}


def make_adapter(folder, keys, **changes):
    """Writes an adapter repository's files into `folder`; returns the manifest's bytes.

    `changes` overrides ADAPTER_DEFAULTS; any other key replaces a top-level key of the manifest.
    """
    options = {**ADAPTER_DEFAULTS, **{k: v for k, v in changes.items() if k in ADAPTER_DEFAULTS}}
    manifest_changes = {k: v for k, v in changes.items() if k not in ADAPTER_DEFAULTS}
    name, modules, tensors, rank = (
        options["name"],
        options["modules"],
        options["tensors"],
        options["rank"],
    )
    base_digest, key, namespace = options["base_digest"], options["key"], options["namespace"]
    folder.mkdir(parents=True, exist_ok=True)
    tensors = tensors or [
        f"{LAYER}.3.self_attn.q_proj.lora_A.weight",
        f"{LAYER}.3.self_attn.q_proj.lora_B.weight",
        f"{LAYER}.0.linear_attn.in_proj_q.lora_A.weight",
    ]
    (folder / "adapter_model.safetensors").write_bytes(safetensors(tensors))
    (folder / "adapter_config.json").write_text(
        json.dumps({"r": rank, "lora_alpha": 32, "target_modules": list(modules)}), encoding="utf-8"
    )
    files = {
        path: "sha256:" + hashlib.sha256((folder / path).read_bytes()).hexdigest()
        for path in ("adapter_model.safetensors", "adapter_config.json")
    }
    manifest = {
        "schema": 1,
        "name": name,
        "display_name": "Rust",
        "version": "1.0.0",
        "description": "Rust specialist.",
        "base": {
            "registry_alias": DEFAULT_MODEL_ALIAS,
            "repo": BASE_REPO,
            "revision": BASE_REVISION,
            "digest": base_digest or AdapterBaseDigest.compute(base_snapshot()),
        },
        "lora": {"rank": rank, "alpha": 32, "target_modules": list(modules), "dtype": "bfloat16"},
        "files": files,
        "licence": {"spdx": "Apache-2.0"},
        "signer": "ragon-release-2026-11",
    }
    manifest.update(manifest_changes)
    data = json.dumps(manifest, indent=2).encode()
    (folder / "manifest.json").write_bytes(data)
    (folder / "manifest.json.sig").write_bytes(sign(keys, data, key, namespace))
    return data


@pytest.fixture
def remote(tmp_path, monkeypatch):
    """The Hugging Face repository, as a folder; the fetch copies what it is asked for, and logs it."""
    source = tmp_path / "remote"
    fetched = []

    def fetch(repo, commit, files, token):
        fetched.append(list(files))
        snapshot = (
            ModelDownloader.get_hf_cache_dir()
            / f"models--{repo.replace('/', '--')}"
            / "snapshots"
            / commit
        )
        snapshot.mkdir(parents=True, exist_ok=True)
        for name in files:
            if (source / name).is_file():
                (snapshot / name).parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(source / name, snapshot / name)
        return snapshot

    monkeypatch.setattr(AdapterInstaller, "fetch", classmethod(lambda cls, *a: fetch(*a)))
    monkeypatch.setattr(
        AdapterInstaller, "delete_snapshot", classmethod(lambda cls, repo, commit: None)
    )
    return source, fetched


@pytest.fixture
def catalogued(monkeypatch):
    def entry(data):
        monkeypatch.setattr(
            AdapterCatalog,
            "entries",
            {
                "rust": [
                    {
                        "version": "1.0.0",
                        "display_name": "Rust",
                        "repo": ADAPTER_REPO,
                        "commit": COMMIT,
                        "manifest_sha256": "sha256:" + hashlib.sha256(data).hexdigest(),
                        "base_alias": DEFAULT_MODEL_ALIAS,
                        "size": 1000,
                    }
                ]
            },
        )

    return entry


# -- the manifest ------------------------------------------------------------------------------------


def valid_manifest():
    return {
        "schema": 1,
        "name": "rust",
        "display_name": "Rust",
        "version": "1.0.0",
        "description": "Rust.",
        "base": {"repo": BASE_REPO, "revision": "a" * 40, "digest": "sha256:" + "b" * 64},
        "lora": {"rank": 16, "target_modules": ["q_proj"]},
        "files": {
            "adapter_model.safetensors": "sha256:" + "c" * 64,
            "adapter_config.json": "sha256:" + "d" * 64,
        },
        "licence": {"spdx": "Apache-2.0"},
    }


def test_a_valid_manifest_parses():
    manifest = AdapterManifest.parse(json.dumps(valid_manifest()).encode())
    assert (manifest.name, manifest.rank, manifest.target_modules) == ("rust", 16, ("q_proj",))


def test_adapter_manifest_parse_refuses_bytes_that_are_not_json():
    with pytest.raises(ValueError, match=r"manifest\.json is not JSON"):
        AdapterManifest.parse(b"not json at all")
    with pytest.raises(ValueError, match=r"manifest\.json is not JSON"):
        AdapterManifest.parse(b"\xff\xfe")  # invalid UTF-8


@pytest.mark.parametrize(
    ("change", "reason"),
    [
        ({"schema": 2}, "schema"),
        ({"surprise": 1}, "does not know"),
        ({"licence": None}, "licence"),
        (
            {
                "files": {
                    "adapter_model.safetensors": "sha256:" + "c" * 64,
                    "adapter_config.json": "sha256:" + "d" * 64,
                    "adapter_model.bin": "sha256:" + "e" * 64,
                }
            },
            "neither safetensors",
        ),
        ({"files": {"../adapter_model.safetensors": "sha256:" + "c" * 64}}, "leaves"),
        (
            {
                "files": {
                    "adapter_model.safetensors": "md5:x",
                    "adapter_config.json": "sha256:" + "d" * 64,
                }
            },
            "digest",
        ),
        ({"name": "Rust Adapter"}, "name"),
        ({"name": "rust+evil"}, "name"),
        ({"name": "rust:latest"}, "name"),
        ({"version": "1.0.0-rc1"}, "version"),
        ({"display_name": "  "}, "display_name"),
        ({"lora": {"rank": 0, "target_modules": ["q_proj"]}}, "rank"),
        ({"lora": {"rank": True, "target_modules": ["q_proj"]}}, "rank"),
        ({"lora": {"rank": 16, "target_modules": []}}, "target_modules"),
        (
            {"base": {"repo": BASE_REPO, "revision": "main", "digest": "sha256:" + "b" * 64}},
            "revision",
        ),
        ({"base": {"repo": BASE_REPO, "revision": "a" * 40, "digest": "md5:x"}}, "digest"),
        ({"files": {}}, "files list"),
        ({"files": {"adapter_model.safetensors": "sha256:" + "c" * 64}}, "adapter_config.json"),
        ({"files": {"adapter_config.json": "sha256:" + "d" * 64}}, "adapter_model.safetensors"),
        (
            {
                "files": {
                    "adapter_model.safetensors": "sha256:" + "c" * 64,
                    "adapter_config.json": "sha256:" + "d" * 64,
                    "manifest.json": "sha256:" + "e" * 64,
                }
            },
            "cannot be one of",
        ),
        (
            {
                "files": {
                    "adapter_model.safetensors": "sha256:" + "c" * 64,
                    "adapter_config.json": "sha256:" + "d" * 64,
                    "a/../escape.json": "sha256:" + "e" * 64,
                }
            },
            "leaves",
        ),
        (
            {
                "files": {
                    "adapter_model.safetensors": "sha256:" + "c" * 65,
                    "adapter_config.json": "sha256:" + "d" * 64,
                }
            },
            "digest",
        ),
        ({"drafter_adapter": "draft"}, "drafter_adapter is not an object"),
        (
            {"drafter_adapter": {"files": {"adapter_config.json": "sha256:" + "e" * 64}}},
            "listed twice",
        ),
    ],
)
def test_a_manifest_this_release_does_not_accept_is_refused(change, reason):
    record = valid_manifest()
    record.update(change)
    if change.get("licence", 0) is None:
        del record["licence"]
    with pytest.raises(ValueError, match=reason):
        AdapterManifest.parse(json.dumps(record).encode())


def test_a_branch_in_place_of_a_commit_is_refused():
    assert AdapterCatalog.parse_repo(f"{ADAPTER_REPO}@{COMMIT}") == (ADAPTER_REPO, COMMIT)
    with pytest.raises(ValueError, match="never a branch"):
        AdapterCatalog.parse_repo(f"{ADAPTER_REPO}@main")


# -- the signature -----------------------------------------------------------------------------------


def test_the_package_carries_the_release_keys():
    lines = [
        line
        for line in (REPO_ROOT / "ragon-rs" / "release-signing.pub")
        .read_text(encoding="utf-8")
        .splitlines()
        if line.strip() and not line.startswith("#")
    ]
    assert list(RELEASE_KEYS) == lines


def test_a_signed_manifest_verifies_and_anything_else_does_not(keys):
    data = b'{"schema": 1}'
    assert AdapterSignature.problem(data, sign(keys, data)) is None
    assert AdapterSignature.problem(data + b" ", sign(keys, data)) is not None
    assert AdapterSignature.problem(data, sign(keys, data, key="stranger")) is not None
    assert AdapterSignature.problem(data, sign(keys, data, namespace="ragon-release")) is not None
    assert AdapterSignature.problem(data, b"") is not None


# -- install -----------------------------------------------------------------------------------------


def test_a_catalogued_adapter_installs_at_its_pinned_commit_with_exactly_its_files(
    keys, remote, catalogued
):
    source, fetched = remote
    catalogued(make_adapter(source, keys))
    entry = AdapterInstaller.install("rust", None, served(base_snapshot()))
    assert fetched[0] == ["manifest.json", "manifest.json.sig"]
    assert sorted(fetched[1]) == sorted(
        ["manifest.json", "manifest.json.sig", "adapter_model.safetensors", "adapter_config.json"]
    )
    assert (entry["commit"], entry["trust"], entry["snapshot"]) == (
        COMMIT,
        "dreamference",
        f"models--dreamference--ragon-rust/snapshots/{COMMIT}",
    )
    assert AdapterStore.get("rust")["repo"] == ADAPTER_REPO
    if os.name != "nt":
        assert AdapterStore.path().stat().st_mode & 0o777 == 0o600
    assert AdapterInstaller.verify(AdapterStore.get("rust"), served(base_snapshot())) is None


def test_a_file_that_differs_from_its_hash_stops_the_install_and_records_nothing(
    keys, remote, catalogued
):
    source, _ = remote
    catalogued(make_adapter(source, keys))
    (source / "adapter_config.json").write_text(
        '{"r": 16, "target_modules": ["q_proj"], "x": 1}', encoding="utf-8"
    )
    with pytest.raises(ValueError, match="does not match"):
        AdapterInstaller.install("rust", None, served(base_snapshot()))
    assert AdapterStore.entries() == {}


def test_a_manifest_the_catalogue_does_not_pin_is_refused(keys, remote, catalogued):
    source, _ = remote
    catalogued(b"another manifest")
    make_adapter(source, keys)
    with pytest.raises(ValueError, match="pins"):
        AdapterInstaller.install("rust", None, served(base_snapshot()))


def test_a_base_mismatch_stops_the_install_before_any_adapter_file_is_fetched(
    keys, remote, catalogued
):
    source, fetched = remote
    catalogued(make_adapter(source, keys, base_digest="sha256:" + "0" * 64))
    with pytest.raises(ValueError, match="base mismatch"):
        AdapterInstaller.install("rust", None, served(base_snapshot()))
    assert fetched == [["manifest.json", "manifest.json.sig"]]
    other = dict(served(base_snapshot()), key="qwen3.8-27b-minima-nvfp4-dflash2")
    fetched.clear()
    with pytest.raises(ValueError, match="base mismatch"):
        AdapterInstaller.install("rust", None, other)
    assert fetched == []


@pytest.mark.parametrize(
    ("kind", "reason"),
    [
        ("unsigned", "not signed"),
        ("stranger", "not a Dreamference"),
        ("release-namespace", "not a Dreamference"),
    ],
)
def test_only_a_dreamference_signature_installs_without_third_party(keys, remote, kind, reason):
    source, fetched = remote
    if kind == "stranger":
        make_adapter(source, keys, key="stranger")
    elif kind == "release-namespace":
        make_adapter(source, keys, namespace="ragon-release")
    else:
        make_adapter(source, keys)
        (source / "manifest.json.sig").unlink()
    with pytest.raises(ValueError, match=reason):
        AdapterInstaller.install(None, f"{ADAPTER_REPO}@{COMMIT}", served(base_snapshot()))
    # Refused on the manifest alone: the weights are never asked for.
    assert len(fetched) == 1
    assert AdapterStore.entries() == {}


def test_a_name_an_adapter_of_another_repository_holds_here_is_refused(keys, remote):
    source, _ = remote
    make_adapter(source, keys)
    AdapterStore.put({"name": "rust", "repo": "someone/rust", "snapshot": "elsewhere"})
    with pytest.raises(ValueError, match="installed from someone/rust"):
        AdapterInstaller.install(None, f"{ADAPTER_REPO}@{COMMIT}", served(base_snapshot()))
    assert AdapterStore.get("rust")["repo"] == "someone/rust"


def test_a_third_party_adapter_installs_only_with_its_name_typed(keys, remote):
    source, _ = remote
    make_adapter(source, keys, key="stranger")
    with pytest.raises(ValueError, match="not confirmed"):
        AdapterInstaller.install(
            None, f"{ADAPTER_REPO}@{COMMIT}", served(base_snapshot()), confirm=lambda m: False
        )
    assert AdapterStore.entries() == {}
    entry = AdapterInstaller.install(
        None,
        f"{ADAPTER_REPO}@{COMMIT}",
        served(base_snapshot()),
        confirm=lambda m: m.name == "rust",
    )
    assert entry["trust"] == "third-party"
    assert AdapterInstaller.verify(entry, served(base_snapshot())) is None


@pytest.mark.parametrize(
    ("changes", "reason"),
    [
        ({"modules": ("gate_up_proj",)}, "does not apply adapters"),
        (
            {"modules": ("q_proj",), "tensors": [f"{LAYER}.0.mlp.down_proj.lora_A.weight"]},
            "not a LoRA tensor",
        ),
        (
            {
                "modules": ("in_proj_qkvz",),
                "tensors": [f"{LAYER}.0.linear_attn.in_proj_qkv.lora_A.weight"],
            },
            "not a LoRA tensor",
        ),
        ({"rank": 32}, "ceiling"),
        ({"rank": 17}, "ceiling"),
    ],
)
def test_an_adapter_the_recipe_cannot_serve_is_refused(keys, remote, changes, reason):
    source, _ = remote
    make_adapter(source, keys, **changes)
    with pytest.raises(ValueError, match=reason):
        AdapterInstaller.install(None, f"{ADAPTER_REPO}@{COMMIT}", served(base_snapshot()))


def test_a_tensor_without_a_lora_suffix_or_an_oversized_header_is_refused(tmp_path):
    weights = tmp_path / "adapter_model.safetensors"
    weights.write_bytes(safetensors([f"{LAYER}.3.self_attn.q_proj.lora_A.weight"]))
    AdapterVerifier.check_tensors(weights, {"q_proj"})
    weights.write_bytes(safetensors([f"{LAYER}.3.self_attn.q_proj.weight"]))
    with pytest.raises(ValueError, match="not a LoRA tensor"):
        AdapterVerifier.check_tensors(weights, {"q_proj"})
    weights.write_bytes(struct.pack("<Q", adapter_verifier.HEADER_LIMIT + 1) + b"{}")
    with pytest.raises(ValueError, match="implausibly large"):
        AdapterVerifier.check_tensors(weights, {"q_proj"})


def test_adapter_verifier_check_tensors_refuses_a_truncated_file_as_not_safetensors(tmp_path):
    weights = tmp_path / "adapter_model.safetensors"
    weights.write_bytes(b"\x08\x00")
    with pytest.raises(ValueError, match="not a safetensors file"):
        AdapterVerifier.check_tensors(weights, {"q_proj"})


def test_a_weights_file_of_another_dtype_or_no_tensors_is_refused_and_its_metadata_is_not_a_tensor(
    tmp_path,
):
    weights = tmp_path / "adapter_model.safetensors"
    tensor = f"{LAYER}.3.self_attn.q_proj.lora_A.weight"
    weights.write_bytes(safetensors([tensor], dtype="F16"))
    with pytest.raises(ValueError, match="not bfloat16"):
        AdapterVerifier.check_tensors(weights, {"q_proj"})
    header = json.dumps({"__metadata__": {"format": "pt"}}).encode()
    weights.write_bytes(struct.pack("<Q", len(header)) + header)
    with pytest.raises(ValueError, match="holds no tensors"):
        AdapterVerifier.check_tensors(weights, {"q_proj"})
    record = {
        "__metadata__": {"format": "pt"},
        tensor: {"dtype": "BF16", "shape": [2, 2], "data_offsets": [0, 8]},
    }
    header = json.dumps(record).encode()
    weights.write_bytes(struct.pack("<Q", len(header)) + header + b"\0" * 8)
    AdapterVerifier.check_tensors(weights, {"q_proj"})


def test_the_base_must_match_in_repository_and_revision_and_be_downloaded(tmp_path, keys):
    manifest = AdapterManifest.parse(make_adapter(tmp_path, keys))
    base = served(base_snapshot())
    assert AdapterVerifier.base_problem(manifest, base) is None
    for change, reason in (
        ({"repo": "someone/Qwen3.8-27B-NVFP4"}, "made for"),
        ({"revision": "f" * 40}, "made for"),
        ({"snapshot": str(tmp_path / "absent")}, "not downloaded here"),
    ):
        assert reason in AdapterVerifier.base_problem(manifest, {**base, **change})


def test_a_model_without_a_pinned_revision_is_no_base(monkeypatch):
    assert AdapterVerifier.base_for(DEFAULT_MODEL_ALIAS)["repo"] == BASE_REPO
    monkeypatch.setattr(ModelMatrixRegistry, "get_launch_overrides", lambda key, *rest: {})
    assert AdapterVerifier.base_for(DEFAULT_MODEL_ALIAS) is None


def test_an_adapter_config_that_disagrees_with_its_manifest_is_refused(tmp_path, keys):
    manifest = AdapterManifest.parse(make_adapter(tmp_path, keys))
    AdapterVerifier.check_config(manifest, tmp_path)
    config = tmp_path / "adapter_config.json"
    for record, reason in (
        ({"r": 8, "target_modules": ["q_proj"]}, "says rank 8"),
        ({"r": 16, "target_modules": []}, "names no target_modules"),
    ):
        config.write_text(json.dumps(record), encoding="utf-8")
        with pytest.raises(ValueError, match=reason):
            AdapterVerifier.check_config(manifest, tmp_path)


def test_an_adapter_of_a_base_served_without_adapters_is_refused(tmp_path, keys):
    repo = ModelMatrixRegistry.resolve_hf_repo("qwen3.8-27b-minima-nvfp4-dflash2")
    base = {"repo": repo, "revision": BASE_REVISION, "digest": "sha256:" + "b" * 64}
    manifest = AdapterManifest.parse(make_adapter(tmp_path, keys, base=base))
    with pytest.raises(ValueError, match="not served with adapters"):
        AdapterVerifier.check_config(manifest, tmp_path)


def test_a_drafter_adapter_file_that_differs_from_its_digest_is_refused(tmp_path, keys):
    (tmp_path / "drafter").mkdir()
    (tmp_path / "drafter" / "adapter_model.safetensors").write_bytes(b"changed")
    signed = "sha256:" + hashlib.sha256(b"signed").hexdigest()
    make_adapter(
        tmp_path, keys, drafter_adapter={"files": {"drafter/adapter_model.safetensors": signed}}
    )
    with pytest.raises(ValueError, match=r"drafter/adapter_model\.safetensors does not match"):
        AdapterVerifier.check_files(tmp_path, signed=True)


def test_remove_drops_the_entry_and_the_snapshot_through_the_cache_api(
    keys, remote, catalogued, monkeypatch
):
    source, _ = remote
    catalogued(make_adapter(source, keys))
    AdapterInstaller.install("rust", None, served(base_snapshot()))
    deleted = []
    monkeypatch.setattr(
        AdapterInstaller, "delete_snapshot", classmethod(lambda cls, r, c: deleted.append((r, c)))
    )
    assert AdapterInstaller.remove("rust") is True
    assert AdapterStore.entries() == {} and deleted == [(ADAPTER_REPO, COMMIT)]
    assert AdapterInstaller.remove("rust") is False


def test_verify_catches_a_file_changed_after_the_install(keys, remote, catalogued):
    source, _ = remote
    catalogued(make_adapter(source, keys))
    entry = AdapterInstaller.install("rust", None, served(base_snapshot()))
    weights = AdapterInstaller.folder_of(entry) / "adapter_model.safetensors"
    weights.write_bytes(weights.read_bytes() + b"\0")
    assert "does not match" in AdapterInstaller.verify(entry, served(base_snapshot()))


def test_verify_catches_a_signature_pin_name_or_base_that_changed_after_the_install(keys, remote):
    source, _ = remote
    make_adapter(source, keys)
    base = served(base_snapshot())
    entry = AdapterInstaller.install(None, f"{ADAPTER_REPO}@{COMMIT}", base)
    assert AdapterInstaller.verify(entry, base) is None
    assert "names rust, not other" in AdapterInstaller.verify({**entry, "name": "other"}, base)
    pinned = {**entry, "manifest_sha256": "sha256:" + "0" * 64}
    assert AdapterInstaller.verify(pinned, base) is not None
    assert "base mismatch" in AdapterInstaller.verify(entry, {**base, "revision": "f" * 40})
    folder = AdapterInstaller.folder_of(entry)
    signature = folder / "manifest.json.sig"
    signature.unlink()
    signature.write_bytes(sign(keys, (folder / "manifest.json").read_bytes(), key="stranger"))
    assert "not a Dreamference" in AdapterInstaller.verify(entry, base)
    # An entry that records no trust is held to the Dreamference signature, not waved through.
    untrusted = {key: value for key, value in entry.items() if key != "trust"}
    assert "not a Dreamference" in AdapterInstaller.verify(untrusted, base)


# -- the base digest and the served id ---------------------------------------------------------------


def test_the_base_digest_reads_weight_hashes_from_their_blobs_and_changes_with_a_config():
    snapshot = base_snapshot()
    config = b'{"model_type": "qwen3_5"}'
    listing = AdapterBaseDigest.listing(snapshot)
    assert listing == [
        f"{hashlib.sha256(config).hexdigest()}  config.json",
        f"{hashlib.sha256(b'weights').hexdigest()}  model.safetensors",
    ]
    before = AdapterBaseDigest.compute(snapshot)
    (snapshot / "config.json").write_text("{}", encoding="utf-8")
    assert AdapterBaseDigest.compute(snapshot) != before


def test_a_digest_cached_while_the_base_was_still_downloading_is_not_kept_once_it_is_complete():
    # A digest taken over a snapshot that lacked a file was cached for the revision forever, so
    # the complete base read as a permanent base mismatch.
    snapshot = base_snapshot()
    shard = snapshot / "model.safetensors"
    target = shard.readlink()
    shard.unlink()
    partial = AdapterBaseDigest.of(BASE_REPO, BASE_REVISION, snapshot)
    shard.symlink_to(target)
    complete = AdapterBaseDigest.compute(snapshot)
    assert AdapterBaseDigest.of(BASE_REPO, BASE_REVISION, snapshot) == complete != partial


def test_the_base_digest_covers_the_tokenizer_and_chat_templates_by_their_paths(tmp_path):
    snapshot = tmp_path / "snapshot"
    (snapshot / "chat_templates").mkdir(parents=True)
    for name in (
        "config.json",
        "tokenizer.json",
        "chat_template.json",
        "template.jinja",
        "chat_templates/tool_use.jinja",
        "README.md",
    ):
        (snapshot / name).write_text(name, encoding="utf-8")
    listing = AdapterBaseDigest.listing(snapshot, hashed=False)
    assert listing == [
        "-  chat_template.json",
        "-  chat_templates/tool_use.jinja",
        "-  config.json",
        "-  template.jinja",
        "-  tokenizer.json",
    ]
    # The listing names each file, so a renamed file changes the digest.
    before = AdapterBaseDigest.compute(snapshot)
    (snapshot / "template.jinja").rename(snapshot / "other.jinja")
    assert AdapterBaseDigest.compute(snapshot) != before


def test_a_link_to_a_blob_not_named_by_its_sha256_is_hashed_from_its_content(tmp_path):
    blob = tmp_path / ("a" * 64 + ".incomplete")
    blob.write_bytes(b"partial")
    link = tmp_path / "model.safetensors"
    link.symlink_to(blob)
    assert AdapterBaseDigest.file_hash(link) == hashlib.sha256(b"partial").hexdigest()


def test_adapter_verifier_file_digest_returns_empty_string_when_the_file_cannot_be_read(tmp_path):
    assert AdapterVerifier.file_digest(tmp_path / "missing.bin") == ""


def test_adapter_verifier_read_returns_a_file_content_and_names_a_missing_one(tmp_path):
    path = tmp_path / "adapter_config.json"
    path.write_bytes(b'{"r": 16}')
    assert AdapterVerifier._read(path) == b'{"r": 16}'
    with pytest.raises(ValueError, match=r"missing\.json is missing"):
        AdapterVerifier._read(tmp_path / "missing.json")


def test_adapter_verifier_json_reads_a_json_object_file_and_refuses_everything_else(tmp_path):
    path = tmp_path / "adapter_config.json"
    path.write_text(json.dumps({"r": 16}), encoding="utf-8")
    assert AdapterVerifier._json(path) == {"r": 16}
    for record, reason in (
        (b"\xff\xfe", "not JSON"),
        (b"not json at all", "not JSON"),
        (b"[1, 2]", "not a JSON object"),
    ):
        path.write_bytes(record)
        with pytest.raises(ValueError, match=reason):
            AdapterVerifier._json(path)
    with pytest.raises(ValueError, match=r"missing\.json is missing"):
        AdapterVerifier._json(tmp_path / "missing.json")


def test_a_cached_base_digest_is_kept_per_revision(tmp_path):
    first, second = tmp_path / "first", tmp_path / "second"
    for snapshot, text in ((first, "one"), (second, "two")):
        snapshot.mkdir()
        (snapshot / "config.json").write_text(text, encoding="utf-8")
    digest = AdapterBaseDigest.of(BASE_REPO, "a" * 40, first)
    assert digest == AdapterBaseDigest.compute(first)
    assert AdapterBaseDigest.of(BASE_REPO, "b" * 40, second) == AdapterBaseDigest.compute(second)
    # A revision's files do not change, so its digest is read from the cache, not computed again.
    (first / "config.json").write_text("changed", encoding="utf-8")
    assert AdapterBaseDigest.of(BASE_REPO, "a" * 40, first) == digest


def test_adapter_base_digest_write_cache_writes_atomically_and_ignores_a_write_error(monkeypatch):
    path = AdapterBaseDigest.cache_path()
    staging = path.with_name(f".{path.name}.{os.getpid()}.tmp")
    calls = []

    def fail_replace(source, target):
        calls.append((source, target))
        raise OSError("read-only")

    monkeypatch.setattr(Path, "replace", fail_replace)
    AdapterBaseDigest._write_cache({BASE_REPO: "sha256:" + "c" * 64})
    assert calls == [(staging, path)]
    assert json.loads(staging.read_text(encoding="utf-8")) == {BASE_REPO: "sha256:" + "c" * 64}
    # A replace that fails is swallowed: the cache is only recomputed next time, the digest is kept.


def test_an_adapter_id_names_its_base_entry():
    assert ModelMatrixRegistry.key_for_served_id(f"{BASE_REPO}+rust") == DEFAULT_MODEL_ALIAS


def test_only_the_default_model_serves_adapters_never_minima():
    assert ModelMatrixRegistry.get_lora_recipe(DEFAULT_MODEL_ALIAS)["max_lora_rank"] == 16
    assert ModelMatrixRegistry.get_lora_recipe("qwen3.8-27b-minima-nvfp4-dflash2") is None


def test_the_base_is_what_the_server_lists_not_the_configuration(monkeypatch):
    listing = {
        "data": [
            {"id": "rust", "parent": BASE_REPO},
            {"id": "minima-ai/mnma_qwen3.8_27b_nvfp4+rust"},
            {"id": BASE_REPO},
        ]
    }
    monkeypatch.setattr(
        adapter_verifier.urllib.request,
        "urlopen",
        lambda url, timeout: io.BytesIO(json.dumps(listing).encode()),
    )
    assert AdapterVerifier.served_id("http://localhost:8000/") == "minima-ai/mnma_qwen3.8_27b_nvfp4"
    served = AdapterVerifier.served_base("http://localhost:8000", DEFAULT_MODEL_ALIAS)
    assert served["key"] == "qwen3.8-27b-minima-nvfp4-dflash2"
    assert served["source"] == "server"


def test_with_no_server_answering_the_base_is_the_configured_model_and_says_so(monkeypatch):
    def refuse(url, timeout):
        raise urllib.error.URLError("connection refused")

    monkeypatch.setattr(adapter_verifier.urllib.request, "urlopen", refuse)
    served = AdapterVerifier.served_base("http://localhost:8000", DEFAULT_MODEL_ALIAS)
    assert served["key"] == DEFAULT_MODEL_ALIAS
    assert served["source"] == "configuration"


def test_without_ssh_keygen_the_check_names_the_package_to_install(monkeypatch):
    monkeypatch.setattr(adapter_signature.shutil, "which", lambda name: None)
    problem = AdapterSignature.problem(b"{}", b"signature")
    assert problem == adapter_signature.MISSING_TOOL
    assert "openssh-client" in problem


def test_an_empty_signature_is_refused_before_ssh_keygen_runs(monkeypatch):
    def run(*args, **kwargs):
        raise AssertionError("ssh-keygen ran on an empty signature")

    monkeypatch.setattr(adapter_signature.shutil, "which", lambda name: "/usr/bin/ssh-keygen")
    monkeypatch.setattr(adapter_signature.subprocess, "run", run)
    assert AdapterSignature.problem(b"{}", b" \n") == "manifest.json.sig is empty"


@pytest.mark.parametrize(
    "error", [OSError("exec format error"), subprocess.TimeoutExpired("ssh-keygen", 30)]
)
def test_an_ssh_keygen_that_fails_to_run_or_times_out_refuses_the_signature(monkeypatch, error):
    def run(*args, **kwargs):
        raise error

    monkeypatch.setattr(adapter_signature.shutil, "which", lambda name: "/usr/bin/ssh-keygen")
    monkeypatch.setattr(adapter_signature.subprocess, "run", run)
    problem = AdapterSignature.problem(b"{}", b"signature")
    assert problem is not None
    assert "could not check" in problem


def test_windows_keygen_prefers_git_openssh_and_passes_file_stdin(monkeypatch):
    def fake_which(name):
        if name == adapter_signature.GIT_OPENSSH_KEYGEN:
            return adapter_signature.GIT_OPENSSH_KEYGEN
        return r"C:\Windows\System32\OpenSSH\ssh-keygen.exe"

    monkeypatch.setattr(adapter_signature.shutil, "which", fake_which)
    with monkeypatch.context() as ctx:
        ctx.setattr(adapter_signature.os, "name", "nt")
        assert AdapterSignature.keygen_executable() == adapter_signature.GIT_OPENSSH_KEYGEN

    seen = {}

    def fake_run(argv, **kwargs):
        seen["argv"] = argv
        seen["input"] = kwargs.get("input")
        seen["stdin_bytes"] = kwargs["stdin"].read()
        return subprocess.CompletedProcess(argv, 0, b"", b"")

    monkeypatch.setattr(
        AdapterSignature,
        "keygen_executable",
        staticmethod(lambda: adapter_signature.GIT_OPENSSH_KEYGEN),
    )
    monkeypatch.setattr(adapter_signature.subprocess, "run", fake_run)
    assert AdapterSignature.problem(b'{"ok":true}', b"SSHSIG") is None
    assert seen["argv"][0] == adapter_signature.GIT_OPENSSH_KEYGEN
    assert seen["input"] is None
    assert seen["stdin_bytes"] == b'{"ok":true}'


def test_each_key_is_allowed_to_sign_in_the_adapter_namespace_only():
    lines = AdapterSignature.allowed_signers().splitlines()
    assert lines
    for line in lines:
        assert line.startswith('ragon-adapter namespaces="ragon-adapter" ssh-')


# -- the command -------------------------------------------------------------------------------------


@pytest.mark.parametrize(
    "argv",
    [
        ["adapter", "list", "--bogus"],
        ["adapter", "install", "rust", "--yes"],
        ["adapter", "remove"],
        ["adapter", "verify", "a", "b"],
        ["adapter", "install", "rust", "extra"],
    ],
)
def test_every_adapter_subcommand_rejects_unknown_arguments(argv):
    with pytest.raises(SystemExit) as exit_info:
        DreamferenceCLIController.build_parser().parse_args(argv)
    assert exit_info.value.code == 2


def test_on_a_client_the_command_names_the_node(capsys):
    args = DreamferenceCLIController.build_parser().parse_args(["adapter", "list"])

    class Config:
        vllm_host = "http://node.local:8000"
        model = DEFAULT_MODEL_ALIAS

    assert AdapterCommand.run(args, Config()) == 1
    assert "installed on the node" in capsys.readouterr().out


@pytest.mark.xfail(strict=True, reason="bug #4208: unreadable installed set reported as empty")
@pytest.mark.parametrize("command", [["list"], ["verify"], ["remove", "rust"]])
def test_adapter_command_reports_an_unreadable_installed_set(monkeypatch, capsys, command):
    from dreamference.node.node_identity import NodeIdentity

    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: "test-node"))
    monkeypatch.setattr(AdapterVerifier, "served_base", classmethod(lambda cls, host, model: None))
    path = AdapterStore.path()
    path.parent.mkdir(parents=True, exist_ok=True)
    incomplete = b'{"adapters":'
    path.write_bytes(incomplete)

    with pytest.raises(SystemExit) as stopped:
        DreamferenceCLIController.run_cli(["adapter", *command])

    out = capsys.readouterr().out
    assert (stopped.value.code, "installed.json" in out, "could not be read" in out) == (
        1,
        True,
        True,
    )
    assert path.read_bytes() == incomplete


def test_adapter_list_on_a_node_prints_what_the_store_holds(tmp_path, monkeypatch, capsys):
    """`ragon-admin adapter list` on the node: through the real dispatch, from the node's home."""
    import uuid

    from dreamference.node.node_identity import NodeIdentity

    AdapterStore.put(
        {
            "name": "rust",
            "version": "1.0.0",
            "display_name": "Rust",
            "repo": ADAPTER_REPO,
            "commit": COMMIT,
            "rank": 16,
            "trust": "dreamference",
            "base_repo": BASE_REPO,
            "base_revision": BASE_REVISION,
        }
    )
    node = uuid.uuid4()
    identity = tmp_path / "node-id"
    identity.write_text(str(node), encoding="utf-8")
    monkeypatch.setattr(NodeIdentity, "path", classmethod(lambda cls: identity))
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: node))
    monkeypatch.setattr(
        AdapterVerifier,
        "served_base",
        classmethod(lambda cls, host, model: served(base_snapshot())),
    )
    with pytest.raises(SystemExit) as stopped:
        DreamferenceCLIController.run_cli(["adapter", "list"])
    assert stopped.value.code == 0
    out = capsys.readouterr().out
    assert f"Served base: {DEFAULT_MODEL_ALIAS} (server)" in out
    assert "rust 1.0.0  Rust" in out and ADAPTER_REPO in out
    assert "No adapters installed." not in out and "base mismatch" not in out


@pytest.mark.parametrize(
    ("argv", "env", "expected"),
    [
        ([], {"DREAMFERENCE_HF_TOKEN": "from-dreamference-env"}, "from-dreamference-env"),
        ([], {"HF_TOKEN": "from-hf-env", "DREAMFERENCE_HF_TOKEN": "x"}, "from-hf-env"),
        (["--hf-token", "from-flag"], {"HF_TOKEN": "from-hf-env"}, "from-flag"),
        ([], {}, "from-config-file"),
    ],
)
def test_install_takes_the_hub_token_in_the_model_downloads_order(
    tmp_path, monkeypatch, argv, env, expected
):
    from dreamference.config import DreamferenceConfig
    from dreamference.node.node_identity import NodeIdentity

    config_file = tmp_path / "dreamference.toml"
    config_file.write_text('hf_token = "from-config-file"\n', encoding="utf-8")
    monkeypatch.setenv("DREAMFERENCE_CONFIG_PATH", str(config_file))
    for name in ("HF_TOKEN", "DREAMFERENCE_HF_TOKEN"):
        monkeypatch.delenv(name, raising=False)
    for name, value in env.items():
        monkeypatch.setenv(name, value)
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: object()))
    monkeypatch.setattr(AdapterVerifier, "served_base", classmethod(lambda cls, host, model: None))
    tokens = []

    def install(cls, name, repo, base, confirm=None, token=None):
        tokens.append(token)
        raise ValueError("stopped by the test")

    monkeypatch.setattr(AdapterInstaller, "install", classmethod(install))
    args = DreamferenceCLIController.build_parser().parse_args(
        ["adapter", "install", "rust", *argv]
    )
    config = DreamferenceConfig(hf_token=getattr(args, "hf_token", None))
    assert AdapterCommand.run(args, config) == 1
    assert tokens == [expected]


# -- the copy to a paired node -----------------------------------------------------------------------


def adapter_tar(snapshot_root):
    stream = io.BytesIO()
    with tarfile.open(fileobj=stream, mode="w") as archive:
        archive.add(snapshot_root, arcname=snapshot_root.name)
    stream.seek(0)
    return stream


class Stdin:
    def __init__(self, stream):
        self.buffer = stream


def staged_repo(tmp_path, keys, **changes):
    folder = tmp_path / "sent" / "models--dreamference--ragon-rust"
    make_adapter(folder / "snapshots" / COMMIT, keys, **changes)
    return folder


def test_node_model_sync_unpack_rejects_malformed_stream(tmp_path):
    import io

    from dreamference.node.node_model_sync import NodeModelSync

    staging = tmp_path / "staging"
    staging.mkdir()
    malformed = io.BytesIO(b"this is not a tar archive at all")
    result = NodeModelSync._unpack(malformed, staging, set(), 100)
    assert result is not None
    assert "cut short or malformed" in result


def test_a_node_installs_a_signed_adapter_it_receives(tmp_path, keys, monkeypatch, roomy_disk):
    from dreamference.node.node_adapter_sync import NodeAdapterSync

    monkeypatch.setattr(
        AdapterVerifier, "served_base", classmethod(lambda cls, h, m: served(base_snapshot()))
    )
    monkeypatch.setattr("sys.stdin", Stdin(adapter_tar(staged_repo(tmp_path, keys))))
    assert NodeAdapterSync.receive(["rust", ADAPTER_REPO, COMMIT, "100000"]) == 0
    assert AdapterStore.get("rust")["trust"] == "dreamference"


def test_an_automatic_copy_leaves_an_adapter_of_the_same_name(
    tmp_path, keys, monkeypatch, capsys, roomy_disk
):
    """What `node check` sends to a new node ends in `keep`; `node sync-model` still replaces."""
    from dreamference.node.node_serve import NodeServe

    monkeypatch.setattr(AdapterVerifier, "served_base", classmethod(lambda cls, h, m: None))
    own = {"name": "rust", "trust": "third-party", "repo": "someone/rust"}
    AdapterStore.put(own)
    folder = staged_repo(tmp_path, keys)
    request = f"adapter-receive rust {ADAPTER_REPO} {COMMIT} 100000"
    stream = adapter_tar(folder)
    monkeypatch.setattr("sys.stdin", Stdin(stream))
    assert NodeServe.serve(f"{request} keep") == 0
    assert AdapterStore.get("rust") == own and '"kept": true' in capsys.readouterr().out
    assert stream.read() == b"", "the sender's tar must not fail"
    assert not (ModelDownloader.get_hf_cache_dir() / folder.name).exists()
    # Installed while the copy was checked.
    AdapterStore.drop("rust")
    monkeypatch.setattr("sys.stdin", Stdin(adapter_tar(folder)))
    entry = AdapterInstaller.entry
    monkeypatch.setattr(
        AdapterInstaller,
        "entry",
        classmethod(lambda cls, *a, **k: AdapterStore.put(own) and entry(*a, **k)),
    )
    assert NodeServe.serve(f"{request} keep") == 0
    assert AdapterStore.get("rust") == own
    assert NodeServe.serve(f"{request} other") == 2
    monkeypatch.setattr("sys.stdin", Stdin(adapter_tar(folder)))
    assert NodeServe.serve(request) == 0
    assert AdapterStore.get("rust")["trust"] == "dreamference"


def test_a_node_refuses_a_tampered_or_unsigned_adapter_and_adds_nothing(
    tmp_path, keys, monkeypatch, roomy_disk
):
    from dreamference.node.node_adapter_sync import NodeAdapterSync

    folder = staged_repo(tmp_path, keys, key="stranger")
    monkeypatch.setattr("sys.stdin", Stdin(adapter_tar(folder)))
    assert NodeAdapterSync.receive(["rust", ADAPTER_REPO, COMMIT, "100"]) == 1
    assert AdapterStore.entries() == {}
    assert not (ModelDownloader.get_hf_cache_dir() / folder.name).exists()
    assert NodeAdapterSync.receive(["../x", ADAPTER_REPO, COMMIT, "100"]) == 2


def test_a_node_serving_another_base_keeps_the_adapter_as_a_base_mismatch(
    tmp_path, keys, monkeypatch, capsys, roomy_disk
):
    from dreamference.node.node_adapter_sync import NodeAdapterSync

    monkeypatch.setattr(AdapterVerifier, "served_base", classmethod(lambda cls, h, m: None))
    monkeypatch.setattr("sys.stdin", Stdin(adapter_tar(staged_repo(tmp_path, keys))))
    assert NodeAdapterSync.receive(["rust", ADAPTER_REPO, COMMIT, "100000"]) == 0
    assert "base mismatch" in capsys.readouterr().out


def test_the_sender_copies_signed_adapters_of_the_model_only(monkeypatch):
    from dreamference.node.node_adapter_sync import NodeAdapterSync

    for name, trust, base in (
        ("rust", "dreamference", BASE_REPO),
        ("evil", "third-party", BASE_REPO),
        ("other", "dreamference", "minima-ai/mnma_qwen3.8_27b_nvfp4"),
    ):
        AdapterStore.put(
            {"name": name, "trust": trust, "base_repo": base, "repo": f"x/{name}", "commit": COMMIT}
        )
    assert [e["name"] for e in NodeAdapterSync.signed_for(DEFAULT_MODEL_ALIAS)] == ["rust"]
    sent = []

    class Process:
        returncode = 0
        stdout = None

        def __init__(self, command, **kwargs):
            sent.append(command)

        def wait(self):
            return 0

    monkeypatch.setattr("dreamference.node.node_adapter_sync.subprocess.Popen", Process)
    monkeypatch.setattr(
        "dreamference.node.node_pairing.NodePairing.ssh_command",
        classmethod(lambda cls, record, request: ["ssh", "node", request]),
    )
    code, lines = NodeAdapterSync.send({"name": "second"}, DEFAULT_MODEL_ALIAS)
    assert code == 0 and len(lines) == 1
    assert [c[-1] for c in sent if c[0] == "ssh"] == [f"adapter-receive rust x/rust {COMMIT} 0"]
    NodeAdapterSync.send({"name": "second"}, DEFAULT_MODEL_ALIAS, keep=True)
    assert sent[-1][-1] == f"adapter-receive rust x/rust {COMMIT} 0 keep"
    assert NodeAdapterSync.after(1, "second", DEFAULT_MODEL_ALIAS, None) == (1, [])


def test_an_adapter_a_node_received_is_the_one_its_engine_is_started_for(
    tmp_path, keys, monkeypatch, roomy_disk
):
    from dreamference.node.node_adapter_sync import NodeAdapterSync
    from dreamference.vllm_server.adapter_serving import AdapterServing

    monkeypatch.setattr(
        AdapterVerifier, "served_base", classmethod(lambda cls, h, m: served(base_snapshot()))
    )
    monkeypatch.setattr("sys.stdin", Stdin(adapter_tar(staged_repo(tmp_path, keys))))
    assert NodeAdapterSync.receive(["rust", ADAPTER_REPO, COMMIT, "100000"]) == 0
    monkeypatch.setattr(
        ModelMatrixRegistry,
        "engine_has_feature",
        classmethod(lambda cls, key, engine, feature: feature == "lora-adapters"),
    )
    assert [a["name"] for a in AdapterServing.launch_adapters(DEFAULT_MODEL_ALIAS)] == ["rust"]
    assert (
        DreamferenceCLIController._engine_for_adapters(DEFAULT_MODEL_ALIAS, None, from_flag=False)
        is None
    )


def test_a_node_refuses_an_adapter_whose_file_changed_in_transit_and_cleans_up(
    tmp_path, keys, monkeypatch, roomy_disk
):
    from dreamference.node.node_adapter_sync import NodeAdapterSync

    folder = staged_repo(tmp_path, keys)
    # The weights by name: directory order differs between file systems, and a changed manifest or
    # config is a different path.
    monkeypatch.setattr(AdapterVerifier, "served_base", classmethod(lambda cls, h, m: None))
    weights = folder / "snapshots" / COMMIT / "adapter_model.safetensors"
    weights.write_bytes(weights.read_bytes() + b"x")
    monkeypatch.setattr("sys.stdin", Stdin(adapter_tar(folder)))
    assert NodeAdapterSync.receive(["rust", ADAPTER_REPO, COMMIT, "100000"]) != 0
    assert AdapterStore.entries() == {}
    hub = ModelDownloader.get_hf_cache_dir()
    assert not (hub / folder.name).exists()
    assert not list(hub.glob(".ragon-adapter-sync-*"))


def test_the_sender_reports_an_adapter_the_node_refused(monkeypatch):
    from dreamference.node.node_adapter_sync import NodeAdapterSync

    AdapterStore.put(
        {
            "name": "rust",
            "trust": "dreamference",
            "base_repo": BASE_REPO,
            "repo": "x/rust",
            "commit": COMMIT,
        }
    )

    class Process:
        returncode = 1
        stdout = None

        def __init__(self, command, **kwargs):
            pass

        def wait(self):
            return 1

    monkeypatch.setattr("dreamference.node.node_adapter_sync.subprocess.Popen", Process)
    monkeypatch.setattr(
        "dreamference.node.node_pairing.NodePairing.ssh_command",
        classmethod(lambda cls, record, request: ["ssh", "node", request]),
    )
    code, lines = NodeAdapterSync.send({"name": "second"}, DEFAULT_MODEL_ALIAS)
    assert code == 1 and any("did not reach" in line for line in lines)


def test_an_installed_set_that_cannot_be_read_is_not_replaced_by_one_entry():
    # Read as empty, the file used to be rewritten with the new entry alone: every adapter installed
    # before it was forgotten (and its snapshot left behind, unremovable by `adapter remove`).
    path = AdapterStore.path()
    path.parent.mkdir(parents=True, exist_ok=True)
    text = '{"schema": 1, "adapters": {"rust": {"name": "rust"}},\n'
    path.write_text(text, encoding="utf-8")
    with pytest.raises(ValueError, match=r"installed\.json"):
        AdapterStore.put({"name": "go", "repo": "x/go", "commit": COMMIT})
    with pytest.raises(ValueError, match=r"installed\.json"):
        AdapterStore.drop("rust")
    assert path.read_text(encoding="utf-8") == text
    assert AdapterStore.entries() == {}


def test_an_entry_that_cannot_be_written_leaves_the_installed_set_and_no_staging_file():
    AdapterStore.put({"name": "rust", "repo": "x/rust", "commit": COMMIT})
    before = AdapterStore.path().read_text(encoding="utf-8")
    with pytest.raises(TypeError):
        AdapterStore.put({"name": "go", "repo": object()})
    assert AdapterStore.path().read_text(encoding="utf-8") == before
    assert sorted(
        p.name for p in AdapterStore.folder().iterdir() if not p.name.endswith(".lock")
    ) == ["installed.json"]


def test_two_concurrent_changes_to_the_installed_set_both_land(monkeypatch):
    # `ragon-admin adapter install` and a node's adapter sync both read, change and rewrite the
    # file; unlocked, the one that wrote last dropped the other's entry.
    import threading
    import time

    write = AdapterStore._write.__func__
    first_reached, go = threading.Event(), threading.Event()

    def held_write(cls, entries):
        if not first_reached.is_set():
            first_reached.set()
            go.wait(5)
        write(cls, entries)

    monkeypatch.setattr(AdapterStore, "_write", classmethod(held_write))
    first = threading.Thread(target=AdapterStore.put, args=({"name": "rust", "commit": COMMIT},))
    first.start()
    assert first_reached.wait(5)
    second = threading.Thread(target=AdapterStore.put, args=({"name": "go", "commit": COMMIT},))
    second.start()
    time.sleep(0.3)
    go.set()
    first.join(5)
    second.join(5)
    assert sorted(AdapterStore.entries()) == ["go", "rust"]


@pytest.mark.parametrize("header", [[], ["q_proj"], "text", 7, None])
def test_a_safetensors_header_that_is_not_an_object_is_refused_as_not_safetensors(tmp_path, header):
    text = json.dumps(header).encode()
    weights = tmp_path / "adapter_model.safetensors"
    weights.write_bytes(struct.pack("<Q", len(text)) + text)
    with pytest.raises(ValueError, match="is not a safetensors file"):
        AdapterVerifier.check_tensors(weights, {"q_proj"})


def test_an_install_by_repository_checks_the_disk_before_fetching(keys, remote, monkeypatch):
    import types

    source, fetched = remote
    make_adapter(source, keys)
    monkeypatch.setattr(
        "dreamference.hardware.adapter_installer.shutil.disk_usage",
        lambda path: types.SimpleNamespace(total=4 << 40, used=4 << 40, free=1 << 30),
    )
    with pytest.raises(ValueError, match=r"the disk has 1\.0 GiB free"):
        AdapterInstaller.install(None, f"{ADAPTER_REPO}@{COMMIT}", served(base_snapshot()))
    assert fetched == []
    assert AdapterStore.entries() == {}


def test_the_third_party_confirmation_needs_a_terminal(monkeypatch, capsys):
    # The name was read from stdin wherever it came from, so `printf 'rust\n' | ragon-admin adapter
    # install --third-party …` installed an unsigned adapter with nobody at the terminal.
    import io

    from dreamference.cli.adapter_command import AdapterCommand
    from dreamference.hardware.adapter_manifest import AdapterManifest

    manifest = AdapterManifest(
        name="rust",
        display_name="Rust",
        version="1",
        description="d",
        base_repo=BASE_REPO,
        base_revision="r",
        base_digest="d",
        rank=8,
        target_modules=("q_proj",),
    )
    piped = io.StringIO("rust\n")
    monkeypatch.setattr("sys.stdin", piped)
    assert AdapterCommand._confirm(manifest) is False
    assert piped.read() == "rust\n", "nothing was read"
    assert "terminal" in capsys.readouterr().out

    class Terminal(io.StringIO):
        def isatty(self):
            return True

    monkeypatch.setattr("sys.stdin", Terminal("rust\n"))
    assert AdapterCommand._confirm(manifest) is True


# -- the command's refusals and exit codes ----------------------------------------------------------


@pytest.mark.parametrize(
    ("name", "repo", "third_party"),
    [
        ("rust", "org/repo@abc", False),
        (None, None, False),
        ("rust", None, True),
    ],
    ids=["name-and-repo", "neither", "third-party-from-the-catalogue"],
)
def test_an_install_it_cannot_read_is_a_usage_error_with_nothing_fetched(
    monkeypatch, name, repo, third_party
):
    import argparse

    monkeypatch.setattr(
        AdapterInstaller,
        "install",
        classmethod(lambda cls, *a, **k: pytest.fail("nothing fetched")),
    )
    args = argparse.Namespace(name=name, repo=repo, third_party=third_party)
    assert AdapterCommand._install(args, None, object()) == 2


def test_removing_an_adapter_that_is_not_installed_fails_and_withdraws_nothing(monkeypatch, capsys):
    import argparse

    from dreamference.vllm_server.adapter_serving import AdapterServing

    monkeypatch.setattr(AdapterInstaller, "remove", classmethod(lambda cls, name: False))
    monkeypatch.setattr(
        AdapterServing,
        "withdraw",
        classmethod(lambda cls, name: pytest.fail("nothing to withdraw")),
    )
    assert AdapterCommand._remove(argparse.Namespace(name="rust"), None) == 1
    assert "No adapter named rust" in capsys.readouterr().out


def test_verify_fails_when_any_adapter_fails_and_for_a_name_not_installed(monkeypatch):
    import argparse

    entries = {"go": {"name": "go"}, "rust": {"name": "rust"}}
    monkeypatch.setattr(AdapterStore, "entries", classmethod(lambda cls: dict(entries)))
    checked = []

    def verify(cls, entry, base):
        checked.append(entry["name"])
        return "signature does not match" if entry["name"] == "rust" else None

    monkeypatch.setattr(AdapterInstaller, "verify", classmethod(verify))
    assert AdapterCommand._verify(argparse.Namespace(name=None), None) == 1
    assert checked == ["go", "rust"], "one failure does not stop the others' check"
    assert AdapterCommand._verify(argparse.Namespace(name="go"), None) == 0
    checked.clear()
    assert AdapterCommand._verify(argparse.Namespace(name="java"), None) == 1
    assert checked == []
    entries.clear()
    assert AdapterCommand._verify(argparse.Namespace(name=None), None) == 0


def test_a_terminal_that_closes_at_the_confirmation_installs_nothing(monkeypatch):
    from dreamference.hardware.adapter_manifest import AdapterManifest

    manifest = AdapterManifest(
        name="rust",
        display_name="Rust",
        version="1",
        description="d",
        base_repo=BASE_REPO,
        base_revision="r",
        base_digest="d",
        rank=8,
        target_modules=("q_proj",),
    )

    class ClosedTerminal(io.StringIO):
        def isatty(self):
            return True

    monkeypatch.setattr("sys.stdin", ClosedTerminal(""))
    assert AdapterCommand._confirm(manifest) is False


def test_list_marks_an_adapter_for_another_base_as_a_mismatch(monkeypatch, capsys):
    import argparse

    from dreamference.hardware.adapter_store import TRUST_THIRD_PARTY

    entries = {
        "go": {"name": "go", "base_repo": BASE_REPO, "base_revision": "r1"},
        "rust": {
            "name": "rust",
            "base_repo": BASE_REPO,
            "base_revision": "r0",
            "trust": TRUST_THIRD_PARTY,
        },
    }
    monkeypatch.setattr(AdapterStore, "entries", classmethod(lambda cls: entries))
    monkeypatch.setattr(
        AdapterCatalog, "available", classmethod(lambda cls: pytest.fail("not asked"))
    )
    base = {"repo": BASE_REPO, "revision": "r1", "key": "k", "source": "node"}
    listed = AdapterCommand._list(argparse.Namespace(available=False, json=True), base)
    assert listed == 0
    rows = {
        row["name"]: row["base_matches"] for row in json.loads(capsys.readouterr().out)["installed"]
    }
    assert rows == {"go": True, "rust": False}
    # Without a served base nothing matches, and the text says so for each row.
    assert AdapterCommand._list(argparse.Namespace(available=False, json=False), None) == 0
    out = capsys.readouterr().out
    assert "no model of the matrix" in out
    assert out.count("base mismatch") == 2 and "third-party" in out


def test_adapter_command_list_reports_no_adapters_when_the_store_is_empty(monkeypatch, capsys):
    import argparse

    monkeypatch.setattr(AdapterStore, "entries", classmethod(lambda cls: {}))
    monkeypatch.setattr(
        AdapterCatalog, "available", classmethod(lambda cls: pytest.fail("not asked"))
    )
    assert AdapterCommand._list(argparse.Namespace(available=False, json=False), None) == 0
    out = capsys.readouterr().out
    assert "no model of the matrix" in out
    assert "No adapters installed." in out
    assert "Catalogued" not in out


def test_adapter_command_list_shows_the_catalogue_flagged_against_the_store(monkeypatch, capsys):
    import argparse

    monkeypatch.setattr(AdapterStore, "entries", classmethod(lambda cls: {"go": {"name": "go"}}))
    monkeypatch.setattr(
        AdapterCatalog,
        "available",
        classmethod(
            lambda cls: [
                {
                    "name": "go",
                    "version": "1.0.0",
                    "display_name": "Go",
                    "base_alias": DEFAULT_MODEL_ALIAS,
                },
                {
                    "name": "rust",
                    "version": "2.0.0",
                    "display_name": "Rust",
                    "base_alias": DEFAULT_MODEL_ALIAS,
                },
            ]
        ),
    )
    base = {"key": DEFAULT_MODEL_ALIAS, "source": "node", "repo": BASE_REPO, "revision": "r1"}
    assert AdapterCommand._list(argparse.Namespace(available=True, json=False), base) == 0
    out = capsys.readouterr().out
    assert f"Served base: {DEFAULT_MODEL_ALIAS} (node)" in out
    assert "Catalogued in this release:" in out
    installed = [line for line in out.splitlines() if line.startswith("  go ") and "for" in line]
    not_installed = [
        line for line in out.splitlines() if line.startswith("  rust ") and "for" in line
    ]
    assert len(installed) == 1 and "installed" in installed[0]
    assert len(not_installed) == 1 and "not installed" in not_installed[0]
    assert "No adapters installed." not in out


def test_adapter_command_list_says_no_adapters_are_catalogued_yet(monkeypatch, capsys):
    import argparse

    monkeypatch.setattr(AdapterStore, "entries", classmethod(lambda cls: {}))
    monkeypatch.setattr(AdapterCatalog, "available", classmethod(lambda cls: []))
    assert AdapterCommand._list(argparse.Namespace(available=True, json=False), None) == 0
    out = capsys.readouterr().out
    assert "No adapters installed." in out
    assert "This release catalogues no adapters yet." in out


def test_a_flipped_byte_in_an_installed_snapshot_fails_adapter_verify_with_the_file_named(
    keys, remote, catalogued, tmp_path, monkeypatch, capsys
):
    """`ragon-admin adapter verify` on the node: a byte flipped after the install exits 1 and names the file."""
    import uuid

    from dreamference.node.node_identity import NodeIdentity

    source, _ = remote
    catalogued(make_adapter(source, keys))
    entry = AdapterInstaller.install("rust", None, served(base_snapshot()))
    weights = AdapterInstaller.folder_of(entry) / "adapter_model.safetensors"
    weights.write_bytes(bytes(b ^ (i == 0) for i, b in enumerate(weights.read_bytes())))
    node = uuid.uuid4()
    identity = tmp_path / "node-id"
    identity.write_text(str(node), encoding="utf-8")
    monkeypatch.setattr(NodeIdentity, "path", classmethod(lambda cls: identity))
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: node))
    monkeypatch.setattr(
        AdapterVerifier,
        "served_base",
        classmethod(lambda cls, host, model: served(base_snapshot())),
    )
    with pytest.raises(SystemExit) as stopped:
        DreamferenceCLIController.run_cli(["adapter", "verify"])
    assert stopped.value.code == 1
    out = capsys.readouterr().out
    assert "rust" in out and "adapter_model.safetensors" in out


# -- the command: `ragon-admin adapter install`, the consent and the exit code (#3149) -----------------


class _Typed(io.StringIO):
    """What a person types at a terminal."""

    def isatty(self):
        return True


def test_the_command_installs_a_third_party_adapter_only_once_its_name_is_typed(
    keys, tmp_path, monkeypatch, capsys
):
    source = tmp_path / "remote"
    make_adapter(source, keys, key="stranger")
    base_snapshot()
    asked = []

    def snapshot_download(repo_id, revision, allow_patterns, token):
        asked.append((repo_id, revision, list(allow_patterns), token))
        folder = ModelDownloader.get_hf_cache_dir() / f"models--{repo_id.replace('/', '--')}"
        snapshot = folder / "snapshots" / revision
        snapshot.mkdir(parents=True, exist_ok=True)
        for name in allow_patterns:
            shutil.copyfile(source / name, snapshot / name)
        return str(snapshot)

    # The Hugging Face library is the outside service; the installer's own fetch is real.
    monkeypatch.setitem(
        sys.modules, "huggingface_hub", types.SimpleNamespace(snapshot_download=snapshot_download)
    )
    monkeypatch.setenv("HF_TOKEN", "hub-token")
    # Nothing answers there, so the base is the configured model's.
    monkeypatch.setenv("DREAMFERENCE_VLLM_HOST", "http://127.0.0.1:9/v1")
    identity = Path.home() / ".config" / "dreamference" / "node-id"
    identity.parent.mkdir(parents=True, exist_ok=True)
    identity.write_text("12345678-1234-1234-1234-123456789abc\n", encoding="utf-8")
    argv = ["adapter", "install", "--repo", f"{ADAPTER_REPO}@{COMMIT}", "--third-party"]

    def run(typed):
        monkeypatch.setattr(sys, "stdin", _Typed(typed))
        with pytest.raises(SystemExit) as ended:
            DreamferenceCLIController.run_cli(argv)
        return ended.value.code, capsys.readouterr().out

    code, out = run("no\n")
    assert code == 1 and "not confirmed" in out and "Nothing was installed" in out, out
    assert AdapterStore.entries() == {}
    # Refused before the weights: only the manifest and its signature were asked for.
    assert [files for _, _, files, _ in asked] == [["manifest.json", "manifest.json.sig"]]

    code, out = run("rust\n")
    assert code == 0 and "as `rust` (third-party)" in out, out
    assert AdapterStore.entries()["rust"]["trust"] == "third-party"
    assert {(repo, commit, token) for repo, commit, _, token in asked} == {
        (ADAPTER_REPO, COMMIT, "hub-token")
    }
    weights = (
        ModelDownloader.get_hf_cache_dir()
        / "models--dreamference--ragon-rust"
        / "snapshots"
        / COMMIT
        / "adapter_model.safetensors"
    )
    assert weights.read_bytes() == (source / "adapter_model.safetensors").read_bytes()


# -- the check at a start, in a process that has checked before ----------------------------------------


@pytest.fixture
def second_start(monkeypatch, keys, remote):
    """An installed signed adapter that this process has checked and served once."""
    from test_adapter_serving import given, quiet_server

    from dreamference.vllm_server.adapter_serving import AdapterServing
    from dreamference.vllm_server.sglang_runtime_patcher import SGLangRuntimePatcher
    from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

    monkeypatch.setattr(VLLMServerManager, "is_docker_available", lambda self: True)
    monkeypatch.setattr(SGLangRuntimePatcher, "mount_args", classmethod(lambda _cls, _patches: []))
    AdapterServing.checked.clear()
    source, _ = remote
    make_adapter(source, keys)
    entry = AdapterInstaller.install(None, f"{ADAPTER_REPO}@{COMMIT}", served(base_snapshot()))
    engines, real = {}, subprocess.run
    mgr, _gates = quiet_server(monkeypatch, engines)
    docker = subprocess.run

    def run(command, *args, **kwargs):
        """The stand-in is docker's alone: a signature is checked by the real ssh-keygen."""
        return (docker if command[0] == "docker" else real)(command, *args, **kwargs)

    monkeypatch.setattr(subprocess, "run", run)

    def start(engine):
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, engine=engine, background=False)
        (command,) = engines.values()
        return sorted(given(command))

    return start, entry


def deny(monkeypatch, path):
    """Has every read of one file refused; its size and times are as they were."""
    for name in ("open", "read_bytes"):
        real = getattr(Path, name)

        def refused(this, *args, real=real, **kwargs):
            if this == path:
                raise PermissionError(13, "Permission denied", str(this))
            return real(this, *args, **kwargs)

        monkeypatch.setattr(Path, name, refused)


@pytest.mark.usefixtures("airgap_off")
@pytest.mark.parametrize("engine", ["ragon", "sglang"])
@pytest.mark.parametrize(
    "file",
    ["manifest.json", "manifest.json.sig", "adapter_model.safetensors", "adapter_config.json"],
)
@pytest.mark.parametrize("how", ["denied", "gone", "changed"])
def test_a_later_start_checks_what_is_there_then(
    monkeypatch, capsys, second_start, engine, file, how
):
    if os.name == "nt" and engine == "ragon":
        pytest.skip("it needs the right to make symbolic links")
    start, entry = second_start
    assert start(engine) == ["rust"]
    path = AdapterInstaller.folder_of(entry) / file
    before, times = path.read_bytes(), path.stat()
    with monkeypatch.context() as patch:
        if how == "denied":
            deny(patch, path)
        elif how == "gone":
            path.unlink()
        else:
            middle = len(before) // 2
            other = b"A" if before[middle : middle + 1] != b"A" else b"B"
            path.write_bytes(before[:middle] + other + before[middle + 1 :])
            os.utime(path, ns=(times.st_atime_ns, times.st_mtime_ns))
        capsys.readouterr()
        assert start(engine) == []
        assert "rust is not served" in capsys.readouterr().out.replace("\n", "")
    path.write_bytes(before)
    assert start(engine) == ["rust"], "a refusal outlived its cause"


@pytest.mark.usefixtures("airgap_off")
def test_a_later_start_holds_an_adapter_to_the_trust_its_entry_has_then(second_start):
    start, entry = second_start
    AdapterStore.put({**entry, "trust": "third-party"})
    signature = AdapterInstaller.folder_of(entry) / "manifest.json.sig"
    signature.write_bytes(b"not one")
    assert start("sglang") == ["rust"]
    AdapterStore.put(entry)
    assert start("sglang") == []


@pytest.mark.usefixtures("airgap_off")
def test_a_file_that_changes_while_it_is_checked_is_not_served(monkeypatch, second_start):
    start, entry = second_start
    weights = AdapterInstaller.folder_of(entry) / "adapter_model.safetensors"
    real = AdapterInstaller.verify

    def verify(_cls, *args):
        answer = real(*args)
        weights.write_bytes(b"another")
        return answer

    with monkeypatch.context() as patch:
        patch.setattr(AdapterInstaller, "verify", classmethod(verify))
        assert start("sglang") == []
    assert start("sglang") == []
