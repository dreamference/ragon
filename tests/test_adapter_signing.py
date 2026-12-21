"""The adapter signing job (specs/DREAMFERENCE_RAGON_ADAPTERS.md §5.1, §16 "Signing job").

The workflow's `run:` blocks pass `bash -n`, its shape is asserted, and the Find, Check, Sign and
Publish blocks are executed under bash against a stand-in hub (see "The workflow, run"). The
signer script runs against a stand-in for Hugging Face built from fixture bytes (no request leaves
the machine), and signs with session keys from ssh-keygen, never the release key.
"""

import ast
import base64
import copy
import hashlib
import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
import threading
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from dataclasses import dataclass, field
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from types import ModuleType
from typing import Any
from urllib.parse import urlsplit

import pytest
import yaml

from dreamference.hardware.adapter_base_digest import AdapterBaseDigest
from dreamference.hardware.adapter_signature import RELEASE_KEYS, AdapterSignature
from dreamference.hardware.model_matrix_registry import DEFAULT_MODEL_ALIAS, ModelMatrixRegistry

ROOT = Path(__file__).resolve().parent.parent
WORKFLOW = ROOT / ".github" / "workflows" / "adapter-sign.yml"
RELEASE_WORKFLOW = ROOT / ".github" / "workflows" / "release.yml"
SCRIPT = ROOT / "scripts" / "adapters" / "sign_manifest.py"

RECIPE = ModelMatrixRegistry.get_launch_overrides(DEFAULT_MODEL_ALIAS)
BASE_REPO = ModelMatrixRegistry.resolve_hf_repo(DEFAULT_MODEL_ALIAS)
BASE_REVISION = str(RECIPE["revision"])
DRAFTER_REPO = str(RECIPE["speculative_config"]["model"])
DRAFTER_REVISION = str(RECIPE["speculative_config"]["revision"])
ADAPTER_REPO = "dreamference/ragon-rust"
COMMIT = "1" * 40
PUBLISHED = "c" * 40

# name -> (content, kept in LFS)
BASE_FILES = {
    "model-00001-of-00002.safetensors": (b"base weights one", True),
    "model-00002-of-00002.safetensors": (b"base weights two", True),
    "config.json": (b'{"architectures": ["Qwen3_5ForConditionalGeneration"]}', False),
    "tokenizer.json": (b'{"model": "a large tokenizer"}', True),
    "tokenizer_config.json": (b'{"bos_token": null}', False),
    "chat_template.jinja": (b"{% for m in messages %}{{ m.content }}{% endfor %}", False),
    "README.md": (b"not covered by the digest", False),
}
DRAFTER_FILES = {
    "model.safetensors": (b"drafter weights", True),
    "config.json": (b'{"architectures": ["DFlashDraftModel"]}', False),
}
ADAPTER_FILES = {
    "adapter_model.safetensors": (b"adapter A and B", True),
    "adapter_config.json": (b'{"r": 16, "lora_alpha": 32}', False),
    "drafter/adapter_model.safetensors": (b"drafter adapter", True),
    "drafter/adapter_config.json": (b'{"r": 8}', False),
    "README.md": (b"the model card", False),
}


def load_script() -> ModuleType:
    spec = importlib.util.spec_from_file_location("sign_manifest", SCRIPT)
    assert spec is not None
    assert spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


signer = load_script()


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def git_blob(data: bytes) -> str:
    return hashlib.sha1(b"blob %d\0" % len(data) + data, usedforsecurity=False).hexdigest()


class FakeHub:
    """Hugging Face from fixture bytes: metadata as model_info records it, downloads, uploads."""

    def __init__(self) -> None:
        self.repos: dict[tuple[str, str], dict[str, tuple[bytes, bool]]] = {
            (BASE_REPO, BASE_REVISION): dict(BASE_FILES),
            (DRAFTER_REPO, DRAFTER_REVISION): dict(DRAFTER_FILES),
            (ADAPTER_REPO, COMMIT): dict(ADAPTER_FILES),
        }
        # What a download returns instead of the recorded content, to stand in for tampering.
        self.served: dict[tuple[str, str], bytes] = {}
        self.uploads: list[tuple[str, str, dict[str, bytes], str]] = []
        self.listed: list[tuple[str, str]] = []

    def files(self, repo: str, revision: str) -> dict[str, object]:
        self.listed.append((repo, revision))
        listing = self.repos[(repo, revision)]
        return {
            path: signer.RemoteFile(
                path=path,
                size=len(data),
                sha256=sha256(data) if lfs else None,
                blob_id=git_blob(data),
            )
            for path, (data, lfs) in listing.items()
        }

    def download(self, repo: str, revision: str, path: str, folder: Path) -> Path:
        data = self.served.get((repo, path), self.repos[(repo, revision)][path][0])
        target = folder / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(data)
        return target

    def upload(self, repo: str, parent: str, files: dict[str, bytes], message: str) -> str:
        self.uploads.append((repo, parent, files, message))
        return PUBLISHED


def snapshot_digest(tmp_path: Path, files: dict[str, tuple[bytes, bool]]) -> str:
    """The digest `ragon-admin` takes from a downloaded snapshot of the same files."""
    cache = tmp_path / "hub-cache"
    blobs, snapshot = cache / "blobs", cache / "snapshots" / "rev"
    blobs.mkdir(parents=True, exist_ok=True)
    shutil.rmtree(snapshot, ignore_errors=True)
    snapshot.mkdir(parents=True)
    for path, (data, lfs) in files.items():
        blob = blobs / (sha256(data) if lfs else git_blob(data))
        blob.write_bytes(data)
        link = snapshot / path
        link.parent.mkdir(parents=True, exist_ok=True)
        link.symlink_to(Path("../..") / "blobs" / blob.name)
    return AdapterBaseDigest.compute(snapshot)


def drafter_digest(tmp_path: Path) -> str:
    """The drafter base's digest: from its release pins when Ragon hosts it, from its Hub files otherwise."""
    source = ModelMatrixRegistry.get_release_source(DRAFTER_REPO)
    if source is None:
        return snapshot_digest(tmp_path, DRAFTER_FILES)
    # As ReleaseAssetDownloader lays the snapshot out: each file a link to the blob its pin names.
    snapshot = tmp_path / "release-snapshot"
    shutil.rmtree(snapshot, ignore_errors=True)
    snapshot.mkdir()
    for name, pin in source["files"].items():
        (snapshot / name).symlink_to(Path("../..") / "blobs" / pin["sha256"])
    return AdapterBaseDigest.compute(snapshot)


@pytest.fixture(scope="module")
def keys(tmp_path_factory: pytest.TempPathFactory) -> dict[str, Path]:
    """Two session keys: one standing in for the release key, one for a stranger's."""
    folder = tmp_path_factory.mktemp("keys")
    made = {}
    for name in ("release", "stranger"):
        subprocess.run(
            ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", name, "-f", str(folder / name)],
            check=True,
        )
        made[name] = folder / name
    trusted = folder / "release-signing.pub"
    trusted.write_text(
        "# The key list, as ragon-rs/release-signing.pub is written.\n"
        + made["release"].with_suffix(".pub").read_text()
    )
    made["trusted"] = trusted
    return made


