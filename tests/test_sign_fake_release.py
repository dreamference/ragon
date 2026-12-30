"""The signed stand-in release windows.yml installs with install.ps1 (audit row 114).

windows.yml signs the stand-in release with .github/scripts/sign_fake_release.py and runs a patched
copy of install.ps1 against it under Windows PowerShell 5.1, which is where Test-Signature's
`ssh-keygen -Y verify` call is exercised. Here the helper runs for real with the runner's own
ssh-keygen: what it signs verifies under the key it patched into install.ps1, and a SHA256SUMS
changed after signing does not. No PowerShell runs here.
"""

import re
import shutil
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
HELPER = ROOT / ".github" / "scripts" / "sign_fake_release.py"
WINDOWS_YML = ROOT / ".github" / "workflows" / "windows.yml"

pytestmark = pytest.mark.skipif(shutil.which("ssh-keygen") is None, reason="needs ssh-keygen")


def _sign(tmp_path: Path, *extra: str) -> tuple[Path, Path]:
    assets = tmp_path / "assets"
    assets.mkdir()
    (assets / "ragon-x86_64-pc-windows-msvc.gz").write_bytes(b"binary")
    (assets / "ragon-x86_64-pc-windows-msvc.sha256sums").write_text("sums\n")
    subprocess.run(
        [sys.executable, str(HELPER), str(assets), str(tmp_path / "work"), *extra], check=True
    )
    return assets, tmp_path / "work"


def _verify(assets: Path, work: Path, namespace: str = "ragon-release") -> int:
    patched = (work / "install.ps1").read_text(encoding="utf-8")
    key = re.search(r"^\$ReleaseKeys = @\('([^']+)'\)", patched, re.MULTILINE).group(1)
    signers = work / "allowed_signers"
    signers.write_text(f"ragon-release {key}\n")
    with (assets / "SHA256SUMS").open("rb") as message:
        return subprocess.run(
            [
                "ssh-keygen",
                "-Y",
                "verify",
                "-f",
                str(signers),
                "-I",
                "ragon-release",
                "-n",
                namespace,
                "-s",
                str(assets / "SHA256SUMS.sig"),
            ],
            stdin=message,
            # Not pipes: Windows's ssh-keygen never exits from a refused verification whose
            # messages go to a pipe.
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        ).returncode


def test_the_signed_release_verifies_under_the_key_patched_into_install_ps1(tmp_path):
    assets, work = _sign(tmp_path)
    sums = (assets / "SHA256SUMS").read_text()
    assert "ragon-x86_64-pc-windows-msvc.gz" in sums and "SHA256SUMS" not in sums
    assert _verify(assets, work) == 0
    assert _verify(assets, work, namespace="another-namespace") != 0
    # Only the trusted key changed: the rest of the script is the repository's install.ps1.
    original = (ROOT / "install.ps1").read_text(encoding="utf-8")
    patched = (work / "install.ps1").read_text(encoding="utf-8")
    strip = lambda text: re.sub(r"^\$ReleaseKeys = .*$", "", text, flags=re.MULTILINE)  # noqa: E731
    assert strip(original) == strip(patched)
    assert "ragon-release-2026" not in patched


def test_a_sha256sums_changed_after_signing_does_not_verify(tmp_path):
    assets, work = _sign(tmp_path, "--tamper")
    assert "injected-after-signing.zip" in (assets / "SHA256SUMS").read_text()
    assert _verify(assets, work) != 0


def _signing_step(job: str) -> dict:
    """The one step of ``job`` in windows.yml that signs a stand-in release."""
    steps = yaml.safe_load(WINDOWS_YML.read_text())["jobs"][job]["steps"]
    found = [s for s in steps if "sign_fake_release.py" in s.get("run", "")]
    assert len(found) == 1
    return found[0]


def test_windows_yml_installs_a_signed_release_and_refuses_a_tampered_one():
    step = _signing_step("checks")
    assert step["shell"] == "powershell"
    run = step["run"]
    assert '"signed", "tampered"' in run and "--tamper" in run
    assert '-File (Join-Path $work "$case-keys\\install.ps1")' in run
    assert 'throw "a correctly signed release did not install"' in run
    assert 'throw "a release whose SHA256SUMS changed after signing installed"' in run


def test_windows_yml_updates_the_published_release_to_the_programs_it_packaged():
    """The `ragon` job updates to its own build, and a candidate changed after signing is refused."""
    steps = [
        s.get("name") for s in yaml.safe_load(WINDOWS_YML.read_text())["jobs"]["ragon"]["steps"]
    ]
    step = _signing_step("ragon")
    assert steps.index("Package") < steps.index(step["name"])
    run = step["run"]
    assert 'foreach ($case in "changed after signing", "signed")' in run and "--tamper" in run
    assert "Copy-Item -Recurse dist $assets" in run
    test = re.search(r'\$test = "update::(\w+)::(\w+)"', run)
    assert test is not None
    source = (ROOT / "ragon-rs" / "src" / "update.rs").read_text(encoding="utf-8")
    assert f"mod {test[1]} {{" in source and f"fn {test[2]}()" in source
    # Whatever version the run has, the candidate is newer, or the updater has nothing to refuse (#6501).
    assert '$tag = "v999.0.0"' in run and "CANDIDATE" not in run and "inputs.version" not in str(step)
    assert 'throw "the updater was offered nothing newer than' in run
    assert run.index("was offered nothing newer") < run.index("was not refused for its signature")
    assert 'println!("⬆️  Updating Ragon {current} → {latest}")' in source
    # The launcher's harness clears the environment of every test but the variables it names.
    given = set(re.findall(r"\$env:(RAGON_UPDATE_TEST_\w+) =", run))
    harness = (ROOT / "ragon-rs" / "test_home.rs").read_text(encoding="utf-8")
    assert given == set(re.findall(r'given\("(\w+)"\)', source))
    assert given and all(f'"{name}"' in harness for name in given)


def test_a_red_two_account_test_says_why_without_the_accounts():
    """The step printed the names only, so nobody could tell why three tests were red (#5029)."""
    steps = yaml.safe_load(WINDOWS_YML.read_text())["jobs"]["ragon"]["steps"]
    run = next(s for s in steps if s.get("name") == "Sandbox files of two accounts")["run"]
    assert run.index("'^failures:'") < run.index("exit $code")
    hidden = dict(re.findall(r"-replace '([^']+)', '([^']+)'", run))
    said = "rgalice4711-0 S-1-5-21-1-2-3-1001 Aa1!0123456789abcdef0123456789abcdef lets another account in"
    for pattern, instead in hidden.items():
        said = re.sub(pattern, instead.replace("$1", r"\1"), said)
    assert said == "<alice> <account> <password> lets another account in"
    source = (ROOT / "ragon-rs/src/sandbox_share/two_accounts.rs").read_text(encoding="utf-8")
    assert "\"'Aa1!' + [guid]::NewGuid().ToString('N')\"" in source and 'format!("rg{who}{}-{}"' in source
