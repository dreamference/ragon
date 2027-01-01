"""Offline release-step tests with a synthetic checksum list and a disposable bucket."""

import base64
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import pytest
import yaml

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/scoop_manifest.py"
WORKFLOW = ROOT / ".github/workflows/release.yml"
TARGETS = {"64bit": "x86_64-pc-windows-msvc", "arm64": "aarch64-pc-windows-msvc"}
GH = """#!/bin/bash
set -eu
printf '%s\n' "$2" >> calls
case "$2" in
  repos/dreamference/ragon/releases/latest) [[ "$GH_TOKEN" == read-fixture ]]; echo "$LATEST" ;;
  repos/dreamference/scoop-bucket/git/trees/main?recursive=1) [[ "$GH_TOKEN" == fixture ]]; echo "$BUCKET_SHA" ;;
  --method)
    [[ "$GH_TOKEN" == fixture && "$3" == PUT && "$4" == repos/dreamference/scoop-bucket/contents/bucket/ragon.json ]]
    cat > request.json
    ;;
  *) exit 99 ;;
esac
"""


def _supports_gnu_base64() -> bool:
    """Return whether `base64 -w0 FILE`, the release step's call, prints one encoded line."""
    binary = shutil.which("base64")
    if binary is None:
        return False
    content = b"scoop" * 40
    with tempfile.TemporaryDirectory() as temp:
        (Path(temp) / "scoop-ragon.json").write_bytes(content)
        probe = subprocess.run(
            [binary, "-w0", "scoop-ragon.json"],
            cwd=temp,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            check=False,
            timeout=5,
        )
    return probe.returncode == 0 and probe.stdout == base64.b64encode(content)


@pytest.mark.skipif(sys.platform == "win32", reason="uses a POSIX base64 stand-in")
@pytest.mark.xfail(
    strict=True,
    raises=subprocess.TimeoutExpired,
    reason="bug #5209: a slow BSD base64 probe times out before it can refuse the arguments",
)
def test_base64_probe_can_report_bsd_refusal_after_slow_startup(
    tmp_path, monkeypatch, charge_child_startup
):
    binary = tmp_path / "base64"
    marker = tmp_path / "base64-called"
    binary.write_text('#!/bin/sh\n: > "$SCOOP_PROBE_MARKER"\nexit 64\n', encoding="utf-8")
    binary.chmod(0o700)
    monkeypatch.setenv("PATH", str(tmp_path), prepend=os.pathsep)
    monkeypatch.setenv("SCOOP_PROBE_MARKER", str(marker))
    charge_child_startup(5, lambda args: args[0] == str(binary))

    assert not _supports_gnu_base64()
    assert marker.is_file()


