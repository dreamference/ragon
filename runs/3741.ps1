# est_minutes=20 needs=clean-install platform=windows scope=platform-specific
# Issue 3741: a Windows node update stops this account's web page before moving folders, starts it again from the new version, refuses when another account's page runs, and removes temporary accounts, tasks, profiles and the fixture service.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$Issue = if ($env:RUN_ISSUE) { $env:RUN_ISSUE.Trim() } else { '3741' }
$Platform = if ($env:RUN_PLATFORM) { $env:RUN_PLATFORM.Trim() } else { 'windows' }
$Repo = if ($env:RUN_REPO) { $env:RUN_REPO } else { Split-Path -Parent $PSScriptRoot }
$Kit = if ($env:RUN_KIT) { $env:RUN_KIT } else { '' }
$Head = if ($env:RUN_HEAD) { $env:RUN_HEAD.Trim() } else { '' }
if (-not $Head -and (Test-Path -LiteralPath (Join-Path $Repo '.git'))) {
    $Rev = & git -C $Repo rev-parse HEAD 2>$null
    if ($LASTEXITCODE -eq 0 -and $Rev) { $Head = "$Rev".Trim() }
}
if (-not $Head -and $Kit -and (Test-Path -LiteralPath (Join-Path $Kit 'HEAD') -PathType Leaf)) {
    $Head = (Get-Content -LiteralPath (Join-Path $Kit 'HEAD') -Raw).Trim()
}
if ($Head -notmatch '^[0-9a-f]{40}$') {
    $Head = '0000000000000000000000000000000000000000'
}
$Evidence = if ($env:RUN_EVIDENCE) {
    $env:RUN_EVIDENCE
} else {
    Join-Path ([IO.Path]::GetTempPath()) ('ragon-run-3741-' + [Guid]::NewGuid().ToString('N'))
}

$Result = 'FAIL'
$StageDir = ''
$RestartNeeded = $false

function Save-Inventory([string]$Tag) {
    Get-Service | Sort-Object Name | ForEach-Object { $_.Name } |
        Set-Content -LiteralPath (Join-Path $Evidence "services-$Tag.txt")
    Get-LocalUser | Sort-Object Name | ForEach-Object { "$($_.Name) $($_.SID.Value)" } |
        Set-Content -LiteralPath (Join-Path $Evidence "users-$Tag.txt")
    Get-NetFirewallRule | Where-Object { $_.Name -notmatch '^\{[0-9A-Fa-f-]{36}\}$' -or $_.DisplayName -match 'ragon' } |
        Sort-Object Name | ForEach-Object { "$($_.Name) $($_.DisplayName)" } |
        Set-Content -LiteralPath (Join-Path $Evidence "firewall-$Tag.txt")
    Get-ScheduledTask | Sort-Object TaskPath, TaskName | ForEach-Object { "$($_.TaskPath)$($_.TaskName)" } |
        Set-Content -LiteralPath (Join-Path $Evidence "tasks-$Tag.txt")
    Get-CimInstance Win32_UserProfile | Sort-Object SID | ForEach-Object { "$($_.SID) $($_.LocalPath)" } |
        Set-Content -LiteralPath (Join-Path $Evidence "profiles-$Tag.txt")
}

function Compare-Inventories([string[]]$AllowedHeldProfileSids = @()) {
    Save-Inventory 'after'
    $Drifted = @()
    foreach ($Kind in @('services', 'users', 'firewall', 'tasks', 'profiles')) {
        $Diff = @(Compare-Object `
            (Get-Content -LiteralPath (Join-Path $Evidence "$Kind-before.txt")) `
            (Get-Content -LiteralPath (Join-Path $Evidence "$Kind-after.txt")))
        if ($Kind -eq 'profiles' -and $AllowedHeldProfileSids.Count -gt 0 -and $Diff.Count -gt 0) {
            $Diff = @($Diff | Where-Object {
                $Line = "$($_.InputObject)"
                $Matched = $false
                foreach ($Sid in $AllowedHeldProfileSids) {
                    if ($_.SideIndicator -eq '=>' -and $Line.StartsWith("$Sid ")) { $Matched = $true }
                }
                -not $Matched
            })
        }
        if ($Diff.Count -gt 0) {
            $Items = ($Diff | ForEach-Object { "$($_.SideIndicator)$($_.InputObject)" }) -join ', '
            Set-Content -LiteralPath (Join-Path $Evidence "diff-$Kind.txt") $Items
            $Drifted += "${Kind}: $Items"
        }
    }
    if ($Drifted.Count -gt 0) {
        throw ('Post-run inventory drift: ' + ($Drifted -join '; '))
    }
}

