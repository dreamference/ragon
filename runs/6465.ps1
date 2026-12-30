# est_minutes=6 needs=clean-install platform=windows scope=platform-specific
# The node's bin folder with both programs in it: ragon.exe and, from the sidecar archive, the Advisor's
# ragon-admin.exe with its advisor-runtime. Admin mode must answer as it does with no ragon-admin at all.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '6465' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=clean-install' {
    $kit = Require-Kit
    $archives = @(Get-ChildItem -LiteralPath $kit -Filter 'ragon-sidecars-*-windows-x86_64.zip')
    if ($archives.Count -ne 1) {
        Write-Output 'TOOLS-MISSING windows-sidecar-archive'
        exit 75
    }
    $node = (New-Item -ItemType Directory -Path (Join-Path $fixture 'node')).FullName
    Invoke-Logged 'sidecars-unpack.log' tar.exe @('-xf', $archives[0].FullName, '-C', $node,
        'bin/ragon-admin.exe', 'bin/advisor-runtime')
    $bin = Join-Path $node 'bin'
    $archive = [IO.File]::OpenRead((Join-Path $kit 'ragon-x86_64-pc-windows-msvc.gz'))
    try {
        $gzip = [IO.Compression.GZipStream]::new($archive, [IO.Compression.CompressionMode]::Decompress)
        try {
            $destination = [IO.File]::Create((Join-Path $bin 'ragon.exe'))
            try { $gzip.CopyTo($destination) } finally { $destination.Dispose() }
        } finally { $gzip.Dispose() }
    } finally { $archive.Dispose() }
    $alone = (New-Item -ItemType Directory -Path (Join-Path $fixture 'alone')).FullName
    Copy-Item -LiteralPath (Join-Path $bin 'ragon.exe') -Destination $alone

    # The Advisor's own Python has the accounts service that the sign-in needs.
    try {
        Invoke-Logged 'admin-mode.log' (Join-Path $bin 'advisor-runtime\python.exe') @('-B',
            (Join-Path $source 'runs/6465.py'), $bin, $alone, (Join-Path $fixture 'homes'), $evidence)
    } finally {
        if (Test-Path -LiteralPath (Join-Path $evidence 'admin-mode.log')) {
            Get-Content -LiteralPath (Join-Path $evidence 'admin-mode.log')
        }
    }
}
