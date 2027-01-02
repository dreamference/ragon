"""scripts/windows_sidecars.py: the Windows node's sidecar archive is whole, or it is not packed."""

import hashlib
import importlib.util
import json
import re
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
WORKFLOW = ROOT / ".github/workflows/windows-sidecars.yml"
_spec = importlib.util.spec_from_file_location(
    "windows_sidecars", ROOT / "scripts/windows_sidecars.py"
)
ws = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(ws)


def _put(root: Path, *names: str) -> Path:
    for name in names:
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(name)
    return root


@pytest.fixture
def parts(tmp_path) -> dict[str, Path]:
    """What the workflow's other jobs hand over."""
    voice = _put(
        tmp_path / "voice",
        "bin/voice/ragon-voice.exe",
        "bin/voice/ggml-vulkan.dll",
        *(f"bin/voice/{name}" for name in ws.RUNTIME),
        "bin/sidecars/voice.json",
        "models/ggml-small.bin",
        "licenses/voice/whisper-cpp.txt",
    )
    forge = _put(
        tmp_path / "forge",
        "forge/forgejo.exe",
        "forge/git/cmd/git.exe",
        "forge/SOURCE.txt",
        "forge/LICENSES/Forgejo-LICENSE.txt",
    )
    programs = _put(
        tmp_path / "programs",
        "ragon-search-service.exe",
        "ragon-image-search.exe",
        "ragon-forge.exe",
        ws.GPU_LIBRARY,
        "ragon-admin.exe",
        "advisor-runtime/python312.dll",
    )
    siglip = _put(tmp_path / "siglip", *(file["name"] for file in ws.siglip_files()))
    notices = _put(tmp_path / "licences", *(file["name"] for file in ws.NOTICES))
    return {
        "voice": voice,
        "forge": forge,
        "programs": programs,
        "siglip": siglip,
        "notices_from": notices,
        "out": tmp_path / "assembly",
    }


def test_the_archive_holds_what_the_four_descriptors_name(parts):
    ws.assemble(**parts)
    out = parts["out"]
    descriptors = {path.stem for path in (out / "bin/sidecars").iterdir()}
    assert descriptors == {"search", "voice", "image-search", "forge", "policy"}
    for name in (
        "bin/ragon-search-service.exe",
        "bin/voice/ragon-voice.exe",
        "bin/voice/ggml-vulkan.dll",
        "bin/ragon-image-search.exe",
        "bin/DirectML.dll",
        "bin/vcruntime140_1.dll",
        "bin/ragon-forge.exe",
        "bin/forge/forgejo.exe",
        "models/ggml-small.bin",
        "models/siglip-base-patch16-224/text_model.onnx",
        "models/siglip-base-patch16-224/tokenizer.json",
        "notices/ragon.txt",
        "notices/voice/whisper-cpp.txt",
        "notices/forge/SOURCE.txt",
        "notices/forge/Forgejo-LICENSE.txt",
        "notices/image-search/siglip.txt",
        "notices/image-search/onnxruntime.txt",
        "notices/image-search/directml.txt",
    ):
        assert (out / name).is_file(), name


@pytest.mark.xfail(strict=True, reason="bug #6816: sidecar archive omits the Microsoft CRT notice")
def test_sidecar_assembly_ships_the_microsoft_notice_for_runtime(parts):
    ws.assemble(**parts)

    out = parts["out"]
    assert all((out / "bin" / name).is_file() for name in ws.RUNTIME)
    notice = out / "notices/voice/MICROSOFT-VC-RUNTIME-LICENSE.txt"
    assert notice.is_file()
    assert "https://aka.ms/vs/17/redistribution" in notice.read_text(encoding="utf-8")


@pytest.mark.parametrize(
    ("part", "name"),
    [
        ("programs", "ragon-search-service.exe"),
        ("programs", "ragon-image-search.exe"),
        ("programs", "ragon-forge.exe"),
        ("programs", "DirectML.dll"),
        ("voice", "bin/voice/ragon-voice.exe"),
        ("voice", "bin/voice/msvcp140.dll"),
        ("voice", "models/ggml-small.bin"),
        ("siglip", "vision_model.onnx"),
        ("notices_from", "onnxruntime.txt"),
        ("forge", "forge/SOURCE.txt"),
    ],
)
def test_a_part_without_a_file_the_node_needs_is_refused(parts, part, name):
    (parts[part] / name).unlink()
    with pytest.raises(SystemExit) as refused:
        ws.assemble(**parts)
    assert Path(name).name in str(refused.value)


@pytest.mark.parametrize("missing", ["ragon-admin.exe", "advisor-runtime/python312.dll"])
def test_node_package_refuses_a_missing_advisor_command_or_runtime(parts, missing):
    (parts["programs"] / missing).unlink()
    with pytest.raises(SystemExit, match=re.escape(missing)):
        ws.assemble(**parts)