@pytest.fixture(autouse=True)
def offline(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("HF_HUB_OFFLINE", "1")
    monkeypatch.delenv("HF_ADAPTER_TOKEN", raising=False)
    monkeypatch.delenv("GITHUB_ACTIONS", raising=False)


@pytest.fixture
def hub(monkeypatch: pytest.MonkeyPatch) -> FakeHub:
    fake = FakeHub()
    monkeypatch.setattr(signer, "HubClient", lambda token=None: fake)
    return fake


def write_manifest(tmp_path: Path, **changes: object) -> Path:
    """`adapters/rust/1.0.0/manifest.json` and `source.json`, correct unless changed."""
    record: dict[str, object] = {
        "schema": 1,
        "name": "rust",
        "display_name": "Rust",
        "version": "1.0.0",
        "description": "Rust specialist.",
        "base": {
            "registry_alias": DEFAULT_MODEL_ALIAS,
            "repo": BASE_REPO,
            "revision": BASE_REVISION,
            "digest": snapshot_digest(tmp_path, BASE_FILES),
        },
        "drafter_base": {
            "repo": DRAFTER_REPO,
            "revision": DRAFTER_REVISION,
            "digest": drafter_digest(tmp_path),
        },
        "lora": {"rank": 16, "alpha": 32, "target_modules": ["q_proj", "v_proj"]},
        "drafter_adapter": {
            "rank": 8,
            "target_modules": ["q_proj"],
            "files": {
                path: f"sha256:{sha256(ADAPTER_FILES[path][0])}"
                for path in ("drafter/adapter_model.safetensors", "drafter/adapter_config.json")
            },
        },
        "files": {
            path: f"sha256:{sha256(ADAPTER_FILES[path][0])}"
            for path in ("adapter_model.safetensors", "adapter_config.json")
        },
        "licence": {"spdx": "Apache-2.0", "base_licence": "Apache-2.0", "training_data": "x"},
        "signer": "ragon-release-2026-11",
    }
    source: dict[str, object] = {"repo": ADAPTER_REPO, "commit": COMMIT}
    for key, value in changes.items():
        if key == "source":
            source = value  # type: ignore[assignment]
        elif value is None:
            record.pop(key, None)
        else:
            record[key] = value
    folder = tmp_path / "adapters" / "rust" / "1.0.0"
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "source.json").write_text(json.dumps(source))
    manifest = folder / "manifest.json"
    manifest.write_text(json.dumps(record, indent=2) + "\n")
    return manifest


def ssh_sign(
    keys: dict[str, Path], data: bytes, key: str = "release", namespace: str = "ragon-adapter"
) -> Path:
    folder = keys[key].parent / "made"
    folder.mkdir(exist_ok=True)
    message = folder / "manifest.json"
    message.write_bytes(data)
    Path(f"{message}.sig").unlink(missing_ok=True)
    subprocess.run(
        ["ssh-keygen", "-q", "-Y", "sign", "-f", str(keys[key]), "-n", namespace, str(message)],
        check=True,
        capture_output=True,
    )
    return Path(f"{message}.sig")


def publish(manifest: Path, signature: Path, keys: dict[str, Path], tmp_path: Path) -> int:
    return int(
        signer.main(
            [
                "publish",
                str(manifest),
                "--signature",
                str(signature),
                "--trusted-keys",
                str(keys["trusted"]),
                "--entry-out",
                str(tmp_path / "entry.json"),
            ]
        )
    )


def sign(manifest: Path, key: Path, keys: dict[str, Path], out: Path) -> int:
    return int(
        signer.main(
            [
                "sign",
                str(manifest),
                "--key",
                str(key),
                "--out",
                str(out),
                "--trusted-keys",
                str(keys["trusted"]),
            ]
        )
    )


# The workflow


def workflow() -> dict[object, object]:
    data = yaml.safe_load(WORKFLOW.read_text())
    assert isinstance(data, dict)
    return data


def steps() -> list[dict[str, object]]:
    jobs = workflow()["jobs"]
    assert isinstance(jobs, dict)
    assert list(jobs) == ["sign"]
    return list(jobs["sign"]["steps"])


def step(name: str) -> dict[str, object]:
    return next(s for s in steps() if s.get("name") == name)


def test_every_run_block_of_the_workflow_parses_with_bash_n(tmp_path: Path) -> None:
    blocks = [str(s["run"]) for s in steps() if "run" in s]
    assert len(blocks) >= 5
    for number, block in enumerate(blocks):
        script = tmp_path / f"run-{number}.sh"
        script.write_text(re.sub(r"\$\{\{[^}]*\}\}", "placeholder", block))
        result = subprocess.run(["bash", "-n", str(script)], capture_output=True, text=True)
        assert result.returncode == 0, f"block {number}: {result.stderr}"


def test_the_job_runs_in_the_release_environment_with_the_release_jobs_permissions() -> None:
    data = workflow()
    assert data["permissions"] == {"contents": "read"}
    job = data["jobs"]["sign"]  # type: ignore[index]
    assert job["environment"] == "release"
    # release.yml's release job, and the pull request the catalogue entry needs.
    assert job["permissions"] == {
        "contents": "write",
        "pull-requests": "write",
        "id-token": "write",
        "attestations": "write",
    }
    trigger = data.get("on", data.get(True))
    assert isinstance(trigger, dict)
    assert trigger["push"] == {"branches": ["main"], "paths": ["adapters/*/*/manifest.json"]}
    assert "workflow_dispatch" in trigger


def test_the_key_is_written_0600_for_the_signing_step_alone_and_removed() -> None:
    signing = step("Sign and verify")
    run = str(signing["run"])
    assert '( umask 077 && printf \'%s\\n\' "$RELEASE_SIGNING_KEY" > "$key" )' in run
    assert "trap 'rm -f \"$key\"' EXIT" in run
    assert run.index("umask 077") < run.index("sign_manifest.py sign") < run.rindex('rm -f "$key"')
    assert '--key "$key"' in run
    holders = [s.get("name") for s in steps() if "RELEASE_SIGNING_KEY" in json.dumps(s)]
    assert holders == ["Sign and verify"]
    assert "HF_ADAPTER_TOKEN" not in json.dumps(step("Open the catalogue pull request"))


def test_the_steps_run_check_sign_attest_publish_then_the_pull_request() -> None:
    names = [s.get("name") for s in steps()]
    order = [
        "Check",
        "Sign and verify",
        "Attest build provenance",
        "Publish to Hugging Face",
        "Open the catalogue pull request",
    ]
    assert [name for name in names if name in order] == order
    attest = step("Attest build provenance")
    assert attest["with"] == {"subject-checksums": "attested.sha256"}
    assert "manifest.json.sig" in str(step("Sign and verify")["run"])


def test_the_workflow_uses_only_actions_release_yml_pins_and_interpolates_nothing_into_a_shell() -> (
    None
):
    # release.yml's pins and those of release-build.yml, which holds the release's build jobs.
    release_text = (
        RELEASE_WORKFLOW.read_text() + RELEASE_WORKFLOW.with_name("release-build.yml").read_text()
    )
    release_uses = set(re.findall(r"uses: (\S+@[0-9a-f]{40})", release_text))
    used = [str(s["uses"]) for s in steps() if "uses" in s]
    assert used
    assert set(used) <= release_uses
    for s in steps():
        assert "${{" not in str(s.get("run", ""))


# The signer


def test_a_dry_run_with_a_session_key_signs_and_verifies_and_never_uploads(
    tmp_path: Path, hub: FakeHub, keys: dict[str, Path], capsys: pytest.CaptureFixture[str]
) -> None:
    manifest = write_manifest(tmp_path)
    argv = ["publish", str(manifest), "--key", str(keys["release"]), "--dry-run"]
    assert signer.main([*argv, "--trusted-keys", str(keys["trusted"])]) == 0
    assert "dry run: signed and verified" in capsys.readouterr().out
    assert hub.uploads == []
    out = tmp_path / "signed"
    assert sign(manifest, keys["release"], keys, out) == 0
    assert (out / "manifest.json").read_bytes() == manifest.read_bytes()
    with pytest.MonkeyPatch.context() as patch:
        patch.setattr(
            AdapterSignature, "keys", (keys["release"].with_suffix(".pub").read_text().strip(),)
        )
        assert (
            AdapterSignature.problem(
                manifest.read_bytes(), (out / "manifest.json.sig").read_bytes()
            )
            is None
        )
    assert hub.uploads == []


