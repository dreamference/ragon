"""Release checks read the imports of the actual PE payloads."""

import gzip
import subprocess
import sys
from pathlib import Path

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
        [sys.executable, str(ROOT / "scripts/check_windows_crt.py"), str(tmp_path),
         "--client-target", target],
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == 1
    for program in ("ragon-code", "ragon-fetch", "ragon-search"):
        assert f"{program}.exe: imports VCRUNTIME140.dll but it is not shipped beside it" in result.stderr
        assert f"{program}.exe: imports mSvCp140_1.DlL but it is not shipped beside it" in result.stderr


def test_malformed_pe_fails_the_check(tmp_path: Path, capsys) -> None:
    program = tmp_path / "broken.exe"
    program.write_bytes(b"MZ")
    assert check(tmp_path) == 1
    assert "broken.exe: cannot read PE imports" in capsys.readouterr().err
