# install.ps1 -Role node, the WSL part (SIDECARS W1 to W3, row SC3): the plan, the dry run's
# promise, the one restart and its resume, .wslconfig and the import, against a temp prefix.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tests\windows\install-wsl.tests.ps1
#
# Runs under Windows PowerShell 5.1 and PowerShell 7 (also on Linux). The functions are taken out
# of install.ps1 by syntax tree (the script itself is not run). wsl.exe is a fake script that
# appends its arguments to a log; the features, the pending restart and the distribution are
# scriptblocks that record. Nothing here touches a real feature, distribution or .wslconfig.
param([string]$Script = (Join-Path $PSScriptRoot ".." | Join-Path -ChildPath ".." | Join-Path -ChildPath "install.ps1"))
$ErrorActionPreference = "Stop"

$Tokens = $null; $Errors = $null
$Tree = [Management.Automation.Language.Parser]::ParseFile((Resolve-Path $Script).Path, [ref]$Tokens, [ref]$Errors)
if ($Errors.Count) { throw "install.ps1 does not parse: $($Errors[0].Message)" }
$Pieces = @()
foreach ($Statement in $Tree.EndBlock.Statements) {
    if ($Statement -is [Management.Automation.Language.FunctionDefinitionAst] -and $Statement.Name -match '^(Get-Wsl|Set-Wsl|Invoke-Wsl|Invoke-NodeNative$|Invoke-NodeTool$)') {
        $Pieces += $Statement.Extent.Text
    } elseif ($Statement -is [Management.Automation.Language.AssignmentStatementAst] -and $Statement.Left.Extent.Text -match '^\$(Wsl|NodeInstallStepTexts)') {
        $Pieces += $Statement.Extent.Text
    }
}
Invoke-Expression ($Pieces -join "`n")

$Failures = 0
$Count = 0
function Check([string]$Name, $Actual, $Expected) {
    $script:Count++
    if ("$Actual" -ne "$Expected") { $script:Failures++; Write-Host "FAIL $Name`n   expected: $Expected`n   actual:   $Actual" -ForegroundColor Red }
    else { Write-Host "ok   $Name" }
}
function Throws([string]$Name, [scriptblock]$Body, [string]$Pattern) {
    $script:Count++
    try { & $Body | Out-Null; $script:Failures++; Write-Host "FAIL $Name (no error)" -ForegroundColor Red }
    catch {
        if ($_.Exception.Message -match $Pattern) { Write-Host "ok   $Name" }
        else { $script:Failures++; Write-Host "FAIL $Name`n   error: $($_.Exception.Message)" -ForegroundColor Red }
    }
}
function Crlf([string[]]$Lines) { return (($Lines -join "`r`n") + "`r`n") }

# -- release opt-in ------------------------------------------------------------------------------
$SavedWslOptIn = $env:RAGON_ENABLE_WSL
try {
    Remove-Item Env:RAGON_ENABLE_WSL -ErrorAction SilentlyContinue
    Check "0.9.11 is native by default" (Get-WslReleaseEnabled "0.9.11") $false
    Check "preview without a version is native by default" (Get-WslReleaseEnabled "") $false
    $env:RAGON_ENABLE_WSL = "0"
    Check "0 is not an opt-in" (Get-WslReleaseEnabled "0.9.11") $false
    $env:RAGON_ENABLE_WSL = "1"
    Check "0.9.11 supports explicit WSL opt-in" (Get-WslReleaseEnabled "0.9.11") $true
    Check "a prerelease supports explicit WSL opt-in" (Get-WslReleaseEnabled "v0.9.11-beta.1") $true
    Check "preview without a version shows opted-in WSL" (Get-WslReleaseEnabled "") $true
    Check "a release before the WSL assets is still native" (Get-WslReleaseEnabled "0.9.10") $false
    Check "a four-part release supports explicit WSL opt-in" (Get-WslReleaseEnabled "v0.9.11.1") $true
    Check "a four-part prerelease supports explicit WSL opt-in" (Get-WslReleaseEnabled "v0.9.11.1-rc.1") $true
    Check "a four-part release before the WSL assets is still native" (Get-WslReleaseEnabled "v0.9.10.1") $false
    foreach ($Name in @("latest", "v0.9", "v0.9.11.1.2", "v0.9.11.", "v0.9.11.x")) {
        Throws "'$Name' is no version and is refused" { Get-WslReleaseEnabled $Name } "unrecognized release version"
    }
} finally {
    $env:RAGON_ENABLE_WSL = $SavedWslOptIn
}

