"""The release's asset-name gate (scripts/release_asset_check.py)."""

import importlib.util
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent


@pytest.fixture(scope="module")
def check():
    sys.path.insert(0, str(ROOT / "scripts"))  # its import of promotion_checksums
    spec = importlib.util.spec_from_file_location(
        "release_asset_check", str(ROOT / "scripts" / "release_asset_check.py")
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _setup(tmp_path: Path, previous: list[str], present: list[str]) -> list[str]:
    (tmp_path / "prev.txt").write_text("\n".join(previous) + "\n", encoding="utf-8")
    art = tmp_path / "art"
    (art / "deb").mkdir(parents=True)
    for name in present:
        (art / name).write_text("x", encoding="utf-8")
    return [
        "--version",
        "0.9.3",
        "--previous-version",
        "0.9.2",
        "--previous-assets",
        str(tmp_path / "prev.txt"),
        "--files",
        str(art),
    ]


def test_version_is_substituted_and_a_complete_set_passes(check, tmp_path, capsys):
    args = _setup(
        tmp_path,
        ["ragon-0.9.2-x86_64.tar.gz", "SHA256SUMS"],
        ["ragon-0.9.3-x86_64.tar.gz", "SHA256SUMS"],
    )
    assert check.main(args) == 0


def test_a_missing_asset_fails_and_is_named(check, tmp_path, capsys):
    args = _setup(tmp_path, ["a-0.9.2.dmg", "b-0.9.2.deb"], ["b-0.9.3.deb"])
    assert check.main(args) == 1
    assert "a-0.9.3.dmg" in capsys.readouterr().out


def test_allow_fewer_prints_which_and_passes(check, tmp_path, capsys):
    args = _setup(tmp_path, ["a-0.9.2.dmg"], [])
    assert check.main([*args, "--allow-fewer"]) == 0
    assert "a-0.9.3.dmg" in capsys.readouterr().out


def _release(tmp_path: Path, files: dict[str, bytes]) -> tuple[list[str], Path]:
    """A release on disk: ``files`` under art/, a SHA256SUMS written as the workflow does, its signature."""
    import hashlib

    args = _setup(tmp_path, [*files, "SHA256SUMS", "SHA256SUMS.sig"], [])
    art = tmp_path / "art"
    for name, data in files.items():
        (art / name).write_bytes(data)
    sums = tmp_path / "SHA256SUMS"
    sums.write_text("".join(f"{hashlib.sha256(d).hexdigest()}  {n}\n" for n, d in files.items()))
    (tmp_path / "SHA256SUMS.sig").write_text("sig")
    args[args.index("0.9.3")] = "0.9.2"  # same version: the names carry over unchanged
    return [*args, "--extra", str(sums), str(tmp_path / "SHA256SUMS.sig")], sums


def _run(args: list[str]) -> subprocess.CompletedProcess:
    return subprocess.run(
        ["python3", str(ROOT / "scripts" / "release_asset_check.py"), *args],
        capture_output=True,
        text=True,
    )


def test_a_complete_release_with_matching_sums_passes(tmp_path):
    args, _ = _release(tmp_path, {"a-0.9.2.whl": b"wheel", "b-0.9.2.deb": b"deb"})
    done = _run(args)
    assert done.returncode == 0, done.stdout


def test_extra_files_that_do_not_exist_fail(tmp_path):
    args, _sums = _release(tmp_path, {"a-0.9.2.whl": b"wheel"})
    (tmp_path / "SHA256SUMS.sig").unlink()
    done = _run(args)
    assert done.returncode == 1
    assert "SHA256SUMS.sig does not exist" in done.stdout


def test_a_zero_byte_archive_fails(tmp_path):
    args, _ = _release(tmp_path, {"a-0.9.2.whl": b"", "b-0.9.2.deb": b"deb"})
    done = _run(args)
    assert done.returncode == 1
    assert "a-0.9.2.whl is empty" in done.stdout


def test_a_file_missing_from_sha256sums_fails(tmp_path):
    args, sums = _release(tmp_path, {"a-0.9.2.whl": b"wheel", "b-0.9.2.deb": b"deb"})
    sums.write_text(
        "".join(line + "\n" for line in sums.read_text().splitlines() if "b-0.9.2.deb" not in line)
    )
    done = _run(args)
    assert done.returncode == 1
    assert "SHA256SUMS does not list b-0.9.2.deb" in done.stdout


def test_a_file_whose_digest_differs_from_sha256sums_fails(tmp_path):
    args, _ = _release(tmp_path, {"a-0.9.2.whl": b"wheel"})
    (tmp_path / "art" / "a-0.9.2.whl").write_bytes(b"tampered")
    done = _run(args)
    assert done.returncode == 1
    assert "different digest for a-0.9.2.whl" in done.stdout


def test_a_sha256sums_line_without_a_file_fails(tmp_path):
    args, sums = _release(tmp_path, {"a-0.9.2.whl": b"wheel"})
    sums.write_text(sums.read_text() + "0" * 64 + "  ghost-0.9.2.whl\n")
    done = _run(args)
    assert done.returncode == 1
    assert "lists ghost-0.9.2.whl" in done.stdout


def test_extra_assets_in_the_new_release_are_fine(check):
    assert check.missing_assets(["a-1.0"], ["a-1.1", "new"], "1.0", "1.1") == []


@pytest.mark.parametrize(
    ("previous", "new", "missing"),
    [
        (["vscode-{}.vsix", "jetbrains-{}-signed.zip"], ["vscode-{}.vsix"], []),
        (["vscode-{}.vsix"], [], ["vscode-{}.vsix"]),
        (["vscode-{}.vsix", "jetbrains-{}-signed.zip"], [], ["vscode-{}.vsix"]),
        (["jetbrains-{}.zip"], [], ["jetbrains-{}.zip"]),
        (["jetbrains-{}-signed.zip.sig"], [], ["jetbrains-{}-signed.zip.sig"]),
        (["jetbrains-{}-eap-signed.zip"], [], ["jetbrains-{}-eap-signed.zip"]),
    ],
)
def test_the_separately_approved_plugin_is_not_required(check, tmp_path, previous, new, missing):
    old, have, lacks = (
        [f"ragon-{name.format(version)}" for name in names]
        for names, version in ((previous, "0.9.13"), (new, "0.9.14"), (missing, "0.9.14"))
    )
    assert check.missing_assets(old, have, "0.9.13", "0.9.14") == lacks
    args = _setup(tmp_path, old, have)
    done = _run([*args, "--previous-version", "0.9.13", "--version", "0.9.14"])
    assert done.returncode == (1 if missing else 0), done.stdout + done.stderr
    assert all(name in done.stdout for name in lacks)


def test_rc_names_are_accepted_in_the_pep440_and_deb_spellings(check):
    # The builders write a pre-release as 0.9.9rc1 in the Python files and 0.9.9~rc.1 in the deb.
    previous = [
        "dreamference-0.9.8.1-py3-none-any.whl",
        "dreamference-0.9.8.1.tar.gz",
        "ragon_0.9.8.1_arm64.deb",
    ]
    new = [
        "dreamference-0.9.9rc1-py3-none-any.whl",
        "dreamference-0.9.9rc1.tar.gz",
        "ragon_0.9.9~rc.1_arm64.deb",
    ]
    assert check.missing_assets(previous, new, "0.9.8.1", "0.9.9-rc.1") == []


def test_rc_names_in_the_raw_spelling_are_still_accepted(check):
    previous = ["dreamference-0.9.8.1.tar.gz", "ragon_0.9.8.1_arm64.deb"]
    new = ["dreamference-0.9.9-rc.1.tar.gz", "ragon_0.9.9-rc.1_arm64.deb"]
    assert check.missing_assets(previous, new, "0.9.8.1", "0.9.9-rc.1") == []


def test_a_truly_missing_rc_asset_is_still_reported(check):
    previous = ["dreamference-0.9.8.1-py3-none-any.whl", "ragon_0.9.8.1_arm64.deb", "a-0.9.8.1.dmg"]
    new = ["dreamference-0.9.9rc1-py3-none-any.whl", "ragon_0.9.9~rc.1_arm64.deb"]
    assert check.missing_assets(previous, new, "0.9.8.1", "0.9.9-rc.1") == ["a-0.9.9-rc.1.dmg"]


def test_a_deb_is_not_accepted_under_the_pep440_spelling(check):
    # The spellings are per file kind: a .deb named 0.9.9rc1 is not the deb the maker writes.
    previous = ["ragon_0.9.8.1_arm64.deb"]
    new = ["ragon_0.9.9rc1_arm64.deb"]
    assert check.missing_assets(previous, new, "0.9.8.1", "0.9.9-rc.1") == [
        "ragon_0.9.9-rc.1_arm64.deb"
    ]


def test_a_full_release_keeps_its_single_spelling(check):
    previous = ["dreamference-0.9.8.1-py3-none-any.whl", "ragon_0.9.8.1_arm64.deb"]
    assert (
        check.missing_assets(
            previous,
            ["dreamference-0.9.9-py3-none-any.whl", "ragon_0.9.9_arm64.deb"],
            "0.9.8.1",
            "0.9.9",
        )
        == []
    )
    assert check.missing_assets(
        previous, ["dreamference-0.9.9rc1-py3-none-any.whl"], "0.9.8.1", "0.9.9"
    ) == [
        "dreamference-0.9.9-py3-none-any.whl",
        "ragon_0.9.9_arm64.deb",
    ]


def test_a_pre_release_deb_is_accepted_under_the_name_the_host_publishes(check):
    # The deb is built as 0.9.9~rc.1; the release job renames it to 0.9.9.rc.1 before the check, and
    # GitHub publishes it under that name.
    previous = ["ragon_0.9.8.1_arm64.deb"]
    new = ["ragon_0.9.9.rc.1_arm64.deb"]
    assert check.missing_assets(previous, new, "0.9.8.1", "0.9.9-rc.1") == []


def test_a_pre_release_deb_from_a_previous_pre_release_is_accepted_when_published(check):
    # rc.2 compares with rc.1 as GitHub lists it (dotted), not as the maker wrote it.
    previous = ["ragon_0.9.9.rc.1_arm64.deb"]
    new = ["ragon_0.9.9.rc.2_arm64.deb"]
    assert check.missing_assets(previous, new, "0.9.9-rc.1", "0.9.9-rc.2") == []


def test_a_missing_published_deb_is_still_reported(check):
    previous = ["ragon_0.9.8.1_arm64.deb", "a-0.9.8.1.dmg"]
    new = ["ragon_0.9.9.rc.1_arm64.deb"]
    assert check.missing_assets(previous, new, "0.9.8.1", "0.9.9-rc.1") == ["a-0.9.9-rc.1.dmg"]


def _bash_with_mapfile() -> str | None:
    """A bash that has `mapfile` (bash 4 or later), as on the release job's Ubuntu runner, or None.

    macOS's /bin/bash is 3.2, which has no `mapfile`; Homebrew's bash is tried before giving up.
    """
    for bash in ("bash", "/opt/homebrew/bin/bash", "/usr/local/bin/bash"):
        try:
            done = subprocess.run([bash, "-c", "type mapfile"], capture_output=True, check=False)
        except OSError:
            continue
        if done.returncode == 0:
            return bash
    return None


def test_the_rename_step_names_a_tilde_deb_as_the_host_publishes_it(tmp_path):
    # Runs the release job's "Name the files as the host publishes them" step as GitHub runs it.
    step = next(
        s
        for s in yaml.safe_load(
            (ROOT / ".github" / "workflows" / "release.yml").read_text(encoding="utf-8")
        )["jobs"]["release"]["steps"]
        if s.get("name") == "Name the files as the host publishes them"
    )
    bash = _bash_with_mapfile()
    if bash is None:
        pytest.skip(
            "the step runs on the release job's Ubuntu runner; no bash 4 here for its mapfile (macOS has 3.2)"
        )
    deb_dir = tmp_path / "artifacts" / "desktop-bundles"
    deb_dir.mkdir(parents=True)
    (deb_dir / "ragon_0.9.9~rc.1_arm64.deb").write_bytes(b"deb")
    (tmp_path / "artifacts" / "wheel.whl").write_bytes(b"whl")
    subprocess.run(
        [bash, "-eo", "pipefail", "-c", step["run"]],
        cwd=tmp_path,
        check=True,
        capture_output=True,
    )
    names = sorted(p.name for p in (tmp_path / "artifacts").rglob("*") if p.is_file())
    assert names == ["ragon_0.9.9.rc.1_arm64.deb", "wheel.whl"]


def test_a_required_name_the_previous_release_lacked_fails_until_present(check, tmp_path, capsys):
    zip_name = "ragon-engine-0.9.3-windows-gfx1151.zip"
    args = [*_setup(tmp_path, ["a-0.9.2.whl"], ["a-0.9.3.whl"]), "--require", zip_name]
    assert check.main(args) == 1
    assert zip_name in capsys.readouterr().out
    (tmp_path / "art" / zip_name).write_text("x", encoding="utf-8")
    assert check.main(args) == 0


def test_the_release_requires_both_node_engines():
    text = (ROOT / ".github" / "workflows" / "release.yml").read_text(encoding="utf-8")
    assert '--require "ragon-engine-${VERSION}-windows-gfx1151.zip"' in text
    assert '--require "ragon-engine-macos-arm64-${VERSION}.tar.gz"' in text


def test_a_weekly_beta_is_accepted_in_its_pep440_and_deb_spellings(check):
    previous = ["dreamference-0.9.10.1-py3-none-any.whl", "ragon_0.9.10.1_arm64.deb"]
    new = ["dreamference-0.9.11b1-py3-none-any.whl", "ragon_0.9.11.beta.1_arm64.deb"]
    assert check.missing_assets(previous, new, "0.9.10.1", "0.9.11-beta.1") == []
    assert check._deb("0.9.11-beta.1") == "0.9.11~beta.1"


def test_without_windows_skips_only_the_windows_assets(check, tmp_path, capsys):
    previous = [
        "a-0.9.2.whl",
        "install.sh",
        "install.ps1",
        "fit.ps1",
        "ragon-x86_64-pc-windows-msvc.gz",
        "Ragon-Setup-0.9.2-x64.exe",
    ]
    args = [*_setup(tmp_path, previous, ["a-0.9.3.whl"]), "--without-windows"]
    assert check.main(args) == 1
    out = capsys.readouterr().out
    assert "install.sh" in out and "4 Windows assets" in out and "ps1" not in out
    (tmp_path / "art" / "install.sh").write_text("x", encoding="utf-8")
    assert check.main(args) == 0
    # Without the flag the Windows assets are expected again.
    assert check.main(args[:-1]) == 1


@pytest.mark.parametrize(
    "name",
    ["install.ps1", "fit.ps1", "Ragon-Setup-0.9.3-x64.exe", "ragon-x86_64-pc-windows-msvc.gz"],
)
def test_without_windows_fails_on_a_windows_file_in_the_new_release(check, tmp_path, capsys, name):
    args = [*_setup(tmp_path, ["a-0.9.2.whl"], ["a-0.9.3.whl", name]), "--without-windows"]
    assert check.main(args) == 1
    assert f"Windows files in a release built without Windows: {name}" in capsys.readouterr().out


def test_without_windows_skips_the_sidecar_assets(check, tmp_path, capsys):
    name = "ragon-sidecars-0.9.2-windows-x86_64.zip"
    assert check.is_windows_asset(name)
    args = _setup(tmp_path, ["a-0.9.2.whl", name], ["a-0.9.3.whl"])
    assert check.main([*args, "--without-windows"]) == 0, capsys.readouterr().out
    assert check.main(args) == 1


def test_without_deb_drops_only_that_architectures_previous_deb(check, tmp_path):
    args = _setup(
        tmp_path, ["ragon_0.9.2_arm64.deb", "ragon_0.9.2_amd64.deb"], ["ragon_0.9.3_amd64.deb"]
    )
    assert check.main(args) == 1
    assert check.main([*args, "--without-deb", "arm64"]) == 0
    assert check.main([*args, "--without-deb", "arm64", "--without-deb", "amd64"]) == 0


@pytest.mark.parametrize("changed", [False, True])
def test_a_program_may_be_listed_by_its_target_alone(tmp_path, changed):
    import hashlib

    program, listed = "ragon-x86_64-apple-darwin.gz", "ragon-x86_64-apple-darwin.sha256sums"
    line = f"{hashlib.sha256(b'program').hexdigest()}  {program}\n"
    args, _ = _release(tmp_path, {listed: line.encode()})
    (tmp_path / "art" / program).write_bytes(b"changed" if changed else b"program")
    done = subprocess.run(
        ["python3", str(ROOT / "scripts" / "release_asset_check.py"), *args],
        capture_output=True,
        text=True,
        check=False,
    )
    assert done.returncode == int(changed), done.stdout
    assert (f"different digest for {program}" in done.stdout) == changed
