"""Exercise the Homebrew publisher without a live tap or release."""

import base64
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

PUBLISHER = Path(__file__).resolve().parents[1] / "scripts" / "publish_homebrew.sh"
BINARIES = ("ragon", "codex-code-mode-host", "ragon-search", "ragon-fetch", "ragon-code")
TARGETS = ("aarch64-apple-darwin", "x86_64-apple-darwin")
VERSION = "0.9.12"


@unittest.skipIf(sys.platform == "win32", "runs Ubuntu release.yml bash steps")
@unittest.skipUnless(shutil.which("jq"), "the script needs jq")
class HomebrewReleaseTest(unittest.TestCase):
    """Run the release script against an isolated, recording gh stub."""

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.sums = self.root / "SHA256SUMS"
        self.payload = self.root / "payload.json"
        self.calls = self.root / "calls"
        gh = self.root / "gh"
        gh.write_text("""#!/bin/bash
set -eu
printf '%s\n' "$*" >> calls
case "$2" in
    repos/dreamference/ragon/releases/latest) echo "$LATEST" ;;
    repos/dreamference/homebrew-tap/git/trees/main*) printf '%s\n' "$TREE" ;;
    --method)
        path=repos/dreamference/homebrew-tap/contents/Formula/ragon.rb
        [[ "$*" == "api --method PUT $path --input - --jq .content.path" ]]
        cat > payload.json
        echo 'Formula/ragon.rb'
        ;;
    *) exit 99 ;;
esac
""")
        gh.chmod(0o755)
        self.env = {
            "HOME": str(self.root),
            "PATH": f"{self.root}{os.pathsep}{os.environ.get('PATH', os.defpath)}",
            "LATEST": f"v{VERSION}",
            "TREE": '{"truncated": false, "tree": [{"path": "README.md", "sha": "readme"}]}',
            "HOMEBREW_TAP_TOKEN": "fixture",
            "RELEASE_READ_TOKEN": "fixture",
        }
        assets = [f"{binary}-{target}.gz" for target in TARGETS for binary in BINARIES]
        self.digests = {name: hashlib.sha256(name.encode()).hexdigest() for name in assets}
        self.sums.write_text(
            "".join(f"{digest}  {name}\n" for name, digest in self.digests.items())
        )

    def publish(self, *flags):
        return subprocess.run(
            ["bash", str(PUBLISHER), *flags, VERSION, self.sums.name],
            cwd=self.root,
            env=self.env,
            capture_output=True,
            text=True,
            check=False,
        )

    def read_payload(self):
        return json.loads(self.payload.read_text())

    def test_the_formula_brings_the_automations_runner_where_the_release_has_it(self):
        command = ["bash", str(PUBLISHER), "--formula", VERSION, str(self.sums)]
        runner = 'resource "ragon-automation-run-one" do'
        before = subprocess.run(command, env=self.env, capture_output=True, text=True, check=True)
        self.assertNotIn(runner, before.stdout)
        with self.sums.open("a") as sums:
            for target in TARGETS:
                sums.write(f"{'a' * 64}  ragon-automation-run-one-{target}.gz\n")
        after = subprocess.run(command, env=self.env, capture_output=True, text=True, check=True)
        self.assertEqual(after.stdout.count(runner), len(TARGETS))

    def test_missing_token_skips_without_accessing_the_tap(self):
        del self.env["HOMEBREW_TAP_TOKEN"]
        self.sums.unlink()
        result = self.publish()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("HOMEBREW_TAP_TOKEN is not set", result.stdout)
        self.assertFalse(self.calls.exists())

    def test_formula_only_prints_the_published_formula_without_token_or_tap(self):
        self.publish()
        published = base64.b64decode(self.read_payload()["content"]).decode()
        self.calls.unlink()
        for name in ("HOMEBREW_TAP_TOKEN", "RELEASE_READ_TOKEN"):
            del self.env[name]
        self.env["LATEST"] = "v0.9.13"
        result = self.publish("--formula")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, published)
        self.assertFalse(self.calls.exists())

    def test_formula_only_fails_without_a_mac_client_or_with_a_broken_sum(self):
        name = "ragon-search-x86_64-apple-darwin.gz"
        broken = self.sums.read_text().replace(self.digests[name], "not-a-sum")
        for sums in ("", broken):
            with self.subTest(sums=sums[:10]):
                self.sums.write_text(sums)
                result = self.publish("--formula")
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(result.stdout, "")
                self.assertIn("::error::", result.stderr)

    def test_no_mac_client_skips_without_accessing_the_tap(self):
        self.sums.write_text("")
        result = self.publish()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("no macOS terminal client", result.stdout)
        self.assertFalse(self.calls.exists())

    def test_older_stable_release_does_not_replace_the_formula(self):
        self.env["LATEST"] = "v0.9.13"
        result = self.publish()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("latest stable release", result.stdout)
        self.assertFalse(self.payload.exists())

    def test_publish_uses_exact_signed_sum_for_every_release_asset(self):
        result = self.publish()
        self.assertEqual(result.returncode, 0, result.stderr)
        payload = self.read_payload()
        self.assertEqual(payload["branch"], "main")
        self.assertNotIn("sha", payload)
        formula = base64.b64decode(payload["content"]).decode()
        self.assertIn(f'version "{VERSION}"', formula)
        for arch, target in zip(("arm", "intel"), TARGETS, strict=True):
            block = formula.split(f"  on_{arch} do\n")[1].split("\n  end")[0]
            for binary in BINARIES:
                name = f"{binary}-{target}.gz"
                url = f"https://github.com/dreamference/ragon/releases/download/v{VERSION}/{name}"
                self.assertRegex(
                    block, rf'{re.escape(url)}", using: \w+\n\s+sha256 "{self.digests[name]}"'
                )

    def test_formula_marks_the_keg_as_managed(self):
        result = self.publish()
        self.assertEqual(result.returncode, 0, result.stderr)
        formula = base64.b64decode(self.read_payload()["content"]).decode()
        self.assertIn('(libexec/".ragon-homebrew-managed").write', formula)
        self.assertNotIn('[ "${1-}" = update ]', formula)

    def test_formula_supplies_the_keg_code_index_as_a_default(self):
        result = self.publish()
        self.assertEqual(result.returncode, 0, result.stderr)
        formula = base64.b64decode(self.read_payload()["content"]).decode()
        self.assertIn('if [ -z "${RAGON_CODE_BIN+x}" ]; then', formula)
        self.assertIn('export RAGON_CODE_BIN=#{(libexec/"ragon-code").to_s.shellescape}', formula)

    def test_update_supplies_the_existing_formula_blob(self):
        self.env["TREE"] = '{"tree": [{"path": "Formula/ragon.rb", "sha": "old-blob"}]}'
        result = self.publish()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.read_payload()["sha"], "old-blob")

    def test_missing_or_duplicate_sum_stops_publication(self):
        name = "ragon-code-x86_64-apple-darwin.gz"
        original = self.sums.read_text()
        row = f"{self.digests[name]}  {name}\n"
        for sums in (original.replace(row, ""), original + row):
            with self.subTest(sums=sums[-90:]):
                self.sums.write_text(sums)
                result = self.publish()
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(f"one signed SHA256 checksum for {name}", result.stderr)
                self.assertFalse(self.payload.exists())


if __name__ == "__main__":
    unittest.main()
