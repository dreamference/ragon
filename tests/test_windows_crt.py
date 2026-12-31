"""Release checks read the imports of the actual PE payloads."""

import gzip
import importlib.util
import subprocess
import sys
import tarfile
import zipfile
from pathlib import Path
from types import SimpleNamespace

import pytest

from scripts.check_windows_crt import check, pe_imports

ROOT = Path(__file__).resolve().parents[1]
FIXTURE = ROOT / "tests" / "fixtures" / "windows-crt-imports.pe"


def test_pe_reads_normal_and_delay_imports() -> None:
    assert pe_imports(FIXTURE) == ["VCRUNTIME140.dll", "mSvCp140_1.DlL"]


def test_runtime_must_be_beside_each_exe(tmp_path: Path, capsys) -> None:
    nested = tmp_path / "nested"
    nested.mkdir()
    (nested / "program.EXE").write_bytes(FIXTURE.read_bytes())
    (tmp_path / "vcruntime140.dll").touch()
    (nested / "msvcp140_1.dll").touch()

    assert check(tmp_path) == 1
    assert capsys.readouterr().err.splitlines() == [
        f"{Path('nested/program.EXE')}: imports VCRUNTIME140.dll but it is not shipped beside it"
    ]

    (nested / "vcruntime140.dll").touch()
    assert check(tmp_path) == 0


