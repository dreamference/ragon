# Use a disposable forge under the engine's account. Run each phase in its own
# PowerShell process. The bundle directory must have a private ACL on both boxes.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('Seed', 'Collect', 'Restore')][string]$Phase,
    [Parameter(Mandatory)][string]$Bundle,
    [ValidateRange(1,65535)][int]$Port = 3200,
    [string]$TaskName = 'forge-backup',
    [string]$TaskPath = '\Ragon\',
    [string]$BackupRoot,
    [string]$Manager = 'ragon-forge.exe'
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$Bundle = [IO.Path]::GetFullPath($Bundle)
$proofPath = Join-Path $Bundle 'proof.json'
$url = "http://localhost:$Port"
$gitPath = (Get-Command git -CommandType Application | Select-Object -First 1).Source
function Invoke-Git {
    & $gitPath @args
    if ($LASTEXITCODE) { throw "Git operation failed ($LASTEXITCODE)" }
}
function Api($method, $path, $body) {
    $request = @{
        Method = $method; Uri = "$url/api/v1/$path"; TimeoutSec = 30
        Headers = @{Authorization = "token $env:FORGE_PROOF_TOKEN"}
        MaximumRedirection = 0
    }
    if ($null -ne $body) {
        $request.ContentType = 'application/json'
        $request.Body = $body | ConvertTo-Json -Compress
    }
    Invoke-RestMethod @request
}
function CheckPull($proof) {
    $pr = Api GET "repos/forge-admin/$($proof.repo)/pulls/$($proof.pr)" $null
    if ($pr.number -ne $proof.pr -or $pr.state -ne 'open' -or
        $pr.base.ref -ne 'main' -or $pr.base.sha -ne $proof.base -or
        $pr.head.ref -ne 'proof-change' -or $pr.head.sha -ne $proof.head) {
        throw 'Restored pull request or branch tips differ from the seed'
    }
}
function ReadProof {
    $proof = Get-Content -Raw -LiteralPath $proofPath | ConvertFrom-Json
    if ($proof.repo -notmatch '^proof-[a-zA-Z0-9-]+$' -or
        $proof.base -notmatch '^[a-f0-9]{40}$' -or $proof.head -notmatch '^[a-f0-9]{40}$' -or
        [int]$proof.pr -lt 1) { throw 'Invalid proof manifest' }
    $proof
}
if ($Phase -eq 'Collect') {
    $proof = ReadProof
    if (-not $TaskName -or -not $BackupRoot) { throw 'Supply the installed task name and backup root' }
    $task = Get-ScheduledTask -TaskName $TaskName -TaskPath $TaskPath
    $actions = @($task.Actions)
    if ($actions.Count -ne 1 -or [IO.Path]::GetFileName($actions[0].Execute.Trim('"')) -ne 'ragon-forge.exe' -or
        $actions[0].Arguments.Trim() -ne 'backup') { throw 'Unexpected backup task action' }
    $info = $task | Get-ScheduledTaskInfo
    $seedTime = [datetimeoffset]::Parse($proof.seeded).UtcDateTime
    if ($task.State -ne 'Ready' -or $info.LastTaskResult -ne 0 -or
        $info.LastRunTime.ToUniversalTime() -lt $seedTime -or
        -not ($task.Triggers | Where-Object { $_.CimClass.CimClassName -eq 'MSFT_TaskDailyTrigger' -and $_.DaysInterval -eq 1 -and $_.Enabled })) {
        throw 'Missing successful daily task run after the seed'
    }
    # Event 107 is a schedule trigger. Event 102 is completion of that instance.
    $taskFullName = $task.TaskPath + $task.TaskName
    $runs = @{}
    Get-WinEvent -FilterHashtable @{LogName='Microsoft-Windows-TaskScheduler/Operational'; Id=107,102; StartTime=$seedTime.ToLocalTime()} |
        ForEach-Object {
            $fields = @{}
            foreach ($item in ([xml]$_.ToXml()).Event.EventData.Data) { $fields[$item.Name] = $item.'#text' }
            $id = $fields['InstanceId']
            if ($fields['TaskName'] -eq $taskFullName -and $id) {
                if (-not $runs.ContainsKey($id)) { $runs[$id] = @{} }
                $runs[$id][[int]$_.Id] = $_.TimeCreated.ToUniversalTime()
            }
        }
    $sets = @(Get-ChildItem -LiteralPath $BackupRoot -Directory | Where-Object { $_.Name -match '^forge-\d{8}-\d{6}$' } | Sort-Object Name -Descending)
    if (-not $sets.Count) { throw 'No nightly backup found' }
    $set = $sets[0]
    $manifest = Get-Content -Raw -LiteralPath (Join-Path $set.FullName 'manifest.json') | ConvertFrom-Json
    $taken = [DateTimeOffset]::FromUnixTimeSeconds($manifest.taken).UtcDateTime
    $matched = $false
    foreach ($run in $runs.Values) {
        if ($run.ContainsKey(107) -and $run.ContainsKey(102) -and
            $taken -ge $run[107].AddSeconds(-1) -and $taken -le $run[102] -and
            [math]::Abs(($run[107] - $info.LastRunTime.ToUniversalTime()).TotalSeconds) -le 5) { $matched = $true }
    }
    if (-not $matched) { throw 'Backup timestamp is outside the completed nightly task instance' }
    $refs = $manifest.refs."forge-admin/$($proof.repo)"
    if ($refs.'refs/heads/main' -ne $proof.base -or $refs.'refs/heads/proof-change' -ne $proof.head) {
        throw 'Nightly backup does not contain the seeded refs'
    }
    if (Get-ChildItem -LiteralPath $Bundle -Directory -Filter 'forge-*') { throw 'Bundle already contains a backup set' }
    $staging = Join-Path $Bundle ('.collect-' + [guid]::NewGuid())
    try {
        Copy-Item -LiteralPath $set.FullName -Destination $staging -Recurse
        Move-Item -LiteralPath $staging -Destination (Join-Path $Bundle $set.Name)
    } finally {
        if (Test-Path -LiteralPath $staging) { Remove-Item -LiteralPath $staging -Force -Recurse }
    }
    Write-Output 'PASS Windows nightly backup collected'
    return
}

