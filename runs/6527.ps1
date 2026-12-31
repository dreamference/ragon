# needs=none platform=windows est_minutes=15 scope=platform-specific tools=cargo.exe,tar.exe
# covers: the native Admin worker of ragon.exe in the web home of a Windows node: the installed node
# identity, the service's engine log and server.options. Also tests Admin entry from an ordinary home.
# RUN_KIT holds the built ragon.exe (or the packed one). RUN_REPO supplies the native Web route test.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
function Require([bool]$Condition, [string]$Why) {
    if (!$Condition) { throw $Why }
}

$result = 'FAIL'
$fixture = $null
$saved = @{ RAGON_NODE_DIR = $env:RAGON_NODE_DIR; RAGON_NODE_STATE_DIR = $env:RAGON_NODE_STATE_DIR
    USERPROFILE = $env:USERPROFILE; HOME = $env:HOME; DREAMFERENCE_ACCOUNTS_ENABLED = $env:DREAMFERENCE_ACCOUNTS_ENABLED }
try {
    Require ([bool]$env:RUN_KIT -and [bool]$env:RUN_EVIDENCE) 'RUN_KIT and RUN_EVIDENCE are required'
    $null = New-Item -ItemType Directory -Force -Path $env:RUN_EVIDENCE
    $fixture = (New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) "ragon-run-6527-$PID")).FullName
    $ragon = Join-Path (Resolve-Path -LiteralPath $env:RUN_KIT).Path 'ragon.exe'
    if (!(Test-Path -LiteralPath $ragon -PathType Leaf)) {
        $packed = Join-Path $env:RUN_KIT 'ragon-x86_64-pc-windows-msvc.gz'
        Require (Test-Path -LiteralPath $packed -PathType Leaf) 'No ragon.exe in RUN_KIT'
        $ragon = Join-Path $fixture 'ragon.exe'
        $from = [IO.Compression.GZipStream]::new([IO.File]::OpenRead((Resolve-Path -LiteralPath $packed).Path), [IO.Compression.CompressionMode]::Decompress)
        $to = [IO.File]::Create($ragon)
        try { $from.CopyTo($to) } finally { $to.Dispose(); $from.Dispose() }
    }

    $node = Join-Path $fixture 'node-dir'
    $web = Join-Path $node 'web'
    $state = Join-Path $node 'node'
    $null = New-Item -ItemType Directory -Path $web, $state
    $id = '11111111-1111-4111-8111-111111111111'
    [IO.File]::WriteAllText((Join-Path $node 'node-id'), "$id`n")
    [IO.File]::WriteAllText((Join-Path $state 'engine.log'), "engine-line-6527`n")
    $env:RAGON_NODE_DIR = $node
    $env:RAGON_NODE_STATE_DIR = $state
    $env:USERPROFILE = $web
    $env:HOME = $web

    # The read worker is what ragon web starts: the identity and the log are asked of it.
    $requests = @('{"_rid":1,"op":"choices","list":"node.list"}', '{"_rid":2,"action":"server.logs","inputs":{}}')
    $answers = @($requests | & $ragon admin-exec --read-worker)
    Require ($LASTEXITCODE -eq 0) 'The native read worker failed'
    $answers | Set-Content -LiteralPath (Join-Path $env:RUN_EVIDENCE '6527-worker.log')
    $rows = @($answers | Where-Object { $_.StartsWith('{') } | ForEach-Object { $_ | ConvertFrom-Json })
    $nodes = @($rows | Where-Object { $_._rid -eq 1 })
    $logs = @($rows | Where-Object { $_._rid -eq 2 })
    Require ($nodes.Count -eq 1 -and ($nodes[0] | ConvertTo-Json -Depth 8).Contains($id)) 'The installed node identity is not listed'
    Require ($logs.Count -eq 1 -and ($logs[0] | ConvertTo-Json -Depth 8).Contains('engine-line-6527')) 'The engine log of the service was not read'

    $options = @('{"action":"server.options","inputs":{}}' | & $ragon admin-exec)
    Require ($LASTEXITCODE -eq 0) 'admin-exec failed'
    $options | Set-Content -LiteralPath (Join-Path $env:RUN_EVIDENCE '6527-options.log')
    Require (($options -join "`n").Contains('Server start options are managed with the local server command')) 'server.options does not say what is missing'
    # Exercise the real Admin bootstrap route in a separate Web home, using the native Windows build.
    $archive = Join-Path $fixture 'source.tar'
    $source = (New-Item -ItemType Directory -Path (Join-Path $fixture 'source')).FullName
    & tar.exe -cf $archive -C $env:RUN_REPO --exclude=target --exclude=ragon-rs/desk-env ragon-rs
    Require ($LASTEXITCODE -eq 0) 'Could not pack the Web source'
    & tar.exe -xf $archive -C $source
    Require ($LASTEXITCODE -eq 0) 'Could not unpack the Web source'
    Remove-Item -LiteralPath (Join-Path $source 'ragon-rs/Cargo.toml')
    # Cargo uses the build account's normal toolchain, not the service fixture's profile.
    $env:USERPROFILE = $saved.USERPROFILE
    $env:HOME = $saved.HOME
    $env:DREAMFERENCE_ACCOUNTS_ENABLED = $null
    $name = 'admin::runtime::windows_web_without_its_own_node_identity_explains_admin_entry'
    $manifest = Join-Path $source 'ragon-rs/web/Cargo.toml'
    $log = Join-Path $env:RUN_EVIDENCE '6527-entry.log'
    & cargo.exe test --manifest-path $manifest --lib --jobs 4 --target-dir (Join-Path $fixture 'target') $name -- --exact 2>&1 |
        ForEach-Object { "$_" } | Set-Content -LiteralPath $log
    Require ($LASTEXITCODE -eq 0) 'The ordinary-home Admin entry test failed'
    Require (Select-String -Quiet -LiteralPath $log -SimpleMatch "test $name ... ok") 'The Admin entry test did not run'
    $result = 'PASS'
} catch {
    Write-Output "$_"
} finally {
    foreach ($name in $saved.Keys) { [Environment]::SetEnvironmentVariable($name, $saved[$name]) }
    if ($fixture) { Remove-Item -LiteralPath $fixture -Recurse -Force -ErrorAction SilentlyContinue }
}
$plat = if ($env:RUN_PLATFORM -eq 'windows') { 'windows' } else { 'unknown' }
$head = if ($env:RUN_HEAD -match '^[0-9a-f]{40}$') { $env:RUN_HEAD } else { 'unknown' }
Write-Output "RUN-RESULT issue=6527 result=$result platform=$plat head=$head needs=none"
exit ([int]($result -ne 'PASS'))
