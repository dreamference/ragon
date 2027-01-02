# Exercise the installer entry point with real fit fixtures and signed files. The release API,
# downloads and the Windows host operations are replaced with stand-ins.
# -UninstallOnly leaves the fit check out: the uninstall downloads nothing.
param([switch]$UninstallOnly)
$ErrorActionPreference = "Stop"
$Root = Join-Path $PSScriptRoot "../.."
$Fixtures = Join-Path $Root "tests/fixtures/fit-win"
$Fit = Join-Path $Root "scripts/fit/fit.ps1"
$Keygen = (Get-Command ssh-keygen -CommandType Application | Select-Object -First 1).Source
$Temp = Join-Path ([IO.Path]::GetTempPath()) ("ragon-install-fit-test-" + [Guid]::NewGuid().ToString("N"))

function Assert-Equal($Actual, $Expected) {
    if ($Actual -cne $Expected) { throw "Expected [$Expected], got [$Actual]" }
}

function Invoke-RestMethod($Uri, $Headers, [switch]$UseBasicParsing) {
    $Calls.Add("metadata")
    return @{ tag_name = $Tag; assets = @(Get-ChildItem -LiteralPath $Release | ForEach-Object {
        @{ name = $_.Name; url = $_.FullName }
    }) }
}

function Invoke-WebRequest($Uri, $Headers, $OutFile, [switch]$UseBasicParsing) {
    $Calls.Add((Split-Path -Leaf $Uri))
    Copy-Item -LiteralPath $Uri -Destination $OutFile
}

# On PowerShell Core off Windows the installer's fallback shell name resolves to this shim.
function powershell { & (Join-Path $PSHOME "pwsh") @args }

function Set-TestManifest([switch]$WithoutFit) {
    $Sums = Join-Path $Release "SHA256SUMS"
    $Content = ""
    if (-not $WithoutFit) {
        $Hash = (Get-FileHash -LiteralPath (Join-Path $Release "fit.ps1")).Hash.ToLower()
        $Content = "$Hash  fit.ps1`n"
    }
    [IO.File]::WriteAllText($Sums, $Content)
    Remove-Item -LiteralPath "$Sums.sig" -ErrorAction SilentlyContinue
    & $Keygen -q -Y sign -f $Key -n ragon-release $Sums
    Assert-Equal $LASTEXITCODE 0
}

function Invoke-TestInstall([string]$ExpectedError, [string[]]$ExpectedCalls,
                            [switch]$Uninstall, [switch]$FromFile, [switch]$Unelevated,
                            [switch]$NoModel, [switch]$HostSetup, [string]$Role = "node") {
    $Calls.Clear()
    $Failure = ""
    # An array also for one message: the last one of a string is its last character.
    $Messages = @(& {
        try {
            if ($FromFile) { & $Entry -Role node -NoSshd -Uninstall:$Uninstall -HostSetup:$HostSetup }
            else { & ([scriptblock]::Create($Installer)) -Role $Role -NoSshd -NoModel:$NoModel }
        } catch { $Failure = $_.Exception.Message }
        $Failure
    } 6>&1)
    if ("$($Messages[-1])" -notlike "*$ExpectedError*") {
        throw "Expected error [$ExpectedError], got [$($Messages[-1])]"
    }
    Assert-Equal ($Calls -join ",") ($ExpectedCalls -join ",")
    return @($Messages | ForEach-Object { "$_" })
}

