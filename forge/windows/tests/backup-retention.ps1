# Exercise the native manager on a throwaway copy of a known-good proof set.
# Supply the manager binary, its packaged Forgejo installation, and a private
# parent for scratch data (the backup contains the fixture's credentials).
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Manager,
    [Parameter(Mandatory)][string]$Install,
    [Parameter(Mandatory)][string]$Set,
    [Parameter(Mandatory)][string]$ScratchParent
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$managerPath = (Get-Command $Manager -CommandType Application).Source
$sourceSet = Get-Item -LiteralPath $Set
if (-not $sourceSet.PSIsContainer -or $sourceSet.Name -notmatch '^forge-\d{8}-\d{6}$') {
    throw 'Expected a proof backup set directory'
}
function Get-SetInventory([string]$Folder) {
    Get-ChildItem -LiteralPath $Folder -Force -Recurse | Sort-Object FullName | ForEach-Object {
        $relative = $_.FullName.Substring($Folder.Length + 1)
        if ($_.PSIsContainer) { "$relative/" }
        else { "$relative $((Get-FileHash -Algorithm SHA256 -LiteralPath $_.FullName).Hash)" }
    }
}
$previousInstall = $env:RAGON_FORGE_INSTALL
$installDir = (Resolve-Path -LiteralPath $Install).Path
$parent = (Resolve-Path -LiteralPath $ScratchParent).Path
$root = (New-Item -ItemType Directory -Path (Join-Path $parent ('forge-retention-' + [guid]::NewGuid()))).FullName
try {
    $env:RAGON_FORGE_INSTALL = $installDir
    & $managerPath restore $sourceSet.FullName --root $root --host localhost
    if ($LASTEXITCODE) { throw 'Cannot install the known-good fixture' }
    $dumps = (New-Item -ItemType Directory -Path (Join-Path $root 'dumps') -Force).FullName
    $kept = Join-Path $dumps $sourceSet.Name
    Copy-Item -LiteralPath $sourceSet.FullName -Destination $kept -Recurse
    & $managerPath restore --check $kept --root $root
    if ($LASTEXITCODE) { throw 'The previous backup must restore before the drill' }
    $before = @(Get-SetInventory $kept)

    # Forgejo can still take its genuine SQL dump from the relocated database.
    # Only the manager's later, fixed-path SQLite snapshot loses its input.
    $db = Join-Path $root 'data/data/forgejo.db'
    $moved = Join-Path $root 'dump-source.db'
    $ini = Join-Path $root 'data/custom/conf/app.ini'
    $config = [IO.File]::ReadAllText($ini)
    $original = $db.Replace('\','/')
    if (-not $config.Contains($original)) { throw 'Expected the restored database path in app.ini' }
    Move-Item -LiteralPath $db -Destination $moved
    [IO.File]::WriteAllText($ini, $config.Replace($original, $moved.Replace('\','/')))

    # Redirect the expected native error to a private file (also works in Windows PowerShell).
    $stderr = Join-Path $root 'backup.stderr'
    $stdout = Join-Path $root 'backup.stdout'
    $proc = Start-Process -FilePath $managerPath -ArgumentList @('backup','--root',('"{0}"' -f $root),'--node-id','fixture') -RedirectStandardError $stderr -RedirectStandardOutput $stdout -NoNewWindow -Wait -PassThru
    $remaining = @(Get-ChildItem -LiteralPath $dumps -Force | Where-Object Name -ne '.backup.lock')
    if ($remaining.Count -ne 1 -or $remaining[0].FullName -ne $kept) {
        throw 'Failed snapshot replaced the last good set or left a partial set'
    }
    if ($proc.ExitCode -eq 0 -or [IO.File]::ReadAllText($stderr) -notmatch 'database snapshot failed') {
        throw 'Expected a nonzero backup exit at the SQLite snapshot stage'
    }
    if (Compare-Object $before @(Get-SetInventory $kept)) { throw 'Contents of the last good set changed' }
    if (@(Get-ChildItem -LiteralPath (Join-Path $root 'data/dumps') -Force).Count) {
        throw 'Failed backup left an unpublished dump'
    }
    & $managerPath restore --check $kept --root $root
    if ($LASTEXITCODE) { throw 'The last good set no longer restores' }
    Write-Output 'PASS snapshot failure preserved the last good backup and it still restores'
} finally {
    $env:RAGON_FORGE_INSTALL = $previousInstall
    if ($env:OS -eq 'Windows_NT') {
        & cmd.exe /d /c rmdir /s /q "\\?\$root"
    } else {
        Remove-Item -LiteralPath $root -Force -Recurse
    }
}