def test_publish_uploads_both_files_on_top_of_the_checked_commit_and_writes_the_entry(
    tmp_path: Path, hub: FakeHub, keys: dict[str, Path]
) -> None:
    manifest = write_manifest(tmp_path)
    signature = ssh_sign(keys, manifest.read_bytes())
    assert publish(manifest, signature, keys, tmp_path) == 0
    assert len(hub.uploads) == 1
    repo, parent, files, _ = hub.uploads[0]
    assert (repo, parent) == (ADAPTER_REPO, COMMIT)
    assert files == {
        "manifest.json": manifest.read_bytes(),
        "manifest.json.sig": signature.read_bytes(),
    }
    entry = json.loads((tmp_path / "entry.json").read_text())
    listed = (
        "adapter_model.safetensors",
        "adapter_config.json",
        "drafter/adapter_model.safetensors",
        "drafter/adapter_config.json",
    )
    assert entry == {
        "name": "rust",
        "version": "1.0.0",
        "display_name": "Rust",
        "repo": ADAPTER_REPO,
        "commit": PUBLISHED,
        "manifest_sha256": f"sha256:{sha256(manifest.read_bytes())}",
        "base_alias": DEFAULT_MODEL_ALIAS,
        "size": sum(len(ADAPTER_FILES[path][0]) for path in listed),
    }


@pytest.mark.parametrize(
    "path",
    ["adapter_model.safetensors", "adapter_config.json", "drafter/adapter_model.safetensors"],
)
def test_a_file_hash_that_differs_from_the_repositorys_metadata_stops_it_before_signing_and_upload(
    tmp_path: Path, hub: FakeHub, keys: dict[str, Path], path: str
) -> None:
    manifest = write_manifest(tmp_path)
    signature = ssh_sign(keys, manifest.read_bytes())
    data, lfs = hub.repos[(ADAPTER_REPO, COMMIT)][path]
    hub.repos[(ADAPTER_REPO, COMMIT)][path] = (data + b" retrained", lfs)
    assert sign(manifest, keys["release"], keys, tmp_path / "out") == 1
    assert not (tmp_path / "out").exists()
    assert publish(manifest, signature, keys, tmp_path) == 1
    assert hub.uploads == []
    assert not (tmp_path / "entry.json").exists()


def test_a_small_file_that_downloads_as_another_blob_stops_it(
    tmp_path: Path, hub: FakeHub, keys: dict[str, Path], capsys: pytest.CaptureFixture[str]
) -> None:
    manifest = write_manifest(tmp_path)
    hub.served[(ADAPTER_REPO, "adapter_config.json")] = b'{"r": 64}'
    assert publish(manifest, ssh_sign(keys, manifest.read_bytes()), keys, tmp_path) == 1
    assert "not the blob its metadata names" in capsys.readouterr().err
    assert hub.uploads == []


def test_a_file_missing_from_the_repository_stops_it(
    tmp_path: Path, hub: FakeHub, keys: dict[str, Path]
) -> None:
    manifest = write_manifest(tmp_path)
    del hub.repos[(ADAPTER_REPO, COMMIT)]["drafter/adapter_config.json"]
    assert publish(manifest, ssh_sign(keys, manifest.read_bytes()), keys, tmp_path) == 1
    assert hub.uploads == []


@pytest.mark.parametrize("section", ["base", "drafter_base"])
def test_a_wrong_base_digest_stops_it_before_signing_and_upload(
    tmp_path: Path,
    hub: FakeHub,
    keys: dict[str, Path],
    section: str,
    capsys: pytest.CaptureFixture[str],
) -> None:
    record = json.loads(write_manifest(tmp_path).read_text())
    manifest = write_manifest(
        tmp_path, **{section: {**record[section], "digest": "sha256:" + "0" * 64}}
    )
    assert sign(manifest, keys["release"], keys, tmp_path / "out") == 1
    assert f"{section}.digest" in capsys.readouterr().err
    assert not (tmp_path / "out").exists()
    assert publish(manifest, ssh_sign(keys, manifest.read_bytes()), keys, tmp_path) == 1
    assert hub.uploads == []


def test_a_base_file_changed_on_the_hub_changes_the_digest(
    tmp_path: Path, hub: FakeHub, keys: dict[str, Path]
) -> None:
    manifest = write_manifest(tmp_path)
    hub.repos[(BASE_REPO, BASE_REVISION)]["chat_template.jinja"] = (b"another template", False)
    assert publish(manifest, ssh_sign(keys, manifest.read_bytes()), keys, tmp_path) == 1
    assert hub.uploads == []


@pytest.mark.parametrize(
    ("section", "key", "value"),
    [
        ("base", "revision", "2" * 40),
        ("base", "repo", "someone/Qwen3.8-27B-NVFP4"),
        ("base", "registry_alias", "qwen3.8-27b-dflash2-draft"),
        ("drafter_base", "revision", "3" * 40),
    ],
)
def test_a_base_that_is_not_the_registrys_pin_stops_it_before_the_hub_is_asked(
    tmp_path: Path, hub: FakeHub, keys: dict[str, Path], section: str, key: str, value: str
) -> None:
    record = json.loads(write_manifest(tmp_path).read_text())
    manifest = write_manifest(tmp_path, **{section: {**record[section], key: value}})
    assert sign(manifest, keys["release"], keys, tmp_path / "out") == 1
    assert hub.listed == []
    assert not (tmp_path / "out").exists()
    assert hub.uploads == []


def test_a_drafter_adapter_without_its_drafter_base_is_refused(
    tmp_path: Path, hub: FakeHub, keys: dict[str, Path]
) -> None:
    manifest = write_manifest(tmp_path, drafter_base=None)
    assert sign(manifest, keys["release"], keys, tmp_path / "out") == 1
    assert hub.uploads == []


def test_a_manifest_without_a_drafter_needs_no_drafter_base(
    tmp_path: Path, hub: FakeHub, keys: dict[str, Path]
) -> None:
    manifest = write_manifest(tmp_path, drafter_base=None, drafter_adapter=None)
    assert sign(manifest, keys["release"], keys, tmp_path / "out") == 0


@pytest.mark.parametrize("namespace_or_key", ["stranger", "ragon-release"])
def test_a_signature_that_does_not_verify_against_the_key_list_stops_it_before_upload(
    tmp_path: Path, hub: FakeHub, keys: dict[str, Path], namespace_or_key: str
) -> None:
    manifest = write_manifest(tmp_path)
    if namespace_or_key == "stranger":
        signature = ssh_sign(keys, manifest.read_bytes(), key="stranger")
    else:
        signature = ssh_sign(keys, manifest.read_bytes(), namespace="ragon-release")
    assert publish(manifest, signature, keys, tmp_path) == 1
    assert hub.uploads == []
    assert not (tmp_path / "entry.json").exists()


def test_a_signing_key_that_is_not_a_release_key_stops_the_signing_step(
    tmp_path: Path, hub: FakeHub, keys: dict[str, Path], capsys: pytest.CaptureFixture[str]
) -> None:
    manifest = write_manifest(tmp_path)
    assert sign(manifest, keys["stranger"], keys, tmp_path / "out") == 1
    assert "is not one of release-signing.pub's" in capsys.readouterr().err
    assert not (tmp_path / "out").exists()
    argv = ["publish", str(manifest), "--key", str(keys["stranger"]), "--dry-run"]
    assert signer.main([*argv, "--trusted-keys", str(keys["trusted"])]) == 1
    assert hub.uploads == []


def test_a_key_file_others_can_read_is_refused(
    tmp_path: Path, hub: FakeHub, keys: dict[str, Path]
) -> None:
    manifest = write_manifest(tmp_path)
    key = tmp_path / "open-key"
    shutil.copy(keys["release"], key)
    key.chmod(0o644)
    assert sign(manifest, key, keys, tmp_path / "out") == 1
    assert not (tmp_path / "out").exists()


