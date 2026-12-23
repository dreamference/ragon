# Windows node release-artifact proof harness (TG99-1, parent #99).
#
# Prepares and executes a reproducible Windows node-install and failure/rollback proof driven by
# signed release artifacts (`install.ps1 -Role node -Source ...`), records a JSON proof bundle,
# and grades the bundle against the acceptance contract:
#   1. Artifact identity: every artifact under test is recorded with its SHA-256 and verified
#      against the signed SHA256SUMS manifest.
#   2. Real service health response: `ragon server status` must report exit 0, `state: healthy`,
#      `probe: ok`, and a live HTTP 200 `/v1/models` body carrying a non-empty `data[].id` for
#      the installed release's port and node state directory. Missing, skipped, non-200, empty,
#      or mismatched-artifact health responses fail.
#   3. Successful WSL import: `wsl -l -v` (or recorded WSL state) must show the `Ragon`
#      distribution registered at WSL 2 from the signed `ragon-wsl-<arch>.tar.gz` under test,
#      and an in-distro probe (`wsl -d Ragon --exec ...`) must exit 0. The digest is observed at the
#      completed import. Missing, skipped, or mismatched artifact SHA-256 fails.
#   4. Induced failure inventory diff: after an induced installation error, the post-failure
#      host inventory (service, program tree, link root, job account, firewall rules, scheduled
#      task, machine PATH, sshd_config SHA-256, and pre-existing user data files + SHA-256s)
#      must match the pre-install inventory. Missing pre- or post-inventory, skipped failure
#      run, an install that unexpectedly succeeded, leftover node artifacts, or altered user
#      data fails.
#
# `-Mode hosted` (TG99-2, .github/workflows/windows-node-proof.yml) is the part a throwaway hosted
# runner can prove: it has no gfx1151 GPU, so its record must list the engine's health under
# `not_proven` and is a PARTIAL proof. `-Mode grade` refuses one without -AllowPartial; it never
# stands in for `-Mode run`, which needs the release key's signature and a healthy engine.
#
# Plain PowerShell 5.1 and PowerShell 7 compatible; strictly ASCII.
param(
    [ValidateSet("grade", "fixture", "checks", "run", "hosted")][string]$Mode = "fixture",
    [string]$RecordPath = "",
    [string]$Assets = "",
    [string]$Version = "0.9.12",
    [string]$Work = "",
    # hosted: the root filesystem in ragon-wsl-amd64.tar.gz is a stand-in, and this is its name.
    [string]$WslStandIn = "",
    # hosted: break the installer copy's rollback; the proof must then fail (the negative control).
    [ValidateSet("none", "lose-data", "leave-node")][string]$Control = "none",
    [switch]$AllowPartial,
    [string]$Installer = (Join-Path $PSScriptRoot "..\..\install.ps1"),
    [string]$FitFixtures = (Join-Path $PSScriptRoot "..\fixtures\fit-win\amd395-64")
)

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.IO.Compression.FileSystem

function Get-FileSha256([string]$Path) {
    return (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash.ToLowerInvariant()
}

function Get-ArchiveEngineSha256([string]$Path) {
    $Zip = [IO.Compression.ZipFile]::OpenRead($Path)
    try {
        $Entry = $Zip.GetEntry("ragon-serve.exe")
        if ($null -eq $Entry) { throw "Engine archive has no ragon-serve.exe" }
        $Stream = $Entry.Open()
        try { return (Get-FileHash -Algorithm SHA256 -InputStream $Stream).Hash.ToLowerInvariant() }
        finally { $Stream.Dispose() }
    } finally { $Zip.Dispose() }
}

function Get-ProofShell {
    if ($PSVersionTable.PSEdition -eq "Desktop") { return (Join-Path $PSHOME "powershell.exe") }
    if ([Environment]::OSVersion.Platform -eq "Win32NT") { return (Join-Path $PSHOME "pwsh.exe") }
    return (Join-Path $PSHOME "pwsh")
}

function Invoke-ProofCommand([string]$Tool, [string[]]$Arguments) {
    # Windows PowerShell 5.1 can turn redirected native stderr into a terminating error.
    $Output = & {
        $ErrorActionPreference = "Continue"
        & $Tool @Arguments 2>&1 | ForEach-Object { "$_" }
    } | Out-String
    return @{ ExitCode = $LASTEXITCODE; Output = $Output.Trim() }
}

# Runs one step of the live proof. Its output goes to files, so a process it leaves behind (the
# service, WSL) cannot hold a pipe open and stop the proof, and a step that never ends is an error.
# With 0 minutes the step is never stopped: the proof waits for it to end by itself.
function Invoke-LiveStep([string]$Step, [string]$Tool, [string[]]$Arguments, [int]$Minutes = 5) {
    $Base = Join-Path ([IO.Path]::GetTempPath()) ("ragon-tg99-step-" + [Guid]::NewGuid().ToString("N"))
    $Quoted = @($Arguments | ForEach-Object { if ($_ -match '\s') { '"' + $_ + '"' } else { $_ } })
    $Clock = [Diagnostics.Stopwatch]::StartNew()
    Write-Host "STEP $Step"
    try {
        $Process = Start-Process -FilePath $Tool -ArgumentList $Quoted -NoNewWindow -PassThru -RedirectStandardOutput "$Base.out" -RedirectStandardError "$Base.err"
        # Windows PowerShell 5.1 gives the exit code only when the handle was read while it ran.
        $null = $Process.Handle
        $Ended = $false
        while (-not $Ended -and ($Minutes -eq 0 -or $Clock.Elapsed.TotalMinutes -lt $Minutes)) { $Ended = $Process.WaitForExit(1000) }
        if (-not $Ended) { & taskkill.exe /T /F /PID $Process.Id | Out-Null; Start-Sleep -Seconds 2 }
        $Text = @{}
        foreach ($Kind in @("out", "err")) {
            # Shared for writing: a process the step left behind may still have the file open.
            $Stream = [IO.File]::Open("$Base.$Kind", "Open", "Read", "ReadWrite, Delete")
            $Reader = New-Object IO.StreamReader $Stream
            try { $Text[$Kind] = $Reader.ReadToEnd().Trim() } finally { $Reader.Dispose() }
        }
        $Output = ($Text.out + "`n" + $Text.err).Trim()
        if (-not $Ended) {
            Write-Host (Hide-JobPassword $Output)
            throw "the step '$Step' did not end within $Minutes minutes"
        }
        Write-Host "  exit $($Process.ExitCode) after $([int]$Clock.Elapsed.TotalSeconds) s"
        return @{ ExitCode = $Process.ExitCode; Output = $Output; StdOut = $Text.out }
    } finally { Remove-Item -Force "$Base.out", "$Base.err" -ErrorAction SilentlyContinue }
}

# The installer prints the job account's one-time password; no log may carry it.
function Hide-JobPassword([string]$Text) { return ($Text -replace 'aA1-\S+', '[password]') }

# The installer refuses the WSL part while no release carries the distribution; the proof still
# drives it, in its own copy of the installer.
function Enable-WslPart([string]$Source) {
    $Pattern = '(?m)^\$WslOffered = \$false(?=\r?$)'
    if ([regex]::Matches($Source, $Pattern).Count -ne 1) { throw "Expected one WslOffered line in the installer" }
    return [regex]::Replace($Source, $Pattern, '$$WslOffered = $$true')
}

function Add-WslImportEvidence([string]$Source) {
    # Observe the file actually passed to wsl.exe, while the verified stage is still open.
    # Append only after --import exits successfully; the installer owns verification and cleanup.
    $Anchor = 'Invoke-NodeTool $Tools.Wsl @("--import", $WslDistro, $ImportDir, $Verified.Name, "--version", "2") | Out-Null'
    if ([regex]::Matches($Source, [regex]::Escape($Anchor)).Count -ne 1) {
        throw "Expected one WSL import call in the installer"
    }
    $Evidence = 'Say "TG99-1 WSL import staged SHA-256: $((Get-FileHash -Algorithm SHA256 -LiteralPath $Verified.Name).Hash.ToLowerInvariant())"'
    return $Source.Replace($Anchor, "$Anchor`n            $Evidence")
}

function Get-WslImportEvidence([string]$Output) {
    return [regex]::Match($Output, '(?m)^TG99-1 WSL import staged SHA-256: [0-9a-f]{64}(?=\r?$)').Value
}

function Get-LiveFailureDiagnostic([string]$Output) {
    $Flat = $Output -replace '\s+', ' '
    return [regex]::Match($Flat, '(?i)sshd -t rejected it \(\d+\):.{0,512}?\bTG99InvalidDirective\b').Value
}

# Which key an installer trusts: "release" when its key line is the repository's own, else "ephemeral".
function Get-InstallerSigner([string]$InstallerText, [string]$RepositoryText) {
    $Pattern = '(?m)^\$ReleaseKeys = [^\r\n]*'
    $Line = [regex]::Match($InstallerText, $Pattern).Value
    if ($Line -and $Line -ceq [regex]::Match($RepositoryText, $Pattern).Value) { return "release" }
    return "ephemeral"
}

# The negative control: an installer copy whose rollback is broken on purpose.
#   lose-data   the clean-up after a failure also deletes the state folder it did not make
#   leave-node  the clean-up after a failure does not run
function Add-RollbackSabotage([string]$Source, [string]$Kind) {
    if ($Kind -eq "none") { return $Source }
    $Anchor = 'try { Uninstall-RagonNode $Paths $Tools $Hooks $SshdConfig $NewState | Out-Null }'
    if ([regex]::Matches($Source, [regex]::Escape($Anchor)).Count -ne 1) {
        throw "Expected one rollback clean-up call in the installer"
    }
    $Broken = if ($Kind -eq "lose-data") { $Anchor.Replace('$NewState', '$true') } else { 'try { }' }
    return $Source.Replace($Anchor, $Broken)
}

# The seeded files, as the inventories name them.
$ProofSeeds = @("programdata/models/proof-model/weights.safetensors", "programdata/forge/repositories/proof.git/HEAD",
    "programdata/web/proof-user-data.txt", "userhome/proof-settings.toml")

# The state folder with user data in it, closed the way a node's uninstall leaves it (the installer
# refuses one that users could write in). Only hosted runs call it, on a machine thrown away after.
function New-ProofUserData([string]$StateRoot, [string]$UserHome) {
    New-Item -ItemType Directory -Force -Path $StateRoot | Out-Null
    & (Join-Path $env:SystemRoot "System32\icacls.exe") $StateRoot /inheritance:r /grant:r "*S-1-5-18:(OI)(CI)(F)" /grant:r "*S-1-5-32-544:(OI)(CI)(F)" /Q | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "icacls could not close $StateRoot ($LASTEXITCODE)" }
    $Seeds = [ordered]@{
        (Join-Path $StateRoot "models\proof-model\weights.safetensors") = "synthetic weights, not a model"
        (Join-Path $StateRoot "forge\repositories\proof.git\HEAD") = "ref: refs/heads/proof"
        (Join-Path $StateRoot "web\proof-user-data.txt") = "preserve-across-rollback"
        (Join-Path $UserHome ".config\dreamference\proof-settings.toml") = "proof = true"
    }
    foreach ($Path in $Seeds.Keys) {
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Path) | Out-Null
        [IO.File]::WriteAllText($Path, $Seeds[$Path] + "`n")
    }
}

# What the service manager says about the node's service.
function Get-NodeServiceFacts {
    $Service = Get-CimInstance Win32_Service -Filter "Name='ragon-node'" -ErrorAction SilentlyContinue
    if ($null -eq $Service) { return [ordered]@{ registered = $false } }
    return [ordered]@{
        registered = $true
        start_mode = [string]$Service.StartMode
        state = [string]$Service.State
        account = [string]$Service.StartName
        process_id = [int]$Service.ProcessId
    }
}

function Get-RagonWslVersion {
    $Distro = Get-ChildItem "HKCU:\Software\Microsoft\Windows\CurrentVersion\Lxss" -ErrorAction SilentlyContinue |
        ForEach-Object { Get-ItemProperty -LiteralPath $_.PSPath } |
        Where-Object { $_.DistributionName -eq "Ragon" } | Select-Object -First 1
    return [int]$Distro.Version
}

function Get-StringSha256([string]$Text) {
    $Sha = [Security.Cryptography.SHA256]::Create()
    try {
        $Bytes = [Text.Encoding]::UTF8.GetBytes($Text)
        return (($Sha.ComputeHash($Bytes) | ForEach-Object { $_.ToString("x2") }) -join "")
    } finally {
        $Sha.Dispose()
    }
}

function Read-Sha256SumsText([string]$Text) {
    $Map = [ordered]@{}
    foreach ($Raw in ($Text -split "\r?\n")) {
        $Line = $Raw.Trim()
        if (-not $Line) { continue }
        $Parts = $Line -split "\s+", 2
        if ($Parts.Count -eq 2 -and $Parts[0] -match '^[0-9a-fA-F]{64}$') {
            $Name = $Parts[1].Trim().TrimStart("*")
            $Map[$Name] = $Parts[0].ToLowerInvariant()
        }
    }
    return $Map
}

function ConvertTo-StatusFields([string]$Text) {
    $Map = @{}
    foreach ($Raw in ($Text -split "\r?\n")) {
        $Idx = $Raw.IndexOf(":")
        if ($Idx -gt 0) {
            $Key = $Raw.Substring(0, $Idx).Trim()
            $Val = $Raw.Substring($Idx + 1).Trim()
            $Map[$Key] = $Val
        }
    }
    return $Map
}

