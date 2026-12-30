# Builds the kit runs/5580.ps1 wants, on a Windows build host, from a prepared Codex test export
# (CodexBrandedBuilder.prepare_source, reset_workspace_version, apply_test_overlay). Needs cargo,
# Python, the MSVC tools, and the pinned cargo-nextest, zstd and embeddable Python given by path.
# Runs no test.
param(
    [Parameter(Mandatory = $true)][string]$Export,   # the export's codex-rs
    [Parameter(Mandatory = $true)][string]$Target,
    [Parameter(Mandatory = $true)][string]$Nextest,  # cargo-nextest.exe
    [Parameter(Mandatory = $true)][string]$Zstd,
    [Parameter(Mandatory = $true)][string]$PythonZip,  # the embeddable Python: one test starts `python`
    [Parameter(Mandatory = $true)][string]$Out       # the kit folder, made anew
)
$ErrorActionPreference = 'Stop'
$VsWhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$Vs = & $VsWhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (-not $Vs) { throw 'no MSVC x64 tools' }
$Dev = Join-Path $Vs 'Common7\Tools\VsDevCmd.bat'
foreach ($Line in (& cmd.exe /d /s /c "`"$Dev`" -no_logo -arch=x64 -host_arch=x64 >nul && set")) {
    if ($Line -match '^(INCLUDE|LIB|LIBPATH|PATH|VC\w+|Windows\w+|UCRT\w+|UniversalCRTSdkDir)=(.*)$') {
        [Environment]::SetEnvironmentVariable($Matches[1], $Matches[2], 'Process')
    }
}
$env:PATH = "$(Split-Path -Parent $Nextest);$HOME\.cargo\bin;$env:PATH"
$env:CARGO_TARGET_DIR = $Target
$env:CARGO_PROFILE_CI_TEST_DEBUG = 'false'
$env:CARGO_PROFILE_CI_TEST_STRIP = 'debuginfo'
$env:RAGON_UPSTREAM_TESTS = '1'
Remove-Item -Recurse -Force $Out -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force "$Out\bin", "$Out\ws\.config", "$Out\ws\windows-sandbox-rs" | Out-Null
Set-Location $Export
& cargo build --profile ci-test -p codex-windows-sandbox --bins
if ($LASTEXITCODE) { throw 'the helper programs did not build' }
$Raw = "$Out\raw.tar.zst"
& cargo nextest archive --cargo-profile ci-test -p codex-windows-sandbox --archive-file $Raw
if ($LASTEXITCODE) { throw 'the test archive did not build' }
& $Zstd -d -f -q $Raw -o "$Out\raw.tar"
if ($LASTEXITCODE) { throw 'zstd failed' }

# The helpers and the Visual C++ runtime go beside the test programs inside the archive.
$Crt = Get-ChildItem (Join-Path $Vs 'VC\Redist\MSVC') -Recurse -File -Filter *.dll |
    Where-Object { $_.FullName -match '\\x64\\Microsoft\.VC\d+\.CRT\\' }
$Files = @("$Target\ci-test\codex-windows-sandbox-setup.exe", "$Target\ci-test\codex-command-runner.exe") + $Crt.FullName
$Append = @'
import os, sys, tarfile
with tarfile.open(sys.argv[1], "a") as tar:
    have = set(tar.getnames())
    for prefix in ("target/ci-test", "target/ci-test/deps"):
        for path in sys.argv[2:]:
            name = f"{prefix}/{os.path.basename(path)}"
            if name not in have:
                tar.add(path, arcname=name)
'@
Set-Content -Encoding utf8 "$Out\append.py" $Append
& python "$Out\append.py" "$Out\raw.tar" @Files
if ($LASTEXITCODE) { throw 'appending the helpers failed' }
& $Zstd -1 -f -q "$Out\raw.tar" -o "$Out\sandbox-nextest.tar.zst"
if ($LASTEXITCODE) { throw 'zstd failed' }
Remove-Item -Force $Raw, "$Out\raw.tar", "$Out\append.py"
Copy-Item $Nextest "$Out\bin\cargo-nextest.exe"
$Crt | Copy-Item -Destination "$Out\bin"
Copy-Item "$Export\Cargo.toml" "$Out\ws\Cargo.toml"
Copy-Item "$Export\.config\nextest.toml" "$Out\ws\.config\nextest.toml"
Copy-Item "$Export\windows-sandbox-rs\Cargo.toml" "$Out\ws\windows-sandbox-rs\Cargo.toml"
Expand-Archive -LiteralPath $PythonZip -DestinationPath "$Out\python" -Force
Write-Output "kit: $Out"