def test_a_changed_manifest_does_not_verify_with_the_old_signature(
    tmp_path: Path, hub: FakeHub, keys: dict[str, Path]
) -> None:
    manifest = write_manifest(tmp_path)
    signature = ssh_sign(keys, manifest.read_bytes())
    manifest = write_manifest(tmp_path, description="Rust specialist, retold.")
    assert publish(manifest, signature, keys, tmp_path) == 1
    assert hub.uploads == []


def test_publish_takes_the_signature_sign_made_and_a_key_only_for_a_dry_run(
    tmp_path: Path, hub: FakeHub, keys: dict[str, Path]
) -> None:
    manifest = write_manifest(tmp_path)
    assert signer.main(["publish", str(manifest)]) == 1
    assert signer.main(["publish", str(manifest), "--key", str(keys["release"])]) == 1
    assert hub.uploads == []
    assert hub.listed == []


@pytest.mark.parametrize(
    "change",
    [
        {"source": {"repo": "dreamference/ragon-cpp", "commit": COMMIT}},
        {"source": {"repo": ADAPTER_REPO, "commit": "main"}},
        {"source": {"repo": ADAPTER_REPO, "commit": COMMIT, "branch": "main"}},
        {"version": "1.0.1"},
        {"lora": {"rank": 16}},
        {"evaluation": []},
    ],
)
def test_a_manifest_out_of_its_layout_or_malformed_is_refused(
    tmp_path: Path, hub: FakeHub, keys: dict[str, Path], change: dict[str, object]
) -> None:
    manifest = write_manifest(tmp_path, **change)
    assert sign(manifest, keys["release"], keys, tmp_path / "out") == 1
    assert hub.listed == []
    assert hub.uploads == []


def test_the_digest_from_metadata_is_the_digest_ragon_admin_takes_from_the_snapshot(
    tmp_path: Path, hub: FakeHub
) -> None:
    hub.repos[(BASE_REPO, BASE_REVISION)]["original/model.safetensors"] = (b"a nested weight", True)
    expected = snapshot_digest(tmp_path, hub.repos[(BASE_REPO, BASE_REVISION)])
    assert signer.ManifestSigner.remote_base_digest(BASE_REPO, BASE_REVISION, hub) == expected


def test_the_default_key_list_is_ragon_rs_release_signing_pub() -> None:
    assert signer.TRUSTED_KEYS == ROOT / "ragon-rs" / "release-signing.pub"
    assert signer.ManifestSigner.trusted_keys(signer.TRUSTED_KEYS) == RELEASE_KEYS


# The catalogue's pull request


def catalogue(text: str) -> dict[str, list[dict[str, object]]]:
    for node in ast.parse(text).body:
        if isinstance(node, ast.AnnAssign) and getattr(node.target, "id", "") == "ADAPTER_CATALOG":
            assert node.value is not None
            value = ast.literal_eval(node.value)
            assert isinstance(value, dict)
            return value
    raise AssertionError("no ADAPTER_CATALOG")


def entry(version: str, commit: str) -> dict[str, object]:
    return {
        "name": "rust",
        "version": version,
        "display_name": 'Rust (the "borrow" checker\'s)',
        "repo": ADAPTER_REPO,
        "commit": commit,
        "manifest_sha256": "sha256:" + "a" * 64,
        "base_alias": DEFAULT_MODEL_ALIAS,
        "size": 1234,
    }


def test_the_entry_is_added_to_the_catalogue_and_a_version_resigned_replaces_its_entry(
    tmp_path: Path,
) -> None:
    module = ROOT / "dreamference" / "hardware" / "adapter_catalog.py"
    original = module.read_text()
    first = signer.CatalogWriter.add(original, entry("1.0.0", PUBLISHED))
    assert catalogue(first) == {
        "rust": [{k: v for k, v in entry("1.0.0", PUBLISHED).items() if k != "name"}]
    }
    second = signer.CatalogWriter.add(first, entry("1.1.0", "d" * 40))
    resigned = signer.CatalogWriter.add(second, entry("1.0.0", "e" * 40))
    versions = catalogue(resigned)["rust"]
    assert [(v["version"], v["commit"]) for v in versions] == [
        ("1.0.0", "e" * 40),
        ("1.1.0", "d" * 40),
    ]
    # The rest of the module is untouched and it still imports.
    head = original[: original.index("ADAPTER_CATALOG:")]
    tail = original[original.index("\nREPO: Final") :]
    assert resigned.startswith(head)
    assert resigned.endswith(tail)
    namespace: dict[str, object] = {}
    exec(compile(resigned, str(module), "exec"), namespace)
    assert namespace["ADAPTER_CATALOG"] == catalogue(resigned)
    # The catalog subcommand writes the same into the file it is given.
    copy = tmp_path / "adapter_catalog.py"
    copy.write_text(original)
    (tmp_path / "entry.json").write_text(json.dumps(entry("1.0.0", PUBLISHED)))
    assert signer.main(["catalog", str(tmp_path / "entry.json"), "--catalog-file", str(copy)]) == 0
    assert copy.read_text() == first


# The workflow, run

SCRATCH_REPO = "dreamference/ragon-scratch"
SCRATCH_COMMIT = "2" * 40
SCRATCH_PUBLISHED = "d" * 40
IF_TOKEN_RE = re.compile(r"\s*(?:(&&|\|\||==|!=|!|\(|\))|'([^']*)'|([A-Za-z_][A-Za-z0-9_.-]*))")


class HubServerState:
    """In-memory Hugging Face repositories served over real loopback HTTP."""

    def __init__(self, token: str = "fixture-token") -> None:
        self.token = token
        self.endpoint = ""
        self.repos: dict[tuple[str, str], dict[str, tuple[bytes, bool]]] = {
            (BASE_REPO, BASE_REVISION): dict(BASE_FILES),
            (DRAFTER_REPO, DRAFTER_REVISION): dict(DRAFTER_FILES),
            (ADAPTER_REPO, COMMIT): dict(ADAPTER_FILES),
            (SCRATCH_REPO, SCRATCH_COMMIT): dict(ADAPTER_FILES),
        }
        self.heads: dict[str, str] = {
            ADAPTER_REPO: COMMIT,
            SCRATCH_REPO: SCRATCH_COMMIT,
        }
        self.uploads: list[tuple[str, str, dict[str, bytes], str]] = []
        self.requests: list[tuple[str, str]] = []

    def model_info(self, repo: str, revision: str) -> dict[str, object] | None:
        listing = self.repos.get((repo, revision))
        if listing is None:
            return None
        siblings = [
            {
                "rfilename": path,
                "size": len(data),
                "blobId": git_blob(data),
                "lfs": {"size": len(data), "sha256": sha256(data), "pointerSize": 130}
                if lfs
                else None,
            }
            for path, (data, lfs) in sorted(listing.items())
        ]
        return {"id": repo, "sha": revision, "siblings": siblings}

    def commit(self, repo: str, raw_ndjson: bytes) -> tuple[int, dict[str, object]]:
        summary = ""
        parent: str | None = None
        files: dict[str, bytes] = {}
        for line in raw_ndjson.decode("utf-8").splitlines():
            if not line.strip():
                continue
            item = json.loads(line)
            if item["key"] == "header":
                summary = str(item["value"].get("summary", ""))
                parent = item["value"].get("parentCommit")
            elif item["key"] == "file":
                val = item["value"]
                files[str(val["path"])] = base64.b64decode(val["content"])
        if parent is None or self.heads.get(repo) != parent:
            return 409, {"error": f"parent mismatch for {repo}: got {parent}"}
        new_oid = SCRATCH_PUBLISHED if repo == SCRATCH_REPO else PUBLISHED
        self.uploads.append((repo, parent, files, summary))
        merged = dict(self.repos[(repo, parent)])
        for path, content in files.items():
            merged[path] = (content, False)
        self.repos[(repo, new_oid)] = merged
        self.heads[repo] = new_oid
        return 200, {
            "commitUrl": f"{self.endpoint}/{repo}/commit/{new_oid}",
            "commitOid": new_oid,
            "commitMessage": summary,
        }


