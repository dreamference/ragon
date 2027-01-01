# est_minutes=3 needs=none platform=windows scope=platform-specific kit=none tools=npm.cmd,tar
# RUN_5641_MAPPED_ROOT names a writable fixture directory on a mapped SMB drive.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '5641' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $mappedRoot = $env:RUN_5641_MAPPED_ROOT
    if ($mappedRoot -notmatch '^[A-Za-z]:\\' -or
        !(Test-Path -LiteralPath $mappedRoot -PathType Container)) {
        throw 'RUN_5641_MAPPED_ROOT must be a writable directory on a mapped drive'
    }
    $checkout = Copy-RunSource @('desktop', 'ragon-rs/web/policy.json', 'ragon-rs/web/admin-rest.json')
    $mappedFixture = New-Item -ItemType Directory -Path (Join-Path $mappedRoot "ragon-5641-$([guid]::NewGuid())")
    try {
        $env:RUN_5641_MAPPED_FILE = Join-Path $mappedFixture.FullName 'notes.txt'
        Set-Content -LiteralPath $env:RUN_5641_MAPPED_FILE -Value 'before'
        Push-Location (Join-Path $checkout 'desktop/electron')
        try {
            Install-Js 'electron-deps.log'
            $selection = 'refuses a native mapped Windows share|saves through the native local filesystem'
            $report = 'file-edit.json'
            Invoke-Logged 'file-edit.log' npm.cmd @('test', '--', 'src/file-edit.test.ts', '-t', $selection,
                '--maxWorkers=1', '--reporter=json', "--outputFile=$(Join-Path $evidence $report)")
            Assert-TestCount $report 2 -Selection $selection
        } finally {
            Pop-Location
        }
    } finally {
        Remove-Item -LiteralPath $mappedFixture.FullName -Recurse -Force
    }
}