# Collects a deterministic inventory of every host surface `install.ps1 -Role node` can touch,
# plus SHA-256 digests of any pre-existing user data files under State and UserHome so rollback
# proves both clean removal of node artifacts and preservation of user data.
function Get-NodeProofInventory($Spec) {
    $ProgramRoot = Join-Path $Spec.ProgramFiles "Ragon"
    $StateRoot = Join-Path $Spec.ProgramData "Ragon"
    $LinkRoot = $Spec.LinkRoot
    $SshdSha = ""
    if ($Spec.SshdConfig -and (Test-Path -LiteralPath $Spec.SshdConfig -PathType Leaf)) {
        $SshdSha = Get-FileSha256 $Spec.SshdConfig
    }
    $WslConfigPath = Join-Path $Spec.UserHome ".wslconfig"
    $WslConfigSha = ""
    if (Test-Path -LiteralPath $WslConfigPath -PathType Leaf) {
        $WslConfigSha = Get-FileSha256 $WslConfigPath
    }
    $UserFiles = [ordered]@{}
    $UserHomeScope = if ($Spec.Live) { Join-Path $Spec.UserHome ".config\dreamference" } else { $Spec.UserHome }
    foreach ($BasePair in @(
        @{ Prefix = "programdata"; Dir = $StateRoot },
        @{ Prefix = "userhome"; Dir = $UserHomeScope }
    )) {
        if ($BasePair.Dir -and (Test-Path -LiteralPath $BasePair.Dir -PathType Container)) {
            $BaseFull = [IO.Path]::GetFullPath($BasePair.Dir).TrimEnd('\', '/')
            # WSL's virtual disk is runtime state; observe the registration and .wslconfig separately.
            $Items = if ($Spec.Live -and $BasePair.Prefix -eq "programdata") {
                Get-ChildItem -LiteralPath $BasePair.Dir -Force | Where-Object { $_.Name -ne "wsl" } | ForEach-Object {
                    if ($_.PSIsContainer) { Get-ChildItem -LiteralPath $_.FullName -Recurse -Force -File }
                    else { $_ }
                }
            } else {
                Get-ChildItem -LiteralPath $BasePair.Dir -Recurse -Force -File
            }
            foreach ($Item in ($Items | Sort-Object FullName)) {
                $Full = [IO.Path]::GetFullPath($Item.FullName)
                $Rel = $Full.Substring($BaseFull.Length).TrimStart('\', '/').Replace('\', '/')
                $UserFiles["$($BasePair.Prefix)/$Rel"] = (Get-FileSha256 $Full)
            }
        }
    }
    $ServicePresent = [bool](& $Spec.ProbeService)
    $JobUserPresent = [bool](& $Spec.ProbeJobUser)
    $NightTaskPresent = [bool](& $Spec.ProbeNightTask)
    $FirewallRules = @(& $Spec.ProbeFirewall | Sort-Object)
    $MachinePath = [string](& $Spec.ProbeMachinePath)
    $WslVersion = [int](& $Spec.ProbeWslVersion)

    return [ordered]@{
        captured = $true
        service_present = $ServicePresent
        program_root_present = [bool](Test-Path -LiteralPath $ProgramRoot)
        program_current_present = [bool](Test-Path -LiteralPath (Join-Path $ProgramRoot "current"))
        node_record_present = [bool](Test-Path -LiteralPath (Join-Path $ProgramRoot "node-install"))
        state_root_present = [bool](Test-Path -LiteralPath $StateRoot)
        node_state_present = [bool](Test-Path -LiteralPath (Join-Path $StateRoot "node"))
        link_root_present = [bool]($LinkRoot -and (Test-Path -LiteralPath $LinkRoot))
        link_bin_present = [bool]($LinkRoot -and (Test-Path -LiteralPath (Join-Path $LinkRoot "bin")))
        job_user_present = $JobUserPresent
        night_task_present = $NightTaskPresent
        firewall_rules = $FirewallRules
        machine_path = $MachinePath
        sshd_config_sha256 = $SshdSha
        wslconfig_sha256 = $WslConfigSha
        wsl_distro_present = ($WslVersion -gt 0)
        wsl_distro_version = $WslVersion
        preserved_files = $UserFiles
    }
}

# Compares two inventory snapshots and returns every drift finding.
function Compare-NodeProofInventory($Pre, $Post) {
    $Errors = New-Object System.Collections.Generic.List[string]
    if ($null -eq $Pre -or $Pre.captured -ne $true) {
        $Errors.Add("pre-install inventory is missing or uncaptured")
    }
    if ($null -eq $Post -or $Post.captured -ne $true) {
        $Errors.Add("post-failure inventory is missing or uncaptured")
    }
    if ($Errors.Count -gt 0) { return @($Errors) }

    $ScalarKeys = @(
        "service_present", "program_root_present", "program_current_present",
        "node_record_present", "state_root_present", "node_state_present",
        "link_root_present", "link_bin_present", "job_user_present",
        "night_task_present", "machine_path", "sshd_config_sha256",
        "wslconfig_sha256", "wsl_distro_present", "wsl_distro_version"
    )
    foreach ($Key in $ScalarKeys) {
        $PreHas = if ($Pre -is [Collections.IDictionary]) { $Pre.Contains($Key) } else { $null -ne $Pre.PSObject.Properties[$Key] }
        $PostHas = if ($Post -is [Collections.IDictionary]) { $Post.Contains($Key) } else { $null -ne $Post.PSObject.Properties[$Key] }
        if (-not $PreHas -or -not $PostHas) {
            $Errors.Add("inventory missing required field '$Key'")
            continue
        }
        $A = "$($Pre[$Key])"
        if (-not ($Pre -is [Collections.IDictionary])) { $A = "$($Pre.$Key)" }
        $B = "$($Post[$Key])"
        if (-not ($Post -is [Collections.IDictionary])) { $B = "$($Post.$Key)" }
        if ($A -cne $B) {
            $Errors.Add("inventory drift on '$Key': pre='$A' post='$B'")
        }
    }

    $PreFw = @()
    if ($Pre -is [Collections.IDictionary]) { $PreFw = @($Pre["firewall_rules"]) } elseif ($null -ne $Pre.firewall_rules) { $PreFw = @($Pre.firewall_rules) }
    $PostFw = @()
    if ($Post -is [Collections.IDictionary]) { $PostFw = @($Post["firewall_rules"]) } elseif ($null -ne $Post.firewall_rules) { $PostFw = @($Post.firewall_rules) }
    if (($PreFw -join "|") -cne ($PostFw -join "|")) {
        $Errors.Add("inventory drift on 'firewall_rules': pre='$($PreFw -join ',')' post='$($PostFw -join ',')'")
    }

    $PreFiles = [ordered]@{}
    $PreObj = if ($Pre -is [Collections.IDictionary]) { $Pre["preserved_files"] } else { $Pre.preserved_files }
    if ($null -eq $PreObj) {
        $Errors.Add("pre-install inventory missing 'preserved_files'")
        return @($Errors)
    }
    if ($PreObj -is [Collections.IDictionary]) {
        foreach ($K in $PreObj.Keys) { $PreFiles["$K"] = "$($PreObj[$K])" }
    } else {
        foreach ($P in $PreObj.PSObject.Properties) { $PreFiles["$($P.Name)"] = "$($P.Value)" }
    }

    $PostFiles = [ordered]@{}
    $PostObj = if ($Post -is [Collections.IDictionary]) { $Post["preserved_files"] } else { $Post.preserved_files }
    if ($null -eq $PostObj) {
        $Errors.Add("post-failure inventory missing 'preserved_files'")
        return @($Errors)
    }
    if ($PostObj -is [Collections.IDictionary]) {
        foreach ($K in $PostObj.Keys) { $PostFiles["$K"] = "$($PostObj[$K])" }
    } else {
        foreach ($P in $PostObj.PSObject.Properties) { $PostFiles["$($P.Name)"] = "$($P.Value)" }
    }

    foreach ($K in $PreFiles.Keys) {
        if (-not $PostFiles.Contains($K)) {
            $Errors.Add("pre-existing file missing after failure: '$K'")
        } elseif ($PostFiles[$K] -cne $PreFiles[$K]) {
            $Errors.Add("pre-existing file modified during failed install: '$K'")
        }
    }
    foreach ($K in $PostFiles.Keys) {
        if (-not $PreFiles.Contains($K)) {
            $Errors.Add("leftover file remained after failed install: '$K'")
        }
    }
    return @($Errors)
}

function Get-FieldValue($Obj, [string]$Name) {
    if ($null -eq $Obj) { return $null }
    if ($Obj -is [Collections.IDictionary]) {
        if ($Obj.Contains($Name)) { return $Obj[$Name] }
        return $null
    }
    $Prop = $Obj.PSObject.Properties[$Name]
    if ($null -ne $Prop) { return $Prop.Value }
    return $null
}

# The hosted record's own rules: the service is really registered and supervised from the release's
# files, every probe was made and its answer recorded, what the runner cannot show is listed as not
# proven, and the user's data also survived the good install and its uninstall.
function Test-HostedServiceRecord($Record, $Health) {
    $Errors = New-Object System.Collections.Generic.List[string]
    if ((Get-FieldValue $Health "skipped") -eq $true) { $Errors.Add("service_health check was skipped") }
    $Service = Get-FieldValue $Health "service"
    if ((Get-FieldValue $Service "registered") -ne $true) { $Errors.Add("the service manager must list ragon-node") }
    if ([string](Get-FieldValue $Service "start_mode") -ne "Auto") { $Errors.Add("ragon-node must start with Windows, got '$(Get-FieldValue $Service 'start_mode')'") }
    if ([string](Get-FieldValue $Service "state") -ne "Running") { $Errors.Add("the ragon-node service must be Running, got '$(Get-FieldValue $Service 'state')'") }
    if ([string](Get-FieldValue $Service "account") -ne "NT SERVICE\ragon-node") { $Errors.Add("ragon-node must run as its own service account, got '$(Get-FieldValue $Service 'account')'") }
    $Fields = ConvertTo-StatusFields ([string](Get-FieldValue $Health "status_output"))
    if ($Fields["service"] -ne "ragon-node" -or $Fields["supervisor"] -ne "running") {
        $Errors.Add("server status must report ragon-node with a running supervisor, got '$($Fields['service'])' '$($Fields['supervisor'])'")
    }
    if (-not $Fields["state"] -or -not $Fields["probe"]) { $Errors.Add("server status must report the engine's state and probe") }
    $Installed = [string](Get-FieldValue $Health "installed_engine_sha256")
    if ($Installed -notmatch '^[0-9a-f]{64}$' -or $Installed -ne [string](Get-FieldValue $Health "archive_engine_sha256")) {
        $Errors.Add("installed engine executable SHA-256 does not match the release archive member")
    }
    $StatusExit = Get-FieldValue $Health "status_exit_code"
    $Http = Get-FieldValue $Health "http_status"
    if ($null -eq $StatusExit -or $null -eq $Http) { $Errors.Add("the engine's health probes must be recorded, whatever they answered") }
    $Healthy = ($StatusExit -eq 0 -and $Http -eq 200)
    $NotProven = @(Get-FieldValue $Record "not_proven")
    if (-not $Healthy -and $NotProven -notcontains "engine_health") { $Errors.Add("an engine that did not answer must be listed under not_proven") }
    $StandIn = [string](Get-FieldValue (Get-FieldValue (Get-FieldValue $Record "install") "wsl_import") "stand_in")
    if ($StandIn -and $NotProven -notcontains "ragon_wsl_tarball") { $Errors.Add("a stand-in WSL root filesystem must be listed under not_proven") }

    $Fit = Get-FieldValue $Record "fit"
    if (-not [string](Get-FieldValue $Fit "override")) { $Errors.Add("a hosted proof must name the fit facts it was given") }
    if ([int](Get-FieldValue $Fit "refusal_exit_code") -eq 0 -or
        [string](Get-FieldValue $Fit "refusal") -notmatch "this machine cannot be a Ragon node") {
        $Errors.Add("without the override the installer must refuse the runner as a node")
    }
    # The seeded files keep their first bytes to the very end: through both rollback inventories too,
    # which alone would only show that the failed install changed nothing since the uninstall.
    $UserData = Get-FieldValue $Record "user_data"
    $Failure = Get-FieldValue $Record "induced_failure"
    $Before = Get-FieldValue $UserData "before_refusal"
    foreach ($Name in $ProofSeeds) {
        if ([string](Get-FieldValue $Before $Name) -notmatch '^[0-9a-f]{64}$') { $Errors.Add("user_data.before_refusal must hold the seeded file '$Name'") }
    }
    foreach ($Later in @(
        @{ Name = "after_refusal"; Files = (Get-FieldValue $UserData "after_refusal") },
        @{ Name = "after_uninstall"; Files = (Get-FieldValue $UserData "after_uninstall") },
        @{ Name = "before the failed install"; Files = (Get-FieldValue (Get-FieldValue $Failure "pre_inventory") "preserved_files") },
        @{ Name = "after the failed install"; Files = (Get-FieldValue (Get-FieldValue $Failure "post_inventory") "preserved_files") }
    )) {
        if ($null -eq $Later.Files) { $Errors.Add("missing user_data: $($Later.Name)"); continue }
        foreach ($Name in $ProofSeeds) {
            if ([string](Get-FieldValue $Later.Files $Name) -cne [string](Get-FieldValue $Before $Name)) { $Errors.Add("user data changed ($($Later.Name)): '$Name'") }
        }
    }
    return @($Errors)
}

# Validates a proof bundle JSON object against all TG99-1 acceptance requirements.
function Test-NodeProofRecord($Record) {
    $Errors = New-Object System.Collections.Generic.List[string]
    if ($null -eq $Record) {
        $Errors.Add("proof record is empty")
        return [ordered]@{ ok = $false; errors = @($Errors) }
    }
    if ((Get-FieldValue $Record "schema") -ne 1) {
        $Errors.Add("unsupported or missing proof schema (expected 1)")
    }
    $ProofMode = [string](Get-FieldValue $Record "mode")
    if ($ProofMode -notin @("fixture", "run", "hosted")) { $Errors.Add("proof mode must be fixture, run or hosted") }
    $VersionTag = [string](Get-FieldValue $Record "version")
    $CleanVer = $VersionTag.TrimStart("v")
    if ($CleanVer -notmatch '^\d+\.\d+\.\d+(?:\.\d+)?(?:[-+][A-Za-z0-9._-]+)?$') {
        $Errors.Add("missing or invalid release version '$VersionTag'")
    }
    $Target = [string](Get-FieldValue $Record "target")
    if ($Target -ne "x86_64-pc-windows-msvc") {
        $Errors.Add("Windows node proof requires target 'x86_64-pc-windows-msvc', got '$Target'")
    }

    # 1. Artifacts under test & signed manifest binding.
    $Artifacts = Get-FieldValue $Record "artifacts"
    if ($null -eq $Artifacts) {
        $Errors.Add("missing 'artifacts' section")
    } else {
        if ((Get-FieldValue $Artifacts "signature_verified") -ne $true) {
            $Errors.Add("release manifest signature_verified must be true")
        }
        $Signer = [string](Get-FieldValue $Artifacts "signer")
        if ($ProofMode -eq "run" -and $Signer -ne "release") {
            $Errors.Add("a live proof needs artifacts signed by the release key, got signer '$Signer'")
        }
        if ($ProofMode -eq "hosted" -and $Signer -notin @("release", "ephemeral")) {
            $Errors.Add("a hosted proof must say who signed the artifacts")
        }
        $SumsText = [string](Get-FieldValue $Artifacts "sha256sums_text")
        $SumsSha = [string](Get-FieldValue $Artifacts "sha256sums_sha256")
        if (-not $SumsText -or $SumsSha -notmatch '^[0-9a-f]{64}$') {
            $Errors.Add("missing signed SHA256SUMS content or digest")
        } elseif ((Get-StringSha256 $SumsText) -ne $SumsSha) {
            $Errors.Add("sha256sums_text does not match sha256sums_sha256")
        }
        $SignedSums = Read-Sha256SumsText $SumsText
        $FilesObj = Get-FieldValue $Artifacts "files"
        $RecordedFiles = @{}
        if ($null -ne $FilesObj) {
            if ($FilesObj -is [Collections.IDictionary]) {
                foreach ($K in $FilesObj.Keys) { $RecordedFiles["$K"] = "$($FilesObj[$K])" }
            } else {
                foreach ($P in $FilesObj.PSObject.Properties) { $RecordedFiles["$($P.Name)"] = "$($P.Value)" }
            }
        }
        $EngineName = "ragon-engine-$CleanVer-windows-gfx1151.zip"
        $WslName = "ragon-wsl-amd64.tar.gz"
        $TargetSumsName = "ragon-$Target.sha256sums"
        $RequiredAssets = @("fit.ps1", $TargetSumsName, $EngineName, $WslName)
        foreach ($Req in $RequiredAssets) {
            if (-not $RecordedFiles.ContainsKey($Req)) {
                $Errors.Add("required release artifact '$Req' is missing from artifacts.files")
            } elseif ($RecordedFiles[$Req] -notmatch '^[0-9a-f]{64}$') {
                $Errors.Add("artifact '$Req' has invalid SHA-256 '$($RecordedFiles[$Req])'")
            } elseif (-not $SignedSums.Contains($Req)) {
                $Errors.Add("signed SHA256SUMS does not list '$Req'")
            } elseif ($SignedSums[$Req] -ne $RecordedFiles[$Req]) {
                $Errors.Add("artifact '$Req' SHA-256 does not match signed SHA256SUMS")
            }
        }
        foreach ($ClientBin in @("ragon-$Target.gz", "codex-code-mode-host-$Target.gz")) {
            if (-not $RecordedFiles.ContainsKey($ClientBin) -or $RecordedFiles[$ClientBin] -notmatch '^[0-9a-f]{64}$') {
                $Errors.Add("required client archive '$ClientBin' is missing or has invalid SHA-256")
            }
        }
    }

    # 2. Positive install + real service health response + WSL import for the artifacts under test.
    $Install = Get-FieldValue $Record "install"
    if ($null -eq $Install) {
        $Errors.Add("missing 'install' section")
    } else {
        if ((Get-FieldValue $Install "skipped") -eq $true) {
            $Errors.Add("install exercise was skipped")
        }
        if ((Get-FieldValue $Install "exit_code") -ne 0) {
            $Errors.Add("install exit_code must be 0, got '$(Get-FieldValue $Install 'exit_code')'")
        }

        # 2a. Service health check.
        $Health = Get-FieldValue $Install "service_health"
        if ($null -eq $Health) {
            $Errors.Add("missing 'install.service_health' result")
        } elseif ($ProofMode -eq "hosted") {
            foreach ($E in (Test-HostedServiceRecord $Record $Health)) { $Errors.Add($E) }
        } else {
            if ((Get-FieldValue $Health "skipped") -eq $true) {
                $Errors.Add("service_health check was skipped")
            }
            if ((Get-FieldValue $Health "status_exit_code") -ne 0) {
                $Errors.Add("ragon server status exit code must be 0, got '$(Get-FieldValue $Health 'status_exit_code')'")
            }
            $StatusOut = [string](Get-FieldValue $Health "status_output")
            $Fields = ConvertTo-StatusFields $StatusOut
            if ($Fields["service"] -ne "ragon-node") {
                $Errors.Add("server status must report 'service: ragon-node', got '$($Fields['service'])'")
            }
            if ($Fields["supervisor"] -ne "running") {
                $Errors.Add("server status must report 'supervisor: running', got '$($Fields['supervisor'])'")
            }
            if ($Fields["state"] -ne "healthy") {
                $Errors.Add("server status must report 'state: healthy', got '$($Fields['state'])'")
            }
            if ($Fields["probe"] -ne "ok") {
                $Errors.Add("server status must report 'probe: ok', got '$($Fields['probe'])'")
            }
            if (-not $Fields["engine_pid"] -or $Fields["engine_pid"] -notmatch '^\d+$' -or [int]$Fields["engine_pid"] -le 0) {
                $Errors.Add("server status must report a live numeric engine_pid")
            }
            if ((Get-FieldValue $Health "http_status") -ne 200) {
                $Errors.Add("service health HTTP probe must return 200, got '$(Get-FieldValue $Health 'http_status')'")
            }
            $HttpUrl = [string](Get-FieldValue $Health "http_url")
            if (-not $HttpUrl -or $HttpUrl -notmatch '^http://127\.0\.0\.1:\d+/v1/models$' -or $Fields["url"] -ne $HttpUrl) {
                $Errors.Add("service health http_url '$HttpUrl' must be loopback /v1/models matching status url '$($Fields['url'])'")
            }
            $InstalledSha = [string](Get-FieldValue $Health "installed_engine_sha256")
            $ArchiveExeSha = [string](Get-FieldValue $Health "archive_engine_sha256")
            if ($InstalledSha -notmatch '^[0-9a-f]{64}$' -or $InstalledSha -ne $ArchiveExeSha) {
                $Errors.Add("installed engine executable SHA-256 does not match the release archive member")
            }
            $BodyRaw = [string](Get-FieldValue $Health "http_body")
            if (-not $BodyRaw) {
                $Errors.Add("service health http_body is empty (real /v1/models JSON response required)")
            } else {
                try {
                    $Parsed = $BodyRaw | ConvertFrom-Json
                    $Models = @(Get-FieldValue $Parsed "data")
                    if ($Models.Count -lt 1 -or -not [string](Get-FieldValue $Models[0] "id")) {
                        $Errors.Add("service health /v1/models response has no model entry in data[].id")
                    }
                    if ($ProofMode -eq "fixture" -and
                        [string](Get-FieldValue $Models[0] "artifact_sha256") -ne $InstalledSha) {
                        $Errors.Add("fixture HTTP response does not identify the installed engine executable")
                    }
                } catch {
                    $Errors.Add("service health http_body is not valid JSON")
                }
            }
            $RecordedEngineSha = if ($null -ne $Artifacts) {
                $FObj = Get-FieldValue $Artifacts "files"
                [string](Get-FieldValue $FObj "ragon-engine-$CleanVer-windows-gfx1151.zip")
            } else { "" }
            $HealthEngineSha = [string](Get-FieldValue $Health "engine_artifact_sha256")
            if (-not $HealthEngineSha -or ($RecordedEngineSha -and $HealthEngineSha -ne $RecordedEngineSha)) {
                $Errors.Add("service_health engine_artifact_sha256 does not match the engine artifact under test")
            }
        }

        # 2b. WSL import check.
        $Wsl = Get-FieldValue $Install "wsl_import"
        if ($null -eq $Wsl) {
            $Errors.Add("missing 'install.wsl_import' result")
        } else {
            if ((Get-FieldValue $Wsl "skipped") -eq $true) {
                $Errors.Add("wsl_import check was skipped")
            }
            if ((Get-FieldValue $Wsl "imported") -ne $true) {
                $Errors.Add("wsl_import.imported must be true for the release tarball under test")
            }
            if ([string](Get-FieldValue $Wsl "distro") -ne "Ragon") {
                $Errors.Add("wsl_import.distro must be 'Ragon', got '$(Get-FieldValue $Wsl 'distro')'")
            }
            if ((Get-FieldValue $Wsl "wsl_version") -ne 2) {
                $Errors.Add("wsl_import.wsl_version must be 2, got '$(Get-FieldValue $Wsl 'wsl_version')'")
            }
            $ExpectedTarSha = if ($null -ne $Artifacts) {
                $FObj = Get-FieldValue $Artifacts "files"
                [string](Get-FieldValue $FObj "ragon-wsl-amd64.tar.gz")
            } else { "" }
            $ActualTarSha = [string](Get-FieldValue $Wsl "tarball_sha256")
            if (-not $ActualTarSha -or ($ExpectedTarSha -and $ActualTarSha -ne $ExpectedTarSha)) {
                $Errors.Add("wsl_import.tarball_sha256 '$ActualTarSha' does not match signed artifact '$ExpectedTarSha'")
            }
            if ((Get-FieldValue $Wsl "exec_exit_code") -ne 0) {
                $Errors.Add("wsl_import probe exec_exit_code must be 0, got '$(Get-FieldValue $Wsl 'exec_exit_code')'")
            }
            $ExecOut = [string](Get-FieldValue $Wsl "exec_output")
            $ImportEvidence = [string](Get-FieldValue $Wsl "import_output")
            if ($ImportEvidence -cne "TG99-1 WSL import staged SHA-256: $ActualTarSha") {
                $Errors.Add("WSL proof must record the staged tarball hash from the successful import")
            }
            if ($ProofMode -in @("run", "hosted")) {
                if ($ExecOut.Trim() -cne "Linux") { $Errors.Add("live WSL probe must report the distro kernel name Linux") }
            } elseif (-not $ExecOut -or $ExecOut.Trim() -ne "ragon-wsl-ok:$ActualTarSha") {
                $Errors.Add("wsl_import probe exec_output must confirm imported artifact digest 'ragon-wsl-ok:<sha256>'")
            }
        }
    }

    # 3. Induced failure path + pre-/post-install inventory check.
    $Failure = Get-FieldValue $Record "induced_failure"
    if ($null -eq $Failure) {
        $Errors.Add("missing 'induced_failure' section")
    } else {
        if ((Get-FieldValue $Failure "skipped") -eq $true) {
            $Errors.Add("induced_failure check was skipped")
        }
        $Fault = [string](Get-FieldValue $Failure "induced_error")
        if (-not $Fault) {
            $Errors.Add("induced_failure.induced_error description is missing")
        }
        $FailExit = Get-FieldValue $Failure "exit_code"
        if ($null -eq $FailExit -or [int]$FailExit -eq 0) {
            $Errors.Add("induced_failure install must fail with non-zero exit_code, got '$FailExit'")
        }
        $FailureOutput = [string](Get-FieldValue $Failure "error_message")
        $HasDiagnostic = if ($ProofMode -in @("run", "hosted")) {
            [bool](Get-LiveFailureDiagnostic $FailureOutput)
        } else {
            $FailureOutput -match 'sshd -t rejected it \(255\): sshd -t induced syntax failure'
        }
        if ((Get-FieldValue $Failure "fault_reached") -ne $true -or -not $HasDiagnostic) {
            $Errors.Add("induced_failure must reach sshd -t and propagate the injected diagnostic")
        }
        $PreInv = Get-FieldValue $Failure "pre_inventory"
        $PostInv = Get-FieldValue $Failure "post_inventory"
        if ((Get-FieldValue $PreInv "wsl_distro_present") -ne $true -or (Get-FieldValue $PreInv "wsl_distro_version") -ne 2) {
            $Errors.Add("rollback baseline must retain the pre-existing Ragon WSL 2 distribution")
        }
        $PreFilesObj = Get-FieldValue $PreInv "preserved_files"
        $PreCount = 0
        if ($null -ne $PreFilesObj) {
            if ($PreFilesObj -is [Collections.IDictionary]) { $PreCount = $PreFilesObj.Count }
            else { $PreCount = @($PreFilesObj.PSObject.Properties).Count }
        }
        if ($PreCount -lt 1) {
            $Errors.Add("induced_failure.pre_inventory.preserved_files must seed at least one pre-existing user data file")
        }
        foreach ($InvErr in (Compare-NodeProofInventory $PreInv $PostInv)) {
            $Errors.Add($InvErr)
        }
    }

    return [ordered]@{
        ok = ($Errors.Count -eq 0)
        errors = @($Errors)
    }
}

# Builds a disposable signed release folder matching the release-build.yml Windows node artifact
# layout, signed with an ephemeral Ed25519 key (never a live key).
function New-SyntheticNodeRelease([string]$Dir, [string]$Version, [string]$FitSource) {
    $CleanVer = $Version.TrimStart("v")
    $Target = "x86_64-pc-windows-msvc"
    $AssetsDir = Join-Path $Dir "assets"
    $KeysDir = Join-Path $Dir "keys"
    New-Item -ItemType Directory -Force -Path $AssetsDir, $KeysDir | Out-Null

    $FitText = (Get-Content -LiteralPath $FitSource -Raw) -replace '("release":\s*")[^"]+(")', "`${1}$CleanVer`${2}"
    [IO.File]::WriteAllText((Join-Path $AssetsDir "fit.ps1"), $FitText)

    $TargetSumsLines = New-Object System.Collections.Generic.List[string]
    foreach ($Name in @("ragon", "codex-code-mode-host")) {
        $Raw = Join-Path $Dir "$Name.raw"
        [IO.File]::WriteAllText($Raw, "synthetic-$Name-$CleanVer`n")
        $GzName = "$Name-$Target.gz"
        $GzPath = Join-Path $AssetsDir $GzName
        $In = [IO.File]::OpenRead($Raw)
        try {
            $Out = [IO.File]::Create($GzPath)
            try {
                $Gz = New-Object IO.Compression.GZipStream($Out, [IO.Compression.CompressionMode]::Compress)
                try { $In.CopyTo($Gz) } finally { $Gz.Dispose() }
            } finally { $Out.Dispose() }
        } finally { $In.Dispose() }
        Remove-Item -Force -LiteralPath $Raw
        $TargetSumsLines.Add("$(Get-FileSha256 $GzPath)  $GzName")
    }
    $TargetSumsName = "ragon-$Target.sha256sums"
    [IO.File]::WriteAllText((Join-Path $AssetsDir $TargetSumsName), (($TargetSumsLines -join "`n") + "`n"))

    $EngineSrc = Join-Path $Dir "engine-src"
    New-Item -ItemType Directory -Force -Path (Join-Path $EngineSrc "kernels") | Out-Null
    [IO.File]::WriteAllText((Join-Path $EngineSrc "ragon-serve.exe"), "synthetic-ragon-serve-$CleanVer")
    [IO.File]::WriteAllText((Join-Path $EngineSrc "kernels\gfx1151.co"), "synthetic-hip-kernel")
    $EngineName = "ragon-engine-$CleanVer-windows-gfx1151.zip"
    [IO.Compression.ZipFile]::CreateFromDirectory($EngineSrc, (Join-Path $AssetsDir $EngineName))
    Remove-Item -Recurse -Force -LiteralPath $EngineSrc

    $WslPath = Join-Path $AssetsDir "ragon-wsl-amd64.tar.gz"
    [IO.File]::WriteAllText($WslPath, "synthetic-wsl-rootfs-$CleanVer")

    $Keygen = (Get-Command ssh-keygen -CommandType Application | Select-Object -First 1).Source
    if (-not $Keygen) { throw "ssh-keygen is required to sign synthetic release artifacts" }
    $KeyFile = Join-Path $KeysDir "release-key"
    $Proc = Start-Process -FilePath $Keygen -ArgumentList "-q -t ed25519 -N `"`" -C synthetic-proof -f `"$KeyFile`"" -NoNewWindow -Wait -PassThru
    if ($Proc.ExitCode -ne 0) { throw "ssh-keygen failed to create ephemeral key ($($Proc.ExitCode))" }

    $AllFiles = @(Get-ChildItem -LiteralPath $AssetsDir -File | Sort-Object Name)
    $SumsLines = @($AllFiles | ForEach-Object { "$(Get-FileSha256 $_.FullName)  $($_.Name)" })
    $SumsPath = Join-Path $AssetsDir "SHA256SUMS"
    $SumsText = ($SumsLines -join "`n") + "`n"
    [IO.File]::WriteAllText($SumsPath, $SumsText)
    & $Keygen -q -Y sign -f $KeyFile -n ragon-release $SumsPath
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath "$SumsPath.sig")) {
        throw "ssh-keygen failed to sign SHA256SUMS"
    }

    $Recorded = [ordered]@{}
    foreach ($F in $AllFiles) {
        $Recorded[$F.Name] = Get-FileSha256 $F.FullName
    }
    return @{
        AssetsDir = $AssetsDir
        PublicKey = (Get-Content -LiteralPath "$KeyFile.pub" -Raw).Trim()
        Keygen = $Keygen
        Version = "v$CleanVer"
        CleanVersion = $CleanVer
        Target = $Target
        SumsText = $SumsText
        SumsSha256 = (Get-StringSha256 $SumsText)
        Files = $Recorded
    }
}