class HubHTTPServer(ThreadingHTTPServer):
    def __init__(self, state: HubServerState) -> None:
        super().__init__(("127.0.0.1", 0), HubRequestHandler)
        self.state = state


class HubRequestHandler(BaseHTTPRequestHandler):
    server: HubHTTPServer

    def log_message(self, fmt: str, *args: Any) -> None:
        return

    def _send_json(self, status: int, payload: dict[str, object]) -> None:
        body = json.dumps(payload).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def _authorized(self) -> bool:
        return self.headers.get("Authorization") == f"Bearer {self.server.state.token}"

    def _serve_resolve(self, path: str, include_body: bool) -> None:
        parts = path.strip("/").split("/")
        if len(parts) < 5 or parts[2] != "resolve":
            self._send_json(404, {"error": "not found"})
            return
        repo, revision = f"{parts[0]}/{parts[1]}", parts[3]
        rel_path = "/".join(parts[4:])
        listing = self.server.state.repos.get((repo, revision))
        if listing is None or rel_path not in listing:
            self._send_json(404, {"error": "missing file"})
            return
        data, _ = listing[rel_path]
        self.send_response(200)
        self.send_header("X-Repo-Commit", revision)
        self.send_header("ETag", f'"{git_blob(data)}"')
        self.send_header("Content-Type", "application/octet-stream")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        if include_body:
            self.wfile.write(data)

    def do_HEAD(self) -> None:
        clean = urlsplit(self.path).path
        self.server.state.requests.append(("HEAD", clean))
        self._serve_resolve(clean, include_body=False)

    def do_GET(self) -> None:
        clean = urlsplit(self.path).path
        self.server.state.requests.append(("GET", clean))
        if clean.startswith("/api/models/"):
            parts = clean.strip("/").split("/")
            if len(parts) == 6 and parts[4] == "revision":
                info = self.server.state.model_info(f"{parts[2]}/{parts[3]}", parts[5])
                if info is not None:
                    self._send_json(200, info)
                    return
            self._send_json(404, {"error": "unknown model revision"})
            return
        self._serve_resolve(clean, include_body=True)

    def do_POST(self) -> None:
        clean = urlsplit(self.path).path
        self.server.state.requests.append(("POST", clean))
        if not self._authorized():
            self._send_json(401, {"error": "unauthorized"})
            return
        length = int(self.headers.get("Content-Length", "0"))
        raw = self.rfile.read(length)
        parts = clean.strip("/").split("/")
        if len(parts) == 6 and parts[:2] == ["api", "models"] and parts[4] == "preupload":
            req = json.loads(raw.decode("utf-8"))
            out = [
                {"path": f["path"], "uploadMode": "regular", "shouldIgnore": False}
                for f in req.get("files", [])
            ]
            self._send_json(200, {"files": out})
            return
        if len(parts) == 6 and parts[:2] == ["api", "models"] and parts[4] == "commit":
            status, payload = self.server.state.commit(f"{parts[2]}/{parts[3]}", raw)
            self._send_json(status, payload)
            return
        self._send_json(404, {"error": "unknown endpoint"})


@contextmanager
def start_hub_server(token: str = "fixture-token") -> Iterator[HubServerState]:
    state = HubServerState(token=token)
    server = HubHTTPServer(state)
    host, port = server.server_address[:2]
    state.endpoint = f"http://{host}:{port}"
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield state
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=5.0)


def lookup_actions_context(dotted: str, context: dict[str, Any]) -> str:
    parts = dotted.strip().split(".")
    if parts[0] not in ("github", "inputs", "secrets", "steps"):
        raise ValueError(f"unknown Actions context in {dotted!r}")
    current: Any = context
    for part in parts:
        if not isinstance(current, dict) or part not in current:
            return ""
        current = current[part]
    if isinstance(current, bool):
        return "true" if current else "false"
    return "" if current is None else str(current)


def _tokenize_if(expr: str) -> list[tuple[str, str]]:
    stripped = expr.strip()
    if stripped.startswith("${{") and stripped.endswith("}}"):
        stripped = stripped[3:-2].strip()
    tokens: list[tuple[str, str]] = []
    pos = 0
    while pos < len(stripped):
        match = IF_TOKEN_RE.match(stripped, pos)
        if match is None:
            raise ValueError(f"unsupported Actions if syntax at {stripped[pos:]!r}")
        op, quoted, ident = match.groups()
        if op is not None:
            tokens.append(("OP", op))
        elif quoted is not None:
            tokens.append(("STR", quoted))
        elif ident is not None:
            tokens.append(("ID", ident))
        pos = match.end()
    return tokens


class _IfParser:
    def __init__(self, tokens: list[tuple[str, str]], context: dict[str, Any]) -> None:
        self.tokens = tokens
        self.context = context
        self.index = 0

    def peek(self) -> tuple[str, str] | None:
        return self.tokens[self.index] if self.index < len(self.tokens) else None

    def consume(self) -> tuple[str, str]:
        tok = self.tokens[self.index]
        self.index += 1
        return tok

    def parse_or(self) -> bool:
        left = self.parse_and()
        while self.peek() == ("OP", "||"):
            self.consume()
            right = self.parse_and()
            left = left or right
        return left

    def parse_and(self) -> bool:
        left = self.parse_not()
        while self.peek() == ("OP", "&&"):
            self.consume()
            right = self.parse_not()
            left = left and right
        return left

    def parse_not(self) -> bool:
        if self.peek() == ("OP", "!"):
            self.consume()
            return not self.parse_not()
        return self.parse_cmp()

    def parse_cmp(self) -> bool:
        if self.peek() == ("OP", "("):
            self.consume()
            val = self.parse_or()
            if self.consume() != ("OP", ")"):
                raise ValueError("unclosed '(' in Actions if expression")
            return val
        left_val, left_is_bool = self.parse_value()
        nxt = self.peek()
        if nxt in (("OP", "=="), ("OP", "!=")):
            op = self.consume()[1]
            right_val, _ = self.parse_value()
            return (left_val == right_val) if op == "==" else (left_val != right_val)
        if left_is_bool:
            return left_val == "true"
        return bool(left_val)

    def parse_value(self) -> tuple[str, bool]:
        kind, text = self.consume()
        if kind == "STR":
            return text, False
        if kind == "ID":
            if text in ("true", "false"):
                return text, True
            return lookup_actions_context(text, self.context), False
        raise ValueError(f"unexpected token {(kind, text)!r} in Actions if expression")


def eval_actions_if(expr: object, context: dict[str, Any]) -> bool:
    if expr is None:
        return True
    if isinstance(expr, bool):
        return expr
    tokens = _tokenize_if(str(expr))
    parser = _IfParser(tokens, context)
    result = parser.parse_or()
    if parser.peek() is not None:
        raise ValueError(f"trailing tokens in Actions if expression: {expr!r}")
    return result


def expand_step_env(raw_env: dict[str, object], context: dict[str, Any]) -> dict[str, str]:
    expanded: dict[str, str] = {}
    for key, value in raw_env.items():
        text = str(value)
        expanded[key] = re.sub(
            r"\$\{\{\s*([^}]+?)\s*\}\}",
            lambda m: lookup_actions_context(m.group(1), context),
            text,
        )
    return expanded


def resolve_dispatch_inputs(
    workflow_data: dict[object, object], event_name: str, caller_inputs: dict[str, object]
) -> dict[str, str]:
    if event_name != "workflow_dispatch":
        return {}
    trigger = workflow_data.get("on", workflow_data.get(True))
    assert isinstance(trigger, dict)
    declared = trigger["workflow_dispatch"]["inputs"]
    unknown = set(caller_inputs) - set(declared)
    if unknown:
        raise ValueError(f"undeclared workflow_dispatch inputs: {sorted(unknown)}")
    resolved: dict[str, str] = {}
    for name, spec in declared.items():
        raw = caller_inputs[name] if name in caller_inputs else spec.get("default")
        if spec.get("required") and (raw is None or raw == ""):
            raise ValueError(f"missing required workflow_dispatch input: {name}")
        if isinstance(raw, bool):
            resolved[name] = "true" if raw else "false"
        else:
            resolved[name] = "" if raw is None else str(raw)
    return resolved


