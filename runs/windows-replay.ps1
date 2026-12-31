# Shared setup for Windows release replays. Requires PowerShell 7.
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false

function Block-Run([string]$Reason) {
    Write-Output "BLOCKED $Reason"
    exit 75
}

function Require-RunFile([string]$Path, [string]$Need) {
    if (!$Path -or !(Test-Path -LiteralPath $Path -PathType Leaf)) { Block-Run $Need }
    (Resolve-Path -LiteralPath $Path).Path
}

function Assert-RunManifest($Manifest, [string]$Head, [string]$Platform) {
    if ($Manifest.head -cne $Head -or $Manifest.platform -cne $Platform) {
        throw 'Build manifest does not match the requested product head and platform'
    }
}

function Get-WindowsKit {
    if (!$env:RUN_KIT) { Block-Run 'Windows release kit is missing' }
    $manifestPath = Require-RunFile (Join-Path $env:RUN_KIT 'manifest.json') 'Windows kit manifest is missing'
    $manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
    Assert-RunManifest $manifest $env:RUN_HEAD 'windows'
    (Resolve-Path -LiteralPath $env:RUN_KIT).Path
}

function Assert-WindowsX64 {
    if (!$IsWindows -or [Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64' -or
        [Environment]::OSVersion.Version.Build -lt 22000) {
        Block-Run 'Windows 11 x64 is required'
    }
}

function Assert-WindowsGuest([switch]$Elevated) {
    Assert-WindowsX64
    $guest = Get-CimInstance Win32_ComputerSystem
    $virtual = "$($guest.Manufacturer) $($guest.Model)" -match 'QEMU|KVM|Virtual Machine|VMware|VirtualBox|Bochs'
    if (!$virtual -or ($env:RUN_DISPOSABLE_WINDOWS -cne '1' -and $env:ROW_PHASE -notin @('1','2'))) {
        Block-Run 'a checkpointed disposable Windows guest is required'
    }
    if ($Elevated) {
        $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
        $principal = [Security.Principal.WindowsPrincipal]::new($identity)
        if (!$principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
            Block-Run 'an elevated Windows shell is required'
        }
    }
}

function Invoke-Replay([int]$Issue, [string]$Receipt, [scriptblock]$Proof) {
    $fixture = $null
    $result = 'FAIL'
    $script:replayExit = 0
    try {
        if ($env:RUN_ISSUE -cne "$Issue" -or $env:RUN_PLATFORM -cne 'windows' -or
            $env:RUN_HEAD -cnotmatch '^[0-9a-f]{40}$') { throw 'Invalid run issue, platform or head' }
        if (!$env:RUN_REPO -or !$env:RUN_EVIDENCE) { Block-Run 'source checkout and evidence directory are required' }
        $source = (Resolve-Path -LiteralPath $env:RUN_REPO).Path
        if (Test-Path -LiteralPath (Join-Path $source '.git')) {
            $actual = & git -C $source rev-parse HEAD 2>$null
            if ($LASTEXITCODE -ne 0 -or $actual -cne $env:RUN_HEAD) { throw 'Source checkout does not match RUN_HEAD' }
        }
        $evidence = (New-Item -ItemType Directory -Force -Path $env:RUN_EVIDENCE).FullName
        $fixture = [IO.Directory]::CreateTempSubdirectory("ragon-$Issue-").FullName
        $env:TEMP = $fixture
        $env:TMP = $fixture
        & $Proof
        $result = 'PASS'
    } catch {
        Write-Host "Proof failed: $_"
    } finally {
        if ($fixture) {
            try { Remove-Item -LiteralPath $fixture -Recurse -Force }
            catch { $result = 'FAIL'; Write-Host 'Fixture cleanup failed' }
        }
    }
    if ($result -eq 'PASS' -and $script:replayExit) { exit $script:replayExit }
    Write-Output ($Receipt -f $Issue, $result, $env:RUN_PLATFORM, $env:RUN_HEAD)
    exit [int]($result -ne 'PASS')
}

function Invoke-ReplayCommand([string]$Log, [string]$Command, [string[]]$Arguments) {
    $ErrorActionPreference = 'Continue'
    & $Command @Arguments 2>&1 | ForEach-Object { "$_" } |
        Set-Content -LiteralPath (Join-Path $evidence $Log) -Encoding utf8 -ErrorAction Stop
    if ($LASTEXITCODE -ne 0) { throw "$([IO.Path]::GetFileName($Command)) exited $LASTEXITCODE (see $Log)" }
}

function Assert-ReplayVersion([string]$Expected, [string]$Actual) {
    # A four-part release is printed as it is (0.9.11.1) or with the fourth part as a build number (0.9.11+1).
    $release = $Expected.TrimStart('v')
    $build = $release -replace '^(\d+\.\d+\.\d+)\.(\d+)$', '$1+$2'
    if ($Actual.Trim() -cnotin @("ragon $release", "ragon $build")) { throw 'Launcher reports the wrong release version' }
}

function Assert-ReplayBytes([byte[]]$Expected, [byte[]]$Actual, [string]$Item) {
    if ([Convert]::ToBase64String($Expected) -cne [Convert]::ToBase64String($Actual)) {
        throw "$Item differs from the original bytes"
    }
}

function Assert-PageReplay($InstallerLog, $PageLog) {
    if ($InstallerLog -notmatch '(?m)^All ([0-9]+) node process checks passed\.\s*$' -or [int]$Matches[1] -lt 109) {
        throw 'Installer process checks did not pass'
    }
    if ($PageLog -notmatch '(?m)^RESULT green: 25 rows\s*$' -or
        $PageLog -match '(?m)^LEFT BEHIND:') { throw 'All 25 native page rows and clean fixture teardown are required' }
}

function Assert-VoiceReplay($First, $Next) {
    if (!$First.ready -or !$Next.ready -or !$Next.answered -or !$Next.running) {
        throw 'Same-directory restart did not serve a correct transcription'
    }
    if ($First.backend -notin @('vulkan','cpu') -or $Next.backend -notin @('vulkan','cpu')) {
        throw 'Voice health did not identify a backend'
    }
    if ($First.markerBefore -or $Next.markerBefore -ne $First.marker) {
        throw 'Voice restart did not observe the first start marker in the same data directory'
    }
    if ($First.marker) {
        if ($First.backend -ne 'vulkan' -or $Next.backend -ne 'cpu') {
            throw 'Vulkan fault marker did not lead to a healthy CPU restart'
        }
    } elseif (!$First.answered -or !$First.running) {
        throw 'First transcription failed without a recoverable Vulkan marker'
    }
}
