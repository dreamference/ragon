# est_minutes=40 needs=none platform=windows kit=head
# Work package #4938 on Windows: the programs from an ordinary account, started over ssh or in a plain window.
#
#   runs\4938.ps1 [-Python <python.exe>] [-Ragon <ragon.exe>] [-Parts crates,daemon]
#
# Python: an interpreter with this checkout and its `dev` extra installed. Ragon: a `ragon.exe` of this head, in its package's
# folder; without it the one on PATH is taken. The crates part builds each crate alone, as windows.yml does: the launcher's
# manifest is moved aside for it and put back. Not elevated: an administrator's rights would hide what is tested here. The
# daemon has to outlive the program that starts it, so this script must not run in a job that ends its processes.
param([string]$Python = 'python', [string]$Ragon = '', [string[]]$Parts = @('crates', 'daemon'))
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
$Head = if ($env:RUN_HEAD) { $env:RUN_HEAD } else { 'unknown' }
$Result = 'FAIL'
$Parts = @($Parts | ForEach-Object { $_ -split ',' } | Where-Object { $_ })
$Bad = [Collections.Generic.List[string]]::new()
$Manifest = Join-Path $Root 'ragon-rs\Cargo.toml'
$Aside = "$Manifest.launcher"
# What each crate's log has to show as passed: a test that is gone, skipped or renamed is no pass. #3696 names the seven
# of the supervisor as red under this very token.
$Named = [ordered]@{
  'supervisor'   = @('removing_rules_that_are_not_there_succeeds', 'a_killed_stand_in_is_restarted_with_backoff')
  'skills'       = @('a_link_this_session_may_not_follow_is_named', 'a_bundle_that_escapes_links_out_or_is_too_large_is_refused',
    'bundle_installs_a_file_link_when_symlink_privilege_is_missing', 'zip_installs_a_link_chain_when_symlink_privilege_is_missing',
    'a_local_folder_installs_a_file_link_when_symlink_privilege_is_missing', 'zip_refuses_entries_below_a_link_awaiting_a_copy')
  'airgapped'    = @()
  'names'        = @()
  'node-locator' = @()
  'node-monitor' = @()
}
Push-Location $Root
try {
  # What a program writes to its error stream is no error of this script.
  $ErrorActionPreference = 'Continue'
  if (-not $env:RUN_HEAD -and (Get-Command git -CommandType Application -ErrorAction SilentlyContinue)) {
    $Said = & git rev-parse HEAD 2>$null
    if ($LASTEXITCODE -eq 0) { $Head = "$Said" }
  }
  $Principal = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
  if ($Principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'this window is elevated: start the script in a plain one'
  }
  if ($Parts -contains 'crates') {
    if (-not (Test-Path -LiteralPath $Aside)) { Move-Item -LiteralPath $Manifest -Destination $Aside -ErrorAction Stop }
    foreach ($Crate in $Named.Keys) {
      Write-Host "== $Crate"
      & cargo test --release --no-fail-fast --manifest-path "ragon-rs\$Crate\Cargo.toml" | Tee-Object -Variable Lines | Out-Host
      if ($LASTEXITCODE -ne 0) { $Bad.Add("$Crate exit $LASTEXITCODE") }
      if (@($Lines | Where-Object { "$_" -match '^test result: ok\. [1-9]\d* passed' }).Count -eq 0) { $Bad.Add("$Crate ran no test") }
      foreach ($Name in $Named[$Crate]) {
        if (@($Lines | Where-Object { "$_" -match "^test (\w+::)*$Name \.\.\. ok$" }).Count -ne 1) { $Bad.Add("${Crate}: $Name did not pass") }
      }
    }
  }
  if ($Parts -contains 'daemon') {
    Write-Host '== an update hands the daemon over'
    if (-not $Ragon) { $Ragon = "$((Get-Command ragon.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1).Source)" }
    if (-not $Ragon -or -not (Test-Path -LiteralPath $Ragon)) {
      $Bad.Add('no ragon.exe of this head was given: the daemon part did not run')
    } else {
      $env:RAGON_REQUIRE_CONFORM = '1'
      $env:RAGON_CONFORM_RAGON = (Resolve-Path -LiteralPath $Ragon).ProviderPath
      & $Python -m pytest tests/test_daemon_update.py -q -rs -p no:cacheprovider -o faulthandler_timeout=120 `
        -k 'an_update_hands_a_stopped_daemon_over or a_primary_that_refuses or with_the_switch_off or an_idle_daemon_is_restarted' |
        Tee-Object -Variable Lines | Out-Host
      if ($LASTEXITCODE -ne 0) { $Bad.Add("the daemon tests exit $LASTEXITCODE") }
      if (@($Lines | Where-Object { "$_" -match '^(=+ )?14 passed\b' -and "$_" -notmatch 'skipped' }).Count -ne 1) { $Bad.Add('the daemon tests are not 14 passed') }
    }
  }
  foreach ($Part in 'crates', 'daemon') { if ($Parts -notcontains $Part) { $Bad.Add("the part $Part was left out") } }
  foreach ($Line in $Bad) { Write-Host "NOT as expected: $Line" }
  if ($Bad.Count -eq 0) { $Result = 'PASS' }
} catch {
  Write-Host "$_"
} finally {
  if (Test-Path -LiteralPath $Aside) { Move-Item -LiteralPath $Aside -Destination $Manifest -Force }
  Pop-Location
}
"RUN-RESULT issue=4938 result=$Result platform=windows head=$Head needs=none"
exit [int]($Result -ne 'PASS')