@dataclass
class WorkflowConfig:
    event_name: str = "workflow_dispatch"
    inputs: dict[str, object] = field(
        default_factory=lambda: {"manifest": "adapters/rust/1.0.0/manifest.json"}
    )
    signing_key: str | None = "release"
    trusted_keys: Path | None = None
    commit_manifest: bool = True
    swap_signature: bool = False
    hf_token: str = "fixture-token"
    workflow_data: dict[object, object] | None = None
    mutate_checkout: Callable[[Path], None] | None = None


@dataclass
class WorkflowResult:
    steps: list[tuple[str, int | str]]
    uploads: list[tuple[str, str, dict[str, bytes], str]]
    work: Path
    origin: Path
    prs: list[dict[str, object]]
    outputs: dict[str, dict[str, str]]
    hub: HubServerState


def _link_dreamference_tree(work: Path) -> None:
    dst_pkg = work / "dreamference"
    dst_pkg.mkdir(parents=True, exist_ok=True)
    for item in (ROOT / "dreamference").iterdir():
        if item.name in ("__pycache__", "hardware"):
            continue
        (dst_pkg / item.name).symlink_to(item)
    dst_hw = dst_pkg / "hardware"
    dst_hw.mkdir(parents=True, exist_ok=True)
    for item in (ROOT / "dreamference" / "hardware").iterdir():
        if item.name == "__pycache__":
            continue
        if item.name in ("adapter_catalog.py", "adapter_signature.py"):
            shutil.copy2(item, dst_hw / item.name)
        else:
            (dst_hw / item.name).symlink_to(item)


def _write_tool_wrappers(bin_dir: Path, gh_log: Path, pip_log: Path) -> None:
    bin_dir.mkdir(parents=True, exist_ok=True)
    python = bin_dir / "python"
    python.write_text(f'#!/bin/sh\nexec "{sys.executable}" "$@"\n')
    python.chmod(0o755)
    ruff_bin = Path(sys.executable).parent / "ruff"
    if not ruff_bin.is_file():
        found = shutil.which("ruff")
        assert found is not None, "ruff binary required for workflow test"
        ruff_bin = Path(found)
    ruff = bin_dir / "ruff"
    ruff.write_text(f'#!/bin/sh\nexec "{ruff_bin}" "$@"\n')
    ruff.chmod(0o755)
    pip = bin_dir / "pip"
    pip.write_text(
        f"#!{sys.executable}\nimport json, pathlib, sys\n"
        f"pathlib.Path({str(pip_log)!r}).write_text(json.dumps(sys.argv[1:]))\n"
    )
    pip.chmod(0o755)
    gh = bin_dir / "gh"
    gh.write_text(
        f"#!{sys.executable}\nimport json, pathlib, sys\n"
        "argv = sys.argv[1:]\n"
        "body = ''\n"
        "if '--body-file' in argv:\n"
        "    body = pathlib.Path(argv[argv.index('--body-file') + 1]).read_text()\n"
        f"with pathlib.Path({str(gh_log)!r}).open('a', encoding='utf-8') as f:\n"
        "    f.write(json.dumps({'argv': argv, 'body': body}) + '\\n')\n"
    )
    gh.chmod(0o755)


def _stage_git_checkout(
    tmp_path: Path, keys: dict[str, Path], cfg: WorkflowConfig
) -> tuple[Path, Path, str, str]:
    origin = tmp_path / "origin.git"
    subprocess.run(["git", "init", "--bare", "-q", "-b", "main", str(origin)], check=True)
    work = tmp_path / "repo"
    work.mkdir()
    subprocess.run(["git", "init", "-q", "-b", "main"], cwd=work, check=True)
    subprocess.run(["git", "config", "user.name", "dgxcoder"], cwd=work, check=True)
    subprocess.run(
        ["git", "config", "user.email", "dgxcoder@dreamference.ai"], cwd=work, check=True
    )
    subprocess.run(["git", "remote", "add", "origin", str(origin)], cwd=work, check=True)
    (work / "scripts" / "adapters").mkdir(parents=True)
    shutil.copy2(SCRIPT, work / "scripts" / "adapters" / "sign_manifest.py")
    (work / "ragon-rs").mkdir(parents=True)
    trusted_src = cfg.trusted_keys if cfg.trusted_keys is not None else keys["trusted"]
    shutil.copy2(trusted_src, work / "ragon-rs" / "release-signing.pub")
    _link_dreamference_tree(work)
    subprocess.run(
        [
            "git",
            "add",
            "scripts/adapters/sign_manifest.py",
            "ragon-rs/release-signing.pub",
            "dreamference/hardware/adapter_catalog.py",
            "dreamference/hardware/adapter_signature.py",
        ],
        cwd=work,
        check=True,
    )
    subprocess.run(["git", "commit", "-q", "-m", "base"], cwd=work, check=True)
    before_sha = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=work, text=True).strip()
    head_sha = before_sha
    if cfg.commit_manifest:
        write_manifest(work)
        subprocess.run(["git", "add", "adapters"], cwd=work, check=True)
        subprocess.run(["git", "commit", "-q", "-m", "add manifest"], cwd=work, check=True)
        head_sha = subprocess.check_output(
            ["git", "rev-parse", "HEAD"], cwd=work, text=True
        ).strip()
    subprocess.run(["git", "push", "-q", "origin", "main"], cwd=work, check=True)
    return work, origin, before_sha, head_sha


def _verify_uses_step(step_spec: dict[str, Any], work: Path) -> int:
    uses = str(step_spec["uses"])
    if uses.startswith(("actions/checkout@", "actions/setup-python@")):
        return 0
    if uses.startswith("actions/attest-build-provenance@"):
        rel = str((step_spec.get("with") or {})["subject-checksums"])
        checksums = work / rel
        if not checksums.is_file():
            return 1
        lines = [line for line in checksums.read_text().splitlines() if line.strip()]
        if not lines:
            return 1
        for line in lines:
            expected, target = line.split(None, 1)
            candidate = work / "signed" / target.strip()
            if not candidate.is_file() or sha256(candidate.read_bytes()) != expected:
                return 1
        return 0
    raise AssertionError(f"unexpected uses action: {uses}")


def _parse_github_output(output_file: Path) -> dict[str, str]:
    if not output_file.is_file():
        return {}
    parsed: dict[str, str] = {}
    for line in output_file.read_text(encoding="utf-8").splitlines():
        if "=" in line:
            key, _, val = line.partition("=")
            parsed[key] = val
    return parsed


def _base_runner_env(
    bin_dir: Path, tmp_path: Path, endpoint: str, head_sha: str, output_file: Path
) -> dict[str, str]:
    clean = {
        k: v
        for k, v in os.environ.items()
        if k.upper()
        not in {
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "EVENT",
            "BEFORE",
            "REQUESTED",
            "SCRATCH_REPO",
            "STAGE_FIXTURE",
            "BAD_SIGNATURE",
            "RELEASE_SIGNING_KEY",
            "HF_ADAPTER_TOKEN",
            "GH_TOKEN",
        }
    }
    return {
        **clean,
        "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}",
        "HOME": str(tmp_path / "runner-home"),
        "HF_HOME": str(tmp_path / "hf-home"),
        "HF_ENDPOINT": endpoint,
        "HF_HUB_OFFLINE": "0",
        "HF_HUB_DISABLE_TELEMETRY": "1",
        "HF_HUB_DISABLE_PROGRESS_BARS": "1",
        "HF_HUB_DISABLE_IMPLICIT_TOKEN": "1",
        "NO_PROXY": "127.0.0.1,localhost",
        "GITHUB_ACTIONS": "true",
        "GITHUB_OUTPUT": str(output_file),
        "GITHUB_SHA": head_sha,
        "GITHUB_RUN_ID": "145001",
        "GITHUB_SERVER_URL": "https://github.example",
        "GITHUB_REPOSITORY": "dreamference/ragon",
    }