if ($Phase -eq 'Seed') {
    if (Test-Path -LiteralPath $Bundle) { throw 'Seed needs a new bundle directory' }
    if (-not $env:FORGE_PROOF_TOKEN) { throw 'Supply the disposable forge-admin token in the environment' }
    $repo = 'proof-' + [guid]::NewGuid().ToString()
} else {
    $proof = ReadProof
    $repo = $proof.repo
    $sets = @(Get-ChildItem -LiteralPath $Bundle -Directory | Where-Object { $_.Name -match '^forge-\d{8}-\d{6}$' })
    if ($sets.Count -ne 1) { throw 'Restore needs exactly one backup set' }
}
$temp = Join-Path ([IO.Path]::GetTempPath()) ('forge-proof-' + [guid]::NewGuid())
$null = New-Item -ItemType Directory $temp
Push-Location -LiteralPath $temp
$server = $null
try {
    if ($Phase -eq 'Restore') {
        # The installed manager restores only into this newly created drill root.
        $env:RAGON_FORGE_ROOT = Join-Path $temp 'forge'
        # Restore does not elect a forge role. Its parent is the private drill directory.
        $null = New-Item -ItemType Directory -Path $env:RAGON_FORGE_ROOT
        $set = $sets[0].FullName
        & $Manager restore --check $set
        if ($LASTEXITCODE) { throw 'Native backup check failed' }
        & $Manager restore $set --host localhost
        if ($LASTEXITCODE) { throw 'Native restore failed' }
        $env:FORGE_PROOF_TOKEN = (Get-Content -Raw -LiteralPath (Join-Path $env:RAGON_FORGE_ROOT 'secrets/admin-token')).Trim()
        $install = $env:RAGON_FORGE_INSTALL
        if (-not $install) { $install = Join-Path (Split-Path (Get-Command $Manager).Source) 'forge' }
        $env:PATH = "$(Join-Path $install 'git/cmd');$(Join-Path $install 'bin');$env:PATH"
        $env:GIT_CONFIG_NOSYSTEM = '1'
        $data = Join-Path $env:RAGON_FORGE_ROOT 'data'
        $ini = Join-Path $data 'custom/conf/app.ini'
        # Keep the second instance on loopback and give it a free HTTP port.
        # The bundled SSH server has its own check against the installed instance.
        $config = [IO.File]::ReadAllText($ini)
        $config = $config -replace '(?im)^HTTP_ADDR\s*=.*$', 'HTTP_ADDR = localhost' -replace '(?im)^START_SSH_SERVER\s*=.*$', 'START_SSH_SERVER = false'
        [IO.File]::WriteAllText($ini, $config)
        $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
        $listener.Start()
        $Port = $listener.LocalEndpoint.Port
        $listener.Stop()
        $url = "http://localhost:$Port"
        $startArgs = @{
            FilePath = Join-Path $install 'forgejo.exe'
            WorkingDirectory = $data
            ArgumentList = @('web','--port',"$Port",'--config',('"{0}"' -f $ini),'--work-path',('"{0}"' -f $data))
            PassThru = $true
            NoNewWindow = $true
            RedirectStandardOutput = Join-Path $temp 'stdout.log'
            RedirectStandardError = Join-Path $temp 'stderr.log'
        }
        $server = Start-Process @startArgs
        $deadline = [datetime]::UtcNow.AddSeconds(50)
        do {
            if ($server.HasExited) { throw 'Restored forge exited before serving' }
            try { $health = Invoke-RestMethod "$url/api/healthz" -TimeoutSec 2 } catch { $health = $null }
            if ($health -and $health.status -eq 'pass') { break }
            Start-Sleep -Milliseconds 250
        } while ([datetime]::UtcNow -lt $deadline)
        if (-not $health -or $health.status -ne 'pass') { throw 'Restored forge did not become healthy' }
    }
    if ((Api GET 'user' $null).login -ne 'forge-admin') { throw 'Proof account authentication failed' }
    $remote = "$url/forge-admin/$repo.git"
    $env:GIT_CONFIG_COUNT = '1'
    $env:GIT_CONFIG_KEY_0 = "http.$url/.extraHeader"
    $auth = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes("forge-admin:$env:FORGE_PROOF_TOKEN"))
    $env:GIT_CONFIG_VALUE_0 = "Authorization: Basic $auth"
    $env:GIT_TERMINAL_PROMPT = '0'
    if ($Phase -eq 'Seed') {
        $created = Api POST 'user/repos' @{name=$repo; private=$true; auto_init=$true; default_branch='main'}
        if (-not $created.private -or $created.name -ne $repo) { throw 'Private repository creation failed' }
        Invoke-Git clone -qb main $remote writer
        Invoke-Git -C writer config user.name dgxcoder
        Invoke-Git -C writer config user.email dgxcoder@dreamference.ai
        Invoke-Git -C writer config commit.gpgsign false
        [IO.File]::WriteAllText((Join-Path $temp 'writer/probe'), "baseline`n")
        Invoke-Git -C writer add probe
        Invoke-Git -C writer commit -qm 'Add baseline'
        Invoke-Git -C writer push -q origin main
        Invoke-Git clone -qb main $remote reader
        Invoke-Git -C writer switch -qc proof-change
        [IO.File]::AppendAllText((Join-Path $temp 'writer/probe'), "change`n")
        Invoke-Git -C writer commit -qam 'Add change'
        Invoke-Git -C writer push -q origin proof-change
        $pr = Api POST "repos/forge-admin/$repo/pulls" @{base='main'; head='proof-change'; title='Forge backup proof'}
        $proof = [pscustomobject]@{repo=$repo; base=(Invoke-Git -C writer rev-parse main); head=(Invoke-Git -C writer rev-parse proof-change); pr=$pr.number; seeded=[datetimeoffset]::UtcNow.ToString('o')}
    } else {
        Invoke-Git clone -qb main $remote reader
    }
    if ((Invoke-Git -C reader rev-parse HEAD) -ne $proof.base) { throw 'Wrong base commit' }
    Invoke-Git -C reader pull -q --ff-only origin proof-change
    if ((Invoke-Git -C reader rev-parse HEAD) -ne $proof.head) { throw 'Wrong topic commit' }
    CheckPull $proof
    if ($Phase -eq 'Seed') {
        $null = New-Item -ItemType Directory $Bundle
        [IO.File]::WriteAllText($proofPath, ($proof | ConvertTo-Json))
    }
    Write-Output "PASS Windows $Phase"
} finally {
    if ($server -and -not $server.HasExited) { $server.Kill(); $server.WaitForExit() }
    Pop-Location
    Remove-Item -LiteralPath $temp -Recurse -Force
    Remove-Item Env:GIT_CONFIG_VALUE_0 -ErrorAction SilentlyContinue
}
