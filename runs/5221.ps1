# est_minutes=45 needs=none platform=windows scope=platform-specific kit=none tools=git,cargo,python3
. "$PSScriptRoot/common.ps1"
Invoke-IssueRun '5221' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $items = @(Get-ChildItem -LiteralPath $source -Force -Name |
        Where-Object { $_ -notin @('.git', 'codex', 'ragon-engine') })
    $checkout = Copy-RunSource $items
    $env:CARGO_TARGET_DIR = Join-Path $fixture 'target'
    $env:CARGO_INCREMENTAL = '0'
    $editor = 'an_editor_named_without_a_folder_does_not_come_from_the_project'
    $manifest = Join-Path $checkout 'ragon-rs/automations-cli/Cargo.toml'
    # ragon-rs is part of a workspace only in the launcher's export; cargo finds no root above this crate.
    $member = Join-Path $checkout 'ragon-rs/Cargo.toml'
    $aside = Join-Path $fixture 'ragon-rs.Cargo.toml'
    Move-Item -LiteralPath $member -Destination $aside
    Invoke-Logged 'automations.log' cargo.exe @('test', '--manifest-path', $manifest, '--test', 'cli', '--', '--exact', $editor)
    Move-Item -LiteralPath $aside -Destination $member
    Assert-CargoPass 'automations.log' $editor

    $prepare = Join-Path $fixture 'prepare.py'
    @'
import json
import os
import subprocess
import sys
from pathlib import Path

checkout, fixture = map(Path, sys.argv[1:])
os.environ["HOME"] = os.environ["USERPROFILE"] = str(fixture)
os.chdir(checkout)
sys.path.insert(0, str(checkout))
from dreamference.runner.codex_branded_builder import (
    CODEX_RELEASE_TAG, CodexBrandedBuilder, RELEASE_PROFILE_OVERRIDES,
)

codex = checkout / "codex"
url = subprocess.check_output(
    ["git", "config", "-f", ".gitmodules", "submodule.codex.url"], text=True
).strip()
subprocess.run(["git", "init", "-q", str(codex)], check=True)
git = ["git", "-C", str(codex)]
subprocess.run([*git, "fetch", "-q", "--depth", "1", url, f"refs/tags/{CODEX_RELEASE_TAG}"], check=True)
subprocess.run([*git, "checkout", "-q", "--detach", "FETCH_HEAD"], check=True)
export = fixture / "src"
if not CodexBrandedBuilder.prepare_source(str(export)):
    sys.exit("Could not prepare the launcher workspace")
v8 = CodexBrandedBuilder.fetch_rusty_v8(str(export))
if not v8:
    sys.exit("Could not verify the V8 build input")
(fixture / "codex-env.json").write_text(json.dumps({**RELEASE_PROFILE_OVERRIDES, **v8}))
'@ | Set-Content -LiteralPath $prepare -Encoding utf8 -ErrorAction Stop
    # The builder prints signs that the console's own code page does not have.
    $env:PYTHONUTF8 = '1'
    $env:PYTHONIOENCODING = 'utf-8'
    Invoke-Logged 'prepare.log' python3 @($prepare, $checkout, $fixture)
    $settings = Get-Content -Raw -LiteralPath (Join-Path $fixture 'codex-env.json') | ConvertFrom-Json
    foreach ($setting in $settings.PSObject.Properties) {
        [Environment]::SetEnvironmentVariable($setting.Name, [string]$setting.Value, 'Process')
    }

    Push-Location -LiteralPath (Join-Path $fixture 'src/codex-rs')
    try {
        foreach ($case in @('knows_no_editor_below_a_folder_that_is_not_full',
                'takes_a_windows_name_with_its_ending_as_it_is',
                'takes_no_editor_from_a_relative_entry_of_the_path')) {
            $name = "ide_install::tests::ide_install_$case"
            Invoke-Logged "$case.log" cargo.exe @('test', '--release', '-p', 'ragon-launcher', '--lib', '--', '--exact', $name)
            Assert-CargoPass "$case.log" $name
        }
    } finally {
        Pop-Location
    }
}