# -- memory (W2) ---------------------------------------------------------------------------------
Check "caps plus the distribution's own need, rounded up" (Get-WslMemoryGb 6144 64 0) 8
Check "a bigger cap sum" (Get-WslMemoryGb 10000 64 0) 12
Check "never more than three quarters of the PC" (Get-WslMemoryGb 40000 16 0) 12
Check "an override wins, still under the limit" (Get-WslMemoryGb 6144 64 20) 20
Check "an override above the limit is cut" (Get-WslMemoryGb 6144 16 20) 12
Check "never under 2 GB" (Get-WslMemoryGb 0 2 0) 2

# -- .wslconfig text (W2) ------------------------------------------------------------------------
$Fresh = Set-WslConfigText "" 8
Check "a fresh file" $Fresh (Crlf @("[wsl2]", "memory=8GB", "networkingMode=mirrored"))
Check "idempotent" (Set-WslConfigText $Fresh 8) $Fresh
Check "a new size replaces the old" (Set-WslConfigText $Fresh 12) (Crlf @("[wsl2]", "memory=12GB", "networkingMode=mirrored"))
$Mine = Crlf @("[wsl2]", "processors=4", "Memory = 2GB", "networkingmode=nat", "[experimental]", "sparseVhd=true")
Check "the user's keys and other sections are kept, ours replaced" (Set-WslConfigText $Mine 8) (Crlf @("[wsl2]", "processors=4", "memory=8GB", "networkingMode=mirrored", "[experimental]", "sparseVhd=true"))
$Other = Crlf @("[experimental]", "sparseVhd=true")
Check "a file without [wsl2] gets the section at the end" (Set-WslConfigText $Other 8) (Crlf @("[experimental]", "sparseVhd=true", "", "[wsl2]", "memory=8GB", "networkingMode=mirrored"))
$Part = Crlf @("[wsl2]", "processors=4", "[experimental]", "x=1")
Check "missing keys are added at the end of [wsl2]" (Set-WslConfigText $Part 8) (Crlf @("[wsl2]", "processors=4", "memory=8GB", "networkingMode=mirrored", "[experimental]", "x=1"))

# -- the plan (W1, W3) ---------------------------------------------------------------------------
function Ids($Plan) { return (@($Plan | ForEach-Object { $_.Id }) -join ",") }
$Cfg = "C:\Users\x\.wslconfig"
$Fresh0 = @{ Enabled = $false; Reboot = $false; Present = $false }
$Plan0 = Get-WslPlan $Fresh0 "ragon-wsl-amd64.tar.gz" "D:\wsl\Ragon" $Cfg 8
Check "a fresh PC: enable, one restart, then the rest" (Ids $Plan0) "enable,restart,wslconfig,import,verify"
Check "nothing before the restart is marked as later" (@($Plan0 | Where-Object { $_.After -eq "" } | ForEach-Object { $_.Id }) -join ",") "enable,restart"
Check "everything after it is" (@($Plan0 | Where-Object { $_.After -eq "restart" } | ForEach-Object { $_.Id }) -join ",") "wslconfig,import,verify"
Check "the plan says the installer never restarts" ([bool](@($Plan0 | Where-Object { $_.Id -eq "restart" })[0].Text -match "never restarts")) $true
$Plan1 = Get-WslPlan @{ Enabled = $true; Reboot = $false; Present = $false } "ragon-wsl-amd64.tar.gz" "D:\wsl\Ragon" $Cfg 8
Check "after the restart: no enable, no restart, import" (Ids $Plan1) "wslconfig,import,verify"
$Plan2 = Get-WslPlan @{ Enabled = $true; Reboot = $true; Present = $false } "t" "d" $Cfg 8
Check "a restart already pending is asked for" (Ids $Plan2) "restart,wslconfig,import,verify"
$Plan3 = Get-WslPlan @{ Enabled = $true; Reboot = $false; Present = $true } "t" "d" $Cfg 8
Check "an existing distribution is kept, never imported over" (Ids $Plan3) "wslconfig,keep,verify"
Check "the import line names the distribution, the folder and the tarball" ($Plan1 | Where-Object { $_.Id -eq "import" }).Text "wsl --import Ragon D:\wsl\Ragon ragon-wsl-amd64.tar.gz --version 2"
Check "the config line names the memory" ([bool](($Plan1 | Where-Object { $_.Id -eq "wslconfig" }).Text -match "memory=8GB and networkingMode=mirrored")) $true