def test_packaged_clients_reject_unshipped_runtime(tmp_path: Path) -> None:
    target = "aarch64-pc-windows-msvc"
    for program in ("ragon-code", "ragon-fetch", "ragon-search"):
        (tmp_path / f"{program}-{target}.gz").write_bytes(gzip.compress(FIXTURE.read_bytes()))
    (tmp_path / "vcruntime140.dll").touch()
    (tmp_path / "msvcp140_1.dll").touch()

    result = subprocess.run(
        [
            sys.executable,
            str(ROOT / "scripts/check_windows_crt.py"),
            str(tmp_path),
            "--client-target",
            target,
        ],
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == 1
    for program in ("ragon-code", "ragon-fetch", "ragon-search"):
        assert (
            f"{program}.exe: imports VCRUNTIME140.dll but it is not shipped beside it"
            in result.stderr
        )
        assert (
            f"{program}.exe: imports mSvCp140_1.DlL but it is not shipped beside it"
            in result.stderr
        )


def test_malformed_pe_fails_the_check(tmp_path: Path, capsys) -> None:
    program = tmp_path / "broken.exe"
    program.write_bytes(b"MZ")
    assert check(tmp_path) == 1
    assert "broken.exe: cannot read PE imports" in capsys.readouterr().err


ADVISOR_UNUSED_PROGRAMS = (
    "setuptools/cli.exe",
    "setuptools/cli-32.exe",
    "setuptools/cli-64.exe",
    "setuptools/cli-arm64.exe",
    "setuptools/gui.exe",
    "setuptools/gui-32.exe",
    "setuptools/gui-64.exe",
    "setuptools/gui-arm64.exe",
    "torch/bin/protoc.exe",
)


@pytest.fixture
def advisor_build(tmp_path, monkeypatch, request):
    # The release-only installer dependency supplies the console launcher and its license.
    license_file = tmp_path / "licenses" / "LICENSE"
    license_file.parent.mkdir()
    license_file.touch()
    pe = FIXTURE.read_bytes()
    launcher = SimpleNamespace(generate=lambda *_: ("ragon-admin.exe", pe))
    monkeypatch.setitem(
        sys.modules, "installer.scripts", SimpleNamespace(Script=lambda *_: launcher)
    )
    monkeypatch.syspath_prepend(str(ROOT / "scripts"))
    spec = importlib.util.spec_from_file_location(
        "package_windows_advisor", ROOT / "scripts/package_windows_advisor.py"
    )
    advisor = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(advisor)
    distribution = SimpleNamespace(files=[license_file], locate_file=lambda path: path)
    monkeypatch.setattr(
        advisor,
        "importlib",
        SimpleNamespace(metadata=SimpleNamespace(distribution=lambda _: distribution)),
    )

    python = tmp_path / "python"
    (python / "Lib/site-packages").mkdir(parents=True)
    (python / "python.exe").write_bytes(pe)
    for name in ("vcruntime140.dll", "msvcp140_1.dll"):
        (python / name).touch()

    def fetch(assets, work):
        with tarfile.open(work / assets[0]["name"], "w:gz") as archive:
            archive.add(python, arcname="python")

    missing = getattr(request, "param", None)

    def pip_run(command, *, check):
        assert check
        if "--target" in command:
            packages = Path(command[command.index("--target") + 1])
            for relative in ADVISOR_UNUSED_PROGRAMS:
                if relative == missing:
                    continue
                program = packages / relative
                program.parent.mkdir(parents=True, exist_ok=True)
                program.write_bytes(pe)
            torch_bin = packages / "torch/bin"
            torch_bin.mkdir(parents=True, exist_ok=True)
            (torch_bin / "torch.dll").touch()
        else:
            assert "wheel" in command
            work = Path(command[command.index("-w") + 1])
            with zipfile.ZipFile(work / "dreamference-test.whl", "w") as wheel:
                wheel.writestr(
                    "dreamference-test.dist-info/entry_points.txt",
                    "[console_scripts]\nragon-admin=dreamference.cli:main\n",
                )

    monkeypatch.setattr(advisor, "fetch", fetch)
    monkeypatch.setattr(advisor, "subprocess", SimpleNamespace(run=pip_run))
    return advisor.build


def test_packed_advisor_passes_windows_crt_check(tmp_path, advisor_build) -> None:
    out = tmp_path / "bin"
    advisor_build(out)
    # The stub launcher imports the same DLLs as the interpreter fixture.
    for name in ("vcruntime140.dll", "msvcp140_1.dll"):
        (out / name).touch()

    assert check(out) == 0
    packages = out / "advisor-runtime/Lib/site-packages"
    assert all(not (packages / relative).exists() for relative in ADVISOR_UNUSED_PROGRAMS)
    assert (packages / "torch/bin/torch.dll").is_file()


@pytest.mark.parametrize("advisor_build", ["torch/bin/protoc.exe"], indirect=True)
def test_packed_advisor_names_missing_program(tmp_path, advisor_build) -> None:
    with pytest.raises(SystemExit) as exc:
        advisor_build(tmp_path / "bin")
    assert (
        exc.value.code
        == "Advisor dependency is missing expected unused program: torch/bin/protoc.exe"
    )


@pytest.mark.xfail(strict=True, raises=AssertionError, reason="bug #6461: the desk check skips addons")
def test_the_desk_bundle_check_step_refuses_an_addon_without_its_runtime(tmp_path: Path) -> None:
    """Run the desk-bundles workflow's own check command over a bundle tree."""
    workflow = (ROOT / ".github/workflows/desk-bundles.yml").read_text(encoding="utf-8")
    command = next(
        line.split()[1:]
        for line in workflow.splitlines()
        if line.strip().startswith("python3 scripts/check_windows_crt.py")
    )
    command = [word for word in command if word != '"$RUNNER_TEMP/desk-crt"']
    pe = (ROOT / "tests/fixtures/windows-crt-imports.pe").read_bytes()
    python = tmp_path / "python"
    python.mkdir()
    (python / "python.exe").write_bytes(pe)
    for name in ("vcruntime140.dll", "msvcp140_1.dll"):
        (python / name).touch()
    addon = tmp_path / "node" / "node_modules" / "@skia-canvas" / "win32-x64"
    addon.mkdir(parents=True)
    (addon / "skia.node").write_bytes(pe)

    result = subprocess.run(
        [sys.executable, *command, str(tmp_path)], cwd=ROOT, capture_output=True, text=True
    )

    assert result.returncode == 1, result.stdout + result.stderr
    assert "skia.node: imports VCRUNTIME140.dll" in result.stderr
