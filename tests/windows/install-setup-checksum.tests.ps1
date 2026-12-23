# The desktop app's installer is checked before anything is installed: the real install.ps1, in a
# Windows PowerShell 5.1 of its own, against a signed stand-in release served over HTTP
# (.github/scripts/fake_release.py, sign_fake_release.py). A Setup exe that changed after the release
# was signed, or that the signed SHA256SUMS does not list, must end the install with an error and
# leave nothing behind; the same release with the right file must install, or the refusals prove
# nothing. The stand-in Setup exe still runs when it is damaged and writes down that it ran.
#
# Needs python and ssh-keygen. Writes only under a temporary folder: -NoPath and -NoSandbox keep the
# user's PATH, the sandbox accounts and the firewall as they are.
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
$Root = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$Temp = Join-Path ([IO.Path]::GetTempPath()) ("ragon-setup-checksum-test-" + [Guid]::NewGuid().ToString("N"))
$Release = Join-Path $Temp "release"
$Keys = Join-Path $Temp "keys"
$Prefix = Join-Path $Temp "prefix"
$ChildTemp = Join-Path $Temp "temp"
$Ran = Join-Path $Temp "setup-ran.txt"
$Tag = "v9.9.9"

function Assert-True($Condition, [string]$What) {
    if (-not $Condition) { throw "FAILED: $What`n--- install.ps1 said ---`n$script:Output" }
    Write-Host "  ok: $What"
}

function New-SignedRelease {
    & python (Join-Path $Root ".github\scripts\sign_fake_release.py") $Release $Keys
    if ($LASTEXITCODE -ne 0) { throw "signing the stand-in release failed" }
}

# Runs install.ps1 as a user does; the exit code, with everything it printed in $script:Output.
function Invoke-Install {
    Remove-Item -LiteralPath $Ran -Force -ErrorAction SilentlyContinue
    $Out = Join-Path $Temp "install.out"
    $Err = Join-Path $Temp "install.err"
    $Arguments = "-NoProfile -ExecutionPolicy Bypass -File `"$(Join-Path $Keys 'install.ps1')`" -Version $Tag -NoPath -NoSandbox"
    $Process = Start-Process -FilePath $PowerShell -ArgumentList $Arguments -NoNewWindow -Wait -PassThru `
        -RedirectStandardOutput $Out -RedirectStandardError $Err
    $script:Output = (@(Get-Content -LiteralPath $Out, $Err) -join "`n")
    return $Process.ExitCode
}

# Every file under the install folder's parent with its hash: what an install changes.
function Get-Installed {
    if (-not (Test-Path -LiteralPath $Prefix)) { return "" }
    return (@(Get-ChildItem -LiteralPath $Prefix -Recurse -Force | Sort-Object FullName | ForEach-Object {
        if ($_.PSIsContainer) { $_.FullName } else { "$($_.FullName) $((Get-FileHash -LiteralPath $_.FullName).Hash)" }
    }) -join "`n")
}

function Assert-Refused([int]$Code, [string]$Reason, [string]$Before) {
    # 5.1 wraps its error text at the window's width.
    $Flat = $script:Output -replace "\s+", " "
    Assert-True ($Code -ne 0) "install.ps1 exits non-zero (got $Code)"
    Assert-True ($Flat.Contains("downloading $SetupName")) "it got as far as the Setup exe"
    Assert-True ($Flat.Contains("ERROR: $Reason; nothing was installed.")) "it says: $Reason"
    Assert-True (-not (Test-Path -LiteralPath $Ran)) "the Setup exe was not run"
    Assert-True ((Get-Installed) -ceq $Before) "no file was added or changed"
    Assert-True (@(Get-ChildItem -LiteralPath $ChildTemp -Force -Filter "ragon-*").Count -eq 0) "the downloads were removed"
}

