#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,mac scope=shared tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5592 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_kit
select_run_python
ragon=$RUN_KIT/bin/ragon
[[ -x $ragon ]] || ragon=$RUN_KIT/ragon
[[ -x $ragon ]]
source "$RUN_REPO/runs/apart.bash"

"$RUN_PYTHON" - "$fixture" "$ragon" "${apart[@]}" <<'PY' 2>&1 | tee "$RUN_EVIDENCE/doctor.log"
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

fixture, ragon, *apart = sys.argv[1:]
sys.argv[1:] = ["-v"]


class Doctor(unittest.TestCase):
    def setUp(self):
        self.home = Path(tempfile.mkdtemp(dir=fixture))
        self.config = self.home / ".ragon"
        self.config.mkdir(mode=0o700)

    def run_cli(self, *args):
        env = {
            "PATH": os.environ["PATH"],
            "HOME": str(self.home),
            "CODEX_HOME": str(self.config),
            "XDG_CONFIG_HOME": str(self.home / ".config"),
            "TERM": "dumb",
        }
        return subprocess.run([*apart, ragon, *args], env=env, cwd=self.home,
                              stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30)

    def doctor(self, *args):
        run = self.run_cli("doctor", *args)
        # Doctor may exit 1 when the report diagnoses a failure in the fixture.
        self.assertIn(run.returncode, (0, 1), run.stderr)
        return run.stdout

    def test_signed_out_json_parses(self):
        self.assertIn("schemaVersion", json.loads(self.doctor("--json")))

    def test_signed_in_json_parses(self):
        key = "fixture-only"
        binding = {
            "primary_id": "test", "primary_name": "test", "authority_sha256": "a" * 64,
            "kind": "key", "key_mark": hashlib.sha256(b"ragon api key\0" + key.encode()).hexdigest()[:32],
        }
        for name, value in (("primary.json", binding), ("auth.json", {"OPENAI_API_KEY": key})):
            path = self.config / name
            path.write_text(json.dumps(value))
            path.chmod(0o600)
        self.assertIn("Account: signed in", self.doctor())
        self.assertIn("schemaVersion", json.loads(self.doctor("--json")))

    def test_help_starts_with_help_in_both_forms(self):
        for flag in ("--help", "-h"):
            with self.subTest(flag=flag):
                out = self.doctor(flag)
                self.assertIn("Usage: ragon doctor", out)
                self.assertNotIn("Account:", out)

    def test_flags_before_doctor_leave_stdout_clean(self):
        for flag in ("--help", "-h", "--version", "-V"):
            with self.subTest(flag=flag):
                direct = self.run_cli(flag)
                prefixed = self.run_cli(flag, "doctor")
                self.assertEqual(prefixed.returncode, 0, prefixed.stderr)
                self.assertEqual(prefixed.stdout, direct.stdout)
        prefixed = self.run_cli("--json", "doctor")
        self.assertEqual(prefixed.returncode, 2, prefixed.stderr)
        self.assertEqual(prefixed.stdout, "")

    def test_plain_report_has_account_and_ragon_branding(self):
        out = self.doctor()
        self.assertIn("Account: not signed in", out)
        self.assertIn("Ragon Doctor", out)
        self.assertNotIn("bundled Codex package", out)


unittest.main()
PY
finish_run