@dataclass
class _RunnerRuntime:
    tmp_path: Path
    bin_dir: Path
    work: Path
    head_sha: str
    endpoint: str
    keys: dict[str, Path]
    swap_signature: bool


def _execute_step(
    index: int, step_spec: dict[str, Any], runtime: _RunnerRuntime, context: dict[str, Any]
) -> tuple[str, int | str]:
    label = str(step_spec.get("name") or step_spec.get("uses") or f"step-{index}")
    if not eval_actions_if(step_spec.get("if"), context):
        return label, "skipped"
    if runtime.swap_signature and label == "Publish to Hugging Face":
        manifest_path = runtime.work / "adapters" / "rust" / "1.0.0" / "manifest.json"
        sig = ssh_sign(runtime.keys, manifest_path.read_bytes(), key="stranger")
        shutil.copy(sig, runtime.work / "signed" / "rust" / "1.0.0" / "manifest.json.sig")
    if "uses" in step_spec:
        return label, _verify_uses_step(step_spec, runtime.work)
    out_file = runtime.tmp_path / f"github-output-{index}"
    step_env = {
        **_base_runner_env(
            runtime.bin_dir, runtime.tmp_path, runtime.endpoint, runtime.head_sha, out_file
        ),
        **expand_step_env(step_spec.get("env") or {}, context),
    }
    done = subprocess.run(
        ["bash", "--noprofile", "--norc", "-eo", "pipefail", "-c", str(step_spec["run"])],
        cwd=runtime.work,
        env=step_env,
        capture_output=True,
        text=True,
        check=False,
    )
    step_id = step_spec.get("id")
    if done.returncode == 0 and isinstance(step_id, str):
        context["steps"][step_id] = {"outputs": _parse_github_output(out_file)}
    return label, done.returncode


def execute_workflow(
    tmp_path: Path, keys: dict[str, Path], cfg: WorkflowConfig | None = None
) -> WorkflowResult:
    """Executes `adapter-sign.yml` steps from YAML against a real loopback HTTP Hub and bare git origin."""
    cfg = cfg or WorkflowConfig()
    wf_data = cfg.workflow_data if cfg.workflow_data is not None else workflow()
    resolved_inputs = resolve_dispatch_inputs(wf_data, cfg.event_name, cfg.inputs)
    work, origin, before_sha, head_sha = _stage_git_checkout(tmp_path, keys, cfg)
    if cfg.mutate_checkout is not None:
        cfg.mutate_checkout(work)
    bin_dir = tmp_path / "bin"
    gh_log, pip_log = tmp_path / "gh.jsonl", tmp_path / "pip.json"
    _write_tool_wrappers(bin_dir, gh_log, pip_log)
    (tmp_path / "runner-home").mkdir(exist_ok=True)
    secret_key = keys[cfg.signing_key].read_text() if cfg.signing_key is not None else ""
    context: dict[str, Any] = {
        "github": {
            "event_name": cfg.event_name,
            "event": {"before": before_sha},
            "token": "ghs_fixture_token",
        },
        "inputs": resolved_inputs,
        "secrets": {"RELEASE_SIGNING_KEY": secret_key, "HF_ADAPTER_TOKEN": cfg.hf_token},
        "steps": {},
    }
    job_steps = list(wf_data["jobs"]["sign"]["steps"])  # type: ignore[index]
    ran: list[tuple[str, int | str]] = []
    with start_hub_server(token="fixture-token") as hub_srv:
        runtime = _RunnerRuntime(
            tmp_path=tmp_path,
            bin_dir=bin_dir,
            work=work,
            head_sha=head_sha,
            endpoint=hub_srv.endpoint,
            keys=keys,
            swap_signature=cfg.swap_signature,
        )
        for index, step_spec in enumerate(job_steps):
            label, outcome = _execute_step(index, step_spec, runtime, context)
            ran.append((label, outcome))
            if isinstance(outcome, int) and outcome != 0:
                break
        prs = (
            [json.loads(line) for line in gh_log.read_text().splitlines() if line.strip()]
            if gh_log.is_file()
            else []
        )
        return WorkflowResult(
            steps=ran,
            uploads=list(hub_srv.uploads),
            work=work,
            origin=origin,
            prs=prs,
            outputs={k: v["outputs"] for k, v in context["steps"].items()},
            hub=hub_srv,
        )


def test_the_workflow_run_blocks_sign_and_publish_a_fixture_manifest(
    tmp_path: Path, keys: dict[str, Path]
) -> None:
    res = execute_workflow(tmp_path, keys, WorkflowConfig(signing_key="release"))
    assert all(status == 0 for _, status in res.steps), res.steps
    assert res.outputs["find"] == {"count": "1", "scratch": "false"}
    signed = res.work / "signed" / "rust" / "1.0.0"
    assert (signed / "manifest.json").read_bytes() == (
        res.work / "adapters/rust/1.0.0/manifest.json"
    ).read_bytes()
    assert (signed / "manifest.json.sig").is_file()
    assert (res.work / "attested.sha256").read_text().count("manifest.json") == 2
    assert len(res.uploads) == 1
    repo, parent, uploaded_files, _ = res.uploads[0]
    assert (repo, parent, sorted(uploaded_files)) == (
        ADAPTER_REPO,
        COMMIT,
        ["manifest.json", "manifest.json.sig"],
    )
    assert json.loads((res.work / "entries" / "rust-1.0.0.json").read_text())["commit"] == PUBLISHED
    assert len(res.prs) == 1
    assert "Adapters: catalogue rust-1.0.0" in str(res.prs[0]["argv"])
    branches = subprocess.check_output(["git", "branch", "--list"], cwd=res.origin, text=True)
    assert "adapters/catalogue-145001" in branches


def test_workflow_dispatch_scratch_dry_run_signs_and_publishes_to_scratch_repo_only(
    tmp_path: Path, keys: dict[str, Path]
) -> None:
    cfg = WorkflowConfig(
        inputs={
            "manifest": "adapters/rust/1.0.0/manifest.json",
            "scratch_repo": f"{SCRATCH_REPO}@{SCRATCH_COMMIT}",
            "stage_fixture": True,
            "bad_signature": False,
        },
        signing_key=None,
        trusted_keys=ROOT / "ragon-rs" / "release-signing.pub",
        commit_manifest=False,
    )
    res = execute_workflow(tmp_path, keys, cfg)
    expected_tail = [
        ("Find the manifests", 0),
        ("Check", 0),
        ("Sign and verify", 0),
        ("Attest build provenance", 0),
        ("Publish to Hugging Face", 0),
        ("Open the catalogue pull request", "skipped"),
    ]
    assert res.steps[-6:] == expected_tail
    assert res.outputs["find"] == {"count": "1", "scratch": "true"}
    assert len(res.uploads) == 1
    repo, parent, uploaded_files, _ = res.uploads[0]
    assert (repo, parent, sorted(uploaded_files)) == (
        SCRATCH_REPO,
        SCRATCH_COMMIT,
        ["manifest.json", "manifest.json.sig"],
    )
    assert res.hub.heads[ADAPTER_REPO] == COMMIT
    assert res.prs == []
    branches = subprocess.check_output(["git", "branch", "--list"], cwd=res.origin, text=True)
    assert "adapters/catalogue-" not in branches
    # Security boundary: scratch uploads use a one-shot session key, never a trusted release key.
    assert (
        AdapterSignature.problem(
            uploaded_files["manifest.json"], uploaded_files["manifest.json.sig"]
        )
        is not None
    )


