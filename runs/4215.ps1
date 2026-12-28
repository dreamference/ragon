# est_minutes=3 needs=none platform=windows scope=platform-specific
# covers: The installed ragon.exe starts an editor and git only from folders that PATH names in full.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '4215' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $kit = Require-Kit
    $ragon = @('bin', 'App/resources', 'desktop/App/resources', 'desktop/resources', 'resources', '.') |
        ForEach-Object { Join-Path $kit "$_/ragon.exe" } |
        Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
    if (!$ragon) {
        # A kit that was not installed holds the launcher packed, as a release does.
        $packed = Join-Path $kit 'ragon-x86_64-pc-windows-msvc.gz'
        if (!(Test-Path -LiteralPath $packed -PathType Leaf)) { throw 'No ragon.exe in RUN_KIT' }
        $bin = New-Item -ItemType Directory -Path (Join-Path $fixture 'bin')
        $ragon = Join-Path $bin.FullName 'ragon.exe'
        $from = [IO.Compression.GZipStream]::new([IO.File]::OpenRead($packed), [IO.Compression.CompressionMode]::Decompress)
        $to = [IO.File]::Create($ragon)
        try { $from.CopyTo($to) } finally { $to.Dispose(); $from.Dispose() }
    }

    # A private home: no setting, editor or git of this machine takes part.
    $userHome = (New-Item -ItemType Directory -Path (Join-Path $fixture 'home')).FullName
    $env:USERPROFILE = $userHome
    $env:HOME = $userHome
    $env:CODEX_HOME = (New-Item -ItemType Directory -Path (Join-Path $userHome '.codex')).FullName
    $env:LOCALAPPDATA = (New-Item -ItemType Directory -Path (Join-Path $userHome 'Local')).FullName
    $env:APPDATA = (New-Item -ItemType Directory -Path (Join-Path $userHome 'Roaming')).FullName

    # Harmless stand-ins that only note which copy was started: in the project's root, in its tools folder,
    # and in a folder that PATH names in full.
    $project = (New-Item -ItemType Directory -Path (Join-Path $fixture 'project')).FullName
    $planted = (New-Item -ItemType Directory -Path (Join-Path $project 'tools')).FullName
    $trusted = (New-Item -ItemType Directory -Path (Join-Path $fixture 'trusted')).FullName
    $started = Join-Path $fixture 'started.txt'
    $env:RUN_STARTED = $started
    $source = Join-Path $fixture 'git.cs'
    @'
using System;
using System.IO;
static class Program {
    static int Main() {
        string folder = Path.GetFileName(Path.GetDirectoryName(System.Reflection.Assembly.GetExecutingAssembly().Location));
        File.AppendAllText(Environment.GetEnvironmentVariable("RUN_STARTED"), folder + " git\r\n");
        return 1;
    }
}
'@ | Set-Content -Encoding utf8 -LiteralPath $source
    $compiler = Join-Path ([Environment]::GetFolderPath('Windows')) 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
    Invoke-Logged 'stand-in.log' $compiler @('/nologo', "/out:$trusted\git.exe", $source)
    foreach ($folder in @($project, $planted, $trusted)) {
        if ($folder -ne $trusted) { Copy-Item -LiteralPath (Join-Path $trusted 'git.exe') -Destination $folder }
        $name = Split-Path -Leaf $folder
        Set-Content -Encoding ascii -LiteralPath (Join-Path $folder 'code.cmd') -Value "@echo $name code>>`"%RUN_STARTED%`""
    }
    $extension = Join-Path $fixture 'extension.vsix'
    Set-Content -LiteralPath $extension -Value 'stand-in'

    $system = [Environment]::GetFolderPath('System')
    $withoutDrive = $planted.Substring(2)
    $editor = @('ide', 'install', '--vsix', $extension, '--editor')
    $git = @('worktree', 'status')
    # Name, PATH before the system's folder, arguments, exit code (or none), what may start.
    $cases = @(
        @('editor-full', $trusted, ($editor + 'code'), 0, 'trusted code'),
        @('editor-relative', 'tools', ($editor + 'code'), 1, ''),
        @('editor-empty', '', ($editor + 'code'), 1, ''),
        @('editor-no-drive', $withoutDrive, ($editor + 'code'), 1, ''),
        @('editor-relative-first', "tools;$trusted", ($editor + 'code'), 0, 'trusted code'),
        @('editor-given-relative', $trusted, ($editor + 'tools\code.cmd'), 1, ''),
        @('git-full', $trusted, $git, $null, 'trusted git'),
        @('git-relative', 'tools', $git, $null, ''),
        @('git-no-drive', $withoutDrive, $git, $null, ''),
        @('git-relative-first', "tools;$trusted", $git, $null, 'trusted git')
    )
    $path = $env:PATH
    $faults = @()
    Push-Location $project
    try {
        foreach ($case in $cases) {
            $name, $front, $words, $code, $expected = $case
            if (Test-Path -LiteralPath $started) { Remove-Item -LiteralPath $started }
            $log = Join-Path $evidence "$name.log"
            $env:PATH = "$front;$system"
            try {
                & $ragon @words 2>&1 | ForEach-Object { "$_" } | Set-Content -Encoding utf8 -LiteralPath $log
                $exit = $LASTEXITCODE
            } finally { $env:PATH = $path }
            $ran = ''
            if (Test-Path -LiteralPath $started) {
                $ran = @(Get-Content -LiteralPath $started | ForEach-Object { $_.Trim() } | Sort-Object -Unique) -join ', '
            }
            $ok = $ran -ceq $expected -and ($null -eq $code -or $exit -eq $code)
            Write-Host "$(if ($ok) { 'ok' } else { 'FAILED' }): $name exit=$exit started=[$ran] expected=[$expected]"
            if (!$ok) {
                $faults += $name
                Get-Content -LiteralPath $log -Tail 8 | Out-Host
            }
        }
    } finally { Pop-Location }
    if ($faults) { throw "Wrong program started, or none: $($faults -join ', ')" }
}
