# est_minutes=5 needs=none platform=windows scope=platform-specific kit=none
# covers: The Scoop channel: the manifest the release generates, installed, started, updated and removed with a real Scoop.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '900' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    Write-Host 'Not shown: the public bucket after a release (#4892), the WinGet request (#945), the live marketplace upload (#4814).'
    $previous = '0.9.11'
    $version = '0.9.11.1'
    $generator = Join-Path $source 'scripts/scoop_manifest.py'
    if (!(Test-Path -LiteralPath $generator)) { throw 'This build has no Scoop manifest generator' }
    # `ssh-keygen` reads the sums from its input byte for byte, which only cmd gives it.
    $trusted = Join-Path $fixture 'trusted'
    $keys = Get-Content -LiteralPath (Join-Path $source 'ragon-rs/release-signing.pub') |
        Where-Object { $_ -and $_ -notmatch '^#' } |
        ForEach-Object { $part = $_ -split '\s+'; "ragon-release $($part[0]) $($part[1])`n" }
    [IO.File]::WriteAllText($trusted, -join $keys)
    foreach ($release in $previous, $version) {
        $folder = (New-Item -ItemType Directory -Path (Join-Path $fixture $release)).FullName
        foreach ($file in 'SHA256SUMS', 'SHA256SUMS.sig') {
            Invoke-Logged "fetch-$release-$file.log" curl.exe @('-fsSL', '--retry', '3', '--max-time', '120', '-o', (Join-Path $folder $file),
                "https://github.com/dreamference/ragon/releases/download/v$release/$file")
        }
        $sums = Join-Path $folder 'SHA256SUMS'
        $verify = Join-Path $folder 'verify.cmd'
        [IO.File]::WriteAllText($verify, "@ssh-keygen -Y verify -f `"$trusted`" -I ragon-release -n ragon-release -s `"$sums.sig`" < `"$sums`"`r`n")
        Invoke-Logged "verify-$release.log" cmd.exe @('/d', '/c', $verify)
        $text = & python -I $generator $release $sums
        if ($LASTEXITCODE -ne 0) { throw "No Scoop manifest for v$release" }
        [IO.File]::WriteAllText((Join-Path $folder 'ragon.json'), ($text -join "`n"))
    }

    # A Scoop of this run's own. It also adds its folder to the user's PATH and links the 7-Zip it needs in
    # the user's Start menu. Both are put back at the end.
    $env:SCOOP = Join-Path $fixture 'scoop'
    $env:SCOOP_CACHE = Join-Path $fixture 'scoop-cache'
    $env:SCOOP_GLOBAL = Join-Path $fixture 'scoop-global'
    $env:XDG_CONFIG_HOME = Join-Path $fixture 'config'
    $env:CODEX_HOME = (New-Item -ItemType Directory -Path (Join-Path $fixture 'codex')).FullName
    $scoopHome = Join-Path $env:SCOOP 'apps\scoop\current'
    $scoop = Join-Path $scoopHome 'bin\scoop.ps1'
    $ragon = Join-Path $env:SCOOP 'shims\ragon.exe'
    # Windows PowerShell, as Scoop's users have it, and outside the strict mode of this script.
    function Invoke-Scoop([string]$Log, [string[]]$Arguments) {
        Invoke-Logged $Log powershell.exe (@('-NoLogo', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $scoop) + $Arguments)
    }
    function Assert-Installed([string]$Expected) {
        # For a program that a package lacks, Scoop links one it finds on the PATH, such as this machine's own Ragon.
        $target = [IO.File]::ReadAllText((Join-Path $env:SCOOP 'shims\ragon.shim'))
        if (!$target.Contains((Join-Path $env:SCOOP 'apps\ragon\'))) { throw "The command is not the package's: $target" }
        $installed = [string](& $ragon --version 2>> (Join-Path $evidence 'ragon.log'))
        Write-Host "installed: $installed"
        if ($LASTEXITCODE -ne 0 -or " $installed " -notlike "* $Expected *") { throw "Expected $Expected, got '$installed'" }
    }
    $userKey = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
    $savedPath = $userKey.GetValue('Path', $null, 'DoNotExpandEnvironmentNames')
    $savedKind = if ($null -ne $savedPath) { $userKey.GetValueKind('Path') }
    $menu = Join-Path ([Environment]::GetFolderPath('StartMenu')) 'Programs\Scoop Apps'
    $savedMenu = Join-Path $fixture 'start-menu'
    $hadMenu = Test-Path -LiteralPath $menu
    if ($hadMenu) { Copy-Item -LiteralPath $menu -Destination $savedMenu -Recurse -Force }
    try {
        foreach ($folder in 'shims', 'buckets') { [void](New-Item -ItemType Directory -Force -Path (Join-Path $env:SCOOP $folder)) }
        Invoke-Logged 'scoop-fetch.log' git.exe @('clone', '--quiet', '--depth', '1', 'https://github.com/ScoopInstaller/Scoop', $scoopHome)
        Invoke-Scoop 'scoop-main.log' @('bucket', 'add', 'main')
        $bucket = (New-Item -ItemType Directory -Path (Join-Path $env:SCOOP 'buckets\release-check\bucket')).FullName
        $manifest = Join-Path $bucket 'ragon.json'

        # Checksums that are not the signed ones must not install.
        $old = [IO.File]::ReadAllText((Join-Path $fixture "$previous\ragon.json"))
        [IO.File]::WriteAllText($manifest, [regex]::Replace($old, '"[0-9a-f]{64}"', ('"' + '0' * 64 + '"')))
        try { Invoke-Scoop 'scoop-tampered.log' @('install', 'release-check/ragon') } catch { Write-Host 'wrong checksums: refused' }
        if (Test-Path -LiteralPath $ragon) { throw 'A wrong checksum installed' }
        if (!(Select-String -Quiet -SimpleMatch 'Hash check failed' -LiteralPath (Join-Path $evidence 'scoop-tampered.log'))) {
            throw 'The refusal is not about the checksum'
        }
        # Scoop keeps the failed attempt's folder until it is told to remove it.
        if (Test-Path -LiteralPath (Join-Path $env:SCOOP 'apps\ragon')) { Invoke-Scoop 'scoop-clear.log' @('uninstall', 'ragon') }

        Copy-Item -LiteralPath (Join-Path $fixture "$previous\ragon.json") -Destination $manifest -Force
        Invoke-Scoop 'scoop-install.log' @('install', 'release-check/ragon')
        Assert-Installed $previous
        Copy-Item -LiteralPath (Join-Path $fixture "$version\ragon.json") -Destination $manifest -Force
        Invoke-Scoop 'scoop-update.log' @('update', 'ragon')
        Assert-Installed $version
        Invoke-Scoop 'scoop-uninstall.log' @('uninstall', 'ragon')
        foreach ($name in 'ragon', 'ragon-code', 'ragon-search', 'ragon-fetch') {
            if (Test-Path -LiteralPath (Join-Path $env:SCOOP "shims\$name.exe")) { throw "$name is left behind" }
        }
        if (Test-Path -LiteralPath (Join-Path $env:SCOOP 'apps\ragon')) { throw 'The program folder is left behind' }
        Write-Host 'removed: no Ragon command or folder left'
    } finally {
        # Scoop marks its folder links read-only, which stops the removal of the fixture.
        Get-ChildItem -LiteralPath $env:SCOOP -Recurse -Force -Directory -Attributes ReparsePoint -ErrorAction SilentlyContinue |
            ForEach-Object { & attrib.exe -R $_.FullName /L; [IO.Directory]::Delete($_.FullName) }
        if (Test-Path -LiteralPath $menu) { Remove-Item -LiteralPath $menu -Recurse -Force }
        if ($hadMenu) { Copy-Item -LiteralPath $savedMenu -Destination $menu -Recurse -Force }
        if ($null -eq $savedPath) { $userKey.DeleteValue('Path', $false) } else { $userKey.SetValue('Path', $savedPath, $savedKind) }
        $pathNow = $userKey.GetValue('Path', $null, 'DoNotExpandEnvironmentNames')
        $userKey.Dispose()
    }
    if ($pathNow -cne $savedPath) { throw "The user's PATH was not put back" }
    if ((Test-Path -LiteralPath $menu) -ne $hadMenu) { throw "The user's Start menu was not put back" }
}
