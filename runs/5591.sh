#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,mac scope=shared tools=python3.11,zsh
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5591 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_kit
select_run_python
ragon=$RUN_KIT/bin/ragon
[[ -x $ragon ]] || ragon=$RUN_KIT/ragon
[[ -x $ragon ]]
source "$RUN_REPO/runs/apart.bash"

"$RUN_PYTHON" - "$fixture" "$ragon" "${apart[@]}" <<'PY' 2>&1 | tee "$RUN_EVIDENCE/cli.log"
import os
from pathlib import Path
import re
import subprocess
import sys
import unittest

fixture, ragon, *apart = sys.argv[1:]
sys.argv[1:] = ["-v"]
home = Path(fixture) / "home"
home.mkdir()
config = home / ".ragon"
config.mkdir(mode=0o700)
env = {
    "PATH": os.environ["PATH"],
    "HOME": str(home),
    "CODEX_HOME": str(config),
    "XDG_CONFIG_HOME": str(home / ".config"),
    "TERM": "dumb",
}

# The public commands named by the issue. The launcher unit test checks the full dispatch list.
PUBLIC = set("node worktree airgapped uninstall threads skill prompt automations browser ide server audit web night content-debug".split())
INTERNAL = set("ide-bridge relay-forward admin-exec ledger notice guard".split())
PLUGIN = {"add", "list", "marketplace", "remove"}


class Cli(unittest.TestCase):
    def run_cli(self, *args, check=True):
        return subprocess.run([*apart, ragon, *args], env=env, cwd=home, capture_output=True,
                              stdin=subprocess.DEVNULL, text=True, timeout=30, check=check)

    def complete_bash(self, *words):
        script = Path(fixture) / "ragon.bash"
        script.write_text(self.run_cli("completion", "bash").stdout)
        run = subprocess.run(
            ["/bin/bash", "-c", """
                source "$1"
                shift
                COMP_WORDS=("$@" "")
                COMP_CWORD=$#
                COMP_LINE="$* "
                COMP_POINT=${#COMP_LINE}
                _ragon ragon "" "${COMP_WORDS[COMP_CWORD-1]}"
                printf '%s\n' "${COMPREPLY[@]}"
            """, "ragon-completion-test", str(script), *words],
            env=env, capture_output=True, text=True, timeout=10,
        )
        return set(run.stdout.splitlines())

    def test_public_help_matches_completions(self):
        help_text = self.run_cli("--help").stdout
        help_names = set(re.findall(r"^  ([\w-]+)(?=\s|$)", help_text, re.M))
        bash_names = self.complete_bash("ragon")
        zsh = self.run_cli("completion", "zsh").stdout
        fish = self.run_cli("completion", "fish").stdout
        for source, names in (("help", help_names), ("bash", bash_names)):
            with self.subTest(source=source, visibility="public"):
                self.assertEqual(PUBLIC - names, set())
            with self.subTest(source=source, visibility="internal"):
                self.assertEqual(INTERNAL & names, set())
        for word in sorted(PUBLIC | INTERNAL):
            with self.subTest(word=word):
                self.assertEqual(bool(re.search(rf"['\"]{word}:", zsh)), word in PUBLIC)
                self.assertEqual(bool(re.search(rf"-a ['\"]?{word}(?:['\"]|\s|$)", fish, re.M)), word in PUBLIC)

    def test_help_dispatch_matches_the_commands_own_help(self):
        for word in ("login", "node", "content-debug", "server", "web", "doctor", "update", "plugin"):
            with self.subTest(word=word):
                direct = self.run_cli(word, "--help", check=False)
                self.assertIn(direct.returncode, (0, 2), direct.stderr)
                self.assertTrue(direct.stdout or direct.stderr)
                help_run = self.run_cli("help", word, check=False)
                self.assertEqual(help_run.returncode, direct.returncode, help_run.stderr)
                self.assertEqual(help_run.stdout, direct.stdout)
                self.assertEqual(help_run.stderr, direct.stderr)

    def test_help_names_ragon_config_path(self):
        out = self.run_cli("--help").stdout
        self.assertIn(".ragon/config.toml", out)
        self.assertNotIn(".codex/config.toml", out)

    def test_bash_plugin_offers_subcommands(self):
        self.assertEqual(PLUGIN - self.complete_bash("ragon", "plugin"), set())

    def test_zsh_plugin_offers_subcommands(self):
        script = Path(fixture) / "ragon.zsh"
        script.write_text(self.run_cli("completion", "zsh").stdout)
        run = subprocess.run(
            ["zsh", "-fc", """
                compdef() { : }
                _describe() { local -a candidates; candidates=("${(@P)4}"); print -rl -- "${candidates[@]%%:*}"; }
                source "$1"
                _ragon__plugin_commands
            """, "ragon-completion-test", str(script)],
            env=env, capture_output=True, text=True, timeout=10, check=True,
        )
        self.assertEqual(PLUGIN - set(run.stdout.splitlines()), set())

    def test_fish_completion_uses_ragon_branding(self):
        self.assertNotIn("this version of Codex", self.run_cli("completion", "fish").stdout)

    def test_cloud_lists_only_through_a_ragon_primary(self):
        for command in ("cloud", "cloud-tasks"):
            with self.subTest(command=command):
                run = self.run_cli(command, "list", check=False)
                output = run.stdout + run.stderr
                self.assertNotEqual(run.returncode, 0, output)
                self.assertIn("Cloud tasks require a Ragon primary", output)
                self.assertIn("ragon login --primary", output)
                self.assertNotRegex(output, r"ChatGPT|codex login")


unittest.main()
PY
finish_run