@unittest.skipIf(sys.platform == "win32", "runs Ubuntu release.yml bash steps")
@unittest.skipUnless(shutil.which("jq"), "the release step needs jq")
class ScoopManifestTests(unittest.TestCase):
    """Run the exact release shell step with no credentials or HTTP calls."""

    def setUp(self) -> None:
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.work = Path(temp.name)
        workflow = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))
        steps = workflow["jobs"]["release"]["steps"]
        self.step = next(step for step in steps if step.get("name") == "Publish Scoop manifest")
        script = self.work / "source/scripts/scoop_manifest.py"
        script.parent.mkdir(parents=True)
        shutil.copyfile(SCRIPT, script)
        fake_gh = self.work / "gh"
        fake_gh.write_text(GH, encoding="utf-8")
        fake_gh.chmod(0o700)
        self.sums = {}
        for target in TARGETS.values():
            for program in ("ragon", "codex-code-mode-host", "ragon-search"):
                asset = f"{program}-{target}.gz"
                self.sums[asset] = hashlib.sha256(asset.encode()).hexdigest()
        # The step's python3 is this interpreter. Its folder stays off PATH: a system one also
        # holds a jq, which would hide the one a test puts on the caller's PATH.
        python3 = self.work / "python3"
        interpreter = Path(sys.executable).as_posix()
        python3.write_text(f'#!/bin/sh\nexec "{interpreter}" "$@"\n', encoding="utf-8")
        python3.chmod(0o700)
        self.sums_file = self.work / "every-file.sha256"
        self.sums_file.write_text(
            "".join(f"{digest}  {asset}\n" for asset, digest in self.sums.items()),
            encoding="utf-8",
        )

    def run_step(self, **overrides: str) -> subprocess.CompletedProcess:
        """Run with only synthetic environment variables."""
        caller_path = os.environ.get("PATH", os.defpath)
        env = {
            "PATH": os.pathsep.join((str(self.work), caller_path)),
            "GH_TOKEN": "fixture",
            "RELEASE_READ_TOKEN": "read-fixture",
            "DRAFT": "false",
            "PRERELEASE": "false",
            "BUILD_WINDOWS": "true",
            "GITHUB_REPOSITORY": "dreamference/ragon",
            "VERSION": "0.9.12",
            "TAG": "v0.9.12",
            "LATEST": "v0.9.12",
            "BUCKET_SHA": "",
        }
        return subprocess.run(
            ["bash", "--noprofile", "--norc", "-eo", "pipefail", "-c", self.step["run"]],
            env=env | overrides,
            cwd=self.work,
            text=True,
            capture_output=True,
            check=False,
        )

    def test_publishes_signed_hashes_and_executable_names(self) -> None:
        """Enable publishing and verify both create and update payloads."""
        if not _supports_gnu_base64():
            self.skipTest("the release step uses GNU base64 -w0 (Linux runner)")
        for sha in ("", "b" * 40):
            with self.subTest(sha=sha):
                result = self.run_step(BUCKET_SHA=sha)
                self.assertEqual(result.returncode, 0, result.stderr)
                request = json.loads((self.work / "request.json").read_text(encoding="utf-8"))
                self.assertEqual(request["branch"], "main")
                self.assertEqual(request.get("sha"), sha or None)
                manifest = json.loads(base64.b64decode(request["content"]))
                self.assertEqual(manifest["version"], "0.9.12")
                self.assertEqual(set(manifest["architecture"]), set(TARGETS))
                for arch, target in TARGETS.items():
                    package = manifest["architecture"][arch]
                    prefix = "https://github.com/dreamference/ragon/releases/download/v0.9.12/"
                    programs = ("ragon", "codex-code-mode-host", "ragon-search")
                    stems = [f"{program}-{target}" for program in programs]
                    assets = [f"{stem}.gz" for stem in stems]
                    self.assertEqual(package["url"], [prefix + asset for asset in assets])
                    self.assertEqual(package["hash"], [self.sums[asset] for asset in assets])
                    self.assertEqual(package["bin"], ["ragon.exe", "ragon-search.exe"])
                    self.assertEqual(
                        package["pre_install"],
                        [
                            f'Rename-Item -LiteralPath "$dir\\{stem}" -NewName "{program}.exe"'
                            " -ErrorAction Stop"
                            for stem, program in zip(stems, programs, strict=True)
                        ],
                    )

    def test_missing_token_succeeds_without_reading_release_or_bucket(self) -> None:
        """Prove the step succeeds with zero GitHub calls when disabled."""
        self.sums_file.unlink()
        result = self.run_step(GH_TOKEN="")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("SCOOP_BUCKET_TOKEN is not set", result.stdout)
        self.assertFalse((self.work / "calls").exists())

    def test_ineligible_release_never_writes_bucket(self) -> None:
        """Keep drafts, candidates, non-Windows builds and older stable tags out."""
        for overrides in (
            {"DRAFT": "true"},
            {"PRERELEASE": "true"},
            {"VERSION": "0.9.12-rc.1"},
            {"BUILD_WINDOWS": "false"},
            {"LATEST": "v0.9.13"},
        ):
            with self.subTest(overrides=overrides):
                result = self.run_step(**overrides)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn("Scoop publish skipped", result.stdout)
                self.assertFalse((self.work / "request.json").exists())

    def test_invalid_signed_sums_never_write_bucket(self) -> None:
        """Refuse absent, duplicate or invalid required hashes before publication."""
        baseline = self.sums_file.read_text(encoding="utf-8")
        line = baseline.splitlines(keepends=True)[0]
        for sums in (
            baseline.removeprefix(line),
            baseline + line,
            baseline.replace(line[:64], "bad"),
        ):
            with self.subTest(sums=sums):
                self.sums_file.write_text(sums, encoding="utf-8")
                result = self.run_step()
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("Expected exactly one SHA-256 entry", result.stderr)
                self.assertFalse((self.work / "request.json").exists())

    def test_caller_path_reaches_step_and_bsd_base64_skips_publish(self) -> None:
        """Find tools on caller PATH behind fake gh, and skip publish on BSD base64."""
        real_jq = shutil.which("jq")
        assert real_jq is not None
        extra_bin = self.work / "extra-bin"
        extra_bin.mkdir()
        jq_marker = self.work / "jq-called"
        jq_wrap = extra_bin / "jq"
        jq_wrap.write_text(
            f'#!/bin/sh\n: > "{jq_marker}"\nexec "{real_jq}" "$@"\n',
            encoding="utf-8",
        )
        jq_wrap.chmod(0o755)
        decoy_gh = extra_bin / "gh"
        decoy_gh.write_text("#!/bin/sh\nexit 98\n", encoding="utf-8")
        decoy_gh.chmod(0o755)

        caller_path = f"{extra_bin}{os.pathsep}{os.environ.get('PATH', os.defpath)}"
        with patch.dict(os.environ, {"PATH": caller_path}):
            result = self.run_step()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(jq_marker.is_file())

        real_base64 = shutil.which("base64")
        assert real_base64 is not None
        # Older BSD tools refuse -w0; newer ones take it on stdin but refuse a file name.
        for name, refused in (("flag", '[ "${1:-}" = "-w0" ]'), ("file", '[ "$#" -gt 1 ]')):
            with self.subTest(refuses=name):
                bsd_bin = self.work / f"bsd-{name}"
                bsd_bin.mkdir()
                bsd_base64 = bsd_bin / "base64"
                bsd_base64.write_text(
                    "#!/bin/sh\n"
                    f"if {refused}; then\n"
                    '  echo "base64: invalid argument" >&2\n'
                    "  exit 64\n"
                    "fi\n"
                    f'exec "{real_base64}" "$@"\n',
                    encoding="utf-8",
                )
                bsd_base64.chmod(0o755)
                bsd_path = f"{bsd_bin}{os.pathsep}{os.environ.get('PATH', os.defpath)}"
                with (
                    patch.dict(os.environ, {"PATH": bsd_path}),
                    self.assertRaisesRegex(unittest.SkipTest, "GNU base64 -w0"),
                ):
                    self.test_publishes_signed_hashes_and_executable_names()


if __name__ == "__main__":
    unittest.main()
