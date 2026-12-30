# est_minutes=3 needs=clean-install platform=windows scope=platform-specific
# The Windows x64 kit supplies the client archives and the desk bundle's portable Python.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '5001' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=clean-install' {
    $kit = Require-Kit
    $target = 'x86_64-pc-windows-msvc'
    $programs = @('ragon-search', 'ragon-fetch', 'ragon-code')
    $bin = (New-Item -ItemType Directory -Path (Join-Path $fixture 'bin')).FullName
    foreach ($name in $programs) {
        $exe = Join-Path $bin "$name.exe"
        $archive = [IO.File]::OpenRead((Join-Path $kit "$name-$target.gz"))
        try {
            $gzip = [IO.Compression.GZipStream]::new($archive, [IO.Compression.CompressionMode]::Decompress)
            try {
                $destination = [IO.File]::Create($exe)
                try { $gzip.CopyTo($destination) } finally { $destination.Dispose() }
            } finally { $gzip.Dispose() }
        } finally { $archive.Dispose() }

        Invoke-Logged "$name-help.log" $exe @('--help')
        if ((Get-Item -LiteralPath (Join-Path $evidence "$name-help.log")).Length -eq 0) {
            throw "$name --help printed nothing"
        }
        Write-Output "$name.exe --help: exit 0"
    }

    # Use the kit's interpreter only for the import audit, after starting all three programs.
    $desk = (New-Item -ItemType Directory -Path (Join-Path $fixture 'desk')).FullName
    Invoke-Logged 'desk-unpack.log' tar.exe @('-xf', (Join-Path $kit "ragon-desk-$target.tar.zst"),
        '-C', $desk, 'python')
    $python = Join-Path $desk 'python/python.exe'
    $checker = Join-Path $source 'scripts/check_windows_crt.py'
    Invoke-Logged 'pe-imports.log' $python @('-I', '-B', $checker, '--show-imports', $bin)
    Get-Content -LiteralPath (Join-Path $evidence 'pe-imports.log')
}
