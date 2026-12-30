# est_minutes=45 needs=none platform=windows scope=platform-specific kit=none tools=git,cargo,python3
# covers: A launcher integration test skips the real Windows Root store.
. "$PSScriptRoot/common.ps1"
Invoke-IssueRun '4699' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $items = @(Get-ChildItem -LiteralPath $source -Force -Name |
        Where-Object { $_ -notin @('.git', 'codex', 'ragon-engine') })
    $checkout = Copy-RunSource $items
    $prepare = Join-Path $fixture 'prepare.py'
    $program = @'
import json
import subprocess
import sys
from pathlib import Path

from dreamference.runner.codex_branded_builder import (
    CODEX_RELEASE_TAG, CodexBrandedBuilder, RELEASE_PROFILE_OVERRIDES,
)

checkout, fixture = map(Path, sys.argv[1:])
codex = checkout / "codex"
url = subprocess.check_output(
    ["git", "config", "-f", str(checkout / ".gitmodules"), "submodule.codex.url"], text=True
).strip()
subprocess.run(["git", "init", "-q", str(codex)], check=True)
subprocess.run(
    ["git", "-C", str(codex), "fetch", "-q", "--depth", "1", url, f"refs/tags/{CODEX_RELEASE_TAG}"],
    check=True,
)
subprocess.run(["git", "-C", str(codex), "checkout", "-q", "--detach", "FETCH_HEAD"], check=True)
export = fixture / "src"
if not CodexBrandedBuilder.prepare_source(str(export)):
    sys.exit("Could not prepare the launcher workspace")
v8 = CodexBrandedBuilder.fetch_rusty_v8(str(export))
if not v8:
    sys.exit("Could not verify the V8 build input")
(fixture / "codex-env.json").write_text(json.dumps({**RELEASE_PROFILE_OVERRIDES, **v8}))
'@
    [IO.File]::WriteAllText($prepare, $program)
    $oldPythonPath = $env:PYTHONPATH
    $oldHome = $env:HOME
    $env:PYTHONPATH = $checkout
    $env:HOME = $fixture
    Push-Location -LiteralPath $checkout
    try {
        Invoke-Logged 'prepare.log' 'python3' @($prepare, $checkout, $fixture)
    } finally {
        Pop-Location
        $env:PYTHONPATH = $oldPythonPath
        $env:HOME = $oldHome
    }
    $settings = Get-Content -Raw -LiteralPath (Join-Path $fixture 'codex-env.json') | ConvertFrom-Json
    foreach ($setting in $settings.PSObject.Properties) {
        [Environment]::SetEnvironmentVariable($setting.Name, [string]$setting.Value, 'Process')
    }
    if (-not $env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '6' }
    $test = 'an_integration_test_imports_nothing_into_the_accounts_root_store'
    Push-Location -LiteralPath (Join-Path $fixture 'src/codex-rs')
    try {
        Invoke-Logged 'tests.log' 'cargo' @(
            'test', '--release', '-p', 'ragon-launcher', '--test', 'trust_import_windows',
            '--', '--exact', $test
        )
    } finally {
        Pop-Location
    }
    if ((Get-Content -LiteralPath (Join-Path $evidence 'tests.log')) -notcontains "test $test ... ok") {
        throw 'The Windows trust-import test did not pass'
    }
}