$Saved = @{}
foreach ($Name in @("RAGON_RELEASE_API", "RAGON_RELEASE_REPO", "RAGON_INSTALL_DIR", "RAGON_TEST_SETUP_RAN",
                     "GH_TOKEN", "GITHUB_TOKEN", "TEMP", "TMP")) {
    $Saved[$Name] = [Environment]::GetEnvironmentVariable($Name)
}
$Server = $null
$Output = ""
try {
    $PowerShell = Join-Path $env:SystemRoot "System32\WindowsPowerShell\v1.0\powershell.exe"
    $Edition = & $PowerShell -NoProfile -Command '$PSVersionTable.PSVersion.ToString(2)'
    Assert-True ($Edition -eq "5.1") "install.ps1 runs under Windows PowerShell 5.1 (got $Edition)"
    New-Item -ItemType Directory -Path $Release, $ChildTemp | Out-Null

    # One small program stands for every .exe of the release.
    $Program = Join-Path $Temp "stand-in.exe"
    $Source = Join-Path $Temp "stand-in.cs"
    [IO.File]::WriteAllText($Source, @'
using System;
using System.IO;
class StandIn {
    static int Main(string[] args) {
        string log = Environment.GetEnvironmentVariable("RAGON_TEST_SETUP_RAN");
        string name = Path.GetFileName(System.Reflection.Assembly.GetExecutingAssembly().Location);
        File.AppendAllText(log, name + " " + String.Join(" ", args) + "\n");
        return 0;
    }
}
'@)
    & (Join-Path $env:SystemRoot "Microsoft.NET\Framework\v4.0.30319\csc.exe") /nologo "/out:$Program" $Source
    if ($LASTEXITCODE -ne 0) { throw "the stand-in program did not compile" }

    $Machine = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
    $Arm = $Machine -eq "ARM64"
    $Target = if ($Arm) { "aarch64-pc-windows-msvc" } else { "x86_64-pc-windows-msvc" }
    $SetupName = "Ragon-Setup-9.9.9-$(if ($Arm) { 'arm64' } else { 'x64' }).exe"
    $Setup = Join-Path $Release $SetupName
    $Sums = ""
    foreach ($Name in @("ragon", "codex-code-mode-host")) {
        $Archive = Join-Path $Release "$Name-$Target.gz"
        $File = [IO.File]::Create($Archive)
        $Gzip = New-Object IO.Compression.GZipStream($File, [IO.Compression.CompressionMode]::Compress)
        $Bytes = [IO.File]::ReadAllBytes($Program)
        $Gzip.Write($Bytes, 0, $Bytes.Length)
        $Gzip.Dispose()
        $File.Dispose()
        $Sums += "$((Get-FileHash -LiteralPath $Archive).Hash.ToLower())  $Name-$Target.gz`n"
    }
    [IO.File]::WriteAllText((Join-Path $Release "ragon-$Target.sha256sums"), $Sums)

    $Listener = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, 0)
    $Listener.Start()
    $Port = $Listener.LocalEndpoint.Port
    $Listener.Stop()
    $Script = Join-Path $Root ".github\scripts\fake_release.py"
    $Server = Start-Process -FilePath python -PassThru -NoNewWindow `
        -ArgumentList "`"$Script`" `"$Release`" $Port dreamference/ragon $Tag" `
        -RedirectStandardOutput (Join-Path $Temp "server.out") -RedirectStandardError (Join-Path $Temp "server.err")
    $Api = "http://127.0.0.1:$Port"
    $Up = $false
    for ($Try = 0; $Try -lt 60 -and -not $Up; $Try++) {
        try { $null = Invoke-RestMethod "$Api/repos/dreamference/ragon/releases/tags/$Tag" -UseBasicParsing; $Up = $true }
        catch { Start-Sleep -Milliseconds 500 }
    }
    if (-not $Up) { throw "the stand-in release server did not start" }

    foreach ($Name in @("RAGON_RELEASE_REPO", "GH_TOKEN", "GITHUB_TOKEN")) { [Environment]::SetEnvironmentVariable($Name, $null) }
    $env:RAGON_RELEASE_API = $Api
    $env:RAGON_INSTALL_DIR = Join-Path $Prefix "bin"
    $env:RAGON_TEST_SETUP_RAN = $Ran
    $env:TEMP = $ChildTemp
    $env:TMP = $ChildTemp

    # Appended to, a program still runs: only the checksum stands between it and the user.
    $Damaged = [IO.File]::ReadAllBytes($Program) + [byte[]](0x21)

    Write-Host "A damaged Setup exe, first install"
    Copy-Item -LiteralPath $Program -Destination $Setup
    New-SignedRelease
    [IO.File]::WriteAllBytes($Setup, $Damaged)
    Assert-Refused (Invoke-Install) "$SetupName does not match its checksum" ""

    Write-Host "The same release with the right Setup exe"
    Copy-Item -Force -LiteralPath $Program -Destination $Setup
    $Code = Invoke-Install
    Assert-True ($Code -eq 0) "install.ps1 exits 0 (got $Code)"
    Assert-True (Test-Path -LiteralPath (Join-Path $Prefix "bin\ragon.exe")) "ragon.exe is installed"
    Assert-True ((Test-Path -LiteralPath $Ran) -and ([IO.File]::ReadAllText($Ran) -ceq "$SetupName /S`n")) "the Setup exe ran once, silently"
    Assert-True (Test-Path -LiteralPath (Join-Path $Prefix "desktop-app")) "the app's record is written"

    Write-Host "A damaged Setup exe over that install"
    $Before = Get-Installed
    [IO.File]::WriteAllBytes($Setup, $Damaged)
    Assert-Refused (Invoke-Install) "$SetupName does not match its checksum" $Before

    Write-Host "A Setup exe the signed SHA256SUMS does not list"
    Remove-Item -LiteralPath $Setup
    New-SignedRelease
    Copy-Item -LiteralPath $Program -Destination $Setup
    $Code = Invoke-Install
    Assert-True ($Code -ne 0) "install.ps1 exits non-zero (got $Code)"
    Assert-True (($Output -replace "\s+", " ").Contains("ERROR: SHA256SUMS has no checksum for $SetupName; nothing was installed.")) "it says the file is not listed"
    Assert-True (-not (Test-Path -LiteralPath $Ran)) "the Setup exe was not run"
    Assert-True ((Get-Installed) -ceq $Before) "no file was added or changed"

    Write-Host "Desktop app checksum checks passed."
} finally {
    if ($Server) { Stop-Process -Id $Server.Id -Force -ErrorAction SilentlyContinue }
    foreach ($Name in $Saved.Keys) { [Environment]::SetEnvironmentVariable($Name, $Saved[$Name]) }
    Remove-Item -LiteralPath $Temp -Recurse -Force -ErrorAction SilentlyContinue
}
