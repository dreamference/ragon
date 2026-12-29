# Run script of #5331: the workflow's step for the standalone crates builds and passes.
# est_minutes=6 needs=none platform=windows kit=none scope=platform-specific
# Windows only; with cargo and Git for Windows. The step's text is read from the workflow and run as it stands.
$Repo = Split-Path -Parent $PSScriptRoot
$Head = (& git -C $Repo rev-parse HEAD 2>$null)
if (-not $Head) { $Head = "unknown" }
$Text = [IO.File]::ReadAllText((Join-Path $Repo ".github\workflows\windows.yml")).Replace("`r`n", "`n")
$Step = [regex]::Match($Text, "(?m)^      - name: Test the launcher's standalone crates\n        shell: bash\n        run: \|\n((?:          .*\n|\n)+)")
if (-not $Step.Success) { throw "windows.yml has no step for the standalone crates" }
$Temp = Join-Path ([IO.Path]::GetTempPath()) ("ragon-5331-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $Temp | Out-Null
$File = Join-Path $Temp "step.sh"
[IO.File]::WriteAllText($File, ($Step.Groups[1].Value -replace "(?m)^          ", ""))
$Bash = Join-Path (Split-Path -Parent (Split-Path -Parent (Get-Command git.exe).Source)) "bin\bash.exe"
$Saved = $env:RUNNER_TEMP
Push-Location $Repo
try {
    $env:RUNNER_TEMP = $Temp.Replace("\", "/")
    & $Bash --noprofile --norc -eo pipefail $File.Replace("\", "/")
    $Code = if ($LASTEXITCODE -eq 0) { 0 } else { 1 }
} finally {
    Pop-Location
    $env:RUNNER_TEMP = $Saved
    Remove-Item -LiteralPath $Temp -Recurse -Force
}
$Result = if ($Code -eq 0) { "PASS" } else { "FAIL" }
Write-Output "RUN-RESULT issue=5331 result=$Result platform=windows head=$Head needs=none"
exit $Code
