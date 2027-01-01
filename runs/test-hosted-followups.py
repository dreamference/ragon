"""Exercise the hosted artifact and Codex inventory fixture checks."""

import gzip
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


RUNS = Path(__file__).resolve().parent


class HostedFollowupTests(unittest.TestCase):
    """Use a disposable artifact folder and Git repository for fixture checks."""

    def setUp(self) -> None:
        """Create a folder for one test."""
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)

    def verify_binary(self, mutate: bool) -> subprocess.CompletedProcess:
        """Run the same archive selection used before GitHub signature verification."""
        build = self.root / "build"
        build.mkdir()
        binary = build / "ragon-aarch64-unknown-linux-gnu.gz"
        binary.write_bytes(gzip.compress(b"\x7fELFtest fixture", mtime=0))
        digest = hashlib.sha256(binary.read_bytes()).hexdigest()
        subjects = self.root / "subjects.sha256"
        subjects.write_text(f"{digest}  ./ragon-binaries/{binary.name}\n", encoding="utf-8")
        if mutate:
            binary.write_bytes(gzip.compress(b"\x7fELFwrong", mtime=0))
        return subprocess.run(
            [sys.executable, RUNS / "5010.py", build, subjects, self.root / "binary.sha256"],
            capture_output=True, text=True, check=False,
        )

    def test_exact_hosted_archive(self) -> None:
        """Save both digests for a packaged executable that matches the subject."""
        result = self.verify_binary(mutate=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue((self.root / "binary.sha256").is_file())
        self.assertTrue((self.root / "unpacked.sha256").is_file())

    def test_wrong_hosted_archive(self) -> None:
        """Reject a valid compressed executable with different bytes."""
        result = self.verify_binary(mutate=True)
        self.assertEqual(result.returncode, 1)
        self.assertIn("Hosted checksum mismatch", result.stderr)
        self.assertFalse((self.root / "binary.sha256").exists())

    def audit(self, mutate: bool) -> subprocess.CompletedProcess:
        """Run the inventory at a real Git commit with a selected skip-list fixture."""
        env = dict(os.environ, GIT_AUTHOR_NAME="Fixture", GIT_COMMITTER_NAME="Fixture",
                   GIT_AUTHOR_EMAIL="fixture@example.invalid", GIT_COMMITTER_EMAIL="fixture@example.invalid")

        def git(*args: str) -> str:
            return subprocess.check_output(["git", "-C", self.root, *args], env=env, text=True).strip()

        git("init", "--quiet")
        test = self.root / "codex-rs/crate/tests/integration.rs"
        test.parent.mkdir(parents=True)
        test.write_text("#[ignore]\n#[test]\nfn integration() {}\n", encoding="utf-8")
        git("add", ".")
        git("-c", "commit.gpgsign=false", "commit", "--quiet", "-m", "Pinned fixture")
        config = self.root / "skips.toml"
        pinned_config = (RUNS.parent / "codex-tests/ragon-skips.toml").read_text(encoding="utf-8")
        if mutate:
            pinned_config = pinned_config.replace("# env-exec-server:", "# Invalid heading:")
        config.write_text(pinned_config, encoding="utf-8")
        return subprocess.run(
            [sys.executable, RUNS / "5546.py", self.root, git("rev-parse", "HEAD"), config, self.root],
            capture_output=True, text=True, check=False,
        )

    def test_pinned_inventory(self) -> None:
        """Inventory the line's environment selectors and a real pinned Rust marker."""
        result = self.audit(mutate=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("15 skip groups and 6 environment selectors", result.stdout)
        self.assertIn("integration.rs:1:#[ignore]", (self.root / "rust-markers.txt").read_text())

    def test_unnamed_skip_group(self) -> None:
        """Reject a skip whose classification cannot be traced to a group."""
        result = self.audit(mutate=True)
        self.assertEqual(result.returncode, 1)
        self.assertIn("unique named group", result.stderr)


    def browser_receipt(self, wrong: bool) -> subprocess.CompletedProcess:
        """Check the shell preflight gate with test-program output fixtures."""
        kit = self.root / "kit"
        programs = kit / "browser-proof"
        programs.mkdir(parents=True)
        head = "0" * 40
        (kit / "manifest.json").write_text(
            json.dumps({"head": head, "platform": "linux"}), encoding="utf-8"
        )
        chrome = self.root / "chrome"
        chrome.touch(mode=0o700)
        for name in ("real_chromium_smoke", "ragon_browser"):
            program = programs / name
            count = 0 if wrong else 1
            program.write_text(
                "#!/bin/bash\n"
                "printf 'test %s ... ok\n' \"$2\"\n"
                "echo 'background suppression on, reused profile: launched and closed'\n"
                f"echo 'test result: ok. {count} passed; 0 failed; 0 ignored; 0 measured; 1 filtered out'\n",
                encoding="utf-8",
            )
            program.chmod(0o700)
        env = dict(os.environ, RUN_REPO=str(RUNS.parent), RUN_EVIDENCE=str(self.root / "evidence"),
                   RUN_PLATFORM="linux", RUN_ISSUE="5013", RUN_HEAD=head, RUN_KIT=str(kit),
                   RUN_CHROMIUM=str(chrome))
        return subprocess.run(
            ["bash", RUNS / "5013.sh"], env=env, capture_output=True, text=True, check=False,
        )

    def test_browser_smoke_reports_remaining_proof(self) -> None:
        """Accept each successful smoke observation while leaving the issue open."""
        result = self.browser_receipt(wrong=False)
        self.assertEqual(result.returncode, 75, result.stdout + result.stderr)
        self.assertEqual(result.stdout.count("PASS "), 6)
        self.assertIn("BLOCKED: native smoke passed", result.stdout)

    def test_browser_smoke_zero_passes_fails(self) -> None:
        """A test program's zero exit status alone cannot prove the selected case."""
        result = self.browser_receipt(wrong=True)
        self.assertEqual(result.returncode, 1)
        self.assertIn("RUN-RESULT issue=5013 result=FAIL", result.stdout)


if __name__ == "__main__":
    unittest.main(verbosity=2)