# Runs a self-contained fixture exercise of `install.ps1 -Role node -Source <assets>` (with a real
# loopback HTTP `/v1/models` health listener, recorded WSL2 import + probe, and an induced
# mid-install failure verifying pre-/post-install inventory and user data survival).
function Invoke-NodeProofFixture([string]$InstallerPath, [string]$FitFixturesDir, [string]$Version, [string]$WorkDir, [switch]$CheckRollbackControls) {
    $CleanRoot = $false
    if (-not $WorkDir) {
        $WorkDir = Join-Path ([IO.Path]::GetTempPath()) ("ragon-node-proof-" + [Guid]::NewGuid().ToString("N"))
        $CleanRoot = $true
    }
    New-Item -ItemType Directory -Force -Path $WorkDir | Out-Null
    try {
        $FitSource = Join-Path (Split-Path -Parent (Resolve-Path $InstallerPath).Path) "scripts\fit\fit.ps1"
        $Rel = New-SyntheticNodeRelease (Join-Path $WorkDir "release") $Version $FitSource

        # Start a real loopback HTTP /v1/models server on an ephemeral port so the service health
        # check exercises a genuine TCP HTTP 200 JSON response rather than a stubbed boolean.
        $Listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
        $Listener.Start()
        $Port = ([System.Net.IPEndPoint]$Listener.LocalEndpoint).Port
        $EngineName = "ragon-engine-$($Rel.CleanVersion)-windows-gfx1151.zip"
        $EngineZipPath = Join-Path $Rel.AssetsDir $EngineName
        $PositiveStateFile = Join-Path $WorkDir "positive\host-state.json"
        $StopServer = [Threading.ManualResetEventSlim]::new($false)
        $ServerPS = [PowerShell]::Create()
        [void]$ServerPS.AddScript({
            param($Listener, $StateFile, $StopEvent)
            while (-not $StopEvent.IsSet) {
                if (-not $Listener.Pending()) {
                    Start-Sleep -Milliseconds 15
                    continue
                }
                try {
                    $Client = $Listener.AcceptTcpClient()
                    try {
                        $Stream = $Client.GetStream()
                        $Stream.ReadTimeout = 2000
                        $Reader = New-Object IO.StreamReader($Stream, [Text.Encoding]::ASCII, $false, 1024, $true)
                        $ReqLine = $Reader.ReadLine()
                        while ($true) {
                            $Hdr = $Reader.ReadLine()
                            if ($null -eq $Hdr -or $Hdr -eq "") { break }
                        }
                        $Status = "404 Not Found"
                        $Payload = '{}'
                        if ($ReqLine -match '^GET /v1/models ') {
                            $Status = "503 Service Unavailable"
                            if (Test-Path -LiteralPath $StateFile -PathType Leaf) {
                                $Service = Get-Content -LiteralPath $StateFile -Raw | ConvertFrom-Json
                                if ($Service.ServiceInstalled -and $Service.ServiceRunning -and $Service.EnginePath -and
                                    (Test-Path -LiteralPath $Service.EnginePath -PathType Leaf)) {
                                    $Sha = (Get-FileHash -Algorithm SHA256 -LiteralPath $Service.EnginePath).Hash.ToLowerInvariant()
                                    $Payload = @{ object = "list"; data = @(@{ id = "RadixArk/Qwen3.8-27B-NVFP4"; artifact_sha256 = $Sha }) } |
                                        ConvertTo-Json -Compress -Depth 4
                                    $Status = "200 OK"
                                }
                            }
                        }
                        $BodyBytes = [Text.Encoding]::UTF8.GetBytes($Payload)
                        $Header = "HTTP/1.1 $Status`r`nContent-Type: application/json`r`nContent-Length: $($BodyBytes.Length)`r`nConnection: close`r`n`r`n"
                        $HeaderBytes = [Text.Encoding]::ASCII.GetBytes($Header)
                        $Stream.Write($HeaderBytes, 0, $HeaderBytes.Length)
                        $Stream.Write($BodyBytes, 0, $BodyBytes.Length)
                        $Stream.Flush()
                    } finally {
                        $Client.Close()
                    }
                } catch { }
            }
        }).AddArgument($Listener).AddArgument($PositiveStateFile).AddArgument($StopServer)
        $ServerAsync = $ServerPS.BeginInvoke()

        try {
            # Prepare a sandboxed host environment and drive the real install.ps1 entry point
            # (`-Role node -Source ...`) with OS-boundary shims so every signature, fit, asset
            # hash, WSL staging, node placement, health probe and rollback path in install.ps1 runs.
            $RawInstaller = Get-Content -LiteralPath $InstallerPath -Raw
            $Patched = [regex]::Replace($RawInstaller, '(?m)^\$ReleaseKeys = [^\r\n]*', "`$ReleaseKeys = @('$($Rel.PublicKey)')")
            # The WSL import takes a machine-wide lock and refuses while another holds it. The fixture's WSL
            # is its own, so its lock is too: another run or the installer's own tests may work beside it.
            $WslLock = '"Global\Ragon.Wsl.Install"'
            if ($Patched.Split(@($WslLock), [StringSplitOptions]::None).Count -ne 2) {
                throw "Expected one WSL install lock in the installer"
            }
            $Patched = $Patched.Replace($WslLock, "`"Global\Ragon.Wsl.Install.$([Guid]::NewGuid().ToString('N'))`"")
            $Patched = Add-WslImportEvidence (Enable-WslPart $Patched)
            $Patched = $Patched.Replace('$Build = [Environment]::OSVersion.Version.Build', '$Build = 26100')
            $Patched = [regex]::Replace($Patched, '(?m)^(\s*\$Elevated = )[^\r\n]+', '${1}$$true')

            $Tokens = $null; $ParseErrors = $null
            $Ast = [Management.Automation.Language.Parser]::ParseInput($Patched, [ref]$Tokens, [ref]$ParseErrors)
            if ($ParseErrors.Count -gt 0) { throw "install.ps1 parse error: $($ParseErrors[0].Message)" }

            $Replacements = @{
                "Test-ZipEntriesSafe" = @'
{
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $Sep = [IO.Path]::DirectorySeparatorChar
    $Base = [IO.Path]::GetFullPath($Destination).TrimEnd('\', '/') + $Sep
    $Archive = [IO.Compression.ZipFile]::OpenRead($Zip)
    try {
        foreach ($Entry in $Archive.Entries) {
            $Norm = $Entry.FullName.Replace('\', $Sep).Replace('/', $Sep)
            $Target = [IO.Path]::GetFullPath((Join-Path $Destination $Norm))
            if (-not $Target.StartsWith($Base, [StringComparison]::OrdinalIgnoreCase)) { return $false }
        }
    } finally { $Archive.Dispose() }
    return $true
}
'@
                "Find-SshKeygen" = '{ return $global:RagonProofHost.Keygen }'
                "Test-Signature" = @'
{
    $OutFile = Join-Path (Split-Path -Parent $Signers) "verify.out"
    if ($IsLinux -or $IsMacOS) {
        & /bin/sh -c 'msg=$1; shift; exec "$@" < "$msg"' sh $Message $Keygen -Y verify -f $Signers -I ragon-release -n $Namespace -s $Signature > $OutFile 2>&1
        $script:VerifyOutput = (Get-Content -LiteralPath $OutFile -Raw -ErrorAction SilentlyContinue).Trim()
        return ($LASTEXITCODE -eq 0)
    }
    $Arguments = "-Y verify -f `"$Signers`" -I ragon-release -n $Namespace -s `"$Signature`""
    $Process = Start-Process -FilePath $Keygen -ArgumentList $Arguments -RedirectStandardInput $Message -RedirectStandardOutput $OutFile -RedirectStandardError "$OutFile.err" -NoNewWindow -Wait -PassThru
    $script:VerifyOutput = (@(Get-Content -Path $OutFile, "$OutFile.err" -ErrorAction SilentlyContinue) -join " ").Trim()
    return ($Process.ExitCode -eq 0)
}
'@
                "Invoke-FitCheck" = @'
{
    $Text = (& (Get-ProofShell) -NoProfile -ExecutionPolicy Bypass -File $Path -Json 2>$null) -join "`n"
    if ($LASTEXITCODE -ne 0) { return $null }
    return ($Text | ConvertFrom-Json)
}
'@
                "Get-WslContext" = @'
{
    $H = $global:RagonProofHost
    $WslHooks = @{
        StageRoot = $H.WslStageRoot
        WslEnabled = { [bool]$H.HostState.WslEnabled }.GetNewClosure()
        RebootPending = { $false }
        DistroPresent = { param($Name) (& $H.SyncState); [bool]$H.HostState.WslDistros.ContainsKey($Name) }.GetNewClosure()
        WslEnable = { param($Features) $H.HostState.WslEnabled = $true }.GetNewClosure()
    }
    $WslTools = @{ Wsl = $H.WslTool }
    $WslConfigPath = Join-Path $H.UserHome ".wslconfig"
    $WslImportDir = Join-Path $StateDir "wsl\$WslDistro"
    return @{ Hooks = $WslHooks; State = (Get-WslState $WslHooks); Tools = $WslTools; Tarball = "ragon-wsl-amd64.tar.gz"
              ImportDir = $WslImportDir; Config = $WslConfigPath; Gb = 8 }
}
'@
                "Edit-NodeMachinePath" = @'
{
    $H = $global:RagonProofHost
    $Entries = @($H.HostState.MachinePath -split ";" | Where-Object { $_ -and $_ -ne $Dir })
    if ($Add) { $Entries += $Dir }
    $H.HostState.MachinePath = ($Entries -join ";")
}
'@
                "New-NodeClosedDir" = @'
{
    New-Item -ItemType Directory -Force -Path $Path | Out-Null
    return @(@(Find-NodeUntrusted $Path $Hooks $Also $Skip) + @(Find-NodeAclProblems $Path $Mode $Hooks))
}
'@
                "New-NodeLink" = @'
{
    if (-not $Paths.LinkRoot) { return }
    # Not Remove-Item: on a junction it throws a null reference under Windows PowerShell 5.1.
    if (Test-Path -LiteralPath $Paths.LinkBin) { [IO.Directory]::Delete($Paths.LinkBin) }
    Set-NodeTree $Paths.LinkRoot $Tools @("*S-1-5-18:(OI)(CI)(F)", "*S-1-5-32-544:(OI)(CI)(F)", "*S-1-5-32-545:(OI)(CI)(RX)")
    $LinkKind = if ($IsLinux -or $IsMacOS) { "SymbolicLink" } else { "Junction" }
    New-Item -ItemType $LinkKind -Path $Paths.LinkBin -Target $Paths.Bin | Out-Null
}
'@
                "Remove-NodeLink" = @'
{
    if (-not $Paths.LinkRoot -or -not (Test-Path -LiteralPath $Paths.LinkRoot)) { return }
    # Not Remove-Item: on a junction it throws a null reference under Windows PowerShell 5.1.
    if (Test-Path -LiteralPath $Paths.LinkBin) { [IO.Directory]::Delete($Paths.LinkBin) }
    if (-not (Get-ChildItem -Force -LiteralPath $Paths.LinkRoot)) { Remove-Item -Force -LiteralPath $Paths.LinkRoot }
}
'@
            }
            $Spans = @()
            foreach ($Stmt in $Ast.EndBlock.Statements) {
                if ($Stmt -is [Management.Automation.Language.FunctionDefinitionAst] -and $Replacements.ContainsKey($Stmt.Name)) {
                    $Spans += @{ Start = $Stmt.Body.Extent.StartOffset; End = $Stmt.Body.Extent.EndOffset; Text = $Replacements[$Stmt.Name] }
                }
            }
            foreach ($Span in ($Spans | Sort-Object { $_.Start } -Descending)) {
                $Patched = $Patched.Substring(0, $Span.Start) + $Span.Text + $Patched.Substring($Span.End)
            }
            # Route $NodeTools and $NodeHooks in the node block to $script:ProofHost's recording host adapter.
            $HookAnchor = '$NodeTools = @{'
            $HookEnd = 'if ($NoPath) {'
            $StartIdx = $Patched.IndexOf($HookAnchor)
            $EndIdx = $Patched.IndexOf($HookEnd, $StartIdx)
            if ($StartIdx -lt 0 -or $EndIdx -lt 0) { throw "could not locate NodeTools/NodeHooks seam in install.ps1" }
            $HostBinding = @'
$NodeTools = @{
            Ragon = $global:RagonProofHost.RagonTool
            Sc = $global:RagonProofHost.ScTool
            Icacls = $global:RagonProofHost.IcaclsTool
            Sshd = $global:RagonProofHost.SshdTool
        }
        $NodeTrustedAlso = @("S-1-5-32-544")
        $NodeHooks = $global:RagonProofHost.NodeHooks

'@
            $Patched = $Patched.Substring(0, $StartIdx) + $HostBinding + $Patched.Substring($EndIdx)
            $Patched = $Patched.Replace('@([Security.Principal.WindowsIdentity]::GetCurrent().User.Value) +', '@("S-1-5-32-544") +')
            $Patched = $Patched.Replace('ForEach-Object { (Get-LocalUser -Name $_ -ErrorAction SilentlyContinue).SID.Value }', 'ForEach-Object { $null }')
            # Also stub user-PATH registry write on non-Windows so client step reaches node step cleanly.
            $PathAnchor = 'if (-not $NoPath) {'
            $PathEnd = '# -- the sandbox, the firewall and the audit'
            $PStart = $Patched.IndexOf($PathAnchor)
            $PEnd = $Patched.IndexOf($PathEnd, $PStart)
            if ($PStart -ge 0 -and $PEnd -gt $PStart) {
                $Patched = $Patched.Substring(0, $PStart) + "if (-not `$NoPath -and -not (`$IsLinux -or `$IsMacOS)) { }`n" + $Patched.Substring($PEnd)
            }

            # Helper that builds an isolated host root and runs the patched installer entry point in-process.
            function New-FixtureHost([string]$CaseDir, [string]$KeygenPath, [int]$ListenPort, [string]$InduceFailOn) {
                $PF = Join-Path $CaseDir "ProgramFiles"
                $PD = Join-Path $CaseDir "ProgramData"
                $Link = Join-Path $CaseDir "LinkRoot"
                $UHome = Join-Path $CaseDir "UserHome"
                $LocalApp = Join-Path $CaseDir "LocalAppData"
                $Stage = Join-Path $CaseDir "WslStage"
                $ToolsDir = Join-Path $CaseDir "Tools"
                $StateFile = Join-Path $CaseDir "host-state.json"
                New-Item -ItemType Directory -Force -Path $PF, $PD, $UHome, $LocalApp, $Stage, $ToolsDir | Out-Null

                $SshdCfg = Join-Path $PD "ssh\sshd_config"
                New-Item -ItemType Directory -Force -Path (Split-Path -Parent $SshdCfg) | Out-Null
                [IO.File]::WriteAllText($SshdCfg, "Port 22`r`nSubsystem sftp sftp-server.exe`r`n")

                $HostState = @{
                    ServiceInstalled = $false
                    ServiceRunning = $false
                    ServicePort = $ListenPort
                    ServiceStateDir = ""
                    EnginePath = ""
                    JobUser = $false
                    NightTask = $false
                    Firewall = New-Object System.Collections.Generic.List[string]
                    MachinePath = "C:\Windows\System32"
                    WslEnabled = $true
                    WslDistros = @{}
                    InduceFailOn = $InduceFailOn
                }
                $SaveHostState = {
                    $Data = [ordered]@{
                        ServiceInstalled = $HostState.ServiceInstalled
                        ServiceRunning = $HostState.ServiceRunning
                        ServicePort = $HostState.ServicePort
                        ServiceStateDir = $HostState.ServiceStateDir
                        EnginePath = $HostState.EnginePath
                        NightTask = $HostState.NightTask
                        Firewall = @($HostState.Firewall)
                        WslDistros = $HostState.WslDistros
                        InduceFailOn = $HostState.InduceFailOn
                    }
                    [IO.File]::WriteAllText($StateFile, ($Data | ConvertTo-Json -Compress -Depth 5))
                }.GetNewClosure()
                & $SaveHostState

                $PwshBin = Get-ProofShell

                $MakeShim = {
                    param([string]$Name, [string]$BodyText)
                    $Ps1 = Join-Path $ToolsDir "$Name.ps1"
                    [IO.File]::WriteAllText($Ps1, $BodyText + "`n")
                    if ($IsLinux -or $IsMacOS) {
                        $Sh = Join-Path $ToolsDir $Name
                        [IO.File]::WriteAllText($Sh, "#!/bin/sh`nexec `"$PwshBin`" -NoProfile -File `"$Ps1`" `"`$@`"`n")
                        & chmod +x $Sh
                        return $Sh
                    }
                    $Cmd = Join-Path $ToolsDir "$Name.cmd"
                    [IO.File]::WriteAllText($Cmd, "@echo off`r`n`"$PwshBin`" -NoProfile -ExecutionPolicy Bypass -File `"$Ps1`" %*`r`nexit /b %ERRORLEVEL%`r`n")
                    return $Cmd
                }

                $IcaclsBody = @'
$State = Get-Content -LiteralPath "__STATE_FILE__" -Raw | ConvertFrom-Json
if ($State.InduceFailOn -eq "icacls-web" -and ($args -join " ") -match "[\\/]web ") { Write-Error "induced icacls failure on web home"; exit 5 }
exit 0
'@.Replace("__STATE_FILE__", $StateFile)
                $IcaclsTool = & $MakeShim "icacls-shim" $IcaclsBody

                $SshdBody = @'
$Path = "__STATE_FILE__"
$State = Get-Content -LiteralPath $Path -Raw | ConvertFrom-Json
if ($args[0] -eq "-t" -and $args[1] -eq "-f" -and
    $State.ServiceInstalled -and $State.InduceFailOn -in @("sshd", "web-restore")) {
    $Advert = Join-Path (Split-Path -Parent $Path) "ProgramData\Ragon\web\.config\dreamference\node-advertise.json"
    if (-not (Test-Path -LiteralPath $Advert -PathType Leaf)) { exit 1 }
    if ($State.InduceFailOn -eq "web-restore") {
        [IO.File]::Delete($Advert)
        [void][IO.Directory]::CreateDirectory($Advert)
    }
    [IO.File]::WriteAllText("$Path.sshd-reached", "sshd -t")
    Write-Output "sshd -t induced syntax failure"
    exit 255
}
exit 0
'@.Replace("__STATE_FILE__", $StateFile)
                $SshdTool = & $MakeShim "sshd-shim" $SshdBody

                $ScBody = @'
$Path = "__STATE_FILE__"
$State = Get-Content -LiteralPath $Path -Raw | ConvertFrom-Json
if ($args[0] -eq "start") { $State.ServiceRunning = $true }
if ($args[0] -eq "stop") { $State.ServiceRunning = $false }
if ($args[0] -eq "delete") { $State.ServiceInstalled = $false; $State.ServiceRunning = $false }
[IO.File]::WriteAllText($Path, ($State | ConvertTo-Json -Compress -Depth 5))
exit 0
'@.Replace("__STATE_FILE__", $StateFile)
                $ScTool = & $MakeShim "sc-shim" $ScBody

                $WslBody = @'
$Path = "__STATE_FILE__"
$State = Get-Content -LiteralPath $Path -Raw | ConvertFrom-Json
if ($args[0] -eq "--import") {
    $Distro = $args[1]; $ImportDir = $args[2]; $TarPath = $args[3]; $Ver = [int]$args[5]
    $Sha = (Get-FileHash -Algorithm SHA256 -LiteralPath $TarPath).Hash.ToLowerInvariant()
    [IO.File]::WriteAllText((Join-Path $ImportDir "rootfs-sha256.txt"), $Sha)
    $Map = @{}
    if ($null -ne $State.WslDistros) { foreach ($P in $State.WslDistros.PSObject.Properties) { $Map[$P.Name] = $P.Value } }
    $Map[$Distro] = @{ dir = $ImportDir; version = $Ver; sha256 = $Sha }
    $State | Add-Member -NotePropertyName WslDistros -NotePropertyValue $Map -Force
    [IO.File]::WriteAllText($Path, ($State | ConvertTo-Json -Compress -Depth 5))
    exit 0
}
if ($args[0] -eq "-d") {
    $Distro = $args[1]
    $Entry = if ($null -ne $State.WslDistros) { $State.WslDistros.PSObject.Properties[$Distro] } else { $null }
    if ($null -eq $Entry) { Write-Error "distro $Distro not registered"; exit 1 }
    $Cmd = ($args[3..($args.Count - 1)] -join " ")
    if ($Cmd -eq "/bin/true") { exit 0 }
    if ($Cmd -eq "ragon-wsl-probe") { Write-Output "ragon-wsl-ok:$($Entry.Value.sha256)"; exit 0 }
    exit 0
}
exit 0
'@.Replace("__STATE_FILE__", $StateFile)
                $WslTool = & $MakeShim "wsl-shim" $WslBody

                $RagonBody = @'
$Path = "__STATE_FILE__"
$State = Get-Content -LiteralPath $Path -Raw | ConvertFrom-Json
if ($args[0] -eq "server" -and $args[1] -eq "--help") {
    Write-Output "usage: server <install|uninstall|status> [--advertise NODE_ID] [--jobs-dir D]"
    exit 0
}
if ($args[0] -eq "server" -and $args[1] -eq "install") {
    if ($State.InduceFailOn -eq "server-install") { Write-Output "induced supervisor install failure"; exit 5 }
    $PortIdx = [array]::IndexOf($args, "--port")
    $DirIdx = [array]::IndexOf($args, "--state-dir")
    $SepIdx = [array]::IndexOf($args, "--")
    $State.ServiceInstalled = $true
    if ($PortIdx -ge 0) { $State.ServicePort = [int]$args[$PortIdx + 1] }
    if ($DirIdx -ge 0) { $State.ServiceStateDir = $args[$DirIdx + 1] }
    if ($SepIdx -ge 0 -and ($SepIdx + 1) -lt $args.Count) { $State.EnginePath = $args[$SepIdx + 1] }
    $State.Firewall = @("Ragon-Node-ragon-node-mDNS", "Ragon-Node-ragon-node-Web", "Ragon-Node-ragon-node-TCP", "Ragon-Node-ragon-node-Front", "Ragon-Node-ragon-node-Link")
    [IO.File]::WriteAllText($Path, ($State | ConvertTo-Json -Compress -Depth 5))
    exit 0
}
if ($args[0] -eq "server" -and $args[1] -eq "uninstall") {
    $State.ServiceInstalled = $false; $State.ServiceRunning = $false; $State.Firewall = @()
    [IO.File]::WriteAllText($Path, ($State | ConvertTo-Json -Compress -Depth 5))
    exit 0
}
if ($args[0] -eq "server" -and $args[1] -eq "status") {
    $Port = [int]$State.ServicePort
    $ProbeText = "no answer"; $Code = 3; $SvcState = if ($State.ServiceInstalled) { if ($State.ServiceRunning) { "running" } else { "stopped" } } else { "not installed" }
    if ($State.ServiceInstalled -and $State.ServiceRunning -and $State.EnginePath -and (Test-Path -LiteralPath $State.EnginePath)) {
        try {
            $Resp = Invoke-WebRequest -Uri "http://127.0.0.1:$Port/v1/models" -UseBasicParsing -TimeoutSec 3
            $Model = ($Resp.Content | ConvertFrom-Json).data[0]
            $InstalledSha = (Get-FileHash -Algorithm SHA256 -LiteralPath $State.EnginePath).Hash.ToLowerInvariant()
            if ([int]$Resp.StatusCode -eq 200 -and $Model.artifact_sha256 -eq $InstalledSha) {
                $ProbeText = "ok"; $Code = 0
            }
        } catch { $ProbeText = "no answer" }
    }
    $SupState = if ($Code -eq 0) { "healthy" } else { "stopped" }
    $SupRun = if ($State.ServiceRunning) { "running" } else { "stopped" }
    $SupPid = if ($State.ServiceRunning) { "4100" } else { "" }
    $EngPid = if ($Code -eq 0) { "4101" } else { "" }
    Write-Output "service: ragon-node"
    Write-Output "service_state: $SvcState"
    Write-Output "supervisor: $SupRun"
    Write-Output "state: $SupState"
    Write-Output "supervisor_pid: $SupPid"
    Write-Output "engine_pid: $EngPid"
    Write-Output "url: http://127.0.0.1:$Port/v1/models"
    Write-Output "probe: $ProbeText"
    Write-Output "restarts: 0"
    Write-Output "last_exit: "
    Write-Output "next_start_s: "
    Write-Output "last_error: "
    Write-Output "updated: 2026-12-22T00:00:00Z"
    exit $Code
}
if ($args[0] -eq "night" -and $args[1] -eq "node") {
    $JobsIdx = [array]::IndexOf($args, "--jobs-dir")
    $Marker = Join-Path (Split-Path -Parent $args[$JobsIdx + 1]) "night\scheduled-task"
    if ($args -contains "--install-timer") {
        New-Item -ItemType Directory -Force -Path $Marker | Out-Null
        $State.NightTask = $true
    } elseif ($args -contains "--remove-timer") {
        if (Test-Path -LiteralPath $Marker) { Remove-Item -Recurse -Force -LiteralPath $Marker }
        $State.NightTask = $false
    }
    [IO.File]::WriteAllText($Path, ($State | ConvertTo-Json -Compress -Depth 5))
    exit 0
}
exit 0
'@.Replace("__STATE_FILE__", $StateFile)
                $RagonTool = & $MakeShim "ragon-shim" $RagonBody

                $ReadDiskState = {
                    $Disk = Get-Content -LiteralPath $StateFile -Raw | ConvertFrom-Json
                    $HostState.ServiceInstalled = [bool]$Disk.ServiceInstalled
                    $HostState.ServiceRunning = [bool]$Disk.ServiceRunning
                    $HostState.ServicePort = [int]$Disk.ServicePort
                    $HostState.ServiceStateDir = [string]$Disk.ServiceStateDir
                    $HostState.EnginePath = [string]$Disk.EnginePath
                    $HostState.NightTask = [bool]$Disk.NightTask
                    $HostState.Firewall.Clear()
                    foreach ($Fw in @($Disk.Firewall)) { if ($Fw) { $HostState.Firewall.Add("$Fw") } }
                    $HostState.WslDistros = @{}
                    if ($null -ne $Disk.WslDistros) {
                        foreach ($P in $Disk.WslDistros.PSObject.Properties) {
                            $HostState.WslDistros[$P.Name] = $P.Value
                        }
                    }
                }.GetNewClosure()

                $NodeHooks = @{
                    Acl = {
                        param($P)
                        @{
                            Protected = $true
                            Rules = @(
                                @{ Sid = "S-1-5-18"; Account = "NT AUTHORITY\SYSTEM"; Rights = 0x1F01FF; Type = "Allow" },
                                @{ Sid = "S-1-5-32-544"; Account = "BUILTIN\Administrators"; Rights = 0x1F01FF; Type = "Allow" }
                            )
                        }
                    }
                    Busy = { @() }
                    OwnerSid = { param($P) "S-1-5-32-544" }
                    UserExists = { param($Name) if ($Name -eq "RagonJob") { [bool]$HostState.JobUser } else { $true } }.GetNewClosure()
                    NewUser = { param($Name) if ($Name -eq "RagonJob") { $HostState.JobUser = $true } }.GetNewClosure()
                    RemoveUser = { param($Name) if ($Name -eq "RagonJob") { $HostState.JobUser = $false } }.GetNewClosure()
                    RemoveFirewall = {
                        param([string[]]$Names)
                        & $ReadDiskState
                        foreach ($N in $Names) { [void]$HostState.Firewall.Remove($N) }
                        & $SaveHostState
                    }.GetNewClosure()
                    AddPath = {
                        param($Dir)
                        $Entries = @($HostState.MachinePath -split ";" | Where-Object { $_ -and $_ -ne $Dir })
                        $Entries += $Dir
                        $HostState.MachinePath = ($Entries -join ";")
                    }.GetNewClosure()
                    RemovePath = {
                        param($Dir)
                        $Entries = @($HostState.MachinePath -split ";" | Where-Object { $_ -and $_ -ne $Dir })
                        $HostState.MachinePath = ($Entries -join ";")
                    }.GetNewClosure()
                    RevokeCounters = { param($Svc) }
                    RemoveNightTask = {
                        & $ReadDiskState
                        $HostState.NightTask = $false
                        & $SaveHostState
                    }.GetNewClosure()
                    RestartSshd = { }
                }

                return @{
                    ProgramFiles = $PF
                    ProgramData = $PD
                    LinkRoot = $Link
                    UserHome = $UHome
                    LocalAppData = $LocalApp
                    WslStageRoot = $Stage
                    SshdConfig = $SshdCfg
                    Keygen = $KeygenPath
                    StateFile = $StateFile
                    HostState = $HostState
                    SyncState = $ReadDiskState
                    NodeHooks = $NodeHooks
                    RagonTool = $RagonTool
                    ScTool = $ScTool
                    IcaclsTool = $IcaclsTool
                    SshdTool = $SshdTool
                    WslTool = $WslTool
                    ProbeService = { & $ReadDiskState; [bool]$HostState.ServiceInstalled }.GetNewClosure()
                    ProbeJobUser = { [bool]$HostState.JobUser }.GetNewClosure()
                    ProbeNightTask = { & $ReadDiskState; [bool]$HostState.NightTask }.GetNewClosure()
                    ProbeFirewall = { & $ReadDiskState; @($HostState.Firewall) }.GetNewClosure()
                    ProbeMachinePath = { [string]$HostState.MachinePath }.GetNewClosure()
                    ProbeWslVersion = { & $ReadDiskState; [int]$HostState.WslDistros["Ragon"].version }.GetNewClosure()
                }
            }

            function Invoke-PatchedInstaller($FixtureHost, [string]$PatchedCode, [string]$AssetsFolder, [string]$Ver, [int]$ListenPort) {
                $SavedEnv = @{}
                $EnvVars = @(
                    "PROCESSOR_ARCHITECTURE", "PROCESSOR_ARCHITEW6432", "RAGON_FIT_FIXTURES",
                    "RAGON_ENABLE_WSL", "RAGON_INSTALL_DIR", "RAGON_NODE_PROGRAM_FILES",
                    "RAGON_NODE_PROGRAM_DATA", "RAGON_NODE_LINK_ROOT", "RAGON_NODE_SSHD_CONFIG",
                    "USERPROFILE", "LOCALAPPDATA", "SystemRoot"
                )
                foreach ($K in $EnvVars) { $SavedEnv[$K] = [Environment]::GetEnvironmentVariable($K) }
                $global:RagonProofHost = $FixtureHost
                $RunnerFile = Join-Path $FixtureHost.LocalAppData "install-patched.ps1"
                [IO.File]::WriteAllText($RunnerFile, $PatchedCode)
                try {
                    $env:PROCESSOR_ARCHITECTURE = "AMD64"
                    $env:PROCESSOR_ARCHITEW6432 = ""
                    $env:RAGON_FIT_FIXTURES = (Resolve-Path $FitFixturesDir).Path
                    $env:RAGON_ENABLE_WSL = "1"
                    $env:RAGON_INSTALL_DIR = Join-Path $FixtureHost.LocalAppData "Programs\Ragon\bin"
                    $env:RAGON_NODE_PROGRAM_FILES = $FixtureHost.ProgramFiles
                    $env:RAGON_NODE_PROGRAM_DATA = $FixtureHost.ProgramData
                    $env:RAGON_NODE_LINK_ROOT = $FixtureHost.LinkRoot
                    $env:RAGON_NODE_SSHD_CONFIG = $FixtureHost.SshdConfig
                    $env:USERPROFILE = $FixtureHost.UserHome
                    $env:LOCALAPPDATA = $FixtureHost.LocalAppData
                    if (-not $env:SystemRoot) { $env:SystemRoot = $FixtureHost.ProgramFiles }

                    $StateResult = @{ ExitCode = 0; Error = "" }
                    $Output = & {
                        try {
                            & $RunnerFile -Role node -Source $AssetsFolder -Version $Ver -Port $ListenPort -NoApp -NoSandbox -NoPath:$false
                        } catch {
                            $StateResult.ExitCode = 1
                            $StateResult.Error = $_.Exception.Message
                        }
                    } *>&1 | Out-String
                    & $FixtureHost.SyncState
                    return @{ ExitCode = $StateResult.ExitCode; Error = $StateResult.Error; Output = $Output }
                } finally {
                    Remove-Item -Force -LiteralPath $RunnerFile -ErrorAction SilentlyContinue
                    foreach ($K in $SavedEnv.Keys) { [Environment]::SetEnvironmentVariable($K, $SavedEnv[$K]) }
                    $global:RagonProofHost = $null
                }
            }

            # --- Exercise A: Clean positive install from signed release artifacts + WSL import + real HTTP health ---
            $PositiveHost = New-FixtureHost (Join-Path $WorkDir "positive") $Rel.Keygen $Port ""
            $PosRun = Invoke-PatchedInstaller $PositiveHost $Patched $Rel.AssetsDir $Rel.CleanVersion $Port
            if ($PosRun.ExitCode -ne 0) { throw "the fixture install failed: $($PosRun.Error)" }

            $NodeStateDir = Join-Path $PositiveHost.ProgramData "Ragon\node"
            $Status = Invoke-ProofCommand $PositiveHost.RagonTool @("server", "status", "--name", "ragon-node", "--state-dir", $NodeStateDir, "--port", "$Port")

            $HttpUrl = "http://127.0.0.1:$Port/v1/models"
            $HttpResp = Invoke-WebRequest -Uri $HttpUrl -UseBasicParsing -TimeoutSec 3
            $HttpCode = [int]$HttpResp.StatusCode
            $HttpBody = [string]$HttpResp.Content

            $WslProbe = Invoke-ProofCommand $PositiveHost.WslTool @("-d", "Ragon", "--exec", "ragon-wsl-probe")
            $WslInfo = $PositiveHost.HostState.WslDistros["Ragon"]

            function Invoke-FixtureRollback([string]$Fault, [switch]$PriorAdvert, [switch]$NewWebHome) {
                $FailHost = New-FixtureHost (Join-Path $WorkDir "failure-$Fault-$NewWebHome") $Rel.Keygen $Port $Fault
                $PreModelsDir = Join-Path $FailHost.ProgramData "Ragon\models"
                $PreChoiceDir = Join-Path $FailHost.UserHome ".config\dreamference"
                $PreWebHome = Join-Path $FailHost.ProgramData "Ragon\web"
                $PreWebConfig = Join-Path $PreWebHome ".config\dreamference"
                New-Item -ItemType Directory -Force -Path $PreModelsDir, $PreChoiceDir | Out-Null
                [IO.File]::WriteAllText((Join-Path $PreModelsDir "kept-weights.bin"), "existing-model-weights-do-not-touch")
                [IO.File]::WriteAllText((Join-Path $PreChoiceDir "node-advertise.json"), '{"advertise": true, "web": false}')
                if (-not $NewWebHome) {
                    New-Item -ItemType Directory -Force -Path $PreWebHome | Out-Null
                    [IO.File]::WriteAllText((Join-Path $PreWebHome "kept-web-setting.txt"), "preserve web setting")
                }
                if ($PriorAdvert) {
                    New-Item -ItemType Directory -Force -Path $PreWebConfig | Out-Null
                    [IO.File]::WriteAllText((Join-Path $PreWebConfig "node-advertise.json"), '{"advertise": true, "web": false}')
                }
                $FailHost.HostState.WslDistros["Ragon"] = @{ dir = (Join-Path $FailHost.ProgramData "Ragon\wsl\Ragon"); version = 2; sha256 = $Rel.Files["ragon-wsl-amd64.tar.gz"] }
                [IO.File]::WriteAllText($FailHost.StateFile, ([ordered]@{
                    ServiceInstalled = $false; ServiceRunning = $false; ServicePort = $Port; ServiceStateDir = ""
                    EnginePath = ""; NightTask = $false; Firewall = @(); WslDistros = $FailHost.HostState.WslDistros
                    InduceFailOn = $Fault
                } | ConvertTo-Json -Compress -Depth 5))
                [IO.File]::WriteAllText((Join-Path $FailHost.UserHome ".wslconfig"), "[wsl2]`r`nmemory=8GB`r`nnetworkingMode=mirrored`r`n")

                $Pre = Get-NodeProofInventory $FailHost
                $Run = Invoke-PatchedInstaller $FailHost $Patched $Rel.AssetsDir $Rel.CleanVersion $Port
                return [ordered]@{
                    skipped = $false
                    induced_error = "sshd -t configuration validation failure after service, account, junction, PATH and timer setup"
                    fault_reached = (Test-Path -LiteralPath "$($FailHost.StateFile).sshd-reached" -PathType Leaf)
                    exit_code = $Run.ExitCode
                    error_message = $Run.Error
                    pre_inventory = $Pre
                    post_inventory = (Get-NodeProofInventory $FailHost)
                    web_home_present = (Test-Path -LiteralPath $PreWebHome)
                    web_config_present = (Test-Path -LiteralPath (Join-Path $PreWebHome ".config"))
                }
            }

            $Bundle = [ordered]@{
                schema = 1
                mode = "fixture"
                version = $Rel.Version
                target = $Rel.Target
                artifacts = [ordered]@{
                    signature_verified = ($PosRun.Output -match "is signed by Ragon's release key")
                    sha256sums_sha256 = $Rel.SumsSha256
                    sha256sums_text = $Rel.SumsText
                    files = $Rel.Files
                }
                install = [ordered]@{
                    skipped = $false
                    install_output = $PosRun.Output.Trim()
                    exit_code = $PosRun.ExitCode
                    service_health = [ordered]@{
                        skipped = $false
                        status_exit_code = $Status.ExitCode
                        status_output = $Status.Output
                        http_url = $HttpUrl
                        http_status = $HttpCode
                        http_body = $HttpBody
                        engine_artifact_sha256 = (Get-FileSha256 $EngineZipPath)
                        archive_engine_sha256 = (Get-ArchiveEngineSha256 $EngineZipPath)
                        installed_engine_sha256 = (Get-FileSha256 $PositiveHost.HostState.EnginePath)
                    }
                    wsl_import = [ordered]@{
                        skipped = $false
                        imported = ($PosRun.Output -match "WSL: the Ragon distribution is imported and answers\.")
                        distro = "Ragon"
                        wsl_version = [int]$WslInfo.version
                        tarball_sha256 = [string]$WslInfo.sha256
                        import_output = (Get-WslImportEvidence $PosRun.Output)
                        exec_exit_code = $WslProbe.ExitCode
                        exec_output = $WslProbe.Output
                    }
                }
                induced_failure = (Invoke-FixtureRollback "sshd")
            }
            if ($CheckRollbackControls) {
                $Bundle.rollback_controls = @{
                    early_failure = (Invoke-FixtureRollback "server-install")
                    restore_error = (Invoke-FixtureRollback "web-restore" -PriorAdvert)
                    new_home = (Invoke-FixtureRollback "sshd" -NewWebHome)
                }
            }
            return $Bundle
        } finally {
            $StopServer.Set()
            $Listener.Stop()
            try { $ServerPS.EndInvoke($ServerAsync) } catch { }
            $ServerPS.Dispose()
            $StopServer.Dispose()
        }
    } finally {
        if ($CleanRoot -and (Test-Path -LiteralPath $WorkDir)) {
            Remove-Item -Recurse -Force -LiteralPath $WorkDir -ErrorAction SilentlyContinue
        }
    }
}

function Clone-ProofRecord($Record) {
    return (($Record | ConvertTo-Json -Depth 12) | ConvertFrom-Json)
}

function Invoke-NodeProofChecks([string]$InstallerPath, [string]$FitFixturesDir, [string]$Version) {
    $State = @{ Count = 0; Failures = 0 }
    $Assert = {
        param([string]$Name, [bool]$Condition, [string]$Detail = "")
        $State.Count++
        if ($Condition) {
            Write-Host "ok   $Name"
        } else {
            $State.Failures++
            $Extra = if ($Detail) { " ($Detail)" } else { "" }
            Write-Host "FAIL $Name$Extra" -ForegroundColor Red
        }
    }

    $BaselineRaw = Invoke-NodeProofFixture $InstallerPath $FitFixturesDir $Version "" -CheckRollbackControls
    $Base = Clone-ProofRecord $BaselineRaw
    $V0 = Test-NodeProofRecord $Base
    & $Assert "baseline fixture bundle passes release-artifact proof harness" ([bool]$V0.ok) ($V0.errors -join "; ")
    $Controls = $BaselineRaw.rollback_controls
    $WebSetting = "programdata/web/kept-web-setting.txt"
    $WebAdvert = "programdata/web/.config/dreamference/node-advertise.json"
    $Before = $BaselineRaw.induced_failure.pre_inventory.preserved_files
    $After = $BaselineRaw.induced_failure.post_inventory.preserved_files
    & $Assert "rollback keeps the existing web directory and settings and removes its new advert" (
        $Before.Contains($WebSetting) -and $After[$WebSetting] -eq $Before[$WebSetting] -and
        $BaselineRaw.induced_failure.web_home_present -and -not $BaselineRaw.induced_failure.web_config_present -and
        -not $After.Contains($WebAdvert))

    $M = Clone-ProofRecord $BaselineRaw
    $M.induced_failure = Clone-ProofRecord $Controls.early_failure
    $V = Test-NodeProofRecord $M
    & $Assert "unrelated installer failure with unchanged inventory fails the rollback proof" (
        ($M.induced_failure.error_message -match "induced supervisor install failure") -and
        $M.induced_failure.exit_code -ne 0 -and -not $M.induced_failure.fault_reached -and
        @(Compare-NodeProofInventory $M.induced_failure.pre_inventory $M.induced_failure.post_inventory).Count -eq 0 -and
        -not $V.ok -and (($V.errors -join " ") -match "propagate the injected diagnostic")) ($V.errors -join "; ")

    $Restore = $Controls.restore_error
    & $Assert "web restore error is reported and node uninstall still runs" (
        $Restore.fault_reached -and ($Restore.error_message -match "web state could not be restored") -and
        -not $Restore.post_inventory.service_present -and -not $Restore.post_inventory.job_user_present -and
        -not $Restore.post_inventory.program_root_present -and -not $Restore.post_inventory.link_root_present
    ) $Restore.error_message

    $M = Clone-ProofRecord $BaselineRaw
    $M.induced_failure = Clone-ProofRecord $Controls.new_home
    $V = Test-NodeProofRecord $M
    & $Assert "rollback removes an entirely new web home" ($V.ok -and -not $Controls.new_home.web_home_present) ($V.errors -join "; ")

    $Live = Clone-ProofRecord $BaselineRaw
    $Live.mode = "run"
    $V = Test-NodeProofRecord $Live
    & $Assert "live record without the release key's signature fails" (
        -not $V.ok -and (($V.errors -join " ") -match "signed by the release key")) ($V.errors -join "; ")
    $Live.artifacts | Add-Member -NotePropertyName signer -NotePropertyValue "release"
    $Live.install.wsl_import.exec_output = "Linux"
    $Live.induced_failure.error_message = "sshd -t rejected it (255): line 1: Bad configuration option: TG99InvalidDirective"
    $V = Test-NodeProofRecord $Live
    & $Assert "live record contract accepts observed import, kernel probe and sshd diagnostic" $V.ok ($V.errors -join "; ")

    $Live.install.wsl_import.exec_output = "ragon-wsl-ok:$($Live.install.wsl_import.tarball_sha256)"
    $V = Test-NodeProofRecord $Live
    & $Assert "host-supplied digest echoed by live probe fails" (
        -not $V.ok -and (($V.errors -join " ") -match "kernel name Linux")) ($V.errors -join "; ")

    $Live.install.wsl_import.exec_output = "Linux"
    $Live.induced_failure.post_inventory.wsl_distro_present = $false
    $Live.induced_failure.post_inventory.wsl_distro_version = 0
    $V = Test-NodeProofRecord $Live
    & $Assert "loss of the pre-existing live WSL registration fails" (
        -not $V.ok -and (($V.errors -join " ") -match "inventory drift on 'wsl_distro_version'")) ($V.errors -join "; ")

    # The hosted record: partial, never a live proof, and refused when anything is missing or claimed.
    $HostedBase = Clone-ProofRecord $BaselineRaw
    $HostedBase.mode = "hosted"
    $HostedBase.artifacts | Add-Member -NotePropertyName signer -NotePropertyValue "ephemeral"
    $HostedBase.install.wsl_import.exec_output = "Linux"
    $HostedBase.install.wsl_import | Add-Member -NotePropertyName stand_in -NotePropertyValue "some-rootfs"
    $HostedBase.induced_failure.error_message = "sshd -t rejected it (255): line 1: Bad configuration option: TG99InvalidDirective"
    $Health = $HostedBase.install.service_health
    $Health.status_exit_code = 3
    $Health.http_status = 0
    $Health.http_body = ""
    $Health.status_output = "service: ragon-node`nsupervisor: running`nstate: backoff`nprobe: no answer"
    $Health | Add-Member -NotePropertyName service -NotePropertyValue ([pscustomobject]@{ registered = $true; start_mode = "Auto"; state = "Running"; account = "NT SERVICE\ragon-node" })
    $HostedBase | Add-Member -NotePropertyName not_proven -NotePropertyValue @("engine_health", "ragon_wsl_tarball")
    $HostedBase | Add-Member -NotePropertyName fit -NotePropertyValue ([pscustomobject]@{ override = "amd395-64"; refusal_exit_code = 1; refusal = "this machine cannot be a Ragon node: x" })
    $Seeded = New-Object psobject
    foreach ($Name in $ProofSeeds) {
        $Seeded | Add-Member -NotePropertyName $Name -NotePropertyValue (Get-StringSha256 $Name)
        foreach ($When in @("pre_inventory", "post_inventory")) {
            $HostedBase.induced_failure.$When.preserved_files | Add-Member -Force -NotePropertyName $Name -NotePropertyValue (Get-StringSha256 $Name)
        }
    }
    $HostedBase | Add-Member -NotePropertyName user_data -NotePropertyValue ([pscustomobject]@{ before_refusal = $Seeded; after_refusal = $Seeded; after_uninstall = $Seeded })
    $V = Test-NodeProofRecord $HostedBase
    & $Assert "hosted record that lists what it did not prove passes" $V.ok ($V.errors -join "; ")
    foreach ($Case in @(
        @{ Name = "hosted record relabelled as a live run fails"; Match = "signed by the release key"; Break = { param($H) $H.mode = "run" } },
        @{ Name = "hosted record silent about the engine fails"; Match = "did not answer must be listed"; Break = { param($H) $H.not_proven = @("ragon_wsl_tarball") } },
        @{ Name = "hosted record silent about the stand-in root filesystem fails"; Match = "stand-in WSL"; Break = { param($H) $H.not_proven = @("engine_health") } },
        @{ Name = "hosted record without service facts fails"; Match = "service manager must list"; Break = { param($H) $H.install.service_health.PSObject.Properties.Remove("service") } },
        @{ Name = "hosted record with a stopped service fails"; Match = "must be Running"; Break = { param($H) $H.install.service_health.service.state = "Stopped" } },
        @{ Name = "hosted record without an HTTP probe fails"; Match = "probes must be recorded"; Break = { param($H) $H.install.service_health.PSObject.Properties.Remove("http_status") } },
        @{ Name = "hosted record with a skipped health probe fails"; Match = "service_health check was skipped"; Break = { param($H) $H.install.service_health.skipped = $true } },
        @{ Name = "hosted record with another engine installed fails"; Match = "installed engine executable"; Break = { param($H) $H.install.service_health.installed_engine_sha256 = ("0" * 64) } },
        @{ Name = "hosted record without the real fit refusal fails"; Match = "must refuse the runner"; Break = { param($H) $H.fit.refusal = "" } },
        @{ Name = "hosted record with user data lost by the uninstall fails"; Match = "user data changed \(after_uninstall\)"; Break = { param($H) $H.user_data.after_uninstall.PSObject.Properties.Remove($ProofSeeds[0]) } },
        @{ Name = "hosted record with a seed changed before the failure baseline fails"; Match = "user data changed \(before the failed install\).*user data changed \(after the failed install\)"; Break = { param($H)
            foreach ($When in @("pre_inventory", "post_inventory")) { $H.induced_failure.$When.preserved_files.($ProofSeeds[2]) = "0" * 64 } } },
        @{ Name = "hosted record without one of the seeded files fails"; Match = "must hold the seeded file"; Break = { param($H) $H.user_data.before_refusal.PSObject.Properties.Remove($ProofSeeds[1]) } },
        @{ Name = "hosted record without the user data lists fails"; Match = "missing user_data"; Break = { param($H) $H.PSObject.Properties.Remove("user_data") } },
        @{ Name = "hosted record without the induced failure fails"; Match = "missing 'induced_failure'"; Break = { param($H) $H.PSObject.Properties.Remove("induced_failure") } },
        @{ Name = "hosted record without the WSL import fails"; Match = "missing 'install\.wsl_import'"; Break = { param($H) $H.install.PSObject.Properties.Remove("wsl_import") } }
    )) {
        $M = Clone-ProofRecord $HostedBase
        & $Case.Break $M
        $V = Test-NodeProofRecord $M
        & $Assert $Case.Name (-not $V.ok -and (($V.errors -join " ") -match $Case.Match)) ($V.errors -join "; ")
    }
    $RepoText = [IO.File]::ReadAllText((Resolve-Path -LiteralPath $InstallerPath).Path)
    & $Assert "the repository's installer trusts the release key" ((Get-InstallerSigner $RepoText $RepoText) -eq "release")
    & $Assert "an installer with another key is not a release signer" (
        (Get-InstallerSigner ([regex]::Replace($RepoText, '(?m)^\$ReleaseKeys = [^\r\n]*', '$$ReleaseKeys = @("x")')) $RepoText) -eq "ephemeral")
    foreach ($Kind in @("lose-data", "leave-node")) {
        $Broken = Add-RollbackSabotage $RepoText $Kind
        $ParseErrors = $null
        [void][Management.Automation.Language.Parser]::ParseInput($Broken, [ref]$null, [ref]$ParseErrors)
        & $Assert "the $Kind control changes the rollback and still parses" ($Broken -cne $RepoText -and @($ParseErrors).Count -eq 0)
    }

    # Service health negative cases: missing, skipped, non-200 HTTP, empty/non-JSON/empty-models body,
    # non-zero status exit, unhealthy supervisor state, failed probe, mismatched engine SHA-256.
    $M = Clone-ProofRecord $BaselineRaw; $M.install.PSObject.Properties.Remove("service_health")
    $V = Test-NodeProofRecord $M
    & $Assert "missing service_health fails" ((-not $V.ok) -and (($V.errors -join " ") -match "missing 'install\.service_health'")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.install.service_health.skipped = $true
    $V = Test-NodeProofRecord $M
    & $Assert "skipped service_health fails" ((-not $V.ok) -and (($V.errors -join " ") -match "service_health check was skipped")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.install.service_health.http_status = 503
    $V = Test-NodeProofRecord $M
    & $Assert "non-200 HTTP service health fails" ((-not $V.ok) -and (($V.errors -join " ") -match "HTTP probe must return 200")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.install.service_health.http_body = ""
    $V = Test-NodeProofRecord $M
    & $Assert "empty service health HTTP body fails" ((-not $V.ok) -and (($V.errors -join " ") -match "http_body is empty")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.install.service_health.http_body = '{"object":"list","data":[]}'
    $V = Test-NodeProofRecord $M
    & $Assert "service health HTTP body without served model fails" ((-not $V.ok) -and (($V.errors -join " ") -match "no model entry")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.install.service_health.status_exit_code = 3
    $V = Test-NodeProofRecord $M
    & $Assert "non-zero ragon server status exit fails" ((-not $V.ok) -and (($V.errors -join " ") -match "server status exit code must be 0")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.install.service_health.status_output = ($M.install.service_health.status_output -replace "state: healthy", "state: starting")
    $V = Test-NodeProofRecord $M
    & $Assert "unhealthy supervisor state fails" ((-not $V.ok) -and (($V.errors -join " ") -match "state: healthy")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.install.service_health.status_output = ($M.install.service_health.status_output -replace "probe: ok", "probe: no answer")
    $V = Test-NodeProofRecord $M
    & $Assert "failed supervisor status probe fails" ((-not $V.ok) -and (($V.errors -join " ") -match "probe: ok")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.install.service_health.engine_artifact_sha256 = ("0" * 64)
    $V = Test-NodeProofRecord $M
    & $Assert "service health bound to wrong engine artifact SHA-256 fails" ((-not $V.ok) -and (($V.errors -join " ") -match "engine_artifact_sha256")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw
    $Body = $M.install.service_health.http_body | ConvertFrom-Json
    $Body.data[0].artifact_sha256 = ("0" * 64)
    $M.install.service_health.http_body = $Body | ConvertTo-Json -Compress -Depth 4
    $V = Test-NodeProofRecord $M
    & $Assert "wrong HTTP response artifact fails even with the correct archive digest" (
        -not $V.ok -and (($V.errors -join " ") -match "fixture HTTP response does not identify")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.install.service_health.installed_engine_sha256 = ("0" * 64)
    $V = Test-NodeProofRecord $M
    & $Assert "wrong installed engine executable fails" (
        -not $V.ok -and (($V.errors -join " ") -match "installed engine executable SHA-256")) ($V.errors -join "; ")

    # WSL import negative cases: missing, skipped, imported=false, wrong WSL version, wrong tarball SHA-256,
    # non-zero in-distro probe exit, mismatched probe output.
    $M = Clone-ProofRecord $BaselineRaw; $M.install.PSObject.Properties.Remove("wsl_import")
    $V = Test-NodeProofRecord $M
    & $Assert "missing wsl_import fails" ((-not $V.ok) -and (($V.errors -join " ") -match "missing 'install\.wsl_import'")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.install.wsl_import.skipped = $true
    $V = Test-NodeProofRecord $M
    & $Assert "skipped wsl_import fails" ((-not $V.ok) -and (($V.errors -join " ") -match "wsl_import check was skipped")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.install.wsl_import.imported = $false
    $V = Test-NodeProofRecord $M
    & $Assert "unimported WSL distribution fails" ((-not $V.ok) -and (($V.errors -join " ") -match "wsl_import\.imported must be true")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.install.wsl_import.wsl_version = 1
    $V = Test-NodeProofRecord $M
    & $Assert "WSL 1 import instead of WSL 2 fails" ((-not $V.ok) -and (($V.errors -join " ") -match "wsl_version must be 2")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw
    $M.install.wsl_import.tarball_sha256 = ("f" * 64)
    $M.install.wsl_import.exec_output = "ragon-wsl-ok:" + ("f" * 64)
    $V = Test-NodeProofRecord $M
    & $Assert "WSL import recorded for wrong tarball SHA-256 fails" ((-not $V.ok) -and (($V.errors -join " ") -match "tarball_sha256")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.install.wsl_import.exec_exit_code = 5
    $V = Test-NodeProofRecord $M
    & $Assert "failing WSL in-distro probe fails" ((-not $V.ok) -and (($V.errors -join " ") -match "exec_exit_code must be 0")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.install.wsl_import.import_output = ""
    $V = Test-NodeProofRecord $M
    & $Assert "missing successful staged WSL import evidence fails" (
        -not $V.ok -and (($V.errors -join " ") -match "record the staged tarball hash")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.install.wsl_import.exec_output = "ragon-wsl-ok:wrong"
    $V = Test-NodeProofRecord $M
    & $Assert "mismatched WSL in-distro probe digest fails" ((-not $V.ok) -and (($V.errors -join " ") -match "exec_output must confirm")) ($V.errors -join "; ")

    # Artifact & signature negative cases.
    $M = Clone-ProofRecord $BaselineRaw; $M.artifacts.signature_verified = $false
    $V = Test-NodeProofRecord $M
    & $Assert "unverified release signature fails" ((-not $V.ok) -and (($V.errors -join " ") -match "signature_verified must be true")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.artifacts.files.PSObject.Properties.Remove("ragon-wsl-amd64.tar.gz")
    $V = Test-NodeProofRecord $M
    & $Assert "missing signed WSL artifact entry fails" ((-not $V.ok) -and (($V.errors -join " ") -match "ragon-wsl-amd64\.tar\.gz")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.install.skipped = $true
    $V = Test-NodeProofRecord $M
    & $Assert "skipped install exercise fails" ((-not $V.ok) -and (($V.errors -join " ") -match "install exercise was skipped")) ($V.errors -join "; ")

    # Induced-failure & pre-/post-install inventory negative cases.
    $M = Clone-ProofRecord $BaselineRaw; $M.PSObject.Properties.Remove("induced_failure")
    $V = Test-NodeProofRecord $M
    & $Assert "missing induced_failure section fails" ((-not $V.ok) -and (($V.errors -join " ") -match "missing 'induced_failure'")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.induced_failure.skipped = $true
    $V = Test-NodeProofRecord $M
    & $Assert "skipped induced_failure fails" ((-not $V.ok) -and (($V.errors -join " ") -match "induced_failure check was skipped")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.induced_failure.exit_code = 0
    $V = Test-NodeProofRecord $M
    & $Assert "induced_failure that unexpectedly exited 0 fails" ((-not $V.ok) -and (($V.errors -join " ") -match "non-zero exit_code")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.induced_failure.PSObject.Properties.Remove("pre_inventory")
    $V = Test-NodeProofRecord $M
    & $Assert "missing pre-install inventory fails" ((-not $V.ok) -and (($V.errors -join " ") -match "pre-install inventory is missing")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.induced_failure.PSObject.Properties.Remove("post_inventory")
    $V = Test-NodeProofRecord $M
    & $Assert "missing post-failure inventory fails" ((-not $V.ok) -and (($V.errors -join " ") -match "post-failure inventory is missing")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.induced_failure.post_inventory.service_present = $true
    $V = Test-NodeProofRecord $M
    & $Assert "leftover Windows service after induced error fails inventory check" ((-not $V.ok) -and (($V.errors -join " ") -match "inventory drift on 'service_present'")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.induced_failure.post_inventory.job_user_present = $true
    $V = Test-NodeProofRecord $M
    & $Assert "leftover RagonJob account after induced error fails inventory check" ((-not $V.ok) -and (($V.errors -join " ") -match "inventory drift on 'job_user_present'")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.induced_failure.post_inventory.firewall_rules = @("Ragon-Node-ragon-node-TCP")
    $V = Test-NodeProofRecord $M
    & $Assert "leftover firewall rule after induced error fails inventory check" ((-not $V.ok) -and (($V.errors -join " ") -match "inventory drift on 'firewall_rules'")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.induced_failure.post_inventory.machine_path = "C:\Windows\System32;C:\Ragon\bin"
    $V = Test-NodeProofRecord $M
    & $Assert "unrestored machine PATH after induced error fails inventory check" ((-not $V.ok) -and (($V.errors -join " ") -match "inventory drift on 'machine_path'")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.induced_failure.post_inventory.preserved_files.PSObject.Properties.Remove("programdata/models/kept-weights.bin")
    $V = Test-NodeProofRecord $M
    & $Assert "deleted pre-existing user data file after induced error fails" ((-not $V.ok) -and (($V.errors -join " ") -match "pre-existing file missing after failure")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.induced_failure.post_inventory.preserved_files."programdata/models/kept-weights.bin" = ("a" * 64)
    $V = Test-NodeProofRecord $M
    & $Assert "corrupted pre-existing user data file after induced error fails" ((-not $V.ok) -and (($V.errors -join " ") -match "pre-existing file modified")) ($V.errors -join "; ")

    $M = Clone-ProofRecord $BaselineRaw; $M.induced_failure.post_inventory.preserved_files | Add-Member -NotePropertyName "programdata/node-id" -NotePropertyValue ("b" * 64)
    $V = Test-NodeProofRecord $M
    & $Assert "leftover file in state directory after induced error fails" ((-not $V.ok) -and (($V.errors -join " ") -match "leftover file remained after failed install")) ($V.errors -join "; ")

    Write-Host "$($State.Count - $State.Failures) of $($State.Count) proof-harness checks passed"
    return $State.Failures
}

if ($MyInvocation.InvocationName -ne ".") {
    if ($Mode -eq "grade") {
        if (-not $RecordPath -or -not (Test-Path -LiteralPath $RecordPath -PathType Leaf)) {
            Write-Error "-Mode grade requires an existing -RecordPath JSON file"
            exit 2
        }
        $Parsed = Get-Content -LiteralPath $RecordPath -Raw | ConvertFrom-Json
        $Verdict = Test-NodeProofRecord $Parsed
        if (-not $Verdict.ok) {
            foreach ($E in $Verdict.errors) { Write-Host "FAIL: $E" -ForegroundColor Red }
            exit 1
        }
        if ([string](Get-FieldValue $Parsed "mode") -eq "hosted") {
            $Open = @(Get-FieldValue $Parsed "not_proven") -join ", "
            if (-not $AllowPartial) {
                Write-Host "FAIL: a hosted record is a partial proof (not proven: $Open)" -ForegroundColor Red
                exit 1
            }
            Write-Host "PARTIAL: hosted node proof verified; not proven: $Open"
            exit 0
        }
        Write-Host "PASS: node install proof record verified"
        exit 0
    }
    if ($Mode -eq "checks") {
        $Failed = Invoke-NodeProofChecks $Installer $FitFixtures $Version
        if ($Failed -gt 0) { exit 1 }
        exit 0
    }
    if ($Mode -eq "fixture") {
        $Bundle = Invoke-NodeProofFixture $Installer $FitFixtures $Version $Work
        $Json = $Bundle | ConvertTo-Json -Depth 10
        if ($RecordPath) {
            New-Item -ItemType Directory -Force -Path (Split-Path -Parent ([IO.Path]::GetFullPath($RecordPath))) | Out-Null
            [IO.File]::WriteAllText($RecordPath, $Json + "`n")
        }
        $Verdict = Test-NodeProofRecord ($Json | ConvertFrom-Json)
        if (-not $Verdict.ok) {
            foreach ($E in $Verdict.errors) { Write-Host "FAIL: $E" -ForegroundColor Red }
            exit 1
        }
        Write-Host "PASS: fixture exercise verified real service health, WSL import and induced-failure inventory rollback"
        exit 0
    }
    if ($Mode -in @("run", "hosted")) {
        $Hosted = $Mode -eq "hosted"
        if (-not $Hosted -and ($Control -ne "none" -or $WslStandIn)) { throw "-Control and -WslStandIn belong to -Mode hosted" }
        if ([Environment]::OSVersion.Platform -ne "Win32NT") {
            Write-Error "-Mode $Mode executes on a disposable Windows 11 node host (TG99-2); use -Mode fixture or -Mode grade off Windows"
            exit 2
        }
        if (-not $Assets -or -not (Test-Path -LiteralPath $Assets -PathType Container)) {
            Write-Error "-Mode run requires -Assets pointing to a release artifact directory"
            exit 2
        }
        if (-not $RecordPath) { throw "-Mode run requires -RecordPath for the TG99-2 evidence" }
        # Use a disposable, elevated x64 Windows 11 host with WSL and VirtualMachinePlatform
        # enabled (and rebooted), OpenSSH Server installed, and no existing Ragon service or distro.
        # Place complete model, drafter and sparse-head snapshots in the node's models directory.
        $StateRoot = Join-Path $env:ProgramData "Ragon"
        $Models = Join-Path $StateRoot "models"
        foreach ($Model in $(if ($Hosted) { @() } else { @("Qwen3.8-27B-NVFP4", "qwen3.8-27b-dflash2-nvfp4-scalesearch", "qwen3.8-27b-sparse-head") })) {
            $Path = Join-Path $Models $Model
            if (-not (Test-Path -LiteralPath $Path -PathType Container) -or
                -not (Get-ChildItem -LiteralPath $Path -File -Recurse | Select-Object -First 1)) {
                throw "Stage the complete model, drafter and sparse-head snapshots before -Mode run. Missing files under $Path"
            }
        }
        foreach ($Feature in @("Microsoft-Windows-Subsystem-Linux", "VirtualMachinePlatform")) {
            if ((Get-WindowsOptionalFeature -Online -FeatureName $Feature).State -ne "Enabled") {
                throw "Enable $Feature and reboot the disposable Windows host before running the proof"
            }
        }
        if (-not (Test-Path -LiteralPath (Join-Path $env:SystemRoot "System32\OpenSSH\sshd.exe")) -and
            -not (Get-Command sshd.exe -CommandType Application -ErrorAction SilentlyContinue)) {
            throw "OpenSSH Server is required to exercise sshd -t rollback"
        }
        foreach ($Override in @("RAGON_NODE_PROGRAM_FILES", "RAGON_NODE_PROGRAM_DATA", "RAGON_NODE_LINK_ROOT",
                                 "RAGON_NODE_SSHD_CONFIG", "RAGON_WSLCONFIG_HOME", "RAGON_FIT_FIXTURES")) {
            if ([Environment]::GetEnvironmentVariable($Override)) { throw "Clear $Override before running the live proof" }
        }
        $ProgramRoot = Join-Path $env:ProgramFiles "Ragon"
        $LinkRoot = Join-Path $env:SystemDrive "Ragon"
        if ((Get-RagonWslVersion) -or (Test-Path -LiteralPath $ProgramRoot) -or (Test-Path -LiteralPath $LinkRoot) -or
            (Get-Service -Name "ragon-node" -ErrorAction SilentlyContinue) -or
            (Get-LocalUser -Name "RagonJob" -ErrorAction SilentlyContinue)) {
            throw "Start the proof on a disposable host with no existing Ragon node or WSL registration"
        }

        $WorkParent = if ($Work) { [IO.Path]::GetFullPath($Work) } else { [IO.Path]::GetTempPath() }
        $RunWork = Join-Path $WorkParent ("ragon-tg99-run-" + [Guid]::NewGuid().ToString("N"))
        New-Item -ItemType Directory -Force -Path $RunWork | Out-Null
        $CleanVer = $Version.TrimStart("v")
        $ReleaseDir = (Resolve-Path -LiteralPath $Assets).Path
        $SumsPath = Join-Path $ReleaseDir "SHA256SUMS"
        $SumsText = [IO.File]::ReadAllText($SumsPath)
        $RecordedFiles = [ordered]@{}
        foreach ($F in (Get-ChildItem -LiteralPath $ReleaseDir -File | Sort-Object Name)) {
            if ($F.Name -notin @("SHA256SUMS", "SHA256SUMS.sig")) { $RecordedFiles[$F.Name] = Get-FileSha256 $F.FullName }
        }
        $EngineName = "ragon-engine-$CleanVer-windows-gfx1151.zip"
        $ArchiveExeSha = Get-ArchiveEngineSha256 (Join-Path $ReleaseDir $EngineName)
        $DrillInstaller = Join-Path $RunWork "install-drill.ps1"
        $InstText = [IO.File]::ReadAllText((Resolve-Path -LiteralPath $Installer).Path)
        [IO.File]::WriteAllText($DrillInstaller, (Add-WslImportEvidence (Enable-WslPart (Add-RollbackSabotage $InstText $Control))))
        $Signer = Get-InstallerSigner $InstText ([IO.File]::ReadAllText((Resolve-Path (Join-Path $PSScriptRoot "..\..\install.ps1")).Path))

        # In the failure phase the real sshd rejects this disposable config after native node setup
        # reaches validation. The positive phase uses the host's normal configuration.
        $FailureConfig = Join-Path $RunWork "invalid-sshd-config"
        [IO.File]::WriteAllText($FailureConfig, "TG99InvalidDirective yes`n")
        $LiveSpec = @{
            Live = $true
            ProgramFiles = $env:ProgramFiles
            ProgramData = $env:ProgramData
            LinkRoot = $LinkRoot
            UserHome = $env:USERPROFILE
            SshdConfig = $FailureConfig
            ProbeService = { [bool](Get-Service -Name "ragon-node" -ErrorAction SilentlyContinue) }
            ProbeJobUser = { [bool](Get-LocalUser -Name "RagonJob" -ErrorAction SilentlyContinue) }
            ProbeNightTask = { [bool](Get-ScheduledTask -TaskPath "\" -TaskName "Ragon-Night-Shift" -ErrorAction SilentlyContinue) }
            ProbeFirewall = { @(Get-NetFirewallRule -Name "Ragon-Node-ragon-node-*" -ErrorAction SilentlyContinue | ForEach-Object { $_.Name }) }
            ProbeMachinePath = { [string]([Microsoft.Win32.Registry]::LocalMachine.OpenSubKey("SYSTEM\CurrentControlSet\Control\Session Manager\Environment", $false).GetValue("Path", "", [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)) }
            ProbeWslVersion = { Get-RagonWslVersion }
        }

        $WinPs = Join-Path $env:SystemRoot "System32\WindowsPowerShell\v1.0\powershell.exe"
        $WslExe = Join-Path $env:SystemRoot "System32\wsl.exe"
        $InstallArgs = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", $DrillInstaller, "-Role", "node",
            "-Source", $ReleaseDir, "-Version", $CleanVer, "-NoApp", "-NoSandbox")
        # A hosted runner is thrown away. On a real machine an install or uninstall that is stopped
        # half-way skips its own clean-up, so there it is never stopped (0 = no limit).
        $InstallMinutes = if ($Hosted) { 7 } else { 0 }
        $SavedWsl = $env:RAGON_ENABLE_WSL
        $SavedClient = $env:RAGON_INSTALL_DIR
        $SavedFit = $env:RAGON_FIT_FIXTURES
        try {
            $env:RAGON_INSTALL_DIR = Join-Path $RunWork "client-bin"
            if ($Hosted) {
                # First as the machine really is: not a node, and nothing of the user's is touched.
                New-ProofUserData $StateRoot $env:USERPROFILE
                $BeforeRefusal = (Get-NodeProofInventory $LiveSpec).preserved_files
                $env:RAGON_ENABLE_WSL = "0"
                $Refused = Invoke-LiveStep "install as the machine is" $WinPs $InstallArgs
                $AfterRefusal = (Get-NodeProofInventory $LiveSpec).preserved_files
                # Then with the recorded facts of a supported machine, for the fit check alone.
                $env:RAGON_FIT_FIXTURES = (Resolve-Path -LiteralPath $FitFixtures).Path
            }
            $env:RAGON_ENABLE_WSL = "1"
            $Positive = Invoke-LiveStep "install" $WinPs $InstallArgs $InstallMinutes
            if ($Positive.ExitCode -ne 0 -and $Hosted) { Write-Host (Hide-JobPassword $Positive.Output) }
            if ($Positive.ExitCode -ne 0) { throw "The positive signed release install failed before proof collection (exit $($Positive.ExitCode))" }

            $RagonBin = Join-Path $ProgramRoot "current\bin\ragon.exe"
            $NodeState = Join-Path $StateRoot "node"
            $Status = Invoke-LiveStep "server status" $RagonBin @("server", "status", "--name", "ragon-node", "--state-dir", $NodeState, "--port", "8000")
            $EnginePid = (ConvertTo-StatusFields $Status.Output)["engine_pid"]
            $InstalledSha = ""
            if ($EnginePid -match '^\d+$') {
                $EngineProcess = Get-Process -Id ([int]$EnginePid) -ErrorAction SilentlyContinue
                $ExpectedEnginePath = Join-Path $ProgramRoot "current\engine\ragon-serve.exe"
                if ($EngineProcess.Path -eq $ExpectedEnginePath) { $InstalledSha = Get-FileSha256 $EngineProcess.Path }
            }
            if ($Hosted) {
                $ServiceFacts = Get-NodeServiceFacts
                $InstalledSha = Get-FileSha256 (Join-Path $ProgramRoot "current\engine\ragon-serve.exe")
            }
            $HttpUrl = "http://127.0.0.1:8000/v1/models"
            $HttpCode = 0; $HttpBody = ""
            try {
                $Resp = Invoke-WebRequest -Uri $HttpUrl -UseBasicParsing -TimeoutSec 5
                $HttpCode = [int]$Resp.StatusCode; $HttpBody = [string]$Resp.Content
            } catch { }
            $ImportEvidence = Get-WslImportEvidence $Positive.Output
            $WslTarSha = $ImportEvidence -replace '^TG99-1 WSL import staged SHA-256: ', ''
            $ObservedWslVersion = Get-RagonWslVersion
            # WSL writes its own warnings (no network in the VM, for one) to stderr, in UTF-16 unless asked.
            $SavedUtf8 = $env:WSL_UTF8
            $env:WSL_UTF8 = "1"
            try { $WslProbe = Invoke-LiveStep "WSL probe" $WslExe @("-d", "Ragon", "--exec", "/bin/uname", "-s") }
            finally { $env:WSL_UTF8 = $SavedUtf8 }
            if ($ObservedWslVersion -gt 0) {
                $Terminated = Invoke-LiveStep "WSL terminate" $WslExe @("--terminate", "Ragon")
                if ($Terminated.ExitCode -ne 0) { throw "Could not terminate the proof distro before node uninstall" }
            }

            # Keep the imported distro and its files across the native-only failure phase.
            $Removed = Invoke-LiveStep "uninstall" $WinPs @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", $DrillInstaller, "-Role", "node", "-Uninstall") $InstallMinutes
            if ($Removed.ExitCode -ne 0) { Write-Host (Hide-JobPassword $Removed.Output); throw "The positive node uninstall failed (exit $($Removed.ExitCode))" }
            if ($Hosted) { $AfterUninstall = (Get-NodeProofInventory $LiveSpec).preserved_files }
            $env:RAGON_ENABLE_WSL = "0"
            $env:RAGON_NODE_SSHD_CONFIG = $FailureConfig
            if (-not $Hosted) {
                # A hosted run seeded its files before the first install; they are never written again.
                $SeedWeb = Join-Path $StateRoot "web"
                New-Item -ItemType Directory -Force -Path $SeedWeb | Out-Null
                [IO.File]::WriteAllText((Join-Path $SeedWeb "proof-user-data.txt"), "preserve-across-rollback")
            }
            $PreInv = Get-NodeProofInventory $LiveSpec
            if ($PreInv.service_present -or $PreInv.program_root_present -or $PreInv.link_root_present -or
                $PreInv.job_user_present -or $PreInv.night_task_present -or $PreInv.firewall_rules.Count) {
                throw "The positive uninstall left node resources in the rollback baseline"
            }
            $FailureRun = Invoke-LiveStep "install that fails at sshd -t" $WinPs $InstallArgs $InstallMinutes
            $PostInv = Get-NodeProofInventory $LiveSpec
        } finally {
            $env:RAGON_ENABLE_WSL = $SavedWsl
            $env:RAGON_INSTALL_DIR = $SavedClient
            $env:RAGON_FIT_FIXTURES = $SavedFit
            Remove-Item Env:\RAGON_NODE_SSHD_CONFIG -ErrorAction SilentlyContinue
        }

        $FailureDiagnostic = Get-LiveFailureDiagnostic $FailureRun.Output
        $Bundle = [ordered]@{
            schema = 1
            mode = $Mode
            version = "v$CleanVer"
            target = "x86_64-pc-windows-msvc"
            artifacts = [ordered]@{
                signature_verified = ($Positive.Output -match "is signed by Ragon's release key")
                signer = $Signer
                installer_sha256 = (Get-StringSha256 $InstText)
                sha256sums_sha256 = (Get-FileSha256 $SumsPath)
                sha256sums_text = $SumsText
                files = $RecordedFiles
            }
            install = [ordered]@{
                skipped = $false
                exit_code = $Positive.ExitCode
                service_health = [ordered]@{
                    skipped = $false
                    status_exit_code = $Status.ExitCode
                    status_output = $Status.Output
                    http_url = $HttpUrl
                    http_status = $HttpCode
                    http_body = $HttpBody
                    engine_artifact_sha256 = $RecordedFiles[$EngineName]
                    archive_engine_sha256 = $ArchiveExeSha
                    installed_engine_sha256 = $InstalledSha
                }
                wsl_import = [ordered]@{
                    skipped = $false
                    imported = ($Positive.Output -match "WSL: the Ragon distribution is imported and answers\.")
                    distro = "Ragon"
                    wsl_version = $ObservedWslVersion
                    tarball_sha256 = $WslTarSha
                    import_output = $ImportEvidence
                    exec_exit_code = $WslProbe.ExitCode
                    exec_output = $WslProbe.StdOut
                }
            }
            induced_failure = [ordered]@{
                skipped = $false
                induced_error = "sshd -t rejects TG99InvalidDirective in the disposable config"
                fault_reached = [bool]$FailureDiagnostic
                exit_code = $FailureRun.ExitCode
                error_message = $FailureDiagnostic
                pre_inventory = $PreInv
                post_inventory = $PostInv
            }
        }
        if ($Hosted) {
            $Bundle.control = $Control
            $Bundle.install.service_health.service = $ServiceFacts
            $Bundle.install.wsl_import.stand_in = $WslStandIn
            $Bundle.fit = [ordered]@{
                override = (Split-Path -Leaf $FitFixtures)
                refusal_exit_code = $Refused.ExitCode
                refusal = [regex]::Match(($Refused.Output -replace '\s+', ' '), 'this machine cannot be a Ragon node:.{0,160}?Nothing was installed\.').Value
            }
            $Bundle.user_data = [ordered]@{ before_refusal = $BeforeRefusal; after_refusal = $AfterRefusal; after_uninstall = $AfterUninstall }
            $NotProven = @()
            if ($Status.ExitCode -ne 0 -or $HttpCode -ne 200) { $NotProven += "engine_health" }
            if ($WslStandIn) { $NotProven += "ragon_wsl_tarball" }
            $Bundle.not_proven = $NotProven
        }
        $Json = $Bundle | ConvertTo-Json -Depth 10
        if ($Hosted) { $Json = $Json.Replace(($env:USERPROFILE | ConvertTo-Json).Trim('"'), "%USERPROFILE%") }
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent ([IO.Path]::GetFullPath($RecordPath))) | Out-Null
        [IO.File]::WriteAllText($RecordPath, $Json + "`n")
        $Verdict = Test-NodeProofRecord ($Json | ConvertFrom-Json)
        if (-not $Verdict.ok) {
            foreach ($E in $Verdict.errors) { Write-Host "FAIL: $E" -ForegroundColor Red }
            exit 1
        }
        if ($Hosted) {
            Write-Host "PARTIAL: hosted node proof verified; not proven: $($Bundle.not_proven -join ', ')"
            exit 0
        }
        Write-Host "PASS: live Windows node proof verified"
        exit 0
    }
}