$Saved = @{}
foreach ($Name in @("RAGON_FIT_FIXTURES", "RAGON_INSTALL_DIR", "RAGON_NODE_PROGRAM_FILES",
                     "RAGON_NODE_PROGRAM_DATA", "RAGON_NODE_LINK_ROOT", "SystemRoot", "USERPROFILE",
                     "PROCESSOR_ARCHITECTURE", "PROCESSOR_ARCHITEW6432", "RAGON_RELEASE_API")) {
    $Saved[$Name] = [Environment]::GetEnvironmentVariable($Name)
}
try {
    $Release = Join-Path $Temp "release"
    New-Item -ItemType Directory -Path $Release | Out-Null
    $Key = Join-Path $Temp "test-key"
    $Process = Start-Process -FilePath $Keygen -ArgumentList "-q -t ed25519 -N `"`" -f `"$Key`"" -NoNewWindow -Wait -PassThru
    Assert-Equal $Process.ExitCode 0
    $Public = (Get-Content -LiteralPath "$Key.pub" -Raw).Trim()
    $Installer = [regex]::Replace((Get-Content -LiteralPath (Join-Path $Root "install.ps1") -Raw),
        '(?m)^\$ReleaseKeys = [^\r\n]*', { param($Match) '$ReleaseKeys = @(' + "'" + $Public + "')" })
    $Installer = $Installer.Replace('$Build = [Environment]::OSVersion.Version.Build', '$Build = 26100')
    $Installer = [regex]::Replace($Installer, '(?m)^(\s*\$Elevated = )[^\r\n]+', '${1}-not $$Unelevated')
    # Replace function bodies at platform boundaries, leaving the gate and its calls intact.
    $Tokens = $null; $Errors = $null
    $Tree = [Management.Automation.Language.Parser]::ParseInput($Installer, [ref]$Tokens, [ref]$Errors)
    Assert-Equal $Errors.Count 0
    $Stubs = @{
        "Find-SshKeygen" = '{ return $Keygen }'
        # Before PowerShell 7.4 the installer downloads with this one and not with the two above.
        "Read-LegacyRelease" = '{ if ($Path) { Invoke-WebRequest -Uri $Uri.OriginalString -OutFile $Path } else { Invoke-RestMethod -Uri $Uri.OriginalString } }'
        "Test-NodeHost" = '{ $Calls.Add("host"); throw "host preparation reached" }'
        "Uninstall-RagonNode" = '{ $Calls.Add("uninstall"); return "fixture node" }'
        # The kept ragon.exe: it knows the way back, and has put everything back unless the case says no.
        "Get-NodeServerUsage" = '{ return "server setup --restore [--plan | --yes]" }'
        "Invoke-NodeLook" = '{ $Calls.Add($Words); if ($BackExit -eq 0) { Remove-Item -LiteralPath $Memory }; return $BackExit }'
    }
    if ($IsLinux) {
        # Use the same verifier with stdin redirected by the shell on Linux.
        $Stubs["Test-Signature"] = @'
{
    & /bin/sh -c 'message=$1; shift; exec "$@" < "$message"' sh $Message $Keygen -Y verify `
        -f $Signers -I ragon-release -n $Namespace -s $Signature | Out-Null
    return ($LASTEXITCODE -eq 0)
}
'@
    }
    foreach ($Function in $Tree.EndBlock.Statements) {
        if ($Function -is [Management.Automation.Language.FunctionDefinitionAst] -and $Stubs.ContainsKey($Function.Name)) {
            $Installer = $Installer.Replace($Function.Body.Extent.Text, $Stubs[$Function.Name])
        }
    }

    $env:PROCESSOR_ARCHITECTURE = "AMD64"
    $env:PROCESSOR_ARCHITEW6432 = ""
    $env:RAGON_INSTALL_DIR = $Temp
    $env:RAGON_NODE_PROGRAM_FILES = $Temp
    $env:RAGON_NODE_PROGRAM_DATA = $Temp
    $env:RAGON_NODE_LINK_ROOT = $Temp
    $env:USERPROFILE = $Temp
    if (-not $env:SystemRoot) { $env:SystemRoot = $Temp }
    # Without this the installer reads the public release page, which has no stand-in here.
    $env:RAGON_RELEASE_API = "https://release.invalid"
    $env:RAGON_FIT_FIXTURES = Join-Path $Fixtures "nvidia-pc-32"
    $Tag = "v9.9.9"
    $Calls = New-Object 'System.Collections.Generic.List[string]'
    $Verify = @("metadata", "SHA256SUMS.sig", "SHA256SUMS")
    $Check = $Verify + @("fit.ps1")

    if (-not $UninstallOnly) {
        $Companion = Join-Path $Release "fit.ps1"
        $FitWithDiskRule = (Get-Content -LiteralPath $Fit -Raw) -replace '("disk_needed_gb": )\d+', '${1}120'
        [IO.File]::WriteAllText($Companion, $FitWithDiskRule)
        Set-TestManifest
        $Messages = Invoke-TestInstall "does not run on this chip" $Check
        Assert-Equal ($Messages[0] -like "*fit: client only*") $true

        $env:RAGON_FIT_FIXTURES = Join-Path $Temp "missing-memory"
        Copy-Item -LiteralPath (Join-Path $Fixtures "amd395-64") -Destination $env:RAGON_FIT_FIXTURES -Recurse
        Remove-Item -LiteralPath (Join-Path $env:RAGON_FIT_FIXTURES "memory.json")
        $null = Invoke-TestInstall "memory of this machine could not be read" $Check

        $env:RAGON_FIT_FIXTURES = Join-Path $Fixtures "amd395-64"
        $Messages = Invoke-TestInstall "host preparation reached" ($Check + @("host"))
        Assert-Equal ($Messages[0] -like "*fit: entry node*") $true

        $null = Invoke-TestInstall "needs an elevated PowerShell" $Check -Unelevated

        $env:RAGON_FIT_FIXTURES = Join-Path $Temp "short-disk"
        Copy-Item -LiteralPath (Join-Path $Fixtures "amd395-64") -Destination $env:RAGON_FIT_FIXTURES -Recurse
        Set-Content -LiteralPath (Join-Path $env:RAGON_FIT_FIXTURES "disk.json") -Value '{"FreeBytes": 1073741824}'
        $Messages = Invoke-TestInstall "free more disk space before installing a Ragon node" $Check
        Assert-Equal ($Messages[1] -like "*WARNING: disk: free 119 GB more*") $true
        Assert-Equal ($Messages[-1] -like "*-NoModel*Nothing was installed.*") $true

        $Messages = Invoke-TestInstall "host preparation reached" ($Check + @("host")) -NoModel
        Assert-Equal ($Messages[1] -like "*WARNING: disk: free 119 GB more*") $true

        $Messages = Invoke-TestInstall "release $Tag has no ragon-" $Check -Role client
        Assert-Equal ($Messages[1] -like "*WARNING: disk: free 119 GB more*") $true

        # A signed incoming fit check recognizes the pinned files in the node's native model store.
        $Budget = '"windows_cache_budget":{"working_bytes":20000000000,"models":[{"repo":"Fixture/Model","revision":"pin","bytes":100000000000,"files":[]}]},'
        [IO.File]::WriteAllText($Companion, $FitWithDiskRule.Replace('"schema": 1,', "$Budget`n`"schema`": 1,"))
        Set-TestManifest
        $Model = Join-Path $Temp "Ragon/models/Model"
        New-Item -ItemType Directory -Path $Model -Force | Out-Null
        $Record = @("Fixture/Model`tpin")
        foreach ($Name in @("config.json", "tokenizer.json", "model.safetensors")) {
            [IO.File]::WriteAllText((Join-Path $Model $Name), "{}")
            $Record += "$Name`t$('0' * 64)`t2"
        }
        [IO.File]::WriteAllLines((Join-Path $Model ".ragon-model.tsv"), [string[]]$Record)
        [IO.File]::WriteAllText((Join-Path $env:RAGON_FIT_FIXTURES "disk.json"), '{"FreeBytes":32212254720}')
        $Messages = Invoke-TestInstall "host preparation reached" ($Check + @("host"))
        Assert-Equal ($Messages -like "*WARNING: disk:*").Count 0

        Add-Content -LiteralPath $Companion -Value 'throw "unexpected companion execution"'
        $null = Invoke-TestInstall "does not match its checksum" $Check
        Set-Content -LiteralPath $Companion -Value 'Write-Output "invalid fit output"; exit 0'
        Set-TestManifest
        $null = Invoke-TestInstall "no usable answer" $Check

        @'
Write-Output '{"schema":1,"tier":"full","facts":{"chip":"Fixture"},"reason_key":"fc.reason.full","disk_short_gb":0}'
exit 9
'@ | Set-Content -LiteralPath $Companion
        Set-TestManifest
        $null = Invoke-TestInstall "no usable answer" $Check

        Remove-Item -LiteralPath $Companion
        $null = Invoke-TestInstall "could not get fit.ps1" $Verify
    }

    # An unsigned neighbor must be ignored, even when uninstalling a client-only machine.
    $env:RAGON_FIT_FIXTURES = Join-Path $Fixtures "nvidia-pc-32"
    $Entry = Join-Path $Temp "install.ps1"
    [IO.File]::WriteAllText($Entry, $Installer)
    Copy-Item -LiteralPath $Fit -Destination (Join-Path $Temp "fit.ps1")
    if (-not $UninstallOnly) { $null = Invoke-TestInstall "could not get fit.ps1" $Verify -FromFile }
    $Messages = Invoke-TestInstall "" @("uninstall") -FromFile -Uninstall
    Assert-Equal ($Messages[0] -like "*Removed the node: fixture node*") $true

    # The old graphics memory and page file come after the removal, with -HostSetup as the yes (#4443).
    $Memory = Join-Path $Temp "Ragon-Node-Settings\memory.json"
    New-Item -ItemType Directory -Path (Split-Path -Parent $Memory) | Out-Null
    foreach ($File in $Memory, (Join-Path (Split-Path -Parent $Memory) "ragon.exe")) { Set-Content -LiteralPath $File -Value "{}" }
    $BackExit = 1
    $Messages = Invoke-TestInstall "not every setting of this PC was put back" @("uninstall", "server setup --restore --yes") -FromFile -Uninstall -HostSetup
    Assert-Equal (($Messages -join "|") -like "*Removed the node*The old values stay in*") $true
    $BackExit = 3
    $Messages = Invoke-TestInstall "" @("uninstall", "server setup --restore --plan") -FromFile -Uninstall
    Assert-Equal $Messages[-1] ""
    Assert-Equal ($Messages[-2] -like "The old values stay in*") $true
    $BackExit = 0
    $Messages = Invoke-TestInstall "" @("uninstall", "server setup --restore --yes") -FromFile -Uninstall -HostSetup
    Assert-Equal $Messages[-1] ""
    Assert-Equal (($Messages -join "|") -like "*old values*") $false

    if ($UninstallOnly) { Write-Host "Installer uninstall checks passed."; return }
    Set-TestManifest -WithoutFit
    $Messages = Invoke-TestInstall "cannot install a Ragon node without a usable fit check (release $Tag has no signed fit.ps1)" $Verify -FromFile
    Assert-Equal ($Messages[0] -like "*fit: not checked*") $true
    Write-Host "Installer fit gate checks passed."
} finally {
    foreach ($Name in $Saved.Keys) { [Environment]::SetEnvironmentVariable($Name, $Saved[$Name]) }
    Remove-Item -LiteralPath $Temp -Recurse -Force -ErrorAction SilentlyContinue
}
