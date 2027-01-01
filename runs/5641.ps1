# est_minutes=3 needs=none platform=windows scope=platform-specific kit=none tools=npm.cmd,tar
# RUN_5641_MAPPED_ROOT may name a writable directory on a mapped SMB drive. Without it the run maps
# a free letter to this machine's own administrative share and removes it. That needs an elevated account:
# without one and without the variable the run says TOOLS-MISSING and exits 75.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
# A box that cannot make the fixture is not a fault of the product: exit 75, not FAIL.
if (!$env:RUN_5641_MAPPED_ROOT -and
    !([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
        [Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Output 'TOOLS-MISSING elevated-account-or-RUN_5641_MAPPED_ROOT'
    exit 75
}
Invoke-IssueRun '5641' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('desktop', 'ragon-rs/web/policy.json', 'ragon-rs/web/admin-rest.json')
    $mappedRoot = $env:RUN_5641_MAPPED_ROOT
    $ownDrive = $null
    $mappedFixture = $null
    try {
        if (!$mappedRoot) {
            $used = @([IO.DriveInfo]::GetDrives() | ForEach-Object { $_.Name.Substring(0, 1) })
            $letter = 'Z', 'Y', 'X', 'W', 'V' | Where-Object { $used -notcontains $_ } | Select-Object -First 1
            if (!$letter) { throw 'No free drive letter for the mapped-share fixture' }
            $share = '\\localhost\' + $fixture.Substring(0, 1) + '$'
            Invoke-Logged 'map-drive.log' net.exe @('use', "${letter}:", $share, '/persistent:no')
            $ownDrive = "${letter}:"
            $mappedRoot = $ownDrive + $fixture.Substring(2)
        }
        if ($mappedRoot -notmatch '^[A-Za-z]:\\' -or
            !(Test-Path -LiteralPath $mappedRoot -PathType Container)) {
            throw 'The mapped-share fixture must be a writable directory on a mapped drive'
        }
        $mappedFixture = New-Item -ItemType Directory -Path (Join-Path $mappedRoot "ragon-5641-$([guid]::NewGuid())")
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
        try {
            if ($mappedFixture) { Remove-Item -LiteralPath $mappedFixture.FullName -Recurse -Force }
        } finally {
            if ($ownDrive) { Invoke-Logged 'unmap-drive.log' net.exe @('use', $ownDrive, '/delete', '/y') }
        }
    }
}