# -- the hooks and tools, as recorders -----------------------------------------------------------
$Temp = Join-Path ([IO.Path]::GetTempPath()) ("ragon-wsl-test-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $Temp | Out-Null
try {
    $Log = Join-Path $Temp "wsl.log"
    $FailureMode = Join-Path $Temp "failure.txt"
    $StageRoot = Join-Path $Temp "protected"
    [void][IO.Directory]::CreateDirectory($StageRoot)
    $Fake = Join-Path $Temp "wsl-fake.ps1"
    Set-Content -Path $Fake -Encoding ASCII -Value @(
        '$a = $args -join " "',
        'Add-Content -LiteralPath (Join-Path $PSScriptRoot "wsl.log") -Value "wsl $a"',
        'if ($args[0] -eq "--import") {',
        '    $inputFile = $args[3]',
        '    $sha = (Get-FileHash -LiteralPath $inputFile -Algorithm SHA256).Hash',
        '    $locked = "untested"',
        '    if ([Environment]::OSVersion.Platform -eq "Win32NT") {',
        '        try { $f = [IO.File]::Open($inputFile, "Open", "Write", "ReadWrite"); $f.Dispose(); $locked = "no" }',
        '        catch [IO.IOException] { $locked = "yes" }',
        '    }',
        '    [IO.File]::WriteAllLines((Join-Path $PSScriptRoot "seen.txt"), [string[]]@($inputFile,$sha,$locked))',
        '}',
        '$mode = Join-Path $PSScriptRoot "failure.txt"',
        'if ([IO.File]::Exists($mode) -and $a.Contains([IO.File]::ReadAllText($mode))) { Write-Output "boom"; exit 5 }',
        'exit 0')
    $Tools = @{ Wsl = $Fake }
    $Calls = New-Object Collections.ArrayList
    $State = @{ Enabled = $false; Reboot = $false; Distro = $false }
    $Hooks = @{
        StageRoot = $StageRoot
        WslEnabled = { $State.Enabled }.GetNewClosure()
        RebootPending = { $State.Reboot }.GetNewClosure()
        DistroPresent = { param($Name) [void]$Calls.Add("present?$Name"); $State.Distro }.GetNewClosure()
        WslEnable = { param($Features) [void]$Calls.Add("enable:" + ($Features -join "+")) }.GetNewClosure()
    }

    # The dry run: the answer of the real run, no hook that changes anything.
    $S = Get-WslState $Hooks
    Check "state on a fresh PC" "$($S.Enabled)/$($S.Reboot)/$($S.Present)" "False/False/False"
    Check "a dry run reaches restart" (Invoke-WslEnable $S $Hooks $true) "restart"
    Check "and enabled nothing" ([bool](@($Calls | Where-Object { $_ -like "enable:*" }).Count)) $false
    Check "a real run reaches restart" (Invoke-WslEnable $S $Hooks $false) "restart"
    Check "and enabled both features, once" (@($Calls | Where-Object { $_ -like "enable:*" }) -join ";") "enable:Microsoft-Windows-Subsystem-Linux+VirtualMachinePlatform"
    Check "no wsl.exe call yet" (Test-Path $Log) $false

    # The second run: features on, no restart pending.
    $State.Enabled = $true
    $S = Get-WslState $Hooks
    Check "resume: ready" (Invoke-WslEnable $S $Hooks $false) "ready"
    $State.Reboot = $true
    $S = Get-WslState $Hooks
    Check "a pending restart blocks phase 2" (Invoke-WslEnable $S $Hooks $false) "restart"
    $State.Reboot = $false
    $Before = $Calls.Count
    $State.Enabled = $false; $State.Distro = $true
    $S = Get-WslState $Hooks
    Check "a distribution is not looked for while WSL is off" $S.Present $false
    $State.Enabled = $true; $State.Distro = $false

    # Phase 2.
    $Cfg = Join-Path $Temp ".wslconfig"
    $Dir = Join-Path $Temp "wsl\Ragon"
    $Tar = Join-Path $Temp "ragon-wsl-amd64.tar.gz"
    [IO.File]::WriteAllText($Tar, "tarball-bytes")
    $TarSha = (Get-FileHash -Algorithm SHA256 -LiteralPath $Tar).Hash.ToLower()
    $Hooks.DistroPresent = { param($Name) $Log2 = Get-Content -ErrorAction SilentlyContinue $Log; [bool]($Log2 -like "wsl --import*") -and -not [bool]($Log2 -like "wsl --unregister*") }.GetNewClosure()
    $Result = Invoke-WslImport $Tar $Dir $Cfg 8 $Tools $Hooks $TarSha
    Check "a fresh import reports it imported" $Result $true
    Check ".wslconfig is written" ([IO.File]::ReadAllText($Cfg)) (Crlf @("[wsl2]", "memory=8GB", "networkingMode=mirrored"))
    Check "no backup when there was no file" (Test-Path "$Cfg.ragon-old") $false
    Check "the import folder is made" (Test-Path $Dir) $true
    $Wsl = @(Get-Content $Log)
    $Seen = [IO.File]::ReadAllLines((Join-Path $Temp "seen.txt"))
    Check "the importer opens the protected copy" ([IO.Path]::GetDirectoryName($Seen[0])) $StageRoot
    Check "the imported bytes match the signed fixture" $Seen[1].ToLower() $TarSha
    if ([Environment]::OSVersion.Platform -eq "Win32NT") {
        Check "the staged file denies writes while WSL reads" $Seen[2] "yes"
    }
    Check "the staged copy is removed after import" (Test-Path -LiteralPath $Seen[0]) $false
    Check "wsl calls, in order" ($Wsl -join "|") "wsl --import Ragon $Dir $($Seen[0]) --version 2|wsl -d Ragon --exec /bin/true"

    # A second run over an existing distribution: kept, never imported again.
    Remove-Item $Log
    $Hooks.DistroPresent = { param($Name) $true }
    $Result = Invoke-WslImport $Tar $Dir $Cfg 8 $Tools $Hooks
    Check "an existing distribution reports kept" $Result $false
    Check "and is only asked to answer" (@(Get-Content $Log) -join "|") "wsl -d Ragon --exec /bin/true"

    # The user's own .wslconfig is kept beside the new one.
    Remove-Item $Log
    [IO.File]::WriteAllText($Cfg, (Crlf @("[wsl2]", "processors=4")))
    Remove-Item "$Cfg.ragon-old" -ErrorAction SilentlyContinue
    [void](Invoke-WslImport $Tar $Dir $Cfg 12 $Tools $Hooks $TarSha)
    Check "the user's file is saved once" ([IO.File]::ReadAllText("$Cfg.ragon-old")) (Crlf @("[wsl2]", "processors=4"))
    Check "their key stays, ours are set" ([IO.File]::ReadAllText($Cfg)) (Crlf @("[wsl2]", "processors=4", "memory=12GB", "networkingMode=mirrored"))
    [IO.File]::WriteAllText($Cfg, (Crlf @("[wsl2]", "processors=4", "memory=1GB")))
    [void](Invoke-WslImport $Tar $Dir $Cfg 8 $Tools $Hooks $TarSha)
    Check "the saved copy is not overwritten by a later change" ([IO.File]::ReadAllText("$Cfg.ragon-old")) (Crlf @("[wsl2]", "processors=4"))

    # A failed import removes the half-made distribution and says why; a failed first command too.
    Remove-Item $Log
    [IO.File]::WriteAllText($FailureMode, "--import")
    $Hooks.DistroPresent = { param($Name) [bool]((Get-Content -ErrorAction SilentlyContinue $Log) -like "wsl --import*") }.GetNewClosure()
    $Dir2 = Join-Path $Temp "wsl\Failed"
    Throws "a failing import is reported" { Invoke-WslImport $Tar $Dir2 $Cfg 8 $Tools $Hooks $TarSha } "failed \(5\): boom"
    Check "a distribution registered concurrently is preserved" ([bool]((Get-Content $Log) -contains "wsl --unregister Ragon")) $false
    Remove-Item $FailureMode
    Remove-Item $Log
    [IO.File]::WriteAllText($FailureMode, "--exec")
    Throws "a distribution that does not answer is reported" { Invoke-WslImport $Tar $Dir $Cfg 8 $Tools @{ DistroPresent = { param($Name) $true } } $TarSha } "failed \(5\)"
    Remove-Item $FailureMode

    # A tarball swapped after it was checked, or a missing checksum: nothing is imported.
    Remove-Item $Log
    $Hooks.DistroPresent = { param($Name) $false }
    [IO.File]::WriteAllText($Tar, "swapped-bytes")
    Throws "a swapped tarball is refused" { Invoke-WslImport $Tar (Join-Path $Temp "wsl\Swapped") $Cfg 8 $Tools $Hooks $TarSha } "changed after it was checked"
    Throws "a missing checksum is refused" { Invoke-WslImport $Tar (Join-Path $Temp "wsl\Swapped") $Cfg 8 $Tools $Hooks "" } "no signed checksum"
    $FreshCfg = Join-Path $Temp "fresh-config"
    $SavedLimit = $WslMaxTarBytes
    try {
        $WslMaxTarBytes = 2
        Throws "an oversized tarball is refused before configuration" { Invoke-WslImport $Tar $Dir $FreshCfg 8 $Tools $Hooks $TarSha } "size limit"
    } finally { $WslMaxTarBytes = $SavedLimit }
    Throws "a missing tarball is refused" { Invoke-WslImport (Join-Path $Temp "absent") $Dir $FreshCfg 8 $Tools $Hooks $TarSha } "missing or is a link"
    $LinkedRoot = Join-Path $Temp "linked"
    $LinkType = if ([Environment]::OSVersion.Platform -eq "Win32NT") { "Junction" } else { "SymbolicLink" }
    New-Item -ItemType $LinkType -Path $LinkedRoot -Target $StageRoot | Out-Null
    try {
        $Hooks.StageRoot = $LinkedRoot
        Throws "a linked staging root is refused" { Invoke-WslImport $Tar $Dir $FreshCfg 8 $Tools $Hooks $TarSha } "staging directory"
    } finally {
        $Hooks.StageRoot = $StageRoot
        [IO.Directory]::Delete($LinkedRoot)
    }
    Check "rejected inputs never create the configuration" (Test-Path $FreshCfg) $false
    Check "no command is dispatched for a rejected tarball" (Test-Path $Log) $false
    Check "no rejected import folder is made" (Test-Path (Join-Path $Temp "wsl\Swapped")) $false
    Check "no staged file remains after failure" (@(Get-ChildItem -Force $StageRoot).Count) 0

    $Large = Join-Path $Temp "large.wslconfig"
    [IO.File]::WriteAllText($Large, ("x" * 65537))
    Throws "oversized config is refused" { Set-WslUserConfig $Large 8 } "size limit"
    Check "oversized config stays intact" ([IO.FileInfo]::new($Large).Length) 65537
    Check "no backup written on overflow" (Test-Path "$Large.ragon-old") $false
    $ConfigAlias = Join-Path $Temp "cfg-alias"
    New-Item -ItemType $LinkType -Path $ConfigAlias -Target $StageRoot | Out-Null
    Throws "linked config parent is refused" { Set-WslUserConfig (Join-Path $ConfigAlias ".wslconfig") 8 } "is a link"
    Check "no config written through a link" (Test-Path (Join-Path $StageRoot ".wslconfig")) $false

    # Hold the registration mutex on a different thread while the installer enters.
    $Ready = New-Object Threading.ManualResetEventSlim($false)
    $Release = New-Object Threading.ManualResetEventSlim($false)
    $Worker = [PowerShell]::Create()
    [void]$Worker.AddScript({
        param($Ready, $Release)
        $Lock = [Threading.Mutex]::new($false, "Global\Ragon.Wsl.Install")
        try {
            [void]$Lock.WaitOne()
            $Ready.Set()
            [void]$Release.Wait(30000)
        } finally { $Lock.ReleaseMutex(); $Lock.Dispose() }
    }).AddArgument($Ready).AddArgument($Release)
    $Run = $Worker.BeginInvoke()
    try {
        if (-not $Ready.Wait(10000)) { throw "fixture failed to acquire mutex" }
        $Hooks.DistroPresent = { throw "registration inspected while another installer owns the mutex" }
        Throws "second installer stops before dispatch" { Invoke-WslImport $Tar $Dir $FreshCfg 8 $Tools $Hooks $TarSha } "another .*install"
        Check "contended install writes nothing" (Test-Path -LiteralPath $FreshCfg) $false
    } finally {
        $Release.Set(); $Worker.EndInvoke($Run); $Worker.Dispose(); $Release.Dispose(); $Ready.Dispose()
    }

    # The dry run's list of node steps exists and is not empty.
    Check "the node steps are listed for the dry run" ($NodeInstallStepTexts.Count -ge 3) $true

    # TG99-1 proof harness: WSL2 import recording requires imported=true, version 2, signed tarball SHA-256 and probe output.
    . (Join-Path $PSScriptRoot "node-proof.ps1")
    $ProofBundle = Invoke-NodeProofFixture (Resolve-Path $Script).Path (Join-Path $PSScriptRoot "..\fixtures\fit-win\amd395-64") "0.9.12" ""
    $ProofRecord = ($ProofBundle | ConvertTo-Json -Depth 12) | ConvertFrom-Json
    Check "proof harness records imported WSL2 distribution for signed tarball" ((Test-NodeProofRecord $ProofRecord).ok) $true
    foreach ($Name in @("0.9.11.1", "v0.9.11.1-rc.1")) {
        $FourPart = Clone-ProofRecord $ProofBundle; $FourPart.version = $Name
        Check "proof harness accepts the four-part release $Name" (((Test-NodeProofRecord $FourPart).errors -join " ") -match "invalid release version") $false
    }
    foreach ($Name in @("0.9", "0.9.11.1.2")) {
        $NoVersion = Clone-ProofRecord $ProofBundle; $NoVersion.version = $Name
        Check "proof harness refuses the version $Name" (((Test-NodeProofRecord $NoVersion).errors -join " ") -match "invalid release version") $true
    }
    $SkippedWsl = Clone-ProofRecord $ProofBundle; $SkippedWsl.install.wsl_import.skipped = $true
    Check "proof harness rejects skipped WSL import" ((Test-NodeProofRecord $SkippedWsl).ok) $false
    $WrongTar = Clone-ProofRecord $ProofBundle
    $WrongTar.install.wsl_import.tarball_sha256 = ("0" * 64)
    $WrongTar.install.wsl_import.exec_output = "ragon-wsl-ok:" + ("0" * 64)
    $WrongTarVerdict = Test-NodeProofRecord $WrongTar
    Check "proof harness rejects WSL import recorded for wrong artifact digest" ((-not $WrongTarVerdict.ok) -and (($WrongTarVerdict.errors -join " ") -match "tarball_sha256")) $true
} finally {
    Remove-Item -Recurse -Force -Path $Temp -ErrorAction SilentlyContinue
}
Write-Host "$($Count - $Failures) of $Count checks passed"
if ($Failures) { exit 1 }
