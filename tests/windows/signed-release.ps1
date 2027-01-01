# A signed stand-in release and the real install.ps1 run against it, for the tests/windows/*.tests.ps1
# that load this file (`. (Join-Path $PSScriptRoot "signed-release.ps1")`). The release is made by
# .github/scripts/fake_release.py and sign_fake_release.py; install.ps1 runs in a Windows PowerShell
# 5.1 of its own. The stand-in programs run and write down that they ran, also when damaged.
#
# Needs python and ssh-keygen. Everything is written under one temporary folder, $Temp, and
# Close-StandIn removes it and gives the environment variables back.
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
$Root = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$Temp = Join-Path ([IO.Path]::GetTempPath()) ("ragon-signed-release-test-" + [Guid]::NewGuid().ToString("N"))
$Release = Join-Path $Temp "release"
$Keys = Join-Path $Temp "keys"
$Installer = Join-Path $Keys "install.ps1"
$Prefix = Join-Path $Temp "prefix"
$ChildTemp = Join-Path $Temp "temp"
$Ran = Join-Path $Temp "setup-ran.txt"
$ServerLog = Join-Path $Temp "server.err"
$Program = Join-Path $Temp "stand-in.exe"
$PowerShell = Join-Path $env:SystemRoot "System32\WindowsPowerShell\v1.0\powershell.exe"
$Tag = "v9.9.9"
$Machine = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
$Target = if ($Machine -eq "ARM64") { "aarch64-pc-windows-msvc" } else { "x86_64-pc-windows-msvc" }
$SetupName = "Ragon-Setup-9.9.9-$(if ($Machine -eq 'ARM64') { 'arm64' } else { 'x64' }).exe"
$Setup = Join-Path $Release $SetupName
$SumsName = "ragon-$Target.sha256sums"
$Server = $null
$Output = ""
$Saved = @{}

function Assert-True($Condition, [string]$What) {
    if (-not $Condition) { throw "FAILED: $What`n--- install.ps1 said ---`n$script:Output" }
    Write-Host "  ok: $What"
}

function New-SignedRelease {
    & python (Join-Path $Root ".github\scripts\sign_fake_release.py") $Release $Keys
    if ($LASTEXITCODE -ne 0) { throw "signing the stand-in release failed" }
}

# The release's client programs, each holding $Bytes, and the per-target checksums that match them.
function Set-ClientAssets([byte[]]$Bytes) {
    $Sums = ""
    foreach ($Name in @("ragon", "codex-code-mode-host")) {
        $Archive = Join-Path $Release "$Name-$Target.gz"
        $File = [IO.File]::Create($Archive)
        $Gzip = New-Object IO.Compression.GZipStream($File, [IO.Compression.CompressionMode]::Compress)
        $Gzip.Write($Bytes, 0, $Bytes.Length)
        $Gzip.Dispose()
        $File.Dispose()
        $Sums += "$((Get-FileHash -LiteralPath $Archive).Hash.ToLower())  $Name-$Target.gz`n"
    }
    [IO.File]::WriteAllText((Join-Path $Release $SumsName), $Sums)
}

# The whole release as it should be: client programs, Setup exe, signed SHA256SUMS.
function Reset-Release {
    Set-ClientAssets ([IO.File]::ReadAllBytes($Program))
    Copy-Item -Force -LiteralPath $Program -Destination $Setup
    New-SignedRelease
}

