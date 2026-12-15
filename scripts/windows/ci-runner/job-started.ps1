# The 0.9.11 Windows sidecar runner's hook before every job (setup.ps1 installs it outside the
# runner folder, read-only to the runner account): refuse any job that is not a push to or a manual
# run on a rel11/ branch of dreamference/ragon, from the one sidecar workflow, then take the box's
# lock, waiting while anything else (a box proof run over ssh, a measurement) holds it. The
# repository is public and a fork's pull request runs the workflow as the fork wrote it, so no pull
# request job may ever run here; the workflow's own triggers protect nothing.
$ErrorActionPreference = "Stop"
$repo = "dreamference/ragon"
$events = @("push", "workflow_dispatch")
$workflows = @("rel11-windows-sidecars.yml")
$refs = "refs/heads/rel11/*"
$lock = "C:\ci-lock\box.lock"
$workflow = ($env:GITHUB_WORKFLOW_REF -split "@")[0]
Write-Host "job: $env:GITHUB_REPOSITORY $env:GITHUB_EVENT_NAME $env:GITHUB_REF $env:GITHUB_WORKFLOW_REF"
if ($env:GITHUB_REPOSITORY -ne $repo) { throw "refused: repository $env:GITHUB_REPOSITORY" }
if ($events -notcontains $env:GITHUB_EVENT_NAME) { throw "refused: event $env:GITHUB_EVENT_NAME (only $($events -join ', ') run here)" }
if ($env:GITHUB_REF -notlike $refs) { throw "refused: ref $env:GITHUB_REF (only $refs runs here)" }
if ($workflow -notlike "$repo/.github/workflows/*" -or $workflows -notcontains (Split-Path $workflow -Leaf)) { throw "refused: workflow $env:GITHUB_WORKFLOW_REF" }
if ($env:GITHUB_EVENT_PATH -and (Test-Path $env:GITHUB_EVENT_PATH)) {
    $event = Get-Content $env:GITHUB_EVENT_PATH -Raw | ConvertFrom-Json
    if ($event.pull_request) { throw "refused: a pull request event" }
}

$mine = "ci run $env:GITHUB_RUN_ID job $env:GITHUB_JOB since $((Get-Date).ToUniversalTime().ToString('s'))Z"
$deadline = (Get-Date).AddHours(3)
while ($true) {
    try {
        $stream = [IO.File]::Open($lock, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
        $bytes = [Text.Encoding]::UTF8.GetBytes($mine)
        $stream.Write($bytes, 0, $bytes.Length)
        $stream.Close()
        break
    } catch [System.IO.IOException] {
        $holder = Get-Content $lock -Raw -ErrorAction SilentlyContinue
        # This runner runs one job at a time, so a CI lock still here was left by an earlier job.
        if ($holder -like "ci *") { Set-Content -Path $lock -Value $mine -NoNewline; break }
        if ((Get-Date) -gt $deadline) { throw "the box is still locked after 3 hours: $holder" }
        Write-Host "waiting for the box lock, held by: $holder"
        Start-Sleep -Seconds 30
    }
}
Write-Host "box lock taken: $mine"