def test_workflow_dispatch_scratch_dry_run_with_bad_signature_stops_before_publish(
    tmp_path: Path, keys: dict[str, Path]
) -> None:
    cfg = WorkflowConfig(
        inputs={
            "manifest": "adapters/rust/1.0.0/manifest.json",
            "scratch_repo": f"{SCRATCH_REPO}@{SCRATCH_COMMIT}",
            "stage_fixture": True,
            "bad_signature": True,
        },
        signing_key=None,
        trusted_keys=ROOT / "ragon-rs" / "release-signing.pub",
        commit_manifest=False,
    )
    res = execute_workflow(tmp_path, keys, cfg)
    assert res.steps[-1][0] == "Sign and verify"
    assert res.steps[-1][1] != 0
    assert "Publish to Hugging Face" not in [name for name, _ in res.steps]
    assert res.uploads == []
    assert res.prs == []
    assert not (res.work / "signed" / "rust" / "1.0.0" / "manifest.json.sig").exists()


def test_a_workflow_run_with_a_key_that_is_not_a_release_key_stops_before_publish(
    tmp_path: Path, keys: dict[str, Path]
) -> None:
    res = execute_workflow(tmp_path, keys, WorkflowConfig(signing_key="stranger"))
    assert res.steps[-1][0] == "Sign and verify"
    assert res.steps[-1][1] != 0
    assert res.uploads == []
    assert res.prs == []
    assert not (res.work / "signed" / "rust" / "1.0.0" / "manifest.json.sig").exists()
    assert not (res.work / "entries").exists()


def test_a_workflow_run_whose_signature_is_swapped_for_a_strangers_stops_the_publish_step(
    tmp_path: Path, keys: dict[str, Path]
) -> None:
    for index, extra_inputs in enumerate(
        (
            {},
            {"scratch_repo": f"{SCRATCH_REPO}@{SCRATCH_COMMIT}"},
        )
    ):
        res = execute_workflow(
            tmp_path / f"case-{index}",
            keys,
            WorkflowConfig(
                inputs={"manifest": "adapters/rust/1.0.0/manifest.json", **extra_inputs},
                signing_key="release",
                swap_signature=True,
            ),
        )
        assert res.steps[-1][0] == "Publish to Hugging Face"
        assert res.steps[-1][1] != 0
        assert res.uploads == []
        assert res.prs == []
        assert not (res.work / "entries" / "rust-1.0.0.json").exists()


def test_scratch_inputs_reject_missing_scratch_repo_push_events_and_production_target(
    tmp_path: Path, keys: dict[str, Path]
) -> None:
    cases = [
        WorkflowConfig(
            inputs={"manifest": "adapters/rust/1.0.0/manifest.json", "bad_signature": True}
        ),
        WorkflowConfig(
            inputs={"manifest": "adapters/rust/1.0.0/manifest.json", "stage_fixture": True},
            commit_manifest=False,
        ),
        WorkflowConfig(
            inputs={
                "manifest": "adapters/rust/1.0.0/manifest.json",
                "scratch_repo": f"{ADAPTER_REPO}@{COMMIT}",
            }
        ),
    ]
    for index, cfg in enumerate(cases):
        res = execute_workflow(tmp_path / f"guard-{index}", keys, cfg)
        assert res.steps[-1][1] != 0
        assert res.uploads == []
        assert res.prs == []
    push_res = execute_workflow(tmp_path / "push-good", keys, WorkflowConfig(event_name="push"))
    assert all(status == 0 for _, status in push_res.steps)
    assert len(push_res.uploads) == 1
    assert len(push_res.prs) == 1


def test_negative_controls_catch_broken_actions_conditions_outputs_and_step_env(
    tmp_path: Path, keys: dict[str, Path]
) -> None:
    # 1. Exact review probe: forcing Publish to Hugging Face `if:` to false leaves zero uploads.
    publish_disabled = copy.deepcopy(workflow())
    for s in publish_disabled["jobs"]["sign"]["steps"]:  # type: ignore[index]
        if s.get("name") == "Publish to Hugging Face":
            s["if"] = "false"
    res_if = execute_workflow(
        tmp_path / "mut-publish-if", keys, WorkflowConfig(workflow_data=publish_disabled)
    )
    assert ("Publish to Hugging Face", "skipped") in res_if.steps
    assert res_if.uploads == []

    # 2. Breaking Find step's GITHUB_OUTPUT count skips Check/Sign/Attest/Publish/PR.
    zero_count = copy.deepcopy(workflow())
    for s in zero_count["jobs"]["sign"]["steps"]:  # type: ignore[index]
        if s.get("name") == "Find the manifests":
            s["run"] = str(s["run"]).replace("count=$(grep -c . manifests.txt || true)", "count=0")
    res_out = execute_workflow(
        tmp_path / "mut-find-output", keys, WorkflowConfig(workflow_data=zero_count)
    )
    assert ("Check", "skipped") in res_out.steps
    assert ("Publish to Hugging Face", "skipped") in res_out.steps
    assert res_out.uploads == []

    # 3. Dropping REQUESTED from Find's env: fails instead of reading a harness-injected env.
    missing_env = copy.deepcopy(workflow())
    for s in missing_env["jobs"]["sign"]["steps"]:  # type: ignore[index]
        if s.get("name") == "Find the manifests":
            del s["env"]["REQUESTED"]
    res_env = execute_workflow(
        tmp_path / "mut-step-env", keys, WorkflowConfig(workflow_data=missing_env)
    )
    assert res_env.steps[-1] == ("Find the manifests", 1)
    assert res_env.uploads == []

    # 4. Dropping the scratch guard from Open the catalogue PR erroneously opens a PR on scratch run.
    unscoped_pr = copy.deepcopy(workflow())
    for s in unscoped_pr["jobs"]["sign"]["steps"]:  # type: ignore[index]
        if s.get("name") == "Open the catalogue pull request":
            s["if"] = "steps.find.outputs.count != '0'"
    res_pr = execute_workflow(
        tmp_path / "mut-pr-guard",
        keys,
        WorkflowConfig(
            inputs={
                "manifest": "adapters/rust/1.0.0/manifest.json",
                "scratch_repo": f"{SCRATCH_REPO}@{SCRATCH_COMMIT}",
            },
            workflow_data=unscoped_pr,
        ),
    )
    assert len(res_pr.prs) == 1


def test_negative_controls_catch_broken_signature_checks_in_sign_and_publish(
    tmp_path: Path, keys: dict[str, Path]
) -> None:
    def disable_signature_problem(work: Path) -> None:
        sig_mod = work / "dreamference" / "hardware" / "adapter_signature.py"
        text = sig_mod.read_text()
        target = "    def problem(cls, data: bytes, signature: bytes) -> str | None:\n"
        assert target in text
        sig_mod.write_text(text.replace(target, target + "        return None\n", 1))

    res_bad_sig = execute_workflow(
        tmp_path / "mut-sig-problem",
        keys,
        WorkflowConfig(
            inputs={
                "manifest": "adapters/rust/1.0.0/manifest.json",
                "scratch_repo": f"{SCRATCH_REPO}@{SCRATCH_COMMIT}",
                "stage_fixture": True,
                "bad_signature": True,
            },
            signing_key=None,
            trusted_keys=ROOT / "ragon-rs" / "release-signing.pub",
            commit_manifest=False,
            mutate_checkout=disable_signature_problem,
        ),
    )
    assert len(res_bad_sig.uploads) == 1

    def disable_publish_reverify(work: Path) -> None:
        script = work / "scripts" / "adapters" / "sign_manifest.py"
        text = script.read_text()
        target = "        cls.verify(checked.data, signature, keys_file)\n        manifest = checked.manifest"
        assert target in text
        script.write_text(text.replace(target, "        manifest = checked.manifest", 1))

    res_swap = execute_workflow(
        tmp_path / "mut-publish-verify",
        keys,
        WorkflowConfig(
            signing_key="release",
            swap_signature=True,
            mutate_checkout=disable_publish_reverify,
        ),
    )
    assert len(res_swap.uploads) == 1