def test_two_parts_with_the_same_file_are_refused(parts):
    _put(parts["programs"], "voice/ragon-voice.exe")
    with pytest.raises(SystemExit, match=r"two parts bring ragon-voice\.exe"):
        ws.assemble(**parts)


def test_a_download_is_kept_only_when_it_is_the_pinned_file(tmp_path, monkeypatch):
    monkeypatch.setattr(ws.time, "sleep", lambda seconds: None)
    source = tmp_path / "source"
    source.write_bytes(b"model")
    good = {
        "url": source.as_uri(),
        "name": "a.bin",
        "bytes": 5,
        "sha256": hashlib.sha256(b"model").hexdigest(),
    }
    ws.fetch([good], tmp_path / "out")
    assert (tmp_path / "out/a.bin").read_bytes() == b"model"
    with pytest.raises(SystemExit, match=r"b\.bin is not the pinned file"):
        ws.fetch([{**good, "name": "b.bin", "sha256": "0" * 64}], tmp_path / "out")
    assert sorted(path.name for path in (tmp_path / "out").iterdir()) == ["a.bin"]


def test_the_speech_model_is_the_one_the_voice_build_takes():
    build = (ROOT / "sidecars/voice/build.ps1").read_text()
    assert ws.VOICE_MODEL["sha256"] in build
    assert str(ws.VOICE_MODEL["bytes"]) in build


def test_every_file_comes_from_a_pinned_place():
    for file in (*ws.voice_files(), *ws.siglip_files(), *ws.NOTICES):
        assert file["url"].startswith("https://"), file
        assert re.search(r"/([0-9a-f]{40}|v\d+\.\d+\.\d+)/", file["url"]), file
        assert re.fullmatch(r"[0-9a-f]{64}", file["sha256"]), file


def test_the_sidecars_all_have_a_descriptor_with_a_windows_program():
    for name in ws.SIDECARS:
        described = json.loads((ws.DESCRIPTORS / f"{name}.json").read_text())
        assert described["program"].endswith(".exe"), name


def test_the_parts_stay_out_of_the_release_and_the_dry_run():
    """A release publishes every artifact it downloads."""
    jobs = yaml.safe_load(WORKFLOW.read_text())["jobs"]
    names = [
        step["with"]["name"]
        for job in jobs.values()
        for step in job["steps"]
        if step.get("uses", "").startswith("actions/upload-artifact@")
    ]
    assert names[-1] == "ragon-sidecars-windows-x86_64"
    assert all(name.startswith("windows-sidecars-part-") for name in names[:-1]), names
    for workflow in ("release.yml", "release-dry-run.yml"):
        text = (ROOT / ".github/workflows" / workflow).read_text()
        patterns = re.findall(r"pattern: '(!.*)'", text)
        assert patterns, workflow
        assert all("windows-sidecars-part-*" in pattern for pattern in patterns), workflow


def test_the_archive_is_uploaded_only_after_its_sidecars_answered():
    steps = yaml.safe_load(WORKFLOW.read_text())["jobs"]["archive"]["steps"]
    proof = next(i for i, s in enumerate(steps) if "sidecar-archive-proof.ps1" in s.get("run", ""))
    assert steps[-1]["uses"].startswith("actions/upload-artifact@")
    assert proof < len(steps) - 1
    assert not {"if", "continue-on-error"} & (set(steps[proof]) | set(steps[-1]))


def test_archive_proof_memory_is_only_read_by_the_standalone_supervisor():
    variable = "RAGON_SUPERVISOR_PROOF_AVAILABLE_BYTES"
    proof = (ROOT / "tests/windows/sidecar-archive-proof.ps1").read_text(encoding="utf-8")
    assert f"$env:{variable} = [string](32GB)" in proof
    sources = ROOT / "ragon-rs"
    product_and_supervisor = (
        *(sources / "src").rglob("*.rs"),
        *(sources / "supervisor/src").rglob("*.rs"),
    )
    readers = {
        path for path in product_and_supervisor if variable in path.read_text(encoding="utf-8")
    }
    assert readers == {sources / "supervisor/src/main.rs"}


def test_the_programs_job_requires_the_forge_test_step():
    """The forge's tests must pass before the Windows programs can be uploaded."""
    steps = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]["programs"]["steps"]
    [test_step] = [
        index
        for index, step in enumerate(steps)
        if "cargo test" in step.get("run", "")
        and "--manifest-path forge/windows/ragon-forge/Cargo.toml" in step["run"]
    ]
    upload_step = next(
        index
        for index, step in enumerate(steps)
        if step.get("uses", "").startswith("actions/upload-artifact@")
    )
    assert test_step < upload_step
    assert not {"if", "continue-on-error"} & steps[test_step].keys()
