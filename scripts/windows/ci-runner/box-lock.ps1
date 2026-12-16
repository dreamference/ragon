# The box's two-level lock, dot-sourced by the runner's hooks and by box proofs run over ssh
# (owner ruling 2026-12-15, train inbox 146): process-level work (a test or a sidecar run as an
# ordinary process) holds a SHARED lock, many at once; box-level work (installer, service, boot,
# firewall, GPU, timing) holds the EXCLUSIVE lock and first waits for every shared holder to finish.
# It never kills them. An exclusive holder already waiting blocks new shared holders, so it cannot
# starve. Files: C:\ci-lock\box.lock (exclusive), C:\ci-lock\shared\<name>.lock (one per shared
# holder: its text, then a line "pid <n>" when a live process owns it).
$BoxLock = "C:\ci-lock\box.lock"
$SharedDir = "C:\ci-lock\shared"
$BoxLockPollSeconds = 30

function Test-StaleShared([IO.FileInfo]$file) {
    # A shared lock whose owning process is gone, or a CI one older than any job may run, is stale.
    $text = Get-Content $file.FullName -Raw -ErrorAction SilentlyContinue
    if ($text -match "(?m)^pid (\d+)") { return -not (Get-Process -Id ([int]$Matches[1]) -ErrorAction SilentlyContinue) }
    return $file.LastWriteTimeUtc -lt (Get-Date).ToUniversalTime().AddHours(-4)
}

function Get-SharedHolders {
    Get-ChildItem $SharedDir -Filter *.lock -ErrorAction SilentlyContinue | Where-Object {
        if (Test-StaleShared $_) { Remove-Item $_.FullName -Force -ErrorAction SilentlyContinue; $false } else { $true }
    }
}

function Enter-SharedBoxLock([string]$Name, [string]$Holder, [int]$OwnerPid = 0, [double]$Hours = 3) {
    New-Item -ItemType Directory -Force -Path $SharedDir | Out-Null
    $file = Join-Path $SharedDir "$Name.lock"
    $text = if ($OwnerPid) { "$Holder`npid $OwnerPid" } else { $Holder }
    $deadline = (Get-Date).AddHours($Hours)
    while ($true) {
        if (-not (Test-Path $BoxLock)) {
            Set-Content -Path $file -Value $text -NoNewline
            # An exclusive holder may have arrived between the check and the write: then step back.
            if (-not (Test-Path $BoxLock)) { Write-Host "shared box lock taken: $Holder"; return }
            Remove-Item $file -Force -ErrorAction SilentlyContinue
        }
        if ((Get-Date) -gt $deadline) { throw "the box is still held exclusively after $Hours hours: $(Get-Content $BoxLock -Raw -ErrorAction SilentlyContinue)" }
        Write-Host "waiting for the exclusive holder: $(Get-Content $BoxLock -Raw -ErrorAction SilentlyContinue)"
        Start-Sleep -Seconds $BoxLockPollSeconds
    }
}

function Exit-SharedBoxLock([string]$Name) {
    Remove-Item (Join-Path $SharedDir "$Name.lock") -Force -ErrorAction SilentlyContinue
}

function Enter-ExclusiveBoxLock([string]$Holder, [double]$Hours = 3) {
    $deadline = (Get-Date).AddHours($Hours)
    while ($true) {
        try {
            $stream = [IO.File]::Open($BoxLock, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
            $bytes = [Text.Encoding]::UTF8.GetBytes($Holder)
            $stream.Write($bytes, 0, $bytes.Length)
            $stream.Close()
            break
        } catch [System.IO.IOException] {
            if ((Get-Date) -gt $deadline) { throw "the box is still locked after $Hours hours: $(Get-Content $BoxLock -Raw -ErrorAction SilentlyContinue)" }
            Write-Host "waiting for the box lock, held by: $(Get-Content $BoxLock -Raw -ErrorAction SilentlyContinue)"
            Start-Sleep -Seconds $BoxLockPollSeconds
        }
    }
    while ($true) {
        $holders = @(Get-SharedHolders)
        if (-not $holders) { Write-Host "exclusive box lock taken: $Holder"; return }
        if ((Get-Date) -gt $deadline) {
            Remove-Item $BoxLock -Force
            throw "shared holders still running after $Hours hours: $($holders.Name -join ', ')"
        }
        Write-Host "holding the box lock, waiting for $($holders.Count) shared holder(s): $($holders.Name -join ', ')"
        Start-Sleep -Seconds $BoxLockPollSeconds
    }
}

function Exit-ExclusiveBoxLock([string]$Holder) {
    if ((Get-Content $BoxLock -Raw -ErrorAction SilentlyContinue) -eq $Holder) { Remove-Item $BoxLock -Force }
}