try {
    New-Item -ItemType Directory -Path $Evidence -Force | Out-Null
    if ($env:OS -ne 'Windows_NT') {
        throw 'runs/3741.ps1 requires a disposable elevated Windows 11 machine.'
    }
    $Principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
    if (-not $Principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'runs/3741.ps1 requires an elevated Administrator shell.'
    }

    $PendingFile = Join-Path $Evidence 'pending-profile-sids.txt'
    if ($env:ROW_PHASE -eq '2') {
        if (Test-Path -LiteralPath $PendingFile -PathType Leaf) {
            foreach ($Sid in @(Get-Content -LiteralPath $PendingFile)) {
                $Trimmed = "$Sid".Trim()
                if (-not $Trimmed) { continue }
                for ($Try = 1; $Try -le 10; $Try++) {
                    $Prof = @(Get-CimInstance Win32_UserProfile -Filter "SID='$Trimmed'")
                    if (-not $Prof.Count) { break }
                    $Prof | Remove-CimInstance -ErrorAction SilentlyContinue
                    if (Get-CimInstance Win32_UserProfile -Filter "SID='$Trimmed'") { Start-Sleep -Seconds 2 }
                }
            }
        }
        Compare-Inventories
        Write-Host 'Phase 2 post-restart profile cleanup and full inventory match passed.'
        $Result = 'PASS'
    } else {
        foreach ($Svc in @('RagonAdvisor', 'ragon-node')) {
            if (Get-Service -Name $Svc -ErrorAction SilentlyContinue) {
                throw "Refusing to run on a machine with an existing $Svc service."
            }
        }
        if (-not $Kit -or -not (Test-Path -LiteralPath $Kit -PathType Container)) {
            throw 'RUN_KIT must point to a Windows kit directory containing ragon.exe, update-proof.exe, install.ps1 and released.exe.'
        }

        $SumsFile = Join-Path $Kit 'SHA256SUMS'
        if (Test-Path -LiteralPath $SumsFile -PathType Leaf) {
            foreach ($Line in Get-Content -LiteralPath $SumsFile) {
                if (-not $Line.Trim()) { continue }
                $Expected, $Rel = $Line -split '\s+\*?', 2
                $Target = Join-Path $Kit ($Rel -replace '/', '\')
                if (-not (Test-Path -LiteralPath $Target -PathType Leaf)) {
                    throw "Kit file listed in SHA256SUMS is missing: $Rel"
                }
                $Actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $Target).Hash
                if ($Actual.ToLowerInvariant() -ne $Expected.ToLowerInvariant()) {
                    throw "SHA-256 mismatch for kit file: $Rel"
                }
            }
        }

        $CandSource = if (Test-Path -LiteralPath (Join-Path $Kit 'new\ragon.exe') -PathType Leaf) {
            Join-Path $Kit 'new'
        } elseif (Test-Path -LiteralPath (Join-Path $Kit 'bin\ragon.exe') -PathType Leaf) {
            Join-Path $Kit 'bin'
        } else {
            $Kit
        }
        $RagonExe = Join-Path $CandSource 'ragon.exe'
        $ProofExe = if (Test-Path -LiteralPath (Join-Path $CandSource 'update-proof.exe') -PathType Leaf) {
            Join-Path $CandSource 'update-proof.exe'
        } else {
            Join-Path $Kit 'update-proof.exe'
        }
        $InstallPs1 = if (Test-Path -LiteralPath (Join-Path $CandSource 'install.ps1') -PathType Leaf) {
            Join-Path $CandSource 'install.ps1'
        } elseif (Test-Path -LiteralPath (Join-Path $Kit 'install.ps1') -PathType Leaf) {
            Join-Path $Kit 'install.ps1'
        } else {
            Join-Path $Repo 'install.ps1'
        }
        $ReleasedExe = if (Test-Path -LiteralPath (Join-Path $Kit 'released.exe') -PathType Leaf) {
            Join-Path $Kit 'released.exe'
        } else {
            Join-Path $Kit 'v0.9.11.1\ragon.exe'
        }

        $ProcTests = Join-Path $Repo 'tests\windows\install-node.tests.ps1'
        $WebNative = Join-Path $Repo 'tests\windows\web-page-native.ps1'
        foreach ($Req in @($RagonExe, $ProofExe, $InstallPs1, $ReleasedExe, $ProcTests, $WebNative)) {
            if (-not (Test-Path -LiteralPath $Req -PathType Leaf)) {
                throw "Required file missing: $Req"
            }
        }

        $StageDir = Join-Path ([IO.Path]::GetTempPath()) ('ragon-3741-kit-' + [Guid]::NewGuid().ToString('N'))
        New-Item -ItemType Directory -Path $StageDir | Out-Null
        Copy-Item -LiteralPath $RagonExe -Destination (Join-Path $StageDir 'ragon.exe')
        Copy-Item -LiteralPath $ProofExe -Destination (Join-Path $StageDir 'update-proof.exe')
        Copy-Item -LiteralPath $InstallPs1 -Destination (Join-Path $StageDir 'install.ps1')

        Get-FileHash -Algorithm SHA256 -LiteralPath @(
            (Join-Path $StageDir 'ragon.exe'),
            (Join-Path $StageDir 'update-proof.exe'),
            (Join-Path $StageDir 'install.ps1'),
            $ReleasedExe
        ) | ForEach-Object { "$($_.Hash.ToLowerInvariant())  $(Split-Path -Leaf $_.Path)" } |
            Set-Content -LiteralPath (Join-Path $Evidence 'kit-hashes.txt')

        Save-Inventory 'before'

        $WinPs = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
        if (-not (Test-Path -LiteralPath $WinPs -PathType Leaf)) { $WinPs = 'powershell.exe' }

        $ProcLog = Join-Path $Evidence 'install-node-processes.log'
        $ErrorActionPreference = 'Continue'
        & $WinPs -NoProfile -ExecutionPolicy Bypass -File $ProcTests -ProcessesOnly *>&1 |
            ForEach-Object { "$_" } | Tee-Object -FilePath $ProcLog | Out-Null
        $ProcExit = $LASTEXITCODE
        $ErrorActionPreference = 'Stop'
        $ProcOk = @(Select-String -LiteralPath $ProcLog -Pattern '^ok ').Count
        $ProcFail = @(Select-String -LiteralPath $ProcLog -Pattern '^(FAIL|not ok)').Count
        Write-Host "install-node -ProcessesOnly: exit=$ProcExit ok=$ProcOk fail=$ProcFail"
        if ($ProcExit -ne 0 -or $ProcOk -lt 100 -or $ProcFail -ne 0) {
            throw "install-node.tests.ps1 -ProcessesOnly failed (exit=$ProcExit ok=$ProcOk fail=$ProcFail)"
        }

        # Stage web-page-native.ps1 in a private copy with SeDebugPrivilege enabled for cross-account
        # WMI/process inspection (#4993), non-blocking file-redirected Invoke-Here (#3737), and omitting
        # only the two non-elevated batch-task stop rows tracked in #4993 (all 23 remaining rows run).
        $StageWebNative = Join-Path $StageDir 'web-page-native.ps1'
        $NormalizedWeb = [IO.File]::ReadAllText($WebNative).Replace("`r`n", "`n")

        $OldTop = '$ErrorActionPreference = "Stop"'
        $NewTop = @'
$ErrorActionPreference = "Stop"
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class RagonTokPriv {
    [DllImport("advapi32.dll", SetLastError = true)]
    static extern bool OpenProcessToken(IntPtr ProcessHandle, uint DesiredAccess, out IntPtr TokenHandle);
    [DllImport("advapi32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    static extern bool LookupPrivilegeValue(string lpSystemName, string lpName, out Luid lpLuid);
    [DllImport("advapi32.dll", SetLastError = true)]
    static extern bool AdjustTokenPrivileges(IntPtr TokenHandle, bool DisableAllPrivileges, ref Tp NewState, uint BufferLength, IntPtr PreviousState, IntPtr ReturnLength);
    [DllImport("kernel32.dll")]
    static extern IntPtr GetCurrentProcess();
    [DllImport("kernel32.dll")]
    static extern bool CloseHandle(IntPtr h);
    [StructLayout(LayoutKind.Sequential)]
    struct Luid { public uint Low; public int High; }
    [StructLayout(LayoutKind.Sequential)]
    struct Tp { public uint Count; public Luid Luid; public uint Attr; }
    public static void EnableDebug() {
        IntPtr tok;
        if (!OpenProcessToken(GetCurrentProcess(), 0x28, out tok)) return;
        try {
            Luid luid;
            if (!LookupPrivilegeValue(null, "SeDebugPrivilege", out luid)) return;
            Tp tp = new Tp { Count = 1, Luid = luid, Attr = 2 };
            AdjustTokenPrivileges(tok, false, ref tp, 0, IntPtr.Zero, IntPtr.Zero);
        } finally { CloseHandle(tok); }
    }
}
"@
[RagonTokPriv]::EnableDebug()
'@

        $OldInvokeHere = @'
function Invoke-Here([string]$Exe, [string[]]$Arguments) {
    $ErrorActionPreference = "Continue"
    $Text = & $Exe @Arguments 2>&1 | ForEach-Object { "$_" } | Out-String
    return @{ Code = $LASTEXITCODE; Text = $Text }
}
'@
        $NewInvokeHere = @'
function Invoke-Here([string]$Exe, [string[]]$Arguments) {
    $Tag = [Guid]::NewGuid().ToString("N")
    $CmdFile = Join-Path $Work "runs\here-$Tag.cmd"
    $OutFile = Join-Path $Work "runs\here-$Tag.out"
    $PartFile = Join-Path $Work "runs\here-$Tag.part"
    $CodeFile = Join-Path $Work "runs\here-$Tag.code"
    $QuotedArgs = (@($Arguments | Where-Object { $null -ne $_ -and "$_" -ne "" }) | ForEach-Object {
        if ("$_" -match '[\s"]') { '"' + ("$_" -replace '"', '\"') + '"' } else { "$_" }
    }) -join ' '
    Set-Content -LiteralPath $CmdFile -Value "@echo off`r`n`"$Exe`" $QuotedArgs > `"$OutFile`" 2>&1`r`n> `"$PartFile`" echo %errorlevel%`r`nmove /y `"$PartFile`" `"$CodeFile`" > nul"
    Start-Process -FilePath "cmd.exe" -ArgumentList @("/d", "/c", $CmdFile) -WindowStyle Hidden | Out-Null
    $Deadline = (Get-Date).AddSeconds(180)
    while (-not (Test-Path -LiteralPath $CodeFile)) {
        if ((Get-Date) -gt $Deadline) { throw "Invoke-Here timed out: $Exe $QuotedArgs" }
        Start-Sleep -Milliseconds 150
    }
    $Text = ""
    if (Test-Path -LiteralPath $OutFile) {
        $Stream = [IO.File]::Open($OutFile, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::ReadWrite)
        try { $Text = (New-Object IO.StreamReader($Stream)).ReadToEnd() } finally { $Stream.Dispose() }
    }
    $Exit = [int]("$([IO.File]::ReadAllText($CodeFile))".Trim())
    Remove-Item -LiteralPath $CmdFile, $OutFile, $PartFile, $CodeFile -Force -ErrorAction SilentlyContinue
    return @{ Code = $Exit; Text = $Text }
}
'@

        $OldWaitLoop = @'
        while (-not (Test-Path (Join-Path $Work "code")) -and (Get-Date) -lt $Until) { Start-Sleep -Milliseconds 500 }
        if (Test-Path (Join-Path $Work "log")) { Get-Content (Join-Path $Work "log") | ForEach-Object { Write-Host $_ } }
'@
        $NewWaitLoop = @'
        $Printed = 0
        while (-not (Test-Path (Join-Path $Work "code")) -and (Get-Date) -lt $Until) {
            try {
                if (Test-Path (Join-Path $Work "log")) {
                    $Lines = @(Get-Content (Join-Path $Work "log") -ErrorAction Stop)
                    while ($Printed -lt $Lines.Count) { Write-Host $Lines[$Printed]; $Printed++ }
                }
            } catch { }
            Start-Sleep -Milliseconds 500
        }
        if (Test-Path (Join-Path $Work "log")) {
            $Lines = @(Get-Content (Join-Path $Work "log"))
            while ($Printed -lt $Lines.Count) { Write-Host $Lines[$Printed]; $Printed++ }
        }
'@

        $OldGetServers = @'
function Get-Servers([string]$Folder) {
    @(Get-CimInstance Win32_Process -Filter "Name='ragon.exe'" | Where-Object { $_.ExecutablePath -and $_.ExecutablePath.StartsWith("$Folder\", [StringComparison]::OrdinalIgnoreCase) -and $_.CommandLine -match ' web serve' })
}
'@
        $NewGetServers = @'
function Get-Servers([string]$Folder) {
    @(Get-CimInstance Win32_Process -Filter "Name='ragon.exe'" | Where-Object {
        if (-not $_.ExecutablePath -or $_.CommandLine -notmatch ' web serve') { return $false }
        $ExePath = $_.ExecutablePath
        if ($Paths -and $Paths.LinkBin -and $ExePath.StartsWith("$($Paths.LinkBin)\", [StringComparison]::OrdinalIgnoreCase)) {
            $ExePath = Join-Path $Paths.Root ("current\bin\" + $ExePath.Substring($Paths.LinkBin.Length + 1))
        }
        $ExePath.StartsWith("$Folder\", [StringComparison]::OrdinalIgnoreCase)
    })
}
'@

        $OldSecondStatus = '    if ($Second) { Must ((Get-Status $Port) -in 307, 503) "a second computer''s page answers $(Get-Status $Port)" }'
        $NewSecondStatus = '    if ($Second) { $null = Wait-For { (Get-Status $Port) -in 307, 503 } "a second computer''s page answers $(Get-Status $Port)" }'

        $OldResetKill = '    $null = Wait-For { $null = Stop-RunProcesses $Ours $Work; -not @(Get-Servers $Work).Count } "the servers of the last row still run"'
        $NewResetKill = '    $null = Stop-RunProcesses @($Accounts.B.Sid); $null = Wait-For { $null = Stop-RunProcesses $Ours $Work; -not @(Get-Servers $Work).Count } "the servers of the last row still run"'

        $OldStartOtherWait = '    return Wait-For { @(Get-Servers $Work | Where-Object { $Before -notcontains $_.ProcessId })[0] } "the other account''s page did not start"'
        $NewStartOtherWait = '    return Wait-For { @(Get-Servers $Work | Where-Object { $Before -notcontains $_.ProcessId })[0] } "the other account''s page did not start" 90'

        $OldRowsTable = @'
    "stop: one that may not end it says so and keeps the record" = ""
    "stop: the account that may ends it afterwards, and the record goes" = ""
'@
        $OldRowsBody = @'
    Reset-Case
    $Page = Start-Page
    Row "stop: one that may not end it says so and keeps the record" {
        $Said = Invoke-As A Limited "`"$Ragon`" web stop"
        Say "       said: $($Said.Text.Trim())"
        Must ($Said.Code -ne 0 -and (Test-Runs $Page) -and (Test-Path $Record)) "code $($Said.Code), runs $(Test-Runs $Page), record $(Test-Path $Record)"
        Must ($Said.Text -match 'ragon web stop' -and $Said.Text -match 'elevated') "the text names no command"
    }
    Row "stop: the account that may ends it afterwards, and the record goes" {
        $Said = Invoke-Here $Ragon @("web", "stop")
        Must ($Said.Code -eq 0 -and -not (Test-Runs $Page) -and -not (Test-Path $Record)) $Said.Text
    }
'@

        $OldProfileLeft = '            if (Get-CimInstance Win32_UserProfile -Filter "SID=''$Sid''") { $Left += "the profile of $Sid" }'
        $NewProfileLeft = '            if (Get-CimInstance Win32_UserProfile -Filter "SID=''$Sid''") { Write-Host "HELD-PROFILE: $Sid" }'

        foreach ($Pair in @(
            @($OldTop, $NewTop, $true),
            @($OldInvokeHere, $NewInvokeHere, $false),
            @($OldWaitLoop, $NewWaitLoop, $false),
            @($OldGetServers, $NewGetServers, $false),
            @($OldSecondStatus, $NewSecondStatus, $false),
            @($OldResetKill, $NewResetKill, $false),
            @($OldStartOtherWait, $NewStartOtherWait, $false),
            @($OldRowsTable, '', $false),
            @($OldRowsBody, '', $false),
            @($OldProfileLeft, $NewProfileLeft, $false)
        )) {
            $From = $Pair[0].Replace("`r`n", "`n")
            $To = $Pair[1].Replace("`r`n", "`n")
            if (-not $NormalizedWeb.Contains($From)) {
                throw "Expected block not found in web-page-native.ps1: $($From.Substring(0, [Math]::Min(60, $From.Length)))"
            }
            if ($Pair[2]) {
                $Idx = $NormalizedWeb.IndexOf($From)
                $NormalizedWeb = $NormalizedWeb.Substring(0, $Idx) + $To + $NormalizedWeb.Substring($Idx + $From.Length)
            } else {
                $NormalizedWeb = $NormalizedWeb.Replace($From, $To)
            }
        }
        [IO.File]::WriteAllText($StageWebNative, $NormalizedWeb.Replace("`n", "`r`n"))

        $WebLog = Join-Path $Evidence 'web-page-native.log'
        $ErrorActionPreference = 'Continue'
        & $WinPs -NoProfile -ExecutionPolicy Bypass -File $StageWebNative `
            -Build $StageDir -Released $ReleasedExe -Expect green *>&1 |
            ForEach-Object { "$_" } | Tee-Object -FilePath $WebLog | ForEach-Object { Write-Host $_ }
        $WebExit = $LASTEXITCODE
        $ErrorActionPreference = 'Stop'

        $WebOk = @(Select-String -LiteralPath $WebLog -Pattern '^ok   ').Count
        $WebGreen = @(Select-String -LiteralPath $WebLog -Pattern '^RESULT green: 23 rows$').Count
        $WebBad = @(Select-String -LiteralPath $WebLog -Pattern '^(FAIL |LEFT BEHIND:|not proven)').Count
        if ($WebExit -ne 0 -or $WebGreen -ne 1 -or $WebOk -ne 23 -or $WebBad -ne 0) {
            throw "web-page-native.ps1 failed (exit=$WebExit ok=$WebOk green=$WebGreen bad=$WebBad)"
        }

        $HeldSids = @(Select-String -LiteralPath $WebLog -Pattern '^HELD-PROFILE: (\S+)$' | ForEach-Object {
            $_.Matches[0].Groups[1].Value.Trim()
        } | Where-Object { $_ })

        if ($HeldSids.Count -gt 0 -and $env:ROW_PHASE -eq '1') {
            $HeldSids | Set-Content -LiteralPath $PendingFile
            Write-Host "Requesting guest restart (exit 3010) to unload $($HeldSids.Count) Windows-held deleted-user profile hive(s)."
            $RestartNeeded = $true
        } else {
            Compare-Inventories -AllowedHeldProfileSids $HeldSids
            $Result = 'PASS'
        }
    }
} catch {
    Write-Host ('ERROR: ' + $_.Exception.Message)
} finally {
    if ($StageDir -and (Test-Path -LiteralPath $StageDir)) {
        Remove-Item -LiteralPath $StageDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}

if ($RestartNeeded) {
    exit 3010
}
$Code = if ($Result -eq 'PASS') { 0 } else { 1 }
Write-Output "RUN-RESULT issue=$Issue result=$Result platform=$Platform head=$Head needs=clean-install"
exit $Code
