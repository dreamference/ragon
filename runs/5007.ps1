# est_minutes=120 needs=clean-install platform=windows scope=platform-specific
# Exercise and AfterRestart use the same persistent RUN_EVIDENCE directory in one checkpointed guest.
# The placer restarts the guest between phases. Place the prior released launcher at released.exe, or set RUN_RELEASED_RAGON.
# RUN_KIT contains ragon.exe, install.ps1 and update-proof.exe (release MSVC artifacts).
param([ValidateSet('Exercise','AfterRestart')][string]$Phase = $(if ($env:ROW_PHASE -eq '2') { 'AfterRestart' } else { 'Exercise' }))

. (Join-Path $env:RUN_REPO 'runs/windows-replay.ps1')

function Get-PageReplayInventory {
    [ordered]@{
        services = @(Get-Service | Sort-Object Name | ForEach-Object Name)
        users = @(Get-LocalUser | ForEach-Object { $_.SID.Value } | Sort-Object)
        profiles = @(Get-CimInstance Win32_UserProfile | ForEach-Object SID | Sort-Object)
        firewall = @(Get-NetFirewallRule | Sort-Object Name | ForEach-Object { "$($_.Name)|$($_.Enabled)|$($_.Action)" })
        tasks = @(Get-ScheduledTask | ForEach-Object { "$($_.TaskPath)$($_.TaskName)" } | Sort-Object)
        proofFolders = @(Get-ChildItem -LiteralPath "$env:SystemDrive/" -Filter 'ragon-page-proof-*' -Directory | ForEach-Object Name | Sort-Object)
    }
}

Invoke-Replay 5007 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=clean-install' {
    Assert-WindowsGuest -Elevated
    $kit = Get-WindowsKit
    $manifest = Get-Content -LiteralPath (Join-Path $kit 'manifest.json') -Raw | ConvertFrom-Json
    if ($manifest.target -cne 'x86_64-pc-windows-msvc') { throw 'Kit must be the Windows x64 MSVC release build' }
    $boot = (Get-CimInstance Win32_OperatingSystem).LastBootUpTime.ToUniversalTime().Ticks
    $statePath = Join-Path $evidence 'phase-1.json'
    $installerLog = Join-Path $evidence 'installer-processes.log'
    $pageLog = Join-Path $evidence 'web-page-native.log'

    if ($Phase -eq 'Exercise') {
        if (Test-Path -LiteralPath $statePath) { throw 'Use an empty evidence directory for Exercise' }
        if (Get-Service -Name 'RagonAdvisor','ragon-node' -ErrorAction SilentlyContinue) {
            Block-Run 'a guest without an existing Advisor or Ragon node is required'
        }
        $reference = if ($env:RUN_RELEASED_RAGON) { $env:RUN_RELEASED_RAGON } else { Join-Path $kit 'released.exe' }
        $released = Require-RunFile $reference 'released reference ragon.exe is missing'
        $files = foreach ($name in @('ragon.exe','install.ps1','update-proof.exe')) {
            Require-RunFile (Join-Path $kit $name) "MSVC kit is missing $name"
        }
        if ((Get-FileHash -LiteralPath $files[1]).Hash -cne
            (Get-FileHash -LiteralPath (Join-Path $source 'install.ps1')).Hash) {
            throw 'The kit installer differs from the requested source'
        }
        if ((Get-FileHash -LiteralPath $files[0]).Hash -eq (Get-FileHash -LiteralPath $released).Hash) {
            throw 'The released reference and candidate launchers are identical'
        }
        Invoke-ReplayCommand 'released-version.log' $released @('--version')
        Assert-ReplayVersion '0.9.11.1' (Get-Content -LiteralPath (Join-Path $evidence 'released-version.log') -Raw)
        $candidate = [IO.Directory]::CreateDirectory((Join-Path $fixture 'kit')).FullName
        Copy-Item -LiteralPath $files -Destination $candidate
        Get-FileHash -LiteralPath ($files + $released) | Select-Object Hash |
            ConvertTo-Json | Set-Content -LiteralPath (Join-Path $evidence 'kit-hashes.json')
        $inventory = Get-PageReplayInventory
        $powerShell = Join-Path $env:SystemRoot 'System32/WindowsPowerShell/v1.0/powershell.exe'
        $options = @('-NoProfile','-NonInteractive','-ExecutionPolicy','Bypass','-File')
        Invoke-ReplayCommand 'installer-processes.log' $powerShell ($options + @(
            (Join-Path $source 'tests/windows/install-node.tests.ps1'),'-Script',$files[1],'-ProcessesOnly'))
        Invoke-ReplayCommand 'web-page-native.log' $powerShell ($options + @(
            (Join-Path $source 'tests/windows/web-page-native.ps1'),'-Build',$candidate,'-Released',$released,'-Expect','green'))
        Assert-PageReplay (Get-Content -LiteralPath $installerLog -Raw) (Get-Content -LiteralPath $pageLog -Raw)
        @{
            head = $env:RUN_HEAD; boot = $boot; inventory = $inventory
            installerLogHash = (Get-FileHash -LiteralPath $installerLog).Hash
            pageLogHash = (Get-FileHash -LiteralPath $pageLog).Hash
        } | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $statePath
        Write-Output 'Phase one passed; restart required before the inventory check'
        $script:replayExit = 3010
        return
    }

    $null = Require-RunFile $statePath 'completed phase-one receipt is required'
    $state = Get-Content -LiteralPath $statePath -Raw | ConvertFrom-Json -AsHashtable
    if ($state.head -cne $env:RUN_HEAD -or
        (Get-FileHash -LiteralPath $installerLog).Hash -cne $state.installerLogHash -or
        (Get-FileHash -LiteralPath $pageLog).Hash -cne $state.pageLogHash) { throw 'Phase-one evidence changed' }
    if ($boot -le $state.boot) { Block-Run 'the guest has not restarted since phase one' }
    Assert-PageReplay (Get-Content -LiteralPath $installerLog -Raw) (Get-Content -LiteralPath $pageLog -Raw)
    $after = Get-PageReplayInventory
    foreach ($key in $after.Keys) {
        if ((ConvertTo-Json -InputObject $after[$key] -Compress) -cne
            (ConvertTo-Json -InputObject $state.inventory[$key] -Compress)) {
            throw "Post-restart inventory drift in $key"
        }
    }
    'Post-restart inventory matched for services, users, profiles, firewall, tasks and fixture folders' |
        Tee-Object -FilePath (Join-Path $evidence 'post-restart.log')
}