# The stand-in program compiled, the client programs in the release folder, and the installer's
# environment pointed at the temporary folder. $Damaged is the program with a byte appended: it still
# runs, so only a checksum stands between it and the user.
function Open-StandIn {
    foreach ($Name in @("RAGON_RELEASE_API", "RAGON_RELEASE_REPO", "RAGON_INSTALL_DIR", "RAGON_TEST_SETUP_RAN", "RAGON_TEST_SETUP_EXIT",
                         "GH_TOKEN", "GITHUB_TOKEN", "TEMP", "TMP")) {
        $script:Saved[$Name] = [Environment]::GetEnvironmentVariable($Name)
    }
    $Edition = & $PowerShell -NoProfile -Command '$PSVersionTable.PSVersion.ToString(2)'
    Assert-True ($Edition -eq "5.1") "install.ps1 runs under Windows PowerShell 5.1 (got $Edition)"
    New-Item -ItemType Directory -Path $Release, $ChildTemp | Out-Null

    # One small program stands for every .exe of the release.
    $Code = Join-Path $Temp "stand-in.cs"
    [IO.File]::WriteAllText($Code, @'
using System;
using System.IO;
class StandIn {
    static int Main(string[] args) {
        string log = Environment.GetEnvironmentVariable("RAGON_TEST_SETUP_RAN");
        string self = System.Reflection.Assembly.GetExecutingAssembly().Location;
        string name = Path.GetFileName(self);
        // The installed client knows the command; a node's copy (current\bin) is of an earlier release.
        if (String.Join(" ", args) == "node features") {
            if (self.IndexOf("\\current\\", StringComparison.OrdinalIgnoreCase) >= 0) return 2;
            Console.WriteLine("{\"node_pairing_v2\": " + (Environment.GetEnvironmentVariable("RAGON_TEST_PAIRING") ?? "true") + "}");
            return 0;
        }
        // NSIS takes the raw, unquoted text after /D= as the directory.
        string raw = System.Text.RegularExpressions.Regex.Replace(
            Environment.CommandLine, @"^(?:""[^""]*""|[^ \t]+)[ \t]*", "");
        File.AppendAllText(log, name + " " + raw + "\n");
        // The app's Setup alone can be told to fail.
        int code = 0;
        if (name.StartsWith("Ragon-Setup-")) int.TryParse(Environment.GetEnvironmentVariable("RAGON_TEST_SETUP_EXIT"), out code);
        return code;
    }
}
'@)
    & (Join-Path $env:SystemRoot "Microsoft.NET\Framework\v4.0.30319\csc.exe") /nologo "/out:$Program" $Code
    if ($LASTEXITCODE -ne 0) { throw "the stand-in program did not compile" }
    $script:Damaged = [IO.File]::ReadAllBytes($Program) + [byte[]](0x21)
    Set-ClientAssets ([IO.File]::ReadAllBytes($Program))

    foreach ($Name in @("RAGON_RELEASE_REPO", "GH_TOKEN", "GITHUB_TOKEN")) { [Environment]::SetEnvironmentVariable($Name, $null) }
    $env:RAGON_INSTALL_DIR = Join-Path $Prefix "bin"
    $env:RAGON_TEST_SETUP_RAN = $Ran
    $env:RAGON_TEST_SETUP_EXIT = $null
    $env:TEMP = $ChildTemp
    $env:TMP = $ChildTemp
}

# Serves the release folder as GitHub's release API, on a free port, and points install.ps1 at it.
function Start-ReleaseServer {
    $Listener = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, 0)
    $Listener.Start()
    $Port = $Listener.LocalEndpoint.Port
    $Listener.Stop()
    $Script = Join-Path $Root ".github\scripts\fake_release.py"
    $script:Server = Start-Process -FilePath python -PassThru -NoNewWindow `
        -ArgumentList "`"$Script`" `"$Release`" $Port dreamference/ragon $Tag" `
        -RedirectStandardOutput (Join-Path $Temp "server.out") -RedirectStandardError $ServerLog
    $env:RAGON_RELEASE_API = "http://127.0.0.1:$Port"
    for ($Try = 0; $Try -lt 60; $Try++) {
        try {
            $null = Invoke-RestMethod "$env:RAGON_RELEASE_API/repos/dreamference/ragon/releases/tags/$Tag" -UseBasicParsing
            return
        } catch { Start-Sleep -Milliseconds 500 }
    }
    throw "the stand-in release server did not start"
}

# The server stops; RAGON_RELEASE_API still names its port, where nothing listens now.
function Stop-ReleaseServer {
    if (-not $script:Server) { return }
    Stop-Process -Id $script:Server.Id -Force -ErrorAction SilentlyContinue
    $null = $script:Server.WaitForExit(10000)
    $script:Server = $null
}

# The requests the server has logged so far, one line each.
function Get-Requests { return @(Get-Content -LiteralPath $ServerLog | Where-Object { $_ -match '"GET ' }) }

# Runs install.ps1 as a user does; the exit code, with everything it printed in $script:Output.
# -NoSandbox always: it keeps the sandbox accounts and the firewall as they are.
function Invoke-Install([string]$Arguments, [string]$Script = $Installer) {
    Remove-Item -LiteralPath $Ran -Force -ErrorAction SilentlyContinue
    $Out = Join-Path $Temp "install.out"
    $Err = Join-Path $Temp "install.err"
    $Process = Start-Process -FilePath $PowerShell -NoNewWindow -Wait -PassThru `
        -ArgumentList "-NoProfile -ExecutionPolicy Bypass -File `"$Script`" -NoSandbox $Arguments" `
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

# 5.1 wraps its error text at the window's width, so spaces and line ends count the same.
function Test-Said([string]$Text) { return ($script:Output -replace "\s+", " ").Contains($Text) }

# The install ended with an error that holds $Message, and left everything as it was ($Before).
function Assert-Refused([int]$Code, [string]$Message, [string]$Before = "") {
    Assert-True ($Code -ne 0) "install.ps1 exits non-zero (got $Code)"
    Assert-True (Test-Said "ERROR: ") "it reports an error"
    Assert-True (Test-Said $Message) "it says: $Message"
    Assert-True (-not (Test-Path -LiteralPath $Ran)) "the Setup exe was not run"
    Assert-True ((Get-Installed) -ceq $Before) "no file was added or changed"
    Assert-True (@(Get-ChildItem -LiteralPath $ChildTemp -Force -Filter "ragon-*").Count -eq 0) "the downloads were removed"
}

# The install ended well and put the release's own client in place.
function Assert-Installed([int]$Code) {
    Assert-True ($Code -eq 0) "install.ps1 exits 0 (got $Code)"
    foreach ($Name in @("ragon.exe", "codex-code-mode-host.exe")) {
        $File = Join-Path $Prefix "bin\$Name"
        Assert-True ((Test-Path -LiteralPath $File) -and
            (Get-FileHash -LiteralPath $File).Hash -eq (Get-FileHash -LiteralPath $Program).Hash) "$Name is the release's"
    }
}

function Assert-SetupRan {
    # install.ps1 passes the app folder last, as /D=, and records the folder it used.
    $AppDir = ""
    $Record = Join-Path $Prefix "desktop-app"
    if (Test-Path -LiteralPath $Record) {
        $AppDir = "$(Get-Content -LiteralPath $Record | Where-Object { $_.StartsWith('path=') } | Select-Object -First 1)" -replace "^path=", ""
    }
    Assert-True ($AppDir -and (Test-Path -LiteralPath $Ran) -and ([IO.File]::ReadAllText($Ran) -ceq "$SetupName /S /D=$AppDir`n")) "the Setup exe ran once, silently"
}

function Remove-Installed { Remove-Item -LiteralPath $Prefix -Recurse -Force -ErrorAction SilentlyContinue }

function Close-StandIn {
    Stop-ReleaseServer
    foreach ($Name in $Saved.Keys) { [Environment]::SetEnvironmentVariable($Name, $Saved[$Name]) }
    Remove-Item -LiteralPath $Temp -Recurse -Force -ErrorAction SilentlyContinue
}
